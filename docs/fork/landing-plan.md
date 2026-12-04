# Warp 精简分叉落地计划（第一阶段：仅支持 OpenCode）

- 编写日期：2026-12-01
- 上游基线：`warpdotdev/warp` master，提交 `686a64a2`（2026-11-30）
- 依据：此前的可行性调查（源码只读检视 + 条款核查）。尚未做过实际构建，涉及工作量的数字均为粗估。
- 本文不构成法律意见，公开发布前建议请律师过一遍第 2、3 节。
- 2026-12-04 修订：改正项目定位（第 1 节），M4 由"本地模型"换成"宿主工具"，原 M4 的内容并入 M5，第 7 节的后续阶段重排。M0–M3 各节是当时的计划原文，没有改；实际做法与偏差见 [progress.md](progress.md)。

产品名定为 **Sublight**（小写标识 `sublight`，中文可称"亚光速"），取 Warp（曲速、超光速）的反义。定名依据与未完成的检索见第 3.1 节。

---

## 1. 目标与范围

### 定位

Sublight 要做的是**不依赖后端驱动的 AI 原生终端**，不是"完全离线的终端"。

上游把 Agent 循环放在自己的服务端，这是它的运营壁垒；客户端开源之后，循环可以换个地方跑。路线分两段：

1. **现在**：循环由用户本机已有的代理客户端驱动（第一个是 OpenCode，经 ACP）。
2. **之后**：Sublight 自己做 harness（第 7 节）。

两段有一条共同的要求：**工具调用发生在 Sublight 里**。Sublight 本身就是终端，代理的命令应该在用户眼前的面板会话里跑（包括面板连着 SSH 的时候），而不是在代理进程自己的 shell 里。M3 只做到了"循环在本机"，工具仍在代理一侧，M4 补上这一条。

"离线"在本项目里只有一个意思：不连接 Warp 的服务端（合规红线 C4）。代码里的 `offline` 模式指的就是这个，不是断网。模型在本地还是在云上由用户的代理决定，"断开外网只用本地模型"不是产品目标，也不再单列里程碑。

### 第一阶段要做到

1. 一个改了名、换了标识的独立应用，能在不登录、不连接任何 Warp 服务器的情况下作为终端正常使用。
2. 原生 Agent 面板由用户本机安装的 **OpenCode** 驱动（经 ACP 协议，`opencode acp`）。
3. 代理的工具调用由 Sublight 执行：命令在对话所在的终端面板里运行，由 Sublight 审查权限，以原生样式显示。
4. 模型由代理自己的 provider 配置决定（云端或 Ollama、LM Studio 等本地端点），应用本身不经手任何模型密钥。
5. 以 AGPL-3.0 公开源码并可分发。

### 第一阶段明确不做

- Claude Code、Antigravity、Codex、Gemini 等其他 CLI 的面板接入（它们在终端里直接运行不受影响）。
- 自研本地 agent 循环（后续阶段的规划方向，见第 7 节）。
- 依赖服务端的单次请求类 AI 功能（自然语言转命令、提示建议等）的本地化重写，第一阶段直接关闭。
- Warp Drive、团队、会话共享、云端 Agent 的任何替代实现。

---

## 2. 合规红线

以下各条在整个项目周期内都必须成立，建议写进仓库的贡献指南并在 CI 里尽量自动检查。

| 编号 | 约束 | 来源 |
|---|---|---|
| C1 | 整个分叉以 AGPL-3.0 发布；随二进制提供对应源码；显著标注"已修改"及日期；保留原版权声明 | AGPL 第 5、6 条 |
| C2 | `warpui`、`warpui_core` 保持 MIT，保留其许可证文件 | 上游 `LICENSE-MIT` |
| C3 | 不使用 Warp 的名称、图标、logo 作为产品标识 | 未找到任何商标授权；AGPL 不授予商标权 |
| C4 | 发布版不向任何 `*.warp.dev` 主机发起请求，不内置 Warp 的 Firebase key | Warp 服务条款 2.3 条 |
| C5 | 应用不读取、存储、转发 OpenCode 或任何模型服务商的凭据；登录由用户在终端里用 `opencode auth login` 自行完成 | 通用原则，也为后续接入其他 CLI 留出合规空间 |
| C6 | 不修改 OpenCode 二进制；产品名和功能名不含"OpenCode"，只在说明文字里写"支持 OpenCode" | OpenCode 为 MIT 许可，但名称归其所有者 |
| C7 | README 与"关于"页写明：本项目与 Warp（Denver Technologies, Inc.）及 OpenCode 无隶属或背书关系 | 降低混淆风险 |

