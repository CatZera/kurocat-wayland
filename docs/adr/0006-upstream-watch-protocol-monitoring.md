# Protocol-Focused Feishu Upstream Watch

**Upstream Watch** runs daily at `09:00 Asia/Shanghai` as an Antigravity Cloud Automation (`scripts/fetch-upstream-digest.py` + [docs/upstream-digest-runbook.md](../upstream-digest-runbook.md)) that inspects `qianyiai/KuroCat` GitHub Releases and `main` code diffs over the preceding 24-hour window, cross-checks protocol, **Drop-In Profile**, and feature impacts against our pure-Rust workspace, and posts plain-language Chinese digests exclusively to a dedicated Feishu custom bot webhook—staying silent when upstream has no updates. `.github/workflows/upstream-watch.yml` (`scripts/check-upstream.sh`) remains available for manual (`workflow_dispatch`) fallback checks.

## Consequences

- Because the pure-Rust workspace no longer shares a git merge base with `qianyiai/KuroCat`, **Upstream Watch** fetches `qianyiai/KuroCat` history in an isolated temporary bare repository (without touching the local working tree) and flags Visit wire-protocol (`src/visit/*`, `src-tauri/src/visit*`) and profile-schema (`src-tauri/src/config.rs`, `cats.rs`, `updater.rs`, `tauri*.conf.json`) diffs as high priority.
- Combining GitHub Release changelogs with real `main` unified diffs surfaces both code-level protocol changes and release-note items whose source code has not yet synced to `main`.
- No state commits or automatic tracking issues are ever created on the public `CatZera/kurocat-wayland` repository.
