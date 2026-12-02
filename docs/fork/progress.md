# 落地进度

计划原文见 [landing-plan.md](landing-plan.md)。本文件记录实际进度、未验证项和待办，每完成一步或发现新问题就更新这里。

- 最后更新：2026-12-02
- 上游基线：`686a64a2`（2026-12-01）。每次同步上游后更新这一行，并在下方"上游同步记录"追加一条。

## 里程碑总览

| 里程碑 | 状态 | 说明 |
|---|---|---|
| M0 仓库与构建基线 | 本地完成，CI 部分验证 | 见下文"M0" |
| M1 改名与品牌剥离 | 代码完成，CI 部分验证；人工事项未办 | 见下文"M1" |
| M2 切断闭源后端 | 代码已合入，部分验证 | 见下文"M2"（PR #1 及形式化验证修复 PR #6–#9 已合入） |
| M3 OpenCode 接入 Agent 面板 | 未开始 | |
| M4 本地模型 | 未开始 | |
| M5 发布 | 未开始 | |

状态用语：**完成**＝代码已合入且全部验收项已验证；**本地完成**＝本机验证通过但 CI 未全部跑通；**部分验证**＝有验收项尚未验证。

## M0 仓库与构建基线

| 验收项 / 任务 | 状态 | 依据 |
|---|---|---|
| GitHub 分叉，保留 `upstream` 远端 | 完成 | `YanAndFish/sublight`（公开），默认分支 `main` |
| 分支策略 `upstream-mirror` / `main` | 完成 | 两个分支都已推送；同步脚本 `script/sublight/sync_upstream` |
| 未修改的 OSS 构建能启动并执行命令 | 完成（本机） | 2026-12-01 在 macOS（arm64）上构建 `warp-oss`，不登录进入工作区，zsh 中执行 `echo`/`uname` 正常 |
| CI：格式、lint、许可证 | 完成 | `sublight-ci.yml` 的 "Formatting, lints and branding" 与 "Dependency licenses" 任务通过 |
| CI：macOS 构建、clippy、单元测试 | 部分验证 | M0 时三次运行都因没有空闲的 macOS arm64 runner 被取消。2026-12-01 在 M2 PR（`7a716fca`）上首次跑完：构建、clippy 通过，单元测试 14,033 个只失败 1 个（上游依赖时序的 `debug_window_controller_finish_of_unknown_turn_is_a_no_op`，本机重跑通过）。本机基线清单里的失败在 CI 上都通过。之后单元测试步骤加了 `--retries 2`，加重试后尚未跑通一次 |
| 外部 git 依赖许可证核对 | 完成 | [dependency-licenses.md](dependency-licenses.md)；`warp-completion-metadata` 为 MIT |

## M1 改名与品牌剥离

| 验收项 / 任务 | 状态 | 依据 |
|---|---|---|
| 品牌常量集中 | 完成 | `crates/warp_core/src/brand.rs` |
| 应用名、Bundle ID、URL scheme、配置目录、日志、命令行名、`TERM_PROGRAM` | 完成（本机） | `Sublight.app` 的 Info.plist、`lsappinfo`、`~/.sublight`、`~/Library/Logs/sublight.log` 均已核对 |
| 新图标与 logo（不沿用上游图形） | 完成 | `app/channels/oss/icon/sublight.svg`、`script/sublight/generate_icons`、`script/sublight/generate_logo_svgs` |
| Dock 图标、菜单、关于页的视觉确认 | **未验证** | 未取得屏幕访问授权，需人工打开 `Sublight.app` 查看 |
| 界面文案改用品牌常量 | 完成 | 约 1000 处；`check_branding` 通过（321 处白名单，均注明理由） |
| CI 品牌字符串检查 | 完成 | CI 通过 |
| `NOTICE`、README、关于页免责声明（C7） | 完成 | `NOTICE`、`README.md`、`app/src/settings_view/about_page.rs` |
| 正式商标检索（第 9、42 类） | **待人工办理** | 清单见 [compliance.md](compliance.md) |
| 注册域名、建站 | 不做 | 2026-12-01 决定：不注册域名、不建站；Bundle ID 前缀固定为 `io.github.yanandfish`，链接指向 GitHub 仓库 |
| GitHub 组织 | 视需要 | 目前放在个人账号下；`sublight` 用户名已被占用，如需组织要用变体名 |

