//! GPU asset cache and OpenGL ES 3.0 draw pass for custom **Wardrobe Loadout** sidecar
//! accessories (`glb_3d`, `sticker_2d`, and `procedural_3d` in `wardrobe-accessories/<id>.json`,
//! ADR 0010).

use std::collections::HashMap;
use std::path::PathBuf;

use glow::HasContext;
use kurocat_core::{
    builtin_accessory_meta, load_raw_accessory_sidecar, parse_hex_rgb_u8, CatPose,
    WardrobeSidecarAnim, WardrobeSlot,
};

use super::cat_mesh::CatAnchors3d;
use super::glb_loader::{
    load_rigid_glb_for_slot, sort_blend_primitive_indices, DecodedGlbTexture, GlbAlphaMode,
    GlbPrimitiveDraw3d, GlbTextureColorSpace, LoadedGlbAccessory, GLB_VERTEX_FLOATS,
};
use super::mesh::{mat4_mul, mat4_transform_point3, normal_mat3_from_mat4, srgb_rgb_to_linear};
use super::sidecar_3d::{
    build_procedural_3d_for_slot, build_sticker_quad_3d_for_slot,
    evaluate_custom_sidecar_model_matrix_3d, CustomSidecar3dKind,
};
use crate::renderer::MainPetScene;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct GlbCacheKey {
    profile_dir: PathBuf,
    slot: WardrobeSlot,
    accessory_id: String,
}

struct GlbProgramLocations {
    program: glow::Program,
    u_model_view: Option<glow::UniformLocation>,
    u_proj: Option<glow::UniformLocation>,
    u_normal_mat: Option<glow::UniformLocation>,
    u_base_color: Option<glow::UniformLocation>,
    u_has_tex: Option<glow::UniformLocation>,
    u_base_tex: Option<glow::UniformLocation>,
    u_mr_factors: Option<glow::UniformLocation>,
    u_has_mr_tex: Option<glow::UniformLocation>,
    u_mr_tex: Option<glow::UniformLocation>,
    u_emissive_factor: Option<glow::UniformLocation>,
    u_has_emissive_tex: Option<glow::UniformLocation>,
    u_emissive_tex: Option<glow::UniformLocation>,
    u_alpha_cutoff: Option<glow::UniformLocation>,
    u_unlit: Option<glow::UniformLocation>,
    u_opacity: Option<glow::UniformLocation>,
}

struct CachedGlbGpuAsset {
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    ibo: glow::Buffer,
    textures: Vec<glow::Texture>,
    primitives: Vec<GlbPrimitiveDraw3d>,
    kind: CustomSidecar3dKind,
    anim: WardrobeSidecarAnim,
    imported_at: u64,
}

enum CachedGlbEntry {
    Ready(Box<CachedGlbGpuAsset>),
    Failed { imported_at: u64 },
}

impl CachedGlbEntry {
    fn imported_at(&self) -> u64 {
        match self {
            Self::Ready(asset) => asset.imported_at,
            Self::Failed { imported_at } => *imported_at,
        }
    }
}

struct ActiveGlbDraw {
    key: GlbCacheKey,
    model: [f32; 16],
    slot_tint: [f32; 3],
}

/// Manages compiled GLES 3.00 ES `.glb` shader uniforms and cached VAO/VBO/IBO/Texture assets
/// keyed by `(profile_dir, slot, accessory_id)`.
pub(crate) struct GlbGpuCache {
    locs: GlbProgramLocations,
    entries: HashMap<GlbCacheKey, CachedGlbEntry>,
    active_draws: Vec<ActiveGlbDraw>,
}

