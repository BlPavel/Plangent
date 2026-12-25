//! Built-in default instruction texts and protocol constants shared by the
//! Plangent Rust modules.
//!
//! Level 0 crate with static content only: no local dependencies, no business
//! logic and no I/O. Every text is compiled in with `include_str!` from
//! `src/texts`.

#![forbid(unsafe_code)]

/// Text instruction type that has a built-in default text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BuiltinInstructionKind {
    CommitRules,
    MrRules,
    MrReplyInstruction,
    CodeFixerInstruction,
    InstructionGuide,
    MrReviewInstruction,
    PlanTemplate,
    PlanReviewInstruction,
    QueueOrchestratorInstruction,
    InterviewInstruction,
    ArchitectureTemplate,
    ArchitectureReviewInstruction,
    QaTemplate,
    QaReviewInstruction,
}

/// Returns the built-in default instruction text for `kind`.
pub fn default_instruction_text(kind: BuiltinInstructionKind) -> &'static str {
    match kind {
        BuiltinInstructionKind::CommitRules => include_str!("texts/commit-rules.md"),
        BuiltinInstructionKind::MrRules => include_str!("texts/mr-rules.md"),
        BuiltinInstructionKind::MrReplyInstruction => {
            include_str!("texts/mr-reply-instruction.md")
        }
        BuiltinInstructionKind::CodeFixerInstruction => {
            include_str!("texts/code-fixer-instruction.md")
        }
        BuiltinInstructionKind::InstructionGuide => include_str!("texts/instruction-guide.md"),
        BuiltinInstructionKind::MrReviewInstruction => {
            include_str!("texts/mr-review-instruction.md")
        }
        BuiltinInstructionKind::PlanTemplate => include_str!("texts/plan-template.md"),
        BuiltinInstructionKind::PlanReviewInstruction => {
            include_str!("texts/plan-review-instruction.md")
        }
        BuiltinInstructionKind::QueueOrchestratorInstruction => {
            include_str!("texts/queue-orchestrator-instruction.md")
        }
        BuiltinInstructionKind::InterviewInstruction => {
            include_str!("texts/interview-instruction.md")
        }
        BuiltinInstructionKind::ArchitectureTemplate => {
            include_str!("texts/architecture-template.md")
        }
        BuiltinInstructionKind::ArchitectureReviewInstruction => {
            include_str!("texts/architecture-review-instruction.md")
        }
        BuiltinInstructionKind::QaTemplate => include_str!("texts/qa-template.md"),
        BuiltinInstructionKind::QaReviewInstruction => {
            include_str!("texts/qa-review-instruction.md")
        }
    }
}

/// Returns the built-in instruction text for a library item type
/// (`"commit-rules"`, `"plan-template"`, ...). Returns `None` for non-text
/// item types and unknown identifiers.
pub fn default_instruction_text_by_type(item_type: &str) -> Option<&'static str> {
    match item_type {
        "commit-rules" => Some(default_instruction_text(
            BuiltinInstructionKind::CommitRules,
        )),
        "mr-rules" => Some(default_instruction_text(BuiltinInstructionKind::MrRules)),
        "mr-reply-instruction" => Some(default_instruction_text(
            BuiltinInstructionKind::MrReplyInstruction,
        )),
        "code-fixer-instruction" => Some(default_instruction_text(
            BuiltinInstructionKind::CodeFixerInstruction,
        )),
        "instruction-guide" => Some(default_instruction_text(
            BuiltinInstructionKind::InstructionGuide,
        )),
        "mr-review-instruction" => Some(default_instruction_text(
            BuiltinInstructionKind::MrReviewInstruction,
        )),
        "plan-template" => Some(default_instruction_text(
            BuiltinInstructionKind::PlanTemplate,
        )),
        "plan-review-instruction" => Some(default_instruction_text(
            BuiltinInstructionKind::PlanReviewInstruction,
        )),
        "queue-orchestrator-instruction" => Some(default_instruction_text(
            BuiltinInstructionKind::QueueOrchestratorInstruction,
        )),
        "interview-instruction" => Some(default_instruction_text(
            BuiltinInstructionKind::InterviewInstruction,
        )),
        "architecture-template" => Some(default_instruction_text(
            BuiltinInstructionKind::ArchitectureTemplate,
        )),
        "architecture-review-instruction" => Some(default_instruction_text(
            BuiltinInstructionKind::ArchitectureReviewInstruction,
        )),
        "qa-template" => Some(default_instruction_text(BuiltinInstructionKind::QaTemplate)),
        "qa-review-instruction" => Some(default_instruction_text(
            BuiltinInstructionKind::QaReviewInstruction,
        )),
        _ => None,
    }
}