### M1 遗留，转入后续里程碑

| 事项 | 归属 |
|---|---|
| `crates/warp_cli` 由 `///` 生成的 `--help` 文本仍含 Warp/Oz（约 100 行，多为云端子命令） | M2 已处理：离线时移除云端子命令（含别名与 `completions` 输出），并在运行时改写可见的帮助文本 |
| 引导页截图（`async/png/onboarding/...`）展示上游界面 | M2/M3 重做引导时 |
| 白名单中标注 `M2:` 的服务端地址、账号/条款/隐私文案 | M2 已处理：入口在运行时隐藏，条目改标 `hidden:` |
| Windows 管道和互斥量名仍与上游 Warp 相同，同时运行时单实例检测可能交给错误的应用（Linux D-Bus 名同理，但不做 Linux 目标，不处理） | 若决定支持 Windows |
| Windows 安装器（`script/windows/*.iss`、`installer-images/`） | 若决定支持 Windows（计划 8.2） |
| 第三方 MCP 请求的 User-Agent 仍是 Warp | M2 已处理 |

## M2 切断闭源后端

做法：新增离线模式 `crates/warp_core/src/offline.rs`。`app/src/bin/oss.rs` 和 `crates/warp_tui/src/bin/oss.rs` 调用 `warp_core::offline::enable()`，并改用 `WarpServerConfig::offline()` / `OzConfig::offline()`。离线时服务地址指向 `127.0.0.1:9`（回环地址的丢弃端口），漏网的请求会被立即拒绝，流量不出本机。`DISABLED_FEATURES` 中的功能开关通过新增的 `FeatureFlag::force_disable` 强制关闭，`RELEASE_FLAGS`、服务端实验和团队策略都无法再打开它们。界面侧要隐藏的设置页、命令面板命令和用户菜单项集中列在 `app/src/offline_ui.rs`；命令面板通过 `warpui_core` 新增的 `set_editable_binding_filter` 按名称过滤。

