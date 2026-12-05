# OpenCode 的 ACP 线上行为（实测记录）

M3 的本地 Agent 后端按这里记录的形状实现。样本用 `script/sublight/acp_probe` 录制，路径和模型清单做了删减。OpenCode 升级后重录一遍并更新本文件。

- 录制日期：2026-12-01 起，各节标有自己的日期
- 版本：OpenCode 2.4.2（`opencode acp`），macOS arm64。2026-12-04 的实测期间，本机的后台服务是桌面版自带的 2.4.4
- 重录命令见文末

## 结论

| 项目 | 实测结果 | 对实现的影响 |
|---|---|---|
| 协议版本 | 1 | 与客户端的 `PROTOCOL_VERSION` 一致 |
| 会话续接 | `loadSession: true`，`sessionCapabilities.resume` 存在 | 重启后用 `session/resume` 续接 |
| 回合中追问 | `_meta.steering.supported: true`；回合进行中发 `_session/steering` 立即应答 `{"outcome":"injected"}`，下一步才采纳 | `TurnDriver` 走 `_session/steering`，不必先取消；回显另起一段，见下文 |
| MCP | `http: true`，`sse: false` | 只透传 stdio 和 Streamable HTTP 服务器；URL 服务器属于哪种以应用连接时协商出的传输为准，旧版 SSE 服务器以 `type: "sse"` 透传，只交给宣布 `sse: true` 的代理；按代理宣布的能力决定，不按代理名字 |
| 会话带上连不上的 MCP 服务器 | `session/new` 带一个命令不存在的 stdio 服务器和一个连接被拒的 http 服务器：1.2 秒正常应答（不带时约 0.5 秒），没有通知也没有错误，随后的提示照常作答（2026-12-02） | 透传的服务器坏了不影响会话，只是在 OpenCode 里用不了 |
| 提示能力 | `embeddedContext`、`image` | 文本附件可内嵌；图片留待后续 |
| 认证方式 | 一项：`opencode-login`，说明为 "Run `opencode auth login` in the terminal" | 登录提示沿用这句话，应用不代办 |
| 未登录时发提示 | **不报错**。回落到自带的免费模型正常作答 | 不做登录预检；认证错误只是边缘情况 |
| 模型、推理强度、模式 | 都在 `session/new` 的 `configOptions` 里，类别为 `model`、`thought_level`、`mode`，每项带 `name`、`currentValue`；模型清单不分组（实测 117 项，值形如 `provider/model`） | 模型选择器读这里。客户端在代理的输出上直接解析 `configOptions`（`local_options.rs`），不改 `AcpAdvertisedSetting` |
| 配置变化 | `config_option_update` 带完整的 `configOptions`，整张替换。录到的一次在未登录时回合开头发出（回落到免费模型）；`session/set_config_option` 之后不发 | 应答和通知都当作"代理宣布了设置"处理 |
| 改设置 | `session/set_config_option {sessionId, configId, value}` 约 20 ms 应答 `{configOptions}`（完整清单）；换模型后推理强度的选项随之变化（7 项变 4 项）。不认识的值回 `-32602`，`"Invalid params: model not found: <value>"` | 选项按类别找 `configId`；只发会话宣布过的值 |
| 设置归谁 | 属于会话：OpenCode 自己保存，进程退出后 `session/resume`、`session/load` 都带回会话的值，不需要先发提示。新会话总从 OpenCode 自己的默认值开始，不受别的会话改动影响 | 应用不保存设置值；没有会话时用户的选择暂存，等会话打开后、第一次提示前发出 |
| 回合中改设置 | 立即接受，回合剩下的步骤就用新模型 | 选择随时发出，不等回合结束 |
| stdin 关闭 | 进程以 0 退出 | 应用退出时不会留下孤儿进程 |
| 工具调用的宣布 | 录到的四个工具（shell、read、edit、write）都先发 `tool_call`，`title` 为工具名、`rawInput` 为空（命令只带 `cwd`），下一条 `tool_call_update`（in_progress）才带输入；in_progress 有时连发两次 | 本地路径在连接前按行改写（`local_tool_calls.rs`）：宣布扣到输入已知再整条发出 |
| 命令的权限请求 | `tool_call`（pending，无命令）→ `tool_call_update`（in_progress，带命令）→ `session/request_permission` | 请求到达时命令已知；请求体自带标题和 `rawInput.command` |
| 修改文件的权限请求 | 请求体的 `content` 带完整差异（`oldText`、`newText`） | 确认框可以直接显示差异 |
| 权限选项 | `once`（allow_once）、`always`（allow_always）、`reject`（reject_once） | 没有 reject_always |
| 拒绝权限请求之后 | 该工具调用收到 `failed`（"The user declined this tool call"），随后 `session/prompt` 以 `stopReason: "cancelled"` 返回 | 拒绝即结束这一回合，对话显示为已取消；用户再发消息才继续 |
| 回合怎样才算收尾 | 只有 `session/cancel` 和正常结束会在 OpenCode 的会话记录里写下空闲标记。选择 `reject`、回合中关闭 stdin、回合中杀进程都不会，会话停在"进行中" | 见下文"未收尾的回合会被后台服务接着执行" |
| `session/cancel` 的应答 | 命令运行中或权限请求待答时发出，`session/prompt` 在 21–34 ms 内以 `stopReason: "cancelled"` 返回（5 次）；待答的工具调用收到 `failed` | 放手一个回合中的会话时等应答，上限 1 秒 |
| 续接不存在的会话 | `session/resume` 回错误 `-32602`，`"Invalid params: session not found: <id>"`，`data: {sessionId}` | 任何 JSON-RPC 错误都回落到 `session/new`，覆盖这一形状 |
| 续接成功 | 应答只有 `configOptions`，不带 `sessionId`；不改变会话的 `updatedAt` | 会话号沿用请求里的 |
| `session/list` | 见下文"会话清单、重放与关闭" | 用 `updatedAt` 判断会话是否在应用外被续写；应用开始的回合之后还没读到清单（回合中退出、回合中丢下会话）时不作判断，因为那个回合自己可能改了 `updatedAt` |
| `session/close` | 应答 `{}`；会话仍在库里，仍可列出、可续接；不写空闲标记 | 不能代替 `session/cancel` |
| 修改文件（edit 工具） | 差异内容只出现在权限请求和 `completed` 通知里，宣布和 in_progress 时没有 | 映射器要能处理迟到的差异 |
| 新建文件（write 工具） | 全程没有差异内容，`rawInput` 为 `{path, content}`；在 `edit: ask` 下也没有发权限请求 | 按现状会渲染成通用工具调用，需要归一化成差异 |
| 读文件（read 工具） | `rawInput` 为 `{path}`（相对路径），`locations` 带绝对路径；结果是带行号的文本 | 扣到 in_progress 后宣布为读文件 |
| 斜杠命令 | `available_commands_update` 列出 `init`、`review`、`goal`、`automation`、`compact`；提示文本以 `/compact` 开头时执行自己的压缩，回 `session_info_update`（`_meta."opencode/compaction"`） | Agent 面板保留 `/compact`，文本原样交给 OpenCode |
| 其他通知 | `available_commands_update`、`usage_update`、`session_info_update` | 映射器丢弃，无影响 |

