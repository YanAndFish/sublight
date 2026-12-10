# `is_any_ai_enabled` 离线审计：下一步要改的地方

M3 要让 `AISettings::is_any_ai_enabled`（`app/src/settings/ai.rs:2277`）在离线时等于用户的 AI 总开关。本文件列出翻转之后必须一起做的改动。逐行结论在两个 TSV 里：

- `ai-gate-audit.tsv`：197 个调用点。gate 23、hidden 142、ok 32。
- `ai-gate-bindings.tsv`：56 个读取 `IS_ANY_AI_ENABLED` 的快捷键/命令面板谓词。hidden 42、ok 14。

切片 S3 已处理下文全部 `hide` 行，所用机制写在 TSV 的 note 列里。下文保留审计时的建议，未逐条改写。

M4 第 1 步起，下面"只接收纯文本"的判断依据只对外部代理成立：直连引擎（harness）还收附带的命令块和选中的文字。按引擎区分的入口（命令块右键的提问、回形针按钮、`@` 菜单的命令块、模型芯片）由 `offline_ui::agent_takes_text_only` 判定，见 [native-harness.md](native-harness.md) 3.6 节。M4 第 2 步后续轮起，直连引擎还收附的图片和文件：附件入口（工具栏的附件按钮、开发者输入里的"+ Attach file"、`terminal:attach_file` 及其命令面板条目、粘贴图片和图片路径、拖放图片）由 `offline_ui::offers_attachments` 判定，直连引擎下可用，外部代理引擎下不可用（面板里跑着 CLI 代理时例外，附件走那个代理自己的输入）；工具栏按钮和粘贴原先离线全拦，另外三处（开发者输入的按钮、`terminal:attach_file`、拖放）原先没有门槛，外部代理引擎下附上的东西被悄悄丢掉。门槛关上时已经暂存的附件一并清掉并提示（评审后补的，见 native-harness.md 5.10 节）。`process_paste_event` 在 TSV 里的那一行已改写。TSV 里 `input.rs` 的 `@` 菜单和提交两行已按此改写；其余以纯文本为理由的行没有逐条重审。

`./script/sublight/audit_ai_gates` 重新生成两个文件，结论按"文件 + 函数（或绑定名）+ 源码行"保留，与行号无关；`--check` 在任一行缺结论时退出 1。本文件中的行号以 `832a849e` 为准。

判断依据：本地 Agent 只接收纯文本提示；`AIAgentInput` 的其他变体（`InvokeSkill`、`CodeReview`、`InitProjectRules`、`ResumeConversation`、`SummarizeConversation`、`CreateNewProject` 等）以及挂在提示上的块、选区、Drive、差异、图片上下文都不会传给 OpenCode。权限请求一律交给用户，不读 Agent 配置文件里的权限和模型。

## 1. `settings/ai.rs` 里的派生开关

| 开关 | 位置 | 离线 | 理由 |
|---|---|---|---|
| `is_conversation_history_available` | 2294 | follow | 本地会话列表可用 |
| `default_session_mode` | 2304 | follow；`CloudAgent` 强制回落 | 离线时把 `CloudAgent` 映射为 `Terminal` |
| `is_active_ai_enabled`（及 prompt/rule/code suggestions、NL autosuggestions、block title、git autogen、Next Command） | 2352 | **force-off** | 全部由服务端生成 |
| `is_voice_input_enabled` | 2386 | **force-off** | 语音转写走服务端 |
| `is_ai_autodetection_enabled` | 2403 | follow | 本地 `input_classifier` |
| `is_nld_in_terminal_enabled` | 2412 | follow | 同上 |
| `is_memory_enabled` | 2416 | **force-off** | 只给服务端请求设 `rules_enabled`（`ai/agent/api/impl.rs:78`） |
| `is_warp_drive_context_enabled` | 2420 | **force-off** | Drive 离线不可用 |
| `is_file_based_mcp_enabled` | 2424 | follow | 本地发现、本地启动 |
| `is_orchestration_enabled`（及 `is_run_agents_permissions_editable`） | 2439 | **force-off** | 子 Agent 走服务端；同时隐藏 `/orchestrate`（`core.rs:416`） |
| `is_cloud_handoff_enabled` | 2446 | force-off（已满足） | `OzHandoff`/`HandoffLocalCloud` 已强制关闭，无需改 |
| 10 个 `is_*_editable`（denylist、allowlist、各权限） | 2565–2658 | follow | 只决定隐藏页面里控件能否编辑，不发请求 |
| `show_code_suggestion_speedbump` | 2664 | **force-off** | 属于 Active AI |
| `UserWorkspaces::is_codebase_context_enabled` | `workspaces/user_workspaces/mod.rs:1644` | **force-off** | 驱动代码库索引（嵌入在服务端算）、`/index`、`/open-repo`、init 引导 |

