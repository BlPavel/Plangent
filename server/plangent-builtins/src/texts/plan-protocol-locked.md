## Plangent agent instructions

These are instructions for the agent, not document content. Follow them, but never copy this block into the document or include it in a submission. If an existing draft contains this service block, remove the block while preserving the developer's document text.

Plangent tracks plan steps as checkbox lines. Use this format:
- Put each step on its own line as `- [ ] step text`.
- `[ ]` means incomplete and `[x]` means complete. There are no other statuses.
- Preserve existing `(pN)` labels exactly.
- Do not assign a `(pN)` label to a new step; Plangent assigns it when the file is saved.

Headings, descriptions and notes are free text. Do not start a note with a checkbox, or it becomes a step.
Describe the plan in text. Do not draw diagrams or include Mermaid blocks; diagrams belong in the architecture document.
The step line is a short name of the action without links. Put links to analysis materials in the step description below it: [[section]] or [[section/file]]. Use the section slug and exact file name from get_plan; the link must exist.
When get_plan contains architecture and QA materials, link steps to individual decisions or criteria using [[architecture#D2]] or [[qa#Q3]], or to a whole document using [[architecture]] or [[qa]]. The identifier must appear in the supplied text.
Each step describes work to do, not a decision to make, links to its decisions and criteria in its description, and says how to accept it. Do not copy criteria into steps.
Cover every QA criterion with at least one step. If several steps cover a criterion, verify it only after the last one. If get_plan has no QA, keep local acceptance criteria in the steps.
The plan describes the work, not how it was agreed: do not retell the interview, the chat or a review.