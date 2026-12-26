# Connect a model to the Agent panel

The Agent panel has two engines. Each engine gets its models from a different place.

| Agent engine | What runs the agent | Where you set up models |
|---|---|---|
| **Model endpoint** (default) | Sublight | In Sublight. Start at [Add a model endpoint](#add-a-model-endpoint). |
| **External agent** | The OpenCode that you installed | In OpenCode. Go to [Use the models of an external agent](#use-the-models-of-an-external-agent). |

To change the engine, open **Settings** (`Cmd+,`), go to **Agents > Models**, and set **Agent engine**. The setting applies to new conversations. A conversation keeps the engine that first answered it.

## Before you start

You need an endpoint that speaks the OpenAI Chat Completions API and a model that supports function tools and streaming. Sublight does not support the OpenAI Responses and Anthropic Messages protocols yet.

Confirm with your provider that your plan allows its API key to be used in a third-party client. Sublight cannot check this for you.

Your prompts go to the endpoint that you add. So do the files that the agent reads, and the commands that run in the conversation with their output. By default, Sublight hides strings that have the format of a known key or token. It does not recognize passwords or random strings.

## Add a model endpoint

1. Open **Settings > Agents > Models**.
2. Next to **Model endpoints**, click **Add endpoint**.
3. Leave **API schema** at **OpenAI Chat Completions**.
4. Fill in the fields. The table below gives the rules for each field.
5. To add another model from the same endpoint, click **+ Add model**.
6. Click **Add endpoint**. The button stays disabled until every field is valid.

| Field | What to enter |
|---|---|
| **Endpoint name** | Any name. It is required. |
| **Endpoint URL** | The base URL, which often ends in `/v1`. Leave out `/chat/completions`, because Sublight adds it. |
| **API key** | The key from your provider. The label changes to **API key (optional)** when the URL has a local address. |
| **Model name** | The exact model ID that the endpoint expects. At least one model is required. |
| **Model alias (optional)** | The name to show in the model menu instead of the model ID. |
| **Context window** | The model's context window in tokens, such as `128000`, `400k`, or `1.5m`. `k` means 1,000 and `m` means 1,000,000. An empty field means 256000. |

Sublight stores the key in the macOS keychain. It stores the other fields in `~/.sublight/settings.toml`. To change or remove an endpoint later, click **Edit** next to it.

> [!WARNING]
> If you run a debug build, such as one started with `cargo run`, paste the key instead of typing it. Debug builds write each typed character to `~/Library/Logs/sublight.log`.

### URL and key rules

- A local address is on this computer or on a private network. It may use `http` and needs no key. Every other address needs `https` and a key.
- These hosts count as local:
	- `localhost` and names that end in `.localhost`
	- loopback addresses, `0.0.0.0`, and `::`
	- private addresses: `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, and `fc00::/7`
	- link-local addresses: `169.254.0.0/16` and `fe80::/10`
- Names that end in `.local` and addresses in `100.64.0.0/10` do not count as local. To reach another computer on your network over `http`, enter its private IP address.
- The URL must not contain a user name, a password, a query, or a fragment.
- The key must not contain a line break, an invisible character, or a non-ASCII character.
- The URL must be the final address, because Sublight does not follow redirects.
- Requests to a local address do not use the system proxy. Requests to other addresses do.

### Set the context window

Sublight summarizes a conversation when the input of a model call reaches 90% of the context window. Enter the size that the server uses for the model. A local server can load a model with a smaller window than the model supports.

If the number is too large, the server can reject a request as too long. Sublight then summarizes the conversation and tries once more.

## Start a conversation

1. Click **File > New Agent Tab**, or type `/agent` and a prompt in a terminal.
2. If you added more than one model, pick one from the model menu in the Agent panel.
3. Send a prompt.

To choose the default model, open **Settings > Agents > Profiles**, click **Edit**, and set **Base model**. Set it when you have more than one model. Without it, a new endpoint can change which model is the default.

## Example: DeepSeek, a hosted API

This example follows [DeepSeek's API documentation](https://api-docs.deepseek.com/) and its [model details](https://api-docs.deepseek.com/quick_start/pricing), read on 2026-12-26. It was not tested against DeepSeek.

| Field | Value |
|---|---|
| **Endpoint name** | `DeepSeek` |
| **Endpoint URL** | `https://api.deepseek.com` |
| **API key** | Your DeepSeek API key |
| **Model name** | `deepseek-flash` |
| **Context window** | `1m` |

For another provider, take the base URL, the model ID, and the context window from its documentation.

Check how the provider supports function tools on Chat Completions. Sublight sends only the fields `model`, `messages`, `stream`, `stream_options`, and `tools`. For example, OpenAI documents that [GPT-6 Luna](https://developers.openai.com/api/docs/models/gpt-6-luna) accepts function tools on Chat Completions only when `reasoning_effort` is `none`, and that its default is `medium`. Sublight does not send `reasoning_effort`, so expect OpenAI to reject requests for that model.

## Example: Ollama

This example follows Ollama's documentation, read on 2026-12-26. It was not tested against a running Ollama server. The sources are [OpenAI compatibility](https://docs.ollama.com/api/openai-compatibility), [Tool calling](https://docs.ollama.com/capabilities/tool-calling), and [Context length](https://docs.ollama.com/context-length).

1. Download a model that supports tool calling:

	```bash
	ollama pull qwen3
	```

2. Set the context length. Ollama recommends at least 64000 tokens for agents. Its default is 4k on a computer with less than 24 GiB of VRAM. That is too small for Sublight, whose first request took about 7,000 tokens in one measurement with a hosted model.

	In the Ollama app, change the context length slider in the settings. If you start the server yourself, set the variable:

	```bash
	OLLAMA_CONTEXT_LENGTH=64000 ollama serve
	```

3. Add the endpoint in Sublight:

	| Field | Value |
	|---|---|
	| **Endpoint name** | `Ollama` |
	| **Endpoint URL** | `http://localhost:11434/v1` |
	| **API key (optional)** | Leave it empty. Ollama ignores the key. |
	| **Model name** | `qwen3` |
	| **Context window** | `64000` |

4. After the first answer, run `ollama ps`. The `CONTEXT` column shows the context length in use. Enter the same number in **Context window**.

## Example: LM Studio

This example follows LM Studio's documentation, read on 2026-12-26. It was not tested against a running LM Studio server. The sources are [OpenAI compatibility](https://lmstudio.ai/docs/developer/openai-compat), [Tool use](https://lmstudio.ai/docs/developer/openai-compat/tools), [`lms load`](https://lmstudio.ai/docs/cli/local-models/load), and [Authentication](https://lmstudio.ai/docs/developer/core/authentication).

1. In LM Studio, download a model that has the hammer badge. The badge marks native support for tool use.
2. Find the key of the model:

	```bash
	lms ls
	```

3. Load the model with a context length and an identifier of your choice. Replace `<model_key>` with the key from the previous step:

	```bash
	lms load <model_key> --context-length 64000 --identifier "local-agent"
	```

4. Start the server. You can also turn it on in the **Developer** tab.

	```bash
	lms server start
	```

5. Add the endpoint in Sublight:

	| Field | Value |
	|---|---|
	| **Endpoint name** | `LM Studio` |
	| **Endpoint URL** | `http://localhost:1234/v1`. If you changed the server port, use your port. |
	| **API key (optional)** | Leave it empty. If you turned on **Require Authentication** in LM Studio, enter an API token. |
	| **Model name** | `local-agent` |
	| **Context window** | `64000` |

## Use the models of an external agent

With the **External agent** engine, the models come from OpenCode's own provider configuration. Sublight does not use the endpoints on the **Models** page for these conversations, and it does not read OpenCode's credentials.

> [!WARNING]
> In our tests with OpenCode 2.4.2, an action that you reject can still run later. OpenCode can leave the session open after a rejection. When its background service starts, for example with the OpenCode desktop app, the service can continue the session and run the action without asking. Sublight cannot prevent this. Issues [#16](https://github.com/YanAndFish/sublight/issues/16) and [#20](https://github.com/YanAndFish/sublight/issues/20) have the analysis, in Chinese.

1. Install OpenCode. See [OpenCode's introduction](https://opencode.ai/docs/).
2. Sign in to a provider from a terminal:

	```bash
	opencode auth login
	```

3. To add a custom or local provider, follow [OpenCode's provider documentation](https://opencode.ai/docs/providers/).
4. In Sublight, open **Settings > Agents > Models** and set **Agent engine** to **External agent**.
5. Start a new conversation and send a prompt.
6. To use another model, pick it from the model menu. The menu lists the models that OpenCode offers, and it appears after the first conversation opens.

Sublight finds `opencode` through the `PATH` of your interactive shell. OpenCode otherwise gets the environment that Sublight itself started with. When you open Sublight from Finder or the Dock, that environment does not include variables that only your shell configuration sets, so a provider key that you export in `.zshrc` does not reach OpenCode. Sign in with `opencode auth login` instead, which works however you start Sublight.

The external agent works in local sessions only, not over SSH.

## Fix a failed request

When a request fails, the conversation shows a card. These are the common ones for the **Model endpoint** engine.

| Card | What to do |
|---|---|
| **No model endpoint** | Add an endpoint, or set **Agent engine** to **External agent**. |
| **Could not reach the model endpoint** | Start the local server, and check the port in the URL. |
| **Model endpoint not found** | Check the path of the URL. Many servers need `/v1` at the end. |
| **Model not found** | Make **Model name** match the model ID on the server. |
| **The endpoint needs an API key** | Add a key to the endpoint. |
| **The API key was rejected** | Check the key with your provider, then enter it again. |
| **The request was rejected** | Read the reason that the card quotes. The model may not accept function tools. |
| **Conversation too long** | Start a new conversation. Then set **Context window** to the size that the server uses. |
