# 落地进度

计划原文见 [landing-plan.md](landing-plan.md)。本文件记录实际进度、未验证项和待办，每完成一步或发现新问题就更新这里。

- 最后更新：2026-12-07
- 上游基线：`686a64a2`（2026-12-01）。每次同步上游后更新这一行，并在下方"上游同步记录"追加一条。

## 里程碑总览

| 里程碑 | 状态 | 说明 |
|---|---|---|
| M0 仓库与构建基线 | 本地完成，CI 部分验证 | 见下文"M0" |
| M1 改名与品牌剥离 | 代码完成，CI 部分验证；人工事项未办 | 见下文"M1" |
| M2 切断闭源后端 | 代码已合入，部分验证 | 见下文"M2"（PR #1 及形式化验证修复 PR #6–#9 已合入） |
| M3 OpenCode 接入 Agent 面板 | 代码已合入，部分验证 | 见下文"M3"（PR #10 及后续修复 PR #13、#14 已合入） |
| M4 Sublight 自为 harness | 第 1 步（纯文本的对话闭环）代码完成，用假端点和一个真实云端端点在 debug 版里实机验收过（真实端点上没测错误卡片）；评审后的修复部分实机过（2026-12-07 对 `020263d4`），之后的 PR #26 评审修复与离线默认脱敏只有单元测试，没有再实机。PR #24 已合入（2026-12-07）；第 2 步已开工，第 3 步未开始 | 见下文"M4"；设计在 [native-harness.md](native-harness.md) |
| M5 发布 | 未开始 | 含原 M4 的本地模型文档与冒烟 |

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
| 离线时退出不再把遥测队列写进本机的 `rudder_telemetry_events.json` | 部分验证 | `settings/privacy.rs` 的 `should_disable_telemetry` 离线时一律返回 true，组织强制开启和 `AgentModeAnalytics` 都不能再打开；单元测试 `test_persist_events_writes_nothing_offline`（修复前失败）。写这个文件的只有 `flush_and_persist_events_at_path`。实机退出后文件不再出现，**未验证**。修复前留下的旧文件：release 包下次启动时读出（不外发）后删除，debug 版不删 |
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

## M3 OpenCode 接入 Agent 面板

做法：图形界面进程直接把用户本机的 `opencode acp` 起成子进程（管道 stdio），复用上游 `acp/` 下的协议层和回合状态机，不走上游的 CLI 驱动路径，不碰服务端接口。新逻辑都在分叉自己的文件里：

- `app/src/ai/agent_sdk/driver/harness/acp/local.rs`：启动、握手、新开或续接会话、取消、退出时收尾。同目录的 `local_tool_calls.rs` 把 OpenCode 的工具调用整理成上游渲染认识的形状，`local_link.rs` 管"对话对应哪个代理会话"，`local_options.rs` 管代理通告的设置（模型等），`local_mcp.rs` 管交给代理的 MCP 服务器。
- `app/src/ai/blocklist/controller/local_agent.rs`：控制器接缝。离线时 Agent 面板的提示在这里分流给本地代理，`send_request_input` 开头另有硬拦截，离线时绝不构造发往服务端的请求。
- `app/src/ai/blocklist/external_permission.rs`、`block/external_permission_prompt.rs`：对话内的权限确认框。
- `app/src/terminal/profile_model_selector/local_agent.rs`：模型芯片。
- 上游文件里只留钩子：58 个上游 `.rs` 文件合计 +331/−82 行，每处几行（`git diff --diff-filter=M --numstat origin/main..HEAD`，不计测试、脚本、文档、图形资源和 `offline_ui.rs` 这类分叉自己的文件；2026-12-03 评审修复后重新统计）。
- OpenCode 的线上行为都是实测后才写代码的，记录在 [opencode-acp.md](opencode-acp.md)，用 `script/sublight/acp_probe` 可以重录。放开 `is_any_ai_enabled` 之后哪些入口会露出来，由 `script/sublight/audit_ai_gates` 列出，判定结果在 [ai-gate-audit.md](ai-gate-audit.md)。

与 landing-plan 第 M3 节的偏差（不注册 `manifest.rs` 适配器、不在终端会话里启动、不抽窄接口、不预检登录状态、AI 门槛只看总开关、确认框不经本地执行器）及理由见"已决定"。

实机验证都是 debug 版对真实 OpenCode 2.4.2，离线、未登录，在一个临时项目目录里做的（2026-12-02）。

| 验收项 / 任务 | 状态 | 依据 |
|---|---|---|
| 未登录下由 OpenCode 完成"读文件、改文件、跑命令"的完整回合 | 本机通过 | 实机：思考、读、改、跑、总结一轮走完，磁盘上的文件确实被改 |
| 差异与命令块以原生样式展示 | 本机通过，有限制 | 实机：命令块运行中显示真实命令；改文件是只读差异块，没有接受/编辑按钮；新建文件显示为全新增。覆盖写入（`write` 已有文件）也显示成全新增，见已知限制 |
| 可取消 | 本机通过（Stop 按钮）；ctrl-c **未实机** | 实机：Stop 终止了 `sleep 40`，命令块标为已中断，代理进程保留，之后可继续追问。ctrl-c 走同一条取消路径，只有单元测试（后台操作工具发不出这个键） |
| 可追问 | 本机通过 | 实机：回合结束后追问复用同一会话；回合进行中追问被并入当前回合，并显示为独立的一块 |
| 重启后本地历史可见 | 本机通过，有限制 | 实机：重启后对话都在列表里，内容恢复，追问能续接上下文。退出时正在进行的那一轮不在恢复出的历史里，见已知限制 |
| 全程无 `warp.dev` 请求 | 本机通过（脚本能看到的范围内） | `check_egress --home $HOME --duration 200` 期间跑了一轮真实回合：应用及非代理子进程没有非回环连接，日志里没有请求打到 `127.0.0.1:9`。脚本的局限同 M2。代理子树（OpenCode 连模型服务商）按设计不检查 |
| 权限确认框（对话内） | 本机通过；两条路径**未实机** | 实机：允许一次、始终允许、拒绝（按键和点击）、改文件的卡片（相对路径、`+1 −1`）、等待确认时再追问、标签页的"需要关注"指示；确认过程中本机不执行该命令。等待时按 ctrl-c、等待时点 Stop 只有单元测试 |
| 拒绝或中途放弃的回合干净收尾 | 本机通过；三条路径**未实机** | 实机：拒绝后先发 `session/cancel` 再应答，OpenCode 把会话记为 `interrupted` 且空闲，文件未改，代理进程仍在；回合中退出应用，约 1 秒内进程全部结束，会话同样空闲。回合中关面板、切换对话、删除对话走同一段逻辑，只有单元测试 |
| 续接：新进程接着用对话原来的会话 | 本机通过；一种情况**未实机** | 实机：重启后追问有上下文；会话没变时不提示（`Resumed(Unchanged)`）；应用关闭期间会话在别处多了一轮时提示，且代理知道那一轮；连接记录指向不存在的会话时新开并提示（`Fresh(Gone)`）；回合中退出后重启不再误报"在别处被更新"（`Resumed(Unknown)`）。换了目录的续接（`OtherDirectory`）按设计新开，没有实机走过 |
| 模型芯片 | 本机通过；部分情况**未实机** | 实机：芯片列出 OpenCode 通告的模型，当前项打勾；默认模型当时不可用（服务商报错），换模型后同一会话下一轮成功；回合进行中换模型，下一步就用了新模型（OpenCode 的会话导出逐条核对过）；新对话显示 "default"，不带上别的对话的选择；重启续接后芯片显示会话里保存的模型。"所选模型已不再提供"和"代理拒绝修改"两种提示只有对假代理的测试 |
| MCP 透传 | 本机通过（stdio）；http **未实机** | 实机：`~/.sublight/.mcp.json` 里配的 stdio 服务器由应用启动，并在续接会话时交给 OpenCode；OpenCode 另起了一份并调用了它的工具，结果正确；配置里的环境变量值没有出现在应用日志里。带请求头的 http 服务器、移除配置后不再传递，只有单元测试。URL 服务器按应用连接时协商出的传输交出（#12）：旧版 SSE 服务器以 `type: "sse"` 只交给宣布 `sse: true` 的代理，OpenCode 2.4.2 宣布 `sse: false`，所以它拿不到这类服务器（此前被误标成 http 交出）。只有单元测试，**未用真实的旧版 SSE 服务器实机** |
| 错误卡片 | 部分验证 | 实机只见过"回合失败"这一张（模型不可用）。未安装、需要登录、启动失败、握手失败、远程会话这五张只有对假代理和桩的测试。回合失败卡片的标题在实机后由 "The local agent stopped" 改成了 "The local agent did not finish this turn"（代理其实还在），改后的文案未再实机看过 |
| 入口与失效界面 | 本机通过；评审后新隐藏的几处**未实机** | 实机：Agent 入口、AI 菜单、左侧对话列表（不再要求登录）可用；额度警告、点赞点踩、用量、Resume 提示、▷▷ 按钮、`/plan`、`/compact-and` 等已隐藏；状态行是 "Working…"，图标是分叉自己的标记。2026-12-03 评审后又隐藏了分叉对话的各个入口、`/add-mcp`、`/open-project-rules`、对话详情里的 "Credits used"、模型芯片里的执行配置一栏，这几处只有单元测试 |

校验结果（2026-12-02，本机 macOS arm64，分支 `m3-local-agent`）：

- `check_branding`、`format --check`、`check_no_inline_test_modules`、`audit_ai_gates --check`、`cargo clippy -p warp --all-targets --tests -- -D warnings`、`cargo build --bin sublight`：通过。
- 全量单元测试 14,165 个：14 个失败。13 个在"测试基线"清单内：`declarations_writer_*` ×5、`standby_command_bootstrap_subprocess`、`remote_*` ×4、`pane_group::tests::local_child_restoration::*` ×3。第 14 个是 `terminal::view::tests::drag_drop_image_in_cli_agent_long_running_command_pastes_via_clipboard`，它用系统剪贴板，全量运行时失败，单独重跑通过，已补进基线清单。
- `local_child_restoration` 这次单独运行也不稳定：两次分别失败 4 个和 2 个，子集不同，都是 `assert_eventually!` 等待超时。本分支没有改 `app/src/pane_group`，判断为已知的时序问题（当时机器上还有另一个 `cargo check` 在跑）；**没有在 `origin/main` 上重跑对照**。
- M3 新增的测试（`harness::acp::local*`、`blocklist::controller::local_agent`、`external_permission*`、`offline_ui`、`settings::ai`）全部通过。
- `check_egress --home $HOME --duration 200`（期间一轮真实回合）：通过。子进程清单里有上游代码审查功能调用的 `gh`，见待决事项。
- CI 未跑（分支尚未推送时的本机结果）。

