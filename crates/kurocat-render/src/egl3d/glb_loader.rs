//! Safe, headless-testable rigid `.glb` (binary glTF 2.0) accessory loader and slot
//! auto-normalizer (`headTop`, `face`, `neck`) for `Egl3dRenderer` (ADR 0008, ADR 0010).
//!
//! Enforces the 12 MiB payload cap and `glTF` v2 binary magic header before invoking `gltf`,
//! pre-validates all `bufferView` / `accessor` byte bounds so corrupted or truncated binaries
//! never panic, safely ignores skeletal skinning attributes while rejecting unsupported required
//! compression extensions (Draco / meshopt), extracts rigid triangle meshes, BaseColor factors,
//! and embedded PNG/JPEG `baseColorTexture`s, and normalizes bounding boxes to official KuroCat
//! slot dimensions and anchor pivots.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::io::Cursor;

use image::{ImageFormat, ImageReader, Limits};
use kurocat_core::{
    decode_base64_bounded, CatPose, WardrobeSidecarGlbSpec, WardrobeSlot, WardrobeTransform,
    GLB_MAGIC, MAX_GLB_PAYLOAD_BYTES,
};
use thiserror::Error;

use super::cat_mesh::CatAnchors3d;
use super::mesh::{
    add3, cross3, length3, mat3_mul_vec3, mat4_identity, mat4_mul, mat4_transform_point3,
    mat4_trs_yxz, mat4_upper3x3_determinant, normal_mat3_from_mat4, normalize3, sub3,
};

/// Floats per interleaved `.glb` vertex:
/// `[pos.x, pos.y, pos.z, nrm.x, nrm.y, nrm.z, uv.u, uv.v, col.r, col.g, col.b, col.a]`.
pub const GLB_VERTEX_FLOATS: usize = 12;

/// Upper bound on total extracted vertices across a single `.glb` accessory to prevent OOM bombs.
pub const MAX_GLB_VERTICES: usize = 500_000;

/// Upper bound on total extracted triangle indices across a single `.glb` accessory.
pub const MAX_GLB_INDICES: usize = 1_500_000;

/// Maximum permitted width or height (pixels) of an embedded `baseColorTexture`.
pub const MAX_GLB_TEXTURE_DIM: u32 = 4096;

/// Maximum cumulative decoded RGBA8 texture memory across a single `.glb` accessory (64 MiB).
pub const MAX_GLB_TOTAL_TEXTURE_BYTES: usize = 64 * 1024 * 1024;

/// Maximum total scene-graph node visits during hierarchy flattening to prevent diamond-DAG CPU hangs.
pub const MAX_GLB_NODE_VISITS: usize = 4096;

/// Official KuroCat target bounding-box max dimension for each **Wardrobe Loadout** slot
/// (`0.64` for `headTop`, `0.66` for `face`, `0.48` for `neck`).
#[inline]
pub const fn slot_target_extent(slot: WardrobeSlot) -> f32 {
    match slot {
        WardrobeSlot::HeadTop => 0.64,
        WardrobeSlot::Face => 0.66,
        WardrobeSlot::Neck => 0.48,
    }
}

/// Structured non-panicking error returned by [`load_rigid_glb_for_slot`].
#[derive(Debug, Error)]
pub enum GlbLoadError {
    #[error(".glb payload ({size} bytes) exceeds 12 MiB limit ({max} bytes)")]
    PayloadTooLarge { size: usize, max: usize },
    #[error("invalid .glb header magic (expected \"glTF\")")]
    InvalidMagic,
    #[error("unsupported .glb container version {0} (expected 2)")]
    UnsupportedVersion(u32),
    #[error("unsupported required glTF extension: {0}")]
    UnsupportedRequiredExtension(String),
    #[error("malformed or truncated .glb binary: {0}")]
    MalformedBinary(String),
    #[error(".glb mesh exceeds safety budget ({vertices} vertices, {indices} indices)")]
    VertexBudgetExceeded { vertices: usize, indices: usize },
    #[error(".glb contains no valid rigid triangle geometry")]
    EmptyMesh,
}

/// Alpha rendering mode extracted from a glTF 2.0 PBR material.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GlbAlphaMode {
    Opaque,
    Mask { cutoff: f32 },
    Blend,
}

/// Color-space encoding of an embedded glTF 2.0 texture (`Srgb` for `baseColorTexture` and
/// `emissiveTexture`; `Linear` for non-color data maps such as `metallicRoughnessTexture`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GlbTextureColorSpace {
    Srgb,
    Linear,
}

/// Decoded embedded RGBA8 glTF 2.0 texture image + sampler wrap/filter hints + color space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedGlbTexture {
    pub width: u32,
    pub height: u32,
    /// Straight RGBA8 pixels (`width * height * 4`), row 0 at UV `v = 0` per glTF 2.0 convention.
    pub rgba8: Vec<u8>,
    pub wrap_s_clamp: bool,
    pub wrap_t_clamp: bool,
    pub nearest_filter: bool,
    pub color_space: GlbTextureColorSpace,
}

/// Single material primitive draw range inside [`LoadedGlbAccessory`].
#[derive(Debug, Clone, PartialEq)]
pub struct GlbPrimitiveDraw3d {
    pub first_index: u32,
    pub index_count: i32,
    pub base_color_factor: [f32; 4],
    pub base_color_texture: Option<usize>,
    /// glTF 2.0 `metallicFactor` clamped to `0.0..=1.0` (spec default `1.0`).
    pub metallic_factor: f32,
    /// glTF 2.0 `roughnessFactor` clamped to `0.04..=1.0` (spec default `1.0`).
    pub roughness_factor: f32,
    /// Linear-space glTF 2.0 `metallicRoughnessTexture` (`G` = roughness, `B` = metallic).
    pub metallic_roughness_texture: Option<usize>,
    /// glTF 2.0 `emissiveFactor` (including optional `KHR_materials_emissive_strength`), clamped `0.0..=4.0`.
    pub emissive_factor: [f32; 3],
    /// sRGB-space glTF 2.0 `emissiveTexture`.
    pub emissive_texture: Option<usize>,
    pub alpha_mode: GlbAlphaMode,
    pub double_sided: bool,
    pub unlit: bool,
    /// Slot-normalized local-space AABB center used for deterministic back-to-front `Blend` sorting.
    pub center: [f32; 3],
}

impl GlbPrimitiveDraw3d {
    /// Returns `true` when this primitive requires premultiplied alpha blending rather than opaque depth write.
    #[inline]
    pub fn is_translucent(&self) -> bool {
        matches!(self.alpha_mode, GlbAlphaMode::Blend)
    }
}

/// Return the indices of all `AlphaMode::Blend` primitives in `primitives` sorted **back-to-front**
/// by transformed OpenGL view-space depth (`(model_view * center).z`, further / more negative drawn first),
/// breaking ties deterministically by primitive index.
pub fn sort_blend_primitive_indices(
    primitives: &[GlbPrimitiveDraw3d],
    model_view: [f32; 16],
) -> Vec<usize> {
    let mut blend_entries: Vec<(f32, usize)> = primitives
        .iter()
        .enumerate()
        .filter(|(_, p)| p.is_translucent() && p.index_count > 0)
        .map(|(idx, p)| {
            let z_view = mat4_transform_point3(model_view, p.center)[2];
            let safe_z = if z_view.is_finite() { z_view } else { 0.0 };
            (safe_z, idx)
        })
        .collect();
    blend_entries.sort_by(|(za, ia), (zb, ib)| za.total_cmp(zb).then_with(|| ia.cmp(ib)));
    blend_entries.into_iter().map(|(_, idx)| idx).collect()
}

/// Validated, world-flattened, slot-normalized rigid `.glb` accessory ready for GPU upload.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedGlbAccessory {
    pub slot: WardrobeSlot,
    /// Interleaved `[px, py, pz, nx, ny, nz, u, v, r, g, b, a]` floats (`GLB_VERTEX_FLOATS` per vertex).
    pub vertices: Vec<f32>,
    /// Triangle element indices (`GL_UNSIGNED_INT`).
    pub indices: Vec<u32>,
    pub primitives: Vec<GlbPrimitiveDraw3d>,
    pub textures: Vec<DecodedGlbTexture>,
    /// Original scene-space AABB `(min, max)` prior to slot auto-normalization.
    pub raw_bounds: ([f32; 3], [f32; 3]),
    /// Slot-normalized AABB `(min, max)` (`headTop` bottom-aligned at `y = 0`; `face`/`neck` centered at origin).
    pub normalized_bounds: ([f32; 3], [f32; 3]),
    /// Uniform normalization scale factor applied to fit [`slot_target_extent`].
    pub normalization_scale: f32,
}

impl LoadedGlbAccessory {
    /// Total vertex count (`vertices.len() / GLB_VERTEX_FLOATS`).
    #[inline]
    pub fn vertex_count(&self) -> usize {
        self.vertices.len() / GLB_VERTEX_FLOATS
    }

    /// Total triangle count (`indices.len() / 3`).
    #[inline]
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// Returns `true` if any primitive uses `Opaque` or `Mask` alpha mode.
    pub fn has_opaque_primitives(&self) -> bool {
        self.primitives.iter().any(|p| !p.is_translucent())
    }

    /// Returns `true` if any primitive uses `Blend` alpha mode.
    pub fn has_translucent_primitives(&self) -> bool {
        self.primitives
            .iter()
            .any(GlbPrimitiveDraw3d::is_translucent)
    }
}

/// Evaluate the 4x4 column-major world model matrix attaching a slot-normalized `.glb` accessory
/// onto [`CatAnchors3d`] with user [`WardrobeTransform`], optional sidecar `glb` adjustments,
/// and subtle organic `CatPose` breathing/sway motion.
pub fn evaluate_glb_slot_model_matrix(
    slot: WardrobeSlot,
    anchors: &CatAnchors3d,
    user_transform: WardrobeTransform,
    sidecar_spec: Option<&WardrobeSidecarGlbSpec>,
    pose: &CatPose,
) -> [f32; 16] {
    let ut = user_transform.normalized();
    let (anchor_mat, user_offset, anim_pitch, anim_roll, anim_y) = match slot {
        WardrobeSlot::HeadTop => {
            let sway = -pose.typing_sway * 0.028 - pose.scruff_swing.clamp(-1.5, 1.5) * 0.022;
            let bob = pose.breath_wave * 0.002;
            (
                anchors.head_top,
                [ut.x * 0.42, ut.y * 0.42, 0.0],
                0.0,
                sway,
                bob,
            )
        }
        WardrobeSlot::Face => (anchors.face, [ut.x * 0.36, ut.y * 0.34, 0.0], 0.0, 0.0, 0.0),
        WardrobeSlot::Neck => {
            let roll = pose.tag_swing_angle * 0.14 + pose.typing_sway * 0.030;
            (
                anchors.neck,
                [ut.x * 0.30, -0.012 + ut.y * 0.28, 0.006],
                0.0,
                roll,
                0.0,
            )
        }
    };

    let spec_scale = sidecar_spec
        .and_then(|s| s.scale)
        .map(|v| v as f32)
        .filter(|v| v.is_finite() && *v > 0.01)
        .map_or(1.0, |v| v.clamp(0.1, 10.0));
    let spec_ox = sidecar_spec
        .and_then(|s| s.offset_x)
        .map(|v| v as f32)
        .filter(|v| v.is_finite())
        .map_or(0.0, |v| v.clamp(-2.0, 2.0));
    let spec_oy = sidecar_spec
        .and_then(|s| s.offset_y)
        .map(|v| v as f32)
        .filter(|v| v.is_finite())
        .map_or(0.0, |v| v.clamp(-2.0, 2.0));
    let spec_oz = sidecar_spec
        .and_then(|s| s.offset_z)
        .map(|v| v as f32)
        .filter(|v| v.is_finite())
        .map_or(0.0, |v| v.clamp(-2.0, 2.0));
    let spec_yaw = sidecar_spec
        .and_then(|s| s.facing_yaw)
        .map(|v| v as f32)
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);

    let combined_scale = ut.scale * spec_scale;
    let local = mat4_trs_yxz(
        [
            user_offset[0] + spec_ox,
            user_offset[1] + spec_oy + anim_y,
            user_offset[2] + spec_oz,
        ],
        anim_pitch,
        spec_yaw,
        anim_roll,
        [combined_scale, combined_scale, combined_scale],
    );
    mat4_mul(anchor_mat, local)
}

