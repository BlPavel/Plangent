//! Buffered stream helpers shared by the upstream tunnel and the loopback gateway.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;

const READ_CHUNK: usize = 8192;

/// Wraps an async stream with a small read-ahead buffer so HTTP/SOCKS
/// handshake parsing never consumes bytes of the tunneled stream.
pub struct Buffered<T> {
    inner: T,
    buffer: Vec<u8>,
}

impl<T> Buffered<T> {
    /// Wraps a stream with an empty read-ahead buffer.
    pub fn new(inner: T) -> Self {
        Self {
            inner,
            buffer: Vec::new(),
        }
    }

    /// Returns the inner stream.
    pub fn into_inner(self) -> T {
        self.inner
    }

    /// Removes and returns bytes read ahead during handshake parsing.
    pub fn take_buffered(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.buffer)
    }

    /// Number of bytes currently read ahead.
    pub fn buffered_len(&self) -> usize {
        self.buffer.len()
    }
}

impl<T: AsyncRead + Unpin> Buffered<T> {
    /// Reads between 1 and `limit` bytes (bounded by an internal chunk size).
    pub async fn read_some(&mut self, limit: usize) -> io::Result<Vec<u8>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        if !self.buffer.is_empty() {
            let take = self.buffer.len().min(limit);
            return Ok(self.buffer.drain(..take).collect());
        }
        let mut chunk = vec![0_u8; limit.min(READ_CHUNK)];
        let read = self.inner.read(&mut chunk).await?;
        chunk.truncate(read);
        Ok(chunk)
    }

    /// Reads exactly `count` bytes, preserving any read-ahead after them.
    pub async fn read_exact_bytes(&mut self, count: usize) -> io::Result<Vec<u8>> {
        while self.buffer.len() < count {
            let mut chunk = [0_u8; READ_CHUNK];
            let read = self.inner.read(&mut chunk).await?;
            if read == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "connection closed during handshake",
                ));
            }
            self.buffer.extend_from_slice(&chunk[..read]);
        }
        Ok(self.buffer.drain(..count).collect())
    }

    /// Reads one HTTP header block ending in `\r\n\r\n`.
    pub async fn read_head(&mut self, max_bytes: usize) -> io::Result<Vec<u8>> {
        loop {
            if let Some(position) = find_bytes(&self.buffer, b"\r\n\r\n") {
                let end = position + 4;
                if end > max_bytes {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "HTTP header is too large",
                    ));
                }
                return Ok(self.buffer.drain(..end).collect());
            }
            if self.buffer.len() > max_bytes {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "HTTP header is too large",
                ));
            }
            let mut chunk = [0_u8; READ_CHUNK];
            let read = self.inner.read(&mut chunk).await?;
            if read == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "connection closed before HTTP header end",
                ));
            }
            self.buffer.extend_from_slice(&chunk[..read]);
        }
    }

    /// Reads one CRLF-terminated line, keeping the terminator in the result.
    pub async fn read_line_crlf(&mut self, max_bytes: usize) -> io::Result<Vec<u8>> {
        loop {
            if let Some(position) = find_bytes(&self.buffer, b"\r\n") {
                let end = position + 2;
                if end > max_bytes {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "line is too large",
                    ));
                }
                return Ok(self.buffer.drain(..end).collect());
            }
            if self.buffer.len() > max_bytes {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "line is too large",
                ));
            }
            let mut chunk = [0_u8; 1024];
            let read = self.inner.read(&mut chunk).await?;
            if read == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "connection closed before line end",
                ));
            }
            self.buffer.extend_from_slice(&chunk[..read]);
        }
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

impl<T: AsyncRead + Unpin> AsyncRead for Buffered<T> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.buffer.is_empty() {
            return Pin::new(&mut this.inner).poll_read(cx, buf);
        }
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        let take = this.buffer.len().min(buf.remaining());
        buf.put_slice(&this.buffer[..take]);
        this.buffer.drain(..take);
        Poll::Ready(Ok(()))
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for Buffered<T> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        Pin::new(&mut this.inner).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        Pin::new(&mut this.inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        Pin::new(&mut this.inner).poll_shutdown(cx)
    }
}

impl<T: AsyncWrite + Unpin> Buffered<T> {
    /// Writes all bytes and flushes the stream.
    pub async fn write_and_flush(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.inner.write_all(bytes).await?;
        self.inner.flush().await
    }
}

/// Stream returned by [`super::tunnel::connect_through_proxy`].
pub enum TunnelStream {
    /// Plain TCP tunnel (HTTP proxy or SOCKS5).
    Plain(Buffered<TcpStream>),
    /// TLS tunnel to an HTTPS proxy.
    Tls(Box<Buffered<TlsStream<TcpStream>>>),
}

impl AsyncRead for TunnelStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for TunnelStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_flush(cx),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_shutdown(cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{duplex, AsyncReadExt};

    #[tokio::test]
    async fn buffered_header_reading_preserves_following_stream_bytes() {
        let (client, mut server) = duplex(256);
        server
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello")
            .await
            .expect("write response");
        drop(server);
        let mut stream = Buffered::new(client);
        let head = stream.read_head(1024).await.expect("head");
        assert_eq!(head, b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n");
        assert_eq!(stream.buffered_len(), 5);
        let mut rest = Vec::new();
        stream.read_to_end(&mut rest).await.expect("read rest");
        assert_eq!(rest, b"hello");
        let leftover = stream.take_buffered();
        assert!(leftover.is_empty());
    }

    #[tokio::test]
    async fn exact_and_line_reads_keep_early_tunnel_bytes() {
        let (_client, server) = duplex(256);
        let mut stream = Buffered::new(server);
        stream.buffer.extend_from_slice(b"ab\r\nready");
        assert_eq!(stream.read_exact_bytes(2).await.expect("exact"), b"ab");
        assert_eq!(stream.read_line_crlf(16).await.expect("line"), b"\r\n");
        assert_eq!(stream.buffered_len(), 5);
        assert_eq!(stream.read_some(16).await.expect("some"), b"ready");
    }

    #[tokio::test]
    async fn oversized_headers_and_lines_are_rejected() {
        let (_client, server) = duplex(256);
        let mut stream = Buffered::new(server);
        stream.buffer.extend_from_slice(b"0123456789");
        let error = stream.read_head(4).await.expect_err("head too large");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        let error = stream.read_line_crlf(4).await.expect_err("line too large");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
