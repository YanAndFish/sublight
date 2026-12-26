# 品牌与改名规范

对应计划第 3 节与合规红线 C3。产品名 **Sublight**，小写标识 `sublight`。

## 单一来源：`warp_core::brand`

所有用户可见的产品名、标识和链接都来自 [`crates/warp_core/src/brand.rs`](../../crates/warp_core/src/brand.rs)。更名时改这一个文件，再按下文"静态资源"一节替换图片即可。

| 常量 / 宏 | 值 | 用途 |
|---|---|---|
| `PRODUCT_NAME` / `product_name!()` | `Sublight` | 界面文案、窗口标题、菜单 |
| `PRODUCT_ID` / `product_id!()` | `sublight` | 可执行文件名、URL scheme、文件名 |
| `BUNDLE_ID` / `bundle_id!()`、`app_id()` | `io.github.yanandfish.Sublight` | macOS Bundle ID、Linux AppId |
| `URL_SCHEME` | `sublight` | 深链接 |
| `CONFIG_DIR_NAME` | `.sublight` | 主目录下的配置目录 |
| `LOG_FILE_NAME` | `sublight.log` | 日志文件 |
| `CLI_COMMAND_NAME`、`CTL_COMMAND_NAME` | `sublight`、`sublightctl` | 命令行工具 |
| `TERM_PROGRAM` | `Sublight` | 终端标识环境变量 |
| `REPOSITORY_URL`、`ISSUES_URL`、`DOCS_URL` | GitHub 上的分叉仓库 | 源码、反馈、文档链接 |
| `LATEST_RELEASE_API_URL` | GitHub 的最新发布版接口 | 检查更新；只能经 `offline::update_check_url` 使用 |
| `COPYRIGHT_NOTICE`、`NON_AFFILIATION_NOTICE` | — | 关于页、Bundle、C7 免责声明 |

Bundle ID 前缀 `io.github.yanandfish` 是正式选择（项目不注册域名、不建站）。Bundle ID 一旦随发布版分发就不宜再改，因为它决定了用户数据目录和系统权限记录；确需修改时，改 `brand.rs` 里的 `bundle_id!()` 和 `APP_ID_*` 三个常量，以及 `.desktop` 文件名。

## 写文案的规则

1. **产品名**：不要写 `"Warp"` 字面量。
   - `&'static str` 常量或字面量：`concat!("Open ", warp_core::product_name!(), " settings")`
   - 格式化：`format!("Welcome to {}", warp_core::brand::PRODUCT_NAME)`，或 `format!(concat!("Welcome to ", warp_core::product_name!(), ", {}"), name)`
   - 需要 `String`：`warp_core::brand::PRODUCT_NAME.to_owned()`
   - 只接受字面量的位置（`define_settings_group!` 的 `description:`、`#[schemars(description = ...)]`、`thiserror` 的 `#[error(...)]` 格式串、clap 由 `///` 生成的帮助文本）用不了宏：改写为不含产品名的中性说法（"the app"、"the built-in prompt"），或在 `#[error]` 里把 `PRODUCT_NAME` 作为参数传入。
2. **上游功能名**改为描述性名称：
   | 上游 | 替换为 |
   |---|---|
   | Warp Drive | Drive |
   | Oz（云端 Agent 平台） | cloud agents / Cloud Agents |
   | Warpify、Warpified | 按语境改写为 "enable shell integration"、"with shell integration" 等 |
   | Warp AI、Warp Agent | AI、Agent |
   | Warp Environments | environments |
3. **文档链接**：`docs.warp.dev` 一律改为 `warp_core::brand::DOCS_URL`；指向某个具体页面时也先指向 `DOCS_URL`，日后补上对应文档再细化。营销页（定价、下载、博客等）改为 `REPOSITORY_URL` 或删除该链接。
4. **服务器地址**（`app.warp.dev`、`rtc.app.warp.dev`、`oz.warp.dev` 等）：Sublight 的入口使用 `WarpServerConfig::offline()`（M2），上游的 `production()` 留在原处不用；相关字符串在白名单里标注 `hidden`。
5. **确实指代上游的地方**可以保留，但必须进白名单并写明理由。例如：检测本机是否装了 Warp、从 Warp 导入设置、许可证与致谢文本。

## 保留不改的内容

