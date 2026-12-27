# KuroCat Wayland (`kurocat-wayland`)

**纯 Rust 原生 Wayland 2D/3D 桌面打字伴侣猫 · Pure-Rust Wayland-Native 2D/3D Desktop Typing Companion**

`kurocat-wayland` 是针对 Linux Wayland 桌面从零构建的纯 Rust 重实现版本：**零 GTK、零 WebKitGTK、零 Tauri、零 XWayland、零硬链 `libEGL`/`libGLESv2`** 运行时依赖，同时与官方 [`qianyiai/KuroCat`](https://github.com/qianyiai/KuroCat) 保持 **100% 联机串门协议互通**（`wss://*.kurocat.org`）与无损 **Drop-In Profile** 本地配置及衣橱配饰共享（`~/.config/kuro-cat-pet/`）。

`kurocat-wayland` is a pure-Rust, Wayland-native Linux reimplementation of [`qianyiai/KuroCat`](https://github.com/qianyiai/KuroCat) built directly on `smithay-client-toolkit`—with **zero GTK, WebKitGTK, Tauri, XWayland, or hard-linked `libEGL`/`libGLESv2`** ELF dependencies—while maintaining **100% wire-protocol interoperability** with official KuroCat online visits (`wss://*.kurocat.org`) and lossless **Drop-In Profile** & **Wardrobe Loadout** compatibility (`~/.config/kuro-cat-pet/`).

---

## `v0.2.0` 核心特性 · Highlights

- **直通 `glow` (OpenGL ES 3.0) + `dlopen` `wayland-egl` 3D `PetRenderer` · Direct EGL 3D & Silent 2D Fallback ([ADR 0007](./docs/adr/0007-direct-presentation-analytic-hitmask-and-egl-3d.md), [ADR 0010](./docs/adr/0010-dlopen-egl-3d-overlay-quad-and-wardrobe-sidecars.md))**
  通过运行时 `dlopen` 按需加载 `libEGL.so.1` 与 `libwayland-egl.so.1`（零 ELF `DT_NEEDED` GL 硬链接，体积增量 < 1 MB）：在 **Panel Process** 中支持 `renderMode`（`"2d"` / `"3d"`，新配置默认 `"2d"` 并无损沿用已有 `"3d"` 配置）**免重启无闪烁实时热切**；3D 采用 `4× → 2× → 1×` 自适应离屏 MSAA 解析与固定透视取景（`FOV 22°` / `elevation 24.5°`）；在无 GPU / 无 Mesa 驱动的容器或极简系统上永不启动崩溃，自动平滑回退至 `tiny-skia` 2D 并在面板内提示原因。所有 5 类 2D 文字与输入法图层（聊天气泡、`zwp_text_input_v3` 内联聊天、浮动按键气泡、品种名牌、**Guest Typing Feedback**）通过按需 **Overlay Quad** 预乘纹理合成，空闲帧 0% 纹理上传与文字光栅开销。
  Dynamically loads `libEGL.so.1` and `libwayland-egl.so.1` via `dlopen` (zero hard-linked GL ELF `DT_NEEDED` entries, < 1 MB binary delta). Supports live zero-restart `2D ↔ 3D` `renderMode` switching in **Panel Process** (defaulting to `"2d"` on fresh profiles while honoring existing `"3d"` settings), offscreen `4× → 2× → 1×` MSAA resolve, and silent fallback to `tiny-skia` 2D with a clear status notice on zero-GPU machines. Composites all 5 2D text/IME layers through an on-demand **Overlay Quad** with 0% CPU/upload cost when idle.

- **梨形糯米团 3D 猫咪、面朝猫咪外设、BongoCat 抬爪/甩尾敲键与 3D 访客 · Pear-Shaped Mochi 3D Cat, Cat-Facing Desk & 3D Guest ([ADR 0008](./docs/adr/0008-native-cat-rig-seeded-with-official-constants.md))**
  由统一确定性 `CatRig` / **CatPose** 弹簧骨骼 1:1 驱动 ~7.3k 顶点程序化梨形糯米团 3D 猫咪（宽润臀腿、短圆猫耳、无黑边绒毛半兰伯特 + 菲涅尔天鹅绒边缘光、解析式 GLES 3.00 ES 渐变瞳孔与蚊香眩晕眼、全 8 种内置品种花色、项圈铜铃与鱼形钟摆名牌 `catNameTags`、跟随鼠标侧倾挪身）。配备默认**面朝猫咪**（`keyboardOrientation: "cat" | "viewer"`）的 3D 65% 深/浅色机械键盘、楔形铝制 Magic Trackpad / 无线鼠标与 `pure` 纯净无外设模式，还原 BongoCat 抬爪-按压-回落（raise-press-lift）敲键弧线及 `tailKeyMode`（`"smart" | "edge" | "custom" | "off"`）天鹅颈弧线**尾巴敲键**；联机串门时通过共享 EGL 上下文在访客 **Overlay Surface** 上同步以 3D 渲染全部 6 种访客陪伴道具（`CompanionProp`: `Pure`、`Cushion`、`Keyboard`、`Book`、`Cafe`、`Scratcher`）。
  Drives both 2D and a ~7.3k-vertex procedural pear-shaped mochi 3D cat 1:1 from **CatPose** across all 8 built-in breeds—featuring lineless half-Lambert + Fresnel velvet rim fur shading, analytical GLES 3.00 ES eyes, collar + bell + fish pendulum name tag, mouse-follow body lean, cat-facing (`"cat"` default / `"viewer"`) 3D 65% keyboard + Magic Trackpad / wireless mouse, BongoCat raise-press-lift paw arcs, `tailKeyMode` swan-neck tail-key typing, and shared-EGL-context 3D visiting guests with all 6 `CompanionProp`s.

- **面板「🎀 装扮 · Wardrobe」页、无损 `Wardrobe Loadout` Sidecar 与零 GTK `.glb` 导入 · Wardrobe Tab & Zero-GTK `.glb` Import ([ADR 0002](./docs/adr/0002-wire-protocol-and-profile-parity.md), [ADR 0010](./docs/adr/0010-dlopen-egl-3d-overlay-quad-and-wardrobe-sidecars.md))**
  **Panel Process**（`--panel`）新增专属「🎀 装扮 · Wardrobe」标签页，将 **Drop-In Profile** 无损兼容扩展至 `~/.config/kuro-cat-pet/wardrobe.json` 与 `wardrobe-accessories/<id>.json` sidecar（`#[serde(flatten)]` 保留全部未知字段，绝不触碰小游戏存档）。开箱内置全部 10 款官方 3D 程序化配饰（`headTop`: `witch-hat`、`beret`、`sprout`、`halo`、`straw-hat`、`chef-hat`、`bucket-hat`；`face`: `pixel-shades`、`round-glasses`；`neck`: `red-bowtie`）与电竞耳机开关（`headset`），支持槽位主/辅配色与 X/Y/缩放锚点微调；支持通过**本地路径输入或直接拖拽 `.glb` 文件至面板窗口**完成零 GTK 刚体 `.glb` 导入（≤ 12 MiB，`glTF` 魔数与结构安全校验、BaseColor 贴图解析与槽位自动归一化挂载）。
  Adds a dedicated「🎀 装扮 · Wardrobe」tab to **Panel Process**, losslessly persisting `~/.config/kuro-cat-pet/wardrobe.json` and `wardrobe-accessories/<id>.json` sidecars. Ships all 10 built-in 3D accessories across `headTop`, `face`, and `neck` plus `headset`, slot color/accent & X/Y/scale transform controls, and zero-GTK local `.glb` import (≤ 12 MiB, validated `glTF` magic & BaseColor textures, auto-normalized to slot anchors) via direct path entry or native window drag-and-drop.

- **原生 Wayland `Overlay Surface`、真分数缩放与 CPU `Analytic Hit-Mask` · Direct Presentation & Zero-Readback Click-Through ([ADR 0007](./docs/adr/0007-direct-presentation-analytic-hitmask-and-egl-3d.md))**
  基于 `zwlr_layer_surface_v1` + `wp_fractional_scale_v1` + `wp_viewporter` 呈现无边框透明 **Overlay Surface**（如 Niri `2.6667x` 物理像素级锐利渲染）；2D 与 3D 共享同一套由 **CatPose** 解析几何在 CPU 上生成的 **Analytic Hit-Mask**（< 10 µs，零像素/GPU 回读）提交至 `wl_surface.set_input_region`，彻底免除 GPU 帧回读卡顿。
  Renders borderless transparent `zwlr_layer_surface_v1` **Overlay Surface**s at native `wp_fractional_scale_v1` physical resolution in both 2D and 3D while computing `wl_surface.set_input_region` click-through solely from **CatPose** geometry via a < 10 µs CPU **Analytic Hit-Mask** with zero GPU readback.

- **多显示器 `Output Affinity`、可选 Niri `Compositor Awareness` 与跨合成器 1:1 拖拽 · Multi-Monitor, 0-FPS Auto-Hide & 1:1 Drag ([ADR 0005](./docs/adr/0005-native-wayland-input-ime-and-drag.md), [ADR 0009](./docs/adr/0009-output-affinity-and-optional-niri-ipc-awareness.md))**
  跨合成器管理 Wayland `wl_output` **Output Affinity**（`displayId` 绑定、热拔出无损临时回退、重连自动归位），在 Niri 下自动通过 `$NIRI_SOCKET` 启用容错 JSON **Compositor Awareness**（全屏窗口 `yieldOnFullscreen`、Niri Overview `hideOnNiriOverview` 与 `niriHideAppIds` 触发 **0 FPS** 临时卸载隐藏并按序释放 GPU/SHM 表面资源，结束后原位恢复），并自动探测合成器 **Grab Coordinate Mode**（`FixedGrabOrigin` / `LiveSurfaceOrigin`）实现跨合成器 1:1 跟手拖拽。
  Combines Wayland `wl_output` **Output Affinity**, optional `$NIRI_SOCKET` **Compositor Awareness** (0-FPS surface unmap during fullscreen, Overview, or `niriHideAppIds` matches with deterministic EGL/SHM resource release), and auto-probed **Grab Coordinate Mode** for 1:1 cursor-locked dragging.

- **100% 官方联机串门互通、完备日常体验与单二进制按需面板 · Official Visit Parity & On-Demand `Panel Process` ([ADR 0002](./docs/adr/0002-wire-protocol-and-profile-parity.md), [ADR 0004](./docs/adr/0004-single-binary-on-demand-iced-panel.md))**
  完整兼容 `wss://*.kurocat.org` 联机串门协议（全部 7 种 `GuestDockMode` 双猫停靠模式、访客即时摸猫互动与内联聊天、本地可开关 **Guest Typing Feedback**）；支持悬停半透明避让（`hoverFadeMode`）、`rodio` 纯内存程序化呼噜声与按键音效、D-Bus StatusNotifierItem 托盘（`ksni`）与 XDG `autostart`；右键桌宠或点击托盘按需拉起 `kurocat-wayland --panel`，关闭即彻底退出、零常驻 UI 内存。
  Interoperates 100% with official KuroCat clients over `wss://*.kurocat.org` across all 7 `GuestDockMode`s, includes `hoverFadeMode`, zero-asset procedural `rodio` audio, `ksni` tray, and XDG `autostart`, and spawns `kurocat-wayland --panel` on demand with zero resident UI memory when closed.

---

## 合成器支持矩阵 · Wayland Compositor Matrix

| 层级 · Tier | 合成器 · Compositors | 协议模式 · Mode | 能力说明 · Capabilities |
| :--- | :--- | :--- | :--- |
| **Tier 1+** (`wlr-layer-shell` + `$NIRI_SOCKET`) | **Niri** (`25.x` / `26.04`+) | **Overlay Surface** + **Compositor Awareness** | Tier 1 全部 2D/3D 能力 + `$NIRI_SOCKET` 事件流驱动的全屏窗口、Overview 概览与自定义 `niriHideAppIds` **0 FPS 自动隐藏与恢复** |
| **Tier 1** (`wlr-layer-shell`) | **Hyprland**, **Sway**, **River**, **LabWC**, **KDE Plasma 6** | **Overlay Surface** (`zwlr_layer_surface_v1`) | 原生 2D (`wl_shm`) / 3D (`wayland-egl` 4× MSAA) 透明图层与全屏避让、CPU **Analytic Hit-Mask** 鼠标穿透、多显示器 **Output Affinity**、自动探测 **Grab Coordinate Mode** 1:1 拖拽、`wp_fractional_scale_v1` 分数缩放、`zwp_text_input_v3` 内联输入法 |
| **Tier 2** (**Graceful Fallback**) | **GNOME Wayland** (Mutter) | **Graceful Fallback** (`xdg_toplevel`) | 当合成器未提供 `zwlr_layer_shell_v1` 时自动回退至无边框透明 `xdg_toplevel` 窗口，使用合成器原生 `xdg_toplevel.move()` 拖拽，并在 **Panel Process** 展示清晰状态提示 |

---

## 安装指南 · Installation

### Arch Linux (AUR)

提供源码编译包与预编译二进制包（均**零 GTK / WebKit 依赖、零硬链 `libEGL`/`libGLESv2` 依赖**，与上游 `kurocat-pet` / `kurocat-pet-bin` 声明互替冲突；若需开启 3D EGL 渲染模式，仅需安装可选运行时驱动 `mesa` 与 `libglvnd`）：
Two AUR packages are maintained (both with zero GTK/WebKit and zero hard-linked `libEGL`/`libGLESv2` dependencies; install optional `mesa` + `libglvnd` for 3D EGL mode, dynamically loaded via `dlopen`):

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

编译期仅需极简原生系统库（无需 GTK / WebKit / Node.js，甚至编译 3D 特性也无需 `mesa` / `libegl-dev` 头文件，因 EGL/Wayland-EGL 完全通过纯 Rust `dlopen` 动态绑定）：
Only minimal native system libraries are required at build time (no GTK, WebKit, Node.js, or even `libegl-dev` headers):

- Rust stable toolchain (`cargo`, `rustc`) & `pkg-config`
- Arch: `wayland libxkbcommon alsa-lib`（运行时 3D 模式可选：`mesa libglvnd`）
- Debian / Ubuntu: `libwayland-dev libxkbcommon-dev libasound2-dev pkg-config`（运行时 3D 模式可选：`libegl1 libgles2 libwayland-egl1`）

```bash
# 默认完整构建（同时包含 tiny-skia 2D 与 dlopen OpenGL ES 3.0 3D + Wardrobe .glb 支持）
# Default full build (includes tiny-skia 2D + dlopen OpenGL ES 3.0 3D & Wardrobe .glb accessories)
cargo build --release --locked --bin kurocat-wayland

# 极简纯 2D 构建（彻底剔除 glow / gltf / image 等全部 3D 依赖 crate）
# Minimal pure-2D build (completely excludes all 3D / EGL / glTF crates)
cargo build --release --locked --no-default-features --bin kurocat-wayland

./target/release/kurocat-wayland --help
```

运行命令行说明 · CLI Usage：

```bash
# 启动常驻桌宠守护进程 · Start resident Wayland pet daemon
kurocat-wayland

# 按需打开设置 / 装扮 / 串门面板（右键点击猫咪或点击系统托盘亦会自动拉起）
# Open the on-demand Settings, Wardrobe & Visit Panel Process directly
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

> 若未授予 `/dev/input/event*` 读取权限，`kurocat-wayland` **仍可正常启动运行**（2D/3D 桌宠渲染、装扮切换、抚摸互动、拖拽、托盘与联机串门均不受影响），并在 `--panel` 设置页顶部显示操作指引。
> If `/dev/input/event*` is unreadable, `kurocat-wayland` continues running non-fatally and surfaces actionable setup guidance inside `--panel`.

---

## 中文输入法支持 · `fcitx5` & Wayland IME

`kurocat-wayland` 在 2D 与 3D（通过按需 **Overlay Quad** 像素级复用）模式下均提供双路径中文聊天输入支持：
1. **桌宠内联聊天 · Inline Overlay Chat (`zwp_text_input_v3`)**：左键点击主机猫或访客猫桌面的小键盘/鱼形名牌即可呼出内联输入框，直接支持 `fcitx5` Wayland 原生 `zwp_text_input_v3` 预编辑（Preedit 下划线）与候选词上屏，按 `Enter` 发送、`Esc` 关闭。
2. **面板快捷聊天回退 · Panel Quick Chat Fallback**：在不支持层表面输入法聚焦的合成器配置下，可随时打开 `--panel` 切换至「🚪 串门 · Visit」页底部的「快捷聊天 · Quick Chat」输入框，稳定使用 `fcitx5` 输入中文并发送气泡。

---

## 工作区架构与架构决策 · 7-Crate Workspace & ADRs

完整领域统一语言见 [`GLOSSARY.md`](./GLOSSARY.md)，领域边界见 [`docs/agents/domain.md`](./docs/agents/domain.md)。
See [`GLOSSARY.md`](./GLOSSARY.md) for ubiquitous domain vocabulary and [`docs/agents/domain.md`](./docs/agents/domain.md) for crate boundaries.

| Crate | 职责 · Responsibility |
| :--- | :--- |
| `crates/kurocat-core` | **Drop-In Profile**（`settings.json`、`.client-uid`）与 **Wardrobe Loadout**（`wardrobe.json` + `wardrobe-accessories/<id>.json` sidecar）无损读写、XDG `autostart`、8 品种配色、10 款内置配饰元数据、确定性 `CatRig` / **CatPose** 弹簧与尾巴敲键求解器及 IPC 类型 |
| `crates/kurocat-visit` | 官方 `wss://*.kurocat.org` 联机串门 WebSocket 异步协议客户端（主机白名单校验、NTP 时钟偏移估算、指数退避重连） |
| `crates/kurocat-render` | 直接呈现型 **PetRenderer** 边界、`tiny-skia` 2D 渲染器、`renderer-3d` 直通 `glow` (GLES 3.0) + `dlopen` `wayland-egl` 3D 渲染器（含 4× MSAA、梨形 3D 猫咪、面朝猫咪外设、6 种 3D 访客道具、10+1 款程序化配饰、刚体 `.glb` 加载器与按需 **Overlay Quad**）及零回读 CPU **Analytic Hit-Mask** |
| `crates/kurocat-wayland` | `smithay-client-toolkit` 原生 Wayland 外壳（**Overlay Surface**、**Graceful Fallback**、SHM/EGL 双后端呈现与生命周期排序、`wp_fractional_scale_v1`、`zwp_text_input_v3`、**Grab Coordinate Mode**、多显示器 **Output Affinity** 与可选 Niri **Compositor Awareness**） |
| `crates/kurocat-input` | Linux `evdev` + `xkbcommon` 只读全局键鼠与快捷键监听（支持设备热插拔与 `ctrl:nocaps` 等系统 XKB 选项） |
| `crates/kurocat-panel` | 按需启动的纯 Rust `iced` **Panel Process**（`--panel`，含「⚙️ 设置 · Settings」「🎀 装扮 · Wardrobe」「🚪 串门 · Visit」三标签页、实时 `2D / 3D` 切换、零 GTK 路径与窗口拖拽 `.glb` 导入、CJK 字体回退与 Unix Socket IPC） |
| `crates/kurocat-app` | `kurocat-wayland` 单二进制入口、D-Bus StatusNotifierItem 托盘（`ksni`）、纯内存程序化呼噜/按键音效（`rodio`）与守护进程编排 |

### 已采纳架构决策记录 · Accepted ADRs ([`docs/adr/`](./docs/adr/))

| ADR | 标题与摘要 · Decision Summary |
| :--- | :--- |
| **[ADR 0001](./docs/adr/0001-pure-rust-wayland-workspace.md)** | 纯 Rust 原生 Wayland 7-Crate 工作区（零 GTK / WebKitGTK / Tauri 依赖）· Pure-Rust 7-crate Wayland workspace |
| **[ADR 0002](./docs/adr/0002-wire-protocol-and-profile-parity.md)** | 官方联机协议 100% 互通与无损 **Drop-In Profile** 兼容 · 100% official Visit wire parity & lossless **Drop-In Profile** |
| **ADR 0003** *(Superseded)* | 原 Phase 1 CPU 像素缓冲 + 离屏 `wgpu` 回读方案，已被 **[ADR 0007](./docs/adr/0007-direct-presentation-analytic-hitmask-and-egl-3d.md)** 替代 · Former Phase 1 offscreen readback seam, superseded by ADR 0007 |
| **[ADR 0004](./docs/adr/0004-single-binary-on-demand-iced-panel.md)** | 单二进制守护进程与按需启动 `iced` **Panel Process** · Single-binary daemon with on-demand `iced` **Panel Process** |
| **[ADR 0005](./docs/adr/0005-native-wayland-input-ime-and-drag.md)** | 原生 `evdev` + `xkbcommon` 输入、`zwp_text_input_v3` 输入法与自动探测 **Grab Coordinate Mode** 1:1 拖拽 · Native input, Wayland IME & auto-probed 1:1 drag |
| **[ADR 0006](./docs/adr/0006-upstream-watch-protocol-monitoring.md)** | 面向协议与配置变更的飞书 **Upstream Watch** 定时监控 · Scheduled Feishu **Upstream Watch** protocol monitor |
| **[ADR 0007](./docs/adr/0007-direct-presentation-analytic-hitmask-and-egl-3d.md)** | 直接表面呈现、CPU **Analytic Hit-Mask** 与 `glow` + `wayland-egl` 轻量级 3D 架构 · Direct surface presentation, CPU **Analytic Hit-Mask** & `glow` + `wayland-egl` 3D |
| **[ADR 0008](./docs/adr/0008-native-cat-rig-seeded-with-official-constants.md)** | 注入官方比例与弹簧常数的原生确定性 `CatRig` / **CatPose** · Deterministic `CatRig` / **CatPose** shared 1:1 across 2D and 3D |
| **[ADR 0009](./docs/adr/0009-output-affinity-and-optional-niri-ipc-awareness.md)** | 双层多显示器 **Output Affinity** 与可选 Niri IPC **Compositor Awareness** · Two-tier **Output Affinity** & optional `$NIRI_SOCKET` **Compositor Awareness** |
| **[ADR 0010](./docs/adr/0010-dlopen-egl-3d-overlay-quad-and-wardrobe-sidecars.md)** | 运行时 `dlopen` 动态加载 EGL、按需 **Overlay Quad** 2D/IME 合成与 `wardrobe.json` Sidecar 无损共享 · Dynamic `dlopen` EGL loading, on-demand **Overlay Quad**, and **Wardrobe Loadout** sidecars |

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

## 致谢与问题反馈 · Attribution & Issue Reporting

- 灵感、联机协议生态与原始桌面伴侣概念归功于官方上游项目 **[`qianyiai/KuroCat`](https://github.com/qianyiai/KuroCat)**。
- **请勿向上游仓库提交本项目的 Bug！** 所有与 `kurocat-wayland`（Wayland 图层、2D/3D 渲染、装扮 `.glb` 导入、分数缩放、`evdev`、`iced` 面板、Arch/AUR 打包等）相关的问题与建议，请统一提交至 **[`CatZera/kurocat-wayland` Issues](https://github.com/CatZera/kurocat-wayland/issues)**。
- Original KuroCat concept and official Visit ecosystem by **[`qianyiai/KuroCat`](https://github.com/qianyiai/KuroCat)**. Please report all Linux/Wayland issues and feature requests exclusively in **[`CatZera/kurocat-wayland` Issues](https://github.com/CatZera/kurocat-wayland/issues)**—never spam upstream with fork-specific reports.

## License

[MIT](./LICENSE)
