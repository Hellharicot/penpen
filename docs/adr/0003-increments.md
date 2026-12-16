# ADR 0003: Increments and deliverables

- **Status:** Accepted for steps 1 and 2, which are built. Step 3 is proposed.
- **Date:** 2026-12-16
- **Scope:** `src/harness/`, `assets/harness/`, `code` settings in `config.yaml`
- **Amends:** [ADR 0001](0001-harness.md), principles 4, 5, 6 and 8, the pipeline, and both open questions

## Context

Today, any change to a feature starts the pipeline over. A spec the user wants to correct, a trajectory to change, a defect found in review: each one goes back to the specifier, then through audit, plan, exec and review again, for the whole feature.

Two costs add up:

1. **Everything is redone.** The locks are global: one status for the specs, one for the backlog, one verdict (`deduce_phase`). A change to one objective reopens all of them, and the planner rewrites the whole architecture.
2. **The user waits.** The exec loop blocks the REPL. The specs can only be refined after the build, never during it.

ADR 0001 left both as open questions: where requested changes go, and whether design and build can run side by side. This ADR answers them.

The first cost is the larger one, and concurrency does not remove it: two lanes that each restart from scratch still restart. So incrementality comes first, and concurrency is built on top of it.

## Decision

### 1. Two units of work

**An increment (`I-n`) is a locked version of the design.** Locking the specs takes a snapshot of them, and creates the increment. The audit and the architecture, once approved, are attached to it. An increment is a version of the *whole* design, not only of what changed. What changed is a diff that Rust computes between two snapshots, for example: I-3 → I-4, OBJ-2 changed, OBJ-7 added, OBJ-4 removed.

**A deliverable (`D-n`) is a unit of the build.** It is a vertical slice that can be tested and reviewed on its own: a set of objectives, the tasks that build them, and an acceptance command. It pins the increment it was planned from (`increment: I-3`). The build of D-5 is based on I-3 while the user works on I-4.

Tasks stay what they are today: atomic, with a success command, run one at a time inside an outline. They now belong to a deliverable.

```yaml
# backlog.yaml
deliverables:
  - id: D-2
    title: Cart totals
    increment: I-3
    covers: [OBJ-1, OBJ-3]
    removes: []                 # objectives removed after an earlier deliverable built them
    depends_on: [D-1]
    acceptance: cargo test cart::
    type: feat                  # its commit, see ADR 0004
    scope: cart
    tasks:
      - id: T-4
        title: …
        oracle: cargo test cart::total
        covers: [OBJ-1]
        depends_on: []
```

### 2. Two lanes

- **The design lane:** specifier, auditor, planner. It turns the live specs into the next increment, then into deliverables.
- **The build lane:** outliner, dev, lead, explorer, fixer, then reviewer and tester. It builds and reviews the ready deliverables, **one at a time**.

The design lane is sequential: at most one increment is audited or planned at a time. Locking a new increment waits until the previous one is planned. The specs can be drafted at any time, as the specifier reads the live ones.

**Deliverables are not built in parallel.** That would take a worktree per deliverable, merges between them, and conflict handling, for a gain that a user can already get with several PenPen instances on different branches. It also breaks principle 5 of ADR 0001, which exists to keep context clean, not only for the mechanics.

### 3. The blackboard: one version per read

Every document an agent reads describes exactly one version, the one its lane works on. Nothing is stacked: no section per increment or per deliverable in a shared file. Older versions are frozen and archived, for reference and for the build lane, never mixed into the live ones.

```
.penpen/harness/
  specs.yaml              live: the specs being drafted (specifier)
  audit.md                live: the audit of the increment being designed (auditor)
  architecture.md         live: the current design (planner)
  backlog.yaml            the plan: deliverables and their tasks (planner, backlogger)
  inbox.yaml              Rust only: spec gaps found in review (reviewer → specifier)
  explorations/           the design lane's explorations
  review.md               the final review, with `merge_after: feature` only
  state.yaml              Rust only: locks and checksums of the live documents
  run.yaml                Rust only: status of each deliverable and task, outlines,
                          base and head commits, review rounds, what the user approved
  activity.csv            Rust only: each call, tool and step, with its deliverable and task
  increments/I-3/         frozen on lock: specs.yaml, then audit.md and architecture.md
                          once approved, increment.yaml (the diff from I-2, planned)
  deliverables/D-2/       execution.md, review.md, fix.md, explorations/
```

