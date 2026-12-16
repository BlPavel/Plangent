//! Commit-message assembly, rule checks and cleaning.
//!
//! User patterns are compiled with `plangent_utils::regex`, the same contract
//! used when Git settings are saved: forbidden patterns use
//! `PatternFlags::FORBIDDEN` and the format pattern uses
//! `PatternFlags::COMMIT_PATTERN`.

use std::collections::HashSet;

use plangent_utils::regex::{compile_user_pattern, PatternFlags};

use crate::contract::{
    CommitMessageInput, CommitMessageSettings, CommitViolation, GitError, GitResult,
    PreparedCommitMessage, ViolationKind, ViolationSeverity,
};

fn invalid_pattern(pattern: &str) -> GitError {
    GitError::invalid_input(format!("Invalid regular expression: {pattern}"))
}

fn forbidden_matches(pattern: &str, text: &str) -> GitResult<Vec<(usize, usize, String)>> {
    let regex = compile_user_pattern(pattern, PatternFlags::FORBIDDEN)
        .map_err(|_| invalid_pattern(pattern))?;
    Ok(regex
        .find_iter(text)
        .map(|found| (found.start(), found.end(), found.as_str().to_string()))
        .collect())
}

fn format_matches(pattern: &str, text: &str) -> GitResult<bool> {
    let regex = compile_user_pattern(pattern, PatternFlags::COMMIT_PATTERN)
        .map_err(|_| invalid_pattern(pattern))?;
    Ok(regex.is_match(text))
}

/// Assembles the message and evaluates the project rules.
pub(crate) fn prepare_message(
    input: &CommitMessageInput,
    settings: &CommitMessageSettings,
) -> GitResult<PreparedCommitMessage> {
    let include_description = input
        .include_description
        .unwrap_or(settings.include_description);
    let include_coauthors = input.include_coauthors.unwrap_or(false);
    let message = assemble(input, include_description, include_coauthors)?;
    let raw = raw_text(input, include_description);
    let raw_violations = validate(&raw, settings)?;

    let mut without_format = settings.clone();
    without_format.commit_pattern.clear();
    let added_violations: Vec<CommitViolation> = validate(&message, &without_format)?
        .into_iter()
        .filter(|item| {
            !raw_violations
                .iter()
                .any(|existing| existing.pattern == item.pattern && existing.text == item.text)
        })
        .collect();

    let cleaned = clean(&raw, &settings.forbidden_patterns)?;
    let mut cleaned_coauthors = Vec::new();
    if include_coauthors {
        for author in &input.coauthors {
            let trailer = format!("Co-authored-by: {} <{}>", author.name, author.email);
            if validate(&trailer, &without_format)?.is_empty() {
                cleaned_coauthors.push(author.clone());
            }
        }
    }

    let mut violations = raw_violations;
    violations.extend(added_violations);
    Ok(PreparedCommitMessage {
        message,
        violations,
        cleaned,
        cleaned_coauthors,
    })
}

/// Checks an arbitrary message against the forbidden and format patterns.
pub(crate) fn validate_message(
    message: &str,
    settings: &CommitMessageSettings,
) -> GitResult<Vec<CommitViolation>> {
    validate(message, settings)
}

/// Removes the lines touched by forbidden patterns from an arbitrary message.
pub(crate) fn clean_message(message: &str, settings: &CommitMessageSettings) -> GitResult<String> {
    clean(message, &settings.forbidden_patterns)
}

