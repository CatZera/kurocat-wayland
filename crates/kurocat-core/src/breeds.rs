//! Built-in KuroCat breed palettes and lookup helpers.
//!
//! Colors match official KuroCat `builtinCats` palettes as `[u8; 4]` RGBA tuples
//! so `PetRenderer` implementations and the `Panel Process` UI selector share
//! one canonical catalog.

use serde::{Deserialize, Serialize};

/// 8-bit straight-alpha RGBA color (`[r, g, b, a]`).
pub type Rgba = [u8; 4];

/// Default official `catBreed` identifier.
pub const DEFAULT_BREED_ID: &str = "black";

/// Coat marking pattern used by procedural 2D `PetRenderer` backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BreedPattern {
    Solid,
    Bicolor,
    Tabby,
    Calico,
    Tuxedo,
    Siamese,
}

/// Official `collarColor` neck accessory color (`"none" | "red" | "blue" | "pink" | "green"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CollarColor {
    #[default]
    None,
    Red,
    Blue,
    Pink,
    Green,
}

impl CollarColor {
    /// All selectable official `collarColor` options in UI display order.
    pub const ALL: [Self; 5] = [Self::None, Self::Red, Self::Blue, Self::Pink, Self::Green];

    /// Parse an official `collarColor` setting/wire string (falling back to [`CollarColor::None`]).
    pub fn from_wire_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "red" => Self::Red,
            "blue" => Self::Blue,
            "pink" => Self::Pink,
            "green" => Self::Green,
            _ => Self::None,
        }
    }

    /// Official wire / `settings.json` string identifier.
    pub const fn as_wire_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Red => "red",
            Self::Blue => "blue",
            Self::Pink => "pink",
            Self::Green => "green",
        }
    }

    /// Returns `(strap_fill_rgba, strap_edge_rgba)` matching official KuroCat collar palettes,
    /// or `Option::None` when no collar is worn.
    pub const fn strap_colors(self) -> Option<(Rgba, Rgba)> {
        match self {
            Self::None => Option::None,
            Self::Red => Some((rgba(0xC9, 0x38, 0x2E, 0xFF), rgba(0x8D, 0x1F, 0x18, 0xFF))),
            Self::Blue => Some((rgba(0x47, 0x7C, 0xC0, 0xFF), rgba(0x2B, 0x54, 0x8A, 0xFF))),
            Self::Pink => Some((rgba(0xE4, 0x7C, 0x99, 0xFF), rgba(0xB5, 0x50, 0x6D, 0xFF))),
            Self::Green => Some((rgba(0x45, 0x8F, 0x5F, 0xFF), rgba(0x2A, 0x61, 0x3D, 0xFF))),
        }
    }
}

/// Complete `[u8; 4]` RGBA color palette and metadata for a KuroCat breed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct BreedPalette {
    /// Canonical `catBreed` ID persisted in `settings.json` and Visit wire frames.
    pub id: &'static str,
    /// Localized Chinese display name.
    pub name_zh: &'static str,
    /// English display name.
    pub name_en: &'static str,
    /// Coat pattern archetype.
    pub pattern: BreedPattern,
    /// Main body, head, and limb fur color.
    pub fur_primary: Rgba,
    /// Secondary coat color (stripes, mask, points, or primary patches).
    pub fur_secondary: Rgba,
    /// Alternate patch color (e.g. dark charcoal patches on calico).
    pub fur_patch_alt: Rgba,
    /// Chest bib, belly, and muzzle highlight color.
    pub belly_muzzle: Rgba,
    /// Inner ear pinna tint.
    pub inner_ear: Rgba,
    /// Nose leather and paw toe-bean pad color.
    pub nose_paw_pads: Rgba,
    /// Primary iris color.
    pub eyes: Rgba,
    /// Silhouette / limb crease stroke color.
    pub outline: Rgba,
    /// Signature collar / badge accent color.
    pub collar_accent: Rgba,
}

const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Rgba {
    [r, g, b, a]
}

pub const BLACK_PALETTE: BreedPalette = BreedPalette {
    id: "black",
    name_zh: "小黑猫",
    name_en: "Black (Kuro)",
    pattern: BreedPattern::Solid,
    fur_primary: rgba(0x14, 0x13, 0x14, 0xFF),
    fur_secondary: rgba(0x1F, 0x1E, 0x21, 0xFF),
    fur_patch_alt: rgba(0x1F, 0x1E, 0x21, 0xFF),
    belly_muzzle: rgba(0x20, 0x1F, 0x22, 0xFF),
    inner_ear: rgba(0x3B, 0x2D, 0x33, 0xFF),
    nose_paw_pads: rgba(0x36, 0x2C, 0x30, 0xFF),
    eyes: rgba(0xD4, 0xF0, 0x44, 0xFF),
    outline: rgba(0x38, 0x3A, 0x42, 0xFF),
    collar_accent: rgba(0xD2, 0xF2, 0x44, 0xFF),
};

