# 发布一个 macOS 版本

`script/sublight/release` 把 `origin/main` 上的一个提交做成签好名的 DMG，附一份清单。只出 Apple Silicon（arm64）版，用 ad-hoc 签名，不公证。

脚本现在只有 `build` 这一步。检查（`check`）、验收记录（`accept`）和上传草稿（`draft`）还没有实现，下文的状态图和规则表包含它们，表里标了哪些约束已经生效。

## 准备

1. 装好从源码构建的前置，见 [README.md](README.md) 的"构建与运行（macOS）"。
2. 安装打包工具。后两个脚本来自上游，会装上游固定的版本：

   ```bash
   brew install create-dmg
   ./script/install_cargo_bundle
   ./script/install_cargo_release_deps --no-build-deps
   ```

3. 找一个构建期间没有人改动的检出，切到要发布的提交：

   ```bash
   git fetch origin main
   git switch --detach origin/main
   ```

4. 运行 `git lfs ls-files`，确认每行的第二列都是 `*`。`-` 表示这个文件还是 LFS 指针，要先运行 `git lfs pull`。脚本不检查这一项。
5. 推出已挂载的 Sublight 或 Warp 磁盘映像。上游的打包脚本退出时会强制推出名字以它们开头的宗卷。

## 构建

```bash
./script/sublight/release build
```

第一次运行时，macOS 会问是否允许控制 Finder，选允许。`create-dmg` 靠 Finder 摆放窗口里的图标，被拒绝时它以状态码 64 退出，构建随之停止。

脚本依次做六件事，任何一步失败就停下：

1. 预检。下面五种情况都拒绝构建：工作区有未提交或未跟踪的文件；有文件被标了 `skip-worktree` 或 `assume-unchanged`（git 不再报告它们的改动）；`resources/bundled` 里有被 git 忽略的文件（例如 `__pycache__`、`.DS_Store`），上游脚本会把这个目录整个拷进应用；`HEAD` 不等于刚取回的 `origin/main`；缺少工具。
2. 运行上游的 `./script/bundle`，得到未签名的 `Sublight.app`。这一步最慢，结束后脚本再确认一次工作区干净、`HEAD` 没有变，否则拒绝继续。它只看结束时的状态，构建中途改了又改回去的文件查不出来。
3. 复制应用，放入 `LICENSE-AGPL`、`LICENSE-MIT` 和 `NOTICE`。`THIRD_PARTY_LICENSES.txt` 由上一步生成，缺失或为空就失败。上游的 `script/update_plist` 在系统权限提示的文字里写的是上游的产品名，这一步把它们换成 Sublight。上游留下的一个只有属主可读的文件（`settings_schema.json`）也在这一步改成所有人可读，否则这台 Mac 上的其他账户校验不了签名。
4. 用 `script/sublight/Entitlements.plist` 签名，再校验签名。
5. 打 DMG。背景的一倍图和二倍图先合成一个多分辨率 TIFF，Retina 屏上不发虚。宗卷图标用应用图标，压缩格式是 `ULMO`。
6. 写清单。

产物在 `target/sublight-release/<版本号>/`：

| 文件 | 内容 |
|---|---|
| `Sublight-<版本号>-arm64.dmg` | 要发布的安装包 |
| `manifest.json` | 版本号、提交、DMG 的文件名和 SHA-256、签名身份 |
| `dmg-contents/Sublight.app` | 签好名的应用，和 DMG 里的是同一份 |

清单最后才写。目录里没有 `manifest.json`，就说明这次构建没有做完，里面的 DMG 不能用。预检通过后，脚本会先删掉同一版本号的旧目录，所以重新构建失败时旧包也不在了。

修改脚本后运行 `./script/sublight/release --self-test`。它用临时仓库检查版本号的推导和预检的拒绝路径，不构建应用。

### 参考数字

2026-12-26 在一台 8 核的 Apple Silicon Mac 上，对提交 `7adef87bc` 量到的：

| 项目 | 数值 |
|---|---|
| `./script/bundle` 的编译时间（依赖已下载，从零编译） | 27 分 05 秒 |
| 签名后的 `Sublight.app` | 404 MB，其中可执行文件 400 MB（419,882,000 字节） |
| DMG（`ULMO`） | 130,852,355 字节。同一个应用用 `UDZO` 是 157,565,766 字节，大 20%。代价是解压慢：从挂载的映像里读出整个应用，`ULMO` 用了 8.4 秒，`UDZO` 用了 0.9 秒（各 1 次） |
| 冷启动到第一个窗口，发布版 | 中位数 540 毫秒，5 次，457 到 634 |
| 同一项，debug 包（2026-12-07 构建的旧包） | 中位数 845 毫秒，5 次，835 到 866 |

冷启动是用空的 HOME 启动可执行文件，到屏幕上出现它的窗口为止，两种包交替各跑 5 次，当时机器的负载约 4.5。没有做性能剖析，所以这组数字只用来确认发布配置没有选错（发布版不应比 debug 版慢），不能说明启动时间花在哪里。

## 版本号

格式是 `v0.YYYY.MM.DD.HH.MM.sublight_NN`，例如 `v0.2026.12.25.08.04.sublight_00`。时间取发布提交的提交时间（committer date），按 UTC 计算。`NN` 平时是 `00`。标签名就是版本号。