The plan and the run are split. Agents write `backlog.yaml`, and only Rust writes `run.yaml`, so no file has two writers from two lanes. That is why the statuses, outlines and history leave `backlog.yaml`. A task is `pending`, `done` once its success command passed, or `accepted` when the user accepted it without its check. No agent sets a status. The lead's notes for later attempts are kept in `run.yaml` too (`note_task`), and the lead changes the plan only through the backlogger.

**The architecture is updated, not rewritten.** The planner starts from the architecture of the previous increment and changes what the diff requires. It is given the diff. The result still describes one design, the current one. The previous version survives in `increments/I-3/`.

Agents never open blackboard files directly. They use its tools, so Rust decides which version each read returns:

| Agent | `read_specs` and `read_architecture` return | Its working documents |
|---|---|---|
| specifier | the live specs | `specs.yaml`, `inbox.yaml` |
| auditor, planner, backlogger | the specs of the increment they design, and its diff with `read_increment`. The architecture is the live one, which the planner writes | `audit.md`, `architecture.md`, `backlog.yaml` |
| outliner, dev, lead, explorer, fixer | the snapshot of the deliverable's increment | `deliverables/D-n/` of the current deliverable only |
| reviewer, tester | the snapshot of the deliverable's increment | `deliverables/D-n/review.md` |
| reviewer, final review | the last increment planned | `review.md` |

The agent is the current pilot, which is also set for each sub-agent while it runs. A read says which increment it comes from, and falls back to the live document when the snapshot has none, as after a skipped audit. Rust reads the same versions when it briefs the reviewer, checks the plan and describes a commit.

`read_tasks` gives the plan with the status of each task. Whether it should hide the finished tasks of other deliverables is left to real runs: see the open questions.

### 4. Freezing work in progress

Rust enforces these rules, and refuses anything else (fail-closed):

- A deliverable that has started cannot be removed. It takes new tasks only while `building`, when the lead has the backlogger correct a failed acceptance or a review asks for changes.
- The build lane reads the specs at the deliverable's increment. An objective edited mid-build is never seen half-changed.
- When a new increment changes or removes an objective, Rust compares it with what each deliverable covers. **The past is never planned again:**
  - a deliverable still `planned` whose objectives changed becomes `stale`. The planner plans it again, which pins it to the new increment, or removes it;
  - a deliverable that has started never runs again. An objective it covered that changed is covered by a new deliverable of the new increment;
  - an objective removed after a deliverable built it is taken out by a new deliverable that lists it in `removes`, with a task whose success command proves the behavior is gone. Its reviewer gets the objective as it was, and the commits that built it. The deliverable that built it stays as it is;
  - a deliverable that depends on a stale one is not ready.
- `finish_backlog` refuses a plan with a stale deliverable, an objective added or changed that no deliverable of the increment covers, or a built objective removed by none.
- The working tree belongs to the build lane while it builds. The design lane only reads code. With two lanes (step 3), the planner will record the commit it planned a deliverable against, and a deliverable whose files changed after it will be planned again. The outliner's check just before each task remains the last guard.

### 5. The life of a deliverable

```
planned ──► building ──► built ──► reviewing ──► reviewed ──► [merged]
   ▲ │         ▲                       │
   │ │         └── defect: stated against an OBJ-x
   │ │              → corrective tasks (backlogger, user approves)
   │ │              → building again, up to `review_rounds`, then the user decides
   │ │             spec gap: no OBJ-x states it
   │ │              → inbox.yaml → the specifier → a next increment
   │ └─► stale: planned again, or removed
   └──── a new increment adds deliverables
```

A deliverable whose acceptance command keeps failing can be accepted by the user without it, after `task_failures` failures. It is then built, reviewed like any other, and its summary and commit say so. After `review_rounds` rejections, the user can also accept it as it is: it is then reviewed, and its commit says the review rejected it.

When the acceptance command fails, no developer works on the deliverable: the lead has its own conversation for it, and chooses the explorer or the fixer, who answer it once each, corrective tasks from the backlogger, or the user.

**The review is per deliverable.** The reviewer reads the objectives of the pinned increment, the deliverable's `execution.md`, and its diff (`base..head`). The tester works as today, in a throwaway copy. The reviewer sorts each finding with one test: can it be stated against an existing `OBJ-x`?

- **Yes: a defect.** The specs do not change. The backlogger turns the defect into corrective tasks on that deliverable, and the user approves them, as for any change to an approved backlog. The deliverable is built again, and reviewed again. `base` stays, `head` moves on.
- **No: a spec gap.** It goes to `inbox.yaml`, and the specifier brings it up with the user. It does not block the deliverable, which meets its objectives as they are written.