pub const RAGDOLL_PALETTE: BreedPalette = BreedPalette {
    id: "ragdoll",
    name_zh: "布偶猫",
    name_en: "Ragdoll",
    pattern: BreedPattern::Bicolor,
    fur_primary: rgba(0xF6, 0xF0, 0xE6, 0xFF),
    fur_secondary: rgba(0x9A, 0x89, 0x7D, 0xFF),
    fur_patch_alt: rgba(0x94, 0x82, 0x76, 0xFF),
    belly_muzzle: rgba(0xFC, 0xF9, 0xF2, 0xFF),
    inner_ear: rgba(0xF4, 0xC0, 0xC7, 0xFF),
    nose_paw_pads: rgba(0xEE, 0x8E, 0x9E, 0xFF),
    eyes: rgba(0x4B, 0x92, 0xE8, 0xFF),
    outline: rgba(0x5D, 0x51, 0x48, 0xFF),
    collar_accent: rgba(0x7A, 0xC7, 0xFF, 0xFF),
};

pub const ORANGE_TABBY_PALETTE: BreedPalette = BreedPalette {
    id: "orange-tabby",
    name_zh: "大橘猫",
    name_en: "Orange Tabby",
    pattern: BreedPattern::Tabby,
    fur_primary: rgba(0xF2, 0xA4, 0x52, 0xFF),
    fur_secondary: rgba(0xB8, 0x5D, 0x19, 0xFF),
    fur_patch_alt: rgba(0xE3, 0x8C, 0x38, 0xFF),
    belly_muzzle: rgba(0xFD, 0xF6, 0xE8, 0xFF),
    inner_ear: rgba(0xF3, 0xB9, 0xB5, 0xFF),
    nose_paw_pads: rgba(0xEE, 0x8D, 0x98, 0xFF),
    eyes: rgba(0xE0, 0xA2, 0x3B, 0xFF),
    outline: rgba(0x6B, 0x43, 0x22, 0xFF),
    collar_accent: rgba(0xFF, 0xB3, 0x47, 0xFF),
};

pub const CALICO_PALETTE: BreedPalette = BreedPalette {
    id: "calico",
    name_zh: "三花猫",
    name_en: "Calico",
    pattern: BreedPattern::Calico,
    fur_primary: rgba(0xFC, 0xFA, 0xF5, 0xFF),
    fur_secondary: rgba(0xEA, 0x94, 0x46, 0xFF),
    fur_patch_alt: rgba(0x3C, 0x36, 0x34, 0xFF),
    belly_muzzle: rgba(0xFC, 0xFA, 0xF5, 0xFF),
    inner_ear: rgba(0xF2, 0xBF, 0xC4, 0xFF),
    nose_paw_pads: rgba(0xEF, 0x95, 0xA2, 0xFF),
    eyes: rgba(0x8F, 0xC4, 0x5A, 0xFF),
    outline: rgba(0x4F, 0x46, 0x40, 0xFF),
    collar_accent: rgba(0xFF, 0xA6, 0xC1, 0xFF),
};

pub const TUXEDO_PALETTE: BreedPalette = BreedPalette {
    id: "tuxedo",
    name_zh: "奶牛猫",
    name_en: "Tuxedo",
    pattern: BreedPattern::Tuxedo,
    fur_primary: rgba(0x1D, 0x1F, 0x24, 0xFF),
    fur_secondary: rgba(0x15, 0x17, 0x1B, 0xFF),
    fur_patch_alt: rgba(0xFA, 0xF9, 0xF5, 0xFF),
    belly_muzzle: rgba(0xFA, 0xF9, 0xF5, 0xFF),
    inner_ear: rgba(0xDF, 0xB6, 0xBC, 0xFF),
    nose_paw_pads: rgba(0xEE, 0x9A, 0xA6, 0xFF),
    eyes: rgba(0xA2, 0xD8, 0x54, 0xFF),
    outline: rgba(0x14, 0x15, 0x19, 0xFF),
    collar_accent: rgba(0x7E, 0xE8, 0xA6, 0xFF),
};

