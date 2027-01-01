# CODE Mode

CODE mode turns a need into a reviewed feature, on a branch of its own. Instead of one agent that does everything, it runs a pipeline of narrow agents. Each one knows only its mission and has only the tools it needs, and they share their work through documents.

It is slower than a chat, and meant for features rather than small changes. For those, a [chat](chat.md) with the `edit` and `shell` toolkits is enough. Why it is built this way is in [ADR 0001](adr/0001-harness.md).

## Starting

From the root of a Git repository:

```sh
penpen -c        # or :code in the TUI
```

The agents work on their own branch, `penpen/` and the name of the branch you are on, such as `penpen/main`. Instances of PenPen that start from different branches never meet. When your project has no `.gitignore`, PenPen offers to create one, so that what builds produce is not committed with the tasks, and never changes it without asking. The model they use is `models.code` in `config.toml`, or the one you chat with. Each agent can have its own: see [Configuring the Agents](#configuring-the-agents).

CODE mode runs three lanes shown across up to four tabs (`Alt+1` Spec, `Alt+2` Plan, `Alt+3` Build, and `Alt+4` Review when review is enabled; side-by-side with `Alt+S`, configurable via `code.split`). **Spec** is the foreground lane you talk to (`_specifier`): you can keep drafting and refining specs at any time. **Plan** runs `_auditor` (optional, configured by `code.audit`) and `_planner` in the background on each locked increment, surfacing its audit gate and questions in the banner (`Alt+A` or `:answer`). **Exec** and **Review** share the sequential background Build lane: `_lead` builds deliverables one at a time in **Exec**, while `_reviewer` and `_tester` stream in **Review** (hidden when `code.review` is `false`). `:chat` leaves CODE mode, and the work stays where it is.

## The Phases

| Lane | Phase | Pilot | Helped by | It writes |
| --- | --- | --- | --- | --- |
| Design | 1. Specs | `_specifier` | `_explorer` | `specs.toml`: what you want, as testable objectives with examples |
| Plan | 2. Audit, optional | `_auditor` | `_explorer` | `audit.md`: whether the locked increment's specs can be built on this code |
| Plan | 3. Plan | `_planner` | `_explorer`, `_backlogger` | `architecture.md` and `backlog.toml`: the design, then the deliverables and their tasks |
| Build | Build | `_lead` | `_outliner`, `_dev`, `_explorer`, `_fixer`, `_backlogger` | the code, one commit per task, and a summary and a review per deliverable |
| Build | Review | `_reviewer` | `_tester` | `review.md`: whether the whole branch does what the specs say |

**Specs.** A discussion: `_specifier` asks what you want, for examples, and about the cases you did not think of. It never decides them for you. Everything after is only as good as the specs, so this is where to spend time.

**Audit.** A critical check of the specs against the real code. When the specs are finished, you can have them audited, or skip to the plan.

**Plan.** `_planner` measures the gap between the specs and the code, and designs how to fill it. It cuts the work into deliverables: slices that you could try on their own, each covering whole objectives, with an acceptance command that passes only when all of them work. `_backlogger` breaks each deliverable into small tasks, each with a success command. `_planner` checks that every objective belongs to a deliverable, and that the tasks of each deliverable cover its objectives. A task depends only on tasks of its own deliverable, and a deliverable on other deliverables.

**Build.** As soon as you approve a plan, its deliverables are built one at a time, in the background: their tasks one by one, then their acceptance command. The design goes back to the specs, for the next increment, and the build takes only what an approved plan has. See [The Build in the Background](#the-build-in-the-background) and [Each Deliverable](#each-deliverable).

**Review.** Once every deliverable is reviewed, the build reviews the whole branch by itself: `_reviewer` reads the specs, what happened during the execution and the whole diff, and has `_tester` try the cases the tests never cover. Its questions wait for `:answer`. See [The Review](#the-review).

### Changing the Specs: Increments

Each time you lock the specs, they become an increment: a version of the design, kept in `increments/I-1/`, `I-2/` and so on, with the audit and the architecture that were approved for it. Only what changed since the one before is designed and built again:

- `_auditor` audits the objectives added or changed, with the others as context.
- `_planner` updates the architecture for what changed, and plans deliverables for it. A planned deliverable whose objectives changed is planned again. One that has started is never planned again: new work brings it to the new version.
- Removing an objective that a deliverable built is new work too: a deliverable that `removes` it, with a task that proves its behavior is gone. Its reviewer gets the objective as it was, and the commits that built it.
- Each deliverable is built and reviewed against the increment it was planned from, whatever you change in the specs meanwhile.

"Add to this feature", in the menu at the end, goes back to the specs this way: what was built stays, and the next increment builds on it.

### Between the Phases

When `_specifier` finishes drafting specs, PenPen shows one menu to lock them and send them to the Plan lane (with audit / skip-audit options). When Plan and/or Build are already running, that same menu offers to queue behind Plan (running in parallel with Exec if Exec is active), send to Plan now alongside Exec, or wait until Plan/Exec finish. A deferred request starts automatically once the selected lanes finish; it is cancelled with a warning if the project or specs change while waiting. `:plan` (or `:plan skip-audit` to skip the audit) sends immediately when both lanes are idle, or opens the timing menu when Plan or Exec is still working; `:open` opens any blackboard file in `$EDITOR` (e.g. `:open specs`), and `:finish` opens the feature closing menu once reviewed. Plan releases each deliverable to Exec as soon as its tasks are ready, without waiting for later deliverables in the increment. Locking specs that did not change since a planned increment is refused: there is nothing new to design.

The same menu opens what the phase wrote in your editor (`editor` in `tui.toml`, or `$VISUAL` or `$EDITOR`). You can change the documents there, or at any time with another editor. If you then go on with the same agent, it gets what you changed with your next message, and it cannot write over it before it knows. The agent of the next phase reads the documents anyway.

When the specs are finished, the menu also offers to skip the audit. It is recorded as skipped, as it is when `:plan skip-audit` starts the plan directly.

## Checking the Work

Each task is a commit on the work branch. You choose when you check, with `ask_before` in `code.toml` (`:config code`):

| `ask_before` | You check |
| ------------ | --------- |
| `edit`       | Each change, before it is written. Then as with `commit`. |
| `commit`     | Each task, once its success command passes and before it is committed. This is the default. |
| `merge`      | Each merge into your branch. |

When the work reaches your branch is `code.merge_after`:

| `merge_after` | Your branch gets |
| ------------- | ---------------- |
| `feature`     | The whole feature, after its final review, from the menu at the end. This is the default. |
| `deliverable` | Each deliverable, as soon as its review approves it. Its review then also requires `_tester` to have run a test, and there is no final review. |

With `merge_after: deliverable` and `ask_before: merge`, you are asked before each merge. If you decline, the work goes on, and the next merge carries what was not merged. A merge with conflicts merges nothing, and the work stops until you have resolved them.

### What Your Branch Gets

The work branch keeps a commit for each task: PenPen needs them to trace, check and review the work. Your branch gets the deliverables, one commit each, made from their tasks, in [Conventional Commits](https://www.conventionalcommits.org):

```
feat(cart): totals with discounts

- Total of a cart (OBJ-1)
- Discount codes (OBJ-3)

*;;,
( ^ >    Built with PenPen 0.1.0
/u  )]   AI review: approved, after 1 correction; final review approved
\ _/_
```

More and more code is written by AI, often with nothing to say so. Whoever reads a commit should be able to know how it was made and checked, to trust it with open eyes. So PenPen says it, by default, of the code: the version that built it, and what the AI review concluded. What you did is about you, so it is yours to share: with `code.commit_signature: full`, the penguin adds it on its last line, as in `Human: decided the specs; viewed and approved each commit`.

- The type and scope are given by `_planner` for each deliverable. When your project allows only some scopes, list them in `code.commit_scopes`.
- Task commits on the work branch are also signed with `Built with PenPen` (or `Built-with` when `code.commit_mascot = false`) unless `code.commit_signature = "none"`; AI review and human lines are added later when the deliverable is merged.
- The penguin says what PenPen recorded, and nothing more. The AI line says what the reviews concluded: `approved`, `approved, after 2 corrections`, or `rejected after 2 round(s), accepted by the human`, then `final review approved` when there was one. The human line says what you did: `decided the specs`, `approved each change` or `each commit` (`viewed and approved` when you opened each diff), `edited T-3`, what you accepted without its check, and `approved the merge`. An approval is an action, not proof that you read the code.
- The commits are yours, made with your Git identity, as you answer for what you merge.
- `code.commit_signature` says how much is shared: `ai` by default, `full` with what you did, or `none`. `code.commit_mascot = false` writes the same as `Built-with`, `AI-review` and `Human-review` trailers, which tools can read. Before you share the human line, read [Privacy](privacy.md#code-mode).
- `code.history: tasks` brings the commit of each task instead, with a merge commit.

Before a commit, you can read the diff, commit, or send the task back with a comment: the agent goes on from there, and reports again. You can also change files yourself.

### Session Auto-Approval Modes (`Shift+Tab` / `:auto`)

During a session (both CHAT and CODE mode), you can change approval prompts for the current session with `Shift+Tab` or `:auto <mode>`. Each new session starts with your configured default (`normal` on a fresh install), customizable separately for CHAT and CODE via `default_auto_mode` in `tui.toml` or `:auto default [chat|code|all] <mode>`:

| Mode | Badge | Auto-approved | Still asks |
| --- | --- | --- | --- |
| `normal` | `NORMAL` | Nothing extra (`code.ask_before` applies) | Edits, unlisted commands, commits, merges |
| `test` | `YES TEST` | Test / check commands (`run_oracle`) | Edits, shell writes, commits, merges |
| `yes_man` | `YES MAN` | Edits, tests, task commits | Unlisted write commands, sensitive/ignored files, merges |
| `yolo` | `YOLO` | All edits, commands, commits (excluded from `Shift+Tab` by default) | Merges and Git branch mutations |

Configure which modes `Shift+Tab` cycles through via `auto_modes` in `tui.toml` (default `["normal", "test", "yes_man"]`).

Whatever the level or auto-mode, PenPen never auto-approves:

- merges into your branch, or shell commands that switch/create/delete/reset/push Git branches;
- a change to a file that Git ignores, such as `.env`, as Git could not undo it, and before Git starts to track such a file (outside `yolo`);
- a change to an approved backlog: a deliverable or a task added or removed, a success or acceptance command changed, or an objective taken out of a deliverable.

## Plan and Build in the Background

Once you lock the specs, the **Plan** lane starts in the background (`Alt+2`) on that snapshotted increment (`I-n`): `_auditor` and `_planner` read the frozen increment snapshot while you keep talking to `_specifier` in **Design** (`Alt+1`) about the next increment. At most one increment is audited or planned at a time.

Once a plan is approved, the **Build** lane (`Alt+3`) starts in the background and builds and reviews its deliverables one at a time — while **Plan** can already prepare the next increment and **Design** stays open for `_specifier`.

- `Alt+A` or `:answer` opens the first waiting question from **Plan** or **Build** (an audit gate, a question from `_auditor` or `_planner`, a commit with its diff, a task that failed, or a review).
- `:stop [plan|build]` stops one or both background lanes where they are, and `:resume [plan|build]` starts them again from there.
- When you stop a task, the build asks you how `_lead` should go on: answer with `Alt+A` / `:answer`, or leave it empty to keep it stopped.
- When PenPen starts again, an interrupted Plan lane and a plan left half built resume in the background by themselves.
- While the planner of the next increment works, a change to a deliverable that the build has started, or to one of its tasks, needs your approval, as it did once its plan was approved.
- When a deliverable starts, the files that the build changed since it was planned are shown as one step, and `_outliner` checks its tasks against the code as it is now.
- `_explorer` reads what the lane that called it sees: live specs in Design, the locked increment's specs in Plan, and the deliverable's increment in Build.

The rest of what the agents of the build say is in their conversations and, when `code.activity_log = true` is set, in the activity log.

## Each Deliverable

A deliverable starts once the deliverables it depends on are built. Its tasks run one by one, as in [Each Task](#each-task). Once they are all closed, PenPen runs its acceptance command. With `code.async_oracle`, it runs in the copy that has just checked the tasks, and again in the project if it fails there. `_outliner` may already have traced the first task of the next deliverable: see [Each Task](#each-task). If you did not list that command, you are asked before it runs.

When the acceptance command passes, the deliverable is built. When it fails, no developer works on it: `_lead` gets the output in a conversation of its own for the deliverable, and chooses who goes on:

- `_explorer` or `_fixer`, to find the cause: they answer `_lead`, which then chooses again;
- `_backlogger`, to add corrective tasks to the deliverable, which you accept. They are built, then the acceptance command runs again;
- you, when only you can decide.

Each failure counts as a failed attempt (`code.limits.task_failures`). After the last one, you decide: tell `_lead` how to go on, change the acceptance command, accept the deliverable without it, or stop.

Once a deliverable is built or accepted, `_lead` writes its summary (once all of them are built, unless its own review or merge comes first, so that the next deliverable does not wait): what each task changed, what failed, who helped, what you accepted without its check, how the acceptance went, and what stays fragile. `_reviewer` reads it first. It is in the folder of the deliverable, with the `fix.md` and the explorations of its tasks.

### Its Review

Review is an optional assurance layer controlled by a single setting in `code.toml`:

- `code.review` (default `true`): enables `PenCare` and `PenTest` review. With `code.merge_after = "feature"`, runs one review over the whole branch after Build finishes; with `code.merge_after = "deliverable"`, reviews each deliverable before merging it.

When `code.merge_after = "feature"`, read-only `PenTag` starts classifying each deliverable's tests in the background as soon as its acceptance passes, reading from its pinned commit while subsequent deliverables build. Once all deliverables finish, deferred summaries complete alongside any remaining `PenTag` runs. `PenTrim` then trims the branch once after the final review approves (or immediately when branch review is disabled). With `code.merge_after = "deliverable"`, `PenTag` and `PenTrim` run on each deliverable before its review or merge, and there is no final branch pass. `PenTrim` never changes a test that `PenTag` found to be a required guard, which checks behavior that an objective asks to keep: such an edit is refused.

When a deliverable finishes without a per-deliverable review, its status is recorded as `done` (not `reviewed`) and commits omit any AI review line unless a review actually ran.

When a deliverable is reviewed, `_reviewer` gets its objectives in full, its changes since it started, and the summary of `_lead`, and has `_tester` try what its tests never vary, as in [the review](#the-review).

It sorts each finding with one test: can it be stated against one of the objectives of the deliverable?

- **Yes, a defect.** The deliverable is reopened: `_backlogger` writes corrective tasks, which you accept, then they are built, the acceptance command runs again, and a new review follows.
- **No, a spec gap**, such as a case nobody decided. It goes to the inbox of `_specifier`, who brings it up with you. It does not block the deliverable, which does what its objectives say.

After `code.limits.review_rounds` reviews that asked for changes, you decide: have corrective tasks written once more, accept the deliverable as it is, or stop. When `_reviewer` has a question for you during a review, it waits for your answer: type it.

## Each Task

A test command that runs no test fails, as most runners succeed when a name matches nothing: the success command of a task, the acceptance command of a deliverable and `run_oracle` alike. PenPen knows this from the summaries of Cargo, Go, pytest, unittest, Jest, Vitest and Mocha, and does not judge other runners. In a shell line that you approved, it cannot judge what goes through a pipe or to a file either.

Before a task starts, `_outliner` traces its scope in the current code: the critical path, the symbols to change, what they affect, and the files to change. `_dev` gets this outline with the task, and the code to start from: `_outliner` names the functions and types that matter, [language servers](tools.md#language-servers) find their lines, and PenPen gives `_dev` their current code. So `_dev` starts from a function rather than a file. Without a language server, `_outliner` gives lines. `_dev` does not get the explorations of the deliverable: `_outliner` keeps from them the facts that the task needs. `_dev` changes only the files that the outline lists. A task cannot be finished while files outside its outline are changed, except `.gitignore` and lock files such as `Cargo.lock`.

With [`check_commands`](tools.md#checking-that-the-code-compiles), `_dev` can check that its changes compile, and no task is committed while they do not.

`_outliner` does not wait for its turn: while `_dev` works on a task, it traces the next one, or as many as `code.trace_ahead` says (`1` by default, `0` for none), one at a time. Tasks that only check existing behavior need no outline, and do not count. It knows which tasks come before, and the language servers are those of the build, so none is started for it. When the task starts, PenPen compares its outline with what was committed meanwhile:

- nothing that it cites changed, or only moved: it is used as it is, with the new line numbers;
- some of the code that it cites changed, or was being changed while `_outliner` read it: `_outliner` gets the diff of these files, and completes its outline;
- the task was planned again, or there are commits that are not from its tasks: it is traced from the start.

The plan can still change a task that is only traced ahead. It starts, and is fixed, when its turn comes.

When `_dev` finds that the outline misses something, it stops and says what. The outline is completed, and the task goes on. This can happen twice per task (`code.limits.outline_gaps`), then it counts as a failed attempt.

When `_outliner` finds that an earlier task already did the work, PenPen runs the success command of the task, if it is allowed, and closes it without starting `_dev`.

### When a Task Fails

`_lead` has one conversation for each task, which keeps each report of `_dev`, the answers of the helpers and your decisions, also after a restart. When you type a message during the tasks, it goes to the conversation of the task in progress, or of the deliverable once its tasks are closed.

After each failed attempt, `_lead` chooses who goes on:

- `_dev` again, with its advice;
- `_explorer`, when facts about the code are missing;
- `_fixer`, when the cause has to be found with commands;
- you, when only you can decide.

With `code.async_oracle`, the first time that the success command of a task fails, `_dev` tries again at once with its output. `_lead` chooses from the second failure on.

After the third failure (`code.limits.task_failures`), you decide: give advice, change the success command, accept the task, or stop. After you stop, tell `_lead` how to go on, and the task starts again from its choice.

## The Review

`_tester` works in a copy of the branch, in `~/.cache/penpen/tester/`, which is deleted when it ends. It may only add tests there: PenPen refuses to change or remove a line of the branch, its tests included, and puts back what its commands change. None of it is committed.

When `_tester` has a question, it asks `_reviewer`, who answers from the specs or asks you, and it keeps its copy until the answer. `_reviewer` gets its report, the exit codes that PenPen saw and the tests as text.

The review of a deliverable gives no verdict before `_tester` has run a test — any check, whether or not it is one of the listed `test_commands`. The final review of the whole branch has the same requirement. The `test_commands` are only a convenience allowlist: `run_oracle` runs them without asking you. A command whose success is required is stated in the specs' success criteria, and `_tester` verifies it objective by objective.

The copy has the files of the branch, committed or not, but neither what Git ignores, such as `node_modules/` and `.env`, nor the history. Cargo builds are kept next to it from one time to the next, in a `build-` folder that you can delete. Tests are known by the usual names, such as `tests/`, `test_cart.py`, `cart_test.go` or `cart.spec.ts`, and the `#[cfg(test)]` modules of Rust files count too.

### What the Final Review Finds

In the final review, `_tester` can check several groups of objectives at the same time, up to `code.max_parallel_tests` (3 by default). Each one has its own copy of the branch and its own build, kept in the cache of PenPen for the next review: this takes disk space, and the first build of each copy takes longer.

When a final review asked for changes, the next one reads only what changed since: it checks the fixes and what they can have broken, runs the whole test suite once, and keeps the earlier verdict of the other objectives.

The final review sorts its findings as the review of a deliverable does. A defect, stated against an objective, is corrected in a new deliverable, "Corrections from the final review". With `code.ask_before_corrections = true`, you are asked first: if you decline, you decide with the menu below. It covers the objectives of the defects, and its acceptance command runs those of the deliverables that already cover them. `_backlogger` writes its tasks from the defects, which you accept, then it is built and reviewed like any deliverable, and the final review comes again. A spec gap goes to the inbox of `_specifier`.

After `code.limits.review_rounds` final reviews that asked for changes, there is no new deliverable: you decide, with the menu below.

## The End of a Feature

Once the review is finished, the build waits for you (`:answer`): you see the commits and files of the branch, and choose. If the design is working on a newer increment meanwhile, the question says so.

| Choice | What happens | Then |
| --- | --- | --- |
| Read the review *(only when a review ran)* | Opens `review.md` (or deliverable reviews) in the viewer | The same menu |
| Merge finished work into your branch & keep working *(only when Plan is running and commits are not merged yet)* | Merges the finished deliverables without archiving the blackboard or stopping Plan and Design | The other lanes keep working; `:finish` can close the feature later |
| Merge into your branch & close feature | The run is archived, and the work branch starts again from your branch | A new feature, with your next message |
| Show diff | Opens the full feature diff in the viewer | The same menu |
| Continue without merging | Keeps the repo as it is and returns straight to `_specifier` | The specs of this feature |
| Discard and quit | Deletes the work branch (archived first), once you confirm, and exits PenPen | PenPen exits |
| Esc (decide later) | Nothing changes | `:finish` shows the menu again |

If the merge has conflicts, nothing is merged, and PenPen lists the files.

With `merge_after: deliverable`, each deliverable is already merged when the last one is reviewed, so the menu is shorter: close the feature (merging what is left, if you declined a merge), add to this feature from the specs, or decide later. If Plan is still running and declined merges left commits behind, the menu also offers to merge that finished work and keep the session open.

## Where CODE Mode Keeps Its Work

The documents, approvals, agent conversations, cumulative usage and archives of a project are in `.penpen/harness/`, at its root, so two projects with the same name never mix. Start CODE mode from that root. Each worktree has its own folder.

- Only you can read the folder.
- `.penpen/` holds a `.gitignore` that ignores all of it, so your own `.gitignore` is left as it is and the folder is ignored on every branch. It goes away with `git clean -x`.
- The agents cannot edit it, read it with their commands, or find it when they search, but a program that your `test_commands` run could.
- PenPen refuses a `.penpen/` that Git tracks, as it would come with approvals of someone else.

Each run that is merged or abandoned is archived there, with its documents, its conversations, its cumulative usage and its activity log when enabled: a record of what happened, to read or to diagnose. When a feature is closed, the commits of its tasks that your branch does not have are kept with its archive, in `workbench.bundle`: never a branch or a tag of your repository, so never pushed, and deleted with the archive. `git fetch <archive>/workbench.bundle penpen/main:penpen-old` brings them back to look at them. `:archive delete` deletes them.

## Reading What Happened

Each run keeps `usage.json`, with only its cumulative input, cached and output tokens, cost and request count. This total survives a restart even when activity logging is off; the file holds no prompts, tool events or debug details. It is archived or deleted with the run. For a run created by an older version, PenPen can still restore the total from `logs.csv`.

When `code.activity_log = true` is set, each run keeps an activity log, `logs.csv`, in its folder: one row for each call to a model, each tool an agent used, and each step of PenPen. Logging is off by default, and `code.activity_log_max_lines` bounds the log.

| Column | What it holds |
| --- | --- |
| `timestamp`, `phase` | When, and in which phase |
| `subject` | What the row is about: the deliverable, and the task within it, such as `D-2/T-5` |
| `role` | The agent, or `harness` for the steps of PenPen itself |
| `event`, `tool`, `detail` | What happened |
| `model`, tokens, `cost_usd` | For the calls to a model |

The steps of PenPen tell the story of a run: `deliverable_start`, `task_done`, `task_failed`, `outline_gap`, `trace_reused`, `trace_moved`, `trace_amended` and `trace_full` (what became of the outline when its task started), `trace_waited` (how long the task waited for its trace), `code_check_passed` and `code_check_failed` (with how long they took), `route_chosen` (who the lead chose, and why), `route_default`, `helper_answered`, `helper_repeated`, `acceptance_run`, `acceptance_failed`, `deliverable_built`, `summary_written` or `summary_plain`, `review_start`, `review_waiting`, `review_approved`, `review_changes` (with the defects), `corrective_tasks`, `corrections_added`, `merged`, `merge_failed`, `feature_merged`, `limit_reached`, `user_message` and `user_decision`. The verdicts, with their defects and spec gaps, are in the `phase_transition` rows of `finish_review`.

`run.json`, next to it, keeps the status and history of each deliverable and task, and `deliverables/D-x/` the summary, the review, the fix and the explorations of each deliverable. Explorations are kept until the feature closes. Spec, Plan and Build read those of one another, and `traces/index.json` keeps what the outlines said of each file. Both are checked against the code when read.

## Configuring the Agents

The API parameters of the internal agents are in `~/.config/penpen/code.toml`, one table for each. For example, to have `PenSpecs` use Mistral Small with high reasoning:

```toml
[agents.PenSpecs]
model = "mistral:mistral-small-latest"
reasoning = "high"
temperature = 0.2
top_p = 0.9
```

The agents are `PenSpecs`, `PenCheck`, `PenPlan`, `PenScribe`, `PenSearch`, `PenTrace`, `PenDev`, `PenFix`, `PenBuild`, `PenCare`, `PenTest`, `PenTag` and `PenTrim`. Each accepts only `model`, `reasoning`, `temperature`, `top_p`, `compress_threshold`, `compress_keep_last`, `compress_merge`, `keep_last_turns` and `max_rounds_before_nudge`; an unknown agent or field is a configuration error. Without a `model`, an agent uses `models.code`. Without them, `compress_threshold` (`0` disables compression), `compress_keep_last` and `compress_merge` inherit from `history`. The other fields use the settings of the model in `clients.toml`: in particular, CODE never forces a high `reasoning`. An explicit agent `reasoning` overrides that default for this agent only and accepts the same efforts, budgets and provider-specific fields as a CHAT agent.

The instructions and tools of each agent are built in: they are what keeps it to its mission. CODE mode does not read `agents/_*.md`; Markdown agent files are only used for [CHAT agents](chat.md#agents). Changes to `code.toml` are reloaded while PenPen runs and apply to the next agent turn.