The verdict on a deliverable depends only on its defects. After `review_rounds` rejections of the same deliverable, the loop stops and the user decides: accept, give advice, or stop.

**The final review** looks at the whole branch, once every deliverable is reviewed. It exists because narrow reviews miss what spans several deliverables. It only runs with `merge_after: feature`, and it requires `test_commands` to pass on the branch, as today. Its defects are corrected in a new deliverable, as a reviewed one never runs again: it covers their objectives, is a `fix`, and is accepted by the acceptance commands of the deliverables that cover them already. The backlogger writes its tasks from the defects. It is built and reviewed, then the final review comes again. `review_rounds` limits it too, then the user decides in the closing menu. `code.ask_before_corrections: true` asks the user before the corrective deliverable is made.

### 6. Git

The builds are sequential, so a single work branch is enough, `penpen/<the user's branch>`. A deliverable is the range of commits `base..head`, recorded in `run.yaml`. No branch per deliverable. What the user's branch gets, and how commits are named and signed, is [ADR 0004](0004-git.md).

- **`merge_after: feature`:** deliverables pile up on the work branch. The final review comes before the closing menu, then the feature reaches the user's branch.
- **`merge_after: deliverable`:** the review of each deliverable is also its integration check: `test_commands` must pass. Then it reaches the user's branch, and the work goes on on the work branch. There is no final review. When the user declines a merge, the next one carries it. The feature ends with its last deliverable, and a shorter closing menu: close it, add to it from the specs, or decide later.

### 7. Settings

The two moments the user controls are named after when they happen:

| Setting | Values | Default | Meaning |
|---|---|---|---|
| `code.ask_before` | `edit`, `commit`, `merge` | `commit` | Ask the user before each edit, each commit, or the merge. Replaces `code.approval`. |
| `code.merge_after` | `deliverable`, `feature` | `feature` | Merge into the user's branch after each deliverable, or after the whole feature. |

They combine. With `ask_before: merge` and `merge_after: deliverable`, the user confirms each merge.

The review of a deliverable starts as soon as it is built. `code.ask_before_review: true` asks the user first, as `code.ask_before_corrections: true` does before a deliverable corrects the final review. The settings of commits are in ADR 0004.

**The limits become settings.** This amends principle 6 of ADR 0001: Rust still owns the limits and enforces them, and no prompt does. Only their values move to the user.

```yaml
code:
  limits:
    task_failures: 3     # was MAX_ROUTED_FAILURES
    outline_gaps: 2      # was MAX_SCOPE_GAPS
    fixer_questions: 3   # was MAX_FIXER_QUESTIONS
    review_rounds: 2     # new
```

The defaults are the current values. A value below 1 is refused: with `fixer_questions: 0`, the fixer's questions would go straight to the user, which only pilots talk to. Hard-coded numbers that bound agents should generally be settings with a default. There is no release yet, so renaming `approval` needs no migration.

### 8. The agents

No new agent. Each one keeps its mission. Some get wider inputs:

- **Planner:** designs the increment from its diff (`read_increment`), updates `architecture.md`, and cuts the deliverables, with the type and scope of their commits. Cutting them is design work, so it stays within its mission. It plans stale deliverables again and never the past. `finish_backlog` checks coverage at two levels, every objective by a deliverable and every objective of a deliverable by one of its tasks, and the rules of section 4.
- **Auditor:** audits the objectives the increment added or changed, with the others as context.
- **Backlogger:** breaks one deliverable at a time into tasks, and turns review defects into corrective tasks.
- **Lead:** unchanged for each task. It routes a failed acceptance as it routes a failed task, and writes `execution.md` for each deliverable. Its notes for later attempts go to `run.yaml` with `note_task`, and it changes the plan only through the backlogger.
- **Fixer:** diagnoses a deliverable whose acceptance fails as well as a task.
- **Reviewer:** reviews each deliverable and sorts findings into defects and spec gaps, then writes the final review with `merge_after: feature`. Its user asks it questions while it reviews.
- **Specifier:** also reads `inbox.yaml`, discusses each gap with the user and resolves it, and tells the user when a change touches what is already built.

### 9. Running the lanes

**Phase deduction is split.** `deduce_phase` assumes one linear pipeline. It becomes two functions:

- `design_phase`: Spec, Audit, Plan or Idle, from `state.yaml` and the increment being designed;
- `build_state`: the next ready deliverable (dependencies reviewed, not stale), or Idle, from `run.yaml`.

