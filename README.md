# PenPen: All-in-one LLM CLI Tool

[![CI](https://github.com/hellharicot/penpen/actions/workflows/ci.yaml/badge.svg)](https://github.com/hellharicot/penpen/actions/workflows/ci.yaml)
[![Crates](https://img.shields.io/crates/v/penpen.svg)](https://crates.io/crates/penpen)
[![Discord](https://img.shields.io/discord/1226737085453701222?label=Discord)](https://discord.gg/mr3ZZUB9hG)

PenPen is an all-in-one LLM CLI tool featuring Shell Assistant, CMD & REPL Mode, RAG, AI Tools & Agents, and More. 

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

Integrate seamlessly with over 20 leading LLM providers through a unified interface. Supported providers include OpenAI, Claude, Gemini (Google AI Studio), Ollama, Groq, Azure-OpenAI, VertexAI, Bedrock, Github Models, Mistral, Deepseek, AI21, XAI Grok, Cohere, Perplexity, Cloudflare, OpenRouter, Ernie, Qianwen, Moonshot, ZhipuAI, MiniMax, Deepinfra, VoyageAI, any OpenAI-Compatible API provider.

### CMD Mode

Explore powerful command-line functionalities with PenPen's CMD mode.

![penpen-cmd](https://github.com/user-attachments/assets/6c58c549-1564-43cf-b772-e1c9fe91d19c)

### REPL Mode

Experience an interactive Chat-REPL with features like tab autocompletion, multi-line input support, history search, configurable keybindings, and custom REPL prompts.

![penpen-repl](https://github.com/user-attachments/assets/218fab08-cdae-4c3b-bcf8-39b6651f1362)

#### Runtime settings (`:set`)

In the REPL, `:set <key> <value>` modifies a runtime setting (`null` unsets the key):

- `:set temperature <value>`, `:set top_p <value>`, `:set max_output_tokens <value>` — sampling parameters
- `:set stream <bool>`, `:set save <bool>`, `:set save_session <bool>`, `:set highlight <bool>`, `:set show_thinking <bool>`, `:set dry_run <bool>`, `:set use_tools <bool>`, `:set function_calling <bool>` — toggles
- `:set compress_threshold <value>`, `:set rag_top_k <value>`, `:set rag_reranker_model <value>` — session compression & RAG
- `:set reasoning <value>` — **Mistral models only** (explicit error otherwise); `null` removes the setting; any other value is injected as-is into the request body (JSON object e.g. `{"reasoning_effort": "high"}`, or a plain level e.g. `high`); no validation of levels is done client-side, the Mistral API is authoritative.

### Shell Assistant

Elevate your command-line efficiency. Describe your tasks in natural language, and let PenPen transform them into precise shell commands. PenPen intelligently adjusts to your OS and shell environment.

![penpen-execute](https://github.com/user-attachments/assets/0c77e901-0da2-4151-aefc-a2af96bbb004)

### Multi-Form Input

Accept diverse input forms such as stdin, local files and directories, and remote URLs, allowing flexibility in data handling.

| Input             | CMD                                  | REPL                             |
| ----------------- | ------------------------------------ | -------------------------------- |
| CMD               | `penpen hello`                       |                                  |
| STDIN             | `cat data.txt \| penpen`             |                                  |
| Last Reply        |                                      | `.file %%`                       |
| Local files       | `penpen -f image.png -f data.txt`    | `.file image.png data.txt`       |
| Local directories | `penpen -f dir/`                     | `.file dir/`                     |
| Remote URLs       | `penpen -f https://example.com`      | `.file https://example.com`      |
| External commands | ```penpen -f '`git diff`'```         | ```.file `git diff` ```          |
| Combine Inputs    | `penpen -f dir/ -f data.txt explain` | `.file dir/ data.txt -- explain` |

### Role

Customize roles to tailor LLM behavior, enhancing interaction efficiency and boosting productivity.

![penpen-role](https://github.com/user-attachments/assets/023df6d2-409c-40bd-ac93-4174fd72f030)

> The role consists of a prompt and model configuration.

### Session

Maintain context-aware conversations through sessions, ensuring continuity in interactions.

![penpen-session](https://github.com/user-attachments/assets/56583566-0f43-435f-95b3-730ae55df031)

> The left side uses a session, while the right side does not use a session.

### Macro

Streamline repetitive tasks by combining a series of REPL commands into a custom macro.

![penpen-macro](https://github.com/user-attachments/assets/23c2a08f-5bd7-4bf3-817c-c484aa74a651)

### RAG

Integrate external documents into your LLM conversations for more accurate and contextually relevant responses.

![penpen-rag](https://github.com/user-attachments/assets/359f0cb8-ee37-432f-a89f-96a2ebab01f6)

### Function Calling

Function calling supercharges LLMs by connecting them to external tools and data sources. This unlocks a world of possibilities, enabling LLMs to go beyond their core capabilities and tackle a wider range of tasks.

We have created a new repository [https://github.com/sigoden/llm-functions](https://github.com/sigoden/llm-functions) to help you make the most of this feature.

#### AI Tools & MCP

Integrate external tools to automate tasks, retrieve information, and perform actions directly within your workflow.

![penpen-tool](https://github.com/user-attachments/assets/7459a111-7258-4ef0-a2dd-624d0f1b4f92)

#### AI Agents (CLI version of OpenAI GPTs)

AI Agent = Instructions (Prompt) + Tools (Function Callings) + Documents (RAG).

![penpen-agent](https://github.com/user-attachments/assets/0b7e687d-e642-4e8a-b1c1-d2d9b2da2b6b)

### Local Server Capabilities

PenPen includes a lightweight built-in HTTP server for easy deployment.

```
$ penpen --serve
Chat Completions API: http://127.0.0.1:8000/v1/chat/completions
Embeddings API:       http://127.0.0.1:8000/v1/embeddings
Rerank API:           http://127.0.0.1:8000/v1/rerank
LLM Playground:       http://127.0.0.1:8000/playground
LLM Arena:            http://127.0.0.1:8000/arena?num=2
```

#### Proxy LLM APIs

The LLM Arena is a web-based platform where you can compare different LLMs side-by-side. 

Test with curl:

```sh
curl -X POST -H "Content-Type: application/json" -d '{
  "model":"claude:claude-3-5-sonnet-20240620",
  "messages":[{"role":"user","content":"hello"}], 
  "stream":true
}' http://127.0.0.1:8000/v1/chat/completions
```

#### LLM Playground

A web application to interact with supported LLMs directly from your browser.

![penpen-llm-playground](https://github.com/user-attachments/assets/aab1e124-1274-4452-b703-ef15cda55439)

#### LLM Arena

A web platform to compare different LLMs side-by-side.

![penpen-llm-arena](https://github.com/user-attachments/assets/edabba53-a1ef-4817-9153-38542ffbfec6)

## Custom Themes

PenPen supports custom dark and light themes, which highlight response text and code blocks.

![penpen-themes](https://github.com/hellharicot/penpen/assets/4012553/29fa8b79-031e-405d-9caa-70d24fa0acf8)

## Commands Agents Can Run

In CODE mode, agents can read your project without asking, with `ls`, `cat`, `head`, `tail`, `wc`, `du`, `grep`, `rg`, `find`, `sort`, `uniq`, `which` and `git status/log/diff/show/blame/ls-files/ls-tree/branch/rev-parse`. Options that write a file or run another program are refused, and so are paths outside the project.

List in `config.yaml` the other commands you trust:

```yaml
test_commands:    # check the work
  - cargo test
  - cargo clippy
read_commands:    # read more
  - jq
```

Each entry is the start of a command: `cargo test` allows `cargo test --lib`, but not `cargo publish`. An entry accepts any arguments after it, so `git` alone would allow all of git. Each entry of `test_commands` must also work as it is, on the whole project, as PenPen runs it before a review can approve your branch.

PenPen also runs the success command of a task before accepting it as done, when all of it is allowed, such as `cargo test && ! grep -rn old_name src`. Otherwise it trusts the agent's report.

Commands can be joined with `|`, `&&`, `||` and `;`: each one is checked, and if one is not allowed, none runs. `$(...)`, variables and writing to a file are never automatic. For everything else, PenPen asks you, or tells the agent why it was refused.

## The Scope of Each Task

Before a task starts, `%outliner%` traces its scope in the current code: the critical path, the symbols to change, what they affect, and the files to change. The outline is kept with the task in `backlog.yaml`, and `%dev%` gets it with the task.

When `%dev%` finds that the outline misses something, it stops and says what. The outline is then completed, and the task goes on. This can happen twice per task, then it counts as a failed attempt. A task cannot be finished while files outside its outline are changed, except `.gitignore` and lock files such as `Cargo.lock`.

When `%outliner%` finds that an earlier task already did the work, PenPen runs the success command of the task, if it is allowed, and closes it without starting `%dev%`.

In the review, `%tester%` may only change tests: PenPen undoes its other changes after each command. What it finds goes to `%reviewer%`, who can ask for changes. The review can only approve the branch once all the `test_commands` pass, run as you listed them. Tests are known by the usual names, such as `tests/`, `test_cart.py`, `cart_test.go` or `cart.spec.ts`, and the `#[cfg(test)]` modules of Rust files count too.

### Language Servers

Agents can trace the code with your language servers, instead of reading whole files. List them in `config.yaml`:

```yaml
language_servers:
  - command: rust-analyzer
    languages: { rs: rust }          # file extension: LSP language id
    initialization_options:          # optional, specific to the server
      checkOnSave: false
```

Only the agents that need them get these tools:

| Tool | Agents | Use |
| --- | --- | --- |
| `outline_file` | `%explorer%`, `%outliner%` | What is in this file, and on which lines? |
| `find_symbol` | `%explorer%`, `%outliner%` | Where is this defined? With its code, if asked. |
| `find_references` | `%explorer%`, `%outliner%` | What uses it, function by function? |
| `trace_calls` | `%outliner%` | What does this function call, and what calls it? |
| `rename_symbol` | `%dev%` | Renames it everywhere, once you have accepted. |

A server starts when an agent first needs it and stops when that agent is done, to free its memory. It then has to index the project again for the next one. An agent waits for that up to `language_server_timeout_secs` (120 by default).

No server runs unless you list it, as it may run code of the project (`build.rs` and macros for rust-analyzer). PenPen starts `command` itself, without any editor: it must be in the `PATH`, or be a full path. `config.example.yaml` has examples for other languages. Without any, `%outliner%` works with text searches.

## Override a Harness Agent's Configuration

Each harness agent (e.g. `%specifier%`) can be customized without modifying the embedded files: create a dedicated folder in your user configuration:

```
~/.config/penpen/agents/%<role>%/config.yaml
```

For example, to make `%specifier%` use Mistral Small instead of the default model (`code_model`):

```yaml
# ~/.config/penpen/agents/%specifier%/config.yaml
model: mistral_think:mistral-small-latest
```

The fields supported in this `config.yaml` are: `model`, `temperature`, `top_p`, `reasoning`, `stream`, `use_tools`, `agent_prelude`, `instructions` and `variables`.

In custom REPL prompts (`left_prompt` / `right_prompt`), two placeholders are available: `{reasoning}` = the model's configured reasoning level (e.g. `high`, through `reasoning_effort` in `models.yaml`; empty if none) and `{thinking}` = the last `<think>...</think>` block of the last assistant message (empty if none).

In the same `~/.config/penpen/agents/%<role>%/` folder, you can also override the agent card (`agent.yaml`) and its messages file (`messages.md`).

Finally, environment variables of the form `%ROLE%_MODEL` (e.g. `SPECIFIER_MODEL=mistral_think:mistral-small-latest`) also work to override a role's model.

## Documentation

- [Chat-REPL Guide](https://github.com/hellharicot/penpen/wiki/Chat-REPL-Guide)
- [Command-Line Guide](https://github.com/hellharicot/penpen/wiki/Command-Line-Guide)
- [Role Guide](https://github.com/hellharicot/penpen/wiki/Role-Guide)
- [Macro Guide](https://github.com/hellharicot/penpen/wiki/Macro-Guide)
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