pub const SIAMESE_PALETTE: BreedPalette = BreedPalette {
    id: "siamese",
    name_zh: "暹罗猫",
    name_en: "Siamese",
    pattern: BreedPattern::Siamese,
    fur_primary: rgba(0xF3, 0xEA, 0xDB, 0xFF),
    fur_secondary: rgba(0x4A, 0x38, 0x2C, 0xFF),
    fur_patch_alt: rgba(0x2C, 0x20, 0x18, 0xFF),
    belly_muzzle: rgba(0xCB, 0xB9, 0xA0, 0xFF),
    inner_ear: rgba(0xBF, 0xA4, 0x94, 0xFF),
    nose_paw_pads: rgba(0x3C, 0x2B, 0x22, 0xFF),
    eyes: rgba(0x56, 0x98, 0xEC, 0xFF),
    outline: rgba(0x4C, 0x3B, 0x30, 0xFF),
    collar_accent: rgba(0x72, 0xC4, 0xFF, 0xFF),
};

pub const WHITE_PALETTE: BreedPalette = BreedPalette {
    id: "white",
    name_zh: "小白猫",
    name_en: "Snow White",
    pattern: BreedPattern::Solid,
    fur_primary: rgba(0xFA, 0xF9, 0xF7, 0xFF),
    fur_secondary: rgba(0xEC, 0xE8, 0xE1, 0xFF),
    fur_patch_alt: rgba(0xEC, 0xE8, 0xE1, 0xFF),
    belly_muzzle: rgba(0xFF, 0xFF, 0xFF, 0xFF),
    inner_ear: rgba(0xF5, 0xC2, 0xC9, 0xFF),
    nose_paw_pads: rgba(0xF2, 0x9A, 0xA7, 0xFF),
    eyes: rgba(0x56, 0xB4, 0xF5, 0xFF),
    outline: rgba(0x6E, 0x65, 0x5F, 0xFF),
    collar_accent: rgba(0x8F, 0xD3, 0xFF, 0xFF),
};

pub const GRAY_PALETTE: BreedPalette = BreedPalette {
    id: "gray",
    name_zh: "英短蓝猫",
    name_en: "British Shorthair",
    pattern: BreedPattern::Solid,
    fur_primary: rgba(0x7B, 0x84, 0x94, 0xFF),
    fur_secondary: rgba(0x63, 0x6C, 0x7C, 0xFF),
    fur_patch_alt: rgba(0x55, 0x5E, 0x6E, 0xFF),
    belly_muzzle: rgba(0x9A, 0xA3, 0xB2, 0xFF),
    inner_ear: rgba(0xD5, 0xA7, 0xB0, 0xFF),
    nose_paw_pads: rgba(0x5C, 0x52, 0x5A, 0xFF),
    eyes: rgba(0xE8, 0x9B, 0x2D, 0xFF),
    outline: rgba(0x3D, 0x43, 0x50, 0xFF),
    collar_accent: rgba(0xF0, 0xA8, 0x3E, 0xFF),
};

const DAFEIYU_COMPAT_PALETTE: BreedPalette = BreedPalette {
    id: "dafeiyu",
    name_zh: "大肥鱼",
    name_en: "Chubby Whale",
    pattern: BreedPattern::Bicolor,
    fur_primary: rgba(0x29, 0x57, 0xA4, 0xFF),
    fur_secondary: rgba(0x1D, 0x32, 0x69, 0xFF),
    fur_patch_alt: rgba(0x5C, 0xC8, 0xFF, 0xFF),
    belly_muzzle: rgba(0xFD, 0xE7, 0xDF, 0xFF),
    inner_ear: rgba(0xFF, 0x6E, 0x94, 0xFF),
    nose_paw_pads: rgba(0xFD, 0xE7, 0xDF, 0xFF),
    eyes: rgba(0x5C, 0xC8, 0xFF, 0xFF),
    outline: rgba(0x16, 0x20, 0x3D, 0xFF),
    collar_accent: rgba(0x5C, 0xC8, 0xFF, 0xFF),
};

const ALL_SELECTABLE_BREEDS: [BreedPalette; 8] = [
    BLACK_PALETTE,
    RAGDOLL_PALETTE,
    ORANGE_TABBY_PALETTE,
    CALICO_PALETTE,
    TUXEDO_PALETTE,
    SIAMESE_PALETTE,
    WHITE_PALETTE,
    GRAY_PALETTE,
];

/// Returns the built-in catalog of selectable cat breeds for the UI selector.
pub fn all_breeds() -> &'static [BreedPalette] {
    &ALL_SELECTABLE_BREEDS
}

