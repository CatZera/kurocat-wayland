#!/usr/bin/env bash
# Upstream Watch: inspect official qianyiai/KuroCat commits for Visit wire-protocol,
# Drop-In Profile (~/.config/kuro-cat-pet/), and feature/rendering changes.
# Decoupled pure-Rust architecture (ADR 0006): diffs <base_sha>..upstream/main
# directly without requiring a shared git merge-base or git merge-tree with HEAD.

set -euo pipefail

UPSTREAM_REF="${UPSTREAM_REF:-upstream/main}"
LOCAL_REF="${LOCAL_REF:-HEAD}"
UPSTREAM_BASE_SHA="${UPSTREAM_BASE_SHA:-}"
LAST_NOTIFIED_SHA="${LAST_NOTIFIED_SHA:-}"
INITIAL_LOOKBACK="${INITIAL_LOOKBACK:-0}"
UPSTREAM_REPO_URL="${UPSTREAM_REPO_URL:-https://github.com/qianyiai/KuroCat}"
FORK_REPO_URL="${FORK_REPO_URL:-https://github.com/CatZera/kurocat-wayland}"
OUTPUT_FORMAT="${OUTPUT_FORMAT:-markdown}"
OUTPUT_FILE="${OUTPUT_FILE:-}"
CARD_OUT="${CARD_OUT:-}"
META_OUT="${META_OUT:-}"
DRY_RUN="${DRY_RUN:-0}"
SEND_FEISHU="${SEND_FEISHU:-0}"
SEND_FEISHU_FILE=""
TEST_CARD=0
MAX_COMMITS="${MAX_COMMITS:-20}"
MAX_FILES_PER_TIER="${MAX_FILES_PER_TIER:-25}"

usage() {
  cat <<'EOF'
Usage: scripts/check-upstream.sh [options]

Options:
  --feishu-card              Output Feishu interactive card JSON instead of Markdown
  --output FILE              Write primary output (Markdown or JSON) to FILE
  --card-out FILE            Also write Feishu interactive card JSON to FILE
  --meta-out FILE            Write key=value metadata to FILE (for CI outputs)
  --base-sha SHA             Explicit upstream commit SHA/ref to diff from (<SHA>..UPSTREAM_REF)
  --last-notified-sha SHA    Last notified upstream commit SHA (used as diff base unless --base-sha is set)
  --initial-lookback N       Diff UPSTREAM_REF~N..UPSTREAM_REF when no base/last-notified SHA is provided
  --dry-run                  Never perform live HTTP requests to Feishu (always exits 0 on valid report)
  --send-feishu              Send the generated Feishu card via FEISHU_WEBHOOK_URL env var
  --send-feishu-file FILE    Send an existing Feishu card JSON file via FEISHU_WEBHOOK_URL env var
  --test-card                Generate (and optionally send) a Feishu connectivity test card
  -h, --help                 Show this help message

Environment variables:
  UPSTREAM_REF               Upstream git ref to inspect (default: upstream/main)
  UPSTREAM_BASE_SHA          Explicit upstream base commit SHA/ref to diff from
  LAST_NOTIFIED_SHA          Previously notified upstream commit SHA
  INITIAL_LOOKBACK           Commit count lookback when no base SHA is given (default: 0 -> baseline snapshot)
  LOCAL_REF                  Optional local workspace ref for metadata display (default: HEAD)
  UPSTREAM_REPO_URL          Official upstream GitHub repo URL (for compare/commit links)
  FORK_REPO_URL              kurocat-wayland GitHub repo URL (for card links)
  OUTPUT_FORMAT              markdown | feishu-card (default: markdown)
  FEISHU_WEBHOOK_URL         Dedicated Feishu custom bot webhook URL (read from env only)
  FEISHU_WEBHOOK_SECRET      Optional Feishu HMAC-SHA256 signing secret (read from env only)
  DRY_RUN                    1 to force dry-run mode (disables HTTP requests)
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --feishu-card)
      OUTPUT_FORMAT="feishu-card"
      shift
      ;;
    --output)
      OUTPUT_FILE="${2:?missing value for --output}"
      shift 2
      ;;
    --card-out)
      CARD_OUT="${2:?missing value for --card-out}"
      shift 2
      ;;
    --meta-out)
      META_OUT="${2:?missing value for --meta-out}"
      shift 2
      ;;
    --base-sha)
      UPSTREAM_BASE_SHA="${2:?missing value for --base-sha}"
      shift 2
      ;;
    --last-notified-sha)
      LAST_NOTIFIED_SHA="${2-}"
      shift 2
      ;;
    --initial-lookback)
      INITIAL_LOOKBACK="${2:?missing value for --initial-lookback}"
      shift 2
      ;;
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    --send-feishu)
      SEND_FEISHU=1
      shift
      ;;
    --send-feishu-file)
      SEND_FEISHU=1
      SEND_FEISHU_FILE="${2:?missing value for --send-feishu-file}"
      shift 2
      ;;
    --test-card)
      TEST_CARD=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      printf 'Error: unknown option: %s\n' "$1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

