# Warp 精简分叉落地计划（第一阶段：仅支持 OpenCode）

- 编写日期：2026-12-01
- 上游基线：`warpdotdev/warp` master，提交 `686a64a2`（2026-11-30）
- 依据：此前的可行性调查（源码只读检视 + 条款核查）。尚未做过实际构建，涉及工作量的数字均为粗估。
- 本文不构成法律意见，公开发布前建议请律师过一遍第 2、3 节。

产品名定为 **Sublight**（小写标识 `sublight`，中文可称"亚光速"），取 Warp（曲速、超光速）的反义。定名依据与未完成的检索见第 3.1 节。

---

## 1. 目标与范围

### 第一阶段要做到

1. 一个改了名、换了标识的独立应用，能在不登录、不连接任何 Warp 服务器的情况下作为终端正常使用。
2. 原生 Agent 面板由用户本机安装的 **OpenCode** 驱动（经 ACP 协议，`opencode acp`）。
3. 本地模型通过 OpenCode 自身的 provider 配置接入（Ollama、LM Studio 等），应用本身不经手任何模型密钥。
4. 以 AGPL-3.0 公开源码并可分发。

### 第一阶段明确不做

- Claude Code、Antigravity、Codex、Gemini 等其他 CLI 的面板接入（它们在终端里直接运行不受影响）。
- 自研本地 agent 循环。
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

### M4 本地模型（约 0.5–1 周）

- 本地模型完全由 OpenCode 的 provider 配置负责。应用只做两件事：在设置页放一段说明和指向 OpenCode 文档的链接；在模型选择器里如实展示 OpenCode 报告的模型。
- 编写文档：以 Ollama 和 LM Studio 为例，说明如何在 OpenCode 里配置本地端点。具体配置格式以 OpenCode 官方文档为准，本计划未核实。
- 冒烟测试：用一个本地模型跑通 M3 的验收场景。

**验收**：断开外网，仅用本地模型完成一次完整的 Agent 回合。

### M5 发布（约 1–2 周）

- AGPL 合规：仓库公开；发布页附源码压缩包与对应提交号；"关于"页提供源码链接、许可证全文、第三方许可证清单（`cargo-about` 生成）。
- macOS：用自己的开发者证书签名并公证。Linux 与 Windows 是否纳入首发待定。
- 更新机制：首发不带自动更新，提示用户到发布页下载。
- README：功能范围、与上游的差异、安装 OpenCode 的前置步骤、C7 免责声明。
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
| M4 本地模型 | 0.5–1 周 |
| M5 发布 | 1–2 周 |
| **合计** | **约 10–20 周** |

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

---

## 7. 后续阶段（仅列方向）

- **第二阶段**：单次请求类功能本地化（自然语言转命令、下一条命令预测、提示建议），直接调用本地 OpenAI 兼容端点；同时移除自定义端点对 localhost 的限制（`crates/ai/src/api_keys.rs`）。
- **第三阶段**：接入其他 CLI。每接入一个都要先过合规评审：
  - Antigravity：条款明确允许经 ACP 包装未修改的 harness，但条款在 2026 年 11 月底刚改写，需复核当时的文本。
  - Claude Code：官方条款未直接覆盖"第三方应用拉起本机已登录的 CLI"，属灰区，接入前应取得书面确认，或仅支持 API key、Bedrock、Vertex。
  - Codex：OpenAI 条款此前只查到二手来源，需核对原文。
- **第四阶段**（可选）：自研本地 agent 循环，或逐步删除已禁用的后端代码。

---

## 8. 开工前需要你决定的事项

1. ~~产品名称~~：已定为 Sublight，待正式商标检索确认（第 3.1 节）。
2. 首发平台：仅 macOS，还是同时支持 Linux、Windows。
3. `TERM_PROGRAM` 等终端标识是否更换（第 3.5 节）。
4. 是否保留仓库里的终端界面版本（`crates/warp_tui`，约 9.5 万行）。不保留可减少改名与维护面。
5. 发布主体：个人名义还是组织名义（影响签名证书与版权行）。
