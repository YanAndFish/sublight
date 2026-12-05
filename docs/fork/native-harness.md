# Sublight 自为 harness（M4 设计）

- 编写日期：2026-12-04
- 状态：**设计草案，harness 的代码未动工**。第 0 步的技术验证做了一部分（2026-12-05）：V1–V5 用单元测试验过，结果见 7.1、7.2 节；**应用没有实机跑过，没有对任何模型端点发过请求**，V6–V10 和所有界面上的表现都还没验。为验 V3 改了一处产品代码（离线时放开自定义端点的登录门槛，7.2 节）。下文的事实分四种，逐条标注：
  - 【读码】在源码或协议定义里读到的，给出位置。其中由子代理读出的，要紧的几条已回到源码抽查。
  - 【测试】用单元测试验过：按固定剧本把事件喂给客户端真实的处理代码（不调模型、不联网、不起界面），断言结果。测试名见 7.1、7.2 节。它证明的是数据模型、落盘和下一个请求的内容，不证明界面上看起来对。其中一部分测试验证完就移除了，结论照旧，文件在提交历史里。
  - 【推断】从读到的代码推出来的，没有直接证据。
  - 【未验证】需要实机跑起来才知道的。
- 取代：[host-tools.md](host-tools.md)（已搁置）。外部代理的实测档案仍在 [opencode-acp.md](opencode-acp.md)。

## 1. 为什么改

2026-12-04 M4 先是定为"宿主工具"：让外部代理（OpenCode）经 MCP 用 Sublight 的终端。两轮实测（约 220 个模型回合）之后的结论是，这条路的大部分难题出在"循环在别人手里"：后台服务续跑没收尾的会话、提示返回后代理还在干活、拒绝之后会话不收尾、要靠提示词引导代理不绕开宿主工具、同一次调用要去重显示。这些 host-tools.md 第 11 节已经写明"自为 harness 才能根除"。当时 M4 的应用代码一行没写，所以同一天改了方向：跳过宿主工具，直接做 landing-plan 第 7 节原本排在后面的"Sublight 自为 harness"。

改后的 M4：**模型循环由 Sublight 自己驱动，直连用户在设置里配置的模型端点；工具走上游客户端已有的本地执行器。** M3 的外部代理保留，作为第二种引擎。

## 2. 结构

上游的 Agent 循环分两半：服务端做"推理"（拼提示、调模型、把模型输出翻译成事件流），客户端做其余全部（历史、渲染、权限、工具执行、把工具结果再发回去）。客户端发出的每个请求都带着完整的任务历史，所以服务端这一半可以换成进程内的一个组件。

```
用户发消息，或工具执行完自动回传结果
  ↓
BlocklistAIController::send_request_input          controller.rs:3386   【读码】
  ├─ conversation.compute_active_tasks()           conversation.rs:1568 【读码】历史在这里装进请求
  ↓
ResponseStream::spawn_generate                     response_stream.rs:727【读码】取消、重试、恢复都在这一层
  ↓
generate_multi_agent_output                        agent/api/impl.rs:16 【读码】
  ├─ 组出 api::Request（历史、输入、设置、可用工具、MCP 上下文、自定义端点与密钥）
  └─ warp_multi_agent_client::generate_multi_agent_output(...)   impl.rs:152  ← 接缝
        换成：本地 harness（新 crate），输入 api::Request，输出 ResponseEvent 流
  ↓
控制器消费事件，本地执行工具，结果再走 send_request_input       【读码】上游原样
```

接缝选在 `impl.rs:152` 而不是函数入口的理由：到这一行为止，请求已经是纯协议类型（`api::Request`），密钥脱敏（`impl.rs:56`）也已经做过；harness 因此可以是一个只依赖协议 crate 和 HTTP 客户端的独立 crate，能用录好的请求做单元测试，上游文件里只留一个分支。【推断】这是倾向的做法，不是已定的，见第 6 节 U10。

## 3. 读码确认的事实

### 3.1 事件流的契约（harness 必须照做）

| 事实 | 依据 |
|---|---|
| 新对话的根任务是客户端乐观创建的，没有协议侧的来源，所以首个请求的 `tasks` 是空的。请求的输入里也不带任务 id，harness 拿不到乐观任务的 id | 【读码】`conversation.rs:487`、`task.rs:147`、`controller.rs:3420`；【测试】 |
| 流必须以 `StreamInit` 开头；它的 `conversation_id` 成为对话的服务端令牌，之后每个请求带回来，重启恢复后仍在。不发 `StreamInit`，后面的 `AddMessagesToTask` 报 `OutputNeverInitialized`，**根任务同时被删掉** | 【读码】`conversation.rs:2399-2428`、`task.rs:1025-1031`；【测试】 |
| 首个请求必须恰好发一次不带父任务的 `CreateTask`，任务 id 由 harness 定。在它之前往 harness 自定的 id 发 `AddMessagesToTask` 报 `TaskNotFound`，补发 `CreateTask` 后能恢复正常。之后的请求再发一次根 `CreateTask` 报 `UnexpectedUpgrade`，**根任务被删掉，对话就此坏掉** | 【读码】`conversation.rs:3097-3125`、`task.rs:37,77,210`；【测试】（原先写的 `TaskNotInitialized` 只在发往乐观 id 时出现，harness 碰不到） |
| 用户的提问和每个工具结果，harness **必须作为消息回写**到任务里（`AddMessagesToTask`）。Native 驱动下客户端不自己写。不回写的话当场界面正常，但下一个请求的历史里没有提问和结果，落盘摘要的首条提问是空的（历史列表会因此跳过这个对话），恢复出来的回合输入是空的；没有结果的工具调用恢复时变成"已取消" | 【读码】`conversation_driver.rs:44-49`、`task.rs:640-646`、`convert_conversation.rs:387-470,1535,2039`；【测试】。历史列表实际怎么显示【未验证】 |
| 照做时：下一个请求的历史与重启恢复后算出的历史完全相同，恢复后续聊不用再发 `CreateTask`，工具调用和结果都在 | 【测试】 |
| 流必须以 `StreamFinished` 结尾。不这样结尾时分两种：还没发过任何 `ClientActions` 就断，客户端不报错，退避后**把同一个请求重发**；发过之后再断，报 `UnexpectedEof`，流结束后自动发一个 `ResumeConversation` 请求续接。重发和续接共用一份预算，共 3 次 | 【读码】`response_stream.rs:35,493-549,877-908`；【测试】。真实断网时的表现【未验证】 |
| 一批 `ClientActions` 里有一个动作失败，同批后面的动作都被跳过，只记日志，流不中止，界面没有提示；后面的批次照常生效 | 【读码】`history_model.rs:2080-2096`；【测试】 |
| `tool_call_id` 在对话内唯一（它就是动作 id）；`message.request_id` 等于 `StreamInit.request_id`，恢复时按它分组成回合。`message.id` 应当在任务内唯一，但**客户端不检查**：重复的 id 照收，之后的增量只落在第一条上 | 【读码】`task.rs:665-670`、`convert_from.rs:651`、`convert_conversation.rs:348-382`；【测试】 |
| 流式增量用 `AppendToMessageContent`（字段掩码，只做字符串拼接）；整段替换或插入用 `UpdateTaskMessage`。掩码路径写错时静默忽略，不报错 | 【读码】`crates/field_mask/src/lib.rs:56-140`、`task.rs:657-747`；【测试】 |
| 每条消息有一个不透明字段 `server_message_data`，任务上有 `server_data`。客户端从不读它，原样落盘、原样带回、分叉时照抄；对它做增量拼接也可以 | 【读码】`task.proto:58,330`、`persistence/agent.rs:91,271,379`；【测试】（编码、落盘、恢复后在下一个请求里一致） |
| 在 `StreamInit` 之前发带父任务的 `CreateTask`，客户端 **panic** | 【读码】`task.rs:283-292` 的 `expect`；【测试】 |
| 落盘发生在 `StreamInit` 时和请求结束时，写入是异步发出的 | 【测试】 |
| 仓库里有现成的范例序列可当规范：`ai/blocklist/hooks/test_utils.rs:205-334`（Init → CreateTask 加消息 → Done）、`acp/mapping.rs` 及其测试（流式拼接与工具调用更新）、`history_model_tests.rs:2612-2730`（乐观根任务的升级） | 【读码】 |
| 标题（`UpdateTaskDescription`）、待办、建议、引用、用量等都是可选的 | 【读码】`conversation.rs:1843` 等 |

