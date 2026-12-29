//! Procedural 3D **Wardrobe Loadout** meshes and deterministic `CatPose` / `CatAnchors3d`
//! attachment & float/sway animation evaluator for all 12 official built-in 2D/3D accessories
//! (`witch-hat`, `beret`, `sprout`, `halo`, `straw-hat`, `fish-clip`, `chef-hat`, `bucket-hat`,
//! `pixel-shades`, `round-glasses`, `heart-blush`, `red-bowtie`) plus the `headset` toggle (ADR 0008, ADR 0010).

#![forbid(unsafe_code)]

use core::f32::consts::{FRAC_PI_2, PI, TAU};

use kurocat_core::{parse_hex_rgb_u8, AccessoryLoadout, CatPose, WardrobeSlot, WardrobeState};

use super::cat_mesh::{
    pear_radius_at_y, pear_surface_z, sample_catmull_rom_3d, CatAnchors3d, MeshRange,
    StudioMaterial3d, CAT_VERTEX_FLOATS, COLLAR_Y, PART_SOLID_OR_DECAL, Z_SCALE,
};
use super::mesh::{
    add3, cross3, dot3, hex_rgb, length3, lerp, lerp3, mat3_mul_vec3, mat4_identity, mat4_mul,
    mat4_transform_point3, mat4_translation, mat4_trs_yxz, normal_mat3_from_mat4, normalize3,
    scale3, sub3,
};

/// Single solid-shader draw call emitted for an equipped 3D wardrobe accessory sub-mesh.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WardrobeDrawCall3d {
    pub range: MeshRange,
    pub model: [f32; 16],
    pub material: StudioMaterial3d,
    /// `1.0` for opaque studio parts; `< 1.0` for semi-transparent parts (e.g. `round-glasses` lenses).
    pub alpha: f32,
}

/// Deterministic 3D ear-tuck posture modulation activated when a full-crown hat
/// (`witch-hat`, `beret`, `straw-hat`, `chef-hat`, `bucket-hat`) or `headset` is equipped.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EarTuckProfile {
    /// Normalized ear-tuck weight (`0.0..=1.0`, strictly `0.0` when unequipped or wearing open items).
    pub amount: f32,
    /// Subtle inward roll angle in radians (`>= 0.0`) pulling ear tips toward the crown centerline.
    pub inward_rad: f32,
    /// Forward/downward fold pitch angle in radians (`>= 0.0`) tucking ears under brims & headbands.
    pub downward_rad: f32,
    /// Vertical ear length multiplier (`0.72..=1.0`, `1.0` when untucked).
    pub scale_y: f32,
}

impl EarTuckProfile {
    /// Strictly neutral ear-tuck profile (`0.0` tuck, `1.0` vertical scale).
    pub const NEUTRAL: Self = Self {
        amount: 0.0,
        inward_rad: 0.0,
        downward_rad: 0.0,
        scale_y: 1.0,
    };

    /// Construct a bounded, non-inverted [`EarTuckProfile`] from a normalized `0.0..=1.0` tuck weight.
    #[inline]
    pub fn from_amount(raw_amount: f32) -> Self {
        if !raw_amount.is_finite() || raw_amount <= 0.0 {
            return Self::NEUTRAL;
        }
        let t = raw_amount.clamp(0.0, 1.0);
        Self {
            amount: t,
            inward_rad: 0.16 * t,
            downward_rad: 0.84 * t,
            scale_y: 1.0 - 0.30 * t,
        }
    }
}

impl Default for EarTuckProfile {
    fn default() -> Self {
        Self::NEUTRAL
    }
}

/// Returns `true` when `id` is one of the 5 built-in full-crown `headTop` hats
/// (`witch-hat`, `beret`, `straw-hat`, `chef-hat`, `bucket-hat`) that cover the upper ear line.
#[inline]
pub fn is_full_crown_hat_id(id: &str) -> bool {
    matches!(
        id.trim(),
        "witch-hat" | "beret" | "straw-hat" | "chef-hat" | "bucket-hat"
    )
}

#[inline]
fn crown_hat_tuck_weight(id: &str) -> f32 {
    match id.trim() {
        "bucket-hat" => 0.92,
        "witch-hat" | "straw-hat" => 0.88,
        "beret" => 0.84,
        "chef-hat" => 0.78,
        _ => 0.0,
    }
}

/// Evaluate the structured [`EarTuckProfile`] for an equipped [`AccessoryLoadout`].
///
/// Activates smoothly for all 5 full-crown `headTop` hats (`witch-hat`, `beret`, `straw-hat`,
/// `chef-hat`, `bucket-hat`) and `headset` (clamping cleanly to `1.0` when both are combined),
/// while remaining strictly [`EarTuckProfile::NEUTRAL`] (`0.0`) for `halo`, `sprout`, `fish-clip`,
/// `face`/`neck` items, custom sidecars, and unequipped loadouts.
pub fn ear_tuck_profile_for_loadout(loadout: &AccessoryLoadout) -> EarTuckProfile {
    let hat_w = loadout
        .equipped_slot(WardrobeSlot::HeadTop)
        .map_or(0.0, crown_hat_tuck_weight);
    let hs_w = if loadout.headset_enabled() { 0.76 } else { 0.0 };
    if hat_w <= 0.0 && hs_w <= 0.0 {
        return EarTuckProfile::NEUTRAL;
    }
    let combined = (hat_w.max(hs_w) + hat_w.min(hs_w) * 0.35).clamp(0.0, 1.0);
    EarTuckProfile::from_amount(combined)
}

/// Return the normalized `0.0..=1.0` dynamic ear-tuck weight for `loadout`.
#[inline]
pub fn ear_tuck_for_loadout(loadout: &AccessoryLoadout) -> f32 {
    ear_tuck_profile_for_loadout(loadout).amount
}

/// Sub-mesh ranges for a single built-in 3D accessory grouped by material role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AccessoryMeshParts3d {
    pub primary: MeshRange,
    pub accent: MeshRange,
    pub detail: MeshRange,
}

/// Sub-mesh ranges for the sculpted 3D neon gaming headset (`headset: true`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HeadsetMeshParts3d {
    pub shell: MeshRange,
    pub pad: MeshRange,
    pub metal: MeshRange,
    pub boom: MeshRange,
    pub ear_led: MeshRange,
    pub mic_led: MeshRange,
}

/// Static GPU-resident mesh atlas containing all 12 built-in 2D/3D accessories + `headset`.
#[derive(Debug, Clone)]
pub struct StaticWardrobeMesh3d {
    pub vertices: Vec<f32>,
    pub indices: Vec<u16>,
    pub witch_hat: AccessoryMeshParts3d,
    pub beret: AccessoryMeshParts3d,
    pub sprout: AccessoryMeshParts3d,
    pub halo: AccessoryMeshParts3d,
    pub straw_hat: AccessoryMeshParts3d,
    pub fish_clip: AccessoryMeshParts3d,
    pub chef_hat: AccessoryMeshParts3d,
    pub bucket_hat: AccessoryMeshParts3d,
    pub pixel_shades: AccessoryMeshParts3d,
    pub round_glasses: AccessoryMeshParts3d,
    pub heart_blush: AccessoryMeshParts3d,
    pub red_bowtie_bow: AccessoryMeshParts3d,
    pub red_bowtie_strap: MeshRange,
    pub headset: HeadsetMeshParts3d,
}

impl StaticWardrobeMesh3d {
    /// Total vertex count in the static wardrobe atlas.
    #[inline]
    pub fn vertex_count(&self) -> usize {
        self.vertices.len() / CAT_VERTEX_FLOATS
    }

    /// Look up the [`AccessoryMeshParts3d`] for any of the 12 official built-in accessory IDs.
    pub fn parts_for_builtin(&self, id: &str) -> Option<AccessoryMeshParts3d> {
        match id.trim() {
            "witch-hat" => Some(self.witch_hat),
            "beret" => Some(self.beret),
            "sprout" => Some(self.sprout),
            "halo" => Some(self.halo),
            "straw-hat" => Some(self.straw_hat),
            "fish-clip" => Some(self.fish_clip),
            "chef-hat" => Some(self.chef_hat),
            "bucket-hat" => Some(self.bucket_hat),
            "pixel-shades" => Some(self.pixel_shades),
            "round-glasses" => Some(self.round_glasses),
            "heart-blush" => Some(self.heart_blush),
            "red-bowtie" => Some(self.red_bowtie_bow),
            _ => None,
        }
    }
}

#[inline]
fn hex_str_to_rgb(raw: &str, fallback_hex: u32) -> [f32; 3] {
    match parse_hex_rgb_u8(raw) {
        Some([r, g, b]) => [
            f32::from(r) / 255.0,
            f32::from(g) / 255.0,
            f32::from(b) / 255.0,
        ],
        None => hex_rgb(fallback_hex),
    }
}

#[inline]
fn studio_mat(
    base_rgb: [f32; 3],
    spec: f32,
    power: f32,
    rim: f32,
    rim_rgb: [f32; 3],
) -> StudioMaterial3d {
    StudioMaterial3d {
        base_rgb,
        rim_rgb,
        params: [spec, power, rim],
    }
}

