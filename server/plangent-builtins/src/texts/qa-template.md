# QA

A flexible outline for an empty document. Combine, omit, or change sections; completeness does not determine readiness. Write the document in Russian.

QA records what must be true at the level of code and tests and resolves ambiguities of the analysis before the plan.

Look in the analysis for ambiguities and constraints it does not state explicitly: boundary values, empty and invalid input, concurrency, access rights, behavior on failure. Record what you find as a proposed clarification or a question, not as an accepted requirement.

A criterion turns a requirement into behavior verifiable by code and tests: condition, action, expected result, boundary, and basis (a link to analysis). When the way to verify it is not obvious, state it on a separate line under the criterion.

**Q1** Condition -> action -> expected result. Basis: [[section]].

Distinguish explicit requirements, proposed clarifications, and open questions. Do not invent behavior absent from the materials; raise ambiguity as a question. Code structure rules belong in architecture, not QA.