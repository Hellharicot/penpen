# Chatting with PenPen

In CHAT mode, PenPen runs in a full-screen terminal UI: you talk with a model, or with an agent, which can use tools on your machine when you allow them. It suits questions and small tasks. For a whole feature, see [CODE Mode](code-mode.md).

The input box completes commands, paths and models with Tab, persists input history in `~/.config/penpen/history.txt`, grows across multiple lines (`Alt+Enter`), opens in `$EDITOR` (`Ctrl+O`), and supports emacs or vi keybindings (`keybindings` in `tui.toml`).

## Commands

A command is a thing, then what to do with it: `:session save`. The thing alone shows a list to choose from, with what is used now in green, and `:session work` opens it directly. Tab completes everything, and `:help` lists it.

| Command                | Actions                                                        |
| ---------------------- | -------------------------------------------------------------- |
| `:agent`               | `show`, `edit`, `save`, `leave`, `delete`                      |
| `:session`             | `delete` (plus top-level `:new`, `:save` / `:w`, `:clear`, `:compress`) |
| `:tab`, in CHAT mode   | `new`, `close`, `next`, `prev`, or `<session>`                 |
| `:plan`, in CODE mode  | `(no args)`, `skip-audit`                                      |

- **Messages:** `:file`, `:retry`, `:copy`
- **PenPen:** `:help`, `:info`, `:config`, `:clients`, `:set`, `:model`, `:sync`, `:auto`, `:stats`, `:exit`
- **CODE mode:** `:code`, `:chat`, `:plan`, `:finish`, `:open`, `:answer`, `:stop`, `:resume`, `:archive delete`
- **Shortcuts:** `:a` (`:agent`), `:f` (`:files`), `:h` (`:help`), `:m` (`:model`), `:s` (`:session`), `:n` (`:new`), `:t` (`:tab`), `:to` (`:tab new`), `:tc` (`:tab close`), `:tn` (`:tab next`), `:tp` (`:tab prev`), `:y` (`:copy`), `:o` (`:open`), `:w` (`:save`), `:wq` (save and exit), `:q` (`:exit`)

### Keyboard and Mouse Shortcuts

| Shortcut | Action |
| --- | --- |
| `Shift+Tab` | Cycle session auto-approval mode (`normal` → `test` → `yes_man`, configurable via `tui.auto_modes`) |
| `Alt+Enter` | Insert a newline in the input box |
| `Ctrl+O` | Open the current draft in `$VISUAL` / `$EDITOR` / `tui.editor` |
| `Alt+N` / `Alt+W` | Open a new chat tab / close the active chat tab in CHAT mode (or click `[+]` / middle-click a tab) |
| `Alt+1`..`Alt+9` (`F1`..`F9`) | Switch chat tabs in CHAT mode, or Design/Plan/Build circuits in CODE mode |
| `Alt+Tab` / `Alt+]` / `Alt+[` | Cycle next / previous chat tab in CHAT mode, or circuits in CODE mode (`Ctrl+PageUp`/`PageDown` also work) |
| `Alt+S` | Toggle side-by-side split view (3 panes on wide terminals, 2 panes on narrower ones) |
| `Alt+P` | Open the full untruncated Plan & Backlog view in CODE mode (or click the sidebar) |
| `Alt+B` | Toggle the synthetic Plan & Backlog sidebar in CODE mode |
| `Alt+R` | Toggle reasoning blocks globally (clicking a reasoning header toggles it individually) |
| `Alt+T` | Fold / unfold all tool call details globally (clicking a tool header toggles it individually) |
| `Alt+A` | Open the next pending background prompt (inactive chat tab in CHAT mode, Plan/Build in CODE mode) |
| `Alt+M` | Toggle mouse capture (for native terminal selection) |
| Click & drag | Select text directly in panes or diffs and copy automatically (clipboard + OSC 52 fallback) |
| `Ctrl+C` / `Ctrl+D` | Abort current reply or clear input / exit PenPen |

## Files and Other Inputs

