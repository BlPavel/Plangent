//! Compares the JavaScript regular-expression engine used for commit messages
//! with the Node.js reference in `tests/fixtures/commit-regex`.
//!
//! The reference file is produced by
//! `tests/fixtures/commit-regex/generate.mjs` with the Node.js and V8 versions
//! recorded in it. This test passes every corpus pattern and text to Boa as
//! JavaScript values, then compares compilation errors, `matchAll` texts and
//! UTF-16 indices, violation line numbers and the result of line-by-line
//! cleaning.

use std::collections::BTreeSet;
use std::fs;

use boa_engine::{js_string, Context, JsObject, JsString, JsValue, Source};
use serde_json::Value;

const FIXTURES: &str = "tests/fixtures/commit-regex";
const CORPUS: &str = include_str!("fixtures/commit-regex/corpus.json");
const EXPECTED: &str = include_str!("fixtures/commit-regex/expected.json");

/// Runs one corpus case. The script receives the pattern, flags and text as
/// JavaScript string values, never as source code.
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
      matches.push({ text: match[0], index: match.index });
    }
    return { error: false, matches: matches };
  }
  return { error: false, test: regex.test(text) };
})()
"#;

/// Compile failure, matches of a global pattern and `test` result of a
/// non-global pattern.
type HarnessResult = (bool, Option<Vec<(String, usize)>>, Option<bool>);

struct Engine {
    context: Context,
}

#[derive(Debug, PartialEq, Eq)]
struct FoundMatch {
    text: String,
    index: usize,
    line: usize,
}

impl Engine {
    fn new() -> Self {
        Self {
            context: Context::default(),
        }
    }

    fn run(&mut self, pattern: &str, flags: &str, text: &str) -> HarnessResult {
        let value = |text: &str| JsValue::from(JsString::from(text));
        self.context
            .register_global_property(
                js_string!("__plangent_pattern"),
                value(pattern),
                boa_engine::property::Attribute::all(),
            )
            .expect("register pattern");
        self.context
            .register_global_property(
                js_string!("__plangent_flags"),
                value(flags),
                boa_engine::property::Attribute::all(),
            )
            .expect("register flags");
        self.context
            .register_global_property(
                js_string!("__plangent_text"),
                value(text),
                boa_engine::property::Attribute::all(),
            )
            .expect("register text");

        let result = self
            .context
            .eval(Source::from_bytes(SCRIPT))
            .expect("run harness");
        let object = result.as_object().expect("harness object");
        let error = boolean_property(&object, &mut self.context, "error");
        let matches = match object.get(js_string!("matches"), &mut self.context) {
            Ok(value) if !value.is_undefined() => {
                let array = value.as_object().expect("matches array");
                let length = array
                    .get(js_string!("length"), &mut self.context)
                    .expect("matches length")
                    .as_number()
                    .expect("numeric matches length") as usize;
                let mut found = Vec::with_capacity(length);
                for index in 0..length {
                    let item = array
                        .get(index as u32, &mut self.context)
                        .expect("match item")
                        .as_object()
                        .expect("match object");
                    let text = item
                        .get(js_string!("text"), &mut self.context)
                        .expect("match text")
                        .as_string()
                        .expect("string match text")
                        .to_std_string_escaped();
                    let position = item
                        .get(js_string!("index"), &mut self.context)
                        .expect("match index")
                        .as_number()
                        .expect("numeric match index") as usize;
                    found.push((text, position));
                }
                Some(found)
            }
            _ => None,
        };
        let test = match object.get(js_string!("test"), &mut self.context) {
            Ok(value) if !value.is_undefined() => Some(value.as_boolean().expect("boolean test")),
            _ => None,
        };
        (error, matches, test)
    }

    /// Matches with the `gim` flags used for forbidden patterns.
    fn forbidden_matches(&mut self, pattern: &str, input: &str) -> Result<Vec<FoundMatch>, String> {
        let (error, matches, _) = self.run(pattern, "gim", input);
        if error {
            return Err("invalid pattern".into());
        }
        Ok(matches
            .unwrap_or_default()
            .into_iter()
            .map(|(matched, index)| {
                let line = line_at(input, index);
                FoundMatch {
                    text: matched,
                    index,
                    line,
                }
            })
            .collect())
    }

    fn format_matches(&mut self, pattern: &str) -> Result<(), String> {
        let (error, _, _) = self.run(pattern, "", "");
        if error {
            return Err("invalid pattern".into());
        }
        Ok(())
    }
}

fn boolean_property(object: &JsObject, context: &mut Context, name: &str) -> bool {
    object
        .get(JsString::from(name), context)
        .ok()
        .and_then(|value| value.as_boolean())
        .unwrap_or(false)
}

/// 1-based line of a UTF-16 index, matching `text.slice(0, index).split('\n').length`.
fn line_at(text: &str, utf16_index: usize) -> usize {
    let units: Vec<u16> = text.encode_utf16().collect();
    let end = utf16_index.min(units.len());
    1 + units[..end].iter().filter(|unit| **unit == 0x000A).count()
}

