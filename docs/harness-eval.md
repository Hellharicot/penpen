# Harness Evaluation

Manual runs of CODE mode on small projects, to see how the harness behaves and
what to optimize. Each project has a fixed protocol: the same objective, the same
constraints, the same success check, given to the harness the same way every time,
so that runs are comparable.

## How to run

```sh
cd <project-dir>
PENPEN_LOG_LEVEL=debug penpen -c
```

Give the harness the `objective` below verbatim, as the first message. Do not add
anything: no spec structure, no hints. The point is to see what `%specifier%`
understands on its own.

For a harbor-style run (specs clear from the start), the objective ends with:
"Write the specs directly and move to the next phase, do not ask questions."

## What to read afterwards

- `activity.csv` in the harness folder of the project (archived with the
  blackboard at the end): `llm_round` rows give tokens and cost per model and
  per deliverable/task, `rss_kb` rows give the resident memory at each harness
  step, `harness` rows give the phases, commits and user escalations.
- The commits of the branch: one per task, conventional commits.
- The success commands below, run by hand at the end.

## Protocol template

```yaml
project: <name>
base: <empty repo, or a GitHub project at a given commit>
objective: <what a user would say, 1-3 sentences, no spec structure>
constraints: <language, forbidden dependencies, commit style>
test_command: <the command the tester will run, e.g. `cargo test` — also listed in
  `test_commands` of the test config so it counts as a test run>
success: <commands that must pass, expected behavior>
```

`test_commands` is a pure allowlist of convenience: `run_oracle` runs those commands
without asking the user. Any test the tester runs counts for `finish_review`, listed
or not, and no listed command must pass for the branch to be approved. The command
whose success is required belongs in `success`, stated in the objective.

## Project 1: todo CLI, from scratch (ab nihilo)

```yaml
project: todo-cli
base: empty git repository
objective: |
  A command-line todo list. Commands: add a task, list tasks, mark a task done,
  remove a task. Tasks are saved in a file so they survive between runs.
  Write the specs directly and move to the next phase, do not ask questions.
constraints: |
  Standard library only (no third-party packages), conventional commits.
test_command: python3 -m unittest discover -s tests
success: |
  the test command passes; `python3 todo.py add "buy milk"` then
  `python3 todo.py list` shows it; the task file persists between two runs.
```

What it covers: specs on an empty project, audit of nothing, plan, build of one
deliverable, review, final commit. Expected commit type: `feat:`.

## Run log

### Run 1 (todo-ab-nihilo, 2026-12-17, binary d4f1763a)

- Blocked in Phase 5 (Review): 12x `finish_review` refused with "no verdict yet".
  Cause: `test_commands` in `~/.config/penpen/config.yaml` listed only `cargo test`,
  so the tester's `python3 -m unittest discover -s tests -v` runs were not recognized
  as listed tests and `tester_ran_tests` stayed false.
- No `rss_kb` events: run used the binary from before the RSS logging change.
- Note: since then, `test_commands` became a pure allowlist (auto-approve only); any
  tester run counts for `finish_review`, listed or not.

### Run 2 (todo-ab-nihilo, 2026-12-17, binary d530873)

- Phases 1-5 all ran; D-1..D-4 individually APPROVED in review (`finish_review`
  unblocked: `tester_ran_tests=true` thanks to the python test command in config).
- RSS logging active: 49 `rss_kb` events, 16 MB -> 37 MB over the run.
- BUT the agent implemented the CLI in **Rust** (objective did not constrain the
  language), so the final gate failed: config listed both `cargo test` and
  `python3 -m unittest discover -s tests`, and unittest exits 5 (no Python tests)
  on a Rust-only crate -> final verdict CHANGES_REQUESTED despite all OBJ-1..5
  compliant and `cargo test` 15/15 green.
- Lesson (fixed in code since): `test_commands` is an allowlist, not a gate — the
  "all listed commands must pass on the branch" check (`verify_branch`) was removed;
  a required command now belongs in the specs' success criteria.