| Input             | On the command line         | In the TUI                      |
| ----------------- | --------------------------- | -------------------------------- |
| Local files       | `-f image.png -f data.txt`  | `:file image.png data.txt`       |
| Local directories | `-f dir/`                   | `:file dir/`                     |
| By extension      | `-f 'src/**/*.rs'`          | `:file src/**/*.rs`              |
| Remote URLs       | `-f https://example.com`    | `:file https://example.com`      |
| External commands | ``-f '`git diff`'``         | ``:file `git diff` ``            |
| Last reply        |                             | `:file %%`                       |
| With a message    | `-f dir/ explain`           | `:file dir/ -- explain`          |

`:file src/` goes with your next message, and `:file src/ -- explain` is sent at once. Tab completes the paths.

From a directory, PenPen takes the text files of your project: not those that are hidden, such as `.git` and `.env`, nor those ignored by `.gitignore` or `.ignore`, such as `target/`. Images are only taken by name or extension. What you name is always loaded, even if it is ignored. PDF and Word files are read with the programs in the `[loaders]` of `tools.toml`.

## Sessions

A session keeps a conversation, and the agent it talks with, so you can come back to both. It is only saved when you ask, with `:session save`, in `~/.config/penpen/sessions/`. The agent of a session can change only while it is empty. When it grows past `history.compress_threshold` tokens, PenPen summarizes its older messages, and `:session compress` does it at once.

A temporary session saved without a name is `temp`. When the next one starts, it is moved to `_/` under the date, and `:session _/` then Tab finds it.

### Chat Tabs

In CHAT mode, you can open multiple independent chat tabs side by side in the top tab bar and run conversations in parallel:

- Press `Alt+N`, click `[+]`, or run `:tab` / `:tab new` (`:t` / `:to`) to open a fresh chat tab.
- Run `:tab <session>` (`:t <session>`) to open a saved session in a new tab (or switch to it if it is already open in another tab).
- Switch tabs with `Alt+1`..`Alt+9` (`F1`..`F9`), `Alt+Tab` / `Alt+Shift+Tab`, `Alt+]` / `Alt+[`, `Ctrl+PageDown` / `Ctrl+PageUp`, `:tab next` / `:tab prev` (`:tn` / `:tp`), or by clicking any tab.
- Close the active tab with `Alt+W`, `:tab close` (`:tc`), or middle-clicking a tab (unsaved conversations follow your `sessions.save_session` rules).
- Each tab keeps its own session, agent, attachments, loaded toolkits, unsent input draft, queued follow-up prompt, and `Ctrl+C` abort signal. Background tabs stream concurrently, show unread counts `(N)`, and queue approval prompts (`[1!]`, answered with `Alt+A` or clicking the banner). Switching to CODE mode (`:code`) and back (`:chat`) preserves all open chat tabs.

## Agents

An agent is a model with a system prompt. It can also have its own model and settings, the tools it may use, and the agents it may call. Without tools, it only changes how the model answers; with them, it can work on your files.

PenPen comes with three:

| Agent | What it does | Tools |
| --- | --- | --- |
| `coder` | Changes the code of the current project, and checks the change with its tests. It can ask `researcher` and `reviewer` | `edit`, `shell`, `code` |
| `researcher` | Searches the web, and answers with its sources | `web` |
| `reviewer` | Reviews a change or a part of the code, and reports bugs and risks without changing anything | reading, tests, `code` without renaming |

Start one with `penpen -a coder`, or `:agent coder` in the TUI. `:agent coder fix the failing test` sends one message to it, without switching. `:agent` alone lists them, and `:agent leave` goes back to the model alone.

### Your Own Agents

An agent is a Markdown file in `~/.config/penpen/agents/`, such as `terse.md`. Its settings, all optional, are in TOML between two lines of `+++`, and the rest is its system prompt:

```markdown
+++
description = "Answers in one sentence"
model = "mistral:mistral-small-latest"
temperature = 0.2
reasoning = "low"
tools = ["read", "web_search"]
delegates = ["PenWeb"]
+++
Answer in one sentence. Give the command or the code, then stop.
```

- `:agent <name>` creates one that does not exist, in your editor, and `:agent edit` changes the one in use.
- A file with the name of a built-in agent replaces it: `:agent edit` on `coder` starts from a copy of it.
- `penpen --prompt "..."` uses a system prompt as an agent without a name, which `:agent save` names.
- Without `model`, an agent uses the current model. `tools` names tools or [toolkits](tools.md).
- `compress_threshold` (`0` disables compression), `compress_keep_last` and `compress_merge` override `history.*` for sessions using that agent.

