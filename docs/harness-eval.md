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

Activity logs are off by default. To collect the logs described below, enable them in `config.yaml` before the run:

```yaml
code:
  activity_log: true
```

Give the harness the `objective` below verbatim, as the first message. Do not add
anything: no spec structure, no hints. The point is to see what `_specifier`
understands on its own.

For a harbor-style run (specs clear from the start), the objective ends with:
"Write the specs directly and move to the next phase, do not ask questions."

## What to read afterwards

- `logs.csv` in the harness folder of the project (archived with the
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

### Run 2 audit (2026-12-17, 31.5 min, 17:03:34 -> 17:35:05)

Totals: 604 llm rounds, 5.4M input tokens (87% cached), 98k output, **$0.459**.
RSS grew monotonically 15.8 -> 36.7 MB over 50 `rss_kb` events, no spike: fine.

| phase | duration | rounds | cost | share of cost |
| ----- | -------- | ------ | ---- | ------------- |
| 1 Spec | 1.1 min | 45 | $0.014 | 3% |
| 3 Plan | 2.3 min | 85 | $0.073 | 16% |
| 4 Exec | 14.1 min | 189 | $0.160 | 35% |
| 5 Review | 25.9 min (overlaps Exec) | 285 | $0.213 | 46% |

Models: mistral-large 140 rounds / $0.318, mistral-small 464 rounds / $0.141.

Findings:

- **Review is the expensive phase**: 46% of cost, 47% of rounds. The tester alone
  is 248 rounds (41% of all rounds), 3.2M tokens, $0.103, spread over 9 short
  `ask_tester` sessions (0-2.7 min each).
- **Wasted tester rounds**: 42 of the tester's tool results are policy denials
  (`sed`, `rm`, `mkdir`, `env`, shell variables, absolute paths outside the
  throwaway copy, `cargo` not allowed there, "may only add tests") — ~17% of its
  rounds end in a refusal. The explorer also burns 39 denied reads in Spec/Plan
  (dotfiles, `.penpen/`, outside-project paths), which is expected but noisy.
- **Two `finish_review` refusals at 17:22** ("no listed test", "listed command
  fails on the branch"): the old gate, fixed in ce2965c — this run used binary
  d530873. Final verdict CHANGES_REQUESTED for the same reason (python unittest
  exit 5 on a Rust-only crate), also fixed.
- `changed_since_plan` fired for D-2..D-4 (every file differs from the plan):
  the plan assumed a layout the dev did not follow; the outliner re-checked, no
  failure. Informational, not a bug.
- 4 compile errors (exit 101) in Exec: normal dev loop. T-9 reported
  `committed: false` and the harness committed it: by design.
- One product-level observation, not a harness bug: the tester saw
  `failed to save tasks: No such file or directory` when running the binary
  with a tasks file in a non-existent directory.

Optimization candidates, in order:

1. Tester tool description / policy hints: state upfront "no `sed`/`rm`/`mkdir`,
   no shell variables, paths relative to the copy root, `cargo` unavailable" —
   could save ~15-20% of review rounds.
2. Reuse one tester session per review instead of 9 fresh ones: each session
   re-reads the branch copy and specs.
3. Review already overlaps Exec (started 17:09 while Exec ran until 17:21):
   good, keep it.

### Run 2 — review phase, session by session

9 `ask_tester` sessions, 248 tester rounds (41% of all rounds), $0.103. Per session:

| start | dur | rounds | tool calls | policy errors | input tokens |
| ----- | --- | ------ | ---------- | ------------- | ------------ |
| 17:09:23 (D-1) | 1.4m | 39 | 39 | 7 | 416k |
| 17:10:54 (D-1 answer) | 0.1m | 1 | 0 | 0 | 21k |
| 17:12:45 (D-2) | 0.7m | 31 | 30 | 8 | 240k |
| 17:13:29 (D-2 again) | 0.6m | 25 | 25 | 2 | 162k |
| 17:14:08 (D-2 answer) | 0.2m | 1 | 0 | 0 | 11k |
| 17:14:23 (D-2 acceptance) | 0.0m | 2 | 1 | 0 | 4k |
| 17:15:47 (D-3) | 0.9m | 28 | 27 | 2 | 339k |
| 17:18:21 (D-4) | 2.7m | 65 | 64 | 12 | 1600k |
| 17:21:28 (final E2E) | 1.1m | 54 | 53 | 11 | 397k |
| 17:22:48 (final confirm) | 0.1m | 2 | 6 | 0 | 5k |

Reviewer side: 5 reviews, 5-13 rounds each (37 total, $0.11) — not the problem.

What the tester actually did: mostly **micro** tests — one `cargo test --test
delete_additional` per case, repeated `env CARGO_TARGET_DIR=...` retries, and in
the final E2E session ~12 identical refused commands with shell variables
(`TMPFILE=$(mktemp) && export TODO_FILE=...`) before falling back to fixed paths.
The D-4 session alone burned 1.6M input tokens (65 rounds) on delete edge cases.

Direction agreed with the user: the review must stay a **macro end-to-end check**
of the deliverable (fresh tester context per call is intentional), not a battery
of micro tests — the per-task oracle runs already cover the micro level.