评审后的修复（2026-12-03）。PR #10 的评审（代码审查加四个 TLA+ 模型）提出 14 条发现和若干小项，逐条对照源码确认后处理如下：

- 已修，有先失败后通过的测试（对假代理）：放开会话时回合没等到代理应答就被结束进程（1）；先 Stop 再拒绝晚到的权限请求时永久挂起（2）；对话转到另一个面板后旧面板仍绑定（3）；关面板、清屏时回合不结为取消（4）；被放开的会话留下的追问行被带进下一个会话、"Send now" 和回合结束时的自动发送把追问发两遍（5，其中自动发送这一条是修复时发现的）；取消后晚到的权限请求留下卡片（6）；连接记录的"回合未结"标记被乱序事件清掉，导致误报"在别处被更新"（7）；被替换会话的设置事件改了芯片（8）；`warp.dev.` 这类带末尾点的主机名绕过 MCP 过滤（9）；离线下可达但无效的入口（10）；权限卡片每次渲染都重算差异（11）；`check_egress` 按程序名放过非代理进程（12）；测试与规范类小项（13、14）。
- 没有改：回合中模型选择被拒绝时的界面提示（见已知限制）；评审里"`report_link_after_turns` 的任务句柄未保存会被取消"这一条不成立（丢弃句柄只是分离任务）。#11、#12 两个单独的 issue 不在这次范围内。
- 实机（修复后的 debug 版对真实 OpenCode）：只走了一条。续接一个旧对话，让代理跑 `sleep 40`，权限卡片上点"允许一次"，命令运行中从菜单退出应用：约 2 秒内应用和 `opencode acp` 进程都结束，日志里没有"1 秒内没等到取消应答"和"退出时还有代理没停"两条告警。
- **未实机**：其余修复的路径只有对假代理的单元测试，包括回合中关面板、清屏、在另一个面板打开对话、被持有的追问行、先 Stop 再拒绝晚到的权限请求。实机时想关掉正在跑回合的标签页，后台操作工具点不中标签栏，没有做成。
- 校验（本机 macOS arm64）：`check_branding`、`format --check`、`check_no_inline_test_modules`、`audit_ai_gates --check`、`cargo clippy -p warp --all-targets --tests -- -D warnings`、`cargo build --bin sublight` 通过。全量单元测试 14,195 个：9 个失败，都在"测试基线"清单内（`declarations_writer_*` ×5、`remote_move_*` ×2、`local_child_restoration::restored_local_child_subtree_startup_gate`、`standby_command_bootstrap_subprocess`）。

已知限制：

- 退出应用时正在进行的那一轮，重启后不在历史里（OpenCode 的会话里有它，记为被中断）。
- 应用崩溃或被强制结束时来不及取消，那一轮没有收尾；OpenCode 的后台服务下次启动时可能接着把它跑完（见 opencode-acp.md"未收尾的回合"）。正常退出、拒绝、Stop、关面板都会先取消。
- 拒绝一次权限请求会结束整个回合（OpenCode 的行为）。回合进行中追加的追问如果碰上这一轮被拒绝，会丢失。
- 代理不支持回合中并入追问时，追问由代理一侧持有，在队列里显示为一行：这一行的 "Send now" 是禁用的，删除按钮点了没有效果，撤不回来。面板放开会话时（切换或删除对话、关面板、清屏、对话被另一个面板打开），被持有的追问随会话一起丢弃。
- 一个模型选择如果在代理应答之前面板就换了对话，会在该对话的下一个会话里重发一次；这期间用户在应用外改过的模型会被它盖掉。
- 回合进行中的模型选择被代理拒绝时，只写日志，界面没有提示（要在上游的选择器里加约 25–30 行，没有做）。
- 等待权限确认时按 cmd-K 清屏，对话仍绑定着并继续等待，到下一条提示才被取消。
- 追问的回合刚开始、还没标记为进行中的那一瞬间放开会话，`session/prompt` 仍可能发给正在结束的代理（窗口很小，没有复现过）。回合正常结束时还挂着的权限请求，之后被拒绝时仍不会应答（上游回合间的取消分支没有改）。
- 等待权限确认时，Stop 按钮和状态行不显示，出口是卡片上的选项或 ctrl-c。
- 续接时的提示（"Note from Sublight: …"）现在是一条普通的代理消息，不是弱化样式。上游 PR warpdotdev/warp#17041（"Render ACP harness notices as inline warning rows"，2026-12-02 提出）合入并同步后可以改用它。
- 透传的 MCP 服务器，其工具在 OpenCode 里**不经用户确认**就会运行（OpenCode 不为 MCP 调用发权限请求）。stdio 服务器会有两份进程：应用一份，OpenCode 一份。MCP 调用在界面上是一张通用的 "tool: execute" 卡片，内容是 OpenCode 生成的调用代码。
- 只透传 MCP 配置文件里的服务器。MCP 设置页安装的服务器是 Drive 对象，离线下建不出来。应用通过 OAuth 登录的服务器、`warp.dev` 上的服务器（主机名按 DNS 的比法：不分大小写、忽略末尾的点）和 URL 里读不出主机名的服务器不透传。服务器配置里的环境变量和请求头会原样交给代理进程（只写进它的 stdin，不进日志）。
- 模型芯片在本次启动后第一个会话打开之前不显示（清单只有代理知道）。菜单是一个一百多项的平铺列表，没有搜索和分组。推理强度和模式两个设置已建模，没有界面。`/model` 仍隐藏。
- 权限卡片里的改动是摘要（文件名和增删行数），完整差异在工具调用完成后显示。覆盖写入已有文件显示成全新增。
- 首条提示回显时带着 `/agent ` 前缀（上游的显示规则，代理收到的是纯文本）。
- 代理进程拿到的是应用的环境变量加交互式 shell 的 PATH；只在 `.zshrc` 里导出的服务商密钥到不了它。用 `opencode auth login` 登录的不受影响。
- 会话的工作目录在创建时固定；SSH 等远程面板不支持，给出提示；块引用和本地图片不随提示发送。
- 工具调用的整理只覆盖 bash、read、edit、write 四种形状。
- npm 安装的 OpenCode 在 `check_egress` 里显示为 `node`，需要用 `--agent-program node` 才会被当作代理子树。
- wasm 目标很可能编译不过（没有构建过）；本分叉只做 macOS。
- 重新构建的 debug 包用 `open` 启动时，如果"访问可移除宗卷"的授权弹不出来（例如锁屏），应用会卡在启动阶段。

新增脚本：`script/sublight/acp_probe`（对真实代理录制 ACP 往来）、`script/sublight/audit_ai_gates`（列出 `is_any_ai_enabled` 的调用点并核对判定表，CI 的检查任务里运行 `--check`）。`check_egress` 新增 `--home`、`--agent-program`，并忽略启动时那行配置输出；只有应用直接启动、且带 `acp` 子命令的代理程序才算代理子树的根，日志只检查本次运行新写入的部分。

## M4 Sublight 自为 harness

设计、依据、已定的做法、待定事项、验证清单和各步验收都在 [native-harness.md](native-harness.md)，这里只记进度。**第 1 步的代码在分支 `m4-step1-chat-loop` 上，单元测试通过，2026-12-06 用假端点（`script/sublight/mock_chat_endpoint`）和一个真实云端端点在 debug 版里实机验收过。** 真实端点上跑的是正常路径，错误卡片只在假端点上测过。2026-12-07 用 `020263d4` 的 debug 版对假端点和本机 OpenCode 部分实机复测了评审后的修复（见下面"第 1 步"）；之后的 PR #26 评审修复和离线默认脱敏只有单元测试，没有再实机。

| 步骤 | 状态 |
|---|---|
| 读码：接缝、事件契约、工具与执行器、长命令、权限、密钥与端点、引擎开关、压缩 | 已做，结果在 native-harness.md 第 3 节。其中四块是子代理读的，回源码抽查了 17 条要紧的结论（查出并改正一条），没抽查到的不保证没有错 |
| 参考材料 | OpenCode v2.4.5 组请求、读流式响应、错误分类与重试的做法已读，第 1 步照做法自己实现。上游服务端发给模型的内容抓了一轮包（native-harness.md 第 4 节），只覆盖问答、只读命令、压缩、计划、编排；第二轮做不做待定 |
| 0 技术验证 | V1–V5 已用单元测试验过，其中 V2（子任务顺序）只验了数据模型这一半；V3（端点门槛）2026-12-06 用假端点实机验过。V6 用探针对一个云端端点测过（native-harness.md 7.3 节），本机端点没测 |
| 1 最小对话闭环 | 代码完成，部分验证（假端点和真实端点实机通过；评审后的修复部分实机通过；余下未验证的见下面"第 1 步"） |
| 2 工具与权限 | 已开工（2026-12-07，分支 `m4-step2-tools`），U19 已测已定；准入验证 V12、V13 已做，V12 有一处与假设不同，用户已定接受（U21），见下面"第 2 步" |
| 3 要交互的长命令 | 未开始。动工前要过 V9 |
| 之后各自单列，不算 M4（其余两种协议、压缩、MCP、SSH 面板、按对话选引擎） | 未开始 |

### 第 1 步：最小对话闭环（2026-12-05 至 12-06，分支 `m4-step1-chat-loop`）

做法（细节在 native-harness.md 5.9 节）：

- 新 crate `crates/sublight_harness`：输入是协议请求和选中的端点，输出是协议事件流。只做 OpenAI Chat Completions，只做纯文本。系统提示以抓包为范本自己写，在 `src/prompt/system.md`，约 9500 字符（按 4 字符一个 token 估，约 2400 个，没有用分词器量过）。
- 应用侧胶水在 `app/src/ai/native_harness/`。接缝在 `app/src/ai/agent/api/impl.rs` 一处：离线时请求在调服务端之前被转给 harness。
- 引擎设置 `agents.engine`，默认直连模型。对话钉在答过它的引擎上（native-harness.md 5.3 节）。
- 新设置页"Models"：引擎选择和端点列表。命令面板有两条切换引擎的条目。
- 端点：本机类主机允许 http 和空密钥；读设置文件逐条解析。
- 离线时服务端的模型不算可用，默认模型落到第一个自定义模型。
- 实机验收查出四处问题，当天改了：发往本机类端点的请求不走代理；重试只在第一次尝试起 60 秒内；上下文超限用自己的卡片；发给模型的消息角色交替。
- 上游文件的改动都是调用点：`controller.rs` +8/−4，`agent/api/impl.rs` 一处分支，`settings/ai.rs`、`settings_view/mod.rs`、`settings_page.rs`、`custom_inference_modal.rs`、`llms.rs`、`api_keys.rs` 和三处界面门槛各几行。

