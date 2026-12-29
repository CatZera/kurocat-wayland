//! Lossless **Wardrobe Loadout** (`~/.config/kuro-cat-pet/wardrobe.json`) and
//! `wardrobe-accessories/` sidecar metadata, transform clamping, color presets,
//! and catalog definitions for all 12 official built-in 2D/3D accessories + `headset`
//! (ADR 0002, ADR 0010).

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Cursor, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use image::{ImageFormat, ImageReader, Limits};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::profile::{atomic_write_bytes, ProfileError};

/// Maximum permitted raw `.glb` binary payload size (12 MiB, ADR 0010).
pub const MAX_GLB_PAYLOAD_BYTES: usize = 12 * 1024 * 1024;

/// Maximum permitted raw 2D sticker image file size (4 MiB).
pub const MAX_STICKER_PAYLOAD_BYTES: usize = 4 * 1024 * 1024;

/// Maximum permitted width or height (pixels) for a local 2D sticker image (`2048 x 2048`).
pub const MAX_STICKER_IMAGE_DIM: u32 = 2048;

/// Maximum permitted `wardrobe-accessories/<id>.json` sidecar JSON size (20 MiB: 16 MiB Base64
/// for a 12 MiB `.glb` plus JSON envelope headroom).
pub const MAX_SIDECAR_JSON_BYTES: usize = 20 * 1024 * 1024;

/// Binary glTF 2.0 container magic header (`"glTF"`, `0x46546C67` little-endian).
pub const GLB_MAGIC: [u8; 4] = *b"glTF";

/// PNG 8-byte signature header (`\x89PNG\r\n\x1a\n`).
pub const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// JPEG 3-byte SOI + marker prefix (`\xff\xd8\xff`).
pub const JPEG_MAGIC: [u8; 3] = [0xFF, 0xD8, 0xFF];

/// Canonical `data:` URL prefix used inside `wardrobe-accessories/<id>.json` sidecars.
pub const GLB_DATA_URL_PREFIX: &str = "data:model/gltf-binary;base64,";

/// Filename of the shared **Wardrobe Loadout** inside `~/.config/kuro-cat-pet/`.
pub const WARDROBE_FILE_NAME: &str = "wardrobe.json";

/// Subdirectory holding heavy `.glb` / procedural sidecar JSON specs (`wardrobe-accessories/<id>.json`).
pub const WARDROBE_ACCESSORIES_DIR_NAME: &str = "wardrobe-accessories";

/// Default official KuroCat Skin Plaza base URL stored in `wardrobe.json`.
pub const DEFAULT_PLAZA_BASE_URL: &str = "https://kurocat.org/skins";

/// Unimplemented upstream mini-game profile files that must never be modified or deleted (ADR 0002).
pub const UNTOUCHED_MINIGAME_FILES: &[&str] = &[
    "fishing.json",
    "aquarium.json",
    "knitting.json",
    "companion_memory.json",
];

/// Minimum normalized per-slot X/Y offset (`-1.0..=1.0`).
pub const WARDROBE_OFFSET_MIN: f32 = -1.0;

/// Maximum normalized per-slot X/Y offset (`-1.0..=1.0`).
pub const WARDROBE_OFFSET_MAX: f32 = 1.0;

/// Default per-slot X/Y offset (`0.0`).
pub const WARDROBE_OFFSET_DEFAULT: f32 = 0.0;

/// Minimum per-slot scale multiplier (`0.5..=1.8`).
pub const WARDROBE_SCALE_MIN: f32 = 0.5;

/// Maximum per-slot scale multiplier (`0.5..=1.8`).
pub const WARDROBE_SCALE_MAX: f32 = 1.8;

/// Default per-slot scale multiplier (`1.0`).
pub const WARDROBE_SCALE_DEFAULT: f32 = 1.0;

/// JSON key inside `AccessoryLoadout.transforms` used for the `headset` boolean toggle slot.
pub const HEADSET_SLOT_KEY: &str = "headset";

fn default_plaza_base_url() -> String {
    DEFAULT_PLAZA_BASE_URL.to_string()
}

fn default_transform_scale() -> f32 {
    WARDROBE_SCALE_DEFAULT
}

fn serialize_clean_f32<S>(val: &f32, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    let clean = if val.is_finite() {
        (f64::from(*val) * 100_000.0).round() / 100_000.0
    } else {
        0.0
    };
    serializer.serialize_f64(clean)
}

///Clamp a raw wardrobe X or Y anchor offset into `-1.0..=1.0` (`0.0` fallback for non-finite values).
#[inline]
pub fn clamp_wardrobe_offset(raw: f32) -> f32 {
    if raw.is_finite() {
        raw.clamp(WARDROBE_OFFSET_MIN, WARDROBE_OFFSET_MAX)
    } else {
        WARDROBE_OFFSET_DEFAULT
    }
}

/// Clamp a raw wardrobe scale multiplier into `0.5..=1.8` (`1.0` fallback for non-finite values).
#[inline]
pub fn clamp_wardrobe_scale(raw: f32) -> f32 {
    if raw.is_finite() {
        raw.clamp(WARDROBE_SCALE_MIN, WARDROBE_SCALE_MAX)
    } else {
        WARDROBE_SCALE_DEFAULT
    }
}

/// Parse a `#RRGGBB` or `#RGB` CSS hex color string into `[r, g, b]` bytes.
pub fn parse_hex_rgb_u8(raw: &str) -> Option<[u8; 3]> {
    let trimmed = raw.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if !hex.is_ascii() {
        return None;
    }
    match hex.len() {
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some([r, g, b])
        }
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()?;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()?;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()?;
            Some([r * 17, g * 17, b * 17])
        }
        _ => None,
    }
}

/// Normalize a `#RRGGBB` or `#RGB` CSS hex color string to canonical lowercase `#rrggbb`.
pub fn normalize_hex_color(raw: &str) -> Option<String> {
    let [r, g, b] = parse_hex_rgb_u8(raw)?;
    Some(format!("#{r:02x}{g:02x}{b:02x}"))
}

/// Attachment slot for 3D **Wardrobe Loadout** accessories (`"headTop"`, `"face"`, `"neck"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum WardrobeSlot {
    #[serde(rename = "headTop", alias = "head_top")]
    HeadTop,
    #[serde(rename = "face")]
    Face,
    #[serde(rename = "neck")]
    Neck,
}

impl WardrobeSlot {
    /// All 3 primary accessory slots in UI display order.
    pub const ALL: [Self; 3] = [Self::HeadTop, Self::Face, Self::Neck];

    /// Official `wardrobe.json` camelCase slot key (`"headTop" | "face" | "neck"`).
    pub const fn as_wire_str(self) -> &'static str {
        match self {
            Self::HeadTop => "headTop",
            Self::Face => "face",
            Self::Neck => "neck",
        }
    }

    /// Parse an official `wardrobe.json` slot key (`"headTop"`, `"face"`, `"neck"`).
    pub fn from_wire_str(raw: &str) -> Option<Self> {
        match raw.trim() {
            "headTop" | "head_top" | "headtop" => Some(Self::HeadTop),
            "face" => Some(Self::Face),
            "neck" => Some(Self::Neck),
            _ => None,
        }
    }

    /// Chinese display label for the **Panel Process** Wardrobe tab.
    pub const fn name_zh(self) -> &'static str {
        match self {
            Self::HeadTop => "头顶头饰",
            Self::Face => "面部眼镜",
            Self::Neck => "颈部领结",
        }
    }

    /// English display label for the **Panel Process** Wardrobe tab.
    pub const fn name_en(self) -> &'static str {
        match self {
            Self::HeadTop => "Head Top",
            Self::Face => "Face",
            Self::Neck => "Neck",
        }
    }

    /// Representative icon/emoji for the slot filter chip.
    pub const fn emoji(self) -> &'static str {
        match self {
            Self::HeadTop => "🎩",
            Self::Face => "👓",
            Self::Neck => "🎀",
        }
    }
}

/// User-adjustable per-slot anchor offset (`x`, `y` in `-1.0..=1.0`) and uniform `scale` (`0.5..=1.8`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WardrobeTransform {
    #[serde(default, serialize_with = "serialize_clean_f32")]
    pub x: f32,
    #[serde(default, serialize_with = "serialize_clean_f32")]
    pub y: f32,
    #[serde(
        default = "default_transform_scale",
        serialize_with = "serialize_clean_f32"
    )]
    pub scale: f32,
}

impl Default for WardrobeTransform {
    fn default() -> Self {
        Self {
            x: WARDROBE_OFFSET_DEFAULT,
            y: WARDROBE_OFFSET_DEFAULT,
            scale: WARDROBE_SCALE_DEFAULT,
        }
    }
}

impl WardrobeTransform {
    /// Construct a clamped [`WardrobeTransform`].
    pub fn new(x: f32, y: f32, scale: f32) -> Self {
        Self {
            x: clamp_wardrobe_offset(x),
            y: clamp_wardrobe_offset(y),
            scale: clamp_wardrobe_scale(scale),
        }
    }

    /// Clamp `x`, `y`, and `scale` in place to safe finite bounds.
    pub fn normalize(&mut self) {
        self.x = clamp_wardrobe_offset(self.x);
        self.y = clamp_wardrobe_offset(self.y);
        self.scale = clamp_wardrobe_scale(self.scale);
    }

    /// Return a clamped copy of this [`WardrobeTransform`].
    #[inline]
    pub fn normalized(mut self) -> Self {
        self.normalize();
        self
    }

    /// Returns `true` when `(x, y, scale)` is within `0.005` of `(0.0, 0.0, 1.0)`
    /// (matching official KuroCat `isDefaultTransform`).
    #[inline]
    pub fn is_default(self) -> bool {
        let c = self.normalized();
        c.x.abs() < 0.005 && c.y.abs() < 0.005 && (c.scale - 1.0).abs() < 0.005
    }
}

/// Catalog metadata for one of the 12 official built-in 2D/3D accessories.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinAccessoryMeta {
    pub id: &'static str,
    pub slot: WardrobeSlot,
    pub name_zh: &'static str,
    pub name_en: &'static str,
    pub description_zh: &'static str,
    pub emoji: &'static str,
    pub default_color: &'static str,
    pub default_accent: &'static str,
    pub recolorable: bool,
}

/// Catalog metadata for the built-in `headset` boolean toggle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinHeadsetMeta {
    pub id: &'static str,
    pub name_zh: &'static str,
    pub name_en: &'static str,
    pub description_zh: &'static str,
    pub emoji: &'static str,
}

/// Metadata for the built-in 2D/3D neon gaming headset (`headset: bool`).
pub const BUILTIN_HEADSET_META: BuiltinHeadsetMeta = BuiltinHeadsetMeta {
    id: HEADSET_SLOT_KEY,
    name_zh: "霓虹电竞耳机",
    name_en: "Neon Gaming Headset",
    description_zh: "贴合双耳曲线的立体电竞头戴耳机，配荧光呼吸灯环与弯折麦克风。",
    emoji: "🎧",
};

/// Complete catalog of all 12 official built-in 2D/3D accessories across `headTop` (8), `face` (3), and `neck` (1).
pub const BUILTIN_ACCESSORIES: [BuiltinAccessoryMeta; 12] = [
    BuiltinAccessoryMeta {
        id: "witch-hat",
        slot: WardrobeSlot::HeadTop,
        name_zh: "星夜小巫师帽",
        name_en: "Witch Hat",
        description_zh: "微弯尖顶宽檐巫师帽 + 金色星带扣，支持自定义帽身与星带配色。",
        emoji: "🧙",
        default_color: "#2d214a",
        default_accent: "#f5c842",
        recolorable: true,
    },
    BuiltinAccessoryMeta {
        id: "beret",
        slot: WardrobeSlot::HeadTop,
        name_zh: "法式奶油贝雷帽",
        name_en: "Cream Beret",
        description_zh: "斜戴软糯画家贝雷帽，配小啾啾与金色徽章，文艺范十足。",
        emoji: "🎨",
        default_color: "#c44552",
        default_accent: "#f5d27a",
        recolorable: true,
    },
    BuiltinAccessoryMeta {
        id: "sprout",
        slot: WardrobeSlot::HeadTop,
        name_zh: "幸运小发芽",
        name_en: "Lucky Sprout",
        description_zh: "双片立体嫩绿小叶子，随呼吸、歪头与敲键盘轻柔弹性晃动。",
        emoji: "🌱",
        default_color: "#66cc52",
        default_accent: "#b4f06c",
        recolorable: true,
    },
    BuiltinAccessoryMeta {
        id: "halo",
        slot: WardrobeSlot::HeadTop,
        name_zh: "浮空天使光环",
        name_en: "Angel Halo",
        description_zh: "柔和悬浮在双耳上方的发光金色光环，带缓慢呼吸悬浮动效。",
        emoji: "😇",
        default_color: "#ffe066",
        default_accent: "#fff6c2",
        recolorable: true,
    },
    BuiltinAccessoryMeta {
        id: "straw-hat",
        slot: WardrobeSlot::HeadTop,
        name_zh: "夏日海风草帽",
        name_en: "Straw Hat",
        description_zh: "经典宽檐太阳草帽配丝带蝴蝶结，海岛度假氛围拉满。",
        emoji: "👒",
        default_color: "#e9c87b",
        default_accent: "#d9483b",
        recolorable: true,
    },
    BuiltinAccessoryMeta {
        id: "fish-clip",
        slot: WardrobeSlot::HeadTop,
        name_zh: "招财小鱼发卡",
        name_en: "Fish Clip",
        description_zh: "斜别在右耳旁的立体蓝金小鱼干发夹，不遮耳朵细节又超俏皮。",
        emoji: "🐟",
        default_color: "#48b8e8",
        default_accent: "#ffe27a",
        recolorable: true,
    },
    BuiltinAccessoryMeta {
        id: "chef-hat",
        slot: WardrobeSlot::HeadTop,
        name_zh: "小主厨高帽",
        name_en: "Chef Toque",
        description_zh: "蓬松云朵褶皱大厨高帽，后厨干饭王专属。",
        emoji: "👨‍🍳",
        default_color: "#f8f9fc",
        default_accent: "#e2e6f0",
        recolorable: true,
    },
    BuiltinAccessoryMeta {
        id: "bucket-hat",
        slot: WardrobeSlot::HeadTop,
        name_zh: "软萌奶酪渔夫帽",
        name_en: "Bucket Hat",
        description_zh: "斜檐针织渔夫帽 + 撞色装饰织带，低调又显脸圆。",
        emoji: "🧢",
        default_color: "#f0d89c",
        default_accent: "#c45b47",
        recolorable: true,
    },
    BuiltinAccessoryMeta {
        id: "pixel-shades",
        slot: WardrobeSlot::Face,
        name_zh: "大佬像素黑超墨镜",
        name_en: "Pixel Shades",
        description_zh: "经典阶梯像素墨镜 + 斜向白高光，一秒化身键盘酷哥。",
        emoji: "🕶️",
        default_color: "#111218",
        default_accent: "#ffffff",
        recolorable: false,
    },
    BuiltinAccessoryMeta {
        id: "round-glasses",
        slot: WardrobeSlot::Face,
        name_zh: "学霸金丝圆框眼镜",
        name_en: "Round Glasses",
        description_zh: "纤细金属圆框 + 半透反光镜片，知性气质拉满。",
        emoji: "👓",
        default_color: "#e6be5a",
        default_accent: "#9fdcff",
        recolorable: false,
    },
    BuiltinAccessoryMeta {
        id: "heart-blush",
        slot: WardrobeSlot::Face,
        name_zh: "星光爱心腮红贴",
        name_en: "Heart Blush",
        description_zh: "双颊点缀可爱小桃心与星星贴纸，甜度超标。",
        emoji: "💖",
        default_color: "#ff7fa8",
        default_accent: "#ffe27a",
        recolorable: false,
    },
    BuiltinAccessoryMeta {
        id: "red-bowtie",
        slot: WardrobeSlot::Neck,
        name_zh: "绅士丝绒蝴蝶领结",
        name_en: "Velvet Bowtie",
        description_zh: "立体双翼蝴蝶结配金属中心扣与颈带，自由换色适配各种毛色。",
        emoji: "🎀",
        default_color: "#d93b48",
        default_accent: "#f5c842",
        recolorable: true,
    },
];

/// Backward-compatible alias for [`BUILTIN_ACCESSORIES`] (all 12 built-ins render in both 2D and 3D).
pub const BUILTIN_3D_ACCESSORIES: [BuiltinAccessoryMeta; 12] = BUILTIN_ACCESSORIES;

/// Curated primary + accent color preset swatch shown in the **Panel Process** Wardrobe tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WardrobeColorPreset {
    pub name_zh: &'static str,
    pub name_en: &'static str,
    pub color: &'static str,
    pub accent: &'static str,
}

/// Curated one-click primary + accent color presets for Wardrobe slot customization.
pub const WARDROBE_COLOR_PRESETS: [WardrobeColorPreset; 8] = [
    WardrobeColorPreset {
        name_zh: "星夜紫金",
        name_en: "Midnight",
        color: "#2d214a",
        accent: "#f5c842",
    },
    WardrobeColorPreset {
        name_zh: "丝绒绯红",
        name_en: "Crimson",
        color: "#d93b48",
        accent: "#f5c842",
    },
    WardrobeColorPreset {
        name_zh: "元气嫩绿",
        name_en: "Sprout",
        color: "#66cc52",
        accent: "#b4f06c",
    },
    WardrobeColorPreset {
        name_zh: "奶酪暖棕",
        name_en: "Cheese",
        color: "#f0d89c",
        accent: "#c45b47",
    },
    WardrobeColorPreset {
        name_zh: "樱花粉金",
        name_en: "Sakura",
        color: "#e87ea1",
        accent: "#fff0c2",
    },
    WardrobeColorPreset {
        name_zh: "海风晴蓝",
        name_en: "Ocean",
        color: "#3d7fd6",
        accent: "#ffe066",
    },
    WardrobeColorPreset {
        name_zh: "奶油纯白",
        name_en: "Cream",
        color: "#f8f9fc",
        accent: "#e2e6f0",
    },
    WardrobeColorPreset {
        name_zh: "暗夜酷黑",
        name_en: "Obsidian",
        color: "#1b1f2a",
        accent: "#52f7d4",
    },
];

