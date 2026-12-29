//! On-demand engraved RGBA8 inscription texture generator and bounded OpenGL ES 3.0 texture cache
//! for the 3D collar-hung fish name tag (`catNameTags`, supporting CJK and Latin text).

use glow::HasContext;
use kurocat_core::{sanitize_cat_name_tag, NameTagMaterial, Rgba};
use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LinearGradient, Paint, PathBuilder, Pixmap, Point,
    SpreadMode, Stroke, Transform,
};

use crate::text::{PhysicalClipRect, TextDrawParams, TextEngine};

/// Width in texels of the engraved 3D fish name tag texture (`16:9` matching `512:288` plaque).
pub const FISH_TAG_TEX_WIDTH: u32 = 256;

/// Height in texels of the engraved 3D fish name tag texture (`16:9` matching `512:288` plaque).
pub const FISH_TAG_TEX_HEIGHT: u32 = 144;

/// Maximum number of `(name_tag_text, name_tag_material)` GL textures cached simultaneously.
pub const MAX_CACHED_FISH_TAG_TEXTURES: usize = 16;

/// Pure-CPU rasterized opaque RGBA8 inscription texture for the 3D fish name tag plaque.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngravedFishTagImage {
    pub width: u32,
    pub height: u32,
    /// Opaque RGBA8 pixel buffer (`width * height * 4` bytes, `alpha == 255` everywhere).
    pub rgba8: Vec<u8>,
    /// `true` for dark-plate materials (`Cobalt`, `Obsidian`, `Crimson`) with light engraved text.
    pub is_dark_face: bool,
}

#[derive(Debug, Clone, Copy)]
struct FishTagSurfacePalette {
    base_top: Rgba,
    base_mid: Rgba,
    base_bottom: Rgba,
    border: Rgba,
    text: Rgba,
    text_halo: Rgba,
    is_dark_face: bool,
    enamel_finish: bool,
}

/// Returns `true` when `material` uses a dark anodized/lacquered background plate with light engraving.
#[inline]
pub const fn fish_tag_is_dark_face(material: NameTagMaterial) -> bool {
    matches!(
        material,
        NameTagMaterial::Cobalt | NameTagMaterial::Obsidian | NameTagMaterial::Crimson
    )
}

