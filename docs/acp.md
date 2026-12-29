# PenPen in Your Editor

`penpen acp` serves CHAT to editors with the [Agent Client Protocol](https://agentclientprotocol.com), version 1. The editor starts it, shows the conversation and asks you what needs a yes. CODE mode is only in the terminal.

Set PenPen up in a terminal first, by running `penpen` once. An editor started from your desktop may not have the variables of your shell: put your keys in `~/.config/penpen/.env` if it does not find them.

## CodeCompanion

With lazy.nvim, as `lua/plugins/code_companion.lua`:

```lua
return {
  'olimorris/codecompanion.nvim',
  version = '^19.0.0',
  dependencies = {
    'nvim-lua/plenary.nvim',
    'nvim-treesitter/nvim-treesitter',
  },
  opts = {
    adapters = {
      acp = {
        penpen = function()
          return {
            name = 'penpen',
            formatted_name = 'PenPen',
            type = 'acp',
            roles = { llm = 'assistant', user = 'user' },
            commands = { default = { 'penpen', 'acp' } },
            defaults = { mcpServers = {}, timeout = 20000 },
            parameters = {
              protocolVersion = 1,
              clientCapabilities = {},
              clientInfo = { name = 'CodeCompanion.nvim', version = '1.0.0' },
            },
            handlers = {
              setup = function() return true end,
              auth = function() return true end,
              form_messages = function(self, messages, capabilities)
                -- CodeCompanion only gives agents the path of what you share: give its text.
                local with_text = vim.tbl_map(function(msg)
                  local tag = msg._meta and msg._meta.tag
                  if tag ~= 'buffer' and tag ~= 'file' then return msg end
                  return vim.tbl_extend('force', msg, { _meta = vim.tbl_extend('force', msg._meta, { tag = 'shared' }) })
                end, messages)
                return require('codecompanion.adapters.acp.helpers').form_messages(self, with_text, capabilities)
              end,
              on_exit = function() end,
            },
          }
        end,
      },
    },
    interactions = { chat = { adapter = 'penpen' } },
  },
}
```

Then `:CodeCompanionChat`. `/acp_session_options` in the chat changes the agent and the model.

- PenPen has tools of its own: those of CodeCompanion, such as `@{files}`, are not for agents. To change code, choose `coder`.
- Agents only work in the chat: inline `:CodeCompanion` needs an HTTP adapter, in `interactions.inline`.
- `[acp::_initialize] Failed to initialize` means that the command did not start as an agent, such as an older PenPen. CodeCompanion does not show its error: run the command in a terminal, as `penpen acp < /dev/null | cat`. It prints nothing when it works.

## What It Does

- **Each chat is a session** in the folder that the editor gives, usually its current one. It is never saved.
- **The agent and the model** are options of the session. The agent can change until the first message. `start.agent` in `config.yaml` chooses the first one.
- **Reading the project takes a tool.** With no agent and no `tools.use` in `config.yaml`, the model gets `read`. Otherwise it only has the tools that they give: with only `web_search`, it sees what you share and nothing else.
- **A selection keeps its lines**: in a link, `#L12-18` after the file sends only these, and says which they are.
- **`config.yaml` is read again** for each new chat.

## Approvals

| Asks, each time | Does not ask |
| --- | --- |
| Changes of files | Reading, without [dotfiles](tools.md#dotfiles) |
| Commands that you did not list | Your `test_commands` and `final_checks` |
| Your own tools, which do not ask in the TUI | `web_search`, `web_fetch`, `delegate` |

PenPen remembers no answer: the rules are those of your editor. For them, each request has:

- `name`: the tool, such as `edit_file`, `move_file` or the name of yours;
- `rawInput.paths`, for a change: all its files, as absolute paths in the folder of the session, both ends of a move included;
- `rawInput.command` and `rawInput.cwd`, for a command;
- `rawInput.tool` and `rawInput.arguments`, for a tool of yours.

As a rule can say yes in your place:

- an approved command gets no key of PenPen, and no terminal;
- a change of a dotfile, of the configuration of PenPen, or of what Git cannot undo is sent with the kind `other` instead of `edit`, so that editors that accept edits by themselves still ask.

In CodeCompanion, its permission rules are for its own tools, and do not apply to agents such as PenPen. Its approval mode does: Ask asks for everything, Auto accepts edits and the commands on its allow list, YOLO accepts everything.

## Limits

- No MCP: the servers that an editor passes are not used.
- No images: text, links to files, and the text of buffers.
- Tools read and write files on disk, though a buffer you share is sent as it is. Save it before PenPen changes it.
- Sessions cannot be loaded again.