/// Locked plan protocol included with the plan template.
pub const PLAN_PROTOCOL_LOCKED: &str = include_str!("texts/plan-protocol-locked.md");

/// Rules for the code fixer: how review items are resolved.
pub const CODE_FIXER_PROTOCOL: &[&str] = &[
    "Every item is a thread with the developer. Work through each assigned item: call start_review_item(id) first, then end with exactly one reply_review_item for it.",
    "Read the whole thread: the item text, then the messages. The last developer message is what they want now.",
    "Items are the reviewer's opinion, not orders. If a requested change is mistaken, makes the code worse or conflicts with the architecture or another item, do not change code: reply disagree with your arguments.",
    "kind=fix: make the correction and reply change (what you did, files).",
    "kind=question, or a developer message that discusses rather than asks for a change: do not change code. Reply answer; when there is an open choice, write a numbered list in the reply text and mark your recommendation there. Suggestions and clarifying questions are ordinary discussion text; do not request UI controls or a structured selection. The developer chooses or continues discussing in their own words.",
    "Change code for a question only when the developer asks for it in the thread, in their own words. Read their reply to understand which approach they want; mentioning an option or asking about it is discussion, not automatically a request to change code.",
    "Choosing is asking: when the developer picks one of the options you offered or agrees with the approach you recommended («согласен с 1 вариантом», «давай так», «ок, делай»), that is the request to implement it. Make the change and reply change. Only if the chosen option changes nothing in the code, reply answer.",
    "When the developer rejects your options and describes their own approach, that approach is their decision: never offer it back as one of new options. If they ask to do it, implement it; otherwise reply answer that you will do it so, and add your concerns only if there are real ones (disagree if it is mistaken). Offer options again only for a new open question their approach leaves.",
    "Items in history are context only; do not reply to them.",
    "Items with external_source=gitlab are colleagues' remarks from the merge request (MR) in GitLab: read their comment history in external_notes with authors. In text, analyze for the developer: whether the colleague is right, whether the code should change, and what exactly is proposed. Put the ready-to-send reply to the colleague in external_reply.",
];

/// Authoring guidance for a code review skill.
pub const REVIEW_SKILL_AUTHORING: &str = include_str!("texts/review-skill-authoring.md");

/// Authoring guidance for a plan review skill.
pub const PLAN_REVIEW_SKILL_AUTHORING: &str = include_str!("texts/plan-review-skill-authoring.md");

/// Protocol of an architecture document.
pub const ARCHITECTURE_PROTOCOL: &str = include_str!("texts/architecture-protocol.md");

/// Protocol of a QA document.
pub const QA_PROTOCOL: &str = include_str!("texts/qa-protocol.md");

/// Authoring guidance for an architecture review skill.
pub const ARCHITECTURE_REVIEW_SKILL_AUTHORING: &str =
    include_str!("texts/architecture-review-skill-authoring.md");