#[inline]
fn gltf_mat4_to_col_major(m: [[f32; 4]; 4]) -> [f32; 16] {
    [
        m[0][0], m[0][1], m[0][2], m[0][3], // col 0
        m[1][0], m[1][1], m[1][2], m[1][3], // col 1
        m[2][0], m[2][1], m[2][2], m[2][3], // col 2
        m[3][0], m[3][1], m[3][2], m[3][3], // col 3
    ]
}

#[inline]
fn is_finite_mat4(m: &[f32; 16]) -> bool {
    m.iter().all(|v| v.is_finite())
}

#[inline]
fn is_supported_required_extension(ext: &str) -> bool {
    let clean = ext.trim();
    clean.eq_ignore_ascii_case("KHR_materials_unlit")
        || clean.eq_ignore_ascii_case("KHR_materials_emissive_strength")
        || clean.eq_ignore_ascii_case("EXT_texture_webp")
}

#[derive(Debug, Clone, Copy)]
struct RawMaterialProps {
    base_color_factor: [f32; 4],
    metallic_factor: f32,
    roughness_factor: f32,
    emissive_factor: [f32; 3],
    double_sided: bool,
    alpha_cutoff: f32,
    unlit: bool,
}

impl Default for RawMaterialProps {
    fn default() -> Self {
        Self {
            base_color_factor: [1.0, 1.0, 1.0, 1.0],
            metallic_factor: 1.0,
            roughness_factor: 1.0,
            emissive_factor: [0.0, 0.0, 0.0],
            double_sided: false,
            alpha_cutoff: 0.5,
            unlit: false,
        }
    }
}

fn sanitize_and_extract_json_materials_and_webp(
    json_val: &mut serde_json::Value,
) -> (Vec<RawMaterialProps>, Vec<bool>, bool) {
    let mut mutated = false;
    let mut raw_materials = Vec::new();

    if let Some(mats) = json_val
        .get_mut("materials")
        .and_then(serde_json::Value::as_array_mut)
    {
        raw_materials.reserve(mats.len());
        for m in mats {
            let mut props = RawMaterialProps::default();
            let Some(m_obj) = m.as_object_mut() else {
                raw_materials.push(props);
                continue;
            };

            if let Some(ds) = m_obj
                .get("doubleSided")
                .and_then(serde_json::Value::as_bool)
            {
                props.double_sided = ds;
            }

            if let Some(ac_val) = m_obj.get_mut("alphaCutoff") {
                if let Some(ac) = ac_val.as_f64().map(|v| v as f32) {
                    if ac.is_finite() {
                        props.alpha_cutoff = ac.clamp(0.01, 0.99);
                        if ac < 0.0 {
                            *ac_val = serde_json::json!(0.0);
                            mutated = true;
                        }
                    }
                }
            }

            if let Some(pbr_obj) = m_obj
                .get_mut("pbrMetallicRoughness")
                .and_then(serde_json::Value::as_object_mut)
            {
                if let Some(bcf_arr) = pbr_obj
                    .get_mut("baseColorFactor")
                    .and_then(serde_json::Value::as_array_mut)
                {
                    if bcf_arr.len() == 4 {
                        for (axis, item) in bcf_arr.iter_mut().enumerate() {
                            if let Some(v) = item.as_f64().map(|x| x as f32) {
                                let clamped = if v.is_finite() {
                                    v.clamp(0.0, 1.0)
                                } else {
                                    1.0
                                };
                                props.base_color_factor[axis] = clamped;
                                if !v.is_finite() || !(0.0..=1.0).contains(&v) {
                                    *item = serde_json::json!(clamped);
                                    mutated = true;
                                }
                            }
                        }
                    }
                }

                if let Some(mf_val) = pbr_obj.get_mut("metallicFactor") {
                    if let Some(mf) = mf_val.as_f64().map(|v| v as f32) {
                        let clamped = if mf.is_finite() {
                            mf.clamp(0.0, 1.0)
                        } else {
                            1.0
                        };
                        props.metallic_factor = clamped;
                        if !mf.is_finite() || !(0.0..=1.0).contains(&mf) {
                            *mf_val = serde_json::json!(clamped);
                            mutated = true;
                        }
                    }
                }

                if let Some(rf_val) = pbr_obj.get_mut("roughnessFactor") {
                    if let Some(rf) = rf_val.as_f64().map(|v| v as f32) {
                        props.roughness_factor = if rf.is_finite() {
                            rf.clamp(0.04, 1.0)
                        } else {
                            1.0
                        };
                        let schema_rf = if rf.is_finite() {
                            rf.clamp(0.0, 1.0)
                        } else {
                            1.0
                        };
                        if !rf.is_finite() || !(0.0..=1.0).contains(&rf) {
                            *rf_val = serde_json::json!(schema_rf);
                            mutated = true;
                        }
                    }
                }
            }

            let mut emissive_strength = 1.0_f32;
            if let Some(exts) = m_obj
                .get("extensions")
                .and_then(serde_json::Value::as_object)
            {
                for (ext_key, ext_val) in exts {
                    if ext_key.eq_ignore_ascii_case("KHR_materials_unlit") {
                        props.unlit = true;
                    } else if ext_key.eq_ignore_ascii_case("KHR_materials_emissive_strength") {
                        if let Some(s) = ext_val
                            .get("emissiveStrength")
                            .and_then(serde_json::Value::as_f64)
                            .map(|v| v as f32)
                            .filter(|v| v.is_finite())
                        {
                            emissive_strength = s.max(0.0);
                        }
                    }
                }
            }

            if let Some(ef_arr) = m_obj
                .get_mut("emissiveFactor")
                .and_then(serde_json::Value::as_array_mut)
            {
                if ef_arr.len() == 3 {
                    for (axis, item) in ef_arr.iter_mut().enumerate() {
                        if let Some(v) = item.as_f64().map(|x| x as f32) {
                            let base_e = if v.is_finite() { v } else { 0.0 };
                            props.emissive_factor[axis] =
                                (base_e * emissive_strength).clamp(0.0, 4.0);
                            let schema_e = base_e.clamp(0.0, 1.0);
                            if !v.is_finite() || !(0.0..=1.0).contains(&v) {
                                *item = serde_json::json!(schema_e);
                                mutated = true;
                            }
                        }
                    }
                }
            }

            raw_materials.push(props);
        }
    }

    let mut image_webp_flags = Vec::new();
    if let Some(imgs) = json_val
        .get_mut("images")
        .and_then(serde_json::Value::as_array_mut)
    {
        image_webp_flags.reserve(imgs.len());
        for img in imgs {
            let mut is_webp = false;
            if let Some(img_obj) = img.as_object_mut() {
                if img_obj
                    .get("mimeType")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|m| m.trim().eq_ignore_ascii_case("image/webp"))
                {
                    is_webp = true;
                    // `gltf-json` 1.4 without `EXT_texture_webp` validates `mimeType` against
                    // `["image/jpeg", "image/png"]`; normalize for schema validation and track WebP flag.
                    img_obj.insert("mimeType".to_string(), serde_json::json!("image/png"));
                    mutated = true;
                }
            }
            image_webp_flags.push(is_webp);
        }
    }

    if let Some(texs) = json_val
        .get_mut("textures")
        .and_then(serde_json::Value::as_array_mut)
    {
        for tex in texs {
            if let Some(tex_obj) = tex.as_object_mut() {
                if !tex_obj.contains_key("source") {
                    let webp_src = tex_obj
                        .get("extensions")
                        .and_then(serde_json::Value::as_object)
                        .and_then(|exts| {
                            exts.iter()
                                .find(|(k, _)| k.eq_ignore_ascii_case("EXT_texture_webp"))
                                .map(|(_, v)| v)
                        })
                        .and_then(|v| v.get("source"))
                        .and_then(serde_json::Value::as_u64);
                    if let Some(src_idx) = webp_src {
                        tex_obj.insert("source".to_string(), serde_json::json!(src_idx));
                        mutated = true;
                    }
                }
            }
        }
    }

    (raw_materials, image_webp_flags, mutated)
}

fn validate_buffer_view_bounds(
    view: &gltf::buffer::View<'_>,
    buffers: &[Option<Vec<u8>>],
) -> Result<usize, GlbLoadError> {
    let buf_idx = view.buffer().index();
    let Some(Some(buf)) = buffers.get(buf_idx) else {
        return Err(GlbLoadError::MalformedBinary(format!(
            "bufferView {} references missing or external buffer {}",
            view.index(),
            buf_idx
        )));
    };
    let end = view.offset().checked_add(view.length()).ok_or_else(|| {
        GlbLoadError::MalformedBinary(format!("bufferView {} byte range overflow", view.index()))
    })?;
    if end > buf.len() {
        return Err(GlbLoadError::MalformedBinary(format!(
            "bufferView {} range ({}..{}) exceeds buffer length ({})",
            view.index(),
            view.offset(),
            end,
            buf.len()
        )));
    }
    Ok(buf.len())
}

fn validate_accessor_bounds(
    accessor: &gltf::Accessor<'_>,
    buffers: &[Option<Vec<u8>>],
) -> Result<(), GlbLoadError> {
    let elem_size = accessor.size();
    if let Some(view) = accessor.view() {
        validate_buffer_view_bounds(&view, buffers)?;
        let stride = view.stride().unwrap_or(elem_size);
        if stride < elem_size {
            return Err(GlbLoadError::MalformedBinary(format!(
                "accessor {} byteStride ({stride}) < element size ({elem_size})",
                accessor.index()
            )));
        }
        if accessor.count() > 0 {
            let tail = accessor
                .count()
                .saturating_sub(1)
                .checked_mul(stride)
                .and_then(|v| v.checked_add(elem_size))
                .and_then(|v| accessor.offset().checked_add(v))
                .ok_or_else(|| {
                    GlbLoadError::MalformedBinary(format!(
                        "accessor {} byte offset overflow",
                        accessor.index()
                    ))
                })?;
            if tail > view.length() {
                return Err(GlbLoadError::MalformedBinary(format!(
                    "accessor {} span ({tail} bytes) exceeds bufferView {} length ({})",
                    accessor.index(),
                    view.index(),
                    view.length()
                )));
            }
        }
    }

    if let Some(sparse) = accessor.sparse() {
        let count = sparse.count();
        if count > accessor.count() {
            return Err(GlbLoadError::MalformedBinary(
                "sparse accessor count exceeds base accessor count".to_string(),
            ));
        }
        let idx_info = sparse.indices();
        let idx_view = idx_info.view();
        validate_buffer_view_bounds(&idx_view, buffers)?;
        let idx_elem = idx_info.index_type().size();
        let idx_stride = idx_view.stride().unwrap_or(idx_elem);
        if idx_stride < idx_elem {
            return Err(GlbLoadError::MalformedBinary(
                "sparse indices byteStride smaller than index size".to_string(),
            ));
        }
        if count > 0 {
            let idx_end = count
                .saturating_sub(1)
                .checked_mul(idx_stride)
                .and_then(|v| v.checked_add(idx_elem))
                .and_then(|v| idx_info.offset().checked_add(v))
                .ok_or_else(|| {
                    GlbLoadError::MalformedBinary("sparse index offset overflow".to_string())
                })?;
            if idx_end > idx_view.length() {
                return Err(GlbLoadError::MalformedBinary(
                    "sparse indices exceed bufferView length".to_string(),
                ));
            }
        }

        let val_info = sparse.values();
        let val_view = val_info.view();
        validate_buffer_view_bounds(&val_view, buffers)?;
        let val_stride = val_view.stride().unwrap_or(elem_size);
        if val_stride < elem_size {
            return Err(GlbLoadError::MalformedBinary(
                "sparse values byteStride smaller than element size".to_string(),
            ));
        }
        if count > 0 {
            let val_end = count
                .saturating_sub(1)
                .checked_mul(val_stride)
                .and_then(|v| v.checked_add(elem_size))
                .and_then(|v| val_info.offset().checked_add(v))
                .ok_or_else(|| {
                    GlbLoadError::MalformedBinary("sparse value offset overflow".to_string())
                })?;
            if val_end > val_view.length() {
                return Err(GlbLoadError::MalformedBinary(
                    "sparse values exceed bufferView length".to_string(),
                ));
            }
        }
    }

    Ok(())
}

