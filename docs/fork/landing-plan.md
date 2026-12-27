# Warp 精简分叉落地计划（第一阶段）

- 编写日期：2026-12-01
- 上游基线：`warpdotdev/warp` master，提交 `686a64a2`（2026-11-30）
- 依据：此前的可行性调查（源码只读检视 + 条款核查）。尚未做过实际构建，涉及工作量的数字均为粗估。
- 本文不构成法律意见，公开发布前建议请律师过一遍第 2、3 节。
- 2026-12-04 修订：改正项目定位（第 1 节），M4 由"本地模型"换成"宿主工具"，原 M4 的内容并入 M5，第 7 节的后续阶段重排。M0–M3 各节是当时的计划原文，没有改；实际做法与偏差见 [progress.md](progress.md)。
- 2026-12-04 再次修订（同日）：M4 由"宿主工具"换成"Sublight 自为 harness"，宿主工具搁置。原因和设计见 [native-harness.md](native-harness.md)。随之改写第 1 节的路线、红线 C5、M4 一节、第 5–7 节。本次修订只有读码作依据，没有构建或运行；已定的做法、未决事项和待验证的假设分别在 native-harness.md 第 5、6、7 节。
- 2026-12-27 修订：按 2026-12-26 的决定和 M5 实际做出来的东西改写 M5 一节（改动处写明原文）、第 5 节 M5 一行和第 8 节第 2、3、5 项；第 3.5 节由"待决定"改成"已决定"，第 6 节"提示与工具定义"一行去掉本地模型的实测。首发用 ad-hoc 签名、不公证，只出 Apple Silicon（arm64），检查更新是新增的第二个网络出口，不做本地模型的冒烟。进度见 [progress.md](progress.md) 的 M5 一节，发布步骤见 [release.md](release.md)。

产品名定为 **Sublight**（小写标识 `sublight`，中文可称"亚光速"），取 Warp（曲速、超光速）的反义。定名依据与未完成的检索见第 3.1 节。

---

## 1. 目标与范围

### 定位

Sublight 要做的是**不依赖后端驱动的 AI 原生终端**，不是"完全离线的终端"。

上游把 Agent 循环放在自己的服务端，这是它的运营壁垒；客户端开源之后，循环可以换个地方跑。循环有两种跑法，并存：

1. **Sublight 自为 harness**（M4，主线）：Sublight 自己调模型，直连用户在设置里配置的端点。上游的循环本来就分两半，服务端只做"推理"，历史、渲染、权限、工具执行都在客户端；M4 把服务端那一半换成进程内的组件。工具调用因此天然发生在 Sublight 里：命令在用户眼前的面板会话里跑，改文件走原生的差异审阅。
2. **外部代理**（M3，已做）：循环由用户本机已有的代理客户端驱动（第一个是 OpenCode，经 ACP）。保留它，是给想沿用已有代理客户端的用户用。这种方式下工具仍在代理一侧执行，这是它固有的局限；让外部代理用上 Sublight 终端的"宿主工具"方案（原 M4）已搁置，见 [host-tools.md](host-tools.md)。

"离线"在本项目里只有一个意思：不连接 Warp 的服务端（合规红线 C4）。代码里的 `offline` 模式指的就是这个，不是断网。模型在本地还是在云上由用户配置的端点（或用户的代理）决定，"断开外网只用本地模型"不是产品目标，也不再单列里程碑。

### 第一阶段要做到

1. 一个改了名、换了标识的独立应用，能在不登录、不连接任何 Warp 服务器的情况下作为终端正常使用。
2. 原生 Agent 面板可以由用户本机安装的 **OpenCode** 驱动（经 ACP 协议，`opencode acp`）。
3. 原生 Agent 面板可以由 Sublight 自己驱动：用户在设置里填模型端点和密钥，Sublight 直连该端点跑循环，工具由上游客户端已有的本地执行器执行，权限由上游的执行配置审查。
4. 密钥的规矩：自为 harness 只用用户在 Sublight 设置里自己填的密钥或端点；外部代理的凭据由代理自己管，应用不碰。
5. 以 AGPL-3.0 公开源码并可分发。

