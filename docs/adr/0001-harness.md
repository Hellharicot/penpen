# ADR 0001: The CODE-mode harness

- **Status:** Proposed
- **Date:** 2026-12-15
- **Scope:** `src/harness/`, `assets/harness/`

## Context

PenPen's CODE mode turns a need into a merged feature with LLM agents. Two observations shaped it.

1. **Agents are as good as their specs.** Clear instructions given to a small model (mistral-small) work better than unclear instructions given to a large one. The quality of the specs decides the quality of everything after them.
2. **Agents rush, and their context drifts.** An agent that sees the whole repository, the whole backlog and the whole history mixes everything up, and tries to do everything at once.

The harness is the answer to both: a fixed pipeline of narrow agents. They share one clean memory, and a deterministic program runs them, one step at a time.

## Decision

### Principles

1. **Specs first.** The pipeline starts with a free discussion between the user and the specifier, and nothing is built before the user locks the specs. Every later agent works from them, and the review judges against them.

2. **One mission per agent.** Each agent knows only its mission, its position in the pipeline and its tools. Its tools are a hard-coded allow-list per role (`harness_role_tool_cap`), and anything else is refused (fail-closed). Each prompt states the same four items: *Purpose*, *Position*, *When done*, *When stuck*.
   - **An agent reads what its mission needs, and acts and speaks only within its mission.** Reading wider is how some missions are done, not an exception to them. The specifier reads the whole blackboard to discuss where the feature stands with the user. The lead reads the specs, the backlog and the architecture to pilot a task. Neither can write what they read.

3. **Only pilots talk to the user.** Each phase has one pilot, the agent the user's messages go to. Sub-agents answer to whoever called them: the dev reports to the lead, the fixer asks the lead (`request_info`), and the tester asks the reviewer. The pilot filters: it answers from what it knows, and puts the question in context when only the user can decide.

4. **Single shared memory, clean slate.** The blackboard is the only memory agents share: noiseless, lossless documents with a known format (`specs.yaml`, `audit.md`, `architecture.md`, `backlog.yaml`, `execution.md`, `review.md`, plus `fix.md` and the explorations). Everything else is forgotten at each phase change (`purge_ram`), and each phase restarts from the blackboard alone. Shorter-lived memories exist within a phase, each with a stated end:
   - the lead has one conversation per task, until the end of the execution;
   - the dev and the outliner have one per task;
   - the explorations last as long as the feature, and their citations are checked against the code when read;
   - the tester keeps its copy only while it waits for an answer.

5. **One task at a time, inside its outline.** The execution runs the backlog one task at a time, in dependency order. Before a task starts, the outliner traces its scope in the current code, and the dev reads and changes only what the outline lists. Each finished task is committed on its own.

6. **The program owns the sequence, the agents own the judgement.** Rust decides what runs next, what is locked, and when a limit is reached. Agents decide within that frame. Limits are fixed principles, not settings: they bound how long agents try before the user is asked.
   - **3 failed attempts per task**, then the user decides (`MAX_ROUTED_FAILURES`). Before that, the lead has tried what it judged best.
   - **2 completions of an outline per task** (`MAX_SCOPE_GAPS`), then a missing scope counts as a failure.
   - **3 questions of the fixer per attempt** (`MAX_FIXER_QUESTIONS`), so two agents cannot go on asking each other.

7. **A stance comes from the mission, not from adjectives.** No prompt calls an agent skeptical or optimistic, as such words bias the model without telling it what to do.
   - The auditor is skeptical through what it must check: every claim verified in the real code, every obstacle exposed.
   - The planner is optimistic and creative through what it must produce: a design that gets around the obstacles, for the real gap between the specs and the code.

   Prompts must not be "fixed" by adding such adjectives.