| 验收项 | 状态 | 依据 |
|---|---|---|
| 配一个端点，在 Agent 面板完成多轮流式对话 | 假端点、真实端点实机通过 | 多轮流式对话、思考内容（折叠显示）、Markdown（带起始行的代码块、表格）。`/agent` 前缀不进模型输入 |
| 不填密钥的本机端点能添加、能选、能对话 | 实机通过 | 设置页添加、编辑、移除；模型芯片不重启就出现；假端点收到的请求没有 `Authorization`。系统代理开着、没有代理环境变量时请求直连假端点（修复后复测） |
| 后一个请求的输入延续前一个，重启恢复后重拼的也一样 | 单元测试通过；实机抽看 | `crates/sublight_harness` 的 `transcript` 测试和应用侧的 `harness_answers_persist_restore_and_extend_the_same_model_input`。假端点落盘的请求里角色交替，重启后续聊的请求接着重启前的 |
| 附一条命令块提问，模型能看到 | 两个入口实机通过；右键入口**未实机** | 命令块上的回形针按钮和 `@` 菜单的 Blocks：请求里有命令、退出码和输出。右键菜单没点（后台操作工具点不了右键） |
| 端点没启动、地址写错、密钥错、模型名错时给出卡片 | 假端点实机通过；域名找不到**未实机** | 没配端点、连接被拒、地址写错（404）、401（填了密钥与没填密钥两种说法）、400 并引用原因、402、模型不存在、429 重试后成功、500 重试到第 4 次后出卡片、流里内嵌错误、中途断开、上下文超限。卡片上的 Retry 和打开设置的按钮可用 |
| Stop 断开连接 | 实机通过 | 假端点记录到客户端提前断开；之后能追问。回合进行中发新提问会打断当前回合 |
| 重启后历史在、能续聊 | 实机通过，有一处差异 | 提问和回答都在，续聊正常。错误卡片不随重启恢复：提问还在，卡片没了 |
| 引擎切到外部代理后 M3 的回合照常 | 实机只跑了一轮问答 | 已钉住直连的对话不动；新对话由 OpenCode 作答；切回后那个对话仍归外部代理。`/compact` 在外部代理下显示、直连下隐藏。M3 的完整验收场景没有重跑（U13 未定） |
| 日志和卡片里没有密钥 | 实机通过（用一个编出来的密钥） | 假端点收到带 `Authorization` 的请求；这个值在 harness 的日志行、设置文件、应用数据目录里搜不到，卡片不引用 401 的原话。但 debug 版会把键入的字符记进日志，见下面"已知的副作用" |
| 出口：harness 的请求之外没有新出口 | 本机通过（debug 版） | `check_egress --duration 150` 用真实 HOME 监视 debug 包，期间跑了三个 harness 回合（正常回答、Stop、500 重试到出卡片）：没有回环之外的连接，没有连到系统代理端口的连接，日志里没有打到 `127.0.0.1:9` 的请求。`lsof` 轮询抓不到极短连接；发布版没跑 |
| 真实云端端点 | 正常路径实机通过；错误卡片**未实机** | 用户在设置页自己填的密钥，一个云端端点、一个带思考输出的模型。多轮对话记得前文；思考内容边出边显示，结束后折叠；Markdown 表格和代码块正常；Stop 后回答停在半句，下一问里模型能引出那半句；对话里跑的命令的输出随下一条提问到了模型；重启后历史在，续聊时模型记得第一轮的内容。`check_egress --duration 170 --allow-peer <端点地址>:443` 监视期间跑了一轮续聊和一次 Stop：除端点外没有回环之外的连接。没测的：真实端点上的错误卡片（要改用户的端点或密钥）、`@` 菜单和回形针选命令块 |

实机验收的环境：2026-12-06，本机 macOS arm64，debug 包（`target/debug/bundle/osx/Sublight.app`），假端点听 `127.0.0.1`，系统设置里配着一个本机 HTTP 代理。界面由后台操作工具驱动，逐项看截图和假端点落盘的请求。假端点用的端点条目验收后从设置里删掉了，对话留在历史里。真实端点那一轮：这台机器的 DNS 由代理软件接管，端点的域名解析成代理分配的地址，`--allow-peer` 给的是那个地址；脚本因此只能说明应用没有连端点以外的地址，看不到代理之后的去向。

校验结果（2026-12-06，本机 macOS arm64，分支末端）：

- `cargo nextest run -p warp -p ai -p sublight_harness --no-fail-fast`：9185 个，7 个失败。6 个在测试基线里（`declarations_writer_*` ×5、`standby_command_bootstrap_subprocess`）。第 7 个是 `native_harness_tests::message_ids_are_not_checked_and_request_ids_group_restored_exchanges`：等落盘的那个辅助函数在全量并行的负载下读早了一步，单独跑 6 次都过；这个测试和辅助函数在 `main` 上就有，本分支没有改它，已记进测试基线。
- `sublight_harness` 自己 71 个，全部通过。
- `cargo clippy -p warp -p sublight_harness --all-targets --tests -- -D warnings` 通过；`cargo build --bin sublight` 通过；`check_branding`、`check_no_inline_test_modules`、`audit_ai_gates --check`、`./script/format --check` 通过。CI 没跑。

评审后的修复（2026-12-06）。PR #24 的评审（代码审查加三个 TLA+ 模型）提出 3 条阻塞、15 条重要发现和若干小项，另核对了实机记下的 5 项现象。逐条对照源码确认后处理如下：

- 已修，有先失败后通过的测试：
  - 引擎切换与 Retry：切到外部代理后，"没有端点"卡片上的 Retry 没有反应（1），现在由外部代理重发对话里还没有回答的那条提问，没有这样的提问时以一张 "Nothing to retry" 卡片结束；在旧卡片上点 Retry 或连点两下，debug 版触发断言（2），现在只有最新一轮、且不在进行中的卡片显示 Retry；harness 的流还在跑时切到外部代理，根任务被删或已作答的引擎被翻转（3），现在外部代理接手前先结束这个对话和面板当前对话的 harness 回合；对话在另一个面板打开后，旧面板的流还在跑、Stop 停不了它（16）。
  - harness 的回合：拒绝时丢掉了更具体的那张卡片，没有提问的历史上的 Resume 只带着系统提示去调模型，`run()` 在检查输入之前就钉住对话（4）；空的 `finish_reason` 算成正常结束，只有 `[DONE]` 的流算成空回答（5.1、5.2）；流里未结束的一行没有上限、每来一块都从头扫（6.1），错误响应的正文没有总时限（6.2）；流里内嵌的认证错误被引用到卡片上并重试，100–399 的数字错误码被当成 HTTP 状态（7）；重试窗口没把要等的间隔算进去，计时用的是会回拨的墙钟（8）；附带的文字能冒充 harness 的 `<system-reminder>` 等标签，同一个命令块既自动附带又被 `@` 引用时发两遍（10）。小项：非法的 `retry-after-ms` 挡住了 `retry-after`，空的 `usage` 盖掉真实用量，流首的 BOM 让第一行丢失，系统提示里提到工具结果的两处。
  - 端点：`localhost.` 被当成公网主机（9.2）；地址里的用户名、密码、查询串和片段被接受，写进设置文件和日志（9.3）；从旧钥匙串条目读出的端点不经地址校验就算可用（9.1 的校验部分）；两条读设置的路径对重复的 `config_key` 留下的条目不同，`remove()` 没删掉东西也把被忽略的条数清零（11.3）。
  - 脚本与 CI：`check_egress` 匹配不上 IPv4 映射写法的 `--allow-peer`，回环地址的 `--allow-peer` 会放过经本机代理的连接（17.1），对 Fake-IP 和 TUN 代理没有任何提示（实机第 4 项）；`chat_probe` 的记录里留着地址里的凭据，脱敏漏掉 JSON 转义（17.2）；CI 加跑两个脚本的自测、对分叉的 shell 脚本跑 shellcheck，clippy 加上 `ai` 和 `warp_core`（17.3）。
  - 注释、风格和测试规范类（18 及小项）按评审改了。
  - 设置与端点：离线时旧钥匙串里的端点一直等云同步，从不迁进设置文件；经代理的客户端可能把密钥用明文 http 发出（9.1 的其余部分）。应用自己写设置时，从文件里去掉的被忽略条目留下了密钥，删密钥失败被吞掉（9.4）：现在添加、保存、移除走同一个写入，写入去掉的条目连同密钥一起删。设置页按位置找端点，编辑框开着时设置文件被外部改动，会改到或删掉另一个端点（11.1）：改按端点 id，端点不在了就报错。设置文件有错误时添加端点，写入被静默丢掉，重启后端点没了、密钥留着（11.2）：这时不写，设置页的添加、编辑、移除置灰并说明原因。密钥里有不可见或非 ASCII 字符时，卡片说"检查网络"（11.4）：编辑框标出这一栏、不让保存，已存的这种密钥在发请求之前给一张说密钥的卡片，对话不钉住。离线时自定义模型路由仍能选、却用不了（15.2）：加进离线禁用的功能。小项：远程端点没填密钥时显示 "No API key"，"API key (optional)" 只在允许留空的地方出现。
  - 界面门槛：面板离开 Agent 视图后，门槛仍按原来那个对话的引擎判断，而它的下一条提问会开新对话、跟随设置（12）：现在只有面板的 Agent 视图正显示的对话才算。`@` 菜单的悬停状态只在创建时按类别数分配，切引擎后多出的 Blocks 一行每次渲染新建一个 `MouseStateHandle`，悬停和点击失灵（13）：每个类别一个，按类别取。模型下拉菜单开着时从命令面板切引擎，菜单留着并列出端点的模型（14 的一部分）：引擎不再列外部代理的模型时关掉菜单。小项：离线时打开 AI 设置的快捷键条目被藏了，它实际打开 Models 页，现在放开；测试里的期望值改成字面量（18）。