### Agents That Call Others

An agent that lists others in `delegates` gets the `delegate` tool. The agent it calls has its own model, prompt and tools. It starts from nothing each time, so it only knows the task it is given, and only its final answer goes back. It cannot call others itself. What it spends counts in your session.

## Tuning the Model: `:set`

`:set` alone shows what can be set, with the values now. `:set <key> <value>` changes one until you leave (`null` unsets it):

- `temperature`, `top_p`, `max_output_tokens`: sampling
- `reasoning`: an effort such as `high`, a number of tokens for Gemini 2.5 and the Claude models before 4.6, or the fields of the API, such as `{"reasoning_effort": "high", "prompt_mode": "reasoning"}`. The provider decides which efforts a model accepts.
- `tools`: the tools of the conversation, `all`, or a list of toolkits and tools

Everything else is in the [configuration files](configuration.md): `:config` opens `config.toml`, `:config tui` opens `tui.toml`, and so on. PenPen applies what you change as soon as you save it.

## What It Costs: `:stats`

`:stats` shows three figures:

- **The totals** of the session, or of CODE mode, with compression and the agents that were called.
- **The turn**, as `(+...)`: all the requests since you last sent something.
- **The context**: what the last request read and wrote, of what the model can take. It is the percentage in the prompt, and `about` means that no request has told it yet.

Cached tokens are a part of the input. The cost says when it is estimated, or misses a model without a price.

## Look and Status

PenPen renders the Markdown of replies: headings, *italics*, **bold**, ~~strikethrough~~, `code`, links, lists, quotes, tables, and code blocks highlighted in their language. Long lines wrap at the width of the terminal, under the text of their item or quote, and a table too wide narrows its columns and wraps its cells. Code keeps its lines, so that it can be copied, unless `tui.wrap_code` is set. `tui.wrap` takes a width, or `no`, and `tui.highlight = false` keeps the layout without colors.

It uses the 16 colors of your terminal, so it takes the look of your terminal's theme, whatever it is. To change one, set it in the `colors` of `tui.toml`, in the group of where it shows: `reply` for the Markdown of replies, `code` for code blocks, `notes` for what PenPen says around them, and `ui` for TUI borders, user message bubbles, and code block backgrounds (`code_bg` defaults to `auto`, derived via OSC 11 from your terminal background). [tui.toml](../config/tui.toml) lists every entry with what it colors. A color is `default`, `auto`, a terminal color such as `bright_blue`, or a hex value such as `"#7aa2f7"`. `NO_COLOR` turns colors off.

```toml
[colors.reply]
heading = "#7aa2f7"               # # Titles

[colors.code]
comment = "bright_black"          # // Comments
```

Above the input, a status line shows the segments of `tui.status`, in order. Each segment has its fields, and the colors of its background and text:

```toml
status = [
  { fields = ["mode"] },
  { fields = ["model", "reasoning", "agent", "session"] },
  { fields = ["tokens", "cost"] },  # No background: plain text, on the metrics bar
]
```

The fields are `mode`, `model`, `reasoning`, `agent`, `session`, `branch`, `tokens`, `context`, `cached`, `cost` (and optional `penpen`). With `tui.status_style = "blocks"`, the default, `mode` stands on an inverted block tinted by the active auto-approval mode, the remaining context fields share an auto-tinted background with auto-colored separators, and metrics appear below the input:

```
╭─ ░▒▓ CHAT ▓▒░ mistral-small-latest · coder · work ▓▒░
│ ❯
```

`plain` puts them on one line, each in the color of its background.

`penpen` is the mascot, living next to the input box. Its eye shows how the last turn went (`^` done, `@` waiting for you, `x` error), it paces with a thought bubble while a model works, hops in celebration when a reply finishes, sips steaming coffee or dozes off (`(zZz)`) when you stay idle, and occasionally pops a comic-book speech bubble above its head (`tui.mascot_speech_chance`, 0–100, default 5). `tui.mascot = false` turns it off.
