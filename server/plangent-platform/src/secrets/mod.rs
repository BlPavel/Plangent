//! Secret storage of the platform layer.
//!
//! Defines the `SecretVault` contract and the two pure-Rust implementations:
//! `InMemoryVault` (tests) and `DevFileVault` (local development key file).
//! External vaults (Electron `SafeStorageVault`) implement the same trait at
//! the `plangent-node` composition level.
//!
//! Ciphertexts are binary-compatible with `server/infrastructure/secrets/index.ts`:
//! `plangent-v1:<kind>` + NUL + `iv(12)` + `tag(16)` + AES-256-GCM ciphertext.
//! Every failure (unavailable key, foreign kind tag, tampered or truncated
//! payload) surfaces as the single opaque `SecretVaultError`, exactly like the
//! JS contract. Vault calls must never run while a database lock is held.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Key, Nonce};

/// Vault kind tag; serde names match the JS `VaultKind` union.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum VaultKind {
    /// Electron safeStorage; implemented outside this crate.
    #[serde(rename = "safe-storage")]
    SafeStorage,
    /// Local AES key file `.dev-secret-key` in the data directory.
    #[serde(rename = "dev-file")]
    DevFile,
    /// Random in-process AES key for tests.
    #[serde(rename = "in-memory")]
    InMemory,
}

impl VaultKind {
    /// Wire name embedded into the ciphertext prefix.
    fn wire_name(self) -> &'static str {
        match self {
            Self::SafeStorage => "safe-storage",
            Self::DevFile => "dev-file",
            Self::InMemory => "in-memory",
        }
    }
}

/// Opaque vault failure, message-identical to the JS `SecretVaultError`.
#[derive(Debug, thiserror::Error)]
#[error("Secret vault unavailable or ciphertext cannot be decrypted")]
pub struct SecretVaultError;

/// Result alias used by every vault operation.
pub type SecretResult<T> = Result<T, SecretVaultError>;

/// Encryption contract for secrets (passwords, tokens, session cookies).
///
/// Implementations must be usable across threads; calls must never hold
/// database locks (see the lock-ordering rule in the domain crates).
pub trait SecretVault: Send + Sync {
    /// Kind tag written into the ciphertext prefix.
    fn kind(&self) -> VaultKind;
    /// Whether the vault can encrypt/decrypt right now.
    fn is_available(&self) -> bool;
    /// Encrypts a UTF-8 secret into the `plangent-v1` binary format.
    fn encrypt(&self, plain: &str) -> SecretResult<Vec<u8>>;
    /// Decrypts a `plangent-v1` blob of this vault's kind.
    fn decrypt(&self, blob: &[u8]) -> SecretResult<String>;
}

/// Common prefix of every ciphertext: `plangent-v1:`.
const PREFIX: &str = "plangent-v1:";
/// AES-GCM nonce length shared with the JS vaults.
const IV_LEN: usize = 12;
/// AES-GCM authentication tag length shared with the JS vaults.
const TAG_LEN: usize = 16;
/// AES-256 key length.
const KEY_LEN: usize = 32;
/// Key file name of `DevFileVault` inside the data directory.
const DEV_KEY_FILE: &str = ".dev-secret-key";

fn prefix_bytes(kind: VaultKind) -> Vec<u8> {
    let mut prefix = format!("{PREFIX}{}", kind.wire_name()).into_bytes();
    prefix.push(0);
    prefix
}

fn unwrap(kind: VaultKind, blob: &[u8]) -> SecretResult<&[u8]> {
    let prefix = prefix_bytes(kind);
    blob.strip_prefix(prefix.as_slice()).ok_or(SecretVaultError)
}

fn aes_encrypt(kind: VaultKind, key: &[u8; KEY_LEN], plain: &str) -> SecretResult<Vec<u8>> {
    let mut iv = [0u8; IV_LEN];
    getrandom::fill(&mut iv).map_err(|_| SecretVaultError)?;
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    // aes-gcm appends the tag to the ciphertext; the JS layout is
    // iv || tag || ciphertext, so reorder before wrapping.
    let sealed = cipher
        .encrypt(Nonce::from_slice(&iv), plain.as_bytes())
        .map_err(|_| SecretVaultError)?;
    let (ciphertext, tag) = sealed.split_at(sealed.len() - TAG_LEN);
    let mut blob = prefix_bytes(kind);
    blob.reserve(IV_LEN + TAG_LEN + ciphertext.len());
    blob.extend_from_slice(&iv);
    blob.extend_from_slice(tag);
    blob.extend_from_slice(ciphertext);
    Ok(blob)
}