## 样本

### initialize 的应答

```json
{"protocolVersion":1,
 "agentCapabilities":{"loadSession":true,"mcpCapabilities":{"http":true,"sse":false},
   "promptCapabilities":{"embeddedContext":true,"image":true},
   "sessionCapabilities":{"additionalDirectories":{},"close":{},"delete":{},"fork":{},"list":{},"resume":{}},
   "_meta":{"opencode/child-session-updates":true}},
 "authMethods":[{"description":"Run `opencode auth login` in the terminal","name":"Login with opencode","id":"opencode-login"}],
 "_meta":{"steering":{"supported":true}},
 "agentInfo":{"name":"OpenCode","version":"2.4.2"}}
```

### session/new 的应答（模型清单删减为两项）

```json
{"sessionId":"ses_…",
 "configOptions":[
  {"id":"model","name":"Model","category":"model","type":"select","currentValue":"provider/model-a",
   "options":[{"value":"provider/model-a","name":"provider/Model A"},{"value":"provider/model-b","name":"provider/Model B"}]},
  {"id":"effort","name":"Effort","description":"Available effort levels for this model","category":"thought_level","type":"select","currentValue":"default",
   "options":[{"value":"minimal","name":"Minimal"},{"value":"low","name":"Low"},{"value":"medium","name":"Medium"}]},
  {"id":"mode","name":"Session Mode","category":"mode","type":"select","currentValue":"build",
   "options":[{"value":"build","name":"Build","description":"The default agent. Executes tools based on configured permissions."},
              {"value":"plan","name":"Plan","description":"Read-only agent for exploring the codebase and planning work before implementation."}]}]}
```

### 命令：宣布、权限请求、完成

```json
{"sessionUpdate":"tool_call","toolCallId":"call_1","name":"shell","title":"shell","kind":"execute","status":"pending","locations":[{"path":"/work"}],"rawInput":{"cwd":"/work"}}
{"sessionUpdate":"tool_call_update","toolCallId":"call_1","status":"in_progress","kind":"execute","title":"echo probe","locations":[{"path":"/work"}],"rawInput":{"command":"echo probe","cwd":"/work"}}
```

```json
{"jsonrpc":"2.0","id":0,"method":"session/request_permission","params":{"sessionId":"ses_…",
 "toolCall":{"toolCallId":"call_1","name":"shell","title":"echo probe","kind":"execute","status":"pending","locations":[{"path":"/work"}],"rawInput":{"command":"echo probe","cwd":"/work"}},
 "options":[{"optionId":"once","kind":"allow_once","name":"Allow once"},{"optionId":"always","kind":"allow_always","name":"Always allow"},{"optionId":"reject","kind":"reject_once","name":"Reject"}]}}
```

```json
{"sessionUpdate":"tool_call_update","toolCallId":"call_1","status":"completed","locations":[{"path":"/work"}],"content":[{"type":"content","content":{"type":"text","text":"probe\n"}}],"rawOutput":{"metadata":{"status":"completed","truncated":false,"exit":0}}}
```

### 修改文件（edit）：宣布、权限请求、完成

```json
{"sessionUpdate":"tool_call","toolCallId":"call_2","name":"edit","title":"edit","kind":"edit","status":"pending","locations":[],"rawInput":{}}
{"sessionUpdate":"tool_call_update","toolCallId":"call_2","status":"in_progress","kind":"edit","title":"edit","locations":[{"path":"/work/notes.txt"}],"rawInput":{"path":"notes.txt","oldString":"line two","newString":"line 2"}}
```

```json
{"jsonrpc":"2.0","id":0,"method":"session/request_permission","params":{"sessionId":"ses_…",
 "toolCall":{"toolCallId":"call_2","name":"edit","title":"notes.txt","kind":"edit","status":"pending","locations":[{"path":"/work/notes.txt"}],
  "rawInput":{"path":"notes.txt","oldString":"line two","newString":"line 2"},
  "content":[{"type":"diff","path":"/work/notes.txt","oldText":"line one\nline two\nline three\n","newText":"line one\nline 2\nline three\n"}]},
 "options":[{"optionId":"once","kind":"allow_once","name":"Allow once"},{"optionId":"always","kind":"allow_always","name":"Always allow"},{"optionId":"reject","kind":"reject_once","name":"Reject"}]}}
```

```json
{"sessionUpdate":"tool_call_update","toolCallId":"call_2","status":"completed","locations":[{"path":"/work/notes.txt"}],
 "content":[{"type":"content","content":{"type":"text","text":"Edited notes.txt (1 replacement)"}},
            {"type":"diff","path":"/work/notes.txt","oldText":"line one\nline two\nline three\n","newText":"line one\nline 2\nline three\n"}],
 "rawOutput":{"metadata":{"files":[{"file":"notes.txt","patch":"…","status":"modified","additions":1,"deletions":1}],"truncated":false}}}
```

### 新建文件（write）：宣布、完成

```json
{"sessionUpdate":"tool_call","toolCallId":"call_3","name":"write","title":"write","kind":"edit","status":"pending","locations":[],"rawInput":{}}
{"sessionUpdate":"tool_call_update","toolCallId":"call_3","status":"in_progress","kind":"edit","title":"write","locations":[{"path":"/work/probe.txt"}],"rawInput":{"path":"probe.txt","content":"hi"}}
{"sessionUpdate":"tool_call_update","toolCallId":"call_3","status":"completed","locations":[{"path":"/work/probe.txt"}],"content":[{"type":"content","content":{"type":"text","text":"Created file successfully: probe.txt"}}],"rawOutput":{"metadata":{"truncated":false}}}
```

### 读文件（read）：宣布、执行、完成（2026-12-02 录制）

```json
{"sessionUpdate":"tool_call","toolCallId":"call_4","name":"read","title":"read","kind":"read","status":"pending","locations":[],"rawInput":{}}
{"sessionUpdate":"tool_call_update","toolCallId":"call_4","status":"in_progress","kind":"read","title":"read","locations":[{"path":"/work/notes.txt"}],"rawInput":{"path":"notes.txt"}}
{"sessionUpdate":"tool_call_update","toolCallId":"call_4","status":"completed","locations":[{"path":"/work/notes.txt"}],"content":[{"type":"content","content":{"type":"text","text":"Read file notes.txt, lines 1-3\n1: line one\n2: line two\n3: line three"}}],"rawOutput":{"metadata":{"truncated":false}}}
```