/// Look up catalog metadata for a built-in 2D/3D accessory ID (e.g. `"witch-hat"`, `"fish-clip"`, `"heart-blush"`).
pub fn builtin_accessory_meta(id: &str) -> Option<&'static BuiltinAccessoryMeta> {
    let clean = id.trim();
    BUILTIN_ACCESSORIES.iter().find(|item| item.id == clean)
}

/// Return all built-in 2D/3D accessories belonging to `slot`.
pub fn builtin_accessories_for_slot(slot: WardrobeSlot) -> Vec<&'static BuiltinAccessoryMeta> {
    BUILTIN_ACCESSORIES
        .iter()
        .filter(|item| item.slot == slot)
        .collect()
}

/// Returns `true` when `id` is an official built-in 2D/3D accessory valid for `slot`.
pub fn is_builtin_accessory_for_slot(slot: WardrobeSlot, id: &str) -> bool {
    builtin_accessory_meta(id).is_some_and(|meta| meta.slot == slot)
}

/// Backward-compatible alias for [`is_builtin_accessory_for_slot`].
#[inline]
pub fn is_builtin_3d_accessory_for_slot(slot: WardrobeSlot, id: &str) -> bool {
    is_builtin_accessory_for_slot(slot, id)
}

/// Compact equipped community / local `.glb` sidecar reference inside `AccessoryLoadout.community_slot_meta`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommunitySlotMeta {
    pub id: String,
    pub slot: WardrobeSlot,
    pub name: String,
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_code: Option<String>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Metadata entry in `WardrobeState.imported_accessories` referencing a custom or community accessory
/// whose heavy `.glb` / procedural payload lives in `wardrobe-accessories/<id>.json` (ADR 0010).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WardrobeImportedAccessory {
    pub id: String,
    #[serde(default)]
    pub source_skin_id: Option<String>,
    /// `"3d"` or `"2d"`
    #[serde(default)]
    pub dimension: Option<String>,
    /// `"headTop"` | `"face"` | `"neck"` | `"headset"`
    pub slot: String,
    /// Built-in accessory ID, `"custom"`, or `"community:<id>"` matching `wardrobe-accessories/<clean>.json`
    pub accessory_id: String,
    pub name: String,
    #[serde(default)]
    pub short_code: Option<String>,
    /// `"glb_3d"` | `"procedural_3d"` | `"sticker_2d"`
    #[serde(default)]
    pub community_mode: Option<String>,
    #[serde(default)]
    pub has_community_spec: bool,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub accent: Option<String>,
    #[serde(default)]
    pub transform: Option<WardrobeTransform>,
    #[serde(default)]
    pub has_custom_image: bool,
    #[serde(default)]
    pub image_hash: Option<String>,
    #[serde(default)]
    pub imported_at: u64,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl WardrobeImportedAccessory {
    /// Returns `true` when this imported entry references a `wardrobe-accessories/<id>.json`
    /// sidecar (`has_community_spec` or `community_mode` in `"glb_3d" | "sticker_2d" | "procedural_3d"`).
    #[inline]
    pub fn is_sidecar(&self) -> bool {
        self.has_community_spec
            || matches!(
                self.community_mode.as_deref(),
                Some("glb_3d" | "sticker_2d" | "procedural_3d")
            )
    }
}

/// Equipped **Wardrobe Loadout** object (`activeAccessories` in official `wardrobe.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AccessoryLoadout {
    #[serde(default)]
    pub head_top: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_top_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_top_accent: Option<String>,
    #[serde(default)]
    pub face: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face_accent: Option<String>,
    #[serde(default)]
    pub neck: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub neck_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub neck_accent: Option<String>,
    #[serde(default)]
    pub headset: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub transforms: BTreeMap<String, WardrobeTransform>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub community_slot_meta: BTreeMap<String, CommunitySlotMeta>,

    /// Preserves `customSlotMeta`, `customSticker`, and any future fields losslessly (ADR 0002).
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl AccessoryLoadout {
    /// Normalize blank slot strings to `None` and clamp all transforms to valid bounds in place
    /// without altering unknown `extra` fields.
    pub fn normalize(&mut self) {
        self.head_top = self
            .head_top
            .take()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        self.face = self
            .face
            .take()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        self.neck = self
            .neck
            .take()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        self.head_top_color = self.head_top_color.as_deref().and_then(normalize_hex_color);
        self.head_top_accent = self
            .head_top_accent
            .as_deref()
            .and_then(normalize_hex_color);
        self.face_color = self.face_color.as_deref().and_then(normalize_hex_color);
        self.face_accent = self.face_accent.as_deref().and_then(normalize_hex_color);
        self.neck_color = self.neck_color.as_deref().and_then(normalize_hex_color);
        self.neck_accent = self.neck_accent.as_deref().and_then(normalize_hex_color);

        for tf in self.transforms.values_mut() {
            tf.normalize();
        }
    }

    /// Consume and return a normalized [`AccessoryLoadout`].
    pub fn normalized(mut self) -> Self {
        self.normalize();
        self
    }

    /// Return the currently equipped built-in or custom accessory ID on `slot`, if any.
    pub fn equipped_slot(&self, slot: WardrobeSlot) -> Option<&str> {
        let direct = match slot {
            WardrobeSlot::HeadTop => self.head_top.as_deref(),
            WardrobeSlot::Face => self.face.as_deref(),
            WardrobeSlot::Neck => self.neck.as_deref(),
        }
        .map(str::trim)
        .filter(|s| !s.is_empty());

        direct.or_else(|| {
            self.community_slot_meta
                .get(slot.as_wire_str())
                .map(|m| m.id.trim())
                .filter(|s| !s.is_empty())
        })
    }

    /// Whether the neon gaming headset is currently enabled.
    #[inline]
    pub fn headset_enabled(&self) -> bool {
        self.headset
    }

    /// Explicit custom primary color override (`#rrggbb`) configured on `slot`, if any.
    pub fn slot_color(&self, slot: WardrobeSlot) -> Option<&str> {
        match slot {
            WardrobeSlot::HeadTop => self.head_top_color.as_deref(),
            WardrobeSlot::Face => self.face_color.as_deref(),
            WardrobeSlot::Neck => self.neck_color.as_deref(),
        }
    }

    /// Explicit custom accent color override (`#rrggbb`) configured on `slot`, if any.
    pub fn slot_accent(&self, slot: WardrobeSlot) -> Option<&str> {
        match slot {
            WardrobeSlot::HeadTop => self.head_top_accent.as_deref(),
            WardrobeSlot::Face => self.face_accent.as_deref(),
            WardrobeSlot::Neck => self.neck_accent.as_deref(),
        }
    }

    /// Effective `(primary_hex, accent_hex)` colors for `slot`, combining user overrides
    /// with the equipped built-in accessory's catalog defaults.
    pub fn effective_slot_colors(&self, slot: WardrobeSlot) -> (String, String) {
        let meta = self.equipped_slot(slot).and_then(builtin_accessory_meta);
        let (fallback_col, fallback_acc) = match (meta, slot) {
            (Some(m), _) => (m.default_color, m.default_accent),
            (None, WardrobeSlot::HeadTop) => ("#2d214a", "#f5c842"),
            (None, WardrobeSlot::Face) => ("#111218", "#ffffff"),
            (None, WardrobeSlot::Neck) => ("#d93b48", "#f5c842"),
        };

        let col = self
            .slot_color(slot)
            .and_then(normalize_hex_color)
            .unwrap_or_else(|| fallback_col.to_string());
        let acc = self
            .slot_accent(slot)
            .and_then(normalize_hex_color)
            .unwrap_or_else(|| fallback_acc.to_string());
        (col, acc)
    }

    /// Clamped [`WardrobeTransform`] for `slot` (defaulting to `(0.0, 0.0, 1.0)` when unset).
    pub fn slot_transform(&self, slot: WardrobeSlot) -> WardrobeTransform {
        self.transforms
            .get(slot.as_wire_str())
            .copied()
            .map(WardrobeTransform::normalized)
            .unwrap_or_default()
    }

    /// Clamped [`WardrobeTransform`] for the `headset` slot (defaulting to `(0.0, 0.0, 1.0)`).
    pub fn headset_transform(&self) -> WardrobeTransform {
        self.transforms
            .get(HEADSET_SLOT_KEY)
            .copied()
            .map(WardrobeTransform::normalized)
            .unwrap_or_default()
    }

    /// Returns `true` when `headset` or any `headTop` / `face` / `neck` accessory is equipped.
    pub fn has_any_equipped(&self) -> bool {
        self.headset_enabled()
            || WardrobeSlot::ALL
                .into_iter()
                .any(|slot| self.equipped_slot(slot).is_some())
    }
}

/// Lossless `Drop-In Profile` representation of `~/.config/kuro-cat-pet/wardrobe.json` (ADR 0002, ADR 0010).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WardrobeState {
    #[serde(default = "default_plaza_base_url")]
    pub plaza_base_url: String,
    #[serde(default)]
    pub active_accessories: AccessoryLoadout,
    #[serde(default)]
    pub active_asset_skin_id: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub skin_accessories: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub skin_asset_owners: BTreeMap<String, String>,
    #[serde(default)]
    pub imported_skins: Vec<serde_json::Value>,
    #[serde(default)]
    pub imported_accessories: Vec<WardrobeImportedAccessory>,

    /// Preserves every unknown / future top-level field in `wardrobe.json` losslessly.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Default for WardrobeState {
    fn default() -> Self {
        Self {
            plaza_base_url: default_plaza_base_url(),
            active_accessories: AccessoryLoadout::default(),
            active_asset_skin_id: None,
            skin_accessories: BTreeMap::new(),
            skin_asset_owners: BTreeMap::new(),
            imported_skins: Vec::new(),
            imported_accessories: Vec::new(),
            extra: serde_json::Map::new(),
        }
    }
}

impl WardrobeState {
    /// Wrap a standalone [`AccessoryLoadout`] (e.g. synced from a visiting friend) into a [`WardrobeState`].
    pub fn from_loadout(mut loadout: AccessoryLoadout) -> Self {
        loadout.normalize();
        Self {
            active_accessories: loadout,
            ..Self::default()
        }
    }

    /// Normalize `plaza_base_url`, active loadout fields, and imported accessory transforms in place
    /// while preserving all unknown fields in `extra`.
    pub fn normalize(&mut self) {
        let trimmed_url = self.plaza_base_url.trim().trim_end_matches('/');
        if trimmed_url.is_empty() {
            self.plaza_base_url = default_plaza_base_url();
        } else {
            self.plaza_base_url = trimmed_url.to_string();
        }
        self.active_accessories.normalize();
        for item in &mut self.imported_accessories {
            if let Some(tf) = &mut item.transform {
                tf.normalize();
            }
        }
    }

    /// Consume and return a normalized [`WardrobeState`].
    pub fn normalized(mut self) -> Self {
        self.normalize();
        self
    }

    /// Return the currently equipped built-in or custom accessory ID on `slot`, if any.
    pub fn equipped_slot(&self, slot: WardrobeSlot) -> Option<&str> {
        self.active_accessories.equipped_slot(slot)
    }

    /// Look up an imported accessory entry matching either `entry.id` or `entry.accessory_id`.
    pub fn imported_accessory_for_id(&self, id: &str) -> Option<&WardrobeImportedAccessory> {
        let clean = id.trim();
        if clean.is_empty() {
            return None;
        }
        self.imported_accessories
            .iter()
            .find(|a| a.accessory_id == clean || a.id == clean)
    }

    /// Return all imported 3D `.glb` sidecar accessories (`mode == "glb_3d"`), optionally filtered by `slot`.
    pub fn imported_glb_accessories(
        &self,
        slot_filter: Option<WardrobeSlot>,
    ) -> Vec<&WardrobeImportedAccessory> {
        self.imported_accessories
            .iter()
            .filter(|a| {
                let is_3d = a.dimension.as_deref() != Some("2d");
                let is_glb = a.community_mode.as_deref() == Some("glb_3d")
                    || (a.has_community_spec && a.community_mode.is_none());
                let slot_matches = match slot_filter {
                    Some(slot) => WardrobeSlot::from_wire_str(&a.slot) == Some(slot),
                    None => WardrobeSlot::from_wire_str(&a.slot).is_some(),
                };
                is_3d && is_glb && slot_matches
            })
            .collect()
    }

    /// Return all imported sidecar accessories (`glb_3d`, `sticker_2d`, `procedural_3d`),
    /// optionally filtered by `slot` and deduplicated by `(slot, accessory_id)` so multi-dimension
    /// `sticker_2d` entries (`3d` + `2d`) appear once in UI lists.
    pub fn imported_sidecar_accessories(
        &self,
        slot_filter: Option<WardrobeSlot>,
    ) -> Vec<&WardrobeImportedAccessory> {
        let mut out: Vec<&WardrobeImportedAccessory> = Vec::new();
        for a in &self.imported_accessories {
            if !a.is_sidecar() {
                continue;
            }
            let Some(parsed_slot) = WardrobeSlot::from_wire_str(&a.slot) else {
                continue;
            };
            if slot_filter.is_some_and(|wanted| wanted != parsed_slot) {
                continue;
            }
            if let Some(existing_idx) = out.iter().position(|prev| {
                WardrobeSlot::from_wire_str(&prev.slot) == Some(parsed_slot)
                    && prev.accessory_id == a.accessory_id
            }) {
                // Prefer the `"3d"` entry when both `"3d"` and `"2d"` entries exist for `sticker_2d`.
                if out[existing_idx].dimension.as_deref() == Some("2d")
                    && a.dimension.as_deref() != Some("2d")
                {
                    out[existing_idx] = a;
                }
            } else {
                out.push(a);
            }
        }
        out
    }

    /// Equip `item_id` (`Some("witch-hat")`, `Some("community:...")`, etc.) or unequip (`None` / blank) on `slot`.
    ///
    /// When `item_id` matches an imported sidecar accessory (`has_community_spec: true`), populates
    /// `active_accessories.community_slot_meta[slot]` and clears the direct built-in slot string to match
    /// official KuroCat `wardrobe.json` sidecar references.
    /// Switching to a different item or unequipping resets custom color overrides for `slot`
    /// so each accessory starts with its authentic palette; unequipping also clears slot transform.
    /// Returns `true` when the loadout changed.
    pub fn equip_slot(&mut self, slot: WardrobeSlot, item_id: Option<String>) -> bool {
        let clean_next = item_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let slot_key = slot.as_wire_str();
        let matched_sidecar = clean_next.as_deref().and_then(|wanted| {
            self.imported_accessories
                .iter()
                .find(|a| {
                    a.is_sidecar()
                        && (a.accessory_id == wanted || a.id == wanted)
                        && (WardrobeSlot::from_wire_str(&a.slot) == Some(slot)
                            || WardrobeSlot::from_wire_str(&a.slot).is_none())
                })
                .cloned()
        });

        if let Some(acc) = matched_sidecar {
            let target_id = acc.accessory_id;
            let already_same = self
                .active_accessories
                .community_slot_meta
                .get(slot_key)
                .is_some_and(|m| m.id == target_id)
                && match slot {
                    WardrobeSlot::HeadTop => self.active_accessories.head_top.is_none(),
                    WardrobeSlot::Face => self.active_accessories.face.is_none(),
                    WardrobeSlot::Neck => self.active_accessories.neck.is_none(),
                };
            if already_same {
                return false;
            }

            match slot {
                WardrobeSlot::HeadTop => {
                    self.active_accessories.head_top = None;
                    self.active_accessories.head_top_color = None;
                    self.active_accessories.head_top_accent = None;
                }
                WardrobeSlot::Face => {
                    self.active_accessories.face = None;
                    self.active_accessories.face_color = None;
                    self.active_accessories.face_accent = None;
                }
                WardrobeSlot::Neck => {
                    self.active_accessories.neck = None;
                    self.active_accessories.neck_color = None;
                    self.active_accessories.neck_accent = None;
                }
            }

            self.active_accessories.community_slot_meta.insert(
                slot_key.to_string(),
                CommunitySlotMeta {
                    id: target_id,
                    slot,
                    name: acc.name,
                    mode: acc.community_mode.unwrap_or_else(|| "glb_3d".to_string()),
                    short_code: acc.short_code,
                    extra: serde_json::Map::new(),
                },
            );
            if let Some(tf) = acc.transform {
                let clamped = tf.normalized();
                if !clamped.is_default()
                    && !self.active_accessories.transforms.contains_key(slot_key)
                {
                    self.active_accessories
                        .transforms
                        .insert(slot_key.to_string(), clamped);
                }
            }
            return true;
        }

        let current_direct = match slot {
            WardrobeSlot::HeadTop => self.active_accessories.head_top.as_deref(),
            WardrobeSlot::Face => self.active_accessories.face.as_deref(),
            WardrobeSlot::Neck => self.active_accessories.neck.as_deref(),
        };
        let had_community = self
            .active_accessories
            .community_slot_meta
            .contains_key(slot_key);

        if current_direct == clean_next.as_deref() && !had_community {
            return false;
        }

        match slot {
            WardrobeSlot::HeadTop => {
                self.active_accessories.head_top = clean_next.clone();
                self.active_accessories.head_top_color = None;
                self.active_accessories.head_top_accent = None;
            }
            WardrobeSlot::Face => {
                self.active_accessories.face = clean_next.clone();
                self.active_accessories.face_color = None;
                self.active_accessories.face_accent = None;
            }
            WardrobeSlot::Neck => {
                self.active_accessories.neck = clean_next.clone();
                self.active_accessories.neck_color = None;
                self.active_accessories.neck_accent = None;
            }
        }

        self.active_accessories.community_slot_meta.remove(slot_key);
        if clean_next.is_none() {
            self.active_accessories.transforms.remove(slot_key);
        }
        true
    }