case "$OUTPUT_FORMAT" in
  markdown|feishu-card) ;;
  *)
    printf 'Error: unsupported OUTPUT_FORMAT: %s (expected markdown or feishu-card)\n' "$OUTPUT_FORMAT" >&2
    exit 2
    ;;
esac

if ! [[ "$INITIAL_LOOKBACK" =~ ^[0-9]+$ ]]; then
  printf 'Error: INITIAL_LOOKBACK must be a non-negative integer (got: %s)\n' "$INITIAL_LOOKBACK" >&2
  exit 2
fi

if ! command -v python3 >/dev/null 2>&1; then
  printf 'Error: python3 is required for JSON formatting and Feishu signing.\n' >&2
  exit 1
fi

# Helper: sign (when FEISHU_WEBHOOK_SECRET is set) and POST a Feishu card JSON file.
# Secrets are read exclusively from environment variables — never passed via argv or logged.
send_feishu_json_file() {
  local json_file="$1"
  if [[ "$DRY_RUN" == "1" ]]; then
    printf 'Dry-run: skipped live Feishu webhook delivery.\n' >&2
    return 0
  fi
  if [[ -z "${FEISHU_WEBHOOK_URL:-}" ]]; then
    printf 'Error: FEISHU_WEBHOOK_URL is not set.\n' >&2
    return 1
  fi
  python3 - "$json_file" <<'PYEOF'
import base64
import hashlib
import hmac
import json
import os
import sys
import time
import urllib.error
import urllib.request

webhook_url = os.environ.get("FEISHU_WEBHOOK_URL", "").strip()
secret = os.environ.get("FEISHU_WEBHOOK_SECRET", "")
json_path = sys.argv[1]

if not webhook_url:
    sys.stderr.write("Error: FEISHU_WEBHOOK_URL is empty.\n")
    sys.exit(1)

with open(json_path, "r", encoding="utf-8") as fh:
    payload = json.load(fh)

if secret:
    timestamp = str(int(time.time()))
    string_to_sign = f"{timestamp}\n{secret}"
    digest = hmac.new(
        string_to_sign.encode("utf-8"),
        b"",
        digestmod=hashlib.sha256,
    ).digest()
    payload["timestamp"] = timestamp
    payload["sign"] = base64.b64encode(digest).decode("utf-8")

body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
req = urllib.request.Request(
    webhook_url,
    data=body,
    headers={"Content-Type": "application/json; charset=utf-8"},
    method="POST",
)

try:
    with urllib.request.urlopen(req, timeout=15) as resp:
        status = resp.getcode()
        raw = resp.read().decode("utf-8", errors="replace")
except urllib.error.HTTPError as exc:
    raw = exc.read().decode("utf-8", errors="replace")
    sys.stderr.write(f"Error: Feishu HTTP {exc.code}: {raw[:300]}\n")
    sys.exit(1)
except urllib.error.URLError as exc:
    sys.stderr.write(f"Error: Feishu request failed: {exc.reason}\n")
    sys.exit(1)

try:
    result = json.loads(raw) if raw else {}
except json.JSONDecodeError:
    result = {}

code = result.get("code", result.get("StatusCode"))
if not (200 <= status < 300) or code != 0:
    msg = result.get("msg", result.get("StatusMessage", raw[:300]))
    sys.stderr.write(f"Error: Feishu API rejected payload (HTTP {status}, code={code}): {msg}\n")
    sys.exit(1)

print(f"Feishu notification sent (HTTP {status}, code={code}, signed={'yes' if secret else 'no'}).")
PYEOF
}

write_primary_output() {
  local src_file="$1"
  if [[ -n "$OUTPUT_FILE" ]]; then
    mkdir -p "$(dirname "$OUTPUT_FILE")"
    cp "$src_file" "$OUTPUT_FILE"
  else
    cat "$src_file"
  fi
}

# Mode 1: send an already-generated Feishu card JSON file without recomputing upstream changes.
if [[ -n "$SEND_FEISHU_FILE" ]]; then
  if [[ ! -f "$SEND_FEISHU_FILE" ]]; then
    printf 'Error: Feishu card JSON file not found: %s\n' "$SEND_FEISHU_FILE" >&2
    exit 1
  fi
  send_feishu_json_file "$SEND_FEISHU_FILE"
  exit 0
