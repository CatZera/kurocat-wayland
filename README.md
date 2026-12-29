<div align="center">
  <a href="#features">
    <img src="docs/assets/hero-banner.svg" alt="KuroCat Wayland — Unofficial Pure-Rust Wayland-Native 2D/3D Desktop Typing Cat" width="100%" />
  </a>

  <br /><br />

  <p>
    <a href="https://kurocat.org/"><img src="https://img.shields.io/badge/%E5%AE%98%E6%96%B9%E5%8E%9F%E7%89%88-kurocat.org-d4f044?style=flat-square&amp;labelColor=18181b&amp;logo=googlechrome&amp;logoColor=d4f044" alt="Official KuroCat Website" height="22" /></a>
    <a href="https://github.com/qianyiai/KuroCat"><img src="https://img.shields.io/badge/Upstream-qianyiai%2FKuroCat-d4f044?style=flat-square&amp;labelColor=18181b&amp;logo=github&amp;logoColor=ffffff" alt="Official Upstream Repo" height="22" /></a>
    <a href="https://github.com/CatZera/kurocat-wayland/releases/latest"><img src="https://img.shields.io/github/v/release/CatZera/kurocat-wayland?style=flat-square&amp;color=38bdf8&amp;labelColor=18181b" alt="Latest Release" height="22" /></a>
    <a href="https://github.com/CatZera/kurocat-wayland/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/CatZera/kurocat-wayland/ci.yml?branch=wayland&amp;style=flat-square&amp;label=CI&amp;labelColor=18181b" alt="CI Status" height="22" /></a>
    <a href="#install"><img src="https://img.shields.io/badge/AUR-coming%20in%20v0.3.0-1793d1?style=flat-square&amp;labelColor=18181b&amp;logo=archlinux&amp;logoColor=1793d1" alt="AUR Package Coming in v0.3.0" height="22" /></a>
    <a href="./LICENSE"><img src="https://img.shields.io/github/license/CatZera/kurocat-wayland?style=flat-square&amp;color=22c55e&amp;labelColor=18181b" alt="MIT License" height="22" /></a>
    <img src="https://img.shields.io/badge/Linux-Wayland%20Native-a78bfa?style=flat-square&amp;labelColor=18181b&amp;logo=linux&amp;logoColor=ffffff" alt="Linux Wayland Native" height="22" />
  </p>

  <p>
    <sub>
      <a href="https://kurocat.org/"><strong>🌐&nbsp;官方原版官网</strong></a> &nbsp;·&nbsp;
      <a href="https://github.com/qianyiai/KuroCat"><strong>⭐&nbsp;官方源仓库</strong></a> &nbsp;·&nbsp;
      <a href="#features"><strong>✨&nbsp;核心特性</strong></a> &nbsp;·&nbsp;
      <a href="#compare"><strong>⚖️&nbsp;原版对比</strong></a> &nbsp;·&nbsp;
      <a href="#compositors"><strong>🖥️&nbsp;合成器支持</strong></a> &nbsp;·&nbsp;
      <a href="#install"><strong>📦&nbsp;快速安装</strong></a> &nbsp;·&nbsp;
      <a href="#input"><strong>⌨️&nbsp;键鼠与输入法</strong></a>
    </sub>
  </p>
</div>

