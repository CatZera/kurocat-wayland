//! Official KuroCat Visit WebSocket JSON wire protocol types, serializers, parsers,
//! UID normalizers, and Christian's algorithm NTP RTT/clock-offset estimator.
//!
//! Mirrors `visitClient.ts`, `visitTypes.ts`, and `desktopVisit.ts` verbatim.
//! Per ADR 0002, zero fork-only fields (`visitGuestShowTyping`, `menuPinned`,
//! `menuWidth`, `menuHeight`, etc.) exist anywhere in outbound wire types.

use std::collections::BTreeMap;

use kurocat_core::profile::{
    is_valid_visit_uid as core_is_valid_visit_uid, normalize_visit_uid_input,
};
use kurocat_core::{
    breed_palette, normalize_hex_color, BreedPattern, CompanionProp, WardrobeTransform,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use thiserror::Error;

/// Maximum friend list size accepted on `register`, `door_policy`, and `check_friends`.
pub const MAX_WIRE_FRIENDS: usize = 200;

/// Maximum nickname character length (`visitTypes.ts` `.slice(0, 16)`).
pub const MAX_NICK_CHARS: usize = 16;

/// Maximum outbound chat bubble / UID friend note character length (`visitClient.ts` `.slice(0, 24)`).
pub const MAX_BUBBLE_OR_NOTE_CHARS: usize = 24;

/// Maximum inbound chat bubble character length (`desktopVisit.ts` `.slice(0, 32)`).
pub const MAX_INBOUND_BUBBLE_CHARS: usize = 32;

/// Errors returned when parsing an inbound WebSocket JSON frame.
#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("invalid JSON frame: {0}")]
    InvalidJson(#[from] serde_json::Error),
    #[error("WebSocket frame root must be a JSON object")]
    NotAnObject,
    #[error("WebSocket frame is missing non-empty string tag `t`")]
    MissingTag,
}

/// Truncate a string to at most `max_chars` Unicode scalar values after trimming whitespace.
pub fn trim_and_bound_chars(raw: &str, max_chars: usize) -> String {
    raw.trim().chars().take(max_chars).collect()
}

/// Returns `true` when `uid` matches official `UID_PATTERN` (`KC-XXXXXXX`, `KC-DDDDDD`, or canonical lowercase vanity UID).
#[inline]
pub fn is_valid_visit_uid(uid: &str) -> bool {
    core_is_valid_visit_uid(uid)
}

/// Normalize user-entered or wire Visit UID strings identically to `normalizeUidInput` in `visitTypes.ts`.
#[inline]
pub fn normalize_uid_input(raw: &str) -> String {
    normalize_visit_uid_input(raw)
}

/// Sanitize a list of friend UIDs (normalizing, deduplicating while preserving order, capping at 200).
pub fn sanitize_friend_uids<I, S>(uids: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out = Vec::new();
    for raw in uids {
        if out.len() >= MAX_WIRE_FRIENDS {
            break;
        }
        let clean = normalize_uid_input(raw.as_ref());
        if !clean.is_empty() && is_valid_visit_uid(&clean) && !out.contains(&clean) {
            out.push(clean);
        }
    }
    out
}

/// Official `VisitDoorPolicy` (`'all' | 'friends' | 'dnd'`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum VisitDoorPolicy {
    All,
    #[default]
    Friends,
    Dnd,
}

impl VisitDoorPolicy {
    pub fn from_wire_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" => Self::All,
            "dnd" => Self::Dnd,
            _ => Self::Friends,
        }
    }

    pub fn as_wire_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Friends => "friends",
            Self::Dnd => "dnd",
        }
    }
}

/// Official `VisitHubTab` / Visit session mode (`'desk' | 'piano'`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum VisitHubMode {
    #[default]
    Desk,
    Piano,
}

impl VisitHubMode {
    pub fn from_wire_str(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("piano") {
            Self::Piano
        } else {
            Self::Desk
        }
    }
}

/// Official `VisitRoomRole` (`'host' | 'guest'`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum VisitRoomRole {
    #[default]
    Host,
    Guest,
}

impl VisitRoomRole {
    pub fn from_wire_str(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("guest") {
            Self::Guest
        } else {
            Self::Host
        }
    }
}

/// Official render dimension hint (`'2d' | '3d'`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum VisitRenderDim {
    #[default]
    #[serde(rename = "2d")]
    TwoD,
    #[serde(rename = "3d")]
    ThreeD,
}

/// Official `VisitGuestProp` wire enum (`'pure' | 'cushion' | 'scratcher' | 'cafe' | 'book'`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum VisitWireProp {
    Pure,
    #[default]
    Cushion,
    Scratcher,
    Cafe,
    Book,
}

impl VisitWireProp {
    /// Normalize an arbitrary wire prop string identically to `normalizeVisitGuestProp` in `visitTypes.ts`.
    pub fn from_wire_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pure" => Self::Pure,
            "scratcher" => Self::Scratcher,
            "cafe" => Self::Cafe,
            "book" => Self::Book,
            _ => Self::Cushion,
        }
    }

    pub fn as_wire_str(self) -> &'static str {
        match self {
            Self::Pure => "pure",
            Self::Cushion => "cushion",
            Self::Scratcher => "scratcher",
            Self::Cafe => "cafe",
            Self::Book => "book",
        }
    }
}

impl From<CompanionProp> for VisitWireProp {
    fn from(prop: CompanionProp) -> Self {
        match prop {
            CompanionProp::Pure => Self::Pure,
            CompanionProp::Cushion | CompanionProp::Keyboard => Self::Cushion,
            CompanionProp::Book => Self::Book,
            CompanionProp::Cafe => Self::Cafe,
            CompanionProp::Scratcher => Self::Scratcher,
        }
    }
}

impl From<VisitWireProp> for CompanionProp {
    fn from(prop: VisitWireProp) -> Self {
        match prop {
            VisitWireProp::Pure => Self::Pure,
            VisitWireProp::Cushion => Self::Cushion,
            VisitWireProp::Scratcher => Self::Scratcher,
            VisitWireProp::Cafe => Self::Cafe,
            VisitWireProp::Book => Self::Book,
        }
    }
}

/// Official `v_pet` target zone (`'head' | 'chin'`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum VisitPetKind {
    #[default]
    Head,
    Chin,
}

impl VisitPetKind {
    pub fn from_wire_str(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("chin") {
            Self::Chin
        } else {
            Self::Head
        }
    }
}

/// Official `CollarColorId` (`'none' | 'red' | 'blue' | 'pink' | 'green'`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum VisitCollarColor {
    #[default]
    None,
    Red,
    Blue,
    Pink,
    Green,
}

impl VisitCollarColor {
    pub fn from_wire_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "red" => Self::Red,
            "blue" => Self::Blue,
            "pink" => Self::Pink,
            "green" => Self::Green,
            _ => Self::None,
        }
    }
}

/// Official crown variant (`'gold' | 'diamond' | 'twin'`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum VisitCrownVariant {
    #[default]
    Gold,
    Diamond,
    Twin,
}

/// Official crown appearance field on `VisitCatAppearance`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisitCrownConfig {
    pub visible: bool,
    pub variant: VisitCrownVariant,
}

/// Official fish collar name-tag config on `VisitCatAppearance` (`catNameTag.ts` / `desktopVisit.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct VisitNameTagConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub with_bell: Option<bool>,
}

/// Compact serializable wardrobe accessories payload (`VisitAccessoryPayload` in `visitTypes.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct VisitAccessoryPayload {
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headset: Option<bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub transforms: BTreeMap<String, WardrobeTransform>,
    #[serde(
        rename = "communityCodes",
        default,
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub community_codes: BTreeMap<String, String>,
    #[serde(
        rename = "customSlotShortCodes",
        default,
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub custom_slot_short_codes: BTreeMap<String, String>,
    /// Preserves unknown future fields safely without strict rejection.
    #[serde(flatten, default, skip_serializing_if = "Map::is_empty")]
    pub extra: Map<String, Value>,
}

