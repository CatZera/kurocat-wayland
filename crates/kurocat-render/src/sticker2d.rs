//! Premultiplied `tiny_skia::Pixmap` cache and deterministic 2D animation evaluator for local
//! `mode: "sticker_2d"` **Wardrobe Loadout** sidecars (`wardrobe-accessories/<id>.json`).

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::f32::consts::TAU;
use std::path::{Path, PathBuf};

use kurocat_core::{
    builtin_accessory_meta, load_raw_accessory_sidecar, WardrobeSidecarAnim,
    WardrobeSidecarStickerSpec, WardrobeSlot, WardrobeState,
};
use tiny_skia::{IntSize, Pixmap};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Sticker2dCacheKey {
    profile_dir: PathBuf,
    slot: WardrobeSlot,
    accessory_id: String,
}

/// Decoded premultiplied `tiny_skia::Pixmap` and layout metadata cached for an equipped `sticker_2d` sidecar.
#[derive(Debug, Clone)]
pub(crate) struct CachedSticker2dAsset {
    pub pixmap: Pixmap,
    pub scale_mult: f32,
    pub offset_x: f32,
    pub offset_y: f32,
    pub anim: WardrobeSidecarAnim,
    pub imported_at: u64,
}

#[derive(Debug)]
enum CachedSticker2dEntry {
    Ready(Box<CachedSticker2dAsset>),
    SkippedOrFailed { imported_at: u64 },
}

impl CachedSticker2dEntry {
    #[inline]
    fn imported_at(&self) -> u64 {
        match self {
            Self::Ready(asset) => asset.imported_at,
            Self::SkippedOrFailed { imported_at } => *imported_at,
        }
    }
}

/// Per-renderer cache of decoded premultiplied `tiny_skia::Pixmap`s keyed by `(profile_dir, slot, accessory_id)`
/// and invalidated automatically when `imported_at` changes or an item is removed.
#[derive(Debug, Default)]
pub(crate) struct Sticker2dCache {
    entries: HashMap<Sticker2dCacheKey, CachedSticker2dEntry>,
}

impl Sticker2dCache {
    pub(crate) fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn ready_asset_count(&self) -> usize {
        self.entries
            .values()
            .filter(|e| matches!(e, CachedSticker2dEntry::Ready(_)))
            .count()
    }

    /// Evict cached sidecar pixmaps that are no longer equipped or listed in `wardrobe.imported_accessories`.
    pub(crate) fn evict_stale(&mut self, wardrobe: &WardrobeState) {
        self.entries.retain(|key, _| {
            let still_equipped = WardrobeSlot::ALL
                .into_iter()
                .any(|s| wardrobe.equipped_slot(s) == Some(key.accessory_id.as_str()));
            let still_imported = wardrobe
                .imported_accessory_for_id(&key.accessory_id)
                .is_some();
            still_equipped || still_imported
        });
    }