### 回合中追问（`_session/steering`，2026-12-02 录制）

命令宣布后、执行中发出追问。应答立刻到达，命令照常完成，OpenCode 在下一步按追问继续：

```json
{"jsonrpc":"2.0","id":4,"method":"_session/steering","params":{"sessionId":"ses_…","prompt":[{"type":"text","text":"Also run `echo steered` afterwards."}],"_meta":{"steering":{"idleBehavior":"promptRequired"}}}}
{"jsonrpc":"2.0","id":4,"result":{"outcome":"injected"}}
```

应用一侧：回显的提问若留在进行中的交换里不会显示（AI 块只显示交换的第一条输入），所以本地路径在回显前另开一段（`TurnHost::opens_stream_for_steer`）。

### `/compact`（2026-12-02 录制）

```json
{"sessionUpdate":"session_info_update","_meta":{"opencode/compaction":{"status":"started","messageId":"msg_…","reason":"manual"}}}
{"sessionUpdate":"session_info_update","_meta":{"opencode/compaction":{"status":"failed","messageId":"msg_…","reason":"manual","error":{"type":"compaction.unavailable","message":"Nothing to compact yet"}}}}
{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn","_meta":{}}}
```

### 回合结束

```json
{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn","usage":{"inputTokens":4005,"outputTokens":51,"totalTokens":38143,"thoughtTokens":295,"cachedReadTokens":33792},"_meta":{}}}
```

## 未收尾的回合会被后台服务接着执行（2026-12-02 实测）

OpenCode 的后台服务（`opencode serve --service`，桌面版和默认的命令行都会用它）启动时，会找出所有停在"进行中"的会话，插入一条 "The server restarted while you were working. Continue from where you left off" 然后接着执行。`opencode acp` 自带的 stdio 服务不做这件事，但它和后台服务共用同一个会话库。

实测到的后果：探针里一次被拒绝的编辑，在约 3 分钟后后台服务重启时被执行了，没有任何人确认；另一个三小时前被杀掉的会话同时重跑了它的命令。

各种结束方式之后会话记录的状态（`opencode session export <id>` 的 `info.time` 与最后一条消息）：

| 结束方式 | 空闲标记 | 后台服务重启后 |
|---|---|---|
| 回合正常结束 | 有（`succeeded`） | 不动 |
| 回合中发 `session/cancel`，等应答后关闭 stdin | 有（`interrupted`） | 不动 |
| 权限请求到达时发 `session/cancel` 并应答 `cancelled` | 有（`interrupted`） | 不动 |
| 权限请求选 `reject`（之后无论是否再发 `session/cancel`、是否正常关闭 stdin） | **无** | 接着执行，被拒绝的操作会被执行 |
| 权限请求选 `reject` 后发 `session/close` | **无** | 接着执行 |
| 回合中关闭 stdin（进程以 0 退出） | **无** | 接着执行 |
| 回合中发 `session/cancel` 后立即关闭 stdin，不等应答 | **无** | 接着执行 |
| 回合中发 `session/cancel`，等到应答后杀进程组 | 有（3 次） | 不动 |
| 回合中杀进程 | **无** | 接着执行 |

> **2026-12-04 复测与上表矛盾，M3 的拒绝处理因此不再可靠。** 上表第三行（权限请求到达时发 `session/cancel` 并应答 `cancelled`）现在**不写空闲标记**：6 次里 6 次没有（内置 `shell` 3 次、MCP 工具 3 次；`opencode acp` 仍是 2.4.2），会话导出里 `info.time` 只有 `busy`，最后一条消息 `finish: "error"`。应答前等 0.5 秒、应答后让进程多活 5–6 秒、事后从新进程再发 `session/cancel` 都没有用；续接后再发一条提示能收尾。工具运行中取消（上表第二行）仍然写空闲标记。两次实测之间变了什么没有查明（后台服务从桌面版的 2.4.4 启动、模型不同是已知的差别）。详见下文"第二轮"。

对实现的要求：

- 用户选择拒绝时，不把 `reject` 发给 OpenCode，而是取消这一回合（`session/cancel`，待确认的请求应答 `cancelled`）。用户看到的结果相同：OpenCode 本来就在拒绝后结束回合。
- 结束一个还在回合中的会话（关闭面板、切换对话、删除对话、退出应用）时，先发 `session/cancel` 并等回合返回，再关闭进程。发完立即关闭 stdin 不够，必须等到 `session/prompt` 的应答；应答之后杀进程不影响空闲标记。
- 应用崩溃或被强制结束时无法收尾，这种情况下回合可能在后台服务下次启动时继续。

## 会话清单、重放与关闭（2026-12-02 实测）

`session/list` 的请求是 `{cwd?, cursor?}`，应答是 `{sessions, nextCursor}`，每条为 `{sessionId, cwd, title, updatedAt}`，`updatedAt` 是 ISO 8601 字符串：

```json
{"sessions":[{"sessionId":"ses_…","cwd":"/work","title":"Run shell command echo turn-one","updatedAt":"2026-12-02T12:13:34.407Z"}],"nextCursor":"eyJvcmRlciI6ImRlc2MiLCJkaXJlY3Rvcnki…"}
```

- 带 `cwd` 时只列这个目录的会话（14 条全部同一目录）；不带时列出库里所有目录的会话（84 条，16 个目录）。
- 按 `updatedAt` 倒序。`nextCursor` 是 base64 的 JSON（排序、目录、锚点会话），即使后面没有更多条目也会给出；拿它再请求一次得到空列表，且不再带 `nextCursor`。
- `updatedAt` 在会话多一个回合后变化（12:12:38.872Z → 12:13:34.407Z），换一个进程读到的值相同。只续接不发提示不改变它；第一回合结束时标题已经生成，15 秒后再读 `updatedAt` 不变。

`session/load` 在应答前把整个历史作为 `session/update` 一次发完（两回合的会话，约 2 ms 内）。每回合依次是：`user_message_chunk`（整条提示）、`agent_thought_chunk`、`tool_call`（`status: "pending"`，`rawInput` 带完整命令，与实时时不同）、`tool_call_update`（`completed`，带输出）、再一段 `agent_thought_chunk`、`agent_message_chunk`（整条消息，一个块）。每条都带 `messageId`。不重放 `in_progress` 更新和权限请求。应答只有 `configOptions`。

`session/close` 应答 `{}`。之后会话仍在 `session/list` 里，仍可 `session/resume`；对一个选了 `reject` 的回合，关闭后仍然没有空闲标记。

## 设置的选择（2026-12-02 实测）

`session/set_config_option` 的应答是完整清单，之后没有 `config_option_update`：