做法：在这些函数开头加 `if is_offline() { return false; }`，不改 `is_any_ai_enabled` 以外的上游逻辑。

## 2. `offline_ui.rs` 的增删

**移出**（翻转后应当可用）：

| 列表 | 条目 | 理由 |
|---|---|---|
| `HIDDEN_BINDINGS` | `workspace:toggle_ai_assistant` | AgentMode 开启时它是 "New Agent Pane"，也是 AI 菜单同名项的来源（`workspace/mod.rs:1362`） |
| `HIDDEN_BINDINGS` | `workspace:toggle_conversation_list_view` | 本地会话列表 |
| `HIDDEN_BINDINGS` | `workspace:left_panel_agent_conversations` | 同上 |
| `HIDDEN_TOGGLE_SUFFIXES` | `AI` | 命令面板的 Enable/Disable AI 是 WarpAgent 设置页隐藏期间唯一能用的总开关 |
| `HIDDEN_TOGGLE_SUFFIXES` | `conversation history in tools panel` | 控制本地会话列表 |

同一批还要删掉另外两处 `!is_offline()`：`workspace/view.rs:24141`（工具面板里的会话列表）、`settings_view/appearance_page.rs:3645`（会话历史开关）。

会话列表面板另有一道与 `is_any_ai_enabled` 无关的登录门槛：`ToolPanelView::availability`（`workspace/view/left_panel.rs`）对未登录用户显示 "Sign in to access Agent conversations"。离线没有账号可登录，S3b 起离线时跳过这道门槛。

**加入**：

| 列表 | 条目 | 理由 |
|---|---|---|
| `HIDDEN_BINDINGS` | `input:toggle_natural_language_command_search` | AI 命令建议走服务端 |
| `HIDDEN_BINDINGS` | `terminal:toggle_autoexecute_mode` | 本地权限请求从不自动批准 |
| `HIDDEN_BINDINGS` | `terminal:cycle_next_orchestration_child_agent` | 编排已关闭 |
| `HIDDEN_BINDINGS` | `terminal:cycle_previous_orchestration_child_agent` | 同上 |
| `HIDDEN_BINDINGS` | `terminal:toggle_hide_cli_responses` | 只对内置 Agent 接管交互式 CLI 生效；顺带让出 cmd-g |
| `HIDDEN_TOGGLE_SUFFIXES` | `include agent-executed commands in history` | 本地 Agent 不在 PTY 里执行命令 |
| 新增：按完整描述隐藏 | `Show agent tips` | 提示内容大多指向离线不可用的功能；同时离线强制关闭 `show_agent_tips` |
| 新增：按完整描述隐藏 | `Show Agent changelog in new agent conversation view` | 上游更新日志，`OzChangelogUpdates` 已关闭，开关无效 |
| 新增：按完整描述隐藏 | `Show "Use Agent" footer` | 该 footer 离线强制关闭（见第 5 节） |
| 新增：按完整描述隐藏 | `Allow auto-approve to bypass command denylist` | 本地不自动批准 |

`hides_toggle_setting` 只认 `Enable <后缀>`，上面四个 `ToggleSettingActionPair::custom` 的启用描述以 Show/Allow 开头，匹配不到。最小改法：在 `offline_ui.rs` 加一个按完整启用描述匹配的列表，`settings_view/mod.rs:922` 一并检查。

两处没有名字、无法按名过滤的 `FixedBinding`，只能在注册处加离线判断：

| 位置 | 绑定 | 改法 |
|---|---|---|
| `settings_view/warp_agent_page.rs:337` | 编排消息显示模式（3 条命令面板项） | `if !is_offline()` 包住整块 |
| `terminal/view/init.rs:1114` | macOS `cmd-meta-enter` → `EnterCloudAgentView`，没有功能开关 | 补上与 `cmd-alt-enter` 相同的 `.with_enabled(CloudMode…)` |

