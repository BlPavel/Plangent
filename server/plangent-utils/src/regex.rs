//! Validation and compilation of user-supplied regular expressions.

/// Flags of a user-supplied regular expression, shared by validation and matching.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PatternFlags {
    pub case_insensitive: bool,
    pub multi_line: bool,
}

impl PatternFlags {
    /// Flags of `forbidden_patterns`: equivalent to JavaScript `gim`.
    pub const FORBIDDEN: Self = Self {
        case_insensitive: true,
        multi_line: true,
    };

    /// Flags of `commit_pattern`: case-sensitive, `^`/`$` match the whole message.
    pub const COMMIT_PATTERN: Self = Self {
        case_insensitive: false,
        multi_line: false,
    };
}

/// Compiles a user pattern with the standard `regex` crate.
pub fn compile_user_pattern(pattern: &str, flags: PatternFlags) -> Result<regex::Regex, String> {
    regex::RegexBuilder::new(pattern)
        .case_insensitive(flags.case_insensitive)
        .multi_line(flags.multi_line)
        .build()
        .map_err(|error| error.to_string())
}

/// Validates a user pattern without returning the compiled object.
pub fn validate_user_pattern(pattern: &str, flags: PatternFlags) -> Result<(), String> {
    compile_user_pattern(pattern, flags).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::{compile_user_pattern, validate_user_pattern, PatternFlags};

    const FORBIDDEN_PATTERNS: [&str; 4] = [
        r"^Co-Authored-By:.*(Claude|anthropic)",
        r"noreply@anthropic\.com",
        r"Generated with \[?Claude Code",
        "🤖 Generated with",
    ];

    #[test]
    fn accepts_built_in_forbidden_patterns() {
        let flags = PatternFlags {
            case_insensitive: true,
            multi_line: true,
        };
        for pattern in FORBIDDEN_PATTERNS {
            assert!(
                validate_user_pattern(pattern, flags).is_ok(),
                "built-in pattern must compile: {pattern}"
            );
        }
    }

    #[test]
    fn rejects_invalid_patterns() {
        for pattern in ["[", "(unclosed", "*invalid", "\\"] {
            let error = validate_user_pattern(pattern, PatternFlags::default())
                .expect_err("invalid pattern must be rejected");
            assert!(!error.is_empty(), "error message must not be empty");
            assert!(compile_user_pattern(pattern, PatternFlags::default()).is_err());
        }
    }

    #[test]
    fn accepts_empty_pattern() {
        let compiled = compile_user_pattern("", PatternFlags::default()).unwrap();
        assert!(compiled.is_match("anything"));
        assert!(validate_user_pattern("", PatternFlags::default()).is_ok());
    }

    #[test]
    fn applies_case_insensitive_flag() {
        let insensitive = compile_user_pattern(
            "^custom credit:",
            PatternFlags {
                case_insensitive: true,
                multi_line: false,
            },
        )
        .unwrap();
        assert!(insensitive.is_match("Custom Credit: robot"));

        let sensitive = compile_user_pattern(
            "^custom credit:",
            PatternFlags {
                case_insensitive: false,
                multi_line: false,
            },
        )
        .unwrap();
        assert!(!sensitive.is_match("Custom Credit: robot"));
    }

    #[test]
    fn applies_multi_line_flag() {
        let multiline = compile_user_pattern(
            r"^TASK-\d+:",
            PatternFlags {
                case_insensitive: false,
                multi_line: true,
            },
        )
        .unwrap();
        assert!(multiline.is_match("Fix\nTASK-12: body"));

        let single_line = compile_user_pattern(
            r"^TASK-\d+:",
            PatternFlags {
                case_insensitive: false,
                multi_line: false,
            },
        )
        .unwrap();
        assert!(!single_line.is_match("Fix\nTASK-12: body"));
    }

    #[test]
    fn accepts_inline_rust_flags_and_rejects_lookaround() {
        assert!(compile_user_pattern("(?i)^fix", PatternFlags::COMMIT_PATTERN).is_ok());
        assert!(validate_user_pattern("(?<=TASK-)\\d+", PatternFlags::FORBIDDEN).is_err());
    }

    #[test]
    fn shared_flag_presets_match_the_consumers() {
        assert_eq!(
            PatternFlags::FORBIDDEN,
            PatternFlags {
                case_insensitive: true,
                multi_line: true,
            }
        );
        assert_eq!(
            PatternFlags::COMMIT_PATTERN,
            PatternFlags {
                case_insensitive: false,
                multi_line: false,
            }
        );
    }

    #[test]
    fn matches_built_in_forbidden_patterns() {
        let flags = PatternFlags {
            case_insensitive: true,
            multi_line: true,
        };
        for (pattern, text) in [
            (
                FORBIDDEN_PATTERNS[0],
                "Co-Authored-By: Claude <noreply@example.com>",
            ),
            (FORBIDDEN_PATTERNS[1], "noreply@anthropic.com"),
            (FORBIDDEN_PATTERNS[2], "Generated with Claude Code"),
            (FORBIDDEN_PATTERNS[2], "Generated with [Claude Code]"),
            (FORBIDDEN_PATTERNS[3], "🤖 Generated with Claude Code"),
        ] {
            let compiled = compile_user_pattern(pattern, flags).unwrap();
            assert!(compiled.is_match(text), "{pattern} must match {text}");
        }
    }
}
