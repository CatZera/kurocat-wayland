# Native Rust `CatRig` / `CatPose` Seeded with Official Math Constants

We implement 2D goofy-cute animation via a clean, deterministic Rust `CatRig` in `kurocat-core` (~500 lines of `Spring1D` damped oscillators, deformable spine solver, and typed **CatPose** output), borrowing only official KuroCat's measured `BODY_SLICES` silhouette table and spring `hz`/`ζ` tuning constants rather than porting `archive/tauri-phase1:src/catEngine.ts`.

## Considered Options

- **Direct port/refactor of `archive/tauri-phase1:src/catEngine.ts`**: immediately replicates upstream feel, but `catEngine.ts` is a 13,478-line monolithic JS God-class mixing 70%+ peripherals/mini-games/OBS/macOS WebKit hacks, copy-pasted skin draw methods, and `performance.now()` calls that break deterministic `tick(dt)` testing.
- **Pure clean-room proportions and physics without upstream constants**: cleanest conceptually, but risks slow visual trial-and-error and uncanny-valley stiffness (as seen in Phase 1's rigid two-ellipse `cat_draw.rs`).

## Consequences

- All animation state stays pure, zero-wall-clock, and headless-testable in `kurocat-core`.
- **CatPose** becomes the single shared rig contract consumed by both `v0.1.0` `tiny-skia` 2D and `v0.2.0` `glow` 3D renderers, keeping 2D and 3D expressions, ear twitches, scruff dangle, and typing squash-and-stretch behaviorally unified.