**设置页**：12 个 `HIDDEN_SETTINGS_SECTIONS` 全部保留。已确认隐藏页离线不可达：侧栏、搜索、键盘切换经 `retain_visible_nav_items`，所有跳转（含深链接和命令面板）经 `visible_settings_section`（`settings_view/mod.rs:2051`），渲染经 `should_render_page`（:2121）。WarpAgent 页大部分内容是服务端功能（模型、额度、BYOK、Bedrock、语音），不建议整体放出；总开关走命令面板。

## 3. Agent 输入里的斜杠命令

只列 GUI 可见、带 `Availability::AI_ENABLED` 的命令。翻转后它们由 `core.rs:359` 一并放出。不认识的斜杠文本会原样作为纯文本发给 Agent，所以隐藏一个命令的代价只是失去菜单补全。

建议在 `offline_ui.rs` 加 `HIDDEN_SLASH_COMMANDS`，在 `command_passes_common_gates`（`terminal/input/slash_commands/data_source/core.rs:407`）和执行前的安全检查（`slash_commands/mod.rs:478`）里各判断一次。

| 结论 | 命令 |
|---|---|
| 可用 | `/agent` `/new` `/add-mcp` `/open-mcp-servers` `/open-project-rules` `/rename-conversation` `/queue` `/conversations` `/export-to-clipboard` `/export-to-file` `/open-skill` |
| 隐藏（离线无效） | `/skills`（InvokeSkill）、`/add-prompt`、`/prompts`（Drive 对象）、`/add-rule`、`/open-rules`（规则在服务端）、`/model`（服务端模型清单）、`/profile`（本地 Agent 不读 Agent 配置）、`/fork` `/fork-and-compact` `/fork-from`（分叉没有 ACP 会话）、`/rewind`（回退的是内置 Agent 的检查点）、`/init`（索引 + InitProjectRules）、`/create-new-project`（CreateNewProject）、`/usage` `/cost`（额度） |
| 由开关自动隐藏 | `/index` `/open-repo`（codebase context force-off 后）、`/orchestrate`（orchestration force-off 后）、`/cloud-agent` `/handoff` `/continue-locally` `/create-environment` `/docker-sandbox` `/remote-control` `/host` `/harness` `/environment` `/changelog`（功能开关已强制关闭） |
| 待实测 | `/plan` `/compact` `/compact-and`：执行时返回 false、以文本前缀发出（`mod.rs:1321`），见第 7 节 |

TUI 专用命令（`/manage-billing`、`/upgrade`、`/logout`、`/team` 等）在 GUI 里不出现，不在本次范围。

## 4. `app_menus.rs`

| 菜单 | 条目 | 处理 |
|---|---|---|
| AI（:75 整个菜单离线被去掉） | New Agent Pane（`NewAgentModePane`） | 恢复，依赖第 2 节移出 `workspace:toggle_ai_assistant` |
| AI | Open MCP Servers（`OpenMCPServerCollection`） | 恢复 |
| AI | Attach Selection as Agent Context（`AttachSelectionAsAgentModeContext`） | 继续隐藏：选区上下文不传给本地 Agent |
| AI | AI Command Search（`AISearch`） | 继续隐藏：服务端 |
| AI | Open AI Rules（`OpenAIFactCollection`） | 继续隐藏：规则在服务端 |
| View（:583） | Left Panel: Agent Conversations（`ToggleConversationListView`） | 恢复 |
| File | New Agent Tab（:1053） | 翻转后自动变为可用，不用改 |
| Drive（:75） | 整个菜单 | 继续隐藏 |
| Blocks（:394） | Create Block Permalink / View Shared Blocks | 继续隐藏 |

最小改法：`make_new_ai_menu` 离线时只放上面两个恢复项。

## 5. 翻转后可达但离线无效的界面