impl VisitAccessoryPayload {
    /// Forgiving inbound parser matching `sanitizeIncomingAppearance` in `desktopVisit.ts`:
    /// clamps transforms, normalizes hex colors, tolerates null/malformed optional subfields,
    /// and preserves unknown extra keys safely.
    pub fn from_inbound_value(raw: &Value) -> Option<Self> {
        let obj = raw.as_object()?;
        let clean_id = |key: &str| -> Option<String> {
            obj.get(key)
                .and_then(Value::as_str)
                .map(|s| trim_and_bound_chars(s, 96))
                .filter(|s| !s.is_empty())
        };
        let clean_color = |key: &str| -> Option<String> {
            obj.get(key)
                .and_then(Value::as_str)
                .and_then(normalize_hex_color)
        };

        let mut transforms = BTreeMap::new();
        if let Some(tr_obj) = obj.get("transforms").and_then(Value::as_object) {
            for (slot_key, tf_val) in tr_obj {
                let clean_slot = slot_key.trim();
                if clean_slot.is_empty() {
                    continue;
                }
                if let Some(tf_map) = tf_val.as_object() {
                    let x = tf_map.get("x").and_then(Value::as_f64).unwrap_or(0.0) as f32;
                    let y = tf_map.get("y").and_then(Value::as_f64).unwrap_or(0.0) as f32;
                    let scale = tf_map.get("scale").and_then(Value::as_f64).unwrap_or(1.0) as f32;
                    transforms.insert(clean_slot.to_string(), WardrobeTransform::new(x, y, scale));
                }
            }
        }

        let parse_code_map = |field: &str| -> BTreeMap<String, String> {
            let mut map = BTreeMap::new();
            if let Some(sub) = obj.get(field).and_then(Value::as_object) {
                for (k, v) in sub {
                    let ck = k.trim();
                    if ck.is_empty() {
                        continue;
                    }
                    if let Some(code) = v
                        .as_str()
                        .map(|s| trim_and_bound_chars(s, 64))
                        .filter(|s| !s.is_empty())
                    {
                        map.insert(ck.to_string(), code);
                    }
                }
            }
            map
        };

        let known_keys = [
            "headTop",
            "headTopColor",
            "headTopAccent",
            "face",
            "faceColor",
            "faceAccent",
            "neck",
            "neckColor",
            "neckAccent",
            "headset",
            "transforms",
            "communityCodes",
            "customSlotShortCodes",
        ];
        let mut extra = Map::new();
        for (k, v) in obj {
            if !known_keys.contains(&k.as_str()) {
                extra.insert(k.clone(), v.clone());
            }
        }

        Some(Self {
            head_top: clean_id("headTop"),
            head_top_color: clean_color("headTopColor"),
            head_top_accent: clean_color("headTopAccent"),
            face: clean_id("face"),
            face_color: clean_color("faceColor"),
            face_accent: clean_color("faceAccent"),
            neck: clean_id("neck"),
            neck_color: clean_color("neckColor"),
            neck_accent: clean_color("neckAccent"),
            headset: obj.get("headset").and_then(Value::as_bool),
            transforms,
            community_codes: parse_code_map("communityCodes"),
            custom_slot_short_codes: parse_code_map("customSlotShortCodes"),
            extra,
        })
    }
}

/// Official `CatSkinConfig` subset serialized inside `VisitCatAppearance.skin`.
///
/// Explicitly typed without arbitrary settings maps so fork-only keys can never leak onto the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisitSkinConfig {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builtin: Option<bool>,
    pub fur_color: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fur_secondary_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outline_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ear_inner_color: Option<String>,
    pub eye_color_top: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nose_color: Option<String>,
}

fn rgba_to_hex(rgba: [u8; 4]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgba[0], rgba[1], rgba[2])
}

/// Official `VisitCatAppearance` payload synced over `knock`, `match_join`, `v_skin`,
/// `incoming_knock`, and `room_joined`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisitCatAppearance {
    pub skin: VisitSkinConfig,
    pub collar: VisitCollarColor,
    pub name_tag: VisitNameTagConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub santa_hat: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub christmas_scarf: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crown: Option<VisitCrownConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render_mode: Option<VisitRenderDim>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plaza_short_code: Option<String>,
    #[serde(
        rename = "hasCustomParts3D",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub has_custom_parts_3d: Option<bool>,
    #[serde(rename = "hasOpen3D", default, skip_serializing_if = "Option::is_none")]
    pub has_open_3d: Option<bool>,
    #[serde(
        rename = "hasSprite2D",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub has_sprite_2d: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accessories: Option<VisitAccessoryPayload>,
}

impl VisitCatAppearance {
    /// Build a 100% wire-compatible 2D `VisitCatAppearance` from a `kurocat-core` breed ID
    /// that passes official KuroCat's `sanitizeIncomingAppearance` validator.
    pub fn from_breed(breed_id: &str, name_tag: Option<&str>) -> Self {
        let palette = breed_palette(breed_id);
        let wire_pattern = match palette.pattern {
            BreedPattern::Solid => "solid",
            BreedPattern::Tuxedo => "tuxedo",
            BreedPattern::Tabby => "tabby",
            BreedPattern::Calico => "calico",
            BreedPattern::Siamese => "siamese",
            BreedPattern::Bicolor => "bicolor",
        };
        let tag_clean = name_tag
            .map(|n| trim_and_bound_chars(n, MAX_NICK_CHARS))
            .filter(|n| !n.is_empty());
        let enabled = tag_clean.is_some();

        Self {
            skin: VisitSkinConfig {
                id: palette.id.to_string(),
                name: palette.name_zh.to_string(),
                builtin: Some(true),
                fur_color: rgba_to_hex(palette.fur_primary),
                fur_secondary_color: Some(rgba_to_hex(palette.fur_secondary)),
                outline_color: Some(rgba_to_hex(palette.outline)),
                pattern: Some(wire_pattern.to_string()),
                ear_inner_color: Some(rgba_to_hex(palette.inner_ear)),
                eye_color_top: rgba_to_hex(palette.eyes),
                nose_color: Some(rgba_to_hex(palette.nose_paw_pads)),
            },
            collar: VisitCollarColor::None,
            name_tag: VisitNameTagConfig {
                enabled,
                name: tag_clean.unwrap_or_default(),
                material: Some("silver".to_string()),
                with_bell: Some(true),
            },
            santa_hat: None,
            christmas_scarf: None,
            crown: None,
            render_mode: Some(VisitRenderDim::TwoD),
            plaza_short_code: None,
            has_custom_parts_3d: None,
            has_open_3d: None,
            has_sprite_2d: None,
            accessories: None,
        }
    }

    /// Forgiving inbound parser matching `sanitizeIncomingAppearance` in `desktopVisit.ts`:
    /// returns `None` instead of failing the enclosing frame when `skin.id` or `skin.furColor` is absent.
    pub fn from_inbound_value(raw: Option<&Value>) -> Option<Self> {
        let obj = raw?.as_object()?;
        let skin_obj = obj.get("skin")?.as_object()?;
        let id = skin_obj.get("id")?.as_str()?.trim();
        let fur_color = skin_obj.get("furColor")?.as_str()?.trim();
        if id.is_empty() || fur_color.is_empty() {
            return None;
        }
        let name = skin_obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(id);
        let eye_color_top = skin_obj
            .get("eyeColorTop")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("#ffd54f");

        let collar = obj
            .get("collar")
            .and_then(Value::as_str)
            .map(VisitCollarColor::from_wire_str)
            .unwrap_or(VisitCollarColor::None);

        let name_tag = if let Some(nt) = obj.get("nameTag").and_then(Value::as_object) {
            let name = nt
                .get("name")
                .and_then(Value::as_str)
                .map(|s| trim_and_bound_chars(s, MAX_NICK_CHARS))
                .unwrap_or_default();
            let enabled = nt
                .get("enabled")
                .and_then(Value::as_bool)
                .or_else(|| nt.get("visible").and_then(Value::as_bool))
                .unwrap_or(false);
            let material = nt
                .get("material")
                .and_then(Value::as_str)
                .map(|m| m.trim().to_ascii_lowercase())
                .filter(|m| {
                    matches!(
                        m.as_str(),
                        "gold" | "silver" | "rose" | "cobalt" | "obsidian" | "cream" | "crimson"
                    )
                });
            let with_bell = nt.get("withBell").and_then(Value::as_bool);
            VisitNameTagConfig {
                enabled,
                name,
                material,
                with_bell,
            }
        } else {
            VisitNameTagConfig::default()
        };

        let crown = obj.get("crown").and_then(Value::as_object).map(|c| {
            let variant = match c.get("variant").and_then(Value::as_str) {
                Some("diamond") => VisitCrownVariant::Diamond,
                Some("twin") => VisitCrownVariant::Twin,
                _ => VisitCrownVariant::Gold,
            };
            VisitCrownConfig {
                visible: c.get("visible").and_then(Value::as_bool).unwrap_or(false),
                variant,
            }
        });

        let render_mode = match obj.get("renderMode").and_then(Value::as_str) {
            Some("2d") => Some(VisitRenderDim::TwoD),
            Some("3d") => Some(VisitRenderDim::ThreeD),
            _ => None,
        };

        let accessories = obj
            .get("accessories")
            .and_then(VisitAccessoryPayload::from_inbound_value);

        Some(Self {
            skin: VisitSkinConfig {
                id: id.to_string(),
                name: name.to_string(),
                builtin: skin_obj.get("builtin").and_then(Value::as_bool),
                fur_color: fur_color.to_string(),
                fur_secondary_color: skin_obj
                    .get("furSecondaryColor")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                outline_color: skin_obj
                    .get("outlineColor")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                pattern: skin_obj
                    .get("pattern")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                ear_inner_color: skin_obj
                    .get("earInnerColor")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                eye_color_top: eye_color_top.to_string(),
                nose_color: skin_obj
                    .get("noseColor")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
            },
            collar,
            name_tag,
            santa_hat: obj.get("santaHat").and_then(Value::as_bool),
            christmas_scarf: obj.get("christmasScarf").and_then(Value::as_bool),
            crown,
            render_mode,
            plaza_short_code: obj
                .get("plazaShortCode")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            has_custom_parts_3d: obj.get("hasCustomParts3D").and_then(Value::as_bool),
            has_open_3d: obj.get("hasOpen3D").and_then(Value::as_bool),
            has_sprite_2d: obj.get("hasSprite2D").and_then(Value::as_bool),
            accessories,
        })
    }
}

