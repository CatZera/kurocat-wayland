#!/usr/bin/env python3
"""Fetch official KuroCat upstream releases/commits/diffs and send plain-language Feishu digest cards.

Pure Python 3 standard library implementation for Antigravity Cloud Automation
and local read-only diagnostics (see docs/upstream-digest-runbook.md and ADR 0006).
"""

from __future__ import annotations

import argparse
import base64
import copy
from datetime import datetime, time as dt_time, timedelta, timezone
import hashlib
import hmac
import json
import os
import re
import subprocess
import sys
import tempfile
import time
from typing import Any, Callable
import urllib.error
import urllib.parse
import urllib.request
from zoneinfo import ZoneInfo

USER_AGENT = "kurocat-wayland-upstream-digest"
GIT_EMPTY_TREE_SHA = "4b825dc642cb6eb9a060e54bf8d69288fbee4904"
CST_TZ = ZoneInfo("Asia/Shanghai")
EARLY_CRON_GRACE = timedelta(minutes=15)

LOCKFILES = frozenset(
    {
        "Cargo.lock",
        "package-lock.json",
        "pnpm-lock.yaml",
        "yarn.lock",
    }
)

# ADR 0006 risk tiers mirrored verbatim from scripts/check-upstream.sh:
# - HIGH: Visit wire protocol, Drop-In Profile settings schema, client UID / cat storage.
# - MEDIUM: 2D cat rendering/palettes, audio assets, Linux input/windowing reference, main UI.
# - LOW: docs, i18n, non-Linux platform modules, build scripts, etc.
HIGH_PATTERNS = [
    r"^src/visit/",
    r"^src-tauri/src/visit",
    r"^src-tauri/src/config\.rs$",
    r"^src-tauri/src/cats\.rs$",
    r"^src-tauri/src/updater\.rs$",
    r"^src-tauri/tauri(\.[^/]+)?\.conf\.json$",
]

MEDIUM_PATTERNS = [
    r"^src/(catEngine|cat2dMath|builtinCats|catSkins|animeChibi2dRenderer|dafeiyuRenderer|plazaSprite2dRenderer|catNameTag|catNameTag2d|bubbleAnchor|askBubble|overheadStack|petInteraction|deskOptions|keyboardLayout|pounceTrajectories)\.ts$",
    r"^src/audio\.ts$",
    r"^src/assets/audio/",
    r"^src-tauri/src/(input_hook|linux_webview|privacy|tray|panel|bubble_headroom)\.rs$",
    r"^src-tauri/native/modifier_mapping\.c$",
    r"^src/(main|menuMain)\.ts$",
    r"^(index|menu|visit-guest)\.html$",
]

HIGH_RE = [re.compile(p) for p in HIGH_PATTERNS]
MEDIUM_RE = [re.compile(p) for p in MEDIUM_PATTERNS]

ALLOWED_CARD_TEMPLATES = frozenset(
    {"red", "orange", "blue", "green", "indigo", "wathet"}
)
MAX_CARD_JSON_BYTES = 22000
MAX_CARD_ACTIONS = 4
CARD_TRUNCATION_NOTICE = "\n\n…（内容较长已自动截断，请点击下方按钮查看完整详情）"


def classify_file(path: str) -> str:
    """Classify an upstream repository file path per ADR 0006 risk tiers."""
    if any(r.search(path) for r in HIGH_RE):
        return "high"
    if any(r.search(path) for r in MEDIUM_RE):
        return "medium"
    return "low"


def build_risk_summary(changed_files: list[str]) -> dict[str, Any]:
    """Group changed file paths into ADR 0006 risk buckets."""
    unique_sorted = sorted(set(f for f in changed_files if f))
    high_files: list[str] = []
    medium_files: list[str] = []
    low_files: list[str] = []
    for path in unique_sorted:
        tier = classify_file(path)
        if tier == "high":
            high_files.append(path)
        elif tier == "medium":
            medium_files.append(path)
        else:
            low_files.append(path)

    if high_files:
        level = "high"
    elif medium_files:
        level = "medium"
    elif low_files:
        level = "low"
    else:
        level = "none"

    return {
        "level": level,
        "high_files": high_files,
        "medium_files": medium_files,
        "low_files": low_files,
    }


def is_lockfile(path: str) -> bool:
    return os.path.basename(path) in LOCKFILES


def truncate_utf8(
    text: str,
    max_bytes: int,
    suffix: str = "\n\n... [truncated]",
) -> tuple[str, bool]:
    """Truncate text cleanly on a UTF-8 character boundary within max_bytes."""
    if max_bytes <= 0:
        return "", bool(text)
    encoded = text.encode("utf-8")
    if len(encoded) <= max_bytes:
        return text, False
    suffix_bytes = suffix.encode("utf-8")
    if max_bytes <= len(suffix_bytes):
        return encoded[:max_bytes].decode("utf-8", errors="ignore"), True
    budget = max_bytes - len(suffix_bytes)
    clipped = encoded[:budget].decode("utf-8", errors="ignore").rstrip()
    return clipped + suffix, True


def parse_iso_datetime(value: str, default_tz: ZoneInfo | timezone = timezone.utc) -> datetime:
    """Parse ISO-8601 timestamp (including trailing 'Z') into a timezone-aware datetime."""
    raw = value.strip()
    if raw.endswith(("Z", "z")):
        raw = raw[:-1] + "+00:00"
    dt = datetime.fromisoformat(raw)
    if dt.tzinfo is None:
        dt = dt.replace(tzinfo=default_tz)
    return dt


