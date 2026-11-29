//! Commit-message assembly, rule checks and cleaning.
//!
//! The server validates commit messages with JavaScript regular expressions.
//! They are evaluated by Boa, which reproduces the Node.js results for the
//! corpus in `tests/fixtures/commit-regex` (compile errors, `matchAll` texts and
//! UTF-16 indices, line numbers and line-by-line cleaning).

use std::collections::HashSet;

use boa_engine::{js_string, Context, JsString, JsValue, Source};

use crate::contract::{
    CommitMessageInput, CommitMessageSettings, CommitViolation, GitError, GitResult,
    PreparedCommitMessage, ViolationKind, ViolationSeverity,
};

/// Runs one pattern over one text. The pattern, flags and text reach the engine
/// as JavaScript string values, never as source code.
const SCRIPT: &str = r#"
(function () {
  var pattern = globalThis.__plangent_pattern;
  var flags = globalThis.__plangent_flags;
  var text = globalThis.__plangent_text;
  var regex;
  try {
    regex = new RegExp(pattern, flags);
  } catch (error) {
    return { error: true };
  }
  if (flags.indexOf('g') !== -1) {
    var matches = [];
    for (var match of text.matchAll(regex)) {
      matches.push({ text: match[0], index: match.index, length: match[0].length });
    }
    return { error: false, matches: matches };
  }
  return { error: false, test: regex.test(text) };
})()
"#;

struct FoundMatch {
    text: String,
    /// Offset in UTF-16 code units, like `match.index` in JavaScript.
    index: usize,
    /// Length in UTF-16 code units, like `match[0].length` in JavaScript.
    length: usize,
}

enum Evaluation {
    /// The pattern does not compile.
    Failed,
    /// Matches of a global pattern.
    Matches(Vec<FoundMatch>),
    /// Result of `test` for a non-global pattern.
    Test(bool),
}

struct Engine {
    context: Context,
}

impl Engine {
    fn new() -> Self {
        Self {
            context: Context::default(),
        }
    }

    fn evaluate(&mut self, pattern: &str, flags: &str, text: &str) -> GitResult<Evaluation> {
        let value = |text: &str| JsValue::from(JsString::from(text));
        let attribute = boa_engine::property::Attribute::all();
        self.context
            .register_global_property(js_string!("__plangent_pattern"), value(pattern), attribute)
            .map_err(engine_error)?;
        self.context
            .register_global_property(js_string!("__plangent_flags"), value(flags), attribute)
            .map_err(engine_error)?;
        self.context
            .register_global_property(js_string!("__plangent_text"), value(text), attribute)
            .map_err(engine_error)?;

        let result = self
            .context
            .eval(Source::from_bytes(SCRIPT))
            .map_err(engine_error)?;
        let object = result.as_object().ok_or_else(|| GitError::Io {
            message: "Commit message engine returned no result".into(),
        })?;
        let failed = object
            .get(js_string!("error"), &mut self.context)
            .ok()
            .and_then(|value| value.as_boolean())
            .unwrap_or(false);
        if failed {
            return Ok(Evaluation::Failed);
        }
        let value = object
            .get(js_string!("matches"), &mut self.context)
            .map_err(engine_error)?;
        if value.is_undefined() {
            let tested = object
                .get(js_string!("test"), &mut self.context)
                .map_err(engine_error)?
                .as_boolean()
                .unwrap_or(false);
            return Ok(Evaluation::Test(tested));
        }
        let array = value.as_object().ok_or_else(|| GitError::Io {
            message: "Commit message engine returned invalid matches".into(),
        })?;
        let length = array
            .get(js_string!("length"), &mut self.context)
            .map_err(engine_error)?
            .as_number()
            .unwrap_or(0.0) as usize;
        let mut matches = Vec::with_capacity(length);
        for index in 0..length {
            let item = array
                .get(index as u32, &mut self.context)
                .map_err(engine_error)?
                .as_object()
                .ok_or_else(|| GitError::Io {
                    message: "Commit message engine returned an invalid match".into(),
                })?;
            let text = item
                .get(js_string!("text"), &mut self.context)
                .map_err(engine_error)?
                .as_string()
                .ok_or_else(|| GitError::Io {
                    message: "Commit message engine returned a non-string match".into(),
                })?
                .to_std_string_escaped();
            let index = item
                .get(js_string!("index"), &mut self.context)
                .map_err(engine_error)?
                .as_number()
                .ok_or_else(|| GitError::Io {
                    message: "Commit message engine returned a non-numeric index".into(),
                })? as usize;
            let length = item
                .get(js_string!("length"), &mut self.context)
                .map_err(engine_error)?
                .as_number()
                .ok_or_else(|| GitError::Io {
                    message: "Commit message engine returned a non-numeric length".into(),
                })? as usize;
            matches.push(FoundMatch {
                text,
                index,
                length,
            });
        }
        Ok(Evaluation::Matches(matches))
    }