/// Evaluate all solid & translucent 3D draw calls for `wardrobe` attached to `anchors` and
/// animated deterministically by `pose` (`elapsed_secs`, `head_tilt`, `typing_sway`, `breath_wave`,
/// `scruff_swing`, `tag_swing_angle`), writing opaque draws before translucent draws into `out`.
pub fn evaluate_wardrobe_draws_3d(
    mesh: &StaticWardrobeMesh3d,
    wardrobe: &WardrobeState,
    pose: &CatPose,
    anchors: &CatAnchors3d,
    out: &mut Vec<WardrobeDrawCall3d>,
) {
    out.clear();
    if !wardrobe.has_any_equipped() {
        return;
    }

    let mut translucent_draws: [Option<WardrobeDrawCall3d>; 2] = [None, None];
    let mut translucent_len = 0_usize;

    // 1. Neon Gaming Headset (`headset: true`, mounted on `anchors.head_mount`)
    if wardrobe.headset_enabled() {
        let ht = wardrobe.headset_transform();
        let hs_local = mat4_trs_yxz(
            [ht.x * 0.36, ht.y * 0.36, 0.0],
            0.0,
            0.0,
            0.0,
            [ht.scale, ht.scale, ht.scale],
        );
        let hs_model = mat4_mul(anchors.head_mount, hs_local);

        let pulse = 0.5 + 0.5 * (pose.elapsed_secs * 3.0).sin();
        let ear_led_rgb = lerp3(hex_rgb(0xB9E62E), hex_rgb(0xE8FF66), pulse);
        let mic_led_rgb = lerp3(hex_rgb(0x3CD9B8), hex_rgb(0x74FFE4), 1.0 - pulse * 0.5);

        let shell_mat = studio_mat(hex_rgb(0x2B3242), 0.34, 28.0, 0.36, hex_rgb(0xA0B8DF));
        let pad_mat = studio_mat(hex_rgb(0x414A5E), 0.14, 18.0, 0.22, hex_rgb(0x8DA0BF));
        let metal_mat = studio_mat(hex_rgb(0xADB9CE), 0.62, 38.0, 0.38, hex_rgb(0xEDF4FF));
        let boom_mat = studio_mat(hex_rgb(0x242A38), 0.24, 24.0, 0.26, hex_rgb(0x879AB8));
        let ear_led_mat = studio_mat(ear_led_rgb, 0.45, 20.0, 0.55, hex_rgb(0xF6FFB8));
        let mic_led_mat = studio_mat(mic_led_rgb, 0.45, 20.0, 0.55, hex_rgb(0xC8FFF2));

        for (range, material) in [
            (mesh.headset.shell, shell_mat),
            (mesh.headset.pad, pad_mat),
            (mesh.headset.metal, metal_mat),
            (mesh.headset.boom, boom_mat),
            (mesh.headset.ear_led, ear_led_mat),
            (mesh.headset.mic_led, mic_led_mat),
        ] {
            if range.index_count > 0 {
                out.push(WardrobeDrawCall3d {
                    range,
                    model: hs_model,
                    material,
                    alpha: 1.0,
                });
            }
        }
    }

    // 2. `headTop` slot (`witch-hat`, `beret`, `sprout`, `halo`, `straw-hat`, `chef-hat`, `bucket-hat`)
    //    Mounted directly on `anchors.head_top` (crown pivot `y = BODY_H = 1.98`).
    if let Some(head_id) = wardrobe.equipped_slot(WardrobeSlot::HeadTop) {
        if let Some(parts) = mesh.parts_for_builtin(head_id) {
            let (col_hex, acc_hex) = wardrobe.effective_slot_colors(WardrobeSlot::HeadTop);
            let col_rgb = hex_str_to_rgb(&col_hex, 0x2D214A);
            let acc_rgb = hex_str_to_rgb(&acc_hex, 0xF5C842);
            let ht = wardrobe.slot_transform(WardrobeSlot::HeadTop);

            let user_tf = mat4_trs_yxz(
                [ht.x * 0.42, ht.y * 0.42, 0.0],
                0.0,
                0.0,
                0.0,
                [ht.scale, ht.scale, ht.scale],
            );
            let slot_anchor = mat4_mul(anchors.head_top, user_tf);

            let subtle_sway =
                -pose.typing_sway * 0.032 - pose.scruff_swing.clamp(-1.5, 1.5) * 0.025;
            let breath_bob = pose.breath_wave * 0.002;

            let (item_local, primary_mat, accent_mat, detail_mat) = match head_id {
                "witch-hat" => (
                    mat4_trs_yxz(
                        [0.0, -0.010 + breath_bob, -0.010],
                        -0.08,
                        0.0,
                        -0.09 + subtle_sway,
                        [1.0; 3],
                    ),
                    studio_mat(col_rgb, 0.18, 24.0, 0.24, lerp3(col_rgb, [1.0; 3], 0.45)),
                    studio_mat(acc_rgb, 0.44, 30.0, 0.28, hex_rgb(0xFFF4CC)),
                    studio_mat(hex_rgb(0xFFE066), 0.62, 36.0, 0.32, hex_rgb(0xFFF8D8)),
                ),
                "beret" => (
                    mat4_trs_yxz(
                        [0.05, 0.010 + breath_bob, -0.010],
                        -0.05,
                        0.0,
                        -0.22 + subtle_sway,
                        [1.0; 3],
                    ),
                    studio_mat(col_rgb, 0.16, 22.0, 0.24, lerp3(col_rgb, [1.0; 3], 0.40)),
                    studio_mat(acc_rgb, 0.48, 32.0, 0.30, hex_rgb(0xFFF4CC)),
                    studio_mat(acc_rgb, 0.48, 32.0, 0.30, hex_rgb(0xFFF4CC)),
                ),
                "sprout" => {
                    // Elastic leaf sway combining deterministic elapsed_secs + head_tilt + typing_sway
                    let sway_roll = (pose.elapsed_secs * 3.12).sin() * 0.095
                        - pose.head_tilt * 0.32
                        - pose.typing_sway * 0.22
                        - pose.scruff_swing.clamp(-1.8, 1.8) * 0.12;
                    let sway_pitch =
                        (pose.elapsed_secs * 2.2).cos() * 0.035 + pose.breath_wave * 0.025;
                    (
                        mat4_trs_yxz(
                            [0.0, -0.015 + breath_bob, 0.020],
                            sway_pitch,
                            0.0,
                            sway_roll,
                            [1.0; 3],
                        ),
                        studio_mat(col_rgb, 0.24, 24.0, 0.26, lerp3(col_rgb, [1.0; 3], 0.45)),
                        studio_mat(acc_rgb, 0.28, 26.0, 0.30, lerp3(acc_rgb, [1.0; 3], 0.50)),
                        studio_mat(col_rgb, 0.24, 24.0, 0.26, [1.0; 3]),
                    )
                }
                "halo" => {
                    // Gentle angel-halo hover bob + soft counter-tilt
                    let hover_y =
                        0.160 + (pose.elapsed_secs * 2.6).sin() * 0.028 + pose.breath_wave * 0.008;
                    let hover_pitch = -0.12 + (pose.elapsed_secs * 1.9).cos() * 0.03;
                    let hover_roll = -pose.head_tilt * 0.15 + pose.typing_sway * 0.05;
                    let glow_base = lerp3(col_rgb, [1.0, 0.98, 0.86], 0.22);
                    (
                        mat4_trs_yxz(
                            [0.0, hover_y, -0.010],
                            hover_pitch,
                            0.0,
                            hover_roll,
                            [1.0; 3],
                        ),
                        studio_mat(glow_base, 0.58, 32.0, 0.56, acc_rgb),
                        studio_mat(acc_rgb, 0.55, 30.0, 0.50, [1.0; 3]),
                        studio_mat(glow_base, 0.58, 32.0, 0.56, acc_rgb),
                    )
                }
                "straw-hat" => (
                    mat4_trs_yxz(
                        [0.0, -0.010 + breath_bob, 0.0],
                        -0.06,
                        0.0,
                        -0.05 + subtle_sway,
                        [1.0; 3],
                    ),
                    studio_mat(col_rgb, 0.16, 20.0, 0.22, lerp3(col_rgb, [1.0; 3], 0.38)),
                    studio_mat(acc_rgb, 0.32, 26.0, 0.26, lerp3(acc_rgb, [1.0; 3], 0.42)),
                    studio_mat(acc_rgb, 0.32, 26.0, 0.26, [1.0; 3]),
                ),
                "fish-clip" => (
                    mat4_trs_yxz(
                        [0.24, -0.050 + breath_bob, 0.25],
                        0.18,
                        0.38,
                        -0.35 + subtle_sway,
                        [1.0; 3],
                    ),
                    studio_mat(col_rgb, 0.32, 26.0, 0.28, lerp3(col_rgb, [1.0; 3], 0.42)),
                    studio_mat(acc_rgb, 0.46, 30.0, 0.30, hex_rgb(0xFFF4CC)),
                    studio_mat(hex_rgb(0x151720), 0.42, 28.0, 0.20, hex_rgb(0x8A9BB8)),
                ),
                "chef-hat" => (
                    mat4_trs_yxz(
                        [0.0, -0.005 + breath_bob, 0.0],
                        -0.05,
                        0.0,
                        0.04 + subtle_sway,
                        [1.0; 3],
                    ),
                    studio_mat(col_rgb, 0.15, 20.0, 0.22, [1.0, 1.0, 1.0]),
                    studio_mat(acc_rgb, 0.24, 24.0, 0.24, [1.0, 1.0, 1.0]),
                    studio_mat(col_rgb, 0.15, 20.0, 0.22, [1.0, 1.0, 1.0]),
                ),
                // "bucket-hat"
                _ => (
                    mat4_trs_yxz(
                        [0.0, -0.030 + breath_bob, 0.010],
                        -0.04,
                        0.0,
                        -0.06 + subtle_sway,
                        [1.0; 3],
                    ),
                    studio_mat(col_rgb, 0.15, 20.0, 0.22, lerp3(col_rgb, [1.0; 3], 0.38)),
                    studio_mat(acc_rgb, 0.28, 24.0, 0.26, lerp3(acc_rgb, [1.0; 3], 0.42)),
                    studio_mat(col_rgb, 0.15, 20.0, 0.22, [1.0; 3]),
                ),
            };

            let model = mat4_mul(slot_anchor, item_local);
            for (range, material) in [
                (parts.primary, primary_mat),
                (parts.accent, accent_mat),
                (parts.detail, detail_mat),
            ] {
                if range.index_count > 0 {
                    out.push(WardrobeDrawCall3d {
                        range,
                        model,
                        material,
                        alpha: 1.0,
                    });
                }
            }
        }
    }

    // 3. `face` slot (`pixel-shades`, `round-glasses`), mounted on `anchors.face`
    if let Some(face_id) = wardrobe.equipped_slot(WardrobeSlot::Face) {
        if let Some(parts) = mesh.parts_for_builtin(face_id) {
            let ft = wardrobe.slot_transform(WardrobeSlot::Face);
            let face_model = mat4_mul(
                anchors.face,
                mat4_trs_yxz(
                    [ft.x * 0.36, ft.y * 0.34, 0.0],
                    0.0,
                    0.0,
                    0.0,
                    [ft.scale, ft.scale, ft.scale],
                ),
            );

            let (col_hex, acc_hex) = wardrobe.effective_slot_colors(WardrobeSlot::Face);
            match face_id {
                "pixel-shades" => {
                    let has_override = wardrobe.slot_color(WardrobeSlot::Face).is_some();
                    let frame_rgb = if has_override {
                        hex_str_to_rgb(&col_hex, 0x141824)
                    } else {
                        hex_rgb(0x141824)
                    };
                    let glint_rgb = hex_str_to_rgb(&acc_hex, 0xFFFFFF);
                    let dark_mat = studio_mat(frame_rgb, 0.48, 32.0, 0.36, hex_rgb(0x9EB5DB));
                    let glint_mat = studio_mat(glint_rgb, 0.55, 28.0, 0.30, [1.0, 1.0, 1.0]);
                    if parts.primary.index_count > 0 {
                        out.push(WardrobeDrawCall3d {
                            range: parts.primary,
                            model: face_model,
                            material: dark_mat,
                            alpha: 1.0,
                        });
                    }
                    if parts.accent.index_count > 0 {
                        out.push(WardrobeDrawCall3d {
                            range: parts.accent,
                            model: face_model,
                            material: glint_mat,
                            alpha: 1.0,
                        });
                    }
                }
                "round-glasses" => {
                    let frame_rgb = hex_str_to_rgb(&col_hex, 0xE8C15D);
                    let lens_rgb = hex_str_to_rgb(&acc_hex, 0xA8E4FF);
                    let gold_mat = studio_mat(frame_rgb, 0.72, 40.0, 0.36, hex_rgb(0xFFF6CC));
                    let lens_mat = studio_mat(lens_rgb, 0.45, 32.0, 0.25, [1.0, 1.0, 1.0]);
                    if parts.primary.index_count > 0 {
                        out.push(WardrobeDrawCall3d {
                            range: parts.primary,
                            model: face_model,
                            material: gold_mat,
                            alpha: 1.0,
                        });
                    }
                    if parts.accent.index_count > 0 && translucent_len < translucent_draws.len() {
                        translucent_draws[translucent_len] = Some(WardrobeDrawCall3d {
                            range: parts.accent,
                            model: face_model,
                            material: lens_mat,
                            alpha: 0.24,
                        });
                        translucent_len += 1;
                    }
                }
                "heart-blush" => {
                    let heart_rgb = hex_str_to_rgb(&col_hex, 0xFF7FA8);
                    let star_rgb = hex_str_to_rgb(&acc_hex, 0xFFE27A);
                    let heart_mat = studio_mat(
                        heart_rgb,
                        0.36,
                        26.0,
                        0.32,
                        lerp3(heart_rgb, [1.0; 3], 0.46),
                    );
                    let star_mat = studio_mat(star_rgb, 0.56, 32.0, 0.34, hex_rgb(0xFFF8D8));
                    if parts.primary.index_count > 0 {
                        out.push(WardrobeDrawCall3d {
                            range: parts.primary,
                            model: face_model,
                            material: heart_mat,
                            alpha: 1.0,
                        });
                    }
                    if parts.accent.index_count > 0 {
                        out.push(WardrobeDrawCall3d {
                            range: parts.accent,
                            model: face_model,
                            material: star_mat,
                            alpha: 1.0,
                        });
                    }
                }
                _ => {}
            }
        }
    }

    // 4. `neck` slot (`red-bowtie`), synced directly with `anchors.neck`!
    if let Some("red-bowtie") = wardrobe.equipped_slot(WardrobeSlot::Neck) {
        let (col_hex, acc_hex) = wardrobe.effective_slot_colors(WardrobeSlot::Neck);
        let col_rgb = hex_str_to_rgb(&col_hex, 0xD93B48);
        let acc_rgb = hex_str_to_rgb(&acc_hex, 0xF5C842);
        let nt = wardrobe.slot_transform(WardrobeSlot::Neck);

        let velvet_mat = studio_mat(col_rgb, 0.24, 24.0, 0.22, lerp3(col_rgb, [1.0; 3], 0.38));
        let knot_mat = studio_mat(acc_rgb, 0.56, 34.0, 0.32, hex_rgb(0xFFF4CC));

        // Neck strap hugs the collar center behind `anchors.neck`
        let neck_front_z = pear_radius_at_y(COLLAR_Y) * Z_SCALE + 0.036;
        let strap_model = mat4_mul(
            anchors.neck,
            mat4_translation([0.0, nt.y * 0.28, -neck_front_z]),
        );
        if mesh.red_bowtie_strap.index_count > 0 {
            out.push(WardrobeDrawCall3d {
                range: mesh.red_bowtie_strap,
                model: strap_model,
                material: velvet_mat,
                alpha: 1.0,
            });
        }

        // Sculpted twin bow wings + center knot on front of `anchors.neck`
        let bow_roll = pose.tag_swing_angle * 0.16 + pose.typing_sway * 0.035;
        let bow_model = mat4_mul(
            anchors.neck,
            mat4_trs_yxz(
                [nt.x * 0.30, -0.010 + nt.y * 0.28, 0.006],
                0.0,
                0.0,
                bow_roll,
                [nt.scale, nt.scale, nt.scale],
            ),
        );
        if mesh.red_bowtie_bow.primary.index_count > 0 {
            out.push(WardrobeDrawCall3d {
                range: mesh.red_bowtie_bow.primary,
                model: bow_model,
                material: velvet_mat,
                alpha: 1.0,
            });
        }
        if mesh.red_bowtie_bow.accent.index_count > 0 {
            out.push(WardrobeDrawCall3d {
                range: mesh.red_bowtie_bow.accent,
                model: bow_model,
                material: knot_mat,
                alpha: 1.0,
            });
        }
    }

    for call in translucent_draws
        .into_iter()
        .take(translucent_len)
        .flatten()
    {
        out.push(call);
    }
}