const fn resolve_surface_palette(material: NameTagMaterial) -> FishTagSurfacePalette {
    match material {
        NameTagMaterial::Silver => FishTagSurfacePalette {
            base_top: [0xF8, 0xFB, 0xFF, 0xFF],
            base_mid: [0xDC, 0xE4, 0xEF, 0xFF],
            base_bottom: [0xBC, 0xC6, 0xD6, 0xFF],
            border: [0x26, 0x30, 0x40, 0x6B],
            text: [0x09, 0x0D, 0x14, 0xFF],
            text_halo: [0xFF, 0xFF, 0xFF, 0xD6],
            is_dark_face: false,
            enamel_finish: false,
        },
        NameTagMaterial::Gold => FishTagSurfacePalette {
            base_top: [0xFA, 0xE8, 0xB2, 0xFF],
            base_mid: [0xE4, 0xC5, 0x74, 0xFF],
            base_bottom: [0xC6, 0xA2, 0x4B, 0xFF],
            border: [0x68, 0x48, 0x12, 0x68],
            text: [0x12, 0x0A, 0x02, 0xFF],
            text_halo: [0xFF, 0xF8, 0xE0, 0xB2],
            is_dark_face: false,
            enamel_finish: false,
        },
        NameTagMaterial::Rose => FishTagSurfacePalette {
            base_top: [0xF4, 0xD8, 0xD2, 0xFF],
            base_mid: [0xDD, 0xB2, 0xA9, 0xFF],
            base_bottom: [0xBD, 0x8D, 0x83, 0xFF],
            border: [0x62, 0x34, 0x2C, 0x64],
            text: [0x18, 0x09, 0x07, 0xFF],
            text_halo: [0xFF, 0xF2, 0xEE, 0xB2],
            is_dark_face: false,
            enamel_finish: false,
        },
        NameTagMaterial::Cobalt => FishTagSurfacePalette {
            base_top: [0x3E, 0x6E, 0xE8, 0xFF],
            base_mid: [0x23, 0x49, 0xBA, 0xFF],
            base_bottom: [0x15, 0x31, 0x8A, 0xFF],
            border: [0xDC, 0xEA, 0xFF, 0x7A],
            text: [0xFF, 0xFF, 0xFF, 0xFF],
            text_halo: [0x08, 0x14, 0x40, 0xD8],
            is_dark_face: true,
            enamel_finish: false,
        },
        NameTagMaterial::Obsidian => FishTagSurfacePalette {
            base_top: [0x2C, 0x31, 0x3B, 0xFF],
            base_mid: [0x1B, 0x1F, 0x27, 0xFF],
            base_bottom: [0x10, 0x13, 0x19, 0xFF],
            border: [0xDA, 0xE2, 0xF0, 0x8F],
            text: [0xF5, 0xF8, 0xFF, 0xFF],
            text_halo: [0x00, 0x00, 0x00, 0xE6],
            is_dark_face: true,
            enamel_finish: false,
        },
        NameTagMaterial::Cream => FishTagSurfacePalette {
            base_top: [0xFF, 0xFF, 0xFF, 0xFF],
            base_mid: [0xFC, 0xF7, 0xEC, 0xFF],
            base_bottom: [0xF2, 0xE8, 0xD4, 0xFF],
            border: [0xC4, 0x98, 0x3E, 0xAD],
            text: [0x12, 0x0E, 0x0B, 0xFF],
            text_halo: [0xFF, 0xFF, 0xFF, 0xE0],
            is_dark_face: false,
            enamel_finish: true,
        },
        NameTagMaterial::Crimson => FishTagSurfacePalette {
            base_top: [0xD6, 0x3E, 0x32, 0xFF],
            base_mid: [0xB5, 0x25, 0x1C, 0xFF],
            base_bottom: [0x88, 0x16, 0x11, 0xFF],
            border: [0xFC, 0xDE, 0x92, 0xC2],
            text: [0xFF, 0xF8, 0xE2, 0xFF],
            text_halo: [0x40, 0x08, 0x06, 0xD8],
            is_dark_face: true,
            enamel_finish: true,
        },
    }
}

#[inline]
fn skia_color(c: Rgba) -> Color {
    Color::from_rgba8(c[0], c[1], c[2], c[3])
}

