# ClipHistory for Windows

Windows 11 上的本地剪贴板历史，与 Mac 版（Hammerspoon）功能对齐：文本、图片、文件三类记录，纯本地、完全离线，无自动更新、无同步、无崩溃上报，不导入 Mac 历史。

Rust + Tauri 2 实现，面板直接引用仓库根目录的 `ui/panel.html` 与 `ui/vendor`（不复制第二份 UI）。

## 安装

从 GitHub Releases 下载 `win-v1.0.0` 的 NSIS 安装包（`ClipHistory_1.0.0_x64-setup.exe`），双击安装。

- 按用户安装（CurrentUser），不需要管理员权限，默认装到当前用户目录。
- 不提供便携版，也没有 winget 包。
- **未做代码签名**，首次运行 Windows SmartScreen 会提示「Windows 已保护你的电脑」：点「更多信息」→「仍要运行」即可。
- 运行需要系统自带的 WebView2 Runtime（Windows 11 默认已安装）。
- 首次启动后在托盘常驻，默认全局热键 `Ctrl+B`。

## 用法

- `Ctrl+B` 打开 / 关闭面板（全局热键，可在设置页修改）。
- 托盘图标左键单击打开 / 关闭面板；右键菜单：「设置…」、带勾选状态的「开机自启」、「退出」。关闭面板只是隐藏，托盘常驻直到点「退出」。
- 输入即搜（100ms 防抖），空格分隔多个关键词为 AND，不区分大小写；文本匹配内容，文件匹配文件名和所在目录，图片不参与关键词搜索。
- 搜索框下方按「全部 / 文本 / 图片 / 文件」筛选；选中「图片」时清空并禁用搜索框，直接列出最近的图片。
- `↑` `↓` 选择，`Enter` 或双击粘贴，`Ctrl+C` 只复制（不发粘贴），`Ctrl+Backspace` 删除当前行，`Esc` 关闭。
- 从历史里粘贴一条或 `Ctrl+C` 只复制，写入剪贴板成功后都视为重新复制了一次：该条移到最前，来源记为面板打开时的前台 App / 进程，图片 / 文件的 30 天保留期重新计算。写入失败或文件全部不存在时不更新记录。
- 文件部分缺失：只写存在的文件并提示「已粘贴 N/M 个文件（K 个已不存在）」（Ctrl+C 时为「已复制 …」），约 1.8 秒后执行粘贴；全部不存在时提示「文件已不存在」且不关闭面板。
- 图片以缩略图显示，文件显示文件名（一次复制多个文件合并为一行，路径去重、排序、剔除不存在的路径）。
- 点击面板外任意区域自动关闭；系统从睡眠唤醒后面板自动关闭。
- 面板任意位置按住可拖动（搜索框、滚动条、按钮、输入框除外），抖动小于 4px 视为点击；位置会记住，保存位置的中心不在当前屏幕内时回到默认位置（焦点窗口所在屏幕居中偏上，高度 32% 处）。多屏时跟随焦点窗口所在屏幕。
- 面板字体缩放：`Ctrl+=` 放大、`Ctrl+-` 缩小、`Ctrl+0` 复位（步进 0.05，范围 0.85~1.4），比例会记住。
- 面板只做浅色主题，样式与 Mac 版共用同一份 `ui/panel.html`。

## 设置

托盘右键「设置…」打开独立小窗口（浅色 Arco 风格），全部改动保存即生效，无需重启：

1. 全局热键：点击后按下新的组合键（录制式输入），会检测冲突；保存后立即重新注册生效，冲突或无效时恢复原热键。
2. 开机自启开关：与托盘右键菜单的「开机自启」同步（默认关闭，写注册表 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 的 `ClipHistory` 项）。
3. 图片 / 文件保留天数：默认 30 天，保存后立即按新天数清理一次。
4. 面板字体缩放复位：复位为 1。
5. 版本信息。

配置文件：`%LOCALAPPDATA%\ClipHistory\config.json`（热键、开机自启、保留天数、字体缩放、面板位置）。

## 数据位置与保留策略

- 数据库：`%LOCALAPPDATA%\ClipHistory\clipboard.db`（SQLite，WAL 模式，`synchronous=NORMAL`，`secure_delete=ON`）。
- 表结构与 Mac 版一致：`id, kind, body, data(BLOB), uti(格式标识), paths(JSON), thumb, hash, src_bundle, src_name, created_at, size_bytes`。
- 文本永久保留；图片和文件默认保留 30 天（可在设置改），启动时以及每 24 小时清理一次；重新复制或粘贴会续期。
- 同一内容按 SHA-256 全局去重：再次复制会更新原条目（时间、来源、正文、路径、大小）并置顶，不新增行；历史遗留的重复行不回溯合并。
- 类型判定优先级：文件 > 图片 > 文本，一次复制只入库一条。
  - 文件：`CF_HDROP`，只存路径不复制文件内容；全不存在不入库；存在性在粘贴时重新检查。
  - 图片：接受 PNG、DIB / DIBV5、JPEG 等；保存原始字节 + 约 96px 长边 PNG 缩略图，不设单条体积上限。DIB/DIBV5 由程序直接解析头部掩码还原，不依赖 arboard（其对 BI_BITFIELDS / CF_DIBV5 有解码缺陷）。
  - 文本：只存纯文本（富文本、HTML 不保留）；空串、纯空白（含全角空格、不换行空格）不入库；单条超过 1 MiB（1,048,576 字节）不入库。