> [!IMPORTANT]
> **优先指路官方原版 · Looking for Official KuroCat?**
>
> 本项目是面向 Linux Wayland 的**非官方社区独立重实现**，与官方项目 [`qianyiai/KuroCat`](https://github.com/qianyiai/KuroCat) 及 [`kurocat.org`](https://kurocat.org/) 无隶属或背书关系。
>
> 如果你使用 **Windows / macOS / Android / Linux X11**，或希望体验官方完整生态（帆船/冰钓小游戏、社区皮肤广场、开源技能广场、AI 编程伴侣、账号云同步等），请直接前往官方原版：
> - **官方 GitHub 仓库**：[**github.com/qianyiai/KuroCat**](https://github.com/qianyiai/KuroCat)
> - **唯一官方网站**：[**kurocat.org**](https://kurocat.org/)（请认准 `kurocat.org`，谨防假冒站点）
>
> `kurocat-wayland` is an **unofficial, community-maintained** Linux Wayland reimplementation. For Windows, macOS, Android, Linux X11, or the full official ecosystem, please go straight to **[`qianyiai/KuroCat`](https://github.com/qianyiai/KuroCat)** / **[kurocat.org](https://kurocat.org/)**.

---

<p align="center">
  <img src="docs/assets/feature-cards.svg" alt="0 Bloat · 2D ↔ 3D Live · < 10 µs Hit-Mask · 100% Official Interop" width="100%" />
</p>

**KuroCat Wayland** 用纯 Rust 从零重构了一只真正属于 Linux Wayland 的桌面打字小黑猫——彻底剥离 GTK、WebKitGTK、Tauri 与 XWayland，直接对话 Wayland 协议层，把极客级的轻量体验与官方 [`qianyiai/KuroCat`](https://github.com/qianyiai/KuroCat) 的联机串门生态和本地存档无损衔接在一起。

<a id="features"></a>

## ✨ 核心特性 · Highlights

<table>
  <tr>
    <td width="50%" valign="top">
      <h3>🪟 原生 Wayland 浮层 &amp; 真分数缩放</h3>
      <p>直连 <code>wlr-layer-shell</code>（GNOME 自动回退透明 <code>xdg_toplevel</code>），原生支持 <code>wp_fractional_scale_v1</code> 高分屏锐利显示、&lt;10 µs CPU 几何点击穿透（零 GPU 回读）、跨合成器 1:1 跟手拖拽与多显示器自动归位。</p>
    </td>
    <td width="50%" valign="top">
      <h3>🧊 2D ↔ 3D 免重启热切</h3>
      <p>统一弹簧骨骼同步驱动 <code>tiny-skia</code> 2D 与 OpenGL ES 3.0 3D 梨形糯米团小猫（8 种内置花色、抬爪敲键与尾巴敲键、面朝猫咪机械键盘/触控板）。EGL 运行时按需加载，无 GPU 驱动的极简环境平滑回退 2D 永不崩溃。</p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>🎀 衣橱装扮 &amp; 拖拽导入 <code>.glb</code></h3>
      <p>开箱内置 10 款 3D 配饰与电竞耳机开关，支持槽位配色与锚点微调；把本地 <code>.glb</code> 模型直接拖进设置面板即可自动归一化上身，配置无损写入 <code>~/.config/kuro-cat-pet/wardrobe.json</code>。</p>
    </td>
    <td width="50%" valign="top">
      <h3>🚪 官方联机串门 100% 互通</h3>
      <p>直连官方 <code>wss://*.kurocat.org</code> 串门房间，与官方客户端无缝互访（7 种停靠模式、6 种 3D 陪伴道具、摸猫互动、访客打字提示），遵守官方协议，不绕过任何官方付费或会员机制。</p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>🕶️ Niri 0-FPS 全屏自动避让</h3>
      <p>在 Niri 下自动监听 <code>$NIRI_SOCKET</code>，遇到全屏窗口、Overview 概览或自定义隐藏应用时自动 0 FPS 卸载避让并释放表面资源，退出后原位瞬间恢复。</p>
    </td>
    <td width="50%" valign="top">
      <h3>🪶 按需面板 · 零常驻 UI 内存</h3>
      <p>内置程序化呼噜声与按键音效、系统托盘与开机自启；右键猫咪或点托盘按需拉起独立设置 / 装扮 / 串门面板，关闭即彻底退出，日常后台极度克制。</p>
    </td>
  </tr>
</table>

---

<a id="compare"></a>

## ⚖️ 我该选官方原版，还是 `kurocat-wayland`？

| 维度 | [**官方原版 `qianyiai/KuroCat`**](https://github.com/qianyiai/KuroCat) *(推荐大多数用户)* | **`kurocat-wayland`** *(社区 Wayland 精简版)* |
| :--- | :--- | :--- |
| **支持平台** | **Windows · macOS · Linux · Android 全平台** | 仅限 **Linux Wayland** |
| **功能生态** | **完整生态**：钓鱼/水族箱小游戏、皮肤与技能广场、AI Agent 伴侣、OBS 源、云同步 | 专注 **纯桌面打字伴侣、2D/3D 换装与联机串门** |
| **运行时栈** | Rust + Tauri v2 (WebView) | **纯 Rust 原生 Wayland**（零 GTK / WebKit / Tauri / XWayland） |
| **Wayland 特性** | 通用跨平台窗口 | 原生 `wlr-layer-shell`、真分数缩放、Niri 0-FPS 自动隐藏 |
| **互通与存档** | 官方标准 | **100% 联机互通**，无损共用 `~/.config/kuro-cat-pet/` |

---

<a id="compositors"></a>

## 🖥️ Wayland 合成器支持 · Compositor Matrix

| 合成器 · Compositors | 协议模式 · Mode | 支持能力 · Capabilities |
| :--- | :--- | :--- |
| **Niri** (`25.x` / `26.04`+) | `wlr-layer-shell` + `$NIRI_SOCKET` | 完整 2D/3D 能力 + 全屏窗口 / Overview / 指定应用 **0 FPS 自动隐藏与恢复** |
| **Hyprland · Sway · River · LabWC · KDE Plasma 6** | `wlr-layer-shell` | 完整 2D/3D 透明浮层、点击穿透、分数缩放、多显示器绑定、1:1 拖拽与原生中文输入法 |
| **GNOME Wayland** (Mutter) | 透明 `xdg_toplevel` 回退 | 自动回退无边框透明窗口，支持合成器原生拖拽与完整功能 |

---

<a id="install"></a>

## 📦 快速安装 · Installation

### Arch Linux（当前 `v0.2.0` 本地 `makepkg` · AUR 将随 `v0.3.0` 正式上架）

> [!NOTE]
> **`paru -S kurocat-wayland-bin` / `paru -S kurocat-wayland` 将随 `v0.3.0` 首次推送至 AUR**（届时同步补齐右键快捷弹出菜单、2D/3D 装扮对齐、更多 3D 细节与多合成器适配，并解除与官方 `kurocat-pet-bin` 的包冲突）。
> 当前 `v0.2.0` 可直接用仓库内已校验好的 PKGBUILD 一键本地打包安装，或直接下载 GitHub Release 预编译包运行：

```bash
# 方式 1：使用仓库内 PKGBUILD 本地安装（推荐 Arch Linux，自动处理依赖与桌面图标）
git clone https://github.com/CatZera/kurocat-wayland.git
cd kurocat-wayland/packaging/arch

# 预编译二进制包（推荐 x86_64，免编译极速安装）
makepkg -si -p PKGBUILD-bin

# 或从源码构建（支持 x86_64 / aarch64）
makepkg -si
```

### 通用 Linux (`x86_64` GitHub Release 预编译包)

```bash
curl -LO https://github.com/CatZera/kurocat-wayland/releases/download/v0.2.0/kurocat-wayland-v0.2.0-x86_64-linux.tar.gz
tar -xzf kurocat-wayland-v0.2.0-x86_64-linux.tar.gz
./bin/kurocat-wayland
```

> 3D 渲染模式需要可选运行时驱动 `mesa` 与 `libglvnd`（未安装时自动以 2D 模式运行）。

### 运行命令 · Usage

```bash
# 启动桌面小黑猫
kurocat-wayland

# 打开设置 / 装扮 / 串门面板（右键猫咪或点击托盘图标亦可打开）
kurocat-wayland --panel
```

<details>
<summary><strong>🛠️ 从源码手动编译（Arch / Debian / Ubuntu / 纯 2D 极简构建）</strong></summary>

<br />

仅需 Rust stable 工具链与极简系统库（无需 GTK、WebKit、Node.js 或 EGL 开发头文件）：

- **Arch Linux**：`wayland libxkbcommon alsa-lib`（3D 运行时可选：`mesa libglvnd`）
- **Debian / Ubuntu**：`libwayland-dev libxkbcommon-dev libasound2-dev pkg-config`（3D 运行时可选：`libegl1 libgles2 libwayland-egl1`）

```bash
# 默认完整构建（含 2D + 3D + Wardrobe .glb 导入）
cargo build --release --locked --bin kurocat-wayland

# 纯 2D 极简构建（彻底剔除 3D 与 glTF 依赖）
cargo build --release --locked --no-default-features --bin kurocat-wayland
```

仓库内亦附带 Arch 打包脚本：[`packaging/arch/PKGBUILD`](./packaging/arch/PKGBUILD) 与 [`packaging/arch/PKGBUILD-bin`](./packaging/arch/PKGBUILD-bin)。

</details>

---

<a id="input"></a>

## ⌨️ 全局键鼠权限 &amp; 中文输入法 · Input &amp; IME

Wayland 出于安全隔离不允许普通窗口读取其他应用的按键，本程序以**严格只读、非独占**方式读取 `/dev/input/event*` 驱动打字动画（绝不记录或上传按键内容）：

```bash
# 推荐（持久生效，执行后重新登录）
sudo usermod -aG input "$USER"

# 或临时生效（无需注销）
sudo setfacl -m "u:${USER}:r" /dev/input/event*
```

> 即使未授予 `input` 权限，小猫仍可正常启动（2D/3D 渲染、换装、抚摸、拖拽与联机串门均不受影响）。

<details>
<summary><strong>💬 <code>fcitx5</code> 中文输入法聊天气泡说明</strong></summary>

<br />

- **桌宠内联聊天**：左键点击猫咪桌面的小键盘或名牌即可呼出内联输入框，支持 `fcitx5` Wayland 原生输入（`Enter` 发送、`Esc` 关闭）。
- **面板快捷聊天**：如当前合成器不支持浮层输入法聚焦，可在 `kurocat-wayland --panel` 的「🚪 串门 · Visit」页底部直接使用快捷聊天框。

</details>

---

## 🤝 致谢、开发与反馈 · Attribution &amp; Contributing

- **致谢原版**：原始创意、桌宠概念与联机生态归功于官方项目 **[`qianyiai/KuroCat`](https://github.com/qianyiai/KuroCat)**（唯一官网 **[kurocat.org](https://kurocat.org/)**）。
- **问题分流**：**请勿向官方仓库反馈本项目的问题！** 所有与 `kurocat-wayland` 相关的 Bug、功能建议或打包问题，请统一提交至 **[`CatZera/kurocat-wayland` Issues](https://github.com/CatZera/kurocat-wayland/issues)**。
- **参与开发**：纯 Rust 7-Crate 工作区，领域词汇与架构决策见 [`GLOSSARY.md`](./GLOSSARY.md) 与 [`docs/adr/`](./docs/adr/)。

<div align="center">
  <br />
  <sub>Released under the <a href="./LICENSE"><strong>MIT License</strong></a> · Retaining original <code>KuroCat Contributors</code> copyright notice</sub>
</div>