#[inline]
fn begin_range(vertices: &[f32], indices: &[u16]) -> (usize, i32) {
    (vertices.len() / CAT_VERTEX_FLOATS, indices.len() as i32)
}

#[inline]
fn end_range(start: (usize, i32), vertices: &[f32], indices: &[u16]) -> MeshRange {
    let v_now = vertices.len() / CAT_VERTEX_FLOATS;
    let i_now = indices.len() as i32;
    MeshRange {
        first_index: start.1,
        index_count: i_now - start.1,
        first_vertex: start.0,
        vertex_count: v_now - start.0,
    }
}

#[inline]
fn push_xform_vertex(
    vertices: &mut Vec<f32>,
    xform: [f32; 16],
    nrm_mat: [f32; 9],
    pos: [f32; 3],
    normal: [f32; 3],
) -> u16 {
    let idx = (vertices.len() / CAT_VERTEX_FLOATS) as u16;
    let p = mat4_transform_point3(xform, pos);
    let n = normalize3(mat3_mul_vec3(nrm_mat, normal));
    vertices.extend_from_slice(&[
        p[0],
        p[1],
        p[2],
        n[0],
        n[1],
        n[2],
        p[0],
        p[1],
        p[2],
        0.0,
        PART_SOLID_OR_DECAL,
    ]);
    idx
}

/// Build the complete static GPU-resident mesh atlas for all 12 official built-in 2D/3D accessories
/// plus the sculpted neon gaming `headset`.
pub fn build_static_wardrobe_mesh_3d() -> StaticWardrobeMesh3d {
    let mut v = Vec::with_capacity(7_600 * CAT_VERTEX_FLOATS);
    let mut idx = Vec::with_capacity(38_000);

    let witch_hat = build_witch_hat(&mut v, &mut idx);
    let beret = build_beret(&mut v, &mut idx);
    let sprout = build_sprout(&mut v, &mut idx);
    let halo = build_halo(&mut v, &mut idx);
    let straw_hat = build_straw_hat(&mut v, &mut idx);
    let fish_clip = build_fish_clip(&mut v, &mut idx);
    let chef_hat = build_chef_hat(&mut v, &mut idx);
    let bucket_hat = build_bucket_hat(&mut v, &mut idx);
    let pixel_shades = build_pixel_shades(&mut v, &mut idx);
    let round_glasses = build_round_glasses(&mut v, &mut idx);
    let heart_blush = build_heart_blush(&mut v, &mut idx);
    let (red_bowtie_bow, red_bowtie_strap) = build_red_bowtie(&mut v, &mut idx);
    let headset = build_headset(&mut v, &mut idx);

    debug_assert!(
        v.len() / CAT_VERTEX_FLOATS < usize::from(u16::MAX),
        "static wardrobe mesh exceeded u16 index limit"
    );

    StaticWardrobeMesh3d {
        vertices: v,
        indices: idx,
        witch_hat,
        beret,
        sprout,
        halo,
        straw_hat,
        fish_clip,
        chef_hat,
        bucket_hat,
        pixel_shades,
        round_glasses,
        heart_blush,
        red_bowtie_bow,
        red_bowtie_strap,
        headset,
    }
}

fn build_witch_hat(v: &mut Vec<f32>, idx: &mut Vec<u16>) -> AccessoryMeshParts3d {
    // Primary: wide brim + lower tapered cone + whimsical bent tip cone
    let s = begin_range(v, idx);
    append_frustum(
        v,
        idx,
        mat4_trs_yxz([0.0, 0.0, 0.0], 0.0, 0.0, 0.0, [1.0, 1.0, 0.88]),
        0.49,
        0.54,
        0.036,
        30,
        true,
        true,
    );
    append_frustum(
        v,
        idx,
        mat4_translation([0.0, 0.23, 0.0]),
        0.11,
        0.26,
        0.34,
        24,
        true,
        false,
    );
    append_frustum(
        v,
        idx,
        mat4_trs_yxz([0.08, 0.48, -0.03], -0.14, 0.0, -0.52, [1.0; 3]),
        0.0,
        0.115,
        0.28,
        20,
        false,
        true,
    );
    let primary = end_range(s, v, idx);

    // Accent: ribbon band + floating star charm at bent tip
    let s = begin_range(v, idx);
    append_frustum(
        v,
        idx,
        mat4_translation([0.0, 0.05, 0.0]),
        0.245,
        0.275,
        0.075,
        24,
        true,
        true,
    );
    append_octahedron(v, idx, mat4_translation([0.16, 0.58, -0.05]), 0.044);
    let accent = end_range(s, v, idx);

    // Detail: metallic gold front buckle
    let s = begin_range(v, idx);
    append_box(
        v,
        idx,
        mat4_translation([0.0, 0.055, 0.255]),
        [0.11, 0.09, 0.035],
    );
    let detail = end_range(s, v, idx);

    AccessoryMeshParts3d {
        primary,
        accent,
        detail,
    }
}

fn build_beret(v: &mut Vec<f32>, idx: &mut Vec<u16>) -> AccessoryMeshParts3d {
    // Primary: soft flattened beret dome + snug headband torus + cute top stem ("小啾啾")
    let s = begin_range(v, idx);
    append_sphere(
        v,
        idx,
        mat4_trs_yxz([0.0, 0.06, 0.0], 0.0, 0.0, 0.0, [1.12, 0.46, 0.96]),
        0.37,
        18,
        26,
        PI,
    );
    append_torus_arc(
        v,
        idx,
        mat4_trs_yxz([0.0, -0.02, 0.0], FRAC_PI_2, 0.0, 0.0, [1.0; 3]),
        0.27,
        0.036,
        TAU,
        24,
        10,
        false,
    );
    append_frustum(
        v,
        idx,
        mat4_trs_yxz([0.02, 0.24, 0.0], 0.0, 0.0, -0.25, [1.0; 3]),
        0.018,
        0.026,
        0.09,
        10,
        true,
        true,
    );
    let primary = end_range(s, v, idx);

    // Accent: golden emblem pin on front-left rim
    let s = begin_range(v, idx);
    append_sphere(
        v,
        idx,
        mat4_translation([-0.22, 0.06, 0.27]),
        0.038,
        10,
        12,
        PI,
    );
    let accent = end_range(s, v, idx);

    AccessoryMeshParts3d {
        primary,
        accent,
        detail: MeshRange::default(),
    }
}

fn build_sprout(v: &mut Vec<f32>, idx: &mut Vec<u16>) -> AccessoryMeshParts3d {
    // Primary: curved organic stem + left leaf
    let s = begin_range(v, idx);
    let stem_ctrl = [[0.0, 0.0, 0.0], [0.015, 0.11, 0.01], [0.0, 0.21, 0.0]];
    append_curve_tube(
        v,
        idx,
        mat4_identity(),
        &stem_ctrl,
        12,
        8,
        |t| 0.023 * (1.0 - 0.15 * t),
        false,
        true,
    );
    append_sphere(
        v,
        idx,
        mat4_trs_yxz([-0.115, 0.235, 0.01], 0.0, 0.20, -0.42, [1.25, 0.42, 0.72]),
        0.11,
        10,
        14,
        PI,
    );
    let primary = end_range(s, v, idx);

    // Accent: bright sprout right leaf
    let s = begin_range(v, idx);
    append_sphere(
        v,
        idx,
        mat4_trs_yxz([0.115, 0.235, 0.01], 0.0, -0.20, 0.42, [1.25, 0.42, 0.72]),
        0.11,
        10,
        14,
        PI,
    );
    let accent = end_range(s, v, idx);

    AccessoryMeshParts3d {
        primary,
        accent,
        detail: MeshRange::default(),
    }
}

fn build_halo(v: &mut Vec<f32>, idx: &mut Vec<u16>) -> AccessoryMeshParts3d {
    let s = begin_range(v, idx);
    append_torus_arc(
        v,
        idx,
        mat4_trs_yxz([0.0, 0.0, 0.0], FRAC_PI_2, 0.0, 0.0, [1.0; 3]),
        0.28,
        0.034,
        TAU,
        36,
        14,
        false,
    );
    let primary = end_range(s, v, idx);

    AccessoryMeshParts3d {
        primary,
        accent: MeshRange::default(),
        detail: MeshRange::default(),
    }
}