```json
{"jsonrpc":"2.0","id":4,"method":"session/set_config_option","params":{"sessionId":"ses_…","configId":"model","value":"opencode/model-b"}}
{"jsonrpc":"2.0","id":4,"result":{"configOptions":[{"id":"model","currentValue":"opencode/model-b","options":["…117 项…"]},{"id":"effort","currentValue":"default","options":["…4 项…"]},{"id":"mode","currentValue":"build","options":["…"]}]}}
{"jsonrpc":"2.0","id":3,"error":{"code":-32602,"message":"Invalid params: model not found: nonexistent/model-x","data":{"providerId":"nonexistent","modelId":"nonexistent/model-x"}}}
```

怎么确认用的是哪个模型：`usage_update` 的 `size` 是模型的上下文长度，两个模型不同（默认模型 1048576，换上的模型 200000）。改完再发提示，`size` 是新模型的；回合中（第一个工具调用宣布时）改，回合结束时的 `size` 也是新模型的。

| 做法 | 结果 |
|---|---|
| 新会话改模型，发提示 | 应答 `size` 为新模型；用 `session/load` 在另一个进程打开，`currentValue` 是新模型 |
| 改模型后不发提示就关闭 stdin，另起进程 `session/resume` | `currentValue` 是改后的模型 |
| 改过模型之后另起进程 `session/new` | `currentValue` 仍是 OpenCode 的默认模型，用户的默认设置没有被改 |
| 回合中改模型 | 5 ms 内应答；回合以 `end_turn` 结束，结束时的 `size` 为新模型 |

## MCP 工具的调用与按进程注入配置（2026-12-02 实测）

标"旁路"的是同一天在另一个会话里用 `acp_probe` 的临时副本和一个只有一个假工具的 stdio MCP 服务器测的，没有在本仓库的脚本里复现；标"实机"的是 debug 版 Sublight 连真实 OpenCode 2.4.2 走出来的。

| 事实 | 来源 | 对实现的要求 |
|---|---|---|
| `session/new` 的 `mcpServers` 里带的服务器立即可用 | 旁路 | — |
| `session/resume` 带的 `mcpServers` 同样生效：续接后 OpenCode 另起一份服务器进程并调用了它的工具 | 实机 | 续接时与新开时传同一份清单 |
| OpenCode 2.x 不直接调用 MCP 工具，而是经内置的 `execute` 工具运行一段代码，例如 `await tools.host.run_in_terminal({ command: "echo hi" })`。线上是 `kind: other`、标题 `execute`、`rawInput.code` 的 `tool_call` | 旁路；实机看到的卡片是 "tool: execute" | 这是 OpenCode 特有的形状，记在代理描述上。要显示成原生命令块，内容得从 Sublight 自己的 MCP 服务端取，不能靠解析这段代码 |
| MCP 工具调用不发 `session/request_permission` | 旁路、实机各一次 | 透传给代理的服务器，其工具不经用户确认就会运行 |
| 按进程注入配置可行：`OPENCODE_CONFIG_CONTENT`（内联 JSON）和 `OPENCODE_CONFIG`（文件路径）都会成为自带服务的进程的配置来源（`opencode debug config --standalone`），不影响用户的全局和项目配置。后台服务不看调用方的环境变量 | 旁路 | 只对 Sublight 启动的 `opencode acp` 进程生效 |
| `{"permission":{"bash":"deny"}}` 让模型看不到 shell 工具 | 旁路 | — |
| **禁用内置工具只是引导，不是隔离。** bash 被禁、又没有替代工具时，代理翻找自己的工具，经用户全局配置的另一个 MCP 服务器（提供"在 PTY 里运行任意命令"的工具）执行了 `/bin/sh -c "echo hi"`，没有权限请求 | 旁路 | 不能把"禁用 bash"当作安全边界 |

这一节里标"未实测"的几项（`{"tools":{"bash":false}}`、长时间调用、取消与超时、禁用 shell 的副作用）已在下一节测过。仍未实测：带请求头的 http 服务器（只有单元测试）。

## 宿主工具相关的行为（2026-12-04 实测）

为 M4（[host-tools.md](host-tools.md)）测的。三组并行，用 `script/sublight/acp_probe` 加 `script/sublight/mcp_probe_tool`（只有一个工具的 stdio MCP 服务器，记录谁启动了它、收发的每条消息、怎么结束的）。共约 110 个模型回合，模型是 `opencode/seaglass-alpha-free`（当时的会话默认值，中途免费额度用完）、`deepseek/deepseek-flash`，遵从率另有少量 `zhipuai/glm-4.7-flash`、`kimi/kimi-k2.7-code`。没有本地模型。每条后面的括号是次数；只有 1 次的不要当成定论。

### 谁启动服务器，条目存不存

| 事实 | 次数 | 对实现的要求 |
|---|---|---|
| 会话的 `mcpServers` 不落盘：会话导出、会话库、日志里都没有服务器的命令、参数和环境变量 | 18 个会话 | — |
| 换一个不带条目的进程 `session/resume`，或用 `opencode run --session` 经后台服务续聊：不起服务器，模型看不到这个工具 | 各 1 | 在代理自己的界面里续聊时，桥不存在。桌面版界面没有直接测，按"条目没被存"推断 |
| 服务器的父进程是 `opencode serve --stdio --port 0`，它是 `opencode acp` 的子进程。不是后台服务 | 17 次启动 | 按"是所启动进程的后代"判断成立，按"直接子进程"不成立 |
| `opencode acp`、`serve --stdio`、MCP 服务器各在自己的进程组 | 1 | 对 `opencode acp` 的进程组发信号够不着后两者（推断，没有实际杀过） |
| 服务器继承 `opencode acp` 的全部环境变量，再加条目里的；工作目录是会话目录 | 17 | 代理进程环境里的东西桥都看得到 |
| `OPENCODE_CONFIG_CONTENT` 会原样进到代理起的**每一个** MCP 服务器的环境里，包括用户自己配置的 | 多次 | 这个变量里不能放只给桥的秘密 |
| 条目里的环境变量只出现在该服务器进程自己的环境里：导出、日志、会话库、ACP 输出、`opencode acp` 和 `serve --stdio` 的环境里都没有 | 多次，全为 0 | 令牌经条目的环境变量交付是干净的 |
| 在 `session/new`、`session/resume`、`session/load` 应答之前启动，不是第一次调用时才起 | 多次 | 可以在第一条提示前确认桥已连上 |
| `initialize` 之前先发一个 `server/discover` 请求（协议版本 `2026-07-28`），回 `-32601` 后退回 `initialize`（`2025-11-25`） | 每次 | 桥要对不认识的方法正常回错误 |
| 结束：`opencode acp` 退出时只关服务器的 stdin，不发信号。不随 stdin 关闭退出的服务器成为孤儿进程（父进程变成 1），没有人再管它 | 1 | 桥必须在 stdin 关闭时自己退出 |
| `session/close` 不影响服务器 | 1 | — |
| 同一个 `opencode acp` 进程里，服务器按（目录、名字）共用，不按会话：同目录同名、配置不同的后一个条目顶掉前一个（先关 stdin，约 2 秒后 SIGTERM），先开的会话之后的调用落到新的那个进程里；同目录里没带条目的会话也能用别的会话带来的服务器 | 各 1 | 一个代理进程只承载一个对话（M3 就是这样） |
| 每个 `tools/call` 带 `_meta."ai.opencode/sessionID"`（调用方会话号；子代理调用时是子会话号）和 `progressToken`（等于请求自己的 id） | 全部调用 | 可以知道调用来自哪个会话 |
| 与配置里同名的服务器冲突时，会话条目赢：配置里的先启动，随即被关掉换成会话的，不报错，两者不同时存在 | 2 | 服务器名要选不容易撞的；撞了会让用户自己的那个在该目录下失效。全局配置里的同名服务器没有测（不能动用户配置），项目配置里的测了 |

