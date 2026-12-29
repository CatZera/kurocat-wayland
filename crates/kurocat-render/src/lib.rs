//! Presentation-capable `PetRenderer` boundary, procedural 2D `tiny-skia` rendering,
//! and CPU `Analytic Hit-Mask` generation (ADR 0007).

pub mod cat_draw;
pub mod context_menu;
#[cfg(feature = "renderer-3d")]
pub mod egl3d;
pub mod hit_mask;
pub mod renderer;
pub mod runtime;
pub mod skia2d;
pub mod sticker2d;
pub mod text;

pub use cat_draw::{
    has_active_3d_scene_overlays, DesignRect, CANONICAL_LOGICAL_HEIGHT, CANONICAL_LOGICAL_WIDTH,
    TYPING_BADGE_DESIGN_RECT,
};
pub use context_menu::{
    layout_context_menu, render_context_menu, ContextMenuLayout, ContextMenuRowLayout,
    CONTEXT_MENU_CORNER_RADIUS_LOGICAL, CONTEXT_MENU_ITEM_HEIGHT_LOGICAL,
    CONTEXT_MENU_PAD_X_LOGICAL, CONTEXT_MENU_PAD_Y_LOGICAL, CONTEXT_MENU_SEPARATOR_HEIGHT_LOGICAL,
    CONTEXT_MENU_SUBITEM_HEIGHT_LOGICAL, CONTEXT_MENU_WIDTH_LOGICAL,
};
#[cfg(feature = "renderer-3d")]
pub use egl3d::{
    build_plush_shells_mesh_3d, build_procedural_3d_for_slot, build_static_wardrobe_mesh_3d,
    build_sticker_quad_3d_for_slot, cat_anchors_for_scene, cat_anchors_from_pose,
    ear_tuck_for_loadout, ear_tuck_profile_for_loadout, evaluate_body_plush_fluff_mask,
    evaluate_custom_sidecar_model_matrix_3d, evaluate_ear_plush_fluff_mask,
    evaluate_fish_tag_glint, evaluate_glb_slot_model_matrix, evaluate_sidecar_anim_3d,
    evaluate_wardrobe_draws_3d, fish_tag_is_dark_face, is_full_crown_hat_id,
    keycap_world_target_3d, load_rigid_glb_for_slot, pointer_world_target_3d,
    rasterize_engraved_fish_tag_rgba8, slot_target_extent, sort_blend_primitive_indices,
    AccessoryMeshParts3d, CatAnchors3d, CustomSidecar3dKind, DecodedGlbTexture, DynamicEglLibs,
    EarTuckProfile, Egl3dRenderer, EglError, EngravedFishTagImage, FishTagGpuCache, GlbAlphaMode,
    GlbLoadError, GlbPrimitiveDraw3d, GlbTextureColorSpace, HeadsetMeshParts3d, LoadedGlbAccessory,
    PlushShellsMesh3d, StaticWardrobeMesh3d, WardrobeDrawCall3d, BASE_PLUSH_SHELL_THICKNESS,
    BODY_PLUSH_SHELL_FRACS, EAR_PLUSH_SHELL_FRACS, FISH_TAG_TEX_HEIGHT, FISH_TAG_TEX_WIDTH,
    GLB_VERTEX_FLOATS, MAX_CACHED_FISH_TAG_TEXTURES, MAX_PROCEDURAL_PRIMITIVES,
    MAX_PROCEDURAL_VERTICES,
};
pub use hit_mask::{
    compute_analytic_hit_mask, compute_analytic_hit_mask_tiled, DEFAULT_HIT_ALPHA_THRESHOLD,
    DEFAULT_HIT_TILE_LOGICAL_PX,
};
pub use renderer::{
    copy_rgba_to_argb8888_le, logical_size_from_physical, rgba_to_argb8888_le,
    rgba_to_argb8888_le_in_place, sanitize_scale, GuestPetScene, GuestTypingExt, HitZone,
    InlineChatCompose, LogicalRect, MainPetScene, PetRenderer, PresentError, PresentGeometry,
    PresentSurfaceId, RenderScene, RenderSurface, RenderedFrame, SurfacePresenter,
    WaylandEglHandles, DEFAULT_LOGICAL_HEIGHT, DEFAULT_LOGICAL_WIDTH,
    GUEST_TYPING_BADGE_FADE_OUT_SECS,
};
pub use runtime::HybridPetRenderer;
pub use skia2d::TinySkia2dRenderer;
pub use sticker2d::evaluate_sidecar_anim_2d;
pub use text::TextEngine;

#[cfg(test)]
mod tests {
    use super::*;
    use kurocat_core::{
        all_breeds, CompanionProp, GuestPetState, PawSide, PetExpression, PetState, ProfileSettings,
    };
    use serde_json::json;

    fn assert_transparent_corners_and_premultiplied(surface: &RenderSurface) {
        assert!(surface.width > 0 && surface.height > 0);
        let w = surface.width;
        let h = surface.height;

        for (cx, cy) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
            assert_eq!(
                surface.alpha_at(cx, cy),
                0,
                "expected transparent corner ({cx}, {cy}), got {:?}",
                surface.pixel_at(cx, cy)
            );
            assert_eq!(surface.pixel_at(cx, cy), Some([0, 0, 0, 0]));
        }

