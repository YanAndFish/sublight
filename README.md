<p align="center">
  <img width="128" height="128" alt="Sublight icon" src="app/channels/oss/icon/no-padding/256x256.png" />
</p>

<h1 align="center">Sublight</h1>

<p align="center">A macOS terminal with a native agent panel that needs no backend — the agent loop runs on your own machine, driven by the agent CLI you already have (OpenCode today). No account, no telemetry.</p>

> [!IMPORTANT]
> Sublight is an independent, modified version of the open-source [Warp](https://github.com/warpdotdev/warp) client. It is **not affiliated with, endorsed by, or sponsored by** Warp (Denver Technologies, Inc.) or OpenCode. See [NOTICE](NOTICE).

## Status

Early development. The roadmap lives in [docs/fork/landing-plan.md](docs/fork/landing-plan.md) and detailed progress, open items and known issues in [docs/fork/progress.md](docs/fork/progress.md) (both in Chinese):

| Milestone | Scope | State |
|---|---|---|
| M0 | Fork, build baseline, CI, license checks | done locally; macOS CI build and clippy verified, full unit-test pass with retries pending |
| M1 | Rename and rebrand | merged; formal trademark search and manual visual sign-off pending, see [compliance](docs/fork/compliance.md) |
| M2 | Disconnect the closed-source backend: no sign-in, no requests to Warp's servers | merged (partially verified); manual packet capture and offline walkthrough pending |
| M3 | Drive the native agent panel with a locally installed OpenCode over ACP | implemented (partially verified): checked live on macOS against OpenCode 2.4.2; some paths are covered by unit tests only |
| M4 | A harness of its own: Sublight runs the agent loop itself against a model endpoint you configure (your own API key or a local endpoint), with commands, file edits and approvals handled by the client's native tools — design in [native-harness.md](docs/fork/native-harness.md) | planned; design draft from reading the code, a few of its assumptions checked with unit tests, nothing built yet |
| M5 | First release (macOS), with documentation for local models | planned |

The goal is an AI-native terminal that does not depend on a vendor backend to drive its agent, not a terminal cut off from the network. Upstream runs the agent loop on its servers; Sublight runs it locally, either by driving the agent CLI installed on your machine (available now) or with a harness of its own (planned, M4). Which model answers, local or hosted, is up to you: the endpoint you configure, or your agent's configuration.

Sublight opens directly into a local terminal with offline mode enabled by default. "Offline" here means no connection to upstream's servers: sign-in, telemetry, cloud sync, cloud AI, and server-backed CLI subcommands and `sublight://` URI routes are disabled. Pre-release system-level packet capture and full manual offline checks are still pending — see [docs/fork/progress.md](docs/fork/progress.md).

The Agent panel works without an account: a prompt typed there is answered by the OpenCode you installed yourself, started as `opencode acp` on your machine. Sublight does not read, store or forward OpenCode or model-provider credentials; sign in by running `opencode auth login` in a terminal.

## Building from source (macOS)

Requirements: Xcode with the Metal Toolchain, Rust (pinned by `rust-toolchain.toml`), `git-lfs`, `protobuf`.

```bash
brew install git-lfs protobuf
git lfs install --local && git lfs pull
xcodebuild -downloadComponent MetalToolchain
cargo run --bin sublight
```

A first debug build needs roughly 20–40 GB of disk space under `target/`.

More details, including how the fork tracks upstream, are in [docs/fork/README.md](docs/fork/README.md).

## How Sublight differs from upstream

**Implemented (M1–M3):**

- New name, bundle ID (`io.github.yanandfish.Sublight`), URL scheme (`sublight://`), config directory (`~/.sublight`), log file (`sublight.log`), and `TERM_PROGRAM=Sublight`.
- Original icon and logo artwork.
- Offline-by-default runtime: opens directly into the terminal with no account, telemetry, cloud sync, or requests to upstream servers; server-backed UI entries, CLI subcommands, and `sublight://` URI routes are removed or gated; third-party MCP/LSP requests identify as Sublight without `X-Warp-*` headers.

- Native agent panel driven by a locally installed OpenCode over ACP: file reads, edits and commands render as native blocks; turns can be stopped and followed up; permission requests are answered inline; a conversation continues its agent session after a restart; the model chip lists the models the agent offers; MCP servers from MCP config files are handed to the agent. Limits and unverified paths are listed in [docs/fork/progress.md](docs/fork/progress.md).

**Planned (M4–M5):**

- Host tools: today the agent runs commands in its own hidden shell. M4 hands it a tool that runs them in the terminal pane the conversation is attached to, where you see them, approve them and can take over, and which also works when the pane is connected over SSH.
- Signed macOS releases, with documentation for using local models through the agent's provider configuration.

**Later:** a harness of Sublight's own, using the same host tools without an external agent.

Internal identifiers (crate names such as `warp_core`, `WARP_*` environment variables) keep their upstream names to make merging upstream changes cheap.

## License

Sublight is licensed under the [GNU AGPL v3](LICENSE-AGPL), like the upstream client. The `warpui` and `warpui_core` crates are available under the [MIT License](LICENSE-MIT).

Copyright (C) 2020-2026 Denver Technologies, Inc.
Copyright (C) 2026 Sublight contributors

Source code: https://github.com/YanAndFish/sublight