    /// Remove imported accessory entries matching `item_id` (by `entry.id` or `entry.accessory_id`)
    /// in memory (including sibling `2d`/`3d` dimension entries sharing the same `(slot, accessory_id)`
    /// for multi-dimension `sticker_2d` sidecars) and unequip any slot currently wearing them,
    /// returning the removed entries.
    pub fn remove_imported_accessory_in_memory(
        &mut self,
        item_id: &str,
    ) -> Vec<WardrobeImportedAccessory> {
        let clean = item_id.trim();
        if clean.is_empty() {
            return Vec::new();
        }
        let sibling_keys: Vec<(String, String)> = self
            .imported_accessories
            .iter()
            .filter(|entry| {
                (entry.id == clean || entry.accessory_id == clean) && entry.is_sidecar()
            })
            .map(|entry| (entry.slot.clone(), entry.accessory_id.clone()))
            .collect();

        let mut removed = Vec::new();
        self.imported_accessories.retain(|entry| {
            let direct_match = entry.id == clean || entry.accessory_id == clean;
            let sibling_match = entry.is_sidecar()
                && sibling_keys
                    .iter()
                    .any(|(slot, acc_id)| entry.slot == *slot && entry.accessory_id == *acc_id);
            if direct_match || sibling_match {
                removed.push(entry.clone());
                false
            } else {
                true
            }
        });

        for item in &removed {
            if let Some(target_slot) = WardrobeSlot::from_wire_str(&item.slot) {
                if self
                    .equipped_slot(target_slot)
                    .is_some_and(|eq| eq == item.accessory_id || eq == item.id)
                {
                    self.equip_slot(target_slot, None);
                }
            } else {
                for slot in WardrobeSlot::ALL {
                    if self
                        .equipped_slot(slot)
                        .is_some_and(|eq| eq == item.accessory_id || eq == item.id)
                    {
                        self.equip_slot(slot, None);
                    }
                }
            }
        }
        removed
    }

    /// Whether the 3D neon gaming headset is currently enabled.
    #[inline]
    pub fn headset_enabled(&self) -> bool {
        self.active_accessories.headset
    }

    /// Enable or disable the 3D neon gaming headset, returning `true` if changed.
    pub fn set_headset_enabled(&mut self, enabled: bool) -> bool {
        if self.active_accessories.headset == enabled {
            return false;
        }
        self.active_accessories.headset = enabled;
        if !enabled {
            self.active_accessories.transforms.remove(HEADSET_SLOT_KEY);
        }
        true
    }

    /// Explicit custom primary color override (`#rrggbb`) configured on `slot`, if any.
    pub fn slot_color(&self, slot: WardrobeSlot) -> Option<&str> {
        match slot {
            WardrobeSlot::HeadTop => self.active_accessories.head_top_color.as_deref(),
            WardrobeSlot::Face => self.active_accessories.face_color.as_deref(),
            WardrobeSlot::Neck => self.active_accessories.neck_color.as_deref(),
        }
    }

    /// Explicit custom accent color override (`#rrggbb`) configured on `slot`, if any.
    pub fn slot_accent(&self, slot: WardrobeSlot) -> Option<&str> {
        match slot {
            WardrobeSlot::HeadTop => self.active_accessories.head_top_accent.as_deref(),
            WardrobeSlot::Face => self.active_accessories.face_accent.as_deref(),
            WardrobeSlot::Neck => self.active_accessories.neck_accent.as_deref(),
        }
    }

    /// Effective `(primary_hex, accent_hex)` colors for `slot`, combining user overrides
    /// with the equipped built-in accessory's catalog defaults.
    pub fn effective_slot_colors(&self, slot: WardrobeSlot) -> (String, String) {
        let meta = self.equipped_slot(slot).and_then(builtin_accessory_meta);
        let (fallback_col, fallback_acc) = match (meta, slot) {
            (Some(m), _) => (m.default_color, m.default_accent),
            (None, WardrobeSlot::HeadTop) => ("#2d214a", "#f5c842"),
            (None, WardrobeSlot::Face) => ("#111218", "#ffffff"),
            (None, WardrobeSlot::Neck) => ("#d93b48", "#f5c842"),
        };

        let col = self
            .slot_color(slot)
            .and_then(normalize_hex_color)
            .unwrap_or_else(|| fallback_col.to_string());
        let acc = self
            .slot_accent(slot)
            .and_then(normalize_hex_color)
            .unwrap_or_else(|| fallback_acc.to_string());
        (col, acc)
    }

    /// Set or clear custom primary/accent hex colors (`#RRGGBB`) on `slot`.
    ///
    /// Passing an empty `color` clears both `color` and `accent` overrides back to defaults;
    /// invalid non-empty hex strings are ignored (`false`). Returns `true` when changed.
    pub fn set_slot_color(
        &mut self,
        slot: WardrobeSlot,
        color: &str,
        accent: Option<&str>,
    ) -> bool {
        let next_color = if color.trim().is_empty() {
            None
        } else {
            let Some(valid_c) = normalize_hex_color(color) else {
                return false;
            };
            Some(valid_c)
        };

        let next_accent = if next_color.is_none() {
            None
        } else {
            match accent {
                None => self.slot_accent(slot).and_then(normalize_hex_color),
                Some(raw_a) if raw_a.trim().is_empty() => None,
                Some(raw_a) => {
                    let Some(valid_a) = normalize_hex_color(raw_a) else {
                        return false;
                    };
                    Some(valid_a)
                }
            }
        };

        let (dst_col, dst_acc) = match slot {
            WardrobeSlot::HeadTop => (
                &mut self.active_accessories.head_top_color,
                &mut self.active_accessories.head_top_accent,
            ),
            WardrobeSlot::Face => (
                &mut self.active_accessories.face_color,
                &mut self.active_accessories.face_accent,
            ),
            WardrobeSlot::Neck => (
                &mut self.active_accessories.neck_color,
                &mut self.active_accessories.neck_accent,
            ),
        };

        if *dst_col == next_color && *dst_acc == next_accent {
            return false;
        }
        *dst_col = next_color;
        *dst_acc = next_accent;
        true
    }

    /// Clamped [`WardrobeTransform`] for `slot` (defaulting to `(0.0, 0.0, 1.0)` when unset).
    pub fn slot_transform(&self, slot: WardrobeSlot) -> WardrobeTransform {
        self.active_accessories
            .transforms
            .get(slot.as_wire_str())
            .copied()
            .map(WardrobeTransform::normalized)
            .unwrap_or_default()
    }

    /// Clamped [`WardrobeTransform`] for the `headset` slot (defaulting to `(0.0, 0.0, 1.0)`).
    pub fn headset_transform(&self) -> WardrobeTransform {
        self.active_accessories
            .transforms
            .get(HEADSET_SLOT_KEY)
            .copied()
            .map(WardrobeTransform::normalized)
            .unwrap_or_default()
    }

    /// Update the anchor [`WardrobeTransform`] for `slot` (clamped safely; removes default `(0, 0, 1)`
    /// entries so `wardrobe.json` stays compact). Returns `true` when changed.
    pub fn set_slot_transform(&mut self, slot: WardrobeSlot, transform: WardrobeTransform) -> bool {
        let clamped = transform.normalized();
        let key = slot.as_wire_str();
        if clamped.is_default() {
            self.active_accessories.transforms.remove(key).is_some()
        } else {
            let prev = self.active_accessories.transforms.get(key).copied();
            if prev == Some(clamped) {
                false
            } else {
                self.active_accessories
                    .transforms
                    .insert(key.to_string(), clamped);
                true
            }
        }
    }

    /// Update the anchor [`WardrobeTransform`] for the `headset` toggle (clamped safely; removes
    /// default `(0, 0, 1)` entries so `wardrobe.json` stays compact). Returns `true` when changed.
    pub fn set_headset_transform(&mut self, transform: WardrobeTransform) -> bool {
        let clamped = transform.normalized();
        if clamped.is_default() {
            self.active_accessories
                .transforms
                .remove(HEADSET_SLOT_KEY)
                .is_some()
        } else {
            let prev = self
                .active_accessories
                .transforms
                .get(HEADSET_SLOT_KEY)
                .copied();
            if prev == Some(clamped) {
                false
            } else {
                self.active_accessories
                    .transforms
                    .insert(HEADSET_SLOT_KEY.to_string(), clamped);
                true
            }
        }
    }

    /// Reset custom color/accent overrides and X/Y/scale transform on `slot` while keeping
    /// the equipped accessory ID intact. Returns `true` when any override was cleared.
    pub fn reset_slot(&mut self, slot: WardrobeSlot) -> bool {
        let color_cleared = self.set_slot_color(slot, "", None);
        let tf_cleared = self
            .active_accessories
            .transforms
            .remove(slot.as_wire_str())
            .is_some();
        color_cleared || tf_cleared
    }

    /// Returns `true` when `headset` or any `headTop` / `face` / `neck` accessory is equipped.
    pub fn has_any_equipped(&self) -> bool {
        self.headset_enabled()
            || WardrobeSlot::ALL
                .into_iter()
                .any(|slot| self.equipped_slot(slot).is_some())
    }
}

/// Return `<profile_dir>/wardrobe.json`.
pub fn wardrobe_path_in(profile_dir: &Path) -> PathBuf {
    profile_dir.join(WARDROBE_FILE_NAME)
}

/// Return `<profile_dir>/wardrobe-accessories` (sidecar directory for heavy `.glb` / procedural specs).
pub fn wardrobe_accessories_dir(profile_dir: &Path) -> PathBuf {
    profile_dir.join(WARDROBE_ACCESSORIES_DIR_NAME)
}

/// Sanitize an accessory identifier into a safe sidecar filename stem (`[a-z0-9_-]`, max 96 chars),
/// preventing path traversal when resolving `wardrobe-accessories/<id>.json`.
pub fn sanitize_accessory_sidecar_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(96));
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if (ch == '-' || ch == ':' || ch == '.') && !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 96 {
            break;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

/// Resolve `<profile_dir>/wardrobe-accessories/<sanitized_id>.json` (`None` if `accessory_id` sanitizes empty).
pub fn accessory_sidecar_path_in(profile_dir: &Path, accessory_id: &str) -> Option<PathBuf> {
    let clean = sanitize_accessory_sidecar_id(accessory_id);
    if clean.is_empty() {
        None
    } else {
        Some(wardrobe_accessories_dir(profile_dir).join(format!("{clean}.json")))
    }
}

/// Load and normalize [`WardrobeState`] from an explicit `wardrobe.json` file path.
pub fn load_wardrobe_state_from_path(path: &Path) -> Result<WardrobeState, ProfileError> {
    let raw = fs::read_to_string(path).map_err(|source| ProfileError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let parsed: WardrobeState =
        serde_json::from_str(&raw).map_err(|source| ProfileError::Json {
            path: path.to_path_buf(),
            source,
        })?;
    Ok(parsed.normalized())
}

/// Load [`WardrobeState`] from `<profile_dir>/wardrobe.json` (returning `Ok(WardrobeState::default())`
/// when `wardrobe.json` does not exist yet, without touching any other files).
pub fn load_wardrobe_state(profile_dir: &Path) -> Result<WardrobeState, ProfileError> {
    let path = wardrobe_path_in(profile_dir);
    match fs::read_to_string(&path) {
        Ok(raw) => {
            let parsed: WardrobeState =
                serde_json::from_str(&raw).map_err(|source| ProfileError::Json {
                    path: path.clone(),
                    source,
                })?;
            Ok(parsed.normalized())
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(WardrobeState::default()),
        Err(source) => Err(ProfileError::Io { path, source }),
    }
}

/// Load [`WardrobeState`] from `<profile_dir>/wardrobe.json`, falling back to [`WardrobeState::default`]
/// with a warning if the file is missing or malformed.
pub fn load_wardrobe_state_or_default(profile_dir: &Path) -> WardrobeState {
    match load_wardrobe_state(profile_dir) {
        Ok(state) => state,
        Err(err) => {
            tracing::warn!(
                "Falling back to default WardrobeState for {}: {err}",
                wardrobe_path_in(profile_dir).display()
            );
            WardrobeState::default()
        }
    }
}

/// Atomically serialize and save [`WardrobeState`] to an explicit `wardrobe.json` file path.
pub fn save_wardrobe_state_to_path(path: &Path, state: &WardrobeState) -> Result<(), ProfileError> {
    let normalized = state.clone().normalized();
    let mut json = serde_json::to_vec_pretty(&normalized).map_err(|source| ProfileError::Json {
        path: path.to_path_buf(),
        source,
    })?;
    json.push(b'\n');
    atomic_write_bytes(path, &json).map_err(|source| ProfileError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// Atomically serialize and save [`WardrobeState`] to `<profile_dir>/wardrobe.json`,
/// never touching `settings.json`, `.client-uid`, or any mini-game files.
pub fn save_wardrobe_state(profile_dir: &Path, state: &WardrobeState) -> Result<(), ProfileError> {
    save_wardrobe_state_to_path(&wardrobe_path_in(profile_dir), state)
}

/// Supported raster sticker image formats (`.png`, `.webp`, `.jpg`/`.jpeg`; SVG strictly rejected).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StickerImageFormat {
    Png,
    Webp,
    Jpeg,
}

impl StickerImageFormat {
    /// Canonical IANA MIME type (`"image/png"`, `"image/webp"`, `"image/jpeg"`).
    pub const fn mime_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Webp => "image/webp",
            Self::Jpeg => "image/jpeg",
        }
    }

    /// Canonical `data:` URL prefix (`"data:image/<mime>;base64,"`).
    pub const fn data_url_prefix(self) -> &'static str {
        match self {
            Self::Png => "data:image/png;base64,",
            Self::Webp => "data:image/webp;base64,",
            Self::Jpeg => "data:image/jpeg;base64,",
        }
    }

    #[inline]
    const fn to_image_crate_format(self) -> ImageFormat {
        match self {
            Self::Png => ImageFormat::Png,
            Self::Webp => ImageFormat::WebP,
            Self::Jpeg => ImageFormat::Jpeg,
        }
    }
}

/// Validated metadata for a local 2D sticker image (`<= 4 MiB`, `<= 2048 x 2048` px).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidatedStickerMeta {
    pub format: StickerImageFormat,
    pub width: u32,
    pub height: u32,
}

/// Decoded straight-RGBA8 2D sticker image ready for 2D `tiny-skia` premultiplication or 3D GLES upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedStickerImage {
    pub format: StickerImageFormat,
    pub width: u32,
    pub height: u32,
    /// Straight RGBA8 pixels (`width * height * 4` bytes), row 0 at top of image.
    pub rgba8: Vec<u8>,
}

impl DecodedStickerImage {
    /// Convert straight `rgba8` pixels into premultiplied RGBA8 (`r,g,b <= a`) for `tiny_skia::Pixmap`.
    pub fn to_premultiplied_rgba8(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.rgba8.len());
        let (pixels, _) = self.rgba8.as_chunks::<4>();
        for &[r, g, b, a] in pixels {
            match a {
                0 => out.extend_from_slice(&[0, 0, 0, 0]),
                255 => out.extend_from_slice(&[r, g, b, 255]),
                _ => {
                    let a32 = u32::from(a);
                    let pr = ((u32::from(r) * a32 + 127) / 255) as u8;
                    let pg = ((u32::from(g) * a32 + 127) / 255) as u8;
                    let pb = ((u32::from(b) * a32 + 127) / 255) as u8;
                    out.extend_from_slice(&[pr, pg, pb, a]);
                }
            }
        }
        out
    }
}

/// Structured errors returned when validating, reading, importing, or removing
/// `.glb`, `sticker_2d`, or `procedural_3d` **Wardrobe Loadout** sidecar accessories
/// (`wardrobe-accessories/<id>.json`).
#[derive(Debug, Error)]
pub enum WardrobeSidecarError {
    #[error("invalid or empty accessory identifier: {0:?}")]
    InvalidAccessoryId(String),
    #[error("unsupported sidecar mode {mode:?} (expected \"glb_3d\", \"sticker_2d\", or \"procedural_3d\")")]
    UnsupportedMode { mode: String },
    #[error("missing base64 dataUrl payload in sidecar")]
    MissingPayload,
    #[error("invalid base64 sidecar payload: {0}")]
    InvalidBase64(String),
    #[error("payload size ({size} bytes) exceeds limit ({max} bytes)")]
    PayloadTooLarge { size: usize, max: usize },
    #[error("invalid .glb magic bytes (expected \"glTF\")")]
    InvalidGlbMagic,
    #[error("unsupported .glb binary version {0} (expected 2)")]
    UnsupportedGlbVersion(u32),
    #[error("malformed or truncated .glb container: {0}")]
    MalformedGlbContainer(String),
    #[error("invalid sticker image magic header (expected PNG, WebP, or JPEG)")]
    InvalidStickerMagic,
    #[error("sticker image dimensions ({width}x{height} px) exceed {max_dim}x{max_dim} px limit")]
    StickerDimensionsTooLarge {
        width: u32,
        height: u32,
        max_dim: u32,
    },
    #[error("malformed or corrupted sticker image: {0}")]
    MalformedStickerImage(String),
    #[error("procedural_3d sidecar contains no valid primitives")]
    EmptyProceduralPrimitives,
    #[error("unsupported wardrobe asset file extension: {0}")]
    UnsupportedFileExtension(PathBuf),
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("JSON error at {path}: {source}")]
    Json {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("failed saving wardrobe.json: {0}")]
    Profile(#[from] ProfileError),
}