- 来源 App 记为实际复制时的前台进程名（exe 的 FileDescription 优先，读不到时回退 exe 文件名）。
- 首次启动自动建库；`PRAGMA quick_check` 失败时把库文件改名为 `clipboard.db.broken-时间戳`（连同 `-wal` / `-shm`）后重建；`PRAGMA user_version` 记录 schema 版本。
- 不提供「全部清空」功能（面板与托盘均无）。

## 备份

WAL 模式下不要直接只拷 `clipboard.db`（最近的数据还在 `clipboard.db-wal` 里）。任选其一：

- 退出 ClipHistory（托盘右键「退出」），再复制整个 `%LOCALAPPDATA%\ClipHistory` 目录；
- 或用 SQLite 命令行在线备份：

```bat
sqlite3 "%LOCALAPPDATA%\ClipHistory\clipboard.db" "VACUUM INTO '%USERPROFILE%\Desktop\clipboard-backup.db'"
```

备份包含文本和图片；文件条目只包含路径，不包含文件本身。

## 清空

没有面板内的「全部清空」功能。需要清空时：

1. 托盘右键「退出」。
2. 打开 `%LOCALAPPDATA%\ClipHistory`，删除 `clipboard.db`、`clipboard.db-wal`、`clipboard.db-shm`（可选：同时删除 `config.json` 重置所有设置）。
3. 重新启动 ClipHistory，会自动重建空库。

图片和文件条目也会按保留天数策略自动清理。

## 隐私提醒

**文本、图片（含截图）和文件路径都会以明文长期留在本机**，任何以你身份运行的程序都能读到。

- 被系统标记为排除 / 临时 / 禁止历史的内容（`ExcludeClipboardContentFromMonitorProcessing`、`CanIncludeClipboardHistory` 等格式，`Clipboard Viewer Ignore`）不会入库。
- 程序自己回写剪贴板产生的事件会跳过，不会重复捕获。
- **建议关闭 Windows 自带的剪贴板历史（Win+V）**，避免同一份内容被系统与 ClipHistory 各记一份，也减少明文留存在系统剪贴板历史中的面。

## 已知限制

- 默认以普通权限运行，接受 Windows UIPI 限制：无法粘贴到以管理员身份运行的窗口（如管理员终端），也无法捕获管理员窗口复制的内容；这是有意为之，不请求提权。
- 面板只做浅色主题；界面仅中文。
- 不导入 Mac 历史；不联网。
- 粘贴目标切换超时 1.0 秒（每 30ms 轮询），超时后放弃发送 Ctrl+V（剪贴板内容仍已写入，可手动 Ctrl+V）。

## 开发

在 Windows 11 上构建：

```bat
:: 需要 Rust stable（x86_64-pc-windows-msvc）与 Visual Studio C++ Build Tools
cargo install tauri-cli --version "^2"
cd windows\src-tauri
cargo tauri dev
cargo tauri build
```

产物：`windows\src-tauri\target\release\bundle\nsis\ClipHistory_1.0.0_x64-setup.exe`。

在 macOS 上只能做交叉编译检查（不能运行 Windows 程序）：

```bash
rustup target add x86_64-pc-windows-msvc
cargo install --locked cargo-xwin
cd windows/src-tauri
cargo xwin check --target x86_64-pc-windows-msvc
```

自动化发布：推送 `win-v*` tag 触发 `.github/workflows/windows-release.yml`，在 `windows-latest` 上执行 `tauri build`（NSIS）并把安装器附到对应 GitHub Release。首发 `win-v1.0.0`：

```bash
git tag win-v1.0.0 && git push origin win-v1.0.0
```

## 文件结构

```
windows/
  README.md
  src-tauri/
    Cargo.toml
    tauri.conf.json            窗口/打包配置（frontendDist 指向 ../../ui）
    capabilities/default.json  IPC 权限
    icons/                     应用图标（含 icon.ico）
    src/
      main.rs                  入口：插件、状态、窗口事件、定时清理
      config.rs                config.json 读写、热键文案
      db.rs                    SQLite（WAL、quick_check、user_version、去重、recopy、清理）
      images.rs                DIB / DIBV5 解码、缩略图、写回 DIB
      winutil.rs               前台窗口、进程名与 FileDescription、显示器工作区
      clipboard.rs             剪贴板读取（类型优先级、隐私标记）与回写
      capture.rs               事件驱动的剪贴板监听窗口 + 电源唤醒广播
      panel.rs                 面板窗口、JS 桥、粘贴 / 复制流程、拖动与定位
      hotkey.rs                全局热键注册与冲突检测
      tray.rs                  托盘图标与菜单
      settings.rs              设置页窗口与命令
      state.rs                 进程内共享状态
ui/
  panel.html                   面板前端（Mac / Windows 共用，仅做最小平台适配）
  settings-win.html            Windows 设置页
  vendor/                      Vue 3 + Arco Design Vue（随仓库打包，离线可用）
.github/workflows/windows-release.yml
```

## 第三方依赖

面板内置 Vue 3（MIT）与 Arco Design Vue（MIT），随仓库打包。
