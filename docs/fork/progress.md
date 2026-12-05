# 落地进度

计划原文见 [landing-plan.md](landing-plan.md)。本文件记录实际进度、未验证项和待办，每完成一步或发现新问题就更新这里。

- 最后更新：2026-12-04
- 上游基线：`686a64a2`（2026-12-01）。每次同步上游后更新这一行，并在下方"上游同步记录"追加一条。

## 里程碑总览

| 里程碑 | 状态 | 说明 |
|---|---|---|
| M0 仓库与构建基线 | 本地完成，CI 部分验证 | 见下文"M0" |
| M1 改名与品牌剥离 | 代码完成，CI 部分验证；人工事项未办 | 见下文"M1" |
| M2 切断闭源后端 | 代码已合入，部分验证 | 见下文"M2"（PR #1 及形式化验证修复 PR #6–#9 已合入） |
| M3 OpenCode 接入 Agent 面板 | 代码已合入，部分验证 | 见下文"M3"（PR #10 及后续修复 PR #13、#14 已合入） |
| M4 Sublight 自为 harness | 设计已定方向与七项做法；技术验证做了一部分（事件契约、子任务顺序、风险标记、端点门槛、权限配置，只到单元测试，没有实机跑）；harness 的代码未开始；另有八项决定待定 | 见下文"M4"。2026-12-04 先由"本地模型"改为"宿主工具"，同日再改为此项；宿主工具搁置，原"本地模型"并入 M5 |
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

2026-12-04 第二次重新规划（同日）。设计见 [native-harness.md](native-harness.md)，计划要点见 landing-plan 的 M4 一节。**harness 的代码未动工。规划阶段只读了源码和协议定义；2026-12-05 起做第 0 步的技术验证，目前只到单元测试，应用没有实机跑过，没有对任何模型端点发过请求。**

为什么改：当天先把 M4 定为"宿主工具"（让 OpenCode 经 MCP 用 Sublight 的终端），做了两轮实测。实测暴露的难题大多出在"循环在别人手里"，设计文档自己也写明只有自为 harness 才能根除；而应用代码还一行没写。于是跳过宿主工具，直接做自为 harness。

| 步骤 | 状态 |
|---|---|
| 读码：接缝、事件契约、工具与执行器、长命令、权限、密钥与端点、引擎开关、压缩 | 已做（2026-12-04），结果在 native-harness.md 第 3 节 |
| 看 OpenCode 的开源实现：提示的组织方式、哪些做法值得参考 | 已做（2026-12-04），7 份按模型分的提示只读了 4 份，见 native-harness.md 第 8 节。只作参考，不取用它的代码或文本 |
| 定未决事项 | U1–U7 已定（2026-12-04，native-harness.md 第 5 节）；U4 的余项和 U8–U14 待定（第 6 节） |
| 0 技术验证（native-harness.md 第 7 节，V1–V10） | 进行中。V1（事件契约）、V4（权限配置）、V5（风险标记）已用单元测试验过；V2（子任务顺序）、V3（端点门槛）各验了一半，界面部分没验；V6–V10 未做（要真实端点或实机）。所有界面上的表现都没验。结果见 native-harness.md 7.1、7.2 节 |
| 1 最小对话闭环 | 未开始 |
| 2 工具与权限（命令超过 2 秒只返回快照，不接管） | 未开始 |
| 3 长时间运行的命令（harness 发子任务事件） | 未开始 |
| 之后各自单列，不算 M4（其余两种协议、压缩、MCP、SSH 面板、按对话选引擎） | 未开始 |

读码的主要结论（位置和细节见 native-harness.md）：

- 接缝成立：请求在 `app/src/ai/agent/api/impl.rs:152` 交给服务端之前已经带着完整历史、可用工具、用户配置的端点与密钥；循环、历史、渲染、权限、工具执行都在客户端。
- 事件契约能从客户端代码里读全，仓库里有范例序列。harness 必须自己回写用户提问和工具结果，否则落盘和恢复出错而当场看不出来。
- 每条消息有客户端原样往返并落盘的不透明字段，可以放思考签名这类服务商私有数据。
- 权限的执行配置是本机设置，未登录可用；改文件的模糊匹配和失败说明、项目规则的发现都已在客户端。

