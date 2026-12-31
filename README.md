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
    <a href="#install"><img src="https://img.shields.io/badge/AUR-pending_(signup_closed)-f59e0b?style=flat-square&amp;labelColor=18181b&amp;logo=archlinux&amp;logoColor=f59e0b" alt="AUR Status: Pending (AUR registration closed)" height="22" /></a>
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
      <h3>🪟 原生 Wayland 浮层 &amp; 右键快捷菜单</h3>
      <p>直连 <code>wlr-layer-shell</code>（GNOME 自动无边框回退 <code>xdg_toplevel</code>），原生支持 <code>wp_fractional_scale_v1</code> 分数缩放、&lt;10 µs CPU 几何点击穿透、跨合成器 1:1 拖拽与多显示器归位；右键主猫或访客猫即刻在光标处弹出守护进程内建 <code>xdg_popup</code> 快捷菜单（秒切花色/表情/停靠/道具，或一键直达面板指定标签页）。</p>
    </td>
    <td width="50%" valign="top">
      <h3>🧊 2D ↔ 3D 免重启热切 &amp; 3D 细节雕琢</h3>
      <p>统一弹簧骨骼驱动 <code>tiny-skia</code> 2D 与按需 <code>dlopen</code> 的 OpenGL ES 3.0 3D 小猫（无 GPU 驱动自动平滑回退 2D）：8 种花色、抬爪/尾巴敲键、UV 雕刻金属闪光 3D 鱼形名牌（静置 0% 纹理上传）、可开关 <code>PlushShells</code> 绒毛层、肉垫/眉毛/<code>blep</code> 吐舌/眼线/异瞳与戴帽自动压耳贴合。</p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>🎀 2D/3D 全对齐衣橱 · 贴纸 &amp; <code>.glb</code></h3>
      <p>内置 12 款 2D/3D 同步配饰（含小鱼发夹 <code>fish-clip</code>、爱心腮红 <code>heart-blush</code>）与电竞耳机开关；支持拖拽导入纯本地 2D 贴纸（<code>.png</code>/<code>.webp</code>/<code>.jpg</code>，2D 与 3D 均可穿戴）、<code>procedural_3d</code> 动态侧车以及带 PBR 材质/sRGB 贴图/Mipmap/透明排序的 <code>.glb</code> 模型，无损读写 <code>~/.config/kuro-cat-pet/wardrobe.json</code>。</p>
    </td>
    <td width="50%" valign="top">
      <h3>🚪 官方联机串门 100% 互通</h3>
      <p>直连官方 <code>wss://*.kurocat.org</code> 串门房间，与官方客户端双向同步内置衣橱配饰与鱼形名牌（文字 + 7 种金属/珐琅材质），支持 7 种停靠模式、6 种陪伴道具、摸猫互动与访客打字提示，严守官方协议，绝不绕过任何官方付费或会员机制。</p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>🕶️ 多合成器 0-FPS 全屏与应用避让</h3>
      <p>在 Niri 下监听 <code>$NIRI_SOCKET</code>（全屏、Overview 与自定义隐藏应用），在 Hyprland、Sway、River、LabWC 下通过标准 <code>zwlr_foreign_toplevel_management_v1</code> 检测当前屏幕全屏与聚焦隐藏应用，自动 0 FPS 卸载浮层并在退出后原位恢复。</p>
    </td>
    <td width="50%" valign="top">
      <h3>🪶 按需面板 &amp; 官方客户端无损并存</h3>
      <p>内置程序化呼噜声/按键音效、系统托盘与开机自启；<code>--panel</code> 设置/衣橱/串门窗口按需拉起、关闭即退，常驻 UI 内存为零。采用独立 <code>org.kurocat.wayland.desktop</code> 且零包冲突，可与官方 <code>kurocat-pet-bin</code> 同机并存、无损共享存档。</p>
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
| **Wayland 特性** | 通用跨平台窗口 | 原生 `wlr-layer-shell`、真分数缩放、右键 `xdg_popup` 快捷菜单、多合成器 0-FPS 避让 |
| **互通与存档** | 官方标准 | **100% 联机互通**（含内置配饰与名牌同步），可与官方包并存并无损共用 `~/.config/kuro-cat-pet/` |

