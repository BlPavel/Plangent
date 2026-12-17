//! Cleaning and middle-trimming of command output for agents.
//!
//! Escape codes, carriage-return progress redraws and runs of identical lines
//! carry no information for an agent. Long output keeps the start (what was
//! run, first failures) and, with more room, the end (the summary of almost
//! every test runner and compiler); a marker between the two parts says what
//! was omitted and how to read it with `command_output`.

use std::sync::LazyLock;

use regex::Regex;

const MAX_LINE_CHARS: usize = 2000;

static ANSI_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)")
        .expect("ANSI escape pattern")
});

/// Cleaned output lines and the number of lines dropped by trimming.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrimmedOutput {
    /// Cleaned and possibly trimmed text.
    pub text: String,
    /// Number of original lines represented only by the marker.
    pub omitted_lines: usize,
}

fn repeat_marker(count: usize) -> String {
    format!("[previous line repeated {count} more times]")
}

/// Removes ANSI escapes, carriage-return progress redraws and runs of
/// identical consecutive lines, and trims trailing empty lines.
pub fn clean_output(text: &str) -> Vec<String> {
    let stripped = ANSI_RE.replace_all(text, "");
    let normalized = stripped.replace("\r\n", "\n");
    let lines: Vec<String> = normalized
        .split('\n')
        .map(|line| {
            let visible = if line.contains('\r') {
                line.split('\r')
                    .rfind(|part| !part.is_empty())
                    .unwrap_or("")
                    .to_string()
            } else {
                line.to_string()
            };
            if visible.chars().count() > MAX_LINE_CHARS {
                let prefix: String = visible.chars().take(MAX_LINE_CHARS).collect();
                format!("{prefix} … [line cut]")
            } else {
                visible.trim_end().to_string()
            }
        })
        .collect();

    let mut result: Vec<String> = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let mut next = index;
        while next + 1 < lines.len() && lines[next + 1] == lines[index] {
            next += 1;
        }
        result.push(lines[index].clone());
        if next - index >= 2 {
            result.push(repeat_marker(next - index));
        } else {
            for duplicate in &lines[index + 1..=next] {
                result.push(duplicate.clone());
            }
        }
        index = next + 1;
    }
    while result.last().is_some_and(|line| line.is_empty()) {
        result.pop();
    }
    result
}

/// Trims cleaned output to `max_chars`, keeping the head within a quarter of
/// the budget and the tail within three quarters. `marker` receives the number
/// of omitted lines and is inserted between the two parts.
pub fn trim_output<F>(text: &str, max_chars: usize, marker: F) -> TrimmedOutput
where
    F: Fn(usize) -> String,
{
    let lines = clean_output(text);
    let size: usize = lines.iter().map(|line| line.chars().count() + 1).sum();
    if size <= max_chars {
        return TrimmedOutput {
            text: lines.join("\n"),
            omitted_lines: 0,
        };
    }

    let head_limit = max_chars as f64 * 0.25;
    let tail_limit = max_chars as f64 * 0.75;
    let mut head: Vec<String> = Vec::new();
    let mut tail: Vec<String> = Vec::new();
    let mut head_size = 0usize;
    let mut tail_size = 0usize;
    let mut start = 0usize;
    let mut end = lines.len();

    while start < end {
        let line_len = lines[start].chars().count() + 1;
        if (head_size + line_len) as f64 > head_limit {
            break;
        }
        head_size += line_len;
        head.push(lines[start].clone());
        start += 1;
    }
    while end > start {
        let line_len = lines[end - 1].chars().count() + 1;
        if (tail_size + line_len) as f64 > tail_limit {
            break;
        }
        tail_size += line_len;
        tail.push(lines[end - 1].clone());
        end -= 1;
    }
    tail.reverse();

    let omitted_lines = end - start;
    let mut output = head;
    output.push(marker(omitted_lines));
    output.extend(tail);
    TrimmedOutput {
        text: output.join("\n"),
        omitted_lines,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_progress_redraws_and_repeated_lines_are_removed() {
        let lines = clean_output(
            "\u{1b}[31mFAIL\u{1b}[0m a.test\r\nprogress 10%\rprogress 100%\nsame\nsame\nsame\nsame\nend\n",
        );
        assert_eq!(
            lines,
            vec![
                "FAIL a.test",
                "progress 100%",
                "same",
                "[previous line repeated 3 more times]",
                "end",
            ]
        );
    }

    #[test]
    fn long_lines_and_osc_sequences_are_cleaned() {
        let long = "x".repeat(2500);
        let lines = clean_output(&format!(
            "\u{1b}]8;;https://example.test\u{7}{long}\u{1b}]8;;\u{7}"
        ));
        assert_eq!(lines.len(), 1);
        assert_eq!(
            lines[0].chars().count(),
            2000 + " … [line cut]".chars().count()
        );
        assert!(lines[0].ends_with(" … [line cut]"));
    }

    #[test]
    fn short_output_is_kept_whole() {
        let result = trim_output("a\nb\nc", 100, |_| "cut".to_string());
        assert_eq!(result.text, "a\nb\nc");
        assert_eq!(result.omitted_lines, 0);
    }

    #[test]
    fn long_output_keeps_start_and_mostly_end_with_marker() {
        let text = (0..1000)
            .map(|index| format!("line {index}"))
            .collect::<Vec<_>>()
            .join("\n");
        let result = trim_output(&text, 400, |omitted| format!("[omitted {omitted}]"));
        let lines: Vec<&str> = result.text.split('\n').collect();
        assert_eq!(lines[0], "line 0");
        assert_eq!(lines[lines.len() - 1], "line 999");
        assert!(result.text.chars().count() <= 450);
        assert!(result.omitted_lines > 900);
        let marker = format!("[omitted {}]", result.omitted_lines);
        assert!(lines.contains(&marker.as_str()));
        let marker_index = lines
            .iter()
            .position(|line| *line == marker)
            .expect("marker line");
        let head = marker_index;
        let tail = lines.len() - marker_index - 1;
        assert!(tail > head);
    }
}