impl WardrobeSidecarError {
    /// Human-readable bilingual diagnostic suitable for non-fatal **Panel Process** status notices.
    pub fn user_notice(&self) -> String {
        match self {
            Self::UnsupportedFileExtension(path) => format!(
                "导入失败：仅支持 .glb (3D) 或 .png / .webp / .jpg 贴纸文件 ({}) · Only .glb or .png/.webp/.jpg files are supported",
                path.display()
            ),
            Self::PayloadTooLarge { size, max } if *max == MAX_STICKER_PAYLOAD_BYTES => format!(
                "导入失败：贴纸图片体积 ({:.2} MiB) 超过 {:.0} MiB 上限 · Sticker exceeds {:.0} MiB limit",
                (*size as f64) / (1024.0 * 1024.0),
                (*max as f64) / (1024.0 * 1024.0),
                (*max as f64) / (1024.0 * 1024.0),
            ),
            Self::PayloadTooLarge { size, max } => format!(
                "导入失败：模型体积 ({:.2} MiB) 超过 {:.0} MiB 上限 · File exceeds {:.0} MiB limit",
                (*size as f64) / (1024.0 * 1024.0),
                (*max as f64) / (1024.0 * 1024.0),
                (*max as f64) / (1024.0 * 1024.0),
            ),
            Self::InvalidGlbMagic => {
                "导入失败：文件头缺少 glTF 二进制魔数，不是有效的 .glb 模型 · Invalid .glb magic header"
                    .to_string()
            }
            Self::UnsupportedGlbVersion(ver) => format!(
                "导入失败：仅支持 glTF 2.0 (.glb v2)，当前版本为 v{ver} · Unsupported .glb version v{ver}"
            ),
            Self::MalformedGlbContainer(detail) => format!(
                "导入失败：.glb 文件结构损坏或被截断 ({detail}) · Malformed or truncated .glb binary"
            ),
            Self::InvalidStickerMagic => {
                "导入失败：图片文件头无效，仅支持 PNG / WebP / JPEG 位图贴纸（不支持 SVG）· Invalid image magic (expected PNG, WebP, or JPEG)"
                    .to_string()
            }
            Self::StickerDimensionsTooLarge {
                width,
                height,
                max_dim,
            } => format!(
                "导入失败：贴纸分辨率 ({width}×{height} px) 超过 {max_dim}×{max_dim} px 上限 · Sticker exceeds {max_dim}x{max_dim} px limit"
            ),
            Self::MalformedStickerImage(detail) => format!(
                "导入失败：贴纸图片损坏或无法解码 ({detail}) · Malformed or corrupted sticker image"
            ),
            Self::EmptyProceduralPrimitives => {
                "导入失败：procedural_3d 饰品缺少有效几何图元 · Empty procedural_3d primitives"
                    .to_string()
            }
            Self::Io { path, source } if source.kind() == ErrorKind::NotFound => format!(
                "导入失败：找不到文件 {} · File not found",
                path.display()
            ),
            Self::Io { path, source } => format!(
                "导入失败：无法读取 {} ({source}) · Failed reading file",
                path.display()
            ),
            other => format!("导入失败：{other}"),
        }
    }
}

const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encode raw binary bytes as standard RFC 4648 Base64.
pub fn encode_base64(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    let out_len = bytes.len().div_ceil(3) * 4;
    let mut out = Vec::with_capacity(out_len);
    let (triples, rem) = bytes.as_chunks::<3>();
    for &[b0, b1, b2] in triples {
        let n = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        out.push(BASE64_ALPHABET[((n >> 18) & 0x3F) as usize]);
        out.push(BASE64_ALPHABET[((n >> 12) & 0x3F) as usize]);
        out.push(BASE64_ALPHABET[((n >> 6) & 0x3F) as usize]);
        out.push(BASE64_ALPHABET[(n & 0x3F) as usize]);
    }
    match *rem {
        [b0] => {
            let n = u32::from(b0) << 16;
            out.push(BASE64_ALPHABET[((n >> 18) & 0x3F) as usize]);
            out.push(BASE64_ALPHABET[((n >> 12) & 0x3F) as usize]);
            out.push(b'=');
            out.push(b'=');
        }
        [b0, b1] => {
            let n = (u32::from(b0) << 16) | (u32::from(b1) << 8);
            out.push(BASE64_ALPHABET[((n >> 18) & 0x3F) as usize]);
            out.push(BASE64_ALPHABET[((n >> 12) & 0x3F) as usize]);
            out.push(BASE64_ALPHABET[((n >> 6) & 0x3F) as usize]);
            out.push(b'=');
        }
        _ => {}
    }
    String::from_utf8(out).expect("base64 alphabet is valid ASCII")
}

#[inline]
const fn decode_base64_sextet(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    }
}

/// Strip an optional `data:<mime>;base64,` prefix, returning the Base64 body slice.
fn strip_data_url_base64_prefix(raw: &str) -> Result<&str, WardrobeSidecarError> {
    let trimmed = raw.trim();
    if trimmed
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
    {
        let Some(comma_idx) = trimmed.find(',') else {
            return Err(WardrobeSidecarError::InvalidBase64(
                "malformed data: URL (missing comma)".to_string(),
            ));
        };
        let header = &trimmed[..comma_idx];
        if !header.to_ascii_lowercase().ends_with(";base64") {
            return Err(WardrobeSidecarError::InvalidBase64(
                "data: URL must use ;base64 encoding".to_string(),
            ));
        }
        Ok(&trimmed[comma_idx + 1..])
    } else {
        Ok(trimmed)
    }
}

/// Decode a raw Base64 string or `data:...;base64,<payload>` URL with a strict upper bound
/// (`max_decoded_bytes`), failing before allocating past `max_decoded_bytes`.
pub fn decode_base64_bounded(
    raw_or_data_url: &str,
    max_decoded_bytes: usize,
) -> Result<Vec<u8>, WardrobeSidecarError> {
    let body = strip_data_url_base64_prefix(raw_or_data_url)?;
    let approx_cap = (body.len() / 4 * 3).min(max_decoded_bytes.saturating_add(4));
    let mut out = Vec::with_capacity(approx_cap);

    let mut quart: [u8; 4] = [0; 4];
    let mut q_len = 0_usize;
    let mut pad_count = 0_usize;

    for &b in body.as_bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            if q_len < 2 {
                return Err(WardrobeSidecarError::InvalidBase64(
                    "unexpected '=' padding position".to_string(),
                ));
            }
            pad_count += 1;
            q_len += 1;
            if q_len == 4 {
                let n = (u32::from(quart[0]) << 18)
                    | (u32::from(quart[1]) << 12)
                    | (u32::from(quart[2]) << 6);
                let add_len = if pad_count == 2 { 1 } else { 2 };
                if out.len() + add_len > max_decoded_bytes {
                    return Err(WardrobeSidecarError::PayloadTooLarge {
                        size: out.len() + add_len,
                        max: max_decoded_bytes,
                    });
                }
                out.push(((n >> 16) & 0xFF) as u8);
                if add_len == 2 {
                    out.push(((n >> 8) & 0xFF) as u8);
                }
                q_len = 0;
            }
            continue;
        }
        if pad_count > 0 {
            return Err(WardrobeSidecarError::InvalidBase64(
                "trailing characters after '=' padding".to_string(),
            ));
        }
        let Some(val) = decode_base64_sextet(b) else {
            return Err(WardrobeSidecarError::InvalidBase64(format!(
                "invalid base64 byte 0x{b:02x}"
            )));
        };
        quart[q_len] = val;
        q_len += 1;
        if q_len == 4 {
            if out.len() + 3 > max_decoded_bytes {
                return Err(WardrobeSidecarError::PayloadTooLarge {
                    size: out.len() + 3,
                    max: max_decoded_bytes,
                });
            }
            let n = (u32::from(quart[0]) << 18)
                | (u32::from(quart[1]) << 12)
                | (u32::from(quart[2]) << 6)
                | u32::from(quart[3]);
            out.push(((n >> 16) & 0xFF) as u8);
            out.push(((n >> 8) & 0xFF) as u8);
            out.push((n & 0xFF) as u8);
            q_len = 0;
        }
    }

    match q_len {
        0 => {}
        2 if pad_count == 0 => {
            if out.len() + 1 > max_decoded_bytes {
                return Err(WardrobeSidecarError::PayloadTooLarge {
                    size: out.len() + 1,
                    max: max_decoded_bytes,
                });
            }
            let n = (u32::from(quart[0]) << 18) | (u32::from(quart[1]) << 12);
            out.push(((n >> 16) & 0xFF) as u8);
        }
        3 if pad_count == 0 => {
            if out.len() + 2 > max_decoded_bytes {
                return Err(WardrobeSidecarError::PayloadTooLarge {
                    size: out.len() + 2,
                    max: max_decoded_bytes,
                });
            }
            let n = (u32::from(quart[0]) << 18)
                | (u32::from(quart[1]) << 12)
                | (u32::from(quart[2]) << 6);
            out.push(((n >> 16) & 0xFF) as u8);
            out.push(((n >> 8) & 0xFF) as u8);
        }
        _ => {
            return Err(WardrobeSidecarError::InvalidBase64(
                "truncated base64 quartet".to_string(),
            ));
        }
    }

    Ok(out)
}

/// Validate a binary glTF 2.0 (`.glb`) payload against the 12 MiB cap, `glTF` magic bytes,
/// version `2`, chunk table bounds, and a valid top-level JSON chunk object.
pub fn validate_glb_container_bytes(bytes: &[u8]) -> Result<(), WardrobeSidecarError> {
    if bytes.len() > MAX_GLB_PAYLOAD_BYTES {
        return Err(WardrobeSidecarError::PayloadTooLarge {
            size: bytes.len(),
            max: MAX_GLB_PAYLOAD_BYTES,
        });
    }
    if bytes.len() < 12 || bytes[0..4] != GLB_MAGIC {
        return Err(WardrobeSidecarError::InvalidGlbMagic);
    }
    let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if version != 2 {
        return Err(WardrobeSidecarError::UnsupportedGlbVersion(version));
    }
    let declared_len = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    if declared_len < 20 {
        return Err(WardrobeSidecarError::MalformedGlbContainer(format!(
            "declared byte length {declared_len} is smaller than minimum 20-byte GLB header+chunk"
        )));
    }
    if declared_len > bytes.len() {
        return Err(WardrobeSidecarError::MalformedGlbContainer(format!(
            "declared byte length {declared_len} exceeds actual payload ({} bytes)",
            bytes.len()
        )));
    }

    let chunk0_len = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
    let chunk0_type = [bytes[16], bytes[17], bytes[18], bytes[19]];
    if &chunk0_type != b"JSON" {
        return Err(WardrobeSidecarError::MalformedGlbContainer(
            "first GLB chunk must be JSON (0x4E4F534A)".to_string(),
        ));
    }
    let Some(chunk0_end) = 20_usize.checked_add(chunk0_len) else {
        return Err(WardrobeSidecarError::MalformedGlbContainer(
            "JSON chunk length overflow".to_string(),
        ));
    };
    if chunk0_len == 0 || chunk0_end > declared_len {
        return Err(WardrobeSidecarError::MalformedGlbContainer(
            "JSON chunk exceeds declared GLB length".to_string(),
        ));
    }

    let json_doc: serde_json::Value =
        serde_json::from_slice(&bytes[20..chunk0_end]).map_err(|err| {
            WardrobeSidecarError::MalformedGlbContainer(format!("invalid GLB JSON chunk: {err}"))
        })?;
    if !json_doc.is_object() {
        return Err(WardrobeSidecarError::MalformedGlbContainer(
            "GLB JSON chunk root must be an object".to_string(),
        ));
    }

    let mut offset = chunk0_end;
    while offset < declared_len {
        let Some(hdr_end) = offset.checked_add(8) else {
            return Err(WardrobeSidecarError::MalformedGlbContainer(
                "chunk header offset overflow".to_string(),
            ));
        };
        if hdr_end > declared_len {
            return Err(WardrobeSidecarError::MalformedGlbContainer(
                "truncated GLB chunk header".to_string(),
            ));
        }
        let c_len = u32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as usize;
        let Some(c_end) = hdr_end.checked_add(c_len) else {
            return Err(WardrobeSidecarError::MalformedGlbContainer(
                "chunk length overflow".to_string(),
            ));
        };
        if c_end > declared_len {
            return Err(WardrobeSidecarError::MalformedGlbContainer(
                "truncated GLB binary chunk body".to_string(),
            ));
        }
        offset = c_end;
    }

    Ok(())
}

/// Returns `true` when `path` ends with a case-insensitive `.glb` extension.
pub fn has_glb_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("glb"))
}

/// Returns `true` when `path` ends with a case-insensitive `.png`, `.webp`, `.jpg`, or `.jpeg` extension.
pub fn has_sticker_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("png")
                || ext.eq_ignore_ascii_case("webp")
                || ext.eq_ignore_ascii_case("jpg")
                || ext.eq_ignore_ascii_case("jpeg")
        })
}

/// Returns `true` when `path` has a supported local Wardrobe asset extension (`.glb`, `.png`, `.webp`, `.jpg`, `.jpeg`).
pub fn has_wardrobe_asset_extension(path: &Path) -> bool {
    has_glb_extension(path) || has_sticker_extension(path)
}

/// Inspect magic header bytes for PNG (`89 50 4E 47 0D 0A 1A 0A`), WebP (`RIFF....WEBP`), or JPEG (`FF D8 FF`).
pub fn detect_sticker_magic(bytes: &[u8]) -> Option<StickerImageFormat> {
    if bytes.len() >= PNG_MAGIC.len() && bytes[..8] == PNG_MAGIC {
        Some(StickerImageFormat::Png)
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(StickerImageFormat::Webp)
    } else if bytes.len() >= JPEG_MAGIC.len() && bytes[..3] == JPEG_MAGIC {
        Some(StickerImageFormat::Jpeg)
    } else {
        None
    }
}

/// Decode and validate raw 2D sticker image bytes (`<= 4 MiB`, PNG/WebP/JPEG magic, clean image decode,
/// and `1..=2048` px width & height) into straight RGBA8 pixels without panicking.
pub fn decode_sticker_image_bytes(
    bytes: &[u8],
) -> Result<DecodedStickerImage, WardrobeSidecarError> {
    if bytes.len() > MAX_STICKER_PAYLOAD_BYTES {
        return Err(WardrobeSidecarError::PayloadTooLarge {
            size: bytes.len(),
            max: MAX_STICKER_PAYLOAD_BYTES,
        });
    }
    let format = detect_sticker_magic(bytes).ok_or(WardrobeSidecarError::InvalidStickerMagic)?;
    let img_fmt = format.to_image_crate_format();

    let (width, height) = ImageReader::with_format(Cursor::new(bytes), img_fmt)
        .into_dimensions()
        .map_err(|err| WardrobeSidecarError::MalformedStickerImage(err.to_string()))?;
    if width == 0 || height == 0 {
        return Err(WardrobeSidecarError::MalformedStickerImage(
            "image dimensions must be non-zero".to_string(),
        ));
    }
    if width > MAX_STICKER_IMAGE_DIM || height > MAX_STICKER_IMAGE_DIM {
        return Err(WardrobeSidecarError::StickerDimensionsTooLarge {
            width,
            height,
            max_dim: MAX_STICKER_IMAGE_DIM,
        });
    }

    // 2048 * 2048 * 4 = 16 MiB RGBA8; allow 32 MiB decode scratch headroom.
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_STICKER_IMAGE_DIM);
    limits.max_image_height = Some(MAX_STICKER_IMAGE_DIM);
    limits.max_alloc = Some(32 * 1024 * 1024);

    let mut reader = ImageReader::with_format(Cursor::new(bytes), img_fmt);
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|err| WardrobeSidecarError::MalformedStickerImage(err.to_string()))?;
    if decoded.width() != width || decoded.height() != height {
        return Err(WardrobeSidecarError::MalformedStickerImage(
            "decoded dimensions did not match header dimensions".to_string(),
        ));
    }

    Ok(DecodedStickerImage {
        format,
        width,
        height,
        rgba8: decoded.into_rgba8().into_raw(),
    })
}

/// Validate raw 2D sticker image bytes (`<= 4 MiB`, PNG/WebP/JPEG magic, full image decoding, and `<= 2048` px width & height).
pub fn validate_sticker_image_bytes(
    bytes: &[u8],
) -> Result<ValidatedStickerMeta, WardrobeSidecarError> {
    let decoded = decode_sticker_image_bytes(bytes)?;
    Ok(ValidatedStickerMeta {
        format: decoded.format,
        width: decoded.width,
        height: decoded.height,
    })
}

