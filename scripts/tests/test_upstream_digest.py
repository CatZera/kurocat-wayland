import base64
from datetime import datetime, timezone
import hashlib
import hmac
import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import unittest
from zoneinfo import ZoneInfo


SCRIPT_PATH = os.path.abspath(
    os.path.join(os.path.dirname(__file__), "..", "fetch-upstream-digest.py")
)
_SPEC = importlib.util.spec_from_file_location("fetch_upstream_digest", SCRIPT_PATH)
assert _SPEC is not None and _SPEC.loader is not None
digest_mod = importlib.util.module_from_spec(_SPEC)
sys.modules["fetch_upstream_digest"] = digest_mod
_SPEC.loader.exec_module(digest_mod)

CST = ZoneInfo("Asia/Shanghai")


class TestWindowComputation(unittest.TestCase):
    def test_exact_0900_cst_anchor(self) -> None:
        now = datetime(2026, 12, 29, 9, 0, 0, tzinfo=CST)
        mode, start, end, inclusive = digest_mod.compute_window(now)
        self.assertEqual(mode, "anchored")
        self.assertFalse(inclusive)
        self.assertEqual(start, datetime(2026, 12, 28, 9, 0, 0, tzinfo=CST))
        self.assertEqual(end, datetime(2026, 12, 29, 9, 0, 0, tzinfo=CST))

    def test_after_anchor_0905_cst(self) -> None:
        now = datetime(2026, 12, 29, 9, 5, 0, tzinfo=CST)
        mode, start, end, inclusive = digest_mod.compute_window(now)
        self.assertEqual(mode, "anchored")
        self.assertFalse(inclusive)
        self.assertEqual(start, datetime(2026, 12, 28, 9, 0, 0, tzinfo=CST))
        self.assertEqual(end, datetime(2026, 12, 29, 9, 0, 0, tzinfo=CST))

    def test_early_cron_within_15m_grace_0850_cst(self) -> None:
        now = datetime(2026, 12, 29, 8, 50, 0, tzinfo=CST)
        mode, start, end, inclusive = digest_mod.compute_window(now)
        self.assertEqual(mode, "anchored")
        self.assertFalse(inclusive)
        self.assertEqual(start, datetime(2026, 12, 28, 9, 0, 0, tzinfo=CST))
        self.assertEqual(end, datetime(2026, 12, 29, 9, 0, 0, tzinfo=CST))

    def test_before_grace_0800_cst_uses_yesterday_anchor(self) -> None:
        now = datetime(2026, 12, 29, 8, 0, 0, tzinfo=CST)
        mode, start, end, inclusive = digest_mod.compute_window(now)
        self.assertEqual(mode, "anchored")
        self.assertFalse(inclusive)
        self.assertEqual(start, datetime(2026, 12, 27, 9, 0, 0, tzinfo=CST))
        self.assertEqual(end, datetime(2026, 12, 28, 9, 0, 0, tzinfo=CST))

    def test_since_hours_override(self) -> None:
        now = datetime(2026, 12, 29, 14, 30, 0, tzinfo=CST)
        mode, start, end, inclusive = digest_mod.compute_window(now, since_hours=48.0)
        self.assertEqual(mode, "since_hours")
        self.assertTrue(inclusive)
        self.assertEqual(end, now)
        self.assertEqual(start, datetime(2026, 12, 27, 14, 30, 0, tzinfo=CST))

    def test_adjacent_anchored_windows_never_overlap(self) -> None:
        day1_start = datetime(2026, 12, 28, 9, 0, 0, tzinfo=CST)
        day1_end = datetime(2026, 12, 29, 9, 0, 0, tzinfo=CST)
        day2_start = day1_end
        day2_end = datetime(2026, 12, 30, 9, 0, 0, tzinfo=CST)
        boundary_event = datetime(2026, 12, 29, 9, 0, 0, tzinfo=CST)

        self.assertFalse(digest_mod.in_window(boundary_event, day1_start, day1_end, False))
        self.assertTrue(digest_mod.in_window(boundary_event, day2_start, day2_end, False))


