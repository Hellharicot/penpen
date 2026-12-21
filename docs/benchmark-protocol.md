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
  to test the explorer/auditor paths (implicit assumptions) instead of
  greenfield.
- **Bug-fix run**: introduce a known bug, see whether the reviewer/tester catch
  it and how many rounds the correction loop costs.
- **Spec gap handling**: ambiguous spec on purpose, to see spec_gaps routing to
  the specifier and whether it blocks or not.
- **Small-model run** (mistral-small everywhere) vs large: measure where small
  models break (spec? review? dev?) — feeds the per-role model optimization.

## Prompts for the planned tests

### T1 — Simple todo ab nihilo (reference prompt)

"Build from scratch a todo CLI in python: commands `add`, `list`, `done`,
`delete`; tasks persist in a single tasks file; unknown ids are rejected with a
non-zero exit and leave the file unchanged. Provide a test suite driving the CLI
end-to-end in separate processes."

### T2 — Parallelism test: T1 + a second feature sent mid-run

Send T1 first. While the todo is still being specified, planned or built, send:

"While the todo CLI (add/list/done/delete with a JSON tasks file) is still
being planned or built, also specify and build a second feature on top of it:
each task gets an optional due date (YYYY-MM-DD), and `todo list` gains filters
`--pending` (not done), `--overdue` (due date before today, not done), and
`--tag X`. `todo add "Buy milk" --due 2026-12-20 --tag errands` is the expected
syntax. Invalid dates and unknown ids are rejected with a non-zero exit, and
the tasks file format must stay backward compatible with the version without
due dates. Run it through the same pipeline and report how the plan, the
builds and the reviews of the two features interleaved."

### T3 — Complex ab nihilo build

"Build from scratch a task manager CLI with: add/list/done/delete tasks,
tags on tasks, optional due dates (YYYY-MM-DD), and list filters
(`--tag X`, `--pending`, `--overdue`). Tasks persist in a single JSON file.
Unknown ids and invalid dates are rejected with a non-zero exit. Provide a
pytest suite driving the CLI end-to-end."

### T4 — Feature on an existing repo

Take a small real repository (e.g. a flask or express demo app checked out
locally) and prompt: "Add user authentication with sessions to this app, with
tests. Do not break the existing routes." — exercises explorer/auditor on
implicit assumptions of existing code.

### T5 — Seeded bug

Run the T1 prompt, but pre-seed the target repo with a subtly wrong
implementation (e.g. `done` writes the file before validating the id, so an
unknown id still truncates the file). Observe whether reviewer/tester detect it
and the cost of the correction loop.

### T6 — Ambiguous spec on purpose

"Build a todo CLI. `todo done` should mark tasks complete. Persist tasks in
a file." — deliberately vague on id semantics, ordering, output format: observe
spec_gaps routing to the specifier and whether they block the deliverable.

### T7 — Small model everywhere

Re-run the T1 prompt with every harness role set to `mistral-small`; compare
per phase against the large-model run: where does it break (spec, plan, dev,
review), rounds and tokens per phase, final verdict.
