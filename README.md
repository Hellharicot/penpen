# PenPen: A European LLM CLI

[![CI](https://github.com/hellharicot/penpen/actions/workflows/ci.yaml/badge.svg)](https://github.com/hellharicot/penpen/actions/workflows/ci.yaml)
[![Crates](https://img.shields.io/crates/v/penpen.svg)](https://crates.io/crates/penpen)

PenPen is a chat REPL for the command line: multi-provider, with local sessions, agents and a harness, and simplified tools.

## Install

### Package Managers

- **Rust Developers:** `cargo install penpen`
- **Pacman Users**: `pacman -S penpen`
- **Windows Scoop Users:** `scoop install penpen`
- **Android Termux Users:** `pkg install penpen`

### Pre-built Binaries

Download pre-built binaries for macOS, Linux, and Windows from [GitHub Releases](https://github.com/hellharicot/penpen/releases), extract them, and add the `penpen` binary to your `$PATH`.

### Font

PenPen shows icons from [Nerd Fonts](https://www.nerdfonts.com). Use one of these fonts in your terminal, or the icons show as empty boxes.

## Features

### European Positioning

PenPen is built with European providers and endpoints in mind:

- **Mistral EU by default**: Mistral comes first when you set up PenPen, and PenPen talks to it through its EU endpoint unless you choose `endpoint: global`. Mistral says that endpoint processes requests in the EU and EFTA.
- **EU endpoints where they exist**: the `endpoint` of each client in `clients.yaml` points PenPen at the region you choose. OpenAI's `eu` endpoint only takes the keys of a project created in Europe, so it is not the default.
- **Staan search by default**: `web_search` uses Staan, by Qwant and Ecosia, hosted in France, when you have its key. Linkup and Tavily come next.
- **Local-first data**: your sessions, roles, agents and cache live on your machine, in `~/.config/penpen/` and `~/.cache/penpen/`. What CODE mode writes about a project stays in that project, in `.penpen/`.

### Privacy

PenPen runs on your machine and has no server: it collects nothing about you. Under the GDPR, you, or the organisation you work for, decide what goes to which provider. PenPen helps by design:

- **No telemetry**: PenPen only contacts the providers, search APIs and pages you configure. `--sync-models` asks before it queries a provider.
- **Stateless calls**: each request carries the conversation, and nothing is kept for PenPen on the side of the provider. PenPen always sends `store: false` to the OpenAI Responses API, which otherwise keeps requests 30 days. It sends no identifier of you.
- **Local and private**: your tools run here, and your sessions, keys, logs and caches stay in `~/.config/penpen/`, `~/.cache/penpen/` and the `.penpen/` folder of each project. PenPen makes these folders readable by you only.
- **Minimal by default**: a conversation is only saved when you ask, the REPL history is not written, and logs are off. CODE mode archives each run with its conversations, and `:archive delete` deletes them.

What you send is another matter: a provider gets everything in the conversation, including the files and command output its agents read. On its side, check where it processes your data, how long it keeps it, and whether it trains on it. In December 2026, their terms said:

| Provider | Where it processes | What it keeps | What you can do |
| --- | --- | --- | --- |
| [Mistral](https://docs.mistral.ai/studio-api/regional-inference) (Paris) | In the EU and EFTA with `endpoint: eu`, PenPen's default, for 10% more. Keys and billing may be handled elsewhere | [30 days](https://help.mistral.ai/en/articles/156207-how-long-are-model-inputs-or-outputs-stored-on-mistral-ai-servers), used to improve its services unless you opt out | Turn that off in Admin > Privacy. Ask its support for [zero retention](https://docs.mistral.ai/admin/monitor-comply/zero-data-retention) |
| [OpenAI](https://developers.openai.com/api/docs/guides/data-residency) (US) | In Europe with `endpoint: eu`, for a project created there, which OpenAI grants on request | [30 days](https://developers.openai.com/api/docs/guides/your-data), no training | Ask its sales team for a European project and zero retention |
| Azure OpenAI (US) | In the region of your resource | Per Microsoft's terms | Create the resource in the EU |
| [Anthropic](https://platform.claude.com/docs/en/manage-claude/data-residency) (US) | No EU processing on its API | [30 days](https://platform.claude.com/docs/en/manage-claude/api-and-data-retention), no training | Ask its sales team for zero retention |
| [Gemini API](https://aistudio.google.com/docs/terms) (US) | No EU processing on this API | The free tier trains on your requests, and people may read them | Use the paid tier only: the free one is not for users in the EEA |

Each of them offers a data processing agreement. The American ones fall under the US CLOUD Act, which lets American authorities ask for data even when it is processed in the EU: an EU endpoint keeps your data in the EU, not out of their reach.

For `web_search`:

| Search API | Where it processes | What you can do |
| --- | --- | --- |
| [Staan](https://staan.ai/privacy-policy), by Qwant and Ecosia (Paris) | In France, at OVHcloud. An American service, which keeps nothing, takes over when it fails | Ask for its data processing agreement |
| [Linkup](https://docs.linkup.so/pages/security-and-privacy/data-privacy) (French) | In the US, the EU, Canada or Asia, as its load goes | Ask for zero retention and its agreement |
| [Tavily](https://help.tavily.com/articles/6781493822-data-retention) (owned by Nebius, run from the US) | Not stated | It acts as controller of your searches, not as processor: keep personal data out of them |

Terms change: check them before you trust this table with personal data.

### Multi-Providers

PenPen speaks the own API of each provider: OpenAI, Azure OpenAI, Claude, Gemini (Google AI Studio) and Mistral. Any other server with the chat completions API of OpenAI, such as Ollama, works with `type: openai` and its `api_base`.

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

When the input is piped or redirected, PenPen has no one to ask, and says so when it starts: what needs your approval is then refused, each time with a message, and CODE mode does not start. To be asked, attach with `-f` instead: ``penpen -f '`git diff`' explain``.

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
| `:phase`, in CODE mode | `specs`, `audit`, `plan`, `exec`, `review` |

- **Messages:** `:file`, `:retry`, `:copy`
- **PenPen:** `:help`, `:info`, `:config`, `:clients`, `:set`, `:model`, `:stats`, `:exit`
- **CODE mode:** `:code`, `:chat`, `:next`, `:reload`, `:archive delete`
- **Shortcuts:** `:w` is `:session save`, `:wq` also leaves, `:q` is `:exit`, `:@name` is `:agent name`

`:file src/` goes with your next message, and `:file src/ -- explain` is sent at once. Tab completes the paths.

#### Runtime settings (`:set`)

`:set` alone shows what can be set, with the values now. `:set <key> <value>` changes one until you leave (`null` unsets it):

- `:set temperature <value>`, `:set top_p <value>`, `:set max_output_tokens <value>` — sampling parameters
- `:set stream <bool>`, `:set save <bool>`, `:set save_session <bool>`, `:set highlight <bool>`, `:set show_thinking <bool>`, `:set debug <bool>`, `:set use_tools <bool>`, `:set function_calling <bool>` — toggles
- `:set approval <edit|commit|merge>` — when you check the work of CODE mode
- `:set compress_threshold <value>` — session compression
- `:set reasoning <value>` — an effort such as `high`, a number of tokens for Gemini 2.5 and the Claude models before 4.6, or the fields of the API, such as `{"reasoning_effort": "high", "prompt_mode": "reasoning"}`. `null` removes the setting. The provider decides which efforts a model accepts.

#### What It Costs (`:stats`)

`:stats` shows three figures:

- **The totals** of the session, or of CODE mode, with compression and the agents that were called.
- **The turn**, as `(+...)`: all the requests since you last sent something.
- **The context**: what the last request read and wrote, of what the model can take. It is the percentage in the prompt, and `about` means that no request has told it yet.

Cached tokens are a part of the input. The cost says when it is estimated, or misses a model without a price.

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
| `edit` | `run_read`, `edit_file`, `write_file`, `move_file`, `delete_file` | Changes the files of the project. You accept each change. |
| `shell` | `run_read`, `run_oracle`, `run_write` | Runs your `test_commands`, and asks you for anything else. See [Commands Agents Can Run](#commands-agents-can-run). |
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

`web_search` searches with Staan, Linkup or Tavily, whose keys are `STAAN_API_KEY`, `LINKUP_API_KEY` and `TAVILY_API_KEY`. Without a choice, it uses the first of them you have a key for, in that order. Choose one with `search.use` in `clients.yaml`, or `:set search linkup` for now. The model gets the options of the one in use, such as the sites, the dates, the language or the depth of a search. See [clients.example.yaml](clients.example.yaml) for the defaults, and for where they process your searches.

#### AI Agents (CLI version of OpenAI GPTs)

AI Agent = Instructions (Prompt) + Tools (Function Callings).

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

Commands can be joined with `|`, `&&`, `||` and `;`: each one is checked, and if one is not allowed, none runs. `$(...)`, variables and writing to a file are never automatic. You are asked before any other command runs, and it then runs as you would run it.

### Isolation

PenPen does not isolate what it runs. Your `test_commands`, your language servers, your Git hooks and Git itself can run code that agents wrote, as your user: with your files, your network and your API keys. Taking `*_API_KEY` out of their environment, as PenPen does for commands that you are not asked about, only avoids accidents: a program can still read `~/.config/penpen/.env`, or the environment of your processes.

The rules above, and the copy in which `%tester%` works, protect your work from mistakes of agents. They are not a security boundary. If you need one, run PenPen in a container or a virtual machine that only has what you accept to expose, and list only commands that you would run yourself.

## When You Check the Work

In CODE mode, agents work on the `penpen` branch, and each task is a commit. You choose when you check, with `approval` in `config.yaml`, or with `:set approval merge` until you leave:

| `approval` | You check |
| --- | --- |
| `edit` | Each change, before it is written. Then as with `commit`. |
| `commit` | Each task, once its success command passes and before it is committed. This is the default. |
| `merge` | The whole branch, at the end of the review. |

Before a commit, you can read the diff, commit, or send the task back with a comment: the agent goes on from there, and reports again. You can also change files yourself.

Whatever the level, you are always asked before:

- A change to a file that Git ignores, such as `.env`, as Git could not undo it. Also before Git starts to track such a file.
- A command that you did not list.
- A change to an approved backlog.
- The merge.

In a chat, you accept each change.

### Between the Phases

When an agent has finished its phase, PenPen asks before it goes on. `:next` goes on at once, without asking. The same menu opens what the phase wrote in your editor (`repl.editor` in `config.yaml`, or `$VISUAL` or `$EDITOR`): `specs.yaml`, `audit.md`, `architecture.md`, `backlog.yaml` or `review.md`. You can change them there, or at any time with another editor. When the specs are finished, the menu also offers "Skip audit and proceed to plan": the audit is then recorded as skipped, as it is when `:phase plan` starts the plan before the audit has a verdict. If you then go on with the same agent, it gets what you changed with your next message, and it cannot write over it before it knows. The agent of the next phase reads the documents anyway.

### Where CODE Mode Keeps Its Work

The documents, approvals, agent conversations and archives of a project are in `.penpen/harness/`, at its root, so two projects with the same name never mix. Only you can read the folder, and `:archive delete` deletes the archived runs, with their conversations. Start CODE mode from that root. Each worktree has its own folder.

`.penpen/` holds a `.gitignore` that ignores all of it, so your own `.gitignore` is left as it is and the folder is ignored on every branch. It goes away with `git clean -x`. The agents cannot edit it, read it with their commands, or find it when they search, but a program that your `test_commands` run could. PenPen refuses a `.penpen/` that Git tracks, as it would come with approvals of someone else.

### The End of a Feature

The `penpen` branch is made from the branch that is open when you start CODE mode, and goes back to that one. Once the review is finished, you see its commits and its files, and choose:

| Choice | What happens | Then |
| --- | --- | --- |
| Show the diff, open `review.md` | Nothing changes | The same menu |
| Merge into your branch | The session is archived, and `penpen` starts again from your branch | The specs of a new feature |
| Ask for changes | Nothing is merged. `%specifier%` gets the review, and what you say | The specs of this feature |
| Abandon | `penpen` is deleted, once you confirm, and starts again from your branch | The specs of a new feature |
| Decide later | Nothing changes | `:next` shows the menu again |

If the merge has conflicts, nothing is merged, and PenPen lists the files. `:chat` leaves CODE mode.

## The Scope of Each Task

Before a task starts, `%outliner%` traces its scope in the current code: the critical path, the symbols to change, what they affect, and the files to change. The outline is kept with the task in `backlog.yaml`, and `%dev%` gets it with the task.

When `%dev%` finds that the outline misses something, it stops and says what. The outline is then completed, and the task goes on. This can happen twice per task, then it counts as a failed attempt. A task cannot be finished while files outside its outline are changed, except `.gitignore` and lock files such as `Cargo.lock`.

`%lead%` has one conversation for each task, until the phase changes: it gets each blocked report of `%dev%`, the answers of `%explorer%` and `%fixer%`, and your decisions, and still has them after a restart. When you type a message during the tasks, it goes to the conversation of the task in progress.

When a task fails, `%lead%` chooses who goes on with it: `%dev%` again with its advice, `%explorer%`, `%fixer%`, or you. After the third failure, you decide: give advice, change the success command, accept the task or stop. After you stop, tell `%lead%` how to go on, and the task starts again from its choice. Once all the tasks are done, `%lead%` writes what happened in `execution.md`, which `%reviewer%` reads before the review.

When `%outliner%` finds that an earlier task already did the work, PenPen runs the success command of the task, if it is allowed, and closes it without starting `%dev%`.

In the review, `%tester%` works in a copy of the branch, in `~/.cache/penpen/tester/`, which is deleted when it ends. It may only add tests there: PenPen refuses to change or remove a line of the branch, its tests included, and puts back what its commands change. None of it is committed. When `%tester%` has a question, it asks `%reviewer%`, who answers from the specs or asks you, and it keeps its copy until the answer. `%reviewer%` gets its report, the exit codes that PenPen saw and the tests as text, and can ask for changes. The review can only approve the branch once `%tester%` has run one of the `test_commands`, and all of them pass on the branch itself, run as you listed them.

The copy has the files of the branch, committed or not, but neither what Git ignores, such as `node_modules/` and `.env`, nor the history. Cargo builds are kept next to it from one time to the next, in a `build-` folder that you can delete.

 Tests are known by the usual names, such as `tests/`, `test_cart.py`, `cart_test.go` or `cart.spec.ts`, and the `#[cfg(test)]` modules of Rust files count too.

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
| `rename_symbol` | `%dev%` | Renames it everywhere. |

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

The fields supported in this `config.yaml` are: `model`, `temperature`, `top_p`, `reasoning`, `stream`, `use_tools`, `agent_prelude`, `instructions` and `variables`.

In custom REPL prompts (`left_prompt` / `right_prompt`), two placeholders are available: `{reasoning}` = the model's configured reasoning level (e.g. `high`, from `reasoning` in `clients.yaml`; empty if none) and `{thinking}` = the last `<think>...</think>` block of the last assistant message (empty if none).

In the same `~/.config/penpen/agents/%<role>%/` folder, you can also override the agent card (`agent.yaml`) and its messages file (`messages.md`).

Finally, environment variables of the form `%ROLE%_MODEL` (e.g. `SPECIFIER_MODEL=mistral:mistral-small-latest`) also work to override a role's model.

## Documentation

- [Chat-REPL Guide](https://github.com/hellharicot/penpen/wiki/Chat-REPL-Guide)
- [Command-Line Guide](https://github.com/hellharicot/penpen/wiki/Command-Line-Guide)
- [Role Guide](https://github.com/hellharicot/penpen/wiki/Role-Guide)
- [Environment Variables](https://github.com/hellharicot/penpen/wiki/Environment-Variables)
- [Configuration Guide](https://github.com/hellharicot/penpen/wiki/Configuration-Guide)
- [Custom Theme](https://github.com/hellharicot/penpen/wiki/Custom-Theme)
- [Custom REPL Prompt](https://github.com/hellharicot/penpen/wiki/Custom-REPL-Prompt)
- [FAQ](https://github.com/hellharicot/penpen/wiki/FAQ)

## License

PenPen
Copyright (c) 2026 Hellharicot

PenPen builds on the work of sigoden,
Copyright (c) 2023-2025 sigoden, licensed under MIT / Apache-2.0.

PenPen is made available under the terms of either the MIT License or the Apache License 2.0, at your option.

See the LICENSE-APACHE and LICENSE-MIT files for license details.