/// The message text `git commit` would receive.
pub(crate) fn assemble(
    input: &CommitMessageInput,
    include_description: bool,
    include_coauthors: bool,
) -> GitResult<String> {
    if input.title.contains(['\r', '\n', '\0']) || js_trim(&input.title).is_empty() {
        return Err(GitError::invalid_input("Enter a single-line commit title"));
    }
    if let Some(body) = &input.body {
        if body.contains('\0') {
            return Err(GitError::invalid_input("Invalid commit description"));
        }
    }
    let title = remove_coauthor_trailers(&js_trim(&input.title));
    if title.is_empty() {
        return Err(GitError::invalid_input("Enter a commit title"));
    }
    let body = if include_description {
        js_trim(&remove_coauthor_trailers(
            input.body.as_deref().unwrap_or_default(),
        ))
    } else {
        String::new()
    };

    let mut authors: Vec<String> = Vec::new();
    if include_coauthors {
        if input.coauthors.is_empty() || input.coauthors.len() > 100 {
            return Err(GitError::invalid_input("Specify coauthors"));
        }
        let mut seen: HashSet<String> = HashSet::new();
        for author in &input.coauthors {
            let name = js_trim(&author.name);
            if name.is_empty()
                || name.contains(['\r', '\n', '<', '>', '\0'])
                || !valid_email(&author.email)
            {
                return Err(GitError::invalid_input("Invalid coauthor name or email"));
            }
            let trailer = format!("Co-authored-by: {name} <{}>", author.email);
            if seen.insert(trailer.clone()) {
                authors.push(trailer);
            }
        }
    }

    let authors = authors.join("\n");
    let parts: Vec<&str> = [title.as_str(), body.as_str(), authors.as_str()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    Ok(parts.join("\n\n"))
}

fn raw_text(input: &CommitMessageInput, include_description: bool) -> String {
    let title = js_trim(&input.title);
    let body = if include_description {
        js_trim(input.body.as_deref().unwrap_or_default())
    } else {
        String::new()
    };
    [title, body]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn validate(message: &str, settings: &CommitMessageSettings) -> GitResult<Vec<CommitViolation>> {
    let mut violations = Vec::new();
    for pattern in &settings.forbidden_patterns {
        for (start, _, text) in forbidden_matches(pattern, message)? {
            violations.push(CommitViolation {
                kind: ViolationKind::Forbidden,
                severity: ViolationSeverity::Error,
                line: line_at(message, start) as u32,
                text,
                pattern: pattern.clone(),
            });
        }
    }
    if !settings.commit_pattern.is_empty() && !format_matches(&settings.commit_pattern, message)? {
        violations.push(CommitViolation {
            kind: ViolationKind::Format,
            severity: ViolationSeverity::Warning,
            line: 1,
            text: message.split('\n').next().unwrap_or_default().to_owned(),
            pattern: settings.commit_pattern.clone(),
        });
    }
    Ok(violations)
}

/// Removes every line touched by a forbidden match, then trailing whitespace.
fn clean(message: &str, forbidden_patterns: &[String]) -> GitResult<String> {
    let text = remove_coauthor_trailers(message);
    let mut removed: HashSet<usize> = HashSet::new();
    for pattern in forbidden_patterns {
        for (start, end, _) in forbidden_matches(pattern, &text)? {
            let first = line_index(&text, start);
            let last = line_index(&text, end);
            for line in first..=last {
                removed.insert(line);
            }
        }
    }
    let cleaned = text
        .split('\n')
        .enumerate()
        .filter(|(line, _)| !removed.contains(line))
        .map(|(_, line)| line)
        .collect::<Vec<_>>()
        .join("\n");
    Ok(js_trim_end(&cleaned))
}

/// 1-based line of a UTF-8 byte offset.
fn line_at(text: &str, byte_index: usize) -> usize {
    let end = byte_index.min(text.len());
    1 + text.as_bytes()[..end]
        .iter()
        .filter(|byte| **byte == b'\n')
        .count()
}

/// 0-based line of a UTF-8 byte offset.
fn line_index(text: &str, byte_index: usize) -> usize {
    line_at(text, byte_index) - 1
}

fn valid_email(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && !email
            .chars()
            .any(|character| is_js_whitespace(character) || matches!(character, '<' | '>'))
}

/// `String.prototype.trim` of JavaScript: WhiteSpace and LineTerminator only.
fn js_trim(text: &str) -> String {
    text.trim_matches(is_js_whitespace).to_owned()
}

/// `String.prototype.trimEnd` of JavaScript.
fn js_trim_end(text: &str) -> String {
    text.trim_end_matches(is_js_whitespace).to_owned()
}

fn is_js_whitespace(character: char) -> bool {
    matches!(
        character,
        '\u{0009}'
            | '\u{000A}'
            | '\u{000B}'
            | '\u{000C}'
            | '\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// `removeCoauthorTrailers` of the server: drops every `Co-authored-by:` line
/// and its indented continuation lines after normalizing line endings.
fn remove_coauthor_trailers(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut continuation = false;
    let mut kept = Vec::new();
    for line in normalized.split('\n') {
        if is_coauthor_trailer(line) {
            continuation = true;
            continue;
        }
        if continuation && is_continuation(line) {
            continue;
        }
        continuation = false;
        kept.push(line);
    }
    js_trim_end(&kept.join("\n"))
}

fn is_coauthor_trailer(line: &str) -> bool {
    const PREFIX: &str = "co-authored-by";
    let rest = line.trim_start_matches(is_js_whitespace);
    let Some(head) = rest.get(..PREFIX.len()) else {
        return false;
    };
    if !head.eq_ignore_ascii_case(PREFIX) {
        return false;
    }
    rest[PREFIX.len()..]
        .trim_start_matches(is_js_whitespace)
        .starts_with(':')
}

fn is_continuation(line: &str) -> bool {
    let mut characters = line.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    is_js_whitespace(first) && characters.any(|character| !is_js_whitespace(character))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::Coauthor;

    fn settings() -> CommitMessageSettings {
        CommitMessageSettings {
            forbidden_patterns: vec![
                "^Co-Authored-By:.*(Claude|anthropic)".into(),
                "noreply@anthropic\\.com".into(),
                "Generated with \\[?Claude Code".into(),
                "🤖 Generated with".into(),
            ],
            commit_pattern: String::new(),
            include_description: false,
        }
    }

    fn input(title: &str, body: &str) -> CommitMessageInput {
        CommitMessageInput {
            title: title.into(),
            body: Some(body.into()),
            include_description: Some(true),
            include_coauthors: None,
            coauthors: Vec::new(),
        }
    }

    #[test]
    fn assembles_strips_trailers_and_deduplicates_coauthors() {
        let message = assemble(
            &CommitMessageInput {
                title: "TASK-1: fix".into(),
                body: Some("Details\r\n\r\nCo-Authored-By: Claude <noreply@anthropic.com>".into()),
                include_description: Some(true),
                include_coauthors: Some(true),
                coauthors: vec![
                    Coauthor {
                        name: "Ivan".into(),
                        email: "ivan@example.com".into(),
                    },
                    Coauthor {
                        name: "Ivan".into(),
                        email: "ivan@example.com".into(),
                    },
                ],
            },
            true,
            true,
        )
        .expect("message");
        assert_eq!(
            message,
            "TASK-1: fix\n\nDetails\n\nCo-authored-by: Ivan <ivan@example.com>"
        );
        assert!(assemble(&input("fix\nInjected", ""), true, false).is_err());
        assert!(assemble(&input("fix", ""), true, true).is_err());
    }

    #[test]
    fn prepares_violations_cleaning_and_format_warnings() {
        let mut settings = settings();
        settings.commit_pattern = "^TASK-\\d+:".into();
        let result = prepare_message(
            &CommitMessageInput {
                title: "Fix".into(),
                body: Some("Details\nCo-Authored-By: Claude <robot@anthropic.com>".into()),
                include_description: Some(true),
                include_coauthors: None,
                coauthors: Vec::new(),
            },
            &settings,
        )
        .expect("prepared");

        assert_eq!(result.message, "Fix\n\nDetails");
        assert!(result
            .violations
            .iter()
            .any(|item| item.kind == ViolationKind::Forbidden && item.line == 4));
        assert!(result
            .violations
            .iter()
            .any(|item| item.kind == ViolationKind::Format
                && item.severity == ViolationSeverity::Warning));
        assert_eq!(result.cleaned, "Fix\n\nDetails");
    }

    #[test]
    fn clean_removes_lines_of_multiline_matches_and_crlf() {
        let mut settings = settings();
        settings.forbidden_patterns = vec!["^A[\\s\\S]*?B$".into()];
        let result = prepare_message(
            &CommitMessageInput {
                title: "A".into(),
                body: Some("middle\r\nB\r\nnext".into()),
                include_description: Some(true),
                include_coauthors: None,
                coauthors: Vec::new(),
            },
            &settings,
        )
        .expect("prepared");
        assert_eq!(result.message, "A\n\nmiddle\nB\nnext");
        assert!(result.violations.iter().any(|item| item.line == 1));
        assert_eq!(result.cleaned, "next");
    }

    #[test]
    fn uses_rust_pattern_syntax_and_the_saved_flag_presets() {
        let mut policy = settings();
        policy.commit_pattern = "(?i)^fix".into();
        policy.forbidden_patterns = vec!["(?i)secret".into()];
        let message = "FIX\n\nSECRET note";
        let violations = validate_message(message, &policy).expect("inline Rust flags compile");
        assert!(violations
            .iter()
            .any(|item| item.kind == ViolationKind::Forbidden && item.text == "SECRET"));
        assert!(!violations
            .iter()
            .any(|item| item.kind == ViolationKind::Format));
        assert_eq!(clean_message(message, &policy).expect("cleaned"), "FIX");

        let mut multiline = settings();
        multiline.commit_pattern = "^TASK-\\d+:".into();
        multiline.forbidden_patterns = vec!["^Co-Authored-By:".into()];
        let violations = validate_message("Fix\nTASK-1: body", &multiline).unwrap();
        assert!(violations
            .iter()
            .any(|item| item.kind == ViolationKind::Format));
        let violations =
            validate_message("TASK-1: Fix\nCo-Authored-By: robot", &multiline).unwrap();
        assert!(violations
            .iter()
            .any(|item| item.kind == ViolationKind::Forbidden && item.line == 2));
        assert!(!violations
            .iter()
            .any(|item| item.kind == ViolationKind::Format));
    }

    #[test]
    fn invalid_patterns_are_invalid_input() {
        let settings = CommitMessageSettings {
            forbidden_patterns: vec!["[".into()],
            commit_pattern: String::new(),
            include_description: false,
        };
        let error = prepare_message(&input("Fix", ""), &settings).expect_err("invalid pattern");
        assert!(matches!(error, GitError::InvalidInput { .. }), "{error:?}");
    }
}
