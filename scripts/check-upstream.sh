#!/usr/bin/env bash
# Check Upstream Drift against the official KuroCat repository.
# Non-destructive: uses git merge-base and git merge-tree without touching
# the working tree, index, or branches.

set -euo pipefail

UPSTREAM_REF="${UPSTREAM_REF:-upstream/main}"
LOCAL_REF="${LOCAL_REF:-HEAD}"
UPSTREAM_BASE_SHA="${UPSTREAM_BASE_SHA:-}"
UPSTREAM_REPO_URL="${UPSTREAM_REPO_URL:-https://github.com/qianyiai/KuroCat}"
FORK_REPO_URL="${FORK_REPO_URL:-https://github.com/CatZera/kurocat-wayland}"
OUTPUT_FORMAT="${OUTPUT_FORMAT:-markdown}"
OUTPUT_FILE="${OUTPUT_FILE:-}"
CARD_OUT="${CARD_OUT:-}"
META_OUT="${META_OUT:-}"
LAST_NOTIFIED_SHA="${LAST_NOTIFIED_SHA:-}"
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
  --last-notified-sha SHA    Override last notified upstream commit SHA for status display
  --dry-run                  Never perform live HTTP requests to Feishu (always exits 0 on valid report)
  --send-feishu              Send the generated Feishu card via FEISHU_WEBHOOK_URL env var
  --send-feishu-file FILE    Send an existing Feishu card JSON file via FEISHU_WEBHOOK_URL env var
  --test-card                Generate (and optionally send) a Feishu connectivity test card
  -h, --help                 Show this help message

Environment variables:
  UPSTREAM_REF               Upstream git ref to compare (default: upstream/main)
  LOCAL_REF                  Local git ref to compare (default: HEAD)
  UPSTREAM_BASE_SHA          Override merge-base commit SHA (for dry-runs/testing)
  UPSTREAM_REPO_URL          Upstream GitHub repo URL (for compare links)
  FORK_REPO_URL              Fork GitHub repo URL (for links)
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
    --last-notified-sha)
      LAST_NOTIFIED_SHA="${2:?missing value for --last-notified-sha}"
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

# Mode 1: send an already-generated Feishu card JSON file without recomputing drift.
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
### KuroCat Wayland 上游漂移监控 — 连通性测试

✅ 飞书自定义机器人配置成功，后续将按计划推送 **上游漂移 (Upstream Drift)** 风险分级报告。