读码推翻或修正了最初方案的几处（native-harness.md 第 4 节有完整对照）：

- **长时间运行的命令不是"多调几个工具"**，上游是服务端另起一个子任务来操作那条命令；接管、交还控制权的界面和命令运行中追问的路由都假定这个子任务存在。
- **未登录时自定义端点整体不可用**（一个按登录状态的判断挡住了设置、模型选择器和请求三处）；端点地址还硬性要求 https 并拒绝本机与内网地址。
- **客户端没有模型目录**，离线时只有服务端的路由别名 `auto`。只填服务商密钥选不到模型，第一版只能走自定义端点。
- **引擎是全局开关且不落盘**：`local_agent::is_active()` 就是"是否离线"；对话的驱动类型重启后靠这个开关重新判定。按对话选引擎要新增落盘记录，并改二十多处界面门槛。
- 上游"用摘要替换历史"的机制在本分叉的构建里是关的。
- 协议里风险标记的缺省值会被上游当成"模型说不危险"，在"由代理决定"的配置下会自动执行命令。

第 0 步技术验证的结果（2026-12-05，V1、V2、V5；细节和决策表见 native-harness.md 7.1 节）：

- 做法：28 个单元测试（4 个文件，名字都带 `native_harness`），按固定剧本把事件喂给客户端真实的处理代码，不调模型、不联网、不起界面。由子代理编写；主会话回源码核对了其中要紧的结论。没有改产品代码。
- 已证实：照契约发事件时，落盘、重启恢复、下一个请求的历史都对；不回写提问和工具结果的后果与读码一致；不透明字段原样往返；子任务那套事件的顺序在数据模型上走得通，不用改客户端；缺省的风险标记在"由代理决定"下确实让拒绝清单之外的命令全部自动执行，U6 的做法（一律标成有风险、非只读）挡得住。
- 修正了读码的几处：
  - 出错的代价比原先以为的大。没有 `StreamInit` 就加消息、对已有根任务再发一次根 `CreateTask`，会把任务删掉，对话就此坏掉；在 `StreamInit` 之前发带父任务的 `CreateTask` 会让客户端 panic。这些都只记日志，界面没有提示。
  - 流不以 `StreamFinished` 结尾时，客户端会自己重发同一个请求，或自动发续接请求（共 3 次预算）。harness 必须能应对这两种请求，原先没有计入（已补进 U11）。
  - 消息 id 重复、字段掩码写错，客户端都不报错。
  - Subagent 调用必须早于子任务的 `CreateTask`，反过来不报错但子任务类型不对。
  - "总是询问"的配置下，允许清单里的命令带重定向也自动执行；重定向只在"由代理决定"下才查。
- 子代理的报告里有一条不对，已改正：它说默认允许清单里有 `cat`、`echo` 等。上游确有这份预置清单，但生成默认配置时特意排除了它，默认配置的允许清单是空的（只有读码依据）。
- 没有验到的：测试跑在非离线模式（单元测试的默认），不是 Sublight 实际运行的模式；界面一概没看（代理监控、接管与交还、询问弹窗、历史列表）；默认的允许清单和拒绝清单在单元测试里是空的；真实断网时的重发和续接。

第 0 步技术验证的结果（2026-12-05，V3、V4；细节见 native-harness.md 7.2 节）：

