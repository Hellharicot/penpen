# ADR 0005: From YAML to TOML and JSON

- **Status:** Accepted, built
- **Date:** 2026-12-30
- **Scope:** the configuration, the agent files, the tool declarations, the blackboard, the sessions
- **Amends:** the names of the files in [ADR 0001](0001-harness.md) and [ADR 0003](0003-increments.md), which keep those of their time

## Context

Every file of PenPen was YAML: what the user writes, what the agents write, and what only PenPen reads. There were two reasons:

- **Heritage.** PenPen comes from aichat, which uses YAML.
- **Readability.** YAML is much easier on the eye than JSON, and people read these files.

The second one still holds, and YAML is even a little easier to read than TOML. It no longer makes up for the rest.

**The packages behind it are no longer maintained.** `serde_yaml`, which most of Rust used, was marked as deprecated in March 2024. PenPen was on a fork, `serde_yaml_ng`, whose last release is of May 2024. Both rest on `unsafe-libyaml`, a translation of a C library to unsafe Rust, whose last release is of March 2024. All the files of the user went through it.

**RustSec has to stay clean.** CI runs `cargo audit`, which warned about `unsafe-libyaml`: [RUSTSEC-2024-0449](https://rustsec.org/advisories/RUSTSEC-2024-0449), unmaintained, "no fixed upgrade is available". An unmaintained package is only a warning, but a vulnerability found in it would fail CI, and no fixed version would come. The same audit showed how that goes: `eventsource-stream` had a vulnerability without a fixed version ([RUSTSEC-2026-0733](https://rustsec.org/advisories/RUSTSEC-2026-0733)), and PenPen had to replace it for CI to pass again. Better to leave YAML before that happens than after.

**YAML is not as well served in Rust as TOML and JSON.** Since `serde_yaml` stopped, several crates want to replace it, and none has clearly won. At the end of 2026:

| Crate | First release | State |
|---|---|---|
| `serde_yaml_ng`, `serde_norway` | 2024 | Forks of `serde_yaml`, without a release for two years or more |
| `serde_yml`, `serde_yaml_bw` | 2024 | Other successors, with releases in 2026 |
| `saphyr`, `serde-saphyr` | 2024, 2025 | Active, but young: one is still at 0.5, the other is already at its third major version |
| `toml`, `toml_edit` | 2014, 2017 | Active, more than 120 releases each |
| `serde_json` | 2015 | Active, 186 releases |

Moving to another YAML crate was possible. It would have been a bet on which one lasts, and maybe the same work again later.

**TOML is already the format of Rust for what people configure:** `Cargo.toml`, `clippy.toml`, `rustfmt.toml`. Cargo itself depends on it, and whoever works on PenPen reads it every day.

**TOML is more robust for what people write by hand:**

- **No indentation to get right.** In YAML, a few spaces more or less move a setting to another group, and the deepest ones were five levels down. In TOML, the name of a table says where it is: `[mistral.mistral-large-latest]`, `[D-1.T-2]`.
- **What is written is explicit.** A text has quotes, so it is never taken for a number, a boolean or nothing.
- **No `null`, which is a good thing.** A setting is there, or it is not. YAML had four ways to say that it is unset: leaving it out, `key:`, `key: null` and `key: ~`. The code had to accept them all, and for `models.code` they did not mean the same.

**The configuration had also grown into one long file,** `config.yaml`, about the colors of the TUI as well as the commits of CODE mode. Only the providers were apart.

## Decision

1. **What a person reads or changes is TOML. What only PenPen reads is JSON.**

   | TOML | JSON |
   |---|---|
   | The configuration, `ui_state.toml`, `toolkits.toml` | Sessions, and those of the agents |
   | `specs.toml`, `backlog.toml`, `inbox.toml` | `state.json`, `run.json`, `usage.json`, `increment.json`, `branch_trim.json` |
   | The settings of agent files, between `+++` | The traces and citations, whose 64-bit hashes do not fit the integers of TOML |
   | Tool declarations, and the bundled `models.toml` | The list of available models |

2. **One crate for TOML, `toml_edit`.** It keeps the order of the tables, which is the order of the clients and of the tasks, and the comments of `clients.toml` when PenPen changes it.

3. **Five files of configuration, one for each subject:** `config.toml`, `clients.toml`, `tools.toml`, `tui.toml` and `code.toml`. Each one is short enough to be read as a whole, and says by its name what is in it.

   Each is applied alone. Startup and hot reload are the same code: a file is read, checked, then replaces what it decides in `Settings`, and nothing else. `tools.toml` and `code.toml` share `HarnessSettings`, and `clients.toml` and `config.toml` share `ProviderSettings`: each one leaves the fields of the other alone. An invalid file keeps its previous settings until it is fixed.

4. **In a document, each thing is a table named by its id:** `[OBJ-1]`, `[D-1]`, `[D-1.T-2]`. A list of tables, `[[deliverables.tasks]]`, would not say where one is.

5. **No migration.** PenPen has one user so far. Reading the old files would have kept the packages that this decision removes.

## Alternatives

- **Another YAML crate.** The least work, but see the context: the choice would rest on crates that have not proved themselves yet.
- **TOML everywhere.** Its integers have 64 bits with a sign, so the hashes of the traces do not fit. It has no `null`, which sessions and states use. What only PenPen reads gains nothing from being pleasant to read, and JSON is parsed about ten times faster than YAML was on the sessions of a real run.
- **JSON everywhere.** It has no comments and no text on several lines, which the configuration and the specs need.
- **The crate `toml` instead of `toml_edit`.** It cannot change a file and keep its comments, as `--sync-models` does with `clients.toml`. Both come from the same project.

## Consequences

- `serde_yaml_ng` and `unsafe-libyaml` are gone, and the warning RUSTSEC-2024-0449 with them. So is the editor of YAML lines that PenPen had written for `clients.yaml`. The packages that replace them are maintained.
- To unset a setting, it is left out or commented out, and an empty text is as if it were. `models.code = ""` is the one case where being unset and being empty differ.
- A model whose name has a dot needs quotes in the name of its table. The error says so.
- A model cannot be named like a setting of a client, such as `params`.
- Comments in `specs.toml` and `backlog.toml` are lost when an agent changes them, as before.
