# 落地进度

计划原文见 [landing-plan.md](landing-plan.md)。本文件记录实际进度、未验证项和待办，每完成一步或发现新问题就更新这里。

- 最后更新：2026-12-01
- 上游基线：`686a64a2`（2026-12-01）。每次同步上游后更新这一行，并在下方"上游同步记录"追加一条。

## 里程碑总览

| 里程碑 | 状态 | 说明 |
|---|---|---|
| M0 仓库与构建基线 | 本地完成，CI 部分验证 | 见下文"M0" |
| M1 改名与品牌剥离 | 代码完成，CI 部分验证；人工事项未办 | 见下文"M1" |
| M2 切断闭源后端 | 未开始 | |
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
| CI：macOS 构建、clippy、单元测试 | **未验证** | 三次运行都因 GitHub 没有空闲的 macOS arm64 runner 被取消（"not acquired… capacity constraints"），代码从未在 CI 上编译过 |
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
| `crates/warp_cli` 由 `///` 生成的 `--help` 文本仍含 Warp/Oz（约 100 行，多为云端子命令） | M2 |
| 引导页截图（`async/png/onboarding/...`）展示上游界面 | M2/M3 重做引导时 |
| 白名单中标注 `M2:` 的服务端地址、账号/条款/隐私文案 | M2 |
| Windows 管道和互斥量名仍与上游 Warp 相同，同时运行时单实例检测可能交给错误的应用（Linux D-Bus 名同理，但不做 Linux 目标，不处理） | 若决定支持 Windows |
| Windows 安装器（`script/windows/*.iss`、`installer-images/`） | 若决定支持 Windows（计划 8.2） |
| 第三方 MCP 请求的 User-Agent 仍是 Warp | M2 |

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
- `pane_group::tests::local_child_restoration::restored_local_child_closed_surface_retains_failure_diagnostic_without_reattachment`：偶发

已知上游问题：单独构建某些包（如 `cargo test -p warp_tui`）时 `warpui` 因特性组合缺少 `get_cursor_shape` 而编译失败；按工作区构建（`--workspace`）正常。

## 待决事项

| 事项 | 来源 |
|---|---|
| 是否支持 Windows（macOS 为首发平台，Linux 已决定不做） | 计划 8.2 |
| 是否保留 `crates/warp_tui` | 计划 8.4 |
| 发布主体（个人或组织），影响签名证书与版权行 | 计划 8.5；版权行暂用 "Sublight contributors" |
| macOS CI 换用其他 runner 标签（如 `macos-15`）或改为手动触发 | 本文件 M0 |

已决定：产品名 Sublight；不注册域名、不建站，Bundle ID 前缀固定为 `io.github.yanandfish`，文档与反馈链接指向 GitHub 仓库；`TERM_PROGRAM` 改为 `Sublight`；fork 放在个人账号下；不做 Linux 目标；只在本仓库分发，不上 Homebrew 等渠道（均为 2026-12-01）。（计划 3.1 第 3 项"注册域名和 GitHub 组织"据此调整。）

## 上游同步记录

每次运行 `./script/sublight/sync_upstream` 并合入 `main` 后追加一行。

| 日期 | 上游提交 | 冲突与处理 | 备注 |
|---|---|---|---|
| 2026-12-01 | `686a64a2` | — | 初始基线 |