### 3.2 工具与执行器

| 事实 | 依据 |
|---|---|
| 客户端向服务端声明的工具清单在 `get_supported_tools`。SSH 面板在远端辅助程序不可用时（`WarpifiedRemote { host_id: None }`，M2 关掉辅助程序后就是这种）不声明 `ReadFiles`、`ApplyFileDiffs` | 【读码】`impl.rs:225-303` |
| `Grep` 在基础清单里，不分本机远程；执行器的注释写明是在会话里跑 `grep` / `git grep`，对远端有专门的兼容分支 | 【读码】`execute/grep.rs:359,385,549`。远程面板里实际能不能用【未验证】 |
| 工具调用的协议形状是定死的：`RunShellCommand{command, is_read_only, uses_pager, is_risky, wait_until_complete, risk_category}`、`ApplyFileDiffs{diffs(search/replace), new_files, deleted_files, v4a_updates}`、`ReadFiles{files(name, line_ranges)}` 等 | 【读码】`task.proto:657-800` |
| 模型看到的工具名、参数 schema、说明文字，以及工具结果怎么转成给模型的文本，客户端里**都没有**，全在服务端 | 【读码】协议只定义结构；在 `app/src/ai/agent`、`crates/ai` 里搜不到面向模型的工具定义。【推断】要全部自己写 |
| 改文件的模糊匹配和"匹配失败时给模型的说明文字"在客户端，已经有了 | 【读码】`request_file_edits/diff_application.rs:95-170,647-745` |
| 项目规则的内容由客户端放进请求的 `InputContext.project_rules`；规则的发现在 `crates/ai/src/project_context` | 【读码】`convert_to.rs:843-850`、`input_context.proto:24,88`。但 M3 在离线时把规则关掉了（`settings/ai.rs:2427`） |

### 3.3 长时间运行的命令（与最初方案出入最大的一处）

| 事实 | 依据 |
|---|---|
| 命令 2 秒没结束，客户端就返回一份快照（命令 id、最后 1000 行输出、光标、是否全屏程序、活跃度）。`wait_until_complete` 不改变这个时限，只影响要不要接分页器 | 【读码】`execute/shell_command.rs:84,358-363,794-830,859-884` |
| 之后操作这条命令的**不是主代理**，而是服务端另起的一个"CLI 子任务"：服务端先在父任务里加一条 `Subagent{task_id, cli{command_id}}` 工具调用，再发带父任务的 `CreateTask`，子任务里调写入、读取、交还控制权三个工具；结束时在父任务里补这条 Subagent 调用的结果 | 【读码】`task.rs:185-208`、`conversation.rs:2947-2999`；【测试】实测可用的事件序列见 7.1 节 |
| **顺序是硬性的**：Subagent 调用必须早于对应的 `CreateTask`。反过来发不报错，但子任务不是 CLI 子代理（子任务的类型在 `CreateTask` 那一刻取定）。没有未完成的 Subagent 调用指向它的子任务，不会被带进下一个请求。补上结果之后子任务算结束，下一个请求只带根任务，重启恢复后仍是已结束的 CLI 子代理 | 【读码】`task.rs:259-264`；【测试】 |
| 三个工具的执行器本身不检查自己在哪个任务里，只按命令 id 找块 | 【读码】`shell_command.rs:414-678` |
| 但"代理监控中"的状态只在收到子任务创建事件时才设置。没有它：没有子代理的覆盖层和"Agent in control / Check now"界面；`TransferShellCommandControlToUser` 的接管返回 `InvalidTakeOver`，这个动作会一直等到命令自己退出 | 【读码】`block/cli_controller.rs:643-704`、`interaction_mode.rs:73-75,420-437` |
| 命令运行中用户追问时，客户端自己先乐观创建一个 CLI 子任务，并发 `CLIAgentUserQuery`（不是普通的 `UserQuery`），里面带着命令 id 和那次命令调用的 `tool_call_id`。服务端在父任务里补上 Subagent 调用再发 `CreateTask`，乐观子任务就升级成正式的（客户端发 `UpgradedTask`，子任务创建事件只有一次）。升级时父任务里找不到那条 Subagent 调用，报 `CLISubagentMissingSubagentCall`，乐观子任务被删掉 | 【读码】`controller.rs:1462-1500,1707-1729`、`convert_to.rs:370-400`、`task.rs:185-208,616-640`；【测试】 |
| 代理监控的界面、交还控制权能否真的接管、`InvalidTakeOver`、2 秒时限的实际表现 | 【未验证】要实机和真实的命令块 |

### 3.4 权限