### 第一阶段明确不做

- Claude Code、Antigravity、Codex、Gemini 等其他 CLI 的面板接入（它们在终端里直接运行不受影响）。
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
| C5 | 应用不读取、提取、借用其他代理工具（OpenCode、Claude Code、Codex 等）的凭据、令牌或登录态，不做订阅类 OAuth 登录；外部代理的登录由用户在终端里自行完成。自为 harness 只使用用户在 Sublight 设置里自己填写的模型 API Key 或端点，存系统钥匙串，只发往用户配置的那个端点（2026-12-04 改写，原文是"不读取、存储、转发任何模型服务商的凭据"） | 借用别的工具的额度可能违反服务商的用户协议，导致用户被封号；也为接入其他 CLI 留出合规空间 |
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

### 3.5 已决定（原题"待决定"）

- `TERM_PROGRAM` 改为产品名 `Sublight`（2026-12-01 决定），值在 `crates/warp_core/src/brand.rs`，根目录的 README 里写明了。代价是依赖该值识别 Warp 的第三方工具会失去适配（2026-12-27 改写，原文是"`TERM_PROGRAM` 等终端标识是否更换。更换更干净，但依赖该值识别 Warp 的第三方工具会失去适配。建议更换，并在文档里说明"）。
- 不提供 Warp 官方的 OpenCode 通知插件。功能开关 `OpenCodeNotifications` 在离线模式下强制关闭（2026-12-02，`crates/warp_core/src/offline.rs`），应用不会提示安装它（2026-12-27 改写，原文是"是否保留自动为 OpenCode 安装 Warp 官方通知插件的逻辑（`app/src/terminal/cli_agent_sessions/plugin_manager/opencode.rs`）。该插件带 Warp 品牌且许可证未核实，建议第一阶段默认关闭自动安装"）。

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

### M4 Sublight 自为 harness（粗估 5–8 周，未经验证）

设计、依据、已定的做法、待定事项、验证清单和各步验收都在 [native-harness.md](native-harness.md)，以那里为准；这里只列要点。进度见 [progress.md](progress.md)。

做法：在客户端把请求发给服务端的那一处（`app/src/ai/agent/api/impl.rs`）接出一个进程内的组件，它拿到的请求已经带着完整历史、可用工具和用户配置的端点，它调模型并把输出翻译成客户端本来就会消费的事件流。循环、历史、渲染、权限、工具执行都用上游客户端已有的。

0. **先验证**：动工前的假设逐条验证（native-harness.md 第 7 节），每一步有自己的准入条件。
1. **最小对话闭环**：端点设置可达；回环和私有网段的端点允许 http、允许不填密钥，其余仍要求 https 和密钥；harness 先支持 OpenAI Chat Completions，只做纯文本；引擎用一个全局设置在"直连模型"和"外部代理"之间切换。第一版只支持自定义端点（用户填地址、协议、模型名、密钥），不带模型目录。
2. **工具**：命令、读文件、改文件（原生差异审阅）、搜索、向用户提问；权限设置页可达。只是要等它跑完的命令由 harness 代等到结束，不为此调模型；要交互的命令这一步不支持。会结束用户 shell 会话的命令在下发前拦下。命令的风险标记不信模型的自报，一律按危险处理，只由允许清单和拒绝清单决定是否自动执行。
3. **要交互的长命令**：上游这一块是服务端编排的子任务，不是"多调几个工具"。做法是 harness 照上游发子任务那套事件，并为子任务单独跑模型调用；不改客户端。
4. **上下文占用与压缩**（2026-12-17 并入）：工具栏显示上下文占用；对话接近模型的上下文窗口时由 harness 自动压缩，也可以用 `/compact` 手动压缩；窗口大小在端点配置里按模型填。
5. **不算 M4、各自单列**：其余两种协议与思考内容、MCP 工具、远程（SSH）面板、按对话选引擎。