- 没有改：
  - 命令面板或快捷键在外部代理的对话上发 Summarize（15.1），见下面"已知的副作用和没做的"。这个 PR 之前离线时那里的请求一律被拒，PR 缩小了范围，问题不是它引入的。
  - 401、403 的错误正文仍然读（6.2 的另一半）：有 64 KiB 和 10 秒的上限，不进日志，分类时直接丢掉。
  - 评审里不成立的小项：空的 `Secret` 不会出现（空密钥不构造 `Secret`）；系统提示的代码块里没有标题；没有路径会发出空选区；测试里一处闭包的参数类型标注是必需的；`add()` 返回 `len() - 1` 没有错（新条目在末尾，调用方只拿它判断成功）；编码和命令行两处模型取值不经可用性检查，但 harness 不读它们（15.2 的另一半）。
  - 14 的另两条不成立：模型芯片只在 Agent 视图底栏显示，进入视图的每条路径都发出 `SetActiveConversation`，所以清空或删除历史后过时的芯片不会出现在屏幕上；直连引擎下芯片打开的是行内选择器，不是那个停在 `Scrollable` 的下拉菜单。
  - 9.4（复用 id 的端点拿到孤立的密钥）：修复时一度在每次读设置时删掉没有条目的密钥，后来撤掉了，因为手工注释掉一个条目会让它的密钥永久丢失。改法见"已决定"。
- 实机现象的核对：第 1、2、3 项（命令输出自动发给模型、Stop 后连接留着、退出时写遥测文件）没有改代码，记进待决事项。第 1 项之后按用户的选择改为离线时默认开密钥脱敏（2026-12-07，分支 `m4-offline-secret-redaction`，见已决定）；第 4 项见上面的脚本修复；第 5 项（密钥的安全边界）对应 7、9.3、9.4。
- 复核后补的两处（分支 `m4-step1-review-residuals`，各有先失败后通过的测试）：流里只有一句话、不带错误码的认证错误原先被引用到卡片上并重试，现在按信息里的短语认作认证错误（含 404、413、422 及其与上下文超限、模型不存在重叠时的认证错误和过期密钥短语），卡片引用的原因含密钥两端的片段时也不引用；首轮连不上端点的对话原先已经钉在直连引擎上，现在端点产出输出、或最后一次尝试收到端点应答并结束时才钉住，瞬时失败被后续连不上或出字前 Stop 取代时不钉住（做法见 native-harness.md 3.1 和 5.3）；回合中途钉住时，打开着的外部代理模型菜单会关闭并刷新模型芯片。
- 实机（2026-12-07，`020263d4` 的 debug 版对假端点，外部代理是本机已登录的 OpenCode）：
  - 首轮连不上端点（卡片 "Could not reach the model endpoint"）→ 命令面板切到外部代理 → 点 Retry：外部代理重发那条提问并作答，模型芯片换成外部代理的；旧卡片上的 Retry 消失，只剩 Open settings。
  - 一直 500 的端点：四次请求间隔 2、4、8 秒后出卡片；在 Retry 上连点两下只多出一轮（假端点一共收到 8 次请求），进行中按钮消失，没有崩溃；再发一条提问后两张旧卡片都不显示 Retry。
  - 命令面板的引擎条目只列另一个引擎，切换后立刻换成反方向的那条。
  - `@` 菜单：外部代理下没有条目；切到直连后同一个输入框里出现 Files and folders 和 Blocks，键盘选 Blocks 能列出命令块。鼠标点这两行的结果在后台点击下不可信（点 Blocks 没反应，点 Files and folders 菜单关闭），鼠标悬停和点击仍算**未实机**，只有单元测试。
  - 设置文件有语法错误时：Models 页不列端点，Add endpoint 置灰、点了没有弹窗，页面写明原因；改回后几秒内恢复，三个端点都在。
  - 直连的流进行中切到外部代理，再在 Agent 视图里用 `/agent <提问>` 开新对话：新对话由外部代理作答，原来那条流在后台继续（到端点的连接一直开着，直到退出应用）。读码确认上游在直连路径上也是这样：这条路径先建好并激活新对话再发提问，取消的对象是新对话自己。修复覆盖的入口（`send_user_query_in_new_conversation`）没能用手走到，只有测试。日志里没有 `UnexpectedUpgrade`、`TaskNotFound`、panic 或断言。
- **未实机**：在另一个面板打开对话、设置页按 id 编辑和移除、离开 Agent 视图后的门槛、端点应答之后切引擎对话仍归直连、流里的认证错误卡片（假端点没有这个剧本），以及 PR #26 评审后的补修（404/413/422 认证错误优先级、瞬时应答后重试连不上或出字前 Stop 不钉住、回合中途钉住关闭外部代理模型下拉框），都只有单元测试。`check_egress` 的新判定没有对真实应用跑过，Fake-IP 警告只在这台机器的 TUN 代理上见过一次。CI 的新步骤没在 Ubuntu 上跑过。
- 校验（本机 macOS arm64）：合并后 `cargo clippy -p warp -p sublight_harness -p ai -p warp_core` 通过。各修复分支上：`sublight_harness` 87 个测试全部通过（原 71 个，加 17 个，删掉 1 个只测私有函数的）；`ai` 675 个全部通过；应用侧控制器相关的 207 个定向测试通过；`check_egress --self-test`、`chat_probe --self-test` 通过；`check_branding`、`check_no_inline_test_modules`、`audit_ai_gates --check`、`check_license_config_sync`、`cargo deny` 通过（harness 新依赖 `instant`）。合并后（2026-12-06）：`WARP_SHELL_PATH=/bin/zsh cargo nextest run --workspace -E "not package(integration)"` 跑了 14,420 个，11 个失败，都在测试基线里（`declarations_writer_*` ×5、`remote_server` 的 `file_operations` ×5、`standby_command_bootstrap_subprocess`）；此前分包运行时超时过两次的 `local_agent` 两个测试（`pressing_stop_during_unsolicited_updates_cancels_the_agent`、`releasing_the_agent_during_unsolicited_updates_cancels_and_stops_cleanly`）这次通过，单独运行也通过。全量测试跑在最后三个只改注释、导入和文档的提交之前；那三个提交之后 `cargo clippy -p warp -p ai -p sublight_harness -p warp_core --all-targets --tests -- -D warnings`、`cargo build --bin sublight`、`format --check`、`check_branding`、`check_no_inline_test_modules`、`audit_ai_gates --check`、两个脚本的自测和 shellcheck 都通过。
- 离线默认开脱敏的校验（2026-12-07，本机 macOS arm64）：新测试在去掉两处默认值后先失败（离线那条），改回后通过。`cargo nextest run -p warp` 跑了 8,472 个，11 个失败：9 个在测试基线里，另 2 个是 `local_agent` 那两个 30 秒超时的测试（见测试基线），单独运行通过；`ai::blocklist::controller`、`ai::agent_sdk::driver::harness`、`ai::native_harness` 和新模块的 755 个测试连跑两次全部通过。`cargo clippy -p warp --all-targets --tests -- -D warnings`、`check_branding`、`check_no_inline_test_modules`、`audit_ai_gates --check` 通过。**未实机**：删除线显示和 MCP 配置存不了都是读码得出的。
- 复核补修的校验（2026-12-07，本机 macOS arm64，分支 `m4-step1-review-residuals`，PR #26）：`WARP_SHELL_PATH=/bin/zsh cargo nextest run --workspace -E "package(sublight_harness)"` 100 个测试全部通过；`WARP_SHELL_PATH=/bin/zsh cargo nextest run --workspace -E "package(warp) and (test(native_engine) or test(native_harness) or test(profile_model_selector::local_agent))"` 73 个测试全部通过。`cargo clippy -p warp -p sublight_harness -p ai -p warp_core --all-targets --tests -- -D warnings`、`check_branding`、`check_no_inline_test_modules`、`audit_ai_gates --check`、`./script/format --check` 全部通过。

已知的副作用和没做的：

- 设置文件里被忽略的端点条目，下一次从界面保存端点时会连同密钥从文件里消失。设置页有一行提示条数。
- 离线时模型对账会清掉指向服务端模型的配置选择和 `context_window_limit`。做压缩那一步要回头看。
- 命令面板切换引擎的两条只在离线时注册。TUI 前端的端点校验没有跟着放开（仍然要求密钥）。
- 直连引擎下 `/compact` 藏了，其余输入类型（`/init`、图片、文件附件等）的入口仍然藏着；万一发出，得到一张"还不支持"的卡片，不调端点。
- 一个粗糙处：在已钉住直连引擎的对话里、全局设置是外部代理时，手打 `/init` 会开一个新的空对话并被拒绝，界面上没有提示，只有日志和一次 `report_error!`（`slash_command.rs:216`）。没有修。
- 命令面板或快捷键在外部代理的对话上发 Summarize，请求被拒，走到同一处 `report_error!`，界面上没有反馈。这个 PR 之前就有（那时离线请求在这里一律被拒），没有修。
- 切到外部代理后在卡片上点 Retry，提问在对话里显示两次：一次是 harness 当初写回的，一次是外部代理回合开头的回显。
- `StreamFinished` 和 `AfterStreamFinished` 之间那一轮事件循环里点 Retry，可能仍会走到"已有进行中的请求"那条断言（debug 版 panic）。推断，没有复现。
- `AIResumeButton` 等五个功能开关仍然进程级关闭。harness 接受 `ResumeConversation`，这个按钮可以放开，没有做。
- 思考内容不回传给模型（第 1 步的做法；第 2 步起带工具调用的消息回传，见下面 U19 的决定）；`*.local` 和 100.64/10 不算本机类（U20）。
- **debug 版会把键入的字符记进日志。** 上游的动作日志在 debug 构建里打印输入内容，设置页里逐字键入的密钥能从 `~/Library/Logs/sublight.log` 拼出来；粘贴不带内容。发布版读码看不打印，没有跑过。debug 版里密钥要用粘贴（compliance.md C5）。
- 日志里有没有密钥，真实端点那一轮只能按形状查：我不经手密钥，不知道它的值。除记录键入字符的那些行（没有看）以外，几份日志、设置文件、应用数据目录里没有形如密钥的串，没有 `Authorization` 或 `Bearer` 字样，也没有端点的主机名。
- Stop 之后到端点的连接还留着（连接复用）。假端点上 Stop 会断开连接；真实端点上请求流应当是被单独取消的（推断，没有抓包），端点那边是否停止生成从本机看不到。评审读码的结论相同：HTTP/2 上丢弃响应只取消这一条流，连接留在连接池里。要不要调连接池见待决事项。
- 在对话里跑的 shell 命令，命令和输出会自动带进下一条提问发给模型（上游行为，界面上那条提问旁没有提示）。离线下密钥脱敏默认开（2026-12-07 起），但只认有固定格式的密钥和令牌（`sk-`、`ghp_`、AWS、Slack、JWT 等）：没有前缀的随机串、数据库密码这类仍原样发出。脱敏开着时，终端里认出的密钥显示为删除线；含密钥的 MCP 服务器配置在设置里存不了（上游行为，提示去隐私页）。
- 退出时上游把遥测事件写进应用数据目录的 `rudder_telemetry_events.json`。离线下不外发（出口检查没有看到连接），文件里没有端点地址、提问内容和密钥；要不要连文件也不写，见待决事项。
- 默认模型的次序是端点内部 id 的字典序，新加一个端点可能改变默认；在模型选择里按 ⌘↵ 可以把默认存进配置。
- 模型选择的列表里，不同端点的同名模型分不清（选中后芯片上有端点名）。列表里还留着上游的文案（"consumes credits"、"Full Terminal Use" 页签）。
- `/compact` 的显隐跟全局设置，不跟面板里那个对话的引擎。`@` 菜单的 Blocks 只列对话视图里看得见的命令块。命令面板的 "Attach File to Agent Conversation" 和 `@` 菜单的 "Files and folders" 还在（M3 的状态），没有试。
- 没有实机点过、只有单元测试的：命令运行中的提问、对话在另一个面板打开、命令块右键的提问、域名找不到的卡片、上面那条手打 `/init`。
- 补给模型的"回答被打断"那条提醒，到第 3 步（长命令自动续接）要重看措辞。
- 最坏情况下界面无提示地等约 6 分钟：最后一次重试最晚在第 60 秒开始，再等 300 秒的响应头超时，错误响应的正文另有 10 秒上限。响应头到了、正文一直不来的端点不在此列：两块数据之间最多等 900 秒（读码）。
- 上下文超限改用卡片之后，同步给服务端的任务错误码跟着变了；离线下不同步，没有影响。
- 实机里代理软件收到 HTTP 库经它转发的明文请求后一直不应答，原因没有查；本机类端点绕开代理之后不再走到这条路。
- 注释审查时列出的五处"靠注释弥补命名"的地方没有改：`transcript.rs` 的 `assistant_request`、`chat_completions/client.rs` 的 `End` 与 `Reading`、`native_harness/engine.rs` 的设置镜像、上游的 `is_restricted_host`（名字与用途相反，改名会加厚补丁）、`native_harness/transport.rs` 里 `TransportError::Read` 的归类。