fn build_straw_hat(v: &mut Vec<f32>, idx: &mut Vec<u16>) -> AccessoryMeshParts3d {
    // Primary: wide sun brim + woven cylindrical crown + gently rounded dome top
    let s = begin_range(v, idx);
    append_frustum(
        v,
        idx,
        mat4_trs_yxz([0.0, 0.0, 0.0], 0.0, 0.0, 0.0, [1.02, 1.0, 0.90]),
        0.54,
        0.58,
        0.032,
        32,
        true,
        true,
    );
    append_frustum(
        v,
        idx,
        mat4_translation([0.0, 0.105, 0.0]),
        0.25,
        0.30,
        0.19,
        26,
        false,
        false,
    );
    append_sphere(
        v,
        idx,
        mat4_trs_yxz([0.0, 0.195, 0.0], 0.0, 0.0, 0.0, [1.0, 0.35, 1.0]),
        0.25,
        10,
        24,
        FRAC_PI_2,
    );
    let primary = end_range(s, v, idx);

    // Accent: ribbon band + twin side ribbon bow wings
    let s = begin_range(v, idx);
    append_frustum(
        v,
        idx,
        mat4_translation([0.0, 0.048, 0.0]),
        0.295,
        0.308,
        0.06,
        26,
        true,
        true,
    );
    for side in [-1.0_f32, 1.0] {
        append_sphere(
            v,
            idx,
            mat4_trs_yxz(
                [0.27 + side * 0.05, 0.05, 0.18 - side * 0.03],
                0.0,
                0.9,
                0.0,
                [1.2, 0.65, 0.5],
            ),
            0.055,
            8,
            10,
            PI,
        );
    }
    let accent = end_range(s, v, idx);

    AccessoryMeshParts3d {
        primary,
        accent,
        detail: MeshRange::default(),
    }
}

fn build_fish_clip(v: &mut Vec<f32>, idx: &mut Vec<u16>) -> AccessoryMeshParts3d {
    // Primary: plump sculpted fish hair-clip body (mounted beside right ear via `evaluate_wardrobe_draws_3d`)
    let s = begin_range(v, idx);
    append_sphere(
        v,
        idx,
        mat4_trs_yxz([0.0, 0.0, 0.0], 0.0, 0.0, 0.0, [1.45, 0.82, 0.42]),
        0.105,
        12,
        16,
        PI,
    );
    let primary = end_range(s, v, idx);

    // Accent: flared 4-sided tail fin + dorsal fin + hairclip pin bar
    let s = begin_range(v, idx);
    append_frustum(
        v,
        idx,
        mat4_trs_yxz([0.16, 0.0, 0.0], 0.0, 0.0, -FRAC_PI_2, [1.0, 1.0, 0.45]),
        0.0,
        0.078,
        0.11,
        4,
        false,
        true,
    );
    append_sphere(
        v,
        idx,
        mat4_trs_yxz([0.01, 0.08, 0.0], 0.0, 0.0, 0.0, [1.10, 0.55, 0.35]),
        0.048,
        8,
        10,
        PI,
    );
    let accent = end_range(s, v, idx);

    // Detail: glossy dark fish eye bead
    let s = begin_range(v, idx);
    append_sphere(
        v,
        idx,
        mat4_translation([-0.075, 0.015, 0.042]),
        0.022,
        8,
        10,
        PI,
    );
    let detail = end_range(s, v, idx);

    AccessoryMeshParts3d {
        primary,
        accent,
        detail,
    }
}

fn build_chef_hat(v: &mut Vec<f32>, idx: &mut Vec<u16>) -> AccessoryMeshParts3d {
    // Primary: crisp chef headband + 5 puffy cloud pleats
    let s = begin_range(v, idx);
    append_frustum(
        v,
        idx,
        mat4_translation([0.0, 0.07, 0.0]),
        0.24,
        0.23,
        0.15,
        24,
        true,
        true,
    );
    for (px, py, pz, pr) in [
        (0.0, 0.26, 0.0, 0.21),
        (-0.14, 0.22, 0.06, 0.15),
        (0.14, 0.22, 0.06, 0.15),
        (-0.11, 0.23, -0.10, 0.14),
        (0.11, 0.23, -0.10, 0.14),
    ] {
        append_sphere(v, idx, mat4_translation([px, py, pz]), pr, 12, 16, PI);
    }
    let primary = end_range(s, v, idx);

    // Accent: subtle lower trim ring
    let s = begin_range(v, idx);
    append_torus_arc(
        v,
        idx,
        mat4_trs_yxz([0.0, 0.015, 0.0], FRAC_PI_2, 0.0, 0.0, [1.0; 3]),
        0.236,
        0.018,
        TAU,
        24,
        8,
        false,
    );
    let accent = end_range(s, v, idx);

    AccessoryMeshParts3d {
        primary,
        accent,
        detail: MeshRange::default(),
    }
}

fn build_bucket_hat(v: &mut Vec<f32>, idx: &mut Vec<u16>) -> AccessoryMeshParts3d {
    // Primary: tapered knit crown + thick double-sided downward-sloped brim
    let s = begin_range(v, idx);
    append_frustum(
        v,
        idx,
        mat4_translation([0.0, 0.11, 0.0]),
        0.29,
        0.34,
        0.20,
        26,
        true,
        true,
    );
    append_thick_frustum_brim(
        v,
        idx,
        mat4_translation([0.0, -0.02, 0.0]),
        0.34,
        0.49,
        0.12,
        0.018,
        28,
    );
    let primary = end_range(s, v, idx);

    // Accent: contrasting woven band
    let s = begin_range(v, idx);
    append_frustum(
        v,
        idx,
        mat4_translation([0.0, 0.03, 0.0]),
        0.336,
        0.348,
        0.045,
        26,
        true,
        true,
    );
    let accent = end_range(s, v, idx);

    AccessoryMeshParts3d {
        primary,
        accent,
        detail: MeshRange::default(),
    }
}

fn build_pixel_shades(v: &mut Vec<f32>, idx: &mut Vec<u16>) -> AccessoryMeshParts3d {
    // Relative to `anchors.face` (at `y = 0.095, z = pear_surface_z(0, 0.095) + 0.026`):
    let dy_eye = 0.010_f32;
    let dz_front = 0.030_f32;

    // Primary: bold pixel brow bar + left/right 3-tier stepped pixel lenses + temple arms
    let s = begin_range(v, idx);
    append_box(
        v,
        idx,
        mat4_translation([0.0, dy_eye + 0.148, dz_front + 0.012]),
        [0.84, 0.056, 0.040],
    );
    for side in [-1.0_f32, 1.0] {
        let cx = side * 0.228;
        for (w, h, dy) in [
            (0.36, 0.072, 0.092),
            (0.34, 0.072, 0.022),
            (0.29, 0.068, -0.044),
        ] {
            append_box(
                v,
                idx,
                mat4_translation([cx, dy_eye + dy, dz_front + 0.012]),
                [w, h, 0.040],
            );
        }
        append_box(
            v,
            idx,
            mat4_translation([side * 0.415, dy_eye + 0.144, dz_front - 0.21]),
            [0.034, 0.046, 0.46],
        );
    }
    let primary = end_range(s, v, idx);

    // Accent: diagonal twin white pixel glints on each lens
    let s = begin_range(v, idx);
    for side in [-1.0_f32, 1.0] {
        let cx = side * 0.228;
        append_box(
            v,
            idx,
            mat4_translation([cx - 0.065, dy_eye + 0.092, dz_front + 0.017]),
            [0.052, 0.042, 0.044],
        );
        append_box(
            v,
            idx,
            mat4_translation([cx - 0.015, dy_eye + 0.038, dz_front + 0.017]),
            [0.052, 0.042, 0.044],
        );
    }
    let accent = end_range(s, v, idx);

    AccessoryMeshParts3d {
        primary,
        accent,
        detail: MeshRange::default(),
    }
}

fn build_round_glasses(v: &mut Vec<f32>, idx: &mut Vec<u16>) -> AccessoryMeshParts3d {
    let dy_eye = 0.010_f32;
    let dz_front = 0.028_f32;

    // Primary: left & right slim wire-frame circular rims + arched nose bridge + temple stems
    let s = begin_range(v, idx);
    for side in [-1.0_f32, 1.0] {
        let cx = side * 0.228;
        append_torus_arc(
            v,
            idx,
            mat4_translation([cx, dy_eye, dz_front]),
            0.155,
            0.014,
            TAU,
            28,
            10,
            false,
        );
        append_frustum(
            v,
            idx,
            mat4_trs_yxz(
                [side * 0.388, dy_eye + 0.01, dz_front - 0.21],
                FRAC_PI_2,
                0.0,
                0.0,
                [1.0; 3],
            ),
            0.009,
            0.009,
            0.42,
            8,
            true,
            true,
        );
    }
    append_torus_arc(
        v,
        idx,
        mat4_translation([0.0, dy_eye + 0.005, dz_front]),
        0.075,
        0.011,
        PI,
        14,
        8,
        true,
    );
    let primary = end_range(s, v, idx);

    // Accent: semi-transparent circular glass lenses (`alpha = 0.24`)
    let s = begin_range(v, idx);
    for side in [-1.0_f32, 1.0] {
        let cx = side * 0.228;
        append_disc(
            v,
            idx,
            mat4_translation([cx, dy_eye, dz_front - 0.003]),
            0.148,
            24,
        );
    }
    let accent = end_range(s, v, idx);

    AccessoryMeshParts3d {
        primary,
        accent,
        detail: MeshRange::default(),
    }
}

fn build_heart_blush(v: &mut Vec<f32>, idx: &mut Vec<u16>) -> AccessoryMeshParts3d {
    // `anchors.face` sits at `head_mount` + `[0.0, 0.095, pear_surface_z(0.0, 0.095) + 0.026]`.
    let face_anchor_y = 0.095_f32;
    let face_anchor_z = pear_surface_z(0.0, face_anchor_y) + 0.026;
    let cheek_head_y = -0.055_f32;
    let dy = cheek_head_y - face_anchor_y;

    // Primary: twin sculpted 3D heart cheek blush stickers conforming flush to left & right cheeks
    let s = begin_range(v, idx);
    for side in [-1.0_f32, 1.0] {
        let cx = side * 0.310;
        let dz = (pear_surface_z(cx, cheek_head_y) + 0.036) - face_anchor_z;
        let cheek_parent = mat4_trs_yxz([cx, dy, dz], 0.05, side * 0.45, -side * 0.10, [1.0; 3]);

        // Left & right plump heart lobes + tapered lower heart tip
        for lobe_sign in [-1.0_f32, 1.0] {
            let lobe_xf = mat4_mul(
                cheek_parent,
                mat4_trs_yxz(
                    [lobe_sign * 0.024, 0.016, 0.0],
                    0.0,
                    0.0,
                    -lobe_sign * 0.28,
                    [0.86, 0.94, 0.40],
                ),
            );
            append_sphere(v, idx, lobe_xf, 0.036, 10, 12, PI);
        }
        let tip_xf = mat4_mul(
            cheek_parent,
            mat4_trs_yxz([0.0, -0.016, 0.0], 0.0, 0.0, PI, [1.10, 1.0, 0.38]),
        );
        append_frustum(v, idx, tip_xf, 0.004, 0.045, 0.056, 12, true, true);
    }
    let primary = end_range(s, v, idx);

    // Accent: sparkling golden star charm beside each heart sticker
    let s = begin_range(v, idx);
    for side in [-1.0_f32, 1.0] {
        let cx = side * 0.310;
        let dz = (pear_surface_z(cx, cheek_head_y) + 0.036) - face_anchor_z;
        append_octahedron(
            v,
            idx,
            mat4_translation([cx + side * 0.064, dy + 0.056, dz - 0.008]),
            0.028,
        );
    }
    let accent = end_range(s, v, idx);

    AccessoryMeshParts3d {
        primary,
        accent,
        detail: MeshRange::default(),
    }
}