**One process, one writer.** A single engine owns every write to the blackboard and to `run.yaml`. Both lanes send it commands over a channel, so there is no file locking between processes. The design lane runs its pilots' conversations in the foreground. The build lane is a background task that runs `run_deliverables`, which wraps today's `run_tasks` for one deliverable. Each lane has its own abort signal.

**The build lane never prints or prompts.** Its approvals and escalations become pending requests. The lane waits on them while the design lane goes on. This depends on the UI layer of [ADR 0002](0002-tui.md) (foundation 1): an interface that sends events and asks questions. How the user sees and switches between the lanes is left to that work.

**A helper follows its caller.** The explorer answers the specifier and the planner as well as the lead. With two lanes, the version it reads must be that of whoever called it, not of the deliverable being built.

## Rollout

Each step is useful on its own:

0. **The UI layer** of ADR 0002, harness first. A prerequisite for step 3, and useful before it. *To do.*
1. **Deliverables, still sequential.** Split `backlog.yaml` and `run.yaml`, per-deliverable folders, the review per deliverable with defects and spec gaps, `review_rounds`, `ask_before`, `merge_after`, and the limits as settings. A defect found in review no longer starts the pipeline over. *Built.*
2. **Increments.** Snapshots on lock, the diff, versioned reads, `stale`, partial re-planning, the inbox, the architecture updated from the previous one. A changed spec no longer starts the pipeline over. *Built.*
3. **Two lanes.** The engine, the background build lane, pending requests, the footprint check, helpers that follow their caller. The user refines the specs while the build runs. *To do.*

Each step logs what it does in `activity.csv`, with the deliverable and the task each row is about, so that real runs can be diagnosed.

## What changes in ADR 0001

- **Principle 4 (shared memory).** The blackboard gains `run.yaml`, `inbox.yaml`, `increments/` and `deliverables/`, and the rule of one version per read. The lead's conversation for a task lasts until its deliverable is reviewed.
- **Principle 5 (one task at a time).** Kept, inside each deliverable. Deliverables are also built one at a time.
- **Principle 6 (limits).** The values become settings. Rust still enforces them.
- **Agents no longer set a task's status**, so the approval to mark a task done without its check goes away: only the user accepts a task, from the menu.
- **Principle 8 (locks).** Locks belong to an increment (`specs.yaml`, `audit.md`, `architecture.md`, `backlog.yaml` for its deliverables) or to a deliverable (its `execution.md`, its review). The closing menu applies to the feature with `merge_after: feature`, and to each deliverable's merge otherwise.
- **The pipeline** becomes two lanes, with defects going back to the build lane and spec gaps to the design lane.
- **Both open questions** are answered by this ADR.

## Alternatives considered

- **Building deliverables in parallel**, in a worktree each. Most of the complexity for little gain, as said in section 2. It can be reconsidered if real runs show the build lane is the bottleneck.
- **A section per increment or per deliverable in the existing documents.** Simple, but each agent then reads every version and has to pick out its own. That brings back the noise the blackboard exists to remove.
- **A revision number per objective**, pinned one by one in each deliverable. More precise than snapshots, but more state to keep consistent. A snapshot per increment gives the same staleness check by comparing objectives.
- **Two PenPen processes sharing the blackboard**, one per lane. No background task, but it needs locking between processes and gives two writers to the same files.
- **A branch per deliverable.** Only useful with parallel builds. With sequential builds, a commit range is enough.
- **Reviewing each deliverable without a final review.** Cheaper, but nothing then checks how deliverables interact. Kept only with `merge_after: deliverable`, where each review is also an integration check.
- **Sending every review finding back to the specifier**, as today. Keeps the specs as the authority, but a one-line defect costs a whole cycle. The defect / spec gap test keeps the authority for less.

## Open questions

- **The user's attention.** How escalations from the build lane show up without taking over a conversation, and how the user switches lanes. Left to the UI work of ADR 0002.
- **The final review and a newer increment.** When every deliverable is reviewed but a newer increment is still being designed, the user chooses whether to wait for it. Whether PenPen should suggest a choice is open.
- **Hiding finished work.** `read_tasks` gives the whole plan. If real runs show the planner lost in the tasks of earlier deliverables, it should show them as one line each.
- **Explorations.** They are still cleared at each new task, as ADR 0001 says, so a deliverable keeps only those of its last task. Whether to keep them all is left to real runs.

Archives are records of whole runs, to read and diagnose: `:reload` was removed, as a closed feature could never be resumed.
