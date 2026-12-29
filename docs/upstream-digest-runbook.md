# KuroCat 上游日报（Daily KuroCat Upstream Watch）运行手册

本手册供 Antigravity Cloud Automation 定时任务（每日 `09:00 Asia/Shanghai`）以及本地人工补抓使用。任务读取官方仓库 `qianyiai/KuroCat` 过去 24 小时的 GitHub Releases 更新日志与 `main` 分支真实代码改动，对照 `CatZera/kurocat-wayland` 的纯 Rust Wayland 架构判断实际影响，并用通俗中文向专用飞书机器人发送日报卡片；无更新时保持静默。

GitHub Actions 工作流 `.github/workflows/upstream-watch.yml`（调用 `scripts/check-upstream.sh`）已移除定时触发，仅保留手动 `workflow_dispatch` 作为应急兜底。

---

## Step 1 — 抓取过去 24 小时上游动态

在仓库根目录执行无外部依赖的纯标准库脚本 `scripts/fetch-upstream-digest.py`：

- **日常定时运行**（默认锚定 `09:00 Asia/Shanghai` 的 `[昨日 09:00, 今日 09:00)` 左闭右开窗口，相邻两天不重不漏；提前 15 分钟内触发也会自动对齐当天 `09:00`）：

  ```bash
  python3 scripts/fetch-upstream-digest.py fetch --out /tmp/upstream-digest.json
  ```

- **人工测试或跨天补抓**（按当前时刻向前滚动回看，例如回看 48 小时）：

  ```bash
  python3 scripts/fetch-upstream-digest.py fetch --since-hours 48 --out /tmp/upstream-digest.json
  ```

脚本在系统临时目录中初始化裸 Git 仓库拉取上游历史，不会在当前工作区添加任何 Git remote、分支或未跟踪文件。

---

## Step 2 — 静默判定

读取 `/tmp/upstream-digest.json` 顶层的 `has_updates` 字段：

- 若 `has_updates` 为 `false`（窗口内既没有新发布的 GitHub Release，也没有新的 `main` 提交），且本次运行不是人工显式要求发送测试卡片：
  - 直接输出一行简短日志（例如：`过去 24 小时 qianyiai/KuroCat 无新版本与新提交，本次静默结束。`）；
  - **立即结束任务，不要调用 `send-card`，不要发送“今日无更新”飞书卡片。**

---

## Step 3 — 深度阅读并对照 `kurocat-wayland` 现状

当 `has_updates` 为 `true` 时，完整阅读 `/tmp/upstream-digest.json` 中的 `releases`、`commits`、`risk_summary`、`diffs` 与 `warnings`，并对照本仓库现有设计文档与源码核实影响：

1. **术语与架构约束**：先核对 [GLOSSARY.md](../GLOSSARY.md) 与 [docs/adr/](./adr/)（特别是 ADR 0002 协议与存档兼容、ADR 0006 上游风险分级、ADR 0010 3D 渲染与衣柜挂件）。
2. **按模块对照纯 Rust 工作区（`crates/`）**：
   - `crates/kurocat-visit`：对比上游 `src/visit/*` 或 `src-tauri/src/visit*`，检查 `wss://*.kurocat.org` 的 WebSocket 消息类型、JSON 字段名、房间握手或动作同步是否有增删改。
   - `crates/kurocat-core`：对比上游 `src-tauri/src/config.rs`、`cats.rs`、`updater.rs` 及衣柜相关代码，检查 `~/.config/kuro-cat-pet/settings.json`、`.client-uid`、`wardrobe.json` 是否新增了我们需要识别或保留的字段（本仓库通过 `#[serde(flatten)]` 保留未知字段，但需要确认共享字段语义是否变化），以及品种配色（`breeds.rs`）和姿态状态机（`CatPose`）是否有改动。
   - `crates/kurocat-render`：对比上游 2D/3D 猫咪绘制、气泡排版、字号缩放或 `.glb` 挂件锚点逻辑，判断是否需要同步到 `tiny-skia` 2D、OpenGL ES 3.0 3D 或 **Overlay Quad**。
   - `crates/kurocat-wayland` / `crates/kurocat-input` / `crates/kurocat-panel` / `crates/kurocat-app`：对比上游 Linux 全局输入（`input_hook.rs`、修饰键映射）、隐私过滤、托盘菜单、音效与设置项交互；若上游改动仅针对 Windows（如 WGC 捕获、Win32 窗口句柄）、macOS、Android 或 Tauri WebView 兼容补丁，可直接判定为对纯 Rust Wayland 实现无影响。