fn percent_decode_utf8_lossy(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                out.push(((hi << 4) | lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Normalize a user-entered local Wardrobe asset file path (`.glb` or `.png`/`.webp`/`.jpg`),
/// stripping matching quotes, decoding `file://` URIs from Wayland file managers, and expanding leading `~/`.
pub fn normalize_local_asset_path(raw: &str) -> String {
    let mut s = raw.trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        s = s[1..s.len() - 1].trim();
    }
    if s.is_empty() {
        return String::new();
    }
    if s.get(..17)
        .is_some_and(|p| p.eq_ignore_ascii_case("file://localhost/"))
    {
        return percent_decode_utf8_lossy(&format!("/{}", &s[17..]));
    }
    if s.get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case("file:///"))
    {
        return percent_decode_utf8_lossy(&format!("/{}", &s[8..]));
    }
    if let Some(rest) = s.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            let clean_home = home.trim().trim_end_matches('/');
            if !clean_home.is_empty() {
                return format!("{clean_home}/{rest}");
            }
        }
    }
    s.to_string()
}

/// Backward-compatible alias for [`normalize_local_asset_path`].
#[inline]
pub fn normalize_local_glb_path(raw: &str) -> String {
    normalize_local_asset_path(raw)
}

/// Deterministic time-driven animation mode supported on custom sidecar accessories
/// (`wardrobe-accessories/<id>.json` `anim` field).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum WardrobeSidecarAnim {
    #[default]
    None,
    Float,
    Bob,
    Sway,
    Spin,
}

impl WardrobeSidecarAnim {
    /// Parse an official sidecar `anim` string (`"none"`, `"float"`, `"bob"`, `"sway"`, `"spin"`).
    pub fn from_wire_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "float" => Self::Float,
            "bob" => Self::Bob,
            "sway" => Self::Sway,
            "spin" => Self::Spin,
            _ => Self::None,
        }
    }
}

/// Official primitive shape kinds inside `procedural_3d` sidecars (`AccessoryPrimitive.shape`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WardrobeProceduralShape {
    Sphere,
    Ellipsoid,
    Box,
    RoundedBox,
    Cylinder,
    Cone,
    Torus,
    Capsule,
}

impl WardrobeProceduralShape {
    /// Parse an official `ProceduralShape` string (e.g. `"sphere"`, `"roundedBox"`, `"torus"`).
    pub fn from_wire_str(raw: &str) -> Option<Self> {
        match raw.trim() {
            "sphere" => Some(Self::Sphere),
            "ellipsoid" => Some(Self::Ellipsoid),
            "box" => Some(Self::Box),
            "roundedBox" | "rounded_box" => Some(Self::RoundedBox),
            "cylinder" => Some(Self::Cylinder),
            "cone" => Some(Self::Cone),
            "torus" => Some(Self::Torus),
            "capsule" => Some(Self::Capsule),
            _ => None,
        }
    }
}

fn default_primitive_scale() -> [f64; 3] {
    [1.0, 1.0, 1.0]
}

fn default_procedural_color() -> String {
    "#f5c842".to_string()
}

/// Single geometric primitive inside an official `mode: "procedural_3d"` sidecar (`AccessoryPrimitive`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WardrobeProceduralPrimitive {
    pub shape: String,
    #[serde(default)]
    pub pos: [f64; 3],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rot: Option<[f64; 3]>,
    #[serde(default = "default_primitive_scale")]
    pub scale: [f64; 3],
    #[serde(default = "default_procedural_color")]
    pub color: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emissive: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roughness: Option<f64>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl WardrobeProceduralPrimitive {
    /// Parse `self.shape` into a [`WardrobeProceduralShape`] (defaulting unknown future shapes to `Sphere`
    /// just like official KuroCat `createAccPrimitiveGeometry`).
    pub fn parsed_shape(&self) -> WardrobeProceduralShape {
        WardrobeProceduralShape::from_wire_str(&self.shape)
            .unwrap_or(WardrobeProceduralShape::Sphere)
    }
}

/// Nested `procedural3d` object inside official `wardrobe-accessories/<id>.json` (`AccessoryPackageSpec.procedural3d`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct WardrobeSidecarProcedural3dSpec {
    #[serde(default)]
    pub primitives: Vec<WardrobeProceduralPrimitive>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Nested `sticker` object inside official `wardrobe-accessories/<id>.json` (`AccessoryPackageSpec.sticker`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct WardrobeSidecarStickerSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_y: Option<f64>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl WardrobeSidecarStickerSpec {
    /// Clamped sticker scale multiplier (`0.3..=2.5`, defaulting to `1.0`), matching official KuroCat.
    #[inline]
    pub fn effective_scale(&self) -> f32 {
        self.scale
            .map(|v| v as f32)
            .filter(|v| v.is_finite())
            .map_or(1.0, |v| v.clamp(0.3, 2.5))
    }

    /// Clamped horizontal sticker offset (`-2.0..=2.0`, defaulting to `0.0`).
    #[inline]
    pub fn effective_offset_x(&self) -> f32 {
        self.offset_x
            .map(|v| v as f32)
            .filter(|v| v.is_finite())
            .map_or(0.0, |v| v.clamp(-2.0, 2.0))
    }

    /// Clamped vertical sticker offset (`-2.0..=2.0`, defaulting to `0.0`).
    #[inline]
    pub fn effective_offset_y(&self) -> f32 {
        self.offset_y
            .map(|v| v as f32)
            .filter(|v| v.is_finite())
            .map_or(0.0, |v| v.clamp(-2.0, 2.0))
    }
}

/// Nested `glb` object inside official `wardrobe-accessories/<id>.json` (`AccessoryPackageSpec.glb`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct WardrobeSidecarGlbSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_z: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facing_yaw: Option<f64>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Lossless representation of `<profile_dir>/wardrobe-accessories/<id>.json`
/// (`mode: "glb_3d" | "sticker_2d" | "procedural_3d"`), supporting official `AccessoryPackageSpec`
/// (`glb`, `sticker`, `procedural3d`, `anim`) and flat `dataUrl` payloads while preserving all
/// unknown fields via `#[serde(flatten)]` (ADR 0002, ADR 0010).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WardrobeAccessorySidecar {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub slot: WardrobeSlot,
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anim: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glb: Option<WardrobeSidecarGlbSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sticker: Option<WardrobeSidecarStickerSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub procedural3d: Option<WardrobeSidecarProcedural3dSpec>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl WardrobeAccessorySidecar {
    /// Construct a canonical `mode: "glb_3d"` sidecar wrapping validated `.glb` binary bytes.
    pub fn from_glb_bytes(
        id: impl Into<String>,
        name: impl Into<String>,
        slot: WardrobeSlot,
        glb_bytes: &[u8],
    ) -> Result<Self, WardrobeSidecarError> {
        validate_glb_container_bytes(glb_bytes)?;
        let data_url = format!("{GLB_DATA_URL_PREFIX}{}", encode_base64(glb_bytes));
        Ok(Self {
            id: Some(id.into()),
            name: Some(name.into()),
            slot,
            mode: "glb_3d".to_string(),
            anim: None,
            data_url: None,
            glb: Some(WardrobeSidecarGlbSpec {
                data_url: Some(data_url),
                ..Default::default()
            }),
            sticker: None,
            procedural3d: None,
            extra: serde_json::Map::new(),
        })
    }

    /// Construct a canonical `mode: "sticker_2d"` sidecar wrapping validated PNG/WebP/JPEG sticker bytes.
    pub fn from_sticker_bytes(
        id: impl Into<String>,
        name: impl Into<String>,
        slot: WardrobeSlot,
        sticker_bytes: &[u8],
    ) -> Result<Self, WardrobeSidecarError> {
        let meta = validate_sticker_image_bytes(sticker_bytes)?;
        let data_url = format!(
            "{}{}",
            meta.format.data_url_prefix(),
            encode_base64(sticker_bytes)
        );
        Ok(Self {
            id: Some(id.into()),
            name: Some(name.into()),
            slot,
            mode: "sticker_2d".to_string(),
            anim: None,
            data_url: None,
            glb: None,
            sticker: Some(WardrobeSidecarStickerSpec {
                data_url: Some(data_url),
                ..Default::default()
            }),
            procedural3d: None,
            extra: serde_json::Map::new(),
        })
    }

    /// Parsed deterministic sidecar animation mode (`None`, `Float`, `Bob`, `Sway`, `Spin`).
    #[inline]
    pub fn parsed_anim(&self) -> WardrobeSidecarAnim {
        self.anim
            .as_deref()
            .map(WardrobeSidecarAnim::from_wire_str)
            .unwrap_or(WardrobeSidecarAnim::None)
    }

    /// Return the embedded `.glb` Base64 `dataUrl` (or raw Base64) from either `glb.dataUrl` or top-level `dataUrl`.
    pub fn effective_data_url(&self) -> Option<&str> {
        self.glb
            .as_ref()
            .and_then(|g| g.data_url.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.data_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
    }

    /// Return the embedded `sticker_2d` Base64 `dataUrl` from `sticker.dataUrl` or top-level `dataUrl`
    /// (strictly ignoring remote `http://` / `https://` URLs so zero network requests are ever attempted).
    pub fn effective_sticker_data_url(&self) -> Option<&str> {
        let candidate = self
            .sticker
            .as_ref()
            .and_then(|s| s.data_url.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.data_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })?;
        if candidate
            .get(..7)
            .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
            || candidate
                .get(..8)
                .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
        {
            return None;
        }
        Some(candidate)
    }

    /// Decode and validate the raw `.glb` binary bytes (<= 12 MiB, `glTF` v2 magic) from this sidecar.
    pub fn decode_glb_bytes(&self) -> Result<Vec<u8>, WardrobeSidecarError> {
        let clean_mode = self.mode.trim();
        if clean_mode != "glb_3d" {
            return Err(WardrobeSidecarError::UnsupportedMode {
                mode: clean_mode.to_string(),
            });
        }
        let encoded = self
            .effective_data_url()
            .ok_or(WardrobeSidecarError::MissingPayload)?;
        let bytes = decode_base64_bounded(encoded, MAX_GLB_PAYLOAD_BYTES)?;
        validate_glb_container_bytes(&bytes)?;
        Ok(bytes)
    }

    /// Decode and validate raw 2D sticker image bytes (`<= 4 MiB`, PNG/WebP/JPEG, `<= 2048` px) from this sidecar.
    pub fn decode_sticker_bytes(&self) -> Result<Vec<u8>, WardrobeSidecarError> {
        let clean_mode = self.mode.trim();
        if clean_mode != "sticker_2d" {
            return Err(WardrobeSidecarError::UnsupportedMode {
                mode: clean_mode.to_string(),
            });
        }
        let encoded = self
            .effective_sticker_data_url()
            .ok_or(WardrobeSidecarError::MissingPayload)?;
        let bytes = decode_base64_bounded(encoded, MAX_STICKER_PAYLOAD_BYTES)?;
        validate_sticker_image_bytes(&bytes)?;
        Ok(bytes)
    }

    /// Decode and validate a `mode: "sticker_2d"` sidecar directly into straight RGBA8 pixels.
    pub fn decode_sticker_image(&self) -> Result<DecodedStickerImage, WardrobeSidecarError> {
        let clean_mode = self.mode.trim();
        if clean_mode != "sticker_2d" {
            return Err(WardrobeSidecarError::UnsupportedMode {
                mode: clean_mode.to_string(),
            });
        }
        let encoded = self
            .effective_sticker_data_url()
            .ok_or(WardrobeSidecarError::MissingPayload)?;
        let bytes = decode_base64_bounded(encoded, MAX_STICKER_PAYLOAD_BYTES)?;
        decode_sticker_image_bytes(&bytes)
    }

    /// Validate that a `mode: "procedural_3d"` sidecar carries at least one primitive.
    pub fn validate_procedural_3d(
        &self,
    ) -> Result<&[WardrobeProceduralPrimitive], WardrobeSidecarError> {
        let clean_mode = self.mode.trim();
        if clean_mode != "procedural_3d" {
            return Err(WardrobeSidecarError::UnsupportedMode {
                mode: clean_mode.to_string(),
            });
        }
        let prims = self
            .procedural3d
            .as_ref()
            .map(|p| p.primitives.as_slice())
            .unwrap_or(&[]);
        if prims.is_empty() {
            return Err(WardrobeSidecarError::EmptyProceduralPrimitives);
        }
        Ok(prims)
    }
}

/// Parsed [`WardrobeAccessorySidecar`] paired with its validated raw `.glb` binary payload.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedAccessorySidecar {
    pub path: PathBuf,
    pub sidecar: WardrobeAccessorySidecar,
    pub glb_bytes: Vec<u8>,
}

/// Upstream 36-char filename stem fallback matching `archive/tauri-phase1:src-tauri/src/cats.rs::sanitize_cat_id`.
fn legacy_36_sidecar_path_in(profile_dir: &Path, accessory_id: &str) -> Option<PathBuf> {
    let cleaned: String = accessory_id
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        return None;
    }
    let stem: String = trimmed.chars().take(36).collect();
    Some(wardrobe_accessories_dir(profile_dir).join(format!("{stem}.json")))
}