已经落进仓库的：

- **产品代码改了一处**：`app/src/workspaces/user_workspaces/billing_workspace_settings.rs` 的 `is_byo_endpoint_enabled`，离线时不再因未登录返回 false。它不带来外发，现在的界面上也看不出变化（入口都还藏着）。
- **三个测试文件，共 36 个测试**（名字都带 `native_harness`）：事件契约、命令的自动执行判定、端点门槛。harness 依赖这些行为，同步上游后它们失败就说明契约变了。它们只在上游的 `controller.rs`、`permissions.rs` 末尾各加了测试模块的引用。清单、运行方式和没覆盖的范围见 native-harness.md 7.1 节。
- 等落盘的那几个测试在本机高负载时偶发失败过，已改成等到写入停下来为止；改后连跑 4 次都过；2026-12-06 全量并行跑时其中一个又失败了一次（见测试基线），按内容等而不是按"安静了几轮"等才是根治，没有做。
- 抓包的整理稿和原始记录只留本机（`docs/fork/captured-prompts/`、`docs/fork/results/`，都在 `.gitignore` 里）。

如实标出的局限：

- 单元测试验过的只是数据模型、落盘和下一个请求的内容；其余结论来自读码或抓包。前两个测试文件跑在非离线模式（单元测试的默认），不是 Sublight 实际运行的模式。
- 抓包只有一种协议、一个模型；第 2、3 步最需要的场景（读、改、搜的结果，交互式命令，权限被拒）都没抓到。
- 已定的做法里两项前提已验（2026-12-07，native-harness.md 7.4 节）：事务回滚撤得掉已流出的文字（V13，成立）；由 harness 代等命令（V12）可用，但等待期间用户没法往命令块里输入，用户定为接受、接管留给第 3 步（U21）。
- 工期（5–8 周）没有技术验证作依据。

### 第 2 步：工具与权限（2026-12-07 起，分支 `m4-step2-tools`）

内容和验收在 native-harness.md 第 10 节，做法在 5.5–5.7 节。按"已决定"里的开发方式做：这一步的大 PR 对 `main` 开着不合并，记说明和进度；改动拆成小 PR 合入 `m4-step2-tools`，都由用户合并。

计划的小 PR 次序（按实际情况调整，以大 PR 上的进度为准）。第 1–3 项的四个小 PR（#30、#31、#32、#33）各经一轮评审，评审结论逐条回源码核对、修复并在 PR 上回复之后，于 2026-12-07 合入步骤分支：