/// Official `VisitPeerProfile` (`{ uid, nick, breed }`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisitPeerProfile {
    pub uid: String,
    pub nick: String,
    pub breed: String,
}

/// Official `VisitIncomingKnock` parsed from `incoming_knock`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisitIncomingKnock {
    pub from_uid: String,
    pub from_nick: String,
    pub from_breed: String,
    pub mode: VisitHubMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_appearance: Option<VisitCatAppearance>,
}

/// Official `VisitRoomState` parsed from `room_joined`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisitRoomInfo {
    pub room_id: String,
    pub role: VisitRoomRole,
    pub mode: VisitHubMode,
    pub peer: VisitPeerProfile,
    pub matched: bool,
    pub anonymous: bool,
    pub free_chat_unlocked: bool,
    pub match_vibe: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_start_vibe: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_vibe: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_by: Option<VisitRoomRole>,
}

/// Official `VisitIncomingFriendRequest` parsed from `uid_friend_pending` and `uid_friend_incoming`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisitIncomingFriendRequest {
    pub req_id: String,
    pub from_uid: String,
    pub from_nick: String,
    pub from_breed: String,
    pub note: String,
    pub created_at: u64,
}

/// Friend online entry inside `friends_status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FriendOnlineStatus {
    pub online: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nick: Option<String>,
}

/// Per-activity lobby counts inside `match_stats`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct VisitLobbyModeCounts {
    pub any: u32,
    pub fishing: u32,
    pub cafe: u32,
    pub piano: u32,
    pub plugins: BTreeMap<String, u32>,
}

/// Official `VisitMatchLobbyStats` parsed from `match_stats`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct VisitMatchLobbyStats {
    pub online: u32,
    pub playing: VisitLobbyModeCounts,
    pub waiting: VisitLobbyModeCounts,
    pub plugin_rooms: BTreeMap<String, u32>,
}

/// Exact outbound JSON frames sent by `kurocat-visit` over `wss://*.kurocat.org`.
///
/// Every variant's tag (`"t"`) and camelCase/short field names match `visitClient.ts`
/// and `desktopVisit.ts` verbatim.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "t")]
pub enum OutboundFrame {
    #[serde(rename = "register")]
    Register {
        uid: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        token: Option<String>,
        nick: String,
        breed: String,
        #[serde(rename = "doorPolicy")]
        door_policy: VisitDoorPolicy,
        #[serde(rename = "friendUids")]
        friend_uids: Vec<String>,
    },

    #[serde(rename = "ping")]
    Ping { c0: u64 },

    #[serde(rename = "profile")]
    Profile { nick: String, breed: String },

    #[serde(rename = "door_policy")]
    DoorPolicy {
        policy: VisitDoorPolicy,
        #[serde(rename = "friendUids")]
        friend_uids: Vec<String>,
    },

    #[serde(rename = "check_friends")]
    CheckFriends { uids: Vec<String> },

    #[serde(rename = "knock")]
    Knock {
        #[serde(rename = "targetUid")]
        target_uid: String,
        mode: VisitHubMode,
        #[serde(skip_serializing_if = "Option::is_none")]
        appearance: Option<VisitCatAppearance>,
    },

    #[serde(rename = "knock_reply")]
    KnockReply {
        #[serde(rename = "fromUid")]
        from_uid: String,
        accept: bool,
        mode: VisitHubMode,
    },

    #[serde(rename = "knock_cancel")]
    KnockCancel {
        #[serde(rename = "targetUid")]
        target_uid: String,
    },

    #[serde(rename = "leave")]
    Leave,

    #[serde(rename = "uid_friend_req")]
    UidFriendReq {
        #[serde(rename = "targetUid")]
        target_uid: String,
        note: String,
    },

    #[serde(rename = "uid_friend_reply")]
    UidFriendReply {
        #[serde(rename = "reqId")]
        req_id: String,
        #[serde(rename = "fromUid")]
        from_uid: String,
        accept: bool,
    },

    #[serde(rename = "uid_friend_remove")]
    UidFriendRemove {
        #[serde(rename = "targetUid")]
        target_uid: String,
    },

    #[serde(rename = "friend_req")]
    FriendReq,

    #[serde(rename = "friend_reply")]
    FriendReply { accept: bool },

    #[serde(rename = "match_join")]
    MatchJoin {
        vibe: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        dim: Option<VisitRenderDim>,
        #[serde(skip_serializing_if = "Option::is_none")]
        locale: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        appearance: Option<VisitCatAppearance>,
    },

    #[serde(rename = "match_cancel")]
    MatchCancel,

    #[serde(rename = "match_stats")]
    MatchStats,

    #[serde(rename = "v_key")]
    VKey { z: u8 },

    #[serde(rename = "v_skin")]
    VSkin { appearance: VisitCatAppearance },

    #[serde(rename = "v_prop")]
    VProp {
        prop: VisitWireProp,
        #[serde(skip_serializing_if = "Option::is_none")]
        detach: Option<u8>,
    },

    #[serde(rename = "v_bubble")]
    VBubble {
        #[serde(rename = "presetId", skip_serializing_if = "Option::is_none")]
        preset_id: Option<String>,
        text: String,
    },

    #[serde(rename = "v_pet")]
    VPet { kind: VisitPetKind },

    #[serde(rename = "v_pat")]
    VPat,

    #[serde(rename = "v_boop")]
    VBoop,

    #[serde(rename = "v_tail")]
    VTail { escalated: bool },
}

impl OutboundFrame {
    /// Construct a sanitized `v_key` frame with `z` strictly in `0..=3` (privacy-redacted 4-zone pulse).
    pub fn key_pulse(zone: u8) -> Self {
        Self::VKey { z: zone % 4 }
    }

    /// Construct a sanitized `v_prop` frame (`detach: Some(1)` when `detach == true`, omitted otherwise).
    pub fn prop(prop: VisitWireProp, detach: bool) -> Self {
        Self::VProp {
            prop,
            detach: if detach { Some(1) } else { None },
        }
    }

    /// Construct a sanitized `v_bubble` frame (trimming `text` to 24 chars per `desktopVisit.ts`).
    pub fn bubble(text: impl AsRef<str>, preset_id: Option<String>) -> Option<Self> {
        let clean = trim_and_bound_chars(text.as_ref(), MAX_BUBBLE_OR_NOTE_CHARS);
        if clean.is_empty() {
            return None;
        }
        let clean_preset = preset_id
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty());
        Some(Self::VBubble {
            preset_id: clean_preset,
            text: clean,
        })
    }

    /// Serialize this frame to a compact single-line JSON string ready for WebSocket transmission.
    pub fn to_json_string(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }
}