---

<a id="compositors"></a>

## 🖥️ Wayland 合成器支持 · Compositor Matrix

| 合成器 · Compositors | 协议模式 · Mode | 支持能力 · Capabilities |
| :--- | :--- | :--- |
| **Niri** (`25.x` / `26.04`+) | `wlr-layer-shell` + `$NIRI_SOCKET` | 完整 2D/3D 浮层、右键 `xdg_popup` 快捷菜单 + 全屏窗口 / Overview / 指定应用 **0 FPS 自动隐藏与恢复** |
| **Hyprland · Sway · River · LabWC** | `wlr-layer-shell` + `wlr-foreign-toplevel` | 完整 2D/3D 浮层、右键 `xdg_popup` 快捷菜单、点击穿透、分数缩放、1:1 拖拽 + 当前屏幕全屏 / 聚焦指定应用 **0 FPS 自动隐藏与恢复** |
| **KDE Plasma 6** (KWin) | `wlr-layer-shell` | 完整 2D/3D 透明浮层、右键 `xdg_popup` 快捷菜单、点击穿透、分数缩放、多显示器绑定、`Layer::Top` 全屏让位与原生中文输入法 |
| **GNOME Wayland** (Mutter) | 透明 `xdg_toplevel` 回退 (**Graceful Fallback**) | 自动回退无边框透明窗口，支持右键 `xdg_popup` 快捷菜单、合成器原生拖拽与完整 2D/3D 换装串门功能 |

---

<a id="install"></a>

## 📦 快速安装 · Installation

### 一键安装脚本（推荐 · `x86_64` Linux 通用）

自动拉取最新 GitHub Release、校验 `SHA256SUMS`，并安装可执行文件、图标与 `.desktop` 启动项到 `~/.local`（无需 `root` 权限）：

```bash
curl -fsSL https://raw.githubusercontent.com/CatZera/kurocat-wayland/wayland/install.sh | bash
```

> 常用选项（加在 `bash -s --` 之后）：
> - 安装到系统目录 `/usr/local`：`curl -fsSL https://raw.githubusercontent.com/CatZera/kurocat-wayland/wayland/install.sh | bash -s -- --system`
> - 指定版本（如 `v0.3.0`）：`curl -fsSL https://raw.githubusercontent.com/CatZera/kurocat-wayland/wayland/install.sh | bash -s -- --version v0.3.0`
> - 卸载：`curl -fsSL https://raw.githubusercontent.com/CatZera/kurocat-wayland/wayland/install.sh | bash -s -- --uninstall`
>
> 如需先审阅脚本再执行，可先 `curl -fsSL https://raw.githubusercontent.com/CatZera/kurocat-wayland/wayland/install.sh -o install.sh && less install.sh && bash install.sh`。
>
> 3D 渲染模式需要可选运行时驱动 `mesa` 与 `libglvnd`（未安装时自动以 2D 模式运行）。

### Arch Linux

> [!NOTE]
> **AUR 暂未上架说明**：Arch 官方自 2026 年 6 月起暂停了 AUR 新账号注册（无人工代注册通道，恢复时间待官方通知），因此 `paru -S kurocat-wayland-bin` **暂时不可用**。待 AUR 恢复注册后将第一时间上架 `kurocat-wayland-bin` 与 `kurocat-wayland`；目前推荐直接用上面的**一键安装脚本**，或使用仓库内置的 PKGBUILD 通过 `makepkg` 安装（同样接受 `pacman` 管理与卸载）：

```bash
# 预编译二进制包（x86_64，免编译）
tmp=$(mktemp -d)
curl -fsSL https://raw.githubusercontent.com/CatZera/kurocat-wayland/wayland/packaging/arch/PKGBUILD-bin -o "$tmp/PKGBUILD"
(cd "$tmp" && makepkg -si) && rm -rf "$tmp"

# 或从源码编译构建（x86_64 / aarch64）
tmp=$(mktemp -d)
curl -fsSL https://raw.githubusercontent.com/CatZera/kurocat-wayland/wayland/packaging/arch/PKGBUILD -o "$tmp/PKGBUILD"
(cd "$tmp" && makepkg -si) && rm -rf "$tmp"
```

