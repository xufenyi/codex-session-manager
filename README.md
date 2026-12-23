# Codex Session Manager

[![Release](https://img.shields.io/github/v/release/xufenyi/codex-session-manager?label=Release)](https://github.com/xufenyi/codex-session-manager/releases/latest)
[![Build](https://github.com/xufenyi/codex-session-manager/actions/workflows/release.yml/badge.svg)](https://github.com/xufenyi/codex-session-manager/actions/workflows/release.yml)
[![License](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](LICENSE)
[![Downloads](https://img.shields.io/github/downloads/xufenyi/codex-session-manager/total)](https://github.com/xufenyi/codex-session-manager/releases)

使用 Rust 与 [GPUI](https://gpui.rs) 构建的本地桌面应用，用于浏览、搜索、管理和导出 [Codex CLI](https://github.com/openai/codex) 的会话记录。支持 Windows、Linux 和 macOS，完全在本机运行，不上传任何数据。

*A local desktop app for browsing, searching, managing, and exporting your Codex CLI sessions.*

## 功能特性

- **统一搜索** — 一次搜索覆盖会话标题、会话 ID、历史摘要和用户/助手消息正文，列表内高亮命中内容。默认显示所有时间的会话，支持活跃/归档筛选与分页。
- **时间线预览** — 离线浏览会话消息时间线；同一会话存在多个日志版本时可在详情中切换；超大会话会提示预览上限，可导出完整日志。
- **原始导出** — 按原始字节导出 `.jsonl` / `.jsonl.zst` 日志，保存对话框默认填入原文件名。导出目标必须位于会话根目录之外，且不会覆盖已有文件。
- **会话管理** — 通过本机 Codex CLI 归档、恢复或永久删除会话。支持跨页勾选、多选操作和全选本页；确认对话框明示目标数量与数据目录，完成后提供可复制的处理报告。
- **备份浏览** — 直接打开任意 Codex 数据目录或备份副本，只读浏览，不改动源数据。
- **索引诊断** — 查看疑似孤立的索引记录和扫描未能验证的条目。
- **界面** — 中文 / English 切换，跟随系统 / 浅色 / 深色主题。

## 下载安装

从 [**Releases**](https://github.com/xufenyi/codex-session-manager/releases/latest) 下载最新版本：

| 平台 | 下载 | 安装方式 |
| --- | --- | --- |
| Windows 10/11 x64 | [MSI 安装程序](https://github.com/xufenyi/codex-session-manager/releases/latest/download/codex-session-manager-windows-x64.msi) · [便携版 ZIP](https://github.com/xufenyi/codex-session-manager/releases/latest/download/codex-session-manager-windows-x64.zip) | MSI 双击安装（含开始菜单快捷方式）；ZIP 解压后直接运行 `codex-session-manager.exe` |
| Linux x64（Debian / Ubuntu 等） | [deb 包](https://github.com/xufenyi/codex-session-manager/releases/latest/download/codex-session-manager-linux-x64.deb) | `sudo apt install ./codex-session-manager-linux-x64.deb` |
| macOS 12+（Apple Silicon） | [DMG 镜像](https://github.com/xufenyi/codex-session-manager/releases/latest/download/codex-session-manager-macos-arm64.dmg) | 打开 DMG，将应用拖入 Applications |

每个 Release 附带 `SHA256SUMS.txt` 校验文件。

**平台说明**

- **Windows**：安装包未做商业签名，首次运行可能触发 SmartScreen 提示，选择「仍要运行」即可。需要支持 Direct3D 11 的显卡驱动。
- **Linux**：deb 在 Ubuntu 22.04 上构建，适用于 Debian 12 / Ubuntu 22.04 及更新的发行版。同时支持 Wayland 和 X11，需要 Vulkan 驱动；文件对话框依赖 `xdg-desktop-portal` 及对应桌面后端。
- **macOS**：仅提供 Apple Silicon（arm64）版本。应用未签名/公证，首次打开请右键选择「打开」，或执行：

  ```sh
  xattr -dr com.apple.quarantine "/Applications/Codex Session Manager.app"
  ```

## 使用

### 数据目录

启动时按以下顺序确定 Codex 数据目录：

1. 命令行参数：`codex-session-manager <Codex 数据目录>`
2. 应用内上次选择的目录
3. 环境变量 `CODEX_HOME`
4. 用户主目录下的 `~/.codex`

应用读取 `sessions/`、`archived_sessions/`、`session_index.jsonl` 和 `history.jsonl`，支持原始 `.jsonl` 与 `.jsonl.zst` 两种格式。

### 会话管理需要 Codex CLI

浏览、搜索、预览和导出完全离线，不依赖任何外部程序。归档、恢复和删除等写操作通过本机 Codex CLI 的 App Server 完成（已用 Codex CLI 0.177.3 验证）：

- 应用会从 `PATH` 和常见安装目录查找 Codex。macOS 和 Linux 上也会查找 nvm 安装。可在顶部「Codex CLI…」手动选择原生程序或 npm 安装的 `codex` 入口。Windows 上手动选择时请使用原生 `codex.exe`。
- 「管理」菜单中的「永久删除全部」覆盖当前目录中扫描到的全部活跃和归档会话，范围独立于搜索、筛选和分页，请谨慎使用。
- Codex 的删除操作会同时删除派生会话；操作完成后应用重新扫描并给出处理报告。

### 配置文件

设置（数据目录、CLI 路径、语言、主题）保存在：

| 平台 | 路径 |
| --- | --- |
| Windows | `%APPDATA%\codex-session-manager\settings.json` |
| Linux | `~/.config/codex-session-manager/settings.json` |
| macOS | `~/Library/Application Support/codex-session-manager/settings.json` |

## 从源码构建

项目使用 `rust-toolchain.toml` 固定的 Rust 工具链，安装 [rustup](https://rustup.rs) 后会自动获取。各平台还需要 GPUI 的系统依赖（详见 [GPUI 安装文档](https://gpui.rs/docs/installation/#system-dependencies)）。

### Windows

需要 MSVC C++ 生成工具和 Windows SDK（release 构建使用 SDK 中的 `fxc.exe` 编译着色器）。在 **Visual Studio Developer PowerShell** 中：

```powershell
cargo build --release --locked
.\target\release\codex-session-manager.exe
```

若构建时找不到 `fxc.exe`，可将 `GPUI_FXC_PATH` 设为其完整路径。

### Linux（Debian / Ubuntu）

```sh
sudo apt update
sudo apt install build-essential pkg-config libfontconfig-dev \
  libwayland-dev libxkbcommon-dev libxcb1-dev libxkbcommon-x11-dev libvulkan1
cargo build --release --locked
./target/release/codex-session-manager
```

### macOS

安装完整 Xcode（含 Metal 工具链）并选中它：

```sh
sudo xcode-select --switch /Applications/Xcode.app/Contents/Developer
xcrun --sdk macosx metal --version   # 确认可用；缺失时执行 xcodebuild -downloadComponent MetalToolchain
cargo build --release --locked
./target/release/codex-session-manager
```

### 运行与调试

```sh
cargo run --locked -- <Codex 数据目录>   # 打开指定目录
cargo test --locked                      # 合成会话测试
```

安装 Codex CLI 后，可在临时数据目录中验证真实的归档、恢复和删除：

```sh
cargo test --locked --test management -- --ignored
```

## 发布流程

推送 `v*` 标签后，[GitHub Actions](.github/workflows/release.yml) 自动构建并打包三个平台，测试通过后发布 Release：

```sh
git tag v0.2.0
git push origin v0.2.0
```

产物：Windows x64 便携版 ZIP 与 MSI（WiX v6 构建）、Linux x64 deb、macOS arm64 DMG，以及 SHA-256 校验文件。

## 自定义图标

用自己的 PNG 覆盖 [`assets/icon.png`](assets/icon.png) 后重新构建，建议使用 **1024 × 1024 透明背景方形 PNG**。

- **Windows**：构建脚本从该 PNG 生成多尺寸 ICO 并嵌入 EXE，作为窗口、任务栏和安装包图标。
- **macOS**：运行时用该 PNG 设置 Dock 图标；打包时从同一 PNG 生成 `.icns`。
- **Linux**：X11 下直接设置窗口图标；Wayland 下通过应用 ID 匹配桌面图标，打包时安装 [`assets/io.github.codex_session_manager.desktop`](assets/io.github.codex_session_manager.desktop) 与图标主题中的 `io.github.codex_session_manager.png`。

## 项目结构

```
├── src/
│   ├── main.rs          # 窗口创建与平台集成（应用 ID、图标）
│   ├── ui.rs / ui/      # 列表、详情、管理界面与菜单
│   ├── input.rs         # 文本输入控件（改编自 GPUI 示例）
│   ├── store.rs         # 会话扫描、索引与导出
│   ├── session.rs       # 会话数据模型
│   ├── timeline.rs      # 时间线解析与预览
│   ├── management.rs    # Codex CLI App Server 集成
│   └── preferences.rs   # 设置持久化
├── assets/              # 应用图标与 Linux desktop 文件
├── packaging/           # MSI / DMG 打包配置
├── tests/               # 合成会话测试与真实 CLI 测试
└── .github/workflows/   # 自动构建与发布
```

## 许可证

[Apache-2.0](LICENSE)。

输入控件改编自 Zed Industries 的 GPUI 示例，来源见 [src/input.rs](src/input.rs)；旧版页面保留其原始版权声明。
