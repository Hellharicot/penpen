# Contributing to PenPen

Thank you for helping. PenPen has a few principles that its code keeps on purpose: read [the architecture](docs/architecture.md) first, and [why PenPen is European](docs/why-european.md) for the choices behind its defaults.

## Building and Testing

PenPen needs Rust 1.100 or later (with edition 2024).

```sh
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

With `rust-analyzer` and `rust-src` installed, run the semantic coupling checks as well:

```sh
cargo test --test coupling -- --ignored
```

CI runs build, tests, clippy, and format checks on Linux, macOS, and Windows (with warnings denied), `coupling` on Linux (pinned to Rust 1.100.1), `no-ai-coauthor`, and `file-size-warn` on Linux. All required checks must pass before a change is merged.

Tests never touch your own configuration or CODE session: in tests, the configuration folder is a temporary one, and so is the project of CODE mode.

## Principles to Keep

- **Your data stays yours.** No telemetry, no server, nothing contacted that the user did not configure. Nothing is saved unless the user asks, and what is saved is readable by its owner only.
- **Calls are stateless.** Each request carries what the model needs. Never turn on storage on the provider's side, such as `store: true`.
- **European by default, open to all.** European services come first, and every provider and model stays supported as well as the others.
- **The logic never prints nor prompts.** It goes through `domain::ui_port`: `say!`, `show!`, `ui_port::confirm`, `ui_port::choose`… An architecture test refuses anything else.
- **Strict hexagonal boundaries and no cycles.** `src/` holds only `base/`, `domain/`, `infra/`, `ui/`, and `main.rs` (the composition root). `base/` knows only itself; `domain/` has no I/O, runtime, logging, or adapter imports and depends only on `base/` and `domain/`; `infra/` never imports `ui/`; `ui/` never imports `infra/`. `tests/coupling.rs` enforces with `rust-analyzer` that no file uses a file above it, no files depend on each other in a cycle, and no sibling folders depend on each other at any level of `src/` (with no exceptions). `tests/architecture.rs` enforces that every `mod.rs` holds only `mod` and `use` lines, `infra/commands/` imports neither `harness` nor `storage`, `infra/chat/` never names `harness`, and leaf modules do not take the whole `AppContext`.
- **Compiler and Cargo lints stay strict.** `Cargo.toml` denies `unsafe_code`, `unused_dependencies`, `wildcard_imports`, `enum_glob_use`, `allow_attributes`, `allow_attributes_without_reason`, and `unfulfilled_lint_expectations`. Do not use `#[allow(...)]`; when an exception is truly needed (such as independent config booleans or large test scenarios), use `#[expect(..., reason = "...")]`. Keep functions and types focused: `too_many_lines`, `too_many_arguments`, `type_complexity`, `struct_excessive_bools`, `fn_params_excessive_bools`, `excessive_nesting` (threshold `4` in `clippy.toml`), `unused_self`, `unused_async`, `match_same_arms`, and `missing_fields_in_debug` are enabled as warnings (while existing debt is cleaned up in batches). The CI job `file-size-warn` also warns on production files over 500 lines (excluding tests).
- **Narrow agents in CODE mode.** Each agent has its mission and only the tools it needs. Its prompt says what to do, in positive statements, without human traits.

## Commits

