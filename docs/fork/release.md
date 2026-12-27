# 发布一个 macOS 版本

`script/sublight/release` 把 `origin/main` 上的一个提交做成签好名的 DMG，附一份清单。只出 Apple Silicon（arm64）版，用 ad-hoc 签名，不公证。

一次发布按这个顺序走：

1. `release build` 构建安装包。
2. `release check` 检查它。
3. 你在这个包上跑验收场景，通过后用 `release accept` 记下来。
4. `release draft` 把它连同源码包上传成草稿。
5. 你在 GitHub 的发布页上点发布。脚本不做这一步。

四条命令都在同一个检出里运行，`HEAD` 停在要发布的提交上。

## 准备

1. 装好从源码构建的前置，见 [README.md](README.md) 的"构建与运行（macOS）"。
2. 安装打包工具。后两个脚本来自上游，会装上游固定的版本：

   ```bash
   brew install create-dmg
   ./script/install_cargo_bundle
   ./script/install_cargo_release_deps --no-build-deps
   ```

3. 安装 `gh`，用能推送到 `YanAndFish/sublight` 的账号登录：

   ```bash
   brew install gh
   gh auth login
   ```

   登录过几个账号时，用 `gh auth switch` 切过去。脚本自己不读令牌，和 GitHub 的往来都通过 `gh`，而且只连 `github.com`。环境里的 `GH_HOST` 不起作用。

4. 找一个构建期间没有人改动的检出，切到要发布的提交：

   ```bash
   git fetch origin main
   git switch --detach origin/main
   ```

5. 运行 `git lfs ls-files`，确认每行的第二列都是 `*`。`-` 表示这个文件还是 LFS 指针，要先运行 `git lfs pull`。`release build` 不检查这一项。
6. 推出已挂载的 Sublight 或 Warp 磁盘映像。上游的打包脚本退出时会强制推出名字以它们开头的宗卷。

## 构建

```bash
./script/sublight/release build
```

第一次运行时，macOS 会问是否允许控制 Finder，选允许。`create-dmg` 靠 Finder 摆放窗口里的图标，被拒绝时它以状态码 64 退出，构建随之停止。

脚本依次做六件事，任何一步失败就停下：