class TestReleaseFiltering(unittest.TestCase):
    def test_filters_drafts_bounds_and_truncates_utf8_body(self) -> None:
        window_start = datetime(2026, 12, 28, 9, 0, 0, tzinfo=CST)
        window_end = datetime(2026, 12, 29, 9, 0, 0, tzinfo=CST)
        long_notes = "新增衣柜挂件同步功能与联机优化。\n" * 40

        raw_releases = [
            {
                "tag_name": "v5.3.0-draft",
                "name": "Draft Release",
                "draft": True,
                "prerelease": False,
                "published_at": "2026-12-28T20:00:00Z",
                "html_url": "https://github.com/qianyiai/KuroCat/releases/tag/v5.3.0-draft",
                "body": "should be ignored",
            },
            {
                "tag_name": "v5.2.10",
                "name": "v5.2.10 (at exact window_end -> excluded in anchored mode)",
                "draft": False,
                "prerelease": False,
                "published_at": "2026-12-29T01:00:00Z",  # 09:00:00 CST
                "html_url": "https://github.com/qianyiai/KuroCat/releases/tag/v5.2.10",
                "body": "belongs to next day",
            },
            {
                "tag_name": "v5.2.9",
                "name": "KuroCat v5.2.9",
                "draft": False,
                "prerelease": False,
                "published_at": "2026-12-28T18:29:37Z",
                "html_url": "https://github.com/qianyiai/KuroCat/releases/tag/v5.2.9",
                "body": long_notes,
            },
            {
                "tag_name": "v5.2.8",
                "name": "KuroCat v5.2.8",
                "draft": False,
                "prerelease": False,
                "published_at": "2026-12-27T20:47:11Z",  # before window_start
                "html_url": "https://github.com/qianyiai/KuroCat/releases/tag/v5.2.8",
                "body": "older release",
            },
        ]

        releases, latest, prev_tag = digest_mod.filter_and_format_releases(
            raw_releases,
            window_start=window_start,
            window_end=window_end,
            inclusive_end=False,
            max_release_body_bytes=200,
        )

        self.assertIsNotNone(latest)
        assert latest is not None
        self.assertEqual(latest["tag_name"], "v5.2.10")
        self.assertEqual([r["tag_name"] for r in releases], ["v5.2.9"])
        self.assertEqual(prev_tag, "v5.2.8")
        self.assertTrue(releases[0]["body_truncated"])
        self.assertLessEqual(len(releases[0]["body"].encode("utf-8")), 200)
        self.assertNotIn("\ufffd", releases[0]["body"])


