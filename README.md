# KuroCat Wayland (`kurocat-wayland`)

**纯 Rust 原生 Wayland 桌面打字伴侣猫 · Pure-Rust Wayland-Native Desktop Typing Companion**

`kurocat-wayland` 是针对 Linux Wayland 桌面从零构建的纯 Rust 重实现版本：**零 GTK、零 WebKitGTK、零 Tauri、零 XWayland** 运行时依赖，同时与官方 [`qianyiai/KuroCat`](https://github.com/qianyiai/KuroCat) 保持 **100% 联机串门协议互通**（`wss://*.kurocat.org`）与无损 **Drop-In Profile** 本地配置共享（`~/.config/kuro-cat-pet/`）。

`kurocat-wayland` is a pure-Rust, Wayland-native Linux reimplementation of [`qianyiai/KuroCat`](https://github.com/qianyiai/KuroCat) built directly on `smithay-client-toolkit`—with **zero GTK, WebKitGTK, Tauri, or XWayland** runtime dependencies—while maintaining **100% wire-protocol interoperability** with official KuroCat online visits (`wss://*.kurocat.org`) and lossless **Drop-In Profile** compatibility (`~/.config/kuro-cat-pet/`).

---

## `v0.1.0` 核心特性 · Highlights

- **蠢萌软弹 2D `CatRig` / `CatPose` 物理动画 · Goofy-Cute 2D `CatRig` & `CatPose` Physics ([ADR 0008](./docs/adr/0008-native-cat-rig-seeded-with-official-constants.md))**
  基于确定性 `Spring1D` 阻尼弹簧、可形变脊柱与连续 11 段糯米团剪影构建纯 Rust 2D 动画骨骼，完整支持 8 种内置猫咪品种、敲键与全局鼠标点击软弹（Squash & Stretch）、2.5D 头部视差与眼神追踪、拎后颈钟摆垂坠与狂晃眩晕蚊香眼、5 大互动命中分区（戳鼻喷嚏、挠下巴爱心、戳尾炸毛、摸头眯眼、拖拽身体）、自然待机小动作，以及多档自适应帧率（活跃 30 Hz → 待机 15 Hz → 深睡 4 Hz / 0 Hz 静止省电）。
  Deterministic `Spring1D` damped-oscillator rig and continuous mochi silhouette across all 8 built-in breeds—featuring keystroke & global mouse-click squash-and-stretch, 2.5D head parallax & gaze tracking, scruff-drag pendulum dangle, shake-to-dizzy spiral eyes, 5 distinct interactive hit zones (nose, chin, tail, head, body), natural idle fidgets, and adaptive FPS step-down (30 Hz active → 15 Hz idle → 4 Hz / 0 Hz deep sleep).
- **原生 Wayland `Overlay Surface`、真分数缩放与 CPU `Analytic Hit-Mask` · Direct Presentation & Zero-Readback Click-Through ([ADR 0007](./docs/adr/0007-direct-presentation-analytic-hitmask-and-egl-3d.md))**
  基于 `zwlr_layer_surface_v1` + `wp_fractional_scale_v1` + `wp_viewporter` 呈现无边框透明 **Overlay Surface**（如 Niri `2.6667x` 物理像素级锐利渲染）；点击穿透遮罩直接由 **CatPose** 解析几何在 CPU 上生成 **Analytic Hit-Mask**（< 10 µs，零像素/GPU 回读）并提交至 `wl_surface.set_input_region`，彻底解耦渲染呈现与鼠标穿透。
  Renders borderless transparent `zwlr_layer_surface_v1` **Overlay Surface**s at native `wp_fractional_scale_v1` physical resolution while computing `wl_surface.set_input_region` click-through directly from **CatPose** geometry via a < 10 µs CPU **Analytic Hit-Mask** with zero pixel or GPU readback.
- **完备桌面日常体验 · Complete Daily-Driver UX, Audio & Customization**
  支持 65% 深/浅色键盘、鼠标/触控板切换（`trackpadEnabled`）、纯净无外设桌面模式（`pure` / `deskPeripheralsHidden`）、浮动按键气泡（`showKeyBubbles`）、本地项圈配色（`collarColor`）、按品种自定义名牌（`catNameTags`）、悬停半透明避让（`hoverFadeMode`，悬停渐隐至 ~25% 不挡视线且保持可交互）、`rodio` 纯内存程序化呼噜声与按键音效（`idle_purr_enabled`，零音频资源文件），以及 XDG 开机自启（`autostart`）。
  Includes dark/white 65% keyboard, mouse/trackpad toggle, peripheral-free `pure` desk mode, rising `showKeyBubbles`, local `collarColor`, per-breed `catNameTags`, optional `hoverFadeMode` (~25% opacity on hover while remaining interactive), zero-asset procedural purr/key audio via `rodio`, and XDG `autostart`.
- **多显示器 `Output Affinity` 与可选 Niri `Compositor Awareness` · Multi-Monitor & Smart 0-FPS Auto-Hide ([ADR 0009](./docs/adr/0009-output-affinity-and-optional-niri-ipc-awareness.md))**
  跨合成器管理 Wayland `wl_output` **Output Affinity**（`displayId: null` 自动跟随焦点屏幕，或绑定至 `eDP-1` / `DP-2` 等指定接口；热拔出时无损临时回退、不覆盖已保存配置，重新接入自动归位）。在 Niri 下自动通过 `$NIRI_SOCKET` 启用容错 JSON **Compositor Awareness**，遇到当前屏幕全屏窗口（`yieldOnFullscreen`）、Niri Overview（`hideOnNiriOverview`）或用户配置的 `niriHideAppIds` 时以 **0 FPS** 临时卸载隐藏表面，结束后原位恢复；在其他合成器上静默降级、零报错。
  Compositor-agnostic Wayland `wl_output` **Output Affinity** (`displayId` binding with non-destructive hot-unplug fallback and automatic reconnect return), paired with optional `$NIRI_SOCKET` **Compositor Awareness** that temporarily unmaps **Overlay Surface**s at 0 FPS during fullscreen (`yieldOnFullscreen`), Niri Overview (`hideOnNiriOverview`), or configured `niriHideAppIds` matches.
- **跨合成器 1:1 跟手拖拽 · Auto-Probed 1:1 Dragging (`Grab Coordinate Mode`, [ADR 0005](./docs/adr/0005-native-wayland-input-ime-and-drag.md))**
  自动探测合成器在拖拽期间的指针坐标模式（Smithay/Niri 的 `FixedGrabOrigin` 与 wlroots 的 `LiveSurfaceOrigin`），彻底消除跨合成器拖拽跳变与抖动。
  Automatically classifies compositor `wl_pointer.motion` semantics (`FixedGrabOrigin` on Niri/Smithay vs `LiveSurfaceOrigin` on wlroots) for 1:1 cursor-locked dragging.
- **100% 官方联机串门互通 · Official KuroCat Multiplayer Parity ([ADR 0002](./docs/adr/0002-wire-protocol-and-profile-parity.md))**
  完整兼容 `wss://*.kurocat.org` JSON 联机协议，支持与 Windows / macOS / Linux / Android 官方客户端双向敲门串门、全部 7 种双猫停靠模式（`GuestDockMode`）、6 种访客陪伴道具、访客表面即时摸猫反应与内联聊天、以及本地可开关的 **Guest Typing Feedback**（基于官方 `v_key` 脉冲驱动的自动渐隐角标与 `pure` 模式轻拍动画，零协议改动）。
  Interoperates seamlessly with official Windows, macOS, Linux, and Android KuroCat clients over `wss://*.kurocat.org`, including all 7 `GuestDockMode` layouts, immediate local guest petting reactions & inline chat, and local-only toggleable **Guest Typing Feedback**.
- **无损配置共享与单二进制按需面板 · Lossless `Drop-In Profile` & On-Demand `Panel Process` ([ADR 0002](./docs/adr/0002-wire-protocol-and-profile-parity.md), [ADR 0004](./docs/adr/0004-single-binary-on-demand-iced-panel.md))**
  原地无损读写 `~/.config/kuro-cat-pet/settings.json` 与 `.client-uid`（`#[serde(flatten)]` 保留全部未知字段，绝不触碰小游戏存档）；常驻守护进程仅运行轻量级 `sctk` + `evdev` + `tokio` WebSocket + 纯 Rust D-Bus StatusNotifierItem 托盘（`ksni`，含显隐、静音、品种与快捷表情子菜单），右键桌宠或点击托盘按需拉起 `kurocat-wayland --panel`（`iced` **Panel Process**），关闭即彻底退出、零常驻 UI 内存。
  Shares `~/.config/kuro-cat-pet/settings.json` and `.client-uid` losslessly in place; ships as a single `kurocat-wayland` binary whose resident daemon spawns `kurocat-wayland --panel` on demand over `$XDG_RUNTIME_DIR/kurocat-wayland.sock` and reaps it cleanly on close.

---

## 合成器支持矩阵 · Wayland Compositor Matrix

| 层级 · Tier | 合成器 · Compositors | 协议模式 · Mode | 能力说明 · Capabilities |
| :--- | :--- | :--- | :--- |
| **Tier 1+** (`wlr-layer-shell` + `$NIRI_SOCKET`) | **Niri** (`25.x` / `26.04`+) | **Overlay Surface** + **Compositor Awareness** | Tier 1 全部能力 + `$NIRI_SOCKET` 事件流驱动的全屏窗口、Overview 概览与自定义 `niriHideAppIds` **0 FPS 自动隐藏与恢复** |
| **Tier 1** (`wlr-layer-shell`) | **Hyprland**, **Sway**, **River**, **LabWC**, **KDE Plasma 6** | **Overlay Surface** (`zwlr_layer_surface_v1`) | 原生 Overlay/Top/Bottom 图层与全屏避让、CPU **Analytic Hit-Mask** 像素级鼠标穿透、多显示器 **Output Affinity**、自动探测 **Grab Coordinate Mode** 1:1 拖拽、`wp_fractional_scale_v1` 分数缩放、`zwp_text_input_v3` 内联输入法 |
| **Tier 2** (**Graceful Fallback**) | **GNOME Wayland** (Mutter) | **Graceful Fallback** (`xdg_toplevel`) | 当合成器未提供 `zwlr_layer_shell_v1` 时自动回退至无边框透明 `xdg_toplevel` 窗口，使用合成器原生 `xdg_toplevel.move()` 拖拽，并在 **Panel Process** 展示清晰状态提示 |

---

## 安装指南 · Installation

### Arch Linux (AUR)

提供源码编译包与预编译二进制包（均零 GTK / WebKit 依赖，与上游 `kurocat-pet` / `kurocat-pet-bin` 声明互替冲突）：
Two AUR packages are maintained (both with zero GTK/WebKit runtime dependencies):

- **预编译二进制包（推荐 `x86_64`，免编译极速安装）· Prebuilt binary (`x86_64`)**:
  ```bash
  paru -S kurocat-wayland-bin
  # or: yay -S kurocat-wayland-bin
  ```
- **源码构建包（支持 `x86_64` 与 `aarch64`）· Source build (`x86_64` & `aarch64`)**:
  ```bash
  paru -S kurocat-wayland
  # or: yay -S kurocat-wayland
  ```

仓库亦内置两份打包脚本（[`packaging/arch/PKGBUILD`](./packaging/arch/PKGBUILD) 与 [`packaging/arch/PKGBUILD-bin`](./packaging/arch/PKGBUILD-bin)），安装内容包括 `/usr/bin/kurocat-wayland`、矢量黑猫图标 `/usr/share/icons/hicolor/scalable/apps/org.kurocat.wayland.svg`、桌面入口 `/usr/share/applications/com.kurocat.pet.desktop` 及 MIT `LICENSE`：

```bash
cd packaging/arch
makepkg -si
# 或使用预编译包脚本 / Or build from PKGBUILD-bin:
makepkg -si -p PKGBUILD-bin
```

### 从源码构建 · Build from Source

仅需极简原生系统库（无 GTK / WebKit / Node.js 依赖）：
Only minimal native system libraries are required (no GTK, WebKit, or Node.js):

- Rust stable toolchain (`cargo`, `rustc`) & `pkg-config`
- Arch: `wayland libxkbcommon alsa-lib`
- Debian / Ubuntu: `libwayland-dev libxkbcommon-dev libasound2-dev pkg-config`

```bash
cargo build --release --locked --bin kurocat-wayland
./target/release/kurocat-wayland --help
```

运行命令行说明 · CLI Usage：

```bash
# 启动常驻桌宠守护进程 · Start resident Wayland pet daemon
kurocat-wayland

# 按需打开设置与串门面板（右键点击猫咪或点击系统托盘亦会自动拉起）
# Open the on-demand Settings & Visit Panel Process directly
kurocat-wayland --panel
```

---

## 全局键鼠权限 · `evdev` Global Input Permissions

Wayland 出于安全隔离设计，不允许普通客户端直接嗅探其他窗口的键盘与鼠标输入。`kurocat-input` 以**严格只读、非独占**方式（绝不调用 `EVIOCGRAB`）打开 `/dev/input/event*`，并通过 `xkbcommon` 解析系统与合成器键位映射（如 `ctrl:nocaps`）。

Wayland isolates client input by design. `kurocat-input` opens `/dev/input/event*` strictly read-only (`O_RDONLY | O_NONBLOCK`, never grabbing devices) and translates keycodes via `xkbcommon`.

- **推荐（持久生效）· Recommended (persistent)**: 将当前用户加入 `input` 组并重新登录 / Add your user to the `input` group and re-login:
  ```bash
  sudo usermod -aG input "$USER"
  ```
- **即时生效（无需注销）· Immediate (no re-login required)**: 授予当前设备节点只读 ACL / Grant a temporary read-only ACL:
  ```bash
  sudo setfacl -m "u:${USER}:r" /dev/input/event*
  ```

> 若未授予 `/dev/input/event*` 读取权限，`kurocat-wayland` **仍可正常启动运行**（桌宠渲染、抚摸互动、拖拽、托盘与联机串门均不受影响），并在 `--panel` 设置页顶部显示操作指引。
> If `/dev/input/event*` is unreadable, `kurocat-wayland` continues running non-fatally and surfaces actionable setup guidance inside `--panel`.

---

## 中文输入法支持 · `fcitx5` & Wayland IME

`kurocat-wayland` 提供双路径中文聊天输入支持：
1. **桌宠内联聊天 · Inline Overlay Chat (`zwp_text_input_v3`)**：左键点击主机猫或访客猫桌面的小键盘/名牌即可呼出内联输入框，直接支持 `fcitx5` Wayland 原生 `zwp_text_input_v3` 预编辑（Preedit 下划线）与候选词上屏，按 `Enter` 发送、`Esc` 关闭。
2. **面板快捷聊天回退 · Panel Quick Chat Fallback**：在不支持层表面输入法聚焦的合成器配置下，可随时打开 `--panel` 切换至「🚪 串门 · Visit」页底部的「快捷聊天 · Quick Chat」输入框，稳定使用 `fcitx5` 输入中文并发送气泡。

---

## 工作区架构与架构决策 · 7-Crate Workspace & ADRs

完整领域统一语言见 [`GLOSSARY.md`](./GLOSSARY.md)，领域边界见 [`docs/agents/domain.md`](./docs/agents/domain.md)。
See [`GLOSSARY.md`](./GLOSSARY.md) for ubiquitous domain vocabulary and [`docs/agents/domain.md`](./docs/agents/domain.md) for crate boundaries.

| Crate | 职责 · Responsibility |
| :--- | :--- |
| `crates/kurocat-core` | **Drop-In Profile** 无损读写（`#[serde(flatten)]`）与 XDG `autostart`、8 品种配色与项圈、确定性 `CatRig` / **CatPose** 弹簧动画求解器与 IPC 类型 |
| `crates/kurocat-visit` | 官方 `wss://*.kurocat.org` 联机串门 WebSocket 异步协议客户端（主机白名单校验、NTP 时钟偏移估算、指数退避重连） |
| `crates/kurocat-render` | 直接呈现型 **PetRenderer** 边界、`tiny-skia` 2D 程序化猫咪/外设/按键气泡/访客角标渲染与零回读 CPU **Analytic Hit-Mask** 生成 |
| `crates/kurocat-wayland` | `smithay-client-toolkit` 原生 Wayland 外壳（**Overlay Surface**、**Graceful Fallback**、`wp_fractional_scale_v1`、`zwp_text_input_v3`、**Grab Coordinate Mode**、多显示器 **Output Affinity** 与可选 Niri **Compositor Awareness**） |
| `crates/kurocat-input` | Linux `evdev` + `xkbcommon` 只读全局键鼠与快捷键监听（支持设备热插拔与 `ctrl:nocaps` 等系统 XKB 选项） |
| `crates/kurocat-panel` | 按需启动的纯 Rust `iced` **Panel Process**（`--panel`，支持自由缩放、固定置顶、设置/串门全量控制、CJK 字体回退与 Unix Socket IPC） |
| `crates/kurocat-app` | `kurocat-wayland` 单二进制入口、D-Bus StatusNotifierItem 托盘（`ksni`）、纯内存程序化呼噜/按键音效（`rodio`）与守护进程编排 |

### 已采纳架构决策记录 · Accepted ADRs ([`docs/adr/`](./docs/adr/))

- **[ADR 0001](./docs/adr/0001-pure-rust-wayland-workspace.md)** — 纯 Rust 原生 Wayland 7-Crate 工作区（零 GTK / WebKitGTK / Tauri 依赖）
- **[ADR 0002](./docs/adr/0002-wire-protocol-and-profile-parity.md)** — 官方联机协议 100% 互通与无损 **Drop-In Profile** 兼容
- **[ADR 0004](./docs/adr/0004-single-binary-on-demand-iced-panel.md)** — 单二进制守护进程与按需启动 `iced` **Panel Process**
- **[ADR 0005](./docs/adr/0005-native-wayland-input-ime-and-drag.md)** — 原生 `evdev` + `xkbcommon` 输入、`zwp_text_input_v3` 输入法与自动探测 **Grab Coordinate Mode** 1:1 拖拽
- **[ADR 0006](./docs/adr/0006-upstream-watch-protocol-monitoring.md)** — 面向协议与配置变更的飞书 **Upstream Watch** 定时监控
- **[ADR 0007](./docs/adr/0007-direct-presentation-analytic-hitmask-and-egl-3d.md)** — 直接表面呈现、CPU **Analytic Hit-Mask** 与 `glow` + `wayland-egl` 轻量级 3D 架构（替代原 Phase 1 ADR 0003）
- **[ADR 0008](./docs/adr/0008-native-cat-rig-seeded-with-official-constants.md)** — 注入官方比例与弹簧常数的原生确定性 `CatRig` / **CatPose**
- **[ADR 0009](./docs/adr/0009-output-affinity-and-optional-niri-ipc-awareness.md)** — 双层多显示器 **Output Affinity** 与可选 Niri IPC **Compositor Awareness**

---

## 上游协议监控 · Feishu `Upstream Watch`

由于本仓库采用纯 Rust 原生架构、不再与上游共享 Git 合并基线，我们通过 **Upstream Watch**（GitHub Actions 每日定时检查 `qianyiai/KuroCat` `main` 分支 4 次：北京时间 08:00 / 12:00 / 18:00 / 22:00）监控联机协议（`src/visit/*`）与配置结构（`src-tauri/src/config.rs`）变更，并仅推送至专属飞书自定义机器人 Webhook（不自动创建公开 Issue）：

- **交互式配置向导 · Interactive Setup Wizard**:
  ```bash
  ./scripts/setup-feishu-watch.sh
  ```
- **本地干跑验证 · Local Dry-Run Check**:
  ```bash
  ./scripts/check-upstream.sh --dry-run
  ```

---

## `v0.2.0` 后续路线图 · `v0.2.0` Roadmap

- **轻量级直通 `glow` (OpenGL ES 3.0) + `wayland-egl` 3D `PetRenderer` · Lightweight Direct EGL 3D ([ADR 0007](./docs/adr/0007-direct-presentation-analytic-hitmask-and-egl-3d.md))**：不引入厚重的 `wgpu` 或游戏引擎，直接通过 `glow` + `wayland-egl` + `gltf`（默认开启 Cargo 特性 `renderer-3d`，体积增量 < 1 MB，无 EGL/GLES3 环境自动平滑回退至 `tiny-skia` 2D；亦支持 `--no-default-features` 编译纯零 EGL 2D 二进制）在同一 **CatPose** 骨骼与 CPU **Analytic Hit-Mask** 驱动下渲染透明 Wayland 3D 猫咪与桌面道具。
- **无损 `wardrobe.json` 与 `.glb` 刚体配饰兼容 · Lossless `wardrobe.json` & `.glb` Accessories ([ADR 0002](./docs/adr/0002-wire-protocol-and-profile-parity.md))**：将 **Drop-In Profile** `#[serde(flatten)]` 无损读写扩展至 `~/.config/kuro-cat-pet/wardrobe.json`，支持官方内置及本地导入的刚体 `.glb` 头饰/面饰/颈饰（`headTop` / `face` / `neck` 槽位）跨平台共享。

---

## 致谢与问题反馈 · Attribution & Issue Reporting

- 灵感、联机协议生态与原始桌面伴侣概念归功于官方上游项目 **[`qianyiai/KuroCat`](https://github.com/qianyiai/KuroCat)**。
- **请勿向上游仓库提交本项目的 Bug！** 所有与 `kurocat-wayland`（Wayland 图层、分数缩放、`evdev`、`iced` 面板、Arch/AUR 打包等）相关的问题与建议，请统一提交至 **[`CatZera/kurocat-wayland` Issues](https://github.com/CatZera/kurocat-wayland/issues)**。
- Original KuroCat concept and official Visit ecosystem by **[`qianyiai/KuroCat`](https://github.com/qianyiai/KuroCat)**. Please report all Linux/Wayland issues and feature requests exclusively in **[`CatZera/kurocat-wayland` Issues](https://github.com/CatZera/kurocat-wayland/issues)**—never spam upstream with fork-specific reports.

## License

[MIT](./LICENSE)