| 事实 | 依据 |
|---|---|
| 执行配置（命令允许清单、拒绝清单、文件读写、MCP）是本机设置文件里的 `agents.execution_profiles`，不是云对象；没有登录时有可用的默认配置。离线、未登录时能新建、编辑，用同一份设置重新构造后原样读回。**但"这个面板选用哪个配置"不落盘**：面板快照按云对象 id 记活动配置，本机配置没有这个 id，重启后回到默认配置 | 【读码】`settings/ai.rs:1517-1527`、`execution_profiles/profiles.rs:69-108,350-353,1086-1095`、`pane_group/pane/terminal_pane.rs:534-536`；【测试】7.2 节。实机重启【未验证】 |
| 默认配置：命令一律询问（只有允许清单里的自动跑），改文件、读文件和 MCP 由代理决定。拒绝清单内置了 shell 解释器（`bash`、`sh`、`zsh` 等）、`eval`、`exec`、`source`、联网命令（`curl`、`wget`、`ssh`、`scp`、`rsync` 等）和 `rm`。**默认配置的允许清单是空的**：上游有一份预置清单（`cat`、`echo`、`find`、`grep`、`ls`、`which`），但生成默认配置时特意把它排除了 | 【读码】`crates/cloud_object_models/src/ai_execution_profile.rs:313-342,394-420`、`execution_profiles/mod.rs:114-137`。实机的默认配置【未验证】（单元测试里两份清单都是空的） |
| 命令的判定：先拆解命令，查拒绝清单（任何配置下都最先查，"总是允许"下拒绝清单里的命令也要询问）。之后按配置分：**"总是询问"**只看允许清单，命中就自动执行，不看风险标记，也**不看重定向**；**"总是允许"**直接执行；**"由代理决定"**依次看 `is_risky == false`（自动执行）、重定向（询问）、允许清单（自动执行）、`is_read_only`（为真则自动执行，否则询问）。`risk_category` 客户端不看 | 【读码】`blocklist/permissions.rs:912-1030`；【测试】决策表见 7.1 节。`risk_category` 只有读码依据 |
| **陷阱**：协议里的布尔缺省是 false，转换后成了 `is_risky: Some(false)`。在"由代理决定"下，这等于"模型说不危险"，拒绝清单之外的命令全部自动执行（包括带重定向的）。起作用的前提是功能开关 `AgentDecidesCommandExecution` 打开，它在 Sublight 的构建里是开的 | 【读码】`crates/ai/src/agent/action/convert.rs:21-29`、`app/Cargo.toml:560`、`app/src/features.rs:210`；【测试】 |
| 对话的"自动批准"打开时，除拒绝清单外一律自动执行；而且默认连用户的拒绝清单也越过（设置 `auto_approve_bypasses_command_denylist` 默认为真，只有沙箱里不越过）。Sublight 现在把这个按钮的功能开关在离线时强制关闭了（3.6） | 【读码】`permissions.rs:938-970`、`settings/ai.rs:2105`；【测试】 |
| 团队或管理员策略离线时全部为空，由配置说了算 | 【读码】`team_workspace_settings.rs:777-787,911` |

### 3.5 密钥、端点与模型清单

| 事实 | 依据 |
|---|---|
| 密钥存系统钥匙串，端点定义存设置文件（`agents.custom_endpoints`）；端点自带三种协议（OpenAI Chat Completions、OpenAI Responses、Anthropic Messages）和模型列表 | 【读码】`crates/ai/src/api_keys.rs:89-120,659-660,740-830`、`settings/ai.rs:1528-1539` |
| 请求里已经带着可直接用的端点信息：`custom_model_providers` 每项是 `{base_url, api_key, schema, models[{slug, config_key}]}`；所选模型的 id 就是 `config_key` | 【读码】`api_keys.rs:1124-1164`、`llms.rs:2397` |
| **未登录时自定义端点整体不可用**：`is_byo_endpoint_enabled` 对未登录用户直接返回 false，由此模型选择器不列自定义模型、设置里的添加和保存被挡、请求里不带端点。所有调用点都汇到这一个函数，在这里按离线放行，一处就够：放行后模型列表里有自定义模型，选中后请求的模型 id 是它的 `config_key`，请求里带着地址、协议、模型名和密钥 | 【读码】`billing_workspace_settings.rs:184-195`、`llms.rs:1110,1400-1412`、`warp_agent_page.rs:1541-1553,5888-5913`、`api.rs:356-363`；【测试】7.2 节 |
| 放行之后用户在现在的界面上仍然走不到：添加端点的控件只在 `WarpAgent` 设置页，这一页离线时被藏；Agent 面板的模型芯片被外部代理的菜单替换或隐藏；选中了也没用，提示仍被发给外部代理 | 【读码】`offline_ui.rs:17-30`、3.6 节 |
| 端点密钥只在一处进请求（`custom_model_providers_for_request`，唯一调用者是 `RequestParams::new`），而且**所有端点的密钥随每个这样组出的请求附带**，不只是选中的那个。`RequestParams::new` 有两个调用者：Agent 主请求（离线时在 `send_request_input` 开头被拦下，走不到）和被动建议（离线时被动建议关着）。所以放行后离线时没有路径把密钥发出去 | 【读码】`api_keys.rs:1125`、`controller.rs:3267,3394,3522`、`settings/ai.rs:2364`；【测试】7.2 节。没有抓包 |
| 添加端点不会自动选中它；面板的模型选择只决定基础模型，请求里的编码模型仍是 `auto` | 【测试】7.2 节 |
| 直接填服务商密钥（Anthropic、OpenAI 等）另有一道门：未登录即 false，再看 `SoloUserByok`（已在离线时强制关闭） | 【读码】`billing_workspace_settings.rs:169-179` |
| 端点地址校验：只接受 https，拒绝 `localhost`、回环、私有网段、链路本地。"一条不合规整组丢弃"只发生在读设置文件这一层（整组解析失败，之后模型列表和请求里都没有端点）；经添加接口加一条不合规的，只有那一条被拒，已有的保留 | 【读码】`api_keys.rs:371-410,241`、`settings/init.rs:153-181`；【测试】7.2 节。真实设置文件的加载过程【未验证】 |
| 只有端点定义、钥匙串里没有对应密钥的条目，会被模型列表和请求滤掉。所以手改设置文件加不了端点 | 【读码】子代理读出，没有抽查 |
| 客户端**没有模型目录**。模型清单只来自服务端，离线时只剩一个 `auto`（服务端的路由别名）。所以只填服务商密钥是选不到任何模型的；只有自定义端点自带模型名 | 【读码】`llms.rs:733-757,1990-1997,2026` |
| `ApiKeyManager` 对普通密钥和端点不发任何网络请求。密钥变更会发一条遥测事件，Sublight 的遥测配置为空，【推断】不出本机 | 【读码】`api_keys.rs:638-656`、`bin/oss.rs:16-27` |
| 上游的 ChatGPT 订阅、SuperGrok 连接是订阅类 OAuth，功能开关已在离线时强制关闭；AWS、Gemini Enterprise 的凭据换取要团队策略，离线时走不到 | 【读码】`crates/warp_core/src/offline.rs` 的 `DISABLED_FEATURES`、`warp_agent_page.rs:6017,6046` |
| 设置页 `WarpAgent` 里只有"Custom Inference"一块（`ApiKeysWidget`）离线有用，其余多数依赖服务端；这一块自成一体，容易单独拿出来。【推断】 | 【读码】`warp_agent_page.rs:2290-2440,5030,5876` |