class TestGitFixtureAndDigestPipeline(unittest.TestCase):
    def _git(self, cwd: str, args: list[str], commit_iso: str | None = None) -> None:
        env = dict(os.environ)
        for var in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"):
            env.pop(var, None)
        env["GIT_AUTHOR_NAME"] = "Test Author"
        env["GIT_AUTHOR_EMAIL"] = "test@example.com"
        env["GIT_COMMITTER_NAME"] = "Test Author"
        env["GIT_COMMITTER_EMAIL"] = "test@example.com"
        if commit_iso:
            env["GIT_AUTHOR_DATE"] = commit_iso
            env["GIT_COMMITTER_DATE"] = commit_iso
        subprocess.run(
            ["git", "-C", cwd, *args],
            env=env,
            check=True,
            capture_output=True,
        )

    def _write_file(self, root: str, rel_path: str, content: bytes | str) -> None:
        full = os.path.join(root, rel_path)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        if isinstance(content, bytes):
            with open(full, "wb") as fh:
                fh.write(content)
        else:
            with open(full, "w", encoding="utf-8") as fh:
                fh.write(content)

    def test_git_commit_filtering_risk_ordering_lockfile_skip_and_truncation(self) -> None:
        with tempfile.TemporaryDirectory(prefix="kurocat-test-fixture-") as repo_dir:
            self._git(repo_dir, ["init", "-b", "main"])

            # 1. Baseline commit BEFORE window (2026-12-27 12:00 CST = 04:00Z)
            self._write_file(repo_dir, "README.md", "# KuroCat\nInitial docs\n")
            self._write_file(repo_dir, "src/visit/protocol.ts", "export const VERSION = 1;\n")
            self._write_file(repo_dir, "src/catEngine.ts", "export const fps = 60;\n")
            self._write_file(repo_dir, "Cargo.lock", "# lock v1\n")
            self._git(repo_dir, ["add", "."])
            self._git(repo_dir, ["commit", "-m", "chore: baseline"], "2026-12-27T04:00:00Z")
            self._git(repo_dir, ["tag", "v5.2.8"])

            # 2. In-window commit #1 (2026-12-28 15:00 CST = 07:00Z): low + lockfile + binary medium
            self._write_file(
                repo_dir,
                "README.md",
                "# KuroCat\nUpdated docs line\n" + ("extra doc details\n" * 30),
            )
            self._write_file(repo_dir, "Cargo.lock", "# lock v2 with huge churn\n" * 50)
            self._write_file(repo_dir, "package-lock.json", '{"lockfileVersion": 3}\n')
            self._write_file(repo_dir, "src/assets/audio/meow.ogg", b"\x00\xff\x00OggSbinarydata")
            self._git(repo_dir, ["add", "."])
            self._git(
                repo_dir,
                ["commit", "-m", "docs & audio: update readme, lockfiles, and binary sound"],
                "2026-12-28T07:00:00Z",
            )

            # 3. In-window commit #2 (2026-12-28 20:00 CST = 12:00Z): high + medium
            self._write_file(
                repo_dir,
                "src/visit/protocol.ts",
                "export const VERSION = 2;\nexport interface VisitFrame { kind: string; payload: unknown; }\n",
            )
            self._write_file(
                repo_dir,
                "src-tauri/src/config.rs",
                "pub struct Settings { pub scale: f32 }\n",
            )
            self._write_file(
                repo_dir,
                "src/catEngine.ts",
                "export const fps = 120;\n" + ("// posture interpolation detail\n" * 30),
            )
            self._git(repo_dir, ["add", "."])
            self._git(
                repo_dir,
                ["commit", "-m", "feat(visit): add protocol v2 frame and config field"],
                "2026-12-28T12:00:00Z",
            )
            self._git(repo_dir, ["tag", "v5.2.9"])

            # 4. Out-of-window future commit AFTER 09:00 CST anchor (2026-12-29 09:04 CST = 01:04Z)
            self._write_file(repo_dir, "src-tauri/src/cats.rs", "// future commit\n")
            self._git(repo_dir, ["add", "."])
            self._git(
                repo_dir,
                ["commit", "-m", "feat: post-anchor commit should not appear in today window"],
                "2026-12-29T01:04:00Z",
            )

            fake_releases = [
                {
                    "tag_name": "v5.2.9",
                    "name": "v5.2.9",
                    "draft": False,
                    "prerelease": False,
                    "published_at": "2026-12-28T18:00:00Z",
                    "html_url": "https://github.com/qianyiai/KuroCat/releases/tag/v5.2.9",
                    "body": "Release v5.2.9 notes",
                },
                {
                    "tag_name": "v5.2.8",
                    "name": "v5.2.8",
                    "draft": False,
                    "prerelease": False,
                    "published_at": "2026-12-27T05:00:00Z",
                    "html_url": "https://github.com/qianyiai/KuroCat/releases/tag/v5.2.8",
                    "body": "Release v5.2.8 notes",
                },
            ]

            now = datetime(2026, 12, 29, 9, 5, 0, tzinfo=CST)
            payload = digest_mod.build_digest_payload(
                repo="qianyiai/KuroCat",
                branch="main",
                now=now,
                max_diff_bytes=900,
                git_url=repo_dir,
                api_getter=lambda _url: fake_releases,
            )

            self.assertTrue(payload["has_updates"])
            self.assertEqual(len(payload["commits"]), 2)
            subjects = [c["subject"] for c in payload["commits"]]
            self.assertEqual(
                subjects,
                [
                    "feat(visit): add protocol v2 frame and config field",
                    "docs & audio: update readme, lockfiles, and binary sound",
                ],
            )
            self.assertEqual(
                payload["release_compare_url"],
                "https://github.com/qianyiai/KuroCat/compare/v5.2.8...v5.2.9",
            )

            risk = payload["risk_summary"]
            self.assertEqual(risk["level"], "high")
            self.assertEqual(
                risk["high_files"],
                ["src-tauri/src/config.rs", "src/visit/protocol.ts"],
            )
            self.assertEqual(
                risk["medium_files"],
                ["src/assets/audio/meow.ogg", "src/catEngine.ts"],
            )
            self.assertIn("README.md", risk["low_files"])
            self.assertNotIn("src-tauri/src/cats.rs", risk["high_files"])

            diffs = payload["diffs"]
            diff_paths = [d["path"] for d in diffs]
            # Lockfiles and binary audio file must be omitted from unified text patches.
            self.assertNotIn("Cargo.lock", diff_paths)
            self.assertNotIn("package-lock.json", diff_paths)
            self.assertNotIn("src/assets/audio/meow.ogg", diff_paths)

            # High-risk files must come before medium, and medium before low.
            tier_rank = {"high": 0, "medium": 1, "low": 2}
            ranks = [tier_rank[d["risk"]] for d in diffs]
            self.assertEqual(ranks, sorted(ranks))
            self.assertEqual(diffs[0]["risk"], "high")

            # Total patch UTF-8 bytes must honor --max-diff-bytes and flag truncation.
            total_patch_bytes = sum(len(d["patch"].encode("utf-8")) for d in diffs)
            self.assertLessEqual(total_patch_bytes, 900)
            self.assertTrue(any(d["truncated"] for d in diffs))

    def test_has_updates_false_when_window_is_quiet(self) -> None:
        with tempfile.TemporaryDirectory(prefix="kurocat-quiet-fixture-") as repo_dir:
            self._git(repo_dir, ["init", "-b", "main"])
            self._write_file(repo_dir, "README.md", "quiet repo\n")
            self._git(repo_dir, ["add", "."])
            self._git(repo_dir, ["commit", "-m", "old commit"], "2026-12-20T04:00:00Z")

            now = datetime(2026, 12, 29, 9, 0, 0, tzinfo=CST)
            payload = digest_mod.build_digest_payload(
                repo="qianyiai/KuroCat",
                branch="main",
                now=now,
                git_url=repo_dir,
                api_getter=lambda _url: [
                    {
                        "tag_name": "v5.2.5",
                        "name": "v5.2.5",
                        "draft": False,
                        "prerelease": False,
                        "published_at": "2026-12-20T05:00:00Z",
                        "html_url": "https://github.com/qianyiai/KuroCat/releases/tag/v5.2.5",
                        "body": "old release",
                    }
                ],
            )

            self.assertFalse(payload["has_updates"])
            self.assertEqual(payload["releases"], [])
            self.assertEqual(payload["commits"], [])
            self.assertIsNone(payload["compare_url"])
            self.assertIsNone(payload["release_compare_url"])
            self.assertEqual(payload["risk_summary"]["level"], "none")
            self.assertEqual(payload["diffs"], [])

    def test_api_fallback_when_git_fetch_fails(self) -> None:
        def failing_git_fetcher(**_kwargs: object) -> dict[str, object]:
            raise RuntimeError("simulated git network failure")

        def fake_api(url: str) -> object:
            if "/releases" in url:
                return []
            if "/commits?" in url:
                return [
                    {
                        "sha": "abcdef1234567890abcdef1234567890abcdef12",
                        "html_url": "https://github.com/qianyiai/KuroCat/commit/abcdef1",
                        "commit": {
                            "author": {"name": "Alice", "date": "2026-12-28T10:00:00Z"},
                            "committer": {"name": "Alice", "date": "2026-12-28T10:00:00Z"},
                            "message": "fix(visit): adjust room handshake\n\nDetailed explanation.",
                        },
                        "parents": [{"sha": "1111111222222233333334444444555555566666"}],
                    }
                ]
            if "/commits/abcdef1234567890abcdef1234567890abcdef12" in url:
                return {
                    "files": [
                        {
                            "filename": "src/visit/room.ts",
                            "status": "modified",
                            "additions": 2,
                            "deletions": 1,
                            "patch": "@@ -1,2 +1,3 @@\n export const a = 1;\n+export const b = 2;",
                        },
                        {
                            "filename": "pnpm-lock.yaml",
                            "status": "modified",
                            "additions": 100,
                            "deletions": 80,
                            "patch": "@@ -1 +1 @@\n-old\n+new",
                        },
                    ]
                }
            raise AssertionError(f"Unexpected API URL: {url}")

        now = datetime(2026, 12, 29, 9, 0, 0, tzinfo=CST)
        payload = digest_mod.build_digest_payload(
            now=now,
            api_getter=fake_api,
            git_fetcher=failing_git_fetcher,
        )

        self.assertTrue(payload["has_updates"])
        self.assertEqual(len(payload["commits"]), 1)
        self.assertEqual(payload["risk_summary"]["level"], "high")
        self.assertEqual(payload["risk_summary"]["high_files"], ["src/visit/room.ts"])
        self.assertEqual([d["path"] for d in payload["diffs"]], ["src/visit/room.ts"])
        self.assertTrue(any("fell back to GitHub Commits API" in w for w in payload["warnings"]))


