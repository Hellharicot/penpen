# Getting Started

## Install

PenPen is available on crates.io (not in `pacman` or `yay` yet). Install it with `cargo` using Rust 1.100 or later:

```sh
cargo install penpen
```

Or build from source:

```sh
cargo install --locked --git https://github.com/hellharicot/penpen --branch dev
```

PenPen shows icons from [Nerd Fonts](https://www.nerdfonts.com). Use one of these fonts in your terminal, or the icons show as empty boxes.

## The First Run

Run `penpen`. Without any provider set up, it asks:

1. **A provider**, Mistral first. If your environment already has keys, such as `MISTRAL_API_KEY`, PenPen offers those providers instead, and asks before querying any of them.
2. **Its key**, unless your environment has it already. A key you type is saved in `~/.config/penpen/.env`, which only you can read. Keys never go in the configuration files.
3. **The endpoint**, where a provider has several, such as Mistral's `eu`, the default. PenPen first shows what to do on the provider's side for your data. See [Privacy](privacy.md).
4. **The models** you want active, then the one to chat with by default.

PenPen writes your choices in `~/.config/penpen/clients.yaml` and `config.yaml`. Run `penpen --sync-models` whenever you want to add a provider or new models. See [Configuration](configuration.md).

## Starting PenPen

PenPen answers in its TUI, except [`penpen acp`](acp.md), which serves editors. What you give it on the command line sets it up:

```sh
penpen                              # Open the TUI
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

## Your First Feature in CODE Mode

From the root of a Git repository:

```sh
penpen -c
```

Then tell `_specifier` what you want. It asks questions until the specs are clear, and PenPen asks you before moving to each next phase. See [CODE Mode](code-mode.md).

## Shell Completion

Add one line to the startup file of your shell, after `compinit` or Oh My Zsh for zsh. Tab then completes the options, and your models, sessions, agents and files.

| Shell      | File                                     | Line |
| ---------- | ---------------------------------------- | ---- |
| zsh        | `~/.zshrc`                               | `source <(COMPLETE=zsh penpen)` |
| bash       | `~/.bashrc`                              | `COMP_WORDBREAKS=${COMP_WORDBREAKS//:}; source <(COMPLETE=bash penpen)` |
| fish       | `~/.config/fish/completions/penpen.fish` | `COMPLETE=fish penpen \| source` |
| PowerShell | `$PROFILE`                               | `$env:COMPLETE = "powershell"; penpen \| Out-String \| Invoke-Expression; Remove-Item Env:\COMPLETE` |

In bash, the first part is needed to complete names with a `:`, such as models.