### 3.6 引擎的选择（M3 留下的全局开关）

| 事实 | 依据 |
|---|---|
| `local_agent::is_active()` 就是 `is_offline()`，在本分叉恒为真。5 处调用：新对话、追问、`send_request_input` 开头的硬拦截、两处取消路由 | 【读码】`controller/local_agent.rs:51,163,182`、`controller.rs:1457,1661,3394` |
| 对话的驱动类型**不落盘**。恢复出来的对话一律是 `Native`，是全局开关在下一条提示时又把它改回 `ExternalHarness`。唯一按对话记录引擎的地方是 M3 的连接记录文件 | 【读码】`conversation.rs:478-481,742-746`、`external_harness.rs:328`、`acp/local_link.rs:285-341`；`crates/persistence/src/model.rs` 里没有驱动字段 |
| 因为"离线就等于外部代理在回答"而隐藏或改变行为的地方，有二十多处 `is_offline()` 判断和 `offline_ui.rs` 里的若干清单（斜杠命令、分叉入口、附件、规则、执行配置一栏、代码审查的"发给 Agent"等），另有 5 个按"上游自己的 Agent 才有"强制关闭的功能开关（进程级，没法按对话） | 【读码】清单见本轮盘点，要点在第 5 节 U4；`crates/warp_core/src/offline.rs:109-115` |
| 交互式差异审阅的接受、编辑按钮已经是按对话判断的（`executes_tool_calls_locally()`），Native 对话自动就有 | 【读码】`block.rs:2782,3284` |
| 模型芯片的替换是全有或全无：有代理通告的菜单就整个换掉，上游的模型项不会并进来 | 【读码】`profile_model_selector.rs:740,975`、`local_agent.rs:62` |
| [ai-gate-audit.md](ai-gate-audit.md) 的判定表（197 行）里，凡是以"本地代理只收纯文本"为理由的判定都要重审 | 【读码】`ai-gate-audit.md:12,24,86,88` 及第 5 节 |

### 3.7 压缩

| 事实 | 依据 |
|---|---|
| 上游"用摘要替换历史"的做法是服务端发 `MoveMessagesToNewTask`，把一段消息挪进一个新任务，原处换成一条摘要子代理调用及其结果；消息数必须精确匹配 | 【读码】`conversation.rs:3552-3601`、`task.rs:849-901` |
| 对应的功能开关 `SummarizationViaMessageReplacement` 只在 dogfood 清单里；发布构建要 cargo 特性 `summarization_via_message_replacement`，它不在默认特性里。Sublight 的构建里是关的 | 【读码】`crates/warp_features/src/lib.rs:1079`、`app/Cargo.toml:994` |
| 客户端这条路径有几处单元测试（挪动后的请求记录、恢复、回退），所以不是没人走过的代码；但它在 Sublight 的构建里从没开过 | 【读码】`request_metadata_tests.rs:800-960`、`task_tests.rs:374`、`history_model_tests.rs:5080-5090` |
| `/compact` 发的是 `SummarizeConversation` 输入；上下文占用显示读 `StreamFinished.conversation_usage_metadata.context_window_usage` | 【读码】`convert_to.rs:200`、`conversation.rs:2499-2532` |

## 4. 对最初方案的修正

改方向时依据的方案里，下面这些论断读码后不成立或只对了一半。这一节是给以后回看的人看的：方案的结论（接缝在哪、哪些东西能复用）大体站得住，但工作量被低估了。

| 方案的说法 | 实际 |
|---|---|
| "本地 harness 每次调用只需完成单次流式请求加事件翻译" | 对普通回合成立。长时间运行的命令不成立：那是服务端编排的子任务（3.3），harness 要么自己发子任务那套事件并为子任务单独跑一轮模型调用，要么改客户端 |
| "上游执行器、权限、终端视图几乎一行不用改" | 执行器和权限确实不用改。但未登录时自定义端点整体被挡（3.5），引擎选择是全局的且不落盘（3.6），这两处都要动上游文件 |
| "打通模型选择器双轨切换"放在第一阶段，当作一个小项 | 涉及二十多处门槛、5 个进程级功能开关、一张 197 行的判定表重审，还要新增按对话落盘的引擎字段。是第一阶段里最大的一块，见 U4 |
| "直连模型来自用户配好的 Provider Key / Custom Endpoints" | 只有自定义端点能直接用。服务商密钥没有对应的模型清单（3.5），要么自带一份模型目录，要么不做 |
| "移除 localhost 限制"是两处小改之一 | 还有 https 的硬性要求，以及"一条不合规整组丢弃"的行为；放开 http 是一个安全上的决定，见 U7 |
| "思考签名等私有元数据用一张按消息 id 索引的本地侧表" | 不需要。每条消息有客户端原样往返并落盘的不透明字段（3.1） |
| "用上游已有的 `SummarizationViaMessageReplacement` 折叠历史" | 机制存在，也有单元测试，但在本分叉的构建里是关的，要另开 cargo 特性（3.7） |
| "`ApplyFileDiffs` 匹配失败时把失败原因回传给模型"列为要做的内功 | 上游已经做了（3.2） |
| "`RunShellCommand` 带 `is_read_only`、`is_risky` 提示供权限系统判断" | 要小心：缺省值恰好是"不危险"，在"由代理决定"的配置下会自动执行（3.4）。用什么模型来给这两个值、给不给，是一个决定，见 U6 |
| "SSH 面板天然可用" | 工具清单确实只剩命令和搜索，方向对。但长命令在远程面板同样要子任务那一套；`Grep` 在远程面板、命令在 SSH 会话里的执行都【未验证】 |
| "把 `request.mcp_context` 里已连上的本地 MCP 服务器工具暴露给模型" | `mcp_context` 的组装在 `agent/api.rs:268`。离线下它里面有没有配置文件里的服务器及其工具清单，【未验证】（M3 记过：设置页安装的 MCP 服务器是云对象，离线下建不出来） |
| "覆盖众多提供 Anthropic 兼容接口的 Coding Plan" | 没有任何条款核查。这类套餐常限定只能在指定的编码工具里用，与"不借用其他工具的额度"是同一类封号风险，见 U9 |