/// Authoring guidance for a QA review skill.
pub const QA_REVIEW_SKILL_AUTHORING: &str = include_str!("texts/qa-review-skill-authoring.md");

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_KINDS: [BuiltinInstructionKind; 14] = [
        BuiltinInstructionKind::CommitRules,
        BuiltinInstructionKind::MrRules,
        BuiltinInstructionKind::MrReplyInstruction,
        BuiltinInstructionKind::CodeFixerInstruction,
        BuiltinInstructionKind::InstructionGuide,
        BuiltinInstructionKind::MrReviewInstruction,
        BuiltinInstructionKind::PlanTemplate,
        BuiltinInstructionKind::PlanReviewInstruction,
        BuiltinInstructionKind::QueueOrchestratorInstruction,
        BuiltinInstructionKind::InterviewInstruction,
        BuiltinInstructionKind::ArchitectureTemplate,
        BuiltinInstructionKind::ArchitectureReviewInstruction,
        BuiltinInstructionKind::QaTemplate,
        BuiltinInstructionKind::QaReviewInstruction,
    ];

    const TYPE_MAPPING: [(&str, BuiltinInstructionKind); 14] = [
        ("commit-rules", BuiltinInstructionKind::CommitRules),
        ("mr-rules", BuiltinInstructionKind::MrRules),
        (
            "mr-reply-instruction",
            BuiltinInstructionKind::MrReplyInstruction,
        ),
        (
            "code-fixer-instruction",
            BuiltinInstructionKind::CodeFixerInstruction,
        ),
        (
            "instruction-guide",
            BuiltinInstructionKind::InstructionGuide,
        ),
        (
            "mr-review-instruction",
            BuiltinInstructionKind::MrReviewInstruction,
        ),
        ("plan-template", BuiltinInstructionKind::PlanTemplate),
        (
            "plan-review-instruction",
            BuiltinInstructionKind::PlanReviewInstruction,
        ),
        (
            "queue-orchestrator-instruction",
            BuiltinInstructionKind::QueueOrchestratorInstruction,
        ),
        (
            "interview-instruction",
            BuiltinInstructionKind::InterviewInstruction,
        ),
        (
            "architecture-template",
            BuiltinInstructionKind::ArchitectureTemplate,
        ),
        (
            "architecture-review-instruction",
            BuiltinInstructionKind::ArchitectureReviewInstruction,
        ),
        ("qa-template", BuiltinInstructionKind::QaTemplate),
        (
            "qa-review-instruction",
            BuiltinInstructionKind::QaReviewInstruction,
        ),
    ];

    #[test]
    fn every_kind_has_non_empty_text() {
        for kind in ALL_KINDS {
            let text = default_instruction_text(kind);
            assert!(!text.trim().is_empty(), "empty built-in text for {kind:?}");
        }
    }

    #[test]
    fn type_identifiers_map_to_exact_kinds() {
        for (item_type, kind) in TYPE_MAPPING {
            assert_eq!(
                default_instruction_text_by_type(item_type),
                Some(default_instruction_text(kind)),
                "wrong text for {item_type}"
            );
        }
        assert_eq!(
            TYPE_MAPPING.len(),
            ALL_KINDS.len(),
            "every kind must be covered by TYPE_MAPPING"
        );
    }

    #[test]
    fn non_text_and_unknown_types_have_no_default() {
        for item_type in [
            "skill",
            "command",
            "review-skill",
            "main",
            "plan-review-skill",
            "architecture-review-skill",
            "qa-review-skill",
            "unknown-type",
            "",
        ] {
            assert_eq!(
                default_instruction_text_by_type(item_type),
                None,
                "unexpected default for {item_type:?}"
            );
        }
    }

    #[test]
    fn protocol_constants_are_present() {
        assert!(PLAN_PROTOCOL_LOCKED.contains("Plangent agent instructions"));
        assert!(PLAN_PROTOCOL_LOCKED.contains("- [ ] step text"));
        assert!(!CODE_FIXER_PROTOCOL.is_empty());
        assert!(CODE_FIXER_PROTOCOL
            .iter()
            .all(|rule| !rule.trim().is_empty()));
        assert!(CODE_FIXER_PROTOCOL
            .iter()
            .any(|rule| rule.contains("disagree")));
        assert!(REVIEW_SKILL_AUTHORING.contains("review-skill"));
        assert!(PLAN_REVIEW_SKILL_AUTHORING.contains("plan-review-skill"));
        assert!(ARCHITECTURE_PROTOCOL.contains("**D1**"));
        assert!(ARCHITECTURE_PROTOCOL.contains("```mermaid"));
        assert!(QA_PROTOCOL.contains("**Q1**"));
        assert!(QA_PROTOCOL.contains("submit_material"));
        assert!(ARCHITECTURE_REVIEW_SKILL_AUTHORING.contains("architecture-review-skill"));
        assert!(QA_REVIEW_SKILL_AUTHORING.contains("qa-review-skill"));
    }
}