| 序 | 内容 | 状态 |
|---|---|---|
| 1 | 准入验证：V12（根任务里由 harness 代等命令的三个前提）、V13（事务回滚能否撤掉已流出的文字）、U19（带工具调用的回合里思考内容回不回传）。结论写进 native-harness.md；与 5.6、5.7 节的前提矛盾就停下来由用户重定 | U19 已测已定（探针 PR #30，结论在 PR #31）。V12、V13 已做（契约测试 15 个加 debug 版实机，native-harness.md 7.4 节；评审后拆分并补了 4 个，含"等待中追问"和"回滚后何时重绘"）：V13 成立，回滚撤得掉已流出的文字，但不重绘，要到下一条消息或流结束才重绘；V12 里根任务发读取和"等到结束"成立，等待期间键盘进不了命令块（与假设不同，U21：用户 2026-12-07 定为接受，接管留给第 3 步），Stop 中断的是命令而不是对话（与假设不同，5.6 节已改） |
| 2 | 对照表：模型看到的工具、协议动作、结果消息、给模型的文本；第 2 步的文件级清单 | 已写（native-harness.md 5.10 节，PR #31）。评审后按客户端源码逐条核对重写过（2026-12-07）：取消的处理、各工具的错误结果和怪癖、`edit_files` 的行号前缀规则、参数的可选性与默认值。标了【推断】的几处留给各工具实现时用测试钉住 |
| 3 | 循环：请求里带工具定义，读流里的工具调用，发工具调用消息并结束流；工具结果作为输入回写；重拼模型输入时每个调用恰好一条结果，缺的补齐 | 已合入步骤分支 `m4-step2-tools`（PR #33，2026-12-07）。测试：harness 单元测试，加一个把 harness 的真实输出喂给真实控制器、读真实文件的应用级测试。实机（2026-12-07，debug 版加假端点的 `read-files` 场景）：读文件的调用显示为原生的一行、不经确认就执行，成功和"是目录"的失败各走了一遍，结果回到模型；同一对话连问三次、中间重启一次应用，每个请求的输入都是上一个的延伸。真实端点没跑。实现时定下的几条记在 native-harness.md 5.10 节"循环"的最后一条。评审后的修复（2026-12-07，只有单元测试和应用级测试，**没有再实机**）：系统提示不再说"没有工具"；行号上界；补"已取消"的次序（恢复后不再把答了一半的回合判成已取消）；流里调用的拼法；回放时的工具名、空参数和 `content: null`；没有工具的面板上只有调用的回答给卡片；读文件各种截断的说明 |
| 4 | 只读工具：读文件、按内容搜、按文件名找 | 读文件随第 3 项做了（PR #33，实机见上一行）。按内容搜（`grep`）、按文件名找（`file_glob`）：代码和测试在分支 `m4-step2-search-tools`，未合入。通过的有：harness 单元测试；一个循环测试（两种调用下发成各自的协议动作，结果作为 `tool` 消息回到模型）；一个应用级测试，在临时目录里跑真实的 `Grep`（git 仓库里）和 `FileGlobV2`（仓库之外，真实的 `find`，第二个模式匹配上了目录），默认配置下都没出卡片。实机（2026-12-07，debug 版加假端点的 `search` 场景）：非仓库目录和 git 仓库里各一轮，两个工具都显示为原生的一行、不经确认就执行，结果回到模型；非仓库目录下两个查询都搜到了，两个模式的按文件名找列出了一个目录并带着说明。**没做**：远程面板；真实端点；超时和失败的结果只有单元测试。同时做了：结果转文本时工具能看到调用的参数（第 5 项也要用）；系统提示"详略"一节的例子改成模型用工具搜。读码发现客户端在本机非仓库目录下多个查询只有第一个生效（未实测），harness 因此把几个查询拼成一个模式下发（native-harness.md 5.10 节"按内容搜的多个查询"） |
| 5 | 命令：风险标记一律按危险发；超过 2 秒的由 harness 代等；时限与快照；读取运行中命令输出的工具；"终端忙"的结果 | 分两半做。**5a（模型看到的两个命令工具，harness 不代等）：代码和测试在分支 `m4-step2-commands`（叠在 `m4-step2-search-tools` 上，PR #36），未合入。** 模型看到 `run_shell_command` 和 `read_command_output`。命令一律按危险、非只读、等到结束下发，模型改不了风险标记；2 秒没结束的命令，模型直接拿到"仍在运行"的快照（单独一行 `Command id:`），再用读取工具接着等；读取省略等待时"等到结束"，0 立刻返回，其余秒数截到 120。结果文本覆盖已结束（输出超过 30,000 字节截两端）、仍在运行、退出码 130、用户改过的命令、终端忙、拒绝清单、找不到命令；没有结果的读取写明命令可能还在跑。系统提示改了一句（native-harness.md 5.10 节）；假端点加了 `run-command` 场景。通过的有：harness 单元测试；循环测试（命令一轮、读取一轮作为 `tool` 消息回到模型，恢复后重拼的输入相同）；应用级测试：harness 的真实输出进真实控制器，默认配置下命令停在待确认、批准之前不交给终端，批准后交给终端的是包了分页器的那一串，这一串在真实的 bash、zsh 里以 0 退出；定时读取在命令结束时提前返回；一条命令在跑时批准另一条，得到带着在跑那条 id 的"终端忙"。实机（2026-12-07，debug 版加假端点的 `run-command` 场景，同一个对话里）：`echo` 也出确认卡片，批准后执行，退出码和输出回到模型；6 秒的命令 2 秒后返回快照，模型用读取工具等到结束，界面上只有一个命令行；等待中提交追问，读取被撤掉，模型读到"读取被取消、命令可能还在跑"；命令还在跑时批准另一条，得到带着在跑那条 id 的"终端忙"；等待中点 Stop，读取返回退出码 130 和"多半是用户中断"。**没做**：全屏程序、分页器的实机；重启后的命令 id；真实端点。读码发现 `run_shell_command` 没有结果时不能写"没有执行"（头 2 秒里被追问撤掉的命令还在跑，native-harness.md 5.10 节"没有结果"一行），文本已改，这种情况没有实机。**5b（harness 代等长命令，不为此调模型）：代码和测试在分支 `m4-step2-waiting`（叠在 `m4-step2-commands` 上），未合入。** 命令调用返回"仍在运行"的快照后，harness 回一条自己的读取、不调模型，读取回来仍在运行就再发，直到命令结束或模型给的预计时长（默认 600 秒）用完；时限从第一份快照到达时算，最后一跳截到剩下的整秒数；一跳回来时用时不到要求的一半就停下（防空转）。代等的读取靠 `server_message_data` 里的代等标记区分，没有结果时和模型的调用一样补"已取消"；重拼模型输入时折叠进命令调用，模型看到一次调用、一条结果（最后那跳读取的结果；被追问或重启打断时写明命令可能还在跑也可能已结束）。`run_shell_command` 的工具说明改成"调用在命令结束时返回，跑得比预计久才带着快照返回"；系统提示和假端点没改。做法和定下的几条在 native-harness.md 5.6 节、5.10 节"实现时定下的几条（第 5 项的 5b）"。通过的有：harness 单元测试和循环测试（快照换来一跳读取而不调端点、几跳之后结束、时限与定时的最后一跳、默认 10 分钟、防空转、提问随快照到、续接、模型自己的读取、没声明读取工具、追问撤掉的读取补"已取消"及其文本、迟到的结果、同批的其他结果、退出码 130、恢复后重拼相同、前后请求的输入互为延伸）；应用级测试 （harness 的真实输出进真实控制器：批准后执行器自己的快照由控制器发回，harness 不调端点、回一条读取，控制器马上执行并等在命令的块上，等待期间对话是进行中；块结束后端点只多收到一次调用，输入里一个调用一条最终结果；恢复后发出的历史相同。测试面板背后没有 shell，命令的块是在终端模型里模拟出来、绑到这次调用上的）。实机（2026-12-08，debug 版加假端点的 `run-command` 场景，同一个对话里）：8 秒的命令，端点只收到两次请求，模型看到一次调用、一条最终结果，等待期间状态栏是"Waiting for command to exit…"、界面上只有一个命令行；40 秒的命令配 10 秒的预计时长，到时模型拿到"这次调用等了 10 秒、命令还在跑"的快照，再用读取工具等到结束；代等中点 Stop，模型在同一次调用上读到退出码 130；代等中提交追问，那次调用读到"命令已开始、等待被取消、可能还在跑"。**没做**：满 120 秒一跳的真实等待（单元测试之外只有 V12 当时的实机）；重启后丢掉的读取；真实端点；端点解析不了时不代等这一支只有读码 |
| 6 | 改文件与新建文件；向用户提问 | **前半（改文件与新建文件）：代码和测试在分支 `m4-step2-edit`（叠在 `m4-step2-waiting` 上），未合入。后半（向用户提问，`ask_user_question`）没做。** 模型看到 `edit_files`（查找替换，可以一次改几个文件的几处，带可省的起始行号）和 `create_file`（可省的 `allow_overwrite`），都下发成客户端的 `ApplyFileDiffs`，走原生的差异审阅。harness 按 native-harness.md 5.10 节"`edit_files` 的行号前缀"给查找文本的每一行加行号，剥掉并重编模型从读文件结果里抄来的行号；客户端会悄悄丢掉或剥掉的几种不下发（查找和替换都为空、替换文本里以 `数字\|` 开头的行、空内容的新建），给模型说明。结果文本：存下的每段改动和读文件一样带行号、共用截断；用户在审阅时改过就写明以文件现在的内容为准；失败时转达客户端的说明，并说清楚什么情况下什么也没写、什么情况下可能写了一部分；没有结果时写明多半被拒绝或取消、也可能已经存好了。系统提示没改；假端点加了 `edit-files` 场景。做法和定下的几条在 native-harness.md 5.10 节"实现时定下的几条（第 6 项前半）"。通过的有：harness 单元测试（每种参数错误、下发的动作和行号规则、各种结果的文本、截断、没有结果、存的参数解析不出来）；循环测试（改文件一轮、新建一轮作为 `tool` 消息回到模型，每个请求的输入延续前一个，恢复后重拼的输入相同）；应用级测试：harness 的真实查找文本交给客户端自己的转换和审阅之前那一步的匹配，行号规则逐条成立，一块匹配不上整个调用失败；harness 的真实输出进真实控制器，默认配置下改文件和新建文件都停在待审阅、磁盘不变，接受之后文件改了、新文件连同不存在的上级目录建了出来，结果作为下一个请求回到 harness、模型看到带行号的文本；拒绝之后没有结果、不发请求、文件不变，下一次提问时模型读到"没有结果"的文本。实机（2026-12-08，debug 版加假端点的 `edit-files` 场景，同一个对话里）：改文件出原生的差异审阅，接受之前磁盘上的文件没变，接受后文件改了，结果带行号回到模型；新建文件同样先审阅，接受后文件和缺的父目录都建好；拒绝后文件不动、对话停下，下一次提问时模型读到"没有结果，多半被拒绝"；查找文本不存在时不出审阅，模型读到客户端的失败说明。"接受"旁的下拉里确有"Auto-approve"一项（只看了菜单，没有点）。**没做**：在审阅里改内容（`was_edited_by_user`）、保存失败只有单元测试里手写的结果；Auto-approve 打开之后的行为没有实机；远程面板；真实端点。读码发现审阅和命令卡片的"Auto-approve"在离线界面里开得了、关不掉，记进了下面"合入 `main` 之前必须解决的事项" |
| 7 | 下发前的检查（会结束或弄坏 shell 会话的命令）和命中后的撤回 | 未做 |
| 8 | 权限页只露执行配置的编辑器；按能处理的输入逐项放出界面门槛；系统提示加工具各章并记录 token 数 | 未做 |
| 9 | 实机验收（假端点加真实端点）和文档收尾 | 未做 |

**第 2 步合入 `main` 之前必须解决的事项**（跟踪 PR 不合并，直到这里清空）：

- **读文件不经确认就能读任意路径。** 默认的执行配置下 `read_files` 自动执行，实机读过工作目录之外的文件（2026-12-07）。权限页要到第 8 项才开放，在那之前用户没有办法把它改成"每次询问"。模型（或被读文件里的注入内容）可以读到 `~/.ssh`、云服务的凭据文件、别的代理工具的登录文件，并把内容发给模型端点。用户 2026-12-07 定：记为合入 `main` 之前必须解决，不在工具循环的 PR 里加拦截。同一个对话里读过一次之后，同一路径下的后续读取也不再问（读码）。解决的办法在做第 8 项时定：权限页开放并复核读文件的默认档位，或者由 harness 对工作目录之外、已知凭据目录的读取另加一道确认。**按内容搜、按文件名找也在这一条里**（第 4 项，2026-12-07）：两者过的是同一道读文件检查，拿搜索位置去问，所以同样不经确认、可以搜任意目录（读码；应用级测试里默认配置下两者都没出卡片）。结果只有路径和行号、没有文件内容，但文件名、目录结构和"哪个文件里有这个串"也会发给模型端点。办法定下来时三个工具一起处理。
- **"Auto-approve"在离线界面里还开得了、关不掉**（2026-12-08，第 6 项读码发现；实机只确认了差异审阅的下拉里有这一项，没有点开它）。命令确认卡片和差异审阅的"接受"按钮都带下拉，下拉里的"Auto-approve"会打开这个对话的"自动批准"：之后这个对话里的命令（默认连拒绝清单也越过）、改文件、新建文件都不再询问，任何路径都一样。Sublight 以为离线时关掉了这个功能，实际只关了输入框旁的快进按钮和它的快捷键，而关掉"自动批准"的入口都挂在同一个功能开关上，所以打开之后界面上没有办法关。命令卡片上的这一项第 5 项起就有，第 6 项让差异审阅也露出了它。默认配置下、不点这一项时，改文件和新建文件不论路径都先出审阅，接受之前不写盘（应用级测试）。办法待定：在两个下拉里去掉这一项，或者把关掉的入口放出来。详见 native-harness.md 3.4 节最后一行。

### 原"宿主工具"方案的收尾

M4 曾定为"宿主工具"（让 OpenCode 经 MCP 用 Sublight 的终端），2026-12-04 搁置，没有写应用代码。

- 设计文档 [host-tools.md](host-tools.md) 保留作档案。两轮实测（约 220 个模型回合，对真实 OpenCode 2.4.2）得到的是外部代理的真实行为，仍然有用，已收进 [opencode-acp.md](opencode-acp.md)。PR #15 已关闭、没有合入。
- 两个探针脚本（`script/sublight/acp_probe`、`script/sublight/mcp_probe_tool`）保留，外部代理升级后重录时还要用。
- 实测在用户的 OpenCode 会话库里留下约 220 个探针会话（都在临时目录下，都已收尾），没有删，是否清理待定。

### 实测发现的 M3 现有问题（外部代理保留，所以仍然相关）

下面各条是 2026-12-04 实测时的描述。前五条开了 issue，2026-12-05 都已关闭，状态如下；后两条没有 issue，没有处理。

| issue | 问题 | 状态 |
|---|---|---|
| #17 | 放开会话时不收尾子会话 | 修复已合入（PR #21） |
| #18 | 回合之间到达的更新被丢弃（父提示返回后的活动） | 修复已合入（PR #22） |
| #19 | `/init`、`/review` 看起来什么都没发生 | 修复已合入（PR #23） |
| #16 | 拒绝权限请求后会话不再收尾 | **问题仍在。** issue 的结论是 OpenCode 2.4.2 的缺陷，Sublight 一侧在不改 OpenCode、不碰用户会话库的前提下修不了 |
| #20 | 后台服务重启时接着跑正在进行的会话 | **问题仍在。** issue 的结论同上，是 OpenCode 的缺陷，Sublight 一侧无法阻止也无法可靠检测 |

三个修复是别的会话做的，它们的验证情况没有记进本文件，本文件上面 M3 一节的"已知限制"也还没有据此更新。

