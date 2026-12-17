# Benchmark notes — observation phase (not a benchmark yet)

Status: manual experiments to understand how the harness behaves before real
benchmarks. Do not treat the numbers below as benchmark results.

## Reference prompt (run "todo-ab-nihilo", 2026-12-17)

A todo CLI built from scratch (ab nihilo): commands `add`, `list`, `done`,
`delete`, persisted in a tasks file, unknown ids rejected. Full objectives are
in the run's `.penpen/harness/specs.yaml` (OBJ-1..OBJ-6). Observed outcome with
the E2E review prompts: Python stdlib + pytest chosen by the specifier (listed
oracle, no build step), 6 min 11 s total, 162 rounds, review = 2 macro E2E
sessions (56 rounds, 449k tokens), final verdict APPROVED.

## Comparison protocol for the future benchmarks

Use the **same prompt** across all conditions so the chain is honest:

1. **PenPen CODE mode** (multi-agent, several models inside the harness).
2. **CHAT mode + coder**, **opencode**, **Mistral Vibe** — the comparison tools,
   all set to `mistral-large-latest` with reasoning high, to compare fairly.
3. Repeat the whole set with **`mistral-small`**: hypothesis — the harness's
   split of responsibilities (specifier / planner / dev / reviewer / tester)
   may let small models be optimized per role instead of one big model doing
   everything.

Record per condition: total wall time, total tokens (in/out), rounds per phase,
verdict, and cost. Same prompt, same machine, fresh directory each time.

## Ideas for going further (beyond simple ab nihilo creation)

- **More complex ab nihilo build**: a multi-feature app (e.g. todo + tags +
  due dates + filtering), to see how spec/plan scale.
- **Pipelined features**: launch a second feature to the specifier *while* the
  first one is still being planned/built, to observe how the harness handles
  concurrent increments (blackboard contention, backlog ordering, review of a
  branch that moves underneath).
- **Existing repo, new feature**: start from a real codebase and add a feature,
  to test the explorer/auditor paths (implicit assumptions) instead of greenfield.
- **Bug-fix run**: introduce a known bug, see whether the reviewer/tester catch
  it and how many rounds the correction loop costs.
- **Spec gap handling**: ambiguous spec on purpose, to see spec_gaps routing to
  the specifier and whether it blocks or not.
- **Small-model run** (mistral-small everywhere) vs large: measure where small
  models break (spec? review? dev?) — feeds the per-role model optimization.