---

## 3. 改名与品牌剥离

### 3.1 定名：Sublight

**含义**：Warp 指曲速，即超光速；Sublight 是亚光速。寓意是不上云、不走捷径，老老实实在本地跑。名称不含"warp"字样，读音和字形都不相近。

**已做的初步查重（2026-12-01）**

| 渠道 | 结果 |
|---|---|
| crates.io、PyPI | 未占用 |
| Homebrew（formula 与 cask） | 未占用 |
| npm | 已有同名包（0.0.10，无描述，2022 年后未更新）；如需发布 npm 包，改用带作用域的包名 |
| GitHub | 用户名 `sublight` 已被占用（空账号），组织名需用变体；同名仓库只有几个十几星的小项目，无终端或开发工具 |
| 域名 | `sublight.dev`、`.app`、`.io`、`.com` 已被注册；`sublight.sh`、`sublight.run`、`getsublight.com` 未见解析记录，是否可注册需到注册商确认 |
| 同名软件 | 有一款 Windows 字幕下载工具叫 Sublight（发行方 Sublight Labs），领域不同，但同属软件类 |

**尚未完成，开工前必须补上**

1. 正式商标检索：USPTO、WIPO Global Brand Database、中国商标网，重点看第 9 类（软件）和第 42 类（软件服务）。上面的查重只覆盖了网页搜索和包管理器，不能替代这一步。
2. 特别确认 Sublight Labs 是否持有注册商标及其覆盖范围。
3. 注册域名和 GitHub 组织，据此确定 Bundle ID 的反向域名前缀。

**被否决的候选**

| 候选 | 反义关系 | 否决原因 |
|---|---|---|
| Weft | 经线（warp）对纬线（weft），最工整 | 撞名严重：已有同名的 AI 编排语言（约 2000 星）和 AI 开发命令行工具，且存在第 42 类的 WEFT 注册商标 |
| Woof | "warp and woof"，纬线的旧称 | Homebrew 已有同名 formula，另有多个知名同名项目 |
| Impulse | 星际迷航里曲速引擎对脉冲引擎 | 通用词，同名项目多 |
| Unwarp、Dewarp | 直接取反 | 名称包含"warp"，违反 C3 |

如果正式检索发现 Sublight 有障碍，按 3.4 集中品牌常量后，更名只需改一处。

### 3.2 必须替换的用户可见标识

| 项目 | 当前值 | 新值 | 位置 |
|---|---|---|---|
| 应用显示名、可执行文件名 | `WarpOss`、`warp-oss` | `Sublight`、`sublight` | `app/src/bin/oss.rs`（内嵌 Info.plist）、`app/Cargo.toml` 的 `default-run` |
| Bundle ID / AppId | `dev.warp.WarpOss` | `<反向域名>.Sublight`，域名注册后确定 | `app/src/bin/oss.rs`、`crates/warp_core/src/paths.rs` |
| URL scheme | `warposs` | `sublight` | `app/src/bin/oss.rs` |
| 配置目录 | `.warp-oss` | `.sublight` | `crates/warp_core/src/paths.rs` |
| 日志文件名 | `warp-oss.log` | `sublight.log` | `app/src/bin/oss.rs` |
| 命令行工具名 | `warp-oss`、`warpctrl-oss`、`oz*` | `sublight`、`sublightctl`；`oz*` 随云端 Agent 一并移除 | `crates/warp_core/src/channel/mod.rs` |
| 图标与 `.desktop` 文件 | `dev.warp.WarpOss.desktop` 等 | 新图标；`<反向域名>.Sublight.desktop` | `app/channels/oss/` |
| Logo 与安装器图片 | `warp-logo-*.svg`、`warp-logo.bmp`、`script/warp.svg` | 自行设计 | `app/assets/bundled/svg/`、`script/windows/installer-images/` |
| 字体里的 Warp 字形 | — | 移除或换成新字形 | `script/patch_font_with_warp_glyph` 及其产物 |
| 界面文案 | 约 1100 处含"Warp"的字符串字面量 | 引用品牌常量 | `app/src`、`crates` |
| 功能名 | Warp Drive、Oz、Warpify、Agent Mode 等 | 保留的功能改用描述性名称（如"Agent 面板"），其余随功能移除 | 界面文案、菜单、设置页 |
| 文档链接 | 约 150 处 `docs.warp.dev` | 指向自己的文档，或移除 | 全仓库 |
| 终端标识环境变量 | 如 `TERM_PROGRAM`（具体取值待核对） | `Sublight`（见 3.5） | 终端启动与 shell 集成代码 |

