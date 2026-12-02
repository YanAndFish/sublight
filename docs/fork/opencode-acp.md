# OpenCode 的 ACP 线上行为（实测记录）

M3 的本地 Agent 后端按这里记录的形状实现。样本用 `script/sublight/acp_probe` 录制，路径和模型清单做了删减。OpenCode 升级后重录一遍并更新本文件。

- 录制日期：2026-12-01
- 版本：OpenCode 2.4.2（`opencode acp`），macOS arm64
- 重录命令见文末

## 结论

| 项目 | 实测结果 | 对实现的影响 |
|---|---|---|
| 协议版本 | 1 | 与客户端的 `PROTOCOL_VERSION` 一致 |
| 会话续接 | `loadSession: true`，`sessionCapabilities.resume` 存在 | 重启后用 `session/resume` 续接 |
| 回合中追问 | `_meta.steering.supported: true` | `TurnDriver` 走 `_session/steering`，不必先取消 |
| MCP | `http: true`，`sse: false` | 只透传 stdio 和 http 服务器 |
| 提示能力 | `embeddedContext`、`image` | 文本附件可内嵌；图片留待后续 |
| 认证方式 | 一项：`opencode-login`，说明为 "Run `opencode auth login` in the terminal" | 登录提示沿用这句话，应用不代办 |
| 未登录时发提示 | **不报错**。回落到自带的免费模型正常作答 | 不做登录预检；认证错误只是边缘情况 |
| 模型、推理强度、模式 | 都在 `session/new` 的 `configOptions` 里，类别为 `model`、`thought_level`、`mode`，每项带 `name`、`currentValue` | 模型选择器读这里；`AcpAdvertisedSetting` 需要加这两个可选字段 |
| 配置变化 | 回合中会发 `config_option_update` | 模型清单可能在会话建立后更新 |
| stdin 关闭 | 进程以 0 退出 | 应用退出时不会留下孤儿进程 |
| 命令的权限请求 | `tool_call`（pending，无命令）→ `tool_call_update`（in_progress，带命令）→ `session/request_permission` | 请求到达时命令已知；请求体自带标题和 `rawInput.command` |
| 修改文件的权限请求 | 请求体的 `content` 带完整差异（`oldText`、`newText`） | 确认框可以直接显示差异 |
| 权限选项 | `once`（allow_once）、`always`（allow_always）、`reject`（reject_once） | 没有 reject_always |
| 修改文件（edit 工具） | 差异内容只出现在权限请求和 `completed` 通知里，宣布和 in_progress 时没有 | 映射器要能处理迟到的差异 |
| 新建文件（write 工具） | 全程没有差异内容，`rawInput` 为 `{path, content}`；在 `edit: ask` 下也没有发权限请求 | 按现状会渲染成通用工具调用，需要归一化成差异 |
| 其他通知 | `available_commands_update`、`usage_update` | 映射器丢弃，无影响 |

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

### 回合结束

```json
{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn","usage":{"inputTokens":4005,"outputTokens":51,"totalTokens":38143,"thoughtTokens":295,"cachedReadTokens":33792},"_meta":{}}}
```

## 重录

```bash
# 握手、session/new、stdin 关闭后是否退出
script/sublight/acp_probe --cwd /tmp/acp-probe --eof

# 没有任何登录时发一条提示
script/sublight/acp_probe --cwd /tmp/acp-probe --isolated --prompt hi

# 权限请求：先在目录里放 {"permission":{"bash":"ask","edit":"ask"}} 的 opencode.json
script/sublight/acp_probe --cwd /tmp/acp-probe --permission allow_once --prompt 'Run `echo probe`'
```

未实测：`session/resume` 的应答、`session/cancel` 后的 `stopReason`、认证失败时的错误码、`_session/steering` 的应答。这些在 S1 和 S6 用假 agent 覆盖逻辑，再用真实 OpenCode 冒烟。