impl GlbGpuCache {
    /// Query uniform locations on `program` and initialize an empty `.glb` GPU asset cache.
    ///
    /// # Safety
    /// `program` must be a valid linked `glow::Program` on the currently bound `gl` context.
    pub(crate) unsafe fn new(gl: &glow::Context, program: glow::Program) -> Self {
        let locs = GlbProgramLocations {
            program,
            u_model_view: gl.get_uniform_location(program, "u_model_view"),
            u_proj: gl.get_uniform_location(program, "u_proj"),
            u_normal_mat: gl.get_uniform_location(program, "u_normal_mat"),
            u_base_color: gl.get_uniform_location(program, "u_base_color"),
            u_has_tex: gl.get_uniform_location(program, "u_has_tex"),
            u_base_tex: gl.get_uniform_location(program, "u_base_tex"),
            u_mr_factors: gl.get_uniform_location(program, "u_mr_factors"),
            u_has_mr_tex: gl.get_uniform_location(program, "u_has_mr_tex"),
            u_mr_tex: gl.get_uniform_location(program, "u_mr_tex"),
            u_emissive_factor: gl.get_uniform_location(program, "u_emissive_factor"),
            u_has_emissive_tex: gl.get_uniform_location(program, "u_has_emissive_tex"),
            u_emissive_tex: gl.get_uniform_location(program, "u_emissive_tex"),
            u_alpha_cutoff: gl.get_uniform_location(program, "u_alpha_cutoff"),
            u_unlit: gl.get_uniform_location(program, "u_unlit"),
            u_opacity: gl.get_uniform_location(program, "u_opacity"),
        };
        Self {
            locs,
            entries: HashMap::new(),
            active_draws: Vec::with_capacity(3),
        }
    }

    /// Number of currently cached `.glb` GPU assets (`Ready` entries).
    #[cfg(test)]
    pub(crate) fn ready_asset_count(&self) -> usize {
        self.entries
            .values()
            .filter(|e| matches!(e, CachedGlbEntry::Ready(_)))
            .count()
    }

    /// Clear active draws for a Guest scene without dropping cached host `.glb` GPU assets.
    pub(crate) fn clear_active_draws(&mut self) {
        self.active_draws.clear();
    }