### 3.3 保留不动的内容

- **内部标识符**：crate 名（`warp_core`、`warpui` 等）、模块名、类型名、内部环境变量前缀。它们不面向用户，不构成商标使用；保留能大幅减少与上游合并时的冲突。
- **版权声明**："Copyright (C) 2020-2026 Denver Technologies, Inc." 必须保留，在其后追加分叉方的版权行。
- **许可证文件**：`LICENSE-AGPL`、`LICENSE-MIT` 原样保留。

### 3.4 做法建议

- 把所有品牌字符串集中到一个常量模块，界面文案改为引用常量。这样上游新增含"Warp"的文案时，一次检查就能发现。
- CI 增加一项检查：在构建产物和用户可见资源里搜索 `Warp`、`warp.dev`、`Oz`，命中即失败（对版权声明、许可证、致谢页设白名单）。

### 3.5 待决定

- `TERM_PROGRAM` 等终端标识是否更换。更换更干净，但依赖该值识别 Warp 的第三方工具会失去适配。建议更换，并在文档里说明。
- 是否保留自动为 OpenCode 安装 Warp 官方通知插件的逻辑（`app/src/terminal/cli_agent_sessions/plugin_manager/opencode.rs`）。该插件带 Warp 品牌且许可证未核实，建议第一阶段默认关闭自动安装。

---

## 4. 里程碑

### M0 仓库与构建基线（约 1 周）

- 在 GitHub 分叉 `warpdotdev/warp`，保留 `upstream` 远端。
- 分支策略：`upstream-mirror` 只跟随上游；`main` 是打过补丁的分支。每 1–2 周从上游合并一次。
- 不改任何代码，按上游说明构建并运行 `warp-oss`（`./script/bootstrap` 后 `cargo run`），确认 macOS 上可用。
- 搭建 CI：构建、`./script/presubmit`、许可证检查（`cargo-about`、`cargo-deny`）。
- 核对外部 git 依赖的许可证。已确认：`warp-proto-apis`（AGPL）、`session-sharing-protocol`（AGPL）、`command-corrections`（MIT）、`workflows`（Apache-2.0）、`command-signatures`（MIT）。**待确认**：`warp-completion-metadata`。上游 `about.toml` 里"这些 crate 尚无许可证"的注释已过时。

**验收**：未修改的 OSS 构建能启动并正常执行命令；CI 通过。

### M1 改名与品牌剥离（约 1–2 周）

- 完成第 3.1 节剩余的正式商标检索，注册域名与 GitHub 组织。
- 按 3.2 的表逐项替换，按 3.4 集中品牌常量并加 CI 检查。
- 新图标与 logo 自行设计，不沿用任何上游图形元素。
- 新增 `NOTICE` 文件：说明本项目基于 Warp 客户端修改、修改起始日期、上游仓库地址、C7 的免责声明。

**验收**：应用名、Dock 图标、菜单、关于页、配置目录均为新标识；CI 的品牌字符串检查通过。

### M2 切断闭源后端（约 3–6 周）

