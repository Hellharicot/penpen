# Configuration

PenPen has two files in `~/.config/penpen/`, which `:clients` and `:config` open. Changes are reloaded while PenPen runs.

- **`clients.yaml`**: the services you use, and your active models. See [clients.example.yaml](../clients.example.yaml).
- **`config.yaml`**: how PenPen behaves. Optional: it only needs what you change, and an unknown setting is an error. See [config.example.yaml](../config.example.yaml), which has every setting with its default.

Keys never go in these files. Each client has its environment variable, such as `MISTRAL_API_KEY`, which PenPen reads from your environment, such as your `.zshenv`. You can also put it in `~/.config/penpen/.env`, which only PenPen loads: the key then does not reach the other programs you run.

## Providers: `clients.yaml`

```yaml
llm:
  mistral:
    endpoint: eu                  # the default
    models:
      codestral-latest:
      mistral-large-latest:
        reasoning: low
        price: { input: 0.5, output: 1.5 }
```

PenPen speaks the own API of each provider: Mistral, OpenAI, Azure OpenAI, Anthropic (`claude`) and Gemini (Google AI Studio). Any other server with the chat completions API of OpenAI, such as Ollama, works with `type: openai` and its `api_base`.

A model's `reasoning` in `clients.yaml` is its default in both CHAT and CODE. A CHAT `agent.md` or a CODE `code.agents.<role>.reasoning` entry overrides it for that agent only, so the same model can use different reasoning levels in different agents.

A model's `tokens_per_minute` in `clients.yaml` is the limit of your account for it: input, cached or not, plus output. All the requests of this PenPen for that model and key then share it, in their order, in CHAT, CODE and compressions alike: a request waits until it has room in the last minute. Before a reply, its tokens are estimated from the previous ones. Unset, nothing waits ahead. Give the same limit to each name you gave one model. Another program with the same key is not counted.

With or without it, a request that a provider refuses with 429 is sent again, after what its `retry-after` asks or after 2s, 4s, 8s and up to about a minute, and all the requests for that model and key wait with it. PenPen gives up after 5 minutes, or at once when waiting cannot help, such as without credit.

`endpoint` is the address PenPen contacts, where a provider has several:

| Provider | Endpoints |
| --- | --- |
| Mistral | `eu` (the default), `global` |
| OpenAI | `global` (the default), `eu`, which only takes the keys of a project created in Europe |

Where a provider then processes your data, and how long it keeps it, is in its terms: see [Privacy](privacy.md).

A second client of the same provider, with its own key, a proxy or per-client timeouts (`connect_timeout`, default 10s; `read_timeout`, default 300s between streaming chunks — raise it if a reasoning model pauses longer): see [clients.example.yaml](../clients.example.yaml).

## Choosing Models

`penpen --sync-models` finds the providers you have a key for, asks those you agree to for their models, and lets you choose the active ones. It then shows the changes to `clients.yaml`, keeps your comments, and warns you before it deletes a model you had given settings to. Run it again whenever you want the new models. In the TUI, `:sync` does the same.

With `models.sync_on_startup: true` (off by default), PenPen does that at every launch of the TUI, but only asks the clients already in `clients.yaml`: when their list of models changed, a floating window shows what appeared and what is gone, and offers to update `clients.yaml` as above; when nothing changed, no window, only a line in the log. `PENPEN_MODELS_SYNC_ON_STARTUP=true` sets it too. It never runs in ACP mode or in piped runs. See [Privacy](privacy.md).

In the TUI, `:model` lists them all: the current one in green, the active ones, then in grey the others, which you can use too. Tab does the same after `:model`.

- What you leave out about a model comes from its API, then from the list bundled with PenPen. Few APIs give their prices: set `price` for exact costs.
- `shared`, in the output column, means that a model has one limit for what it reads and writes together, as Mistral's do.
- All the models available are kept in `~/.cache/penpen/models.yaml`, which you can delete.
- Azure OpenAI does not list your deployments: add them to `clients.yaml`.

## Behaviour: `config.yaml`

| Section | What it sets |
| --- | --- |
| `models` | The models to chat with, for CODE mode, to compress sessions, and `sync_on_startup` |
| `start` | The session and agent the TUI starts with |
| `tui` | Keybindings, editor, wrapping, status bar, auto-approval modes (`auto_modes`, `default_auto_mode`), mascot & `mascot_speech_chance` |
| `colors` | Custom colors for `reply`, `code`, `notes`, and `ui` (including `ui.code_bg: auto` via OSC 11) |
| `tools` | Whether tools are on, which ones outside of agents, and their limits |
| `history` | What is kept of conversations, and when sessions are compressed |
| `files` | The programs that read PDF, Word and other files |
| `code` | CODE mode: agent API parameters (`agents`), audit/review layers, split view, approvals, trusted commands, language servers, limits |
| `requests` | Streaming, whether the model gets the date, the user agent |

[config.example.yaml](../config.example.yaml) describes each setting. The model, reasoning and sampling parameters of the internal CODE agents are grouped in [`code.agents`](code-mode.md#configuring-the-agents), not in their CHAT Markdown files.

## Environment Variables

Each setting of `config.yaml` can also be given by an environment variable, such as `PENPEN_TUI_KEYBINDINGS=vi`. Others move what PenPen reads and writes:

| Variable | What it changes |
| --- | --- |
| `PENPEN_CONFIG_DIR` | The folder of the configuration, sessions and agents |
| `PENPEN_CACHE_DIR` | The folder of the model list and the copies of `_tester` |
| `PENPEN_CONFIG_FILE`, `PENPEN_ENV_FILE` | `config.yaml` and `.env` |
| `PENPEN_SESSIONS_DIR`, `PENPEN_AGENTS_DIR`, `PENPEN_TOOLS_DIR` | Where these are |
| `PENPEN_LOG_LEVEL`, `PENPEN_LOG_PATH` | Logs, off by default |
| `<CLIENT>_API_KEY` | The key of a client, such as `MISTRAL_API_KEY` |

PenPen makes its configuration and cache folders readable by you only, wherever `PENPEN_CONFIG_DIR` and `PENPEN_CACHE_DIR` put them. A folder that you move out of them with the other variables is left as it is.