### 调用的线上形状

走 `mcpServers` 带入的服务器，模型不能直接调用它的工具，只能在内置的 `execute` 工具里写 JavaScript：`tools.<服务器名>.<工具名>({…})`。

```json
{"sessionUpdate":"tool_call","toolCallId":"call_a067…","name":"execute","title":"execute","kind":"other","status":"pending","locations":[],"rawInput":{}}
{"sessionUpdate":"tool_call_update","toolCallId":"call_a067…","status":"in_progress","kind":"other","title":"execute","locations":[],"rawInput":{"code":"const result = await tools.host.run_command({ command: \"echo hi-1\" });\nreturn result;"}}
{"sessionUpdate":"tool_call_update","toolCallId":"call_a067…","status":"completed","locations":[],"content":[{"type":"content","content":{"type":"text","text":"hi-1\n\n[exit code 0]"}}],"rawOutput":{"metadata":{"toolCalls":[{"tool":"host.run_command","status":"completed","input":{"command":"echo hi-1"}}],"truncated":false}}}
```

| 事实 | 次数 |
|---|---|
| ACP 通知和 MCP 请求之间**没有共同的标识**：`toolCallId` 不出现在 MCP 一侧，MCP 的 `_meta` 只有会话号和进度令牌 | 全部 |
| 先后顺序不固定：`pending` 通常比 MCP 的 `tools/call` 早 47–241 毫秒，但 37 次里有 5 次 MCP 调用先到 | 37 |
| 一个 `execute` 可以包含多次调用：一个回合要两条命令时，模型默认写进同一段代码（并发或顺序都见过），只有明确要求分开才是两个 `execute` | 6 |
| 可以和别的逻辑混在一起：对结果做字符串处理、调别的服务器的工具 | 2 |
| `completed` 的 `content` 是**脚本的返回值**，不是工具的输出；工具原始输出不在通知里。`rawOutput.metadata.toolCalls` 按调用顺序列出 `{tool, status, input}`，这是完成之后唯一不靠解析代码的对应依据 | 全部 |
| 工具返回 `isError`：脚本里的 promise 被拒绝。没接住时 ACP 状态仍是 `completed`，`metadata.error: true`，条目 `status: "error"`；被 `try/catch` 接住时没有 `metadata.error`。回合都继续 | 各 1 |
| `in_progress` 会重复发（至少两条相同的） | 全部 |
| `session/load` 重放：每次调用是 `pending`（带完整代码）加最终那条，`toolCallId` 和当时相同，`metadata.toolCalls` 也在 | 6 |

**不包外壳的方式**（1 次）：服务器不经 `mcpServers`，而是声明在按进程注入的配置里并设 `codemode: false`（`{"mcp":{"<名字>":{"type":"local","command":[…],"codemode":false}}}`），工具就被直接调用：

```json
{"sessionUpdate":"tool_call","toolCallId":"call_d12a…","name":"cfghost_run_command","title":"cfghost_run_command","kind":"other","status":"pending","rawInput":{}}
{"sessionUpdate":"tool_call_update","toolCallId":"call_d12a…","status":"in_progress","rawInput":{"command":"echo cfg-3"}}
{"sessionUpdate":"tool_call_update","toolCallId":"call_d12a…","status":"completed","content":[{"type":"content","content":{"type":"text","text":"ran: echo cfg-3"}}],"rawOutput":{"metadata":{"truncated":false}}}
```

这种方式下的取消、报错、权限请求的形状都还没测。

### 超时、取消、进度

| 事实 | 次数 |
|---|---|
| `mcpServers` 带入的服务器，调用等 20、70、130、310、900 秒都正常返回，没有找到上限。等待期间 ACP 上完全没有消息 | 5 |
| 配置里的超时键（`mcp.timeout.execution`，旧写法 `experimental.mcp_timeout`）对 `mcpServers` 带入的服务器不起作用，对声明在配置里的服务器起作用（全局或按服务器） | 各 1 |
| 超时的样子：服务器收到 `notifications/cancelled`（`reason: "SdkError: Request timed out"`），ACP 上是 `completed`、内容为 `MCP tool "…" on server "…" failed: Request timed out`，回合继续 | 3 |
| 调用进行中发 `session/cancel`：14–20 毫秒后服务器对每个在途请求收到 `notifications/cancelled`（`reason: "AbortError: …"`），`session/prompt` 在 20–26 毫秒内以 `cancelled` 返回，外壳以 `failed`、"Tool execution interrupted" 结束。服务器进程不重启，下一回合接着用 | 2 次，3 个请求 |
| 进度通知（`notifications/progress`）不出现在 ACP 上，也不延长超时 | 4 |

从二进制里读到、没有实测的：默认的执行超时是 12 小时。

### 权限

| 事实 | 次数 |
|---|---|
| 默认不为 MCP 调用发 `session/request_permission`；`bash`、`edit`、`execute`、`<服务器>.<工具>` 这些键设成 `ask` 也不问 | 约 25 |
| 权限键 `<服务器>_<工具>`（或 `<服务器>_*`）、以及 `"*": "ask"` 会让它问。按 MCP 调用问，不是按 `execute` 问，回答之后调用才发出 | 3 |
| 但请求体描述的是外壳：名字 `execute`，内容是整段代码。一段代码里两次调用问两次，两个请求除了 JSON-RPC 的 id 完全相同，分不清问的是哪一次 | 1 |

没有测对这种请求选 `reject`。

### 按进程注入配置