## 5. 已定（2026-12-04，用户决定）

方向：

- M4 改为自为 harness。宿主工具搁置，不再投入；PR #15 关闭，其中的第二轮实测收进 opencode-acp.md。
- M3 的外部代理保留为第二种引擎，用途是让想沿用已有代理客户端的用户继续用。
- **自为 harness 的凭据只来自用户在 Sublight 设置页里自己填的 API Key 或端点。** 不读取、不借用任何其他代理工具的令牌或登录态，不做订阅类 OAuth 登录。理由：借用别的工具的额度可能违反服务商的用户协议，导致用户被封号。红线 C5 据此改写，见 [compliance.md](compliance.md)。
- 系统提示、工具说明、压缩等 harness 细节，**以 OpenCode 的开源实现为参考，读它的做法，自己写**。不取用它的代码，也不照搬它的提示文本。见第 8 节。
- 规划阶段只改文档，不动代码。

下面七项原是未决事项，用户同意按读码后的倾向定下。它们都只有读码依据，第 7 节的验证如果推翻了前提，要回来重定。

- **U1 长时间运行的命令：先不做接管，再照上游的做法补上。** 第一版里命令超过 2 秒只返回快照，模型只能等和读，不能写输入、不能交还控制权，交互式命令（等密码、REPL）用不了。之后单列一步：harness 照上游发子任务事件（父任务里的 Subagent 调用、带父任务的 `CreateTask`、结束时补结果），并为子任务单独跑模型调用、用另一份提示；命令运行中的追问（`CLIAgentUserQuery`）在这一步一并处理。不改客户端让根任务进入"代理监控"状态，因为那要动 `interaction_mode.rs`、`cli_controller.rs`、`controller.rs` 这几个上游改动频繁的文件。
- **U2 M4 的验收范围：** 本机面板里用一个自定义端点完成读、改、跑的多步回合，含长命令接管，重启后能续。对应第 10 节的第 0–3 步。压缩、第二种协议、MCP 工具、远程（SSH）面板、按对话选引擎各自单列，不算 M4。
- **U3 先做 OpenAI Chat Completions。** 覆盖面最广，本地模型测试不花钱。
- **U4 双引擎先用全局设置切换**（"Agent 引擎：直连模型 / 外部代理"），按对话选引擎后移单列。届时引擎记录落在应用状态目录下的旁路文件（仿 M3 的连接记录），不动数据库结构；对话建立后不能换引擎。余下没定的见第 6 节。
- **U5 第一版只支持自定义端点**：用户自己填地址、协议、模型名、密钥。不带模型目录，不做"只填服务商密钥"。可以给几个常见服务商的地址预设，作为填表的便利。
- **U6 风险标记不信模型的自报。** harness 发出的命令一律 `is_risky: true, is_read_only: false`，等于只按允许清单和拒绝清单判定。"缺省值不能落成不危险"是硬性验收项。
- **U7 端点地址：回环和私有网段允许 http，其余仍要求 https。** 非 https 的端点在设置里给出提示。同时改掉"一条不合规，整组端点被丢弃"。

## 6. 悬而未决的决策

每一项都需要用户定。"倾向"是读码之后的判断，不是决定。U1–U7 已定，见第 5 节；编号沿用。

**U4 的余项。** 全局设置的默认值是哪个引擎（没配端点时怎么办：默认外部代理，还是提示去配端点）；已有的 M3 对话在切到"直连模型"之后还能不能续聊（倾向：有连接记录的对话仍走外部代理，不受全局设置影响，否则它会带着外部代理写的历史去问另一个模型）。

**U8 压缩怎么做。**
- 甲：打开上游的特性开关，harness 发 `MoveMessagesToNewTask`。界面有上游的呈现，上游有单元测试，但这条路径在本分叉的构建里从没开过，消息数要精确匹配，出错时同批动作都被跳过。
- 乙：压缩只发生在 harness 里。客户端的历史保持完整，harness 在拼模型请求时用"摘要加最近一段"代替前面的历史，摘要存在任务的不透明字段里。不依赖上游那条路径；代价是界面上看不到"已压缩"，`/compact` 要另接。
- 还缺：自定义端点的上下文窗口大小从哪来（执行配置里有 `context_window_limit` 一项，请求里对应 `base_model_context_window_limit`；端点定义里有没有，没有查）；本地端点不返回用量时怎么估。
- 倾向：乙先行。OpenCode 的压缩做法（摘要的结构、保留最近一段原文）可以参考（第 8 节）。

**U9 对"套餐类"端点的态度。** 一些服务商的编码套餐发的是 API Key，但条款限定只能在指定工具里用。Sublight 不会去读别的工具的令牌（已定），但用户可能把这类 Key 填进自定义端点。甲：文档里明确写"是否允许在第三方客户端使用由用户自己向服务商确认"，不宣传对任何套餐的支持。乙：再进一步，对已知只限定工具使用的端点地址给提示。倾向：甲。同时：harness 发请求时用自己的 User-Agent，不伪装成任何其他工具。

**U10 harness 的代码放哪。** 甲：新 crate，接口是"协议请求进、协议事件流出"，接缝在 `impl.rs:152`。乙：`app/src/ai/` 下的新模块，接缝在函数入口，直接拿 `RequestParams`。倾向：甲（可单测、依赖少、上游文件里只多一个分支）。许可证上两种都在 AGPL 的应用侧，不进 MIT 的两个 crate。

**U11 第一版支持哪些输入类型。** 请求的输入不止用户提问：还有 `ResumeConversation`、`InitProjectRules`、`CodeReview`、`SummarizeConversation`、`InvokeSkill`、`GeneratePassiveSuggestions`、`AutoCodeDiffQuery`、`CLIAgentUserQuery` 等（`request.proto` 的 `Input`）。哪些第一版就支持，其余在哪一层拦掉（入口隐藏，还是 harness 返回明确的错误）。倾向：第一版只做用户提问和工具结果，其余入口保持隐藏；harness 对不认识的输入返回明确的错误，不静默。第 0 步之后要补一条：`ResumeConversation` 和"同一个请求重发"不是可选的，流中断后客户端会自己发（3.1）。要定的是 harness 怎么对待它们。【读码】`server/server_api.rs:326-349`、`response_stream.rs:186-213`：harness 报出的错误里，只有 4xx 状态（408、429 除外）不算可恢复，其余（5xx、传输错误、其他）都会触发客户端的重发或续接。所以 harness 可以借客户端这套机制做重试而不必自己再写一层，但要做到两点：同一个请求重发时结果正确（harness 无状态，历史都在请求里，【推断】自然成立）；续接请求要么实现，要么保证发过 `ClientActions` 之后的失败都报成不可恢复的错误。另有一个坑：还没发过 `ClientActions` 就失败、且系统判断当前没有网络时，客户端会一直等到联网才重发；断网用本机模型时，一次本机端点的失败可能因此卡住不报错【推断，未验证】。