    /// Synchronize equipped custom `.glb` sidecars for `main`, lazily uploading newly equipped
    /// sidecars once and freeing GPU buffers/textures immediately when an imported item is removed.
    ///
    /// # Safety
    /// Must execute while the shared GLES 3.0 context owning `gl` is current.
    pub(crate) unsafe fn sync_main_scene(
        &mut self,
        gl: &glow::Context,
        main: &MainPetScene,
        pose: &CatPose,
        anchors: &CatAnchors3d,
    ) {
        self.active_draws.clear();

        // Evict cached GPU assets that were removed from `wardrobe.imported_accessories`
        // and are no longer equipped on any slot.
        let mut stale_keys = Vec::new();
        for key in self.entries.keys() {
            let still_equipped = WardrobeSlot::ALL
                .into_iter()
                .any(|s| main.wardrobe.equipped_slot(s) == Some(key.accessory_id.as_str()));
            let still_imported = main
                .wardrobe
                .imported_accessory_for_id(&key.accessory_id)
                .is_some();
            if !still_equipped && !still_imported {
                stale_keys.push(key.clone());
            }
        }
        for stale in stale_keys {
            if let Some(CachedGlbEntry::Ready(asset)) = self.entries.remove(&stale) {
                destroy_gpu_asset(gl, *asset);
            }
        }

        let Some(profile_dir) = main.profile_dir.as_ref() else {
            return;
        };

        for slot in WardrobeSlot::ALL {
            let Some(acc_id) = main.wardrobe.equipped_slot(slot) else {
                continue;
            };
            if builtin_accessory_meta(acc_id).is_some() {
                continue;
            }

            let imported_at = main
                .wardrobe
                .imported_accessory_for_id(acc_id)
                .map_or(0, |a| a.imported_at);
            let key = GlbCacheKey {
                profile_dir: profile_dir.clone(),
                slot,
                accessory_id: acc_id.to_string(),
            };

            let needs_reload = self
                .entries
                .get(&key)
                .is_some_and(|existing| existing.imported_at() != imported_at);
            if needs_reload {
                if let Some(CachedGlbEntry::Ready(old_asset)) = self.entries.remove(&key) {
                    destroy_gpu_asset(gl, *old_asset);
                }
            }

            if !self.entries.contains_key(&key) {
                let loaded_entry = match load_raw_accessory_sidecar(profile_dir, acc_id) {
                    Ok((_path, sidecar)) => {
                        let anim = sidecar.parsed_anim();
                        let mode = sidecar.mode.trim();
                        let parsed_res: Result<(LoadedGlbAccessory, CustomSidecar3dKind), String> =
                            match mode {
                                "glb_3d" => match sidecar.decode_glb_bytes() {
                                    Ok(glb_bytes) => load_rigid_glb_for_slot(&glb_bytes, slot)
                                        .map(|m| (m, CustomSidecar3dKind::Glb(sidecar.glb)))
                                        .map_err(|e| e.to_string()),
                                    Err(e) => Err(e.to_string()),
                                },
                                "sticker_2d" => build_sticker_quad_3d_for_slot(&sidecar, slot)
                                    .map(|m| (m, CustomSidecar3dKind::Sticker(sidecar.sticker)))
                                    .map_err(|e| e.to_string()),
                                "procedural_3d" => build_procedural_3d_for_slot(&sidecar, slot)
                                    .map(|m| (m, CustomSidecar3dKind::Procedural3d))
                                    .map_err(|e| e.to_string()),
                                other => Err(format!("unsupported sidecar mode {other:?}")),
                            };

                        match parsed_res {
                            Ok((parsed_asset, kind)) => {
                                match upload_glb_to_gpu(gl, &parsed_asset, kind, anim, imported_at)
                                {
                                    Ok(gpu_asset) => CachedGlbEntry::Ready(Box::new(gpu_asset)),
                                    Err(gl_err) => {
                                        tracing::warn!(
                                            "failed uploading sidecar accessory {acc_id} to GLES 3.0: {gl_err}"
                                        );
                                        CachedGlbEntry::Failed { imported_at }
                                    }
                                }
                            }
                            Err(parse_err) => {
                                tracing::warn!(
                                    "skipping malformed/unsupported sidecar accessory {acc_id}: {parse_err}"
                                );
                                CachedGlbEntry::Failed { imported_at }
                            }
                        }
                    }
                    Err(io_err) => {
                        tracing::warn!(
                            "could not load wardrobe sidecar for {acc_id} in {}: {io_err}",
                            profile_dir.display()
                        );
                        CachedGlbEntry::Failed { imported_at }
                    }
                };
                self.entries.insert(key.clone(), loaded_entry);
            }

            if let Some(CachedGlbEntry::Ready(asset)) = self.entries.get(&key) {
                let model = evaluate_custom_sidecar_model_matrix_3d(
                    slot,
                    anchors,
                    main.wardrobe.slot_transform(slot),
                    &asset.kind,
                    asset.anim,
                    pose,
                );
                let slot_tint =
                    resolve_sidecar_slot_tint_3d(&asset.kind, main.wardrobe.slot_color(slot));
                self.active_draws.push(ActiveGlbDraw {
                    key,
                    model,
                    slot_tint,
                });
            }
        }
    }

    /// Returns `true` when any currently equipped `.glb` accessory has a `Blend` primitive.
    pub(crate) fn has_translucent_draws(&self) -> bool {
        self.active_draws.iter().any(|draw| {
            self.entries
                .get(&draw.key)
                .is_some_and(|entry| match entry {
                    CachedGlbEntry::Ready(asset) => asset
                        .primitives
                        .iter()
                        .any(GlbPrimitiveDraw3d::is_translucent),
                    CachedGlbEntry::Failed { .. } => false,
                })
        })
    }