        let mut opaque_count = 0_usize;
        for &[r, g, b, a] in surface.as_bytes().as_chunks::<4>().0 {
            assert!(
                r <= a && g <= a && b <= a,
                "premultiplied invariant violated: [{r}, {g}, {b}, {a}]"
            );
            if a >= DEFAULT_HIT_ALPHA_THRESHOLD {
                opaque_count += 1;
            }
        }
        assert!(
            opaque_count > ((w as usize * h as usize) / 10),
            "expected substantial cat/desk pixels, got only {opaque_count} opaque pixels"
        );
    }

    fn assert_compact_valid_hit_mask(frame: &RenderedFrame) {
        let lw = frame.logical_width;
        let lh = frame.logical_height;
        assert!(!frame.hit_mask.is_empty(), "hit_mask must not be empty");
        assert!(
            frame.hit_mask.len() < 45,
            "expected compact hit_mask (< 45 rects), got {} rects",
            frame.hit_mask.len()
        );

        for (i, rect) in frame.hit_mask.iter().enumerate() {
            assert!(!rect.is_empty(), "empty rect in hit_mask: {rect:?}");
            assert!(
                rect.x >= 0 && rect.y >= 0 && rect.right() <= lw && rect.bottom() <= lh,
                "rect {rect:?} exceeds logical bounds ({lw}x{lh})"
            );
            // Transparent logical corners must never be covered by hit_mask
            for (cx, cy) in [(0, 0), (lw - 1, 0), (0, lh - 1), (lw - 1, lh - 1)] {
                assert!(
                    !rect.contains(cx, cy),
                    "transparent logical corner ({cx}, {cy}) must not be in hit_mask rect {rect:?}"
                );
            }
            // Pairwise non-overlapping
            for other in &frame.hit_mask[i + 1..] {
                assert!(
                    !rect.intersects(other),
                    "hit_mask rects overlap: {rect:?} vs {other:?}"
                );
            }
        }
    }

    #[test]
    fn renders_main_pet_cleanly_across_fractional_scales() {
        let mut renderer = TinySkia2dRenderer::new();
        let mut pet = PetState::new("ragdoll");
        pet.on_key_down("KeyF", Some(PawSide::Left));
        pet.on_key_down("KeyJ", Some(PawSide::Right));
        pet.set_cursor_target(0.25, 0.75);
        pet.tick(0.04);

        let scene = RenderScene::main(pet);

        // (physical_w, physical_h, scale) for 315x330 logical across 1.0x, 2.0x, and Niri 2.6667x
        for (pw, ph, scale) in [(315, 330, 1.0_f32), (630, 660, 2.0), (840, 880, 2.6667)] {
            let frame = renderer.render_frame(&scene, pw, ph, scale);
            assert_eq!(frame.surface.width, pw);
            assert_eq!(frame.surface.height, ph);
            assert_eq!(frame.logical_width, 315);
            assert_eq!(frame.logical_height, 330);
            assert_eq!(frame.surface.as_bytes().len(), (pw * ph * 4) as usize);

            assert_transparent_corners_and_premultiplied(&frame.surface);
            assert_compact_valid_hit_mask(&frame);
        }
    }

    #[test]
    fn guest_typing_feedback_badge_differs_when_enabled_and_fades_to_identical_pixels() {
        let mut renderer = TinySkia2dRenderer::new();

        let mut guest_enabled = GuestPetState::new("KC-7K9M3P2", "糯米团子", "calico", true);
        let mut guest_disabled = GuestPetState::new("KC-7K9M3P2", "糯米团子", "calico", false);

        guest_enabled.on_remote_key_pulse();
        guest_disabled.on_remote_key_pulse();

        assert!(guest_enabled.typing_badge_alpha() > 0.99);
        assert_eq!(guest_disabled.typing_badge_alpha(), 0.0);

        let scale = 2.0_f32;
        let (pw, ph) = (630_u32, 660_u32);
        let frame_on =
            renderer.render_frame(&RenderScene::guest(guest_enabled.clone()), pw, ph, scale);
        let frame_off =
            renderer.render_frame(&RenderScene::guest(guest_disabled.clone()), pw, ph, scale);

        assert_transparent_corners_and_premultiplied(&frame_on.surface);
        assert_transparent_corners_and_premultiplied(&frame_off.surface);

        // Verify measurable pixel difference inside the Guest Typing Feedback badge logical region
        let badge_rect = GuestPetScene::typing_badge_logical_rect(315, 330);
        let px0 = ((badge_rect.x as f32) * scale).floor().max(0.0) as u32;
        let py0 = ((badge_rect.y as f32) * scale).floor().max(0.0) as u32;
        let px1 = ((badge_rect.right() as f32) * scale).ceil().min(pw as f32) as u32;
        let py1 = ((badge_rect.bottom() as f32) * scale).ceil().min(ph as f32) as u32;

        let mut diff_pixels_in_badge = 0_usize;
        for y in py0..py1 {
            for x in px0..px1 {
                if frame_on.surface.pixel_at(x, y) != frame_off.surface.pixel_at(x, y) {
                    diff_pixels_in_badge += 1;
                }
            }
        }
        assert!(
            diff_pixels_in_badge > 200,
            "expected typing badge pixels in {badge_rect:?} to differ when enabled, got {diff_pixels_in_badge}"
        );

        // Advance past ~1.1s expiry: badge must fade completely to identical pixels
        guest_enabled.tick(1.2);
        guest_disabled.tick(1.2);
        assert_eq!(guest_enabled.typing_badge_alpha(), 0.0);

        let expired_on = renderer.render_frame(&RenderScene::guest(guest_enabled), pw, ph, scale);
        let expired_off = renderer.render_frame(&RenderScene::guest(guest_disabled), pw, ph, scale);
        assert_eq!(expired_on.surface.pixels, expired_off.surface.pixels);
        assert_eq!(expired_on.hit_mask, expired_off.hit_mask);
    }

    #[test]
    fn guest_pure_mode_paw_tap_animates_on_key_pulse_and_settles_cleanly() {
        let mut renderer = TinySkia2dRenderer::new();

        let mut guest_tap = GuestPetState::new("KC-2345678", "Kuro", "tuxedo", true);
        guest_tap.set_prop(CompanionProp::Pure);

        let mut guest_idle = guest_tap.clone();
        guest_idle.set_show_guest_typing(false);

        guest_tap.on_remote_key_pulse();
        assert!(guest_tap.pure_tap_alpha() > 0.9);
        assert_eq!(guest_idle.pure_tap_alpha(), 0.0);

        let frame_tap =
            renderer.render_frame(&RenderScene::guest(guest_tap.clone()), 315, 330, 1.0);
        let frame_idle =
            renderer.render_frame(&RenderScene::guest(guest_idle.clone()), 315, 330, 1.0);

        // Forepaw region around (x: 120..195, y: 195..238) must show subtle paw-tap movement
        let mut paw_region_diffs = 0_usize;
        for y in 195..238 {
            for x in 120..195 {
                if frame_tap.surface.pixel_at(x, y) != frame_idle.surface.pixel_at(x, y) {
                    paw_region_diffs += 1;
                }
            }
        }
        assert!(
            paw_region_diffs > 25,
            "expected Pure mode paw-tap motion in forepaw region, got {paw_region_diffs} diff pixels"
        );

        // Settle after badge & paw-tap timers expire
        guest_tap.tick(1.2);
        guest_idle.tick(1.2);
        let settled_tap = renderer.render_frame(&RenderScene::guest(guest_tap), 315, 330, 1.0);
        let settled_idle = renderer.render_frame(&RenderScene::guest(guest_idle), 315, 330, 1.0);
        assert_eq!(settled_tap.surface.pixels, settled_idle.surface.pixels);
    }

    #[test]
    fn rgba_to_argb8888_le_swizzles_bytes_accurately_and_reversibly() {
        // Premultiplied RGBA8: R=0x12, G=0x34, B=0x56, A=0x78 ; R=0xAA, G=0xBB, B=0xCC, A=0xFF
        let rgba: Vec<u8> = vec![0x12, 0x34, 0x56, 0x78, 0xAA, 0xBB, 0xCC, 0xFF];

        let argb_le = rgba_to_argb8888_le(&rgba);
        // Wayland WL_SHM_FORMAT_ARGB8888 is 0xAARRGGBB native u32 -> [B, G, R, A] in little-endian memory
        assert_eq!(
            argb_le,
            vec![0x56, 0x34, 0x12, 0x78, 0xCC, 0xBB, 0xAA, 0xFF]
        );

        let word0 = u32::from_le_bytes([argb_le[0], argb_le[1], argb_le[2], argb_le[3]]);
        let word1 = u32::from_le_bytes([argb_le[4], argb_le[5], argb_le[6], argb_le[7]]);
        assert_eq!(word0, 0x7812_3456);
        assert_eq!(word1, 0xFFAA_BBCC);

        // Stream copy helper matches exact output
        let mut mmap_dst = vec![0_u8; 8];
        copy_rgba_to_argb8888_le(&rgba, &mut mmap_dst);
        assert_eq!(mmap_dst, argb_le);

        // In-place swizzle on RenderSurface is an involution
        let mut surface = RenderSurface::from_premultiplied_rgba8(2, 1, rgba.clone());
        surface.swizzle_rgba_to_argb8888_le_in_place();
        assert_eq!(surface.as_bytes(), argb_le.as_slice());
        surface.swizzle_rgba_to_argb8888_le_in_place();
        assert_eq!(surface.as_bytes(), rgba.as_slice());
    }

    #[test]
    fn hit_test_classifies_five_cat_zones_keyboard_nametag_and_tracks_deformed_pose() {
        let renderer = TinySkia2dRenderer::new();
        let pet = PetState::new("black");
        let scene = RenderScene::from(MainPetScene::new(pet).with_name_tag("小黑"));

        let (lw, lh) = (315.0_f32, 330.0_f32);

        // Empty corners and out-of-bounds must be HitZone::None
        assert_eq!(renderer.hit_test(&scene, 0.0, 0.0, lw, lh), HitZone::None);
        assert_eq!(renderer.hit_test(&scene, 314.0, 0.0, lw, lh), HitZone::None);
        assert_eq!(renderer.hit_test(&scene, 0.0, 329.0, lw, lh), HitZone::None);
        assert_eq!(
            renderer.hit_test(&scene, 314.0, 329.0, lw, lh),
            HitZone::None
        );
        assert_eq!(
            renderer.hit_test(&scene, -5.0, 120.0, lw, lh),
            HitZone::None
        );
        assert_eq!(
            renderer.hit_test(&scene, f32::NAN, 120.0, lw, lh),
            HitZone::None
        );

        // 1. Nose center (~164, 115..124) -> HitZone::Nose
        assert_eq!(
            renderer.hit_test(&scene, 164.0, 116.0, lw, lh),
            HitZone::Nose
        );

        // 2. Chin below mouth (~164, 132) -> HitZone::Chin
        assert_eq!(
            renderer.hit_test(&scene, 164.0, 132.0, lw, lh),
            HitZone::Chin
        );

        // 3. Forehead (~164, 92) and cute rounded ear (~136, 74) -> HitZone::Head
        assert_eq!(
            renderer.hit_test(&scene, 164.0, 92.0, lw, lh),
            HitZone::Head
        );
        assert_eq!(
            renderer.hit_test(&scene, 136.0, 74.0, lw, lh),
            HitZone::Head
        );

        // 4. Collar-hung fish name tag right below neck (~164, 152) -> HitZone::NameTag
        //    (and old detached region below keyboard at 296 is HitZone::None!)
        assert_eq!(
            renderer.hit_test(&scene, 164.0, 152.0, lw, lh),
            HitZone::NameTag
        );
        assert_eq!(
            renderer.hit_test(&scene, 164.0, 296.0, lw, lh),
            HitZone::None
        );

        // 5. Plump pear belly/torso (~164, 188) -> HitZone::Body
        assert_eq!(
            renderer.hit_test(&scene, 164.0, 188.0, lw, lh),
            HitZone::Body
        );

        // 6. Swaying tail tip/shaft on screen-right (~255, 150) -> HitZone::Tail
        assert_eq!(
            renderer.hit_test(&scene, 255.0, 150.0, lw, lh),
            HitZone::Tail
        );

        // Desk keyboard (~164, 252) and mouse pad (~50, 250) -> HitZone::Keyboard
        assert_eq!(
            renderer.hit_test(&scene, 164.0, 252.0, lw, lh),
            HitZone::Keyboard
        );
        assert_eq!(
            renderer.hit_test(&scene, 50.0, 250.0, lw, lh),
            HitZone::Keyboard
        );

        // Live deformed CatPose: moving mouse leans torso & head ~18-24px LEFT toward the mouse/trackpad!
        let mut leaning = PetState::new("black");
        leaning.on_mouse_move(0.25, 0.5);
        for _ in 0..24 {
            leaning.tick(1.0 / 30.0);
        }
        let leaning_scene = RenderScene::main(leaning);
        assert_eq!(
            renderer.hit_test(&leaning_scene, 141.0, 117.0, lw, lh),
            HitZone::Nose
        );
    }

    #[test]
    fn renders_all_eight_breeds_and_collar_colors_across_fractional_scales_with_hit_mask_parity() {
        let mut renderer = TinySkia2dRenderer::new();
        let collar_options = ["none", "red", "blue", "pink", "green"];

        for (idx, breed) in all_breeds().iter().enumerate() {
            let mut settings = ProfileSettings {
                cat_breed: breed.id.to_string(),
                ..Default::default()
            };
            let chosen_collar = collar_options[idx % collar_options.len()];
            settings
                .extra
                .insert("collarColor".to_string(), json!(chosen_collar));

            let mut pet = PetState::from_profile(&settings);
            pet.set_cursor_target(0.75, 0.30);
            pet.tick(0.05);
            let scene = RenderScene::main_with_profile(pet, &settings);

            for (pw, ph, scale) in [(315, 330, 1.0_f32), (630, 660, 2.0), (840, 880, 2.6667)] {
                let frame = renderer.render_frame(&scene, pw, ph, scale);
                assert_transparent_corners_and_premultiplied(&frame.surface);
                assert_compact_valid_hit_mask(&frame);

                // Analytic Hit-Mask must cover >= 98.5% of rendered visible pixels
                let (lw, lh) = (frame.logical_width, frame.logical_height);
                let mut visible_px = 0_usize;
                let mut covered_px = 0_usize;
                for py in 0..ph {
                    let ly = (((py as f32 + 0.5) / scale).floor() as i32).clamp(0, lh - 1);
                    for px in 0..pw {
                        if frame.surface.alpha_at(px, py) >= DEFAULT_HIT_ALPHA_THRESHOLD {
                            visible_px += 1;
                            let lx = (((px as f32 + 0.5) / scale).floor() as i32).clamp(0, lw - 1);
                            if frame.hit_mask.iter().any(|r| r.contains(lx, ly)) {
                                covered_px += 1;
                            }
                        }
                    }
                }
                let recall = (covered_px as f64) / (visible_px.max(1) as f64);
                assert!(
                    recall >= 0.985,
                    "breed {} (collar={}) scale {} hit-mask recall {:.4} < 0.985",
                    breed.id,
                    chosen_collar,
                    scale,
                    recall
                );
            }
        }

        // Verify local collarColor in ProfileSettings.extra visibly alters neck pixels
        let mut settings_none = ProfileSettings {
            cat_breed: "white".to_string(),
            ..Default::default()
        };
        settings_none
            .extra
            .insert("collarColor".to_string(), json!("none"));
        let mut settings_red = settings_none.clone();
        settings_red
            .extra
            .insert("collarColor".to_string(), json!("red"));

        let f_none = renderer.render_frame(
            &RenderScene::main_with_profile(PetState::from_profile(&settings_none), &settings_none),
            315,
            330,
            1.0,
        );
        let f_red = renderer.render_frame(
            &RenderScene::main_with_profile(PetState::from_profile(&settings_red), &settings_red),
            315,
            330,
            1.0,
        );
        assert_ne!(
            f_none.surface.pixels, f_red.surface.pixels,
            "expected collarColor='red' to render visible collar vs 'none'"
        );

        // Verify scruff-drag dangle + dizzy spiral eyes render cleanly with matching Analytic Hit-Mask
        let mut dizzy_pet = PetState::new("ragdoll");
        dizzy_pet.on_drag_start();
        for dir in [1.0_f32, -1.0, 1.0, -1.0] {
            for _ in 0..3 {
                dizzy_pet.on_drag_move(dir * 1300.0, 0.0);
                dizzy_pet.tick(0.03);
            }
        }
        let dizzy_scene = RenderScene::main(dizzy_pet);
        let dizzy_frame = renderer.render_frame(&dizzy_scene, 630, 660, 2.0);
        assert_transparent_corners_and_premultiplied(&dizzy_frame.surface);
        assert_compact_valid_hit_mask(&dizzy_frame);

        // Verify all 5 hit-zone reactions and deep-sleep loaf visibly change pixels and maintain >= 98.5% hit-mask recall
        let rest_pet = PetState::new("orange-tabby");
        let rest_frame = renderer.render_frame(&RenderScene::main(rest_pet.clone()), 315, 330, 1.0);

        let mut reaction_pets: Vec<(&str, PetState)> = Vec::new();
        for (label, target) in [
            ("nose", kurocat_core::ClickTarget::Nose),
            ("chin", kurocat_core::ClickTarget::Chin),
            ("tail", kurocat_core::ClickTarget::Tail),
            ("head", kurocat_core::ClickTarget::Head),
            ("body", kurocat_core::ClickTarget::Body),
        ] {
            let mut p = rest_pet.clone();
            p.trigger_click_reaction(target);
            p.tick(0.06);
            reaction_pets.push((label, p));
        }

        let mut sleep_pet = rest_pet.clone();
        for _ in 0..350 {
            sleep_pet.tick(0.1);
        }
        reaction_pets.push(("sleep_loaf", sleep_pet));

        let mut swing_pet = rest_pet;
        swing_pet.on_drag_start();
        for _ in 0..6 {
            swing_pet.on_drag_move(1100.0, 0.0);
            swing_pet.tick(0.03);
        }
        reaction_pets.push(("scruff_swing", swing_pet));

        for (label, p) in reaction_pets {
            let f = renderer.render_frame(&RenderScene::main(p), 315, 330, 1.0);
            assert_ne!(
                f.surface.pixels, rest_frame.surface.pixels,
                "expected {label} pose to visibly differ from rest pose"
            );
            assert_transparent_corners_and_premultiplied(&f.surface);
            assert_compact_valid_hit_mask(&f);

            let mut visible = 0_usize;
            let mut covered = 0_usize;
            for py in 0..330 {
                for px in 0..315 {
                    if f.surface.alpha_at(px, py) >= DEFAULT_HIT_ALPHA_THRESHOLD {
                        visible += 1;
                        if f.hit_mask.iter().any(|r| r.contains(px as i32, py as i32)) {
                            covered += 1;
                        }
                    }
                }
            }
            let recall = (covered as f64) / (visible.max(1) as f64);
            assert!(
                recall >= 0.985,
                "pose {label} analytic hit-mask recall {:.4} < 0.985 ({covered}/{visible})",
                recall
            );
        }
    }

    #[test]
    fn renders_all_breeds_expressions_props_bubbles_and_ime_inline_chat_including_headless() {
        let mut normal_renderer = TinySkia2dRenderer::new();
        let mut headless_renderer = TinySkia2dRenderer::new_headless_empty();
        assert!(!headless_renderer.has_system_fonts());

        let expressions = [
            PetExpression::Neutral,
            PetExpression::Happy,
            PetExpression::Squint,
            PetExpression::Surprised,
            PetExpression::Sleepy,
            PetExpression::Love,
            PetExpression::Angry,
            PetExpression::Wink,
        ];

        for (idx, palette) in all_breeds().iter().enumerate() {
            let mut pet = PetState::new(palette.id);
            pet.set_expression(expressions[idx % expressions.len()]);
            pet.show_default_bubble("你好 KuroCat! 🐾 敲键盘中~");
            pet.on_key_down("Space", None);
            if idx % 2 == 0 {
                pet.trigger_nose_click();
            } else {
                pet.trigger_tail_click();
            }

            let compose = InlineChatCompose::new("今晚一起串门吗", "今晚一起".len())
                .with_preedit("chuan'men", Some(5));

            let main_scene = RenderScene::Main(
                MainPetScene::new(pet)
                    .with_white_keyboard(idx % 2 == 1)
                    .with_trackpad_enabled(idx % 3 == 0)
                    .with_inline_chat(compose),
            );

            let frame = normal_renderer.render_frame(&main_scene, 315, 330, 1.0);
            assert_transparent_corners_and_premultiplied(&frame.surface);
            assert_compact_valid_hit_mask(&frame);

            let headless_frame = headless_renderer.render_frame(&main_scene, 315, 330, 1.0);
            assert_transparent_corners_and_premultiplied(&headless_frame.surface);
            assert_compact_valid_hit_mask(&headless_frame);
        }

        // Verify all 6 Guest CompanionProp variants render with transparent corners
        for prop in [
            CompanionProp::Pure,
            CompanionProp::Cushion,
            CompanionProp::Keyboard,
            CompanionProp::Book,
            CompanionProp::Cafe,
            CompanionProp::Scratcher,
        ] {
            let mut guest = GuestPetState::new("KC-8M4P2Q9", "三花好友", "siamese", true);
            guest.set_prop(prop);
            guest.show_default_chat_bubble("喵～来陪你写代码啦！");
            let frame = normal_renderer.render_frame(&RenderScene::guest(guest), 315, 330, 1.0);
            assert_transparent_corners_and_premultiplied(&frame.surface);
            assert_compact_valid_hit_mask(&frame);
        }

        // Verify ProfileSettings official catNameTags (`hidden` default false) extraction & zero-size safety
        let mut profile = ProfileSettings {
            cat_breed: "ragdoll".to_string(),
            white_keyboard: true,
            trackpad_enabled: true,
            ..Default::default()
        };
        profile.extra.insert(
            "catNameTags".to_string(),
            json!({ "ragdoll": { "name": "糯米", "material": "rose" } }),
        );
        let from_prof = MainPetScene::from_profile(PetState::from_profile(&profile), &profile);
        assert!(from_prof.white_keyboard);
        assert!(from_prof.trackpad_enabled);
        assert_eq!(from_prof.name_tag.as_deref(), Some("糯米"));

        let mut hidden_profile = profile.clone();
        hidden_profile.extra.insert(
            "catNameTags".to_string(),
            json!({ "ragdoll": { "hidden": true, "name": "糯米", "material": "rose" } }),
        );
        let from_hidden =
            MainPetScene::from_profile(PetState::from_profile(&hidden_profile), &hidden_profile);
        assert_eq!(from_hidden.name_tag, None);

        let zero_frame = normal_renderer.render_frame(&RenderScene::Main(from_prof), 0, 0, 0.0);
        assert!(zero_frame.surface.as_bytes().is_empty());
        assert!(zero_frame.hit_mask.is_empty());
    }

    #[test]
    fn dynamic_typing_cursor_blink_and_ime_preedit_visibly_update_rendered_pixels() {
        let mut renderer = TinySkia2dRenderer::new();

        let idle_pet = PetState::new("orange-tabby");
        let idle_frame = renderer.render_frame(&RenderScene::main(idle_pet.clone()), 315, 330, 1.0);

        // 1. Typing strike highlights keycap & moves strike paw
        let mut typing_pet = idle_pet.clone();
        typing_pet.on_key_down("KeyA", Some(PawSide::Left));
        typing_pet.on_key_down("Enter", Some(PawSide::Right));
        let typing_frame = renderer.render_frame(&RenderScene::main(typing_pet), 315, 330, 1.0);
        assert_ne!(idle_frame.surface.pixels, typing_frame.surface.pixels);

        // 2. Smooth cursor move shifts mouse-tracking paw & gaze
        let mut cursor_pet = idle_pet.clone();
        cursor_pet.set_cursor_target(0.95, 0.15);
        cursor_pet.tick(0.5);
        let cursor_frame = renderer.render_frame(&RenderScene::main(cursor_pet), 315, 330, 1.0);
        assert_ne!(idle_frame.surface.pixels, cursor_frame.surface.pixels);

        // 3. Eyelid blink closure changes eye pixels at blink midpoint
        let mut blink_pet = idle_pet.clone();
        blink_pet.trigger_blink();
        blink_pet.tick(0.09);
        assert!(blink_pet.eye_closed_amount() > 0.9);
        let blink_frame = renderer.render_frame(&RenderScene::main(blink_pet), 315, 330, 1.0);
        assert_ne!(idle_frame.surface.pixels, blink_frame.surface.pixels);

        // 4. Inline-chat IME preedit underline & mid-char byte offset safety
        let plain_chat = InlineChatCompose::new("你好世界", 1); // mid-UTF8 byte offset clamps safely
        assert_eq!(plain_chat.clamped_cursor_offset(), 0);
        let preedit_chat =
            InlineChatCompose::new("你好世界", "你好".len()).with_preedit("kuro", Some(2));

        let plain_frame = renderer.render_frame(
            &RenderScene::Main(MainPetScene::new(idle_pet.clone()).with_inline_chat(plain_chat)),
            315,
            330,
            1.0,
        );
        let preedit_frame = renderer.render_frame(
            &RenderScene::Main(MainPetScene::new(idle_pet).with_inline_chat(preedit_chat)),
            315,
            330,
            1.0,
        );
        assert_ne!(plain_frame.surface.pixels, preedit_frame.surface.pixels);
        assert_transparent_corners_and_premultiplied(&preedit_frame.surface);
    }

    #[test]
    fn global_mouse_click_visibly_animates_mouse_and_trackpad_paw_press() {
        let mut renderer = TinySkia2dRenderer::new();

        for trackpad_enabled in [false, true] {
            let idle_pet = PetState::new("ragdoll");
            let idle_scene = RenderScene::Main(
                MainPetScene::new(idle_pet.clone()).with_trackpad_enabled(trackpad_enabled),
            );
            let idle_frame = renderer.render_frame(&idle_scene, 315, 330, 1.0);

            let mut clicked_pet = idle_pet;
            clicked_pet.on_mouse_click();
            let clicked_scene = RenderScene::Main(
                MainPetScene::new(clicked_pet.clone()).with_trackpad_enabled(trackpad_enabled),
            );
            let clicked_frame = renderer.render_frame(&clicked_scene, 315, 330, 1.0);

            assert_transparent_corners_and_premultiplied(&clicked_frame.surface);
            assert_compact_valid_hit_mask(&clicked_frame);

            // Count changed pixels specifically in the upper mouse-paw arm & paw region (x: 35..140, y: 150..240)
            // to prove the cat's paw itself visibly deflects downward on click, not only the mouse highlight.
            let mut paw_diff_pixels = 0_usize;
            for y in 150..240 {
                for x in 35..140 {
                    if idle_frame.surface.pixel_at(x, y) != clicked_frame.surface.pixel_at(x, y) {
                        paw_diff_pixels += 1;
                    }
                }
            }
            assert!(
                paw_diff_pixels >= 220,
                "expected clear paw press motion (trackpad={trackpad_enabled}), got only {paw_diff_pixels} changed pixels"
            );
        }
    }

    #[test]
    fn pure_desk_mode_hides_peripherals_shrinks_analytic_hit_mask_and_updates_hit_test() {
        let mut renderer = TinySkia2dRenderer::new();

        let mut desk_settings = ProfileSettings {
            cat_breed: "tuxedo".to_string(),
            ..Default::default()
        };
        desk_settings.extra.insert(
            "catNameTags".to_string(),
            json!({ "tuxedo": { "hidden": false, "name": "奶牛", "material": "silver" } }),
        );
        let mut pure_settings = desk_settings.clone();
        pure_settings.set_desk_peripherals_hidden(true);

        let pet = PetState::from_profile(&desk_settings);
        let desk_scene = RenderScene::main_with_profile(pet.clone(), &desk_settings);
        let pure_scene = RenderScene::main_with_profile(pet.clone(), &pure_settings);

        // 1. Hit-test clears desk keyboard & mouse pad in pure mode while preserving 5 cat zones + name tag
        assert_eq!(
            renderer.hit_test(&desk_scene, 50.0, 250.0, 315.0, 330.0),
            HitZone::Keyboard
        );
        assert_eq!(
            renderer.hit_test(&desk_scene, 164.0, 255.0, 315.0, 330.0),
            HitZone::Keyboard
        );
        assert_eq!(
            renderer.hit_test(&pure_scene, 50.0, 250.0, 315.0, 330.0),
            HitZone::None
        );
        assert_eq!(
            renderer.hit_test(&pure_scene, 164.0, 255.0, 315.0, 330.0),
            HitZone::None
        );
        assert_eq!(
            renderer.hit_test(&pure_scene, 164.0, 116.0, 315.0, 330.0),
            HitZone::Nose
        );
        assert_eq!(
            renderer.hit_test(&pure_scene, 164.0, 188.0, 315.0, 330.0),
            HitZone::Body
        );
        assert_eq!(
            renderer.hit_test(&pure_scene, 164.0, 152.0, 315.0, 330.0),
            HitZone::NameTag
        );

        // 2. Analytic Hit-Mask shrinks substantially (>= 25% smaller area) and drops desk points
        let desk_mask = renderer.hit_mask(&desk_scene, 315, 330);
        let pure_mask = renderer.hit_mask(&pure_scene, 315, 330);
        let desk_area: i64 = desk_mask.iter().map(LogicalRect::area).sum();
        let pure_area: i64 = pure_mask.iter().map(LogicalRect::area).sum();
        assert!(
            pure_area * 100 <= desk_area * 75,
            "expected pure mode Analytic Hit-Mask ({pure_area}) to shrink >= 25% vs desk mode ({desk_area})"
        );
        assert!(desk_mask.iter().any(|r| r.contains(50, 250)));
        assert!(desk_mask.iter().any(|r| r.contains(164, 255)));
        assert!(!pure_mask.iter().any(|r| r.contains(50, 250)));
        assert!(!pure_mask.iter().any(|r| r.contains(164, 255)));

        // 3. Rendered pixels in mouse-pad and lower-keyboard bands are 100% transparent, and recall >= 98.5%
        for (pw, ph, scale) in [(315, 330, 1.0_f32), (630, 660, 2.0), (840, 880, 2.6667)] {
            let pure_frame = renderer.render_frame(&pure_scene, pw, ph, scale);
            assert_transparent_corners_and_premultiplied(&pure_frame.surface);
            assert_compact_valid_hit_mask(&pure_frame);

            if (scale - 1.0).abs() < 1e-4 {
                for y in 244..274 {
                    for x in 24..246 {
                        assert_eq!(
                            pure_frame.surface.alpha_at(x, y),
                            0,
                            "expected hidden desk pixel ({x}, {y}) to be transparent in pure mode"
                        );
                    }
                }
            }

            let (lw, lh) = (pure_frame.logical_width, pure_frame.logical_height);
            let mut visible_px = 0_usize;
            let mut covered_px = 0_usize;
            for py in 0..ph {
                let ly = (((py as f32 + 0.5) / scale).floor() as i32).clamp(0, lh - 1);
                for px in 0..pw {
                    if pure_frame.surface.alpha_at(px, py) >= DEFAULT_HIT_ALPHA_THRESHOLD {
                        visible_px += 1;
                        let lx = (((px as f32 + 0.5) / scale).floor() as i32).clamp(0, lw - 1);
                        if pure_frame.hit_mask.iter().any(|r| r.contains(lx, ly)) {
                            covered_px += 1;
                        }
                    }
                }
            }
            let recall = (covered_px as f64) / (visible_px.max(1) as f64);
            assert!(
                recall >= 0.985,
                "pure mode hit-mask recall at scale {scale} was {:.4} < 0.985",
                recall
            );
        }

        // 4. Resting paws in pure mode still visibly tap on global mouse click
        let pure_idle = renderer.render_frame(&pure_scene, 315, 330, 1.0);
        let mut clicked_pet = pet;
        clicked_pet.on_mouse_click();
        let pure_clicked = renderer.render_frame(
            &RenderScene::Main(MainPetScene::from_profile(clicked_pet, &pure_settings)),
            315,
            330,
            1.0,
        );
        assert_ne!(pure_idle.surface.pixels, pure_clicked.surface.pixels);
    }

    #[test]
    fn show_key_bubbles_renders_rising_fading_keycaps_without_clipping_and_fades_cleanly() {
        let mut renderer = TinySkia2dRenderer::new();

        let mut settings_on = ProfileSettings {
            cat_breed: "black".to_string(),
            show_key_bubbles: true,
            ..Default::default()
        };
        settings_on.set_desk_peripherals_hidden(true);

        let mut settings_off = settings_on.clone();
        settings_off.show_key_bubbles = false;

        let mut pet_on = PetState::from_profile(&settings_on);
        let mut pet_off = PetState::from_profile(&settings_off);

        for key in ["q", "space", "enter", "ctrl", "p"] {
            pet_on.on_key_down(key, None);
            pet_off.on_key_down(key, None);
        }
        for key in ["q", "space", "enter", "ctrl", "p"] {
            pet_on.on_key_up(key);
            pet_off.on_key_up(key);
        }

        assert_eq!(pet_on.key_bubbles.len(), 5);
        assert!(pet_off.key_bubbles.is_empty());

        let scene_on_t0 = RenderScene::main_with_profile(pet_on.clone(), &settings_on);
        let scene_off_t0 = RenderScene::main_with_profile(pet_off.clone(), &settings_off);

        let frame_on_t0 = renderer.render_frame(&scene_on_t0, 315, 330, 1.0);
        let frame_off_t0 = renderer.render_frame(&scene_off_t0, 315, 330, 1.0);
        assert_ne!(
            frame_on_t0.surface.pixels, frame_off_t0.surface.pixels,
            "expected showKeyBubbles=true to render visible floating keycap bubbles"
        );

        // Verify zero clipping at all 4 outer surface borders (margin 16px on every side stays alpha == 0)
        for x in 0..315 {
            for y in (0..16).chain(314..330) {
                assert_eq!(
                    frame_on_t0.surface.alpha_at(x, y),
                    0,
                    "bubble clipped near top/bottom border at ({x}, {y})"
                );
            }
        }
        for y in 0..330 {
            for x in (0..16).chain(299..315) {
                assert_eq!(
                    frame_on_t0.surface.alpha_at(x, y),
                    0,
                    "bubble clipped near left/right border at ({x}, {y})"
                );
            }
        }

        // Verify rising motion and >= 98.5% Analytic Hit-Mask recall across ticks & fractional scales
        pet_on.tick(0.35);
        pet_off.tick(0.35);
        let scene_on_mid = RenderScene::main_with_profile(pet_on.clone(), &settings_on);
        let frame_on_mid = renderer.render_frame(&scene_on_mid, 315, 330, 1.0);
        assert_ne!(frame_on_t0.surface.pixels, frame_on_mid.surface.pixels);

        for (pw, ph, scale) in [(315, 330, 1.0_f32), (630, 660, 2.0), (840, 880, 2.6667)] {
            let f = renderer.render_frame(&scene_on_mid, pw, ph, scale);
            assert_transparent_corners_and_premultiplied(&f.surface);
            assert_compact_valid_hit_mask(&f);

            let (lw, lh) = (f.logical_width, f.logical_height);
            let mut visible_px = 0_usize;
            let mut covered_px = 0_usize;
            for py in 0..ph {
                let ly = (((py as f32 + 0.5) / scale).floor() as i32).clamp(0, lh - 1);
                for px in 0..pw {
                    if f.surface.alpha_at(px, py) >= DEFAULT_HIT_ALPHA_THRESHOLD {
                        visible_px += 1;
                        let lx = (((px as f32 + 0.5) / scale).floor() as i32).clamp(0, lw - 1);
                        if f.hit_mask.iter().any(|r| r.contains(lx, ly)) {
                            covered_px += 1;
                        }
                    }
                }
            }
            let recall = (covered_px as f64) / (visible_px.max(1) as f64);
            assert!(
                recall >= 0.985,
                "floating key bubble hit-mask recall at scale {scale} was {:.4} < 0.985",
                recall
            );
        }

        // Advance past bubble lifetime -> bubbles fade completely to identical pixels & hit_mask
        pet_on.tick(0.65);
        pet_off.tick(0.65);
        assert!(pet_on.key_bubbles.is_empty());
        let expired_on = renderer.render_frame(
            &RenderScene::main_with_profile(pet_on, &settings_on),
            315,
            330,
            1.0,
        );
        let expired_off = renderer.render_frame(
            &RenderScene::main_with_profile(pet_off, &settings_off),
            315,
            330,
            1.0,
        );
        assert_eq!(expired_on.surface.pixels, expired_off.surface.pixels);
        assert_eq!(expired_on.hit_mask, expired_off.hit_mask);
    }

    #[test]
    fn analytic_hit_mask_matches_rendered_visible_geometry_without_pixel_readback() {
        let mut renderer = TinySkia2dRenderer::new();

        let mut main_pet = PetState::new("calico");
        main_pet.on_key_down("KeyJ", Some(PawSide::Right));
        main_pet.set_cursor_target(0.15, 0.85);
        main_pet.trigger_nose_click();
        main_pet.trigger_tail_click();
        main_pet.show_default_bubble("Hello KuroCat 🐾");
        main_pet.tick(0.05);
        let main_scene = RenderScene::Main(MainPetScene::new(main_pet).with_name_tag("三花"));

        let mut guest_pet = GuestPetState::new("KC-7K9M3P2", "糯米团子", "ragdoll", true);
        guest_pet.set_prop(CompanionProp::Cafe);
        guest_pet.on_remote_key_pulse();
        guest_pet.show_default_chat_bubble("来喝拿铁啦！");
        let guest_scene = RenderScene::Guest(GuestPetScene::new(guest_pet));

        let mut scenes = vec![
            main_scene.clone(),
            RenderScene::Main(
                MainPetScene::new(PetState::new("siamese"))
                    .with_trackpad_enabled(true)
                    .with_inline_chat(InlineChatCompose::new("今晚串门！", 12)),
            ),
            guest_scene,
        ];
        for prop in [
            CompanionProp::Pure,
            CompanionProp::Cushion,
            CompanionProp::Keyboard,
            CompanionProp::Book,
            CompanionProp::Scratcher,
        ] {
            let mut g = GuestPetState::new("KC-8M4P2Q9", "好友", "tuxedo", true);
            g.set_prop(prop);
            scenes.push(RenderScene::guest(g));
        }

        for scene in &scenes {
            for (pw, ph, scale) in [
                (315_u32, 330_u32, 1.0_f32),
                (630, 660, 2.0),
                (840, 880, 2.6667),
            ] {
                let (lw, lh) = logical_size_from_physical(pw, ph, scale);
                let analytic_mask = renderer.hit_mask(scene, lw, lh);
                let frame = renderer.render_frame(scene, pw, ph, scale);

                assert_eq!(frame.hit_mask, analytic_mask);
                assert_transparent_corners_and_premultiplied(&frame.surface);
                assert_compact_valid_hit_mask(&frame);

                // Total mask area must tightly hug the cat/desk silhouette (< 58% of logical canvas)
                let mask_area: i64 = analytic_mask.iter().map(LogicalRect::area).sum();
                let canvas_area = i64::from(lw) * i64::from(lh);
                assert!(
                    mask_area * 100 <= canvas_area * 58,
                    "expected tight silhouette hit-mask (<= 58% of canvas), got {mask_area}/{canvas_area}"
                );

                // Every visible rendered pixel (alpha >= DEFAULT_HIT_ALPHA_THRESHOLD) must map
                // into the analytic hit-mask (>= 98.5% recall across anti-aliased fringes).
                let mut visible_px = 0_usize;
                let mut covered_px = 0_usize;
                for py in 0..ph {
                    let ly = (((py as f32 + 0.5) / scale).floor() as i32).clamp(0, lh - 1);
                    for px in 0..pw {
                        if frame.surface.alpha_at(px, py) >= DEFAULT_HIT_ALPHA_THRESHOLD {
                            visible_px += 1;
                            let lx = (((px as f32 + 0.5) / scale).floor() as i32).clamp(0, lw - 1);
                            if analytic_mask.iter().any(|r| r.contains(lx, ly)) {
                                covered_px += 1;
                            }
                        }
                    }
                }
                assert!(visible_px > 5_000);
                let recall = (covered_px as f64) / (visible_px as f64);
                assert!(
                    recall >= 0.985,
                    "expected analytic hit-mask to cover >= 98.5% of rendered visible pixels at scale {scale}, got {:.4} ({covered_px}/{visible_px})",
                    recall
                );
            }
        }
    }

    #[derive(Default)]
    struct RecordingShmPresenter {
        commit_count: usize,
        last_width: u32,
        last_height: u32,
        argb_bytes: Vec<u8>,
    }

    impl SurfacePresenter for RecordingShmPresenter {
        fn present_shm_argb8888(
            &mut self,
            physical_w: u32,
            physical_h: u32,
            fill_argb_le: &mut dyn FnMut(&mut [u8]),
        ) -> Result<(), PresentError> {
            let byte_len = (physical_w as usize) * (physical_h as usize) * 4;
            // Fill with non-zero sentinel bytes first to prove the renderer clears transparent regions
            self.argb_bytes.clear();
            self.argb_bytes.resize(byte_len, 0xCC);
            fill_argb_le(&mut self.argb_bytes);
            self.last_width = physical_w;
            self.last_height = physical_h;
            self.commit_count += 1;
            Ok(())
        }
    }

    #[test]
    fn pet_renderer_present_frame_commits_once_per_frame_with_exact_argb8888_pixels() {
        let mut renderer = TinySkia2dRenderer::new();
        let mut presenter = RecordingShmPresenter::default();
        let surf_id = PresentSurfaceId(1);

        let mut pet = PetState::new("ragdoll");
        pet.on_key_down("KeyF", Some(PawSide::Left));
        let scene = RenderScene::Main(MainPetScene::new(pet.clone()).with_name_tag("布偶"));

        // Degenerate 0x0 geometry must not commit
        let zero_geom = PresentGeometry::from_physical(surf_id, 0, 0, 1.0);
        renderer
            .present_frame(&scene, zero_geom, &mut presenter)
            .expect("zero present");
        assert_eq!(presenter.commit_count, 0);

        // Present across 1.0x, 2.0x, 2.6667x, and back to 1.0x (verifying scratch pixmap reuse & resize)
        for (idx, (pw, ph, scale)) in [
            (315_u32, 330_u32, 1.0_f32),
            (315, 330, 1.0),
            (630, 660, 2.0),
            (840, 880, 2.6667),
            (315, 330, 1.0),
        ]
        .into_iter()
        .enumerate()
        {
            pet.tick(0.05);
            let live_scene =
                RenderScene::Main(MainPetScene::new(pet.clone()).with_name_tag("布偶"));
            let geom = PresentGeometry::from_physical(surf_id, pw, ph, scale);
            let before_commits = presenter.commit_count;

            renderer
                .present_frame(&live_scene, geom, &mut presenter)
                .expect("present_frame");

            assert_eq!(
                presenter.commit_count,
                before_commits + 1,
                "expected single commit at step {idx}"
            );
            assert_eq!((presenter.last_width, presenter.last_height), (pw, ph));

            let reference = renderer.render_frame(&live_scene, pw, ph, scale);
            assert_eq!(presenter.argb_bytes, reference.surface.to_argb8888_le());
        }

        renderer.release_surface(surf_id);
    }

    #[test]
    fn hover_fade_sub_20_percent_opacity_dims_pixels_while_preserving_hit_mask() {
        let mut renderer = TinySkia2dRenderer::new();

        let mut pet_base = PetState::new("black");
        pet_base.opacity = 0.5;
        let mut pet_faded = pet_base.clone();
        pet_faded.opacity = 0.5 * 0.25; // 0.125 (< 0.20)

        let main_base = renderer.render_frame(&RenderScene::main(pet_base), 315, 330, 1.0);
        let main_faded = renderer.render_frame(&RenderScene::main(pet_faded), 315, 330, 1.0);
        assert_eq!(
            main_base.hit_mask, main_faded.hit_mask,
            "hover-fade must preserve exact Analytic Hit-Mask click/drag interaction"
        );
        let max_alpha_base = main_base
            .surface
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|px| px[3])
            .max()
            .unwrap_or(0);
        let max_alpha_faded = main_faded
            .surface
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|px| px[3])
            .max()
            .unwrap_or(0);
        assert!(
            max_alpha_faded < 40 && max_alpha_base > 110,
            "expected ~12.5% hover-faded alpha (< 40) vs 50% base alpha (> 110), got faded={max_alpha_faded}, base={max_alpha_base}"
        );

        let guest = GuestPetState::new("KC-7K9M3P2", "糯米", "ragdoll", true);
        let guest_faded = renderer.render_frame(
            &RenderScene::Guest(GuestPetScene::new(guest).with_opacity(0.125)),
            315,
            330,
            1.0,
        );
        let guest_max_alpha = guest_faded
            .surface
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|px| px[3])
            .max()
            .unwrap_or(0);
        assert!(
            guest_max_alpha < 40 && guest_max_alpha > 20,
            "expected ~12.5% guest hover-faded alpha (~32), got {guest_max_alpha}"
        );
    }

    #[test]
    fn low_desk_edge_resting_paws_reach_keyboard_or_mouse_and_tuck_back_after_extended_linger() {
        let mut renderer = TinySkia2dRenderer::new();

        let base_pet = PetState::new("ragdoll");
        let rest_frame = renderer.render_frame(&RenderScene::main(base_pet.clone()), 315, 330, 1.0);

        // 1. Keystroke ("KeyD" on viewer-right of cat-facing keyboard, human left-hand XKB hint)
        // reaches viewer-right paw onto keycaps without crossing arms, lingers ~0.55s, then tucks back!
        let mut typing_pet = base_pet.clone();
        typing_pet.set_show_key_bubbles(false);
        typing_pet.on_key_down("KeyD", Some(PawSide::Left));
        typing_pet.tick(0.08);
        let strike_frame =
            renderer.render_frame(&RenderScene::main(typing_pet.clone()), 315, 330, 1.0);

        let mut kb_reach_diffs = 0_usize;
        for y in 230..274 {
            for x in 168..248 {
                if rest_frame.surface.pixel_at(x, y) != strike_frame.surface.pixel_at(x, y) {
                    kb_reach_diffs += 1;
                }
            }
        }
        assert!(
            kb_reach_diffs >= 180,
            "expected right paw to visibly tap cat-facing keyboard keycap, got {kb_reach_diffs} diff px"
        );

        // Release key and wait ~1.25s (past 0.55s hover linger + smooth spring retract):
        // keyboard pixels return 100% to bare rest!
        typing_pet.on_key_up("KeyD");
        for _ in 0..42 {
            typing_pet.tick(1.0 / 30.0);
        }
        assert_eq!(typing_pet.pose().right_paw_reach, 0.0);
        let post_type_frame = renderer.render_frame(&RenderScene::main(typing_pet), 315, 330, 1.0);
        let mut kb_lingering_diffs = 0_usize;
        for y in 230..274 {
            for x in 168..248 {
                if rest_frame.surface.pixel_at(x, y) != post_type_frame.surface.pixel_at(x, y) {
                    kb_lingering_diffs += 1;
                }
            }
        }
        assert_eq!(
            kb_lingering_diffs, 0,
            "expected keyboard region to be 100% clear of right paw after tucking back, got {kb_lingering_diffs} diff px"
        );

        // 2. At rest, left paw rests low behind keyboard top bezel (NOT on mouse pad x: 22..76, y: 228..274);
        // clicking mouse reaches paw onto mouse pad + leans torso toward mouse, lingers ~1.35s, then tucks back!
        let mut mouse_pet = base_pet;
        mouse_pet.on_mouse_click();
        mouse_pet.tick(0.10);
        let mouse_reach_frame =
            renderer.render_frame(&RenderScene::main(mouse_pet.clone()), 315, 330, 1.0);

        mouse_pet.tick(0.40);
        let mouse_hold_frame =
            renderer.render_frame(&RenderScene::main(mouse_pet.clone()), 315, 330, 1.0);
        let mut pad_paw_diffs = 0_usize;
        for y in 228..272 {
            for x in 22..76 {
                if rest_frame.surface.pixel_at(x, y) != mouse_hold_frame.surface.pixel_at(x, y) {
                    pad_paw_diffs += 1;
                }
            }
        }
        assert!(
            pad_paw_diffs >= 180,
            "expected mouse paw on mouse pad during active 1.35s linger vs bare mouse pad at rest, got {pad_paw_diffs}"
        );

        // Wait past 1.35s mouse linger + smooth spring settle (~2.2s total): mouse pad returns to bare rest!
        for _ in 0..64 {
            mouse_pet.tick(1.0 / 30.0);
        }
        assert_eq!(mouse_pet.pose().mouse_paw_reach, 0.0);
        let mouse_tucked_frame =
            renderer.render_frame(&RenderScene::main(mouse_pet), 315, 330, 1.0);
        let mut pad_lingering_diffs = 0_usize;
        for y in 228..272 {
            for x in 22..76 {
                if rest_frame.surface.pixel_at(x, y) != mouse_tucked_frame.surface.pixel_at(x, y) {
                    pad_lingering_diffs += 1;
                }
            }
        }
        assert_eq!(
            pad_lingering_diffs, 0,
            "expected mouse pad to return to bare paw-free pixels after tucking back, got {pad_lingering_diffs}"
        );

        // Analytic Hit-Mask recall stays >= 98.5% during active reach frames
        for frame in [
            &rest_frame,
            &strike_frame,
            &mouse_reach_frame,
            &mouse_hold_frame,
        ] {
            assert_transparent_corners_and_premultiplied(&frame.surface);
            assert_compact_valid_hit_mask(frame);
            let mut visible = 0_usize;
            let mut covered = 0_usize;
            for py in 0..330 {
                for px in 0..315 {
                    if frame.surface.alpha_at(px, py) >= DEFAULT_HIT_ALPHA_THRESHOLD {
                        visible += 1;
                        if frame
                            .hit_mask
                            .iter()
                            .any(|r| r.contains(px as i32, py as i32))
                        {
                            covered += 1;
                        }
                    }
                }
            }
            let recall = (covered as f64) / (visible.max(1) as f64);
            assert!(
                recall >= 0.985,
                "expected hit-mask recall >= 98.5% across paw reach states, got {:.4}",
                recall
            );
        }
    }

    #[test]
    fn pear_mochi_calico_blocking_collar_fish_tag_tail_key_and_cat_facing_desk_render_cleanly() {
        use kurocat_core::{KeyboardOrientation, NameTagMaterial, TailKeyMode};

        let mut renderer = TinySkia2dRenderer::new();

        // 1. Rendered pear-shaped silhouette on pure desk mode: thigh half-width (y=192) > cheek half-width (y=112) by ~1.2x
        let mut pure_white_settings = ProfileSettings {
            cat_breed: "white".to_string(),
            ..Default::default()
        };
        pure_white_settings.set_desk_peripherals_hidden(true);
        let white_pet = PetState::from_profile(&pure_white_settings);
        let white_frame = renderer.render_frame(
            &RenderScene::main_with_profile(white_pet, &pure_white_settings),
            315,
            330,
            1.0,
        );

        let left_opaque_extent = |y: u32| -> u32 {
            (0..164)
                .find(|&x| white_frame.surface.alpha_at(x, y) >= 240)
                .map(|min_x| 164 - min_x)
                .unwrap_or(0)
        };
        let cheek_hw = left_opaque_extent(112);
        let thigh_hw = left_opaque_extent(192);
        assert!(
            thigh_hw >= cheek_hw + 7,
            "expected pear-shaped chubby thigh half-width ({thigh_hw}) > cheek half-width ({cheek_hw}) by >= 7px"
        );

        // Upper shoulder roots on snow-white coat melt seamlessly with zero dark seam pixels
        let mut shoulder_seam_px = 0_usize;
        for y in 148..159 {
            for x in (132..146).chain(182..196) {
                if let Some([r, _g, _b, a]) = white_frame.surface.pixel_at(x, y) {
                    if a == 255 && r < 195 {
                        shoulder_seam_px += 1;
                    }
                }
            }
        }
        assert_eq!(
            shoulder_seam_px, 0,
            "expected zero harsh dark outline seam pixels at shoulder root, got {shoulder_seam_px}"
        );

        // Soft ear-base merge on snow-white coat has zero harsh closed bottom-seam pixels
        let mut ear_base_seam_px = 0_usize;
        for y in 84..89 {
            for x in (133..145).chain(183..195) {
                if let Some([r, _g, _b, a]) = white_frame.surface.pixel_at(x, y) {
                    if a == 255 && r < 185 {
                        ear_base_seam_px += 1;
                    }
                }
            }
        }
        assert_eq!(
            ear_base_seam_px, 0,
            "expected zero harsh closed bottom-seam pixels across ear-to-head base, got {ear_base_seam_px}"
        );

        // 2. Authentic Calico color blocking: viewer-left warm orange ear/flank/sleeve + white paw,
        // viewer-right dark charcoal ear/flank/compact upper arm patch + white paw, crisp white chest!
        let mut calico_settings = ProfileSettings {
            cat_breed: "calico".to_string(),
            ..Default::default()
        };
        calico_settings.set_desk_peripherals_hidden(true);
        let calico_pet = PetState::from_profile(&calico_settings);
        let calico_frame = renderer.render_frame(
            &RenderScene::main_with_profile(calico_pet, &calico_settings),
            315,
            330,
            1.0,
        );
        let left_ear_px = calico_frame.surface.pixel_at(134, 78).unwrap();
        let right_ear_px = calico_frame.surface.pixel_at(194, 78).unwrap();
        let center_chest_px = calico_frame.surface.pixel_at(164, 168).unwrap();
        let left_sleeve_px = calico_frame.surface.pixel_at(138, 183).unwrap();
        let left_paw_px = calico_frame.surface.pixel_at(144, 215).unwrap();
        let right_upper_arm_px = calico_frame.surface.pixel_at(195, 168).unwrap();
        let right_paw_px = calico_frame.surface.pixel_at(184, 215).unwrap();
        assert!(
            left_ear_px[0] > 200 && left_ear_px[0] > left_ear_px[2] + 90,
            "expected viewer-left Calico ear to be warm ginger orange, got {left_ear_px:?}"
        );
        assert!(
            right_ear_px[0] < 95 && right_ear_px[1] < 95 && right_ear_px[2] < 95,
            "expected viewer-right Calico ear to be dark charcoal, got {right_ear_px:?}"
        );
        assert!(
            center_chest_px[0] > 230 && center_chest_px[1] > 225 && center_chest_px[2] > 215,
            "expected Calico central chest to stay crisp snow white, got {center_chest_px:?}"
        );
        assert!(
            left_sleeve_px[0] > 200 && left_sleeve_px[0] > left_sleeve_px[2] + 90,
            "expected viewer-left Calico arm to wear long warm-orange sleeve, got {left_sleeve_px:?}"
        );
        assert!(
            left_paw_px[0] > 220 && left_paw_px[1] > 215 && left_paw_px[2] > 205,
            "expected viewer-left Calico mitten paw to stay crisp white, got {left_paw_px:?}"
        );
        assert!(
            right_upper_arm_px[0] < 95 && right_upper_arm_px[1] < 95 && right_upper_arm_px[2] < 95,
            "expected viewer-right Calico upper arm to have compact dark charcoal patch, got {right_upper_arm_px:?}"
        );
        assert!(
            right_paw_px[0] > 220 && right_paw_px[1] > 215 && right_paw_px[2] > 205,
            "expected viewer-right Calico mitten paw to stay crisp white, got {right_paw_px:?}"
        );

        // 3. Collar-hung fish name tag renders at the neck/upper chest (y: 132..166), NOT below keyboard (y: 286..310)
        let mut untagged_settings = ProfileSettings {
            cat_breed: "black".to_string(),
            ..Default::default()
        };
        let mut tagged_settings = untagged_settings.clone();
        tagged_settings.set_cat_name_tag_name("black", "Kuro");
        let untagged_frame = renderer.render_frame(
            &RenderScene::main_with_profile(
                PetState::from_profile(&untagged_settings),
                &untagged_settings,
            ),
            315,
            330,
            1.0,
        );
        let tagged_scene = RenderScene::Main(
            MainPetScene::from_profile(PetState::from_profile(&tagged_settings), &tagged_settings)
                .with_name_tag_material(NameTagMaterial::Gold),
        );
        let tagged_frame = renderer.render_frame(&tagged_scene, 315, 330, 1.0);

        let mut collar_fish_diffs = 0_usize;
        for y in 128..168 {
            for x in 134..194 {
                if untagged_frame.surface.pixel_at(x, y) != tagged_frame.surface.pixel_at(x, y) {
                    collar_fish_diffs += 1;
                }
            }
        }
        assert!(
            collar_fish_diffs >= 250,
            "expected collar-hung fish name tag to render visibly at neck/chest, got {collar_fish_diffs} px"
        );
        for y in 292..320 {
            for x in 120..210 {
                assert_eq!(
                    tagged_frame.surface.alpha_at(x, y),
                    0,
                    "expected zero detached dark pill pixels below keyboard at ({x}, {y})"
                );
            }
        }
        let _ = untagged_settings.set_cat_name_tag_name("black", "");

        // 4. Cat-facing ("cat") vs viewer-facing ("viewer") perspective keyboard & Magic Trackpad + tailKeyMode
        let mut cat_kb_settings = ProfileSettings {
            cat_breed: "ragdoll".to_string(),
            trackpad_enabled: true,
            show_key_bubbles: false,
            ..Default::default()
        };
        cat_kb_settings.set_keyboard_orientation_mode(KeyboardOrientation::Cat);
        cat_kb_settings.set_tail_key_mode(TailKeyMode::Smart);

        let mut viewer_kb_settings = cat_kb_settings.clone();
        viewer_kb_settings.set_keyboard_orientation_mode(KeyboardOrientation::Viewer);

        let mut cat_pet = PetState::from_profile(&cat_kb_settings);
        cat_pet.set_cursor_target(0.15, 0.20);
        cat_pet.on_key_down("Enter", None); // triggers swan-neck / hip-wrap tail-key strike!
        for _ in 0..8 {
            cat_pet.tick(1.0 / 30.0);
        }
        assert!(cat_pet.pose().tail_key_reach > 0.70);

        let mut viewer_pet = PetState::from_profile(&viewer_kb_settings);
        viewer_pet.set_cursor_target(0.15, 0.20);
        viewer_pet.on_key_down("Enter", None);
        for _ in 0..8 {
            viewer_pet.tick(1.0 / 30.0);
        }

        let cat_kb_scene = RenderScene::main_with_profile(cat_pet, &cat_kb_settings);
        let viewer_kb_scene = RenderScene::main_with_profile(viewer_pet, &viewer_kb_settings);
        let cat_kb_frame = renderer.render_frame(&cat_kb_scene, 315, 330, 1.0);
        let viewer_kb_frame = renderer.render_frame(&viewer_kb_scene, 315, 330, 1.0);
        assert_ne!(
            cat_kb_frame.surface.pixels, viewer_kb_frame.surface.pixels,
            "cat-facing vs viewer-facing keyboard & trackpad must render distinct oriented layouts"
        );

        // Wireless mouse mode also renders distinct cat-facing vs viewer-facing button/wheel orientation
        let cat_mouse_scene = RenderScene::Main(
            MainPetScene::new(PetState::new("ragdoll"))
                .with_keyboard_orientation(KeyboardOrientation::Cat),
        );
        let viewer_mouse_scene = RenderScene::Main(
            MainPetScene::new(PetState::new("ragdoll"))
                .with_keyboard_orientation(KeyboardOrientation::Viewer),
        );
        let cat_mouse_frame = renderer.render_frame(&cat_mouse_scene, 315, 330, 1.0);
        let viewer_mouse_frame = renderer.render_frame(&viewer_mouse_scene, 315, 330, 1.0);
        let mut mouse_pad_diffs = 0_usize;
        for y in 230..274 {
            for x in 22..76 {
                if cat_mouse_frame.surface.pixel_at(x, y)
                    != viewer_mouse_frame.surface.pixel_at(x, y)
                {
                    mouse_pad_diffs += 1;
                }
            }
        }
        assert!(
            mouse_pad_diffs >= 25,
            "expected cat-facing vs viewer-facing wireless mouse orientation to differ on mouse pad, got {mouse_pad_diffs}"
        );

        // Verify >= 98.5% Analytic Hit-Mask recall and transparent corners across scales
        for scene in [&tagged_scene, &cat_kb_scene, &viewer_kb_scene] {
            for (pw, ph, scale) in [
                (315_u32, 330_u32, 1.0_f32),
                (630, 660, 2.0),
                (840, 880, 2.6667),
            ] {
                let f = renderer.render_frame(scene, pw, ph, scale);
                assert_transparent_corners_and_premultiplied(&f.surface);
                assert_compact_valid_hit_mask(&f);
                let (lw, lh) = (f.logical_width, f.logical_height);
                let mut vis = 0_usize;
                let mut cov = 0_usize;
                for py in 0..ph {
                    let ly = (((py as f32 + 0.5) / scale).floor() as i32).clamp(0, lh - 1);
                    for px in 0..pw {
                        if f.surface.alpha_at(px, py) >= DEFAULT_HIT_ALPHA_THRESHOLD {
                            vis += 1;
                            let lx = (((px as f32 + 0.5) / scale).floor() as i32).clamp(0, lw - 1);
                            if f.hit_mask.iter().any(|r| r.contains(lx, ly)) {
                                cov += 1;
                            }
                        }
                    }
                }
                let recall = (cov as f64) / (vis.max(1) as f64);
                assert!(
                    recall >= 0.985,
                    "expected Analytic Hit-Mask recall >= 98.5% at scale {scale}, got {recall:.4}"
                );
            }
        }
    }

    #[test]
    fn rendered_tap_cycle_distinguishes_raise_press_lift_frames_and_maintains_hit_mask_parity() {
        let mut renderer = TinySkia2dRenderer::new();

        for pure_mode in [false, true] {
            let mut settings = ProfileSettings {
                cat_breed: "ragdoll".to_string(),
                show_key_bubbles: false,
                ..Default::default()
            };
            settings.set_desk_peripherals_hidden(pure_mode);

            let mut pet = PetState::from_profile(&settings);
            // Ultra-fast <30ms tap: released before first rendered 30Hz tick
            pet.on_key_down("KeyG", Some(PawSide::Left));
            pet.on_key_up("KeyG");
            assert!(pet.pressed_keys.is_empty());

            // Phase 1 (t = 0.02s): 举手 raise wind-up
            pet.tick(0.02);
            let f_raise = renderer.render_frame(
                &RenderScene::main_with_profile(pet.clone(), &settings),
                315,
                330,
                1.0,
            );

            // Phase 2 (t = 0.08s): 按键 firm keycap press + impact keycap highlight
            pet.tick(0.06);
            let f_press = renderer.render_frame(
                &RenderScene::main_with_profile(pet.clone(), &settings),
                315,
                330,
                1.0,
            );

            // Phase 3 (t = 0.17s): 抬手 rebound lift
            pet.tick(0.09);
            let f_lift = renderer.render_frame(
                &RenderScene::main_with_profile(pet.clone(), &settings),
                315,
                330,
                1.0,
            );

            assert_ne!(
                f_raise.surface.pixels, f_press.surface.pixels,
                "expected 举手 (t=0.02s) and 按键 (t=0.08s) to render distinct paw/keycap pixels (pure={pure_mode})"
            );
            assert_ne!(
                f_press.surface.pixels, f_lift.surface.pixels,
                "expected 按键 (t=0.08s) and 抬手 (t=0.17s) to render distinct paw/keycap pixels (pure={pure_mode})"
            );

            for (phase, frame) in [("raise", &f_raise), ("press", &f_press), ("lift", &f_lift)] {
                assert_transparent_corners_and_premultiplied(&frame.surface);
                assert_compact_valid_hit_mask(frame);
                let mut vis = 0_usize;
                let mut cov = 0_usize;
                for py in 0..330 {
                    for px in 0..315 {
                        if frame.surface.alpha_at(px, py) >= DEFAULT_HIT_ALPHA_THRESHOLD {
                            vis += 1;
                            if frame
                                .hit_mask
                                .iter()
                                .any(|r| r.contains(px as i32, py as i32))
                            {
                                cov += 1;
                            }
                        }
                    }
                }
                let recall = (cov as f64) / (vis.max(1) as f64);
                assert!(
                    recall >= 0.985,
                    "expected hit-mask recall >= 98.5% at phase {phase} (pure={pure_mode}), got {recall:.4}"
                );
            }
        }
    }

    #[test]
    fn render_scene_overlays_returns_none_when_idle_and_premultiplied_rgba_when_active() {
        let mut renderer = TinySkia2dRenderer::new();

        // 1. Idle MainPetScene (no bubble, no inline chat, no key bubbles, no name tag) -> None (0% upload cost)
        let idle_main = RenderScene::main(PetState::new("ragdoll"));
        assert!(!renderer.has_active_overlays(&idle_main));
        assert!(renderer
            .render_scene_overlays(&idle_main, 315, 330, 1.0)
            .is_none());

        // 2. Idle GuestPetScene (nickname hidden, no chat bubble, no inline chat, no typing badge) -> None
        let idle_guest = RenderScene::Guest(
            GuestPetScene::new(GuestPetState::new("KC-7K9M3P2", "糯米", "calico", true))
                .with_show_name_tag(false),
        );
        assert!(!renderer.has_active_overlays(&idle_guest));
        assert!(renderer
            .render_scene_overlays(&idle_guest, 315, 330, 1.0)
            .is_none());

        // Helper verifying transparent background/corners + premultiplied non-empty overlay pixels
        let assert_valid_overlay_surface =
            |label: &str, surface: &RenderSurface, min_non_zero: usize| {
                assert_eq!((surface.width, surface.height), (630, 660));
                let (w, h) = (surface.width, surface.height);
                for (cx, cy) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1), (315, 360)] {
                    assert_eq!(
                        surface.pixel_at(cx, cy),
                        Some([0, 0, 0, 0]),
                        "{label}: expected cat torso / corner ({cx}, {cy}) to remain transparent"
                    );
                }
                let mut non_zero = 0_usize;
                for &[r, g, b, a] in surface.as_bytes().as_chunks::<4>().0 {
                    assert!(
                        r <= a && g <= a && b <= a,
                        "{label}: premultiplied RGBA invariant violated [{r}, {g}, {b}, {a}]"
                    );
                    if a > 0 {
                        non_zero += 1;
                    }
                }
                assert!(
                    non_zero > min_non_zero,
                    "{label}: expected > {min_non_zero} visible overlay pixels, got only {non_zero}"
                );
            };

        // 3a. Speech bubble active
        let mut bubble_pet = PetState::new("ragdoll");
        bubble_pet.show_default_bubble("你好 3D Overlay Quad!");
        let bubble_overlay = renderer
            .render_scene_overlays(&RenderScene::main(bubble_pet), 630, 660, 2.0)
            .expect("speech bubble overlay must render");
        assert_valid_overlay_surface("speech_bubble", &bubble_overlay, 120);

        // 3b. Inline chat bar (`zwp_text_input_v3`) active
        let chat_scene =
            RenderScene::Main(MainPetScene::new(PetState::new("black")).with_inline_chat(
                InlineChatCompose::new("串门聊天", 6).with_preedit("ma", Some(2)),
            ));
        let chat_overlay = renderer
            .render_scene_overlays(&chat_scene, 630, 660, 2.0)
            .expect("inline chat overlay must render");
        assert_valid_overlay_surface("inline_chat", &chat_overlay, 120);

        // 3c. Floating keycap pop-up bubbles active
        let mut key_pet = PetState::new("orange-tabby");
        key_pet.on_key_down("KeyK", Some(PawSide::Right));
        let key_overlay = renderer
            .render_scene_overlays(&RenderScene::main(key_pet), 630, 660, 2.0)
            .expect("floating key bubble overlay must render");
        assert_valid_overlay_surface("key_bubbles", &key_overlay, 120);

        // 3d. Name tag active:
        //     - MainPetScene renders the cat's engraved name directly onto `collar_fish_tag`
        //       (inside `HitZone::NameTag` and `Analytic Hit-Mask`, NEVER a detached click-through
        //       bottom pill at `y = 283..303` / `py = 566..606`)!
        //     - Use ASCII `"Mochi"` (official KuroCat collar tag label) so headless CI runners
        //       with Latin-only fonts (e.g. GitHub Actions `ubuntu-latest`) rasterize crisp
        //       engraved glyphs, and also verify the zero-font engraved line fallback.
        //     - GuestPetScene renders the friend nickname pill at the bottom (`guest_name_tag_rect`).
        let tag_scene =
            RenderScene::Main(MainPetScene::new(PetState::new("tuxedo")).with_name_tag("Mochi"));
        let tag_overlay = renderer
            .render_scene_overlays(&tag_scene, 630, 660, 2.0)
            .expect("main fish name tag overlay must render");
        let min_tag_pixels = if renderer.has_system_fonts() { 40 } else { 30 };
        assert_valid_overlay_surface("main_fish_name_tag", &tag_overlay, min_tag_pixels);

        let mut headless_renderer = TinySkia2dRenderer::new_headless_empty();
        let headless_tag_overlay = headless_renderer
            .render_scene_overlays(&tag_scene, 630, 660, 2.0)
            .expect("headless main fish name tag overlay must render");
        assert_valid_overlay_surface("main_fish_name_tag_headless", &headless_tag_overlay, 30);

        let tag_hit_mask = renderer.hit_mask(&tag_scene, 315, 330);
        for (variant, overlay) in [
            ("system_fonts", &tag_overlay),
            ("headless_empty", &headless_tag_overlay),
        ] {
            for py in 0..660_u32 {
                for px in 0..630_u32 {
                    let Some([_, _, _, a]) = overlay.pixel_at(px, py) else {
                        continue;
                    };
                    if (566..=606).contains(&py) {
                        assert_eq!(
                            a, 0,
                            "MainPetScene.name_tag ({variant}) must not draw a detached click-through bottom pill at ({px}, {py})"
                        );
                    }
                    if a > 0 {
                        let lx = (px as f32 + 0.5) / 2.0;
                        let ly = (py as f32 + 0.5) / 2.0;
                        assert_eq!(
                            renderer.hit_test(&tag_scene, lx, ly, 315.0, 330.0),
                            HitZone::NameTag,
                            "main name tag overlay pixel ({px}, {py}) -> ({lx}, {ly}) [{variant}] must lie inside HitZone::NameTag"
                        );
                        assert!(
                            tag_hit_mask
                                .iter()
                                .any(|r| r.contains(lx.floor() as i32, ly.floor() as i32)),
                            "main name tag overlay pixel ({px}, {py}) [{variant}] must lie inside Analytic Hit-Mask"
                        );
                    }
                }
            }
        }

        let guest_tag_scene =
            RenderScene::guest(GuestPetState::new("KC-7K9M3P2", "糯米团", "calico", true));
        let guest_tag_overlay = renderer
            .render_scene_overlays(&guest_tag_scene, 630, 660, 2.0)
            .expect("guest name tag pill overlay must render");
        assert_valid_overlay_surface("guest_name_tag_pill", &guest_tag_overlay, 120);

        // 3e. Guest Typing Feedback badge active
        let mut typing_guest = GuestPetState::new("KC-7K9M3P2", "", "calico", true);
        typing_guest.on_remote_key_pulse();
        let badge_overlay = renderer
            .render_scene_overlays(&RenderScene::guest(typing_guest), 630, 660, 2.0)
            .expect("Guest Typing Feedback badge overlay must render");
        assert_valid_overlay_surface("guest_typing_badge", &badge_overlay, 120);
    }

    #[test]
    fn renders_all_12_builtin_wardrobe_accessories_headset_and_guest_fish_tag_in_2d_with_hit_mask_invariants(
    ) {
        use kurocat_core::{
            NameTagMaterial, WardrobeSlot, WardrobeState, WardrobeTransform, BUILTIN_ACCESSORIES,
        };

        let mut renderer = TinySkia2dRenderer::new();
        let base_main = MainPetScene::new(PetState::new("ragdoll"));
        let base_main_frame =
            renderer.render_frame(&RenderScene::Main(base_main.clone()), 315, 330, 1.0);

        let base_guest_state = GuestPetState::new("KC-7K9M3P2", "糯米团", "calico", true);
        let base_guest = GuestPetScene::new(base_guest_state.clone());
        let base_guest_frame =
            renderer.render_frame(&RenderScene::Guest(base_guest.clone()), 315, 330, 1.0);

        let assert_recall_and_invariants = |label: &str, frame: &RenderedFrame| {
            assert_transparent_corners_and_premultiplied(&frame.surface);
            assert_compact_valid_hit_mask(frame);
            let mut visible = 0_usize;
            let mut covered = 0_usize;
            for py in 0..frame.surface.height {
                for px in 0..frame.surface.width {
                    if frame.surface.alpha_at(px, py) >= DEFAULT_HIT_ALPHA_THRESHOLD {
                        visible += 1;
                        if frame
                            .hit_mask
                            .iter()
                            .any(|r| r.contains(px as i32, py as i32))
                        {
                            covered += 1;
                        }
                    }
                }
            }
            let recall = (covered as f64) / (visible.max(1) as f64);
            assert!(
                recall >= 0.985,
                "2D wardrobe scene `{label}` analytic hit-mask recall {:.4} < 0.985 ({covered}/{visible})",
                recall
            );
        };

        assert_eq!(BUILTIN_ACCESSORIES.len(), 12);

        // 1. Every one of the 12 official built-in accessories renders visibly on BOTH Main and Guest in 2D
        for item in BUILTIN_ACCESSORIES {
            let mut ws = WardrobeState::default();
            assert!(ws.equip_slot(item.slot, Some(item.id.to_string())));

            let main_acc = RenderScene::Main(base_main.clone().with_wardrobe(ws.clone()));
            let mf = renderer.render_frame(&main_acc, 315, 330, 1.0);
            assert_ne!(
                mf.surface.pixels, base_main_frame.surface.pixels,
                "2D MainPetScene must visibly render built-in accessory `{}`",
                item.id
            );
            assert_recall_and_invariants(&format!("main:{}", item.id), &mf);

            let guest_acc = RenderScene::Guest(base_guest.clone().with_wardrobe(ws));
            let gf = renderer.render_frame(&guest_acc, 315, 330, 1.0);
            assert_ne!(
                gf.surface.pixels, base_guest_frame.surface.pixels,
                "2D GuestPetScene must visibly render built-in accessory `{}`",
                item.id
            );
            assert_recall_and_invariants(&format!("guest:{}", item.id), &gf);
        }

        // 2. Built-in `headset` renders visibly on BOTH Main and Guest in 2D
        let mut hs_ws = WardrobeState::default();
        hs_ws.set_headset_enabled(true);
        let main_hs = renderer.render_frame(
            &RenderScene::Main(base_main.clone().with_wardrobe(hs_ws.clone())),
            315,
            330,
            1.0,
        );
        assert_ne!(main_hs.surface.pixels, base_main_frame.surface.pixels);
        assert_recall_and_invariants("main:headset", &main_hs);

        let guest_hs = renderer.render_frame(
            &RenderScene::Guest(base_guest.clone().with_wardrobe(hs_ws)),
            315,
            330,
            1.0,
        );
        assert_ne!(guest_hs.surface.pixels, base_guest_frame.surface.pixels);
        assert_recall_and_invariants("guest:headset", &guest_hs);

        // 3. Slot colors, clamped `(x, y, scale)` transforms, and CatPose head/neck motion visibly drive 2D pixels
        let mut styled_a = WardrobeState::default();
        styled_a.equip_slot(WardrobeSlot::HeadTop, Some("fish-clip".to_string()));
        styled_a.equip_slot(WardrobeSlot::Face, Some("heart-blush".to_string()));
        styled_a.equip_slot(WardrobeSlot::Neck, Some("red-bowtie".to_string()));
        styled_a.set_headset_enabled(true);
        let frame_default_style = renderer.render_frame(
            &RenderScene::Main(base_main.clone().with_wardrobe(styled_a.clone())),
            315,
            330,
            1.0,
        );

        let mut styled_b = styled_a.clone();
        styled_b.set_slot_color(WardrobeSlot::HeadTop, "#ff4488", Some("#52f7d4"));
        styled_b.set_slot_color(WardrobeSlot::Neck, "#3d7fd6", Some("#ffe066"));
        let frame_recolored = renderer.render_frame(
            &RenderScene::Main(base_main.clone().with_wardrobe(styled_b.clone())),
            315,
            330,
            1.0,
        );
        assert_ne!(
            frame_default_style.surface.pixels, frame_recolored.surface.pixels,
            "2D wardrobe renderer must honor custom slot primary/accent colors"
        );

        let mut styled_tf = styled_b.clone();
        styled_tf.set_slot_transform(
            WardrobeSlot::HeadTop,
            WardrobeTransform::new(0.45, 0.35, 1.35),
        );
        let frame_transformed = renderer.render_frame(
            &RenderScene::Main(base_main.clone().with_wardrobe(styled_tf.clone())),
            315,
            330,
            1.0,
        );
        assert_ne!(
            frame_recolored.surface.pixels, frame_transformed.surface.pixels,
            "2D wardrobe renderer must honor clamped (x, y, scale) slot transforms"
        );
        assert_recall_and_invariants("main:styled_transformed", &frame_transformed);

        let mut leaning_pet = PetState::new("ragdoll");
        leaning_pet.on_mouse_move(0.15, 0.45);
        for _ in 0..16 {
            leaning_pet.tick(1.0 / 30.0);
        }
        let frame_leaning = renderer.render_frame(
            &RenderScene::Main(MainPetScene::new(leaning_pet).with_wardrobe(styled_tf)),
            315,
            330,
            1.0,
        );
        assert_ne!(
            frame_transformed.surface.pixels, frame_leaning.surface.pixels,
            "2D accessories must move organically with live CatPose head/neck motion"
        );
        assert_recall_and_invariants("main:leaning_wardrobe", &frame_leaning);

        // 4. Visiting guest collar-hung fish name tag renders in 2D, hits `HitZone::NameTag`,
        //    and emits engraved 3D Overlay Quad glyphs!
        let guest_with_fish = RenderScene::Guest(
            GuestPetScene::new(GuestPetState::new("KC-7K9M3P2", "", "calico", false))
                .with_show_name_tag(false)
                .with_name_tag("Tuanzi")
                .with_name_tag_material(NameTagMaterial::Gold),
        );
        let guest_no_fish = RenderScene::Guest(
            GuestPetScene::new(GuestPetState::new("KC-7K9M3P2", "", "calico", false))
                .with_show_name_tag(false),
        );
        let f_guest_fish = renderer.render_frame(&guest_with_fish, 315, 330, 1.0);
        let f_guest_bare = renderer.render_frame(&guest_no_fish, 315, 330, 1.0);
        assert_ne!(
            f_guest_fish.surface.pixels, f_guest_bare.surface.pixels,
            "GuestPetScene must draw collar-hung fish name tag in 2D when non-empty"
        );
        assert_recall_and_invariants("guest:fish_name_tag", &f_guest_fish);
        assert_eq!(
            renderer.hit_test(&guest_with_fish, 157.5, 152.0, 315.0, 330.0),
            HitZone::NameTag
        );
        let guest_fish_overlay = renderer
            .render_scene_overlays(&guest_with_fish, 630, 660, 2.0)
            .expect("guest fish name tag must emit 3D Overlay Quad engraved text");
        assert!(guest_fish_overlay.as_bytes().iter().any(|&b| b != 0));
    }

    #[test]
    fn sticker_2d_sidecars_decode_cache_and_render_in_2d_with_transforms_pose_and_anim() {
        use image::{ImageFormat, Rgba, RgbaImage};
        use kurocat_core::{
            import_sticker_bytes_accessory, load_raw_accessory_sidecar, remove_imported_accessory,
            save_accessory_sidecar, NameTagMaterial, WardrobeSidecarAnim, WardrobeSlot,
            WardrobeState, WardrobeTransform,
        };
        use std::io::Cursor;
        use tempfile::tempdir;

        let _ = NameTagMaterial::Silver;
        let dir = tempdir().expect("temp profile dir");
        let mut renderer = TinySkia2dRenderer::new();
        assert_eq!(renderer.cached_sticker_count(), 0);

        // Encode a crisp 32x20 opaque magenta/gold badge PNG so composited pixels stand out clearly
        let mut png_bytes = Vec::new();
        let img = RgbaImage::from_fn(32, 20, |x, y| {
            if !(2..30).contains(&x) || !(2..18).contains(&y) {
                Rgba([0xFF, 0xE0, 0x66, 0xFF])
            } else {
                Rgba([0xF0, 0x38, 0x82, 0xF2])
            }
        });
        img.write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
            .expect("encode sticker png");

        let base_pet = PetState::new("black");
        let bare_scene =
            RenderScene::Main(MainPetScene::new(base_pet.clone()).with_profile_dir(dir.path()));
        let bare_frame = renderer.render_frame(&bare_scene, 315, 330, 1.0);

        // 1. Equip `sticker_2d` across `HeadTop`, `Face`, and `Neck`, verifying cache reuse & visible pixels
        for slot in WardrobeSlot::ALL {
            let mut ws = WardrobeState::default();
            let imported = import_sticker_bytes_accessory(
                dir.path(),
                &png_bytes,
                "neon_badge",
                slot,
                Some("霓虹徽章"),
                &mut ws,
            )
            .expect("import sticker_2d");

            let scene = RenderScene::Main(
                MainPetScene::new(base_pet.clone())
                    .with_wardrobe(ws.clone())
                    .with_profile_dir(dir.path()),
            );
            let frame1 = renderer.render_frame(&scene, 315, 330, 1.0);
            assert_ne!(
                frame1.surface.pixels, bare_frame.surface.pixels,
                "2D TinySkia2dRenderer must visibly render sticker_2d on {:?}",
                slot
            );
            assert_transparent_corners_and_premultiplied(&frame1.surface);
            assert_compact_valid_hit_mask(&frame1);
            assert_eq!(renderer.cached_sticker_count(), 1);

            // Second frame reuses cached premultiplied Pixmap deterministically
            let frame2 = renderer.render_frame(&scene, 315, 330, 1.0);
            assert_eq!(frame1.surface.pixels, frame2.surface.pixels);

            // Slot `(x, y, scale)` transform moves/scales the rendered 2D sticker
            let mut ws_tf = ws.clone();
            ws_tf.set_slot_transform(slot, WardrobeTransform::new(0.45, -0.35, 1.45));
            let tf_frame = renderer.render_frame(
                &RenderScene::Main(
                    MainPetScene::new(base_pet.clone())
                        .with_wardrobe(ws_tf)
                        .with_profile_dir(dir.path()),
                ),
                315,
                330,
                1.0,
            );
            assert_ne!(frame1.surface.pixels, tf_frame.surface.pixels);
            assert_transparent_corners_and_premultiplied(&tf_frame.surface);

            // Removing the accessory evicts the cached Pixmap on the next frame
            remove_imported_accessory(dir.path(), &imported.id, &mut ws).unwrap();
            let cleared = renderer.render_frame(
                &RenderScene::Main(
                    MainPetScene::new(base_pet.clone())
                        .with_wardrobe(ws)
                        .with_profile_dir(dir.path()),
                ),
                315,
                330,
                1.0,
            );
            assert_eq!(renderer.cached_sticker_count(), 0);
            assert_eq!(cleared.surface.pixels, bare_frame.surface.pixels);
        }

        // 2. Verify deterministic finite 2D `anim` (`float`, `bob`, `spin`) evaluation & rendering
        for anim in [
            WardrobeSidecarAnim::None,
            WardrobeSidecarAnim::Float,
            WardrobeSidecarAnim::Bob,
            WardrobeSidecarAnim::Sway,
            WardrobeSidecarAnim::Spin,
        ] {
            for t in [0.0_f32, 0.45, 1.35, 100_000.0, f32::NAN] {
                let (dy, rot) = evaluate_sidecar_anim_2d(anim, t);
                assert!(dy.is_finite() && dy.abs() <= 4.0);
                assert!(rot.is_finite() && rot.abs() <= core::f32::consts::TAU);
            }
        }

        let mut anim_ws = WardrobeState::default();
        let spin_imp = import_sticker_bytes_accessory(
            dir.path(),
            &png_bytes,
            "spin_star",
            WardrobeSlot::HeadTop,
            Some("旋转贴纸"),
            &mut anim_ws,
        )
        .unwrap();
        let (_, mut sidecar) =
            load_raw_accessory_sidecar(dir.path(), &spin_imp.accessory_id).unwrap();
        sidecar.anim = Some("spin".to_string());
        save_accessory_sidecar(dir.path(), &spin_imp.accessory_id, &sidecar).unwrap();
        // Bump imported_at so renderer reloads updated sidecar metadata
        for entry in &mut anim_ws.imported_accessories {
            entry.imported_at += 10;
        }

        let pet_t0 = PetState::new("black");
        let mut pet_t1 = PetState::new("black");
        pet_t1.tick(0.25);
        pet_t1.tick(0.25);

        let f_t0 = renderer.render_frame(
            &RenderScene::Main(
                MainPetScene::new(pet_t0)
                    .with_wardrobe(anim_ws.clone())
                    .with_profile_dir(dir.path()),
            ),
            315,
            330,
            1.0,
        );
        let f_t1 = renderer.render_frame(
            &RenderScene::Main(
                MainPetScene::new(pet_t1)
                    .with_wardrobe(anim_ws)
                    .with_profile_dir(dir.path()),
            ),
            315,
            330,
            1.0,
        );
        assert_ne!(
            f_t0.surface.pixels, f_t1.surface.pixels,
            "anim='spin' on sticker_2d must deterministically animate across elapsed_secs"
        );
        assert_transparent_corners_and_premultiplied(&f_t1.surface);
    }

    #[test]
    fn three_d_overlay_quad_excludes_fish_name_tag_at_zero_idle_cost_while_preserving_2d_and_live_ui(
    ) {
        use kurocat_core::{CollarColor, GuestPetState, NameTagMaterial, RenderMode};

        let mut skia = TinySkia2dRenderer::new();
        let mut hybrid = HybridPetRenderer::new(RenderMode::ThreeD);

        // 1. MainPetScene with ONLY a collar-hung fish name_tag active:
        //    - 2D mode still draws the fish tag & reports active 2D overlays;
        //    - 3D mode renders the engraved fish tag in GLES and reports ZERO active 3D Overlay Quad work!
        let main_tag_only = RenderScene::Main(
            MainPetScene::new(PetState::new("ragdoll"))
                .with_collar_color(CollarColor::Blue)
                .with_name_tag("糯米团")
                .with_name_tag_material(NameTagMaterial::Gold),
        );
        assert!(
            cat_draw::has_active_scene_overlays(&main_tag_only),
            "2D overlay predicate must retain fish name_tag"
        );
        assert!(
            !has_active_3d_scene_overlays(&main_tag_only),
            "3D Overlay Quad predicate MUST return false when only collar fish name_tag is active"
        );
        assert!(!skia.has_active_3d_overlays(&main_tag_only));
        assert!(skia
            .render_3d_scene_overlays(&main_tag_only, 630, 660, 2.0)
            .is_none());
        assert!(!hybrid.has_active_3d_overlays(&main_tag_only));
        assert!(hybrid
            .render_3d_scene_overlays(&main_tag_only, 630, 660, 2.0)
            .is_none());

        // Verify 2D mode still renders the 2D fish name tag visibly
        let main_no_tag = RenderScene::Main(
            MainPetScene::new(PetState::new("ragdoll")).with_collar_color(CollarColor::Blue),
        );
        let f2d_tag = skia.render_frame(&main_tag_only, 315, 330, 1.0);
        let f2d_bare = skia.render_frame(&main_no_tag, 315, 330, 1.0);
        assert_ne!(
            f2d_tag.surface.pixels, f2d_bare.surface.pixels,
            "2D renderer must keep drawing the 2D fish name tag cleanly"
        );

        // 2. GuestPetScene with ONLY collar fish name_tag (`show_name_tag == false`, no bubble, no typing):
        //    must also incur ZERO 3D Overlay Quad work!
        let guest_fish_only = RenderScene::Guest(
            GuestPetScene::new(GuestPetState::new("KC-7K9M3P2", "", "white", false))
                .with_show_name_tag(false)
                .with_name_tag("Mochi")
                .with_name_tag_material(NameTagMaterial::Obsidian),
        );
        assert!(!has_active_3d_scene_overlays(&guest_fish_only));
        assert!(skia
            .render_3d_scene_overlays(&guest_fish_only, 630, 660, 2.0)
            .is_none());

        // 3. Active speech bubble, fcitx5 inline chat, floating key bubbles, guest nickname pill,
        //    and Guest Typing Feedback MUST still activate the 3D Overlay Quad!
        let mut pet_bubble = PetState::new("ragdoll");
        pet_bubble.show_default_bubble("喵呜～");
        let main_with_bubble = RenderScene::Main(
            MainPetScene::new(pet_bubble)
                .with_collar_color(CollarColor::Blue)
                .with_name_tag("糯米团"),
        );
        assert!(has_active_3d_scene_overlays(&main_with_bubble));
        let bubble_ov = hybrid
            .render_3d_scene_overlays(&main_with_bubble, 630, 660, 2.0)
            .expect("speech bubble must emit 3D Overlay Quad");
        for (cx, cy) in [(0, 0), (629, 0), (0, 659), (629, 659), (328, 304)] {
            assert_eq!(
                bubble_ov.pixel_at(cx, cy),
                Some([0, 0, 0, 0]),
                "3D Overlay Quad must keep corners and collar fish-tag region ({cx}, {cy}) transparent"
            );
        }
        let mut bubble_visible = 0_usize;
        for &[r, g, b, a] in bubble_ov.as_bytes().as_chunks::<4>().0 {
            assert!(r <= a && g <= a && b <= a);
            if a > 0 {
                bubble_visible += 1;
            }
        }
        assert!(bubble_visible > 500);

        let main_with_chat = RenderScene::Main(
            MainPetScene::new(PetState::new("ragdoll"))
                .with_name_tag("糯米团")
                .with_inline_chat(
                    InlineChatCompose::new("你好", "你好".len()).with_preedit("ma", Some(2)),
                ),
        );
        assert!(has_active_3d_scene_overlays(&main_with_chat));
        assert!(hybrid
            .render_3d_scene_overlays(&main_with_chat, 315, 330, 1.0)
            .is_some());

        let mut pet_key_bubble = PetState::new("ragdoll");
        pet_key_bubble.show_key_bubbles = true;
        pet_key_bubble.on_key_down("KeyK", None);
        let main_with_key_bubble = RenderScene::Main(
            MainPetScene::new(pet_key_bubble)
                .with_show_key_bubbles(true)
                .with_name_tag("糯米团"),
        );
        assert!(has_active_3d_scene_overlays(&main_with_key_bubble));
        assert!(hybrid
            .render_3d_scene_overlays(&main_with_key_bubble, 315, 330, 1.0)
            .is_some());

        let mut guest_typing = GuestPetState::new("KC-7K9M3P2", "", "calico", true);
        guest_typing.on_remote_key_pulse();
        let guest_typing_scene = RenderScene::Guest(
            GuestPetScene::new(guest_typing)
                .with_show_name_tag(false)
                .with_name_tag("Tuanzi"),
        );
        assert!(
            has_active_3d_scene_overlays(&guest_typing_scene),
            "Guest Typing Feedback badge must still activate 3D Overlay Quad"
        );
        assert!(hybrid
            .render_3d_scene_overlays(&guest_typing_scene, 315, 330, 1.0)
            .is_some());
    }
}