fn decode_embedded_texture(
    tex: &gltf::Texture<'_>,
    color_space: GlbTextureColorSpace,
    is_webp_override: bool,
    buffers: &[Option<Vec<u8>>],
    total_tex_bytes: &mut usize,
) -> Option<DecodedGlbTexture> {
    let img_source = tex.source().source();
    let (encoded_slice, owned_buf, mime_hint): (&[u8], Option<Vec<u8>>, Option<&str>) =
        match img_source {
            gltf::image::Source::View { view, mime_type } => {
                validate_buffer_view_bounds(&view, buffers).ok()?;
                let buf = buffers.get(view.buffer().index())?.as_ref()?;
                let start = view.offset();
                let end = start.checked_add(view.length())?;
                (&buf[start..end], None, Some(mime_type))
            }
            gltf::image::Source::Uri { uri, mime_type } => {
                let trimmed = uri.trim();
                if !trimmed
                    .get(..5)
                    .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
                {
                    // Never touch external host filesystem paths from untrusted .glb URIs.
                    return None;
                }
                let decoded = decode_base64_bounded(trimmed, MAX_GLB_PAYLOAD_BYTES).ok()?;
                (&[], Some(decoded), mime_type)
            }
        };

    let raw_bytes = owned_buf.as_deref().unwrap_or(encoded_slice);
    if raw_bytes.is_empty() {
        return None;
    }

    let hinted_format = if is_webp_override {
        Some(ImageFormat::WebP)
    } else {
        match mime_hint.map(str::trim) {
            Some(m) if m.eq_ignore_ascii_case("image/png") => Some(ImageFormat::Png),
            Some(m)
                if m.eq_ignore_ascii_case("image/jpeg") || m.eq_ignore_ascii_case("image/jpg") =>
            {
                Some(ImageFormat::Jpeg)
            }
            Some(m) if m.eq_ignore_ascii_case("image/webp") => Some(ImageFormat::WebP),
            _ => None,
        }
    };
    let magic_format = image::guess_format(raw_bytes).ok();
    let format = match magic_format.or(hinted_format) {
        Some(ImageFormat::Png) => ImageFormat::Png,
        Some(ImageFormat::Jpeg) => ImageFormat::Jpeg,
        Some(ImageFormat::WebP) => ImageFormat::WebP,
        _ => return None,
    };

    let remaining = MAX_GLB_TOTAL_TEXTURE_BYTES.checked_sub(*total_tex_bytes)?;
    if remaining == 0 {
        return None;
    }

    let (width, height) = ImageReader::with_format(Cursor::new(raw_bytes), format)
        .into_dimensions()
        .ok()?;
    if width == 0 || height == 0 || width > MAX_GLB_TEXTURE_DIM || height > MAX_GLB_TEXTURE_DIM {
        return None;
    }

    let byte_len = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if byte_len > remaining {
        return None;
    }

    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_GLB_TEXTURE_DIM);
    limits.max_image_height = Some(MAX_GLB_TEXTURE_DIM);
    limits.max_alloc = Some(remaining as u64);
    let mut reader = ImageReader::with_format(Cursor::new(raw_bytes), format);
    reader.limits(limits);
    let decoded_img = reader.decode().ok()?;
    if decoded_img.width() != width || decoded_img.height() != height {
        return None;
    }
    *total_tex_bytes = total_tex_bytes.checked_add(byte_len)?;

    let rgba8 = decoded_img.into_rgba8().into_raw();
    let sampler = tex.sampler();
    let wrap_s_clamp = matches!(sampler.wrap_s(), gltf::texture::WrappingMode::ClampToEdge);
    let wrap_t_clamp = matches!(sampler.wrap_t(), gltf::texture::WrappingMode::ClampToEdge);
    let nearest_filter = matches!(
        sampler.mag_filter(),
        Some(gltf::texture::MagFilter::Nearest)
    );

    Some(DecodedGlbTexture {
        width,
        height,
        rgba8,
        wrap_s_clamp,
        wrap_t_clamp,
        nearest_filter,
        color_space,
    })
}

#[allow(clippy::too_many_arguments)]
fn resolve_gltf_texture(
    tex: &gltf::Texture<'_>,
    color_space: GlbTextureColorSpace,
    buffers: &[Option<Vec<u8>>],
    image_webp_flags: &[bool],
    tex_cache: &mut HashMap<(usize, GlbTextureColorSpace), Option<usize>>,
    textures: &mut Vec<DecodedGlbTexture>,
    total_tex_bytes: &mut usize,
) -> Option<usize> {
    let key = (tex.index(), color_space);
    if let Some(&cached) = tex_cache.get(&key) {
        return cached;
    }
    let is_webp = image_webp_flags
        .get(tex.source().index())
        .copied()
        .unwrap_or(false);
    let decoded =
        decode_embedded_texture(tex, color_space, is_webp, buffers, total_tex_bytes).map(|img| {
            let slot_idx = textures.len();
            textures.push(img);
            slot_idx
        });
    tex_cache.insert(key, decoded);
    decoded
}

fn triangulate_mode_indices(
    mode: gltf::mesh::Mode,
    raw_indices: &[u32],
    flip_winding: bool,
) -> Option<Vec<u32>> {
    let mut tris = Vec::new();
    match mode {
        gltf::mesh::Mode::Triangles => {
            let (triples, _) = raw_indices.as_chunks::<3>();
            tris.reserve(triples.len() * 3);
            for &[a, b, c] in triples {
                if flip_winding {
                    tris.extend_from_slice(&[a, c, b]);
                } else {
                    tris.extend_from_slice(&[a, b, c]);
                }
            }
        }
        gltf::mesh::Mode::TriangleStrip => {
            if raw_indices.len() >= 3 {
                tris.reserve((raw_indices.len() - 2) * 3);
                for (k, win) in raw_indices.windows(3).enumerate() {
                    let (a, b, c) = if k % 2 == 0 {
                        (win[0], win[1], win[2])
                    } else {
                        (win[1], win[0], win[2])
                    };
                    if flip_winding {
                        tris.extend_from_slice(&[a, c, b]);
                    } else {
                        tris.extend_from_slice(&[a, b, c]);
                    }
                }
            }
        }
        gltf::mesh::Mode::TriangleFan => {
            if raw_indices.len() >= 3 {
                let root = raw_indices[0];
                tris.reserve((raw_indices.len() - 2) * 3);
                for pair in raw_indices[1..].windows(2) {
                    if flip_winding {
                        tris.extend_from_slice(&[root, pair[1], pair[0]]);
                    } else {
                        tris.extend_from_slice(&[root, pair[0], pair[1]]);
                    }
                }
            }
        }
        _ => return None,
    }
    Some(tris)
}

