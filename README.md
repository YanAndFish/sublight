<p align="center">
  <img width="128" height="128" alt="Sublight icon" src="app/channels/oss/icon/no-padding/256x256.png" />
</p>

<h1 align="center">Sublight</h1>

<p align="center">A local-first terminal with a native agent panel.</p>

> [!IMPORTANT]
> Sublight is an independent, modified version of the open-source [Warp](https://github.com/warpdotdev/warp) client. It is **not affiliated with, endorsed by, or sponsored by** Warp (Denver Technologies, Inc.) or OpenCode. See [NOTICE](NOTICE).

## Status

Early development. The roadmap lives in [docs/fork/landing-plan.md](docs/fork/landing-plan.md) and detailed progress, open items and known issues in [docs/fork/progress.md](docs/fork/progress.md) (both in Chinese):

| Milestone | Scope | State |
|---|---|---|
| M0 | Fork, build baseline, CI, license checks | done locally; macOS CI job not yet run (runner capacity) |
| M1 | Rename and rebrand | code done; formal trademark search pending, see [compliance](docs/fork/compliance.md) |
| M2 | Disconnect the closed-source backend: no sign-in, no requests to Warp's servers | planned |
| M3 | Drive the native agent panel with a locally installed OpenCode over ACP | planned |
| M4 | Local models through OpenCode's provider configuration | planned |
| M5 | First release (macOS) | planned |

Until M2 lands, the app still contains upstream's server-backed features and may contact upstream services.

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

- New name, bundle ID (`io.github.yanandfish.Sublight`), URL scheme (`sublight://`), config directory (`~/.sublight`), log file (`sublight.log`), and `TERM_PROGRAM=Sublight`.
- Original icon and logo artwork.
- Planned: no account, no cloud features, agent panel powered by OpenCode, local models.

Internal identifiers (crate names such as `warp_core`, `WARP_*` environment variables) keep their upstream names to make merging upstream changes cheap.

## License

Sublight is licensed under the [GNU AGPL v3](LICENSE-AGPL), like the upstream client. The `warpui` and `warpui_core` crates are available under the [MIT License](LICENSE-MIT).

Copyright (C) 2020-2026 Denver Technologies, Inc.
Copyright (C) 2026 Sublight contributors

Source code: https://github.com/YanAndFish/sublight