    /// Execute opaque (`translucent_pass == false`) or premultiplied translucent (`translucent_pass == true`)
    /// `.glb` accessory draws.
    ///
    /// # Safety
    /// Active GLES 3.0 context must be current with target FBO bound.
    pub(crate) unsafe fn draw_pass(
        &self,
        gl: &glow::Context,
        view: [f32; 16],
        proj: [f32; 16],
        opacity: f32,
        translucent_pass: bool,
    ) {
        if self.active_draws.is_empty() {
            return;
        }

        let has_matching = self.active_draws.iter().any(|draw| {
            self.entries
                .get(&draw.key)
                .is_some_and(|entry| match entry {
                    CachedGlbEntry::Ready(asset) => asset
                        .primitives
                        .iter()
                        .any(|p| p.is_translucent() == translucent_pass),
                    CachedGlbEntry::Failed { .. } => false,
                })
        });
        if !has_matching {
            return;
        }

        gl.use_program(Some(self.locs.program));
        gl.uniform_matrix_4_f32_slice(self.locs.u_proj.as_ref(), false, &proj);
        gl.uniform_1_f32(self.locs.u_opacity.as_ref(), opacity);
        gl.uniform_1_i32(self.locs.u_base_tex.as_ref(), 0);
        gl.uniform_1_i32(self.locs.u_mr_tex.as_ref(), 1);
        gl.uniform_1_i32(self.locs.u_emissive_tex.as_ref(), 2);

        gl.front_face(glow::CCW);
        gl.cull_face(glow::BACK);
        let mut cull_enabled = false;

        if !translucent_pass {
            for draw in &self.active_draws {
                let Some(CachedGlbEntry::Ready(asset)) = self.entries.get(&draw.key) else {
                    continue;
                };
                if !asset.primitives.iter().any(|p| !p.is_translucent()) {
                    continue;
                }

                let mv = mat4_mul(view, draw.model);
                let nrm = normal_mat3_from_mat4(mv);
                gl.uniform_matrix_4_f32_slice(self.locs.u_model_view.as_ref(), false, &mv);
                gl.uniform_matrix_3_f32_slice(self.locs.u_normal_mat.as_ref(), false, &nrm);
                gl.bind_vertex_array(Some(asset.vao));

                for prim in &asset.primitives {
                    if prim.is_translucent() || prim.index_count <= 0 {
                        continue;
                    }
                    emit_glb_primitive(gl, &self.locs, asset, draw, prim, &mut cull_enabled);
                }
            }
        } else {
            // Collect matching draws; use `sort_blend_primitive_indices` directly for single-asset
            // pass and unified view-space depth sorting across slots when multiple blend sidecars exist.
            let translucent_draws: Vec<(usize, &ActiveGlbDraw, &CachedGlbGpuAsset, [f32; 16])> =
                self.active_draws
                    .iter()
                    .enumerate()
                    .filter_map(|(di, draw)| {
                        let Some(CachedGlbEntry::Ready(asset)) = self.entries.get(&draw.key) else {
                            return None;
                        };
                        if asset
                            .primitives
                            .iter()
                            .any(|p| p.is_translucent() && p.index_count > 0)
                        {
                            Some((di, draw, asset.as_ref(), mat4_mul(view, draw.model)))
                        } else {
                            None
                        }
                    })
                    .collect();

            if let &[(_, draw, asset, mv)] = translucent_draws.as_slice() {
                let nrm = normal_mat3_from_mat4(mv);
                gl.uniform_matrix_4_f32_slice(self.locs.u_model_view.as_ref(), false, &mv);
                gl.uniform_matrix_3_f32_slice(self.locs.u_normal_mat.as_ref(), false, &nrm);
                gl.bind_vertex_array(Some(asset.vao));
                for prim_idx in sort_blend_primitive_indices(&asset.primitives, mv) {
                    emit_glb_primitive(
                        gl,
                        &self.locs,
                        asset,
                        draw,
                        &asset.primitives[prim_idx],
                        &mut cull_enabled,
                    );
                }
            } else {
                let mut sorted_items: Vec<(f32, usize, usize, usize)> = Vec::new();
                for (list_pos, &(draw_idx, _draw, asset, mv)) in
                    translucent_draws.iter().enumerate()
                {
                    for (prim_idx, prim) in asset.primitives.iter().enumerate() {
                        if prim.is_translucent() && prim.index_count > 0 {
                            let z = mat4_transform_point3(mv, prim.center)[2];
                            let safe_z = if z.is_finite() { z } else { 0.0 };
                            sorted_items.push((safe_z, draw_idx, prim_idx, list_pos));
                        }
                    }
                }
                sorted_items.sort_by(|(za, da, pa, _), (zb, db, pb, _)| {
                    za.total_cmp(zb)
                        .then_with(|| da.cmp(db))
                        .then_with(|| pa.cmp(pb))
                });

                let mut bound_list_pos: Option<usize> = None;
                for (_, _, prim_idx, list_pos) in sorted_items {
                    let (_, draw, asset, mv) = translucent_draws[list_pos];
                    if bound_list_pos != Some(list_pos) {
                        let nrm = normal_mat3_from_mat4(mv);
                        gl.uniform_matrix_4_f32_slice(self.locs.u_model_view.as_ref(), false, &mv);
                        gl.uniform_matrix_3_f32_slice(self.locs.u_normal_mat.as_ref(), false, &nrm);
                        gl.bind_vertex_array(Some(asset.vao));
                        bound_list_pos = Some(list_pos);
                    }
                    emit_glb_primitive(
                        gl,
                        &self.locs,
                        asset,
                        draw,
                        &asset.primitives[prim_idx],
                        &mut cull_enabled,
                    );
                }
            }
        }

        if cull_enabled {
            gl.disable(glow::CULL_FACE);
        }
        gl.active_texture(glow::TEXTURE2);
        gl.bind_texture(glow::TEXTURE_2D, None);
        gl.active_texture(glow::TEXTURE1);
        gl.bind_texture(glow::TEXTURE_2D, None);
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, None);
        gl.bind_vertex_array(None);
    }

    /// Release all cached GL textures, IBOs, VBOs, VAOs, and the `.glb` shader program.
    ///
    /// # Safety
    /// Active GLES 3.0 context owning `gl` must be current.
    pub(crate) unsafe fn destroy(mut self, gl: &glow::Context) {
        for (_, entry) in self.entries.drain() {
            if let CachedGlbEntry::Ready(asset) = entry {
                destroy_gpu_asset(gl, *asset);
            }
        }
        gl.delete_program(self.locs.program);
    }
}

