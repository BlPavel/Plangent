# Commit-message regular-expression reference

The server checks commit messages with JavaScript regular expressions:

- a forbidden pattern runs with the `gim` flags and `matchAll`;
- the team format pattern runs with `new RegExp(pattern)` and `test`, without
  flags.

The reference in `expected.json` was produced by `generate.mjs`:

| Field | Value |
| --- | --- |
| Node.js | v22.14.0 |
| V8 | 12.4.254.21-node.22 |
| Platform | win32-x64 |
| Date | 2026-11-25 |
| Cases | 34 |

`corpus.json` covers the default settings templates, lookbehind, named groups
and named backreferences, `\p{…}` with and without the `u` flag, `gim` matches
and flagless format checks, invalid templates, empty and multiline matches,
CRLF, and non-BMP characters before a match.

## Result

The historical compatibility test in `../../commit_message_regex.rs` uses
`boa_engine` 0.22.0 (`annex-b`, default features disabled) and compared every
case with the Node.js reference: 34 of 34 matched. Compilation errors, match
texts, UTF-16 indices, violation line numbers and the result of line-by-line
cleaning are identical. The summary is in `comparison.json`.

The production commit-message rules now use the shared Rust `regex` contract
(`plangent_utils::regex::PatternFlags`), matching the Git settings validator.

## Regenerating

```sh
node server/plangent-git/tests/fixtures/commit-regex/generate.mjs
cargo test --locked --manifest-path server/Cargo.toml -p plangent-git --test commit_message_regex
```

`expected.json` records the Node.js and V8 versions it was generated with; the
test refuses a different Node.js version so a stale reference stays visible.