| 位置 | 内容 | 最小改法 |
|---|---|---|
| `ai/blocklist/block/view_impl/output.rs:2242` | Resume 按钮 → `controller.resume_conversation`（ResumeConversation） | 条件加 `!is_offline()` |
| `ai/blocklist/block/view_impl/header.rs:109` | Rewind 按钮（回退内置 Agent 检查点） | 同上 |
| `terminal/view/context_menu.rs:466` | AI 块菜单 "Rewind to before here" | 同上 |
| `ai/blocklist/block/view_impl/output.rs:3661` | 回复底部 Fork 按钮 | 离线跳过 |
| `terminal/view/context_menu.rs:357`、`:423` | 会话菜单 "Fork"、AI 块菜单 "Fork from …" | 离线跳过 |
| `ai/conversation_details_panel.rs:872` | 详情面板 "Continue locally"（同样是分叉） | 离线返回 `None` |
| `ai/blocklist/block/view_impl/output.rs:3541` | 赞/踩；踩会调用服务端反馈（`block.rs:6927`） | 离线跳过 |
| `ai/blocklist/block/view_impl/output.rs:3711` | 回复底部额度按钮 | 待实测（无用量数据时自行隐藏） |
| `ai/blocklist/agent_view/agent_input_footer/mod.rs:2351` | 上下文窗口用量 chip | 待实测；无数据则离线隐藏 |
| `…/agent_input_footer/mod.rs:2334` | 模型选择器 chip（`/model` 同源）：列的是服务端模型，离线为空或默认值 | 离线隐藏，后续改读 ACP `configOptions` |
| `…/agent_input_footer/mod.rs:2350` | 附件按钮（文件、图片） | 离线隐藏 |
| `…/agent_input_footer/mod.rs:2456` | 快进（自动批准）按钮 | 离线隐藏 |
| `terminal/input.rs:11810` | 粘贴图片成为附件 | 离线走纯文本分支 |
| `terminal/input.rs:10689` | `@` 上下文菜单：块、Drive、差异条目无效；文件条目待实测 | 离线只保留文件（或整体关闭） |
| `terminal/input/terminal_message_bar.rs:180` | 消息栏 "attach … output as agent context" | 离线不产出该消息 |
| `terminal/view.rs:17686`、`:17905`、`:18762` | 选区/块/备用屏幕右键 "Attach as agent context" | 离线跳过 |
| `terminal/block_list_element.rs:1137` | 块悬停回形针按钮 | 离线跳过 |
| `code/local_code_editor.rs:2322` | 编辑器选区 "作为上下文" 浮层 | 离线跳过 |
| `code_review/code_review_view.rs:6841` | "Add diff set as context" | 离线跳过 |
| `workspace/view/right_panel.rs:138`、`:1315`、`:1673` | 代码审查 "Send to Agent" 发 `AIAgentInput::CodeReview` | 离线传 `ai_enabled=false`，只保留 CLI Agent 目标 |
| `terminal/view.rs:18562` | 输入框右键 "AI command search" | 离线跳过 |
| `search/command_search/view.rs:232` | 命令搜索里的 AI 命令建议数据源 | 离线不加 |
| `search/command_search/zero_state.rs:285` | AgentModeWorkflows 过滤 chip（背后的 Drive 数据源不存在） | 仅 Drive 可用时加入 |
| `terminal/input.rs:10859` | 输入 `#` 打开 AI 命令搜索 | 离线跳过 |
| `ai/blocklist/agent_view/zero_state_block.rs:763`、`:779`、`:824` | Agent 零状态的 "cloud agent"、"switch model"、`/init` 提示 | 离线去掉这三行 |
| `terminal/view/zero_state_block.rs:206` | 终端零状态的 "cloud agent" 行 | 离线去掉 |
| `terminal/view.rs:28894` | `EnterCloudAgentView` 处理函数无开关检查 | `CloudMode` 关闭时直接返回 |
| `terminal/view.rs:15458` | 仓库目录里的 Agent 设置横幅和 init 提示 | 离线返回 false |
| `terminal/view/use_agent_footer/mod.rs:335` | "Use Agent" footer（让 Agent 接管正在运行的命令） | 离线返回 false（CLI Agent footer 不受影响） |
| `ai/blocklist/block/status_bar.rs:744` | 运行中显示的 Agent 提示（`agent_tips.rs`，多指向 Drive、/init、配置、/usage、转交云端、语音） | 离线不显示 |
| `ai/blocklist/inline_action/requested_command.rs:955` | "Manage command execution setting" → Agent 配置编辑器 | 离线忽略 `pane_group::Event::OpenAgentProfileEditor`（`workspace/view.rs:17472`） |
| `workspace/view.rs:22522`、`settings_view/settings_file_footer.rs:247` | 设置文件出错时的 "Fix with Agent"（调用内置技能） | 离线不显示按钮 |
| `code/footer.rs:310`、`workspace/view.rs:18235` | tab config 底栏按钮发 `/update-tab-config`（内置技能） | 离线禁用并在函数入口返回 |
| `settings_view/features_page.rs:3742` | 默认会话模式下拉有 "Cloud Agent" | 离线过滤掉 |
| `local_control/handlers/metadata.rs:319` | 本地控制的 `ai_assistant` 界面打开旧版 Warp AI 面板 | 离线报告不可用 |
| `terminal/input/slash_commands/data_source/core.rs:519` | 斜杠菜单里的技能 | 离线返回空 |