    /// Resolve (lazily decoding once on cache miss) the premultiplied `Pixmap` for `slot` if it
    /// currently equips a valid `mode: "sticker_2d"` sidecar in `profile_dir`.
    pub(crate) fn resolve_slot(
        &mut self,
        profile_dir: &Path,
        wardrobe: &WardrobeState,
        slot: WardrobeSlot,
    ) -> Option<&CachedSticker2dAsset> {
        let acc_id = wardrobe.equipped_slot(slot)?;
        if builtin_accessory_meta(acc_id).is_some() {
            return None;
        }

        let imported_at = wardrobe
            .imported_accessory_for_id(acc_id)
            .map_or(0, |a| a.imported_at);
        let key = Sticker2dCacheKey {
            profile_dir: profile_dir.to_path_buf(),
            slot,
            accessory_id: acc_id.to_string(),
        };

        if self
            .entries
            .get(&key)
            .is_some_and(|existing| existing.imported_at() != imported_at)
        {
            self.entries.remove(&key);
        }

        if !self.entries.contains_key(&key) {
            let known_non_sticker = wardrobe
                .active_accessories
                .community_slot_meta
                .get(slot.as_wire_str())
                .filter(|m| m.id.trim() == acc_id)
                .is_some_and(|m| matches!(m.mode.trim(), "glb_3d" | "procedural_3d"));

            let next_entry = if known_non_sticker {
                CachedSticker2dEntry::SkippedOrFailed { imported_at }
            } else {
                match load_raw_accessory_sidecar(profile_dir, acc_id) {
                    Ok((_path, sidecar)) if sidecar.mode.trim() == "sticker_2d" => {
                        match sidecar.decode_sticker_image() {
                            Ok(decoded) => {
                                let premul = decoded.to_premultiplied_rgba8();
                                let pixmap_opt = IntSize::from_wh(decoded.width, decoded.height)
                                    .and_then(|sz| Pixmap::from_vec(premul, sz));
                                if let Some(pixmap) = pixmap_opt {
                                    let scale_mult = sidecar
                                        .sticker
                                        .as_ref()
                                        .map_or(1.0, WardrobeSidecarStickerSpec::effective_scale);
                                    let offset_x = sidecar.sticker.as_ref().map_or(
                                        0.0,
                                        WardrobeSidecarStickerSpec::effective_offset_x,
                                    );
                                    let offset_y = sidecar.sticker.as_ref().map_or(
                                        0.0,
                                        WardrobeSidecarStickerSpec::effective_offset_y,
                                    );
                                    CachedSticker2dEntry::Ready(Box::new(CachedSticker2dAsset {
                                        pixmap,
                                        scale_mult,
                                        offset_x,
                                        offset_y,
                                        anim: sidecar.parsed_anim(),
                                        imported_at,
                                    }))
                                } else {
                                    CachedSticker2dEntry::SkippedOrFailed { imported_at }
                                }
                            }
                            Err(err) => {
                                tracing::warn!(
                                    "skipping invalid 2D sticker sidecar {acc_id}: {err}"
                                );
                                CachedSticker2dEntry::SkippedOrFailed { imported_at }
                            }
                        }
                    }
                    Ok(_) => CachedSticker2dEntry::SkippedOrFailed { imported_at },
                    Err(err) => {
                        tracing::warn!(
                            "could not load 2D wardrobe sidecar {acc_id} in {}: {err}",
                            profile_dir.display()
                        );
                        CachedSticker2dEntry::SkippedOrFailed { imported_at }
                    }
                }
            };
            self.entries.insert(key.clone(), next_entry);
        }

        match self.entries.get(&key) {
            Some(CachedSticker2dEntry::Ready(asset)) => Some(asset.as_ref()),
            _ => None,
        }
    }
}

/// Evaluate deterministic 2D `(dy_design, d_angle_rad)` animation offsets for a custom sidecar's
/// `anim` mode (`None`, `Float`, `Bob`, `Sway`, `Spin`) from `elapsed_secs`.
#[inline]
pub fn evaluate_sidecar_anim_2d(anim: WardrobeSidecarAnim, elapsed_secs: f32) -> (f32, f32) {
    let t = if elapsed_secs.is_finite() {
        elapsed_secs
    } else {
        0.0
    };
    match anim {
        WardrobeSidecarAnim::None => (0.0, 0.0),
        WardrobeSidecarAnim::Float => {
            let phase = (t * 2.6).rem_euclid(TAU);
            (-phase.sin() * 3.2, 0.0)
        }
        WardrobeSidecarAnim::Bob => {
            let phase = (t * 3.6).rem_euclid(TAU);
            (-phase.sin() * 2.6, (phase * 0.5).cos() * 0.055)
        }
        WardrobeSidecarAnim::Sway => {
            let phase = (t * 3.12).rem_euclid(TAU);
            (0.0, phase.sin() * 0.095)
        }
        WardrobeSidecarAnim::Spin => {
            let angle = (t * 1.1).rem_euclid(TAU);
            (0.0, angle)
        }
    }
}