/// Exact inbound frames parsed from official `wss://*.kurocat.org` server and peer relay messages.
#[derive(Debug, Clone, PartialEq)]
pub enum InboundFrame {
    Redirect {
        url: String,
    },
    UidRenamed {
        uid: String,
        token: Option<String>,
    },
    Registered {
        uid: Option<String>,
        assigned: bool,
        nick: Option<String>,
        online_count: u32,
        server_ms: Option<u64>,
    },
    Pong {
        c0: u64,
        s: u64,
    },
    IncomingKnock(VisitIncomingKnock),
    KnockSent {
        target_uid: String,
        target_nick: String,
    },
    KnockDeclined {
        target_uid: String,
        target_nick: String,
    },
    KnockCancelled {
        from_uid: String,
        from_nick: String,
    },
    MatchWaiting {
        vibe: String,
        queue_size: u32,
    },
    MatchStats(VisitMatchLobbyStats),
    MatchCancelled {
        reason: Option<String>,
    },
    FriendReqSent,
    FriendReqReceived {
        from_nick: String,
        from_breed: String,
    },
    FriendReqDeclined,
    FriendReqClosed,
    FriendExchanged {
        peer_uid: String,
        peer_nick: String,
        peer_breed: String,
        free_chat_unlocked: bool,
    },
    RoomJoined {
        room: VisitRoomInfo,
        peer_appearance: Option<VisitCatAppearance>,
    },
    PeerProfile(VisitPeerProfile),
    PeerLeft {
        uid: String,
        nick: String,
        reason: String,
    },
    FriendsStatus {
        friends: BTreeMap<String, FriendOnlineStatus>,
    },
    UidFriendPending {
        requests: Vec<VisitIncomingFriendRequest>,
    },
    UidFriendIncoming(VisitIncomingFriendRequest),
    UidFriendSent {
        target_uid: String,
        target_online: bool,
        target_nick: String,
    },
    UidFriendAccepted {
        peer_uid: String,
        peer_nick: String,
        peer_breed: String,
    },
    UidFriendDeclined {
        target_uid: String,
        target_nick: String,
    },
    UidFriendReqRemoved {
        req_id: String,
        from_uid: String,
    },
    UidFriendRemoved {
        peer_uid: String,
    },
    ProfileModerated {
        nick: String,
        level: String,
    },
    Error {
        code: String,
        msg: String,
    },
    VKey {
        z: u8,
    },
    VSkin {
        appearance: Option<VisitCatAppearance>,
    },
    VProp {
        prop: VisitWireProp,
        detach: bool,
    },
    VBubble {
        text: String,
        preset_id: Option<String>,
    },
    VBubbleModerated {
        text: String,
        level: String,
        muted: bool,
    },
    VPet {
        kind: VisitPetKind,
    },
    VPat,
    VBoop,
    VTail {
        escalated: bool,
    },
    OtherRelay {
        t: String,
        payload: Map<String, Value>,
    },
    Unknown {
        t: String,
        payload: Map<String, Value>,
    },
}

fn value_as_u64(v: Option<&Value>) -> Option<u64> {
    let val = v?;
    if let Some(u) = val.as_u64() {
        return Some(u);
    }
    if let Some(i) = val.as_i64() {
        return u64::try_from(i).ok();
    }
    if let Some(f) = val.as_f64() {
        if f.is_finite() && f >= 0.0 {
            return Some(f as u64);
        }
    }
    None
}

fn value_as_u32(v: Option<&Value>, default: u32) -> u32 {
    value_as_u64(v)
        .and_then(|u| u32::try_from(u).ok())
        .unwrap_or(default)
}

fn value_as_truthy(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && f.is_finite()),
        Some(Value::String(s)) => !s.is_empty(),
        _ => false,
    }
}

fn str_or_default(v: Option<&Value>, fallback: &str) -> String {
    v.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
        .to_string()
}