- **拒绝权限请求后，会话不再收尾（最要紧）。** M3 把用户的拒绝做成"发 `session/cancel` 并把请求应答为 `cancelled`"，依据是 2026-12-02 的实测：这样会话会有空闲标记，不会被后台服务续跑。2026-12-04 用探针复测，6 次里 6 次**没有**空闲标记（内置 `shell` 和 MCP 工具都是），续接后再发一条提示才收尾。也就是说，用户在 Sublight 里拒绝的操作，有可能在 OpenCode 的后台服务下次启动时被执行。两次实测之间变了什么没有查明；**没有用应用实机复核**，只用了探针。
- **后台服务重启时会接着跑正在 Sublight 里进行的会话。** 用户在回合进行中启动 OpenCode 桌面版就会触发：同一个会话在服务那边多跑一轮，用代理自带的工具，Sublight 不知道（实测 1 次）。这是 OpenCode 的行为，Sublight 一侧没有办法阻止。
- **放开会话时不收尾子会话。** 子代理在后台跑，父回合结束后关进程，子会话停在"进行中"，之后会被后台服务续跑。M3 的收尾只等父会话的取消应答。
- **父提示返回后的活动没有处理。** 子代理结束后父会话会在没有 `session/prompt` 的情况下自己再跑一段；这一段和子会话在父提示返回后的更新，M3 怎么显示没有验证过。
- **`/init`、`/review` 在 Agent 面板里看起来什么都没发生。** 它们的回合脱离请求在后台跑，线上没有任何更新；`/init` 实测两次都卡住并留下没收尾的会话。M3 保留了 `/compact`（它有更新），其余斜杠命令的这个行为当时不知道。
- **结束代理时杀的进程组够不着 `opencode serve --stdio`**（它在自己的进程组里）。M3 实机时进程都退出了，推测是父进程死后它自己退出，**没有专门验证**。
- OpenCode 的自动化工具（定时任务）在后台服务里触发，不经 Sublight；用户明确要求定时时模型会用它（实测 5 次里 4 次）。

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
- `pane_group::tests::local_child_restoration::*`：偶发。全量运行时同一模块里有时 1–4 个失败，单独运行该模块 8 个全部通过（2026-12-01 复核）。2026-12-02 复核：机器有其他编译负载时，单独运行也失败 2–4 个，每次子集不同，都是 `assert_eventually!` 超时
- `ai::blocklist::controller::native_harness_tests::*` 里等落盘的测试（分叉自己加的契约测试）：全量并行运行时偶发失败，等写入的辅助函数按"连续几轮没有新写入"判断落盘结束，负载高时会读早。2026-12-06 全量运行失败 1 个（`message_ids_are_not_checked_and_request_ids_group_restored_exchanges`），单独运行 6 次都过
- `terminal::view::tests::drag_drop_image_in_cli_agent_long_running_command_pastes_via_clipboard`：用系统剪贴板，全量运行时偶发失败，单独运行通过（2026-12-02）
- `ai::blocklist::controller::local_agent::tests::pressing_stop_during_unsolicited_updates_cancels_the_agent` 和 `releasing_the_agent_during_unsolicited_updates_cancels_and_stops_cleanly`（分叉自己加的）：分包或全量并行运行时偶发等满 30 秒超时，单独运行约 2 秒通过。2026-12-06 前超时过两次，2026-12-07 `-p warp` 全量又超时一次，同模块连跑两次都过

已知上游问题：单独构建某些包（如 `cargo test -p warp_tui`）时 `warpui` 因特性组合缺少 `get_cursor_shape` 而编译失败；按工作区构建（`--workspace`）正常。

## 待决事项

| 事项 | 来源 |
|---|---|
| 是否支持 Windows（macOS 为首发平台，Linux 已决定不做） | 计划 8.2 |
| 是否保留 `crates/warp_tui` | 计划 8.4 |
| 发布主体（个人或组织），影响签名证书与版权行 | 计划 8.5；版权行暂用 "Sublight contributors" |
| macOS CI 换用其他 runner 标签（如 `macos-15`）或改为手动触发 | 本文件 M0 |
| 把应用外产生的回合经 `session/load` 导入 Sublight 的对话（现在只提示"在别处被更新"） | M3 续接 |
| 代理开了新会话时，是否把本地历史作为上下文重新发给它。会把内容再发给模型服务商并产生费用，必须让用户看得见，需要用户决定 | M3 续接 |
| 删除 Sublight 对话时是否一并删除代理那边的会话（优先用 ACP 的 `session/delete`）。M3 不删 | M3 续接 |
| 两个客户端同时使用同一个会话时的行为（未实测） | M3 续接 |
| 透传的 MCP 服务器与 OpenCode 自己配置的服务器同名时谁生效（未实测） | M3 MCP 透传 |
| 上游的代码审查功能会在仓库目录里运行用户自己的 `gh` 查询 PR 信息（`app/src/util/git.rs`）。不是 `warp.dev` 请求，`check_egress` 用真实 HOME 时在子进程清单里看到了它，没有抓到连接。是否保留待定 | M3 出口检查 |
| 新图标（`>` 加一条带圆点的横线）是否采用 | M3；改方向只动 `script/sublight/generate_logo_svgs` |
| M4 的待定事项：U13（M3 遗留问题与 M4 的关系）挡第 1 步验收；U8（压缩）、U9（套餐类端点）、U15（面板选用的权限配置不保留）、U20（`*.local` 与 100.64/10 算不算本机类）、第二轮抓包可以后移 | native-harness.md 第 6 节 |
| Stop 之后到端点的连接留在连接池里复用。没有证据表明复用的连接会让下一轮卡住，所以没有调连接池的空闲时限和保活。要不要预先调 | M4 第 1 步评审（实机第 2 项） |
| 上游退出时仍写本机遥测文件：`PrivacySettingsSnapshot::should_disable_telemetry` 不看是否离线。不外发。提议另开一个 PR 在离线时连文件也不写，不放进 PR #24 | M4 第 1 步评审（实机第 3 项） |
| M3 现有问题（见 M4 一节末尾；#17–#19 的修复已合入，#16、#20 是 OpenCode 的缺陷、仍然存在）与 M4 第 1 步验收的关系（U13）；后台服务续跑这一条是否向 OpenCode 反馈 | M3，2026-12-04 实测 |
| 实测留在用户 OpenCode 会话库里的约 220 个探针会话是否清理 | 原 M4 实测 |

已决定（定位与 M4，2026-12-04 至 12-05）。M4 各项的细节、依据和未验的前提只写在 native-harness.md 第 5 节，这里是索引：

- 项目目标是不依赖后端驱动的 AI 原生终端，不是完全离线。"离线"只指不连 Warp 的服务端；代码里的 `offline` 命名不改（内部标识符）。"断网只用本地模型"不是验收项；本地模型的文档和一次冒烟并入 M5。
- 两种引擎并存：Sublight 自为 harness 是主线（M4），M3 的外部代理保留。让外部代理用上 Sublight 终端的"宿主工具"方案搁置，不再投入。
- 自为 harness 的凭据只来自用户在 Sublight 设置页里自己填的 API Key 或端点；不读取、不借用其他代理工具的令牌或登录态，不做订阅类 OAuth 登录。红线 C5 据此改写。
- 提示、工具说明、压缩等细节自己写。参考 OpenCode 的开源实现和上游服务端的抓包，都只读做法、不取用代码或文本；抓包材料只留本机。与模型端点之间的 API 结构按各协议的官方文档写，对照 OpenCode。
- M4 的范围：本机面板里用一个自定义端点完成读、改、跑的多步回合，含长时间运行的命令，重启后能续。先做 OpenAI Chat Completions；第一版只支持自定义端点，不带模型目录。
- 双引擎先用全局设置切换；按对话选引擎后移，届时记录落在旁路文件，不动数据库结构。
- 端点：回环和私有网段允许 http、允许密钥留空，其余要求 https 和密钥。
- 命令的风险标记不信模型的自报，一律按危险发出。
- 长时间运行的命令分两步：先做"只是要等它跑完"的，由 harness 代等，不为此调模型；再做要交互的，由 harness 照上游发子任务事件。不改客户端。
- 命令下发之前，harness 拦下会结束或弄坏用户当前 shell 会话的那一类。
- 引擎默认"直连模型"；对话钉在答过它的引擎上，没被答过的对话跟随全局设置；没配端点时给卡片，不静默回退（2026-12-05）。
- harness 的代码放新 crate `crates/sublight_harness`；端点和引擎开关单独成一个设置页，权限页到第 2 步只露执行配置的编辑器。
- 系统提示以抓包为范本自己写：章节和要点对齐，句子自己写，不为显得不同而刻意改动；上游产品专有的内容不带。
- harness 的错误一律带内上报成卡片；瞬时失败只在出字之前有限重试；不跟随重定向。
- 卡片引用服务商给的拒绝原因（401、403 除外，含密钥则不引用，不进日志）。这一条改了计划里"卡片只出现模型名和主机名"的说法，依据是 V6 的探针结果。
- 改动走 PR，不直接提交到 `main`；每一步一个分支一个 PR。
- 读文件不经确认可读任意路径这件事（2026-12-07，工具循环的评审提出）：记为第 2 步合入 `main` 之前必须解决，不在工具循环的 PR 里加拦截。事项列在"第 2 步"一节。
- 代等命令期间用户没法直接往命令块里输入（U21，2026-12-07）：接受这个限制，真正的接管留给第 3 步。第 2 步里由工具说明和结果文本讲清楚，用户要接手时提交追问或点 Stop。
- 代等长命令的细节（第 2 步第 5 项的 5b，2026-12-07）：时限从第一份快照到达时算，不从调用发出时算；最后一跳截到剩下的整秒数；一跳提前过半回来就停下，快照交给模型；代等的读取靠 `server_message_data` 里的标记区分，只认调用的第一条结果；模型输入里折叠进命令调用。细节在 native-harness.md 5.6、5.10 节。
- 改文件与新建文件的细节（第 2 步第 6 项前半，2026-12-08）：客户端会悄悄丢掉或改掉的调用 harness 不下发，给模型说明（查找和替换都为空、替换文本里以 `数字|` 开头的行、空内容的新建）；查找文本有起始行号或抄来的行号时每一行都加行号；结果和读文件一样带行号、共用截断；没有结果时写"多半被拒绝或取消，也可能已经存好了"，不写"没有执行"。"Auto-approve"在离线界面里开得了、关不掉，记为合入 `main` 之前必须解决（待用户确认）。细节在 native-harness.md 5.10 节。
- 思考内容的回传（U19，2026-12-07）：带工具调用的 assistant 消息回传思考内容并一直带着，普通回答不回传。测到的端点带不带都接受；遇到真的拒绝这个字段的服务商再处理。
- 每一步的开发方式（2026-12-06，第 2、3 步采用，先在第 1 步余下的工作上试）：先建这一步的分支并推到远程，马上开一个合入 `main` 的 PR，不合并。这个大 PR 写这一步的说明和进度，随工作更新。实际的改动按情况拆成小 PR 合入这一步的分支，每个小 PR 提及大 PR，合入后更新大 PR 的进度。大 PR 开出之后不再直接往这一步的分支上推提交。大 PR 和小 PR 都由用户合并，实施的一方不合并；相互依赖的小 PR 叠着开，等前一个合入。注意：CI 只对目标是 `main` 的 PR 触发，小 PR 自己没有 CI，靠本机校验；小 PR 合入后大 PR 的 CI 会在分支末端重跑。
- 发往本机类端点（允许 http 和空密钥的那一类）的请求直连，不走系统或环境变量里的代理；其余主机沿用 HTTP 库的默认代理行为（2026-12-06，实机发现本机请求被送进了系统代理）。
- 重试只留给来得快的失败：从第一次尝试算起过了 60 秒，再失败就出卡片（2026-12-06；评审后改为看重试开始的时刻，见下一组）。
- 上下文超限用自己的卡片，不用上游的结束原因（2026-12-06）。
- 发给模型的消息角色交替：相邻的同角色消息合并；历史以回答结尾时补一条不落盘的提醒（2026-12-06）。
- 命令面板切换引擎的两条条目写明切到哪个引擎（2026-12-06）。
- `check_egress` 启动应用时去掉代理环境变量并设 `NO_PROXY=*`，连到系统代理端口的回环连接判失败。此前在配了本机代理的机器上，经代理出去的连接看起来是回环，脚本看不出来；那之前在这类机器上的"通过"只说明没有直连的出口。PAC 和 TUN 模式的代理仍然识别不了（2026-12-06）。