> `fish` 用户请将上面的 `tmp=$(mktemp -d)` 替换为 `set tmp (mktemp -d)`，并将 `"$tmp"` 写作 `$tmp`。
>
> `kurocat-wayland` / `kurocat-wayland-bin` 使用独立的 `org.kurocat.wayland.desktop` 与二进制名，与官方 AUR 包 `kurocat-pet-bin` **零文件冲突、可同机并存**并无损共用 `~/.config/kuro-cat-pet/`（请勿同时运行两个客户端读写同一默认存档；如需双开测试可使用 `KUROCAT_DEV_PROFILE=<name> kurocat-wayland`）。

### 手动下载预编译包 (`x86_64` GitHub Release)

```bash
curl -LO https://github.com/CatZera/kurocat-wayland/releases/download/v0.3.0/kurocat-wayland-v0.3.0-x86_64-linux.tar.gz
curl -LO https://github.com/CatZera/kurocat-wayland/releases/download/v0.3.0/SHA256SUMS
sha256sum -c SHA256SUMS
tar -xzf kurocat-wayland-v0.3.0-x86_64-linux.tar.gz
./bin/kurocat-wayland
```

### 运行命令 · Usage

```bash
# 启动桌面小黑猫（右键主猫或访客猫可呼出原生 xdg_popup 快捷菜单）
kurocat-wayland

# 按需打开独立设置 / 装扮 / 串门面板（亦可直接定位标签页：--tab settings|wardrobe|visit）
kurocat-wayland --panel
```

<details>
<summary><strong>🛠️ 本地 <code>makepkg</code> 打包与源码手动编译（Arch / Debian / Ubuntu / 纯 2D 极简构建）</strong></summary>

<br />

#### 使用仓库内 PKGBUILD 本地构建 Arch 安装包

仓库内附带同步维护的 [`packaging/arch/PKGBUILD`](./packaging/arch/PKGBUILD) 与 [`packaging/arch/PKGBUILD-bin`](./packaging/arch/PKGBUILD-bin)：

```bash
git clone https://github.com/CatZera/kurocat-wayland.git
cd kurocat-wayland/packaging/arch

# 预编译二进制包（x86_64）
makepkg -si -p PKGBUILD-bin

# 或从源码编译打包（x86_64 / aarch64）
makepkg -si
```

#### 从 Cargo 源码直接编译

仅需 Rust stable 工具链与极简系统库（无需 GTK、WebKit、Node.js 或 EGL 开发头文件）：

- **Arch Linux**：`wayland libxkbcommon alsa-lib`（3D 运行时可选：`mesa libglvnd`）
- **Debian / Ubuntu**：`libwayland-dev libxkbcommon-dev libasound2-dev pkg-config`（3D 运行时可选：`libegl1 libgles2 libwayland-egl1`）

```bash
# 默认完整构建（含 2D + dlopen 3D + Wardrobe 贴纸/.glb 导入）
cargo build --release --locked --bin kurocat-wayland

# 纯 2D 极简构建（彻底剔除 3D 与 glTF 依赖）
cargo build --release --locked --no-default-features --bin kurocat-wayland
```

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

> 即使未授予 `input` 权限，小猫仍可正常启动（2D/3D 渲染、右键菜单、换装、抚摸、拖拽与联机串门均不受影响）。

<details>
<summary><strong>💬 <code>fcitx5</code> 中文输入法聊天气泡说明</strong></summary>

<br />

- **桌宠内联聊天**：左键点击猫咪桌面的小键盘或名牌即可呼出内联输入框，支持 `fcitx5` Wayland 原生输入（`Enter` 发送、`Esc` 关闭）。
- **面板快捷聊天**：如当前合成器不支持浮层输入法聚焦，可在 `kurocat-wayland --panel --tab visit` 底部直接使用快捷聊天框。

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