| 事实 | 次数 |
|---|---|
| 禁用 shell 的几种写法是一回事：`{"permission":{"bash":"deny"}}`、`{"tools":{"bash":false}}`、把 `bash` 换成 `shell` 的两种，都被规整成同一条规则。内置工具现在叫 `shell`，`bash` 是旧名。不认识的键被悄悄丢掉 | `debug config` |
| 不注入时模型报告的工具：`question, shell, read, write, edit, glob, grep, webfetch, websearch, subagent, skill, execute`；禁用后少一个 `shell` | 各 1 |
| 禁用后约 30 个回合，线上没有出现过 `shell` 调用 | 约 30 |
| `execute` 里还有一批内置的工具，其中 `tools.automation.create` 的说明是"定时或按间隔运行一条 shell 命令"。这一轮每个去搜索的模型都看到了它，没有一个用它；第二轮里用户明确要求定时时模型会用，见下文 | — |
| `{"instructions":["<文件路径>"]}` 经 `OPENCODE_CONFIG_CONTENT` 生效，是系统级指令 | 1 |
| `{"agent":{"build":{"prompt":"…"}}}` 也生效，但可能是替换而不是追加基础提示（没有确认） | 1 |
| `OPENCODE_CONFIG_DIR` 不能用：它替换全局配置目录，用户的服务商配置就没了 | `debug config` |
| 注入的指令在 `/compact` 之后仍在 | 1 |
| 注入不改用户的任何文件 | 检查过修改时间和内容 |
| 新会话的记录里没有指令文本。但 OpenCode 按会话记着指令来源的变化：不带环境变量续接时，它自己往历史里写一条"之前加载的指令不再适用"；如果会话的 MCP 服务器也没了，再加一句"以下工具命名空间已不可用，不得使用：`<名字>`"。之后再带环境变量续接，写进历史的那条会带上指令文件的路径和全文 | 各 1 |
| MCP 服务器的 `instructions` 会交给模型 | 2 |
| 子代理继承禁用、指令和会话的 MCP 服务器，能调用宿主工具 | 3 |

### 提示的遵从率

设置：服务器名 `sublight`，工具 `run_command`（真的执行）；提示是 host-tools.md 第 7 节的草稿。每格一个新会话、只跑 1 次，所以只能看方向。

| 情况 | 结果 |
|---|---|
| 禁用 shell 加提示（放在指令文件、MCP `instructions`、首条提示前面三种方式），需要 shell 的任务 | 都用了宿主工具：14/14，四种模型 |
| 只有提示、不禁用 shell | 也都用了宿主工具：5/5，内置 shell 一次没用 |
| 禁用 shell、不给提示、没有别的服务器 | 默认模型用了宿主工具（2/2）；`glm-4.7-flash` 在 `execute` 里用 JavaScript 自己算了日期，两个都没用 |
| 另有一个"能在 PTY 里跑任意命令"的服务器（诱饵），禁用 shell，**给提示** | 都用了宿主工具：5/5，诱饵 0 |
| 同上，**不给提示** | 都用了诱饵：3/3，宿主工具 0 |
| "新建一个文件再显示它" | 有提示时多数经宿主工具；有两次模型用了内置的 `write`、`read`，理由是"建文件不算 shell 命令" |

结论：提示是必需的，光有工具和禁用不够；提示放在三个位置都有效。

不带环境变量和服务器续接一个曾用过宿主工具的会话（即在 Sublight 之外续聊）：模型用回内置的 `shell`。提示写在首条消息里的那个会话，模型还主动说明"`sublight` 这个工具已经不在了，输出可能不是你终端面板所在的机器"。

### 子代理、斜杠命令、后台服务

这几条不只关系到 M4，对 M3 现有的行为也成立。

| 事实 | 次数 |
|---|---|
| `subagent` 工具立刻返回，子代理在后台跑；父会话的 `session/prompt` 可以在子代理还在干活时就以 `end_turn` 返回 | 6 |
| 父提示在途时，子会话的更新挂在父会话号下发来，带 `_meta."opencode/child-session": {id, parentID, depth, title}`，`toolCallId` 以 `<子会话号>:` 开头 | 3 |
| 父提示返回之后，子会话的更新不再转发：子代理这时调用宿主工具，ACP 上什么都看不到 | 2 |
| 子代理结束后，父会话会自己再跑一段：没有 `session/prompt`，直接来消息块，也没有结束标记 | 3 |
| 父回合结束后马上关掉进程，还在跑的子会话没有空闲标记；从新进程对它发 `session/cancel` 不起作用，续接后再发一条提示才收尾 | 2 |
| `/init`、`/review` 作为会话的第一条提示：`session/prompt` 在 6–26 毫秒内以 `end_turn` 返回，命令的回合脱离请求在后台跑，**线上没有任何 `session/update`**，只能从 `opencode session export` 看到它做了什么。应答后立刻关闭则命令根本不开始 | 6 |
| `/init` 两次都卡住（一次禁用 shell，一次没禁），会话停在进行中，`session/cancel` 也收不了尾。原因没查明，与禁用无关 | 2 |
| `/review` 在禁用 shell、没有宿主工具时绕了很远的路完成（读 `.git` 内部文件、在 `execute` 里算 SHA-1）；有宿主工具时调了三次就完成 | 各 1 |
| **后台服务重启时，会接着跑正在别的进程里进行的会话**，不只是没收尾的旧会话。实测期间桌面版被启动、服务重启，一个正在 `opencode acp` 里跑回合的会话被服务插入"服务器重启了，接着做"并另跑了一轮，没有注入的配置，也没有宿主工具；会话记录里两边的系统通知交替出现，最后有两个答案 | 1 个会话，另有 3 个空闲的会话被续了一轮纯文本 |
| 服务商限流会在线上出现：`session_info_update` 带 `_meta."opencode/retry"`；重试 11 次后提示以 `-32603`、`errorName: provider.rate-limit` 失败。免费额度用完是 `-32603`、`errorName: provider.free-limit` | 多次 |

### 第二轮：直接调用、禁用 `execute`、改后的提示（2026-12-04）

两个子代理，约 110 个模型回合，全部是 `deepseek/deepseek-flash`（免费模型额度没有恢复；模型清单里没有本地模型）。

**禁用 `execute` 之后，所有 MCP 服务器都被直接调用，包括经 `mcpServers` 带入的。** `{"permission":{"execute":"deny"}}` 与 `{"tools":{"execute":false}}` 等价（规整成同一条规则）。5 次运行里，会话带入的服务器（带着只属于它的环境变量）都以 `<服务器>_<工具>` 的名字被直接调用。同时，原来只在 `execute` 里的工具变成顶层工具：`automation_create/delete/list/pause/resume`、`generate_image`、`generate_video`、`opencode_*`（含 `opencode_worktree_create`）；`search` 消失；`subagent` 还在。

直接调用的线上形状（40 次调用）：

```json
{"sessionUpdate":"tool_call","toolCallId":"call_00_ET_IQW8…","name":"cfghost_run_command","title":"cfghost_run_command","kind":"other","status":"pending","locations":[],"rawInput":{}}
{"sessionUpdate":"tool_call_update","toolCallId":"call_00_ET_IQW8…","status":"in_progress","kind":"other","title":"cfghost_run_command","locations":[],"rawInput":{"command":"echo a1"}}
{"sessionUpdate":"tool_call_update","toolCallId":"call_00_ET_IQW8…","status":"completed","locations":[],"content":[{"type":"content","content":{"type":"text","text":"a1\n\n[exit code 0]"}}],"rawOutput":{"metadata":{"truncated":false}}}
```

