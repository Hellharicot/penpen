# PenPen: All-in-one LLM CLI Tool

[![CI](https://github.com/hellharicot/penpen/actions/workflows/ci.yaml/badge.svg)](https://github.com/hellharicot/penpen/actions/workflows/ci.yaml)
[![Crates](https://img.shields.io/crates/v/penpen.svg)](https://crates.io/crates/penpen)
[![Discord](https://img.shields.io/discord/1226737085453701222?label=Discord)](https://discord.gg/mr3ZZUB9hG)

PenPen is an all-in-one LLM CLI tool featuring a REPL, RAG, AI Tools & Agents, and More. 

## Install

### Package Managers

- **Rust Developers:** `cargo install penpen`
- **Homebrew/Linuxbrew Users:** `brew install penpen`
- **Pacman Users**: `pacman -S penpen`
- **Windows Scoop Users:** `scoop install penpen`
- **Android Termux Users:** `pkg install penpen`

### Pre-built Binaries

Download pre-built binaries for macOS, Linux, and Windows from [GitHub Releases](https://github.com/hellharicot/penpen/releases), extract them, and add the `penpen` binary to your `$PATH`.

## Features

### Multi-Providers

Integrate seamlessly with over 20 leading LLM providers through a unified interface. Supported providers include OpenAI, Claude, Gemini (Google AI Studio), Ollama, Groq, Azure-OpenAI, Github Models, Mistral, Deepseek, AI21, XAI Grok, Perplexity, Cloudflare, OpenRouter, Ernie, Qianwen, Moonshot, ZhipuAI, MiniMax, Deepinfra, VoyageAI, any OpenAI-Compatible API provider.

### Shell Completion

Add one line to the startup file of your shell, after `compinit` or Oh My Zsh for zsh. Tab then completes the options, and your models, roles, sessions, agents, RAGs and files.

| Shell      | File                                     | Line |
| ---------- | ---------------------------------------- | ---- |
| zsh        | `~/.zshrc`                               | `source <(COMPLETE=zsh penpen)` |
| bash       | `~/.bashrc`                              | `COMP_WORDBREAKS=${COMP_WORDBREAKS//:}; source <(COMPLETE=bash penpen)` |
| fish       | `~/.config/fish/completions/penpen.fish` | `COMPLETE=fish penpen \| source` |
| PowerShell | `$PROFILE`                               | `$env:COMPLETE = "powershell"; penpen \| Out-String \| Invoke-Expression; Remove-Item Env:\COMPLETE` |

In bash, the first part is needed to complete names with a `:`, such as models.

### Configuration

PenPen has two files in `~/.config/penpen/`. `:config` and `:clients` open them.

- **`clients.yaml`**: the services you use, and your active models. See [clients.example.yaml](clients.example.yaml).
- **`config.yaml`**: how PenPen behaves. Optional: it only needs what you change. See [config.example.yaml](config.example.yaml).

Keys stay in your environment: `MISTRAL_API_KEY`, `GEMINI_API_KEY`... or in `~/.config/penpen/.env`.

```yaml
# clients.yaml
llm:
  mistral:
    endpoint: eu
    models:
      codestral-latest:
      mistral-large-latest:
        reasoning: low
        price: { input: 0.5, output: 1.5 }
```

`endpoint` is the address PenPen contacts. Where a provider then works on your data is in its terms.

#### Choosing Models

`penpen --sync-models` finds the providers you have a key for, asks those you agree to for their models, and lets you choose the active ones. It then shows the changes to `clients.yaml`, keeps your comments, and warns you before it deletes a model you had given settings to. Run it again whenever you want the new models.

In the REPL, `:model` lists them all: the current one in green, the active ones, then in grey the others, which you can use too. Tab does the same after `:model`.

- What you leave out about a model comes from its API, then from the list bundled with PenPen. Few APIs give their prices: set `price` for exact costs.
- `shared`, in the output column, means that a model has one limit for what it reads and writes together, as Mistral's do.
- All the models available are kept in `~/.cache/penpen/models.yaml`, which you can delete.
- Azure OpenAI does not list your deployments: add them to `clients.yaml`.

### Starting PenPen

PenPen always answers in its REPL. What you give it on the command line sets it up:

```sh
penpen                              # Open the REPL
penpen why is the sky blue          # Open it, and send this first
penpen -f src/ -f Cargo.toml        # Attach files to your next message
penpen -f src/ explain              # Attach files, and send this
git diff | penpen write the commit  # Send this, with what is piped
penpen -a reviewer -s work          # Use an agent, in a session
penpen -c                           # Start in CODE mode
penpen --debug                      # Show each request as the provider gets it
```

Only `--info`, `--sync-models` and the `--list-*` options print something and exit. See `penpen --help` for all the options.

### REPL Mode

Experience an interactive Chat-REPL with features like tab autocompletion, multi-line input support, history search, configurable keybindings, and custom REPL prompts.

![penpen-repl](https://github.com/user-attachments/assets/218fab08-cdae-4c3b-bcf8-39b6651f1362)

#### Commands

A command is a thing, then what to do with it: `:session save`. The thing alone shows a list to choose from, with what is used now in green, and `:session work` opens it directly. Tab completes everything, and `:help` lists it.

| Command | Actions |
| --- | --- |
| `:role` | `show`, `edit`, `save`, `leave`, `delete` |
| `:session` | `show`, `edit`, `save`, `clear`, `compress`, `leave`, `delete` |
| `:agent` | `show`, `edit`, `leave`, `delete` |
| `:rag` | `show`, `docs`, `rebuild`, `sources`, `leave`, `delete` |
| `:phase`, in CODE mode | `specs`, `audit`, `plan`, `exec`, `review` |

- **Messages:** `:file`, `:retry`, `:copy`
- **PenPen:** `:help`, `:info`, `:config`, `:clients`, `:set`, `:model`, `:stats`, `:exit`
- **CODE mode:** `:code`, `:chat`, `:next`, `:reload`
- **Shortcuts:** `:w` is `:session save`, `:wq` also leaves, `:q` is `:exit`, `:@name` is `:agent name`

`:file src/` goes with your next message, and `:file src/ -- explain` is sent at once. Tab completes the paths, as it does for the documents of a RAG.

#### Runtime settings (`:set`)

`:set` alone shows what can be set, with the values now. `:set <key> <value>` changes one until you leave (`null` unsets it):

- `:set temperature <value>`, `:set top_p <value>`, `:set max_output_tokens <value>` — sampling parameters
- `:set stream <bool>`, `:set save <bool>`, `:set save_session <bool>`, `:set highlight <bool>`, `:set show_thinking <bool>`, `:set debug <bool>`, `:set use_tools <bool>`, `:set function_calling <bool>` — toggles
- `:set compress_threshold <value>`, `:set rag_top_k <value>`, `:set rag_reranker_model <value>` — session compression & RAG
- `:set reasoning <value>` — **Mistral models only** (explicit error otherwise); `null` removes the setting; any other value is injected as-is into the request body (JSON object e.g. `{"reasoning_effort": "high"}`, or a plain level e.g. `high`); no validation of levels is done client-side, the Mistral API is authoritative.

### Files and Other Inputs

| Input             | On the command line         | In the REPL                      |
| ----------------- | --------------------------- | -------------------------------- |
| Local files       | `-f image.png -f data.txt`  | `:file image.png data.txt`       |
| Local directories | `-f dir/`                   | `:file dir/`                     |
| By extension      | `-f 'src/**/*.rs'`          | `:file src/**/*.rs`              |
| Remote URLs       | `-f https://example.com`    | `:file https://example.com`      |
| External commands | ``-f '`git diff`'``         | ``:file `git diff` ``            |
| Last reply        |                             | `:file %%`                       |
| With a message    | `-f dir/ explain`           | `:file dir/ -- explain`          |

From a directory, PenPen takes the text files of your project: not those that are hidden, such as `.git` and `.env`, nor those ignored by `.gitignore` or `.ignore`, such as `target/`. Images are only taken by name or extension. What you name is always loaded, even if it is ignored.

### Role

Customize roles to tailor LLM behavior, enhancing interaction efficiency and boosting productivity.

![penpen-role](https://github.com/user-attachments/assets/023df6d2-409c-40bd-ac93-4174fd72f030)

> The role consists of a prompt and model configuration.

### Session

Maintain context-aware conversations through sessions, ensuring continuity in interactions.

![penpen-session](https://github.com/user-attachments/assets/56583566-0f43-435f-95b3-730ae55df031)

> The left side uses a session, while the right side does not use a session.

### RAG

Integrate external documents into your LLM conversations for more accurate and contextually relevant responses.

To change how they are presented to the model, set `rag.role` to a role whose prompt has `__CONTEXT__`, for what was found, and `__INPUT__`, for what you said.

![penpen-rag](https://github.com/user-attachments/assets/359f0cb8-ee37-432f-a89f-96a2ebab01f6)

### Function Calling

Function calling supercharges LLMs by connecting them to external tools and data sources. This unlocks a world of possibilities, enabling LLMs to go beyond their core capabilities and tackle a wider range of tasks.

We have created a new repository [https://github.com/sigoden/llm-functions](https://github.com/sigoden/llm-functions) to help you make the most of this feature.

#### AI Tools & MCP

Integrate external tools to automate tasks, retrieve information, and perform actions directly within your workflow.

![penpen-tool](https://github.com/user-attachments/assets/7459a111-7258-4ef0-a2dd-624d0f1b4f92)

#### Built-in Toolkits

Roles and agents can use the tools of CODE mode. Name them, or their toolkit, in `use_tools` of a role or an agent, or in `tools.use` in `config.yaml` for the rest:

| Toolkit | Tools | Use |
| --- | --- | --- |
| `read` | `run_read` | Reads the files of the current folder and its git history, without asking. |
| `shell` | `run_read`, `run_oracle`, `run_write` | Runs your `test_commands` and other checks, and shows you what a command changes before writing it. See [Commands Agents Can Run](#commands-agents-can-run). |
| `code` | `outline_file`, `find_symbol`, `find_references`, `trace_calls`, `rename_symbol` | Finds code by symbol. Only with [language servers](#language-servers). |
| `web` | `web_fetch`, `web_search` | Reads a page, and finds some. The search needs the key of a provider. |

The model gets the tools that you name at once. Those of a toolkit only take room once it has loaded it with `load_toolkit`, unless there is only one. Your own toolkits are in `tools/toolkits.yaml`: one with the same name as a built-in one replaces it.

#### Agents That Call Others

List in the `agent_card.yaml` of an agent those it may call. It then gets the `delegate` tool:

```yaml
name: lead
use_tools: read
delegates: [architect, dev]
```

The agent it calls has its own model, instructions and tools. It starts from nothing each time, so it only knows the task it is given, and only its final answer goes back. It cannot call others itself. What it spends counts in your session.

#### Web Search

`web_search` searches with Tavily, Linkup or Staan, whose keys are `TAVILY_API_KEY`, `LINKUP_API_KEY` and `STAAN_API_KEY`. Choose one with `search.use` in `clients.yaml`, or `:set search linkup` for now. The model gets the options of the one in use, such as the sites, the dates, the language or the depth of a search. See [clients.example.yaml](clients.example.yaml) for the defaults, and for where they process your searches.

#### AI Agents (CLI version of OpenAI GPTs)

AI Agent = Instructions (Prompt) + Tools (Function Callings) + Documents (RAG).

![penpen-agent](https://github.com/user-attachments/assets/0b7e687d-e642-4e8a-b1c1-d2d9b2da2b6b)

## Custom Themes

PenPen supports custom dark and light themes, which highlight response text and code blocks.

![penpen-themes](https://github.com/hellharicot/penpen/assets/4012553/29fa8b79-031e-405d-9caa-70d24fa0acf8)

## Commands Agents Can Run

In CODE mode, agents can read your project without asking, with `ls`, `cat`, `head`, `tail`, `wc`, `du`, `grep`, `rg`, `find`, `sort`, `uniq`, `which` and `git status/log/diff/show/blame/ls-files/ls-tree/branch/rev-parse`. Options that write a file or run another program are refused, and so are paths outside the project.

List in `config.yaml` the other commands you trust:

```yaml
code:
  test_commands:    # check the work
    - cargo test
    - cargo clippy
  read_commands:    # read more
    - jq
```

Each entry is the start of a command: `cargo test` allows `cargo test --lib`, but not `cargo publish`. An entry accepts any arguments after it, so `git` alone would allow all of git. Each entry of `test_commands` must also work as it is, on the whole project, as PenPen runs it before a review can approve your branch.

PenPen also runs the success command of a task before accepting it as done, when all of it is allowed, such as `cargo test && ! grep -rn old_name src`. Otherwise it trusts the agent's report.

Commands can be joined with `|`, `&&`, `||` and `;`: each one is checked, and if one is not allowed, none runs. `$(...)`, variables and writing to a file are never automatic. Everything else goes through the sandbox.

### The Sandbox

On Linux, with [Bubblewrap](https://github.com/containers/bubblewrap) (`bwrap`) 0.11 or later, all but what only reads runs in a sandbox. It has no network, no API keys, and nothing of your home folder but toolchains such as `~/.cargo` and `~/.rustup`. Git is read-only. What it writes in the project is kept apart:

- With `run_write`, you see the diff, and nothing is written before you accept it. Files that Git ignores, such as `.env` or what is in `target`, are listed apart, and only written if you pick it.
- With `run_oracle`, for checks, it is thrown away. You are not asked anything, even for those that are not listed.

An agent can ask to run a command outside of the sandbox, to download a dependency for example. You are then always asked. You are asked for every command that is not listed when there is no `bwrap`, or an older one, and when you start PenPen in your home folder.

#### Your `test_commands`

They run in the sandbox too, without asking, as they run code that agents wrote. What they write is thrown away, except:

- Lock files, such as `Cargo.lock`, which are written to the project.
- What they generate in folders that Git ignores, such as `target`. It is kept for the next tests, apart from your own, in `~/.cache/penpen/sandbox`. You can delete it. PenPen does when a project was not tested for 30 days, and when a test changes your sources, as with `cargo clippy --fix`.

To keep the rest, such as snapshots, an agent runs the same command with `run_write`, and you see the diff.

Tests that need the network, Docker, a variable of your shell or files of your home folder fail there. List them in `outside_sandbox` too, to run them as they are:

```yaml
code:
  test_commands:
    - cargo test
    - npm run e2e
  outside_sandbox:
    - npm run e2e
```

These, your language servers, and all your `test_commands` where there is no sandbox, run the code of agents on your machine. List only what you would run yourself. They do not get your API keys: neither the variables of the `.env` file of PenPen, nor those that end with `_API_KEY`.

### Agents That Do Not Ask

With `yes_man: true` in its `config.yaml`, an agent writes its changes to the project, and its renames, without asking. You still see the diffs. Files that Git ignores are never written this way. It works for your own agents and for those of CODE mode, such as `agents/%dev%/config.yaml`. It never applies outside of the sandbox, nor to changes of an approved backlog, to the next phase or to questions.

## The Scope of Each Task

Before a task starts, `%outliner%` traces its scope in the current code: the critical path, the symbols to change, what they affect, and the files to change. The outline is kept with the task in `backlog.yaml`, and `%dev%` gets it with the task.

When `%dev%` finds that the outline misses something, it stops and says what. The outline is then completed, and the task goes on. This can happen twice per task, then it counts as a failed attempt. A task cannot be finished while files outside its outline are changed, except `.gitignore` and lock files such as `Cargo.lock`.

When `%outliner%` finds that an earlier task already did the work, PenPen runs the success command of the task, if it is allowed, and closes it without starting `%dev%`.

In the review, `%tester%` may only change tests: PenPen undoes its other changes after each command. What it finds goes to `%reviewer%`, who can ask for changes. The review can only approve the branch once `%tester%` has run one of the `test_commands`, and all of them pass, run as you listed them. Tests are known by the usual names, such as `tests/`, `test_cart.py`, `cart_test.go` or `cart.spec.ts`, and the `#[cfg(test)]` modules of Rust files count too.

### Language Servers

Agents can trace the code with your language servers, instead of reading whole files. List them in `config.yaml`:

```yaml
code:
  language_servers:
    - command: rust-analyzer
      languages: { rs: rust }          # file extension: LSP language id
      initialization_options:          # optional, specific to the server
        checkOnSave: false
```

In CODE mode, only the agents that need them get these tools:

| Tool | Agents | Use |
| --- | --- | --- |
| `outline_file` | `%explorer%`, `%outliner%` | What is in this file, and on which lines? |
| `find_symbol` | `%explorer%`, `%outliner%` | Where is this defined? With its code, if asked. |
| `find_references` | `%explorer%`, `%outliner%` | What uses it, function by function? |
| `trace_calls` | `%outliner%` | What does this function call, and what calls it? |
| `rename_symbol` | `%dev%` | Renames it everywhere, once you have accepted. |

A server starts when an agent first needs it and stops when that agent is done, to free its memory. It then has to index the project again for the next one. Outside of CODE mode, it stops when you leave PenPen. An agent waits for that up to `language_server_timeout_secs` (120 by default).

No server runs unless you list it, as it may run code of the project (`build.rs` and macros for rust-analyzer). PenPen starts `command` itself, without any editor: it must be in the `PATH`, or be a full path. `config.example.yaml` has examples for other languages. Without any, `%outliner%` works with text searches.

## Override a Harness Agent's Configuration

Each harness agent (e.g. `%specifier%`) can be customized without modifying the embedded files: create a dedicated folder in your user configuration:

```
~/.config/penpen/agents/%<role>%/config.yaml
```

For example, to make `%specifier%` use Mistral Small instead of the default model (`models.code`):

```yaml
# ~/.config/penpen/agents/%specifier%/config.yaml
model: mistral:mistral-small-latest
```

The fields supported in this `config.yaml` are: `model`, `temperature`, `top_p`, `reasoning`, `stream`, `use_tools`, `agent_prelude`, `instructions`, `variables` and `yes_man`.

In custom REPL prompts (`left_prompt` / `right_prompt`), two placeholders are available: `{reasoning}` = the model's configured reasoning level (e.g. `high`, from `reasoning` in `clients.yaml`; empty if none) and `{thinking}` = the last `<think>...</think>` block of the last assistant message (empty if none).

In the same `~/.config/penpen/agents/%<role>%/` folder, you can also override the agent card (`agent.yaml`) and its messages file (`messages.md`).

Finally, environment variables of the form `%ROLE%_MODEL` (e.g. `SPECIFIER_MODEL=mistral:mistral-small-latest`) also work to override a role's model.

## Documentation

- [Chat-REPL Guide](https://github.com/hellharicot/penpen/wiki/Chat-REPL-Guide)
- [Command-Line Guide](https://github.com/hellharicot/penpen/wiki/Command-Line-Guide)
- [Role Guide](https://github.com/hellharicot/penpen/wiki/Role-Guide)
- [RAG Guide](https://github.com/hellharicot/penpen/wiki/RAG-Guide)
- [Environment Variables](https://github.com/hellharicot/penpen/wiki/Environment-Variables)
- [Configuration Guide](https://github.com/hellharicot/penpen/wiki/Configuration-Guide)
- [Custom Theme](https://github.com/hellharicot/penpen/wiki/Custom-Theme)
- [Custom REPL Prompt](https://github.com/hellharicot/penpen/wiki/Custom-REPL-Prompt)
- [FAQ](https://github.com/hellharicot/penpen/wiki/FAQ)

## License

PenPen
Copyright (c) 2026 Hellharicot

This product is a fork of [aichat](https://github.com/sigoden/aichat),
Copyright (c) 2023-2025 sigoden, licensed under MIT / Apache-2.0.

PenPen is made available under the terms of either the MIT License or the Apache License 2.0, at your option.

See the LICENSE-APACHE and LICENSE-MIT files for license details.
