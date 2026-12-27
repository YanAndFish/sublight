<p align="center">
  <img width="128" height="128" alt="Sublight icon" src="app/channels/oss/icon/no-padding/256x256.png" />
</p>

<h1 align="center">Sublight</h1>

<p align="center">A macOS terminal with an agent panel that needs no vendor backend. The agent runs on your Mac and uses the model endpoint you choose. No account, no telemetry.</p>

> [!IMPORTANT]
> Sublight is an independent, modified version of the open-source [Warp](https://github.com/warpdotdev/warp) client. It is **not affiliated with, endorsed by, or sponsored by** Warp (Denver Technologies, Inc.) or OpenCode. See [NOTICE](NOTICE).

## What works today

Sublight opens directly into a local terminal, without a sign-in. The Agent panel has two engines. You choose one in **Settings > Agents > Models**.

| Agent engine | What runs the agent | Where the models come from |
|---|---|---|
| **Model endpoint** (default) | Sublight | An endpoint that you add, hosted or local, that speaks the OpenAI Chat Completions API |
| **External agent** | The [OpenCode](https://opencode.ai/docs/) that you installed, which Sublight starts as `opencode acp` | OpenCode's own provider configuration |

With the **Model endpoint** engine, the agent can do the following:

- It reads and searches files. Outside the current Git repository or working directory, it asks you first.
- It edits and creates files. You review each change as a diff before it is applied.
- It runs commands in your terminal session, where you see them as normal blocks. By default, each command waits for your approval.
- It works with long-running and interactive commands. You can take over a running command and hand it back.
- It accepts images and files that you attach to a prompt.
- It summarizes a long conversation when the context window is nearly full.

With the **External agent** engine, file reads, edits, and commands appear as native blocks, and you answer OpenCode's permission requests in the conversation. OpenCode runs the tools itself, in its own shell.

With both engines you can stop a turn, send a follow-up, and continue a conversation after a restart.

Current limits:

- The **Model endpoint** engine supports only the Chat Completions protocol, and it does not use MCP servers yet.
- Agent conversations in SSH sessions are not supported yet.
- Sublight runs on macOS only.

## Status

Sublight is in early development. The table is a summary. The [progress log](docs/fork/progress.md) has the details, the open items, and the known issues, in Chinese.

| Milestone | Scope | State |
|---|---|---|
| M0 | Fork, build baseline, CI | Done locally, CI partially verified |
| M1 | New name and artwork | Merged, partially verified. The formal trademark search is open. |
| M2 | No sign-in and no requests to upstream's servers | Merged, partially verified. A system-level packet capture is open. |
| M3 | **External agent** engine | Merged, partially verified with OpenCode 2.4.2 |
| M4 | **Model endpoint** engine | Merged, partially verified with a mock endpoint and one hosted endpoint |
| M5 | First macOS release | Merged, partially verified with a release candidate on one Mac. Published releases appear on the [releases page](https://github.com/YanAndFish/sublight/releases). |

Most hands-on checks used debug builds. The release candidate of 2026-12-27 was used with a mock endpoint and with OpenCode, not with a hosted endpoint. The first-open steps under [Install](#install) were run once, on an earlier release build.

## Install

If the [releases page](https://github.com/YanAndFish/sublight/releases) has no release yet, [build Sublight from source](#build-from-source).

A release has these limits:

- It runs on Apple Silicon Macs only.
- It is ad-hoc signed and not notarized by Apple, so macOS does not open it like a notarized app.
- It is published only on this repository's [GitHub releases page](https://github.com/YanAndFish/sublight/releases).

To install Sublight:

1. Download the disk image (`.dmg`) from the [releases page](https://github.com/YanAndFish/sublight/releases).
2. Open the disk image and drag **Sublight** to **Applications**.
3. Open **Sublight** from **Applications**. macOS blocks it and shows a warning, because the app is not notarized. Close the warning. Do not move the app to the Trash.
4. Open **System Settings > Privacy & Security** and scroll to **Security**. Next to the message about Sublight, click **Open Anyway**, then confirm. macOS offers this button for about an hour after the blocked attempt.
5. Open **Sublight** again if it did not start.

You do this once for each release that you download. Apple describes these steps, and the one-hour limit, in [Open a Mac app from an unknown developer](https://support.apple.com/guide/mac-help/open-a-mac-app-from-an-unknown-developer-mh40616/mac).

Once a day, Sublight asks GitHub whether a newer version exists. The request goes to `api.github.com` and carries only the version you have. If there is a newer one, Sublight tells you and opens its release page when you ask. To turn this off, open **Settings > About** and switch off **Check for updates automatically**. If Sublight cannot read this choice from `settings.toml`, it does not ask either. **Check for updates** on the same page checks at any time.

Sublight does not download or install updates. To update, download the newer release and replace the app. After an update, macOS may ask again whether Sublight may read your saved API keys from the keychain, because each ad-hoc signed release is a different app to macOS.

## Set up a model

1. Open **Settings** (`Cmd+,`) and go to **Agents > Models**.
2. Click **Add endpoint**.
3. Enter a name, the base URL, your API key, and at least one model name. A server on this computer or a private network may use `http` and no key.
4. Click **Add endpoint** in the form.
5. Click **File > New Agent Tab** and send a prompt.

[Connect a model to the Agent panel](docs/fork/guide/models.md) explains every field and has examples for a hosted API, Ollama, and LM Studio.

Sublight stores the API key in the macOS keychain and sends it only to the endpoint that you saved it for. Your prompts, the files the agent reads, and the output of commands in the conversation also go to that endpoint.

Confirm with your provider that your plan allows its API key to be used in a third-party client. Sublight cannot check this for you.

## Use OpenCode instead (optional)

> [!WARNING]
> In our tests with OpenCode 2.4.2, an action that you reject can still run later. OpenCode can leave the session open after a rejection. When its background service starts, for example with the OpenCode desktop app, the service can continue the session and run the action without asking. Sublight cannot prevent this. Issues [#16](https://github.com/YanAndFish/sublight/issues/16) and [#20](https://github.com/YanAndFish/sublight/issues/20) have the analysis, in Chinese.

1. [Install OpenCode](https://opencode.ai/docs/).
2. Sign in to a provider from a terminal:

	```bash
	opencode auth login
	```

3. In Sublight, open **Settings > Agents > Models** and set **Agent engine** to **External agent**.
4. Click **File > New Agent Tab** and send a prompt.

Sublight never reads, stores, or forwards OpenCode's credentials.

## Build from source

You need Xcode, [Rust through rustup](https://rustup.rs/), and [Homebrew](https://brew.sh/). The Command Line Tools alone are not enough. `rust-toolchain.toml` sets the Rust version. A first debug build needs about 20 to 40 GB of disk space. The build was tested on macOS 27.2.1 with Xcode 27.3.

```bash
brew install git-lfs protobuf
git clone https://github.com/YanAndFish/sublight.git
cd sublight
git lfs install --local && git lfs pull
sudo xcode-select --switch /Applications/Xcode.app
xcodebuild -downloadComponent MetalToolchain
cargo run --bin sublight
```

The `xcode-select` command makes Xcode the active developer directory. If your Xcode is in another place, change the path.

These commands build the `main` branch. To build a release instead, check out its tag after `cd sublight` and before `git lfs pull`. The tag is the version number on the [releases page](https://github.com/YanAndFish/sublight/releases):

```bash
git checkout <version>
```

> [!WARNING]
> `cargo run` makes a debug build, which writes each character that you type to `~/Library/Logs/sublight.log`. Paste API keys and passwords instead of typing them.

The [maintenance guide](docs/fork/README.md), in Chinese, covers CI and how the fork follows upstream.

## How Sublight differs from upstream

- **The agent.** Upstream runs the agent loop on its servers. Sublight runs it on your Mac, or lets OpenCode run it there.
- **No hosted services.** Sign-in, telemetry, crash reporting, cloud sync, Drive, teams, billing, and cloud agents are turned off, together with their settings pages, command-line subcommands, and links.
- **Identity.** Sublight has its own name, icon, bundle ID (`io.github.yanandfish.Sublight`), URL scheme (`sublight://`), and configuration directory (`~/.sublight`). It sets `TERM_PROGRAM=Sublight`.
- **Secret redaction is on by default**, because command output can go to your model endpoint.

Crate names such as `warp_core` and environment variables such as `WARP_*` keep their upstream names. This keeps merges from upstream small.

## License

Sublight is licensed under the [GNU AGPL v3](LICENSE-AGPL), like the upstream client. The `warpui` and `warpui_core` crates are available under the [MIT License](LICENSE-MIT).

Copyright (C) 2020-2026 Denver Technologies, Inc.
Copyright (C) 2026 Sublight contributors

Source code: https://github.com/YanAndFish/sublight. Report problems in [GitHub issues](https://github.com/YanAndFish/sublight/issues).
