# 0006 — Deliverables, tasks, and spec-to-plan coverage

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

In the harness pipeline, Specification produces fine-grained, independently testable objectives (`OBJ-x` in `specs.toml`), while Planning turns them into deliverables (`D-x`) and tasks (`T-x`) in `backlog.toml`.

Two defects surfaced during real runs:

1. **Late, opaque coverage limit.** A hardcoded constant `MAX_COVERS_PER_TASK = 5` (inherited from an early anti-catch-all check in commit `15ef531f`, after its token-matching companion was removed in `df20bf5a`) was missed when configurable limits moved into `code.limits` (`HarnessLimits`). It was enforced only at `release_deliverable` / `finish_backlog`, silently ignoring oversized tasks and emitting the misleading error `no task of D-x covers OBJ-y`. On `D-2`, two 6-objective tasks passed `add_task`, were rejected at release, and split into ten single-objective tasks (growing `D-2` from 4 to 14 tasks).
2. **Unconstrained `covers` and ambiguous definitions.** `add_task` accepted empty `covers`, and `release_deliverable` only verified that *some* task covered each objective—allowing tasks such as `T-32` and `T-41` in `D-5` to carry free-form descriptions untethered to any locked `OBJ-x`. Meanwhile, `PenPlan` had no split/merge criteria for deliverables and `PenScribe` had no grouping rule for tasks.

## Decision

### 1. Ground the model in standard definitions (kept out of prompts)

The repository adopts standard project-management definitions as the conceptual reference:

- **Deliverable** ([PMI/PMBOK via bvop.org](https://bvop.org/define/deliverables.html), [ISO 21506:2024](https://www.iso.org/obp/ui#!iso:std:iso:21506:ed-1:fr)): a *unique, verifiable* product, result, or capability that requires formal acceptance. In PenPen, a deliverable is a single Conventional Commit (`type(scope): title`) delivering whole `OBJ-x`, verified by one `acceptance` command, and locked at `release_deliverable`.
- **Task** ([Unified Product Graph](https://unifiedproductgraph.org/docs/product_spec/task)): the *smallest concrete, trackable, completable* unit of work that moves a project forward. In PenPen, a task is an imperative, finite change focused on 1–3 files sharing the same symbol or contract, linked to locked `OBJ-x` via `covers`, and proved by one deterministic `oracle` (`exit code 0`).

Fields that do not exist in `backlog.toml` (owner, effort estimate) are intentionally omitted.

Embedded prompts (`assets/harness/agents/PenPlan/messages.md` and `assets/harness/agents/PenScribe/messages.md`) express only the **operational criteria**—split/merge rules for deliverables and grouping/splitting rules for tasks—without citing standards or exposing internal Build mechanics to Planning agents.

### 2. Bounded coherent grouping (Spec → Plan integration)

A strict `1 task = 1 OBJ-x` mapping was rejected because `PenSpecs` intentionally emits fine-grained objectives (often 60–75 on a feature, many touching the same rule or `match` arm). Splitting them one-per-task creates redundant tracing, edits, and micro-commits.

Instead, PenPen uses **bounded coherent grouping**:

- As a planning rule, every `OBJ-x` in an increment belongs wholly to one deliverable (`covers` / `removes`); `finish_backlog` mechanically verifies that each spec objective is covered by at least one deliverable and task.
- Split deliverables when objective sets differ in `type`/`scope`, touch disjoint components without a shared contract, or carry independent user value and `acceptance` commands; merge them when one cannot be verified meaningfully without the other or both share the same files and `acceptance` command.
- Every task carries a **non-empty** `covers` list of objectives belonging to its deliverable, bounded by `code.limits.max_covers_per_task`.
- Multiple `OBJ-x` may share a task only when they modify the same files and symbol/contract (e.g. sibling branches or edge cases of one rule), share one targeted `oracle`, and stay within `code.limits.max_covers_per_task`. Otherwise, split them.
- Objectives already satisfied in the repository and proved by the same existing test or command may share a single `validation_only: true` task within `code.limits.max_covers_per_task`.

### 3. Configurable limit enforced at write time

- `MAX_COVERS_PER_TASK` is removed from `src/infra/harness/board/backlog/types.rs` and replaced by `code.limits.max_covers_per_task` in `HarnessLimits` (`src/domain/config/settings/harness.rs`), defaulting to `5` and requiring `>= 1` like every other field in `[limits]`.
- It is documented in `config/code.toml`, `assets/harness/tools/add_task.toml`, and `assets/harness/tools/update_task.toml`.
- `covers` is required in `add_task.toml`.
- `add_task`, `update_task`, and `check_deliverable_fields` share `check_task_covers`, rejecting:
  - empty `covers`,
  - `covers.len() > code.limits.max_covers_per_task`, with an explicit error stating the count, objective IDs, and configured limit,
  - any `OBJ-x` not listed in the deliverable's `covers` or `removes`.
- When checking objective coverage at release time, an oversized task triggers its own explicit `max_covers_per_task` error rather than misleadingly reporting every listed objective as uncovered.

## Consequences

- Planning errors are caught immediately during `add_task` / `update_task` instead of failing at `release_deliverable`.
- Every task is mechanically tied to at least one objective declared in its deliverable's `covers` or `removes`, closing the untethered free-text channel at task level. (`specs.toml` membership of extra deliverable objectives and single-deliverable ownership across deliverables remain planning conventions rather than hard checks.)
- Users can tune `code.limits.max_covers_per_task` in `code.toml` without recompiling PenPen.
- `PenPlan` and `PenScribe` gain clear, testable boundaries while remaining independent of Build internals.
- Existing backlog tests or scripts that omitted `covers` must now supply at least one objective belonging to the deliverable.
