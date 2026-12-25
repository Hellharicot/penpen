# Changelog

## 0.2.0 - 2026-12-25

### Added

- CODE mode now keeps cumulative input/cached/output tokens, cost and request count in `.penpen/harness/usage.yaml`. The total survives restarts without writing debug events, and is archived or deleted with its feature. Older runs can still be restored from `logs.csv`.
- Quit and save flows are transactional across tabs. `:wq` now commits a planned save-and-quit transaction, including in non-interactive mode, rather than saving each tab independently.

### Changed

- CHAT/ACP and CODE activity logs are disabled by default. Set `chat.activity_log: true` or `code.activity_log: true` explicitly for debugging; ACP retains its per-session log subdirectories when enabled.
- Prompt dates are frozen per session and request, keeping prompt prefixes stable for provider caches. Explicit dates remain idempotent.
- The harness reduces sub-agent overhead, supports configurable wrap-up nudges and signed task commits, keeps durable explorations, and tightens explorer and planner prompts.
- The TUI caches rendered circuit-buffer prefixes to eliminate input lag.
- The internal hexagonal refactor is now guarded by architecture and module-coupling tests.
- The minimum supported Rust version is 1.100.

### Migration notes

- Rename `max_rounds` to `max_rounds_before_nudge` in CODE configuration. The per-agent override is `code.agents.<role>.max_rounds_before_nudge`.
- Rename the saved-session field `role_name` to `agent`.
- The legacy `activity.csv` compatibility path has been removed; current activity logs use `logs.csv`.
