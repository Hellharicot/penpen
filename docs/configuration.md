# Configuration

PenPen has five files in `~/.config/penpen/`, all optional. Each one only needs what you change, and an unknown setting is an error.

| File | What it sets | Opened by |
| --- | --- | --- |
| [`config.toml`](../config/config.toml) | The default models, what PenPen starts with, the history, the requests | `:config` |
| [`clients.toml`](../config/clients.toml) | The providers you use, and your active models | `:clients` |
| [`tools.toml`](../config/tools.toml) | The tools, the commands you trust, web search, language servers, what reads PDF files | `:config tools` |
| [`tui.toml`](../config/tui.toml) | The keys, the editor, the approvals, the status line, the colors | `:config tui` |
| [`code.toml`](../config/code.toml) | CODE mode: reviews, commits, limits, its agents | `:config code` |

The links show every setting with its default, except those of `clients.toml`, which is an example. In these pages, `tui.wrap` is the setting `wrap` of `tui.toml`, and `history.compress_merge` is in the `[history]` of `config.toml`.

To unset a setting, remove it or comment it out: TOML has no `null`. An empty text does the same. Only `models.code` has its own default, Mistral Large: `code = ""` makes CODE mode use the model to chat with.

PenPen applies a file as soon as you save it, with any editor. The other files, and what you changed while PenPen runs, stay as they are. When a file has a mistake, PenPen shows where it is and keeps the previous settings of that file until you fix it.

Keys never go in these files. Each client has its environment variable, such as `MISTRAL_API_KEY`, which PenPen reads from your environment, such as your `.zshenv`. You can also put it in `~/.config/penpen/.env`, which only PenPen loads: the key then does not reach the other programs you run.

## Providers: `clients.toml`

```toml
[mistral]
endpoint = "eu"                           # The default
models = [                                # The active ones
  "codestral-latest",
  "mistral-large-latest",
]

[mistral.mistral-large-latest]            # Optional: the settings of one model
reasoning = "low"
price = { input = 0.5, output = 1.5 }
```

A name with a dot needs quotes: `[gemini."gemini-3.6-flash"]`. The settings of a model that is not in `models` wait there until it is.

PenPen speaks the own API of each provider: Mistral, OpenAI, Azure OpenAI, Anthropic (`claude`) and Gemini (Google AI Studio). Any other server with the chat completions API of OpenAI, such as Ollama, works with `type = "openai"` and its `api_base`.

A model's `reasoning` in `clients.toml` is its default in both CHAT and CODE. The file of a CHAT agent, or `reasoning` in the `[agents.<name>]` of `code.toml`, overrides it for that agent only, so the same model can use different reasoning levels in different agents.

A model's `tokens_per_minute` in `clients.toml` is the limit of your account for it: input, cached or not, plus output. All the requests of this PenPen for that model and key then share it, in their order, in CHAT, CODE and compressions alike: a request waits until it has room in the last minute. Before a reply, its tokens are estimated from the previous ones. Unset, nothing waits ahead. Give the same limit to each name you gave one model. Another program with the same key is not counted.

With or without it, a request that a provider refuses with 429 is sent again, after what its `retry-after` asks or after 2s, 4s, 8s and up to about a minute, and all the requests for that model and key wait with it. PenPen gives up after 5 minutes, or at once when waiting cannot help, such as without credit.

`endpoint` is the address PenPen contacts, where a provider has several:

| Provider | Endpoints |
| --- | --- |
| Mistral | `eu` (the default), `global` |
| OpenAI | `global` (the default), `eu`, which only takes the keys of a project created in Europe |

Where a provider then processes your data, and how long it keeps it, is in its terms: see [Privacy](privacy.md).

A second client of the same provider, with its own key, a proxy or per-client timeouts (`connect_timeout`, default 10s; `read_timeout`, default 300s between streaming chunks — raise it if a reasoning model pauses longer): see [clients.toml](../config/clients.toml).

## Choosing Models

`penpen --sync-models` finds the providers you have a key for, asks those you agree to for their models, and lets you choose the active ones. It then shows the changes to `clients.toml`, keeps your comments, and the settings you gave to the models that you turn off. Run it again whenever you want the new models. In the TUI, `:sync` does the same.

With `models.sync_on_startup = true` (off by default), PenPen does that at every launch of the TUI, but only asks the clients already in `clients.toml`: when their list of models changed, a floating window shows what appeared and what is gone, and offers to update `clients.toml` as above; when nothing changed, no window, only a line in the log. `PENPEN_MODELS_SYNC_ON_STARTUP=true` sets it too. It never runs in ACP mode or in piped runs. See [Privacy](privacy.md).

In the TUI, `:model` lists them all: the current one in green, the active ones, then in grey the others, which you can use too. Tab does the same after `:model`.

- What you leave out about a model comes from its API, then from the list bundled with PenPen. Few APIs give their prices: set `price` for exact costs.
- `shared`, in the output column, means that a model has one limit for what it reads and writes together, as Mistral's do.
- All the models available are kept in `~/.cache/penpen/models.json`, which you can delete.
- Azure OpenAI does not list your deployments: add them to `clients.toml`.

## Environment Variables

Each setting can also be given by an environment variable, which wins over the file. Its name has the file, or the table for `config.toml`, then the setting:

```sh
PENPEN_TUI_KEYBINDINGS=vi
PENPEN_MODELS_CHAT=mistral:mistral-small-latest
PENPEN_TOOLS_TEST_COMMANDS='["cargo test", "just check"]'
```

The value is written as in the file, but a text needs no quotes. An empty one, or `null`, takes the setting out of the file. Those of `clients.toml` have no variable, except the keys and the settings of a client, such as `MISTRAL_ENDPOINT`.

Others move what PenPen reads and writes:

| Variable | What it changes |
| --- | --- |
| `PENPEN_CONFIG_DIR` | The folder of the configuration, sessions and agents |
| `PENPEN_CACHE_DIR` | The folder of the model list and the copies of `_tester` |
| `PENPEN_ENV_FILE` | `.env` |
| `PENPEN_SESSIONS_DIR`, `PENPEN_AGENTS_DIR`, `PENPEN_TOOLS_DIR` | Where these are |
| `PENPEN_LOG_LEVEL`, `PENPEN_LOG_PATH` | Logs, off by default |
| `<CLIENT>_API_KEY` | The key of a client, such as `MISTRAL_API_KEY` |

PenPen makes its configuration and cache folders readable by you only, wherever `PENPEN_CONFIG_DIR` and `PENPEN_CACHE_DIR` put them. A folder that you move out of them with the other variables is left as it is.
