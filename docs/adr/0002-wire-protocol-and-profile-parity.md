# Official Wire-Protocol and Drop-In Profile Parity

We implement the official `wss://*.kurocat.org` JSON Visit wire protocol verbatim and read/write `~/.config/kuro-cat-pet/settings.json`, `.client-uid`, and (in `v0.2.0` for 3D accessories) `wardrobe.json` in place using `#[serde(flatten)]` to preserve all unknown fields losslessly.

## Consequences

- Users can visit and be visited by friends running official KuroCat on Windows, macOS, Linux, or Android with 100% interoperability.
- Fork-specific features such as **Guest Typing Feedback** (`visitGuestShowTyping`) and Niri hide rules stay strictly local to settings and inter-process IPC, never altering outbound WebSocket frames.
- Unimplemented mini-game files (`fishing.json`, `aquarium.json`, `knitting.json`, `companion_memory.json`) are never modified or deleted.
