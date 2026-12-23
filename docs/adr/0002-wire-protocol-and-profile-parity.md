# Official Wire-Protocol and Drop-In Profile Parity

We implement the official `wss://*.kurocat.org` JSON Visit wire protocol verbatim and read/write `~/.config/kuro-cat-pet/settings.json` and `.client-uid` in place using `#[serde(flatten)]` to preserve all unknown fields losslessly.

## Consequences

- Users can visit and be visited by friends running official KuroCat on Windows, macOS, Linux, or Android with 100% interoperability.
- Fork-specific features such as **Guest Typing Feedback** (`visitGuestShowTyping`) stay strictly local to settings and inter-process IPC, never altering outbound WebSocket frames.
- Unimplemented Phase 2 files (`wardrobe.json`, `fishing.json`, `aquarium.json`, `knitting.json`, `companion_memory.json`) are never modified or deleted.