**U12 第一版露出哪些设置。** `WarpAgent` 页里只要"Custom Inference"一块；`AgentProfiles` 页（权限）整页露出还是只露本机生效的几项。倾向：把端点设置单独成页或成节，不把整个 `WarpAgent` 页放出来；权限页整页露出前先实机走一遍，确认没有依赖服务端的控件。第 0 步读码的补充：`AgentProfiles` 页离线时会渲染用量与升级入口（依赖服务端），配置编辑器窗格有一个升级页脚；所以权限页不能原样露出，要么藏掉这些控件，要么只露编辑器窗格。

**U13 M3 遗留问题的处理次序。** 外部代理保留，所以这些仍然要修：拒绝权限请求后会话不收尾（PR #15 第二轮实测，6/6，没有用应用实机复核）、放开会话时不收尾子会话、提示返回后的活动没有处理、`/init` 与 `/review` 看起来没反应、结束代理时进程组够不着 `opencode serve`。要定：是在 M4 之前修、与 M4 并行，还是等双引擎做完再说；各自要不要开 issue。这五条已开 issue #16–#20（2026-12-04），本机另有工作树在各自的分支上处理其中几条，与 M4 并行。余下要定的只有：它们的修复是否作为 M4 第 1 步"引擎设为外部代理时 M3 的验收场景照旧通过"的前提。

**U15 面板选用的权限配置重启后不保留（第 0 步发现）。** 本机配置没有云对象 id，面板快照记不下来（3.4）。甲：接受，第一版只有默认配置真正好用，文档里写明。乙：让快照改记本机配置 id（要动 `terminal_pane.rs` 和快照结构，上游文件）。倾向：甲，第一版不鼓励多配置。

**U14 提示的写法。** 提示是自己写的（第 5 节），还有几处没定：提示里怎么称呼自己（"Sublight"还是不提产品名）；要不要像 OpenCode 那样按模型分几份提示（倾向：第一版只写一份，实测出某类模型明显用不好时再分）；参考 OpenCode 时看哪个版本（倾向：看发布标签而不是开发分支的头，并记下看的是哪个版本，以后回看方便）。

## 7. 动工前要先验证的假设（第 0 步）

沿用 M3、M4 的做法：先实测，再写代码。下面每一条现在都只有读码或推断，没有跑过。

| 编号 | 要验证的 | 怎么验 | 现在的依据 |
|---|---|---|---|
| V1 | 3.1 的事件契约是完整的：照着发，界面、落盘、重启恢复、下一个请求的历史都对 | 在接缝处放一个不调模型的桩，按固定剧本发事件：一轮纯文本、一轮带一个命令工具调用和它的结果、重启后续聊 | **单元测试已验**（7.1）：落盘、恢复、下一个请求的历史都对。界面没看 |
| V2 | 子任务事件的顺序（U1 甲的前提） | 桩里发 Subagent 调用、`CreateTask`、子任务里的读写调用、结束结果；看代理监控界面、交还控制权、命令运行中追问 | **单元测试验了一半**（7.1）：事件顺序和数据模型对。代理监控界面、接管与交还没验 |
| V3 | 放开 `is_byo_endpoint_enabled` 之后，自定义端点能添加、出现在模型芯片里、请求里带着地址和密钥 | 改这一处后实机添加一个端点，在桩里打印请求（密钥打码） | **单元测试验了一半**（7.2）：模型列表和请求对。设置页的添加流程、模型芯片、系统钥匙串没验，而且现在的界面走不到入口 |
| V4 | 执行配置在离线、未登录时能新建、编辑，重启后还在 | 露出 `AgentProfiles` 页实机操作 | **单元测试已验**（7.2）：新建、编辑、读回都对；面板选用哪个配置不保留。设置页没看 |
| V5 | 缺省的风险标记在各种配置下的实际行为，尤其"由代理决定" | 桩里发不同标记的命令，逐种配置看是否询问 | **单元测试已验**（7.1）：判定函数的结果。询问弹窗没看 |
| V6 | 两个协议的流式细节：并行工具调用、思考块及其签名经不透明字段往返、用量字段、取消时连接是否真的断开 | 对真实端点的最小探针（仿 `acp_probe` 写一个），至少一个云端、一个本地 | 没有 |
| V7 | 远程（SSH）面板里：命令在远端会话执行、`Grep` 可用、`ReadFiles` / `ApplyFileDiffs` 确实没有声明 | 桩加一个 SSH 面板 | 读码，注释 |
| V8 | 离线下 `mcp_context` 的内容：配置文件里的 MCP 服务器及其工具在不在 | 配一个 stdio 服务器，桩里打印请求 | 没有 |
| V9 | 提示对长命令那套工具的遵从：模型会不会等、读、写、交还 | 至少两种模型各若干回合，其中一种是本地模型 | 没有；OpenCode 的提示里没有对应内容 |
| V10 | 密钥变更的遥测事件、harness 的请求之外没有新的出口 | `check_egress` 加端点白名单后跑；发布前仍要系统级抓包 | 推断 |

V1、V3、V5 最便宜，也最能决定方案立不立得住，应该最先做。

### 7.1 第 0 步的结果：V1、V2、V5（2026-12-05，单元测试）

做法：4 个测试文件共 28 个测试，按固定剧本把事件喂给 Native 驱动下客户端真实的处理路径（`ResponseStream` → `BlocklistAIController::handle_response_stream_event` → `BlocklistAIHistoryModel::apply_client_actions` → `AIConversation::apply_client_action`），响应流是假的，不联网。没有改产品代码。

留在仓库里的两个（harness 要依赖、上游自己的测试又没有从这个角度钉住的行为；同步上游后它们失败，就是契约变了）：

- `app/src/ai/blocklist/controller_native_harness_tests.rs`（16 个）：事件契约、落盘与恢复、子任务序列。以后写 harness 时，这里的固定剧本就是它该发的事件
- `app/src/ai/blocklist/permissions_native_harness_tests.rs`（4 个）：命令的自动执行判定。U6 的安全前提靠它钉住

验证完就移除的两个（回答的是一次性的问题，上游已有相近的测试；文件在提交 `b8522bbf` 里）：

