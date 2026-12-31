# Tools

Models can call tools, which run on your machine. In CODE mode, each agent gets the tools of its mission. In a chat, you choose them.

## Toolkits

Name tools, or their toolkit, in the `tools` of an [agent](chat.md#agents), or in `use`, in `tools.toml`, for the model alone:

| Toolkit | Tools | Use |
| ------- | ----- | --- |
| `read`  | `run_read` | Reads the files of the current folder and its Git history, without asking. |
| `edit`  | `run_read`, `edit_file`, `write_file`, `move_file`, `delete_file` | Changes the files of the project. You accept each change. |
| `shell` | `run_read`, `run_oracle`, `run_write` | Runs your `test_commands`, and asks you for anything else. See [Commands Agents Can Run](#commands-agents-can-run). |
| `code`  | `outline_file`, `find_symbol`, `find_references`, `trace_calls`, `rename_symbol` | Finds code by symbol. Only with [language servers](#language-servers). |
| `web`   | `web_fetch`, `web_search` | Reads a page, and finds some. The search needs the key of a provider. |

The model gets the tools that you name at once. Those of a toolkit only take room once it has loaded it with `load_toolkit`, unless there is only one. Your own toolkits are in `~/.config/penpen/tools/toolkits.toml`, such as `[notes]` with its `description` and its `tools`. One with the same name as a built-in one replaces it.

What a tool gives beyond `tools.max_output_chars` is cut, and the outputs of turns older than `tools.keep_last_turns` are no longer sent.

## Web Search

`web_search` searches with Staan, Linkup or Tavily, whose keys are `STAAN_API_KEY`, `LINKUP_API_KEY` and `TAVILY_API_KEY`. Without a choice, it uses the first of them you have a key for, in that order. Choose one with `use` in the `[search]` of `tools.toml`, or `:set search linkup` for now.

The model gets the options of the one in use, such as the sites, the dates, the language or the depth of a search. With Staan, it chooses the market of the results from the language of its query, and searches again in English when it finds too little. See [tools.toml](../config/tools.toml) for the defaults, and [Privacy](privacy.md) for where each one processes your searches.

## Web Pages

`web_fetch` reads a part of a page as text: the first 4000 characters, a range (`line` and `lines`, or `offset` and `limit`), or the lines that match a regular expression, with their numbers and context (`find`, `context`). A page is kept for 30 minutes in memory, so reading on does not fetch it again, and one over 10 MB is not read. `limit` cannot pass `tools.max_output_chars`. It refuses addresses on your machine or your local network, and long URLs, through which a model could send data out.

## Commands Agents Can Run

Agents can read your project without asking, with `ls`, `cat`, `head`, `tail`, `wc`, `du`, `grep`, `rg`, `find`, `sort`, `uniq`, `which` and `git status/log/diff/show/blame/ls-files/ls-tree/branch/rev-parse`. Options that write a file or run another program are refused, and so are paths outside the project.

List in `tools.toml` the other commands you trust:

```toml
test_commands = ["cargo test", "cargo clippy"] # Check the work
read_commands = ["jq"]                         # Read more
```

Each entry is the start of a command: `cargo test` allows `cargo test --lib`, but not `cargo publish`. An entry accepts any arguments after it, so `git` alone would allow all of Git. Entries of `test_commands` are only an allowlist of convenience: `run_oracle` runs them without asking you. Any test the tester runs counts in a review, listed or not; a command whose success is required belongs in the specs' success criteria.

PenPen also runs the success command of a task before accepting it as done, when all of it is allowed, such as `cargo test && ! grep -rn old_name src`. Otherwise it trusts the agent's report.

Commands can be joined with `|`, `&&`, `||` and `;`: each one is checked, and if one is not allowed, none runs. `$(...)`, variables and writing to a file are never automatic. You are asked before any other command runs, and it then runs as you would run it.

These rules also apply to the `read` and `shell` toolkits, outside of CODE mode.

### Checking That the Code Compiles

In CODE mode, `check_commands` gives for each file extension the command that says whether such files compile:

```toml
check_commands = { rs = "cargo check --tests", ts = "npx tsc --noEmit", py = "mypy ." }
```

`_dev` can run those of the files it changed, with `run_check`. When it reports a task, PenPen runs them again, and commits nothing while one fails. Each command runs once, at the root of the project, without asking you: list only those you trust, as for `test_commands`. Choose a fast one that passes on your branch before the run, as `_dev` cannot fix what its task did not break. Without any, only the success command of the task checks the code.

### Dotfiles

What is read without asking leaves out dotfiles: files and folders whose name starts with a dot, from the folder where PenPen works, and the `.env` of PenPen wherever it is. `cat .env` is refused, searches and diffs skip them, and the code tools too. Their names can still be listed, with `ls -a` or `find`.

An agent that needs one asks you, with a command that you allow. You can also attach one yourself with `-f`. In CODE mode, the success commands of the tasks and the diff of the review do see them, as they are a part of the work.

### Git Without Asking

A repository can have settings that make Git run programs. When Git runs without asking, they are off: hooks, diff programs, text conversions, signature programs, fsmonitor, and the filters that the repository defines itself. Those of your own Git settings, such as Git LFS, stay. Nothing is fetched, and changes inside submodules are not shown.

### Isolation

PenPen does not isolate what it runs. Your `test_commands` and `check_commands`, your language servers, your Git hooks and Git itself, when it does more than [read](#git-without-asking), can run code that agents wrote, as your user: with your files, your network and your API keys. Taking `*_API_KEY` out of their environment, as PenPen does for commands that you are not asked about, only avoids accidents: a program can still read `~/.config/penpen/.env`, or the environment of your processes.

The rules above, and the copy in which `_tester` works, protect your work from mistakes of agents. They are not a security boundary. If you need one, run PenPen in a container or a virtual machine that only has what you accept to expose, and list only commands that you would run yourself.

## Language Servers

Agents can trace the code with your language servers, instead of reading whole files. List them in `tools.toml`:

```toml
[[language_servers]]
command = "rust-analyzer"
languages = { rs = "rust" }                      # File extension = LSP language id
initialization_options = { checkOnSave = false } # Optional, specific to the server
```

In CODE mode, only the agents that need them get these tools:

| Tool              | Agents                     | Use |
| ----------------- | -------------------------- | --- |
| `outline_file`    | `_explorer`, `_outliner` | What is in this file, and on which lines? |
| `find_symbol`     | `_explorer`, `_outliner` | Where is this defined? With its code, if asked. |
| `find_references` | `_explorer`, `_outliner` | What uses it, function by function? |
| `trace_calls`     | `_outliner`               | What does this function call, and what calls it? |
| `rename_symbol`   | `_dev`                    | Renames it everywhere. |

A server starts when an agent first needs it. During the build, it stays until the last deliverable is built, and follows the changes of `_dev`: the project is indexed once. Elsewhere in CODE mode, it stops when its agent is done, to free its memory, and indexes the project again for the next one. Outside of CODE mode, it stops when you leave PenPen. An agent waits for that up to `language_server_timeout_secs` (120 by default).

No server runs unless you list it, as it may run code of the project (`build.rs` and macros for rust-analyzer). PenPen starts `command` itself, without any editor: it must be in the `PATH`, or be a full path. [tools.toml](../config/tools.toml) has examples for other languages. Without any, `_outliner` works with text searches, and gives `_dev` lines instead of symbols.