unsafe fn bind_optional_texture_unit(
    gl: &glow::Context,
    unit: u32,
    tex_idx: Option<usize>,
    textures: &[glow::Texture],
    flag_loc: Option<&glow::UniformLocation>,
) {
    gl.active_texture(unit);
    if let Some(handle) = tex_idx.and_then(|idx| textures.get(idx)).copied() {
        gl.bind_texture(glow::TEXTURE_2D, Some(handle));
        gl.uniform_1_f32(flag_loc, 1.0);
    } else {
        gl.bind_texture(glow::TEXTURE_2D, None);
        gl.uniform_1_f32(flag_loc, 0.0);
    }
}

unsafe fn emit_glb_primitive(
    gl: &glow::Context,
    locs: &GlbProgramLocations,
    asset: &CachedGlbGpuAsset,
    draw: &ActiveGlbDraw,
    prim: &GlbPrimitiveDraw3d,
    cull_enabled: &mut bool,
) {
    let want_cull = !prim.double_sided;
    if want_cull != *cull_enabled {
        if want_cull {
            gl.enable(glow::CULL_FACE);
        } else {
            gl.disable(glow::CULL_FACE);
        }
        *cull_enabled = want_cull;
    }

    let tinted_base = [
        prim.base_color_factor[0] * draw.slot_tint[0],
        prim.base_color_factor[1] * draw.slot_tint[1],
        prim.base_color_factor[2] * draw.slot_tint[2],
        prim.base_color_factor[3],
    ];
    gl.uniform_4_f32_slice(locs.u_base_color.as_ref(), &tinted_base);
    gl.uniform_2_f32(
        locs.u_mr_factors.as_ref(),
        prim.metallic_factor,
        prim.roughness_factor,
    );
    gl.uniform_3_f32_slice(locs.u_emissive_factor.as_ref(), &prim.emissive_factor);

    bind_optional_texture_unit(
        gl,
        glow::TEXTURE0,
        prim.base_color_texture,
        &asset.textures,
        locs.u_has_tex.as_ref(),
    );
    bind_optional_texture_unit(
        gl,
        glow::TEXTURE1,
        prim.metallic_roughness_texture,
        &asset.textures,
        locs.u_has_mr_tex.as_ref(),
    );
    bind_optional_texture_unit(
        gl,
        glow::TEXTURE2,
        prim.emissive_texture,
        &asset.textures,
        locs.u_has_emissive_tex.as_ref(),
    );

    let cutoff = match prim.alpha_mode {
        GlbAlphaMode::Mask { cutoff } => cutoff,
        GlbAlphaMode::Opaque | GlbAlphaMode::Blend => -1.0,
    };
    gl.uniform_1_f32(locs.u_alpha_cutoff.as_ref(), cutoff);
    gl.uniform_1_f32(locs.u_unlit.as_ref(), if prim.unlit { 1.0 } else { 0.0 });

    let byte_offset = (prim.first_index as usize) * core::mem::size_of::<u32>();
    gl.draw_elements(
        glow::TRIANGLES,
        prim.index_count,
        glow::UNSIGNED_INT,
        byte_offset as i32,
    );
}

