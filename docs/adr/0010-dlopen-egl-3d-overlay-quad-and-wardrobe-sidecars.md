# Dynamic `dlopen` EGL Loading, On-Demand Overlay Quad, and `wardrobe.json` Sidecars

In `v0.2.0`, the `renderer-3d` **PetRenderer** loads `libEGL.so.1` and `libwayland-egl.so.1` dynamically at runtime (`dlopen`) rather than hard-linking them via ELF `DT_NEEDED`, composites 2D text/IME UI through an on-demand **Overlay Quad**, and shares **Wardrobe Loadout** state via compact `wardrobe.json` plus `wardrobe-accessories/<id>.json` sidecars.

## Considered Options

- **Hard-link `libEGL` / `libwayland-egl` at compile time**: simpler FFI, but causes the single binary to fail dynamic linking at startup on minimal/headless Linux systems without Mesa/libglvnd installed—even when the user only wants 2D mode.
- **Native GLES 3.0 text/IME renderer (`glyphon`/MSDF)**: avoids `tiny-skia` in 3D frames, but duplicates CJK font fallback, `zwp_text_input_v3` preedit underline rendering, and bubble layout already solved by `kurocat-render`, with higher maintenance cost.
- **Embed raw `.glb` base64 payloads directly inside `wardrobe.json`**: breaks official KuroCat parity where `wardrobe.rs` strips heavy payloads into `wardrobe-accessories/<id>.json` sidecars.

## Consequences

- Default release binaries remain runnable on zero-GPU machines (silently falling back to `tiny-skia` 2D if `dlopen` or GLES 3.0 initialization fails), while `--no-default-features` still builds a pure-2D binary with zero 3D crates.
- 3D mode pays 0% overlay CPU/upload cost when no speech bubble, inline chat, keycap bubble, name tag, or **Guest Typing Feedback** badge is visible, and guarantees pixel-identical CJK/IME parity when active.
- **Drop-In Profile** compatibility extends seamlessly to `wardrobe.json` and `wardrobe-accessories/` without bloating `settings.json` or touching mini-game data files.