- **推送计划**：每日 \`08:00\` / \`12:00\` / \`18:00\` / \`22:00\` (Asia/Shanghai)
- **去重机制**：基于仓库变量 \`UPSTREAM_LAST_NOTIFIED_SHA\`（未配置 PAT 时回退至 Actions Cache）
- **测试时间**：\`${CHECKED_AT}\`
EOF
  python3 - "$CARD_FILE" "$MD_FILE" "$FORK_REPO_URL" "$CHECKED_AT" <<'PYEOF'
import json
import sys

card_path, md_path, fork_url, checked_at = sys.argv[1:5]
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
                "content": "KuroCat Wayland 上游漂移监控 · 测试通知",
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
                        "text": {"tag": "plain_text", "content": "查看 Fork 仓库"},
                        "type": "primary",
                        "url": fork_url,
                    }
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

# Verify git references.
if ! LOCAL_SHA="$(git rev-parse --verify "${LOCAL_REF}^{commit}" 2>/dev/null)"; then
  printf 'Error: local ref not found: %s\n' "$LOCAL_REF" >&2
  exit 1
fi
if ! UPSTREAM_SHA="$(git rev-parse --verify "${UPSTREAM_REF}^{commit}" 2>/dev/null)"; then
  printf 'Error: upstream ref not found: %s\n' "$UPSTREAM_REF" >&2
  exit 1
fi

if [[ -n "$UPSTREAM_BASE_SHA" ]]; then
  if ! BASE_SHA="$(git rev-parse --verify "${UPSTREAM_BASE_SHA}^{commit}" 2>/dev/null)"; then
    printf 'Error: UPSTREAM_BASE_SHA not found: %s\n' "$UPSTREAM_BASE_SHA" >&2
    exit 1
  fi
  BASE_SOURCE="override"
else
  if ! BASE_SHA="$(git merge-base "$LOCAL_SHA" "$UPSTREAM_SHA" 2>/dev/null)"; then
    printf 'Error: could not compute merge-base between %s and %s\n' "$LOCAL_REF" "$UPSTREAM_REF" >&2
    exit 1
  fi
  BASE_SOURCE="merge-base"
fi

LOCAL_SHORT="${LOCAL_SHA:0:7}"
UPSTREAM_SHORT="${UPSTREAM_SHA:0:7}"
BASE_SHORT="${BASE_SHA:0:7}"
COMPARE_URL="${UPSTREAM_REPO_URL%/}/compare/${BASE_SHORT}...${UPSTREAM_SHORT}"

DRIFT_COUNT="$(git rev-list --count "${BASE_SHA}..${UPSTREAM_SHA}")"
BEHIND_LOCAL_COUNT="$(git rev-list --count "${UPSTREAM_SHA}..${LOCAL_SHA}" 2>/dev/null || echo 0)"

COMMITS_FILE="$WORK_DIR/commits.tsv"
CHANGED_FILES="$WORK_DIR/changed-files.txt"
CONFLICT_FILES="$WORK_DIR/conflict-files.txt"
CONFLICT_MSG_FILE="$WORK_DIR/conflict-msg.txt"
: >"$COMMITS_FILE"
: >"$CHANGED_FILES"
: >"$CONFLICT_FILES"
: >"$CONFLICT_MSG_FILE"

if (( DRIFT_COUNT > 0 )); then
  git log --no-merges --pretty=format:'%h%x09%ad%x09%an%x09%s' --date=short \
    -n "$MAX_COMMITS" "${BASE_SHA}..${UPSTREAM_SHA}" >"$COMMITS_FILE"
  if [[ ! -s "$COMMITS_FILE" ]]; then
    git log --pretty=format:'%h%x09%ad%x09%an%x09%s' --date=short \
      -n "$MAX_COMMITS" "${BASE_SHA}..${UPSTREAM_SHA}" >"$COMMITS_FILE"
  fi
  git diff --name-only "${BASE_SHA}..${UPSTREAM_SHA}" | sort -u >"$CHANGED_FILES"
fi

# Non-destructive merge conflict check using git merge-tree --write-tree.
HAS_CONFLICT="false"
CONFLICT_STATUS="skipped"
if (( DRIFT_COUNT == 0 )); then
  CONFLICT_STATUS="none"
else
  MT_HELP="$(git merge-tree -h 2>&1 || true)"
  if printf '%s' "$MT_HELP" | grep -q -- '--write-tree'; then
    MT_OUT="$WORK_DIR/merge-tree.out"
    MT_RC=0
    git merge-tree --write-tree --name-only "$LOCAL_SHA" "$UPSTREAM_SHA" >"$MT_OUT" 2>&1 || MT_RC=$?
    if (( MT_RC == 0 )); then
      HAS_CONFLICT="false"
      CONFLICT_STATUS="clean"
    elif (( MT_RC == 1 )); then
      HAS_CONFLICT="true"
      CONFLICT_STATUS="conflict"
      # Line 1 is the resulting tree OID; subsequent non-empty lines before the blank line are conflicted paths.
      awk 'NR==1 { next } /^$/ { exit } { print }' "$MT_OUT" | sort -u >"$CONFLICT_FILES"
      grep -E '^CONFLICT ' "$MT_OUT" >"$CONFLICT_MSG_FILE" || true
    else
      # Older git or unexpected flag error: fall back cleanly to legacy 3-way merge-tree.
      if grep -qiE 'unknown option|usage:' "$MT_OUT"; then
        LEGACY_OUT="$WORK_DIR/merge-tree-legacy.out"
        if git merge-tree "$BASE_SHA" "$LOCAL_SHA" "$UPSTREAM_SHA" >"$LEGACY_OUT" 2>&1; then
          if grep -qE '^\+<{7} ' "$LEGACY_OUT"; then
            HAS_CONFLICT="true"
            CONFLICT_STATUS="conflict"
            grep -E '^  (base|our|their) ' "$LEGACY_OUT" | awk '{print $4}' | sort -u >"$CONFLICT_FILES" || true
          else
            HAS_CONFLICT="false"
            CONFLICT_STATUS="clean"
          fi
        else
          CONFLICT_STATUS="error"
          cat "$LEGACY_OUT" >"$CONFLICT_MSG_FILE"
        fi
      else
        CONFLICT_STATUS="error"
        cat "$MT_OUT" >"$CONFLICT_MSG_FILE"
      fi
    fi
  else
    # Git < 2.38 fallback.
    LEGACY_OUT="$WORK_DIR/merge-tree-legacy.out"
    if git merge-tree "$BASE_SHA" "$LOCAL_SHA" "$UPSTREAM_SHA" >"$LEGACY_OUT" 2>&1; then
      if grep -qE '^\+<{7} ' "$LEGACY_OUT"; then
        HAS_CONFLICT="true"
        CONFLICT_STATUS="conflict"
        grep -E '^  (base|our|their) ' "$LEGACY_OUT" | awk '{print $4}' | sort -u >"$CONFLICT_FILES" || true
      else
        HAS_CONFLICT="false"
        CONFLICT_STATUS="clean"
      fi
    else
      CONFLICT_STATUS="unsupported"
    fi
  fi
fi

# Classify impacted files into risk tiers and render Markdown + Feishu card JSON + metadata.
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
export CHECK_UPSTREAM_DRIFT_COUNT="$DRIFT_COUNT"
export CHECK_UPSTREAM_BEHIND_LOCAL_COUNT="$BEHIND_LOCAL_COUNT"
export CHECK_UPSTREAM_HAS_CONFLICT="$HAS_CONFLICT"
export CHECK_UPSTREAM_CONFLICT_STATUS="$CONFLICT_STATUS"
export CHECK_UPSTREAM_COMPARE_URL="$COMPARE_URL"
export CHECK_UPSTREAM_FORK_URL="$FORK_REPO_URL"
export CHECK_UPSTREAM_LAST_NOTIFIED_SHA="$LAST_NOTIFIED_SHA"
export CHECK_UPSTREAM_CHECKED_AT="$CHECKED_AT"
export CHECK_UPSTREAM_MAX_FILES="$MAX_FILES_PER_TIER"

python3 - "$COMMITS_FILE" "$CHANGED_FILES" "$CONFLICT_FILES" "$MD_FILE" "$CARD_FILE" "$META_FILE" <<'PYEOF'
import json
import os
import re
import sys

commits_path, files_path, conflicts_path, md_path, card_path, meta_path = sys.argv[1:7]

local_ref = os.environ["CHECK_UPSTREAM_LOCAL_REF"]
upstream_ref = os.environ["CHECK_UPSTREAM_UPSTREAM_REF"]
local_sha = os.environ["CHECK_UPSTREAM_LOCAL_SHA"]
upstream_sha = os.environ["CHECK_UPSTREAM_UPSTREAM_SHA"]
base_sha = os.environ["CHECK_UPSTREAM_BASE_SHA"]
base_source = os.environ["CHECK_UPSTREAM_BASE_SOURCE"]
drift_count = int(os.environ["CHECK_UPSTREAM_DRIFT_COUNT"])
has_conflict = os.environ["CHECK_UPSTREAM_HAS_CONFLICT"] == "true"
conflict_status = os.environ["CHECK_UPSTREAM_CONFLICT_STATUS"]
compare_url = os.environ["CHECK_UPSTREAM_COMPARE_URL"]
fork_url = os.environ["CHECK_UPSTREAM_FORK_URL"]
last_notified_sha = os.environ.get("CHECK_UPSTREAM_LAST_NOTIFIED_SHA", "").strip()
checked_at = os.environ["CHECK_UPSTREAM_CHECKED_AT"]
max_files = int(os.environ["CHECK_UPSTREAM_MAX_FILES"])

local_short = local_sha[:7]
upstream_short = upstream_sha[:7]
base_short = base_sha[:7]

HIGH_PATTERNS = [
    r"^src/visit/",
    r"^src-tauri/src/visit",
    r"^src-tauri/tauri(\.[^/]+)?\.conf\.json$",
    r"^src-tauri/capabilities/",
]

MEDIUM_PATTERNS = [
    # Wayland hook & core desktop files
    r"^src-tauri/src/lib\.rs$",
    r"^src-tauri/src/linux_webview\.rs$",
    r"^src-tauri/src/wayland.*\.rs$",
    r"^src-tauri/src/config\.rs$",
    r"^src-tauri/src/panel\.rs$",
    r"^src/main\.ts$",
    r"^src/menuMain\.ts$",
    r"^menu\.html$",
    r"^src/style\.css$",
    # UI panel windows
    r"^(index|wardrobe|piano-menu|visit-guest|aquarium|skill-host)\.html$",
    r"^src/(wardrobe|piano|menu|panel)",
    # Dependency manifests
    r"^package(-lock)?\.json$",
    r"^(src-tauri/)?Cargo\.(toml|lock)$",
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

commits = []
for line in read_lines(commits_path):
    parts = line.split("\t", 3)
    if len(parts) == 4:
        commits.append(parts)

changed_files = read_lines(files_path)
conflict_files = read_lines(conflicts_path)

high_files, medium_files, low_files = [], [], []
for f in changed_files:
    tier = classify_file(f)
    if tier == "high":
        high_files.append(f)
    elif tier == "medium":
        medium_files.append(f)
    else:
        low_files.append(f)

if drift_count == 0:
    risk_level = "none"
    risk_label = "🟢 无漂移"
    card_template = "green"
    headline = "KuroCat Wayland 上游漂移检查 · 暂无新提交"
elif has_conflict or high_files:
    risk_level = "high"
    risk_label = "🔴 高风险"
    card_template = "red"
    headline = f"KuroCat Wayland 上游漂移 · {risk_label}（{drift_count} 个新提交）"
elif medium_files:
    risk_level = "medium"
    risk_label = "🟡 中风险"
    card_template = "orange"
    headline = f"KuroCat Wayland 上游漂移 · {risk_label}（{drift_count} 个新提交）"
else:
    risk_level = "low"
    risk_label = "🟢 低风险"
    card_template = "green"
    headline = f"KuroCat Wayland 上游漂移 · {risk_label}（{drift_count} 个新提交）"

conflict_text_map = {
    "none": "无需检查（无上游新提交）",
    "clean": "✅ 无合并冲突（`git merge-tree --write-tree` 通过）",
    "conflict": f"❌ 检测到合并冲突（{len(conflict_files)} 个文件）",
    "error": "⚠️ 冲突预检执行异常，请人工核查",
    "unsupported": "⚠️ 当前 Git 版本不支持 merge-tree 预检",
    "skipped": "已跳过",
}
conflict_summary = conflict_text_map.get(conflict_status, conflict_status)

def format_file_list(items: list[str], limit: int) -> list[str]:
    out = [f"- `{item}`" for item in items[:limit]]
    if len(items) > limit:
        out.append(f"- … 其余 {len(items) - limit} 个文件已省略")
    return out

md_lines: list[str] = []
if drift_count == 0:
    md_lines.extend([
        f"## 上游漂移 (Upstream Drift) 检查报告",
        "",
        f"- **风险等级**：{risk_label}",
        f"- **上游引用**：`{upstream_ref}` (`{upstream_short}`)",
        f"- **本地引用**：`{local_ref}` (`{local_short}`)",
        f"- **分叉基点**：`{base_short}`（{base_source}）",
        f"- **新增提交**：`0`",
        "",
        "当前分支已同步至上游最新状态，无新增 **上游漂移 (Upstream Drift)**。",
    ])
else:
    md_lines.extend([
        f"## 上游漂移 (Upstream Drift) 检查报告",
        "",
        f"- **风险等级**：{risk_label}",
        f"- **上游引用**：`{upstream_ref}` (`{upstream_short}`)",
        f"- **本地引用**：`{local_ref}` (`{local_short}`)",
        f"- **分叉基点**：`{base_short}`（{base_source}）",
        f"- **上游新增提交**：`{drift_count}`",
        f"- **变更文件统计**：高风险 `{len(high_files)}` / 中风险 `{len(medium_files)}` / 低风险 `{len(low_files)}`（共 `{len(changed_files)}` 个）",
        f"- **合并冲突预检**：{conflict_summary}",
    ])
    if last_notified_sha:
        dup = "是（相同 SHA）" if last_notified_sha == upstream_sha else "否（上游有新提交）"
        md_lines.append(f"- **已通知 SHA**：`{last_notified_sha[:7]}`（重复：{dup}）")
    md_lines.append(f"- **对比链接**：[{base_short}...{upstream_short}]({compare_url})")

    if has_conflict and conflict_files:
        md_lines.extend(["", "### ❌ 冲突文件"])
        md_lines.extend(format_file_list(conflict_files, max_files))

    if high_files:
        md_lines.extend(["", "### 🔴 高风险变更（联机协议 / Visit / 应用配置）"])
        md_lines.extend(format_file_list(high_files, max_files))

    if medium_files:
        md_lines.extend(["", "### 🟡 中风险变更（Wayland 挂钩 / 面板窗口 / 依赖清单）"])
        md_lines.extend(format_file_list(medium_files, max_files))

    if low_files:
        md_lines.extend(["", f"### 🟢 低风险变更（{len(low_files)} 个文件）"])
        if len(low_files) <= 10:
            md_lines.extend(format_file_list(low_files, 10))
        else:
            md_lines.extend(format_file_list(low_files, 8))

    if commits:
        md_lines.extend(["", f"### 上游提交摘要（最近 {len(commits)} 条）"])
        for c_hash, c_date, c_author, c_subj in commits:
            subj = c_subj.replace("|", "\\|")
            md_lines.append(f"- `{c_hash}` ({c_date}) {subj} — *{c_author}*")

md_text = "\n".join(md_lines) + "\n"

# Build a compact Feishu card body well within Feishu's ~30KB message limit.
card_md_lines = [
    f"**风险等级**：{risk_label}",
    f"**上游新增提交**：`{drift_count}`（`{base_short}` → `{upstream_short}`）",
    f"**本地引用**：`{local_ref}` (`{local_short}`)",
    f"**合并冲突预检**：{conflict_summary}",
]
if drift_count > 0:
    card_md_lines.append(
        f"**文件分级**：🔴 `{len(high_files)}` / 🟡 `{len(medium_files)}` / 🟢 `{len(low_files)}`"
    )
    if has_conflict and conflict_files:
        card_md_lines.append("\n**冲突文件**")
        card_md_lines.extend(format_file_list(conflict_files, 8))
    if high_files:
        card_md_lines.append("\n**高风险文件（联机协议 / Visit / 应用配置）**")
        card_md_lines.extend(format_file_list(high_files, 10))
    if medium_files:
        card_md_lines.append("\n**中风险文件（Wayland 挂钩 / 面板窗口 / 依赖清单）**")
        card_md_lines.extend(format_file_list(medium_files, 10))
    if commits:
        card_md_lines.append("\n**最近上游提交**")
        for c_hash, c_date, c_author, c_subj in commits[:10]:
            card_md_lines.append(f"- `{c_hash}` {c_subj} ({c_date})")
        if drift_count > min(len(commits), 10):
            card_md_lines.append(f"- … 其余 {drift_count - min(len(commits), 10)} 个提交请查看对比链接")
else:
    card_md_lines.append("\n当前分支已同步至上游最新状态，无新增 **上游漂移 (Upstream Drift)**。")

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
actions.append({
    "tag": "button",
    "text": {"tag": "plain_text", "content": "查看 Fork 仓库"},
    "type": "default" if drift_count > 0 else "primary",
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
                        "content": f"Upstream Watch · {checked_at} · base={base_short} upstream={upstream_short}",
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
    f"drift_count={drift_count}",
    f"risk_level={risk_level}",
    f"has_conflict={'true' if has_conflict else 'false'}",
    f"conflict_status={conflict_status}",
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
