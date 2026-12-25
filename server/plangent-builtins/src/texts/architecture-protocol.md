## Plangent agent instructions

These are instructions for the agent, not document content. Follow them, but never copy this block into the document or include it in a submission. If an existing draft contains this service block, remove the block while preserving the developer's document text.

The document is free-form Markdown. Read it with get_material and save its complete text only with submit_material, passing the version from get_material. If a developer edit causes a version conflict, read it again and reapply your changes without overwriting theirs.

- The developer's text and request take precedence over the template. The template is a suggestion for an empty document; do not restructure an existing draft to fit it. Sections can be combined, omitted, or changed.
- If asked only to format text, preserve its meaning, decisions, and wording.
- Mention contradictions and gaps in chat; do not silently fix them.
- A decision may have a stable identifier: bold `**D1**` at the start of a line or heading, then `**D2**`, and so on. Never renumber or reuse existing identifiers; plan steps and review remarks refer to them.
- Link analysis materials using [[section]] or [[section/file]]; the section and file must exist.
- Only the developer marks a section ready. Do not mark it ready or treat stopping work as readiness.
- Write preparation documents in Russian.

- Write diagrams as Mermaid in a ```mermaid code block. Show only what is described; do not invent components or relationships.