import type { MaterialType } from './index';
import type { LibraryItemType } from '../../../models';

/** Texts and library types of a preparation section; kept free of imports from the library to avoid cycles. */
export interface MaterialKind {
  templateType: LibraryItemType; reviewInstructionType: LibraryItemType; reviewSkillType: LibraryItemType;
  idPrefix: 'D' | 'Q'; title: string; defaultTemplate: string; protocol: string;
  defaultReviewInstruction: string; reviewSkillAuthoring: string;
}

const COMMON_PROTOCOL = (id: 'D' | 'Q', noun: string) => `## Plangent agent instructions

These are instructions for the agent, not document content. Follow them, but never copy this block into the document or include it in a submission. If an existing draft contains this service block, remove the block while preserving the developer's document text.

The document is free-form Markdown. Read it with get_material and save its complete text only with submit_material, passing the version from get_material. If a developer edit causes a version conflict, read it again and reapply your changes without overwriting theirs.

- The developer's text and request take precedence over the template. The template is a suggestion for an empty document; do not restructure an existing draft to fit it. Sections can be combined, omitted, or changed.
- If asked only to format text, preserve its meaning, decisions, and wording.
- Mention contradictions and gaps in chat; do not silently fix them.
- A ${noun} may have a stable identifier: bold \`**${id}1**\` at the start of a line or heading, then \`**${id}2**\`, and so on. Never renumber or reuse existing identifiers; plan steps and review remarks refer to them.
- Link analysis materials using [[section]] or [[section/file]]; the section and file must exist.
- Only the developer marks a section ready. Do not mark it ready or treat stopping work as readiness.
- Write preparation documents in Russian.`;

