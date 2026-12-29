# KuroCat Wayland (`kurocat-wayland`)

**非官方 Linux Wayland 纯 Rust 桌面打字伴侣猫 · Unofficial Pure-Rust Wayland-Native Desktop Typing Companion**

> [!IMPORTANT]
> **优先推荐官方原版 · Looking for Official KuroCat?**
>
> 本项目是面向 Linux Wayland 的**非官方社区独立重实现**，与官方项目 [`qianyiai/KuroCat`](https://github.com/qianyiai/KuroCat) 及 [`kurocat.org`](https://kurocat.org/) 无隶属或背书关系。
>
> 如果你使用 **Windows / macOS / Android / Linux X11**，或希望使用官方完整功能（小游戏、皮肤广场、技能广场、账号云同步等），请直接前往官方原版：
> - **官方 GitHub 仓库**：[github.com/qianyiai/KuroCat](https://github.com/qianyiai/KuroCat)
> - **官方唯一网站**：[kurocat.org](https://kurocat.org/)（请认准 `kurocat.org`，谨防假冒站）
>
> ---
>
> `kurocat-wayland` is an **unofficial, community-maintained** Linux Wayland reimplementation, unaffiliated with and not endorsed by `@qianyiai` or `kurocat.org`. If you use **Windows, macOS, Android, or Linux X11**, or want the full official feature set (mini-games, skin/skill marketplaces, cloud sync), please use the official **[`qianyiai/KuroCat`](https://github.com/qianyiai/KuroCat)** release at **[kurocat.org](https://kurocat.org/)**.

---

## 这是什么 · Overview

`kurocat-wayland` 专为 Linux Wayland 桌面打造，用纯 Rust 从零实现：**零 GTK、零 WebKitGTK、零 Tauri、零 XWayland** 运行时依赖，内存占用极低，同时与官方 [`qianyiai/KuroCat`](https://github.com/qianyiai/KuroCat) 保持：

- **联机串门互通**：可与官方客户端正常串门互动（连接官方 `wss://*.kurocat.org` 中继，遵守官方协议规范，不绕过任何官方付费或会员机制）
- **本地配置无损共用**：直接读写 `~/.config/kuro-cat-pet/` 下的 `settings.json`、`.client-uid` 与 `wardrobe.json`，保留官方未知字段，不触碰小游戏存档，可与官方版无缝切换

Built directly on Wayland (`smithay-client-toolkit`) with **zero GTK, WebKitGTK, Tauri, or XWayland** dependencies, `kurocat-wayland` stays wire-compatible with official KuroCat online visits (`wss://*.kurocat.org`) and shares `~/.config/kuro-cat-pet/` profiles losslessly.

---

## 核心特性 · Features

- **原生 Wayland 透明悬浮与点击穿透 · Native Wayland Overlay & Click-Through**
  基于 `wlr-layer-shell`（不支持时自动回退至透明 `xdg_toplevel` 窗口），支持原生分数缩放（`wp_fractional_scale_v1`，高分屏锐利不模糊）、精确点击穿透、多显示器绑定与热插拔自动归位。
- **2D / 3D 免重启实时切换 · Live 2D & 3D Rendering**
  内置 `tiny-skia` 2D 与 OpenGL ES 3.0 3D 渲染（按需动态加载 EGL，无 GPU 驱动的极简环境自动平滑回退 2D 永不崩溃），涵盖 8 种内置猫咪花色、打字抬爪与尾巴敲键动作、鼠标跟随与悬停半透明避让、程序化呼噜与按键音效。
- **衣橱装扮与 `.glb` 挂件导入 · Wardrobe & `.glb` Accessory Import**
  内置 10 款 3D 配饰与电竞耳机开关，支持槽位配色与锚点微调，并支持直接拖拽本地 `.glb` 模型到设置面板导入佩戴。
- **联机串门与中文输入 · Official Visit Parity & Wayland IME**
  支持与官方客户端联机串门（7 种访客停靠模式、6 种访客陪伴道具、抚摸互动、可选访客打字提示），支持 `fcitx5` 等 Wayland 原生中文输入法内联聊天气泡。
- **Niri 合成器全屏自动避让 · Optional Niri Auto-Hide**
  在 Niri 环境下自动感应全屏窗口、Overview 概览与指定隐藏应用列表，以 0 FPS 临时隐藏并在退出后自动恢复。
- **按需呼出设置面板 · On-Demand Panel**
  右键猫咪或点击系统托盘拉起独立设置 / 装扮 / 串门面板，关闭即彻底退出，日常零常驻 UI 内存开销。

---

## 合成器支持 · Wayland Compositor Support

| 合成器 · Compositors | 呈现模式 · Mode | 支持说明 · Support |
| :--- | :--- | :--- |
| **Niri** (`25.x` / `26.04`+) | `wlr-layer-shell` + Niri IPC | 完整 2D/3D 能力 + 全屏窗口 / Overview / 指定应用 **0 FPS 自动隐藏与恢复** |
| **Hyprland**, **Sway**, **River**, **LabWC**, **KDE Plasma 6** | `wlr-layer-shell` | 完整 2D/3D 透明浮层、点击穿透、分数缩放、多显示器绑定、1:1 拖拽与 Wayland 输入法 |
| **GNOME Wayland** (Mutter) | 透明 `xdg_toplevel` 回退 | 自动回退为无边框透明窗口，使用合成器原生拖拽 |

---

## 安装指南 · Installation

### Arch Linux (AUR)

提供预编译二进制包与源码编译包（3D 渲染需可选运行时驱动 `mesa` 与 `libglvnd`）：

- **预编译二进制包（推荐 `x86_64`）· Prebuilt binary (`x86_64`)**：
  ```bash
  paru -S kurocat-wayland-bin
  # 或 / or: yay -S kurocat-wayland-bin
  ```
- **源码构建包（`x86_64` / `aarch64`）· Source build**：
  ```bash
  paru -S kurocat-wayland
  # 或 / or: yay -S kurocat-wayland
  ```

也可直接使用仓库内打包脚本（[`packaging/arch/PKGBUILD`](./packaging/arch/PKGBUILD) / [`packaging/arch/PKGBUILD-bin`](./packaging/arch/PKGBUILD-bin)）本地 `makepkg -si`。

### 从源码构建 · Build from Source

仅需 Rust stable 工具链与极简系统库（无需 GTK、WebKit、Node.js 或 EGL 开发头文件）：

- **Arch Linux**：`wayland libxkbcommon alsa-lib`（3D 运行时可选：`mesa libglvnd`）
- **Debian / Ubuntu**：`libwayland-dev libxkbcommon-dev libasound2-dev pkg-config`（3D 运行时可选：`libegl1 libgles2 libwayland-egl1`）

```bash
# 默认完整构建（含 2D + 3D + Wardrobe .glb 导入）
cargo build --release --locked --bin kurocat-wayland

# 纯 2D 极简构建（不包含 3D 与 glTF 依赖）
cargo build --release --locked --no-default-features --bin kurocat-wayland
```

### 运行命令 · Usage

```bash
# 启动桌面伴侣猫
kurocat-wayland

# 打开设置 / 装扮 / 串门面板（右键猫咪或点击托盘也可打开）
kurocat-wayland --panel
```

---

## 全局键鼠权限 · `evdev` Global Input Permissions

Wayland 出于安全隔离不允许普通窗口直接读取其他应用的按键。本程序以**只读、非独占**方式读取 `/dev/input/event*` 驱动猫咪打字动画（绝不记录或上传任何按键内容）：

- **推荐（持久生效）**：将当前用户加入 `input` 组并重新登录：
  ```bash
  sudo usermod -aG input "$USER"
  ```
- **临时生效（无需注销）**：
  ```bash
  sudo setfacl -m "u:${USER}:r" /dev/input/event*
  ```

> 未授予权限时程序仍可正常启动（2D/3D 显示、装扮、抚摸、拖拽与联机串门均可用），设置面板顶部会提示开启方法。

---

## 中文输入法 · `fcitx5` & Wayland IME

- **桌宠内联聊天**：左键点击猫咪桌面的小键盘或名牌呼出输入框，支持 `fcitx5` Wayland 原生输入（`Enter` 发送、`Esc` 关闭）。
- **面板快捷聊天**：如当前合成器不支持浮层输入法聚焦，可在 `--panel` 的「🚪 串门 · Visit」页底部直接使用快捷聊天框。

---

## 参与贡献 · Contributing

- 工作区包含 7 个 Rust crate（`kurocat-core`、`kurocat-visit`、`kurocat-render`、`kurocat-wayland`、`kurocat-input`、`kurocat-panel`、`kurocat-app`）。
- 设计约定、术语表与架构决策记录详见 [`GLOSSARY.md`](./GLOSSARY.md) 与 [`docs/adr/`](./docs/adr/)。

---

## 致谢与问题反馈 · Attribution & Issue Reporting

- 原始创意、桌宠概念与联机生态归功于官方项目 **[`qianyiai/KuroCat`](https://github.com/qianyiai/KuroCat)**（官网：[kurocat.org](https://kurocat.org/)）。
- **请勿向官方仓库反馈本项目的问题！** 任何与 `kurocat-wayland` 相关的 Bug、功能建议或打包问题，请统一提交至 **[`CatZera/kurocat-wayland` Issues](https://github.com/CatZera/kurocat-wayland/issues)**。

## License

基于 [MIT License](./LICENSE) 开源（保留官方 `KuroCat Contributors` 原始版权声明）。