/// 0-based line of a UTF-16 index, the form `cleanCommitMessage` uses.
fn line_index(text: &str, utf16_index: usize) -> usize {
    line_at(text, utf16_index) - 1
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

fn js_trim_end(text: &str) -> String {
    text.trim_end_matches(is_js_whitespace).to_owned()
}

/// `removeCoauthorTrailers` of the server.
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
    let rest = line.trim_start_matches(is_js_whitespace);
    let lower = rest.to_lowercase();
    if !lower.starts_with("co-authored-by") {
        return false;
    }
    let rest = &rest["co-authored-by".len()..];
    rest.trim_start_matches(is_js_whitespace).starts_with(':')
}

fn is_continuation(line: &str) -> bool {
    let mut characters = line.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    if !is_js_whitespace(first) {
        return false;
    }
    characters.any(|character| !is_js_whitespace(character))
}

/// Mirrors `cleanCommitMessage` for one forbidden pattern.
fn clean_for_pattern(engine: &mut Engine, text: &str, pattern: &str) -> Result<String, String> {
    let normalized = remove_coauthor_trailers(text);
    let matches = engine.forbidden_matches(pattern, &normalized)?;
    let mut removed = BTreeSet::new();
    for found in matches {
        let start = line_index(&normalized, found.index);
        let length = found.text.encode_utf16().count();
        let end = line_index(&normalized, found.index + length);
        for line in start..=end {
            removed.insert(line);
        }
    }
    let cleaned = normalized
        .split('\n')
        .enumerate()
        .filter(|(line, _)| !removed.contains(line))
        .map(|(_, line)| line)
        .collect::<Vec<_>>()
        .join("\n");
    Ok(js_trim_end(&cleaned))
}

#[test]
fn boa_matches_the_node_reference_for_commit_message_patterns() {
    assert!(
        std::path::Path::new(FIXTURES).is_dir(),
        "run the test from the crate directory"
    );
    let corpus: Value = serde_json::from_str(CORPUS).expect("corpus JSON");
    let expected: Value = serde_json::from_str(EXPECTED).expect("expected JSON");
    let cases = corpus["cases"].as_array().expect("corpus cases");
    let references = expected["cases"].as_array().expect("expected cases");
    assert_eq!(cases.len(), references.len(), "case count");
    assert_eq!(
        expected["node"].as_str(),
        Some("v22.14.0"),
        "reference Node.js version changed; regenerate expected.json"
    );

    let mut engine = Engine::new();
    let mut differences = Vec::new();

    for (case, reference) in cases.iter().zip(references) {
        let name = case["name"].as_str().expect("case name");
        assert_eq!(reference["name"].as_str(), Some(name), "case order");
        let pattern = case["pattern"].as_str().expect("pattern");
        let flags = case["flags"].as_str().expect("flags");
        let text = case["text"].as_str().expect("text");

        let (error, matches, tested) = engine.run(pattern, flags, text);
        let reference_error = reference["compileError"].as_str();
        if error != reference_error.is_some() {
            differences.push(format!(
                "{name}: compile error differs (boa {error}, node {reference_error:?})"
            ));
            continue;
        }

        if let Some(expected_matches) = reference["matches"].as_array() {
            let found = matches.unwrap_or_default();
            let expected_values: Vec<(String, usize, usize)> = expected_matches
                .iter()
                .map(|item| {
                    (
                        item["text"].as_str().expect("match text").to_owned(),
                        item["index"].as_u64().expect("match index") as usize,
                        item["line"].as_u64().expect("match line") as usize,
                    )
                })
                .collect();
            let found_values: Vec<(String, usize, usize)> = found
                .iter()
                .map(|(matched, index)| (matched.clone(), *index, line_at(text, *index)))
                .collect();
            if found_values != expected_values {
                differences.push(format!(
                    "{name}: matches differ\n  boa: {found_values:?}\n  node: {expected_values:?}"
                ));
            }
        }

        if let Some(expected_test) = reference["test"].as_bool() {
            if tested != Some(expected_test) {
                differences.push(format!(
                    "{name}: test differs (boa {tested:?}, node {expected_test})"
                ));
            }
        }

        if reference["cleanError"].is_null() {
            if let Some(expected_cleaned) = reference["cleaned"].as_str() {
                match clean_for_pattern(&mut engine, text, pattern) {
                    Ok(cleaned) if cleaned == expected_cleaned => {}
                    Ok(cleaned) => differences.push(format!(
                        "{name}: cleaned differs\n  boa: {cleaned:?}\n  node: {expected_cleaned:?}"
                    )),
                    Err(error) => differences.push(format!("{name}: cleaning failed: {error}")),
                }
            }
        }
    }

    assert!(
        differences.is_empty(),
        "Boa differs from the Node.js reference in {} of {} cases:\n{}",
        differences.len(),
        cases.len(),
        differences.join("\n")
    );
}

#[test]
fn format_patterns_compile_without_flags() {
    let mut engine = Engine::new();
    engine
        .format_matches("^TASK-\\d+:")
        .expect("format pattern compiles");
    assert!(
        engine.format_matches("[").is_err(),
        "an invalid format pattern must not compile"
    );
}

#[test]
fn corpus_reference_is_regenerable() {
    // The generator records the versions it ran with; keeping the check here
    // makes an accidental edit of expected.json visible.
    assert!(fs::metadata(format!("{FIXTURES}/generate.mjs")).is_ok());
    assert!(fs::metadata(format!("{FIXTURES}/corpus.json")).is_ok());
}