def format_utc_iso(dt: datetime) -> str:
    return dt.astimezone(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def format_cst(dt: datetime) -> str:
    return dt.astimezone(CST_TZ).strftime("%Y-%m-%d %H:%M:%S CST")


def compute_window(
    now: datetime,
    *,
    tz_name: str = "Asia/Shanghai",
    anchor_hour: int = 9,
    window_hours: float = 24.0,
    since_hours: float | None = None,
    since_iso: str | None = None,
    until_iso: str | None = None,
) -> tuple[str, datetime, datetime, bool]:
    """Compute (window_mode, window_start, window_end, inclusive_end).

    - Explicit mode (--since-iso / --until-iso): [window_start, window_end], inclusive_end=True.
    - Rolling lookback (--since-hours): [now - since_hours, now], inclusive_end=True.
    - Anchored daily mode (default): [window_end - window_hours, window_end), inclusive_end=False,
      where window_end snaps to today's anchor_hour:00 in tz if now >= today_anchor or within
      15 minutes early grace; otherwise yesterday's anchor_hour:00.
    """
    if not (0 <= anchor_hour <= 23):
        raise ValueError(f"anchor_hour must be in 0..23 (got {anchor_hour})")
    if window_hours <= 0:
        raise ValueError(f"window_hours must be positive (got {window_hours})")

    tz = ZoneInfo(tz_name)
    if now.tzinfo is None:
        now_tz = now.replace(tzinfo=tz)
    else:
        now_tz = now.astimezone(tz)

    if since_iso is not None or until_iso is not None:
        end_dt = parse_iso_datetime(until_iso, tz) if until_iso else now_tz
        start_dt = (
            parse_iso_datetime(since_iso, tz)
            if since_iso
            else (end_dt - timedelta(hours=window_hours))
        )
        if start_dt > end_dt:
            raise ValueError(
                f"since_iso ({format_utc_iso(start_dt)}) must not be after until_iso ({format_utc_iso(end_dt)})"
            )
        return "explicit", start_dt, end_dt, True

    if since_hours is not None:
        if since_hours <= 0:
            raise ValueError(f"since_hours must be positive (got {since_hours})")
        end_dt = now_tz
        start_dt = end_dt - timedelta(hours=since_hours)
        return "since_hours", start_dt, end_dt, True

    today_anchor = datetime.combine(
        now_tz.date(), dt_time(hour=anchor_hour, minute=0, second=0), tzinfo=tz
    )
    if now_tz >= today_anchor or (today_anchor - now_tz) <= EARLY_CRON_GRACE:
        end_dt = today_anchor
    else:
        yesterday = now_tz.date() - timedelta(days=1)
        end_dt = datetime.combine(
            yesterday, dt_time(hour=anchor_hour, minute=0, second=0), tzinfo=tz
        )
    start_dt = end_dt - timedelta(hours=window_hours)
    return "anchored", start_dt, end_dt, False


def in_window(
    ts: datetime,
    window_start: datetime,
    window_end: datetime,
    inclusive_end: bool,
) -> bool:
    if inclusive_end:
        return window_start <= ts <= window_end
    return window_start <= ts < window_end


def _github_headers() -> dict[str, str]:
    headers = {
        "Accept": "application/vnd.github+json",
        "User-Agent": USER_AGENT,
    }
    token = (
        os.environ.get("DAILY_UPSTREAM_GITHUB_TOKEN", "").strip()
        or os.environ.get("GITHUB_TOKEN", "").strip()
    )
    if token:
        headers["Authorization"] = f"Bearer {token}"
    return headers


def github_api_get_json(url: str, timeout: int = 20) -> Any:
    req = urllib.request.Request(url, headers=_github_headers(), method="GET")
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        raw = resp.read().decode("utf-8", errors="replace")
    return json.loads(raw)


def filter_and_format_releases(
    raw_releases: list[dict[str, Any]],
    window_start: datetime,
    window_end: datetime,
    inclusive_end: bool,
    max_release_body_bytes: int,
) -> tuple[list[dict[str, Any]], dict[str, Any] | None, str | None]:
    """Filter GitHub API release payloads into (in_window_releases, latest_release, previous_release_tag)."""
    non_drafts: list[tuple[datetime, dict[str, Any]]] = []
    for item in raw_releases:
        if not isinstance(item, dict) or item.get("draft") is True:
            continue
        published_raw = item.get("published_at")
        tag_name = (item.get("tag_name") or "").strip()
        if not published_raw or not tag_name:
            continue
        try:
            published_dt = parse_iso_datetime(str(published_raw))
        except ValueError:
            continue
        non_drafts.append((published_dt, item))

    non_drafts.sort(key=lambda pair: pair[0], reverse=True)

    latest_release: dict[str, Any] | None = None
    if non_drafts:
        latest_dt, latest_raw = non_drafts[0]
        latest_release = {
            "tag_name": str(latest_raw.get("tag_name", "")).strip(),
            "name": str(latest_raw.get("name") or latest_raw.get("tag_name") or "").strip(),
            "published_at": format_utc_iso(latest_dt),
            "published_at_cst": format_cst(latest_dt),
            "prerelease": bool(latest_raw.get("prerelease", False)),
            "html_url": str(latest_raw.get("html_url") or "").strip(),
        }

    in_window_releases: list[dict[str, Any]] = []
    in_window_indices: list[int] = []
    for idx, (pub_dt, item) in enumerate(non_drafts):
        if in_window(pub_dt, window_start, window_end, inclusive_end):
            body_raw = str(item.get("body") or "")
            body_text, body_truncated = truncate_utf8(
                body_raw,
                max_release_body_bytes,
                suffix="\n\n... [release notes truncated]",
            )
            in_window_releases.append(
                {
                    "tag_name": str(item.get("tag_name", "")).strip(),
                    "name": str(item.get("name") or item.get("tag_name") or "").strip(),
                    "published_at": format_utc_iso(pub_dt),
                    "published_at_cst": format_cst(pub_dt),
                    "prerelease": bool(item.get("prerelease", False)),
                    "html_url": str(item.get("html_url") or "").strip(),
                    "body": body_text,
                    "body_truncated": body_truncated,
                }
            )
            in_window_indices.append(idx)

    previous_release_tag: str | None = None
    if in_window_indices:
        oldest_in_window_idx = max(in_window_indices)
        if oldest_in_window_idx + 1 < len(non_drafts):
            previous_release_tag = str(
                non_drafts[oldest_in_window_idx + 1][1].get("tag_name", "")
            ).strip() or None

    return in_window_releases, latest_release, previous_release_tag


def fetch_github_releases(
    repo: str,
    window_start: datetime,
    window_end: datetime,
    inclusive_end: bool,
    max_release_body_bytes: int,
    warnings: list[str],
    api_getter: Callable[[str], Any] = github_api_get_json,
) -> tuple[list[dict[str, Any]], dict[str, Any] | None, str | None]:
    url = f"https://api.github.com/repos/{repo}/releases?per_page=10"
    try:
        payload = api_getter(url)
        if not isinstance(payload, list):
            warnings.append("GitHub Releases API returned non-list JSON payload.")
            return [], None, None
    except urllib.error.HTTPError as exc:
        warnings.append(f"GitHub Releases API HTTP {exc.code} while fetching {repo} releases.")
        return [], None, None
    except (urllib.error.URLError, TimeoutError, OSError, json.JSONDecodeError) as exc:
        warnings.append(f"GitHub Releases API error while fetching {repo} releases: {exc}")
        return [], None, None

    return filter_and_format_releases(
        payload,
        window_start=window_start,
        window_end=window_end,
        inclusive_end=inclusive_end,
        max_release_body_bytes=max_release_body_bytes,
    )


def _clean_git_env() -> dict[str, str]:
    env = dict(os.environ)
    for var in (
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ):
        env.pop(var, None)
    env["GIT_TERMINAL_PROMPT"] = "0"
    env["LC_ALL"] = "C"
    return env


def _run_git(tmpdir: str, args: list[str], timeout: int = 60) -> subprocess.CompletedProcess[str]:
    cmd = ["git", "-C", tmpdir, "-c", "protocol.file.allow=always", *args]
    return subprocess.run(
        cmd,
        env=_clean_git_env(),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
        check=False,
    )


def _read_shallow_shas(tmpdir: str) -> set[str]:
    shallow_path = os.path.join(tmpdir, "shallow")
    if not os.path.exists(shallow_path):
        return set()
    with open(shallow_path, "r", encoding="utf-8", errors="replace") as fh:
        return {line.strip() for line in fh if line.strip()}


def _parse_git_log(tmpdir: str, rev_spec: str, extra_args: list[str] | None = None) -> list[dict[str, Any]]:
    fmt = "%x1e%H%x00%h%x00%cI%x00%an%x00%s%x00%b%x00%P"
    cmd_args = ["log", *(extra_args or []), f"--format={fmt}", rev_spec]
    res = _run_git(tmpdir, cmd_args)
    if res.returncode != 0:
        return []
    records: list[dict[str, Any]] = []
    for chunk in res.stdout.split("\x1e"):
        if not chunk.strip():
            continue
        parts = chunk.split("\x00")
        if len(parts) < 7:
            continue
        sha, short_sha, c_iso, author, subject, body, parents_raw = parts[:7]
        sha = sha.strip()
        c_iso = c_iso.strip()
        if not sha or not c_iso:
            continue
        try:
            c_dt = parse_iso_datetime(c_iso)
        except ValueError:
            continue
        records.append(
            {
                "sha": sha,
                "short_sha": short_sha.strip() or sha[:7],
                "committer_dt": c_dt,
                "committer_date": format_utc_iso(c_dt),
                "committer_date_cst": format_cst(c_dt),
                "author": author.strip(),
                "subject": subject.strip(),
                "body": body.strip(),
                "parents": [p for p in parents_raw.strip().split() if p],
            }
        )
    return records


def _format_commit_output(record: dict[str, Any], repo: str) -> dict[str, Any]:
    return {
        "sha": record["sha"],
        "short_sha": record["short_sha"],
        "committer_date": record["committer_date"],
        "committer_date_cst": record["committer_date_cst"],
        "author": record["author"],
        "subject": record["subject"],
        "body": record["body"],
        "url": f"https://github.com/{repo}/commit/{record['sha']}",
    }


def _is_binary_patch(patch_text: str) -> bool:
    for line in patch_text.splitlines()[:12]:
        if line.startswith("Binary files ") or line.startswith("GIT binary patch"):
            return True
    return False


def assemble_prioritized_diffs(
    risk_summary: dict[str, Any],
    patch_lookup: Callable[[str], tuple[str, bool]],
    max_diff_bytes: int,
) -> list[dict[str, Any]]:
    """Build ordered (high -> medium -> low) unified diff list skipping binaries & lockfiles."""
    ordered_files: list[tuple[str, str]] = (
        [(p, "high") for p in risk_summary["high_files"]]
        + [(p, "medium") for p in risk_summary["medium_files"]]
        + [(p, "low") for p in risk_summary["low_files"]]
    )

    remaining_bytes = max(0, max_diff_bytes)
    diffs: list[dict[str, Any]] = []

    for path, risk in ordered_files:
        if is_lockfile(path):
            continue
        patch_text, is_binary = patch_lookup(path)
        if is_binary or _is_binary_patch(patch_text):
            continue
        if not patch_text:
            continue

        if remaining_bytes <= 0:
            diffs.append(
                {
                    "path": path,
                    "risk": risk,
                    "patch": "",
                    "truncated": True,
                }
            )
            continue

        patch_bytes = len(patch_text.encode("utf-8"))
        if patch_bytes <= remaining_bytes:
            diffs.append(
                {
                    "path": path,
                    "risk": risk,
                    "patch": patch_text,
                    "truncated": False,
                }
            )
            remaining_bytes -= patch_bytes
        else:
            clipped, _ = truncate_utf8(
                patch_text,
                remaining_bytes,
                suffix="\n... [diff truncated]",
            )
            diffs.append(
                {
                    "path": path,
                    "risk": risk,
                    "patch": clipped,
                    "truncated": True,
                }
            )
            remaining_bytes = 0

    return diffs


def _collect_git_range_files(tmpdir: str, base_sha: str, head_sha: str) -> tuple[list[str], set[str]]:
    """Return (changed_files, binary_files) between base_sha and head_sha."""
    res = _run_git(tmpdir, ["diff", "--numstat", base_sha, head_sha])
    if res.returncode != 0:
        name_res = _run_git(tmpdir, ["diff", "--name-only", base_sha, head_sha])
        files = [line.strip() for line in name_res.stdout.splitlines() if line.strip()]
        return files, set()

    changed: list[str] = []
    binaries: set[str] = set()
    # Also run --name-only so rename paths resolve cleanly to post-image path without brace syntax.
    name_res = _run_git(tmpdir, ["diff", "--name-only", base_sha, head_sha])
    if name_res.returncode == 0:
        changed = [line.strip() for line in name_res.stdout.splitlines() if line.strip()]

    for line in res.stdout.splitlines():
        parts = line.split("\t", 2)
        if len(parts) == 3:
            added, deleted, raw_path = parts
            path = raw_path.strip()
            if not changed and path:
                changed.append(path)
            if added == "-" and deleted == "-":
                binaries.add(path)
    return changed, binaries


def fetch_commits_via_git(
    repo: str,
    branch: str,
    window_start: datetime,
    window_end: datetime,
    inclusive_end: bool,
    in_window_releases: list[dict[str, Any]],
    previous_release_tag: str | None,
    max_diff_bytes: int,
    warnings: list[str],
    git_url: str | None = None,
) -> dict[str, Any]:
    """Fetch upstream commits & unified diffs inside a temporary bare git repository."""
    remote_url = git_url or f"https://github.com/{repo}.git"

    with tempfile.TemporaryDirectory(prefix="kurocat-upstream-digest-") as tmpdir:
        init_res = _run_git(tmpdir, ["init", "--bare"])
        if init_res.returncode != 0:
            raise RuntimeError(f"git init --bare failed: {init_res.stderr.strip()}")

        fetch_res = _run_git(
            tmpdir,
            [
                "fetch",
                "--no-tags",
                "--filter=blob:none",
                "--depth=80",
                remote_url,
                branch,
            ],
            timeout=90,
        )
        if fetch_res.returncode != 0:
            err_msg = fetch_res.stderr.strip().splitlines()[-1] if fetch_res.stderr.strip() else "unknown git error"
            raise RuntimeError(err_msg)

        all_log = _parse_git_log(tmpdir, "FETCH_HEAD")
        shallow_shas = _read_shallow_shas(tmpdir)

        # Deepen if shallow history did not reach past window_start yet.
        if all_log and all_log[-1]["sha"] in shallow_shas and all_log[-1]["committer_dt"] >= window_start:
            _run_git(
                tmpdir,
                [
                    "fetch",
                    "--no-tags",
                    "--filter=blob:none",
                    "--deepen=170",
                    remote_url,
                    branch,
                ],
                timeout=90,
            )
            all_log = _parse_git_log(tmpdir, "FETCH_HEAD")
            shallow_shas = _read_shallow_shas(tmpdir)

        branch_in_window = [
            rec
            for rec in all_log
            if in_window(rec["committer_dt"], window_start, window_end, inclusive_end)
        ]

        # Ensure the oldest in-window commit's parent object is available locally.
        if branch_in_window and branch_in_window[-1]["sha"] in shallow_shas:
            _run_git(
                tmpdir,
                [
                    "fetch",
                    "--no-tags",
                    "--filter=blob:none",
                    "--deepen=50",
                    remote_url,
                    branch,
                ],
                timeout=90,
            )
            all_log = _parse_git_log(tmpdir, "FETCH_HEAD")
            shallow_shas = _read_shallow_shas(tmpdir)
            branch_in_window = [
                rec
                for rec in all_log
                if in_window(rec["committer_dt"], window_start, window_end, inclusive_end)
            ]

        commits_out: list[dict[str, Any]] = [
            _format_commit_output(rec, repo) for rec in branch_in_window
        ]
        seen_shas: set[str] = {rec["sha"] for rec in branch_in_window}

        compare_url: str | None = None
        file_ranges: dict[str, tuple[str, str]] = {}
        binary_paths: set[str] = set()
        diff_stat_parts: list[str] = []

        if branch_in_window:
            first_parent_log = _parse_git_log(tmpdir, "FETCH_HEAD", extra_args=["--first-parent"])
            fp_in_window = [
                rec
                for rec in first_parent_log
                if in_window(rec["committer_dt"], window_start, window_end, inclusive_end)
            ]
            newest_sha = (fp_in_window[0] if fp_in_window else branch_in_window[0])["sha"]
            oldest_rec = fp_in_window[-1] if fp_in_window else branch_in_window[-1]

            parent_res = _run_git(tmpdir, ["rev-parse", "--verify", f"{oldest_rec['sha']}^1^{{commit}}"])
            if parent_res.returncode == 0 and parent_res.stdout.strip():
                base_sha = parent_res.stdout.strip()
                anc_res = _run_git(tmpdir, ["merge-base", "--is-ancestor", base_sha, newest_sha])
                if anc_res.returncode != 0:
                    mb_res = _run_git(tmpdir, ["merge-base", base_sha, newest_sha])
                    if mb_res.returncode == 0 and mb_res.stdout.strip():
                        base_sha = mb_res.stdout.strip()
                compare_url = f"https://github.com/{repo}/compare/{base_sha[:7]}...{newest_sha[:7]}"
            else:
                base_sha = GIT_EMPTY_TREE_SHA
                compare_url = f"https://github.com/{repo}/commit/{newest_sha}"

            changed_files, bin_files = _collect_git_range_files(tmpdir, base_sha, newest_sha)
            for fpath in changed_files:
                file_ranges[fpath] = (base_sha, newest_sha)
            binary_paths.update(bin_files)

            stat_res = _run_git(tmpdir, ["diff", "--stat", "--no-color", base_sha, newest_sha])
            if stat_res.returncode == 0 and stat_res.stdout.strip():
                diff_stat_parts.append(stat_res.stdout.strip())

        release_compare_url: str | None = None
        if in_window_releases and previous_release_tag:
            latest_tag = in_window_releases[0]["tag_name"]
            if latest_tag and latest_tag != previous_release_tag:
                release_compare_url = (
                    f"https://github.com/{repo}/compare/{previous_release_tag}...{latest_tag}"
                )
                tag_fetch = _run_git(
                    tmpdir,
                    [
                        "fetch",
                        "--no-tags",
                        "--filter=blob:none",
                        "--depth=80",
                        remote_url,
                        f"refs/tags/{previous_release_tag}:refs/tags/{previous_release_tag}",
                        f"refs/tags/{latest_tag}:refs/tags/{latest_tag}",
                    ],
                    timeout=90,
                )
                if tag_fetch.returncode == 0:
                    prev_ref = f"refs/tags/{previous_release_tag}^{{commit}}"
                    latest_ref = f"refs/tags/{latest_tag}^{{commit}}"
                    prev_rev = _run_git(tmpdir, ["rev-parse", "--verify", prev_ref])
                    latest_rev = _run_git(tmpdir, ["rev-parse", "--verify", latest_ref])
                    if prev_rev.returncode == 0 and latest_rev.returncode == 0:
                        prev_sha = prev_rev.stdout.strip()
                        latest_tag_sha = latest_rev.stdout.strip()
                        anc = _run_git(tmpdir, ["merge-base", "--is-ancestor", prev_sha, latest_tag_sha])
                        if anc.returncode != 0:
                            _run_git(
                                tmpdir,
                                [
                                    "fetch",
                                    "--no-tags",
                                    "--filter=blob:none",
                                    "--deepen=150",
                                    remote_url,
                                    f"refs/tags/{previous_release_tag}:refs/tags/{previous_release_tag}",
                                    f"refs/tags/{latest_tag}:refs/tags/{latest_tag}",
                                ],
                                timeout=90,
                            )
                            anc = _run_git(tmpdir, ["merge-base", "--is-ancestor", prev_sha, latest_tag_sha])

                        if anc.returncode == 0:
                            tag_commits = _parse_git_log(tmpdir, f"{prev_sha}..{latest_tag_sha}")
                            for rec in tag_commits:
                                if rec["sha"] not in seen_shas:
                                    seen_shas.add(rec["sha"])
                                    entry = _format_commit_output(rec, repo)
                                    entry["from_release_range"] = f"{previous_release_tag}..{latest_tag}"
                                    commits_out.append(entry)

                            tag_files, tag_bins = _collect_git_range_files(tmpdir, prev_sha, latest_tag_sha)
                            added_tag_files = False
                            for fpath in tag_files:
                                if fpath not in file_ranges:
                                    file_ranges[fpath] = (prev_sha, latest_tag_sha)
                                    added_tag_files = True
                            binary_paths.update(tag_bins)

                            if added_tag_files and not diff_stat_parts:
                                stat_res = _run_git(
                                    tmpdir,
                                    ["diff", "--stat", "--no-color", prev_sha, latest_tag_sha],
                                )
                                if stat_res.returncode == 0 and stat_res.stdout.strip():
                                    diff_stat_parts.append(stat_res.stdout.strip())
                else:
                    warnings.append(
                        f"Could not git-fetch release tags ({previous_release_tag}..{latest_tag}) for tag diff inspection."
                    )

        risk_summary = build_risk_summary(list(file_ranges.keys()))

        def _lookup_git_patch(path: str) -> tuple[str, bool]:
            if path in binary_paths:
                return "", True
            base_s, head_s = file_ranges[path]
            patch_res = _run_git(
                tmpdir,
                ["diff", "--unified=3", "--no-color", base_s, head_s, "--", path],
            )
            if patch_res.returncode != 0:
                return "", False
            text = patch_res.stdout
            return text, _is_binary_patch(text)

        diffs = assemble_prioritized_diffs(
            risk_summary=risk_summary,
            patch_lookup=_lookup_git_patch,
            max_diff_bytes=max_diff_bytes,
        )

        return {
            "commits": commits_out,
            "compare_url": compare_url,
            "release_compare_url": release_compare_url,
            "risk_summary": risk_summary,
            "diff_stat": "\n\n".join(diff_stat_parts),
            "diffs": diffs,
        }


def fetch_commits_via_api_fallback(
    repo: str,
    branch: str,
    window_start: datetime,
    window_end: datetime,
    inclusive_end: bool,
    in_window_releases: list[dict[str, Any]],
    previous_release_tag: str | None,
    max_diff_bytes: int,
    warnings: list[str],
    api_getter: Callable[[str], Any] = github_api_get_json,
) -> dict[str, Any]:
    """Fallback to GitHub Commits REST API when git fetch fails."""
    params = urllib.parse.urlencode(
        {
            "sha": branch,
            "since": format_utc_iso(window_start),
            "until": format_utc_iso(window_end),
            "per_page": "50",
        }
    )
    list_url = f"https://api.github.com/repos/{repo}/commits?{params}"

    release_compare_url: str | None = None
    if in_window_releases and previous_release_tag:
        latest_tag = in_window_releases[0]["tag_name"]
        if latest_tag and latest_tag != previous_release_tag:
            release_compare_url = (
                f"https://github.com/{repo}/compare/{previous_release_tag}...{latest_tag}"
            )

    try:
        raw_commits = api_getter(list_url)
        if not isinstance(raw_commits, list):
            warnings.append("GitHub Commits API returned non-list payload.")
            raw_commits = []
    except Exception as exc:  # noqa: BLE001
        warnings.append(f"GitHub Commits API fallback failed: {exc}")
        return {
            "commits": [],
            "compare_url": None,
            "release_compare_url": release_compare_url,
            "risk_summary": build_risk_summary([]),
            "diff_stat": "",
            "diffs": [],
        }

    commits_out: list[dict[str, Any]] = []
    parent_by_sha: dict[str, str] = {}
    for item in raw_commits:
        if not isinstance(item, dict):
            continue
        sha = str(item.get("sha") or "").strip()
        commit_meta = item.get("commit") or {}
        committer = commit_meta.get("committer") or {}
        author_meta = commit_meta.get("author") or {}
        c_date_raw = str(committer.get("date") or author_meta.get("date") or "").strip()
        if not sha or not c_date_raw:
            continue
        try:
            c_dt = parse_iso_datetime(c_date_raw)
        except ValueError:
            continue
        if not in_window(c_dt, window_start, window_end, inclusive_end):
            continue

        msg = str(commit_meta.get("message") or "")
        lines = msg.splitlines()
        subject = lines[0].strip() if lines else ""
        body = "\n".join(lines[1:]).strip() if len(lines) > 1 else ""
        parents = item.get("parents") or []
        if parents and isinstance(parents[0], dict) and parents[0].get("sha"):
            parent_by_sha[sha] = str(parents[0]["sha"]).strip()

        commits_out.append(
            {
                "sha": sha,
                "short_sha": sha[:7],
                "committer_date": format_utc_iso(c_dt),
                "committer_date_cst": format_cst(c_dt),
                "author": str(author_meta.get("name") or committer.get("name") or "").strip(),
                "subject": subject,
                "body": body,
                "url": str(item.get("html_url") or f"https://github.com/{repo}/commit/{sha}").strip(),
            }
        )

    compare_url: str | None = None
    if commits_out:
        newest_sha = commits_out[0]["sha"]
        oldest_sha = commits_out[-1]["sha"]
        base_sha = parent_by_sha.get(oldest_sha)
        if base_sha:
            compare_url = f"https://github.com/{repo}/compare/{base_sha[:7]}...{newest_sha[:7]}"
        else:
            compare_url = f"https://github.com/{repo}/commit/{newest_sha}"

    max_detail_commits = 15
    if len(commits_out) > max_detail_commits:
        warnings.append(
            f"GitHub Commits API fallback capped per-commit patch fetches at {max_detail_commits} of {len(commits_out)} commits."
        )

    patches_by_file: dict[str, list[str]] = {}
    stats_by_file: dict[str, tuple[int, int]] = {}
    binary_files: set[str] = set()
    all_files: list[str] = []

    # Iterate oldest -> newest so aggregated patches read chronologically.
    for commit_item in reversed(commits_out[:max_detail_commits]):
        sha = commit_item["sha"]
        detail_url = f"https://api.github.com/repos/{repo}/commits/{sha}"
        try:
            detail = api_getter(detail_url)
        except Exception as exc:  # noqa: BLE001
            warnings.append(f"Failed to fetch commit detail for {sha[:7]}: {exc}")
            continue
        for fobj in detail.get("files") or []:
            if not isinstance(fobj, dict):
                continue
            fname = str(fobj.get("filename") or "").strip()
            if not fname:
                continue
            all_files.append(fname)
            adds = int(fobj.get("additions") or 0)
            dels = int(fobj.get("deletions") or 0)
            prev_a, prev_d = stats_by_file.get(fname, (0, 0))
            stats_by_file[fname] = (prev_a + adds, prev_d + dels)
            patch = fobj.get("patch")
            if isinstance(patch, str) and patch.strip():
                header = f"--- a/{fname}\n+++ b/{fname}\n"
                patches_by_file.setdefault(fname, []).append(header + patch)
            elif fobj.get("status") not in ("renamed", "removed") and (adds == 0 and dels == 0):
                binary_files.add(fname)

    risk_summary = build_risk_summary(all_files)
    stat_lines = [
        f" {path} | +{adds} -{dels}"
        for path, (adds, dels) in sorted(stats_by_file.items())
    ]

    def _lookup_api_patch(path: str) -> tuple[str, bool]:
        chunks = patches_by_file.get(path)
        if not chunks:
            return "", path in binary_files
        return "\n".join(chunks), False

    diffs = assemble_prioritized_diffs(
        risk_summary=risk_summary,
        patch_lookup=_lookup_api_patch,
        max_diff_bytes=max_diff_bytes,
    )

    return {
        "commits": commits_out,
        "compare_url": compare_url,
        "release_compare_url": release_compare_url,
        "risk_summary": risk_summary,
        "diff_stat": "\n".join(stat_lines),
        "diffs": diffs,
    }


def build_digest_payload(
    *,
    repo: str = "qianyiai/KuroCat",
    branch: str = "main",
    anchor_hour: int = 9,
    tz_name: str = "Asia/Shanghai",
    window_hours: float = 24.0,
    since_hours: float | None = None,
    since_iso: str | None = None,
    until_iso: str | None = None,
    max_diff_bytes: int = 40000,
    max_release_body_bytes: int = 20000,
    now: datetime | None = None,
    git_url: str | None = None,
    api_getter: Callable[[str], Any] = github_api_get_json,
    git_fetcher: Callable[..., dict[str, Any]] = fetch_commits_via_git,
) -> dict[str, Any]:
    """Execute the full `fetch` pipeline and return the structured digest JSON dict."""
    checked_now = now or datetime.now(timezone.utc)
    window_mode, window_start, window_end, inclusive_end = compute_window(
        checked_now,
        tz_name=tz_name,
        anchor_hour=anchor_hour,
        window_hours=window_hours,
        since_hours=since_hours,
        since_iso=since_iso,
        until_iso=until_iso,
    )

    warnings: list[str] = []
    releases, latest_release, previous_release_tag = fetch_github_releases(
        repo=repo,
        window_start=window_start,
        window_end=window_end,
        inclusive_end=inclusive_end,
        max_release_body_bytes=max_release_body_bytes,
        warnings=warnings,
        api_getter=api_getter,
    )

    try:
        git_data = git_fetcher(
            repo=repo,
            branch=branch,
            window_start=window_start,
            window_end=window_end,
            inclusive_end=inclusive_end,
            in_window_releases=releases,
            previous_release_tag=previous_release_tag,
            max_diff_bytes=max_diff_bytes,
            warnings=warnings,
            git_url=git_url,
        )
    except Exception as exc:  # noqa: BLE001
        warnings.append(f"Temporary bare git fetch failed ({exc}); fell back to GitHub Commits API.")
        git_data = fetch_commits_via_api_fallback(
            repo=repo,
            branch=branch,
            window_start=window_start,
            window_end=window_end,
            inclusive_end=inclusive_end,
            in_window_releases=releases,
            previous_release_tag=previous_release_tag,
            max_diff_bytes=max_diff_bytes,
            warnings=warnings,
            api_getter=api_getter,
        )

    commits = git_data["commits"]
    has_updates = bool(releases or commits)

    return {
        "repo": repo,
        "branch": branch,
        "checked_at_cst": format_cst(checked_now),
        "window_mode": window_mode,
        "window_start": format_utc_iso(window_start),
        "window_end": format_utc_iso(window_end),
        "window_start_cst": format_cst(window_start),
        "window_end_cst": format_cst(window_end),
        "has_updates": has_updates,
        "releases": releases,
        "latest_release": latest_release,
        "previous_release_tag": previous_release_tag,
        "commits": commits,
        "compare_url": git_data["compare_url"],
        "release_compare_url": git_data["release_compare_url"],
        "risk_summary": git_data["risk_summary"],
        "diff_stat": git_data["diff_stat"],
        "diffs": git_data["diffs"],
        "warnings": warnings,
    }


def is_safe_https_url(url: Any) -> bool:
    if not isinstance(url, str):
        return False
    cleaned = url.strip()
    if not cleaned or any(ch.isspace() for ch in cleaned):
        return False
    parsed = urllib.parse.urlparse(cleaned)
    return parsed.scheme == "https" and bool(parsed.netloc)


def compute_feishu_sign(timestamp: str, secret: str) -> str:
    """Compute Feishu custom bot HMAC-SHA256 signature (`base64(HMAC(timestamp + '\\n' + secret, ''))`)."""
    string_to_sign = f"{timestamp}\n{secret}"
    digest = hmac.new(
        string_to_sign.encode("utf-8"),
        b"",
        digestmod=hashlib.sha256,
    ).digest()
    return base64.b64encode(digest).decode("utf-8")


def _serialized_json_bytes(payload: dict[str, Any]) -> int:
    return len(json.dumps(payload, ensure_ascii=False, indent=2).encode("utf-8"))


def render_feishu_card(
    spec: dict[str, Any],
    *,
    max_card_bytes: int = MAX_CARD_JSON_BYTES,
) -> tuple[dict[str, Any], list[str]]:
    """Validate digest card input JSON and render a byte-bounded Feishu Interactive Card."""
    if not isinstance(spec, dict):
        raise ValueError("Card input JSON root must be an object.")

    title = spec.get("title")
    if not isinstance(title, str) or not title.strip():
        raise ValueError("Card 'title' must be a non-empty string.")
    title = title.strip()

    tldr = spec.get("tldr")
    if not isinstance(tldr, str) or not tldr.strip():
        raise ValueError("Card 'tldr' must be a non-empty string.")
    tldr = tldr.strip()

    render_warnings: list[str] = []

    raw_template = str(spec.get("template") or "blue").strip().lower()
    if raw_template in ALLOWED_CARD_TEMPLATES:
        template = raw_template
    else:
        render_warnings.append(
            f"Unrecognized card template {raw_template!r}; defaulted to 'blue'."
        )
        template = "blue"

    sections_raw = spec.get("sections") or []
    if not isinstance(sections_raw, list):
        raise ValueError("Card 'sections' must be a list.")
    sections: list[tuple[str, str]] = []
    for idx, sec in enumerate(sections_raw):
        if not isinstance(sec, dict):
            raise ValueError(f"Card section #{idx} must be an object.")
        heading = str(sec.get("heading") or "").strip()
        body = str(sec.get("body") or "").strip()
        if not heading and not body:
            continue
        sections.append((heading, body))

    glossary_raw = spec.get("glossary") or []
    if not isinstance(glossary_raw, list):
        raise ValueError("Card 'glossary' must be a list.")
    glossary_lines: list[str] = []
    for item in glossary_raw:
        if not isinstance(item, dict):
            continue
        term = str(item.get("term") or "").strip()
        plain = str(item.get("plain") or item.get("explanation") or "").strip()
        if term and plain:
            glossary_lines.append(f"- **{term}**：{plain}")
    glossary_body = "\n".join(glossary_lines)

    actions_raw = spec.get("actions") or []
    if not isinstance(actions_raw, list):
        raise ValueError("Card 'actions' must be a list.")
    button_elements: list[dict[str, Any]] = []
    for act in actions_raw:
        if not isinstance(act, dict):
            continue
        label = str(act.get("label") or "").strip()
        url = str(act.get("url") or "").strip()
        if not label:
            continue
        if not is_safe_https_url(url):
            render_warnings.append(f"Skipped non-HTTPS or invalid action URL for {label!r}.")
            continue
        button_elements.append(
            {
                "tag": "button",
                "text": {"tag": "plain_text", "content": label},
                "type": "primary" if bool(act.get("primary")) else "default",
                "url": url,
            }
        )
        if len(button_elements) >= MAX_CARD_ACTIONS:
            break

    footer = str(spec.get("footer") or "").strip()

    # Mutable text blocks so we can shrink oversized section bodies cleanly within max_card_bytes.
    tldr_body = tldr
    section_bodies = [body for _, body in sections]

    def _assemble() -> dict[str, Any]:
        elements: list[dict[str, Any]] = [
            {
                "tag": "div",
                "text": {
                    "tag": "lark_md",
                    "content": f"**💡 一句话人话结论**\n{tldr_body}",
                },
            }
        ]
        for (heading, _), body in zip(sections, section_bodies):
            elements.append({"tag": "hr"})
            content = f"**{heading}**\n{body}" if heading else body
            elements.append(
                {
                    "tag": "div",
                    "text": {"tag": "lark_md", "content": content},
                }
            )
        if glossary_body:
            elements.append({"tag": "hr"})
            elements.append(
                {
                    "tag": "div",
                    "text": {
                        "tag": "lark_md",
                        "content": f"**📖 专业名词白话解释**\n{glossary_body}",
                    },
                }
            )
        if button_elements:
            elements.append({"tag": "hr"})
            elements.append({"tag": "action", "actions": button_elements})
        if footer:
            elements.append(
                {
                    "tag": "note",
                    "elements": [{"tag": "plain_text", "content": footer}],
                }
            )
        return {
            "msg_type": "interactive",
            "card": {
                "config": {"wide_screen_mode": True},
                "header": {
                    "template": template,
                    "title": {"tag": "plain_text", "content": title},
                },
                "elements": elements,
            },
        }

    notice_bytes = len(CARD_TRUNCATION_NOTICE.encode("utf-8"))
    min_keep_bytes = notice_bytes + 64

    card = _assemble()
    for _ in range(32):
        current_size = _serialized_json_bytes(card)
        if current_size <= max_card_bytes:
            break
        excess = current_size - max_card_bytes

        # Prefer truncating the longest section body first; fall back to glossary or tldr if needed.
        best_sec_idx = -1
        best_sec_len = 0
        for idx, body in enumerate(section_bodies):
            blen = len(body.encode("utf-8"))
            if blen > best_sec_len:
                best_sec_len = blen
                best_sec_idx = idx

        if best_sec_idx >= 0 and best_sec_len > min_keep_bytes:
            cut = max(excess + 128, best_sec_len // 4)
            new_budget = max(min_keep_bytes, best_sec_len - cut)
            section_bodies[best_sec_idx], _ = truncate_utf8(
                section_bodies[best_sec_idx],
                new_budget,
                suffix=CARD_TRUNCATION_NOTICE,
            )
        elif len(glossary_body.encode("utf-8")) > min_keep_bytes:
            g_len = len(glossary_body.encode("utf-8"))
            cut = max(excess + 128, g_len // 4)
            glossary_body, _ = truncate_utf8(
                glossary_body,
                max(min_keep_bytes, g_len - cut),
                suffix=CARD_TRUNCATION_NOTICE,
            )
        elif len(tldr_body.encode("utf-8")) > min_keep_bytes:
            t_len = len(tldr_body.encode("utf-8"))
            cut = max(excess + 128, t_len // 4)
            tldr_body, _ = truncate_utf8(
                tldr_body,
                max(min_keep_bytes, t_len - cut),
                suffix=CARD_TRUNCATION_NOTICE,
            )
        else:
            break
        card = _assemble()

    return card, render_warnings


def post_feishu_card(
    card: dict[str, Any],
    *,
    webhook_url: str,
    webhook_secret: str = "",
    timeout: int = 15,
) -> tuple[int, int]:
    """Sign (if secret set) and POST rendered Feishu card payload; return (http_status, code)."""
    if not is_safe_https_url(webhook_url):
        raise ValueError("FEISHU_WEBHOOK_URL must be a valid https:// URL.")

    payload = copy.deepcopy(card)
    if webhook_secret:
        ts = str(int(time.time()))
        payload["timestamp"] = ts
        payload["sign"] = compute_feishu_sign(ts, webhook_secret)

    body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
    req = urllib.request.Request(
        webhook_url,
        data=body,
        headers={"Content-Type": "application/json; charset=utf-8"},
        method="POST",
    )

    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            status = resp.getcode()
            raw = resp.read().decode("utf-8", errors="replace")
    except urllib.error.HTTPError as exc:
        raw = exc.read().decode("utf-8", errors="replace")
        raise RuntimeError(f"Feishu HTTP {exc.code}: {raw[:300]}") from exc
    except urllib.error.URLError as exc:
        raise RuntimeError(f"Feishu request failed: {exc.reason}") from exc

    try:
        result = json.loads(raw) if raw else {}
    except json.JSONDecodeError:
        result = {}

    code = result.get("code", result.get("StatusCode"))
    if not (200 <= status < 300) or code != 0:
        msg = result.get("msg", result.get("StatusMessage", raw[:300]))
        raise RuntimeError(
            f"Feishu API rejected card payload (HTTP {status}, code={code}): {msg}"
        )

    return status, int(code)


def _write_json_output(data: dict[str, Any], out_path: str | None) -> None:
    serialized = json.dumps(data, ensure_ascii=False, indent=2) + "\n"
    if out_path:
        parent = os.path.dirname(os.path.abspath(out_path))
        if parent:
            os.makedirs(parent, exist_ok=True)
        with open(out_path, "w", encoding="utf-8") as fh:
            fh.write(serialized)
    else:
        sys.stdout.write(serialized)


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="fetch-upstream-digest.py",
        description="Fetch official KuroCat upstream releases/diffs and send plain-language Feishu cards.",
    )
    subparsers = parser.add_subparsers(dest="subcommand", required=True)

    fetch_p = subparsers.add_parser(
        "fetch",
        help="Fetch upstream GitHub releases, commits, ADR 0006 risk summary, and prioritized code diffs.",
    )
    fetch_p.add_argument("--repo", default="qianyiai/KuroCat", help="Upstream GitHub owner/repo.")
    fetch_p.add_argument("--branch", default="main", help="Upstream branch to inspect.")
    fetch_p.add_argument(
        "--anchor-hour",
        type=int,
        default=9,
        help="Daily window anchor hour (0..23) in --tz (default: 9).",
    )
    fetch_p.add_argument(
        "--tz",
        default="Asia/Shanghai",
        help="IANA timezone name for anchored window calculation (default: Asia/Shanghai).",
    )
    fetch_p.add_argument(
        "--window-hours",
        type=float,
        default=24.0,
        help="Lookback window duration in hours for anchored mode (default: 24.0).",
    )
    fetch_p.add_argument(
        "--since-hours",
        type=float,
        default=None,
        help="Override anchored mode with rolling [now - since_hours, now] window.",
    )
    fetch_p.add_argument(
        "--since-iso",
        default=None,
        help="Explicit ISO-8601 window start override.",
    )
    fetch_p.add_argument(
        "--until-iso",
        default=None,
        help="Explicit ISO-8601 window end override.",
    )
    fetch_p.add_argument(
        "--max-diff-bytes",
        type=int,
        default=40000,
        help="Maximum total UTF-8 bytes across unified code diffs (default: 40000).",
    )
    fetch_p.add_argument(
        "--max-release-body-bytes",
        type=int,
        default=20000,
        help="Maximum UTF-8 bytes per release changelog body (default: 20000).",
    )
    fetch_p.add_argument(
        "--out",
        default=None,
        help="Write output JSON to file path instead of stdout.",
    )

    send_p = subparsers.add_parser(
        "send-card",
        help="Render and send (or dry-run) a structured plain-language Feishu Interactive Card.",
    )
    send_p.add_argument(
        "--input",
        required=True,
        help="Path to structured digest card JSON file.",
    )
    send_p.add_argument(
        "--dry-run",
        action="store_true",
        help="Render and validate card JSON without sending any HTTP request.",
    )
    send_p.add_argument(
        "--out",
        default=None,
        help="Optional path to save the rendered Feishu Interactive Card JSON.",
    )

    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_arg_parser()
    args = parser.parse_args(argv)

    if args.subcommand == "fetch":
        try:
            digest = build_digest_payload(
                repo=args.repo,
                branch=args.branch,
                anchor_hour=args.anchor_hour,
                tz_name=args.tz,
                window_hours=args.window_hours,
                since_hours=args.since_hours,
                since_iso=args.since_iso,
                until_iso=args.until_iso,
                max_diff_bytes=args.max_diff_bytes,
                max_release_body_bytes=args.max_release_body_bytes,
            )
        except ValueError as exc:
            sys.stderr.write(f"Error: {exc}\n")
            return 2

        _write_json_output(digest, args.out)
        return 0

    if args.subcommand == "send-card":
        try:
            with open(args.input, "r", encoding="utf-8") as fh:
                card_spec = json.load(fh)
        except (OSError, json.JSONDecodeError) as exc:
            sys.stderr.write(f"Error reading card input JSON {args.input!r}: {exc}\n")
            return 1

        try:
            rendered_card, render_warnings = render_feishu_card(card_spec)
        except ValueError as exc:
            sys.stderr.write(f"Error validating card JSON: {exc}\n")
            return 2

        for warn in render_warnings:
            sys.stderr.write(f"Warning: {warn}\n")

        card_bytes = _serialized_json_bytes(rendered_card)
        if args.out or args.dry_run:
            if args.out:
                _write_json_output(rendered_card, args.out)
            elif args.dry_run:
                _write_json_output(rendered_card, None)

        if args.dry_run:
            sys.stderr.write(
                f"Dry-run: rendered Feishu card ({card_bytes} bytes); skipped HTTP delivery.\n"
            )
            return 0

        webhook_url = os.environ.get("FEISHU_WEBHOOK_URL", "").strip()
        webhook_secret = os.environ.get("FEISHU_WEBHOOK_SECRET", "")
        if not webhook_url:
            sys.stderr.write("Error: FEISHU_WEBHOOK_URL environment variable is not set.\n")
            return 1

        try:
            status, code = post_feishu_card(
                rendered_card,
                webhook_url=webhook_url,
                webhook_secret=webhook_secret,
            )
        except (ValueError, RuntimeError) as exc:
            sys.stderr.write(f"Error: {exc}\n")
            return 1

        print(
            f"Feishu digest card sent (HTTP {status}, code={code}, "
            f"signed={'yes' if webhook_secret else 'no'}, bytes={card_bytes})."
        )
        return 0

    return 2


if __name__ == "__main__":
    sys.exit(main())