原则：**先在运行时禁用并隐藏，暂不大规模删代码**，以控制与上游的合并成本。

1. **清空服务器配置**
   - `app/src/bin/oss.rs` 目前使用 `WarpServerConfig::production()` 和 `OzConfig::production()`，指向 `app.warp.dev`、`rtc.app.warp.dev`、`sessions.app.warp.dev`、`oz.warp.dev`，并内置 Firebase key。
   - 改为"无服务器"配置：把相关字段改成可选，或新增一个 `offline()` 构造并让所有网络入口在无配置时直接返回。
2. **关闭依赖后端的功能并隐藏入口**

   | 功能 | 处理 |
   |---|---|
   | 登录、注册、匿名用户 | 移除入口；保留默认开启的 `skip_firebase_anonymous_user` 行为，直接进入工作区 |
   | Warp Drive、云对象、工作区与团队 | 隐藏面板与菜单 |
   | 会话共享 | 关闭相关 cargo feature（`viewing_shared_sessions`、`creating_shared_sessions` 等） |
   | 计费、用量、定价、推荐奖励 | 隐藏设置页与横幅 |
   | Oz 云端 Agent、环境、编排 | 隐藏入口，关闭相关开关 |
   | 服务端实验分组 | 改为本地固定默认值 |
   | 遥测、崩溃上报、自动更新 | OSS 通道已为 `None`；确认 `crash_reporting`、`autoupdate` 两个 cargo feature 保持关闭 |
   | 云端 MCP 库与托管 MCP | 隐藏；本地 MCP 客户端保留 |
   | 语音输入 | 关闭（转写在服务端） |
   | 代码库向量索引 | 关闭（向量计算与检索在服务端） |
   | 自然语言转命令、提示建议、旧版助手 | 第一阶段关闭 |
   | 下一条命令预测 | 仅保留本地历史与补全部分，去掉服务端回退 |
   | 更新日志、资源中心等拉取远程内容的界面 | 隐藏或改为静态内容 |

3. **网络出口验证**
   - 增加一项集成测试：在拦截代理下启动应用并走一遍主要流程，断言没有任何到 `warp.dev` 及其子域、Firebase、RudderStack、Sentry 的连接。
   - 发布前再用系统级抓包人工复核一次。

**验收**：全新安装、断开外网时，终端、分屏、补全、主题、本地 MCP 均可用；出口测试通过；界面上看不到登录、Drive、团队、计费入口。

### M3 OpenCode 接入原生 Agent 面板（约 4–8 周）

仓库里已有 ACP 客户端（`app/src/ai/agent_sdk/driver/harness/acp/`），能把 ACP 的 `session/update` 映射为原生 Agent 界面事件。目前有三个缺口：OpenCode 未注册为 ACP 适配器；该客户端只能通过 `oz agent run` 命令行触发；它耦合了服务端接口。

1. **注册 OpenCode 的 ACP 适配器**
   - `acp/manifest.rs` 的 `default_adapter` 当前对 `Harness::OpenCode` 返回 `None`。新增条目：程序 `opencode`，参数 `["acp"]`（写法参照同文件里 Gemini 的条目）。
   - 补齐其余按 harness 分支的位置：`acp/mod.rs`、`acp/turn_failure.rs`、`acp/cli_transcript.rs`、`driver/harness/mod.rs`、`driver/mcp_startup.rs`、`harness_availability.rs`。
   - 删除 `app/src/ai/agent_sdk/mod.rs` 里"opencode 只支持本地子代理启动"的限制。
   - 安装检测：`local_harness_setup.rs` 增加对 `opencode` 可执行文件的检查，缺失时提示安装并给出官方文档链接。
   - 登录检测：登录状态检查命令待查 OpenCode 文档确定；未登录时提示用户在终端运行 `opencode auth login`，应用不代办。