提示和工具说明自己写。参考 OpenCode 的开源实现和上游服务端的一轮抓包，都只读做法、不取用代码或文本；与模型端点之间的 API 结构按各协议的官方文档写（native-harness.md 5.1 节、第 8 节）。

**验收**：用户在设置里填一个端点，在本机面板里完成"读文件、改文件、跑命令"的多步回合；命令是面板里的原生命令块，改文件经原生差异审阅；默认配置下命令先问用户，任何配置下命令都不会因缺省的风险标记而自动执行；长时间运行的命令代理能读、能写，用户能接管；可取消、可追问、重启后能续；引擎设为外部代理时 M3 的验收场景照旧通过；密钥不出现在日志里；除用户配置的端点外没有新的网络出口。各步的验收细则在 native-harness.md 第 10 节。

### M5 发布（约 1–2 周）

- AGPL 合规：仓库公开；发布页附源码压缩包与对应提交号；"关于"页提供源码链接、许可证全文、第三方许可证清单（`cargo-about` 生成）。
- macOS：首发用 ad-hoc 签名，不公证，只出 Apple Silicon（arm64）。用户首次打开时要在"隐私与安全性"里放行一次。有了 Developer ID 证书再签名并公证，要补的步骤在 release.md（2026-12-26 改写，原文是"用自己的开发者证书签名并公证。Linux 与 Windows 是否纳入首发待定"）。
- 渠道：只在本仓库的 GitHub Releases 发布（2026-12-01 决定）。
- 更新机制：应用每天最多向 GitHub 问一次有没有新的发布版，用户也可以手动查。发现新版本只提示并打开发布页，不下载、不安装。自动检查默认开，可以关。这是用户配置的模型端点之外唯一新增的网络出口，约束写在 compliance.md 的 C4（2026-12-26 改写，原文是"首发不带自动更新，提示用户到发布页下载"）。
- README：功能范围、与上游的差异、配置模型端点的步骤、（可选的）安装 OpenCode 的步骤、C7 免责声明；写明密钥是否允许在第三方客户端使用由用户自己向服务商确认。
- 本地模型（原 M4，2026-12-04 并入）：两条路都写文档。自为 harness 下，本地模型就是一个自定义端点（以 Ollama 和 LM Studio 为例）；外部代理下，由 OpenCode 的 provider 配置负责，配置格式以 OpenCode 官方文档为准。文档按官方资料写，注明没有实测（2026-12-26 改写，原文还有"用一个本地模型把 M3、M4 的验收场景各跑一遍作为冒烟"，决定不做）。
- 发布前清单：品牌字符串检查、网络出口测试、许可证检查、全新机器安装测试。前三项由 `check_branding` 和 `release check` 做。全新机器安装还没有做，只用空 HOME 代替过。网络出口另有一项人工复核（compliance.md 的 C4），也没有做。首个发布版没有等这两项（2026-12-27 用户决定），见 progress.md 的 M5 一节。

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
| M4 自为 harness | 5–8 周（没有技术验证作依据；范围是 native-harness.md 第 10 节的第 0–4 步，第 4 步 2026-12-17 并入） |
| M5 发布（含本地模型文档；估算时还含冒烟，2026-12-26 决定不做） | 1.5–2.5 周 |
| **合计** | **约 15–28 周** |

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
| harness 要照着一份没有文档的事件契约发事件（上游服务端的行为只能从客户端代码反推） | 界面正常但历史、落盘或恢复出错，且不易察觉 | 动工前用不调模型的桩验证（native-harness.md 的 V1、V2）；用仓库里已有的范例序列作规范；每同步一次上游重跑这组验证 |
| 上游改动服务端与客户端之间的契约（新增必需的事件、改工具的协议形状） | harness 与新客户端对不上 | 契约验证做成自动化测试，同步上游时先跑；harness 只依赖协议 crate |
| 提示与工具定义要自己维护，质量直接决定好不好用 | 模型用不好工具，尤其是长时间运行的命令那一套（OpenCode 没有对应内容可借） | 参考 OpenCode 的开源实现的做法，自己写；每种工具的提示都实测遵从率（2026-12-26 改写，原文还有"至少含一个本地模型"，决定不安装也不实测本地模型） |
| 权限的缺省值落成"不危险"（协议里布尔缺省为 false，上游把它当作模型的判断） | 在"由代理决定"的配置下命令未经确认就执行 | harness 显式给出风险标记，缺省按危险处理；列为硬性验收项 |
| 应用开始经手用户的模型密钥 | 密钥泄漏到日志、错误信息或错误的主机 | 只存钥匙串；只发往该端点配置的地址；日志打码并有测试；出口检查加端点白名单 |
| 用户把只限特定工具使用的套餐密钥填进来 | 用户被服务商封号 | 不读取任何其他工具的凭据（C5）；不伪装 User-Agent；文档写明由用户向服务商确认；不宣传对任何套餐的支持 |
| 两种引擎并存，M3 留下的"离线即外部代理"判断散在二十多处 | 改漏了的地方在某一种引擎下行为错乱 | M4 只用全局设置切换，按对话选引擎单列；[ai-gate-audit.md](ai-gate-audit.md) 的判定表按两种引擎重审 |
| 外部代理固有的问题仍在（后台服务续跑、拒绝后不收尾、提示返回后的活动） | 用外部代理的对话里，被拒绝的操作可能被执行 | 记为 M3 的已知问题逐条处理（progress.md）；自为 harness 的对话不受影响 |