fn build_red_bowtie(v: &mut Vec<f32>, idx: &mut Vec<u16>) -> (AccessoryMeshParts3d, MeshRange) {
    // 1. Curved velvet collar strap hugging the live neck contour
    let s = begin_range(v, idx);
    let strap_r = pear_radius_at_y(COLLAR_Y) + 0.014;
    let mut strap_ctrl = Vec::with_capacity(24);
    for i in 0..24 {
        let a = (i as f32 / 24.0) * TAU;
        strap_ctrl.push([
            a.sin() * strap_r,
            0.010 * (1.0 - a.cos()),
            a.cos() * strap_r * Z_SCALE,
        ]);
    }
    append_curve_tube(
        v,
        idx,
        mat4_identity(),
        &strap_ctrl,
        36,
        8,
        |_| 0.022,
        true,
        false,
    );
    let strap = end_range(s, v, idx);

    // 2. Sculpted twin velvet wings + dainty lower ribbon tails
    let s = begin_range(v, idx);
    for side in [-1.0_f32, 1.0] {
        append_frustum(
            v,
            idx,
            mat4_trs_yxz(
                [side * 0.092, 0.0, 0.0],
                0.0,
                0.0,
                side * FRAC_PI_2,
                [1.0, 1.0, 0.52],
            ),
            0.016,
            0.092,
            0.17,
            14,
            true,
            true,
        );
        append_frustum(
            v,
            idx,
            mat4_trs_yxz(
                [side * 0.042, -0.072, -0.008],
                -0.10,
                0.0,
                -side * 0.34,
                [1.0, 1.0, 0.42],
            ),
            0.014,
            0.042,
            0.11,
            10,
            true,
            true,
        );
    }
    let primary = end_range(s, v, idx);

    // 3. Central golden / accent knot clasp
    let s = begin_range(v, idx);
    append_sphere(
        v,
        idx,
        mat4_trs_yxz([0.0, 0.0, 0.014], 0.0, 0.0, 0.0, [0.95, 1.05, 0.82]),
        0.048,
        10,
        12,
        PI,
    );
    let accent = end_range(s, v, idx);

    (
        AccessoryMeshParts3d {
            primary,
            accent,
            detail: MeshRange::default(),
        },
        strap,
    )
}

fn build_headset(v: &mut Vec<f32>, idx: &mut Vec<u16>) -> HeadsetMeshParts3d {
    let arch_ctrl = [
        [-0.675_f32, 0.090, -0.015],
        [-0.635, 0.330, -0.068],
        [-0.360, 0.495, -0.106],
        [0.000, 0.535, -0.114],
        [0.360, 0.495, -0.106],
        [0.635, 0.330, -0.068],
        [0.675, 0.090, -0.015],
    ];
    let arch_dense = sample_catmull_rom_3d(&arch_ctrl, 37);

    let cup_parent = |side: f32| -> [f32; 16] {
        mat4_trs_yxz(
            [side * 0.652, 0.045, 0.012],
            0.0,
            side * 0.08,
            -side * 0.10,
            [1.0; 3],
        )
    };

    // 1. Matte slate headband arch + sculpted outer earcup shells
    let s = begin_range(v, idx);
    append_curve_tube(
        v,
        idx,
        mat4_identity(),
        &arch_ctrl,
        28,
        10,
        |_| 0.046,
        false,
        true,
    );
    for side in [-1.0_f32, 1.0] {
        let cp = cup_parent(side);
        let shell_xf = mat4_mul(
            cp,
            mat4_trs_yxz([side * 0.048, 0.0, 0.0], 0.0, 0.0, 0.0, [0.56, 1.12, 0.90]),
        );
        append_sphere(v, idx, shell_xf, 0.185, 12, 16, PI);
    }
    let shell = end_range(s, v, idx);

    // 2. Plush inner headband pad + earcup cushions + foam mic windscreen tip
    let s = begin_range(v, idx);
    let pad_ctrl: Vec<[f32; 3]> = (0..=10)
        .map(|i| {
            let idx_f = lerp(9.0, 27.0, i as f32 / 10.0);
            let i0 = (idx_f.floor() as usize).min(arch_dense.len() - 1);
            let i1 = (i0 + 1).min(arch_dense.len() - 1);
            let p = lerp3(arch_dense[i0], arch_dense[i1], idx_f - i0 as f32);
            [p[0] * 0.96, p[1] - 0.036, p[2] + 0.012]
        })
        .collect();
    append_curve_tube(
        v,
        idx,
        mat4_identity(),
        &pad_ctrl,
        16,
        8,
        |_| 0.032,
        false,
        true,
    );
    for side in [-1.0_f32, 1.0] {
        let cp = cup_parent(side);
        let cushion_xf = mat4_mul(
            cp,
            mat4_trs_yxz([0.0, 0.0, 0.0], 0.0, FRAC_PI_2, 0.0, [0.95, 1.18, 0.94]),
        );
        append_torus_arc(v, idx, cushion_xf, 0.145, 0.058, TAU, 20, 12, false);
    }
    append_sphere(
        v,
        idx,
        mat4_trs_yxz(
            [-0.222, -0.128, 0.568],
            0.0,
            -0.35,
            0.22,
            [1.32, 0.88, 0.88],
        ),
        0.044,
        10,
        12,
        PI,
    );
    let pad = end_range(s, v, idx);

    // 3. Brushed aluminum sliders, outer earcup rims, end caps, yokes, and mic joint
    let s = begin_range(v, idx);
    for side in [-1.0_f32, 1.0] {
        let slider_ctrl = if side < 0.0 {
            [arch_dense[1], arch_dense[3], arch_dense[6]]
        } else {
            [arch_dense[35], arch_dense[33], arch_dense[30]]
        };
        append_curve_tube(
            v,
            idx,
            mat4_identity(),
            &slider_ctrl,
            8,
            8,
            |_| 0.052,
            false,
            true,
        );

        let cp = cup_parent(side);
        let rim_xf = mat4_mul(
            cp,
            mat4_trs_yxz(
                [side * 0.068, 0.0, 0.0],
                0.0,
                FRAC_PI_2,
                0.0,
                [0.85, 1.12, 0.91],
            ),
        );
        append_torus_arc(v, idx, rim_xf, 0.155, 0.022, TAU, 20, 10, false);

        let cap_xf = mat4_mul(
            cp,
            mat4_trs_yxz(
                [side * 0.132, 0.0, 0.0],
                0.0,
                0.0,
                FRAC_PI_2,
                [1.0, 1.08, 0.92],
            ),
        );
        append_frustum(v, idx, cap_xf, 0.068, 0.078, 0.032, 14, true, true);

        let yoke_xf = mat4_mul(
            cp,
            mat4_trs_yxz(
                [side * 0.032, 0.195, -0.025],
                0.0,
                0.0,
                side * 0.16,
                [1.0; 3],
            ),
        );
        append_frustum(v, idx, yoke_xf, 0.036, 0.042, 0.09, 10, true, true);
    }
    append_sphere(
        v,
        idx,
        mat4_translation([-0.645, -0.062, 0.072]),
        0.032,
        8,
        10,
        PI,
    );
    let metal = end_range(s, v, idx);

    // 4. Curved flexible microphone boom on left earcup
    let s = begin_range(v, idx);
    let mic_ctrl = [
        [-0.640_f32, -0.065, 0.075],
        [-0.585, -0.148, 0.310],
        [-0.415, -0.168, 0.495],
        [-0.235, -0.132, 0.562],
    ];
    append_curve_tube(
        v,
        idx,
        mat4_identity(),
        &mic_ctrl,
        16,
        8,
        |_| 0.017,
        false,
        true,
    );
    let boom = end_range(s, v, idx);

    // 5. Neon chartreuse earcup LED rings + center LED dots
    let s = begin_range(v, idx);
    for side in [-1.0_f32, 1.0] {
        let cp = cup_parent(side);
        let ring_xf = mat4_mul(
            cp,
            mat4_trs_yxz(
                [side * 0.138, 0.0, 0.0],
                0.0,
                FRAC_PI_2,
                0.0,
                [1.0, 1.10, 0.92],
            ),
        );
        append_torus_arc(v, idx, ring_xf, 0.112, 0.016, TAU, 22, 8, false);

        let dot_xf = mat4_mul(
            cp,
            mat4_trs_yxz([side * 0.150, 0.0, 0.0], 0.0, 0.0, 0.0, [0.45, 1.0, 1.0]),
        );
        append_sphere(v, idx, dot_xf, 0.024, 8, 10, PI);
    }
    let ear_led = end_range(s, v, idx);

    // 6. Cyan microphone status LED bead
    let s = begin_range(v, idx);
    append_sphere(
        v,
        idx,
        mat4_translation([-0.172, -0.118, 0.588]),
        0.016,
        6,
        8,
        PI,
    );
    let mic_led = end_range(s, v, idx);

    HeadsetMeshParts3d {
        shell,
        pad,
        metal,
        boom,
        ear_led,
        mic_led,
    }
}