- crate 名、模块名、类型名、函数名（`warp_core`、`WarpServerConfig` 等）。
- 内部环境变量前缀 `WARP_*`。
- 版权声明 "Copyright (C) 2020-2026 Denver Technologies, Inc."，以及 `LICENSE-AGPL`、`LICENSE-MIT`。
- 日志里的 "Warp" 字样（不面向普通用户；检查脚本会跳过日志宏）。

## 品牌字符串检查

```bash
./script/sublight/check_branding          # CI 同款检查，有违规即失败
./script/sublight/check_branding --stats  # 按目录统计违规
./script/sublight/check_branding --list   # 列出全部命中（含已放行的）
```

扫描范围：`app/src` 与 `crates/` 下 Rust 源码中的字符串字面量（跳过注释、文档注释、日志宏参数和测试文件），以及打包进应用的文本资源、`app/channels/oss/`、安装脚本。命中模式：`Warp`、`WARP`、`Warpify`、由产品名派生的词（`Warping` 等，`\bWarp[a-z]+\b`）、`WarpOss`/`WarpTerminal` 等、`warp-oss`、`warp.dev`、`Oz`。

另查图形资源：`app/assets/` 下文件名为 `warp*`、`oz_*`、`openwarp*`、`ambient-agent-mode.svg` 的文件，若是 SVG 必须带 `generate_logo_svgs` 写入的生成标记，否则（含 PNG）必须在白名单里写明为何离线不可见。

例外写在 `script/sublight/branding_allowlist.txt` 与 `script/sublight/branding_allowlist.d/*.txt`，每条必须带理由。标注 `hidden` 的条目所在代码路径已被离线模式（`warp_core::offline`）在运行时关闭或隐藏，为减少合并冲突保留上游代码。

已知未覆盖、留给后续里程碑的部分：

- `crates/warp_cli` 中由 `///` 文档注释生成的 `--help` 文本仍含 Warp/Oz 字样。M2 起离线模式会拒绝并隐藏所有依赖服务端的子命令，仍可见的子命令（`completions` 等）和顶层说明由 `crates/warp_cli/src/offline.rs` 在运行时改写；文档注释本身未改，检查脚本也不扫描文档注释。
- 引导页里的产品截图（`async/png/onboarding/...`）展示的是上游界面，随 M2/M3 重做引导流程时替换。
- Windows 安装器（`script/windows/*.iss` 与 `installer-images/`）待决定是否支持 Windows 后再改。项目不做 Linux 目标，Linux 打包文件不再维护。

## 静态资源

| 资源 | 位置 |
|---|---|
| 应用图标（源文件） | `app/channels/oss/icon/sublight.svg` |
| 应用图标（各尺寸 PNG 与 `icon.ico`；`.icns` 由 cargo-bundle 打包时生成） | `app/channels/oss/icon/no-padding/`，由 `script/sublight/generate_icons` 生成 |
| DMG 背景 | `app/assets/resources/mac/sublight_install_image.svg`，由它生成一倍图 `.png` 和二倍图 `@2x.png`，同上。背景用中间调：Finder 在浅色模式下把图标名画成黑字，深色模式下画成白字，两种都要看得清（按图标名所在高度的底色算，对比度分别约 4.3 和 4.9；原来的深色背景上黑字只有 1.1） |
| Linux `.desktop`（不做 Linux 目标，仅保留不维护） | `app/channels/oss/io.github.yanandfish.Sublight.desktop` |
| 界面内 logo | `app/assets/bundled/svg/warp*.svg`、`ambient-agent-mode.svg`：保留上游文件名以减少冲突，内容换成 Sublight 图形，由 `script/sublight/generate_logo_svgs` 生成。`warp-drive.svg` 是 `Icon::Agent`/`Icon::Warp` 的图形（标签页、Agent 视图标题、状态徽标），`warp-loading-*.svg` 是加载动画 |
| 字体里的 logo 字形 | 打包的 6 个 Roboto 字体中 U+E500（Agent 运行时状态文字前的图形）：同一脚本原地替换字形轮廓，字宽与外框不变 |

图标为自行设计：深色圆角方块上，一个终端提示符 `>` 跟着一道水平光束，寓意"亚光速"，不沿用任何上游图形元素。OSS 通道不打包上游的 Dock 插件，也隐藏了可选替代图标（均为上游作品）。