fn parse_match_vibe(v: Option<&Value>) -> String {
    let s = v
        .and_then(Value::as_str)
        .map(|raw| raw.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if s == "chill" || s == "study" {
        return "chill".to_string();
    }
    if s == "piano" || s == "fishing" || s == "cafe" {
        return s;
    }
    if let Some(plugin_id) = s.strip_prefix("plugin:") {
        let bytes = plugin_id.as_bytes();
        if (2..=48).contains(&bytes.len())
            && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
            && bytes
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
        {
            return s;
        }
    }
    "any".to_string()
}

fn parse_num_map(v: Option<&Value>) -> BTreeMap<String, u32> {
    let mut out = BTreeMap::new();
    if let Some(obj) = v.and_then(Value::as_object) {
        for (k, raw) in obj {
            if let Some(n) = value_as_u64(Some(raw)) {
                out.insert(k.clone(), u32::try_from(n).unwrap_or(u32::MAX));
            }
        }
    }
    out
}

fn parse_lobby_mode_counts(v: Option<&Value>) -> VisitLobbyModeCounts {
    let Some(obj) = v.and_then(Value::as_object) else {
        return VisitLobbyModeCounts::default();
    };
    VisitLobbyModeCounts {
        any: value_as_u32(obj.get("any"), 0),
        fishing: value_as_u32(obj.get("fishing"), 0),
        cafe: value_as_u32(obj.get("cafe"), 0),
        piano: value_as_u32(obj.get("piano"), 0),
        plugins: parse_num_map(obj.get("plugins")),
    }
}

fn parse_incoming_friend_request(obj: &Map<String, Value>) -> Option<VisitIncomingFriendRequest> {
    let from_uid = normalize_uid_input(obj.get("fromUid").and_then(Value::as_str).unwrap_or(""));
    if from_uid.is_empty() {
        return None;
    }
    Some(VisitIncomingFriendRequest {
        req_id: obj
            .get("reqId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        from_uid,
        from_nick: str_or_default(obj.get("fromNick"), "猫友"),
        from_breed: str_or_default(obj.get("fromBreed"), "black"),
        note: obj
            .get("note")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        created_at: value_as_u64(obj.get("createdAt")).unwrap_or(0),
    })
}

impl InboundFrame {
    /// Parse an official inbound JSON text frame identically to `handleMessage` (`visitClient.ts`)
    /// and `handleRelayMessage` (`desktopVisit.ts`).
    pub fn from_json_str(raw: &str) -> Result<Self, ProtocolError> {
        let value: Value = serde_json::from_str(raw)?;
        let obj = value.as_object().ok_or(ProtocolError::NotAnObject)?;
        let t = obj
            .get("t")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or(ProtocolError::MissingTag)?;

        match t {
            "redirect" => Ok(Self::Redirect {
                url: obj
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
            }),

            "uid_renamed" => {
                let uid = normalize_uid_input(obj.get("uid").and_then(Value::as_str).unwrap_or(""));
                let token = obj
                    .get("token")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|tok| {
                        (32..=64).contains(&tok.len()) && tok.bytes().all(|b| b.is_ascii_hexdigit())
                    })
                    .map(ToString::to_string);
                Ok(Self::UidRenamed { uid, token })
            }

            "registered" => {
                let uid = obj
                    .get("uid")
                    .and_then(Value::as_str)
                    .map(normalize_uid_input)
                    .filter(|u| !u.is_empty() && is_valid_visit_uid(u));
                let nick = obj
                    .get("nick")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                Ok(Self::Registered {
                    uid,
                    assigned: value_as_truthy(obj.get("assigned")),
                    nick,
                    online_count: value_as_u32(obj.get("onlineCount"), 1),
                    server_ms: value_as_u64(obj.get("serverMs")),
                })
            }

            "pong" => Ok(Self::Pong {
                c0: value_as_u64(obj.get("c0")).unwrap_or(0),
                s: value_as_u64(obj.get("s")).unwrap_or(0),
            }),

            "incoming_knock" => Ok(Self::IncomingKnock(VisitIncomingKnock {
                from_uid: obj
                    .get("fromUid")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                from_nick: str_or_default(obj.get("fromNick"), "好友"),
                from_breed: str_or_default(obj.get("fromBreed"), "orange-tabby"),
                mode: obj
                    .get("mode")
                    .and_then(Value::as_str)
                    .map(VisitHubMode::from_wire_str)
                    .unwrap_or(VisitHubMode::Desk),
                from_appearance: VisitCatAppearance::from_inbound_value(obj.get("fromAppearance")),
            })),

            "knock_sent" => Ok(Self::KnockSent {
                target_uid: obj
                    .get("targetUid")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                target_nick: str_or_default(obj.get("targetNick"), "好友"),
            }),

            "knock_declined" => Ok(Self::KnockDeclined {
                target_uid: obj
                    .get("targetUid")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                target_nick: str_or_default(obj.get("targetNick"), "好友"),
            }),

            "knock_cancelled" => Ok(Self::KnockCancelled {
                from_uid: normalize_uid_input(
                    obj.get("fromUid").and_then(Value::as_str).unwrap_or(""),
                ),
                from_nick: obj
                    .get("fromNick")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            }),

            "match_waiting" => Ok(Self::MatchWaiting {
                vibe: parse_match_vibe(obj.get("vibe")),
                queue_size: value_as_u32(obj.get("queueSize"), 1),
            }),

            "match_stats" => Ok(Self::MatchStats(VisitMatchLobbyStats {
                online: value_as_u32(obj.get("online"), 0),
                playing: parse_lobby_mode_counts(obj.get("playing")),
                waiting: parse_lobby_mode_counts(obj.get("waiting")),
                plugin_rooms: parse_num_map(obj.get("pluginRooms")),
            })),

            "match_cancelled" => Ok(Self::MatchCancelled {
                reason: obj
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
            }),

            "friend_req_sent" => Ok(Self::FriendReqSent),

            "friend_req_received" => Ok(Self::FriendReqReceived {
                from_nick: str_or_default(obj.get("fromNick"), "陌生搭子"),
                from_breed: str_or_default(obj.get("fromBreed"), "orange-tabby"),
            }),

            "friend_req_declined" => Ok(Self::FriendReqDeclined),
            "friend_req_closed" => Ok(Self::FriendReqClosed),

            "friend_exchanged" => Ok(Self::FriendExchanged {
                peer_uid: normalize_uid_input(
                    obj.get("peerUid").and_then(Value::as_str).unwrap_or(""),
                ),
                peer_nick: str_or_default(obj.get("peerNick"), "好友"),
                peer_breed: str_or_default(obj.get("peerBreed"), "orange-tabby"),
                free_chat_unlocked: obj.get("freeChatUnlocked").and_then(Value::as_bool)
                    != Some(false),
            }),

            "room_joined" => {
                let peer_obj = obj.get("peer").and_then(Value::as_object);
                let anonymous = value_as_truthy(obj.get("anonymous"));
                let free_chat_unlocked = match obj.get("freeChatUnlocked") {
                    None | Some(Value::Null) => !anonymous,
                    other => value_as_truthy(other),
                };
                let match_vibe = parse_match_vibe(obj.get("matchVibe"));
                let auto_start_vibe = obj
                    .get("autoStartVibe")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(|_| parse_match_vibe(obj.get("autoStartVibe")))
                    .filter(|v| v != "any");
                let suggested_vibe = obj
                    .get("suggestedVibe")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(|_| parse_match_vibe(obj.get("suggestedVibe")))
                    .filter(|v| v != "any");
                let suggested_by = if suggested_vibe.is_some() {
                    match obj.get("suggestedBy").and_then(Value::as_str) {
                        Some("host") => Some(VisitRoomRole::Host),
                        Some("guest") => Some(VisitRoomRole::Guest),
                        _ => None,
                    }
                } else {
                    None
                };

                let room = VisitRoomInfo {
                    room_id: obj
                        .get("roomId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    role: obj
                        .get("role")
                        .and_then(Value::as_str)
                        .map(VisitRoomRole::from_wire_str)
                        .unwrap_or(VisitRoomRole::Host),
                    mode: obj
                        .get("mode")
                        .and_then(Value::as_str)
                        .map(VisitHubMode::from_wire_str)
                        .unwrap_or(VisitHubMode::Desk),
                    peer: VisitPeerProfile {
                        uid: peer_obj
                            .and_then(|p| p.get("uid"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        nick: str_or_default(peer_obj.and_then(|p| p.get("nick")), "好友"),
                        breed: str_or_default(
                            peer_obj.and_then(|p| p.get("breed")),
                            "orange-tabby",
                        ),
                    },
                    matched: value_as_truthy(obj.get("matched")),
                    anonymous,
                    free_chat_unlocked,
                    match_vibe,
                    auto_start_vibe,
                    suggested_vibe,
                    suggested_by,
                };
                let peer_appearance =
                    VisitCatAppearance::from_inbound_value(obj.get("peerAppearance"));
                Ok(Self::RoomJoined {
                    room,
                    peer_appearance,
                })
            }

            "peer_profile" => {
                let peer_obj = obj.get("peer").and_then(Value::as_object);
                Ok(Self::PeerProfile(VisitPeerProfile {
                    uid: peer_obj
                        .and_then(|p| p.get("uid"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    nick: str_or_default(peer_obj.and_then(|p| p.get("nick")), "好友"),
                    breed: str_or_default(peer_obj.and_then(|p| p.get("breed")), "orange-tabby"),
                }))
            }

            "peer_left" => Ok(Self::PeerLeft {
                uid: obj
                    .get("uid")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                nick: str_or_default(obj.get("nick"), "好友"),
                reason: str_or_default(obj.get("reason"), "left"),
            }),

            "friends_status" => {
                let mut friends = BTreeMap::new();
                if let Some(map) = obj.get("friends").and_then(Value::as_object) {
                    for (uid, entry) in map {
                        if let Some(entry_obj) = entry.as_object() {
                            friends.insert(
                                uid.clone(),
                                FriendOnlineStatus {
                                    online: value_as_truthy(entry_obj.get("online")),
                                    nick: entry_obj
                                        .get("nick")
                                        .and_then(Value::as_str)
                                        .map(ToString::to_string),
                                },
                            );
                        }
                    }
                }
                Ok(Self::FriendsStatus { friends })
            }

            "uid_friend_pending" => {
                let mut requests = Vec::new();
                if let Some(arr) = obj.get("requests").and_then(Value::as_array) {
                    for item in arr {
                        if let Some(item_obj) = item.as_object() {
                            if let Some(req) = parse_incoming_friend_request(item_obj) {
                                requests.push(req);
                            }
                        }
                    }
                }
                Ok(Self::UidFriendPending { requests })
            }

            "uid_friend_incoming" => {
                let req_obj = obj
                    .get("request")
                    .and_then(Value::as_object)
                    .and_then(parse_incoming_friend_request)
                    .unwrap_or(VisitIncomingFriendRequest {
                        req_id: String::new(),
                        from_uid: String::new(),
                        from_nick: "猫友".to_string(),
                        from_breed: "black".to_string(),
                        note: String::new(),
                        created_at: 0,
                    });
                Ok(Self::UidFriendIncoming(req_obj))
            }

            "uid_friend_sent" => Ok(Self::UidFriendSent {
                target_uid: normalize_uid_input(
                    obj.get("targetUid").and_then(Value::as_str).unwrap_or(""),
                ),
                target_online: value_as_truthy(obj.get("targetOnline")),
                target_nick: obj
                    .get("targetNick")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            }),

            "uid_friend_accepted" => Ok(Self::UidFriendAccepted {
                peer_uid: normalize_uid_input(
                    obj.get("peerUid").and_then(Value::as_str).unwrap_or(""),
                ),
                peer_nick: str_or_default(obj.get("peerNick"), "猫友"),
                peer_breed: str_or_default(obj.get("peerBreed"), "black"),
            }),

            "uid_friend_declined" => Ok(Self::UidFriendDeclined {
                target_uid: normalize_uid_input(
                    obj.get("targetUid").and_then(Value::as_str).unwrap_or(""),
                ),
                target_nick: obj
                    .get("targetNick")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            }),

            "uid_friend_req_removed" => Ok(Self::UidFriendReqRemoved {
                req_id: obj
                    .get("reqId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                from_uid: normalize_uid_input(
                    obj.get("fromUid").and_then(Value::as_str).unwrap_or(""),
                ),
            }),

            "uid_friend_removed" => Ok(Self::UidFriendRemoved {
                peer_uid: normalize_uid_input(
                    obj.get("peerUid").and_then(Value::as_str).unwrap_or(""),
                ),
            }),

            "profile_moderated" => Ok(Self::ProfileModerated {
                nick: obj
                    .get("nick")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                level: str_or_default(obj.get("level"), "l2"),
            }),

            "error" => Ok(Self::Error {
                code: str_or_default(obj.get("code"), "ERR"),
                msg: str_or_default(obj.get("msg"), "连接异常"),
            }),

            "v_key" => {
                let z = (value_as_u64(obj.get("z")).unwrap_or(1) % 4) as u8;
                Ok(Self::VKey { z })
            }

            "v_skin" => Ok(Self::VSkin {
                appearance: VisitCatAppearance::from_inbound_value(obj.get("appearance")),
            }),

            "v_prop" => {
                let prop = obj
                    .get("prop")
                    .and_then(Value::as_str)
                    .map(VisitWireProp::from_wire_str)
                    .unwrap_or(VisitWireProp::Cushion);
                let detach = value_as_truthy(obj.get("detach"));
                Ok(Self::VProp { prop, detach })
            }

            "v_bubble" | "p_bubble" => {
                let text = trim_and_bound_chars(
                    obj.get("text").and_then(Value::as_str).unwrap_or(""),
                    MAX_INBOUND_BUBBLE_CHARS,
                );
                let preset_id = obj
                    .get("presetId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                Ok(Self::VBubble { text, preset_id })
            }

            "v_bubble_moderated" => Ok(Self::VBubbleModerated {
                text: trim_and_bound_chars(
                    obj.get("text")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("喵喵喵~"),
                    MAX_INBOUND_BUBBLE_CHARS,
                ),
                level: str_or_default(obj.get("level"), "l2"),
                muted: value_as_truthy(obj.get("muted")),
            }),

            "v_pet" => Ok(Self::VPet {
                kind: obj
                    .get("kind")
                    .and_then(Value::as_str)
                    .map(VisitPetKind::from_wire_str)
                    .unwrap_or(VisitPetKind::Head),
            }),

            "v_pat" => Ok(Self::VPat),
            "v_boop" => Ok(Self::VBoop),
            "v_tail" => Ok(Self::VTail {
                escalated: value_as_truthy(obj.get("escalated")),
            }),

            other if other.starts_with("v_") || other.starts_with("p_") => Ok(Self::OtherRelay {
                t: other.to_string(),
                payload: obj.clone(),
            }),

            other => Ok(Self::Unknown {
                t: other.to_string(),
                payload: obj.clone(),
            }),
        }
    }
}

/// Christian's algorithm NTP ping/pong RTT & server clock-offset estimator
/// mirroring `KuroVisitClient` in `visitClient.ts`.
#[derive(Debug, Clone)]
pub struct NtpClockState {
    rtt_ms: Option<f64>,
    best_rtt_ms: f64,
    best_at_ms: u64,
    has_lock: bool,
    clock_offset_ms: f64,
}

impl Default for NtpClockState {
    fn default() -> Self {
        Self::new()
    }
}

impl NtpClockState {
    pub fn new() -> Self {
        Self {
            rtt_ms: None,
            best_rtt_ms: f64::INFINITY,
            best_at_ms: 0,
            has_lock: false,
            clock_offset_ms: 0.0,
        }
    }

    /// Reset NTP minimum-RTT lock upon receiving `registered` (seeding coarse offset if `serverMs` was supplied).
    pub fn on_registered(&mut self, server_ms: Option<u64>, local_now_ms: u64) {
        if let Some(srv) = server_ms {
            self.clock_offset_ms = (srv as f64) - (local_now_ms as f64);
        }
        self.best_rtt_ms = f64::INFINITY;
        self.best_at_ms = 0;
        self.has_lock = false;
    }

    /// Process an incoming `pong { c0, s }` at `local_now_ms`, returning `(rtt_ms, clock_offset_ms)`.
    pub fn on_pong(&mut self, c0: u64, server_ms: u64, local_now_ms: u64) -> Option<(u32, i64)> {
        if c0 == 0 || server_ms == 0 {
            return None;
        }
        let raw_elapsed = local_now_ms.saturating_sub(c0).min(2000) as f64;
        let sample_offset = (server_ms as f64) - ((c0 as f64) + raw_elapsed / 2.0);

        let smoothed_rtt = match self.rtt_ms {
            None => raw_elapsed,
            Some(prev) => prev * 0.45 + raw_elapsed * 0.55,
        };
        self.rtt_ms = Some(smoothed_rtt);

        if self.has_lock && local_now_ms.saturating_sub(self.best_at_ms) > 75_000 {
            self.best_rtt_ms = (self.best_rtt_ms * 1.25).min(raw_elapsed + 40.0);
        }

        if !self.has_lock || raw_elapsed <= self.best_rtt_ms + 14.0 {
            self.best_rtt_ms = self.best_rtt_ms.min(raw_elapsed);
            self.best_at_ms = local_now_ms;
            self.clock_offset_ms = if !self.has_lock {
                sample_offset
            } else {
                self.clock_offset_ms * 0.35 + sample_offset * 0.65
            };
            self.has_lock = true;
        } else if raw_elapsed <= self.best_rtt_ms.max(4.0) * 1.45 {
            self.clock_offset_ms = self.clock_offset_ms * 0.88 + sample_offset * 0.12;
        }

        Some((
            smoothed_rtt.round() as u32,
            self.clock_offset_ms.round() as i64,
        ))
    }

    pub fn rtt_ms(&self) -> Option<u32> {
        self.rtt_ms.map(|r| r.round() as u32)
    }

    pub fn clock_offset_ms(&self) -> i64 {
        self.clock_offset_ms.round() as i64
    }

    pub fn server_now_ms(&self, local_now_ms: u64) -> u64 {
        ((local_now_ms as i128) + i128::from(self.clock_offset_ms())).max(0) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Fork-only / local-only keys that ADR 0002 forbids from EVER appearing on outbound WebSocket frames.
    const FORBIDDEN_FORK_WIRE_KEYS: &[&str] = &[
        "visitGuestShowTyping",
        "visit_guest_show_typing",
        "showGuestTyping",
        "show_guest_typing",
        "menuPinned",
        "menu_pinned",
        "menuWidth",
        "menu_width",
        "menuHeight",
        "menu_height",
        "grabCoordinateMode",
        "grab_coordinate_mode",
        "overlayMode",
        "overlay_mode",
    ];

    fn assert_zero_fork_keys_recursive(val: &Value) {
        match val {
            Value::Object(map) => {
                for (k, v) in map {
                    assert!(
                        !FORBIDDEN_FORK_WIRE_KEYS.contains(&k.as_str()),
                        "ADR 0002 violation: forbidden fork-only key `{k}` serialized onto wire: {val}"
                    );
                    assert_zero_fork_keys_recursive(v);
                }
            }
            Value::Array(items) => {
                for item in items {
                    assert_zero_fork_keys_recursive(item);
                }
            }
            _ => {}
        }
    }

    fn serialize_and_check(frame: &OutboundFrame) -> Value {
        let encoded = frame.to_json_string().expect("serialize outbound frame");
        let parsed: Value = serde_json::from_str(&encoded).expect("parse serialized json");
        assert_zero_fork_keys_recursive(&parsed);
        parsed
    }

    #[test]
    fn every_outbound_frame_matches_official_wire_schema_and_omits_fork_fields() {
        let appearance = VisitCatAppearance::from_breed("ragdoll", Some("糯米"));

        // 1. register (without token -> omits `token`; uses `doorPolicy` + `friendUids`)
        let reg_no_tok = serialize_and_check(&OutboundFrame::Register {
            uid: "KC-7K9M3P2".to_string(),
            token: None,
            nick: "小黑".to_string(),
            breed: "black".to_string(),
            door_policy: VisitDoorPolicy::Friends,
            friend_uids: vec!["KC-9P4Q2W8".to_string()],
        });
        assert_eq!(
            reg_no_tok,
            json!({
                "t": "register",
                "uid": "KC-7K9M3P2",
                "nick": "小黑",
                "breed": "black",
                "doorPolicy": "friends",
                "friendUids": ["KC-9P4Q2W8"]
            })
        );

        // 1b. register (with token)
        let reg_tok = serialize_and_check(&OutboundFrame::Register {
            uid: "kuroboss".to_string(),
            token: Some("0123456789abcdef0123456789abcdef".to_string()),
            nick: "老吴".to_string(),
            breed: "orange-tabby".to_string(),
            door_policy: VisitDoorPolicy::All,
            friend_uids: vec![],
        });
        assert_eq!(reg_tok["t"], "register");
        assert_eq!(reg_tok["token"], "0123456789abcdef0123456789abcdef");
        assert_eq!(reg_tok["doorPolicy"], "all");

        // 2. ping
        assert_eq!(
            serialize_and_check(&OutboundFrame::Ping {
                c0: 1_735_000_123_456
            }),
            json!({ "t": "ping", "c0": 1_735_000_123_456u64 })
        );

        // 3. profile
        assert_eq!(
            serialize_and_check(&OutboundFrame::Profile {
                nick: "糯米".to_string(),
                breed: "ragdoll".to_string(),
            }),
            json!({ "t": "profile", "nick": "糯米", "breed": "ragdoll" })
        );

        // 4. door_policy (note official field is `policy`, distinct from `register.doorPolicy`!)
        assert_eq!(
            serialize_and_check(&OutboundFrame::DoorPolicy {
                policy: VisitDoorPolicy::Dnd,
                friend_uids: vec!["KC-9P4Q2W8".to_string()],
            }),
            json!({
                "t": "door_policy",
                "policy": "dnd",
                "friendUids": ["KC-9P4Q2W8"]
            })
        );

        // 5. check_friends
        assert_eq!(
            serialize_and_check(&OutboundFrame::CheckFriends {
                uids: vec!["KC-9P4Q2W8".to_string(), "KC-2B3C4D5".to_string()],
            }),
            json!({
                "t": "check_friends",
                "uids": ["KC-9P4Q2W8", "KC-2B3C4D5"]
            })
        );

        // 6. knock (with and without appearance)
        assert_eq!(
            serialize_and_check(&OutboundFrame::Knock {
                target_uid: "KC-9P4Q2W8".to_string(),
                mode: VisitHubMode::Desk,
                appearance: None,
            }),
            json!({
                "t": "knock",
                "targetUid": "KC-9P4Q2W8",
                "mode": "desk"
            })
        );
        let knock_with_app = serialize_and_check(&OutboundFrame::Knock {
            target_uid: "KC-9P4Q2W8".to_string(),
            mode: VisitHubMode::Piano,
            appearance: Some(appearance.clone()),
        });
        assert_eq!(knock_with_app["t"], "knock");
        assert_eq!(knock_with_app["targetUid"], "KC-9P4Q2W8");
        assert_eq!(knock_with_app["mode"], "piano");
        assert_eq!(knock_with_app["appearance"]["skin"]["id"], "ragdoll");
        assert_eq!(knock_with_app["appearance"]["renderMode"], "2d");

        // 7. knock_reply
        assert_eq!(
            serialize_and_check(&OutboundFrame::KnockReply {
                from_uid: "KC-9P4Q2W8".to_string(),
                accept: true,
                mode: VisitHubMode::Desk,
            }),
            json!({
                "t": "knock_reply",
                "fromUid": "KC-9P4Q2W8",
                "accept": true,
                "mode": "desk"
            })
        );

        // 8. knock_cancel
        assert_eq!(
            serialize_and_check(&OutboundFrame::KnockCancel {
                target_uid: "KC-9P4Q2W8".to_string(),
            }),
            json!({ "t": "knock_cancel", "targetUid": "KC-9P4Q2W8" })
        );

        // 9. leave
        assert_eq!(
            serialize_and_check(&OutboundFrame::Leave),
            json!({ "t": "leave" })
        );

        // 10. uid_friend_req / uid_friend_reply / uid_friend_remove
        assert_eq!(
            serialize_and_check(&OutboundFrame::UidFriendReq {
                target_uid: "KC-9P4Q2W8".to_string(),
                note: "一起云自习".to_string(),
            }),
            json!({
                "t": "uid_friend_req",
                "targetUid": "KC-9P4Q2W8",
                "note": "一起云自习"
            })
        );
        assert_eq!(
            serialize_and_check(&OutboundFrame::UidFriendReply {
                req_id: "req-101".to_string(),
                from_uid: "KC-9P4Q2W8".to_string(),
                accept: true,
            }),
            json!({
                "t": "uid_friend_reply",
                "reqId": "req-101",
                "fromUid": "KC-9P4Q2W8",
                "accept": true
            })
        );
        assert_eq!(
            serialize_and_check(&OutboundFrame::UidFriendRemove {
                target_uid: "KC-9P4Q2W8".to_string(),
            }),
            json!({
                "t": "uid_friend_remove",
                "targetUid": "KC-9P4Q2W8"
            })
        );

        // 11. friend_req / friend_reply + match_join / match_cancel / match_stats
        assert_eq!(
            serialize_and_check(&OutboundFrame::FriendReq),
            json!({ "t": "friend_req" })
        );
        assert_eq!(
            serialize_and_check(&OutboundFrame::FriendReply { accept: false }),
            json!({ "t": "friend_reply", "accept": false })
        );
        assert_eq!(
            serialize_and_check(&OutboundFrame::MatchJoin {
                vibe: "chill".to_string(),
                dim: Some(VisitRenderDim::TwoD),
                locale: Some("zh-CN".to_string()),
                appearance: None,
            }),
            json!({
                "t": "match_join",
                "vibe": "chill",
                "dim": "2d",
                "locale": "zh-CN"
            })
        );
        assert_eq!(
            serialize_and_check(&OutboundFrame::MatchCancel),
            json!({ "t": "match_cancel" })
        );
        assert_eq!(
            serialize_and_check(&OutboundFrame::MatchStats),
            json!({ "t": "match_stats" })
        );

        // 12. Real-time Visit relay frames: v_key, v_skin, v_prop, v_bubble, v_pet (+ v_pat/v_boop/v_tail)
        assert_eq!(
            serialize_and_check(&OutboundFrame::key_pulse(7)),
            json!({ "t": "v_key", "z": 3 })
        );

        let mut full_appearance = appearance;
        full_appearance.has_custom_parts_3d = Some(true);
        full_appearance.has_open_3d = Some(false);
        full_appearance.has_sprite_2d = Some(true);
        let v_skin = serialize_and_check(&OutboundFrame::VSkin {
            appearance: full_appearance,
        });
        assert_eq!(v_skin["t"], "v_skin");
        assert_eq!(v_skin["appearance"]["skin"]["id"], "ragdoll");
        assert!(v_skin["appearance"]["skin"]["furColor"]
            .as_str()
            .unwrap()
            .starts_with('#'));
        // Exact official nameTag & 3D/2D casing keys (and zero `"visible"` on nameTag!)
        assert_eq!(v_skin["appearance"]["nameTag"]["enabled"], json!(true));
        assert_eq!(v_skin["appearance"]["nameTag"]["name"], json!("糯米"));
        assert_eq!(v_skin["appearance"]["nameTag"]["material"], json!("silver"));
        assert_eq!(v_skin["appearance"]["nameTag"]["withBell"], json!(true));
        assert!(
            v_skin["appearance"]["nameTag"].get("visible").is_none(),
            "nameTag must never serialize a non-official `visible` key"
        );
        assert_eq!(v_skin["appearance"]["hasCustomParts3D"], json!(true));
        assert_eq!(v_skin["appearance"]["hasOpen3D"], json!(false));
        assert_eq!(v_skin["appearance"]["hasSprite2D"], json!(true));
        assert!(v_skin["appearance"].get("hasCustomParts3d").is_none());
        assert!(v_skin["appearance"].get("hasOpen3d").is_none());
        assert!(v_skin["appearance"].get("hasSprite2d").is_none());

        let round_tripped =
            VisitCatAppearance::from_inbound_value(v_skin.get("appearance")).expect("parse v_skin");
        assert!(round_tripped.name_tag.enabled);
        assert_eq!(round_tripped.name_tag.name, "糯米");
        assert_eq!(round_tripped.name_tag.material.as_deref(), Some("silver"));
        assert_eq!(round_tripped.name_tag.with_bell, Some(true));
        assert_eq!(round_tripped.has_custom_parts_3d, Some(true));
        assert_eq!(round_tripped.has_open_3d, Some(false));
        assert_eq!(round_tripped.has_sprite_2d, Some(true));

        assert_eq!(
            serialize_and_check(&OutboundFrame::prop(VisitWireProp::Cushion, false)),
            json!({ "t": "v_prop", "prop": "cushion" })
        );
        assert_eq!(
            serialize_and_check(&OutboundFrame::prop(VisitWireProp::Book, true)),
            json!({ "t": "v_prop", "prop": "book", "detach": 1 })
        );

        assert_eq!(
            serialize_and_check(&OutboundFrame::bubble("  下午好呀！  ", None).unwrap()),
            json!({ "t": "v_bubble", "text": "下午好呀！" })
        );
        assert_eq!(
            serialize_and_check(
                &OutboundFrame::bubble("👋 哈喽！来一起陪坐摸鱼~", Some("hi".to_string())).unwrap()
            ),
            json!({
                "t": "v_bubble",
                "presetId": "hi",
                "text": "👋 哈喽！来一起陪坐摸鱼~"
            })
        );
        assert!(OutboundFrame::bubble("   ", None).is_none());

        assert_eq!(
            serialize_and_check(&OutboundFrame::VPet {
                kind: VisitPetKind::Chin
            }),
            json!({ "t": "v_pet", "kind": "chin" })
        );
        assert_eq!(
            serialize_and_check(&OutboundFrame::VPat),
            json!({ "t": "v_pat" })
        );
        assert_eq!(
            serialize_and_check(&OutboundFrame::VBoop),
            json!({ "t": "v_boop" })
        );
        assert_eq!(
            serialize_and_check(&OutboundFrame::VTail { escalated: true }),
            json!({ "t": "v_tail", "escalated": true })
        );
    }

    #[test]
    fn parses_all_official_inbound_server_and_relay_frames() {
        let reg = InboundFrame::from_json_str(
            r#"{"t":"registered","uid":"kc-7k9m3p2","assigned":false,"nick":"小黑","onlineCount":128,"serverMs":1735000005000}"#,
        )
        .unwrap();
        assert_eq!(
            reg,
            InboundFrame::Registered {
                uid: Some("KC-7K9M3P2".to_string()),
                assigned: false,
                nick: Some("小黑".to_string()),
                online_count: 128,
                server_ms: Some(1_735_000_005_000),
            }
        );

        let pong =
            InboundFrame::from_json_str(r#"{"t":"pong","c0":1735000000100,"s":1735000000620}"#)
                .unwrap();
        assert_eq!(
            pong,
            InboundFrame::Pong {
                c0: 1_735_000_000_100,
                s: 1_735_000_000_620,
            }
        );

        let friends = InboundFrame::from_json_str(
            r#"{"t":"friends_status","friends":{"KC-9P4Q2W8":{"online":true,"nick":"布偶"},"KC-2B3C4D5":{"online":false}}}"#,
        )
        .unwrap();
        match friends {
            InboundFrame::FriendsStatus { friends } => {
                assert!(friends["KC-9P4Q2W8"].online);
                assert_eq!(friends["KC-9P4Q2W8"].nick.as_deref(), Some("布偶"));
                assert!(!friends["KC-2B3C4D5"].online);
            }
            other => panic!("unexpected frame: {other:?}"),
        }

        // room_joined with malformed 3D peerAppearance degrades peer_appearance to None without dropping room_joined!
        let joined = InboundFrame::from_json_str(
            r#"{"t":"room_joined","roomId":"rm-42","role":"guest","mode":"desk","peer":{"uid":"KC-9P4Q2W8","nick":"布偶","breed":"ragdoll"},"peerAppearance":{"skin":{"broken":true}}}"#,
        )
        .unwrap();
        match joined {
            InboundFrame::RoomJoined {
                room,
                peer_appearance,
            } => {
                assert_eq!(room.room_id, "rm-42");
                assert_eq!(room.role, VisitRoomRole::Guest);
                assert_eq!(room.peer.uid, "KC-9P4Q2W8");
                assert!(room.free_chat_unlocked);
                assert!(peer_appearance.is_none());
            }
            other => panic!("unexpected frame: {other:?}"),
        }

        assert_eq!(
            InboundFrame::from_json_str(r#"{"t":"v_key","z":2}"#).unwrap(),
            InboundFrame::VKey { z: 2 }
        );
        assert_eq!(
            InboundFrame::from_json_str(r#"{"t":"v_prop","prop":"cafe","detach":1}"#).unwrap(),
            InboundFrame::VProp {
                prop: VisitWireProp::Cafe,
                detach: true,
            }
        );
        assert_eq!(
            InboundFrame::from_json_str(r#"{"t":"v_bubble","text":"晚上好喵！"}"#).unwrap(),
            InboundFrame::VBubble {
                text: "晚上好喵！".to_string(),
                preset_id: None,
            }
        );
        assert_eq!(
            InboundFrame::from_json_str(r#"{"t":"v_pet","kind":"head"}"#).unwrap(),
            InboundFrame::VPet {
                kind: VisitPetKind::Head,
            }
        );
        assert_eq!(
            InboundFrame::from_json_str(r#"{"t":"error","code":"RATE_LIMIT","msg":"操作太频繁"}"#)
                .unwrap(),
            InboundFrame::Error {
                code: "RATE_LIMIT".to_string(),
                msg: "操作太频繁".to_string(),
            }
        );

        // Unhandled Phase 2 co-op relay messages and future server messages parse cleanly without error.
        assert!(matches!(
            InboundFrame::from_json_str(r#"{"t":"v_cursor","x":0.5,"y":0.4}"#).unwrap(),
            InboundFrame::OtherRelay { t, .. } if t == "v_cursor"
        ));
        assert!(matches!(
            InboundFrame::from_json_str(r#"{"t":"future_server_notice","v":2}"#).unwrap(),
            InboundFrame::Unknown { t, .. } if t == "future_server_notice"
        ));
    }

    #[test]
    fn uid_normalization_and_ntp_clock_estimator_match_official_behavior() {
        assert_eq!(normalize_uid_input("  kc-7k9m3p2 "), "KC-7K9M3P2");
        assert_eq!(normalize_uid_input("7k9m-3p2"), "KC-7K9M3P2");
        assert_eq!(normalize_uid_input("132118"), "KC-132118");
        assert_eq!(normalize_uid_input("KuroBoss"), "kuroboss");
        assert!(is_valid_visit_uid("KC-7K9M3P2"));
        assert!(is_valid_visit_uid("KC-132118"));
        assert!(is_valid_visit_uid("kuroboss"));
        assert!(!is_valid_visit_uid("anon-12345"));
        assert!(!is_valid_visit_uid("KC-0O1IL23"));

        let mut ntp = NtpClockState::new();
        ntp.on_registered(Some(10_500), 10_000);
        // Ping sent at local 10_100, received at local 10_140 -> RTT = 40ms, midpoint = 10_120.
        // Server timestamp s = 10_620 -> exact clock offset = +500ms.
        let (rtt, offset) = ntp.on_pong(10_100, 10_620, 10_140).expect("valid pong");
        assert_eq!(rtt, 40);
        assert_eq!(offset, 500);
        assert_eq!(ntp.server_now_ms(20_000), 20_500);
    }

    #[test]
    fn visit_accessory_payload_round_trips_transforms_community_codes_custom_short_codes_and_unknown_fields(
    ) {
        let inbound_raw = json!({
            "t": "v_skin",
            "appearance": {
                "skin": {
                    "id": "ragdoll",
                    "name": "布偶猫",
                    "furColor": "#f6f0e6",
                    "eyeColorTop": "#244b8f"
                },
                "collar": "pink",
                "nameTag": {
                    "enabled": true,
                    "name": "糯米团子",
                    "material": "gold",
                    "withBell": true
                },
                "renderMode": "3d",
                "accessories": {
                    "headTop": "fish-clip",
                    "headTopColor": "#48B8E8",
                    "headTopAccent": "#FFE27A",
                    "face": "heart-blush",
                    "neck": "red-bowtie",
                    "neckColor": "#d93b48",
                    "neckAccent": "#f5c842",
                    "headset": true,
                    "transforms": {
                        "headTop": { "x": 0.25, "y": -0.15, "scale": 1.2 },
                        "face": { "x": 9.9, "y": -4.0, "scale": 5.0 },
                        "headset": { "x": -0.1, "y": 0.2, "scale": 1.1 }
                    },
                    "communityCodes": {
                        "headTop": "KC3D-FISH01",
                        "neck": null
                    },
                    "customSlotShortCodes": {
                        "face": "KC2D-HEART9",
                        "headset": "KC2D-HS0001"
                    },
                    "futureAccessoryFlag": { "v": 2 }
                }
            }
        });

        let parsed = InboundFrame::from_json_str(&inbound_raw.to_string())
            .expect("parse v_skin with extended VisitAccessoryPayload");
        let InboundFrame::VSkin {
            appearance: Some(app),
        } = parsed
        else {
            panic!("expected VSkin with appearance");
        };

        assert_eq!(app.render_mode, Some(VisitRenderDim::ThreeD));
        assert_eq!(app.collar, VisitCollarColor::Pink);
        assert!(app.name_tag.enabled);
        assert_eq!(app.name_tag.name, "糯米团子");
        assert_eq!(app.name_tag.material.as_deref(), Some("gold"));

        let acc = app.accessories.as_ref().expect("parsed accessories");
        assert_eq!(acc.head_top.as_deref(), Some("fish-clip"));
        assert_eq!(acc.head_top_color.as_deref(), Some("#48b8e8"));
        assert_eq!(acc.head_top_accent.as_deref(), Some("#ffe27a"));
        assert_eq!(acc.face.as_deref(), Some("heart-blush"));
        assert_eq!(acc.neck.as_deref(), Some("red-bowtie"));
        assert_eq!(acc.headset, Some(true));
        assert_eq!(
            acc.transforms.get("headTop").copied(),
            Some(WardrobeTransform::new(0.25, -0.15, 1.2))
        );
        // Out-of-bounds inbound transforms clamp safely into [-1..=1] / [0.5..=1.8]
        assert_eq!(
            acc.transforms.get("face").copied(),
            Some(WardrobeTransform::new(1.0, -1.0, 1.8))
        );
        assert_eq!(
            acc.community_codes.get("headTop").map(String::as_str),
            Some("KC3D-FISH01")
        );
        assert!(!acc.community_codes.contains_key("neck"));
        assert_eq!(
            acc.custom_slot_short_codes.get("face").map(String::as_str),
            Some("KC2D-HEART9")
        );
        assert_eq!(
            acc.extra.get("futureAccessoryFlag"),
            Some(&json!({ "v": 2 }))
        );

        let outbound_val = serialize_and_check(&OutboundFrame::VSkin { appearance: app });
        assert_eq!(
            outbound_val["appearance"]["accessories"]["headTop"],
            json!("fish-clip")
        );
        assert_eq!(
            outbound_val["appearance"]["accessories"]["face"],
            json!("heart-blush")
        );
        assert_eq!(
            outbound_val["appearance"]["accessories"]["communityCodes"]["headTop"],
            json!("KC3D-FISH01")
        );
        assert_eq!(
            outbound_val["appearance"]["accessories"]["customSlotShortCodes"]["face"],
            json!("KC2D-HEART9")
        );
    }
}
