# 合规红线

整个项目周期内必须始终成立。提交 PR 前请对照检查；能自动化的部分已放进 CI。

| 编号 | 约束 | 落实方式 |
|---|---|---|
| C1 | 以 AGPL-3.0 发布；随二进制提供对应源码；显著标注"已修改"及日期；保留原版权声明 | `LICENSE-AGPL` 原样保留；[`NOTICE`](../../NOTICE) 写明修改起始日期、上游基线与源码地址；`warp_core::brand::COPYRIGHT_NOTICE` 保留 Denver Technologies 版权行并追加分叉版权行；"关于"页提供源码链接（`brand::REPOSITORY_URL`） |
| C2 | `warpui`、`warpui_core` 保持 MIT，保留许可证文件 | `LICENSE-MIT` 原样保留；不向这两个 crate 引入 AGPL 代码。品牌相关改动只用中性文案或运行时读取的应用名 |
| C3 | 不使用 Warp 的名称、图标、logo 作为产品标识 | 品牌常量集中在 `warp_core::brand`；图标与 logo 为自行设计；CI 运行 `script/sublight/check_branding` |
| C4 | 发布版不向任何 `*.warp.dev` 主机发起请求，不内置 Warp 的 Firebase key | 离线模式 `warp_core::offline`（M2）：入口二进制使用 `WarpServerConfig::offline()`（服务地址指向 `127.0.0.1:9`、Firebase key 为空），并强制关闭依赖服务端的功能开关；登录、遥测、实验、设置同步、Firebase 换 token 在离线时直接返回。出口验证：`./script/sublight/check_egress`（`lsof` 监视，抓不到极短连接），发布前须人工用 tcpdump 或 Little Snitch 复核。M4 起应用会连接用户在设置里配置的模型端点，这是唯一新增的出口。`check_egress --allow-peer <ip或网段>[:端口]` 把这个端点的地址列为已知出口：发往它的连接只列出、不检查，其余非回环连接仍然判失败。harness 不跟随重定向，所以请求不会被端点引到别的地址；发往本机类端点的请求不经任何代理。本机有代理时（系统代理或代理环境变量指向回环端口），经代理的连接在 `lsof` 里只是一条回环连接，看不出去向：2026-12-06 之前在这类机器上跑出的"通过"因此只说明没有直连的出口。`check_egress` 现在启动应用时去掉代理变量并设 `NO_PROXY=*`，让认这些变量的客户端直连、露出真实对端，同时把连到系统代理回环端口的连接判为失败。PAC 和透明代理（TUN 模式）它认不出来 |
| C5 | 不读取、提取、借用其他代理工具（OpenCode、Claude Code、Codex 等）的凭据、令牌或登录态，不做订阅类 OAuth 登录。自为 harness 只使用用户在 Sublight 设置里自己填写的模型 API Key 或端点（2026-12-04 改写；原文是"不读取、存储、转发 OpenCode 或任何模型服务商的凭据"） | **外部代理（M3，已按此实现）**：应用不预检登录状态、不读任何凭据文件，代理报认证错误时只显示提示卡片，登录由用户在终端里运行 `opencode auth login`。注意：MCP 透传会把用户 MCP 配置文件里写的环境变量和请求头原样交给代理进程（只写进它的 stdin，不进日志）；应用通过 OAuth 登录的 MCP 服务器不透传。**自为 harness（M4，第 1 步已按此实现）**：密钥只来自设置页的输入，存系统钥匙串；只发往该端点配置的地址，每次请求只带选中的那一个端点的密钥；不从环境变量、其他工具的配置或钥匙串条目里找密钥；不进日志和错误信息（密钥的类型在打印时打码，错误卡片只写模型名和主机名）；debug 版例外：上游的开发期日志会逐条记下键入编辑框的字符（发布版打码，粘贴不记内容），所以在 debug 版里手打的密钥能从日志里拼出来，debug 版里填密钥要用粘贴；请求用 Sublight 自己的 User-Agent，不伪装成其他工具；上游的 ChatGPT 订阅、SuperGrok 连接等订阅类登录保持关闭。理由：借用别的工具的额度或登录态可能违反服务商的用户协议，导致用户被封号。用户自己填的密钥是否允许在第三方客户端使用，由用户向服务商确认，文档里要写明 |
| C6 | 不修改 OpenCode 二进制；产品名和功能名不含"OpenCode" | M3 已按此实现：界面里称"the local agent"，只在说明文字和安装提示里写 OpenCode；模型菜单里的 `opencode/…` 是代理通告的模型名，原样显示。M4 的自为 harness 只把 OpenCode 的开源实现当作参考来读，自己写提示和代码，不复制它的代码或文本 |
| C7 | README 与"关于"页写明与 Warp（Denver Technologies, Inc.）及 OpenCode 无隶属或背书关系 | `NOTICE`、`README.md`、"关于"页（`brand::NON_AFFILIATION_NOTICE`） |

## 商标与定名（计划 3.1，人工事项）

以下事项无法由代码完成，需要人工办理，完成后在此记录结果：

- [ ] 正式商标检索：USPTO、WIPO Global Brand Database、中国商标网，第 9 类和第 42 类。
- [ ] 确认 Sublight Labs（Windows 字幕工具发行方）是否持有 "Sublight" 注册商标及其覆盖范围。
- ~~注册域名~~：2026-12-01 决定不注册域名、不建站。Bundle ID 前缀固定为 `io.github.yanandfish`（GitHub Pages 约定的反向域名），文档与反馈链接指向 GitHub 仓库。
- [ ] 视需要创建 GitHub 组织并迁移仓库（`sublight` 用户名已被占用，需用变体）。

如果检索发现障碍，按 [branding.md](branding.md) 修改 `brand.rs` 与图标即可完成更名。