2. **与服务端解耦**
   - `acp/mod.rs` 的 `build_runner` 接收具体类型 `Arc<ServerApi>`，用于任务消息收件箱（`inbox.rs`）、附件下载（`attachments.rs`）、会话续接（`resume.rs`）和转录上传。
   - 为这几处抽出窄接口，提供纯本地实现：收件箱为空实现，附件只支持本地文件，转录只落本地 SQLite，不上传。
   - 去掉对任务 ID、团队范围、服务端下发的可用 harness 列表的依赖。
3. **接入图形界面**
   - 新增交互入口：用户在 Agent 输入框提交后，在当前终端会话里启动 `opencode acp`，创建一个 `ConversationDriver::ExternalHarness` 类型的对话（`app/src/ai/agent/conversation_driver.rs`）。
   - 复用现有的后续提问、取消、排队提示通道（`acp/turn_driver.rs` 里的 `ExternalHarnessPrompt`、`ExternalHarnessCancel`）。
   - 现有图形界面侧的本地启动（`app/src/pane_group/pane/local_harness_launch.rs`）走的是 `opencode --prompt` 加伪终端，并依赖 Oz 主代理和服务端任务，不能直接复用，只作参考。
4. **解除 AI 的登录门槛**
   - `app/src/settings/ai.rs` 的 `is_any_ai_enabled` 对未登录用户返回 false。改为：已检测到可用的 OpenCode 即视为可用。该函数有约 300 处引用，只改函数本身。
   - 去掉额度、用量、升级提示相关的界面分支。
5. **模型与模式选择**
   - 模型列表改为来自 OpenCode 的 ACP 会话配置（参考 `acp/model_config.rs`），不再用服务端下发的模型列表。
6. **权限、文件与 MCP**
   - 核对 ACP 权限请求到界面确认框的映射（`acp/policy.rs`），以及 `fs/*` 方法、终端命令的执行路径。
   - 把用户在应用里配置的本地 MCP 服务器透传给 OpenCode（`acp/mcp_projection.rs`）。
7. **测试**
   - 仓库自带脚本化的假 ACP agent（`acp/testdata/fake_agent.mjs`），用它覆盖：流式文本、工具调用、文件编辑差异、权限确认、取消、多轮对话、进程异常退出。
   - 再用真实 OpenCode 做端到端冒烟测试。

**验收**：未登录状态下，在 Agent 面板输入任务，OpenCode 完成"读文件、改文件、跑命令"的完整回合，差异与命令块以原生样式展示；可取消、可追问；重启后本地历史可见；全程无 `warp.dev` 请求。

### M4 宿主工具：代理用 Sublight 的能力（约 3–5 周）

M3 之后回合由本机代理驱动，但工具调用发生在代理自己的进程里：命令不在用户的面板会话里跑，SSH 面板完全用不了。M4 让代理经它自己的工具调用机制用上 Sublight 的能力。设计、边界情况和提示文本草稿见 [host-tools.md](host-tools.md)，这里只列要点。

做法（2026-12-02 定的方向，2026-12-04 细化）：Sublight 把能力做成 MCP 工具，只交给它自己启动的代理进程；同时用只注入给该进程的配置禁用与之重叠的内置工具；会话开头用一段提示明确要求代理使用它。

1. **先实测**（2026-12-04 已做两轮，结果在 opencode-acp.md，设计已按结果修订）：代理是否把会话的 MCP 服务器存进会话库、桥进程由谁启动、MCP 调用的超时与取消、调用在 ACP 上的外壳形状、系统级指令能否按进程注入、提示的遵从率。
2. **宿主工具层**：应用内的一层接口，负责鉴别（调用属于哪个对话和面板、现在是否还作数）、审查、执行、显示。MCP 只是它的一个入口，后面自为 harness 时直接调用同一层。
3. **入口**：`sublight` 自身的一个工作子命令作为 stdio MCP 服务器（桥），经应用状态目录下的 Unix 套接字连到应用。服务器条目只放进 Sublight 发出的 `session/new`、`session/resume`，不写任何代理配置文件。对 OpenCode 另按进程禁用它的 `execute` 包装工具，让调用变成一次一张卡片。
4. **第一个工具**：在对话所绑定的面板会话里运行命令，走上游的 `shell_command` 执行器。只做这一个，实机验证后再定第二个。
5. **权限由 Sublight 审查**：代理不为 MCP 调用询问用户，所以执行前由 Sublight 判定放行、询问或拒绝，默认询问，规则复用上游的执行配置。拒绝只让这次调用失败，不结束回合。
6. **一次调用只显示一次**：以 Sublight 的原生块为准，隐藏代理在 ACP 上为同一次调用宣布的那张卡片。
7. **按进程禁用内置工具并注入提示**；宿主工具接不上时，本机面板退回代理自带的工具并提示。
8. **对话之外的调用一律拒绝**：调用方必须是 Sublight 为该对话启动的代理进程的后代并持有该进程的令牌，绑定到对话和面板；只在对话的活动期内执行。别的进程直连、面板已关后的晚到调用、用户停止之后的调用，都落在这条规则里；在代理自己的界面里续聊时实测根本没有这个工具。
9. **远程面板的最小版本**：禁用代理所有操作本机文件的内置工具，只靠宿主工具在远端干活。放在最后，单独验收。