/// Rasterize an opaque `256 x 144` RGBA8 engraved inscription texture for `(raw_name, material)`
/// using `tiny-skia` + `cosmic-text` (with a deterministic vector-engraving fallback when zero
/// system fonts are installed).
pub fn rasterize_engraved_fish_tag_rgba8(
    text_engine: &mut TextEngine,
    raw_name: &str,
    material: NameTagMaterial,
) -> EngravedFishTagImage {
    let pal = resolve_surface_palette(material);
    let clean = sanitize_cat_name_tag(raw_name);
    let display = if clean.is_empty() {
        "Kuro"
    } else {
        clean.as_str()
    };

    let w = FISH_TAG_TEX_WIDTH;
    let h = FISH_TAG_TEX_HEIGHT;
    let wf = w as f32;
    let hf = h as f32;

    let mut pixmap = Pixmap::new(w, h).expect("allocate 256x144 fish tag pixmap");
    pixmap.fill(skia_color(pal.base_mid));

    // 1. Diagonal brushed-metal / enamel 3-stop surface gradient
    let full_rect = tiny_skia::Rect::from_xywh(0.0, 0.0, wf, hf).expect("valid full rect");
    if let Some(shader) = LinearGradient::new(
        Point::from_xy(0.0, 0.0),
        Point::from_xy(wf * 0.34, hf),
        vec![
            GradientStop::new(0.0, skia_color(pal.base_top)),
            GradientStop::new(0.52, skia_color(pal.base_mid)),
            GradientStop::new(1.0, skia_color(pal.base_bottom)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ) {
        let paint = Paint {
            shader,
            anti_alias: true,
            ..Paint::default()
        };
        pixmap.fill_rect(full_rect, &paint, Transform::identity(), None);
    }

    // 2. Subtle brushed horizontal satin micro-grain or enamel dome gloss
    if !pal.enamel_finish {
        let mut light_grain = Paint::default();
        light_grain.set_color_rgba8(255, 255, 255, 11);
        let mut dark_grain = Paint::default();
        dark_grain.set_color_rgba8(18, 22, 30, 7);
        for row in (3..h).step_by(4) {
            if let Some(r) = tiny_skia::Rect::from_xywh(0.0, row as f32, wf, 1.0) {
                let p = if (row / 4) % 2 == 0 {
                    &light_grain
                } else {
                    &dark_grain
                };
                pixmap.fill_rect(r, p, Transform::identity(), None);
            }
        }
    } else if let Some(dome_shader) = LinearGradient::new(
        Point::from_xy(0.0, 0.0),
        Point::from_xy(0.0, hf),
        vec![
            GradientStop::new(0.0, Color::from_rgba8(255, 255, 255, 52)),
            GradientStop::new(0.30, Color::from_rgba8(255, 255, 255, 4)),
            GradientStop::new(0.82, Color::from_rgba8(0, 0, 0, 4)),
            GradientStop::new(1.0, Color::from_rgba8(0, 0, 0, 28)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ) {
        let paint = Paint {
            shader: dome_shader,
            anti_alias: true,
            ..Paint::default()
        };
        pixmap.fill_rect(full_rect, &paint, Transform::identity(), None);
    }

    // 3. Stamped inner fish medallion oval border
    let mut border_paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    border_paint.set_color(skia_color(pal.border));
    let border_stroke = Stroke {
        width: 2.8,
        line_cap: LineCap::Round,
        ..Stroke::default()
    };
    if let Some(oval) = build_ellipse_path(wf * 0.415, hf * 0.505, wf * 0.335, hf * 0.395) {
        pixmap.stroke_path(
            &oval,
            &border_paint,
            &border_stroke,
            Transform::identity(),
            None,
        );
    }

    // 4. Stamped fish eye dot + catchlight near left fish head, and V-tail fin rays on right
    let mut text_paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    text_paint.set_color(skia_color(pal.text));
    if let Some(eye) = PathBuilder::from_circle(wf * 0.122, hf * 0.47, 4.8) {
        pixmap.fill_path(
            &eye,
            &text_paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
    let mut halo_paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    halo_paint.set_color(skia_color(pal.text_halo));
    if let Some(glint) = PathBuilder::from_circle(wf * 0.118, hf * 0.455, 1.6) {
        pixmap.fill_path(
            &glint,
            &halo_paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    let mut fin_pb = PathBuilder::new();
    fin_pb.move_to(wf * 0.79, hf * 0.50);
    fin_pb.line_to(wf * 0.91, hf * 0.35);
    fin_pb.move_to(wf * 0.80, hf * 0.50);
    fin_pb.line_to(wf * 0.92, hf * 0.50);
    fin_pb.move_to(wf * 0.79, hf * 0.50);
    fin_pb.line_to(wf * 0.91, hf * 0.65);
    if let Some(fin_path) = fin_pb.finish() {
        let fin_stroke = Stroke {
            width: 2.4,
            line_cap: LineCap::Round,
            ..Stroke::default()
        };
        pixmap.stroke_path(
            &fin_path,
            &border_paint,
            &fin_stroke,
            Transform::identity(),
            None,
        );
    }

    // 5. Fitted engraved CJK / Latin inscription text centered inside the plump fish body
    let text_cx = wf * 0.445;
    let text_cy = hf * 0.50;
    let max_text_w = wf * 0.55;
    let clip = PhysicalClipRect::from_xywh(wf * 0.15, hf * 0.14, wf * 0.61, hf * 0.72, w, h);

    if text_engine.has_fonts() {
        let mut font_px = 58.0_f32;
        let min_font_px = 21.0_f32;
        let mut measured_w = text_engine.measure_single_line_width(display, font_px);
        while font_px > min_font_px && measured_w > max_text_w {
            font_px = (font_px - 2.0).max(min_font_px);
            measured_w = text_engine.measure_single_line_width(display, font_px);
        }
        let line_h = font_px * 1.24;
        let origin_x = text_cx - measured_w.min(max_text_w) * 0.5;
        let origin_y = text_cy - line_h * 0.52;

        let mut pmut = pixmap.as_mut();
        // Subtle bevel halo shifted slightly down-right so engraved lettering pops crisply
        for (ox, oy) in [(-0.9_f32, 0.9_f32), (0.9, 1.3), (0.0, 1.5)] {
            text_engine.draw_single_line(
                &mut pmut,
                display,
                (font_px, line_h),
                TextDrawParams {
                    origin_px: (origin_x + ox, origin_y + oy),
                    px_scale: 1.0,
                    rgba: pal.text_halo,
                    clip,
                },
            );
        }
        text_engine.draw_single_line(
            &mut pmut,
            display,
            (font_px, line_h),
            TextDrawParams {
                origin_px: (origin_x, origin_y),
                px_scale: 1.0,
                rgba: pal.text,
                clip,
            },
        );
    } else {
        // Zero-font headless container fallback: deterministic engraved glyph strokes per UTF-8 scalar
        draw_headless_engraved_bars(&mut pixmap, display, text_cx, text_cy, max_text_w, pal);
    }

    // Force alpha = 255 across the entire opaque metal/enamel plate
    let mut rgba8 = pixmap.take();
    for px in rgba8.as_chunks_mut::<4>().0 {
        px[3] = 255;
    }

    EngravedFishTagImage {
        width: w,
        height: h,
        rgba8,
        is_dark_face: pal.is_dark_face,
    }
}

fn build_ellipse_path(cx: f32, cy: f32, rx: f32, ry: f32) -> Option<tiny_skia::Path> {
    const K: f32 = 0.552_284_8;
    let kx = rx * K;
    let ky = ry * K;
    let mut pb = PathBuilder::new();
    pb.move_to(cx + rx, cy);
    pb.cubic_to(cx + rx, cy + ky, cx + kx, cy + ry, cx, cy + ry);
    pb.cubic_to(cx - kx, cy + ry, cx - rx, cy + ky, cx - rx, cy);
    pb.cubic_to(cx - rx, cy - ky, cx - kx, cy - ry, cx, cy - ry);
    pb.cubic_to(cx + kx, cy - ry, cx + rx, cy - ky, cx + rx, cy);
    pb.close();
    pb.finish()
}

fn draw_headless_engraved_bars(
    pixmap: &mut Pixmap,
    display: &str,
    cx: f32,
    cy: f32,
    max_w: f32,
    pal: FishTagSurfacePalette,
) {
    let chars: Vec<char> = display.chars().take(8).collect();
    let count = chars.len().max(1);
    let slot_w = (max_w / (count as f32)).clamp(12.0, 26.0);
    let total_w = slot_w * (count as f32);
    let start_x = cx - total_w * 0.5;

    let mut halo_paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    halo_paint.set_color(skia_color(pal.text_halo));
    let mut text_paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    text_paint.set_color(skia_color(pal.text));
    let stroke = Stroke {
        width: 3.2,
        line_cap: LineCap::Round,
        ..Stroke::default()
    };

    for (idx, ch) in chars.into_iter().enumerate() {
        let code = ch as u32;
        let x0 = start_x + (idx as f32) * slot_w + 3.0;
        let x1 = (x0 + slot_w - 6.0).max(x0 + 4.0);
        let y_top = cy - 9.0 - ((code % 5) as f32);
        let y_mid = cy + (((code >> 2) % 5) as f32 - 2.0);
        let y_bot = cy + 8.0 + (((code >> 4) % 5) as f32);

        let mut pb = PathBuilder::new();
        pb.move_to(x0, y_top);
        pb.line_to(x1, y_top);
        pb.move_to(x0, y_bot);
        pb.line_to(x1, y_bot);
        if (code & 1) == 0 {
            pb.move_to((x0 + x1) * 0.5, y_top);
            pb.line_to((x0 + x1) * 0.5, y_bot);
        } else {
            pb.move_to(x0, y_mid);
            pb.line_to(x1, y_mid);
        }
        if let Some(path) = pb.finish() {
            pixmap.stroke_path(
                &path,
                &halo_paint,
                &stroke,
                Transform::from_translate(0.8, 1.2),
                None,
            );
            pixmap.stroke_path(&path, &text_paint, &stroke, Transform::identity(), None);
        }
    }
}

struct CachedFishTagGpuEntry {
    key: (String, NameTagMaterial),
    tex: glow::Texture,
    is_dark_face: bool,
}

/// Bounded on-demand OpenGL ES 3.0 texture cache for engraved 3D fish name tags, keyed by
/// `(sanitized_name_tag, NameTagMaterial)`.
pub struct FishTagGpuCache {
    text_engine: TextEngine,
    entries: Vec<CachedFishTagGpuEntry>,
    rasterize_count: usize,
}

impl Default for FishTagGpuCache {
    fn default() -> Self {
        Self::new()
    }
}

impl FishTagGpuCache {
    /// Initialize an empty fish-tag GPU texture cache backed by system `cosmic-text` font discovery.
    pub fn new() -> Self {
        Self {
            text_engine: TextEngine::new(),
            entries: Vec::with_capacity(MAX_CACHED_FISH_TAG_TEXTURES),
            rasterize_count: 0,
        }
    }

    /// Number of currently cached GPU fish-tag textures.
    #[inline]
    pub fn cached_count(&self) -> usize {
        self.entries.len()
    }

    /// Total number of cache-miss CPU rasterizations performed since pipeline initialization.
    #[inline]
    pub fn rasterize_count(&self) -> usize {
        self.rasterize_count
    }

    /// Look up or lazily rasterize & upload the RGBA8 engraved texture for `(raw_name, material)`.
    ///
    /// Returns `None` when `raw_name` sanitizes to empty.
    ///
    /// # Safety
    /// `gl` must be the active OpenGL ES 3.0 context that owns this cache's textures.
    pub unsafe fn get_or_upload(
        &mut self,
        gl: &glow::Context,
        raw_name: &str,
        material: NameTagMaterial,
    ) -> Option<(glow::Texture, bool)> {
        let clean = sanitize_cat_name_tag(raw_name);
        if clean.is_empty() {
            return None;
        }

        if let Some(pos) = self
            .entries
            .iter()
            .position(|e| e.key.1 == material && e.key.0 == clean)
        {
            let hit = self.entries.remove(pos);
            let res = (hit.tex, hit.is_dark_face);
            self.entries.push(hit);
            return Some(res);
        }

        if self.entries.len() >= MAX_CACHED_FISH_TAG_TEXTURES {
            let evicted = self.entries.remove(0);
            gl.delete_texture(evicted.tex);
        }

        let img = rasterize_engraved_fish_tag_rgba8(&mut self.text_engine, &clean, material);
        self.rasterize_count += 1;

        let tex = gl.create_texture().ok()?;
        gl.bind_texture(glow::TEXTURE_2D, Some(tex));
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            img.width as i32,
            img.height as i32,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(Some(&img.rgba8)),
        );
        gl.generate_mipmap(glow::TEXTURE_2D);
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MIN_FILTER,
            glow::LINEAR_MIPMAP_LINEAR as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MAG_FILTER,
            glow::LINEAR as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_WRAP_S,
            glow::CLAMP_TO_EDGE as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_WRAP_T,
            glow::CLAMP_TO_EDGE as i32,
        );
        gl.bind_texture(glow::TEXTURE_2D, None);

        self.entries.push(CachedFishTagGpuEntry {
            key: (clean, material),
            tex,
            is_dark_face: img.is_dark_face,
        });
        Some((tex, img.is_dark_face))
    }

    /// Delete all cached OpenGL textures owned by this cache.
    ///
    /// # Safety
    /// `gl` must be the active OpenGL ES 3.0 context that created these textures.
    pub unsafe fn destroy(&mut self, gl: &glow::Context) {
        for entry in self.entries.drain(..) {
            gl.delete_texture(entry.tex);
        }
    }
}
