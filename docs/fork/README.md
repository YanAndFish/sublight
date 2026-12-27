# Sublight 分叉维护说明

Sublight 是 [warpdotdev/warp](https://github.com/warpdotdev/warp) 开源客户端的修改版。本目录只存放分叉自身的文档，上游文档保持原样。

- 落地计划：[landing-plan.md](landing-plan.md)
- **当前进度、未验证项与待办：[progress.md](progress.md)**（每次推进或同步上游后更新）
- 合规红线（C1–C7）：[compliance.md](compliance.md)
- 依赖许可证核对：[dependency-licenses.md](dependency-licenses.md)
- 品牌与改名：[branding.md](branding.md)
- 发布一个 macOS 版本：[release.md](release.md)
- 连接模型（面向用户，英文）：[guide/models.md](guide/models.md)
- 自为 harness（M4 设计，含未决事项）：[native-harness.md](native-harness.md)；外部代理的实测行为：[opencode-acp.md](opencode-acp.md)；已搁置的宿主工具设计：[host-tools.md](host-tools.md)
- 给 AI 代理的规则：仓库根目录的 [CLAUDE.md](../../CLAUDE.md)（引入上游 `AGENTS.md` 并覆盖其中不适用的部分）；`AGENTS.md` 顶部有一行指向它

## 仓库与分支

| 远端 | 地址 |
|---|---|
| `origin` | `git@github.com:YanAndFish/sublight.git`（GitHub 上的 fork） |
| `upstream` | `https://github.com/warpdotdev/warp.git` |

| 分支 | 作用 |
|---|---|
| `upstream-mirror` | 只跟随上游 `master`，从不提交分叉补丁 |
| `main` | `upstream-mirror` 加上 Sublight 的补丁，所有发布都从这里出 |

上游基线：`8eaa8d44`（2026-12-16，上游发布版 `v0.2026.12.16.08.18` 的切出点）。

### 与上游同步（每 1–2 周一次）

```bash
./script/sublight/sync_upstream            # 跟到上游最新 master
./script/sublight/sync_upstream --ref <sha> # 跟到指定提交
```

脚本会快进 `upstream-mirror`，从 `main` 拉出 `sync/upstream-<日期>-<sha>` 分支并合并，但**不会推送**。解决冲突、本地构建通过后，推送该分支并向 `main` 开 PR，等 Sublight CI 通过再合并，最后推送 `upstream-mirror`。合入后在 [progress.md](progress.md) 的"上游同步记录"追加一行，并更新基线提交。

上游的公开仓库从 2026 年 6 月起不再推送发布标签。要同步到某个发布版时，从上游更新日志查版本号，按版本号里的切出时间在 `master` 上找到对应提交，再用 `--ref` 指定。

建议开启 git rerere，同样的冲突解决过一次后会自动套用（每个克隆执行一次）：

```bash
git config rerere.enabled true
```

常见冲突的处理：

| 位置 | 处理 |
|---|---|
| M1 改过文案的源码 | 保留上游的逻辑改动，文案继续引用 `warp_core::brand` |
| 上游新增含 "Warp" 的文案 | 不会冲突，但 `check_branding` 会报错：按 [branding.md](branding.md) 改写或加白名单（注明理由） |
| 两边都只改了单行 `use` 的导入冲突 | 保留上游的行，去掉分叉删过的，补回分叉加的；上游删掉重导出时，分叉代码改用真实路径，不把重导出加回来 |
| `README.md` | 用分叉版本：`git checkout --ours README.md` |
| `AGENTS.md` | 取上游版本，再把顶部那行指向 `CLAUDE.md` 的说明加回去 |
| `app/assets/bundled/svg/warp*.svg` | 用分叉版本，或重新运行 `./script/sublight/generate_logo_svgs` |
| `app/Cargo.toml` 的 bin 名与 bundle 配置 | 保留 `sublight` |

保持补丁薄的约定：

- 优先在运行时禁用，而不是删代码。
- 新逻辑放新文件（`script/sublight/`、`docs/fork/`、`crates/warp_core/src/brand.rs` 等）。
- 内部标识符（crate 名、模块名、类型名、`WARP_*` 环境变量）不改名。
- 用户可见的产品名一律引用 `warp_core::brand`，不要再写字面量。

## 构建与运行（macOS）

前置：Xcode（含 Metal Toolchain，只装 Command Line Tools 不够）、Rust（版本由 `rust-toolchain.toml` 固定）、`git-lfs`、`protobuf`。

```bash
brew install git-lfs protobuf
git lfs install --local && git lfs pull
sudo xcode-select --switch /Applications/Xcode.app
xcodebuild -downloadComponent MetalToolchain
cargo run --bin sublight
```

`xcode-select` 那一步把 Xcode 设为当前的开发者目录，Xcode 装在别处时改路径。当前目录是 Command Line Tools 时，`xcodebuild` 和 `xcrun -sdk macosx metal` 都会失败。`xcode-select -p` 显示的已经是 Xcode 里的目录时，可以跳过这一步。

不需要跑上游的 `./script/bootstrap`。它还会安装 Docker、gcloud、sentry-cli 等分叉用不到的工具。它在需要时也用 sudo 切换 Xcode，和上面那一步的作用相同。

注意事项：

- 首次 debug 构建 `target/` 约占 20–40 GB，请预留磁盘空间。
- 若编辑器里开着 rust-analyzer，它的 `cargo check` 会和命令行构建抢同一把锁，首次构建会明显变慢。

## CI

`.github/workflows/sublight-ci.yml` 是分叉自己的 CI，只用 GitHub 托管的 runner，不依赖任何密钥：

| 任务 | 内容 |
|---|---|
| Formatting and lints | `Cargo.lock` 一致性、rustfmt、内联测试模块检查、ShellCheck、clang-format、品牌字符串检查 |
| Dependency licenses | `deny.toml` / `about.toml` 白名单一致性；`cargo deny` 的 licenses、bans、sources（阻断）；advisories（仅报告） |
| Build, clippy and tests (macOS) | `cargo clippy -p warp`、构建 `sublight`、除 `integration` 包外的单元测试、文档测试 |

与上游 `./script/presubmit` 的差异：未运行 `integration` 包（需要真实窗口与多种 shell）、wgslfmt、PSScriptAnalyzer。后续可按需补上。

上游的工作流文件原样保留以减少合并冲突。它们大多带有 `github.repository_owner == 'warpdotdev'` 守卫，在分叉里不会运行；少数没有守卫且会自动触发的，列在 `script/sublight/disabled_upstream_workflows.txt`，已在仓库的 Actions 设置里禁用：

```bash
gh workflow disable notify-docs-settings-changed.yml -R YanAndFish/sublight
gh workflow disable publish-agent-dev-image.yml -R YanAndFish/sublight
```

`sync_upstream` 会在上游新增此类工作流时给出警告。
