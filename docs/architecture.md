# Architecture

PenPen is a single Rust binary. This page says how its code is organized, how a message becomes a request and a reply, and the rules it keeps, each with the test that guards it. Why CODE mode and the terminal UI are built as they are is in the [decisions](adr/).

## Modules

| Module | What it does |
| --- | --- |
| `main.rs` | The composition root: wires `base`, `domain`, `infra`, and `ui`, starts ACP, runs piped queries, or opens the TUI |
| `base/` | Generic utilities and shared primitives (`abort_signal`, `activity`, `common`, `crypto`, `html_to_md`, `icons`, `path`, `style`): knows no other top-level folder |
| `domain/` | Pure business types and ports (`client/`, `commands/`, `config/`, `conversation/`, `harness/`, `session/`, `tools/`, `ui_port.rs`), with no I/O: depends only on `base/` |
| `infra/` | Infrastructure adapters (`acp/`, `chat/`, `client/`, `commands/`, `harness/`, `storage/`, `sys/`, `tools/`): implements domain ports, runs conversations/commands/CODE mode, talks to providers, OS, filesystem, and network; never depends on `ui/` |
| `ui/` | User interface adapters (`cli.rs`, `mascot.rs`, `render/`, `spinner.rs`, `terminal.rs`, `tui/`): never depends on `infra/` |

## How a Message Goes

1. **The TUI** (`ui/tui/`) reads a line. A command (`:agent coder`) runs in `infra/commands/`; anything else is a message.
2. **The input** (`infra/chat/input.rs`) gathers the message, its attachments, and the role: the system prompt and settings of the agent or session in use (`domain/conversation/role.rs`).
3. **The turn** (`infra/chat/turn.rs`) asks the client for a reply, streamed when it can.
4. **The client** (`infra/client/`) finds the provider of the model. Its `WireFormat` writes the request in the provider's own API and reads its reply; `transport/` sends it.
5. **Tool calls** in the reply run in `infra/chat/tools.rs`: those of `infra/tools/`, those of CODE mode through `infra::chat::NativeTools`, and `delegate` to another agent. Their results go back to the model, until it answers without a call.
6. **The reply** is rendered by `ui/render/` as it arrives, then kept in the session, if there is one.

With `penpen acp` (`infra/acp/`), the client takes the place of the TUI and of `ui/render/`. The conversation then has an `Editor` (`domain/conversation/editor.rs`): the turn shows it what happens, and the tools ask it what they would ask the terminal. Tools work in the folder of their conversation, from `AppContext::project`.

In CODE mode, the TUI sends messages to the pilot of the current phase (`infra/harness/flow/pipeline.rs`). The harness runs its agents with their own system prompts and a fixed set of tools each (`domain/harness/assets.rs`), and the build loop runs the tasks one at a time (`infra/harness/flow/pipeline/task.rs`, `run_tasks`). Agents share their work through the documents of the blackboard, in `.penpen/harness/` at the root of the project.

## Where Things Are Kept

| What | Where |
| --- | --- |
| Settings | `config.toml`, `clients.toml`, `tools.toml`, `tui.toml` and `code.toml` in `~/.config/penpen/`, and an optional `.env` for keys |
| Agents, sessions, your tools | `~/.config/penpen/agents/`, `sessions/`, `tools/` |
| The list of models, the copies of `_tester` | `~/.cache/penpen/` |
| CODE mode: documents, approvals, conversations, archives | `.penpen/harness/` in the project, ignored by Git |
| The models PenPen knows | `models.toml` in this repository, built into the binary |
| Prompts of the agents, tool schemas, built-in agents | `assets/`, built into the binary |

## The UI Layer

The logic never prints nor prompts. It says what happens and asks its questions through `domain::ui_port`:

- **What it shows:** notes (`say!(Done, "task {} done.", id)`), text as it is (`show!`), headings, and the moods of the mascot.
- **What it asks:** a choice, several, a pick in a long list, a confirmation, a text, a secret, an answer that is checked.

The Ratatui TUI (`ui/tui/bridge.rs`) implements the `Ui` trait for interactive sessions, routing output and prompts to the Design, Plan, and Build circuits without touching business logic. The plain terminal backend (`ui/terminal.rs`) remains for piped non-interactive runs and standalone CLI wizards (`--sync-models`, first-run). `infra/acp/server.rs` installs `NoTerminal`, which logs notes instead of writing to stdio. Only the terminal's own output prints: `ui/terminal.rs`, `ui/mascot.rs`, `ui/render/`, and `main.rs` (for `--info` and `--list-*`).

In tests, `domain::ui_port::recorder::record` captures what code shows and gives it scripted answers.

## Colors