---

## 7. 后续阶段（仅列方向）

- **自为 harness 的后续**（M4 之外的部分，见 native-harness.md 第 10 节）：第二、三种协议，MCP 工具，远程面板的读写文件，按对话选引擎，模型目录（"只填服务商密钥"）。
- **单次请求类功能本地化**（自然语言转命令、下一条命令预测、提示建议）：用用户配置的端点直接调用。M4 的 harness 做完后，这些只是另外几种请求。
- **让外部代理用上面板里的终端**：原 M4 的宿主工具方案已搁置。以后要做，先看 ACP 标准的 `terminal/*` 方法在各代理里的支持情况。
- **接入其他代理客户端**。M3 的实现按 ACP 通告的能力和代理描述上的数据行事，不按代理名字，接入成本主要在合规评审和实测：
  - Antigravity：条款明确允许经 ACP 包装未修改的 harness，但条款在 2026 年 11 月底刚改写，需复核当时的文本。
  - Claude Code：官方条款未直接覆盖"第三方应用拉起本机已登录的 CLI"，属灰区，接入前应取得书面确认，或仅支持 API key、Bedrock、Vertex。
  - Codex：OpenAI 条款此前只查到二手来源，需核对原文。
- 逐步删除已禁用的后端代码（可选）。

---

## 8. 开工前需要你决定的事项

1. ~~产品名称~~：已定为 Sublight，待正式商标检索确认（第 3.1 节）。
2. ~~首发平台~~：只做 macOS，只出 Apple Silicon（arm64）（2026-12-26）。Linux 不做（2026-12-01），Windows 待定。
3. ~~`TERM_PROGRAM` 等终端标识是否更换~~：已改为 `Sublight`（2026-12-01，第 3.5 节）。
4. 是否保留仓库里的终端界面版本（`crates/warp_tui`，约 9.5 万行）。不保留可减少改名与维护面。
5. 发布主体：个人名义还是组织名义（影响签名证书与版权行）。首发用 ad-hoc 签名，不用等这一项；申请 Developer ID 证书之前要定。