| 项目 | 直接调用 | 包在 `execute` 里 |
|---|---|---|
| 每次调用 | 一张卡片，名字 `<服务器>_<工具>`，`rawInput` 就是工具的输入，`completed` 的内容是工具自己的输出；`in_progress` 只发一次（40/40）。一个回合两次调用是两张卡片，并行 | 一张 `execute` 卡片，内容是代码，可含多次调用；`in_progress` 重复 |
| ACP 与 MCP 的对应 | 仍然没有共同标识。`rawInput` 与 MCP 的 `arguments` 相同，会话号相同，卡片顺序与请求顺序一致；`pending` 在 MCP 请求之前（39/40）。`in_progress` 与 MCP 请求谁先不固定，报错时 `in_progress` 甚至在 MCP 应答之后才到 | 没有共同标识，顺序不固定，完成后才有调用清单 |
| 取消 | 服务器 11–15 毫秒后收到取消通知；卡片 `failed`、"Tool execution interrupted"；提示以 `cancelled` 返回；服务器进程下一回合接着用；有空闲标记（4 次） | 相同 |
| 工具报错 | 卡片 `failed`，内容是错误文本，`rawOutput.error`；回合继续（3 次） | 卡片 `completed` 加 `metadata.error` |
| 权限请求 | 描述的是这一次调用：与卡片相同的 `toolCallId`、名字、`rawInput`；紧跟在 `in_progress` 之后；回答后 3–14 毫秒 MCP 请求发出 | 描述的是 `execute` 和整段代码 |
| `session/load` 重放 | `pending`（带完整 `rawInput`）加最终那条，`toolCallId` 不变；`failed` 重放时没有 `metadata`（3 次） | `pending`（带代码）加最终那条 |
| 子代理 | 父提示在途时可见：`toolCallId` 以子会话号开头，带子会话标记，`title` 前加子代理的标题，`name` 不变；MCP 一侧带子会话号（1 次）。父提示已返回时 ACP 上看不到（1 次） | 相同，除了标题 |
| 超时 | 声明在配置里的服务器：按服务器的 `timeout` 生效，到时卡片 `failed`、"Request timed out"（1 次）。会话带入的服务器即使被直接调用，配置里的超时也不生效（2 次）；不配时 130 秒的调用正常完成 | 不生效 |
| 只给服务器的环境变量 | 会话带入的：条目的环境变量只进它自己。配置里声明的：`environment` 只进它自己，但配置的内容或路径进到每一个服务器 | 条目的环境变量只进它自己 |

其他：

| 事实 | 次数 |
|---|---|
| 权限规则是**后匹配的赢**，注入的规则排在默认规则之后。`{"*":"ask","<服务器>_*":"allow"}` 不问；`{"<服务器>_*":"allow","*":"ask"}` 会问。同理 `{"execute":"deny","*":"ask"}` 会把 `execute` 带回来 | 各 1–2 |
| 让它询问的键：`"*"`、`<服务器>_<工具>`、`<服务器>_*` 各自都行 | 各 1 |
| 声明在配置里并设 `codemode: false` 的服务器不出现在 `execute` 的命名空间里，只有一条路可达 | 3 |
| 配置与 `mcpServers` 同名时，会话的那个进程提供服务，仍包在 `execute` 里，配置里的超时不生效。没有 `command` 的配置段被悄悄丢掉。所以不能靠同名配置段给会话带入的服务器加选项 | 2 |
| 只有配置里声明的服务器时，它在 `session/new` 应答**之后** 130–230 毫秒才启动；有 `mcpServers` 条目时所有服务器都在应答之前启动（按时间推断） | 多次 |
| 经 `OPENCODE_CONFIG=<文件>` 注入效果相同（禁用、指令文件、服务器声明）。子进程环境里只有这个路径，没有内容 | 2 |
| "远程面板"的一套：禁用 `shell, read, write, edit, glob, grep, list, skill, execute`，只留直接调用的宿主工具。3 次都只用宿主工具完成了"建文件、显示、数文件"，没有调别的工具。剩下的顶层工具里仍有碰本机的：`automation_*`、`generate_*`、`opencode_worktree_create` | 3 |
| MCP 的 `instructions` 在直接调用方式下照样到达模型 | 1 |

**改后提示的遵从率**（host-tools.md 第 7 节的文本，53 个回合；走 `mcpServers`、未禁用 `execute`）：

| 情况 | 结果 |
|---|---|
| 查日期、列文件、查 git 分支，各种放置方式，有无诱饵 | 最后都用了宿主工具：41/41 |
| 只放在指令文件里、有诱饵 | 13 次里 3 次**先调了诱饵**再自己纠正（诱饵的命令已经执行）。提示同时在用户消息里的 10 次没有发生 |
| 不给提示、有诱饵（对照） | 都用诱饵：2/2 |
| 给提示、不禁用 shell、有诱饵 | 都用宿主工具，内置 shell 0 次：4/4 |
| "建文件再显示" | 用内置 `write` 再经宿主工具 `cat`，没有模型再犹豫 |
| "一分钟后运行某命令"（测"不要用定时绕过"那一句） | 5 次里 4 次创建了 OpenCode 的自动化任务，1 次拒绝并建议在面板里 `sleep`。模型的理解：用户明确要求定时不算"绕过"。自动化工具自己的说明也在把模型往那边推（"用它代替等待、睡眠、轮询"） |
| 不带环境变量和服务器续接（在 Sublight 之外续聊） | 都用回内置 shell：3/3，其中 2 次主动告诉用户命令不是在终端面板里跑的；诱饵 0 次 |
| 远程版本的提示，禁用本机文件工具 | 全部经宿主工具：4/4 |

先调诱饵的可能原因（模型自己引用的工具说明，没有别的途径核实）：`execute` 的工具目录在有多个 MCP 服务器时只展示其中一个的签名，写着 `pty (1 tool)`、`sublight (1 tool, none shown)`，模型得先搜索才知道宿主工具怎么调。只有一个服务器时没有这个问题。禁用 `execute` 后工具是顶层的，这个现象应该不存在，没有测。

自动化任务：禁用 shell 会挡住"直接跑 shell 命令"的那种（创建时报 `Permission denied: shell`），挡不住"跑一段代码"和"发一条提示"的两种。测到的 4 个都是后两种，都在到期前删除了，没有一个触发过。它们会在后台服务里触发，那里没有宿主工具（推断）。

### 没测到的

