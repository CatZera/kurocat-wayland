//! Lossless **Wardrobe Loadout** (`~/.config/kuro-cat-pet/wardrobe.json`) and
//! `wardrobe-accessories/` sidecar metadata, transform clamping, color presets,
//! and catalog definitions for all 10 official built-in 3D accessories + `headset`
//! (ADR 0002, ADR 0010).

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::profile::{atomic_write_bytes, ProfileError};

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

/// Catalog metadata for one of the 10 official built-in procedural 3D accessories.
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

/// Metadata for the built-in 3D neon gaming headset (`headset: bool`).
pub const BUILTIN_HEADSET_META: BuiltinHeadsetMeta = BuiltinHeadsetMeta {
    id: HEADSET_SLOT_KEY,
    name_zh: "霓虹电竞耳机",
    name_en: "Neon Gaming Headset",
    description_zh: "贴合双耳曲线的立体电竞头戴耳机，配荧光呼吸灯环与弯折麦克风。",
    emoji: "🎧",
};

/// Complete catalog of all 10 official built-in 3D accessories across `headTop` (7), `face` (2), and `neck` (1).
pub const BUILTIN_3D_ACCESSORIES: [BuiltinAccessoryMeta; 10] = [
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

/// Look up catalog metadata for a built-in 3D accessory ID (e.g. `"witch-hat"`, `"pixel-shades"`).
pub fn builtin_accessory_meta(id: &str) -> Option<&'static BuiltinAccessoryMeta> {
    let clean = id.trim();
    BUILTIN_3D_ACCESSORIES.iter().find(|item| item.id == clean)
}

/// Return all built-in 3D accessories belonging to `slot`.
pub fn builtin_accessories_for_slot(slot: WardrobeSlot) -> Vec<&'static BuiltinAccessoryMeta> {
    BUILTIN_3D_ACCESSORIES
        .iter()
        .filter(|item| item.slot == slot)
        .collect()
}

/// Returns `true` when `id` is a built-in 3D accessory valid for `slot`.
pub fn is_builtin_3d_accessory_for_slot(slot: WardrobeSlot, id: &str) -> bool {
    builtin_accessory_meta(id).is_some_and(|meta| meta.slot == slot)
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
        let direct = match slot {
            WardrobeSlot::HeadTop => self.active_accessories.head_top.as_deref(),
            WardrobeSlot::Face => self.active_accessories.face.as_deref(),
            WardrobeSlot::Neck => self.active_accessories.neck.as_deref(),
        }
        .map(str::trim)
        .filter(|s| !s.is_empty());

        direct.or_else(|| {
            self.active_accessories
                .community_slot_meta
                .get(slot.as_wire_str())
                .map(|m| m.id.trim())
                .filter(|s| !s.is_empty())
        })
    }

    /// Equip `item_id` (`Some("witch-hat")` etc.) or unequip (`None` / blank) on `slot`.
    ///
    /// Switching to a different item or unequipping resets custom color overrides for `slot`
    /// so each accessory starts with its authentic palette; unequipping also clears slot transform.
    /// Returns `true` when the loadout changed.
    pub fn equip_slot(&mut self, slot: WardrobeSlot, item_id: Option<String>) -> bool {
        let clean_next = item_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let slot_key = slot.as_wire_str();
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    #[test]
    fn builtin_3d_catalog_contains_all_10_official_items_across_slots_plus_headset() {
        assert_eq!(BUILTIN_3D_ACCESSORIES.len(), 10);
        assert_eq!(BUILTIN_HEADSET_META.id, "headset");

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
                "chef-hat",
                "bucket-hat",
            ]
        );

        let face_ids: Vec<&str> = builtin_accessories_for_slot(WardrobeSlot::Face)
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(face_ids, vec!["pixel-shades", "round-glasses"]);

        let neck_ids: Vec<&str> = builtin_accessories_for_slot(WardrobeSlot::Neck)
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(neck_ids, vec!["red-bowtie"]);

        for item in BUILTIN_3D_ACCESSORIES {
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
            assert!(is_builtin_3d_accessory_for_slot(item.slot, item.id));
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
}