| 验收项 / 任务 | 状态 | 依据 |
|---|---|---|
| 服务器配置清空（无 `warp.dev` 地址、无 Firebase key） | 完成 | `offline.rs` 及其单元测试；Sublight 代码中已无 `production()` 引用 |
| 依赖服务端的功能开关强制关闭 | 完成 | `DISABLED_FEATURES`，包括更新、更新日志、崩溃上报、引导与账号、会话共享、Drive、计费、云端 Agent、代码库索引、托管 MCP、SSH 远端辅助程序 |
| 登录、Firebase 换 token、实验、设置同步、遥测、公共模型列表在离线时不发请求 | 完成 | `auth_state.rs`、`session.rs`、`server_api.rs`、`lib.rs`、`cloud_preferences_syncer.rs`、`telemetry/mod.rs`、`llms.rs` |
| 第三方请求不再带 `X-Warp-*` 头；MCP、LSP 的 User-Agent 改为 Sublight | 完成 | `http_client/src/lib.rs`、`mcp/src/runtime.rs`、`lsp/src/install.rs` |
| 首次启动直接进终端，不显示引导和登录页 | 完成（本机） | 2026-12-01 用空 HOME 启动 debug 版：直接进入终端，没有引导页和登录页 |
| 隐藏登录、Drive、团队、计费、AI 入口（设置页、用户菜单、macOS 菜单栏、命令面板、区块菜单、左侧面板） | 部分验证 | 2026-12-01 实机走查（后台操作模式）：设置侧栏、设置搜索、用户菜单、macOS 菜单栏、命令面板、左侧面板均已确认。走查中发现并修正了三处：命令面板仍有 "Enable Settings Sync"、"Enable AI"、"Disable App Analytics/Crash Reporting" 等开关项（改为在 `offline_ui.rs` 按名称隐藏）；View 菜单仍有 "Left Panel: Agent Conversations"；关于页两行版权声明连在一起（M1 遗留）。区块溢出菜单和通知收件箱在后台模式下打不开，**未验证** |
| 命令行拒绝并移除依赖服务端的子命令，帮助文本中性化 | 完成 | `crates/warp_cli/src/offline.rs` 及其测试（离线时移除云端子命令，关闭位置参数 URL 绕过与 `completions` 文本泄漏）；`agent_sdk::run` 离线时报错（PR #1、PR #7） |
| 自定义 URI（`sublight://`）离线拦截服务端与云端路由 | 完成 | `app/src/uri/mod.rs` 拦截认证、Drive、云端会话分享、AI 等服务端 URI host 与动作，保留本地路径与终端工作流 URI（PR #9） |
| 出口测试 | 本机通过（仅启动与空闲阶段） | `script/sublight/check_egress` 跑 debug 版 45 秒：没有非回环连接，日志里也没有请求打到 `127.0.0.1:9`。脚本用 `lsof` 轮询，抓不到极短连接，也看不到经 mDNSResponder 的 DNS 查询（PR #6 补强了二进制路径校验与退出子进程树回收） |
| 发布前系统级抓包人工复核 | **待人工办理** | 用 tcpdump 或 Little Snitch 走一遍主要流程 |
| 断网时终端、分屏、补全、主题、本地 MCP 可用 | **未验证** | 需要人工操作 |
| 白名单 `M2:` 条目改标 `hidden:` | 完成 | 已无法到达的上游字样保留并注明理由；MCP User-Agent 条目已删除 |

校验结果（2026-12-01，本机 macOS arm64）：

- clippy（`warp`、`warp_core`、`warp_features`、`warp_cli`、`mcp`、`lsp`、`http_client`、`warp_server_client`、`warp_server_auth`、`warp_tui`，`-D warnings`）通过；`cargo build --bin sublight`、`check_branding`、`format --check`、`check_no_inline_test_modules` 通过。
- 全量单元测试 14,026 个：9 个失败，其中 8 个在基线清单内（`declarations_writer_*` ×5、`remote_*` ×2、`standby_command_bootstrap_subprocess`）。另 1 个是 MCP User-Agent 测试仍断言旧字符串，已修正，单独重跑通过。新增的离线相关测试全部通过。
- debug 二进制中找不到 Firebase key 和 `https://app.warp.dev`（`strings` 检查）；release 包未检查。
- 第一次跑出口测试时发现一处漏网：上游为上报"安装方式"遥测而执行 `brew list`，在空 HOME 下 brew 会联网下载索引（`lsof` 没抓到，是从 brew 缓存目录发现的）。已改为没有遥测配置时不执行（`app/src/download_method.rs`），重跑确认 brew 不再运行。
- CI（macOS runner）在 `7a716fca` 上跑完：构建、clippy 通过；单元测试只有 1 个上游的时序测试偶发失败，见 M0 中的 CI 一行。

PR 评审修正（2026-12-01）：