    /// All matches of a forbidden pattern: `gim` flags and `matchAll`.
    fn forbidden_matches(&mut self, pattern: &str, text: &str) -> GitResult<Vec<FoundMatch>> {
        match self.evaluate(pattern, "gim", text)? {
            Evaluation::Matches(matches) => Ok(matches),
            Evaluation::Failed => Err(GitError::invalid_input(format!(
                "Invalid regular expression: {pattern}"
            ))),
            Evaluation::Test(_) => Err(GitError::Io {
                message: "Commit message engine returned no matches for a global pattern".into(),
            }),
        }
    }

    /// The format check: `new RegExp(pattern).test(message)` without flags.
    fn format_matches(&mut self, pattern: &str, text: &str) -> GitResult<bool> {
        match self.evaluate(pattern, "", text)? {
            Evaluation::Test(tested) => Ok(tested),
            Evaluation::Failed => Err(GitError::invalid_input(format!(
                "Invalid regular expression: {pattern}"
            ))),
            Evaluation::Matches(_) => Err(GitError::Io {
                message: "Commit message engine returned matches for a non-global pattern".into(),
            }),
        }
    }
}

fn engine_error(error: impl std::fmt::Display) -> GitError {
    GitError::Io {
        message: format!("Commit message engine failed: {error}"),
    }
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
    let mut engine = Engine::new();
    let raw_violations = validate(&raw, settings, &mut engine)?;

    let mut without_format = settings.clone();
    without_format.commit_pattern.clear();
    let added_violations: Vec<CommitViolation> = validate(&message, &without_format, &mut engine)?
        .into_iter()
        .filter(|item| {
            !raw_violations
                .iter()
                .any(|existing| existing.pattern == item.pattern && existing.text == item.text)
        })
        .collect();

    let cleaned = clean(&raw, &settings.forbidden_patterns, &mut engine)?;
    let mut cleaned_coauthors = Vec::new();
    if include_coauthors {
        for author in &input.coauthors {
            let trailer = format!("Co-authored-by: {} <{}>", author.name, author.email);
            if validate(&trailer, &without_format, &mut engine)?.is_empty() {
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

fn validate(
    message: &str,
    settings: &CommitMessageSettings,
    engine: &mut Engine,
) -> GitResult<Vec<CommitViolation>> {
    let units: Vec<u16> = message.encode_utf16().collect();
    let mut violations = Vec::new();
    for pattern in &settings.forbidden_patterns {
        for found in engine.forbidden_matches(pattern, message)? {
            violations.push(CommitViolation {
                kind: ViolationKind::Forbidden,
                severity: ViolationSeverity::Error,
                line: line_at(&units, found.index) as u32,
                text: found.text,
                pattern: pattern.clone(),
            });
        }
    }
    if !settings.commit_pattern.is_empty()
        && !engine.format_matches(&settings.commit_pattern, message)?
    {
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
fn clean(message: &str, forbidden_patterns: &[String], engine: &mut Engine) -> GitResult<String> {
    let text = remove_coauthor_trailers(message);
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut removed: HashSet<usize> = HashSet::new();
    for pattern in forbidden_patterns {
        for found in engine.forbidden_matches(pattern, &text)? {
            let start = line_index(&units, found.index);
            let end = line_index(&units, found.index + found.length);
            for line in start..=end {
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

/// 1-based line of a UTF-16 offset.
fn line_at(units: &[u16], index: usize) -> usize {
    let end = index.min(units.len());
    1 + units[..end].iter().filter(|unit| **unit == 0x000A).count()
}

/// 0-based line of a UTF-16 offset.
fn line_index(units: &[u16], index: usize) -> usize {
    line_at(units, index) - 1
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