- 做法：12 个单元测试（2 个文件），在离线、未登录的状态下跑，钥匙串用内存替身。由子代理编写，主会话回源码核对了要紧的结论。
- **为验 V3 改了一处产品代码**：`billing_workspace_settings.rs` 的 `is_byo_endpoint_enabled` 离线时不再因未登录返回 false。它不带来外发，现在的界面上也看不出变化。
- 已证实：这一处改动之后，自定义端点出现在模型列表里，选中后请求带着地址、协议、模型名和密钥；端点定义在设置里往返，密钥只在钥匙串。离线时没有代码路径会把密钥发出去（Agent 主请求被拦在组请求之前，被动建议关着）。执行配置离线、未登录时能新建、编辑并原样读回。
- 新发现：
  - 门放开后，用户在现在的界面上仍走不到添加端点的入口（设置页被藏、模型芯片被外部代理的菜单占着、提示被送给外部代理）。第 1 步的工作量在入口，不在这道门。
  - 所有端点的密钥随每个请求参数附带。harness 接入时要保证带密钥的请求不流到服务端分支，要有测试。
  - "一条不合规端点让整组失效"只发生在读设置文件时；经添加接口是逐条拒绝。
  - 面板选用哪个权限配置重启后不保留（本机配置没有云对象 id）。记为待决 U15。
  - 权限设置页离线时会渲染用量与升级入口，不能原样露出。
- 没有验到的：设置页的添加流程和系统钥匙串、模型芯片、真实设置文件的加载、发布构建里默认拒绝清单的条目；没有抓包。
- 第一轮的测试里等落盘只等固定的 50 毫秒，本机高负载时偶发失败（子代理 5 次运行里 4 次各有 1 个失败）。已改成等到写入停下来为止；改后连跑 4 次都过，但那时负载已经降下来，高负载下没有再试。
- 测试文件的去留：6 个里留 3 个（事件契约、端点门槛、风险标记，共 30 个测试），因为 harness 依赖这些行为，而上游自己的测试没有从这个角度钉住，同步上游后它们失败就说明契约变了。另 3 个（流中断、请求输入的形状、权限配置，共 10 个测试）与上游已有的测试重复，验证完移除，文件在提交 `b8522bbf` 里。留下的测试只在上游的 `controller.rs`、`permissions.rs` 末尾各加了测试模块的引用。

这一轮的局限，如实标出：

- 除上面单元测试验过的三项，其余结论来自读码。离线下自定义端点放开后是否可用、执行配置能否编辑并保存、远程面板里搜索工具能否用、离线下 MCP 上下文里有什么，都没有跑过；应用没有实机跑过。
- 读码有四块是子代理做的，回到源码抽查了 17 条要紧的结论，查出一条错的（"摘要替换没有测试"，实际有几处单元测试）并已改正；没有抽查到的不保证没有错。
- 工期（5–8 周）没有技术验证作依据。
- 已定的七项做法（U1–U7）同样只有读码依据；技术验证如果推翻了前提，要回来重定。

### 原"宿主工具"的收尾（2026-12-04 搁置）

- 设计文档 [host-tools.md](host-tools.md) 标为已搁置，保留作档案，内容是搁置时的状态。
- PR #15（第二轮实测与设计修订）已关闭、没有合入。其中的实测是外部代理的真实行为，仍然有用，已收进 [opencode-acp.md](opencode-acp.md)（"第二轮"一节）；host-tools.md 也取了该 PR 里的版本，以便档案与实测一致。
- 两轮实测共五个子代理、约 220 个模型回合，对真实 OpenCode 2.4.2 用 `script/sublight/acp_probe` 和 `script/sublight/mcp_probe_tool` 测；原始日志没有收进仓库。实测期间免费模型额度用完，改用 `deepseek/deepseek-flash`（用户同意）。一个子代理为确认会话都已收尾，把 OpenCode 的会话库复制到临时目录只读了会话状态表，读完删除，这超出了当时给它的约束。
- 实测在用户的 OpenCode 会话库里留下约 220 个探针会话（都在临时目录下，都已收尾），没有删。第二轮里模型创建过 4 个自动化任务，都在到期前删除，核对过没有残留。
- 两个探针脚本保留，外部代理升级后重录时还要用。

### 实测发现的 M3 现有问题（外部代理保留，所以仍然要处理；都还没修）