fn aes_decrypt(kind: VaultKind, key: &[u8; KEY_LEN], blob: &[u8]) -> SecretResult<String> {
    let payload = unwrap(kind, blob)?;
    if payload.len() < IV_LEN + TAG_LEN {
        return Err(SecretVaultError);
    }
    let (iv, rest) = payload.split_at(IV_LEN);
    let (tag, ciphertext) = rest.split_at(TAG_LEN);
    let mut sealed = Vec::with_capacity(ciphertext.len() + TAG_LEN);
    sealed.extend_from_slice(ciphertext);
    sealed.extend_from_slice(tag);
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let plain = cipher
        .decrypt(Nonce::from_slice(iv), sealed.as_slice())
        .map_err(|_| SecretVaultError)?;
    String::from_utf8(plain).map_err(|_| SecretVaultError)
}

/// In-memory AES-256-GCM vault for tests.
///
/// Format: `plangent-v1:in-memory` + NUL + `iv(12)` + `tag(16)` + ciphertext.
pub struct InMemoryVault {
    key: [u8; KEY_LEN],
}

impl InMemoryVault {
    /// Creates a vault with a fresh random 32-byte key.
    pub fn new() -> Self {
        let mut key = [0u8; KEY_LEN];
        getrandom::fill(&mut key).expect("OS random source must provide a vault key");
        Self { key }
    }

    /// Creates a vault with a fixed key (binary parity with JS instances).
    pub fn from_key(key: [u8; KEY_LEN]) -> Self {
        Self { key }
    }
}

impl Default for InMemoryVault {
    fn default() -> Self {
        Self::new()
    }
}

impl SecretVault for InMemoryVault {
    fn kind(&self) -> VaultKind {
        VaultKind::InMemory
    }

    fn is_available(&self) -> bool {
        true
    }

    fn encrypt(&self, plain: &str) -> SecretResult<Vec<u8>> {
        aes_encrypt(self.kind(), &self.key, plain)
    }

    fn decrypt(&self, blob: &[u8]) -> SecretResult<String> {
        aes_decrypt(self.kind(), &self.key, blob)
    }
}

/// Local development vault backed by `.dev-secret-key` in the data directory.
///
/// Format: `plangent-v1:dev-file` + NUL + `iv(12)` + `tag(16)` + ciphertext.
/// Like the JS vault, the key file is re-read on every operation: a replaced
/// or corrupted key is noticed immediately, and a missing key is created
/// atomically (`create_new`, mode `0o600` on Unix, directory `0o700`).
pub struct DevFileVault {
    data_dir: PathBuf,
}

impl DevFileVault {
    /// Points the vault at a data directory; nothing is created until use.
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
        }
    }

    /// Reads or atomically creates the 32-byte key file.
    fn key(&self) -> SecretResult<[u8; KEY_LEN]> {
        create_data_dir(&self.data_dir)?;
        let path = self.data_dir.join(DEV_KEY_FILE);
        match open_new_key_file(&path) {
            Ok(mut file) => {
                let mut key = [0u8; KEY_LEN];
                getrandom::fill(&mut key).map_err(|_| SecretVaultError)?;
                file.write_all(&key).map_err(|_| SecretVaultError)?;
            }
            // Another process won the creation race; use the existing file.
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(_) => return Err(SecretVaultError),
        }
        let bytes = fs::read(&path).map_err(|_| SecretVaultError)?;
        <[u8; KEY_LEN]>::try_from(bytes.as_slice()).map_err(|_| SecretVaultError)
    }
}

impl SecretVault for DevFileVault {
    fn kind(&self) -> VaultKind {
        VaultKind::DevFile
    }

    fn is_available(&self) -> bool {
        self.key().is_ok()
    }

    fn encrypt(&self, plain: &str) -> SecretResult<Vec<u8>> {
        aes_encrypt(self.kind(), &self.key()?, plain)
    }

    fn decrypt(&self, blob: &[u8]) -> SecretResult<String> {
        aes_decrypt(self.kind(), &self.key()?, blob)
    }
}