- `app/src/ai/blocklist/controller/response_stream_native_harness_tests.rs`（4 个）：流不以 `StreamFinished` 结尾时的三种情况。上游的 `response_stream_tests.rs` 已覆盖重发与续接的判定
- `app/src/ai/agent/api/native_harness_request_input_tests.rs`（4 个）：命令结果、快照、运行中追问在请求里的形状。上游的 `convert_to_tests.rs` 已覆盖转换

运行留下的测试：`WARP_SHELL_PATH=/bin/zsh cargo nextest run --workspace --no-fail-fast -E 'not package(integration) and test(native_harness)'`（过滤条件还会带上一个同名的上游测试）。

**这些测试没有覆盖的**：测试跑在非离线模式下（单元测试的默认），不是 Sublight 实际运行的离线模式；没有界面；默认的允许清单和拒绝清单在单元测试里是空的；判定函数之后的询问弹窗没有走到。所以"实机上看起来对"仍是【未验证】。

**结论对已定事项的影响：**

- U6（风险标记一律 `is_risky: true, is_read_only: false`）站得住：这组标记在"由代理决定"下的结果是只按重定向和允许清单判定，其余询问。不这样做的后果也确认了：缺省标记下拒绝清单之外的命令全部自动执行。
- U1 的后一步（harness 照上游发子任务事件）在数据模型上走得通，不用改客户端。界面部分仍要实机验。
- 事件契约没有发现要改客户端才能满足的地方。但出错的代价比原先以为的大：几种顺序错误会删掉任务或让客户端 panic，而且只记日志、界面无提示（3.1）。harness 发事件的顺序要用测试钉死，不能靠客户端报错来发现。

**V2 实测可用的事件序列**（id 是测试里用的）：

1. 请求 1：`StreamInit` → `CreateTask(root)` → `AddMessagesToTask(root, [用户提问, RunShellCommand 调用 call-1])` → `StreamFinished`。
2. 客户端 2 秒后把快照作为 call-1 的工具结果发回。
3. 请求 2：`StreamInit` → `AddMessagesToTask(root, [回写的快照结果, Subagent{task_id: cli-1, cli{command_id}} 调用 sub-call-1])` → `CreateTask(cli-1, 父任务 root)` → `AddMessagesToTask(cli-1, [子任务里的工具调用])` → `StreamFinished`。此后下一个请求带 `[cli-1, root]` 两个任务。
4. 结束：`AddMessagesToTask(cli-1, [输出])` → `AddMessagesToTask(root, [sub-call-1 的结果])`。此后下一个请求只带 root。

命令运行中追问：客户端发 `CLIAgentUserQuery`（目标是它乐观创建的子任务）→ harness 在 root 里加 Subagent 调用，再发 `CreateTask(cli-9, 父任务 root)` → 乐观子任务升级为 cli-9。

**V5 的决策表**（功能开关 `AgentDecidesCommandExecution` 打开，即 Sublight 构建的实际状态；标记写作 is_risky / is_read_only）：

| 配置 | 清单之外的命令 | 允许清单里的命令 | 拒绝清单里的命令 |
|---|---|---|---|
| 总是允许 | 自动执行 | 自动执行 | 询问 |
| 总是询问 | 询问 | 自动执行（带重定向也是） | 询问 |
| 由代理决定 | `is_risky` 为 false（**含缺省**）或 `is_read_only` 为 true 时自动执行，否则询问 | 自动执行；`is_risky` 为 true 且带重定向时询问 | 询问 |

对话的"自动批准"打开时，以上全部变成自动执行，包括拒绝清单里的命令。

### 7.2 第 0 步的结果：V3、V4（2026-12-05，单元测试）

做法：2 个测试文件共 12 个测试，在离线、未登录的状态下跑（`override_offline(true)`，清掉登录用户）。钥匙串用测试里的内存替身，没有碰系统钥匙串；密钥和地址是假的，不发请求。

- `app/src/ai/blocklist/controller_native_harness_custom_endpoint_tests.rs`（10 个，留在仓库里）：端点门槛、模型列表、请求内容、地址校验、设置往返、离线时的拦截。它覆盖下面那处产品代码改动，以及"离线时带密钥的请求出不去"
- `app/src/ai/execution_profiles/profiles_native_harness_tests.rs`（2 个，验证完已移除，文件在提交 `b8522bbf` 里）：默认配置的内容；新建、编辑、切换、重新构造。上游的 `profiles_tests.rs` 已覆盖未登录时的默认配置和编辑落盘

**为此改了一处产品代码**：`app/src/workspaces/user_workspaces/billing_workspace_settings.rs` 的 `is_byo_endpoint_enabled`，离线时跳过"未登录即 false"的判断，后面的工作区策略检查保留。写法与本分叉已有的 `AISettings::is_any_ai_enabled` 的离线分支一致。它本身不带来任何外发，现在的界面上也没有可见的变化（入口都被藏着）。门关着的基线是用"在线、未登录"测的，走的是改动前离线时走的同一个分支；改动前的代码没有单独实测。

**结论对后面步骤的影响：**

- 第 1 步里"未登录时放开自定义端点"这一项只要这一处改动。真正的工作量在入口：端点设置页被藏、模型芯片被外部代理的菜单占着、提示被全局开关送给外部代理（U4、U12）。
- **接缝处要守住一条**：放行之后，所有端点的密钥随每个 `RequestParams` 附带。harness 接入时，带着密钥的请求只能交给 harness，不能再流到 `generate_multi_agent_output` 的服务端分支；harness 自己只把选中端点的密钥发给那个端点。这一条要有测试。
- harness 只看请求里的基础模型；编码模型等其它几个模型字段离线时是 `auto`，不能拿来用。
- U7（地址限制）要改的范围清楚了：校验函数本身，加上读设置文件时"一条不合规整组失败"；添加接口已经是逐条拒绝。
- 权限配置可用，但多配置在重启后不保留面板的选择（U15）；权限页不能原样露出（U12）。

**默认配置的实际内容**（离线、未登录，【测试】）：命令总是询问，改文件、读文件、MCP 由代理决定，写入终端总是询问，向用户提问总是询问，启动子代理总是询问，计算机操作从不，联网搜索开，没有指定模型和上下文窗口，命令允许清单空。拒绝清单等于预置拒绝清单（单元测试构建里预置清单被编译成空的，具体条目只有读码依据，见 3.4）。首次新建或编辑之前，设置里没有 `agents.execution_profiles`，默认配置是从旧设置在内存里生成的；第一次改动时整组写进设置。

**没有验到的**：设置页里添加和保存端点的流程（含系统钥匙串的读写）；经典输入栏的模型芯片离线时是否显示；真实设置文件里有一条不合规端点时的加载过程和错误横幅；发布构建里默认拒绝清单的实际条目；露出权限页后各控件离线时的表现；没有抓包确认密钥不外发。

## 8. 参考 OpenCode 的做法

