# KuroCat Wayland (`kurocat-wayland`)

**纯 Rust 原生 Wayland 桌面打字伴侣猫 · Pure-Rust Wayland-Native Desktop Typing Companion**

`kurocat-wayland` 是针对 Linux Wayland 桌面从零构建的纯 Rust 重实现版本：**零 GTK、零 WebKitGTK、零 Tauri、零 XWayland** 运行时依赖，同时与官方 [`qianyiai/KuroCat`](https://github.com/qianyiai/KuroCat) 保持 **100% 联机串门协议互通**（`wss://*.kurocat.org`）与无损 **Drop-In Profile** 本地配置共享（`~/.config/kuro-cat-pet/`）。

`kurocat-wayland` is a pure-Rust, Wayland-native Linux reimplementation of [`qianyiai/KuroCat`](https://github.com/qianyiai/KuroCat) built directly on `smithay-client-toolkit`—with **zero GTK, WebKitGTK, Tauri, or XWayland** runtime dependencies—while maintaining **100% wire-protocol interoperability** with official KuroCat online visits (`wss://*.kurocat.org`) and lossless **Drop-In Profile** compatibility (`~/.config/kuro-cat-pet/`).

---

## 核心特性 · Highlights

- **原生 Wayland `Overlay Surface` 与真分数缩放 · True Fractional-DPI Wayland Native**
  基于 `zwlr_layer_surface_v1` + `wp_fractional_scale_v1` + `wp_viewporter` 呈现无边框透明 **Overlay Surface**（如 Niri `2.6667x` 物理像素级锐利渲染），通过 `tiny-skia` 渲染 Alpha 通道实时生成像素级精确的 `wl_surface.set_input_region` 鼠标穿透遮罩，不抢焦点、无黑底白框。
  Renders borderless transparent `zwlr_layer_surface_v1` **Overlay Surface**s at true `wp_fractional_scale_v1` physical resolution with pixel-exact `wl_surface.set_input_region` transparent click-through and zero focus stealing.
- **跨合成器 1:1 跟手拖拽 · Auto-Probed 1:1 Dragging (`Grab Coordinate Mode`)**
  自动探测合成器在拖拽期间的指针坐标模式（Smithay/Niri 的 `FixedGrabOrigin` 与 wlroots 的 `LiveSurfaceOrigin`），彻底消除跨合成器拖拽跳变与抖动。
  Automatically classifies compositor `wl_pointer.motion` semantics (`FixedGrabOrigin` on Niri/Smithay vs `LiveSurfaceOrigin` on wlroots) for 1:1 cursor-locked dragging.
- **100% 官方联机串门互通 · Official KuroCat Multiplayer Parity**
  完整兼容 `wss://*.kurocat.org` JSON 联机协议，支持与 Windows / macOS / Linux / Android 官方客户端双向敲门串门、双猫停靠图层（`beside` / `free` / `stack` / `stack-host-top`）、聊天气泡、摸猫互动，以及本地可开关的 **Guest Typing Feedback**（基于官方 `v_key` 脉冲驱动的自动渐隐角标与 `pure` 模式轻拍动画，零协议改动）。
  Interoperates seamlessly with official Windows, macOS, Linux, and Android KuroCat clients over `wss://*.kurocat.org`, including dual-cat docking layers and local-only toggleable **Guest Typing Feedback**.
- **无损配置共享 · Lossless `Drop-In Profile`**
  原地读写 `~/.config/kuro-cat-pet/settings.json` 与 `.client-uid`，利用 `#[serde(flatten)]` 无损保留所有未知及 Phase 2 字段，绝不修改或删除 `wardrobe.json`、`fishing.json`、`aquarium.json` 等文件。
  Shares `~/.config/kuro-cat-pet/settings.json` and `.client-uid` in place via `#[serde(flatten)]`, preserving every unknown/Phase 2 setting losslessly.
- **单二进制按需面板与纯 Rust 托盘/音效 · Single Binary & Zero Resident UI Bloat**
  常驻守护进程仅运行轻量级 `sctk` + `evdev` + `tokio` WebSocket + 纯 Rust D-Bus StatusNotifierItem 托盘（`ksni`，无 `libayatana-appindicator`）与内存程序化合成音效（`rodio`，无二进制音频资源）；打开设置/串门时按需拉起 `--panel` 子进程（`iced` **Panel Process**），关闭窗口即彻底退出子进程、释放全部 UI 内存。
  Ships as a single `kurocat-wayland` binary: the resident daemon spawns `kurocat-wayland --panel` on demand over `$XDG_RUNTIME_DIR/kurocat-wayland.sock` and reaps it cleanly on close so zero UI memory stays resident.

---

## 合成器支持矩阵 · Wayland Compositor Matrix

| 层级 · Tier | 合成器 · Compositors | 协议模式 · Mode | 能力说明 · Capabilities |
| :--- | :--- | :--- | :--- |
| **Tier 1** (`wlr-layer-shell`) | **Niri**, **Hyprland**, **Sway**, **River**, **LabWC**, **KDE Plasma 6** | **Overlay Surface** (`zwlr_layer_surface_v1`) | 原生 Overlay/Top/Bottom 图层置顶与全屏避让、像素级 `wl_surface.set_input_region` 穿透、自动探测 **Grab Coordinate Mode** 1:1 拖拽、`wp_fractional_scale_v1` 分数缩放、`zwp_text_input_v3` 内联输入法 |
| **Tier 2** (**Graceful Fallback**) | **GNOME Wayland** (Mutter) | **Graceful Fallback** (`xdg_toplevel`) | 当合成器未提供 `zwlr_layer_shell_v1` 时自动回退至无边框透明 `xdg_toplevel` 窗口，使用合成器原生 `xdg_toplevel.move()` 拖拽，并在设置面板展示清晰状态提示 |

---

## 工作区架构 · 7-Crate Workspace Architecture

完整领域词汇见 [`GLOSSARY.md`](./GLOSSARY.md)，架构决策记录见 [`docs/adr/`](./docs/adr/)（ADR 0001–0006）。
See [`GLOSSARY.md`](./GLOSSARY.md) for ubiquitous domain vocabulary and [`docs/adr/`](./docs/adr/) for accepted Architecture Decision Records.

| Crate | 职责 · Responsibility |
| :--- | :--- |
| `crates/kurocat-core` | **Drop-In Profile** 无损读写（`#[serde(flatten)]`）、品种配色表、确定性 `PetState` / `GuestPetState` 动画状态机与 IPC 类型 |
| `crates/kurocat-visit` | 官方 `wss://*.kurocat.org` 联机串门 WebSocket 异步协议客户端（主机白名单校验、NTP 时钟偏移估算、指数退避重连） |
| `crates/kurocat-render` | **PetRenderer** 抽象特征、`tiny-skia` 2D 程序化猫咪/键盘/鼠标/气泡/角标渲染与 Alpha 像素命中遮罩分解 |
| `crates/kurocat-wayland` | `smithay-client-toolkit` 原生 Wayland 外壳（**Overlay Surface**、**Graceful Fallback**、`wp_fractional_scale_v1`、`zwp_text_input_v3`、**Grab Coordinate Mode**） |
| `crates/kurocat-input` | Linux `evdev` + `xkbcommon` 只读全局键鼠与快捷键监听（支持热插拔与 `ctrl:nocaps` 等系统 XKB 选项） |
| `crates/kurocat-panel` | 按需启动的纯 Rust `iced` **Panel Process**（`--panel`，支持自由缩放、固定置顶、CJK 字体回退与 Unix Socket IPC） |
| `crates/kurocat-app` | `kurocat-wayland` 单二进制入口、D-Bus StatusNotifierItem 托盘（`ksni`）、轻量级程序化音效（`rodio`）与信号/子进程编排 |

---

## 从源码构建 · Build from Source

### 依赖项 · Prerequisites

仅需极简原生系统库（无 GTK / WebKit / Node.js 依赖）：
Only minimal native system libraries are required (no GTK, WebKit, or Node.js):

- Rust stable toolchain (`cargo`, `rustc`) & `pkg-config`
- `wayland`, `libxkbcommon`, `alsa-lib` (PipeWire environments work out of the box via `pipewire-alsa`)

```bash
cargo build --release --bin kurocat-wayland
./target/release/kurocat-wayland --help
```

运行命令行说明 · CLI Usage：

```bash
# 启动常驻桌宠守护进程 · Start resident Wayland pet daemon
./target/release/kurocat-wayland

# 按需打开设置与串门面板（右键点击猫咪或点击系统托盘亦会自动拉起）
# Open the on-demand Settings & Visit Panel Process directly
./target/release/kurocat-wayland --panel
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

> 若未授予 `/dev/input/event*` 读取权限，`kurocat-wayland` **仍可正常启动运行**（桌宠渲染、拖拽、托盘与联机串门均不受影响），并在 `--panel` 设置页顶部显示操作指引。
> If `/dev/input/event*` is unreadable, `kurocat-wayland` continues running non-fatally and surfaces actionable setup guidance inside `--panel`.

---

## 中文输入法支持 · `fcitx5` & Wayland IME

`kurocat-wayland` 提供双路径中文聊天输入支持：
1. **桌宠内联聊天 · Inline Overlay Chat (`zwp_text_input_v3`)**：左键点击猫咪桌面的小键盘或名牌即可呼出内联输入框，直接支持 `fcitx5` Wayland 原生 `zwp_text_input_v3` 预编辑（Preedit 下划线）与候选词上屏，按 `Enter` 发送、`Esc` 关闭。
2. **面板快捷聊天回退 · Panel Quick Chat Fallback**：在不支持层表面输入法聚焦的合成器配置下，可随时打开 `--panel` 切换至「🚪 串门 · Visit」页底部的「快捷聊天 · Quick Chat」输入框，稳定使用 `fcitx5` 输入中文并发送气泡。

---

## Arch Linux 打包 · Arch Linux Packaging (`PKGBUILD`)

仓库内置零 GTK 依赖的 Arch Linux 打包脚本 [`packaging/arch/PKGBUILD`](./packaging/arch/PKGBUILD)（`provides=('kurocat-pet')`，`conflicts=('kurocat-pet-bin' 'kurocat-pet')`）：

```bash
cd packaging/arch
makepkg -si
```

安装内容包括 `/usr/bin/kurocat-wayland`、`/usr/share/applications/com.kurocat.pet.desktop` 以及 MIT `LICENSE`。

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

## 后续路线图 · Phase 2 Roadmap

- **2D 猫猫「蠢萌」画风与微表情/动作精修 · 2D Goofy-Cute Art & Micro-Expression Polish**：对照原版 `KuroCat` 精调圆润头身比例、呆萌大眼高光与眼神追踪、弹性耳朵抖动、拎起垂坠摆动、戳鼻/捏尾搞怪表情以及打字连敲时的软弹节奏，还原更有灵魂的蠢萌观感。
- **`wgpu` 3D `PetRenderer` 后端与社区装饰 · `wgpu` 3D Renderer & Accessories**：在现有 `PetRenderer` 抽象后新增 `wgpu` 3D 渲染实现与社区 GLB 配饰支持。
- **`niri_ipc` 原生感知与多显示器管理 · Native `niri_ipc` & Multi-Monitor Picker**：通过 `$NIRI_SOCKET` 实现前台应用、全屏/游戏自动避让以及多显示器输出选择。
- **正式发版与社区分发 · Release & Distribution**：打 `v0.1.0` tag、填实 `PKGBUILD` 的 `sha256sums` 并发布 GitHub Release / AUR 包。

---

## 致谢与问题反馈 · Attribution & Issue Reporting

- 灵感、联机协议生态与原始桌面伴侣概念归功于官方上游项目 **[`qianyiai/KuroCat`](https://github.com/qianyiai/KuroCat)**。
- **请勿向上游仓库提交本项目的 Bug！** 所有与 `kurocat-wayland`（Wayland 图层、分数缩放、`evdev`、`iced` 面板、Arch 打包等）相关的问题与建议，请统一提交至 **[`CatZera/kurocat-wayland` Issues](https://github.com/CatZera/kurocat-wayland/issues)**。
- Original KuroCat concept and official Visit ecosystem by **[`qianyiai/KuroCat`](https://github.com/qianyiai/KuroCat)**. Please report all Linux/Wayland issues and feature requests exclusively in **[`CatZera/kurocat-wayland` Issues](https://github.com/CatZera/kurocat-wayland/issues)**—never spam upstream with fork-specific reports.

## License

[MIT](./LICENSE)
