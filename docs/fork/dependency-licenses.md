# 外部 git 依赖许可证核对

核对日期：2026-12-01，基线 `686a64a2`。方法：读取 `Cargo.lock` 中所有 `git+` 来源，逐个检查锁定提交里 `Cargo.toml` 的 `license` 字段和仓库内的许可证文件，并对照 GitHub 识别的许可证。

## 计划中列为待确认或需复核的依赖

| crate | 仓库 | `Cargo.toml` 的 `license` | 许可证文件 | 结论 |
|---|---|---|---|---|
| `warp-proto-apis` | warpdotdev/warp-proto-apis | `AGPL-3.0-only` | `LICENSE.md`（AGPL，Denver Technologies 版权） | AGPL，与本项目一致 |
| `session-sharing-protocol` | warpdotdev/session-sharing-protocol | `AGPL-3.0-only` | `LICENSE.md`（AGPL） | AGPL，与本项目一致 |
| `command-corrections` | warpdotdev/command-corrections | `AGPL-3.0-only` | `LICENSE.md` 为 **MIT** | **两处不一致**：GitHub 识别为 MIT，`Cargo.toml` 写 AGPL。两种许可证都与 AGPL 分发兼容；在第三方许可证清单里按较严格的 AGPL 对待，并建议向上游报告 |
| `warp-workflows`、`warp-workflows-types` | warpdotdev/workflows | `Apache-2.0` | `LICENSE`（Apache-2.0） | Apache-2.0 |
| `warp-command-signatures` | warpdotdev/command-signatures | `MIT`（工作区） | `LICENSE.md`（MIT） | MIT |
| **`warp-completion-metadata`** | warpdotdev/command-signatures（子目录 `completion-metadata`） | `license.workspace = true` → `MIT` | 同仓库 `LICENSE.md`（MIT） | **已确认：MIT** |

上游 `about.toml` 中"这些 crate 尚无许可证"的注释已过时：上表所有 crate 都已声明许可证。

## 其余 git 依赖（上游 crate 的 Warp 分叉）

| 仓库 | 声明的许可证 |
|---|---|
| servo/core-foundation-rs | MIT OR Apache-2.0 |
| warpdotdev/cosmic-text | MIT OR Apache-2.0 |
| warpdotdev/difflib | MIT |
| warpdotdev/dwrote-rs | MPL-2.0 |
| warpdotdev/font-kit | MIT OR Apache-2.0 |
| warpdotdev/jemallocator | MIT OR Apache-2.0 |
| warpdotdev/mermaid-to-svg | MIT；其中一个子 crate 为 Apache-2.0 |
| warpdotdev/notify | CC0-1.0；子 crate MIT OR Apache-2.0 |
| warpdotdev/pathfinder | MIT OR Apache-2.0 |
| warpdotdev/rust-email_address | MIT |
| warpdotdev/rust-objc | MIT |
| warpdotdev/tink-rust | Apache-2.0 |
| warpdotdev/uneval | MIT |
| warpdotdev/vte | Apache-2.0 OR MIT |
| warpdotdev/winit | Apache-2.0 |
| warpdotdev/yaml-rust | MIT OR Apache-2.0 |

## 工具检查结果（基线）

- `cargo deny --all-features check licenses`：通过。唯一警告是 `bounded-vec-deque` 使用了已废弃的 SPDX 标识 `GPL-3.0+ OR BSD-3-Clause`，按 BSD-3-Clause 选择即可。
- `cargo deny check bans sources`：通过。
- `cargo deny check advisories`：基线存在若干公告（`chrono`、`humantime` 不再维护，`libsqlite3-sys` 等漏洞公告）。上游 CI 不以此阻断，分叉 CI 中仅报告。
- `cargo about generate`：成功生成，无错误（单线程约 10 分钟）。