class TestFeishuCardRenderingAndSigning(unittest.TestCase):
    def test_render_card_structure_url_filtering_and_template_fallback(self) -> None:
        spec = {
            "title": "KuroCat 上游日报 · 2026-12-29",
            "template": "unknown-color",
            "tldr": "上游仅更新了说明文档，咱们不需要改代码。",
            "sections": [
                {"heading": "📦 新版本更新日志", "body": "- **v5.2.9**：常规问题修复。"},
                {"heading": "🧭 对 kurocat-wayland 的影响与跟进建议", "body": "**🟢 可直接忽略**\n- 文档更新。"},
            ],
            "glossary": [
                {"term": "Drop-In Profile", "plain": "与官方版共用同一份本地配置文件。"}
            ],
            "actions": [
                {"label": "合法链接", "url": "https://github.com/qianyiai/KuroCat/releases", "primary": True},
                {"label": "危险脚本", "url": "javascript:alert(1)", "primary": False},
                {"label": "明文HTTP", "url": "http://example.com/insecure", "primary": False},
                {"label": "本地文件", "url": "file:///etc/passwd", "primary": False},
                {"label": "仓库主页", "url": "https://github.com/CatZera/kurocat-wayland"},
            ],
            "footer": "检查窗口：2026-12-28 09:00 ~ 2026-12-29 09:00 CST",
        }

        card, warnings = digest_mod.render_feishu_card(spec)
        self.assertEqual(card["msg_type"], "interactive")
        self.assertEqual(card["card"]["header"]["template"], "blue")
        self.assertEqual(
            card["card"]["header"]["title"]["content"],
            "KuroCat 上游日报 · 2026-12-29",
        )
        self.assertGreaterEqual(len(warnings), 4)

        elements = card["card"]["elements"]
        self.assertIn("💡 一句话人话结论", elements[0]["text"]["content"])
        self.assertIn("咱们不需要改代码", elements[0]["text"]["content"])

        glossary_divs = [
            el for el in elements
            if el.get("tag") == "div" and "📖 专业名词白话解释" in el["text"]["content"]
        ]
        self.assertEqual(len(glossary_divs), 1)
        self.assertIn("**Drop-In Profile**：与官方版共用同一份本地配置文件。", glossary_divs[0]["text"]["content"])

        action_blocks = [el for el in elements if el.get("tag") == "action"]
        self.assertEqual(len(action_blocks), 1)
        urls = [btn["url"] for btn in action_blocks[0]["actions"]]
        self.assertEqual(
            urls,
            [
                "https://github.com/qianyiai/KuroCat/releases",
                "https://github.com/CatZera/kurocat-wayland",
            ],
        )

    def test_rejects_missing_title_or_tldr(self) -> None:
        with self.assertRaises(ValueError):
            digest_mod.render_feishu_card({"title": "", "tldr": "有效结论"})
        with self.assertRaises(ValueError):
            digest_mod.render_feishu_card({"title": "有效标题", "tldr": "   "})

    def test_byte_ceiling_truncation_safety(self) -> None:
        huge_body = "这是一段非常详细的源码变更人话解读，包含多字节中文字符与协议说明。\n" * 600
        spec = {
            "title": "KuroCat 上游日报 · 超长压力测试",
            "template": "red",
            "tldr": "上游修改了联机协议字段，需要立即跟进。",
            "sections": [
                {"heading": "📦 新版本更新日志", "body": huge_body},
                {"heading": "🔧 源码具体改动", "body": huge_body},
            ],
            "footer": "压力测试",
        }

        card, _ = digest_mod.render_feishu_card(spec)
        serialized = json.dumps(card, ensure_ascii=False, indent=2).encode("utf-8")
        self.assertLessEqual(len(serialized), digest_mod.MAX_CARD_JSON_BYTES)
        decoded = serialized.decode("utf-8")
        self.assertNotIn("\ufffd", decoded)
        self.assertIn("已自动截断", decoded)

    def test_hmac_sha256_signing_matches_feishu_spec(self) -> None:
        timestamp = "1735434000"
        secret = "test-feishu-signing-secret"
        expected = base64.b64encode(
            hmac.new(
                f"{timestamp}\n{secret}".encode("utf-8"),
                b"",
                hashlib.sha256,
            ).digest()
        ).decode("utf-8")
        self.assertEqual(digest_mod.compute_feishu_sign(timestamp, secret), expected)

    def test_cli_send_card_dry_run(self) -> None:
        with tempfile.TemporaryDirectory(prefix="kurocat-card-cli-") as tmpdir:
            in_path = os.path.join(tmpdir, "input.json")
            out_path = os.path.join(tmpdir, "rendered.json")
            with open(in_path, "w", encoding="utf-8") as fh:
                json.dump(
                    {
                        "title": "KuroCat 上游日报 · CLI Dry Run",
                        "template": "green",
                        "tldr": "仅测试本地渲染，不触发任何网络请求。",
                        "sections": [{"heading": "🧭 跟进建议", "body": "无需修改。"}],
                    },
                    fh,
                    ensure_ascii=False,
                )

            res = subprocess.run(
                [
                    sys.executable,
                    SCRIPT_PATH,
                    "send-card",
                    "--input",
                    in_path,
                    "--dry-run",
                    "--out",
                    out_path,
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(res.returncode, 0, msg=res.stderr)
            self.assertTrue(os.path.exists(out_path))
            with open(out_path, "r", encoding="utf-8") as fh:
                rendered = json.load(fh)
            self.assertEqual(rendered["card"]["header"]["template"], "green")


if __name__ == "__main__":
    unittest.main()