fn append_sphere(
    v: &mut Vec<f32>,
    idx: &mut Vec<u16>,
    xform: [f32; 16],
    radius: f32,
    rings: u16,
    sectors: u16,
    phi_max: f32,
) {
    let rings = rings.max(3);
    let sectors = sectors.max(4);
    let nrm_mat = normal_mat3_from_mat4(xform);
    let base = (v.len() / CAT_VERTEX_FLOATS) as u16;
    let stride = sectors + 1;
    let closed_south = (phi_max - PI).abs() < 1e-4;

    for r in 0..=rings {
        let phi = (f32::from(r) / f32::from(rings)) * phi_max;
        let (sin_p, cos_p) = phi.sin_cos();
        for s in 0..=sectors {
            let theta = (f32::from(s) / f32::from(sectors)) * TAU;
            let (sin_t, cos_t) = theta.sin_cos();
            let dir = if r == 0 {
                [0.0, 1.0, 0.0]
            } else if closed_south && r == rings {
                [0.0, -1.0, 0.0]
            } else {
                [sin_p * sin_t, cos_p, sin_p * cos_t]
            };
            push_xform_vertex(v, xform, nrm_mat, scale3(dir, radius), dir);
        }
    }

    for r in 0..rings {
        for s in 0..sectors {
            let i00 = base + r * stride + s;
            let i01 = i00 + 1;
            let i10 = i00 + stride;
            let i11 = i10 + 1;
            if r == 0 {
                idx.extend_from_slice(&[i00, i11, i10]);
            } else if closed_south && r + 1 == rings {
                idx.extend_from_slice(&[i00, i01, i10]);
            } else {
                idx.extend_from_slice(&[i00, i01, i11, i00, i11, i10]);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn append_frustum(
    v: &mut Vec<f32>,
    idx: &mut Vec<u16>,
    xform: [f32; 16],
    r_top: f32,
    r_bottom: f32,
    height: f32,
    sectors: u16,
    cap_top: bool,
    cap_bottom: bool,
) {
    let sectors = sectors.max(4);
    let nrm_mat = normal_mat3_from_mat4(xform);
    let half_h = height * 0.5;
    let slope_y = r_bottom - r_top;
    let is_cone_top = r_top <= 1e-5;
    let is_cone_bot = r_bottom <= 1e-5;

    let wall_base = (v.len() / CAT_VERTEX_FLOATS) as u16;
    let stride = sectors + 1;

    for &(y, rad) in &[(-half_h, r_bottom.max(0.0)), (half_h, r_top.max(0.0))] {
        for s in 0..=sectors {
            let theta = (f32::from(s) / f32::from(sectors)) * TAU;
            let (sin_t, cos_t) = theta.sin_cos();
            let pos = [rad * sin_t, y, rad * cos_t];
            let nrm = normalize3([height * sin_t, slope_y, height * cos_t]);
            push_xform_vertex(v, xform, nrm_mat, pos, nrm);
        }
    }

    for s in 0..sectors {
        let b0 = wall_base + s;
        let b1 = b0 + 1;
        let t0 = b0 + stride;
        let t1 = t0 + 1;
        if is_cone_top {
            idx.extend_from_slice(&[b0, b1, t0]);
        } else if is_cone_bot {
            idx.extend_from_slice(&[b0, t1, t0]);
        } else {
            idx.extend_from_slice(&[b0, b1, t1, b0, t1, t0]);
        }
    }

    if cap_top && !is_cone_top {
        let c_idx = push_xform_vertex(v, xform, nrm_mat, [0.0, half_h, 0.0], [0.0, 1.0, 0.0]);
        let ring_base = (v.len() / CAT_VERTEX_FLOATS) as u16;
        for s in 0..=sectors {
            let theta = (f32::from(s) / f32::from(sectors)) * TAU;
            let (sin_t, cos_t) = theta.sin_cos();
            push_xform_vertex(
                v,
                xform,
                nrm_mat,
                [r_top * sin_t, half_h, r_top * cos_t],
                [0.0, 1.0, 0.0],
            );
        }
        for s in 0..sectors {
            idx.extend_from_slice(&[c_idx, ring_base + s, ring_base + s + 1]);
        }
    }

    if cap_bottom && !is_cone_bot {
        let c_idx = push_xform_vertex(v, xform, nrm_mat, [0.0, -half_h, 0.0], [0.0, -1.0, 0.0]);
        let ring_base = (v.len() / CAT_VERTEX_FLOATS) as u16;
        for s in 0..=sectors {
            let theta = (f32::from(s) / f32::from(sectors)) * TAU;
            let (sin_t, cos_t) = theta.sin_cos();
            push_xform_vertex(
                v,
                xform,
                nrm_mat,
                [r_bottom * sin_t, -half_h, r_bottom * cos_t],
                [0.0, -1.0, 0.0],
            );
        }
        for s in 0..sectors {
            idx.extend_from_slice(&[c_idx, ring_base + s + 1, ring_base + s]);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn append_thick_frustum_brim(
    v: &mut Vec<f32>,
    idx: &mut Vec<u16>,
    xform: [f32; 16],
    r_top: f32,
    r_bottom: f32,
    height: f32,
    thickness: f32,
    sectors: u16,
) {
    let sectors = sectors.max(6);
    let nrm_mat = normal_mat3_from_mat4(xform);
    let half_h = height * 0.5;
    let slope_y = r_bottom - r_top;
    let r_top_in = (r_top - thickness).max(0.05);
    let r_bot_in = (r_bottom - thickness).max(0.05);
    let stride = sectors + 1;

    // Outer flared surface
    let out_base = (v.len() / CAT_VERTEX_FLOATS) as u16;
    for &(y, rad) in &[(-half_h, r_bottom), (half_h, r_top)] {
        for s in 0..=sectors {
            let theta = (f32::from(s) / f32::from(sectors)) * TAU;
            let (sin_t, cos_t) = theta.sin_cos();
            let nrm = normalize3([height * sin_t, slope_y, height * cos_t]);
            push_xform_vertex(v, xform, nrm_mat, [rad * sin_t, y, rad * cos_t], nrm);
        }
    }
    for s in 0..sectors {
        let b0 = out_base + s;
        let b1 = b0 + 1;
        let t0 = b0 + stride;
        let t1 = t0 + 1;
        idx.extend_from_slice(&[b0, b1, t1, b0, t1, t0]);
    }

    // Inner flared underside surface
    let in_base = (v.len() / CAT_VERTEX_FLOATS) as u16;
    for &(y, rad) in &[(-half_h, r_bot_in), (half_h, r_top_in)] {
        for s in 0..=sectors {
            let theta = (f32::from(s) / f32::from(sectors)) * TAU;
            let (sin_t, cos_t) = theta.sin_cos();
            let nrm = normalize3([-height * sin_t, -slope_y, -height * cos_t]);
            push_xform_vertex(v, xform, nrm_mat, [rad * sin_t, y, rad * cos_t], nrm);
        }
    }
    for s in 0..sectors {
        let b0 = in_base + s;
        let b1 = b0 + 1;
        let t0 = b0 + stride;
        let t1 = t0 + 1;
        idx.extend_from_slice(&[b0, t1, b1, b0, t0, t1]);
    }

    // Bottom rim lip connecting outer & inner brim edges
    let lip_base = (v.len() / CAT_VERTEX_FLOATS) as u16;
    for &rad in &[r_bot_in, r_bottom] {
        for s in 0..=sectors {
            let theta = (f32::from(s) / f32::from(sectors)) * TAU;
            let (sin_t, cos_t) = theta.sin_cos();
            push_xform_vertex(
                v,
                xform,
                nrm_mat,
                [rad * sin_t, -half_h, rad * cos_t],
                [0.0, -1.0, 0.0],
            );
        }
    }
    for s in 0..sectors {
        let i0 = lip_base + s;
        let i1 = i0 + 1;
        let o0 = i0 + stride;
        let o1 = o0 + 1;
        idx.extend_from_slice(&[i0, o1, o0, i0, i1, o1]);
    }
}

#[allow(clippy::too_many_arguments)]
fn append_torus_arc(
    v: &mut Vec<f32>,
    idx: &mut Vec<u16>,
    xform: [f32; 16],
    major_r: f32,
    tube_r: f32,
    arc_rad: f32,
    major_segs: u16,
    minor_segs: u16,
    cap_ends: bool,
) {
    let major_segs = major_segs.max(4);
    let minor_segs = minor_segs.max(4);
    let nrm_mat = normal_mat3_from_mat4(xform);
    let base = (v.len() / CAT_VERTEX_FLOATS) as u16;
    let stride = minor_segs + 1;

    for i in 0..=major_segs {
        let u = (f32::from(i) / f32::from(major_segs)) * arc_rad;
        let (sin_u, cos_u) = u.sin_cos();
        let center = [major_r * cos_u, major_r * sin_u, 0.0];

        for j in 0..=minor_segs {
            let phi = (f32::from(j) / f32::from(minor_segs)) * TAU;
            let (sin_p, cos_p) = phi.sin_cos();
            let nrm = normalize3([cos_u * cos_p, sin_u * cos_p, sin_p]);
            let pos = add3(center, scale3(nrm, tube_r));
            push_xform_vertex(v, xform, nrm_mat, pos, nrm);
        }
    }

    for i in 0..major_segs {
        for j in 0..minor_segs {
            let i00 = base + i * stride + j;
            let i01 = i00 + 1;
            let i10 = i00 + stride;
            let i11 = i10 + 1;
            idx.extend_from_slice(&[i00, i10, i11, i00, i11, i01]);
        }
    }

    if cap_ends && (arc_rad - TAU).abs() > 1e-3 {
        for &(u, sign) in &[(0.0_f32, -1.0_f32), (arc_rad, 1.0_f32)] {
            let (sin_u, cos_u) = u.sin_cos();
            let center = [major_r * cos_u, major_r * sin_u, 0.0];
            let cap_nrm = [-sin_u * sign, cos_u * sign, 0.0];
            let c_idx = push_xform_vertex(v, xform, nrm_mat, center, cap_nrm);
            let ring_base = (v.len() / CAT_VERTEX_FLOATS) as u16;
            for j in 0..=minor_segs {
                let phi = (f32::from(j) / f32::from(minor_segs)) * TAU;
                let (sin_p, cos_p) = phi.sin_cos();
                let radial = [cos_u * cos_p, sin_u * cos_p, sin_p];
                let pos = add3(center, scale3(radial, tube_r));
                push_xform_vertex(v, xform, nrm_mat, pos, cap_nrm);
            }
            for j in 0..minor_segs {
                if sign > 0.0 {
                    idx.extend_from_slice(&[c_idx, ring_base + j, ring_base + j + 1]);
                } else {
                    idx.extend_from_slice(&[c_idx, ring_base + j + 1, ring_base + j]);
                }
            }
        }
    }
}

fn append_box(v: &mut Vec<f32>, idx: &mut Vec<u16>, xform: [f32; 16], size: [f32; 3]) {
    let nrm_mat = normal_mat3_from_mat4(xform);
    let hx = size[0] * 0.5;
    let hy = size[1] * 0.5;
    let hz = size[2] * 0.5;

    let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
        (
            [0.0, 0.0, 1.0],
            [[-hx, -hy, hz], [hx, -hy, hz], [hx, hy, hz], [-hx, hy, hz]],
        ),
        (
            [0.0, 0.0, -1.0],
            [
                [hx, -hy, -hz],
                [-hx, -hy, -hz],
                [-hx, hy, -hz],
                [hx, hy, -hz],
            ],
        ),
        (
            [1.0, 0.0, 0.0],
            [[hx, -hy, hz], [hx, -hy, -hz], [hx, hy, -hz], [hx, hy, hz]],
        ),
        (
            [-1.0, 0.0, 0.0],
            [
                [-hx, -hy, -hz],
                [-hx, -hy, hz],
                [-hx, hy, hz],
                [-hx, hy, -hz],
            ],
        ),
        (
            [0.0, 1.0, 0.0],
            [[-hx, hy, hz], [hx, hy, hz], [hx, hy, -hz], [-hx, hy, -hz]],
        ),
        (
            [0.0, -1.0, 0.0],
            [
                [-hx, -hy, -hz],
                [hx, -hy, -hz],
                [hx, -hy, hz],
                [-hx, -hy, hz],
            ],
        ),
    ];

    for (nrm, corners) in faces {
        let b = (v.len() / CAT_VERTEX_FLOATS) as u16;
        for p in corners {
            push_xform_vertex(v, xform, nrm_mat, p, nrm);
        }
        idx.extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);
    }
}

fn append_octahedron(v: &mut Vec<f32>, idx: &mut Vec<u16>, xform: [f32; 16], r: f32) {
    let nrm_mat = normal_mat3_from_mat4(xform);
    let top = [0.0, r, 0.0];
    let bot = [0.0, -r, 0.0];
    let px = [r, 0.0, 0.0];
    let nx = [-r, 0.0, 0.0];
    let pz = [0.0, 0.0, r];
    let nz = [0.0, 0.0, -r];

    let tris = [
        [top, pz, px],
        [top, px, nz],
        [top, nz, nx],
        [top, nx, pz],
        [bot, px, pz],
        [bot, nz, px],
        [bot, nx, nz],
        [bot, pz, nx],
    ];

    for [a, b, c] in tris {
        let n = normalize3(cross3(sub3(b, a), sub3(c, a)));
        let i0 = push_xform_vertex(v, xform, nrm_mat, a, n);
        let i1 = push_xform_vertex(v, xform, nrm_mat, b, n);
        let i2 = push_xform_vertex(v, xform, nrm_mat, c, n);
        idx.extend_from_slice(&[i0, i1, i2]);
    }
}

fn append_disc(v: &mut Vec<f32>, idx: &mut Vec<u16>, xform: [f32; 16], radius: f32, sectors: u16) {
    let sectors = sectors.max(6);
    let nrm_mat = normal_mat3_from_mat4(xform);
    let c_idx = push_xform_vertex(v, xform, nrm_mat, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0]);
    let ring_base = (v.len() / CAT_VERTEX_FLOATS) as u16;
    for s in 0..=sectors {
        let theta = (f32::from(s) / f32::from(sectors)) * TAU;
        let (sin_t, cos_t) = theta.sin_cos();
        push_xform_vertex(
            v,
            xform,
            nrm_mat,
            [radius * cos_t, radius * sin_t, 0.0],
            [0.0, 0.0, 1.0],
        );
    }
    for s in 0..sectors {
        idx.extend_from_slice(&[c_idx, ring_base + s, ring_base + s + 1]);
    }
}

#[allow(clippy::too_many_arguments)]
fn append_curve_tube<F>(
    v: &mut Vec<f32>,
    idx: &mut Vec<u16>,
    xform: [f32; 16],
    ctrl: &[[f32; 3]],
    samples: usize,
    radial_segs: u16,
    radius_fn: F,
    closed: bool,
    cap_ends: bool,
) where
    F: Fn(f32) -> f32,
{
    if ctrl.len() < 2 || samples < 2 || radial_segs < 3 {
        return;
    }

    let pts: Vec<[f32; 3]> = if closed {
        let n = ctrl.len();
        let mut wrapped = Vec::with_capacity(n + 3);
        wrapped.push(ctrl[n - 1]);
        wrapped.extend_from_slice(ctrl);
        wrapped.push(ctrl[0]);
        wrapped.push(ctrl[1 % n]);
        // Sample uniform interior loop [ctrl[0] .. ctrl[0]]
        let raw = sample_catmull_rom_3d(&wrapped, samples + 4);
        let mut loop_pts = Vec::with_capacity(samples + 1);
        for i in 0..samples {
            let u = (i as f32) / (samples as f32);
            let pos_f = 1.0 + u * ((raw.len() - 3) as f32);
            let k0 = (pos_f.floor() as usize).min(raw.len() - 1);
            let k1 = (k0 + 1).min(raw.len() - 1);
            loop_pts.push(lerp3(raw[k0], raw[k1], pos_f - k0 as f32));
        }
        loop_pts.push(loop_pts[0]);
        loop_pts
    } else {
        sample_catmull_rom_3d(ctrl, samples)
    };

    let n_rings = pts.len();
    let nrm_mat = normal_mat3_from_mat4(xform);
    let base = (v.len() / CAT_VERTEX_FLOATS) as u16;
    let stride = radial_segs + 1;

    let tangents: Vec<[f32; 3]> = (0..n_rings)
        .map(|i| {
            let prev = if i == 0 {
                if closed {
                    pts[n_rings - 2]
                } else {
                    pts[0]
                }
            } else {
                pts[i - 1]
            };
            let next = if i + 1 == n_rings {
                if closed {
                    pts[1]
                } else {
                    pts[n_rings - 1]
                }
            } else {
                pts[i + 1]
            };
            normalize3(sub3(next, prev))
        })
        .collect();

    let t0 = tangents[0];
    let up_seed = if t0[1].abs() < 0.88 {
        [0.0, 1.0, 0.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let mut normal_axis = normalize3(cross3(up_seed, t0));

    for (i, &center) in pts.iter().enumerate() {
        let t_vec = tangents[i];
        let proj = dot3(normal_axis, t_vec);
        let cand = sub3(normal_axis, scale3(t_vec, proj));
        normal_axis = if length3(cand) > 1e-5 {
            normalize3(cand)
        } else {
            let alt = if t_vec[1].abs() < 0.88 {
                [0.0, 1.0, 0.0]
            } else {
                [1.0, 0.0, 0.0]
            };
            normalize3(cross3(alt, t_vec))
        };
        let binormal = normalize3(cross3(t_vec, normal_axis));

        let u = (i as f32) / ((n_rings - 1).max(1) as f32);
        let rad = radius_fn(u).max(1e-4);

        for s in 0..=radial_segs {
            let phi = (f32::from(s) / f32::from(radial_segs)) * TAU;
            let (sin_p, cos_p) = phi.sin_cos();
            let dir = normalize3(add3(scale3(normal_axis, cos_p), scale3(binormal, sin_p)));
            let pos = add3(center, scale3(dir, rad));
            push_xform_vertex(v, xform, nrm_mat, pos, dir);
        }
    }

    for r in 0..((n_rings - 1) as u16) {
        for s in 0..radial_segs {
            let i00 = base + r * stride + s;
            let i01 = i00 + 1;
            let i10 = i00 + stride;
            let i11 = i10 + 1;
            idx.extend_from_slice(&[i00, i10, i11, i00, i11, i01]);
        }
    }

    if cap_ends && !closed {
        for &(ring_idx, sign) in &[(0_usize, -1.0_f32), (n_rings - 1, 1.0_f32)] {
            let center = pts[ring_idx];
            let cap_n = scale3(tangents[ring_idx], sign);
            let c_idx = push_xform_vertex(v, xform, nrm_mat, center, cap_n);
            let ring_start = base + (ring_idx as u16) * stride;
            let cap_ring_base = (v.len() / CAT_VERTEX_FLOATS) as u16;
            for s in 0..=radial_segs {
                let src = ((ring_start + s) as usize) * CAT_VERTEX_FLOATS;
                let p = [v[src], v[src + 1], v[src + 2]];
                // `p` is already transformed by `xform`; push directly with transformed cap normal
                let n = normalize3(mat3_mul_vec3(nrm_mat, cap_n));
                v.extend_from_slice(&[
                    p[0],
                    p[1],
                    p[2],
                    n[0],
                    n[1],
                    n[2],
                    p[0],
                    p[1],
                    p[2],
                    0.0,
                    PART_SOLID_OR_DECAL,
                ]);
            }
            for s in 0..radial_segs {
                if sign > 0.0 {
                    idx.extend_from_slice(&[c_idx, cap_ring_base + s, cap_ring_base + s + 1]);
                } else {
                    idx.extend_from_slice(&[c_idx, cap_ring_base + s + 1, cap_ring_base + s]);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::egl3d::cat_mesh::cat_anchors_from_pose;
    use kurocat_core::{WardrobeTransform, BUILTIN_3D_ACCESSORIES};

    fn verify_mesh_range_invariants(atlas: &StaticWardrobeMesh3d, range: MeshRange, label: &str) {
        assert!(
            range.vertex_count > 0 && range.index_count > 0,
            "{label} must produce non-empty geometry"
        );
        assert_eq!(
            range.index_count % 3,
            0,
            "{label} index_count must be divisible by 3"
        );

        let total_verts = atlas.vertex_count();
        let v_end = range.first_vertex + range.vertex_count;
        assert!(v_end <= total_verts, "{label} vertex range out of bounds");

        for vi in range.first_vertex..v_end {
            let base = vi * CAT_VERTEX_FLOATS;
            let slice = &atlas.vertices[base..base + CAT_VERTEX_FLOATS];
            for &val in slice {
                assert!(val.is_finite(), "{label} vertex {vi} has non-finite float");
            }
            let n_len = length3([slice[3], slice[4], slice[5]]);
            assert!(
                (n_len - 1.0).abs() < 1e-3,
                "{label} vertex {vi} normal is not unit-length: {n_len}"
            );
        }

        let i_start = range.first_index as usize;
        let i_end = i_start + (range.index_count as usize);
        assert!(
            i_end <= atlas.indices.len(),
            "{label} index range out of bounds"
        );

        for &[t0, t1, t2] in atlas.indices[i_start..i_end].as_chunks::<3>().0 {
            let (i0, i1, i2) = (usize::from(t0), usize::from(t1), usize::from(t2));
            assert!(
                i0 != i1 && i1 != i2 && i0 != i2,
                "{label} has degenerate duplicate-index triangle: [{t0}, {t1}, {t2}]"
            );
            assert!(
                i0 >= range.first_vertex
                    && i0 < v_end
                    && i1 >= range.first_vertex
                    && i1 < v_end
                    && i2 >= range.first_vertex
                    && i2 < v_end,
                "{label} triangle index [{t0}, {t1}, {t2}] outside [{}, {v_end})",
                range.first_vertex
            );
        }
    }

    #[test]
    fn all_10_builtin_accessories_and_headset_have_finite_vertices_unit_normals_and_valid_indices()
    {
        let atlas = build_static_wardrobe_mesh_3d();
        assert!(
            atlas.vertex_count() > 2_000 && atlas.vertex_count() < usize::from(u16::MAX),
            "unexpected wardrobe vertex count: {}",
            atlas.vertex_count()
        );

        for item in BUILTIN_3D_ACCESSORIES {
            let parts = atlas
                .parts_for_builtin(item.id)
                .unwrap_or_else(|| panic!("missing 3D mesh parts for {}", item.id));
            verify_mesh_range_invariants(&atlas, parts.primary, &format!("{}.primary", item.id));
            if parts.accent.index_count > 0 {
                verify_mesh_range_invariants(&atlas, parts.accent, &format!("{}.accent", item.id));
            }
            if parts.detail.index_count > 0 {
                verify_mesh_range_invariants(&atlas, parts.detail, &format!("{}.detail", item.id));
            }
        }

        verify_mesh_range_invariants(&atlas, atlas.red_bowtie_strap, "red-bowtie.strap");
        verify_mesh_range_invariants(&atlas, atlas.headset.shell, "headset.shell");
        verify_mesh_range_invariants(&atlas, atlas.headset.pad, "headset.pad");
        verify_mesh_range_invariants(&atlas, atlas.headset.metal, "headset.metal");
        verify_mesh_range_invariants(&atlas, atlas.headset.boom, "headset.boom");
        verify_mesh_range_invariants(&atlas, atlas.headset.ear_led, "headset.ear_led");
        verify_mesh_range_invariants(&atlas, atlas.headset.mic_led, "headset.mic_led");
    }

    #[test]
    fn wardrobe_evaluator_attaches_to_cat_anchors_applies_colors_transforms_and_deterministic_catpose_animations(
    ) {
        let atlas = build_static_wardrobe_mesh_3d();
        let pose0 = CatPose::default();
        let anchors0 = cat_anchors_from_pose(&pose0);
        let mut draws = Vec::new();

        // Empty loadout -> zero draw calls
        evaluate_wardrobe_draws_3d(
            &atlas,
            &WardrobeState::default(),
            &pose0,
            &anchors0,
            &mut draws,
        );
        assert!(draws.is_empty());

        // Every one of the 10 built-in accessories produces finite matrices & valid draw calls
        for item in BUILTIN_3D_ACCESSORIES {
            let mut ws = WardrobeState::default();
            assert!(ws.equip_slot(item.slot, Some(item.id.to_string())));
            evaluate_wardrobe_draws_3d(&atlas, &ws, &pose0, &anchors0, &mut draws);
            assert!(
                !draws.is_empty(),
                "expected draw calls when equipping {}",
                item.id
            );
            for call in &draws {
                assert!(call.model.iter().all(|f| f.is_finite()));
                assert!(call.alpha > 0.0 && call.alpha <= 1.0);
            }
        }

        // 1. Halo deterministic hover bob driven by `CatPose::elapsed_secs`
        let mut halo_ws = WardrobeState::default();
        halo_ws.equip_slot(WardrobeSlot::HeadTop, Some("halo".to_string()));
        let mut draws_t0 = Vec::new();
        let mut draws_t1 = Vec::new();
        let mut pose_t1 = pose0;
        pose_t1.elapsed_secs = 0.60;
        evaluate_wardrobe_draws_3d(&atlas, &halo_ws, &pose0, &anchors0, &mut draws_t0);
        evaluate_wardrobe_draws_3d(&atlas, &halo_ws, &pose_t1, &anchors0, &mut draws_t1);
        assert!(
            draws_t1[0].model[13] > draws_t0[0].model[13] + 0.02,
            "halo must hover upward as CatPose::elapsed_secs advances ({} vs {})",
            draws_t0[0].model[13],
            draws_t1[0].model[13]
        );

        // Determinism: identical CatPose yields bit-identical draw calls
        let mut draws_t1_repeat = Vec::new();
        evaluate_wardrobe_draws_3d(&atlas, &halo_ws, &pose_t1, &anchors0, &mut draws_t1_repeat);
        assert_eq!(draws_t1, draws_t1_repeat);

        // 2. Sprout elastic leaf sway responds to `head_tilt` & `typing_sway`
        let mut sprout_ws = WardrobeState::default();
        sprout_ws.equip_slot(WardrobeSlot::HeadTop, Some("sprout".to_string()));
        let mut pose_sway = pose0;
        pose_sway.head_tilt = 0.22;
        pose_sway.typing_sway = 0.35;
        let anchors_sway = cat_anchors_from_pose(&pose_sway);
        evaluate_wardrobe_draws_3d(&atlas, &sprout_ws, &pose0, &anchors0, &mut draws_t0);
        evaluate_wardrobe_draws_3d(&atlas, &sprout_ws, &pose_sway, &anchors_sway, &mut draws_t1);
        assert_ne!(draws_t0[0].model, draws_t1[0].model);

        // 3. User `WardrobeTransform` (`x`, `y`, `scale`), slot custom color, `round-glasses` translucent order,
        //    `red-bowtie` neck anchor sync, and `headset` on `head_mount`
        let mut full_ws = WardrobeState::default();
        full_ws.set_headset_enabled(true);
        full_ws.equip_slot(WardrobeSlot::HeadTop, Some("witch-hat".to_string()));
        full_ws.set_slot_color(WardrobeSlot::HeadTop, "#ff4488", Some("#22eecc"));
        full_ws.set_slot_transform(
            WardrobeSlot::HeadTop,
            WardrobeTransform::new(0.25, 0.20, 1.40),
        );
        full_ws.equip_slot(WardrobeSlot::Face, Some("round-glasses".to_string()));
        full_ws.equip_slot(WardrobeSlot::Neck, Some("red-bowtie".to_string()));

        evaluate_wardrobe_draws_3d(&atlas, &full_ws, &pose0, &anchors0, &mut draws);
        assert!(draws.len() >= 12);

        // Opaque draws strictly precede translucent `round-glasses` lenses (`alpha == 0.24`)
        let last = draws.last().copied().unwrap();
        assert!((last.alpha - 0.24).abs() < 1e-4);
        assert!(draws[..draws.len() - 1]
            .iter()
            .all(|d| (d.alpha - 1.0).abs() < 1e-4));

        // Custom `#ff4488` color applied to `witch-hat` primary material
        let witch_draw = draws
            .iter()
            .find(|d| d.range == atlas.witch_hat.primary)
            .expect("witch-hat primary draw");
        assert!((witch_draw.material.base_rgb[0] - 1.0).abs() < 0.02);
        assert!((witch_draw.material.base_rgb[1] - (0x44 as f32 / 255.0)).abs() < 0.02);

        // Leaning torso (`spine_lean`) moves `anchors.neck` and `red-bowtie` together!
        let mut lean_pose = pose0;
        lean_pose.spine_lean = 0.40;
        let lean_anchors = cat_anchors_from_pose(&lean_pose);
        let mut lean_draws = Vec::new();
        evaluate_wardrobe_draws_3d(&atlas, &full_ws, &lean_pose, &lean_anchors, &mut lean_draws);

        let bow_rest_x = draws
            .iter()
            .find(|d| d.range == atlas.red_bowtie_bow.primary)
            .unwrap()
            .model[12];
        let bow_lean_x = lean_draws
            .iter()
            .find(|d| d.range == atlas.red_bowtie_bow.primary)
            .unwrap()
            .model[12];
        assert!(
            bow_lean_x > bow_rest_x + 0.05,
            "red-bowtie must track live deformed neck anchor on spine lean ({bow_rest_x} -> {bow_lean_x})"
        );

        // 4. Guest 3D scene evaluates `fish-clip` + `heart-blush` + `headset` on `GUEST_CAT_WORLD_X`
        //    anchors AND enables 3D `show_fish_tag` when `GuestPetScene.name_tag` is set!
        let guest_state = kurocat_core::GuestPetState::new("KC-7K9M3P2", "糯米团", "calico", false);
        let mut guest_ws = WardrobeState::default();
        guest_ws.equip_slot(WardrobeSlot::HeadTop, Some("fish-clip".to_string()));
        guest_ws.set_slot_color(WardrobeSlot::HeadTop, "#ff6699", Some("#ffe066"));
        guest_ws.equip_slot(WardrobeSlot::Face, Some("heart-blush".to_string()));
        guest_ws.set_headset_enabled(true);
        let guest_scene = crate::renderer::RenderScene::Guest(
            crate::renderer::GuestPetScene::new(guest_state)
                .with_wardrobe(guest_ws.clone())
                .with_name_tag("Tuanzi")
                .with_name_tag_material(kurocat_core::NameTagMaterial::Gold),
        );
        let eval_guest = crate::egl3d::cat_mesh::evaluate_cat_frame_3d(&guest_scene, 315.0 / 330.0);
        assert!(eval_guest.show_fish_tag);
        assert!(eval_guest.show_collar);

        let mut guest_draws = Vec::new();
        evaluate_wardrobe_draws_3d(
            &atlas,
            &guest_ws,
            &CatPose::default(),
            &eval_guest.anchors,
            &mut guest_draws,
        );
        assert!(
            guest_draws
                .iter()
                .any(|d| d.range == atlas.fish_clip.primary),
            "expected fish-clip primary 3D draw on Guest scene"
        );
        assert!(
            guest_draws
                .iter()
                .any(|d| d.range == atlas.heart_blush.primary),
            "expected heart-blush primary 3D draw on Guest scene"
        );
    }

    #[test]
    fn ear_tuck_profile_activates_for_full_crown_hats_and_headset_and_stays_zero_for_open_items() {
        use kurocat_core::CommunitySlotMeta;

        // 1. Unequipped loadout is strictly neutral
        let empty = AccessoryLoadout::default();
        assert_eq!(ear_tuck_for_loadout(&empty), 0.0);
        assert_eq!(
            ear_tuck_profile_for_loadout(&empty),
            EarTuckProfile::NEUTRAL
        );

        // 2. All 5 full-crown hats activate bounded non-zero tuck
        for crown_id in ["witch-hat", "beret", "straw-hat", "chef-hat", "bucket-hat"] {
            assert!(is_full_crown_hat_id(crown_id));
            let mut ws = WardrobeState::default();
            assert!(ws.equip_slot(WardrobeSlot::HeadTop, Some(crown_id.to_string())));
            let prof = ear_tuck_profile_for_loadout(&ws.active_accessories);
            assert!(
                prof.amount >= 0.75 && prof.amount <= 1.0,
                "expected active ear tuck for `{crown_id}`, got {}",
                prof.amount
            );
            assert!(prof.inward_rad > 0.08 && prof.inward_rad <= 0.25);
            assert!(prof.downward_rad > 0.45 && prof.downward_rad <= 1.0);
            assert!(prof.scale_y >= 0.70 && prof.scale_y < 0.85);

            // Combined with `headset: true` clamps cleanly to <= 1.0 without inverting
            ws.set_headset_enabled(true);
            let both = ear_tuck_profile_for_loadout(&ws.active_accessories);
            assert!(
                both.amount >= prof.amount && both.amount <= 1.0,
                "combined `{crown_id}` + headset must clamp cleanly in [prof.amount, 1.0], got {}",
                both.amount
            );
            assert!(both.scale_y >= 0.70 && both.scale_y <= 1.0);
        }

        // 3. Headset alone activates clean tuck
        let mut hs_only = WardrobeState::default();
        hs_only.set_headset_enabled(true);
        let hs_prof = ear_tuck_profile_for_loadout(&hs_only.active_accessories);
        assert!((hs_prof.amount - 0.76).abs() < 1e-5);
        assert!(hs_prof.inward_rad > 0.05 && hs_prof.downward_rad > 0.40 && hs_prof.scale_y < 0.90);

        // 4. Open `headTop` items (`sprout`, `halo`, `fish-clip`), `face`/`neck` items, and custom sidecars stay strictly 0.0
        for open_head in ["sprout", "halo", "fish-clip"] {
            assert!(!is_full_crown_hat_id(open_head));
            let mut ws = WardrobeState::default();
            assert!(ws.equip_slot(WardrobeSlot::HeadTop, Some(open_head.to_string())));
            ws.equip_slot(WardrobeSlot::Face, Some("pixel-shades".to_string()));
            ws.equip_slot(WardrobeSlot::Neck, Some("red-bowtie".to_string()));
            assert_eq!(
                ear_tuck_profile_for_loadout(&ws.active_accessories),
                EarTuckProfile::NEUTRAL,
                "`{open_head}` + face/neck accessories must keep ear tuck strictly 0.0"
            );
        }

        for face_id in ["pixel-shades", "round-glasses", "heart-blush"] {
            let mut ws = WardrobeState::default();
            assert!(ws.equip_slot(WardrobeSlot::Face, Some(face_id.to_string())));
            assert_eq!(ear_tuck_for_loadout(&ws.active_accessories), 0.0);
        }

        let mut custom_loadout = AccessoryLoadout {
            head_top: Some("community:glb-custom-crown".to_string()),
            ..AccessoryLoadout::default()
        };
        custom_loadout.community_slot_meta.insert(
            "headTop".to_string(),
            CommunitySlotMeta {
                id: "community:glb-custom-crown".to_string(),
                slot: WardrobeSlot::HeadTop,
                name: "Custom Crown".to_string(),
                mode: "glb_3d".to_string(),
                short_code: None,
                extra: serde_json::Map::new(),
            },
        );
        assert_eq!(ear_tuck_for_loadout(&custom_loadout), 0.0);
    }
}
