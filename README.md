# PenPen
[![License](https://img.shields.io/crates/l/penpen.svg)](LICENSE-MIT)
[![Crates.io](https://img.shields.io/crates/v/penpen.svg)](https://crates.io/crates/penpen)
[![CI](https://github.com/hellharicot/penpen/actions/workflows/ci.yaml/badge.svg)](https://github.com/hellharicot/penpen/actions/workflows/ci.yaml)

```text
*;;,     PenPen — multi-provider LLM chat & parallel coding harness
( ^ >    Local tools · LSP · ACP · configurable approval gates
/u  )]   No server · no account · no telemetry
\ _/_    MIT or Apache 2.0
```

## Why PenPen

- **Any provider, any model.** Mistral, OpenAI, Anthropic, Gemini, Azure, and
  any server with the OpenAI API, local ones such as Ollama included.
- **Your data stays yours.** Tools and sessions are local, calls are stateless,
  and PenPen has no server, no account and no telemetry. What it keeps on your
  disk, only you can read.
- **You stay in control.** Agents read your project freely, but ask before
  running a command you did not list, and you choose when to check their work:
  each change, each task, or the whole branch.
- **European by default.** PenPen starts with Mistral, on its EU endpoint, and
  with Staan, a search API hosted in France. Each is one line away from another.
  [Why PenPen is European](docs/why-european.md).
- **Open source**, under MIT or Apache 2.0.

## Meet PenPen

PenPen is also the mascot: a penguin with its drink, who keeps you company in
the terminal.

```text
*;;,     *;;,     *;;,
( o >    ( - >    ( x >
/u  )]   /u  )]   /u  )]
\ _/_    \ _/_    \ _/_
```

It says hello when PenPen starts, and sits in the status line above your input.
While a reply arrives, it follows the text and blinks now and then. Its eye
shows how things went: `^` when work is done, `@` when you are asked something,
`x` after an error. `tui.mascot: false` sends it home.

## Two Ways to Work

**CHAT mode** is an interactive TUI. Ask a question, attach files, URLs or the
output of a command, and talk with the model alone or with an agent. An agent is
a model with a system prompt and, if you give them, tools and other agents to
call. PenPen comes with `coder`, which changes your code and runs your tests,
`researcher`, which searches the web, and `reviewer`, which reviews a change.
Your own agents are Markdown files. It suits questions and small tasks.

```sh
penpen -f src/parser.rs why does this panic on empty input
penpen -a coder add a --verbose flag to the CLI
git diff | penpen -a reviewer
```

**CODE mode** is for features. Instead of one agent that does everything, it
runs a pipeline:

1. **Specs**: you describe what you want, and `_specifier` asks questions until
   it is clear and testable.
2. **Audit**, optional: `_auditor` checks that the specs can be built on your
   code.
3. **Plan**: `_planner` designs the change, and `_backlogger` breaks it into
   small tasks.
4. **Exec**: each task is scoped by `_outliner`, built by `_dev`, checked by
   its success command, and committed. When one fails, `_lead` chooses who
   helps.
5. **Review**: `_reviewer` checks the whole branch against the specs, with
   `_tester` trying the cases the tests miss. Then you merge, ask for changes,
   or abandon.

Each agent knows only its mission and has only the tools it needs, and they
share their work through documents that you can read and change. PenPen asks you
before each phase.

```sh
cd my-project && penpen -c
```

## In Your Editor

`penpen acp` brings CHAT to the editors that speak the
[Agent Client Protocol](https://agentclientprotocol.com), such as Neovim with
CodeCompanion. See [PenPen in Your Editor](docs/acp.md).

## Install

Install from [crates.io](https://crates.io/crates/penpen) with Rust 1.100 or
later:

```sh
cargo install penpen
```

Then run `penpen`: it asks for a provider, its key and your models. Icons need a
[Nerd Font](https://www.nerdfonts.com) in your terminal.

## Documentation

| Page                                           | What is in it                                                                         |
| ---------------------------------------------- | ------------------------------------------------------------------------------------- |
| [Getting Started](docs/getting-started.md)     | Install, the first run, the command line, shell completion                            |
| [Chat](docs/chat.md)                           | The TUI, its commands, files, agents, sessions, costs                                 |
| [PenPen in Your Editor](docs/acp.md)           | `penpen acp`, CodeCompanion, approvals                                                |
| [Tools](docs/tools.md)                         | Toolkits, web search, the commands agents can run, language servers                   |
| [CODE Mode](docs/code-mode.md)                 | The phases, checking the work, tasks, the review, the end of a feature                |
| [Configuration](docs/configuration.md)         | Providers and models, `config.yaml`, environment variables                            |
| [Privacy](docs/privacy.md)                     | What PenPen keeps, what providers get, and what to ask them                           |
| [Why PenPen Is European](docs/why-european.md) | The choices behind the defaults                                                       |
| [Decisions](docs/adr/)                         | Why CODE mode and the terminal UI are built as they are                               |
| [Architecture](docs/architecture.md)           | How the code is organized, and the rules it keeps                                     |
| [Contributing](CONTRIBUTING.md)                | Building, testing, commits, and checklists for adding a provider, a setting or a tool |

[config.example.yaml](config.example.yaml) and
[clients.example.yaml](clients.example.yaml) describe every setting.

## License

PenPen is available under the terms of either the MIT License or the Apache
License 2.0, at your option. See [LICENSE-MIT](LICENSE-MIT) and
[LICENSE-APACHE](LICENSE-APACHE).

Copyright (c) 2026 Hellharicot. PenPen builds on [sigoden/aichat](https://github.com/sigoden/aichat), Copyright
(c) 2023-2025 sigoden, licensed under MIT or Apache 2.0.
