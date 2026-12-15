# Why PenPen Is European

PenPen starts with European services, and works with any other. This page explains that choice, and what it does not mean.

## Europe should have its say

The tools that shape how we write code and work with AI are mostly made elsewhere. Some of these tools are excellent, and PenPen uses them as well as any other. But a world where all of them come from two or three places is fragile: for the people who use them, and for the values those tools carry by default.

Europe has something to offer here. It is not a model or a company, but a position: technology should serve the people who use it. That is the position PenPen takes.

## Sovereignty is the freedom to choose

For PenPen, sovereignty does not mean avoiding anyone. It means being able to choose:

- a provider whose law you know, and that you can hold to it;
- where your data is processed;
- to change your mind, without changing your tools.

So PenPen never takes a choice away. Mistral, Anthropic, OpenAI, Google and any server that speaks the OpenAI API, local ones such as Ollama included, are all supported as well as each other. Models from anywhere, American, Chinese, European or open, are welcome.

What PenPen chooses is only where it starts:

- **Mistral**, on its EU endpoint, is the first provider offered;
- **Staan**, by Qwant and Ecosia and hosted in France, is the first search API used.

Each one is a default, one line in `clients.yaml` away from another.

## Humanism: your data is yours

The humanist part is simple: the person at the keyboard comes first. In PenPen, that is a matter of design, not of promises:

- **Your tools run on your machine.** Agents read and change your files here, not in someone's cloud.
- **Your sessions stay local.** Nothing is saved unless you ask, and only you can read what is.
- **Calls are stateless.** Each request carries the whole conversation, so PenPen needs nothing stored on the provider's side, and turns off the storage it can, such as OpenAI's.
- **Nothing is sent home.** PenPen has no server, no account and no telemetry.

None of this is specific to Europe. It is what anyone should expect from a tool that sees their code and their conversations. The GDPR only happens to write it down.

## Open source, so you can check

A position is only worth what can be verified. PenPen is open source under MIT or Apache 2.0, so anyone can read what it sends, to whom, and what it keeps. Anyone can change it too, and fork it if they disagree with these choices.

## Honest limits

A European default is not a guarantee, and PenPen does not pretend otherwise:

- An EU endpoint means your requests are **processed** in the EU. With an American provider, they remain within reach of American law, such as the CLOUD Act. PenPen says so; it does not decide for you.
- Even European services have exceptions. Mistral may handle keys and billing outside the EU. Staan falls back on an American service when it fails.
- Whatever PenPen does, the provider gets what you send. What it keeps, and whether it trains on it, is in its terms. The README lists what to ask each provider for.

PenPen gives you the facts and the defaults it believes in. The choice stays yours.
