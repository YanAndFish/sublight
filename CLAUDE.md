@AGENTS.md

# Sublight 分叉规则

本仓库是 Warp 开源客户端的分叉，产品名 **Sublight**。上面引入的 `AGENTS.md` 是上游文件，其中的代码风格、注释、测试、校验顺序与加锁规则照常适用；**与本文件冲突时以本文件为准**。分叉文档都在 `docs/fork/`。

## 开始前先读

- `docs/fork/progress.md`：当前进度、未验证项、待决事项、已做的决定。
- `docs/fork/landing-plan.md`：里程碑计划（M0–M5）。
- 涉及文案或图形时读 `docs/fork/branding.md`；涉及网络、凭据、许可证时读 `docs/fork/compliance.md`。
- 涉及 Agent 的模型循环、模型端点与密钥、工具调用、权限确认时读 `docs/fork/native-harness.md`（M4 设计：Sublight 自为 harness，含未决事项与待验证的假设）。涉及外部代理（OpenCode，M3）时读 `docs/fork/opencode-acp.md`（代理的实测行为）。`docs/fork/host-tools.md` 是已搁置的设计，只作档案。

## AGENTS.md 中对本分叉不适用的部分

- 二进制名是 `sublight`（`cargo run --bin sublight`、`cargo bundle --bin sublight`），不是 `warp`。
- "Running with local warp-server" 一节不适用：本分叉不连接 Warp 服务端（M2 会切断）。
- 跨平台：只做 macOS。不做 Linux 目标，Linux 打包文件不维护、不测试；Windows 待定。
- PR 流程中的 changelog 前缀和上游 PR 模板不适用。
- Warp Drive、云同步、团队、计费、Oz 云端 Agent 都是 M2 要关闭的功能，不要为它们新增代码。

## 品牌

- 用户可见的产品名、标识、链接一律来自 `warp_core::brand`（`PRODUCT_NAME`、`product_name!()`、`DOCS_URL`、`REPOSITORY_URL` 等），不要写 "Warp" 字面量。只接受字面量的位置（settings 宏的 `description:`、`#[schemars]`、clap 的 `///` 帮助文本）改用不含产品名的中性说法。
- 改动后运行 `./script/sublight/check_branding`。确需保留的上游字样写进 `script/sublight/branding_allowlist.d/*.txt`，每条注明理由；属于服务端、将在 M2 移除的标 `M2:`。
- 不要修改 `LICENSE-AGPL`、`LICENSE-MIT`，保留 "Copyright (C) 2020-2026 Denver Technologies, Inc."。

## 保持补丁薄

上游非常活跃，每 1–2 周要合并一次，补丁越薄冲突越少：

- 内部标识符不改名：crate、模块、类型、函数名，以及 `WARP_*` 环境变量。
- 优先在运行时禁用、隐藏，而不是删除上游代码。
- 新逻辑放新文件，如 `script/sublight/`、`docs/fork/`、`crates/warp_core/src/brand.rs`。
- 同步上游用 `./script/sublight/sync_upstream`，流程见 `docs/fork/README.md`。

## 合规红线（详见 docs/fork/compliance.md）

- 不新增任何对 `*.warp.dev`、Firebase、RudderStack、Sentry 的请求。
- 应用不读取、提取、借用其他代理工具（OpenCode、Claude Code、Codex 等）的凭据、令牌或登录态，不做订阅类 OAuth 登录；外部代理的登录由用户在终端里运行 `opencode auth login`。自为 harness 只使用用户在 Sublight 设置里自己填的 API Key 或端点：存系统钥匙串，只发往该端点，不进日志，不从环境变量或别处找密钥。
- 不修改 OpenCode 二进制；产品名和功能名不含 "OpenCode"。
- 只在本仓库（GitHub Releases）分发，不做 Homebrew 等其他渠道；不注册域名、不建站，Bundle ID 前缀固定为 `io.github.yanandfish`。

## 校验（与 CI 对应）

改动完成后按 AGENTS.md 的校验顺序，选用相关的部分：

```bash
./script/sublight/check_branding
./script/format --check
./script/check_no_inline_test_modules
cargo clippy -p warp --all-targets --tests -- -D warnings
cargo build --bin sublight
WARP_SHELL_PATH=/bin/zsh cargo nextest run --workspace -E "not package(integration)"
```

改动依赖或许可证配置时再跑 `./script/check_license_config_sync` 和 `cargo deny --all-features -L error check licenses bans sources`。

注意事项：

- 测试要按工作区构建（`--workspace` 加过滤条件）。单独构建某些包（如 `-p warp_tui`）会因上游特性组合问题在 `warpui` 处编译失败。
- 本机有 12 个与环境有关的测试失败，在未修改的上游代码上同样失败，清单见 `docs/fork/progress.md` 的"测试基线"，不必重复排查。
- debug 版从源码目录读取资源；仓库在外置硬盘时，首次启动会弹出"访问可移除宗卷"授权，点允许前应用会卡在启动阶段。

## 完成工作后

- 更新 `docs/fork/progress.md`：状态措辞按文件里的定义写，未验证的项目要如实标出，不要写成"完成"。
- 新的决定写进 progress.md 的"已决定"；同步上游后在"上游同步记录"追加一行。
