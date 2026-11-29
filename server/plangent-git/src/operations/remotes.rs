//! Git remote transport and remote-address normalization.

use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;

use crate::contract::{
    CloneRequest, CommitId, FetchOutcome, FetchRequest, GitContext, GitError, GitResult,
    IntegrationOutcome, PullMode, PullRequest, PushOutcome, PushRequest, PushTarget, RefInfo,
    RefKind, RefPair, RemoteRefsQuery, RemoteSource, RemoteUrl, RepositoryInfo,
};
use crate::operations::changes::assert_no_operation;
use crate::operations::locks::LockManager;
use crate::operations::process::{run_git, run_git_read};
use crate::operations::repository::{self, repository_error};

/// Remote used when a request does not name one.
const ORIGIN: &str = "origin";

fn trim(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_owned()
}

/// A remote name is a single path component that Git never reads as an option.
fn validate_remote(name: &str) -> GitResult<()> {
    if name.is_empty()
        || name.starts_with('-')
        || name.contains('\0')
        || name
            .chars()
            .any(|character| character.is_whitespace() || character == '/' || character == '\\')
    {
        return Err(GitError::invalid_input(format!(
            "Invalid remote name: {name}"
        )));
    }
    Ok(())
}

/// A branch, tag or reference safe to pass as one Git argument.
fn validate_ref_name(value: &str, what: &str) -> GitResult<()> {
    if value.is_empty()
        || value.starts_with('-')
        || value.contains('\0')
        || value.contains("..")
        || value.chars().any(|character| {
            character.is_whitespace()
                || matches!(character, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
        })
    {
        return Err(GitError::invalid_input(format!(
            "Invalid {what} name: {value}"
        )));
    }
    Ok(())
}

fn validate_full_ref(value: &str, what: &str) -> GitResult<()> {
    validate_ref_name(value, what)?;
    if !value.starts_with("refs/") {
        return Err(GitError::invalid_input(format!("Invalid {what}: {value}")));
    }
    Ok(())
}

fn validate_remote_spec(value: &str) -> GitResult<()> {
    if value.is_empty() || value.starts_with('-') || value.contains('\0') {
        return Err(GitError::invalid_input(format!(
            "Invalid remote reference: {value}"
        )));
    }
    Ok(())
}

/// Reads the origin URL exactly as Git stores it. The caller can parse it with
/// [`crate::api::Remotes::parse_url`] and show it with the safe representation.
pub(crate) async fn origin(root: &Path, context: &GitContext) -> GitResult<Option<String>> {
    match run_git_read(root, &["remote", "get-url", ORIGIN], None, context)
        .await
        .map_err(repository_error)
    {
        Ok(output) => {
            let value = trim(&output.stdout);
            Ok(if value.is_empty() { None } else { Some(value) })
        }
        // A repository without an origin is not an error for this read.
        Err(GitError::Failed { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Normalizes an SSH, SCP or HTTP(S) address.
pub(crate) fn parse_url(raw: &str) -> GitResult<RemoteUrl> {
    parse_remote_url(raw).ok_or_else(|| GitError::invalid_input("Invalid remote URL"))
}

/// Compares two raw addresses. Supported addresses compare by their normalized
/// form; local paths and other values compare without trailing separators.
pub(crate) fn same_url(left: &str, right: &str) -> bool {
    match (parse_remote_url(left), parse_remote_url(right)) {
        (Some(left), Some(right)) => left.normalized == right.normalized,
        _ => trim_trailing_separators(left) == trim_trailing_separators(right),
    }
}

fn trim_trailing_separators(value: &str) -> &str {
    value.trim_end_matches(['/', '\\'])
}

fn parse_remote_url(raw: &str) -> Option<RemoteUrl> {
    if raw.is_empty() || raw.contains(['\0', '\r', '\n']) {
        return None;
    }
    // Git alias syntax (`ext::command`) runs a command and is never an address.
    if let Some(position) = raw.find("::") {
        if is_alias_scheme(&raw[..position]) {
            return None;
        }
    }
    match split_scheme(raw) {
        Some((scheme, rest)) => parse_url_form(scheme, rest),
        None => {
            if raw.contains("://") {
                return None;
            }
            parse_scp_form(raw)
        }
    }
}

fn is_alias_scheme(value: &str) -> bool {
    let mut characters = value.chars();
    match characters.next() {
        Some(first) if first.is_ascii_alphabetic() => characters.all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '+' | '-' | '.')
        }),
        _ => false,
    }
}

fn split_scheme(raw: &str) -> Option<(&'static str, &str)> {
    for scheme in ["https", "http", "ssh"] {
        let end = scheme.len() + 3;
        if raw.len() < end {
            continue;
        }
        let head = raw.get(..scheme.len())?;
        let separator = raw.get(scheme.len()..end)?;
        if head.eq_ignore_ascii_case(scheme) && separator == "://" {
            return Some((scheme, &raw[end..]));
        }
    }
    None
}

fn parse_url_form(scheme: &str, rest: &str) -> Option<RemoteUrl> {
    let slash = rest.find('/')?;
    let authority = &rest[..slash];
    let path_text = rest[slash..].split(['?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return None;
    }
    let (userinfo, hostport) = match authority.rsplit_once('@') {
        Some((userinfo, hostport)) => (Some(userinfo), hostport),
        None => (None, authority),
    };
    if let Some(userinfo) = userinfo {
        if userinfo.is_empty()
            || userinfo.contains(['@', '/', '\\', '?', '#'])
            || userinfo.chars().any(char::is_whitespace)
        {
            return None;
        }
    }
    let (host, port) = split_host_port(hostport)?;
    if host.is_empty()
        || host.contains(['@', '/', '\\', '?', '#'])
        || host.chars().any(char::is_whitespace)
    {
        return None;
    }
    let host = host.to_ascii_lowercase();
    let project_path = normalize_project_path(&percent_decode(path_text)?)?;
    let port_text = port.map(|value| format!(":{value}")).unwrap_or_default();
    // SSH keeps the user name, which is not a secret; HTTP(S) drops the whole
    // user information because it usually carries a token or a password.
    let public_userinfo = match scheme {
        "ssh" => userinfo
            .and_then(|value| value.split(':').next())
            .filter(|name| !name.is_empty())
            .map(|name| format!("{name}@"))
            .unwrap_or_default(),
        _ => String::new(),
    };
    let public = format!("{scheme}://{public_userinfo}{host}{port_text}{path_text}");
    Some(RemoteUrl {
        normalized: format!("{host}{port_text}/{project_path}"),
        host,
        port,
        project_path,
        public,
    })
}

fn split_host_port(value: &str) -> Option<(String, Option<u16>)> {
    if value.is_empty() {
        return None;
    }
    if value.starts_with('[') {
        let end = value.find(']')?;
        if end == 1 {
            return None;
        }
        let host = &value[..=end];
        let rest = &value[end + 1..];
        if rest.is_empty() {
            return Some((host.to_owned(), None));
        }
        let port = rest.strip_prefix(':')?;
        if port.is_empty() {
            return None;
        }
        return Some((host.to_owned(), Some(port.parse().ok()?)));
    }
    match value.rsplit_once(':') {
        Some((host, port)) => {
            if host.is_empty() || port.is_empty() || host.contains(':') {
                return None;
            }
            Some((host.to_owned(), Some(port.parse().ok()?)))
        }
        None => Some((value.to_owned(), None)),
    }
}

fn parse_scp_form(raw: &str) -> Option<RemoteUrl> {
    let colon = scp_colon(raw)?;
    let host_part = &raw[..colon];
    let path_part = &raw[colon + 1..];
    if host_part.is_empty() || path_part.is_empty() {
        return None;
    }
    let (userinfo, host) = match host_part.rsplit_once('@') {
        Some((userinfo, host)) => (Some(userinfo), host),
        None => (None, host_part),
    };
    if let Some(userinfo) = userinfo {
        if userinfo.is_empty()
            || userinfo.contains(['@', '/', '\\', ':', '?', '#'])
            || userinfo.chars().any(char::is_whitespace)
        {
            return None;
        }
    }
    if host.is_empty()
        || host.contains(['@', '/', '\\', '?', '#'])
        || host.chars().any(char::is_whitespace)
    {
        return None;
    }
    // `C:\repo` is a drive path, not a host with a one-letter name.
    if host.len() == 1 && host.chars().next()?.is_ascii_alphabetic() {
        return None;
    }
    // SCP syntax has no password: an `@` in the path would be one.
    if path_part.contains('@') {
        return None;
    }
    let host = host.to_ascii_lowercase();
    let project_path = normalize_project_path(path_part)?;
    Some(RemoteUrl {
        normalized: format!("{host}/{project_path}"),
        host,
        port: None,
        project_path,
        public: raw.to_owned(),
    })
}

/// Position of the colon that separates an SCP host from its path. A colon of a
/// bracketed IPv6 address belongs to the host.
fn scp_colon(value: &str) -> Option<usize> {
    let mut bracketed = false;
    for (index, byte) in value.bytes().enumerate() {
        match byte {
            b'[' => bracketed = true,
            b']' => bracketed = false,
            b':' if !bracketed => return Some(index),
            _ => {}
        }
    }
    None
}

fn normalize_project_path(value: &str) -> Option<String> {
    let value = value.trim_start_matches('/').trim_end_matches('/');
    let value = value.strip_suffix(".git").unwrap_or(value);
    if value.is_empty() {
        return None;
    }
    let parts: Vec<&str> = value.split('/').collect();
    if parts
        .iter()
        .any(|part| part.is_empty() || *part == "." || *part == "..")
    {
        return None;
    }
    Some(parts.join("/"))
}

fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return None;
            }
            let high = hex_value(bytes[index + 1])?;
            let low = hex_value(bytes[index + 2])?;
            decoded.push((high << 4) | low);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Creates the destination with Git and returns the repository it discovered.
pub(crate) async fn clone(
    request: CloneRequest,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<RepositoryInfo> {
    let source = request.source;
    if source.is_empty() || source.starts_with('-') || source.contains(['\0', '\r', '\n']) {
        return Err(GitError::invalid_input("Invalid clone source"));
    }
    let destination = request.destination;
    let parent = destination
        .parent()
        .ok_or_else(|| {
            GitError::invalid_input(format!(
                "Clone destination has no parent: {}",
                destination.display()
            ))
        })?
        .to_path_buf();
    let _guard = locks.acquire_clone(&destination, context).await?;
    let args: Vec<OsString> = vec![
        OsString::from("clone"),
        OsString::from("--progress"),
        OsString::from("--"),
        OsString::from(source),
        destination.clone().into_os_string(),
    ];
    run_git(&parent, &args, None, context).await?;
    repository::discover(&destination, context)
        .await?
        .ok_or(GitError::NotRepository)
}

pub(crate) async fn fetch(
    root: &Path,
    request: FetchRequest,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<FetchOutcome> {
    let remote = request.remote.as_deref().unwrap_or(ORIGIN).to_owned();
    validate_remote(&remote)?;
    let _guard = locks.acquire_network(root, context).await?;
    let refspec = format!("+refs/heads/*:refs/remotes/{remote}/*");
    let output = run_git(
        root,
        &["fetch", "--progress", "--prune", &remote, &refspec],
        None,
        context,
    )
    .await
    .map_err(repository_error)?;
    Ok(FetchOutcome {
        remote,
        output: output.output,
    })
}

pub(crate) async fn pull(
    root: &Path,
    request: PullRequest,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<IntegrationOutcome> {
    // A pull writes the checkout as well as the shared refs, so it takes the
    // checkout key before the common-directory key and rechecks the operation
    // state once it holds both.
    let _guards = locks.acquire_compound(root, context).await?;
    assert_no_operation(root, context).await?;
    context.check_cancelled()?;
    match request.mode {
        PullMode::FastForward => {
            let output = run_git(root, &["pull", "--ff-only", "--progress"], None, context)
                .await
                .map_err(repository_error)?;
            Ok(IntegrationOutcome {
                output: output.output,
                conflict: false,
            })
        }
        PullMode::Rebase => {
            match run_git(root, &["pull", "--rebase", "--progress"], None, context)
                .await
                .map_err(repository_error)
            {
                Ok(output) => Ok(IntegrationOutcome {
                    output: output.output,
                    conflict: false,
                }),
                Err(error) => {
                    // A started rebase is aborted so the folder is left as it was.
                    if !matches!(error, GitError::Cancelled { .. } | GitError::Timeout { .. }) {
                        let _ = run_git(root, &["rebase", "--abort"], None, context).await;
                    }
                    match error {
                        GitError::Failed { output, .. } | GitError::Conflict { output } => {
                            Err(GitError::RebaseFailed { output })
                        }
                        error => Err(error),
                    }
                }
            }
        }
    }
}

pub(crate) async fn push(
    root: &Path,
    request: PushRequest,
    context: &GitContext,
    locks: &Arc<LockManager>,
) -> GitResult<PushOutcome> {
    let remote = request.remote.as_deref().unwrap_or(ORIGIN).to_owned();
    validate_remote(&remote)?;
    let _guard = locks.acquire_network(root, context).await?;

    let mut args: Vec<OsString> = vec![OsString::from("push"), OsString::from("--progress")];
    if request.force_with_lease {
        args.push(OsString::from("--force-with-lease"));
    }
    let upstream = match request.target {
        PushTarget::CurrentBranch => {
            let branch = current_branch(root, context)
                .await?
                .ok_or_else(|| GitError::invalid_input("Choose a branch before pushing"))?;
            let current = upstream_of(root, context).await?;
            let same_name = current
                .as_deref()
                .and_then(|reference| reference.split_once('/'))
                .map(|(_, name)| name == branch)
                .unwrap_or(false);
            if same_name {
                // A plain push uses the remote configured on the branch.
                current
            } else {
                args.push(OsString::from("--set-upstream"));
                args.push(OsString::from(&remote));
                args.push(OsString::from(&branch));
                Some(format!("{remote}/{branch}"))
            }
        }
        PushTarget::Branch { name } => {
            validate_ref_name(&name, "branch")?;
            args.push(OsString::from("--set-upstream"));
            args.push(OsString::from(&remote));
            args.push(OsString::from(&name));
            Some(format!("{remote}/{name}"))
        }
        PushTarget::Tag { name } => {
            validate_ref_name(&name, "tag")?;
            args.push(OsString::from(&remote));
            args.push(OsString::from(format!("refs/tags/{name}")));
            None
        }
        PushTarget::Refs {
            source,
            destination,
        } => {
            validate_full_ref(&source, "source reference")?;
            validate_full_ref(&destination, "destination reference")?;
            args.push(OsString::from(&remote));
            args.push(OsString::from(format!("{source}:{destination}")));
            None
        }
    };

    let output = run_git(root, &args, None, context)
        .await
        .map_err(repository_error)?;
    Ok(PushOutcome {
        output: output.output,
        upstream,
    })
}

async fn current_branch(root: &Path, context: &GitContext) -> GitResult<Option<String>> {
    match run_git_read(
        root,
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
        None,
        context,
    )
    .await
    .map_err(repository_error)
    {
        Ok(output) => {
            let branch = trim(&output.stdout);
            Ok(if branch.is_empty() {
                None
            } else {
                Some(branch)
            })
        }
        Err(GitError::Failed { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

async fn upstream_of(root: &Path, context: &GitContext) -> GitResult<Option<String>> {
    match run_git_read(
        root,
        &[
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            "@{upstream}",
        ],
        None,
        context,
    )
    .await
    .map_err(repository_error)
    {
        Ok(output) => {
            let reference = trim(&output.stdout);
            Ok(if reference.is_empty() {
                None
            } else {
                Some(reference)
            })
        }
        Err(GitError::Failed { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Reads references from a named remote or an explicit URL without touching the
/// local repository's refs.
pub(crate) async fn ls_remote(
    request: RemoteRefsQuery,
    context: &GitContext,
) -> GitResult<Vec<RefInfo>> {
    let (directory, remote) = match request.source {
        RemoteSource::Repository { repo, remote } => {
            let name = remote.unwrap_or_else(|| ORIGIN.to_owned());
            validate_remote(&name)?;
            (repo.as_path().to_path_buf(), name)
        }
        RemoteSource::Url(url) => {
            validate_remote_spec(&url)?;
            (
                std::env::current_dir().map_err(|error| GitError::Io {
                    message: error.to_string(),
                })?,
                url,
            )
        }
    };
    for reference in &request.refs {
        validate_remote_spec(reference)?;
    }

    let mut args: Vec<OsString> = vec![OsString::from("ls-remote")];
    if request.heads {
        args.push(OsString::from("--heads"));
    }
    if request.tags {
        args.push(OsString::from("--tags"));
    }
    args.push(OsString::from(remote));
    args.extend(request.refs.into_iter().map(OsString::from));

    let output = run_git_read(&directory, &args, None, context)
        .await
        .map_err(repository_error)?;
    Ok(parse_ls_remote(&output.stdout))
}

/// Parses `git ls-remote` output. Entries outside branches and tags, including a
/// symbolic `HEAD`, are ignored because they have no typed reference kind.
pub(crate) fn parse_ls_remote(output: &[u8]) -> Vec<RefInfo> {
    let mut result = Vec::new();
    for line in String::from_utf8_lossy(output).lines() {
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        let Some((object, reference)) = line.split_once('\t') else {
            continue;
        };
        let (kind, name) = if let Some(name) = reference.strip_prefix("refs/heads/") {
            (RefKind::RemoteBranch, name)
        } else if let Some(name) = reference.strip_prefix("refs/tags/") {
            (RefKind::Tag, name)
        } else {
            continue;
        };
        let Ok(commit) = CommitId::new(object.trim()) else {
            continue;
        };
        result.push(RefInfo {
            reference: reference.to_owned(),
            name: name.to_owned(),
            kind,
            commit,
        });
    }
    result
}

/// Whether any commit of `base..head` is reachable from the fetched origin refs.
/// Explicit bounds keep a reassembly check independent of the current branch.
pub(crate) async fn is_published(
    root: &Path,
    range: RefPair,
    context: &GitContext,
) -> GitResult<bool> {
    let spec = format!("{}..{}", range.base, range.head);
    let all = rev_list_count(root, &["rev-list", "--count", &spec, "--"], context).await?;
    let private = rev_list_count(
        root,
        &[
            "rev-list",
            "--count",
            &spec,
            "--not",
            "--remotes=origin",
            "--",
        ],
        context,
    )
    .await?;
    Ok(private < all)
}

async fn rev_list_count(root: &Path, args: &[&str], context: &GitContext) -> GitResult<u64> {
    let output = run_git_read(root, args, None, context)
        .await
        .map_err(repository_error)?;
    trim(&output.stdout)
        .parse()
        .map_err(|_| GitError::invalid_input("Git returned an invalid commit count"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_each_supported_address_form() {
        let scp = parse_remote_url("git@git.example:group/sub/repo.git").expect("scp");
        assert_eq!(scp.host, "git.example");
        assert_eq!(scp.port, None);
        assert_eq!(scp.project_path, "group/sub/repo");
        assert_eq!(scp.normalized, "git.example/group/sub/repo");
        assert_eq!(scp.public, "git@git.example:group/sub/repo.git");

        let ssh = parse_remote_url("SSH://git@git.example:2222/group/repo.git").expect("ssh");
        assert_eq!(ssh.port, Some(2222));
        assert_eq!(ssh.normalized, "git.example:2222/group/repo");
        assert_eq!(ssh.public, "ssh://git@git.example:2222/group/repo.git");

        let http = parse_remote_url("http://git.example/group/repo").expect("http");
        assert_eq!(http.normalized, "git.example/group/repo");

        let https =
            parse_remote_url("https://user:secret@git.example/group/repo.git").expect("https");
        assert_eq!(https.normalized, "git.example/group/repo");
        assert_eq!(https.public, "https://git.example/group/repo.git");
        assert!(!https.public.contains("secret"), "{:?}", https.public);

        let ipv6 = parse_remote_url("ssh://git@[::1]:2222/group/repo.git").expect("IPv6");
        assert_eq!(ipv6.host, "[::1]");
        assert_eq!(ipv6.normalized, "[::1]:2222/group/repo");

        let scp_ipv6 = parse_remote_url("git@[::1]:group/repo.git").expect("SCP IPv6");
        assert_eq!(scp_ipv6.host, "[::1]");
        assert_eq!(scp_ipv6.normalized, "[::1]/group/repo");

        let encoded =
            parse_remote_url("https://git.example/group/repo%20name.git").expect("encoded");
        assert_eq!(encoded.project_path, "group/repo name");
    }

    #[test]
    fn rejects_alias_drive_local_and_malformed_addresses() {
        for invalid in [
            "ext::command",
            "C:\\repo",
            "C:/repo",
            "/absolute/path",
            "git://git.example/group/repo.git",
            "https://git.example",
            "git@git.example:group/../repo",
            "https://user:secret@git.example/group//repo",
            "https://git.example/group/repo%2",
            "git:secret@git.example:group/repo",
            "",
            "line\nbreak",
            " ",
        ] {
            assert!(
                parse_remote_url(invalid).is_none(),
                "{invalid:?} must be rejected"
            );
        }
    }

    #[test]
    fn compares_normalized_addresses_and_falls_back_to_paths() {
        assert!(same_url(
            "git@git.example:group/repo.git",
            "https://git.example/group/repo"
        ));
        assert!(!same_url(
            "git@git.example:group/repo.git",
            "https://other.example/group/repo"
        ));
        assert!(same_url("C:\\local\\repo\\", "C:\\local\\repo"));
        assert!(!same_url("C:\\local\\repo", "C:\\local\\other"));
    }

    #[test]
    fn parses_ls_remote_records_and_ignores_unknown_refs() {
        let output = b"1111111111111111111111111111111111111111\trefs/heads/main\n\
2222222222222222222222222222222222222222\trefs/tags/v1\n\
3333333333333333333333333333333333333333\tHEAD\n";
        let refs = parse_ls_remote(output);
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0].name, "main");
        assert_eq!(refs[0].kind, RefKind::RemoteBranch);
        assert_eq!(refs[1].name, "v1");
        assert_eq!(refs[1].kind, RefKind::Tag);
    }
}