- `ShellWidgetHandoff`（本地 fzf/atuin 历史搜索）和 `RemoteCodeReview`（SSH 远端会话的代码审查）不依赖服务端，已从 `DISABLED_FEATURES` 移出。
- 隐藏的设置页改为直接从侧栏条目中剔除（`offline_ui::retain_visible_nav_items`），键盘上下切换、搜索自动选中、分组展开都不会再落到隐藏页上；`Scripting` 初始页的回退也经过可见性检查。
- 命令行改用 clap 的参数定义跳过全局选项及其取值后再识别子命令，并拦截 `help <子命令>`；`--output-format` 也已隐藏。
- 测试不再永久修改进程级全局状态：离线模式改用线程内、离开作用域自动恢复的测试覆盖（`warp_core::offline::override_offline`）；离线分支、`set_editable_binding_filter`、侧栏过滤都补了单元测试。
- 另隐藏 5 个 Drive / Agent 会话绑定；用户菜单清理首尾和连续的分隔符；`check_egress` 修正了相对路径、`--duration` 校验、`localhost` 匹配和通过后清理临时目录；TUI 离线时不再检查更新。

独立审查（2026-12-01，`9f8eb4fb`）：没有阻塞问题。修正两处：命令面板的 "Enable/Disable warp completions" 改由品牌常量生成（M1 遗留，`check_branding` 区分大小写所以没查出来）；`check_egress` 把 IPv4 映射的回环地址 `[::ffff:127.x]` 当作回环处理。`app/src` 中新增的 `is_offline()` 调用改为在文件开头导入，不再写完整路径（AGENTS.md 导入规则）。

形式化验证与修复（2026-12-02，PR #1 `84275638` 合入后）：

对 PR #1 的离线边界做 TLA+ 状态机建模与反例验证，发现 4 处边界缺口，提交 Issue #2–#5 并通过 PR #6–#9 合入 `main`：

- **PR #7（`aec3b9f5`，修复 #2）**：`crates/warp_cli/src/offline.rs` 改为在构建命令树时直接移除 `SERVER_SUBCOMMANDS`（而非仅 `.hide(true)`），关闭位置参数 URL 绕过与 `completions` 补全脚本中的上游云端子命令泄漏；`Command::CommandLine` 中的 `EnvironmentCheckout` 补齐离线拦截。
- **PR #9（`37ffe644`，修复 #3）**：`app/src/uri/mod.rs` 对依赖服务端的 `sublight://` URI host 与动作（认证、Drive、云端会话分享、AI 入口等）增加离线拦截，保留本地路径与终端工作流相关 URI。
- **PR #8（`e04ecf3c`，修复 #4）**：`warp_features` 新增测试专用线程级覆盖 `override_force_disable`，由 `warp_core::offline::override_offline` 同步维护，使测试切换离线状态时 `DISABLED_FEATURES` 与 `is_offline()` 保持一致，消除菜单栏 `ViewChangelog` 在状态不同步时触发的 `debug_assert!`。
- **PR #6（`b704701e`，修复 #5）**：`script/sublight/check_egress` 启动前校验目标为普通可执行文件（`-f && -x`，拒绝目录路径），退出清理阶段等待完整子进程树退出（先 `SIGTERM` 最多 5 秒、再 `SIGKILL` 最多 2 秒并 `wait`）后再 `rm -rf` 临时目录。

已知遗留：

- 隐私页"Secret redaction"的说明文字和 MCP 页的介绍文字仍提到 Drive、云端 Agent、团队服务器（上游文案，未改）。
- 文件菜单的 "New Agent Tab" 在 AI 不可用时显示为禁用状态，没有隐藏。M3 接入 OpenCode 后会重新启用。
- AI 相关的设置页与命令在 M2 隐藏，M3 要按 OpenCode 的需要从 `offline_ui.rs` 中移出。
- `ContextFlag::CreateSharedSession` 没有单独关闭（它的禁用函数是私有的）。会话共享已由 `CreatingSharedSessions`、`ViewingSharedSessions` 等功能开关强制关闭，并且 `session_sharing_server_url` 为 `None`。
- debug 菜单里的 "Create anonymous user" 仍在（只有 debug 构建会显示），请求会发往 `127.0.0.1:9` 并失败。

## 平台范围