### 事实核对铁律

- **严禁脑补源码细节**：只允许陈述 Release 更新日志与 `diffs` 中真实存在的内容，不得猜测未出现在补丁里的字段名、函数逻辑或性能数据。
- **如实指出闭源或延迟同步差异**：官方上游有时先发布二进制安装包与 Release 更新日志，稍后才向公开 `main` 分支同步源码（或部分特性暂未开源）。如果 Release 更新日志提到了某项新功能或修复，但 `commits` 与 `diffs` 中没有对应源码改动，必须明确写清：
  > 更新日志提到了 X，但公开 `main` 分支暂未同步对应源码，建议先观察后续提交或抓包核对。

---

## Step 4 — 说人话撰写飞书卡片并发送

将整理好的日报写入 `/tmp/feishu-card.json`，再调用 `send-card` 子命令推送。

### 写作准则（对齐 `humanizer-zh`）

- **去套话与 AI 腔**：禁止使用“深入探讨”“赋能”“至关重要”“值得注意的是”“标志着”“总而言之”“不是……而是……”等空泛铺垫或拔高收尾，开门见山写事实和结论。
- **讲清实际行为而非堆砌文件名**：不要只罗列一串 `.ts` / `.rs` 路径；先用日常语言说明“用户在桌面上会看到什么变化”“联机串门或本地配置文件会不会受影响”，确有必要提模块名时用括号简短附注。
- **专业术语必配白话解释**：正文中无法绕开的技术词（例如 WebSocket 帧字段、Drop-In Profile、`serde(flatten)`、`zwlr_layer_surface_v1`、GLB 挂件、WGC 窗口捕获等），统一放进卡片的 `glossary` 列表，每条用一句大白话解释清楚。

### 飞书卡片输入 JSON 结构（`/tmp/feishu-card.json`）

```json
{
  "title": "KuroCat 上游日报 · 2026-12-29",
  "template": "blue",
  "tldr": "上游发布了 v5.2.9，公开 main 分支仅修改了 README 鸣谢与合作横幅；联机协议和本地配置均无变化，kurocat-wayland 无需紧急改动。",
  "sections": [
    {
      "heading": "📦 新版本更新日志",
      "body": "- **v5.2.9**：按人话归纳更新日志要点；若某条特性尚未同步到 main 分支源码，在此直接注明。"
    },
    {
      "heading": "🔧 源码具体改动",
      "body": "- 用大白话总结本次 main 分支真实代码改动了哪些用户可见行为、协议字段或平台逻辑。"
    },
    {
      "heading": "🧭 对 kurocat-wayland 的影响与跟进建议",
      "body": "**🔴 必须跟进**\n- 涉及 Visit 联机协议或本地存档兼容性的具体改动点与对应 crate。\n\n**🟡 值得参考**\n- 值得移植或借鉴的渲染、交互、音效细节。\n\n**🟢 可直接忽略**\n- 仅限 Windows / macOS / Android、Tauri WebView 或文档宣传类的改动说明。"
    }
  ],
  "glossary": [
    {
      "term": "Drop-In Profile",
      "plain": "kurocat-wayland 与官方版共用同一个本地配置目录（~/.config/kuro-cat-pet/），两边切换使用时不用导存档也不会丢设置。"
    }
  ],
  "actions": [
    {
      "label": "查看上游 Release",
      "url": "https://github.com/qianyiai/KuroCat/releases/tag/v5.2.9",
      "primary": true
    },
    {
      "label": "查看上游代码对比",
      "url": "https://github.com/qianyiai/KuroCat/compare/v5.2.8...v5.2.9",
      "primary": false
    },
    {
      "label": "查看 kurocat-wayland 仓库",
      "url": "https://github.com/CatZera/kurocat-wayland",
      "primary": false
    }
  ],
  "footer": "检查窗口：2026-12-28 09:00 ~ 2026-12-29 09:00 CST"
}
```