export const ARCHITECTURE_TEMPLATE = `# How to write an architecture document

Write in Russian for developers who need to understand the target design without reading the implementation. Explain the outcome, the relevant current state, the structure and interactions of the target system, its public contracts, code layout and architectural decisions.

Prefer diagrams and precise contracts over long prose. A diagram should show structure or interaction; a short note should explain only what the diagram cannot express. Leave implementation steps, test strategy and work sequencing to the implementation plan. Do not include private implementation details unless they define an important boundary or guarantee.

Scale the detail to the change, but keep the section order below. Use several design sections when they answer different questions; do not collect the whole design into one long narrative.

## Document structure

1. \`# <Название изменения>\`
2. \`## Цель\`
3. \`## Текущая ситуация\`
4. One or more \`## <Аспект устройства или взаимодействия>\` sections, primarily based on diagrams
5. \`## Контракты\`
6. \`## Файловая структура\`
7. \`## Архитектурные решения\`
8. \`## Открытые вопросы\` — only when unresolved questions remain

Use these Russian headings. Choose meaningful names for the design sections instead of a generic «Архитектура» heading. Add subsections inside «Контракты» when several modules or services have separate public APIs.

## Цель

In one to three sentences, state what capability appears or changes, who uses it and what observable result it provides. Include a scope boundary when it materially shapes the design. Link to requirements or analysis when available. Do not put implementation steps or a list of decisions here.

## Текущая ситуация

Describe only the existing parts that affect the design: current responsibilities, entry points, reusable components, public contracts, dependencies and constraints. State the gap or limitation that requires the change. Verify these facts against the current code and documentation, and link to sources when they define an important constraint.

For a new system or module, state that the corresponding part does not exist and describe the environment and constraints it must fit. If a prototype informs the design, distinguish the prototype, the current implementation and the target design. Keep this section about the present; do not repeat the target diagrams here. Use a small current-state diagram only when existing relationships are difficult to understand without one.

## Design sections: structure and interactions

After «Текущая ситуация», add the sections needed to explain the target design. Each section answers one question and normally contains one focused Mermaid diagram followed by short explanatory text.

Choose sections such as:

| Example heading | Question the section answers |
| --- | --- |
| \`## Устройство модуля\` | Which internal parts exist, what does each own and how do they depend on one another? |
| \`## Потребители\` | Which existing or external consumers use the module or service, and through which entry point or adapter? |
| \`## Взаимодействие с <частью системы>\` | How does the change interact with another module, service, process, runtime or external system? |
| \`## <Название операции>\` | What happens from a trigger to the observable result, including material asynchronous or failure paths? |
| \`## Хранение и состояние\` | Who owns shared or persisted state, and how does it move between parts? |

Use only the sections relevant to the change. A library extraction commonly needs internal structure and consumers. A distributed change commonly needs service boundaries and one or more interaction scenarios. A change spanning UI and server may need the external or user-facing entry point as well as internal calls.

Lead with a diagram whenever the relationship can be drawn. Do not replace a useful diagram with paragraphs listing the same calls or dependencies. In the short text beside it:

- state each part's responsibility and ownership;
- identify new, changed and existing parts where that distinction matters;
- explain invariants, consistency, cancellation, retries, partial failure or other guarantees that the arrows cannot show;
- name the contracts used at the boundaries and refer to their declarations in «Контракты».

Do not repeat every arrow in prose. Split an overloaded diagram at a real boundary, such as a separate operation, process or service, and connect the sections by using the same component and contract names.

### Choose the diagram

| What the reader must understand | Preferred Mermaid form |
| --- | --- |
| Internal module structure and stable dependencies | \`flowchart TD\` or \`flowchart LR\` |
| Consumers, adapters and system boundaries | \`flowchart LR\` |
| Ordered calls, responses, callbacks and asynchronous completion | \`sequenceDiagram\` |
| Conditional paths, recovery and terminal outcomes | \`flowchart TD\` |
| State transitions with explicit lifecycle rules | \`stateDiagram-v2\` |

For dependency arrows, point from the consumer to the provider and label the arrow with the contract, operation or channel. For runtime interactions, name the initiator and end with an observable result. Show failure, cancellation or fallback paths only when they affect the design or its guarantees. Group participants by process, runtime or deployment when that boundary changes the interaction.

Illustrative internal structure:

\`\`\`mermaid
flowchart TD
    API["Публичный API"]
    CORE["Прикладная логика"]
    STORE["Адаптер хранилища"]

    API -->|Вызывает операции| CORE
    CORE -->|Читает и записывает данные| STORE
\`\`\`

Illustrative consumers:

\`\`\`mermaid
flowchart LR
    UI["Существующий клиент"]
    APP["Сервер приложения"]
    API["Публичный API модуля"]
    EXT["Внешний потребитель"]

    UI -->|HTTP-запрос| APP
    APP -->|Вызов контракта| API
    EXT -->|Вызов контракта| API
\`\`\`

Keep labels short, use one level of abstraction within a diagram and use identical names in all diagrams, contracts and the file tree. Preview diagrams when a renderer is available.

## Контракты

Define the public contracts through which consumers use the new or changed parts. For a module, library or service written in a programming language, declare its public API in that language: interfaces, traits, abstract classes, public types, method signatures, request and result types, and relevant errors. For several services or modules, give each its own subsection and public API. Do not substitute pseudocode when the implementation language is known.

Write declarations, not implementations: no method bodies, private helpers, algorithms or framework boilerplate. Include enough referenced DTOs, enums and error types to make the public signatures unambiguous. Use short doc comments for semantics that are not obvious from a signature.

For each significant operation, specify where relevant:

- inputs, outputs and ownership of returned or persisted data;
- preconditions and validation performed at the boundary;
- expected errors and whether the caller can retry;
- asynchronous completion, progress and cancellation;
- idempotency, concurrency, locking or consistency guarantees;
- lifecycle and cleanup when the contract creates a resource.

When the public boundary is HTTP, WebSocket, events, commands or files rather than a language-level API, define the actual routes, methods, event names, payloads, result and error shapes, or schemas. Keep unchanged contracts identifiable by name and source; do not copy a large existing API merely for context.

Illustrative Rust declaration; use the target application's language in a real document:

\`\`\`rust
pub trait Worktrees {
    /// Возвращает зарегистрированные рабочие деревья с путём, HEAD и веткой.
    async fn list(&self, repo: &RepoPath) -> GitResult<Vec<WorktreeInfo>>;

    /// Создаёт worktree и возвращает его фактическое состояние.
    async fn create(
        &self,
        repo: &RepoPath,
        request: CreateWorktree,
    ) -> GitResult<WorktreeInfo>;
}
\`\`\`

The contract section must agree with the diagrams: every significant boundary shown there has a named contract, and every declared public operation has a consumer or a stated purpose.

## Файловая структура

Show the target layout of the affected code after the change in a \`\`\`text tree. Use the same convention as the implementation plan:

- mark new entries \`(новый)\`, changed entries \`(изменён)\`, removed entries \`(удалён)\` and moved entries \`(перенесён из <path>)\`;
- include module entry points, public exports, contracts, implementations, adapters and configuration needed to understand ownership and dependency boundaries;
- show unchanged neighbouring entries only when they help locate the change;
- use paths and names consistent with the design sections and contracts.

The tree explains where responsibilities live; it is not a checklist of implementation steps. Leave detailed test layout and execution order to the plan unless they define a separate architectural boundary.

Example:

\`\`\`text
src/
├── index.ts                       (изменён)
└── links/                         (новый)
    ├── contracts.ts               (новый)
    ├── service.ts                 (новый)
    └── repository.ts              (новый)
\`\`\`

## Архитектурные решения

Record choices that have meaningful alternatives or establish rules the implementation must preserve. Give each decision a stable identifier: **D1**, **D2**, and so on.

For every decision state:

1. what was chosen;
2. why it fits this system;
3. the consequence for boundaries, consumers or implementation;
4. the rejected alternative and trade-off when that explains the choice.

Record approved departures from existing architecture with their rationale. Do not use this section to restate diagrams or to hide unresolved choices: an unresolved choice belongs in «Открытые вопросы».

## Открытые вопросы

Use a numbered list, one question per item, so the developer can answer by number. State what is unknown and which scenario, contract, boundary or decision depends on the answer. Include a recommended option and the consequence of choosing differently when useful. Name the owner or source of confirmation when known. Omit this section when no architectural questions remain.

## Final check

- The sections follow the required order, and each design section answers a distinct question.
- Structure and interactions are shown primarily with diagrams rather than retold in long prose.
- Component, operation and data names match across diagrams, contracts, decisions and the file tree.
- Public APIs are declared in the application's language and contain signatures and semantics, not implementations.
- Every significant consumer and boundary is covered by a diagram and a contract.
- The file tree uses change markers and reflects the stated ownership.
- Architectural decisions are explicit, and unresolved choices appear only in «Открытые вопросы».
- The document contains no implementation sequence or test plan.`;