OpenCode 是一个成熟的开源 harness。这里的"从 OpenCode 起步"指的是**读它怎么做，再自己写**：不复制它的代码，不照搬它的提示文本。所以不涉及取用许可证下的内容，`NOTICE` 和依赖许可证清单不用为此改动；要守的规矩只有一条，自己写的提示和说明不逐句照抄它的。

本轮看的是 `anomalyco/opencode`（原 `sst/opencode`）开发分支 `3809c867`（2026-12-04）；最新发布是 v2.4.5，本机装的是 2.4.2。

读到的情况：
- 基础系统提示很短（`packages/core/src/session/runner/prompt/system.txt`，16 行），按模型另有几份覆盖或追加（`packages/core/src/plugin/system-prompt/` 下的 `anthropic.txt`、`gpt.txt`、`meta.txt` 等）。本轮读了其中 4 份，另 3 份没读。
- 提示与它自己的 harness 绑得很紧：`<system-update>`、`<background-result>`、commentary 通道这些概念 Sublight 没有；工具指引是按它的工具名和参数写的（`edit` 的 `oldString` / `newString` / `replaceAll`，`shell` 的"超时后转后台、完成时通知"）。
- 工具说明不在文本文件里，写在各工具的 TypeScript 定义中（`packages/core/src/tool/plugin/*.ts`）。压缩在 `packages/core/src/session/compaction.ts`（1300 多行）。还有工具输入修复（`plugin/tool-input-repair.ts`）和思考签名的兼容处理（`session/thinking-signature.ts`）。

哪些做法值得参考，哪些参考不上：

| 方面 | 参考价值 | 说明 |
|---|---|---|
| 系统提示的组织：一份很短的基础提示，工具指引按"这次会话实际有哪些工具"拼进去，按模型再覆盖或追加 | 高 | 短提示加按需拼接，比一份大而全的提示好维护 |
| 通用行为该写哪些话（沟通方式、在代码库里工作的规矩、破坏性操作、如实与验证、何时并行调工具） | 高 | 看它覆盖了哪些话题、各写到多细，自己按 Sublight 的情况写 |
| 不同模型为什么要不同的提示 | 中 | 是经验的来源；第一版是否分，见 U14 |
| 压缩：何时触发、摘要的结构、摘要旁边保留多少最近的原文、在后台预先生成摘要 | 高 | 与工具无关，做法可以整体借鉴（U8） |
| 改文件的约束怎么对模型讲（要求唯一匹配、先读后改、匹配失败怎么提示） | 中 | Sublight 的工具形状由上游协议定死（`ApplyFileDiffs` 是 search/replace，`ReadFiles` 带行范围），匹配与失败说明上游客户端已有；能参考的是怎么把约束讲清楚 |
| 命令工具 | 低 | 两边的模型不同：它是超时转后台，Sublight 是 2 秒快照加子任务接管。这一段没有可参考的，要自己设计并实测（V9） |
| 模型输出的工具参数不合 schema 时怎么修复；各服务商的怪癖（思考签名何时必须回传等） | 中 | 知道有哪些坑，比知道它怎么写的更有用 |
| 认证（订阅登录、别的工具的令牌） | **不参考** | 已定的红线 |

## 9. 合规

- **C5 改写**（[compliance.md](compliance.md)）：允许用户在 Sublight 的设置里填自己的模型 API Key 或端点，存系统钥匙串，只发给用户配置的那个端点；不读取、不借用其他代理工具的凭据，不做订阅类 OAuth。
- **C4 不变**：不向 `*.warp.dev` 发请求。新增的出口只有用户显式配置的模型端点。`check_egress` 现在断言"应用没有任何非回环连接"，要加"用户配置的端点"白名单，否则有 harness 的回合必然失败。
- **密钥不进日志**：harness 的请求日志、错误信息、桩的打印都要打码，作为验收项。
- **脱敏**：上游的密钥脱敏在组请求之前执行（`impl.rs:56`），接缝选在它之后，所以保留。它只处理本次输入，不处理历史里已有的内容（上游行为，【读码】）。
- **User-Agent**：用 Sublight 自己的，不伪装。

## 10. 步骤与验收

M4 是第 0–3 步（U2）。第 4 步起各自单列，次序没有定。

| 步骤 | 内容 | 验收 |
|---|---|---|
| 0 | 第 7 节的技术验证 | V1–V5 有结论并记进本文件；结论与第 5 节的前提矛盾时先回来重定 |
| 1 | 最小对话闭环：未登录时放开自定义端点；地址限制按 U7 放开；端点设置可达；harness 支持 OpenAI Chat Completions，只做纯文本；引擎的全局设置 | 配一个端点，在 Agent 面板完成多轮流式对话；Stop 能取消且连接断开；重启后历史在、能续聊；引擎设为外部代理时 M3 的验收场景照旧通过；密钥不出现在日志里 |
| 2 | 工具：命令（超过 2 秒只返回快照，不接管）、读文件、改文件、搜索、向用户提问；权限页可达 | 命令是面板里的原生命令块；改文件走原生差异审阅，接受和拒绝都对；默认配置下命令先问；在"由代理决定"的配置下命令也不会因缺省标记而自动执行；工具结果重启后还在 |
| 3 | 长时间运行的命令：harness 发子任务事件，子任务用自己的提示 | 开发服务器、等输入的命令能被代理读、写；用户能接管并交还；命令运行中追问不出错 |
| 4 起，单列 | Anthropic Messages 与 OpenAI Responses；思考内容及其往返；缓存断点；项目规则注入 | 各用一个真实端点跑通第 2、3 步的场景；规则文件的内容进了模型的上下文 |
| | 压缩（按 U8 的结论）；大输出的截断 | 长对话不因超出上下文而失败；压缩后模型仍知道前面做了什么 |
| | MCP 工具 | 配置文件里的 MCP 服务器只起一份进程，调用前按权限配置询问 |
| | 远程（SSH）面板 | SSH 面板里完成读、改、跑的一轮（远程面板的读写文件走什么工具，到这一步再定） |
| | 按对话选引擎 | 两种引擎的对话并存，重启后各自沿用自己的引擎 |

## 11. 与 M3 外部代理的关系

- M3 的代码不回滚。它的入口从"离线即启用"改成"引擎设为外部代理才启用"（U4）。
- 外部代理固有的问题（见 host-tools.md 第 6、9 节和 progress.md 的 M3 遗留）继续存在，在用外部代理的对话里照旧。处理次序见 U13。
- 让外部代理用上面板终端这件事不再做。以后如果要做，先看 ACP 标准的 `terminal/*` 方法在各代理里的支持情况，再回头看 host-tools.md。