fn create_data_dir(dir: &Path) -> SecretResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|_| SecretVaultError)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir).map_err(|_| SecretVaultError)
    }
}

fn open_new_key_file(path: &Path) -> std::io::Result<fs::File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tempfile::TempDir;

    /// Fixed key shared with the JS vector generator.
    const JS_KEY: [u8; 32] = [
        0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e,
        0x0f, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d,
        0x1e, 0x1f,
    ];

    // Fixed vectors produced by the production JS vaults
    // (server/infrastructure/secrets/index.ts, Node crypto AES-256-GCM)
    // under JS_KEY; plaintexts: "", UTF8_PLAIN, control_plain().
    const JS_DEV_FILE_EMPTY: &str = "706c616e67656e742d76313a6465762d66696c6500e4fd2a61341acd4a00f8aa410f498d40d27e735557cb2b797d402bab";
    const JS_DEV_FILE_UTF8: &str = "706c616e67656e742d76313a6465762d66696c6500240b42eb29c4e7c654ade6e379eb3d1022cbdaff9d3cebf028aa3d7d89034dd9c7b0e0277578d6b3306d9b6f15e33998ceea5a27222deef7";
    const JS_DEV_FILE_CONTROL: &str = "706c616e67656e742d76313a6465762d66696c6500cc8c743fb99996f500bd63e834dfaccc51737d1e733a47bb5eb033916bc0058dcd";
    const JS_IN_MEMORY_EMPTY: &str = "706c616e67656e742d76313a696e2d6d656d6f7279002adee31583a28a5d56b12b38a31fc43b9c10d5f49c956d2f87e890e9";
    const JS_IN_MEMORY_UTF8: &str = "706c616e67656e742d76313a696e2d6d656d6f72790032d85a9c2efdea0a3c700eb74e852512dc7fa33b97af5c9f4d1589861259de7ae74a727de09c0bf3140417b7c952631495f3864bd7696beb";
    const JS_IN_MEMORY_CONTROL: &str = "706c616e67656e742d76313a696e2d6d656d6f7279003d2511f1a8a140678b21acf138e48dcbbe0d7959c97a48e2991ad50af0d96e5fa9";

    const UTF8_PLAIN: &str = "password-cookie-token-秘密";

    fn control_plain() -> String {
        String::from_utf8(vec![b'a', 0u8, b'b', 10u8, 9u8]).unwrap()
    }

    fn hex(bytes: &str) -> Vec<u8> {
        assert_eq!(bytes.len() % 2, 0);
        (0..bytes.len() / 2)
            .map(|i| u8::from_str_radix(&bytes[2 * i..2 * i + 2], 16).unwrap())
            .collect()
    }

    /// Derives the expected prefix from the serde wire name, tying the binary
    /// format to the JS contract names.
    fn prefix_of(kind: VaultKind) -> Vec<u8> {
        let json = serde_json::to_string(&kind).unwrap();
        let name = json.trim_matches('"');
        let mut prefix = format!("plangent-v1:{name}").into_bytes();
        prefix.push(0);
        prefix
    }

    fn dev_vault(dir: &TempDir) -> DevFileVault {
        DevFileVault::new(dir.path())
    }

    fn dev_vault_with_key(dir: &TempDir, key: &[u8]) -> DevFileVault {
        fs::write(dir.path().join(DEV_KEY_FILE), key).unwrap();
        DevFileVault::new(dir.path())
    }

    fn tampered(blob: &[u8], index: usize) -> Vec<u8> {
        let mut changed = blob.to_vec();
        changed[index] ^= 1;
        changed
    }

    fn assert_round_trip(vault: &dyn SecretVault) {
        assert!(vault.is_available());
        let plains = vec![
            String::new(),
            "secret".to_string(),
            UTF8_PLAIN.to_string(),
            "пароль-🔐-ключ".to_string(),
            control_plain(),
            "x".repeat(4096),
        ];
        for plain in plains {
            let blob = vault.encrypt(&plain).unwrap();
            assert_eq!(vault.decrypt(&blob).unwrap(), plain);
            if !plain.is_empty() && plain.len() <= 64 {
                assert!(
                    !blob
                        .windows(plain.len())
                        .any(|window| window == plain.as_bytes()),
                    "ciphertext must not contain the plaintext"
                );
            }
            assert_ne!(blob, vault.encrypt(&plain).unwrap(), "fresh IV per encrypt");
        }
    }

    #[test]
    fn vault_kind_json_names_match_js_contract() {
        for (kind, name) in [
            (VaultKind::SafeStorage, "safe-storage"),
            (VaultKind::DevFile, "dev-file"),
            (VaultKind::InMemory, "in-memory"),
        ] {
            let quoted = format!("{}{name}{}", '"', '"');
            assert_eq!(serde_json::to_string(&kind).unwrap(), quoted);
            let parsed: VaultKind = serde_json::from_str(&quoted).unwrap();
            assert_eq!(parsed, kind);
        }
    }

    #[test]
    fn secret_vault_error_message_matches_js() {
        assert_eq!(
            SecretVaultError.to_string(),
            "Secret vault unavailable or ciphertext cannot be decrypted"
        );
    }

    #[test]
    fn vault_trait_is_object_safe_and_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<InMemoryVault>();
        assert_send_sync::<DevFileVault>();
        let dir = TempDir::new().unwrap();
        let vaults: Vec<Arc<dyn SecretVault>> =
            vec![Arc::new(InMemoryVault::new()), Arc::new(dev_vault(&dir))];
        for vault in &vaults {
            let blob = vault.encrypt("object-safe").unwrap();
            assert_eq!(vault.decrypt(&blob).unwrap(), "object-safe");
        }
    }

    #[test]
    fn in_memory_round_trip_covers_empty_utf8_and_long_strings() {
        assert_round_trip(&InMemoryVault::new());
    }

    #[test]
    fn dev_file_round_trip_covers_empty_utf8_and_long_strings() {
        let dir = TempDir::new().unwrap();
        assert_round_trip(&dev_vault(&dir));
    }

    #[test]
    fn blob_layout_matches_plangent_v1_format() {
        let dir = TempDir::new().unwrap();
        let vaults: Vec<Box<dyn SecretVault>> =
            vec![Box::new(InMemoryVault::new()), Box::new(dev_vault(&dir))];
        for vault in &vaults {
            for plain in [String::new(), UTF8_PLAIN.to_string(), control_plain()] {
                let blob = vault.encrypt(&plain).unwrap();
                let prefix = prefix_of(vault.kind());
                assert!(blob.starts_with(&prefix), "kind {:?}", vault.kind());
                let payload = &blob[prefix.len()..];
                assert_eq!(payload.len(), IV_LEN + TAG_LEN + plain.len());
            }
        }
    }

    #[test]
    fn encrypt_uses_fresh_random_iv() {
        let vault = InMemoryVault::new();
        let first = vault.encrypt("same-plaintext").unwrap();
        let second = vault.encrypt("same-plaintext").unwrap();
        let prefix = prefix_of(VaultKind::InMemory);
        assert_ne!(first, second);
        assert_ne!(
            first[prefix.len()..prefix.len() + IV_LEN],
            second[prefix.len()..prefix.len() + IV_LEN]
        );
    }

    #[test]
    fn in_memory_decrypts_fixed_js_vectors() {
        let vault = InMemoryVault::from_key(JS_KEY);
        assert_eq!(vault.decrypt(&hex(JS_IN_MEMORY_EMPTY)).unwrap(), "");
        assert_eq!(vault.decrypt(&hex(JS_IN_MEMORY_UTF8)).unwrap(), UTF8_PLAIN);
        assert_eq!(
            vault.decrypt(&hex(JS_IN_MEMORY_CONTROL)).unwrap(),
            control_plain()
        );
    }

    #[test]
    fn dev_file_decrypts_fixed_js_vectors() {
        let dir = TempDir::new().unwrap();
        let vault = dev_vault_with_key(&dir, &JS_KEY);
        assert_eq!(vault.decrypt(&hex(JS_DEV_FILE_EMPTY)).unwrap(), "");
        assert_eq!(vault.decrypt(&hex(JS_DEV_FILE_UTF8)).unwrap(), UTF8_PLAIN);
        assert_eq!(
            vault.decrypt(&hex(JS_DEV_FILE_CONTROL)).unwrap(),
            control_plain()
        );
    }

    #[test]
    fn foreign_kind_prefix_is_rejected() {
        let dir = TempDir::new().unwrap();
        let dev = dev_vault_with_key(&dir, &JS_KEY);
        let mem = InMemoryVault::from_key(JS_KEY);
        // Same key, wrong kind tag: the prefix check rejects before AES.
        assert!(mem.decrypt(&hex(JS_DEV_FILE_UTF8)).is_err());
        assert!(dev.decrypt(&hex(JS_IN_MEMORY_UTF8)).is_err());
        // Cross-kind between live vaults.
        let dev_blob = dev.encrypt(UTF8_PLAIN).unwrap();
        let mem_blob = mem.encrypt(UTF8_PLAIN).unwrap();
        assert!(mem.decrypt(&dev_blob).is_err());
        assert!(dev.decrypt(&mem_blob).is_err());
        // safe-storage prefix over a valid in-memory payload.
        let mut foreign = prefix_of(VaultKind::SafeStorage);
        foreign.extend_from_slice(&mem_blob[prefix_of(VaultKind::InMemory).len()..]);
        assert!(mem.decrypt(&foreign).is_err());
        assert!(dev.decrypt(&foreign).is_err());
    }

    #[test]
    fn malformed_prefix_is_rejected() {
        let vault = InMemoryVault::from_key(JS_KEY);
        let blob = vault.encrypt(UTF8_PLAIN).unwrap();
        let prefix = prefix_of(VaultKind::InMemory);
        let payload = &blob[prefix.len()..];
        let mut cases: Vec<Vec<u8>> = vec![
            Vec::new(),
            prefix[..prefix.len() - 1].to_vec(),
            blob[..prefix.len() - 1].to_vec(),
            prefix.clone(),
        ];
        let mut wrong_version = b"plangent-v2:in-memory".to_vec();
        wrong_version.push(0);
        wrong_version.extend_from_slice(payload);
        cases.push(wrong_version);
        let mut no_nul = b"plangent-v1:in-memory".to_vec();
        no_nul.extend_from_slice(payload);
        cases.push(no_nul);
        for case in cases {
            assert!(vault.decrypt(&case).is_err(), "case len {}", case.len());
        }
    }

    #[test]
    fn corrupted_tag_is_rejected() {
        let vault = InMemoryVault::from_key(JS_KEY);
        let blob = vault.encrypt(UTF8_PLAIN).unwrap();
        let prefix = prefix_of(VaultKind::InMemory);
        assert!(vault
            .decrypt(&tampered(&blob, prefix.len() + IV_LEN))
            .is_err());
    }

    #[test]
    fn corrupted_ciphertext_is_rejected() {
        let vault = InMemoryVault::from_key(JS_KEY);
        let blob = vault.encrypt(UTF8_PLAIN).unwrap();
        assert!(vault.decrypt(&tampered(&blob, blob.len() - 1)).is_err());
    }

    #[test]
    fn corrupted_iv_is_rejected() {
        let vault = InMemoryVault::from_key(JS_KEY);
        let blob = vault.encrypt(UTF8_PLAIN).unwrap();
        let prefix = prefix_of(VaultKind::InMemory);
        assert!(vault.decrypt(&tampered(&blob, prefix.len())).is_err());
    }

    #[test]
    fn payload_shorter_than_28_bytes_is_rejected() {
        let vault = InMemoryVault::from_key(JS_KEY);
        let prefix = prefix_of(VaultKind::InMemory);
        for len in 0..IV_LEN + TAG_LEN {
            let mut blob = prefix.clone();
            blob.resize(prefix.len() + len, 0xAB);
            assert!(vault.decrypt(&blob).is_err(), "payload len {len}");
        }
    }

    #[test]
    fn empty_ciphertext_with_forged_tag_is_rejected() {
        let vault = InMemoryVault::from_key(JS_KEY);
        let mut blob = prefix_of(VaultKind::InMemory);
        blob.resize(blob.len() + IV_LEN + TAG_LEN, 0);
        assert!(vault.decrypt(&blob).is_err());
    }

    #[test]
    fn different_key_is_rejected() {
        let vault = InMemoryVault::from_key(JS_KEY);
        let blob = vault.encrypt(UTF8_PLAIN).unwrap();
        let mut other_key = JS_KEY;
        other_key[0] ^= 1;
        assert!(InMemoryVault::from_key(other_key).decrypt(&blob).is_err());
        assert!(InMemoryVault::new().decrypt(&blob).is_err());
        // Same payload under the dev-file prefix: layout matches, key does not.
        let dir = TempDir::new().unwrap();
        let dev = dev_vault_with_key(&dir, &other_key);
        let mut dev_blob = prefix_of(VaultKind::DevFile);
        dev_blob.extend_from_slice(&blob[prefix_of(VaultKind::InMemory).len()..]);
        assert!(dev.decrypt(&dev_blob).is_err());
    }

    #[test]
    fn from_key_instances_with_equal_keys_interoperate() {
        let first = InMemoryVault::from_key(JS_KEY);
        let second = InMemoryVault::from_key(JS_KEY);
        let blob = first.encrypt(UTF8_PLAIN).unwrap();
        assert_eq!(second.decrypt(&blob).unwrap(), UTF8_PLAIN);
    }

    #[test]
    fn dev_file_creates_32_byte_key_and_reuses_it_across_instances() {
        let dir = TempDir::new().unwrap();
        let nested = dir.path().join("nested").join("data");
        let vault = DevFileVault::new(&nested);
        assert!(vault.is_available());
        let key_path = nested.join(DEV_KEY_FILE);
        let key = fs::read(&key_path).unwrap();
        assert_eq!(key.len(), KEY_LEN);
        // The key stays stable across calls and instances (dev restart).
        let blob = vault.encrypt(UTF8_PLAIN).unwrap();
        assert_eq!(fs::read(&key_path).unwrap(), key);
        let restarted = DevFileVault::new(&nested);
        assert_eq!(restarted.decrypt(&blob).unwrap(), UTF8_PLAIN);
    }

    #[test]
    fn dev_file_invalid_key_length_is_rejected() {
        for key in [
            Vec::new(),
            b"invalid".to_vec(),
            vec![7u8; 31],
            vec![7u8; 33],
        ] {
            let dir = TempDir::new().unwrap();
            let vault = dev_vault_with_key(&dir, &key);
            assert!(!vault.is_available(), "key len {}", key.len());
            assert!(vault.encrypt(UTF8_PLAIN).is_err());
            assert!(vault.decrypt(&hex(JS_DEV_FILE_UTF8)).is_err());
        }
    }

    #[test]
    fn dev_file_corrupted_after_use_is_rejected() {
        // Mirrors the JS test: an already-used vault notices a replaced key.
        let dir = TempDir::new().unwrap();
        let vault = dev_vault(&dir);
        let blob = vault.encrypt(UTF8_PLAIN).unwrap();
        assert_eq!(vault.decrypt(&blob).unwrap(), UTF8_PLAIN);
        fs::write(dir.path().join(DEV_KEY_FILE), b"invalid").unwrap();
        assert!(!vault.is_available());
        assert!(vault.encrypt(UTF8_PLAIN).is_err());
        assert!(vault.decrypt(&blob).is_err());
    }

    #[test]
    fn dev_file_unusable_data_dir_is_rejected() {
        let dir = TempDir::new().unwrap();
        let blocker = dir.path().join("blocker");
        fs::write(&blocker, b"not a directory").unwrap();
        let vault = DevFileVault::new(blocker.join("data"));
        assert!(!vault.is_available());
        assert!(vault.encrypt(UTF8_PLAIN).is_err());
        assert!(vault.decrypt(&hex(JS_DEV_FILE_UTF8)).is_err());
    }

    #[test]
    fn decrypt_rejects_plaintext_that_is_not_utf8() {
        // A valid GCM tag over non-UTF-8 bytes is unreachable through encrypt
        // (which takes &str); decrypt must still refuse to build a String.
        let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&JS_KEY));
        let iv = [7u8; IV_LEN];
        let sealed = cipher
            .encrypt(Nonce::from_slice(&iv), &[0xffu8, 0xfe, 0x80][..])
            .unwrap();
        let (ciphertext, tag) = sealed.split_at(sealed.len() - TAG_LEN);
        let mut blob = prefix_of(VaultKind::InMemory);
        blob.extend_from_slice(&iv);
        blob.extend_from_slice(tag);
        blob.extend_from_slice(ciphertext);
        assert!(InMemoryVault::from_key(JS_KEY).decrypt(&blob).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn dev_file_key_permissions_are_restricted_on_unix() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new().unwrap();
        let nested = dir.path().join("data");
        let vault = DevFileVault::new(&nested);
        assert!(vault.is_available());
        let dir_mode = fs::metadata(&nested).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        let file_mode = fs::metadata(nested.join(DEV_KEY_FILE))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(file_mode, 0o600);
    }
}
