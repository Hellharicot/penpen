# Changelog

## Unreleased

### Added

- `check_commands` in `tools.toml`: for each file extension, the command that says whether the code compiles, such as `rs = "cargo check --tests"`. In CODE mode, PenDev can run it, and no task is committed while it fails.
- `trace_ahead` in `code.toml`: how many of the next tasks PenTrace prepares while PenDev works. It is 1 by default, and 0 traces each task in its turn.

### Changed

- In CODE mode, PenTrace works on the next task while PenDev builds the one before, also within a deliverable and when one depends on the other. A commit no longer undoes an outline: what it cites is found again where it moved, and PenTrace only completes it where that code changed. `summary.txt` says how many were reused, moved, amended or traced in full.
- In CODE mode, PenDev starts from the code it needs: PenTrace names the functions and types that matter, language servers find them, and PenPen gives their current code with the task. PenDev no longer gets whole explorations: PenTrace keeps the facts that the task needs.
- The next deliverable starts sooner. Tags and summaries wait for the last one, then run at the same time, and only the trim of the whole branch is left. With `async_oracle`, the acceptance command runs in the copy that is already built. Nothing changes when each deliverable has its own review or merge.
- In a review, several PenTest run at the same time, each in its own copy: see `max_parallel_tests` in `code.toml`.
- After a final review that asked for changes, the next one reads only what changed since, and runs the whole test suite once.
- Language servers stay on during the whole build, instead of starting again for each task.
- **YAML is gone.** What you read or change is now TOML, and what only PenPen reads is JSON. Nothing written by an older version is read: see the migration notes.
- The configuration is five files in `~/.config/penpen/`: `config.toml`, `clients.toml`, `tools.toml`, `tui.toml` and `code.toml`. `:config <file>` opens one.
- Each file is reloaded alone. Changing one no longer resets what you set while PenPen runs, and a mistake in one does not hold up the others.
- In `clients.toml`, the active models are a list, apart from their settings. Turning a model off keeps its settings.
- `specs.toml` and `backlog.toml` have a table for each objective, deliverable and task, named by its id.
- The settings of an agent file are in TOML, between two lines of `+++`. An agent whose settings cannot be read is an error: it used to start without its model and tools.

### Fixed

- With `async_oracle`, a task whose success command kept failing went back to PenDev until you had to decide. PenBuild now chooses who goes on from the second failure, so PenFix or PenSearch can find the cause first. Accepting such a task as done no longer fails.
- A PenTest that started while another one waited for an answer lost its copy of the branch, and could do nothing.
- A mistake in a configuration file is shown in the pane you look at, with its line. In CHAT mode, it was only in the log.

### Migration notes

- Finish or close the run of CODE mode before you update. Its documents, its archives and your saved sessions are not read by this version.
- Write your settings in the new files, from those in [`config/`](config/). The trusted commands, `read_dotfiles`, `oracle_timeout_secs`, `max_command_length` and the language servers moved from `code` to `tools.toml`, as did `search` and `files.loaders`. `colors` moved to `tui.toml`.
- `null` is no longer a value: leave the setting out, or empty. `models.code = ""` uses the model to chat with.
- `PENPEN_CONFIG_FILE` is gone: `PENPEN_CONFIG_DIR` moves all the files.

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