Commits follow [Conventional Commits](https://www.conventionalcommits.org): `type(scope): subject`, with `!` when a setting, a command or a file of the user stops working as before.

```
feat(search): Staan is the default search

- Without a choice, Staan comes first, then Linkup, then Tavily
- The README and tools.toml say so
```

The subject says what changes for the user, in plain words. The body lists the changes, one per line. Commit messages, code comments and documentation are written simply: short sentences, common words, no jargon when a plain word exists.

Do not add AI tools or assistants as contributors or co-signers in commit metadata (`Author`, `Committer`, `Co-authored-by`, or `Signed-off-by` with Claude, Anthropic, OpenAI, Codex, ChatGPT, Copilot, Gemini, Cursor, etc.). Contributors to PenPen are human. The CI job `no-ai-coauthor` rejects AI co-signers in trailers. Mentioning in commit prose that a change was made with an AI assistant (such as Claude or PenPen) is fine, and descriptive trailers like `Assisted-by:` are not contributor tags.

## SOLID Review Checklist

Use this checklist when reviewing a pull request:

- **S — Single Responsibility**
  - Does each changed module or function have one clear reason to change?
  - Are new files focused and under the file-size threshold (excluding `#[cfg(test)]` modules), with no new catch-all (`common`, `utils`, `helpers`, `misc`)?
  - Did the change introduce or grow any `too_many_lines`, `too_many_arguments`, `type_complexity`, or excessive-bool warning?
- **O — Open/Closed**
  - Does adding a provider, search API, command, or agent stay inside its own folder/entry without scattering `match` arms across unrelated modules?
  - Do providers stay isolated from each other and from `transport/`?
- **L — Liskov Substitution**
  - Do new implementations of a `domain/` port preserve all behavioral contracts of existing ones (errors do not silently lose data, paths stay inside allowed folders, cancellation is respected)?
  - Are those contracts covered by tests shared across adapters where appropriate?
- **I — Interface Segregation**
  - Do leaf modules accept only the narrow trait, struct, or value they need (never the whole `AppContext` or `Conversation`)?
  - Does any new or modified trait in `domain/` stay small and cohesive, without methods that some implementors must stub out with `bail!` or no-ops?
  - In CODE mode, does each role receive only the tools it actually needs (`isp_matrix_exhaustive_*`)?
- **D — Dependency Inversion**
  - Do dependencies point inward (`ui` and `infra` -> `domain` -> `base`), with no `ui -> infra` or `infra -> ui` links?
  - Does `domain/` remain free of I/O, runtime, logging, and adapter imports?
  - Are new external dependencies wired in `main.rs` via a `domain/` trait port instead of called directly from logic?
  - Are sibling folders and files still acyclic (`cargo test --test coupling -- --ignored`)?

## Checklists

### A Provider

A provider is anything that answers PenPen's requests. Read the top of `src/infra/client/providers/mod.rs`, then:

1. Create its folder in `src/infra/client/providers/`, with its `mod.rs` and a `chat.rs` for its own requests and replies. Never share them with another provider, even when they look the same.
2. List its endpoints. When it has a European one that takes ordinary keys, make it the default; otherwise, offer it as an option and say what it requires.
3. Send nothing that stores data on its side.
4. Write its `privacy_note` in `src/infra/client/providers/list.rs`, and its row in [docs/privacy.md](docs/privacy.md): where it processes requests, what it keeps, and what the user can do. Link the sources.
5. Add its models to `models.toml`, with their limits and prices when known.
6. Add a test in `src/infra/client/provider_traffic_tests.rs`, and run it with `UPDATE_SNAPSHOTS=1` to write its snapshot. Read the snapshot: it is what the provider is sent.
7. Add it to [docs/configuration.md](docs/configuration.md).

### A Search API

Read the top of `src/infra/tools/web_search/mod.rs`, then:

1. Add its file there, with its `Api`, and what the model is told in `assets/search/`.
2. Add it to `SearchProvider`, and to `SearchProvider::ALL` after the more European ones.
3. Add its row to [docs/privacy.md](docs/privacy.md), and its settings to `config/tools.toml`.

### A Setting

1. Add it to its part in `src/domain/config/settings/`, and to its file in `src/infra/storage/file.rs`. A file only applies what it decides: when two decide of the same part, say which settings each one leaves alone.
2. Show it in its file in `config/`, with its default and a comment that says what it changes. `examples_are_valid` checks that the example is right.
3. Mention it in the docs, where the user would look for it.

### A Color

Add its role to `ROLES` in `src/base/style.rs`, in the group of where it shows (`reply`, `code`, `notes`), with one of the 16 colors of the terminal as its default and what it colors. Then add it to the `colors` of `config/tui.toml`.

### A Command

Add a line to `COMMAND_SPECS` in `src/domain/commands/catalog.rs`, its handler to `src/infra/commands/dispatch.rs`, and its function to the file of its thing under `src/infra/commands/`. Add it to [docs/chat.md](docs/chat.md).

### A Built-in Agent

Add its file to `assets/agents/`, and to `BUILT_IN` in `src/infra/storage/agents.rs`. Write it like the agents of CODE mode: a `description`, then the sections `<role>`, `<scope>`, `<protocol>`, `<stopping>` and `<output>`, in positive statements, without human traits. A test checks the sections.

### A Tool or an Agent of CODE Mode

1. Add the schema of a tool to `assets/harness/tools/`, and its name to `HARNESS_TOOLS` and `harness_tool_schema` in `src/domain/harness/assets.rs`.
2. Give it to the roles that need it in `harness_role_tool_cap`, and only to them, then update the matrix of the test `isp_matrix_exhaustive_*`.
3. An agent's prompt is in `assets/harness/agents/<role>/messages.md`. It says its purpose, position, end and way out: a test checks these four.

## Decisions

A change of how PenPen works, rather than of what it does, deserves an ADR in [docs/adr/](docs/adr/): the context, the decision, its consequences, and what stays open. Propose it before the code, so it can be discussed.
