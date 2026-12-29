# Multi-Compositor Awareness via Foreign-Toplevel Protocol and Explicit KWin Boundary

In `v0.3.0`, **Compositor Awareness** expands beyond Niri by adding a zero-new-dependency `zwlr_foreign_toplevel_management_v1` backend (already provided by `wayland-protocols-wlr` in the workspace) for Hyprland, Sway, River, and LabWC with strict backend priority (`$NIRI_SOCKET` IPC > `zwlr_foreign_toplevel_management_v1`), while deliberately excluding KDE's privileged `org_kde_plasma_window_management` protocol and per-compositor Hyprland/Sway private IPCs (extending [ADR 0009](./0009-output-affinity-and-optional-niri-ipc-awareness.md)).

## Considered Options

- **Bind KDE `org_kde_plasma_window_management` for 0-FPS hiding on Plasma 6**: would enable hidden-app/fullscreen unmapping on KWin, but KWin treats it as an unstable desktop-internal privileged protocol that silently refuses clients unless `/proc/<pid>/exe` matches a system-installed `.desktop` entry declaring `X-KDE-Wayland-Interfaces`, breaking local/CLI runs and adding fragile ABI coupling.
- **Add dedicated private IPC adapters for Hyprland (`socket2`) and Sway (`$SWAYSOCK`)**: could detect compositor-specific overview/special-workspace states, but duplicates fullscreen and active-`app_id` detection already solved uniformly by `zwlr_foreign_toplevel_management_v1`.
- **Use `ext_foreign_toplevel_list_v1`**: newer standard protocol, but currently lacks `fullscreen`, `activated`, and `output_enter`/`output_leave` state events needed for per-output fullscreen and focused-app hiding.

## Consequences

- Niri retains full fullscreen, Overview, and workspace-accurate `app_id` 0-FPS hiding via `$NIRI_SOCKET` without conflicting with foreign-toplevel listeners; Hyprland, Sway, River, and LabWC gain automatic 0-FPS hiding for non-minimized fullscreen windows on the pet's active output and focused (`activated`) `app_id` matches.
- KDE Plasma 6 continues to run natively on `zwlr_layer_shell_v1` with `Layer::Top` fullscreen yield plus cross-compositor fixes (`xdg_popup`, `xdg_activation` serial, and drag robustness), without relying on privileged KWin internals.
- **Drop-In Profile** compatibility stays lossless by continuing to read/write the existing `niriHideAppIds` key in `settings.json` while generalizing UI wording to reflect the active compositor's detected capabilities.