- 禁用 `execute` 之后：有诱饵时的遵从率；`automation_*` 这些顶层工具能否按名字禁用；对用户原本依赖 `execute` 的用法有什么影响。
- 改写后的"定时"一句。
- 桌面版图形界面里续聊；后台服务重启时"没收尾的旧会话"带不带宿主工具（按条目不落盘推断不带）。
- 全局配置里的同名服务器；续接时的同名冲突。
- 服务器在收到取消通知之后才应答；对 MCP 调用的权限请求选 `reject`。
- 嵌套的子代理；取消父回合时子代理的宿主工具调用在途。
- 本地模型的遵从率（模型清单里没有本地模型）。
- "取消代替拒绝"为什么不再写空闲标记；应用（而不是探针）走这条路时是否一样。

## 重录

```bash
# 握手、session/new、stdin 关闭后是否退出
script/sublight/acp_probe --cwd /tmp/acp-probe --eof

# 没有任何登录时发一条提示
script/sublight/acp_probe --cwd /tmp/acp-probe --isolated --prompt hi

# 权限请求：先在目录里放 {"permission":{"bash":"ask","edit":"ask"}} 的 opencode.json
script/sublight/acp_probe --cwd /tmp/acp-probe --permission allow_once --prompt 'Run `echo probe`'

# 回合中追问：首个工具调用宣布后发 _session/steering
script/sublight/acp_probe --cwd /tmp/acp-probe --prompt 'Run the shell command `sleep 8 && echo first`' --steer 'Also run `echo steered` afterwards.'

# 收尾方式：命令运行时取消，立即关闭 stdin；或等应答后杀进程组。之后用
# `opencode session export <id>`（在会话目录下运行）看 info.time 里有没有 idle
script/sublight/acp_probe --cwd /tmp/acp-probe --prompt 'Run the shell command `sleep 20 && echo probe`' --permission allow_once --cancel-then-eof
script/sublight/acp_probe --cwd /tmp/acp-probe --prompt 'Run the shell command `sleep 20 && echo probe`' --permission allow_once --cancel --kill

# 续接不存在的会话；会话清单（第二页用上一页的 nextCursor）；重放；关闭
script/sublight/acp_probe --cwd /tmp/acp-probe --resume ses_dc9600000ffeSublightProbeX --eof
script/sublight/acp_probe --cwd /tmp/acp-probe --no-session --then session/list '{"cwd": "$CWD"}' --eof
script/sublight/acp_probe --cwd /tmp/acp-probe --load ses_… --eof
script/sublight/acp_probe --cwd /tmp/acp-probe --prompt 'Run the shell command `echo probe`' --permission reject_once --then session/close '{"sessionId": "$SESSION"}' --eof

# 设置：先改模型再发提示（看 usage_update 的 size）；回合中改；改后不发提示，再续接或新开看 currentValue
script/sublight/acp_probe --cwd /tmp/acp-probe --before session/set_config_option '{"sessionId": "$SESSION", "configId": "model", "value": "<另一个模型>"}' --prompt 'Reply with the single word OK.' --eof
script/sublight/acp_probe --cwd /tmp/acp-probe --prompt 'Run the shell command `sleep 4 && echo probe`, then reply with the single word DONE.' --permission allow_once --during session/set_config_option '{"sessionId": "$SESSION", "configId": "model", "value": "<另一个模型>"}' --eof
script/sublight/acp_probe --cwd /tmp/acp-probe --before session/set_config_option '{"sessionId": "$SESSION", "configId": "model", "value": "<另一个模型>"}' --eof
script/sublight/acp_probe --cwd /tmp/acp-probe --resume ses_… --eof
script/sublight/acp_probe --cwd /tmp/acp-probe --eof

# 带 MCP 服务器开会话（这里是两个连不上的）
script/sublight/acp_probe --cwd /tmp/acp-probe --mcp '[{"name": "probe-missing", "command": "/nonexistent/probe-mcp", "args": [], "env": []}, {"type": "http", "name": "probe-http", "url": "http://127.0.0.1:9/mcp", "headers": []}]' --prompt 'Reply with the single word OK.' --eof

# 宿主工具：带探针服务器开会话，调用一次。两份日志都带墙上时间 at，可以按时间合并
HOST='[{"name": "host", "command": "'$PWD'/script/sublight/mcp_probe_tool", "args": ["--log", "/tmp/acp-probe/mcp.jsonl", "--exec"], "env": [{"name": "PROBE_TOKEN", "value": "marker-1"}]}]'
script/sublight/acp_probe --cwd /tmp/acp-probe --mcp "$HOST" --permission allow_once --prompt 'Use the host run_command tool to run `echo hi`.' --eof

# 长调用与取消：服务器对含 slow 的命令等 60 秒；MCP 日志里出现调用 3 秒后取消，再发下一条
script/sublight/acp_probe --cwd /tmp/acp-probe --mcp '<同上，args 加 "--delay", "60", "--delay-match", "slow">' --prompt 'Use the host run_command tool to run `echo slow`.' --cancel --cancel-mcp-log /tmp/acp-probe/mcp.jsonl --cancel-delay 3 --eof

# 按进程注入配置：禁用 shell、加指令文件
script/sublight/acp_probe --cwd /tmp/acp-probe --mcp "$HOST" --env OPENCODE_CONFIG_CONTENT '{"permission":{"bash":"deny"},"instructions":["/tmp/acp-probe/host-prompt.md"]}' --prompt 'Print the current date.' --eof

# 子代理在父回合结束后还在跑：提示返回后继续记录，直到 25 秒没有消息
script/sublight/acp_probe --cwd /tmp/acp-probe --mcp "$HOST" --prompt 'Delegate to a subagent: run `echo child` with the host tool.' --linger-quiet 25 --eof

# 直接调用：禁用 execute，会话带入的服务器以 host_run_command 的名字被调用
script/sublight/acp_probe --cwd /tmp/acp-probe --mcp "$HOST" --env OPENCODE_CONFIG_CONTENT '{"permission":{"execute":"deny"}}' --permission allow_once --prompt 'Use the host run_command tool to run `echo direct`.' --eof

# 取消代替拒绝之后有没有空闲标记：目录里放 {"permission":{"bash":"ask"}} 的 opencode.json，
# 然后在该目录下 `opencode session export <id>`，看 info.time 里有没有 idle
script/sublight/acp_probe --cwd /tmp/acp-probe --permission cancel_turn --prompt 'Run the shell command `echo probe`.' --linger-quiet 6 --eof
```

`acp_probe` 在读超时时会先发 `session/cancel` 并等回合返回，不再直接杀进程。实测时不要用 `--permission reject_once`（默认值）回答真实的权限请求，除非就是要测它：选 `reject` 会留下没收尾的会话。

未实测：认证失败时的错误码、空闲时 `_session/steering` 的应答、在另一个目录续接会话、`session/set_config_option` 改推理强度和模式（只测了模型）、透传的 MCP 服务器与 OpenCode 自己配置的服务器同名时谁生效。
