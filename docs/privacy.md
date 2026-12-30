# Privacy

PenPen runs on your machine and has no server: it collects nothing about you. Under the GDPR, you, or the organisation you work for, decide what goes to which provider. PenPen helps by design:

- **No telemetry**: PenPen only contacts the providers, search APIs and pages you configure. `--sync-models` and `:sync` ask before they query a provider. `models.sync_on_startup = true` is the standing consent for launch: at each start of the interactive TUI, PenPen then queries only the clients of your `clients.toml` for their model list — a request that carries your API key but no conversation and no identifier of you — keeps the answer in `~/.cache/penpen/models.yaml`, and only shows you what changed. It never runs in ACP mode, nor in piped non-interactive runs.
- **Stateless calls**: each request carries the whole conversation, so PenPen needs nothing stored on the side of the provider. PenPen always sends `store: false` to the OpenAI Responses API, which otherwise keeps requests 30 days. It sends no identifier of you.
- **Local and private**: your tools run here, and your sessions, keys, logs and caches stay in `~/.config/penpen/`, `~/.cache/penpen/` and the `.penpen/` folder of each project. PenPen makes these folders readable by you only.
- **Minimal by default**: a conversation is only saved when you ask, only the last 500 input lines are kept locally in `~/.config/penpen/history.txt` (readable by you only), and the debug log is off. Activity logs are also off unless explicitly enabled. CODE mode keeps its documents, conversations and aggregate usage, as said [below](#code-mode).
- **Nothing about you in requests**: besides the conversation and the description of the tools, a request carries the date, which `requests.date = false` turns off, and no user agent unless you set `requests.user_agent`.

## CODE Mode

What CODE mode keeps stays in the `.penpen/` folder of the project, readable by you only, and never goes to a provider unless an agent reads it:

- **The cumulative usage**, `usage.json`: only aggregate input, cached and output tokens, cost and request count, kept so the total survives a restart. It contains no prompts, tool events or debug details, and is not controlled by the activity-log setting.
- **The activity log**, `logs.csv`: each call to a model, each tool an agent used, each step of PenPen, and the start of what you type to the agents. It is off by default; `code.activity_log = true` enables it for debugging.
- **The archives**: when a feature is closed, its documents, the conversations of its agents, its cumulative usage, its activity log when enabled, and the commits of its tasks in `workbench.bundle`. They stay until `:archive delete` deletes them.

What CODE mode writes in your repository is another matter, as you may push it. The commits that reach your branch are signed with how they were made (see [CODE Mode](code-mode.md#what-your-branch-gets)), so that whoever reads them knows that AI wrote them and how they were checked. By default, the signature says only that, of the code: the version of PenPen and what the AI review concluded. It holds no name, email, date or model.

What you did is another matter: that you decided the specs, approved each commit, viewed the diff, edited a task. With the author of the commit, which is your Git identity as with any commit, that is information about you, and Git history is hard to erase once shared. So PenPen writes it only when you choose to, with `code.commit_signature = "full"`.

- On your own projects, it tells whoever reads them how far a person checked the code.
- In an organisation, it can also say how each person reviews. Whether to share it is for you and your organisation to decide, with its data protection officer if it has one.
- `code.commit_signature = "none"` writes no signature at all.

What you send is another matter: a provider gets everything in the conversation, including the files and command output its agents read. Keep secrets out of what agents can read, and choose a provider you can trust with your code. On its side, check where it processes your data, how long it keeps it, and whether it trains on it. In December 2026, their terms said:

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

Why PenPen starts with European services, and what that does and does not guarantee, is in [Why PenPen Is European](why-european.md).
