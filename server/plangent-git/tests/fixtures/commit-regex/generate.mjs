// Reference results for the commit-message regular expressions.
//
// The server validates commit messages with JavaScript regular expressions:
// forbidden patterns run with `gim` and `matchAll`, the format pattern runs
// without flags. Run this script with the Node.js version recorded in
// expected.json to regenerate the reference after changing the corpus:
//
//   node server/plangent-git/tests/fixtures/commit-regex/generate.mjs
//
// The Rust crate compares its engine with this file in
// `server/plangent-git/tests/commit_message_regex.rs`.

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const directory = path.dirname(fileURLToPath(import.meta.url));
const corpus = JSON.parse(fs.readFileSync(path.join(directory, 'corpus.json'), 'utf8'));

const trailer = /^\s*co-authored-by\s*:/i;

function removeCoauthorTrailers(text) {
  const lines = text.replace(/\r\n?/g, '\n').split('\n');
  let continuation = false;
  return lines.filter(line => {
    if (trailer.test(line)) { continuation = true; return false; }
    if (continuation && /^\s+\S/.test(line)) return false;
    continuation = false;
    return true;
  }).join('\n').trimEnd();
}

function lineAt(text, index) {
  return text.slice(0, index).split('\n').length;
}

// Mirrors cleanCommitMessage for one forbidden pattern.
function clean(text, pattern) {
  const normalized = removeCoauthorTrailers(text);
  const removed = new Set();
  for (const match of normalized.matchAll(new RegExp(pattern, 'gim'))) {
    const start = normalized.slice(0, match.index).split('\n').length - 1;
    const end = normalized.slice(0, match.index + match[0].length).split('\n').length - 1;
    for (let line = start; line <= end; line += 1) removed.add(line);
  }
  return normalized.split('\n').filter((_, line) => !removed.has(line)).join('\n').trimEnd();
}

const cases = corpus.cases.map(testCase => {
  let compileError = null;
  let matches = null;
  let test = null;
  try {
    const regex = new RegExp(testCase.pattern, testCase.flags);
    if (testCase.flags.includes('g')) {
      matches = [...testCase.text.matchAll(regex)].map(match => ({
        text: match[0],
        index: match.index,
        line: lineAt(testCase.text, match.index),
      }));
    } else {
      test = regex.test(testCase.text);
    }
  } catch (error) {
    compileError = String(error);
  }

  let cleanError = null;
  let cleaned = null;
  try {
    cleaned = clean(testCase.text, testCase.pattern);
  } catch (error) {
    cleanError = String(error);
  }

  return { name: testCase.name, compileError, matches, test, cleanError, cleaned };
});

const expected = {
  node: process.version,
  v8: process.versions.v8,
  platform: `${process.platform}-${process.arch}`,
  cases,
};

fs.writeFileSync(path.join(directory, 'expected.json'), `${JSON.stringify(expected, null, 2)}\n`);
console.log(`Generated ${cases.length} cases with Node ${expected.node} / V8 ${expected.v8}`);