**验收**：见 host-tools.md 第 10 节。概括为：命令出现在面板会话里且只显示一次；默认先问用户，拒绝后回合继续；Sublight 对话之外的调用不执行；在代理自己的界面里新开的对话不受影响，用户的代理配置没有被改动；SSH 面板里能完成一轮完整的读、改、跑。

### M5 发布（约 1–2 周）

- AGPL 合规：仓库公开；发布页附源码压缩包与对应提交号；"关于"页提供源码链接、许可证全文、第三方许可证清单（`cargo-about` 生成）。
- macOS：用自己的开发者证书签名并公证。Linux 与 Windows 是否纳入首发待定。
- 更新机制：首发不带自动更新，提示用户到发布页下载。
- README：功能范围、与上游的差异、安装 OpenCode 的前置步骤、C7 免责声明。
- 本地模型（原 M4，2026-12-04 并入）：本地模型完全由 OpenCode 的 provider 配置负责，应用只在模型选择器里如实展示代理报告的模型（M3 已做）。这里只写文档：以 Ollama 和 LM Studio 为例说明如何在 OpenCode 里配置本地端点，配置格式以 OpenCode 官方文档为准；并用一个本地模型把 M3、M4 的验收场景跑一遍作为冒烟。
- 发布前清单：品牌字符串检查、网络出口测试、许可证检查、全新机器安装测试。

**验收**：第三方按 README 能从源码构建，并能安装发布包完成 M3、M4 的验收场景。

---

## 5. 时间与人力

按一名熟悉 Rust 的开发者估算：

| 里程碑 | 粗估 |
|---|---|
| M0 基线 | 1 周 |
| M1 改名 | 1–2 周 |
| M2 切断后端 | 3–6 周 |
| M3 OpenCode 接入 | 4–8 周 |
| M4 宿主工具 | 3–5 周 |
| M5 发布（含本地模型文档与冒烟） | 1.5–2.5 周 |
| **合计** | **约 13–25 周** |

M1 与 M2 可并行；M3 的第 1、2 步可以在 M2 完成前开始。

---

## 6. 风险与对策