#[allow(clippy::too_many_arguments)]
fn extract_mesh_at_transform(
    mesh: &gltf::Mesh<'_>,
    world_mat: [f32; 16],
    buffers: &[Option<Vec<u8>>],
    raw_materials: &[RawMaterialProps],
    image_webp_flags: &[bool],
    tex_cache: &mut HashMap<(usize, GlbTextureColorSpace), Option<usize>>,
    textures: &mut Vec<DecodedGlbTexture>,
    total_tex_bytes: &mut usize,
    out_vertices: &mut Vec<f32>,
    out_indices: &mut Vec<u32>,
    out_primitives: &mut Vec<GlbPrimitiveDraw3d>,
) -> Result<(), GlbLoadError> {
    if !is_finite_mat4(&world_mat) {
        return Err(GlbLoadError::MalformedBinary(
            "non-finite node transform matrix".to_string(),
        ));
    }
    let det = mat4_upper3x3_determinant(world_mat);
    if det.abs() <= 1e-10 {
        // Zero-scale collapsed node contributes no visible triangles.
        return Ok(());
    }
    let flip_winding = det < 0.0;
    let nrm_mat = normal_mat3_from_mat4(world_mat);

    for prim in mesh.primitives() {
        let Some(pos_acc) = prim.get(&gltf::Semantic::Positions) else {
            // Compressed-only primitive without uncompressed POSITION attribute; skip safely.
            continue;
        };
        let pos_count = pos_acc.count();
        if pos_count == 0 {
            continue;
        }

        let vert_count_now = out_vertices.len() / GLB_VERTEX_FLOATS;
        if pos_count > MAX_GLB_VERTICES
            || vert_count_now.saturating_add(pos_count) > MAX_GLB_VERTICES
        {
            return Err(GlbLoadError::VertexBudgetExceeded {
                vertices: vert_count_now.saturating_add(pos_count),
                indices: out_indices.len(),
            });
        }

        let idx_acc = prim.indices();
        let raw_idx_count = idx_acc.as_ref().map_or(pos_count, gltf::Accessor::count);
        let expanded_idx_count = match prim.mode() {
            gltf::mesh::Mode::Triangles => (raw_idx_count / 3).saturating_mul(3),
            gltf::mesh::Mode::TriangleStrip | gltf::mesh::Mode::TriangleFan => {
                if raw_idx_count >= 3 {
                    (raw_idx_count - 2).saturating_mul(3)
                } else {
                    0
                }
            }
            _ => continue,
        };
        if raw_idx_count > MAX_GLB_INDICES.saturating_add(2)
            || expanded_idx_count > MAX_GLB_INDICES
            || out_indices.len().saturating_add(expanded_idx_count) > MAX_GLB_INDICES
        {
            return Err(GlbLoadError::VertexBudgetExceeded {
                vertices: vert_count_now.saturating_add(pos_count),
                indices: out_indices
                    .len()
                    .saturating_add(expanded_idx_count.max(raw_idx_count)),
            });
        }

        let nrm_acc = prim.get(&gltf::Semantic::Normals);
        let uv_acc = prim.get(&gltf::Semantic::TexCoords(0));
        let col_acc = prim.get(&gltf::Semantic::Colors(0));
        for attr_acc in [&nrm_acc, &uv_acc, &col_acc].into_iter().flatten() {
            if attr_acc.count() > MAX_GLB_VERTICES {
                return Err(GlbLoadError::VertexBudgetExceeded {
                    vertices: vert_count_now.saturating_add(attr_acc.count()),
                    indices: out_indices.len(),
                });
            }
        }

        validate_accessor_bounds(&pos_acc, buffers)?;
        if let Some(ref acc) = nrm_acc {
            validate_accessor_bounds(acc, buffers)?;
        }
        if let Some(ref acc) = uv_acc {
            validate_accessor_bounds(acc, buffers)?;
        }
        if let Some(ref acc) = col_acc {
            validate_accessor_bounds(acc, buffers)?;
        }
        if let Some(ref acc) = idx_acc {
            validate_accessor_bounds(acc, buffers)?;
        }

        let reader =
            prim.reader(|buffer| buffers.get(buffer.index()).and_then(|opt| opt.as_deref()));

        let Some(pos_iter) = reader.read_positions() else {
            continue;
        };
        let local_positions: Vec<[f32; 3]> = pos_iter.collect();
        if local_positions.is_empty() {
            continue;
        }

        let mut world_positions = Vec::with_capacity(local_positions.len());
        for p in local_positions {
            if !p[0].is_finite() || !p[1].is_finite() || !p[2].is_finite() {
                return Err(GlbLoadError::MalformedBinary(
                    "non-finite vertex position in .glb primitive".to_string(),
                ));
            }
            world_positions.push(mat4_transform_point3(world_mat, p));
        }

        let raw_indices: Vec<u32> = match reader.read_indices() {
            Some(iter) => iter.into_u32().collect(),
            None => (0..(world_positions.len() as u32)).collect(),
        };
        let v_limit = world_positions.len() as u32;
        if raw_indices.iter().any(|&idx| idx >= v_limit) {
            return Err(GlbLoadError::MalformedBinary(format!(
                "primitive triangle index exceeds vertex count ({v_limit})"
            )));
        }

        let Some(tri_local_indices) =
            triangulate_mode_indices(prim.mode(), &raw_indices, flip_winding)
        else {
            continue;
        };
        if tri_local_indices.is_empty() {
            continue;
        }
        if out_indices.len().saturating_add(tri_local_indices.len()) > MAX_GLB_INDICES {
            return Err(GlbLoadError::VertexBudgetExceeded {
                vertices: vert_count_now + world_positions.len(),
                indices: out_indices.len().saturating_add(tri_local_indices.len()),
            });
        }

        let world_normals: Vec<[f32; 3]> = if nrm_acc
            .as_ref()
            .is_some_and(|a| a.count() == world_positions.len())
        {
            match reader.read_normals() {
                Some(n_iter) => {
                    let collected: Vec<[f32; 3]> = n_iter
                        .map(|n| {
                            if n[0].is_finite() && n[1].is_finite() && n[2].is_finite() {
                                normalize3(mat3_mul_vec3(nrm_mat, n))
                            } else {
                                [0.0, 1.0, 0.0]
                            }
                        })
                        .collect();
                    if collected.len() == world_positions.len() {
                        collected
                    } else {
                        compute_smooth_normals(&world_positions, &tri_local_indices)
                    }
                }
                None => compute_smooth_normals(&world_positions, &tri_local_indices),
            }
        } else {
            compute_smooth_normals(&world_positions, &tri_local_indices)
        };

        let uvs: Vec<[f32; 2]> = if uv_acc
            .as_ref()
            .is_some_and(|a| a.count() == world_positions.len())
        {
            match reader.read_tex_coords(0) {
                Some(uv_iter) => {
                    let collected: Vec<[f32; 2]> = uv_iter
                        .into_f32()
                        .map(|uv| {
                            [
                                if uv[0].is_finite() { uv[0] } else { 0.0 },
                                if uv[1].is_finite() { uv[1] } else { 0.0 },
                            ]
                        })
                        .collect();
                    if collected.len() == world_positions.len() {
                        collected
                    } else {
                        vec![[0.0, 0.0]; world_positions.len()]
                    }
                }
                None => vec![[0.0, 0.0]; world_positions.len()],
            }
        } else {
            vec![[0.0, 0.0]; world_positions.len()]
        };

        let colors: Vec<[f32; 4]> = if col_acc
            .as_ref()
            .is_some_and(|a| a.count() == world_positions.len())
        {
            match reader.read_colors(0) {
                Some(col_iter) => {
                    let collected: Vec<[f32; 4]> = col_iter
                        .into_rgba_f32()
                        .map(|c| {
                            [
                                if c[0].is_finite() {
                                    c[0].clamp(0.0, 1.0)
                                } else {
                                    1.0
                                },
                                if c[1].is_finite() {
                                    c[1].clamp(0.0, 1.0)
                                } else {
                                    1.0
                                },
                                if c[2].is_finite() {
                                    c[2].clamp(0.0, 1.0)
                                } else {
                                    1.0
                                },
                                if c[3].is_finite() {
                                    c[3].clamp(0.0, 1.0)
                                } else {
                                    1.0
                                },
                            ]
                        })
                        .collect();
                    if collected.len() == world_positions.len() {
                        collected
                    } else {
                        vec![[1.0, 1.0, 1.0, 1.0]; world_positions.len()]
                    }
                }
                None => vec![[1.0, 1.0, 1.0, 1.0]; world_positions.len()],
            }
        } else {
            vec![[1.0, 1.0, 1.0, 1.0]; world_positions.len()]
        };

        let base_vertex = (out_vertices.len() / GLB_VERTEX_FLOATS) as u32;
        for (((p, n), uv), col) in world_positions
            .iter()
            .zip(world_normals.iter())
            .zip(uvs.iter())
            .zip(colors.iter())
        {
            out_vertices.extend_from_slice(&[
                p[0], p[1], p[2], n[0], n[1], n[2], uv[0], uv[1], col[0], col[1], col[2], col[3],
            ]);
        }

        let first_index = out_indices.len() as u32;
        let (tri_chunks, _) = tri_local_indices.as_chunks::<3>();
        for &[i0, i1, i2] in tri_chunks {
            if i0 != i1 && i1 != i2 && i0 != i2 {
                out_indices.extend_from_slice(&[
                    base_vertex + i0,
                    base_vertex + i1,
                    base_vertex + i2,
                ]);
            }
        }
        let added_indices = (out_indices.len() as u32).saturating_sub(first_index);
        if added_indices == 0 {
            continue;
        }

        let mat = prim.material();
        let pbr = mat.pbr_metallic_roughness();
        let mat_props = mat
            .index()
            .and_then(|idx| raw_materials.get(idx).copied())
            .unwrap_or_default();

        let base_color_texture = pbr.base_color_texture().and_then(|info| {
            resolve_gltf_texture(
                &info.texture(),
                GlbTextureColorSpace::Srgb,
                buffers,
                image_webp_flags,
                tex_cache,
                textures,
                total_tex_bytes,
            )
        });
        let metallic_roughness_texture = pbr.metallic_roughness_texture().and_then(|info| {
            resolve_gltf_texture(
                &info.texture(),
                GlbTextureColorSpace::Linear,
                buffers,
                image_webp_flags,
                tex_cache,
                textures,
                total_tex_bytes,
            )
        });
        let emissive_texture = mat.emissive_texture().and_then(|info| {
            resolve_gltf_texture(
                &info.texture(),
                GlbTextureColorSpace::Srgb,
                buffers,
                image_webp_flags,
                tex_cache,
                textures,
                total_tex_bytes,
            )
        });

        let alpha_mode = match mat.alpha_mode() {
            gltf::material::AlphaMode::Opaque => GlbAlphaMode::Opaque,
            gltf::material::AlphaMode::Mask => GlbAlphaMode::Mask {
                cutoff: mat_props.alpha_cutoff,
            },
            gltf::material::AlphaMode::Blend => GlbAlphaMode::Blend,
        };

        out_primitives.push(GlbPrimitiveDraw3d {
            first_index,
            index_count: added_indices as i32,
            base_color_factor: mat_props.base_color_factor,
            base_color_texture,
            metallic_factor: mat_props.metallic_factor,
            roughness_factor: mat_props.roughness_factor,
            metallic_roughness_texture,
            emissive_factor: mat_props.emissive_factor,
            emissive_texture,
            alpha_mode,
            double_sided: mat_props.double_sided,
            unlit: mat_props.unlit,
            center: [0.0, 0.0, 0.0],
        });
    }

    Ok(())
}

fn compute_smooth_normals(positions: &[[f32; 3]], tri_indices: &[u32]) -> Vec<[f32; 3]> {
    let mut accum = vec![[0.0_f32; 3]; positions.len()];
    let (tris, _) = tri_indices.as_chunks::<3>();
    for &[i0, i1, i2] in tris {
        let p0 = positions[i0 as usize];
        let p1 = positions[i1 as usize];
        let p2 = positions[i2 as usize];
        let face_n = cross3(sub3(p1, p0), sub3(p2, p0));
        if length3(face_n) > 1e-10 {
            accum[i0 as usize] = add3(accum[i0 as usize], face_n);
            accum[i1 as usize] = add3(accum[i1 as usize], face_n);
            accum[i2 as usize] = add3(accum[i2 as usize], face_n);
        }
    }
    accum.into_iter().map(normalize3).collect()
}

#[allow(clippy::too_many_arguments)]
fn traverse_node_hierarchy(
    node: &gltf::Node<'_>,
    parent_mat: [f32; 16],
    depth: usize,
    remaining_visits: &mut usize,
    ancestors: &mut Vec<usize>,
    buffers: &[Option<Vec<u8>>],
    raw_materials: &[RawMaterialProps],
    image_webp_flags: &[bool],
    tex_cache: &mut HashMap<(usize, GlbTextureColorSpace), Option<usize>>,
    textures: &mut Vec<DecodedGlbTexture>,
    total_tex_bytes: &mut usize,
    out_vertices: &mut Vec<f32>,
    out_indices: &mut Vec<u32>,
    out_primitives: &mut Vec<GlbPrimitiveDraw3d>,
) -> Result<(), GlbLoadError> {
    if *remaining_visits == 0 {
        return Err(GlbLoadError::MalformedBinary(format!(
            "scene node traversal exceeded safety budget ({MAX_GLB_NODE_VISITS} node visits)"
        )));
    }
    *remaining_visits -= 1;

    if depth > 64 {
        return Err(GlbLoadError::MalformedBinary(
            "scene node hierarchy exceeds maximum depth (64)".to_string(),
        ));
    }
    if ancestors.contains(&node.index()) {
        return Err(GlbLoadError::MalformedBinary(
            "cyclic node hierarchy detected in .glb".to_string(),
        ));
    }

    let local_mat = gltf_mat4_to_col_major(node.transform().matrix());
    let world_mat = mat4_mul(parent_mat, local_mat);

    if let Some(mesh) = node.mesh() {
        extract_mesh_at_transform(
            &mesh,
            world_mat,
            buffers,
            raw_materials,
            image_webp_flags,
            tex_cache,
            textures,
            total_tex_bytes,
            out_vertices,
            out_indices,
            out_primitives,
        )?;
    }

    ancestors.push(node.index());
    for child in node.children() {
        traverse_node_hierarchy(
            &child,
            world_mat,
            depth + 1,
            remaining_visits,
            ancestors,
            buffers,
            raw_materials,
            image_webp_flags,
            tex_cache,
            textures,
            total_tex_bytes,
            out_vertices,
            out_indices,
            out_primitives,
        )?;
    }
    ancestors.pop();
    Ok(())
}