8. **Each phase ends on a lock.** A phase is done when its document is locked. The agent that wrote it locks a working document, and the user holds the locks that commit the feature:

   | Document | Locked by | With |
   |---|---|---|
   | `specs.yaml` | the user | the end-of-specs menu, or `:plan` |
   | `audit.md` (gate) | the user | approves it, or skips the audit |
   | `architecture.md` | the planner | `finish_architecture` |
   | `backlog.yaml` | the planner | `finish_backlog` (covers every `OBJ-x`) |
   | `execution.md` | the lead | `finish_execution` |
   | `review.md` (verdict) | the reviewer | `finish_review` (needs the tester's evidence) |
   | the feature | the user | the closing menu: merge, ask for changes, abandon |

   Phase changes are always offered to the user, never taken by an agent. A document changed outside PenPen is caught by its checksum, and its lock is kept only if the user says so. Once the backlog is approved, an agent needs the user's approval to add or remove a task, change its success command, or mark it done without its check.

### The pipeline

```
user ⇄ specifier ──► [auditor] ──► planner ──► exec loop ──► reviewer ──► user
          ▲            optional     │  ▲         │  ▲          │
          │                     explorer │   outliner, dev,   tester
          │                      backlogger  lead, explorer,
          │                                  fixer
          └──────────── changes requested ◄──────────────────────┘
```

| Phase | Pilot | Sub-agents | Writes |
|---|---|---|---|
| 1. Specs | specifier | explorer | `specs.yaml` |
| 2. Audit (optional) | auditor | explorer | `audit.md` |
| 3. Plan | planner | explorer, backlogger | `architecture.md`, `backlog.yaml` |
| 4. Exec | lead | outliner, dev, explorer, fixer, backlogger | code, commits, `execution.md` |
| 5. Review | reviewer | tester | `review.md` |

**Specs.** A free discussion: the specifier asks for concrete examples, proposes the ambiguous cases (the same item twice, nothing at all, equal values), and never decides them. Each objective is a binary Given/When/Then with the user's examples. It learns about the project from the explorer, never from the code, and writes what the user gets, never how it is built.

**Audit.** Optional. A skeptical check of the specs against the real repository: feasibility, violated invariants, blind spots. The end-of-specs menu offers to audit or to skip. A skipped audit is recorded as `gate: SKIPPED`, and `:plan skip-audit` records the same. An `audit.md` from earlier specs is never taken for an audit of these ones.

**Plan.** The planner measures the gap between the specs and the code and designs the delta in `architecture.md`. It gets the macro view from the explorer, which has the language servers, and the micro view from reading code itself. The backlogger only turns the architecture into atomic tasks, each covering objectives and having a success command. The planner checks that coverage and locks the backlog.

**Exec.** The harness loop (`run_tasks`), for each ready task:

1. the outliner traces the scope, or closes the task when an earlier one already did the work and its success command passes;
2. the dev implements, checks with the oracle, and reports `done` or `blocked`;
3. done: the task is committed (`Approval`: each edit, each task, or the whole branch);
4. failed: the lead gets the report in that task's conversation and chooses who goes on with `route_task`:
   - `retry`: the dev again, with the lead's advice;
   - `explorer`: facts are missing;
   - `fixer`: the cause has to be diagnosed with commands;
   - `user`: only they can decide.

   The harness runs that choice and tries again. After the third failure the user decides: advice, a new success command, accepting the task, or stopping. The lead still frames what they are shown. If the lead chooses no one, the explorer, the fixer and the user follow in that order.

5. after a stop, the user tells the lead how to go on, and the loop resumes from its choice. Only this loop ever runs the dev or the fixer.

When all tasks are done, the lead writes `execution.md`: what each task changed, what failed, who helped, what the user accepted without its check, and what stays fragile. If it writes nothing, the harness writes the bare facts.

**Review.** The macro check. The reviewer reads the specs, `execution.md` and the whole diff. It has the tester try the inputs the developer's tests never vary, in a throwaway copy of the branch where the tester may only add tests. `APPROVED` is refused until the tester has run tests and all the configured `test_commands` pass on the branch itself. The user then merges, abandons, or asks for changes, which sends the review back to the specifier.

## Positioning

The harness completes the classic agentic loop; it does not replace it. PenPen keeps that loop: in a chat, an agent works with the built-in tools and the user accepts each change. It suits small tasks. The harness is for features worth the overhead of specs, a plan, and a review.

Whether it does better is a hypothesis, not a result: no benchmark has been run. The next step is to compare the same tasks done both ways: tasks completed, cost, and the rework the user had to do. Until then, the harness is validated by using it. Frictions and defects only show up in real runs, and each one is a reason to revise this ADR.

What is known by design:
- **The overhead is fixed.** A small change costs as many phases as a large one. A defect found in review currently goes through the specs again.
- **Each failure costs a lead turn** before any help comes. This is accepted as the price of choosing the right helper.
- **A waiting tester holds a copy of the branch** until the reviewer answers.
- **The views are narrow on purpose.** Only the planner, the lead and the reviewer see the whole feature, and only through documents. What spans several tasks is theirs to catch.

## Alternatives considered

- **A lead that runs the loop itself through tools.** This was the first design: the lead dispatched each task and followed an escalation order written in its prompt. Keeping the order, the counts and the commits in a prompt makes them depend on the model following it. Rust now owns the sequence, and the lead keeps the judgement.
- **A fixed escalation order** (explorer, then fixer, then user). It is cheap and predictable, but it wastes attempts: a blocker caused by an ambiguous spec should reach the user first. It is kept only as the fallback.
- **Agents asking the user directly** (the tester had `escalate_user`). Faster, but the user could answer from memory rather than from the locked specs. The question then never reaches the reviewer, who judges against those specs.
- **One general agent with all the tools, inside the harness.** That is the classic loop, which PenPen keeps for small tasks. Inside the harness, it would bring back the context pollution that the narrow roles avoid.

## Open questions

Both questions below are answered by [ADR 0003](0003-increments.md), which also amends principles 4, 5, 6 and 8.

**The end of the review.** Today, requested changes always go back to the specifier.

| | Back to the specifier (today) | Back to the lead |
|---|---|---|
| For | The specs stay the authority, and every change goes through them. It catches findings that are spec gaps. Audit, plan and review stay consistent. | Fast for the common case: the specs are right, the code is not. The lead has the memory of the execution and `execution.md`. |
| Against | Slow: a one-line fix goes through specs, plan and exec again. The specifier gets a technical review and may write design into specs. | A spec gap gets "fixed" in code, and the specs no longer describe it. Tasks added after the plan skip the planner's coverage check. |

The candidate is a rule-based split. The reviewer classifies each finding by one test: can it be stated against an existing `OBJ-x`?
- **Yes:** it is a defect, and the specs do not change. It goes to the lead as corrective tasks, written by the backlogger and accepted by the user. Exec runs again, followed by a new review.
- **No:** it is a spec gap, and it goes to the specifier.

A fixed number of review ↔ exec loops bounds it, as the 3 failures bound a task. This would keep the specs as the authority and make the common case fast.

**Parallel design and build.** Going back to the specifier is costly mainly because of the wait. A design lane (specifier, audit, planner) could prepare the next increment while the build lane (exec, review) works on the current one. The user would refine the specs during the execution instead of after it. Every change would still go through the specs, without waiting for them. Points to settle:
- **Increments.** The specs being built stay frozen, so the next increment needs its own generation of documents on the blackboard. How review findings carry over into it is open, as is whether the feature merges at the end or with each increment.
- **When to plan.** The planner reads code that the build lane is changing. It can wait for the build to end, or plan ahead and rely on the outliner, which re-checks each task's scope just before it runs.
- **The user's attention.** Escalations from the build lane must not take over a conversation with the specifier.
- **Running two lanes.** Today the exec loop blocks the REPL. The options are a background execution in one REPL, or two PenPen processes sharing the blackboard, with locking and a phase per lane.

This is a classic concurrency problem, and an easy one to solve poorly. Both questions are left for a later ADR, to be informed by more real runs of the harness.