前五条已开 issue：#16（拒绝后不收尾）、#17（子会话不收尾）、#18（回合之间的更新被丢弃）、#19（`/init`、`/review`）、#20（后台服务续跑）。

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
- `terminal::view::tests::drag_drop_image_in_cli_agent_long_running_command_pastes_via_clipboard`：用系统剪贴板，全量运行时偶发失败，单独运行通过（2026-12-02）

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
| 引擎全局设置的默认值（没配端点时怎么办）；已有的 M3 对话在引擎切到"直连模型"后是否仍走外部代理（U4 的余项） | M4，native-harness.md 第 6 节 |
| 压缩走上游的消息替换（要开一个本分叉没开过的特性）还是只在 harness 内部做；自定义端点的上下文窗口大小从哪来（U8） | M4，native-harness.md 第 6 节 |
| 对只限特定工具使用的套餐密钥持什么态度：只写文档，还是另加提示（U9） | M4，native-harness.md 第 6 节 |
| harness 放新 crate 还是应用内模块（U10）；第一版支持哪些输入类型，含客户端自动发的重发与续接怎么应对（U11）；第一版露出哪些设置（U12） | M4，native-harness.md 第 6 节 |
| 面板选用的权限配置重启后不保留：接受并写进文档，还是改面板快照去记本机配置 id（U15） | M4，native-harness.md 第 6 节，第 0 步发现 |
| 提示的写法：提示里怎么称呼自己；第一版要不要按模型分几份；参考 OpenCode 时看哪个版本（U14） | M4，native-harness.md 第 6、8 节 |
| M3 现有问题（见 M4 一节末尾，已开 issue #16–#20）的修复是否作为 M4 第 1 步的前提；后台服务续跑这一条是否向 OpenCode 反馈（U13） | M3，2026-12-04 实测 |
| 实测留在用户 OpenCode 会话库里的约 220 个探针会话是否清理 | 原 M4 实测 |

已决定（M4 改为自为 harness，2026-12-04，同日晚些时候）：

- M4 改为 Sublight 自为 harness；宿主工具搁置，不再投入。PR #15 关闭，其中的实测收进 opencode-acp.md。
- 路线由"先借外部代理、之后自为 harness"改为两种引擎并存：自为 harness 是主线，M3 的外部代理保留。
- 自为 harness 的凭据只来自用户在 Sublight 设置页里自己填的 API Key 或端点。不读取、不借用其他代理工具的令牌或登录态，不做订阅类 OAuth 登录（上游的 ChatGPT 订阅、SuperGrok 连接保持关闭）。理由：借用别的工具的额度可能违反服务商的用户协议，导致用户被封号。红线 C5 据此改写。
- 系统提示、工具说明、压缩等 harness 细节以 OpenCode 的开源实现为参考：读它的做法，自己写，不取用它的代码或文本。
- 长时间运行的命令：第一版不做接管（超过 2 秒只返回快照）；之后单列一步，由 harness 照上游发子任务事件。不改客户端让根任务进入"代理监控"状态。
- M4 的验收范围：本机面板里用一个自定义端点完成读、改、跑的多步回合，含长命令接管，重启后能续。压缩、其余两种协议、MCP 工具、远程面板、按对话选引擎各自单列。
- 先做 OpenAI Chat Completions。
- 双引擎先用全局设置切换；按对话选引擎后移，届时引擎记录落在应用状态目录下的旁路文件，不动数据库结构，对话建立后不能换引擎。
- 第一版只支持自定义端点（用户填地址、协议、模型名、密钥），不带模型目录。
- 命令的风险标记不信模型的自报，harness 一律按危险发出；"缺省值不能落成不危险"是硬性验收项。
- 端点地址：回环和私有网段允许 http，其余仍要求 https；非 https 的端点给出提示；改掉"一条不合规整组丢弃"。
- 以上七项做法（长命令至端点地址）定下时只有读码依据。2026-12-05 的单元测试没有推翻其中任何一项的前提（见 M4 一节）；余下的实机验证如果推翻了前提，仍要重定。
- 下面"定位与宿主工具"一组里关于宿主工具的各条（宿主工具层、stdio 桥、血缘与令牌、按进程注入、只先做一个工具等）随搁置失效；"项目目标是不依赖后端驱动的 AI 原生终端，不是完全离线"这一条仍然有效。