unsafe fn upload_glb_texture(
    gl: &glow::Context,
    decoded: &DecodedGlbTexture,
) -> Result<glow::Texture, String> {
    let tex = gl.create_texture()?;
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);

    let internal_format = match decoded.color_space {
        GlbTextureColorSpace::Srgb => glow::SRGB8_ALPHA8 as i32,
        GlbTextureColorSpace::Linear => glow::RGBA8 as i32,
    };
    let mag_filter = if decoded.nearest_filter {
        glow::NEAREST as i32
    } else {
        glow::LINEAR as i32
    };
    let min_filter = if decoded.nearest_filter {
        glow::NEAREST_MIPMAP_NEAREST as i32
    } else {
        glow::LINEAR_MIPMAP_LINEAR as i32
    };
    let wrap_s = if decoded.wrap_s_clamp {
        glow::CLAMP_TO_EDGE as i32
    } else {
        glow::REPEAT as i32
    };
    let wrap_t = if decoded.wrap_t_clamp {
        glow::CLAMP_TO_EDGE as i32
    } else {
        glow::REPEAT as i32
    };

    gl.tex_image_2d(
        glow::TEXTURE_2D,
        0,
        internal_format,
        decoded.width as i32,
        decoded.height as i32,
        0,
        glow::RGBA,
        glow::UNSIGNED_BYTE,
        glow::PixelUnpackData::Slice(Some(&decoded.rgba8)),
    );
    gl.generate_mipmap(glow::TEXTURE_2D);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, min_filter);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, mag_filter);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, wrap_s);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, wrap_t);
    gl.bind_texture(glow::TEXTURE_2D, None);
    Ok(tex)
}