1. 预检。下面这些情况都拒绝构建：工作区有未提交或未跟踪的文件；有文件被标了 `skip-worktree` 或 `assume-unchanged`（git 不再报告它们的改动）；`resources/bundled` 里有被 git 忽略的文件（例如 `__pycache__`、`.DS_Store`），上游脚本会把这个目录整个拷进应用；`HEAD` 不等于刚取回的 `origin/main`；缺少工具；设了 `RUSTFLAGS` 或 `CARGO_ENCODED_RUSTFLAGS`，或者用户目录、检出的路径里有空格（下面改写路径的参数会失效）；GitHub 上已经有这个版本，见[旧草稿](#旧草稿)。
2. 运行上游的 `./script/bundle`，得到未签名的 `Sublight.app`。这一步最慢，结束后脚本再确认一次工作区干净、`HEAD` 没有变，否则拒绝继续。它只看结束时的状态，构建中途改了又改回去的文件查不出来。
3. 复制应用，放入 `LICENSE-AGPL`、`LICENSE-MIT` 和 `NOTICE`，在应用里各加 `.txt` 后缀。没有后缀的文件，macOS 按权限位决定用什么打开；在不存权限位的宗卷上（例如 exFAT）每个文件都算可执行，点开会进终端被当成脚本执行。`THIRD_PARTY_LICENSES.txt` 由上一步生成，缺失或为空就失败。上游的 `script/update_plist` 在系统权限提示的文字里写的是上游的产品名，这一步把它们换成 Sublight。两个只对上游云端有用的随包技能（`factory-files`、`oz-platform`）不放进应用，它们的说明让代理去调用上游的主机；应用靠列目录找随包技能，不在目录里的就不会提供给任何代理。上游留下的一个只有属主可读的文件（`settings_schema.json`）也在这一步改成所有人可读，否则这台 Mac 上的其他账户校验不了签名。
4. 用 `strip -S` 去掉每个 Mach-O 文件里的调试符号，用 `script/sublight/Entitlements.plist` 签名，再校验签名。
5. 打 DMG。背景的一倍图和二倍图先合成一个多分辨率 TIFF，Retina 屏上不发虚。宗卷图标用应用图标，压缩格式是 `ULMO`。
6. 写清单。

发布的二进制里不能有构建机的路径，因为用户目录的路径里有构建者的用户名。这些路径有两个来源，各用一种办法去掉：

- 依赖库的 panic 信息带着源码路径。编译时用 `--remap-path-prefix` 把用户目录改写成 `/build/home`，把检出改写成 `/build/source`。
- 链接器在调试符号里记下每个目标文件和源码目录的路径，包括 Objective-C 文件所在的检出目录。上面的参数改不到它们，所以第 4 步把调试符号整个去掉。

产物在 `target/sublight-release/<版本号>/`：

| 文件 | 内容 |
|---|---|
| `Sublight-<版本号>-arm64.dmg` | 要发布的安装包 |
| `manifest.json` | 版本号、提交、DMG 的文件名和 SHA-256、签名身份。检查和验收的记录、草稿的发布编号之后也写在这里 |
| `dmg-contents/Sublight.app` | 签好名的应用，和 DMG 里的是同一份 |

清单最后才写。目录里没有 `manifest.json`，就说明这次构建没有做完，里面的 DMG 不能用。不要手工改清单，也不要把包目录复制成别的版本号：后面三条命令先核对清单里的版本号、提交、DMG 的文件名和 SHA-256，有一项和检出或包目录对不上就拒绝，不连 GitHub。预检通过后，脚本会先删掉同一版本号的旧草稿和旧目录，所以重新构建失败时旧包也不在了。

修改脚本后运行 `./script/sublight/release --self-test`。它用临时仓库和一个假的 `gh` 检查版本号的推导，四条命令的拒绝路径，草稿的内容，以及中断后的清理。它不构建应用，也不连 GitHub。去调试符号和签名的用例只能在 macOS 上跑，CI 在 Linux 上会跳过它们。

### 旧草稿

`release build` 和 `release draft` 都先看 GitHub 上有没有同一版本号的发布，`release check` 在这个包起草过之后也看。只有这个脚本自己传的草稿会被删掉，这样发布页上的草稿不会是旧包。

认的办法是发布编号。`release draft` 创建草稿时，GitHub 给出一个编号，脚本把它记在清单的 `draft` 里，之后只删编号相同的草稿。标题和说明不算数，它们可以被复制到别人手工写的草稿里。

包目录是编号的唯一记录。删掉包目录，或者换一台机器，脚本就不认得原来的草稿了，会拒绝继续，让你自己去删。`release build` 先删草稿再删包目录，草稿删不掉时包目录原样保留。

下面几种情况，脚本什么都不删，直接拒绝：

| 提示 | 意思和做法 |
|---|---|
| `is already published` | 这个版本已经公开。这个提交还是 `main` 的最新提交时，加 `--respin` 可以再发一次，否则不行，见[版本号](#版本号) |
| `a draft … that is not on record in the package` | 同一版本号的草稿，编号不是清单里记的那个。可能是别人手工写的，可能包目录删过，也可能上次创建草稿时没有等到 GitHub 的答复。到发布页上看清楚，不要的就手动删掉 |
| `the draft … now has the tag …` | 脚本传的草稿被人在网页上改了标签。到发布页上看清楚，不要的就手动删掉 |
| `the tag … already exists` | 有人手工推了这个标签。发布时 GitHub 会沿用它，不管草稿里写的提交，标签可能指向别的代码。删掉标签再来 |
| `not found on PATH: gh`、`gh is not signed in …` | 没装 `gh`、没有登录，或者登录的账号没有推送权限。GitHub 不给没有推送权限的账号看草稿，这时"没看到草稿"不等于没有 |

- 你在网页上改过说明的草稿也会被删掉，改动不保留。
- 别的版本号的草稿不受影响。不想要的旧草稿要自己删。
- 脚本先查后删，中间隔着一次请求的时间。`release build` 刚启动时不要去点发布，否则可能删掉刚公开的版本。

## 检查

```bash
./script/sublight/release check
```

在构建用的那个检出里运行，`HEAD` 要停在构建时的提交上。构建时加过 `--respin`，这里也加同样的参数。先装好 `cargo-deny`，并确认本地有 `upstream-mirror` 分支。

脚本先核对检出和清单。下面四种情况都拒绝检查：工作区不干净，标准和 `build` 的预检相同；`HEAD` 不是清单里的提交；清单里的版本号或 DMG 文件名不是这个包的；DMG 的 SHA-256 和清单对不上。检查用的白名单和 `NOTICE` 都读自工作区，所以没提交的改动不能换来一次通过。

这个包已经起草过时，脚本接着删掉它的草稿。草稿随时可以在网页上点发布，所以不能比它依据的记录留得更久。草稿删不掉，或者这个版本已经公开，就拒绝检查，记录保持原样。只想看结果、不想动草稿和记录时，直接运行 `./script/sublight/check_release <dmg>`。

然后脚本删掉清单里上一次通过的记录和验收记录，把 DMG 复制一份，检查这份副本。副本的 SHA-256 要和清单一致。这样在检查途中换掉包里的 DMG，换上去的文件也不会被当成检查过的。副本放在包目录的 `checking-…` 里，检查结束后删除。

接下来它运行这些检查，一项失败不影响后面的项：

| 检查 | 通过的条件 |
|---|---|
| `signature` | 主程序是 Mach-O 文件。整个应用的签名有效，里面每个 Mach-O 文件都单独签过名。只有链接器自动加的签名不算 |
| `version` | 清单和 Info.plist 的 `WarpVersion` 相同，二进制 `--version` 正好输出 `Sublight <版本号>`，退出状态是 0，`CFBundleShortVersionString` 是版本号的纯数字形式 |
| `network strings` | 应用的所有文件里都没有 `warp.dev`、Firebase、RudderStack、Sentry 的主机名，也没有 Firebase 的 web key。主机名不分大小写。白名单里的文字除外 |
| `build paths` | 应用的所有文件里都没有构建机的路径：运行检查的人的用户目录、检查所在的检出，以及任何人的 `.cargo` 和 `.rustup` 目录（形如 `/Users/<名字>/.cargo/`）。`/Users/me/project` 这类示例路径不算 |
| `generated files` | Info.plist 和 `settings_schema.json` 里没有上游的产品名，判断标准和 `check_branding` 相同。Info.plist 没有例外。schema 由设置的定义生成，`check_branding` 在这些源文件里放行的同一段文字在 schema 里也放行，标了 `hidden` 的除外。源文件的清单是 `check_release` 里的 `GENERATED_FROM` |
| `licenses` | 四份许可证文件都在，其中从仓库复制的三份和仓库里的一致 |
| `egress` | `check_egress` 启动应用观察 60 秒，没有回环之外的连接 |
| 许可证配置 | `check_license_config_sync` 和 `cargo deny` 通过 |
| `NOTICE` 的上游基线 | 等于 `git merge-base HEAD upstream-mirror` |

前七项由 `./script/sublight/check_release <dmg>` 完成，后两项由 `release check` 完成。它不需要清单，可以单独对任何一个 Sublight 的 DMG 运行。它只读挂载 DMG，结束时卸载。DMG 的根目录里只能有一个应用，就是 `Sublight.app`，而且不能是符号链接。

被检查的必须是 macOS 实际采用的那一份，所以下面这些情况也算失败：

- `CFBundleExecutable` 指到 `Contents/MacOS` 之外，或者那里的文件是符号链接。
- Info.plist 里有带平台后缀的键，例如 `CFBundleExecutable-macos`。macOS 用它代替不带后缀的键。
- 应用里有 `Info-macos.plist`、`InfoPlist.strings` 或 `InfoPlist.loctable`。macOS 用它们代替整个 Info.plist，或者代替里面的名称。
- Info.plist 或 `settings_schema.json` 里有重复的键。解析器只留最后一个，前面的就没有检查到。

`version` 和 `egress` 会运行包里的应用。每次都给它一个空的临时 `HOME`，运行完删除，所以它读不到你在 `HOME` 下的会话数据库（命令历史和对话）。有两处不靠 `HOME` 定位。一处是应用的偏好设置（`NSUserDefaults`）：`egress` 里的应用由 `check_egress` 放进沙箱，碰不到你的偏好设置，也读写不了你自己的 `~/Library`，它用的是 `check_egress` 在临时 `HOME` 里建的空钥匙串；`version` 没有沙箱，但从代码看，`--version` 在读偏好设置之前就退出了。另一处是上游的 App Group 目录，离线构建不用它（`warp_core::paths::app_group_container_path`）。`egress` 失败后想看应用的日志，就单独运行 `check_egress`，它失败时会保留日志，不保留钥匙串。

检查中途可以按 Ctrl-C、用 `kill` 结束脚本，或者关掉终端窗口。脚本会先停掉它启动的应用，再卸载 DMG，然后退出，最多需要几秒。`kill -9` 不留清理的机会，之后要手动推出映像。

全部通过后，脚本再确认一次工作区干净，`HEAD`、清单和包里的 DMG 都没有变，然后在清单里写入 `checks`，内容是 DMG 的 SHA-256 和通过的时间。有一项失败就不写，以状态码 1 退出。上一次的记录已经在开始时删掉了，所以清单里有 `checks`，就说明对这个 DMG 的最近一次检查全部通过，没有跳过的项。

- **网络字符串有命中时**，先查清它在代码的什么地方，应用会不会向它发请求、会不会在浏览器里打开它。走得到的，在代码里关掉，不写进白名单。确认走不到，或者只是一段文字的，写进 `script/sublight/release_strings_allowlist.txt`，注明理由。改动合入 `main` 后 `HEAD` 变了，要重新构建再检查。所以先用 `check_release` 把一个包的命中全部处理完，再做最后一次构建。
- **不想启动应用时**，加 `--skip-egress`。这一项会显示为 `SKIP`，其余检查照常运行，但清单里不会记下通过，之前的通过记录也会删掉，状态码是 1。

### 网络字符串的白名单

白名单按整段文字记，不按主机名记。一条是文件里的完整地址，例如 `https://www.warp.dev/privacy`，或者带主机名的一段文字，例如 `<instance>.firebaseio.com`。大小写要一致。

放行的文字还要单独成段。它的前后只能是空白、控制字符、非 ASCII 字符、引号、括号或逗号，后面还可以是句末的标点。在 Mach-O 文件里，字母和数字也可以，因为 rustc 把字面量首尾相接地存放，紧挨着的字母可能属于另一个字面量。接了别的字符，就当作更长的地址，让检查失败。例如：

- 同一个主机上的另一个路径，多出来的查询参数、端口、`%2F` 或 `.json`，以及 `warp.dev.example.com`。
- 只放行了域名或邮件地址时，含有它的 URL、子域名、`mailto:` 链接和别的邮箱，例如 `https://support@warp.dev`、`billing-support@warp.dev`。
- 转义过的 URL，例如 `https%3A%2F%2Fwarp.dev`、`https:\/\/warp.dev`。
- 写在 `host` 后面的域名，例如 `Host: warp.dev`。

以协议开头的文字（例如 `https://…`、`mailto:…`）本身就是完整的地址，前面是什么都可以。

下面这些查不出来：

- 在 Mach-O 文件里，放行的文字前后直接接了字母或数字。例如放行了 `support@warp.dev`，`salessupport@warp.dev` 就能通过；同样能通过的还有 `https://www.warp.dev/privacyv2`、`…/v1/token?key=abc` 和 `mywarp.dev`。
- 放行的文字单独成段，但用在了别的地方。例如代码里又多了一处使用，或者 `server: warp.dev` 这样的配置。检查不核对次数，因为同一个常量在二进制里有几份由编译器决定：`PRIVACY_POLICY_URL` 在源码里只有一处定义，在 2026-12-25 的包里有 3 份。
- 运行时才拼出来的地址，例如 `https://` 和域名分成两个字面量，或者由参数填进去的部分。
- 编码过的文字：UTF-16、压缩、Base64，或者把主机名里的点写成 `%2E`。
- `UPSTREAM_HOST` 没有列出的上游主机。
- DMG 里 `Sublight.app` 以外的文件。

源码里新写的 `warp.dev` 字面量另有 `check_branding` 按文件拦，运行时真正发出的连接由 `egress` 观察，但它只看启动后的 60 秒。

反过来也会误报：相邻的字面量正好以 `/`、`-` 之类的字符开头或结尾时，看上去像更长的地址。命中里会列出前后的文字。核对源码确认是两个字面量之后，把连在一起的那段文字另记一条。

修改 `check_release` 后运行 `./script/sublight/check_release --self-test`。签名、出口、挂载 DMG 和中断的用例只能在 macOS 上跑，CI 在 Linux 上会跳过它们，所以改动要在本机跑一遍。两个脚本共用的部分在 `release_common.py`，改了它就两个都跑。

## 验收

从 `release check` 通过的那个 DMG 安装应用，跑验收场景。

这样打开的应用用的是你自己的用户目录，会写你的会话数据库和偏好设置。不想让验收碰到它们，就用 `check_egress` 启动应用。它把应用放进沙箱，给一个空的临时 `HOME`，窗口照常能操作：

```bash
./script/sublight/check_egress --duration 1800 \
  target/sublight-release/<版本号>/dmg-contents/Sublight.app/Contents/MacOS/sublight
```

- 要测重启后的续接，先建一个空目录，两次都用 `--home <目录>` 指向它。
- 用真实的模型端点时，用 `--allow-peer` 放行它的地址，否则这次检查判失败。
- 首次打开的拦截，和更新后钥匙串的询问，这样验不到。这两项要从 DMG 安装了验。

全部通过后记下来：

```bash
./script/sublight/release accept --notes "全新安装、M3 和 M4 场景，macOS $(sw_vers -productVersion)，记录在 progress.md 的 M5 一节"
```

`--notes` 必填，写清楚跑了什么、在哪里跑的。内容长的话写进文件，用 `--notes "$(cat <文件>)"`。

脚本在清单里写入 `acceptance`，有三个字段：

| 字段 | 内容 |
|---|---|
| `dmg_sha256` | 验收的 DMG 的 SHA-256。提交和版本号在清单的开头 |
| `accepted_at` | 记录的时间（UTC） |
| `notes` | 你写的说明。它留在本机的清单里，不上传 |

下面几种情况拒绝记录：`HEAD` 不是清单里的提交；清单里的版本号或 DMG 文件名不是这个包的；DMG 不在了，或者 SHA-256 和清单对不上；清单里没有对这个 DMG 的检查记录；说明是空的。

脚本不知道你实际安装的是哪个文件，它记的是包目录里现在的那一个。命令会打印它的 SHA-256，和你安装的 DMG 对一下。

验收没有通过就不要运行这条命令。记录之后重新构建，或者重新检查，不论结果如何，验收记录都会删掉。重新检查通过、DMG 也没有变时，不必再跑一遍场景，再运行一次 `release accept` 就行。

## 起草

```bash
./script/sublight/release draft
```

脚本依次做这些事：

1. 重新计算 DMG 的 SHA-256，要求检查记录和验收记录都是对它的。然后复制一份，后面都用副本。
2. 用清单里的提交生成源码包 `Sublight-<版本号>-source.tar.gz`，Git LFS 的文件放真实内容。工作区里没提交的改动进不去，`git replace` 和 grafts 也不起作用。
3. 把源码包里的每个文件和提交逐一比对，LFS 文件比对 SHA-256。
4. 写 `SHA256SUMS`，包含 DMG 和源码包。再写英文的发布说明：版本号、提交、`NOTICE` 里的上游基线、首次打开的步骤、源码在哪里。首次打开的步骤和 `README.md` 的安装一节是同一套，改了一边就改另一边。
5. 删掉自己传过的同一版本的[旧草稿](#旧草稿)。
6. 创建一个没有文件的新草稿，把它的编号写进清单，再上传 DMG、源码包和 `SHA256SUMS`。
7. 再确认一次清单和 DMG 没有变。

重复运行得到的还是一个草稿。只有看到 `Uploaded the draft`，草稿才是完整的，看到之前不要在网页上点发布。

清单里的 `draft` 只有一个字段 `release_id`，是最近一次创建的草稿的编号。草稿可能已经不在 GitHub 上了。值是 `null`，说明创建请求可能已经发出，但脚本没有拿到编号。

### 起草没有做完时

上传失败、中途按了 Ctrl-C、用 `kill` 结束脚本，或者关掉了终端窗口，脚本都会把传了一半的草稿删掉，再删掉它在包目录里的 `drafting-…`。创建和删除草稿的请求不能打断，每个最多等 60 秒，这时按 Ctrl-C 要等它结束才退出。

下面两种情况脚本不能保证草稿已经删掉。它会说出是哪个草稿，要你到[发布页](https://github.com/YanAndFish/sublight/releases)上看，有就手动删掉：

| 提示 | 意思 |
|---|---|
| `GitHub did not confirm the new draft …` | 创建请求出错，或者 60 秒没有答复。GitHub 上可能有一个没有文件的草稿，也可能过一会儿才出现。脚本没有拿到编号，所以不会替你删 |
| `a draft … that is not complete, release id …` | 删除请求出错，或者没有答复。编号还在清单里，再运行一次 `release draft` 或 `release build` 也会删掉它 |

终端和管道都已经断开时，这两条提示没有地方显示。`kill -9` 或断电之后也没有提示，`drafting-…` 目录也会留下，要自己删。这些情况下清单里都有 `draft`，下一次 `draft`、`build` 或 `check` 会去 GitHub 上查：编号对得上就删掉，对不上就拒绝并告诉你。

除了"旧草稿"一节列的，它还拒绝这些情况：

| 提示 | 意思和做法 |
|---|---|
| `is not built`、`HEAD is …` | 当前提交没有构建过，或者清单是另一个提交的。切到构建时的提交；构建时加过 `--respin` 的，这里也加 |
| `manifest.json has … as its …`、`cannot read …`、`is not a manifest` | 清单被改过，或者是从别的版本复制来的。重新构建 |
| `is missing or has changed since it was built` | DMG 不是构建出来的那个。重新构建 |
| `has no 'checks' record …` | 没有对这个 DMG 的检查记录。运行 `release check`，再验收 |
| `has no 'acceptance' record …` | 没有对这个 DMG 的验收记录 |
| `the release notes describe an ad-hoc signed app …` | 包用别的身份签了名，发布说明里"未公证、会被拦下"的说法可能不对，见[有了 Developer ID 证书以后](#有了-developer-id-证书以后) |
| `missing from the source archive or differ …` | 源码包和提交不一致。列出的是 LFS 文件时，运行 `git lfs install --local` 和 `git lfs pull`。是别的文件时，查 git 属性里的 `export-ignore` 和换行转换 |

2026-12-26 用提交 `496c82741` 的真实包试过，`gh` 换成了假的：源码包 200,136,097 字节，解开后 444 MB，其中 7 个 LFS 文件共 130 MB。从头到尾 16 秒，不含上传。创建、上传和删除草稿用真实的 `gh` 2.106.0 对本机的假服务器试过。2026-12-27 第一次对真实的 GitHub 起草，创建和上传都走通，三个文件经代理上传用了约 17 分钟。删除草稿对真实的 GitHub 还没有试过。

### 清单能证明什么

清单是脚本给自己留的记录，不防有意改它的人。版本号、提交、DMG 的文件名和 SHA-256 能从检出和包目录重新算出来，所以每次都核对。签名身份、检查记录、验收记录和草稿的编号没有第二个来源，脚本只能照清单里写的来。能写包目录的人可以伪造它们。

## 发布

发布由你在网页上点，脚本没有这个命令。首个发布版是 2026-12-27 用一次 GitHub API 请求公开的，经过见 [progress.md](progress.md) 的"公开发布"。

1. 打开[发布页](https://github.com/YanAndFish/sublight/releases)，进入草稿。核对版本号、目标提交和三个文件。
2. 处理两项脚本不做的检查。每次发布前都要做，或者决定这一次不等它们：
   - 出口的人工复核：系统级抓包，或者在没有 TUN 代理的环境里跑一次 `check_egress`。要求在 [compliance.md](compliance.md) 的 C4。
   - 全新机器安装：在另一台 Mac 上从这个 DMG 安装，走一遍首次打开。

   把结果或决定记进 [progress.md](progress.md)。首个发布版没有等这两项，是用户在 2026-12-27 决定的。
3. 点 **Publish release**。GitHub 这时才在目标提交上创建标签，标签名就是版本号。
4. 运行 `git ls-remote --tags origin <版本号>`，确认标签指向清单里的提交。

起草之后又运行了 `release check`，草稿就已经删掉了，不论检查的结果如何。要再验收、再起草一次。

## 参考数字

2026-12-26 在一台 8 核的 Apple Silicon Mac 上，对提交 `7adef87bc` 量到的。这个包没有去掉调试符号；在它的副本上运行 `strip -S` 并重新签名后，可执行文件是 400,113,920 字节：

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
| 同一个提交再发一次 | `./script/sublight/release build --respin 1`，得到 `sublight_01`。只在它还是 `main` 的最新提交时能做，见表下的说明 |
| 两个要发布的提交落在同一分钟 | 两者的版本号会相同，给后一个加 `--respin 1` |
| 已发布的版本有问题 | 在 `main` 上修好，发新版。不维护旧版本的补丁分支 |
| 草稿放弃不发 | 不留标签。标签在草稿发布时才由 GitHub 创建 |

`--respin` 不放宽预检：`HEAD` 不等于 `origin/main` 时，`release build` 照样拒绝。所以 `main` 有了新提交之后，之前的提交就不能再发一次，只能从 `main` 的最新提交发新版。首个发布版的提交 `9b858e7bb` 已经是这样。依据是读脚本的代码，没有跑过。

上游基线不写进版本号，写在 `NOTICE` 和发布说明里。

## 状态图和规则

一次发布有六个状态。前四个由包目录里的清单决定：没有清单、只有清单、多了 `checks`、又多了 `acceptance`。后两个在 GitHub 上。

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
  s2 --> s3: acceptance run passes, release accept
  s2 --> s1: release build, or a later check fails
  s3 --> s1: release build, or a later check fails
  s3 --> s2: a later check passes
  s3 --> s4: release draft
  s4 --> s1: release build, or a later check fails
  s4 --> s2: a later check passes
  s4 --> s5: you publish the draft
```

在 "Package built" 时检查失败，或者验收失败，状态不变。已经通过的包再检查一次却失败，或者跳过了某一项，就回到 "Package built"，验收过的和起草过的也一样。起草过的包再检查时，脚本先删掉草稿，所以离开 "Draft release uploaded" 之后 GitHub 上没有这个包的草稿。把修复合入 `main`，再从 `release build` 开始。

| 规则 | 保证它的约束 | 现状 |
|---|---|---|
| 源码包和应用出自同一个提交 | `release draft` 用清单里记的提交生成源码包，不用当时的 `main`，上传前和提交逐个文件比对 | 已实现 |
| 标签指向应用的提交 | 不手工打标签。草稿带目标提交，发布时由 GitHub 创建标签。标签已经存在就拒绝起草 | 已实现。2026-12-27 首个发布版公开时，GitHub 创建的标签指向 `9b858e7bb`，和清单里的提交相同 |
| 发布检查跑在发出去的那个包上 | 检查跑在 DMG 的副本上，结果按它的 SHA-256 记进清单。重新构建会换掉清单，重新检查会先删掉旧记录。`draft` 起草前核对记录和 DMG 的 SHA-256，上传的是核对过的副本 | 已实现 |
| 验收场景跑在发出去的那个包上 | 验收记录也按 DMG 的 SHA-256 记，要先有检查记录。重新构建和重新检查都会删掉它 | 已实现 |
| 发出去的应用签名完整 | 构建、改 plist、放许可证文件、签名、打 DMG 在一次 `release build` 里完成，签名之后不再写入应用 | 已实现 |
| 草稿里永远是当前的包 | `release build` 和 `release check` 先按清单里的编号删掉这个包的旧草稿，删不掉就停下。传了一半的草稿也会删掉，删不掉就说出是哪一个 | 已实现，删除没有对真实的 GitHub 验证。别的版本号的旧草稿不删 |

图和规则来自对发布流程的模型检查。模型没有包含公证，也没有包含两个人同时运行脚本的情况。"later check" 的五条边是写脚本时加的，它们只删记录和草稿。2026-12-26 把它们加进模型重新跑过：107 个状态，六条规则全部成立。

## ad-hoc 签名对用户的影响

- **首次打开会被 Gatekeeper 拦下。** 从网上下载的应用没有公证，用户要先尝试打开一次，再到"系统设置"的"隐私与安全性"里点"仍要打开"。步骤出自 [Apple 的说明](https://support.apple.com/en-us/102445)。2026-12-26 在 macOS 27.2 上给 DMG 加了隔离属性来模拟下载，走通了一遍：`spctl -a -t exec` 的结论是 rejected，第一次 `open` 没有把应用启动起来；在"隐私与安全性"里放行之后，隔离属性的标志位由 `0083` 变成 `00c3`，应用启动并开出了窗口。系统对话框上的原文没有记下来。
- **每次更新后，钥匙串很可能重新询问是否允许访问模型密钥。** 系统靠签名认出应用，而 ad-hoc 签名的身份是代码的哈希，每次构建都会变。这一条是推断，尚未验证。旁证：上面那次放行后的启动用的是真实的用户目录，日志里读钥匙串的那一步用了 13 秒，没有报错，像是等了一次授权；空 HOME 下同一步是立即失败的。

## 有了 Developer ID 证书以后

`SUBLIGHT_SIGN_IDENTITY` 可以换签名身份，不设时是 `-`，也就是 ad-hoc：

```bash
SUBLIGHT_SIGN_IDENTITY="Developer ID Application: <名字> (<Team ID>)" \
  ./script/sublight/release build
```

只换身份还不能公证。先在 `main` 上做两件事。一是从 `app/assets/resources/mac/sublight_install_image.svg` 里删掉首次打开的那两行提示，重跑 `./script/sublight/generate_icons`：公证后的应用不会被拦，提示就不对了。二是给脚本补上这些步骤：

1. 签应用时加 `--timestamp`。公证要求安全时间戳。
2. DMG 打好后也签名。
3. 用 `xcrun notarytool submit --wait` 提交 DMG。凭据用 `xcrun notarytool store-credentials` 存进钥匙串，不写进脚本和仓库。
4. 用 `xcrun stapler staple` 把公证票据附到 DMG 上。这一步会改动 DMG，所以清单里的 SHA-256 要在它之后计算。
5. 用 `spctl --assess --type execute` 确认 Gatekeeper 接受应用。
6. `release draft` 现在拒绝不是 ad-hoc 签名的包。改掉这条拒绝，并从发布说明（`release_notes`）里删掉首次打开的步骤。

在这之前发布的提交补不了公证版。上面两件事都要往 `main` 加提交，加了之后，那些旧提交就不再是 `main` 的最新提交，`release build` 会拒绝，加 `--respin` 也一样，见[版本号](#版本号)。公证版要作为新版本，从 `main` 的最新提交发。发布后，更新安装说明里首次打开的步骤。