已决定（定位与宿主工具，2026-12-04 早些时候；宿主工具各条已随搁置失效）：

- 项目目标是不依赖后端驱动的 AI 原生终端，不是完全离线。"离线"只指不连 Warp 的服务端；代码里的 `offline` 命名不改（内部标识符）。
- 路线两段：先借用户本机的代理客户端驱动循环，之后 Sublight 自为 harness。两段共同的要求是工具调用发生在 Sublight 里。（同日改为两种引擎并存，见上。）
- M4 改为"宿主工具"。原 M4（本地模型）只剩文档和一次冒烟，并入 M5；"断网只用本地模型"不再是验收项。
- 宿主工具层是应用内的接口，MCP 是它的一个入口；传输用 stdio 桥加 Unix 套接字，不开 TCP 端口。
- 权限由 Sublight 作为执行方审查，默认询问；拒绝只让这次调用失败，不结束回合。
- 一次宿主工具调用只显示一次：以 Sublight 的原生块为准，隐藏代理在 ACP 上宣布的那张卡片。
- 会话开头用一段提示要求代理使用宿主工具。优先放在按进程注入的系统级位置，其次是 MCP 的 `instructions`，兜底是并入每个代理进程的第一条提示；进会话历史的那种写成有条件的。
- 宿主工具在 Sublight 的对话之外不执行：服务器的声明不落盘、只给 Sublight 启动的进程；调用方必须是该进程的后代（血缘，实测后由"待定"改为主要凭证），走 `mcpServers` 时另加按进程的短命令牌；只在对话的活动期内执行，其余情况返回明确的工具错误。在代理自己的界面里新开的对话不受任何影响。
- 一个代理进程只承载一个对话，定为不变式（实测：同一进程里服务器按目录和名字共用，不按会话）。
- 注入的配置里对宿主工具显式放行，只由 Sublight 询问，避免用户配了全局询问时问两遍。
- 仍然只先做一个工具（在面板会话里运行命令），实机验证后再定第二个。

已决定（M3 之后的下一步，2026-12-02；2026-12-04 细化为宿主工具，同日搁置）：让代理使用 Sublight 自己的能力，走"MCP 加配置禁用"：Sublight 把能力做成 MCP 工具提供给代理，并通过只注入给 Sublight 所启动进程的代理配置，禁用与之重叠的内置工具。没有采用的做法：在权限层拦内置工具（OpenCode 里拒绝会结束回合，而且很多调用根本不询问）；替换代理的全部工具；Sublight 自己跑模型循环（要改凭据红线）。顺序：放在 M3 之后的一个里程碑；MCP 透传先落地作为通道（M3 已做）；然后 Sublight 自带一个 MCP 服务器，只有一个工具"在可见的终端面板里运行命令"；再按进程注入配置，只禁用 `bash`；再做渲染（隐藏 `execute` 外壳，显示原生命令块）；第二个工具等这一个实机验证后再定。已知边界：禁用内置工具只是引导，不是隔离，不能当安全边界（实测见 opencode-acp.md）。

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

已决定：产品名 Sublight；不注册域名、不建站，Bundle ID 前缀固定为 `io.github.yanandfish`，文档与反馈链接指向 GitHub 仓库；`TERM_PROGRAM` 改为 `Sublight`；fork 放在个人账号下；不做 Linux 目标；只在本仓库分发，不上 Homebrew 等渠道（均为 2026-12-01）。（计划 3.1 第 3 项"注册域名和 GitHub 组织"据此调整。）

## 上游同步记录

每次运行 `./script/sublight/sync_upstream` 并合入 `main` 后追加一行。

| 日期 | 上游提交 | 冲突与处理 | 备注 |
|---|---|---|---|
| 2026-12-01 | `686a64a2` | — | 初始基线 |