- **macOS**：首发与唯一确定的目标平台。
- **Linux**：不做（2026-12-01 决定）。M1 中对 Linux 打包文件（`script/linux/bundle`、`flake.nix`、`app/channels/oss/*.desktop`、`crates/warp_core/src/paths.rs` 的 Linux 目录）做的改名保留，但今后不维护、不测试；与上游同步时这些文件若冲突，直接取上游版本再按需补品牌检查白名单即可。CI 里的 Ubuntu 任务只做格式、lint、许可证检查，不构建 Linux 版本。
- **Windows**：待定（计划 8.2）。

## 分发渠道

只在本仓库分发（2026-12-01 决定）：源码和发布包都只放在 `YanAndFish/sublight`（GitHub Releases）。不上架 Homebrew（formula 或 cask）、npm、Mac App Store 或其他包管理器与第三方渠道，因此计划 3.1 中针对这些渠道的查重不再需要。AGPL 要求的对应源码由同一仓库的发布页和对应提交提供。

## 测试基线

本机（macOS arm64）全量单元测试，排除 `integration` 包：14,018 个，修复改名相关的 3 个后，剩余以下失败在**未修改的上游代码上同样失败**，与本分叉改动无关：

- `ai::agent_sdk::driver::snapshot::tests::declarations_writer_*`（5 个）：依赖主目录下的临时路径判定
- `remote_server::server_model::tests::file_operations::remote_*`（每次失败的子集不同，不稳定）：读取了本机 `~/.codex/skills`
- `ai::agent_sdk::driver::standby_bootstrap_tests::standby_command_bootstrap_subprocess`：等待云端 harness 超时（501）
- `ai::agent_sdk::driver::tests::debug_window_controller_finish_of_unknown_turn_is_a_no_op`：依赖 30ms 定时器配合 80ms sleep 的时序，CI runner 负载高时偶发失败，本机单独运行通过。CI 的单元测试步骤因此加了 `--retries 2`
- `pane_group::tests::local_child_restoration::*`：偶发。全量运行时同一模块里有时 1–4 个失败，单独运行该模块 8 个全部通过（2026-12-01 复核）

已知上游问题：单独构建某些包（如 `cargo test -p warp_tui`）时 `warpui` 因特性组合缺少 `get_cursor_shape` 而编译失败；按工作区构建（`--workspace`）正常。

## 待决事项

| 事项 | 来源 |
|---|---|
| 是否支持 Windows（macOS 为首发平台，Linux 已决定不做） | 计划 8.2 |
| 是否保留 `crates/warp_tui` | 计划 8.4 |
| 发布主体（个人或组织），影响签名证书与版权行 | 计划 8.5；版权行暂用 "Sublight contributors" |
| macOS CI 换用其他 runner 标签（如 `macos-15`）或改为手动触发 | 本文件 M0 |

已决定（M2，2026-12-01）：离线模式下首次启动直接进终端，引导流程到 M3 重做；AI 入口在 M2 一律隐藏，M3 再按 OpenCode 的需要打开；出口验证采用单元测试加 `lsof` 监视脚本，发布前人工用 tcpdump 或 Little Snitch 复核，不做拦截代理式的集成测试；关闭 SSH 远端辅助程序（`SshRemoteServer`），因为它从 Warp 服务器下载。

已决定：产品名 Sublight；不注册域名、不建站，Bundle ID 前缀固定为 `io.github.yanandfish`，文档与反馈链接指向 GitHub 仓库；`TERM_PROGRAM` 改为 `Sublight`；fork 放在个人账号下；不做 Linux 目标；只在本仓库分发，不上 Homebrew 等渠道（均为 2026-12-01）。（计划 3.1 第 3 项"注册域名和 GitHub 组织"据此调整。）

## 上游同步记录

每次运行 `./script/sublight/sync_upstream` 并合入 `main` 后追加一行。

| 日期 | 上游提交 | 冲突与处理 | 备注 |
|---|---|---|---|
| 2026-12-01 | `686a64a2` | — | 初始基线 |