| 风险 | 影响 | 对策 |
|---|---|---|
| 上游极其活跃（`app/src` 约 125 万行，每天有提交），合并冲突持续累积 | 维护成本失控 | 补丁尽量薄：禁用而非删除、品牌字符串集中、新逻辑放新文件；固定 1–2 周合并一次 |
| 上游自己实现了图形界面的 ACP 支持（warpdotdev/warp#7326 仍未关闭） | M3 部分工作被取代 | 这是利好：届时改为合入上游实现，只保留解耦服务端的补丁。M3 的设计尽量贴近上游已有结构 |
| ACP 客户端与服务端的耦合比预期深 | M3 超期 | M3 第 2 步先做一周的技术验证，再定后续排期 |
| 界面里残留依赖登录或服务端数据的分支，运行时才暴露 | 崩溃或空白界面 | M2 的出口测试加上逐页人工走查；对服务端接口统一返回"未配置"错误并在界面兜底 |
| OpenCode 的 ACP 行为随版本变化 | 兼容性问题 | 声明支持的最低版本；CI 里固定一个 OpenCode 版本做端到端测试 |
| 新名称与他人商标冲突 | 被要求更名 | 严格执行 3.1 的检索；品牌常量集中后再次改名成本很低 |
| Warp 服务条款与 AGPL 的关系未在条款中写明 | 法律不确定性 | 严守 C4，不触碰其服务；发布前请律师确认 |
| 代理不听引导，绕开宿主工具（禁用内置工具只是引导，实测代理会改用别的 MCP 服务器执行命令） | M4 的效果打折，命令仍在面板外执行 | 提示放在系统级位置并测遵从率；不把这一套对外说成安全边界；长期靠自为 harness 解决 |
| 把 shell 换成宿主工具后，代理自己的权限询问不再生效 | 命令未经确认就执行 | Sublight 作为执行方审查，默认询问；列为 M4 的硬性验收项 |
| 宿主工具在 Sublight 的对话之外被调用（代理自己的界面续聊、后台服务续跑、别的进程直连） | 命令落进用户没在看的面板，或跑在错误的对话里 | 条目不落盘、令牌按进程且短命、只有 Sublight 发起的回合进行中才执行、默认确认（host-tools.md 第 6 节） |
| 代理的后台服务在重启时接着跑正在 Sublight 里进行的会话（用户启动 OpenCode 桌面版即触发，实测） | 同一个会话多跑一轮，用代理自带的工具，不经 Sublight 的审查 | Sublight 一侧无法阻止；记为已知限制并考虑向 OpenCode 反馈；自为 harness 后不存在 |
| 宿主工具的做法依赖 OpenCode 特有的行为（按进程注入配置、`execute` 外壳） | 换代理或 OpenCode 升级后失效 | 代理特有的事实作为数据挂在代理描述上；没有这份数据的代理退到"只给工具和提示"；升级后重跑实测 |

---

## 7. 后续阶段（仅列方向）

- **Sublight 自为 harness**（2026-12-04 由"可选"改为规划方向）：Sublight 自己跑模型循环，不再借用外部代理。工具直接用 M4 的宿主工具层，所以 M4 里只有桥、令牌、禁用配置和提示是过渡性的。前提：循环需要模型凭据或本地端点，与 C5（应用不经手凭据）冲突，动工前要先改红线；同时移除自定义端点对 localhost 的限制（`crates/ai/src/api_keys.rs`）。
- **宿主工具扩充**：长时间运行与交互式命令的接管、带原生差异审阅的读写文件、远程面板的文件工具（host-tools.md 第 3 节的候选表）。每加一个都先实机验证上一个。
- **单次请求类功能本地化**（自然语言转命令、下一条命令预测、提示建议）：直接调用本地 OpenAI 兼容端点。同样受 C5 约束，和自为 harness 一起考虑。
- **接入其他代理客户端**。M3、M4 的实现按 ACP 通告的能力和代理描述上的数据行事，不按代理名字，接入成本主要在合规评审和实测：
  - Antigravity：条款明确允许经 ACP 包装未修改的 harness，但条款在 2026 年 11 月底刚改写，需复核当时的文本。
  - Claude Code：官方条款未直接覆盖"第三方应用拉起本机已登录的 CLI"，属灰区，接入前应取得书面确认，或仅支持 API key、Bedrock、Vertex。
  - Codex：OpenAI 条款此前只查到二手来源，需核对原文。
- 逐步删除已禁用的后端代码（可选）。

---

## 8. 开工前需要你决定的事项

1. ~~产品名称~~：已定为 Sublight，待正式商标检索确认（第 3.1 节）。
2. 首发平台：仅 macOS，还是同时支持 Linux、Windows。
3. `TERM_PROGRAM` 等终端标识是否更换（第 3.5 节）。
4. 是否保留仓库里的终端界面版本（`crates/warp_tui`，约 9.5 万行）。不保留可减少改名与维护面。
5. 发布主体：个人名义还是组织名义（影响签名证书与版权行）。