fn read_bounded_sidecar_json_with_max(
    path: &Path,
    max_bytes: usize,
) -> Result<String, WardrobeSidecarError> {
    let file = File::open(path).map_err(|source| WardrobeSidecarError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let meta = file.metadata().map_err(|source| WardrobeSidecarError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !meta.is_file() {
        return Err(WardrobeSidecarError::Io {
            path: path.to_path_buf(),
            source: std::io::Error::new(
                ErrorKind::InvalidInput,
                "sidecar path is not a regular file",
            ),
        });
    }
    if meta.len() > max_bytes as u64 {
        return Err(WardrobeSidecarError::PayloadTooLarge {
            size: usize::try_from(meta.len()).unwrap_or(usize::MAX),
            max: max_bytes,
        });
    }
    let cap = usize::try_from(meta.len()).unwrap_or(0).min(max_bytes);
    let mut bytes = Vec::with_capacity(cap);
    file.take((max_bytes + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|source| WardrobeSidecarError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if bytes.len() > max_bytes {
        return Err(WardrobeSidecarError::PayloadTooLarge {
            size: bytes.len(),
            max: max_bytes,
        });
    }
    String::from_utf8(bytes).map_err(|err| WardrobeSidecarError::Io {
        path: path.to_path_buf(),
        source: std::io::Error::new(ErrorKind::InvalidData, err),
    })
}

/// Read and parse `<profile_dir>/wardrobe-accessories/<sanitized_id>.json` (with 36-char legacy stem
/// fallback) without requiring a specific `mode`, preserving all fields losslessly.
pub fn load_raw_accessory_sidecar(
    profile_dir: &Path,
    accessory_id: &str,
) -> Result<(PathBuf, WardrobeAccessorySidecar), WardrobeSidecarError> {
    let primary_path = accessory_sidecar_path_in(profile_dir, accessory_id)
        .ok_or_else(|| WardrobeSidecarError::InvalidAccessoryId(accessory_id.to_string()))?;

    let (chosen_path, raw_json) =
        match read_bounded_sidecar_json_with_max(&primary_path, MAX_SIDECAR_JSON_BYTES) {
            Ok(raw) => (primary_path, raw),
            Err(WardrobeSidecarError::Io { source: err, .. })
                if err.kind() == ErrorKind::NotFound =>
            {
                if let Some(legacy_path) = legacy_36_sidecar_path_in(profile_dir, accessory_id)
                    .filter(|p| *p != primary_path)
                {
                    match read_bounded_sidecar_json_with_max(&legacy_path, MAX_SIDECAR_JSON_BYTES) {
                        Ok(raw) => (legacy_path, raw),
                        Err(WardrobeSidecarError::Io {
                            source: leg_err, ..
                        }) if leg_err.kind() == ErrorKind::NotFound => {
                            return Err(WardrobeSidecarError::Io {
                                path: primary_path,
                                source: err,
                            });
                        }
                        Err(other_err) => return Err(other_err),
                    }
                } else {
                    return Err(WardrobeSidecarError::Io {
                        path: primary_path,
                        source: err,
                    });
                }
            }
            Err(other_err) => return Err(other_err),
        };

    let sidecar: WardrobeAccessorySidecar =
        serde_json::from_str(&raw_json).map_err(|source| WardrobeSidecarError::Json {
            path: chosen_path.clone(),
            source,
        })?;
    Ok((chosen_path, sidecar))
}

/// Read `<profile_dir>/wardrobe-accessories/<sanitized_id>.json` and extract its validated raw `.glb` bytes.
pub fn load_accessory_sidecar(
    profile_dir: &Path,
    accessory_id: &str,
) -> Result<LoadedAccessorySidecar, WardrobeSidecarError> {
    let (chosen_path, sidecar) = load_raw_accessory_sidecar(profile_dir, accessory_id)?;
    let glb_bytes = sidecar.decode_glb_bytes()?;
    Ok(LoadedAccessorySidecar {
        path: chosen_path,
        sidecar,
        glb_bytes,
    })
}

/// Atomically serialize and write `sidecar` to `<profile_dir>/wardrobe-accessories/<sanitized_id>.json`.
pub fn save_accessory_sidecar(
    profile_dir: &Path,
    accessory_id: &str,
    sidecar: &WardrobeAccessorySidecar,
) -> Result<PathBuf, WardrobeSidecarError> {
    let path = accessory_sidecar_path_in(profile_dir, accessory_id)
        .ok_or_else(|| WardrobeSidecarError::InvalidAccessoryId(accessory_id.to_string()))?;
    let mut json =
        serde_json::to_vec_pretty(sidecar).map_err(|source| WardrobeSidecarError::Json {
            path: path.clone(),
            source,
        })?;
    json.push(b'\n');
    atomic_write_bytes(&path, &json).map_err(|source| WardrobeSidecarError::Io {
        path: path.clone(),
        source,
    })?;
    Ok(path)
}

fn fnv1a_64_hex8(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{:08x}", (hash & 0xFFFF_FFFF) as u32)
}

fn slug_from_stem(stem: &str) -> String {
    let mut slug = String::with_capacity(10);
    let mut prev_dash = false;
    for ch in stem.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if (ch == '-' || ch == '_') && !slug.is_empty() && !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 10 {
            break;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "model".to_string()
    } else {
        slug
    }
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Read and validate a local `.glb` file (`<= 12 MiB`, `glTF` v2 magic, valid chunk table) without
/// allocating past `MAX_GLB_PAYLOAD_BYTES`.
pub fn read_validated_local_glb_bytes(file_path: &Path) -> Result<Vec<u8>, WardrobeSidecarError> {
    if !has_glb_extension(file_path) {
        return Err(WardrobeSidecarError::UnsupportedFileExtension(
            file_path.to_path_buf(),
        ));
    }
    let file = File::open(file_path).map_err(|source| WardrobeSidecarError::Io {
        path: file_path.to_path_buf(),
        source,
    })?;
    let meta = file.metadata().map_err(|source| WardrobeSidecarError::Io {
        path: file_path.to_path_buf(),
        source,
    })?;
    if !meta.is_file() {
        return Err(WardrobeSidecarError::Io {
            path: file_path.to_path_buf(),
            source: std::io::Error::new(ErrorKind::InvalidInput, "path is not a regular file"),
        });
    }
    if meta.len() > MAX_GLB_PAYLOAD_BYTES as u64 {
        return Err(WardrobeSidecarError::PayloadTooLarge {
            size: usize::try_from(meta.len()).unwrap_or(usize::MAX),
            max: MAX_GLB_PAYLOAD_BYTES,
        });
    }

    let cap = usize::try_from(meta.len())
        .unwrap_or(0)
        .min(MAX_GLB_PAYLOAD_BYTES);
    let mut bytes = Vec::with_capacity(cap);
    file.take((MAX_GLB_PAYLOAD_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|source| WardrobeSidecarError::Io {
            path: file_path.to_path_buf(),
            source,
        })?;
    if bytes.len() > MAX_GLB_PAYLOAD_BYTES {
        return Err(WardrobeSidecarError::PayloadTooLarge {
            size: bytes.len(),
            max: MAX_GLB_PAYLOAD_BYTES,
        });
    }
    validate_glb_container_bytes(&bytes)?;
    Ok(bytes)
}

/// Import an already-read `.glb` binary payload into `<profile_dir>/wardrobe-accessories/<id>.json`,
/// register (or update) its metadata in `wardrobe_state.imported_accessories`, equip it onto `slot`,
/// and atomically save `<profile_dir>/wardrobe.json` (ADR 0002, ADR 0010).
pub fn import_glb_bytes_accessory(
    profile_dir: &Path,
    bytes: &[u8],
    stem_hint: &str,
    slot: WardrobeSlot,
    optional_name: Option<&str>,
    wardrobe_state: &mut WardrobeState,
) -> Result<WardrobeImportedAccessory, WardrobeSidecarError> {
    validate_glb_container_bytes(bytes)?;

    let slug = slug_from_stem(stem_hint);
    let hash8 = fnv1a_64_hex8(bytes);
    let accessory_id = format!("community:glb-{slug}-{hash8}");

    let fallback_name: String = stem_hint.trim().chars().take(32).collect();
    let display_name: String = optional_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(32).collect::<String>())
        .or_else(|| (!fallback_name.is_empty()).then_some(fallback_name))
        .unwrap_or_else(|| "自定义 3D 饰品".to_string());

    let sidecar =
        WardrobeAccessorySidecar::from_glb_bytes(&accessory_id, &display_name, slot, bytes)?;
    save_accessory_sidecar(profile_dir, &accessory_id, &sidecar)?;

    let now = now_unix_secs();
    let slot_str = slot.as_wire_str();
    let entry_id = format!("acc-3d-{slot_str}-{accessory_id}");

    let imported_entry = if let Some(existing) =
        wardrobe_state.imported_accessories.iter_mut().find(|a| {
            a.is_sidecar()
                && a.dimension.as_deref() != Some("2d")
                && a.slot == slot_str
                && a.accessory_id == accessory_id
        }) {
        existing.name = display_name;
        existing.community_mode = Some("glb_3d".to_string());
        existing.imported_at = existing.imported_at.saturating_add(1).max(now);
        existing.clone()
    } else {
        let entry = WardrobeImportedAccessory {
            id: entry_id,
            source_skin_id: None,
            dimension: Some("3d".to_string()),
            slot: slot_str.to_string(),
            accessory_id: accessory_id.clone(),
            name: display_name,
            short_code: None,
            community_mode: Some("glb_3d".to_string()),
            has_community_spec: true,
            color: None,
            accent: None,
            transform: None,
            has_custom_image: false,
            image_hash: None,
            imported_at: now,
            extra: serde_json::Map::new(),
        };
        wardrobe_state.imported_accessories.insert(0, entry.clone());
        entry
    };

    wardrobe_state.equip_slot(slot, Some(accessory_id));
    save_wardrobe_state(profile_dir, wardrobe_state)?;
    Ok(imported_entry)
}

/// Validate a local `.glb` file (`<= 12 MiB`, `glTF` v2 magic), write its sidecar JSON atomically
/// to `<profile_dir>/wardrobe-accessories/<id>.json`, register it in `wardrobe_state.imported_accessories`,
/// equip `slot`, and save `<profile_dir>/wardrobe.json`.
pub fn import_local_glb_accessory(
    profile_dir: &Path,
    file_path: &Path,
    slot: WardrobeSlot,
    optional_name: Option<&str>,
    wardrobe_state: &mut WardrobeState,
) -> Result<WardrobeImportedAccessory, WardrobeSidecarError> {
    let bytes = read_validated_local_glb_bytes(file_path)?;
    let stem_hint = file_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "model".to_string());
    import_glb_bytes_accessory(
        profile_dir,
        &bytes,
        &stem_hint,
        slot,
        optional_name,
        wardrobe_state,
    )
}

/// Read and validate a local 2D sticker image file (`.png`, `.webp`, `.jpg`/`.jpeg`, `<= 4 MiB`,
/// valid image magic, full clean decoding, and `<= 2048 x 2048` px) without allocating past `MAX_STICKER_PAYLOAD_BYTES`.
pub fn read_validated_local_sticker_bytes(
    file_path: &Path,
) -> Result<Vec<u8>, WardrobeSidecarError> {
    if !has_sticker_extension(file_path) {
        return Err(WardrobeSidecarError::UnsupportedFileExtension(
            file_path.to_path_buf(),
        ));
    }
    let file = File::open(file_path).map_err(|source| WardrobeSidecarError::Io {
        path: file_path.to_path_buf(),
        source,
    })?;
    let meta = file.metadata().map_err(|source| WardrobeSidecarError::Io {
        path: file_path.to_path_buf(),
        source,
    })?;
    if !meta.is_file() {
        return Err(WardrobeSidecarError::Io {
            path: file_path.to_path_buf(),
            source: std::io::Error::new(ErrorKind::InvalidInput, "path is not a regular file"),
        });
    }
    if meta.len() > MAX_STICKER_PAYLOAD_BYTES as u64 {
        return Err(WardrobeSidecarError::PayloadTooLarge {
            size: usize::try_from(meta.len()).unwrap_or(usize::MAX),
            max: MAX_STICKER_PAYLOAD_BYTES,
        });
    }

    let cap = usize::try_from(meta.len())
        .unwrap_or(0)
        .min(MAX_STICKER_PAYLOAD_BYTES);
    let mut bytes = Vec::with_capacity(cap);
    file.take((MAX_STICKER_PAYLOAD_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|source| WardrobeSidecarError::Io {
            path: file_path.to_path_buf(),
            source,
        })?;
    if bytes.len() > MAX_STICKER_PAYLOAD_BYTES {
        return Err(WardrobeSidecarError::PayloadTooLarge {
            size: bytes.len(),
            max: MAX_STICKER_PAYLOAD_BYTES,
        });
    }
    validate_sticker_image_bytes(&bytes)?;
    Ok(bytes)
}

/// Import a validated 2D sticker image payload (`.png`/`.webp`/`.jpg`, `<= 4 MiB`, `<= 2048` px)
/// into `<profile_dir>/wardrobe-accessories/<id>.json` (`mode: "sticker_2d"`), register its metadata
/// for both `"3d"` and `"2d"` dimensions in `wardrobe_state.imported_accessories` (matching official
/// KuroCat **Drop-In Profile** parity), equip it onto `slot`, and save `<profile_dir>/wardrobe.json`.
pub fn import_sticker_bytes_accessory(
    profile_dir: &Path,
    bytes: &[u8],
    stem_hint: &str,
    slot: WardrobeSlot,
    optional_name: Option<&str>,
    wardrobe_state: &mut WardrobeState,
) -> Result<WardrobeImportedAccessory, WardrobeSidecarError> {
    let sidecar_slug = {
        let raw_slug = slug_from_stem(stem_hint);
        if raw_slug == "model" && !stem_hint.trim().eq_ignore_ascii_case("model") {
            "sticker".to_string()
        } else {
            raw_slug
        }
    };
    let hash8 = fnv1a_64_hex8(bytes);
    // <= 33 chars ("community:stk-" + <=10 + "-" + 8) so upstream 36-char sanitize_cat_id matches 100%!
    let accessory_id = format!("community:stk-{sidecar_slug}-{hash8}");

    let fallback_name: String = stem_hint.trim().chars().take(32).collect();
    let display_name: String = optional_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(32).collect::<String>())
        .or_else(|| (!fallback_name.is_empty()).then_some(fallback_name))
        .unwrap_or_else(|| "自定义贴纸".to_string());

    let sidecar =
        WardrobeAccessorySidecar::from_sticker_bytes(&accessory_id, &display_name, slot, bytes)?;
    save_accessory_sidecar(profile_dir, &accessory_id, &sidecar)?;

    let now = now_unix_secs();
    let slot_str = slot.as_wire_str();
    let mut primary_entry: Option<WardrobeImportedAccessory> = None;

    // Official KuroCat registers `sticker_2d` community sidecars in both `"3d"` and `"2d"` dimensions.
    // Insert `"2d"` first then `"3d"` at index 0 so `"3d"` sits first in `imported_accessories`.
    for dim in ["2d", "3d"] {
        let entry_id = format!("acc-{dim}-{slot_str}-{accessory_id}");
        let entry = if let Some(existing) =
            wardrobe_state.imported_accessories.iter_mut().find(|a| {
                a.is_sidecar()
                    && a.dimension.as_deref().unwrap_or("3d") == dim
                    && a.slot == slot_str
                    && a.accessory_id == accessory_id
            }) {
            existing.name = display_name.clone();
            existing.community_mode = Some("sticker_2d".to_string());
            existing.imported_at = existing.imported_at.saturating_add(1).max(now);
            existing.clone()
        } else {
            let created = WardrobeImportedAccessory {
                id: entry_id,
                source_skin_id: None,
                dimension: Some(dim.to_string()),
                slot: slot_str.to_string(),
                accessory_id: accessory_id.clone(),
                name: display_name.clone(),
                short_code: None,
                community_mode: Some("sticker_2d".to_string()),
                has_community_spec: true,
                color: None,
                accent: None,
                transform: None,
                has_custom_image: false,
                image_hash: None,
                imported_at: now,
                extra: serde_json::Map::new(),
            };
            wardrobe_state
                .imported_accessories
                .insert(0, created.clone());
            created
        };
        if dim == "3d" {
            primary_entry = Some(entry);
        }
    }

    wardrobe_state.equip_slot(slot, Some(accessory_id));
    save_wardrobe_state(profile_dir, wardrobe_state)?;
    Ok(primary_entry.expect("3d primary entry always populated"))
}

/// Validate a local `.png` / `.webp` / `.jpg` / `.jpeg` sticker image (`<= 4 MiB`, `<= 2048` px),
/// write its `mode: "sticker_2d"` sidecar JSON atomically to `<profile_dir>/wardrobe-accessories/<id>.json`,
/// register it in `wardrobe_state.imported_accessories`, equip `slot`, and save `<profile_dir>/wardrobe.json`.
pub fn import_local_sticker_accessory(
    profile_dir: &Path,
    file_path: &Path,
    slot: WardrobeSlot,
    optional_name: Option<&str>,
    wardrobe_state: &mut WardrobeState,
) -> Result<WardrobeImportedAccessory, WardrobeSidecarError> {
    let bytes = read_validated_local_sticker_bytes(file_path)?;
    let stem_hint = file_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "sticker".to_string());
    import_sticker_bytes_accessory(
        profile_dir,
        &bytes,
        &stem_hint,
        slot,
        optional_name,
        wardrobe_state,
    )
}

/// Unequip (if active), remove metadata from `wardrobe_state.imported_accessories`, delete any
/// unreferenced `wardrobe-accessories/<id>.json` sidecar file, and save `<profile_dir>/wardrobe.json`.
pub fn remove_imported_accessory(
    profile_dir: &Path,
    item_id: &str,
    wardrobe_state: &mut WardrobeState,
) -> Result<bool, WardrobeSidecarError> {
    let removed = wardrobe_state.remove_imported_accessory_in_memory(item_id);
    if removed.is_empty() {
        return Ok(false);
    }

    for entry in &removed {
        if entry.is_sidecar() {
            let still_referenced = wardrobe_state
                .imported_accessories
                .iter()
                .any(|a| a.is_sidecar() && a.accessory_id == entry.accessory_id);
            if !still_referenced {
                if let Some(path) = accessory_sidecar_path_in(profile_dir, &entry.accessory_id) {
                    match fs::remove_file(&path) {
                        Ok(()) => {}
                        Err(err) if err.kind() == ErrorKind::NotFound => {}
                        Err(source) => {
                            return Err(WardrobeSidecarError::Io { path, source });
                        }
                    }
                }
            }
        }
    }

    save_wardrobe_state(profile_dir, wardrobe_state)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    #[test]
    fn builtin_catalog_contains_all_12_official_items_across_slots_plus_headset() {
        assert_eq!(BUILTIN_ACCESSORIES.len(), 12);
        assert_eq!(BUILTIN_3D_ACCESSORIES.len(), 12);
        assert_eq!(BUILTIN_HEADSET_META.id, "headset");
        assert_eq!(crate::profile::ProfileSettings::default().render_mode, "2d");

        let head_top_ids: Vec<&str> = builtin_accessories_for_slot(WardrobeSlot::HeadTop)
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(
            head_top_ids,
            vec![
                "witch-hat",
                "beret",
                "sprout",
                "halo",
                "straw-hat",
                "fish-clip",
                "chef-hat",
                "bucket-hat",
            ]
        );

        let face_ids: Vec<&str> = builtin_accessories_for_slot(WardrobeSlot::Face)
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(
            face_ids,
            vec!["pixel-shades", "round-glasses", "heart-blush"]
        );

        let neck_ids: Vec<&str> = builtin_accessories_for_slot(WardrobeSlot::Neck)
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(neck_ids, vec!["red-bowtie"]);

        let dir = tempdir().expect("temp wardrobe dir");
        for item in BUILTIN_ACCESSORIES {
            assert!(
                parse_hex_rgb_u8(item.default_color).is_some(),
                "invalid default_color on {}",
                item.id
            );
            assert!(
                parse_hex_rgb_u8(item.default_accent).is_some(),
                "invalid default_accent on {}",
                item.id
            );
            assert!(is_builtin_accessory_for_slot(item.slot, item.id));
            assert!(is_builtin_3d_accessory_for_slot(item.slot, item.id));

            let mut ws = WardrobeState::default();
            assert!(ws.equip_slot(item.slot, Some(item.id.to_string())));
            ws.set_headset_enabled(true);
            ws.set_slot_transform(item.slot, WardrobeTransform::new(0.15, -0.20, 1.10));
            save_wardrobe_state(dir.path(), &ws).expect("save wardrobe.json");
            let reloaded = load_wardrobe_state(dir.path()).expect("reload wardrobe.json");
            assert_eq!(reloaded.equipped_slot(item.slot), Some(item.id));
            assert!(reloaded.headset_enabled());
            assert_eq!(
                reloaded.slot_transform(item.slot),
                WardrobeTransform::new(0.15, -0.20, 1.10)
            );
        }

        for preset in WARDROBE_COLOR_PRESETS {
            assert!(parse_hex_rgb_u8(preset.color).is_some());
            assert!(parse_hex_rgb_u8(preset.accent).is_some());
        }
    }

    #[test]
    fn official_wardrobe_json_fixture_round_trips_losslessly_and_never_touches_minigame_files() {
        let dir = tempdir().expect("create temp profile dir");

        // Pre-populate untouched mini-game files + settings.json + .client-uid + wardrobe-accessories sidecar
        let mut untouched_sentinels: Vec<(PathBuf, String)> = Vec::new();
        for name in UNTOUCHED_MINIGAME_FILES
            .iter()
            .copied()
            .chain(["settings.json", ".client-uid"])
        {
            let p = dir.path().join(name);
            let content = format!("{{\"sentinel\": \"{name}\", \"untouched\": true}}\n");
            fs::write(&p, &content).unwrap();
            untouched_sentinels.push((p, content));
        }
        let sidecar_dir = wardrobe_accessories_dir(dir.path());
        fs::create_dir_all(&sidecar_dir).unwrap();
        let sidecar_file = sidecar_dir.join("community-star-crown.json");
        let sidecar_content = r#"{"slot":"headTop","mode":"glb_3d","glb":{"dataUrl":"data:model/gltf-binary;base64,Z2xURg=="}}"#;
        fs::write(&sidecar_file, sidecar_content).unwrap();

        let raw_fixture = r##"{
            "plazaBaseUrl": "https://kurocat.org/skins",
            "activeAccessories": {
                "headTop": "witch-hat",
                "headTopColor": "#2d214a",
                "headTopAccent": "#f5c842",
                "face": "pixel-shades",
                "neck": "red-bowtie",
                "neckColor": "#d93b48",
                "neckAccent": "#f5c842",
                "headset": true,
                "transforms": {
                    "headTop": { "x": 0.15, "y": -0.05, "scale": 1.25 },
                    "headset": { "x": 0.0, "y": 0.04, "scale": 1.05 }
                },
                "customSlotMeta": {
                    "face": {
                        "id": "acc-custom-3d-face-deadbeef",
                        "slot": "face",
                        "name": "贴纸墨镜",
                        "imageHash": "deadbeef01234567",
                        "sourceSkinId": "plaza-kc3d-abc123-3d"
                    }
                },
                "customSticker": {
                    "dataUrl": "data:image/png;base64,iVBORw0KGgo=",
                    "name": "小星星",
                    "x": 0.1,
                    "y": 0.2,
                    "scale": 0.5,
                    "rotationDeg": 15
                },
                "futureLoadoutField": { "sparkle": true }
            },
            "activeAssetSkinId": "plaza-kc3d-abc123-3d",
            "skinAccessories": {
                "3d:ragdoll": {
                    "headTop": "beret",
                    "headTopColor": "#c44552",
                    "face": null,
                    "neck": null,
                    "headset": false
                }
            },
            "skinAssetOwners": {
                "3d:ragdoll": "plaza-kc3d-abc123-3d"
            },
            "importedSkins": [
                {
                    "id": "plaza-kc3d-abc123-3d",
                    "shortCode": "KC3D-ABC123",
                    "name": "星夜布偶",
                    "preferredMode": "3d",
                    "hasGlb3D": false
                }
            ],
            "importedAccessories": [
                {
                    "id": "acc-3d-headTop-community:star-crown",
                    "sourceSkinId": null,
                    "dimension": "3d",
                    "slot": "headTop",
                    "accessoryId": "community:star-crown",
                    "name": "星光皇冠",
                    "shortCode": "KCA1-998877",
                    "communityMode": "glb_3d",
                    "hasCommunitySpec": true,
                    "color": null,
                    "accent": null,
                    "transform": { "x": 0.0, "y": 0.05, "scale": 1.1 },
                    "hasCustomImage": false,
                    "imageHash": null,
                    "importedAt": 1735200000,
                    "futureAccField": "kept"
                }
            ],
            "futureTopLevelWardrobe": {
                "version": 2,
                "tags": ["cozy", "wayland"]
            }
        }"##;
        let expected_initial: serde_json::Value =
            serde_json::from_str(raw_fixture).expect("parse fixture json");
        fs::write(wardrobe_path_in(dir.path()), raw_fixture).unwrap();

        let mut loaded = load_wardrobe_state(dir.path()).expect("load official wardrobe.json");
        assert_eq!(
            loaded.equipped_slot(WardrobeSlot::HeadTop),
            Some("witch-hat")
        );
        assert_eq!(
            loaded.equipped_slot(WardrobeSlot::Face),
            Some("pixel-shades")
        );
        assert_eq!(loaded.equipped_slot(WardrobeSlot::Neck), Some("red-bowtie"));
        assert!(loaded.headset_enabled());
        assert_eq!(
            loaded.slot_transform(WardrobeSlot::HeadTop),
            WardrobeTransform::new(0.15, -0.05, 1.25)
        );
        assert_eq!(
            loaded.headset_transform(),
            WardrobeTransform::new(0.0, 0.04, 1.05)
        );
        assert_eq!(loaded.imported_accessories.len(), 1);
        assert_eq!(
            loaded.imported_accessories[0].community_mode.as_deref(),
            Some("glb_3d")
        );

        // Saving unmodified loaded state must match the entire official fixture JSON 100% losslessly!
        save_wardrobe_state(dir.path(), &loaded).expect("save unmodified wardrobe.json");
        let saved_unmodified: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(wardrobe_path_in(dir.path())).unwrap())
                .unwrap();
        assert_eq!(saved_unmodified, expected_initial);

        // Mutate one slot (`face` -> `round-glasses`) and save; verify all unknown & nested fields survive!
        assert!(loaded.equip_slot(WardrobeSlot::Face, Some("round-glasses".to_string())));
        save_wardrobe_state(dir.path(), &loaded).expect("save mutated wardrobe.json");

        let saved_mutated: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(wardrobe_path_in(dir.path())).unwrap())
                .unwrap();
        let mut expected_mutated = expected_initial;
        expected_mutated["activeAccessories"]["face"] = json!("round-glasses");
        assert_eq!(saved_mutated, expected_mutated);

        // No leftover `.tmp` files in profile_dir
        for entry in fs::read_dir(dir.path()).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            assert!(
                !name.ends_with(".tmp"),
                "unexpected leftover temp file: {name}"
            );
        }

        // All mini-game files, settings.json, .client-uid, and wardrobe-accessories sidecars remain 100% untouched!
        for (path, sentinel) in untouched_sentinels {
            assert!(path.exists(), "profile file deleted: {}", path.display());
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                sentinel,
                "profile file modified: {}",
                path.display()
            );
        }
        assert_eq!(fs::read_to_string(&sidecar_file).unwrap(), sidecar_content);
    }

    #[test]
    fn missing_wardrobe_json_returns_default_and_clamps_transforms_and_colors_safely() {
        let dir = tempdir().expect("temp dir");
        let state = load_wardrobe_state(dir.path()).expect("missing wardrobe.json -> default");
        assert_eq!(state, WardrobeState::default());
        assert!(!state.has_any_equipped());
        assert!(!wardrobe_path_in(dir.path()).exists());

        // Transform clamping & default omission
        let mut ws = WardrobeState::default();
        assert!(ws.equip_slot(WardrobeSlot::HeadTop, Some("halo".to_string())));
        assert!(ws.has_any_equipped());
        assert_eq!(
            ws.effective_slot_colors(WardrobeSlot::HeadTop),
            ("#ffe066".to_string(), "#fff6c2".to_string())
        );

        // Out-of-bounds & non-finite transforms clamp safely
        assert!(ws.set_slot_transform(
            WardrobeSlot::HeadTop,
            WardrobeTransform {
                x: 9.5,
                y: -4.2,
                scale: 99.0,
            }
        ));
        assert_eq!(
            ws.slot_transform(WardrobeSlot::HeadTop),
            WardrobeTransform::new(1.0, -1.0, 1.8)
        );
        assert_eq!(
            WardrobeTransform {
                x: f32::NAN,
                y: f32::INFINITY,
                scale: f32::NEG_INFINITY,
            }
            .normalized(),
            WardrobeTransform::default()
        );

        // Custom `#RGB` / `#RRGGBB` color normalization & invalid color rejection
        assert!(!ws.set_slot_color(WardrobeSlot::HeadTop, "not-a-color", None));
        assert!(ws.set_slot_color(WardrobeSlot::HeadTop, "#F8A", Some("#FFF0C2")));
        assert_eq!(
            ws.effective_slot_colors(WardrobeSlot::HeadTop),
            ("#ff88aa".to_string(), "#fff0c2".to_string())
        );

        // Reset slot clears custom color + transform while preserving equipped accessory
        assert!(ws.reset_slot(WardrobeSlot::HeadTop));
        assert_eq!(ws.equipped_slot(WardrobeSlot::HeadTop), Some("halo"));
        assert_eq!(ws.slot_color(WardrobeSlot::HeadTop), None);
        assert_eq!(
            ws.slot_transform(WardrobeSlot::HeadTop),
            WardrobeTransform::default()
        );

        // Sidecar path sanitization prevents traversal
        assert_eq!(
            sanitize_accessory_sidecar_id("  ../../Community:My_Hat.glb "),
            "community-my_hat-glb"
        );
        assert_eq!(
            accessory_sidecar_path_in(dir.path(), "community:star_hat"),
            Some(
                dir.path()
                    .join("wardrobe-accessories")
                    .join("community-star_hat.json")
            )
        );
        assert_eq!(accessory_sidecar_path_in(dir.path(), "   ...   "), None);
    }

    fn minimal_test_glb_bytes() -> Vec<u8> {
        let mut json_bytes = br#"{"asset":{"version":"2.0"}}"#.to_vec();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
        let total_len = (12 + 8 + json_bytes.len()) as u32;
        let mut glb = Vec::with_capacity(total_len as usize);
        glb.extend_from_slice(&GLB_MAGIC);
        glb.extend_from_slice(&2_u32.to_le_bytes());
        glb.extend_from_slice(&total_len.to_le_bytes());
        glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        glb.extend_from_slice(b"JSON");
        glb.extend_from_slice(&json_bytes);
        glb
    }

    #[test]
    fn official_glb_sidecar_and_local_glb_import_remove_round_trip_losslessly() {
        let dir = tempdir().expect("temp profile dir");
        let glb = minimal_test_glb_bytes();
        let b64 = encode_base64(&glb);
        assert_eq!(
            decode_base64_bounded(&b64, MAX_GLB_PAYLOAD_BYTES).unwrap(),
            glb
        );

        // 1. Official KuroCat nested `glb.dataUrl` sidecar format + unknown fields round-trip losslessly
        let official_raw = format!(
            r#"{{
                "slot": "headTop",
                "mode": "glb_3d",
                "anim": "float",
                "futureSpecField": true,
                "glb": {{
                    "assetId": "ast_998877",
                    "dataUrl": "data:model/gltf-binary;base64,{b64}",
                    "scale": 1.15,
                    "facingYaw": 0.25
                }}
            }}"#
        );
        let expected_official_val: serde_json::Value = serde_json::from_str(&official_raw).unwrap();
        let sidecar_dir = wardrobe_accessories_dir(dir.path());
        fs::create_dir_all(&sidecar_dir).unwrap();
        fs::write(sidecar_dir.join("community-star-crown.json"), &official_raw).unwrap();

        let loaded_official =
            load_accessory_sidecar(dir.path(), "community:star-crown").expect("load official");
        assert_eq!(loaded_official.sidecar.slot, WardrobeSlot::HeadTop);
        assert_eq!(loaded_official.sidecar.mode, "glb_3d");
        assert_eq!(loaded_official.glb_bytes, glb);
        assert_eq!(
            serde_json::to_value(&loaded_official.sidecar).unwrap(),
            expected_official_val
        );

        // Flat top-level `dataUrl` (with raw base64) also decodes cleanly
        let flat_raw = format!(
            r#"{{"id":"custom:shades","name":"酷墨镜","slot":"face","mode":"glb_3d","dataUrl":"{b64}"}}"#
        );
        fs::write(sidecar_dir.join("custom-shades.json"), &flat_raw).unwrap();
        let loaded_flat =
            load_accessory_sidecar(dir.path(), "custom:shades").expect("load flat sidecar");
        assert_eq!(loaded_flat.sidecar.slot, WardrobeSlot::Face);
        assert_eq!(loaded_flat.glb_bytes, glb);

        // 2. Local `.glb` import validates file, writes sidecar atomically, populates `communitySlotMeta`,
        //    preserves other slots and untouched mini-game files, and round-trips `wardrobe.json`
        let minigame_file = dir.path().join("fishing.json");
        fs::write(&minigame_file, "{\"fish\":42}\n").unwrap();

        let local_glb_path = dir.path().join("Star_Crown.glb");
        fs::write(&local_glb_path, &glb).unwrap();

        let mut ws = WardrobeState::default();
        ws.equip_slot(WardrobeSlot::Face, Some("pixel-shades".to_string()));
        ws.extra
            .insert("futureRootKey".to_string(), json!({"keep": 1}));

        let imported = import_local_glb_accessory(
            dir.path(),
            &local_glb_path,
            WardrobeSlot::HeadTop,
            Some("星光小皇冠"),
            &mut ws,
        )
        .expect("import local .glb");

        assert_eq!(imported.name, "星光小皇冠");
        assert_eq!(imported.slot, "headTop");
        assert_eq!(imported.community_mode.as_deref(), Some("glb_3d"));
        assert!(imported.has_community_spec);
        assert_eq!(
            ws.equipped_slot(WardrobeSlot::HeadTop),
            Some(imported.accessory_id.as_str())
        );
        assert!(ws.active_accessories.head_top.is_none());
        assert_eq!(
            ws.active_accessories
                .community_slot_meta
                .get("headTop")
                .map(|m| (m.id.as_str(), m.mode.as_str(), m.name.as_str())),
            Some((imported.accessory_id.as_str(), "glb_3d", "星光小皇冠"))
        );
        // Existing face slot untouched!
        assert_eq!(ws.equipped_slot(WardrobeSlot::Face), Some("pixel-shades"));

        // Reload both `wardrobe.json` and the newly written sidecar from disk
        let reloaded_ws = load_wardrobe_state(dir.path()).expect("reload wardrobe.json");
        assert_eq!(reloaded_ws, ws);
        let reloaded_sidecar =
            load_accessory_sidecar(dir.path(), &imported.accessory_id).expect("reload sidecar");
        assert_eq!(reloaded_sidecar.glb_bytes, glb);
        let sidecar_disk_path = reloaded_sidecar.path.clone();
        assert!(sidecar_disk_path.is_file());

        // 3. Removing imported accessory unequips slot, deletes sidecar file, and preserves mini-game files
        let removed = remove_imported_accessory(dir.path(), &imported.id, &mut ws)
            .expect("remove imported accessory");
        assert!(removed);
        assert_eq!(ws.equipped_slot(WardrobeSlot::HeadTop), None);
        assert_eq!(ws.equipped_slot(WardrobeSlot::Face), Some("pixel-shades"));
        assert!(ws.imported_accessories.is_empty());
        assert!(!sidecar_disk_path.exists());
        assert_eq!(
            fs::read_to_string(&minigame_file).unwrap(),
            "{\"fish\":42}\n"
        );

        // 4. Rejects bad extension, bad magic, truncated binary, and > 12 MiB files cleanly
        let bad_ext = dir.path().join("hat.obj");
        fs::write(&bad_ext, &glb).unwrap();
        assert!(matches!(
            import_local_glb_accessory(dir.path(), &bad_ext, WardrobeSlot::HeadTop, None, &mut ws),
            Err(WardrobeSidecarError::UnsupportedFileExtension(_))
        ));

        let bad_magic = dir.path().join("bad_magic.glb");
        fs::write(&bad_magic, b"NOT_GLTF_1234567890123456").unwrap();
        assert!(matches!(
            import_local_glb_accessory(
                dir.path(),
                &bad_magic,
                WardrobeSlot::HeadTop,
                None,
                &mut ws
            ),
            Err(WardrobeSidecarError::InvalidGlbMagic)
        ));

        let truncated = dir.path().join("truncated.glb");
        fs::write(&truncated, &glb[..16]).unwrap();
        assert!(matches!(
            import_local_glb_accessory(
                dir.path(),
                &truncated,
                WardrobeSlot::HeadTop,
                None,
                &mut ws
            ),
            Err(WardrobeSidecarError::MalformedGlbContainer(_))
        ));

        let oversized_vec = vec![b'A'; MAX_GLB_PAYLOAD_BYTES + 1];
        assert!(matches!(
            validate_glb_container_bytes(&oversized_vec),
            Err(WardrobeSidecarError::PayloadTooLarge { .. })
        ));

        // 5. Local path normalizer handles quotes and mixed-case `file://` percent-encoded UTF-8 paths
        assert_eq!(
            normalize_local_glb_path("  'file:///tmp/%E6%98%9F%E5%85%89%20Hat.glb' "),
            "/tmp/星光 Hat.glb"
        );
        assert_eq!(
            normalize_local_glb_path("File:///tmp/mixed_case.glb"),
            "/tmp/mixed_case.glb"
        );
        assert_eq!(
            normalize_local_glb_path("fIlE://LoCaLhOsT/tmp/local_host.glb"),
            "/tmp/local_host.glb"
        );
        assert_eq!(
            normalize_local_glb_path("测试非前缀/hat.glb"),
            "测试非前缀/hat.glb"
        );
    }

    #[test]
    fn multibyte_utf8_hex_and_data_url_inputs_never_panic_on_char_boundaries() {
        // 3-byte ("测") and 6-byte ("测试") multi-byte UTF-8 inputs match 3/6 byte lengths of #RGB/#RRGGBB
        for raw in ["测", "#测", "测试", "#测试", "🐱a", "#🐱ab"] {
            assert_eq!(parse_hex_rgb_u8(raw), None, "expected None for {raw:?}");
            assert_eq!(normalize_hex_color(raw), None, "expected None for {raw:?}");
        }

        // 5-byte boundary inside multi-byte UTF-8 ("数据:abc", "测试") must not panic when checking "data:"
        for raw in [
            "测",
            "测试",
            "数据:abc",
            "数据:model/gltf-binary;base64,Z2xURg==",
        ] {
            let stripped = strip_data_url_base64_prefix(raw).expect("non-data prefix returns raw");
            assert_eq!(stripped, raw);
            assert!(
                decode_base64_bounded(raw, 64).is_err(),
                "expected clean InvalidBase64 Err for {raw:?}"
            );
        }

        // Mixed-case "DaTa:" prefix still strips cleanly
        assert_eq!(
            strip_data_url_base64_prefix("DaTa:model/gltf-binary;base64,Z2xURg==").unwrap(),
            "Z2xURg=="
        );
    }

    #[test]
    fn load_accessory_sidecar_rejects_non_regular_files_and_oversized_20mib_sidecars() {
        let dir = tempdir().expect("temp profile dir");
        let sidecar_dir = wardrobe_accessories_dir(dir.path());
        fs::create_dir_all(&sidecar_dir).unwrap();

        // 1. Directory masquerading as `<id>.json` fails `!meta.is_file()` cleanly
        let dir_as_json = sidecar_dir.join("community-dir-bomb.json");
        fs::create_dir_all(&dir_as_json).unwrap();
        assert!(matches!(
            load_accessory_sidecar(dir.path(), "community:dir-bomb"),
            Err(WardrobeSidecarError::Io { .. })
        ));

        // 2. Oversized > 20 MiB sparse sidecar fails immediately with `PayloadTooLarge`
        let huge_json = sidecar_dir.join("community-huge-sidecar.json");
        let f = File::create(&huge_json).unwrap();
        f.set_len((MAX_SIDECAR_JSON_BYTES + 4096) as u64).unwrap();
        drop(f);
        assert!(matches!(
            load_accessory_sidecar(dir.path(), "community:huge-sidecar"),
            Err(WardrobeSidecarError::PayloadTooLarge {
                max: MAX_SIDECAR_JSON_BYTES,
                ..
            })
        ));

        // 3. `.take(max + 1)` cap also enforces strict bound on streaming read
        let small_over = sidecar_dir.join("small-over.json");
        fs::write(&small_over, vec![b' '; 129]).unwrap();
        assert!(matches!(
            read_bounded_sidecar_json_with_max(&small_over, 128),
            Err(WardrobeSidecarError::PayloadTooLarge { max: 128, .. })
        ));
    }

    #[test]
    fn removing_imported_glb_from_one_slot_keeps_other_slot_equipped_and_sidecar_intact() {
        let dir = tempdir().expect("temp profile dir");
        let glb = minimal_test_glb_bytes();
        let mut ws = WardrobeState::default();

        let head_entry = import_glb_bytes_accessory(
            dir.path(),
            &glb,
            "shared_star",
            WardrobeSlot::HeadTop,
            Some("头顶星星"),
            &mut ws,
        )
        .expect("import into headTop");
        let neck_entry = import_glb_bytes_accessory(
            dir.path(),
            &glb,
            "shared_star",
            WardrobeSlot::Neck,
            Some("领口星星"),
            &mut ws,
        )
        .expect("import same .glb bytes into neck");

        assert_eq!(head_entry.accessory_id, neck_entry.accessory_id);
        assert_ne!(head_entry.id, neck_entry.id);
        assert_eq!(
            ws.equipped_slot(WardrobeSlot::HeadTop),
            Some(head_entry.accessory_id.as_str())
        );
        assert_eq!(
            ws.equipped_slot(WardrobeSlot::Neck),
            Some(neck_entry.accessory_id.as_str())
        );

        let sidecar_path = accessory_sidecar_path_in(dir.path(), &neck_entry.accessory_id).unwrap();
        assert!(sidecar_path.is_file());

        // Removing the `headTop` entry MUST unequip ONLY `headTop`, leaving `neck` equipped & sidecar intact!
        let removed_head =
            remove_imported_accessory(dir.path(), &head_entry.id, &mut ws).expect("remove headTop");
        assert!(removed_head);
        assert_eq!(ws.equipped_slot(WardrobeSlot::HeadTop), None);
        assert_eq!(
            ws.equipped_slot(WardrobeSlot::Neck),
            Some(neck_entry.accessory_id.as_str()),
            "neck slot sharing content-hashed accessory_id must remain equipped"
        );
        assert_eq!(ws.imported_accessories.len(), 1);
        assert_eq!(ws.imported_accessories[0].id, neck_entry.id);
        assert!(
            sidecar_path.is_file(),
            "shared sidecar file must remain intact while neck entry still references it"
        );
        assert_eq!(
            load_accessory_sidecar(dir.path(), &neck_entry.accessory_id)
                .expect("sidecar still readable")
                .glb_bytes,
            glb
        );

        // Removing the last referencing entry (`neck`) unequips `neck` and cleans up the sidecar file
        let removed_neck =
            remove_imported_accessory(dir.path(), &neck_entry.id, &mut ws).expect("remove neck");
        assert!(removed_neck);
        assert_eq!(ws.equipped_slot(WardrobeSlot::Neck), None);
        assert!(ws.imported_accessories.is_empty());
        assert!(!sidecar_path.exists());
    }

    fn encode_test_sticker(width: u32, height: u32, fmt: ImageFormat) -> Vec<u8> {
        let mut out = Vec::new();
        match fmt {
            ImageFormat::Jpeg => {
                let img = image::RgbImage::from_fn(width, height, |x, y| {
                    image::Rgb([(x * 31) as u8, (y * 17) as u8, 0xCC])
                });
                img.write_to(&mut Cursor::new(&mut out), ImageFormat::Jpeg)
                    .expect("encode test jpeg");
            }
            _ => {
                let img = image::RgbaImage::from_fn(width, height, |x, y| {
                    image::Rgba([0xFF, (x * 23) as u8, (y * 19) as u8, 0xE0])
                });
                img.write_to(&mut Cursor::new(&mut out), fmt)
                    .expect("encode test sticker");
            }
        }
        out
    }

    #[test]
    fn local_sticker_png_webp_jpg_import_validation_and_procedural_3d_sidecar_round_trips() {
        let dir = tempdir().expect("temp profile dir");
        let minigame_file = dir.path().join("aquarium.json");
        fs::write(&minigame_file, "{\"fish\":7}\n").unwrap();

        let png_bytes = encode_test_sticker(24, 16, ImageFormat::Png);
        let webp_bytes = encode_test_sticker(20, 20, ImageFormat::WebP);
        let jpg_bytes = encode_test_sticker(18, 12, ImageFormat::Jpeg);

        // 1. Validate PNG, WebP, and JPEG decoding & metadata
        assert_eq!(
            validate_sticker_image_bytes(&png_bytes).unwrap(),
            ValidatedStickerMeta {
                format: StickerImageFormat::Png,
                width: 24,
                height: 16,
            }
        );
        assert_eq!(
            validate_sticker_image_bytes(&webp_bytes).unwrap(),
            ValidatedStickerMeta {
                format: StickerImageFormat::Webp,
                width: 20,
                height: 20,
            }
        );
        assert_eq!(
            validate_sticker_image_bytes(&jpg_bytes).unwrap(),
            ValidatedStickerMeta {
                format: StickerImageFormat::Jpeg,
                width: 18,
                height: 12,
            }
        );

        // 2. Reject > 4 MiB, > 2048 px width/height, SVG/invalid magic, and truncated image payloads
        let over_4mib = vec![0x89; MAX_STICKER_PAYLOAD_BYTES + 1];
        assert!(matches!(
            validate_sticker_image_bytes(&over_4mib),
            Err(WardrobeSidecarError::PayloadTooLarge {
                max: MAX_STICKER_PAYLOAD_BYTES,
                ..
            })
        ));

        let wide_2049_png = encode_test_sticker(MAX_STICKER_IMAGE_DIM + 1, 8, ImageFormat::Png);
        assert!(wide_2049_png.len() < 64 * 1024);
        assert!(matches!(
            validate_sticker_image_bytes(&wide_2049_png),
            Err(WardrobeSidecarError::StickerDimensionsTooLarge {
                width: 2049,
                height: 8,
                max_dim: MAX_STICKER_IMAGE_DIM,
            })
        ));

        let tall_2049_png = encode_test_sticker(8, MAX_STICKER_IMAGE_DIM + 1, ImageFormat::Png);
        assert!(matches!(
            validate_sticker_image_bytes(&tall_2049_png),
            Err(WardrobeSidecarError::StickerDimensionsTooLarge {
                width: 8,
                height: 2049,
                max_dim: MAX_STICKER_IMAGE_DIM,
            })
        ));

        assert!(matches!(
            validate_sticker_image_bytes(b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>"),
            Err(WardrobeSidecarError::InvalidStickerMagic)
        ));

        let mut truncated_png = png_bytes[..(png_bytes.len() / 2)].to_vec();
        truncated_png.push(0x00);
        assert!(matches!(
            validate_sticker_image_bytes(&truncated_png),
            Err(WardrobeSidecarError::MalformedStickerImage(_))
        ));

        // 3. Import `.png`, `.webp`, `.jpg` local files into `headTop`, `face`, `neck` and round-trip losslessly
        let png_path = dir.path().join("Sakura_Clip.png");
        let webp_path = dir.path().join("Star_Blush.webp");
        let jpg_path = dir.path().join("Cozy_Tag.jpeg");
        fs::write(&png_path, &png_bytes).unwrap();
        fs::write(&webp_path, &webp_bytes).unwrap();
        fs::write(&jpg_path, &jpg_bytes).unwrap();

        let mut ws = WardrobeState::default();
        ws.extra
            .insert("unknownTopLevel".to_string(), json!({"v": 3}));

        let imp_head = import_local_sticker_accessory(
            dir.path(),
            &png_path,
            WardrobeSlot::HeadTop,
            Some("樱花发夹"),
            &mut ws,
        )
        .expect("import png sticker");
        let imp_face = import_local_sticker_accessory(
            dir.path(),
            &webp_path,
            WardrobeSlot::Face,
            Some("星星腮红"),
            &mut ws,
        )
        .expect("import webp sticker");
        let imp_neck = import_local_sticker_accessory(
            dir.path(),
            &jpg_path,
            WardrobeSlot::Neck,
            None,
            &mut ws,
        )
        .expect("import jpeg sticker");

        assert!(imp_head.accessory_id.len() <= 36);
        assert_eq!(imp_head.community_mode.as_deref(), Some("sticker_2d"));
        assert_eq!(imp_neck.name, "Cozy_Tag");
        // Both "3d" and "2d" dimension entries exist for official KuroCat Drop-In Profile parity,
        // while `imported_sidecar_accessories` deduplicates them cleanly to 3 UI cards!
        assert_eq!(ws.imported_accessories.len(), 6);
        assert_eq!(ws.imported_sidecar_accessories(None).len(), 3);
        assert_eq!(
            ws.equipped_slot(WardrobeSlot::HeadTop),
            Some(imp_head.accessory_id.as_str())
        );
        assert_eq!(
            ws.equipped_slot(WardrobeSlot::Face),
            Some(imp_face.accessory_id.as_str())
        );
        assert_eq!(
            ws.equipped_slot(WardrobeSlot::Neck),
            Some(imp_neck.accessory_id.as_str())
        );

        let reloaded_ws = load_wardrobe_state(dir.path()).expect("reload wardrobe.json");
        assert_eq!(reloaded_ws, ws);

        let (_, head_sidecar) =
            load_raw_accessory_sidecar(dir.path(), &imp_head.accessory_id).unwrap();
        assert_eq!(head_sidecar.mode, "sticker_2d");
        assert_eq!(head_sidecar.decode_sticker_bytes().unwrap(), png_bytes);

        // Removing `imp_head` removes BOTH 3d & 2d entries for headTop, unequips headTop, and deletes its sidecar
        let head_sidecar_path =
            accessory_sidecar_path_in(dir.path(), &imp_head.accessory_id).unwrap();
        assert!(head_sidecar_path.is_file());
        assert!(remove_imported_accessory(dir.path(), &imp_head.id, &mut ws).unwrap());
        assert_eq!(ws.equipped_slot(WardrobeSlot::HeadTop), None);
        assert_eq!(ws.imported_accessories.len(), 4);
        assert_eq!(ws.imported_sidecar_accessories(None).len(), 2);
        assert!(!head_sidecar_path.exists());

        // 4. Official `sticker_2d` & `procedural_3d` sidecar fixtures with `anim` & unknown fields round-trip 100% losslessly!
        let png_b64 = encode_base64(&png_bytes);
        let official_sticker_json = format!(
            r##"{{
                "slot": "face",
                "mode": "sticker_2d",
                "anim": "bob",
                "defaultColor": "#ff88aa",
                "futureStickerMeta": {{"author": "Mochi"}},
                "sticker": {{
                    "assetId": "ast_stk_42",
                    "url": "https://kurocat.org/api/v1/assets/ast_stk_42.png",
                    "dataUrl": "data:image/png;base64,{png_b64}",
                    "scale": 1.35,
                    "offsetX": 0.05,
                    "offsetY": -0.02,
                    "customHint": true
                }}
            }}"##
        );
        let expected_sticker_val: serde_json::Value =
            serde_json::from_str(&official_sticker_json).unwrap();
        let parsed_sticker: WardrobeAccessorySidecar =
            serde_json::from_str(&official_sticker_json).unwrap();
        assert_eq!(parsed_sticker.parsed_anim(), WardrobeSidecarAnim::Bob);
        assert_eq!(
            parsed_sticker.sticker.as_ref().unwrap().effective_scale(),
            1.35
        );
        assert_eq!(parsed_sticker.decode_sticker_image().unwrap().width, 24);
        assert_eq!(
            serde_json::to_value(&parsed_sticker).unwrap(),
            expected_sticker_val
        );

        let official_proc_json = r##"{
            "slot": "headTop",
            "mode": "procedural_3d",
            "anim": "spin",
            "defaultColor": "#ffe066",
            "defaultAccent": "#52f7d4",
            "futureProcRoot": "preserved",
            "procedural3d": {
                "outlineColor": "#111218",
                "primitives": [
                    {
                        "shape": "torus",
                        "pos": [0.0, 0.22, 0.0],
                        "rot": [1.5708, 0.0, 0.0],
                        "scale": [0.48, 0.48, 0.48],
                        "color": "#ffe066",
                        "emissive": "#fff6c2",
                        "roughness": 0.25,
                        "extraPrimField": 99
                    },
                    {
                        "shape": "roundedBox",
                        "pos": [0.0, 0.34, 0.0],
                        "scale": [0.14, 0.14, 0.14],
                        "color": "#52f7d4"
                    }
                ]
            }
        }"##;
        let expected_proc_val: serde_json::Value =
            serde_json::from_str(official_proc_json).unwrap();
        save_accessory_sidecar(
            dir.path(),
            "community:proc-halo-star",
            &serde_json::from_str(official_proc_json).unwrap(),
        )
        .expect("save procedural_3d sidecar");

        let (_, loaded_proc) =
            load_raw_accessory_sidecar(dir.path(), "community:proc-halo-star").unwrap();
        assert_eq!(loaded_proc.parsed_anim(), WardrobeSidecarAnim::Spin);
        assert_eq!(loaded_proc.validate_procedural_3d().unwrap().len(), 2);
        assert_eq!(
            loaded_proc.validate_procedural_3d().unwrap()[0].parsed_shape(),
            WardrobeProceduralShape::Torus
        );
        assert_eq!(
            loaded_proc.validate_procedural_3d().unwrap()[1].parsed_shape(),
            WardrobeProceduralShape::RoundedBox
        );
        assert_eq!(
            serde_json::to_value(&loaded_proc).unwrap(),
            expected_proc_val
        );

        assert_eq!(
            fs::read_to_string(&minigame_file).unwrap(),
            "{\"fish\":7}\n"
        );
    }

    #[test]
    fn sticker_sidecar_without_has_community_spec_flag_deletes_2d_and_3d_siblings_uniformly() {
        let dir = tempdir().expect("temp profile dir");
        let mut ws = WardrobeState::default();
        let acc_id = "community:stk-upstream-bow";

        for dim in ["3d", "2d"] {
            let entry = WardrobeImportedAccessory {
                id: format!("upstream-{dim}-{acc_id}"),
                source_skin_id: None,
                dimension: Some(dim.to_string()),
                slot: "neck".to_string(),
                accessory_id: acc_id.to_string(),
                name: "上游贴纸蝴蝶结".to_string(),
                short_code: None,
                community_mode: Some("sticker_2d".to_string()),
                has_community_spec: false,
                color: None,
                accent: None,
                transform: None,
                has_custom_image: false,
                image_hash: None,
                imported_at: 100,
                extra: serde_json::Map::new(),
            };
            assert!(entry.is_sidecar());
            ws.imported_accessories.push(entry);
        }

        // Write a dummy sidecar JSON file so on-disk removal is verified too.
        let sidecar_path = accessory_sidecar_path_in(dir.path(), acc_id).unwrap();
        fs::create_dir_all(sidecar_path.parent().unwrap()).unwrap();
        fs::write(&sidecar_path, "{}\n").unwrap();

        assert_eq!(ws.imported_sidecar_accessories(None).len(), 1);
        assert!(ws.equip_slot(WardrobeSlot::Neck, Some(acc_id.to_string())));
        assert_eq!(ws.equipped_slot(WardrobeSlot::Neck), Some(acc_id));

        // Deleting by the 3D entry's `id` MUST remove BOTH `"3d"` and `"2d"` sibling entries,
        // unequip Neck, and unlink the sidecar JSON file even when `has_community_spec == false`.
        assert!(remove_imported_accessory(
            dir.path(),
            "upstream-3d-community:stk-upstream-bow",
            &mut ws
        )
        .expect("remove upstream sticker_2d entry"));
        assert!(ws.imported_accessories.is_empty());
        assert!(ws.imported_sidecar_accessories(None).is_empty());
        assert_eq!(ws.equipped_slot(WardrobeSlot::Neck), None);
        assert!(!sidecar_path.exists());
    }
}