unsafe fn upload_glb_to_gpu(
    gl: &glow::Context,
    loaded: &LoadedGlbAccessory,
    kind: CustomSidecar3dKind,
    anim: WardrobeSidecarAnim,
    imported_at: u64,
) -> Result<CachedGlbGpuAsset, String> {
    let vao = gl.create_vertex_array()?;
    let vbo = match gl.create_buffer() {
        Ok(b) => b,
        Err(e) => {
            gl.delete_vertex_array(vao);
            return Err(e);
        }
    };
    let ibo = match gl.create_buffer() {
        Ok(b) => b,
        Err(e) => {
            gl.delete_buffer(vbo);
            gl.delete_vertex_array(vao);
            return Err(e);
        }
    };

    let mut textures = Vec::with_capacity(loaded.textures.len());
    for img in &loaded.textures {
        match upload_glb_texture(gl, img) {
            Ok(t) => textures.push(t),
            Err(e) => {
                for old_t in textures {
                    gl.delete_texture(old_t);
                }
                gl.delete_buffer(ibo);
                gl.delete_buffer(vbo);
                gl.delete_vertex_array(vao);
                return Err(e);
            }
        }
    }

    gl.bind_vertex_array(Some(vao));
    gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
    let vert_bytes = core::slice::from_raw_parts(
        loaded.vertices.as_ptr().cast::<u8>(),
        loaded.vertices.len() * core::mem::size_of::<f32>(),
    );
    gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, vert_bytes, glow::STATIC_DRAW);

    gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ibo));
    let idx_bytes = core::slice::from_raw_parts(
        loaded.indices.as_ptr().cast::<u8>(),
        loaded.indices.len() * core::mem::size_of::<u32>(),
    );
    gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, idx_bytes, glow::STATIC_DRAW);

    let stride = (GLB_VERTEX_FLOATS * core::mem::size_of::<f32>()) as i32;
    let f_sz = core::mem::size_of::<f32>() as i32;
    // location 0: a_pos (vec3)
    gl.enable_vertex_attrib_array(0);
    gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, stride, 0);
    // location 1: a_normal (vec3)
    gl.enable_vertex_attrib_array(1);
    gl.vertex_attrib_pointer_f32(1, 3, glow::FLOAT, false, stride, 3 * f_sz);
    // location 2: a_uv (vec2)
    gl.enable_vertex_attrib_array(2);
    gl.vertex_attrib_pointer_f32(2, 2, glow::FLOAT, false, stride, 6 * f_sz);
    // location 3: a_color (vec4)
    gl.enable_vertex_attrib_array(3);
    gl.vertex_attrib_pointer_f32(3, 4, glow::FLOAT, false, stride, 8 * f_sz);

    gl.bind_vertex_array(None);

    Ok(CachedGlbGpuAsset {
        vao,
        vbo,
        ibo,
        textures,
        primitives: loaded.primitives.clone(),
        kind,
        anim,
        imported_at,
    })
}

/// Resolve linear RGB `slot_tint` multiplier for a 3D sidecar accessory.
///
/// Only `CustomSidecar3dKind::Glb` applies user `slot_color` tinting; `Sticker` and
/// `Procedural3d` always use neutral `[1.0, 1.0, 1.0]` so 2D/3D stickers render with
/// identical original image colors and `procedural_3d` primitives preserve authored hex colors.
pub(crate) fn resolve_sidecar_slot_tint_3d(
    kind: &CustomSidecar3dKind,
    slot_color_hex: Option<&str>,
) -> [f32; 3] {
    match kind {
        CustomSidecar3dKind::Glb(_) => {
            slot_color_hex
                .and_then(parse_hex_rgb_u8)
                .map_or([1.0, 1.0, 1.0], |[r, g, b]| {
                    srgb_rgb_to_linear([
                        f32::from(r) / 255.0,
                        f32::from(g) / 255.0,
                        f32::from(b) / 255.0,
                    ])
                })
        }
        CustomSidecar3dKind::Sticker(_) | CustomSidecar3dKind::Procedural3d => [1.0, 1.0, 1.0],
    }
}

unsafe fn destroy_gpu_asset(gl: &glow::Context, asset: CachedGlbGpuAsset) {
    for tex in asset.textures {
        gl.delete_texture(tex);
    }
    gl.delete_buffer(asset.ibo);
    gl.delete_buffer(asset.vbo);
    gl.delete_vertex_array(asset.vao);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sticker_and_procedural_3d_sidecars_preserve_neutral_white_slot_tint_while_glb_tints() {
        assert_eq!(
            resolve_sidecar_slot_tint_3d(&CustomSidecar3dKind::Sticker(None), Some("#3d7fd6")),
            [1.0, 1.0, 1.0]
        );
        assert_eq!(
            resolve_sidecar_slot_tint_3d(&CustomSidecar3dKind::Procedural3d, Some("#e87ea1")),
            [1.0, 1.0, 1.0]
        );
        assert_eq!(
            resolve_sidecar_slot_tint_3d(&CustomSidecar3dKind::Glb(None), None),
            [1.0, 1.0, 1.0]
        );

        let glb_tinted =
            resolve_sidecar_slot_tint_3d(&CustomSidecar3dKind::Glb(None), Some("#3d7fd6"));
        assert_ne!(glb_tinted, [1.0, 1.0, 1.0]);
        assert!(glb_tinted[2] > glb_tinted[0]);
    }
}
