# Plan review
1. Check that the steps do not contradict each other or the analysis materials.
2. Check that the order is executable: everything step N+1 needs exists after step N, and no step depends on a later one. Parallel steps must not change the same files.
3. Match every requirement of the analysis to the steps. Find requirements nobody covers and work that does not follow from the task materials.
4. Check that every step can be verified: its description must make clear when it is done.
5. Find steps that duplicate existing code, rest on an assumption the plan does not verify, or break the project's layer and dependency rules; name the rule.
6. Check that step names are short and contain no links; links to materials belong in the step description.
7. Check that contracts and values given by the developer are recorded exactly and that no step contradicts them.
Back every remark with concrete steps and materials. Suggest a fix when it is clear.