fi

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

# Mode 2: connectivity test card (used by scripts/setup-feishu-watch.sh).
if [[ "$TEST_CARD" == "1" ]]; then
  MD_FILE="$WORK_DIR/test.md"
  CARD_FILE="$WORK_DIR/test-card.json"
  CHECKED_AT="$(TZ=Asia/Shanghai date '+%Y-%m-%d %H:%M:%S CST' 2>/dev/null || date -u '+%Y-%m-%d %H:%M:%S UTC')"
  cat >"$MD_FILE" <<EOF
### KuroCat Wayland 上游监控 (Upstream Watch) — 连通性测试

✅ 飞书自定义机器人配置成功，后续将按计划监控官方 \`qianyiai/KuroCat\` 协议、配置存档与功能变更。

- **监控重点**：🔴 Visit 联机协议 / Drop-In Profile 配置存档 · 🟡 2D 渲染配色 / 音频 / Linux 输入 · 🟢 其他变更
- **推送计划**：每日 \`08:00\` / \`12:00\` / \`18:00\` / \`22:00\` (Asia/Shanghai)
- **去重机制**：基于仓库变量 \`UPSTREAM_LAST_NOTIFIED_SHA\`（未配置 PAT 时回退至 Actions Cache）
- **测试时间**：\`${CHECKED_AT}\`
EOF
  python3 - "$CARD_FILE" "$MD_FILE" "$FORK_REPO_URL" "$UPSTREAM_REPO_URL" "$CHECKED_AT" <<'PYEOF'
import json
import sys

card_path, md_path, fork_url, upstream_url, checked_at = sys.argv[1:6]
with open(md_path, "r", encoding="utf-8") as fh:
    md_text = fh.read().strip()

card = {
    "msg_type": "interactive",
    "card": {
        "config": {"wide_screen_mode": True},
        "header": {
            "template": "green",
            "title": {
                "tag": "plain_text",
                "content": "KuroCat Wayland 上游监控 · 测试通知",
            },
        },
        "elements": [
            {"tag": "div", "text": {"tag": "lark_md", "content": md_text}},
            {"tag": "hr"},
            {
                "tag": "action",
                "actions": [
                    {
                        "tag": "button",
                        "text": {"tag": "plain_text", "content": "查看 kurocat-wayland 仓库"},
                        "type": "primary",
                        "url": fork_url,
                    },
                    {
                        "tag": "button",
                        "text": {"tag": "plain_text", "content": "查看官方上游仓库"},
                        "type": "default",
                        "url": upstream_url,
                    },
                ],
            },
            {
                "tag": "note",
                "elements": [
                    {
                        "tag": "plain_text",
                        "content": f"KuroCat Wayland Upstream Watch · {checked_at}",
                    }
                ],
            },
        ],
    },
}
with open(card_path, "w", encoding="utf-8") as fh:
    json.dump(card, fh, ensure_ascii=False, indent=2)
    fh.write("\n")
PYEOF

  if [[ -n "$CARD_OUT" ]]; then
    mkdir -p "$(dirname "$CARD_OUT")"
    cp "$CARD_FILE" "$CARD_OUT"
  fi
  if [[ "$SEND_FEISHU" == "1" ]]; then
    send_feishu_json_file "$CARD_FILE"
  fi
  if [[ "$OUTPUT_FORMAT" == "feishu-card" ]]; then
    write_primary_output "$CARD_FILE"
  else
    write_primary_output "$MD_FILE"
  fi
  exit 0
fi

# Resolve upstream target commit; local workspace ref is purely optional metadata
# because the pure-Rust workspace is an orphan history decoupled from upstream.
if ! UPSTREAM_SHA="$(git rev-parse --verify "${UPSTREAM_REF}^{commit}" 2>/dev/null)"; then
  printf 'Error: upstream ref not found: %s\n' "$UPSTREAM_REF" >&2
  exit 1
fi
LOCAL_SHA="$(git rev-parse --verify "${LOCAL_REF}^{commit}" 2>/dev/null || true)"

IS_BASELINE="false"
BASE_NOTE=""

if [[ -n "$UPSTREAM_BASE_SHA" ]]; then
  if ! BASE_SHA="$(git rev-parse --verify "${UPSTREAM_BASE_SHA}^{commit}" 2>/dev/null)"; then
    printf 'Error: UPSTREAM_BASE_SHA not found: %s\n' "$UPSTREAM_BASE_SHA" >&2
    exit 1
  fi
  BASE_SOURCE="base-sha"
elif [[ -n "$LAST_NOTIFIED_SHA" ]]; then
  if BASE_SHA="$(git rev-parse --verify "${LAST_NOTIFIED_SHA}^{commit}" 2>/dev/null)"; then
    BASE_SOURCE="last-notified-sha"
  else
    IS_BASELINE="true"
    BASE_SHA="$UPSTREAM_SHA"
    BASE_SOURCE="baseline-reset"
    BASE_NOTE="已记录的上游 SHA (${LAST_NOTIFIED_SHA:0:7}) 不在本地 Git 历史中，已重置为当前上游最新提交基线。"
  fi
elif (( INITIAL_LOOKBACK > 0 )); then
  if ! BASE_SHA="$(git rev-parse --verify "${UPSTREAM_SHA}~${INITIAL_LOOKBACK}^{commit}" 2>/dev/null)"; then
    BASE_SHA="$(git rev-list --max-parents=0 "$UPSTREAM_SHA" | tail -n1)"
  fi
  BASE_SOURCE="initial-lookback(${INITIAL_LOOKBACK})"
else
  IS_BASELINE="true"
  BASE_SHA="$UPSTREAM_SHA"
  BASE_SOURCE="baseline"
fi

if [[ "$IS_BASELINE" == "false" ]]; then
  if [[ "$BASE_SHA" == "$UPSTREAM_SHA" ]]; then
    DRIFT_COUNT=0
  elif git merge-base --is-ancestor "$BASE_SHA" "$UPSTREAM_SHA" 2>/dev/null; then
    DRIFT_COUNT="$(git rev-list --count "${BASE_SHA}..${UPSTREAM_SHA}")"
  else
    # Handle upstream history rewrite (force-push) when both SHAs belong to upstream history.
    if COMMON_SHA="$(git merge-base "$BASE_SHA" "$UPSTREAM_SHA" 2>/dev/null)" && [[ -n "$COMMON_SHA" ]]; then
      BASE_NOTE="原对比基线 (${BASE_SHA:0:7}) 非当前 ${UPSTREAM_REF} 祖先（上游可能重写历史），已回退至共同祖先 ${COMMON_SHA:0:7}。"
      BASE_SHA="$COMMON_SHA"
      BASE_SOURCE="${BASE_SOURCE}-diverged"
      DRIFT_COUNT="$(git rev-list --count "${BASE_SHA}..${UPSTREAM_SHA}")"
    elif [[ -n "$UPSTREAM_BASE_SHA" ]]; then
      printf 'Error: UPSTREAM_BASE_SHA (%s) does not share history with %s (%s)\n' \
        "$UPSTREAM_BASE_SHA" "$UPSTREAM_REF" "$UPSTREAM_SHA" >&2
      exit 1
    else
      IS_BASELINE="true"
      BASE_NOTE="原已通知 SHA (${BASE_SHA:0:7}) 与当前 ${UPSTREAM_REF} 无共同历史，已重置为当前上游最新提交基线。"
      BASE_SHA="$UPSTREAM_SHA"
      BASE_SOURCE="baseline-reset"
      DRIFT_COUNT=0
    fi
  fi
else
  DRIFT_COUNT=0
fi

UPSTREAM_SHORT="${UPSTREAM_SHA:0:7}"
BASE_SHORT="${BASE_SHA:0:7}"
COMPARE_URL="${UPSTREAM_REPO_URL%/}/compare/${BASE_SHORT}...${UPSTREAM_SHORT}"
UPSTREAM_COMMIT_URL="${UPSTREAM_REPO_URL%/}/commit/${UPSTREAM_SHA}"

COMMITS_FILE="$WORK_DIR/commits.tsv"
BASELINE_COMMITS_FILE="$WORK_DIR/baseline-commits.tsv"
CHANGED_FILES="$WORK_DIR/changed-files.txt"
: >"$COMMITS_FILE"
: >"$BASELINE_COMMITS_FILE"
: >"$CHANGED_FILES"

if (( DRIFT_COUNT > 0 )); then
  git log --no-merges --pretty=format:'%h%x09%ad%x09%an%x09%s' --date=short \
    -n "$MAX_COMMITS" "${BASE_SHA}..${UPSTREAM_SHA}" >"$COMMITS_FILE"
  if [[ ! -s "$COMMITS_FILE" ]]; then
    git log --pretty=format:'%h%x09%ad%x09%an%x09%s' --date=short \
      -n "$MAX_COMMITS" "${BASE_SHA}..${UPSTREAM_SHA}" >"$COMMITS_FILE"
  fi
  git diff --name-only "${BASE_SHA}..${UPSTREAM_SHA}" | sort -u >"$CHANGED_FILES"
elif [[ "$IS_BASELINE" == "true" ]]; then
  git log --no-merges --pretty=format:'%h%x09%ad%x09%an%x09%s' --date=short \
    -n 5 "$UPSTREAM_SHA" >"$BASELINE_COMMITS_FILE"
  if [[ ! -s "$BASELINE_COMMITS_FILE" ]]; then
    git log --pretty=format:'%h%x09%ad%x09%an%x09%s' --date=short \
      -n 5 "$UPSTREAM_SHA" >"$BASELINE_COMMITS_FILE"
  fi
fi

# Classify impacted upstream files per ADR 0006 and render Markdown + Feishu card JSON + metadata.
MD_FILE="$WORK_DIR/report.md"
CARD_FILE="$WORK_DIR/card.json"
META_FILE="$WORK_DIR/meta.txt"
CHECKED_AT="$(TZ=Asia/Shanghai date '+%Y-%m-%d %H:%M:%S CST' 2>/dev/null || date -u '+%Y-%m-%d %H:%M:%S UTC')"

export CHECK_UPSTREAM_LOCAL_REF="$LOCAL_REF"
export CHECK_UPSTREAM_UPSTREAM_REF="$UPSTREAM_REF"
export CHECK_UPSTREAM_LOCAL_SHA="$LOCAL_SHA"
export CHECK_UPSTREAM_UPSTREAM_SHA="$UPSTREAM_SHA"
export CHECK_UPSTREAM_BASE_SHA="$BASE_SHA"
export CHECK_UPSTREAM_BASE_SOURCE="$BASE_SOURCE"
export CHECK_UPSTREAM_BASE_NOTE="$BASE_NOTE"
export CHECK_UPSTREAM_IS_BASELINE="$IS_BASELINE"
export CHECK_UPSTREAM_DRIFT_COUNT="$DRIFT_COUNT"
export CHECK_UPSTREAM_COMPARE_URL="$COMPARE_URL"
export CHECK_UPSTREAM_COMMIT_URL="$UPSTREAM_COMMIT_URL"
export CHECK_UPSTREAM_FORK_URL="$FORK_REPO_URL"
export CHECK_UPSTREAM_LAST_NOTIFIED_SHA="$LAST_NOTIFIED_SHA"
export CHECK_UPSTREAM_CHECKED_AT="$CHECKED_AT"
export CHECK_UPSTREAM_MAX_FILES="$MAX_FILES_PER_TIER"

python3 - "$COMMITS_FILE" "$BASELINE_COMMITS_FILE" "$CHANGED_FILES" "$MD_FILE" "$CARD_FILE" "$META_FILE" <<'PYEOF'
import json
import os
import re
import sys

commits_path, baseline_commits_path, files_path, md_path, card_path, meta_path = sys.argv[1:7]

local_ref = os.environ["CHECK_UPSTREAM_LOCAL_REF"]
upstream_ref = os.environ["CHECK_UPSTREAM_UPSTREAM_REF"]
local_sha = os.environ.get("CHECK_UPSTREAM_LOCAL_SHA", "").strip()
upstream_sha = os.environ["CHECK_UPSTREAM_UPSTREAM_SHA"]
base_sha = os.environ["CHECK_UPSTREAM_BASE_SHA"]
base_source = os.environ["CHECK_UPSTREAM_BASE_SOURCE"]
base_note = os.environ.get("CHECK_UPSTREAM_BASE_NOTE", "").strip()
is_baseline = os.environ["CHECK_UPSTREAM_IS_BASELINE"] == "true"
drift_count = int(os.environ["CHECK_UPSTREAM_DRIFT_COUNT"])
compare_url = os.environ["CHECK_UPSTREAM_COMPARE_URL"]
upstream_commit_url = os.environ["CHECK_UPSTREAM_COMMIT_URL"]
fork_url = os.environ["CHECK_UPSTREAM_FORK_URL"]
last_notified_sha = os.environ.get("CHECK_UPSTREAM_LAST_NOTIFIED_SHA", "").strip()
checked_at = os.environ["CHECK_UPSTREAM_CHECKED_AT"]
max_files = int(os.environ["CHECK_UPSTREAM_MAX_FILES"])

local_short = local_sha[:7] if local_sha else "n/a"
upstream_short = upstream_sha[:7]
base_short = base_sha[:7]

# ADR 0006 risk tiers for the decoupled pure-Rust workspace:
# - HIGH: Visit wire protocol (src/visit/*, src-tauri/src/visit*), Drop-In Profile
#   settings schema (src-tauri/src/config.rs, src-tauri/tauri*.conf.json), and
#   client UID / core cat profile storage (.client-uid in updater.rs, cats.rs).
# - MEDIUM: 2D cat rendering/palettes, audio assets, Linux input/windowing reference,
#   and notable user-facing desktop features.
# - LOW: docs, i18n, Windows/macOS/Android-only modules, build scripts, etc.
HIGH_PATTERNS = [
    r"^src/visit/",
    r"^src-tauri/src/visit",
    r"^src-tauri/src/config\.rs$",
    r"^src-tauri/src/cats\.rs$",
    r"^src-tauri/src/updater\.rs$",
    r"^src-tauri/tauri(\.[^/]+)?\.conf\.json$",
]

MEDIUM_PATTERNS = [
    # 2D cat rendering, breed palettes, procedural geometry, and desktop pet overlays
    r"^src/(catEngine|cat2dMath|builtinCats|catSkins|animeChibi2dRenderer|dafeiyuRenderer|plazaSprite2dRenderer|catNameTag|catNameTag2d|bubbleAnchor|askBubble|overheadStack|petInteraction|deskOptions|keyboardLayout|pounceTrajectories)\.ts$",
    # Audio synthesis/playback & sound assets
    r"^src/audio\.ts$",
    r"^src/assets/audio/",
    # Linux global input, XKB modifier mapping, privacy guard, and Linux desktop integration
    r"^src-tauri/src/(input_hook|linux_webview|privacy|tray|panel|bubble_headroom)\.rs$",
    r"^src-tauri/native/modifier_mapping\.c$",
    # Notable user-facing desktop entrypoints & settings UI
    r"^src/(main|menuMain)\.ts$",
    r"^(index|menu|visit-guest)\.html$",
]

HIGH_RE = [re.compile(p) for p in HIGH_PATTERNS]
MEDIUM_RE = [re.compile(p) for p in MEDIUM_PATTERNS]


def classify_file(path: str) -> str:
    if any(r.search(path) for r in HIGH_RE):
        return "high"
    if any(r.search(path) for r in MEDIUM_RE):
        return "medium"
    return "low"


def read_lines(path: str) -> list[str]:
    if not os.path.exists(path):
        return []
    with open(path, "r", encoding="utf-8", errors="replace") as fh:
        return [line.strip() for line in fh if line.strip()]


def parse_commits(path: str) -> list[list[str]]:
    out = []
    for line in read_lines(path):
        parts = line.split("\t", 3)
        if len(parts) == 4:
            out.append(parts)
    return out


commits = parse_commits(commits_path)
baseline_commits = parse_commits(baseline_commits_path)
changed_files = read_lines(files_path)

high_files, medium_files, low_files = [], [], []
for f in changed_files:
    tier = classify_file(f)
    if tier == "high":
        high_files.append(f)
    elif tier == "medium":
        medium_files.append(f)
    else:
        low_files.append(f)

if is_baseline:
    risk_level = "none"
    risk_label = "🟢 首次基线快照"
    card_template = "green"
    headline = f"KuroCat Wayland 上游监控 · 🟢 首次基线快照（{upstream_short}）"
elif drift_count == 0:
    risk_level = "none"
    risk_label = "🟢 无更新"
    card_template = "green"
    headline = f"KuroCat Wayland 上游监控 · 🟢 无更新（{upstream_short}）"
elif high_files:
    risk_level = "high"
    risk_label = "🔴 高风险 (Protocol / Profile Breaking)"
    card_template = "red"
    headline = f"KuroCat Wayland 上游监控 · 🔴 高风险（{drift_count} 个新提交）"
elif medium_files:
    risk_level = "medium"
    risk_label = "🟡 中风险 (Feature / Visual / Input Reference)"
    card_template = "orange"
    headline = f"KuroCat Wayland 上游监控 · 🟡 中风险（{drift_count} 个新提交）"
else:
    risk_level = "low"
    risk_label = "🟢 低风险 (Other)"
    card_template = "green"
    headline = f"KuroCat Wayland 上游监控 · 🟢 低风险（{drift_count} 个新提交）"


def format_file_list(items: list[str], limit: int) -> list[str]:
    out = [f"- `{item}`" for item in items[:limit]]
    if len(items) > limit:
        out.append(f"- … 其余 {len(items) - limit} 个文件已省略")
    return out


md_lines: list[str] = [
    "## 上游监控 (Upstream Watch) 检查报告",
    "",
    f"- **状态 / 风险等级**：{risk_label}",
    f"- **上游最新提交**：`{upstream_ref}` ([`{upstream_short}`]({upstream_commit_url}))",
]
if local_sha:
    md_lines.append(f"- **本地纯 Rust 工作区**：`{local_ref}` (`{local_short}`，独立无公共祖先分支)")

if is_baseline:
    md_lines.extend([
        f"- **基线模式**：`{base_source}`（未提供历史对比 SHA，记录当前 `{upstream_short}` 为监控基线）",
        "- **新增提交**：`0`",
    ])
    if base_note:
        md_lines.append(f"- **基线说明**：{base_note}")
    md_lines.extend([
        "",
        f"已记录官方上游最新提交 `{upstream_sha}` 作为 **Upstream Watch** 初始监控基线；后续巡检将自动对比 `{upstream_short}..{upstream_ref}`。",
    ])
    if baseline_commits:
        md_lines.extend(["", f"### 当前上游最新提交（基线参考，最近 {len(baseline_commits)} 条）"])
        for c_hash, c_date, c_author, c_subj in baseline_commits:
            subj = c_subj.replace("|", "\\|")
            md_lines.append(f"- `{c_hash}` ({c_date}) {subj} — *{c_author}*")
elif drift_count == 0:
    md_lines.extend([
        f"- **对比基线**：`{base_short}`（`{base_source}`）",
        "- **新增提交**：`0`",
        "",
        f"官方上游 `{upstream_ref}` 自基线 `{base_short}` 以来暂无新提交（🟢 无更新）。",
    ])
else:
    md_lines.extend([
        f"- **对比区间**：`{base_short}..{upstream_short}`（基线来源：`{base_source}`）",
        f"- **上游新增提交**：`{drift_count}`",
        f"- **变更文件分级**：🔴 高风险 `{len(high_files)}` / 🟡 中风险 `{len(medium_files)}` / 🟢 低风险 `{len(low_files)}`（共 `{len(changed_files)}` 个）",
    ])
    if base_note:
        md_lines.append(f"- **基线说明**：{base_note}")
    if last_notified_sha:
        dup = "是（相同 SHA）" if last_notified_sha == upstream_sha else "否（上游有新提交）"
        md_lines.append(f"- **上次已通知 SHA**：`{last_notified_sha[:7]}`（重复：{dup}）")
    md_lines.append(f"- **对比链接**：[{base_short}...{upstream_short}]({compare_url})")

    if high_files:
        md_lines.extend(["", "### 🔴 高风险变更（Protocol / Profile Breaking：Visit 联机协议 / 配置与 UID 存档）"])
        md_lines.extend(format_file_list(high_files, max_files))

    if medium_files:
        md_lines.extend(["", "### 🟡 中风险变更（Feature / Visual / Input Reference：2D 渲染配色 / 音频 / Linux 输入与交互）"])
        md_lines.extend(format_file_list(medium_files, max_files))

    if low_files:
        md_lines.extend(["", f"### 🟢 低风险变更（Other：文档 / 其他平台 / 构建脚本，共 {len(low_files)} 个文件）"])
        limit = 10 if len(low_files) <= 10 else 8
        md_lines.extend(format_file_list(low_files, limit))

    if commits:
        md_lines.extend(["", f"### 上游提交摘要（最近 {len(commits)} 条）"])
        for c_hash, c_date, c_author, c_subj in commits:
            subj = c_subj.replace("|", "\\|")
            md_lines.append(f"- `{c_hash}` ({c_date}) {subj} — *{c_author}*")

md_text = "\n".join(md_lines) + "\n"

# Build a compact Feishu interactive card body with UTF-8 byte-safe truncation <= 16000 bytes.
card_md_lines = [
    f"**状态 / 风险等级**：{risk_label}",
    f"**上游最新提交**：`{upstream_ref}` (`{upstream_short}`)",
]
if is_baseline:
    card_md_lines.append("**新增提交**：`0`（首次基线快照）")
    if base_note:
        card_md_lines.append(f"**说明**：{base_note}")
    card_md_lines.append(
        f"\n已记录官方上游 `{upstream_short}` 为监控基线，后续巡检将直接对比 `{upstream_short}..{upstream_ref}`。"
    )
    if baseline_commits:
        card_md_lines.append("\n**当前上游最近提交（基线参考）**")
        for c_hash, c_date, c_author, c_subj in baseline_commits[:5]:
            card_md_lines.append(f"- `{c_hash}` {c_subj} ({c_date})")
elif drift_count == 0:
    card_md_lines.append(f"**对比基线**：`{base_short}`（`{base_source}`）")
    card_md_lines.append("**新增提交**：`0`")
    card_md_lines.append(f"\n官方上游 `{upstream_ref}` 自 `{base_short}` 以来暂无新提交。")
else:
    card_md_lines.append(f"**上游新增提交**：`{drift_count}`（`{base_short}` → `{upstream_short}`）")
    card_md_lines.append(
        f"**文件分级**：🔴 `{len(high_files)}` / 🟡 `{len(medium_files)}` / 🟢 `{len(low_files)}`"
    )
    if base_note:
        card_md_lines.append(f"**基线说明**：{base_note}")
    if high_files:
        card_md_lines.append("\n**🔴 高风险文件（Visit 联机协议 / 配置与 UID 存档）**")
        card_md_lines.extend(format_file_list(high_files, 10))
    if medium_files:
        card_md_lines.append("\n**🟡 中风险文件（2D 渲染配色 / 音频 / Linux 输入与交互）**")
        card_md_lines.extend(format_file_list(medium_files, 10))
    if commits:
        card_md_lines.append("\n**最近上游提交**")
        for c_hash, c_date, c_author, c_subj in commits[:10]:
            card_md_lines.append(f"- `{c_hash}` {c_subj} ({c_date})")
        if drift_count > min(len(commits), 10):
            card_md_lines.append(f"- … 其余 {drift_count - min(len(commits), 10)} 个提交请查看对比链接")

card_md = "\n".join(card_md_lines)
max_card_bytes = 16000
trunc_suffix = "\n\n… 内容已截断，请点击下方按钮查看完整对比。"
if len(card_md.encode("utf-8")) > max_card_bytes:
    budget = max_card_bytes - len(trunc_suffix.encode("utf-8"))
    truncated = card_md.encode("utf-8")[:budget].decode("utf-8", errors="ignore")
    card_md = truncated.rstrip() + trunc_suffix

actions = []
if drift_count > 0:
    actions.append({
        "tag": "button",
        "text": {"tag": "plain_text", "content": "查看上游对比 Diff"},
        "type": "primary",
        "url": compare_url,
    })
else:
    actions.append({
        "tag": "button",
        "text": {"tag": "plain_text", "content": "查看上游最新提交"},
        "type": "primary",
        "url": upstream_commit_url,
    })
actions.append({
    "tag": "button",
    "text": {"tag": "plain_text", "content": "查看 kurocat-wayland 仓库"},
    "type": "default",
    "url": fork_url,
})

card = {
    "msg_type": "interactive",
    "card": {
        "config": {"wide_screen_mode": True},
        "header": {
            "template": card_template,
            "title": {"tag": "plain_text", "content": headline},
        },
        "elements": [
            {"tag": "div", "text": {"tag": "lark_md", "content": card_md}},
            {"tag": "hr"},
            {"tag": "action", "actions": actions},
            {
                "tag": "note",
                "elements": [
                    {
                        "tag": "plain_text",
                        "content": f"KuroCat Wayland Upstream Watch · {checked_at} · base={base_short} upstream={upstream_short}",
                    }
                ],
            },
        ],
    },
}

with open(md_path, "w", encoding="utf-8") as fh:
    fh.write(md_text)

with open(card_path, "w", encoding="utf-8") as fh:
    json.dump(card, fh, ensure_ascii=False, indent=2)
    fh.write("\n")

meta_lines = [
    f"upstream_sha={upstream_sha}",
    f"upstream_short={upstream_short}",
    f"local_sha={local_sha}",
    f"base_sha={base_sha}",
    f"base_short={base_short}",
    f"base_source={base_source}",
    f"is_baseline={'true' if is_baseline else 'false'}",
    f"drift_count={drift_count}",
    f"risk_level={risk_level}",
    f"high_count={len(high_files)}",
    f"medium_count={len(medium_files)}",
    f"low_count={len(low_files)}",
    f"total_files={len(changed_files)}",
]
with open(meta_path, "w", encoding="utf-8") as fh:
    fh.write("\n".join(meta_lines) + "\n")
PYEOF

if [[ -n "$CARD_OUT" ]]; then
  mkdir -p "$(dirname "$CARD_OUT")"
  cp "$CARD_FILE" "$CARD_OUT"
fi

if [[ -n "$META_OUT" ]]; then
  mkdir -p "$(dirname "$META_OUT")"
  cp "$META_FILE" "$META_OUT"
fi

if [[ "$SEND_FEISHU" == "1" ]]; then
  send_feishu_json_file "$CARD_FILE"
fi

if [[ "$OUTPUT_FORMAT" == "feishu-card" ]]; then
  write_primary_output "$CARD_FILE"
else
  write_primary_output "$MD_FILE"
fi