已确认离线仍不可达、不用处理：功能介绍弹窗（`one_time_modal_model.rs:655` 离线提前返回）、"Copy share link"（`CloudConversations` 关闭）、旧版 "Continue conversation" 按钮（需要 `!AgentView`）、Agent 零状态 "Latest updates"（`OzChangelogUpdates` 关闭）、HOA 引导、Agent 管理视图、遥测横幅（`GlobalAIAnalyticsBanner` 未开启）。

## 6. 重新可达的上游字样（白名单 `hidden:` 条目）

| 条目 | 何时可达 |
|---|---|
| `terminal.txt:14` `init_project/mod.rs` "No code is stored on Warp servers" | 只在 `/init` 或 init 提示没有隐藏时；按第 3、5 节处理后仍不可达 |
| `terminal.txt:12` `ambient_agent/tips.rs` `https://oz.warp.dev` | 只在 `EnterCloudAgentView` 没有加保护时（云端 Agent 加载页的提示） |
| `ai.txt:9` `prompt/prompt_alert.rs` `mailto:support@warp.dev` | 只在 Agent 输入出现团队请求上限提示时；离线默认额度 150 次未用尽，见第 7 节 |

其余 `hidden:` 条目所在界面（登录、云端 Agent、环境、计费、推荐、托管 MCP、遥测、更新）翻转后仍不可达。

## 7. 待实测（在运行中的应用里看）

1. 额度提示：连发 5 条本地提示，看 Agent 输入上方是否出现额度或请求上限提示（`prompt_alert.rs:482`），以及 `AIRequestUsageModel` 的已用次数是否增加。
2. 用量显示：一次本地回合结束后，看回复底部额度按钮（`output.rs:3711`）和输入底栏上下文窗口 chip（`agent_input_footer/mod.rs:2351`）是否出现、显示什么数字。
3. 模型选择器：点击输入底栏模型 chip、输入 `/model`，记录列表内容。
4. 权限请求界面：在含 `{"permission":{"bash":"ask"}}` 的目录里让 Agent 执行 `echo hi`，看出现的是 ACP 权限提示还是原生 requested-command 块（后者带 "Manage command execution setting" 链接）。
5. `/plan x`、`/compact`、`/compact-and x`：分别发送，看 OpenCode 收到的是原文，还是控制器先把 `/compact` 转成了 `SummarizeConversation`（后者不会到达本地 Agent）。
6. `@` 菜单：在 Agent 输入里键入 `@`，记录出现的类别；选一个文件，看 OpenCode 收到的文本。
7. 会话详情面板：对一个本地会话执行 `terminal:toggle_conversation_details_panel`，看面板里有无额度、模型、云端链接等服务端字段。
8. 会话列表：按第 2 节恢复后，打开左侧会话列表和 `/conversations`，确认能打开历史会话并继续追问。

## 8. 建议（确认后写入 progress.md 的"已决定"）

- WarpAgent、Knowledge、CodeIndexing 设置页继续隐藏；AI 总开关只通过命令面板提供。AgentProfiles（权限配置页）M4 第 2 步起离线可达：只列配置卡片，没有用量与升级入口，没有"Add profile"；配置编辑器也能打开，harness 不读的几行（全终端模型、上下文窗口、与运行中的命令交互、编排代理、MCP、联网工具、计划同步、computer use）离线时不显示。同一步放出的还有：失败命令的"附为上下文"提示按面板的引擎放给直连引擎；续接（Resume）按它要续接的那个对话的引擎放，由 harness 答的对话才有；`SelectionAsContext` 不再强制关闭。
- Agent 配置（profile）中的模型和权限对外部代理不生效，不做映射；直连引擎读默认配置的基础模型和四项权限（上一条）。面板的配置选择器离线隐藏。