上游的 `script/update_plist` 认这个格式，会把 Info.plist 里的版本写成纯数字，上例是 `0.2026.12.25.08.04.00`。

| 情况 | 做法 |
|---|---|
| 同一个上游版本上发两次 | 照常构建。两次发布是 `main` 上两个不同的提交，后一个的时间更晚，版本号更大 |
| 上游出了几个版本，分叉没有发布 | 什么都不用做。版本号只跟分叉自己的提交走 |
| 同一个提交再发一次，例如补发公证版 | `./script/sublight/release build --respin 1`，得到 `sublight_01` |
| 两个要发布的提交落在同一分钟 | 两者的版本号会相同，给后一个加 `--respin 1` |
| 已发布的版本有问题 | 在 `main` 上修好，发新版。不维护旧版本的补丁分支 |
| 草稿放弃不发 | 不留标签。标签在草稿发布时才由 GitHub 创建 |

上游基线不写进版本号，写在 `NOTICE` 和发布说明里。

## 状态图和规则

一次发布有六个状态。现在的脚本只实现了通向 "Package built" 的 `release build`。

```mermaid
stateDiagram-v2
  s0: Nothing built
  s1: Package built
  s2: Package checked
  s3: Package checked and accepted
  s4: Draft release uploaded
  s5: Published
  [*] --> s0
  s0 --> s1: release build
  s1 --> s2: release check passes
  s2 --> s3: acceptance run passes
  s2 --> s1: release build
  s3 --> s1: release build
  s3 --> s4: release draft
  s4 --> s1: release build
  s4 --> s5: you publish the draft
```

检查或验收失败时状态不变。把修复合入 `main`，再从 `release build` 开始。

| 规则 | 保证它的约束 | 现状 |
|---|---|---|
| 源码包和应用出自同一个提交 | `release draft` 用清单里记的提交生成源码包，不用当时的 `main` | 清单已记提交，`draft` 未实现 |
| 标签指向应用的提交 | 不手工打标签。草稿带目标提交，发布时由 GitHub 创建标签 | 未实现 |
| 发布检查跑在发出去的那个包上 | 检查结果按 DMG 的 SHA-256 记进清单，重新构建后旧记录对不上 | 清单已记 SHA-256，`check` 未实现 |
| 验收场景跑在发出去的那个包上 | 验收记录也按 DMG 的 SHA-256 记 | 清单已记 SHA-256，`accept` 未实现 |
| 发出去的应用签名完整 | 构建、改 plist、放许可证文件、签名、打 DMG 在一次 `release build` 里完成，签名之后不再写入应用 | 已实现 |
| 草稿里永远是当前的包 | `release build` 先删掉脚本留下的旧草稿 | 未实现，随 `draft` 一起加 |

图和规则来自对发布流程的模型检查。模型没有包含公证，也没有包含两个人同时运行脚本的情况。

## ad-hoc 签名对用户的影响

- **首次打开会被 Gatekeeper 拦下。** 从网上下载的应用没有公证，用户要先尝试打开一次，再到"系统设置"的"隐私与安全性"里点"仍要打开"。步骤出自 [Apple 的说明](https://support.apple.com/en-us/102445)。2026-12-26 在 macOS 27.2 上给 DMG 加了隔离属性来模拟下载，走通了一遍：`spctl -a -t exec` 的结论是 rejected，第一次 `open` 没有把应用启动起来；在"隐私与安全性"里放行之后，隔离属性的标志位由 `0083` 变成 `00c3`，应用启动并开出了窗口。系统对话框上的原文没有记下来。
- **每次更新后，钥匙串很可能重新询问是否允许访问模型密钥。** 系统靠签名认出应用，而 ad-hoc 签名的身份是代码的哈希，每次构建都会变。这一条是推断，尚未验证。旁证：上面那次放行后的启动用的是真实的用户目录，日志里读钥匙串的那一步用了 13 秒，没有报错，像是等了一次授权；空 HOME 下同一步是立即失败的。

## 有了 Developer ID 证书以后

`SUBLIGHT_SIGN_IDENTITY` 可以换签名身份，不设时是 `-`，也就是 ad-hoc：

```bash
SUBLIGHT_SIGN_IDENTITY="Developer ID Application: <名字> (<Team ID>)" \
  ./script/sublight/release build
```

只换身份还不能公证。先在 `main` 上做两件事。一是从 `app/assets/resources/mac/sublight_install_image.svg` 里删掉首次打开的那两行提示，重跑 `./script/sublight/generate_icons`：公证后的应用不会被拦，提示就不对了。这是一个新提交，所以对已发布的提交用 `--respin` 补发的公证版仍然带着这两行提示。二是给脚本补上这些步骤：

1. 签应用时加 `--timestamp`。公证要求安全时间戳。
2. DMG 打好后也签名。
3. 用 `xcrun notarytool submit --wait` 提交 DMG。凭据用 `xcrun notarytool store-credentials` 存进钥匙串，不写进脚本和仓库。
4. 用 `xcrun stapler staple` 把公证票据附到 DMG 上。这一步会改动 DMG，所以清单里的 SHA-256 要在它之后计算。
5. 用 `spctl --assess --type execute` 确认 Gatekeeper 接受应用。

给已发布的提交补发公证版时加 `--respin 1`。补发后，更新安装说明里首次打开的步骤。
