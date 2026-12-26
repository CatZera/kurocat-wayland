//! Presentation-capable `PetRenderer` boundary, procedural 2D `tiny-skia` rendering,
//! and CPU `Analytic Hit-Mask` generation (ADR 0007).

pub mod cat_draw;
pub mod hit_mask;
pub mod renderer;
pub mod skia2d;
pub mod text;

pub use cat_draw::{
    DesignRect, CANONICAL_LOGICAL_HEIGHT, CANONICAL_LOGICAL_WIDTH, TYPING_BADGE_DESIGN_RECT,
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
    DEFAULT_LOGICAL_HEIGHT, DEFAULT_LOGICAL_WIDTH, GUEST_TYPING_BADGE_FADE_OUT_SECS,
};
pub use skia2d::TinySkia2dRenderer;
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
        for px in surface.as_bytes().chunks_exact(4) {
            let (r, g, b, a) = (px[0], px[1], px[2], px[3]);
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

        // 2. Chin below mouth (~164, 134) -> HitZone::Chin
        assert_eq!(
            renderer.hit_test(&scene, 164.0, 134.0, lw, lh),
            HitZone::Chin
        );

        // 3. Forehead (~164, 92) and ear (~132, 68) -> HitZone::Head
        assert_eq!(
            renderer.hit_test(&scene, 164.0, 92.0, lw, lh),
            HitZone::Head
        );
        assert_eq!(
            renderer.hit_test(&scene, 132.0, 68.0, lw, lh),
            HitZone::Head
        );

        // 4. Plump chest/torso (~164, 180) -> HitZone::Body
        assert_eq!(
            renderer.hit_test(&scene, 164.0, 180.0, lw, lh),
            HitZone::Body
        );

        // 5. Swaying tail tip/shaft on screen-right (~255, 150) -> HitZone::Tail
        assert_eq!(
            renderer.hit_test(&scene, 255.0, 150.0, lw, lh),
            HitZone::Tail
        );

        // Desk keyboard (~164, 248) and mouse pad (~50, 250) -> HitZone::Keyboard
        assert_eq!(
            renderer.hit_test(&scene, 164.0, 248.0, lw, lh),
            HitZone::Keyboard
        );
        assert_eq!(
            renderer.hit_test(&scene, 50.0, 250.0, lw, lh),
            HitZone::Keyboard
        );

        // Name tag pill (~164, 293) -> HitZone::NameTag
        assert_eq!(
            renderer.hit_test(&scene, 164.0, 293.0, lw, lh),
            HitZone::NameTag
        );

        // Live deformed CatPose: leaning head right moves Nose center rightward!
        let mut leaning = PetState::new("black");
        leaning.set_cursor_target(1.0, 0.5);
        for _ in 0..18 {
            leaning.tick(1.0 / 30.0);
        }
        let leaning_scene = RenderScene::main(leaning);
        assert_eq!(
            renderer.hit_test(&leaning_scene, 177.0, 117.0, lw, lh),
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
            renderer.hit_test(&pure_scene, 164.0, 180.0, 315.0, 330.0),
            HitZone::Body
        );
        assert_eq!(
            renderer.hit_test(&pure_scene, 164.0, 293.0, 315.0, 330.0),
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
            .chunks_exact(4)
            .map(|px| px[3])
            .max()
            .unwrap_or(0);
        let max_alpha_faded = main_faded
            .surface
            .pixels
            .chunks_exact(4)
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
            .chunks_exact(4)
            .map(|px| px[3])
            .max()
            .unwrap_or(0);
        assert!(
            guest_max_alpha < 40 && guest_max_alpha > 20,
            "expected ~12.5% guest hover-faded alpha (~32), got {guest_max_alpha}"
        );
    }

    #[test]
    fn idle_paws_stay_tucked_at_chest_reach_keyboard_or_mouse_on_input_and_tuck_back_cleanly() {
        let mut renderer = TinySkia2dRenderer::new();

        let base_pet = PetState::new("ragdoll");
        let rest_frame = renderer.render_frame(&RenderScene::main(base_pet.clone()), 315, 330, 1.0);

        // 1. Right-hand keystroke reaches right paw down onto right keyboard, then tucks completely
        // back off the keyboard ~0.55-0.70s after key release so keyboard pixels return to bare rest!
        let mut typing_pet = base_pet.clone();
        typing_pet.set_show_key_bubbles(false);
        typing_pet.on_key_down("KeyK", Some(PawSide::Right));
        typing_pet.tick(0.06);
        let strike_frame =
            renderer.render_frame(&RenderScene::main(typing_pet.clone()), 315, 330, 1.0);

        let mut kb_reach_diffs = 0_usize;
        for y in 222..264 {
            for x in 168..244 {
                if rest_frame.surface.pixel_at(x, y) != strike_frame.surface.pixel_at(x, y) {
                    kb_reach_diffs += 1;
                }
            }
        }
        assert!(
            kb_reach_diffs >= 250,
            "expected right paw to visibly reach onto right keyboard keycaps, got {kb_reach_diffs} diff px"
        );

        // Release key and wait ~0.70s: paw must tuck all the way back off the keyboard!
        typing_pet.on_key_up("KeyK");
        for _ in 0..24 {
            typing_pet.tick(1.0 / 30.0); // 0.80s
        }
        assert_eq!(typing_pet.pose().right_paw_reach, 0.0);
        let post_type_frame = renderer.render_frame(&RenderScene::main(typing_pet), 315, 330, 1.0);
        let mut kb_lingering_diffs = 0_usize;
        for y in 222..264 {
            for x in 168..244 {
                if rest_frame.surface.pixel_at(x, y) != post_type_frame.surface.pixel_at(x, y) {
                    kb_lingering_diffs += 1;
                }
            }
        }
        assert_eq!(
            kb_lingering_diffs, 0,
            "expected keyboard region to be 100% clear of right paw after tucking back, got {kb_lingering_diffs} diff px"
        );

        // 2. At rest, left paw must NOT sit on the mouse pad (x: 24..76, y: 228..274):
        // clicking mouse at default centered cursor reaches paw onto the mouse pad, and waiting ~0.90s
        // tucks the paw back off the mouse pad so mouse pad pixels match bare rest!
        let mut mouse_pet = base_pet;
        mouse_pet.on_mouse_click();
        mouse_pet.tick(0.08);
        let mouse_reach_frame =
            renderer.render_frame(&RenderScene::main(mouse_pet.clone()), 315, 330, 1.0);

        // Even past the 0.14s click highlight (at t = 0.22s while paw is still holding on mouse),
        // the mouse pad has the cat's paw visibly resting on it compared to tucked idle!
        mouse_pet.tick(0.14);
        let mouse_hold_frame =
            renderer.render_frame(&RenderScene::main(mouse_pet.clone()), 315, 330, 1.0);
        let mut pad_paw_diffs = 0_usize;
        for y in 228..272 {
            for x in 24..76 {
                if rest_frame.surface.pixel_at(x, y) != mouse_hold_frame.surface.pixel_at(x, y) {
                    pad_paw_diffs += 1;
                }
            }
        }
        assert!(
            pad_paw_diffs >= 220,
            "expected mouse paw on mouse pad during active hold vs bare mouse pad at rest, got {pad_paw_diffs}"
        );

        // Wait until mouse inactivity tuck completes (~0.90s total): mouse pad returns to bare rest!
        for _ in 0..24 {
            mouse_pet.tick(1.0 / 30.0);
        }
        assert_eq!(mouse_pet.pose().mouse_paw_reach, 0.0);
        let mouse_tucked_frame =
            renderer.render_frame(&RenderScene::main(mouse_pet), 315, 330, 1.0);
        let mut pad_lingering_diffs = 0_usize;
        for y in 228..272 {
            for x in 24..76 {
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
    fn chibi_head_ears_and_seamless_faded_shoulder_arms_render_without_seams_or_clipping() {
        let mut renderer = TinySkia2dRenderer::new();

        // 1. Snow-white solid coat exposes any harsh dark outline seam at the shoulder root!
        let idle_white = PetState::new("white");
        let idle_frame =
            renderer.render_frame(&RenderScene::main(idle_white.clone()), 315, 330, 1.0);

        // Upper left & right shoulder roots (inside chest fur, t = 0..0.30 of arm) must melt
        // seamlessly into the coat with ZERO dark outline pixels (r < 195).
        let mut idle_shoulder_seam_px = 0_usize;
        for y in 147..160 {
            for x in (123..146).chain(182..205) {
                if let Some([r, _g, _b, a]) = idle_frame.surface.pixel_at(x, y) {
                    assert_eq!(a, 255, "expected solid coat pixel at ({x}, {y})");
                    if r < 195 {
                        idle_shoulder_seam_px += 1;
                    }
                }
            }
        }
        assert_eq!(
            idle_shoulder_seam_px, 0,
            "expected zero harsh dark outline seam pixels at tucked shoulder root, got {idle_shoulder_seam_px}"
        );

        // Lower tucked mitten paws (y: 182..195, x: 136..192) still have crisp outline/toe-bean ink!
        let mut lower_paw_ink_px = 0_usize;
        for y in 182..195 {
            for x in 136..192 {
                if let Some([r, _g, _b, a]) = idle_frame.surface.pixel_at(x, y) {
                    if a == 255 && r < 185 {
                        lower_paw_ink_px += 1;
                    }
                }
            }
        }
        assert!(
            lower_paw_ink_px >= 24,
            "expected defined lower mitten contour & toe-beans, got only {lower_paw_ink_px} ink px"
        );

        // Even when left arm reaches outward to the mouse, the shoulder merge cap erases the body
        // contour seam across the shoulder root interior!
        let mut reaching_white = idle_white;
        reaching_white.on_mouse_click();
        reaching_white.tick(0.08);
        let reach_frame = renderer.render_frame(&RenderScene::main(reaching_white), 315, 330, 1.0);
        let mut reach_shoulder_seam_px = 0_usize;
        for y in 149..159 {
            for x in 124..140 {
                if let Some([r, _g, _b, a]) = reach_frame.surface.pixel_at(x, y) {
                    if a == 255 && r < 195 {
                        reach_shoulder_seam_px += 1;
                    }
                }
            }
        }
        assert_eq!(
            reach_shoulder_seam_px, 0,
            "expected shoulder merge cap to eliminate dark body-outline seam when arm reaches out, got {reach_shoulder_seam_px}"
        );

        // 2. Proportional chibi ears & fuller cheeks on larger head without canvas clipping
        let mut min_ear_x = 315_u32;
        let mut max_ear_x = 0_u32;
        for x in 0..315 {
            if idle_frame.surface.alpha_at(x, 66) >= 200 {
                min_ear_x = min_ear_x.min(x);
                max_ear_x = max_ear_x.max(x);
            }
        }
        let ear_span = max_ear_x.saturating_sub(min_ear_x);
        assert!(
            ear_span >= 86,
            "expected wider chibi ear span (>= 86px at y=66) matching larger head, got {ear_span}"
        );

        // Rendered opaque chibi cheek half-width (y=113) exceeds trimmed lower-body thigh half-width (y=192)
        let left_opaque_extent = |y: u32| -> u32 {
            (0..164)
                .find(|&x| idle_frame.surface.alpha_at(x, y) == 255)
                .map(|min_x| 164 - min_x)
                .unwrap_or(0)
        };
        let cheek_hw = left_opaque_extent(113);
        let thigh_hw = left_opaque_extent(192);
        assert!(
            cheek_hw > thigh_hw,
            "expected rendered chibi cheek half-width ({cheek_hw}) > thigh half-width ({thigh_hw})"
        );

        // Widest plush British Shorthair ("gray", width_scale=1.04) leaned/tilted with chin-scratch
        // hearts stays strictly inside 315x330 with >= 8px transparent outer margin across 1.0x/2.0x/2.6667x
        let mut widest_pet = PetState::new("gray");
        widest_pet.set_cursor_target(0.0, 0.2);
        widest_pet.trigger_click_reaction(kurocat_core::ClickTarget::Chin);
        for _ in 0..20 {
            widest_pet.tick(1.0 / 30.0);
        }
        let widest_scene = RenderScene::main(widest_pet);
        for (pw, ph, scale) in [
            (315_u32, 330_u32, 1.0_f32),
            (630, 660, 2.0),
            (840, 880, 2.6667),
        ] {
            let f = renderer.render_frame(&widest_scene, pw, ph, scale);
            assert_transparent_corners_and_premultiplied(&f.surface);
            assert_compact_valid_hit_mask(&f);
            let margin = (8.0 * scale).floor() as u32;
            for x in 0..pw {
                for y in (0..margin).chain((ph - margin)..ph) {
                    assert_eq!(
                        f.surface.alpha_at(x, y),
                        0,
                        "clipping near top/bottom border ({x}, {y}) at scale {scale}"
                    );
                }
            }
            for y in 0..ph {
                for x in (0..margin).chain((pw - margin)..pw) {
                    assert_eq!(
                        f.surface.alpha_at(x, y),
                        0,
                        "clipping near left/right border ({x}, {y}) at scale {scale}"
                    );
                }
            }
        }
    }
}