/// Parse, validate, flatten, and auto-normalize a rigid `.glb` binary payload for `slot`
/// (`headTop`, `face`, or `neck`).
///
/// Enforces `bytes.len() <= 12 MiB` and `glTF` v2 magic before touching `gltf`, never panics
/// on truncated or corrupted files, ignores skeletal skinning (`JOINTS_0`/`WEIGHTS_0`), rejects
/// unsupported required geometry-compression extensions (`KHR_draco_mesh_compression`,
/// `EXT_meshopt_compression`), and normalizes dimensions & pivot to [`slot_target_extent`].
pub fn load_rigid_glb_for_slot(
    bytes: &[u8],
    slot: WardrobeSlot,
) -> Result<LoadedGlbAccessory, GlbLoadError> {
    if bytes.len() > MAX_GLB_PAYLOAD_BYTES {
        return Err(GlbLoadError::PayloadTooLarge {
            size: bytes.len(),
            max: MAX_GLB_PAYLOAD_BYTES,
        });
    }
    if bytes.len() < 12 || bytes[0..4] != GLB_MAGIC {
        return Err(GlbLoadError::InvalidMagic);
    }
    let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if version != 2 {
        return Err(GlbLoadError::UnsupportedVersion(version));
    }
    let declared_len = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    if declared_len < 20 || declared_len > bytes.len() {
        return Err(GlbLoadError::MalformedBinary(format!(
            "invalid declared GLB byte length ({declared_len} vs {} actual bytes)",
            bytes.len()
        )));
    }

    let glb_slice = &bytes[..declared_len];
    let glb_header = gltf::Glb::from_slice(glb_slice)
        .map_err(|err| GlbLoadError::MalformedBinary(err.to_string()))?;

    let mut json_val: serde_json::Value = serde_json::from_slice(&glb_header.json)
        .map_err(|err| GlbLoadError::MalformedBinary(err.to_string()))?;
    let mut strip_validated_unlit_req = false;
    if let Some(req_arr) = json_val
        .get("extensionsRequired")
        .and_then(serde_json::Value::as_array)
    {
        for ext_val in req_arr {
            let Some(ext) = ext_val.as_str() else {
                return Err(GlbLoadError::MalformedBinary(
                    "non-string entry in extensionsRequired".to_string(),
                ));
            };
            if !is_supported_required_extension(ext) {
                return Err(GlbLoadError::UnsupportedRequiredExtension(ext.to_string()));
            }
            strip_validated_unlit_req = true;
        }
    }

    let (raw_materials, image_webp_flags, json_sanitized) =
        sanitize_and_extract_json_materials_and_webp(&mut json_val);

    let (document, mut blob) = if strip_validated_unlit_req || json_sanitized {
        if strip_validated_unlit_req {
            if let Some(obj) = json_val.as_object_mut() {
                obj.remove("extensionsRequired");
            }
        }
        let root: gltf::json::Root = serde_json::from_value(json_val)
            .map_err(|err| GlbLoadError::MalformedBinary(err.to_string()))?;
        let doc = gltf::Document::from_json(root)
            .map_err(|err| GlbLoadError::MalformedBinary(err.to_string()))?;
        (doc, glb_header.bin.map(std::borrow::Cow::into_owned))
    } else {
        let parsed = gltf::Gltf::from_slice(glb_slice)
            .map_err(|err| GlbLoadError::MalformedBinary(err.to_string()))?;
        (parsed.document, parsed.blob)
    };

    for ext in document.extensions_required() {
        if !is_supported_required_extension(ext) {
            return Err(GlbLoadError::UnsupportedRequiredExtension(ext.to_string()));
        }
    }

    let mut buffers: Vec<Option<Vec<u8>>> = Vec::with_capacity(document.buffers().len());
    let mut remaining_uri_bytes = MAX_GLB_PAYLOAD_BYTES;
    for buf in document.buffers() {
        let resolved = match buf.source() {
            gltf::buffer::Source::Bin => {
                if buf.index() != 0 {
                    return Err(GlbLoadError::MalformedBinary(format!(
                        "glTF buffer {} illegally references GLB BIN chunk (only buffer 0 may use BIN)",
                        buf.index()
                    )));
                }
                blob.take()
            }
            gltf::buffer::Source::Uri(uri) => {
                let trimmed = uri.trim();
                if trimmed
                    .get(..5)
                    .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
                {
                    decode_base64_bounded(trimmed, remaining_uri_bytes)
                        .ok()
                        .inspect(|decoded| {
                            remaining_uri_bytes = remaining_uri_bytes.saturating_sub(decoded.len());
                        })
                } else {
                    None
                }
            }
        };
        buffers.push(resolved);
    }

    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    let mut primitives = Vec::new();
    let mut textures = Vec::new();
    let mut tex_cache: HashMap<(usize, GlbTextureColorSpace), Option<usize>> = HashMap::new();
    let mut total_tex_bytes = 0_usize;
    let mut ancestors = Vec::with_capacity(16);
    let mut remaining_visits = MAX_GLB_NODE_VISITS;

    if let Some(scene) = document
        .default_scene()
        .or_else(|| document.scenes().next())
    {
        for root_node in scene.nodes() {
            traverse_node_hierarchy(
                &root_node,
                mat4_identity(),
                0,
                &mut remaining_visits,
                &mut ancestors,
                &buffers,
                &raw_materials,
                &image_webp_flags,
                &mut tex_cache,
                &mut textures,
                &mut total_tex_bytes,
                &mut vertices,
                &mut indices,
                &mut primitives,
            )?;
        }
    } else if document.nodes().len() > 0 {
        let mut is_child = vec![false; document.nodes().len()];
        for n in document.nodes() {
            for c in n.children() {
                if let Some(flag) = is_child.get_mut(c.index()) {
                    *flag = true;
                }
            }
        }
        for n in document.nodes() {
            if !is_child.get(n.index()).copied().unwrap_or(false) {
                traverse_node_hierarchy(
                    &n,
                    mat4_identity(),
                    0,
                    &mut remaining_visits,
                    &mut ancestors,
                    &buffers,
                    &raw_materials,
                    &image_webp_flags,
                    &mut tex_cache,
                    &mut textures,
                    &mut total_tex_bytes,
                    &mut vertices,
                    &mut indices,
                    &mut primitives,
                )?;
            }
        }
    } else {
        for mesh in document.meshes() {
            extract_mesh_at_transform(
                &mesh,
                mat4_identity(),
                &buffers,
                &raw_materials,
                &image_webp_flags,
                &mut tex_cache,
                &mut textures,
                &mut total_tex_bytes,
                &mut vertices,
                &mut indices,
                &mut primitives,
            )?;
        }
    }

    if vertices.is_empty() || indices.is_empty() || primitives.is_empty() {
        return Err(GlbLoadError::EmptyMesh);
    }

    // Compute world-space AABB and auto-normalize to official slot target dimensions & anchor pivot
    let mut min_pt = [f32::INFINITY; 3];
    let mut max_pt = [f32::NEG_INFINITY; 3];
    let (vert_chunks, _) = vertices.as_chunks_mut::<GLB_VERTEX_FLOATS>();
    for v in vert_chunks.iter() {
        for axis in 0..3 {
            min_pt[axis] = min_pt[axis].min(v[axis]);
            max_pt[axis] = max_pt[axis].max(v[axis]);
        }
    }

    let size = [
        max_pt[0] - min_pt[0],
        max_pt[1] - min_pt[1],
        max_pt[2] - min_pt[2],
    ];
    let max_dim = size[0].max(size[1]).max(size[2]);
    if !max_dim.is_finite() || max_dim <= 1e-6 {
        return Err(GlbLoadError::EmptyMesh);
    }

    let target_extent = slot_target_extent(slot);
    let norm_scale = target_extent / max_dim;
    let center = [
        (min_pt[0] + max_pt[0]) * 0.5,
        (min_pt[1] + max_pt[1]) * 0.5,
        (min_pt[2] + max_pt[2]) * 0.5,
    ];
    let pivot_y = match slot {
        WardrobeSlot::HeadTop => min_pt[1],
        WardrobeSlot::Face | WardrobeSlot::Neck => center[1],
    };

    let mut norm_min = [f32::INFINITY; 3];
    let mut norm_max = [f32::NEG_INFINITY; 3];
    for v in vert_chunks.iter_mut() {
        v[0] = (v[0] - center[0]) * norm_scale;
        v[1] = (v[1] - pivot_y) * norm_scale;
        v[2] = (v[2] - center[2]) * norm_scale;
        for axis in 0..3 {
            norm_min[axis] = norm_min[axis].min(v[axis]);
            norm_max[axis] = norm_max[axis].max(v[axis]);
        }
    }

    for prim in &mut primitives {
        let start = prim.first_index as usize;
        let end = start
            .saturating_add(prim.index_count.max(0) as usize)
            .min(indices.len());
        let mut p_min = [f32::INFINITY; 3];
        let mut p_max = [f32::NEG_INFINITY; 3];
        for &v_idx in &indices[start..end] {
            if let Some(v) = vert_chunks.get(v_idx as usize) {
                for axis in 0..3 {
                    p_min[axis] = p_min[axis].min(v[axis]);
                    p_max[axis] = p_max[axis].max(v[axis]);
                }
            }
        }
        prim.center = if p_min[0].is_finite() {
            [
                (p_min[0] + p_max[0]) * 0.5,
                (p_min[1] + p_max[1]) * 0.5,
                (p_min[2] + p_max[2]) * 0.5,
            ]
        } else {
            [0.0, 0.0, 0.0]
        };
    }

    Ok(LoadedGlbAccessory {
        slot,
        vertices,
        indices,
        primitives,
        textures,
        raw_bounds: (min_pt, max_pt),
        normalized_bounds: (norm_min, norm_max),
        normalization_scale: norm_scale,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::egl3d::cat_mesh::cat_anchors_from_pose;
    use crate::egl3d::mesh::mat4_transform_point3;
    use image::{ImageBuffer, Rgba};
    use serde_json::json;
    use std::io::Cursor;

    fn pack_glb_chunks(json_val: &serde_json::Value, bin_payload: &[u8]) -> Vec<u8> {
        let mut json_bytes = serde_json::to_vec(json_val).expect("serialize glTF JSON");
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
        let mut bin_bytes = bin_payload.to_vec();
        while !bin_bytes.len().is_multiple_of(4) {
            bin_bytes.push(0);
        }

        let bin_chunk_total = if bin_bytes.is_empty() {
            0
        } else {
            8 + bin_bytes.len()
        };
        let total_len = (12 + 8 + json_bytes.len() + bin_chunk_total) as u32;

        let mut glb = Vec::with_capacity(total_len as usize);
        glb.extend_from_slice(&GLB_MAGIC);
        glb.extend_from_slice(&2_u32.to_le_bytes());
        glb.extend_from_slice(&total_len.to_le_bytes());

        glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        glb.extend_from_slice(b"JSON");
        glb.extend_from_slice(&json_bytes);

        if !bin_bytes.is_empty() {
            glb.extend_from_slice(&(bin_bytes.len() as u32).to_le_bytes());
            glb.extend_from_slice(b"BIN\0");
            glb.extend_from_slice(&bin_bytes);
        }
        glb
    }

    /// Build a real minimal valid rigid `.glb` in memory containing a 4-vertex pyramid/wedge
    /// (`width = 4.0`, `height = 2.0`, `depth = 1.0`) under a parent node with `[10, 5, -3]` translation,
    /// complete with normals, UVs, indices, PBR `baseColorFactor`, dummy skinning `JOINTS_0`/`WEIGHTS_0`
    /// attributes (proving skinning is safely ignored!), and an embedded 2x2 PNG `baseColorTexture`!
    fn build_valid_textured_rigid_glb(include_normals: bool) -> Vec<u8> {
        let positions: [[f32; 3]; 4] = [
            [-2.0, 1.0, -0.5],
            [2.0, 1.0, -0.5],
            [0.0, 3.0, 0.5],
            [0.0, 1.0, 0.5],
        ];
        let normals: [[f32; 3]; 4] = [
            [0.0, 0.0, 1.0],
            [0.0, 0.0, 1.0],
            [0.0, 1.0, 0.0],
            [0.0, -1.0, 0.0],
        ];
        let uvs: [[f32; 2]; 4] = [[0.0, 0.0], [1.0, 0.0], [0.5, 1.0], [0.5, 0.5]];
        let joints: [[u8; 4]; 4] = [[0, 0, 0, 0]; 4];
        let weights: [[f32; 4]; 4] = [[1.0, 0.0, 0.0, 0.0]; 4];
        let indices: [u16; 6] = [0, 1, 2, 0, 2, 3];

        // Encode a real 2x2 RGBA8 PNG into memory
        let img: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::from_fn(2, 2, |x, y| {
            if (x + y) % 2 == 0 {
                Rgba([240, 190, 64, 255])
            } else {
                Rgba([120, 80, 220, 255])
            }
        });
        let mut png_bytes = Vec::new();
        img.write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
            .expect("encode 2x2 PNG");

        let mut bin = Vec::new();
        let pos_off = bin.len();
        for p in positions {
            for f in p {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        let pos_len = bin.len() - pos_off;

        let nrm_off = bin.len();
        for n in normals {
            for f in n {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        let nrm_len = bin.len() - nrm_off;

        let uv_off = bin.len();
        for uv in uvs {
            for f in uv {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        let uv_len = bin.len() - uv_off;

        let jnt_off = bin.len();
        for j in joints {
            bin.extend_from_slice(&j);
        }
        let jnt_len = bin.len() - jnt_off;

        let wgt_off = bin.len();
        for w in weights {
            for f in w {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        let wgt_len = bin.len() - wgt_off;

        let idx_off = bin.len();
        for idx in indices {
            bin.extend_from_slice(&idx.to_le_bytes());
        }
        let idx_len = bin.len() - idx_off;
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }

        let png_off = bin.len();
        bin.extend_from_slice(&png_bytes);
        let png_len = png_bytes.len();

        let mut attrs = serde_json::Map::new();
        attrs.insert("POSITION".to_string(), json!(0));
        if include_normals {
            attrs.insert("NORMAL".to_string(), json!(1));
        }
        attrs.insert("TEXCOORD_0".to_string(), json!(2));
        attrs.insert("JOINTS_0".to_string(), json!(3));
        attrs.insert("WEIGHTS_0".to_string(), json!(4));

        let doc = json!({
            "asset": { "version": "2.0", "generator": "kurocat-test" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [
                {
                    "name": "RootOffset",
                    "translation": [10.0, 5.0, -3.0],
                    "children": [1]
                },
                {
                    "name": "CrownMeshNode",
                    "scale": [2.0, 2.0, 2.0],
                    "mesh": 0
                }
            ],
            "meshes": [{
                "name": "Crown",
                "primitives": [{
                    "attributes": attrs,
                    "indices": 5,
                    "material": 0,
                    "mode": 4
                }]
            }],
            "materials": [{
                "name": "GoldMat",
                "pbrMetallicRoughness": {
                    "baseColorFactor": [0.95, 0.80, 0.25, 1.0],
                    "baseColorTexture": { "index": 0 }
                },
                "alphaMode": "OPAQUE"
            }],
            "textures": [{ "sampler": 0, "source": 0 }],
            "samplers": [{ "wrapS": 33071, "wrapT": 10497, "magFilter": 9728 }],
            "images": [{ "bufferView": 6, "mimeType": "image/png" }],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": pos_off, "byteLength": pos_len, "target": 34962 },
                { "buffer": 0, "byteOffset": nrm_off, "byteLength": nrm_len, "target": 34962 },
                { "buffer": 0, "byteOffset": uv_off, "byteLength": uv_len, "target": 34962 },
                { "buffer": 0, "byteOffset": jnt_off, "byteLength": jnt_len, "target": 34962 },
                { "buffer": 0, "byteOffset": wgt_off, "byteLength": wgt_len, "target": 34962 },
                { "buffer": 0, "byteOffset": idx_off, "byteLength": idx_len, "target": 34963 },
                { "buffer": 0, "byteOffset": png_off, "byteLength": png_len }
            ],
            "accessors": [
                {
                    "bufferView": 0,
                    "componentType": 5126,
                    "count": 4,
                    "type": "VEC3",
                    "min": [-2.0, 1.0, -0.5],
                    "max": [2.0, 3.0, 0.5]
                },
                {
                    "bufferView": 1,
                    "componentType": 5126,
                    "count": 4,
                    "type": "VEC3"
                },
                {
                    "bufferView": 2,
                    "componentType": 5126,
                    "count": 4,
                    "type": "VEC2"
                },
                {
                    "bufferView": 3,
                    "componentType": 5121,
                    "count": 4,
                    "type": "VEC4"
                },
                {
                    "bufferView": 4,
                    "componentType": 5126,
                    "count": 4,
                    "type": "VEC4"
                },
                {
                    "bufferView": 5,
                    "componentType": 5123,
                    "count": 6,
                    "type": "SCALAR"
                }
            ]
        });

        pack_glb_chunks(&doc, &bin)
    }

    #[test]
    fn valid_rigid_glb_loads_textures_generates_normals_and_normalizes_to_all_three_slots() {
        let glb_with_normals = build_valid_textured_rigid_glb(true);
        let glb_auto_normals = build_valid_textured_rigid_glb(false);

        for slot in WardrobeSlot::ALL {
            let loaded =
                load_rigid_glb_for_slot(&glb_with_normals, slot).expect("load valid rigid .glb");
            assert_eq!(loaded.slot, slot);
            assert_eq!(loaded.vertex_count(), 4);
            assert_eq!(loaded.triangle_count(), 2);
            assert_eq!(loaded.primitives.len(), 1);
            assert!(loaded.has_opaque_primitives());
            assert!(!loaded.has_translucent_primitives());

            // Verify embedded 2x2 PNG baseColorTexture decoded cleanly
            assert_eq!(loaded.textures.len(), 1);
            assert_eq!(loaded.textures[0].width, 2);
            assert_eq!(loaded.textures[0].height, 2);
            assert_eq!(loaded.textures[0].rgba8.len(), 16);
            assert!(loaded.textures[0].wrap_s_clamp);
            assert!(!loaded.textures[0].wrap_t_clamp);
            assert!(loaded.textures[0].nearest_filter);
            assert_eq!(loaded.primitives[0].base_color_texture, Some(0));
            assert_eq!(
                loaded.primitives[0].base_color_factor,
                [0.95, 0.80, 0.25, 1.0]
            );

            // Verify node hierarchy transform (`translation [10, 5, -3]` + child `scale [2, 2, 2]`)
            // produced raw width = 8.0, height = 4.0, depth = 2.0, then auto-normalized to `slot_target_extent(slot)`!
            let (r_min, r_max) = loaded.raw_bounds;
            assert!(((r_max[0] - r_min[0]) - 8.0).abs() < 1e-4);
            assert!(((r_max[1] - r_min[1]) - 4.0).abs() < 1e-4);
            assert!(((r_max[2] - r_min[2]) - 2.0).abs() < 1e-4);

            let (n_min, n_max) = loaded.normalized_bounds;
            let norm_extents = [
                n_max[0] - n_min[0],
                n_max[1] - n_min[1],
                n_max[2] - n_min[2],
            ];
            let norm_max_dim = norm_extents[0].max(norm_extents[1]).max(norm_extents[2]);
            let expected_extent = slot_target_extent(slot);
            assert!(
                (norm_max_dim - expected_extent).abs() < 1e-4,
                "slot {slot:?}: expected normalized max extent {expected_extent}, got {norm_max_dim}"
            );

            // Verify pivot convention: `headTop` rests bottom at y = 0, while `face` & `neck` center y at 0
            assert!((n_min[0] + n_max[0]).abs() < 1e-4);
            assert!((n_min[2] + n_max[2]).abs() < 1e-4);
            match slot {
                WardrobeSlot::HeadTop => {
                    assert!(
                        n_min[1].abs() < 1e-4,
                        "expected HeadTop min_y == 0.0, got {}",
                        n_min[1]
                    );
                }
                WardrobeSlot::Face | WardrobeSlot::Neck => {
                    assert!(
                        (n_min[1] + n_max[1]).abs() < 1e-4,
                        "expected {slot:?} centered on Y, got [{}, {}]",
                        n_min[1],
                        n_max[1]
                    );
                }
            }
        }

        // Verify missing NORMAL attribute computes unit-length smooth vertex normals automatically
        let auto_nrm = load_rigid_glb_for_slot(&glb_auto_normals, WardrobeSlot::HeadTop)
            .expect("load .glb without NORMAL attribute");
        for v in auto_nrm.vertices.as_chunks::<GLB_VERTEX_FLOATS>().0 {
            let n_len = length3([v[3], v[4], v[5]]);
            assert!(
                (n_len - 1.0).abs() < 1e-4,
                "expected unit auto-computed normal, got length {n_len}"
            );
        }

        // Verify slot anchor model matrix tracks live `CatAnchors3d` and user `WardrobeTransform`
        let pose = CatPose::default();
        let anchors = cat_anchors_from_pose(&pose);
        let base_head = evaluate_glb_slot_model_matrix(
            WardrobeSlot::HeadTop,
            &anchors,
            WardrobeTransform::default(),
            None,
            &pose,
        );
        let shifted_head = evaluate_glb_slot_model_matrix(
            WardrobeSlot::HeadTop,
            &anchors,
            WardrobeTransform::new(0.5, 0.25, 1.4),
            None,
            &pose,
        );
        let p_base = mat4_transform_point3(base_head, [0.0, 0.0, 0.0]);
        let p_shift = mat4_transform_point3(shifted_head, [0.0, 0.0, 0.0]);
        assert!(p_shift[0] > p_base[0] + 0.15);
        assert!(p_shift[1] > p_base[1] + 0.08);
    }

    #[test]
    fn rejects_oversized_bad_magic_truncated_malformed_and_draco_glb_without_panicking() {
        // 1. > 12 MiB payload fails before touching gltf
        let oversized = vec![0_u8; MAX_GLB_PAYLOAD_BYTES + 64];
        assert!(matches!(
            load_rigid_glb_for_slot(&oversized, WardrobeSlot::HeadTop),
            Err(GlbLoadError::PayloadTooLarge { .. })
        ));

        // 2. Bad magic bytes & too-short slices fail cleanly
        assert!(matches!(
            load_rigid_glb_for_slot(b"short", WardrobeSlot::Face),
            Err(GlbLoadError::InvalidMagic)
        ));
        assert!(matches!(
            load_rigid_glb_for_slot(b"NOT_GLTF_BINARY_DATA", WardrobeSlot::Face),
            Err(GlbLoadError::InvalidMagic)
        ));

        // 3. Unsupported GLB version (v1)
        let mut v1 = build_valid_textured_rigid_glb(true);
        v1[4..8].copy_from_slice(&1_u32.to_le_bytes());
        assert!(matches!(
            load_rigid_glb_for_slot(&v1, WardrobeSlot::Neck),
            Err(GlbLoadError::UnsupportedVersion(1))
        ));

        // 4. Truncated binary at every prefix length fails cleanly without panicking
        let valid = build_valid_textured_rigid_glb(true);
        for cut in [12, 19, 24, valid.len() / 2, valid.len() - 4] {
            assert!(
                load_rigid_glb_for_slot(&valid[..cut], WardrobeSlot::HeadTop).is_err(),
                "expected truncated .glb ({cut} bytes) to return Err"
            );
        }

        // 5. Out-of-bounds bufferView byteLength inside valid GLB framing never panics
        let corrupt_view_doc = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0 }],
            "meshes": [{
                "primitives": [{ "attributes": { "POSITION": 0 } }]
            }],
            "buffers": [{ "byteLength": 12 }],
            "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": 99999 }],
            "accessors": [{
                "bufferView": 0,
                "componentType": 5126,
                "count": 3,
                "type": "VEC3"
            }]
        });
        let corrupt_view_glb = pack_glb_chunks(&corrupt_view_doc, &[0_u8; 12]);
        assert!(matches!(
            load_rigid_glb_for_slot(&corrupt_view_glb, WardrobeSlot::HeadTop),
            Err(GlbLoadError::MalformedBinary(_))
        ));

        // 6. Unsupported required Draco compression extension fails cleanly
        let draco_doc = json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": ["KHR_draco_mesh_compression"],
            "extensionsRequired": ["KHR_draco_mesh_compression"],
            "scenes": [{ "nodes": [] }]
        });
        let draco_glb = pack_glb_chunks(&draco_doc, &[]);
        assert!(matches!(
            load_rigid_glb_for_slot(&draco_glb, WardrobeSlot::Face),
            Err(GlbLoadError::UnsupportedRequiredExtension(ext)) if ext == "KHR_draco_mesh_compression"
        ));

        // 7. Scene with zero meshes returns EmptyMesh
        let empty_doc = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [] }]
        });
        let empty_glb = pack_glb_chunks(&empty_doc, &[]);
        assert!(matches!(
            load_rigid_glb_for_slot(&empty_glb, WardrobeSlot::Neck),
            Err(GlbLoadError::EmptyMesh)
        ));
    }

    #[test]
    fn rejects_viewless_accessor_bombs_diamond_dag_multi_bin_and_png_bombs_and_supports_unlit() {
        // Real glTF 2.0 viewless sparse-accessor OOM bomb:
        // Only 52 bytes of BIN data (3 valid triangle vertices + 1 sparse u8 index + 1 sparse VEC3/SCALAR value),
        // yet `accessor.bufferView` is omitted and `accessor.count = 100_000_000` (passes 100% of glTF 2.0
        // schema & `sparse` byte-bounds validation, and would yield 100M elements on `.collect()`)!
        let mut tri_and_sparse_bin = Vec::with_capacity(52);
        for f in [0.0_f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
            tri_and_sparse_bin.extend_from_slice(&f.to_le_bytes()); // 0..36: 3 valid VEC3 positions
        }
        tri_and_sparse_bin.extend_from_slice(&[0_u8, 0, 0, 0]); // 36..40: 1 sparse index (u8 = 0, padded)
        for f in [0.0_f32, 0.0, 1.0] {
            tri_and_sparse_bin.extend_from_slice(&f.to_le_bytes()); // 40..52: 1 sparse VEC3 / u32 value
        }

        let sparse_vec3 = json!({
            "count": 1,
            "indices": { "bufferView": 1, "componentType": 5121 },
            "values": { "bufferView": 2 }
        });
        let sparse_u32 = json!({
            "count": 1,
            "indices": { "bufferView": 1, "componentType": 5121 },
            "values": { "bufferView": 3 }
        });
        let bomb_views = json!([
            { "buffer": 0, "byteOffset": 0, "byteLength": 36 },
            { "buffer": 0, "byteOffset": 36, "byteLength": 4 },
            { "buffer": 0, "byteOffset": 40, "byteLength": 12 },
            { "buffer": 0, "byteOffset": 40, "byteLength": 4 }
        ]);

        // 1a. Huge viewless sparse POSITION accessor (`count = 100_000_000`) fails BEFORE `.collect()`
        let viewless_pos_doc = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0 }],
            "meshes": [{
                "primitives": [{ "attributes": { "POSITION": 0 } }]
            }],
            "buffers": [{ "byteLength": tri_and_sparse_bin.len() }],
            "bufferViews": bomb_views,
            "accessors": [{
                "componentType": 5126,
                "count": 100_000_000,
                "type": "VEC3",
                "min": [0.0, 0.0, 0.0],
                "max": [1.0, 1.0, 1.0],
                "sparse": sparse_vec3
            }]
        });
        let viewless_pos_glb = pack_glb_chunks(&viewless_pos_doc, &tri_and_sparse_bin);
        let res_pos = load_rigid_glb_for_slot(&viewless_pos_glb, WardrobeSlot::HeadTop);
        assert!(
            matches!(res_pos, Err(GlbLoadError::VertexBudgetExceeded { .. })),
            "expected VertexBudgetExceeded on viewless POSITION bomb, got {res_pos:?}"
        );

        // 1b. Small valid POSITION accessor + huge viewless sparse indices accessor (`count = 100_000_000`) fails BEFORE `.collect()`
        let viewless_idx_doc = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0 }],
            "meshes": [{
                "primitives": [{
                    "attributes": { "POSITION": 0 },
                    "indices": 1
                }]
            }],
            "buffers": [{ "byteLength": tri_and_sparse_bin.len() }],
            "bufferViews": bomb_views,
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0] },
                { "componentType": 5125, "count": 100_000_000, "type": "SCALAR", "sparse": sparse_u32 }
            ]
        });
        let viewless_idx_glb = pack_glb_chunks(&viewless_idx_doc, &tri_and_sparse_bin);
        let res_idx = load_rigid_glb_for_slot(&viewless_idx_glb, WardrobeSlot::HeadTop);
        assert!(
            matches!(res_idx, Err(GlbLoadError::VertexBudgetExceeded { .. })),
            "expected VertexBudgetExceeded on viewless indices bomb, got {res_idx:?}"
        );

        // 1c. `TriangleStrip` expansion (`600_000` strip indices -> `1_799_994 > MAX_GLB_INDICES`) fails BEFORE `.collect()`
        let strip_bomb_doc = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0 }],
            "meshes": [{
                "primitives": [{
                    "attributes": { "POSITION": 0 },
                    "indices": 1,
                    "mode": 5
                }]
            }],
            "buffers": [{ "byteLength": tri_and_sparse_bin.len() }],
            "bufferViews": bomb_views,
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0] },
                { "componentType": 5125, "count": 600_000, "type": "SCALAR", "sparse": sparse_u32 }
            ]
        });
        let strip_bomb_glb = pack_glb_chunks(&strip_bomb_doc, &tri_and_sparse_bin);
        let res_strip = load_rigid_glb_for_slot(&strip_bomb_glb, WardrobeSlot::Face);
        assert!(
            matches!(res_strip, Err(GlbLoadError::VertexBudgetExceeded { .. })),
            "expected VertexBudgetExceeded on TriangleStrip expansion bomb, got {res_strip:?}"
        );

        // 1d. Huge viewless sparse NORMAL attribute accessor (`count = 100_000_000`) fails BEFORE `.collect()`
        let viewless_nrm_doc = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0 }],
            "meshes": [{
                "primitives": [{
                    "attributes": { "POSITION": 0, "NORMAL": 1 }
                }]
            }],
            "buffers": [{ "byteLength": tri_and_sparse_bin.len() }],
            "bufferViews": bomb_views,
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0] },
                { "componentType": 5126, "count": 100_000_000, "type": "VEC3", "sparse": sparse_vec3 }
            ]
        });
        let viewless_nrm_glb = pack_glb_chunks(&viewless_nrm_doc, &tri_and_sparse_bin);
        let res_nrm = load_rigid_glb_for_slot(&viewless_nrm_glb, WardrobeSlot::Neck);
        assert!(
            matches!(res_nrm, Err(GlbLoadError::VertexBudgetExceeded { .. })),
            "expected VertexBudgetExceeded on viewless NORMAL bomb, got {res_nrm:?}"
        );
        let tri_bin: &[u8] = &tri_and_sparse_bin[..36];

        // 2. 32-level Diamond DAG (`node[i].children = [i+1, i+1]`, 2^32 = 4.29 billion leaf paths!)
        //    fails immediately once `MAX_GLB_NODE_VISITS` (4096) is reached without hanging CPU!
        let mut dag_nodes = Vec::with_capacity(33);
        for i in 0..32_usize {
            dag_nodes.push(json!({ "children": [i + 1, i + 1] }));
        }
        dag_nodes.push(json!({ "name": "Leaf" }));
        let dag_doc = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": dag_nodes
        });
        let dag_glb = pack_glb_chunks(&dag_doc, &[]);
        assert!(matches!(
            load_rigid_glb_for_slot(&dag_glb, WardrobeSlot::HeadTop),
            Err(GlbLoadError::MalformedBinary(_))
        ));

        // 3. Repeated `Source::Bin` on non-zero buffer index (`buffers[1]` without `uri`) fails cleanly
        let multi_bin_doc = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0 }],
            "meshes": [{
                "primitives": [{ "attributes": { "POSITION": 0 } }]
            }],
            "buffers": [{ "byteLength": 36 }, { "byteLength": 36 }],
            "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": 36 }],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0] }
            ]
        });
        let multi_bin_glb = pack_glb_chunks(&multi_bin_doc, tri_bin);
        assert!(matches!(
            load_rigid_glb_for_slot(&multi_bin_glb, WardrobeSlot::HeadTop),
            Err(GlbLoadError::MalformedBinary(_))
        ));

        // 4. Crafted PNG IHDR header claiming `65535 x 65535` pixels (~16 GiB RGBA) is rejected at header read
        let mut fake_png_bomb = Vec::new();
        fake_png_bomb.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        fake_png_bomb.extend_from_slice(&13_u32.to_be_bytes());
        fake_png_bomb.extend_from_slice(b"IHDR");
        fake_png_bomb.extend_from_slice(&65535_u32.to_be_bytes()); // width > MAX_GLB_TEXTURE_DIM
        fake_png_bomb.extend_from_slice(&65535_u32.to_be_bytes()); // height > MAX_GLB_TEXTURE_DIM
        fake_png_bomb.extend_from_slice(&[8, 6, 0, 0, 0]);
        fake_png_bomb.extend_from_slice(&0_u32.to_be_bytes()); // CRC (ignored by header dimension probe or fails cleanly)

        let mut bomb_bin = tri_bin.to_vec();
        let png_off = bomb_bin.len();
        bomb_bin.extend_from_slice(&fake_png_bomb);

        // 5. Also verify `KHR_materials_unlit` sets `prim.unlit = true`, while `extensionsRequired: ["KHR_texture_transform"]` is rejected!
        let unlit_doc = json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": ["KHR_materials_unlit"],
            "extensionsRequired": ["KHR_materials_unlit"],
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0 }],
            "meshes": [{
                "primitives": [{
                    "attributes": { "POSITION": 0 },
                    "material": 0
                }]
            }],
            "materials": [{
                "pbrMetallicRoughness": {
                    "baseColorFactor": [0.4, 0.8, 1.0, 1.0],
                    "baseColorTexture": { "index": 0 }
                },
                "extensions": { "KHR_materials_unlit": {} }
            }],
            "textures": [{ "source": 0 }],
            "images": [{ "bufferView": 1, "mimeType": "image/png" }],
            "buffers": [{ "byteLength": bomb_bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": 0, "byteLength": 36 },
                { "buffer": 0, "byteOffset": png_off, "byteLength": fake_png_bomb.len() }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0] }
            ]
        });
        let unlit_glb = pack_glb_chunks(&unlit_doc, &bomb_bin);
        let loaded_unlit =
            load_rigid_glb_for_slot(&unlit_glb, WardrobeSlot::HeadTop).expect("load unlit .glb");
        assert!(
            loaded_unlit.textures.is_empty(),
            "oversized PNG dimension bomb must be rejected without decoding"
        );
        assert_eq!(loaded_unlit.primitives.len(), 1);
        assert!(
            loaded_unlit.primitives[0].unlit,
            "KHR_materials_unlit must set prim.unlit = true"
        );

        let tex_xf_req_doc = json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": ["KHR_texture_transform"],
            "extensionsRequired": ["KHR_texture_transform"],
            "scenes": [{ "nodes": [] }]
        });
        let tex_xf_req_glb = pack_glb_chunks(&tex_xf_req_doc, &[]);
        assert!(matches!(
            load_rigid_glb_for_slot(&tex_xf_req_glb, WardrobeSlot::Face),
            Err(GlbLoadError::UnsupportedRequiredExtension(ext)) if ext == "KHR_texture_transform"
        ));
    }

    #[test]
    fn extracts_clamps_pbr_emissive_metallic_roughness_double_sided_webp_srgb_and_sorts_blend_back_to_front(
    ) {
        use crate::egl3d::mesh::build_camera_view_proj;
        use core::f32::consts::PI;

        // Encode 3 tiny embedded textures:
        // - image 0 (PNG, baseColorTexture -> Srgb)
        // - image 1 (PNG, metallicRoughnessTexture -> Linear)
        // - image 2 (WebP, emissiveTexture -> Srgb, also shared across primitive 0 & primitive 2!)
        let encode_img = |rgba: [u8; 4], fmt: ImageFormat| -> Vec<u8> {
            let img: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::from_pixel(2, 2, Rgba(rgba));
            let mut out = Vec::new();
            img.write_to(&mut Cursor::new(&mut out), fmt).unwrap();
            out
        };
        let png_base = encode_img([220, 180, 60, 255], ImageFormat::Png);
        let png_mr = encode_img([0, 80, 240, 255], ImageFormat::Png);
        let webp_emit = encode_img([60, 250, 210, 255], ImageFormat::WebP);

        // Build 4 primitives at distinct Z depths (`z = +0.6` front, `z = -0.6` back, `z = 0.0` mid-tie A & B):
        // - Prim 0: Opaque PBR metal (`doubleSided: false`, out-of-range factors clamped) at `z = 0.2`
        // - Prim 1: Blend front visor (`z = +0.6`, closer to camera)
        // - Prim 2: Blend back veil (`z = -0.6`, further from camera, `doubleSided: true`, shared WebP emissive)
        // - Prim 3 & Prim 4: Co-located Blend layers at `z = 0.0` (verifying deterministic tie-breaking by primitive index!)
        let make_tri = |z: f32| -> [[f32; 3]; 3] { [[-0.4, 0.0, z], [0.4, 0.0, z], [0.0, 0.6, z]] };
        let prim_tris = [
            make_tri(0.2),
            make_tri(0.6),
            make_tri(-0.6),
            make_tri(0.0),
            make_tri(0.0),
        ];
        let uvs: [[f32; 2]; 3] = [[0.0, 0.0], [1.0, 0.0], [0.5, 1.0]];

        let mut bin = Vec::new();
        let mut pos_views = Vec::new();
        for tri in &prim_tris {
            let off = bin.len();
            for p in tri {
                for f in *p {
                    bin.extend_from_slice(&f.to_le_bytes());
                }
            }
            pos_views.push((off, bin.len() - off));
        }
        let uv_off = bin.len();
        for uv in uvs {
            for f in uv {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        let uv_len = bin.len() - uv_off;

        let push_blob = |buf: &mut Vec<u8>, bytes: &[u8]| -> (usize, usize) {
            while !buf.len().is_multiple_of(4) {
                buf.push(0);
            }
            let off = buf.len();
            buf.extend_from_slice(bytes);
            (off, bytes.len())
        };
        let (img0_off, img0_len) = push_blob(&mut bin, &png_base);
        let (img1_off, img1_len) = push_blob(&mut bin, &png_mr);
        let (img2_off, img2_len) = push_blob(&mut bin, &webp_emit);

        let mut buffer_views = Vec::new();
        let mut accessors = Vec::new();
        for (i, &(off, len)) in pos_views.iter().enumerate() {
            let z = prim_tris[i][0][2];
            buffer_views.push(
                json!({ "buffer": 0, "byteOffset": off, "byteLength": len, "target": 34962 }),
            );
            accessors.push(json!({
                "bufferView": i,
                "componentType": 5126,
                "count": 3,
                "type": "VEC3",
                "min": [-0.4, 0.0, z],
                "max": [0.4, 0.6, z]
            }));
        }
        let uv_view_idx = buffer_views.len();
        buffer_views.push(
            json!({ "buffer": 0, "byteOffset": uv_off, "byteLength": uv_len, "target": 34962 }),
        );
        let uv_acc_idx = accessors.len();
        accessors.push(json!({
            "bufferView": uv_view_idx,
            "componentType": 5126,
            "count": 3,
            "type": "VEC2"
        }));

        let img0_view = buffer_views.len();
        buffer_views.push(json!({ "buffer": 0, "byteOffset": img0_off, "byteLength": img0_len }));
        let img1_view = buffer_views.len();
        buffer_views.push(json!({ "buffer": 0, "byteOffset": img1_off, "byteLength": img1_len }));
        let img2_view = buffer_views.len();
        buffer_views.push(json!({ "buffer": 0, "byteOffset": img2_off, "byteLength": img2_len }));

        let doc = json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": ["EXT_texture_webp", "KHR_materials_emissive_strength"],
            "extensionsRequired": ["EXT_texture_webp"],
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0 }],
            "meshes": [{
                "primitives": [
                    { "attributes": { "POSITION": 0, "TEXCOORD_0": uv_acc_idx }, "material": 0 },
                    { "attributes": { "POSITION": 1, "TEXCOORD_0": uv_acc_idx }, "material": 1 },
                    { "attributes": { "POSITION": 2, "TEXCOORD_0": uv_acc_idx }, "material": 2 },
                    { "attributes": { "POSITION": 3, "TEXCOORD_0": uv_acc_idx }, "material": 3 },
                    { "attributes": { "POSITION": 4, "TEXCOORD_0": uv_acc_idx }, "material": 3 }
                ]
            }],
            "materials": [
                {
                    "name": "ClampedMetalGlow",
                    "pbrMetallicRoughness": {
                        "baseColorFactor": [1.5, -0.2, 0.8, 1.0],
                        "baseColorTexture": { "index": 0 },
                        "metallicFactor": 1.8,
                        "roughnessFactor": 0.0,
                        "metallicRoughnessTexture": { "index": 1 }
                    },
                    "emissiveFactor": [2.5, -0.4, 9.0],
                    "emissiveTexture": { "index": 2 },
                    "doubleSided": false,
                    "alphaMode": "OPAQUE"
                },
                {
                    "name": "FrontVisorBlend",
                    "pbrMetallicRoughness": {
                        "baseColorFactor": [0.4, 0.8, 1.0, 0.45],
                        "metallicFactor": -0.5,
                        "roughnessFactor": 0.15
                    },
                    "doubleSided": false,
                    "alphaMode": "BLEND"
                },
                {
                    "name": "BackVeilDoubleSidedBlend",
                    "pbrMetallicRoughness": {
                        "baseColorFactor": [1.0, 0.5, 0.8, 0.55]
                    },
                    "emissiveFactor": [0.8, 0.5, 1.0],
                    "emissiveTexture": { "index": 2 },
                    "extensions": {
                        "KHR_materials_emissive_strength": { "emissiveStrength": 3.0 }
                    },
                    "doubleSided": true,
                    "alphaMode": "BLEND"
                },
                {
                    "name": "MidTieBlend",
                    "pbrMetallicRoughness": {
                        "baseColorFactor": [0.9, 0.9, 0.9, 0.35]
                    },
                    "doubleSided": true,
                    "alphaMode": "BLEND"
                }
            ],
            "textures": [
                { "source": 0 },
                { "source": 1 },
                { "extensions": { "EXT_texture_webp": { "source": 2 } } }
            ],
            "images": [
                { "bufferView": img0_view, "mimeType": "image/png" },
                { "bufferView": img1_view, "mimeType": "image/png" },
                { "bufferView": img2_view, "mimeType": "image/webp" }
            ],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": buffer_views,
            "accessors": accessors
        });

        let glb = pack_glb_chunks(&doc, &bin);
        let loaded =
            load_rigid_glb_for_slot(&glb, WardrobeSlot::Face).expect("load PBR + WebP .glb");

        assert_eq!(loaded.primitives.len(), 5);
        // Shared WebP emissiveTexture (glTF texture 2) referenced by material 0 & material 2 must decode ONCE!
        assert_eq!(loaded.textures.len(), 3);
        assert_eq!(loaded.textures[0].color_space, GlbTextureColorSpace::Srgb);
        assert_eq!(loaded.textures[1].color_space, GlbTextureColorSpace::Linear);
        assert_eq!(loaded.textures[2].color_space, GlbTextureColorSpace::Srgb);

        // Prim 0: clamped factors + Srgb base/emissive + Linear metallicRoughness + single-sided
        let p0 = &loaded.primitives[0];
        assert_eq!(p0.base_color_factor, [1.0, 0.0, 0.8, 1.0]);
        assert_eq!(p0.metallic_factor, 1.0);
        assert!((p0.roughness_factor - 0.04).abs() < 1e-6);
        assert_eq!(p0.emissive_factor, [2.5, 0.0, 4.0]);
        assert_eq!(p0.base_color_texture, Some(0));
        assert_eq!(p0.metallic_roughness_texture, Some(1));
        assert_eq!(p0.emissive_texture, Some(2));
        assert!(!p0.double_sided);

        // Prim 1: negative metallicFactor clamped to 0.0
        let p1 = &loaded.primitives[1];
        assert_eq!(p1.metallic_factor, 0.0);
        assert!((p1.roughness_factor - 0.15).abs() < 1e-6);
        assert!(!p1.double_sided);

        // Prim 2: glTF 2.0 default metallic=1.0, roughness=1.0, KHR_materials_emissive_strength 3x clamped <= 4.0,
        //         deduplicated WebP emissive_texture == Some(2), and double_sided == true
        let p2 = &loaded.primitives[2];
        assert_eq!(p2.metallic_factor, 1.0);
        assert_eq!(p2.roughness_factor, 1.0);
        assert!((p2.emissive_factor[0] - 2.4).abs() < 1e-5);
        assert!((p2.emissive_factor[1] - 1.5).abs() < 1e-5);
        assert!((p2.emissive_factor[2] - 3.0).abs() < 1e-5);
        assert_eq!(p2.emissive_texture, Some(2));
        assert!(p2.double_sided);

        // Verify deterministic back-to-front sorting of `Blend` primitives (Prim 0 is Opaque and excluded!):
        // Facing camera (`yaw = 0`): Prim 2 (`z = -0.6` back) -> Prim 3 (`z = 0.0` tie first) -> Prim 4 (`z = 0.0` tie second) -> Prim 1 (`z = +0.6` front)
        let (view, _, _) = build_camera_view_proj(1.0);
        let order_front = sort_blend_primitive_indices(&loaded.primitives, view);
        assert_eq!(order_front, vec![2, 3, 4, 1]);

        // Rotated 180° around Y (`yaw = PI`): Prim 1 is now furthest from camera and Prim 2 is closest,
        // while co-located Prim 3 & Prim 4 preserve deterministic `[3, 4]` index tie-break!
        let flipped_mv = mat4_mul(
            view,
            mat4_trs_yxz([0.0, 0.86, 0.32], 0.0, PI, 0.0, [1.0, 1.0, 1.0]),
        );
        let order_flipped = sort_blend_primitive_indices(&loaded.primitives, flipped_mv);
        assert_eq!(order_flipped, vec![1, 3, 4, 2]);

        // Also ensure `EXT_meshopt_compression` in `extensionsRequired` is still strictly rejected!
        let meshopt_doc = json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": ["EXT_meshopt_compression"],
            "extensionsRequired": ["EXT_meshopt_compression"],
            "scenes": [{ "nodes": [] }]
        });
        let meshopt_glb = pack_glb_chunks(&meshopt_doc, &[]);
        assert!(matches!(
            load_rigid_glb_for_slot(&meshopt_glb, WardrobeSlot::HeadTop),
            Err(GlbLoadError::UnsupportedRequiredExtension(ext)) if ext == "EXT_meshopt_compression"
        ));
    }
}
