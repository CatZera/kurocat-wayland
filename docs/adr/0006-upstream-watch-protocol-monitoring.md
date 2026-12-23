# Protocol-Focused Feishu Upstream Watch

**Upstream Watch** runs in GitHub Actions four times daily (Asia/Shanghai 08:00, 12:00, 18:00, 22:00; UTC `0 0,4,10,14 * * *`) to inspect new commits on `qianyiai/KuroCat` `main` since the last notified SHA, classifying protocol, profile, and feature changes and posting exclusively to a dedicated Feishu custom bot webhook.

## Consequences

- Because the pure-Rust workspace no longer shares a git merge base with `qianyiai/KuroCat`, `scripts/check-upstream.sh` diffs `last_notified_sha..upstream/main` directly instead of running `git merge-tree`, flagging Visit wire-protocol (`src/visit/*`) and settings-schema (`src-tauri/src/config.rs`) changes as high priority.
- No automatic tracking issues are created on the public `CatZera/kurocat-wayland` repository.