Everything is drawn as lines of styled spans (`base/style.rs`), colored by role: a heading, a keyword, a warning. By default, each role is one of the 16 colors of the terminal, so PenPen takes the look of its theme; `colors` in `tui.toml` changes any of them. Code blocks are highlighted by syntect, with a theme whose colors are roles. The same lines map to the `Line` and `Span` of Ratatui later.

## Rules, and What Guards Them

| Rule | Guarded by |
| --- | --- |
| `src/` contains only `base/`, `domain/`, `infra/`, `ui/`, and `main.rs` | `src_top_level_contains_only_four_layers_and_main` in `tests/architecture.rs` |
| `src/domain/` stays pure: no I/O, runtime, logging, or adapter imports | `domain_has_no_io_or_adapter_imports` in `tests/architecture.rs` |
| `infra/` never imports `crate::ui::*` | `logic_does_not_import_ui` in `tests/architecture.rs` |
| Every `mod.rs` holds only `mod` and `use` lines, with no logic or constants | `mod_rs_only_declares_modules_and_imports` in `tests/architecture.rs` |
| `infra/commands/` imports neither `harness` nor `storage` | `infra_commands_does_not_import_harness_or_storage` in `tests/architecture.rs` |
| Leaf modules do not take the whole `AppContext`, and macros are imported by name | `leaf_modules_do_not_take_the_whole_app_context`, `macros_are_imported_by_name` in `tests/architecture.rs` |
| Strict hexagonal boundaries (`base -> base`, `domain -> {base, domain}`, `infra != ui`, `ui != infra`), no file uses an ancestor, no file-to-file cycles, no sibling folder-to-folder cycles anywhere in `src/`, and no leaf module uses `infra/chat/context.rs` (production code, no exceptions) | `layers_respect_hexagonal_boundaries`, `no_file_uses_an_ancestor`, `no_files_depend_on_each_other`, `no_sibling_folders_depend_on_each_other`, `leaf_modules_do_not_use_app_context` in `tests/coupling.rs` (`cargo test --test coupling -- --ignored`) |
| No `unsafe`, unused dependencies, wildcard/glob-enum imports, `#[allow]`, or unfulfilled `#[expect]` | `[lints]` in `Cargo.toml` (`deny`); `too_many_lines`, `too_many_arguments`, `type_complexity`, `struct_excessive_bools`, `fn_params_excessive_bools`, `excessive_nesting` (threshold `4` in `clippy.toml`), `unused_self`, `unused_async`, `match_same_arms`, and `missing_fields_in_debug` are `warn` |
| Production files stay focused (500-line soft limit, excluding tests) | CI job `file-size-warn` in `.github/workflows/ci.yaml` (warnings) |
| No AI contributors in commit trailers (`Co-authored-by`, `Signed-off-by`) | CI job `no-ai-coauthor` in `.github/workflows/ci.yaml` |
| Only the terminal prints or prompts | `only_the_terminal_prints_or_prompts` in `tests/architecture.rs` |
| Each provider is one folder, uses no other provider, and leaves the bytes to `transport` | `every_folder_is_one_provider`, `providers_use_no_other_provider`, `providers_do_not_use_transport`, `shared_provider_code_names_no_provider` |
| `chat` does not name the harness | `chat_does_not_name_the_harness` |
| What each provider is sent does not change by accident, such as storing data on its side | The snapshots of `tests/provider_traffic/`, written by `infra/client/provider_traffic_tests.rs` |
| Each agent of CODE mode has exactly its tools | The tool matrix in `domain/harness/assets.rs` (`isp_matrix_exhaustive_*`) |
| Each provider tells the user what to do for their data, and Mistral comes first | `the_user_is_told_about_the_data_of_each_provider_and_mistral_is_first` in `infra/client/providers/list.rs` |
| Search tries the most European provider first | `search_providers_are_tried_from_the_most_european` in `infra/storage/tests.rs` |
| What PenPen keeps is readable by its owner only | `what_penpen_keeps_is_for_its_owner_only` in `infra/storage/tests.rs` |
| The example configuration shows every default, and is valid | `examples_are_valid` in `infra/storage/tests.rs` |
| The built-in agents are written like those of CODE mode | `the_built_in_agents_are_written_like_those_of_code_mode` in `infra/storage/agents.rs` |

Some limits are intentional: `tests/coupling.rs` excludes `#[cfg(test)]` code and cannot see links passed only as file paths or strings; `domain/ui_port.rs` keeps an in-memory global `UI` registry (with no I/O or outward layer dependencies).

Some rules have no test, and depend on review: PenPen has no telemetry and contacts nothing the user did not configure; nothing is saved without the user asking; a provider's EU endpoint is the default when it takes ordinary keys.
