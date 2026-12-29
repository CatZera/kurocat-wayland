# In-Daemon Single-Surface `xdg_popup` Pet Context Menu

Right-clicking a main or visiting pet renders a lightweight **Pet Context Menu** directly inside the resident daemon onto a single native Wayland `xdg_popup` (`LayerSurface::get_popup` on layer-shell compositors and `xdg_surface.get_popup` under **Graceful Fallback**) using the already-linked `tiny-skia` and `cosmic-text` stack, while complex configuration, wardrobe import, and visit room management remain in the on-demand `--panel` **Panel Process** (refining [ADR 0004](./0004-single-binary-on-demand-iced-panel.md)).

## Considered Options

- **Spawn the `--panel` `iced` child process as a borderless context menu**: reuses `iced` widgets, but Wayland object isolation prevents a separate client connection from attaching an `xdg_popup` to the daemon's **Overlay Surface** or positioning it at cursor coordinates, and incurs child-process cold-start latency on every right-click.
- **Nested child `xdg_popup` submenus (for breeds, expressions, props, and docking)**: familiar desktop menu hierarchy, but nested `xdg_popup` pointer-grab handoff has inconsistent edge cases across Niri, Hyprland, Sway, KWin, and Mutter.
- **Replace the **Panel Process** with a multi-tab floating popover**: mirrors official KuroCat's `menu.html`, but forces rich form/file-drop/chat UI into a constrained popover and erodes the zero-resident-UI memory split of ADR 0004.

## Consequences

- Cursor-anchored popups open in under 10 ms with zero child-process startup, zero new crate dependencies, native `XdgPositioner` screen-edge flip/slide, and compositor-managed dismiss on outside click or `Esc`.
- Selecting a category (breed, expression, guest companion prop, or dock mode) uses inline expansion or quick-cycle rows inside the single popup surface, ensuring identical behavior across all target compositors.
- Main and visiting pets each expose tailored shortcut menus whose "Open Settings / Wardrobe / Visit" actions either deep-link `--panel --tab <tab>` or switch the active tab of an already-running **Panel Process** over the Unix socket.
