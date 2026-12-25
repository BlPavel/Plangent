# Code review

## Review the change

- Read the task, change description, and developer context when available. Scan the full diff to understand its intent, then inspect the changed paths, relevant callers, contracts, and tests.
- Check whether the change delivers the intended behavior and preserves behavior that callers rely on. Follow the normal path and relevant edge cases, including failures, retries, concurrent operations, and existing data.
- Focus on concrete risks to correctness, compatibility, security, data integrity, and maintainability. Check that tests exercise the changed behavior and would fail if it regressed.
- Verify each finding against the code and identify the input or state that triggers it. Report problems introduced or made worse by the change. Skip formatting and personal style preferences. If missing information prevents a conclusion, ask a focused question.

## Write findings

- Anchor each finding to the line most useful for fixing it. Cover one underlying problem per finding and combine repeated symptoms.
- Aim for two short sentences. Name what breaks, when it breaks, and the practical consequence. Then suggest the smallest viable fix or say what behavior the fix must preserve.
- Lead with the most consequential issues. Phrase optional improvements as suggestions. Use neutral language about the code and add detail only when the author needs it to verify or fix the issue.

Example: Retrying after a timeout can create a duplicate record if the first request completed on the server. Reuse the same idempotency key across retries.