export const QA_TEMPLATE = `# QA

A flexible outline for an empty document. Combine, omit, or change sections; completeness does not determine readiness. Write the document in Russian.

QA records what must be true at the level of code and tests and resolves ambiguities of the analysis before the plan.

Look in the analysis for ambiguities and constraints it does not state explicitly: boundary values, empty and invalid input, concurrency, access rights, behavior on failure. Record what you find as a proposed clarification or a question, not as an accepted requirement.

A criterion turns a requirement into behavior verifiable by code and tests: condition, action, expected result, boundary, and basis (a link to analysis). When the way to verify it is not obvious, state it on a separate line under the criterion.

**Q1** Condition -> action -> expected result. Basis: [[section]].

Distinguish explicit requirements, proposed clarifications, and open questions. Do not invent behavior absent from the materials; raise ambiguity as a question. Code structure rules belong in architecture, not QA.`;

const ARCHITECTURE_REVIEW = `# Architecture review
1. Check that the document follows the analysis materials and the current code. QA and the plan are not grounds for this review: they depend on the architecture.
2. Check the project's architectural rules: name the exact rule and the dependency that violates it. Explicit exceptions are allowed.
3. Check responsibility and data ownership of the affected components, error handling and concurrent operations where they matter.
4. Check that the document is technical: decisions are justified rather than requirements retold. Text and diagrams agree, component names are uniform, and existing parts are told apart from proposed ones.
5. Look for needless complication and for details that free interpretation would change.
Back every remark with a place of the document (decision id or quote), the code or the requirement, and the consequence. Keep violations apart from matters of taste.`;

const QA_REVIEW = `# QA review
1. Check that every criterion rests on the analysis materials and that no behaviour is invented. Find requirements without a criterion and criteria without a basis.
2. Check that ambiguities are raised as questions and are not decided silently; a strengthening of a requirement needs a decision.
3. Check that criteria agree with each other and with the ready architecture.
4. Check that boundaries, errors and expected results are exact and observable by code and tests.
5. Find implicit constraints the analysis implies but no criterion covers: boundary, empty and invalid input, failures.
Back every remark with a place of the document (criterion id or quote) and the source it conflicts with. Keep violations apart from suggestions.`;

export const MATERIAL_KINDS: Record<MaterialType, MaterialKind> = {
  architecture: {
    templateType: 'architecture-template', reviewInstructionType: 'architecture-review-instruction',
    reviewSkillType: 'architecture-review-skill', idPrefix: 'D', title: 'Архитектура', defaultTemplate: ARCHITECTURE_TEMPLATE,
    protocol: COMMON_PROTOCOL('D', 'decision') + "\n\n- Write diagrams as Mermaid in a ```mermaid code block. Show only what is described; do not invent components or relationships.", defaultReviewInstruction: ARCHITECTURE_REVIEW,
    reviewSkillAuthoring: 'An architecture-review-skill (type "architecture-review-skill") is the developer\'s rules for reviewing the architecture of a task in this project or group: module boundaries, allowed dependencies, ownership conventions. The general checks are given by the global review instruction, so do not repeat them. It is never synced to agent folders; the description is a one-line summary shown in the picker. Do not put an output format in the skill.',
  },
  qa: {
    templateType: 'qa-template', reviewInstructionType: 'qa-review-instruction', reviewSkillType: 'qa-review-skill',
    idPrefix: 'Q', title: 'QA', defaultTemplate: QA_TEMPLATE, protocol: COMMON_PROTOCOL('Q', 'criterion'),
    defaultReviewInstruction: QA_REVIEW,
    reviewSkillAuthoring: 'A qa-review-skill (type "qa-review-skill") is the developer\'s domain rules for reviewing QA criteria of this project or group (for example "dates and times use the user\'s time zone"). The general checks are given by the global review instruction, so do not repeat them. It is never synced to agent folders; the description is a one-line summary shown in the picker. Do not put an output format in the skill.',
  },
};
