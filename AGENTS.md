# Agent Instructions — `CatZera/kurocat-wayland`

This repository is a pure-Rust, Wayland-native Linux reimplementation of KuroCat that stays 100% wire-compatible with the official `qianyiai/KuroCat` multiplayer server and `~/.config/kuro-cat-pet/` profile.

## Coding Delegation (`pi` & Quota Fallback)

- When `/usr/bin/pi` is available on the host and the current agent is **not** `pi` itself (never nest `pi`), all repository code writing, refactoring, bug fixes, and batch code edits **must** be delegated to `pi -p "<task>" --no-session` (passing spec files via separate `@path` arguments). Upper orchestrating agents own design, task decomposition, diagnostics, code review, and verification; only pure docs, single-line config edits, and read-only diagnostics may be done directly.
- **Quota Exhaustion Fallback**: When `pi` exhausts its provider quota / monthly allowance (e.g. HTTP `429`), Antigravity should dispatch coding subagents directly using `Gemini Carbon (High)` (`invoke_subagent` with `Model: "Gemini Carbon (High)"`) to execute repository code changes, refactoring, bug fixes, and verification.
- External community contributors without `/usr/bin/pi` are exempt from this delegation rule.

## Reference Docs

- Domain vocabulary: [GLOSSARY.md](./GLOSSARY.md) — use these exact terms in code, comments, tickets, and docs.
- Architecture decisions: [docs/adr/](./docs/adr/) — honor all accepted ADRs before proposing structural changes.
- Domain boundaries: [docs/agents/domain.md](./docs/agents/domain.md)
- Issue tracker workflow: [docs/agents/issue-tracker.md](./docs/agents/issue-tracker.md)
- Triage labels: [docs/agents/triage-labels.md](./docs/agents/triage-labels.md)

## Guardrails

- Never run `gh` write commands against `qianyiai/KuroCat`; all issues and tickets live in `CatZera/kurocat-wayland`.
- Never break **Drop-In Profile** compatibility (`~/.config/kuro-cat-pet/`) or official online Visit JSON wire parity (`wss://*.kurocat.org`).
- Never introduce GTK, WebKitGTK, or Tauri runtime dependencies into the pure-Rust workspace.