/// Look up a `BreedPalette` by official `catBreed` ID or common alias.
///
/// Unrecognized or empty breed IDs fall back to `black`.
pub fn breed_palette(breed_id: &str) -> BreedPalette {
    match breed_id.trim().to_ascii_lowercase().as_str() {
        "black" | "kuro" => BLACK_PALETTE,
        "ragdoll" => RAGDOLL_PALETTE,
        "orange-tabby" | "orange_tabby" | "orange" | "ginger" => ORANGE_TABBY_PALETTE,
        "calico" => CALICO_PALETTE,
        "tuxedo" => TUXEDO_PALETTE,
        "siamese" => SIAMESE_PALETTE,
        "white" => WHITE_PALETTE,
        "gray" | "grey" | "british" | "british-shorthair" | "british_shorthair" => GRAY_PALETTE,
        "dafeiyu" => DAFEIYU_COMPAT_PALETTE,
        _ => BLACK_PALETTE,
    }
}

/// Normalize a user-selected breed alias to its canonical `catBreed` ID (falling back to `"black"`).
pub fn canonical_breed_id(breed_id: &str) -> &'static str {
    breed_palette(breed_id).id
}

/// Return the next canonical `catBreed` ID in [`all_breeds()`] cycle order.
pub fn next_breed_id(breed_id: &str) -> &'static str {
    let cur = canonical_breed_id(breed_id);
    let catalog = all_breeds();
    let idx = catalog.iter().position(|b| b.id == cur).unwrap_or(0);
    catalog[(idx + 1) % catalog.len()].id
}

/// Returns `true` when `breed_id` resolves to one of the fluffy long-haired / plush-coated
/// built-in breeds (`"gray"` / British Shorthair, `"ragdoll"`, or `"white"`) that activate
/// volumetric 3D `PlushShells` by default.
pub fn is_fluffy_plush_breed(breed_id: &str) -> bool {
    if breed_id.trim().eq_ignore_ascii_case("dafeiyu") {
        return false;
    }
    matches!(canonical_breed_id(breed_id), "gray" | "ragdoll" | "white")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn resolves_all_official_ids_and_aliases() {
        assert_eq!(breed_palette("black").id, "black");
        assert_eq!(breed_palette("kuro").id, "black");
        assert_eq!(breed_palette("  KURO ").id, "black");

        assert_eq!(breed_palette("calico").id, "calico");
        assert_eq!(breed_palette("orange").id, "orange-tabby");
        assert_eq!(breed_palette("ginger").id, "orange-tabby");
        assert_eq!(breed_palette("orange-tabby").id, "orange-tabby");

        assert_eq!(breed_palette("siamese").id, "siamese");
        assert_eq!(breed_palette("white").id, "white");
        assert_eq!(breed_palette("tuxedo").id, "tuxedo");

        assert_eq!(breed_palette("gray").id, "gray");
        assert_eq!(breed_palette("grey").id, "gray");
        assert_eq!(breed_palette("british").id, "gray");
        assert_eq!(breed_palette("british-shorthair").id, "gray");

        assert_eq!(breed_palette("ragdoll").id, "ragdoll");
        assert_eq!(breed_palette("dafeiyu").id, "dafeiyu");
    }

    #[test]
    fn unknown_and_empty_breeds_fallback_to_black() {
        assert_eq!(breed_palette(""), BLACK_PALETTE);
        assert_eq!(breed_palette("   "), BLACK_PALETTE);
        assert_eq!(breed_palette("naiwa"), BLACK_PALETTE);
        assert_eq!(breed_palette("custom-skin-42"), BLACK_PALETTE);
    }

    #[test]
    fn catalog_contains_unique_opaque_palettes() {
        let catalog = all_breeds();
        assert_eq!(catalog.len(), 8);

        let mut seen = HashSet::new();
        for b in catalog {
            assert!(seen.insert(b.id), "duplicate breed id: {}", b.id);
            assert_eq!(breed_palette(b.id), *b);
            assert_eq!(b.fur_primary[3], 0xFF);
            assert_eq!(b.fur_secondary[3], 0xFF);
            assert_eq!(b.belly_muzzle[3], 0xFF);
            assert_eq!(b.inner_ear[3], 0xFF);
            assert_eq!(b.nose_paw_pads[3], 0xFF);
            assert_eq!(b.eyes[3], 0xFF);
            assert_eq!(b.outline[3], 0xFF);
            assert_eq!(b.collar_accent[3], 0xFF);
        }
    }

    #[test]
    fn fluffy_plush_breeds_activate_only_for_gray_ragdoll_and_white() {
        assert!(is_fluffy_plush_breed("gray"));
        assert!(is_fluffy_plush_breed("british-shorthair"));
        assert!(is_fluffy_plush_breed("ragdoll"));
        assert!(is_fluffy_plush_breed("white"));

        for smooth in [
            "black",
            "kuro",
            "orange-tabby",
            "calico",
            "tuxedo",
            "siamese",
            "dafeiyu",
        ] {
            assert!(
                !is_fluffy_plush_breed(smooth),
                "expected smooth-coat breed `{smooth}` not to default-enable plush fur shells"
            );
        }
    }
}