已决定（M4 第 1 步评审修复，2026-12-06）：

- 离线时密钥脱敏默认开（`privacy.secret_redaction.enabled`），默认规则是上游推荐规则里认密钥和令牌的那些，不含 IPv4、IPv6、电话、MAC 地址和 Firebase 域名。用户自己设过的开关和规则列表照旧生效，什么都不写进设置文件。理由：Agent 视图里跑的命令，输出随下一条提问自动发给端点，`cat .env` 会把密钥发出去并在之后每一轮重发；离线下没有别的东西会打开脱敏（上游在首次与服务器同步后才加推荐规则，新用户还要自己点）。去掉地址和电话：它们不是凭据，打码会让用户和模型都看不到终端输出里的每个地址。自动附带本身保留，提问旁也不加提示。用户在评审后的三个做法里选了这一个。
- harness 在调模型之前就拒绝的请求（不支持的输入、没有可重试的提问、找不到根任务）不钉住对话，和"没有端点"那张卡片一样。端点产出输出、或最后一次尝试收到端点应答并结束这一轮时才钉住；连接被拒、找不到主机、等不到响应头、被后续连不上的重试取代的瞬时应答，以及出字前点 Stop，都不钉住（连不上出错误卡片后切引擎可以原地重试；出字前点 Stop 取消本轮不出卡片，切引擎后发新提问走切换后的引擎）。
- 根任务里没有用户提问时，Resume 以一张 "Nothing to retry" 卡片结束，不调模型。外部代理接手的对话上点 Retry，外部代理重发还没有回答的那条提问；没有这样的提问，也以这张卡片结束。
- 只有最新一轮、且不在进行中的卡片显示 Retry。
- 不是 harness 写的文字（提问、环境信息、附带的命令和输出、选中的文字）里，开或关 harness 标签（`system-reminder`、`environment`、`attached_command`、`selected_text`）的 `<` 写成 `&lt;`。系统提示让模型听从 `system-reminder`，不转义时命令输出能冒充提醒。
- 同一个命令块既自动附带又被 `@` 引用时只发一份，留引用的那份（同上游）。
- 流里未结束的一行最多 16 MiB，超过就以"不是流"结束这一回合。错误响应的正文最多读 10 秒、64 KiB。
- 重试窗口管的是重试开始的时刻：等完这次的间隔时，离第一次尝试已超过 60 秒，就不再重试，直接出卡片。此前只看失败的时刻，`retry-after` 能把重试推到第 120 秒前后。计时用单调时钟。
- 流里内嵌的错误，文字错误码（没有时看 `type`）或信息里的短语表示凭据被拒的，按 401、403 对待：不引用原话，不重试，卡片上不写 HTTP 状态。408、409、429 以外的 4xx 按同样的短语认作认证错误；408、409、429、5xx 不看信息。数字错误码只有 400–599 才当作 HTTP 状态。
- 卡片引用的原因含完整密钥，或含 16 个字符以上的密钥的前 8 个、后 4 个字符时，整条不引用。
- 端点地址不接受用户名、密码、查询串和片段。代价：Azure 带 `?api-version=` 的旧式地址填不进来；那类地址的密钥走 `api-key` 头，harness 发的是 `Authorization: Bearer`，本来也用不了。已经存下的这类条目在读设置时被忽略，算进被忽略的条数。
- 存储的端点在每条读取路径上都按内部 id 的次序读。
- 端点的密钥只在应用自己写设置、去掉这个端点的条目时删除，读设置文件时从不删。理由：用户手工注释掉一个条目，不该让它的密钥永久丢失。移除端点时钥匙串删不掉密钥（比如用户拒绝了钥匙串的授权），移除照常完成，密钥留下，记一行日志，与上游相同；添加和保存时删不掉则整次写入失败。

已决定（M3 评审修复，2026-12-03）：

- 被放开的会话，宿主只收不显：不再开新回合，界面更新一律丢弃，但让在跑的回合走到代理对 `session/cancel` 的应答，之后才结束进程组（仍以 1 秒为限）。对话的状态由放开会话的一方（控制器）自己结为"已取消"，不等被放开的会话来报。
- 面板放开绑定只有一条路径，切换对话、删除对话、关面板、清屏、对话转到另一个面板都走它。
- 被替换的会话发来的事件一律丢弃，设置类事件也不例外；没落定的选择由该对话的下一个会话重发。
- 离线时，代理持有的追问在队列里是锁定行，只由代理发送。
- 离线时隐藏分叉对话的入口：分叉出来的对话背后没有代理会话，代理会在不知道前文的情况下作答。
- `check_egress` 只把应用直接启动、带 `acp` 子命令的代理程序当作代理子树的根。此前按程序名匹配，应用启动的任何同名进程（及其外连）都会被放过。
- 离线时 `sublight://settings/teams` 和 `settings/environments` 整条忽略，不只是换成可见页：这两个链接还会弹团队邀请框、发 GitHub 登录完成的通知。普通的设置页链接不必拦，设置页自己会把隐藏页换成外观页。`settings/mcp` 离线时丢掉 `autoinstall`（MCP 库来自服务端）。`action/new_agent_conversation` 离线时放行，打开本地代理（#11）。只有对链接解析和判定函数的单元测试，**未实机**点过这些链接。

已决定（M3，2026-12-01 至 12-02）：

- 权限请求用对话内的原生确认框，问不问由 OpenCode 自己的配置决定，Sublight 只转达用户的选择；确认框不经本地执行器。
- 未安装 OpenCode 时 Agent 入口照常显示，提交时给安装提示卡片；离线时 `is_any_ai_enabled` 只看用户的 AI 总开关。
- `opencode acp` 作为应用的子进程启动，不在用户的终端会话里跑；不注册 `manifest.rs` 适配器、不改 CLI 驱动路径（离线时走不到）；不预检登录状态，把代理返回的认证错误转成提示卡片（避免读取任何凭据信息）。
- 拒绝一次权限请求即取消这一轮；关闭会话前（关面板、切换或删除对话、退出应用）先 `session/cancel` 并等它应答，最多等 1 秒再结束进程组。原因是 OpenCode 的后台服务会接着执行没有收尾的回合。
- 对话与代理会话的对应关系记成连接记录（代理种类、会话 id、目录、状态标记），每个对话一个 JSON 文件，放在应用状态目录的 `local_agent_sessions/` 下，不加数据库字段。接上会话的结果用一个枚举表示（续接：未变、在别处变过、无法判断；新开：无记录、别的代理、别的目录、不能续接、已不存在、被拒绝），行为只看代理在 `initialize` 里通告的能力，不看代理名字；OpenCode 特有的事实作为数据挂在代理描述上。
- 模型等设置的值由代理按会话保存，Sublight 不另存一份；没有会话时的选择只在内存里等下一个会话。
- MCP 只透传配置文件里的服务器，按代理通告的传输能力过滤。

已决定（M2，2026-12-01）：离线模式下首次启动直接进终端，引导流程到 M3 重做；AI 入口在 M2 一律隐藏，M3 再按 OpenCode 的需要打开；出口验证采用单元测试加 `lsof` 监视脚本，发布前人工用 tcpdump 或 Little Snitch 复核，不做拦截代理式的集成测试；关闭 SSH 远端辅助程序（`SshRemoteServer`），因为它从 Warp 服务器下载。

已决定（遥测队列文件，2026-12-06）：离线时 `should_disable_telemetry` 只看 `is_offline()`，不加 `ChannelState::is_telemetry_available()`。Sublight 的两个入口（`app/src/bin/oss.rs`、`crates/warp_tui/src/bin/oss.rs`）里两者同时成立；加上它会改变上游没有遥测配置的非离线构建的行为（测试默认就没有遥测配置，上游的 `test_persist_events_doesnt_include_ugc_events` 会因此失败）；发送路径的 `send_rudder_request` 已经检查它。

已决定：产品名 Sublight；不注册域名、不建站，Bundle ID 前缀固定为 `io.github.yanandfish`，文档与反馈链接指向 GitHub 仓库；`TERM_PROGRAM` 改为 `Sublight`；fork 放在个人账号下；不做 Linux 目标；只在本仓库分发，不上 Homebrew 等渠道（均为 2026-12-01）。（计划 3.1 第 3 项"注册域名和 GitHub 组织"据此调整。）

## 上游同步记录

每次运行 `./script/sublight/sync_upstream` 并合入 `main` 后追加一行。

| 日期 | 上游提交 | 冲突与处理 | 备注 |
|---|---|---|---|
| 2026-12-01 | `686a64a2` | — | 初始基线 |