### 字段填写约定

- `template`（卡片顶栏颜色）：
  - `red`：涉及 Visit 联机协议或 **Drop-In Profile** 本地存档兼容性，需要尽快跟进修复；
  - `orange`：有值得参考或移植的功能、渲染、音效、输入交互改进；
  - `blue`：常规版本发布或一般性功能动态（包括日志有新特性但 `main` 尚未同步源码、暂需观察的情况）；
  - `green`：仅涉及文档、多语言鸣谢或非 Linux 平台的低影响改动。
- `tldr`：1～2 句话直接回答“上游动了什么 + 咱们要不要改”。
- `sections`：
  1. `📦 新版本更新日志`：仅在 `releases` 非空时保留；无新 Release 时省略本节。
  2. `🔧 源码具体改动`：仅在 `commits` 或 `diffs` 非空时保留；无源码提交时省略本节。
  3. `🧭 对 kurocat-wayland 的影响与跟进建议`：每次必填；内部按实际情况保留 `🔴 必须跟进`、`🟡 值得参考`、`🟢 可直接忽略` 三个子块中的非空项，空分组直接省略。
- `actions`：最多 4 个按钮，只允许 `https://` 链接。

### 预览与发送命令

1. 先用 `--dry-run` 校验 JSON 格式、按钮链接与字节长度上限（脚本会自动拦截超长正文并优雅截断在飞书 30 KB 限制以内）：

   ```bash
   python3 scripts/fetch-upstream-digest.py send-card \
     --input /tmp/feishu-card.json \
     --dry-run \
     --out /tmp/feishu-rendered.json
   ```

2. 校验通过后执行真实推送（脚本自动从环境变量读取 `FEISHU_WEBHOOK_URL` 与可选的 `FEISHU_WEBHOOK_SECRET` 完成 HMAC-SHA256 签名）：

   ```bash
   python3 scripts/fetch-upstream-digest.py send-card --input /tmp/feishu-card.json
   ```

   确认终端输出包含 `HTTP 200, code=0` 即表示推送成功。

---

## 环境变量说明

| 环境变量 | 是否必填 | 用途 |
| --- | --- | --- |
| `FEISHU_WEBHOOK_URL` | 发送时必填 | 专用飞书自定义机器人 Webhook 地址（必须为 `https://`） |
| `FEISHU_WEBHOOK_SECRET` | 可选（推荐） | 飞书机器人签名校验密钥（HMAC-SHA256） |
| `DAILY_UPSTREAM_GITHUB_TOKEN` / `GITHUB_TOKEN` | 可选 | 提高 GitHub Releases / Commits API 请求配额（只读权限即可） |

---

## 硬性护栏（必须遵守）

- **禁止污染本仓库**：严禁在 `CatZera/kurocat-wayland` 执行 `git commit`、`git push` 或写入状态跟踪文件；所有临时产物一律放在 `/tmp/`。
- **禁止自动建单**：严禁在 `CatZera/kurocat-wayland` 自动创建公开 GitHub Issue。
- **禁止触碰上游写接口**：严禁对 `qianyiai/KuroCat` 执行任何 `gh` 写命令（Issue、PR、评论、Reaction 等）。
- **禁止泄露密钥**：严禁在日志、卡片正文、命令行参数或任何文件中打印或硬编码 `FEISHU_WEBHOOK_URL` 与 `FEISHU_WEBHOOK_SECRET`。
