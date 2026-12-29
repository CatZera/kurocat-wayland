//! Presentation-capable `PetRenderer` boundary, `SurfacePresenter` target, frame/surface buffers,
//! scene descriptors, and interactive hit zones (ADR 0007).
//!
//! Decouples CPU **Analytic Hit-Mask** click-through and Wayland shell lifecycle from backing
//! surface presentation (`tiny-skia` `wl_shm` in 2D, `glow` + `wayland-egl` OpenGL ES 3.0 in `v0.2.0` 3D).

use std::path::PathBuf;

use kurocat_core::{
    AccessoryLoadout, CollarColor, ContextMenuState, GuestPetState, KeyboardOrientation,
    NameTagMaterial, PetState, ProfileSettings, WardrobeState,
};
use thiserror::Error;

use crate::cat_draw::{
    guest_typing_badge_logical_rect, hit_test_guest, hit_test_main, hit_test_scene,
    CANONICAL_LOGICAL_HEIGHT, CANONICAL_LOGICAL_WIDTH,
};
use crate::context_menu::render_context_menu;
use crate::hit_mask::compute_analytic_hit_mask;
use crate::text::TextEngine;

/// Fade-out window (seconds) at the end of a `Guest Typing Feedback` badge pulse.
pub const GUEST_TYPING_BADGE_FADE_OUT_SECS: f32 = 0.35;

/// Default canonical logical width of a pet `Overlay Surface`.
pub const DEFAULT_LOGICAL_WIDTH: u32 = CANONICAL_LOGICAL_WIDTH as u32;

/// Default canonical logical height of a pet `Overlay Surface`.
pub const DEFAULT_LOGICAL_HEIGHT: u32 = CANONICAL_LOGICAL_HEIGHT as u32;

/// Integer rectangle in Wayland surface-local logical coordinates (`wl_region.add`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LogicalRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl LogicalRect {
    /// Construct a new `LogicalRect`.
    #[inline]
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Returns `true` when width or height is non-positive.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    /// Exclusive right edge (`x + width`).
    #[inline]
    pub const fn right(&self) -> i32 {
        self.x.saturating_add(self.width)
    }

    /// Exclusive bottom edge (`y + height`).
    #[inline]
    pub const fn bottom(&self) -> i32 {
        self.y.saturating_add(self.height)
    }

    /// Area in square logical pixels (`0` if empty).
    #[inline]
    pub fn area(&self) -> i64 {
        if self.is_empty() {
            0
        } else {
            i64::from(self.width) * i64::from(self.height)
        }
    }

    /// Returns `true` if integer logical coordinate `(px, py)` lies within `[x, right) x [y, bottom)`.
    #[inline]
    pub const fn contains(&self, px: i32, py: i32) -> bool {
        !self.is_empty()
            && px >= self.x
            && px < self.x.saturating_add(self.width)
            && py >= self.y
            && py < self.y.saturating_add(self.height)
    }

    /// Returns `true` if floating-point logical coordinate `(px, py)` lies inside this rectangle.
    #[inline]
    pub fn contains_f32(&self, px: f32, py: f32) -> bool {
        if self.is_empty() || !px.is_finite() || !py.is_finite() {
            return false;
        }
        px >= self.x as f32
            && px < self.right() as f32
            && py >= self.y as f32
            && py < self.bottom() as f32
    }

    /// Returns `true` when two non-empty rectangles overlap in area.
    #[inline]
    pub const fn intersects(&self, other: &Self) -> bool {
        if self.is_empty() || other.is_empty() {
            return false;
        }
        self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }
}

/// Swizzle premultiplied RGBA8 (`[R, G, B, A]`) bytes in-place to Wayland `wl_shm::Format::Argb8888`
/// little-endian byte order (`[B, G, R, A]`, i.e. native little-endian `0xAARRGGBB` `u32`).
///
/// Running this twice restores the original RGBA8 bytes (involution).
#[inline]
pub fn rgba_to_argb8888_le_in_place(pixels: &mut [u8]) {
    let (chunks, _) = pixels.as_chunks_mut::<4>();
    for px in chunks {
        px.swap(0, 2);
    }
}

/// Convert a premultiplied RGBA8 byte slice into a newly allocated Wayland `ARGB8888`
/// little-endian (`[B, G, R, A]`) buffer.
pub fn rgba_to_argb8888_le(rgba_pixels: &[u8]) -> Vec<u8> {
    let mut out = rgba_pixels.to_vec();
    rgba_to_argb8888_le_in_place(&mut out);
    out
}

/// Copy premultiplied RGBA8 bytes directly into a `wl_shm` mapped destination slice
/// while swizzling to `ARGB8888` little-endian (`[B, G, R, A]`) in a single pass.
///
/// Copies up to `min(rgba_src.len(), argb_le_dst.len()) & !3` bytes.
pub fn copy_rgba_to_argb8888_le(rgba_src: &[u8], argb_le_dst: &mut [u8]) {
    let (src_chunks, _) = rgba_src.as_chunks::<4>();
    let (dst_chunks, _) = argb_le_dst.as_chunks_mut::<4>();
    for (&[r, g, b, a], dst) in src_chunks.iter().zip(dst_chunks.iter_mut()) {
        *dst = [b, g, r, a];
    }
}

/// Physical pixel buffer rendered in premultiplied RGBA8 format (`width * height * 4` bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderSurface {
    pub width: u32,
    pub height: u32,
    /// Premultiplied RGBA8 bytes (`[r, g, b, a]`), or BGRA8 after `swizzle_rgba_to_argb8888_le_in_place`.
    pub pixels: Vec<u8>,
}

impl RenderSurface {
    /// Allocate a transparent zeroed `RenderSurface` (`alpha == 0` everywhere).
    pub fn new(width: u32, height: u32) -> Self {
        let len = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4);
        Self {
            width,
            height,
            pixels: vec![0; len],
        }
    }

    /// Wrap an existing premultiplied RGBA8 buffer.
    ///
    /// Resizes or truncates `pixels` only if its length does not match `width * height * 4`.
    pub fn from_premultiplied_rgba8(width: u32, height: u32, mut pixels: Vec<u8>) -> Self {
        let expected = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4);
        if pixels.len() != expected {
            pixels.resize(expected, 0);
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    /// Raw pixel byte slice.
    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        &self.pixels
    }

    /// Mutable raw pixel byte slice.
    #[inline]
    pub fn as_bytes_mut(&mut self) -> &mut [u8] {
        &mut self.pixels
    }

    /// Consume the surface and return the underlying byte buffer.
    #[inline]
    pub fn into_bytes(self) -> Vec<u8> {
        self.pixels
    }

    /// Fetch the 4-byte pixel at physical coordinate `(x, y)`.
    #[inline]
    pub fn pixel_at(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        let slice = self.pixels.get(idx..idx + 4)?;
        Some([slice[0], slice[1], slice[2], slice[3]])
    }

    /// Fetch the 8-bit alpha channel at physical coordinate `(x, y)` (`0` if out of bounds).
    #[inline]
    pub fn alpha_at(&self, x: u32, y: u32) -> u8 {
        self.pixel_at(x, y).map_or(0, |px| px[3])
    }

    /// Swizzle premultiplied RGBA8 -> Wayland `ARGB8888` little-endian (`BGRA8`) in-place
    /// for zero-copy `wl_shm` presentation.
    #[inline]
    pub fn swizzle_rgba_to_argb8888_le_in_place(&mut self) {
        rgba_to_argb8888_le_in_place(&mut self.pixels);
    }

    /// Return a newly allocated Wayland `ARGB8888` little-endian (`BGRA8`) copy of `self.pixels`.
    pub fn to_argb8888_le(&self) -> Vec<u8> {
        rgba_to_argb8888_le(&self.pixels)
    }

    /// Stream-swizzle RGBA8 directly into a `wl_shm` mmap slice as `ARGB8888` little-endian.
    pub fn write_argb8888_le_into(&self, dst: &mut [u8]) {
        copy_rgba_to_argb8888_le(&self.pixels, dst);
    }
}

/// Complete output of `PetRenderer::render_frame`: physical premultiplied surface + compact logical **Analytic Hit-Mask**.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderedFrame {
    pub surface: RenderSurface,
    pub logical_width: i32,
    pub logical_height: i32,
    pub scale: f32,
    pub hit_mask: Vec<LogicalRect>,
}

impl RenderedFrame {
    /// Premultiplied pixel bytes (`width * height * 4`).
    #[inline]
    pub fn pixels(&self) -> &[u8] {
        self.surface.as_bytes()
    }

    /// Swizzle `self.surface` in-place from RGBA8 to Wayland `ARGB8888` little-endian (`BGRA8`).
    #[inline]
    pub fn swizzle_rgba_to_argb8888_le_in_place(&mut self) {
        self.surface.swizzle_rgba_to_argb8888_le_in_place();
    }
}

/// Inline chat composition state (`zwp_text_input_v3` + IME preedit underline + cursor offset).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InlineChatCompose {
    /// Committed UTF-8 text buffer.
    pub text: String,
    /// Byte offset of the insertion cursor within `text` (safely snapped to a char boundary).
    pub cursor_offset: usize,
    /// Active IME preedit composition string (e.g. `fcitx5` Pinyin/candidates) rendered underlined at `cursor_offset`.
    pub preedit: String,
    /// Optional byte offset of the IME caret inside `preedit` (`zwp_text_input_v3` `cursor_begin`).
    pub preedit_cursor: Option<usize>,
}

impl InlineChatCompose {
    /// Create an inline-chat composer state with committed `text` and `cursor_offset`.
    pub fn new(text: impl Into<String>, cursor_offset: usize) -> Self {
        let text_str = text.into();
        let clamped = clamp_utf8_boundary(&text_str, cursor_offset);
        Self {
            text: text_str,
            cursor_offset: clamped,
            preedit: String::new(),
            preedit_cursor: None,
        }
    }

    /// Attach an active IME `preedit` string (and optional caret offset within `preedit`).
    pub fn with_preedit(
        mut self,
        preedit: impl Into<String>,
        preedit_cursor: Option<usize>,
    ) -> Self {
        self.preedit = preedit.into();
        self.preedit_cursor = preedit_cursor;
        self
    }

    /// Clamped UTF-8 char-boundary cursor byte offset within `self.text`.
    pub fn clamped_cursor_offset(&self) -> usize {
        clamp_utf8_boundary(&self.text, self.cursor_offset)
    }

    /// Clamped UTF-8 char-boundary caret byte offset within `self.preedit`.
    pub fn clamped_preedit_cursor(&self) -> usize {
        let raw = self.preedit_cursor.unwrap_or(self.preedit.len());
        clamp_utf8_boundary(&self.preedit, raw)
    }
}

/// Snap an arbitrary byte offset backward to a valid UTF-8 character boundary in `s`.
#[inline]
pub(crate) fn clamp_utf8_boundary(s: &str, byte_offset: usize) -> usize {
    let mut idx = byte_offset.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Extension helpers computing smooth visual fade alphas for `Guest Typing Feedback`.
pub trait GuestTypingExt {
    /// Normalized opacity (`0.0..=1.0`) of the auto-fading `Guest Typing Feedback` pill badge.
    fn typing_badge_alpha(&self) -> f32;

    /// Normalized impulse (`0.0..=1.0`) of the subtle alternating paw-tap in `CompanionProp::Pure` mode.
    fn pure_tap_alpha(&self) -> f32;
}

impl GuestTypingExt for GuestPetState {
    fn typing_badge_alpha(&self) -> f32 {
        if !self.show_guest_typing
            || !self.typing_badge_timer_secs.is_finite()
            || self.typing_badge_timer_secs <= 0.0
        {
            return 0.0;
        }
        if self.typing_badge_timer_secs < GUEST_TYPING_BADGE_FADE_OUT_SECS {
            (self.typing_badge_timer_secs / GUEST_TYPING_BADGE_FADE_OUT_SECS).clamp(0.0, 1.0)
        } else {
            1.0
        }
    }

    fn pure_tap_alpha(&self) -> f32 {
        self.active_pure_paw_tap()
            .map_or(0.0, |(_, impulse)| impulse.clamp(0.0, 1.0))
    }
}

/// Scene configuration for the user's primary desktop pet `Overlay Surface`.
#[derive(Debug, Clone, PartialEq)]
pub struct MainPetScene {
    pub pet: PetState,
    /// Render light/silver desk keyboard & mouse/trackpad (`ProfileSettings::white_keyboard`).
    pub white_keyboard: bool,
    /// Render Magic Trackpad instead of mini wireless mouse (`ProfileSettings::trackpad_enabled`).
    pub trackpad_enabled: bool,
    /// Desk keyboard & peripheral orientation (`"cat"` facing the cat by default).
    pub keyboard_orientation: KeyboardOrientation,
    /// Hide the 65% keyboard and mouse/trackpad in peripheral-free `pure` desk mode (`deskPeripheralsHidden`).
    pub desk_peripherals_hidden: bool,
    /// Render rising/fading floating keycap pop-up bubbles on keystrokes (`ProfileSettings::show_key_bubbles`).
    pub show_key_bubbles: bool,
    /// Optional collar strap color (`ProfileSettings::extra["collarColor"]`).
    pub collar_color: CollarColor,
    /// Optional visible collar-hung fish name tag (`ProfileSettings::extra["catNameTags"]`).
    pub name_tag: Option<String>,
    /// Metallic / enamel material for the collar-hung fish name tag (`catNameTags.<breed>.material`).
    pub name_tag_material: NameTagMaterial,
    /// Optional active inline-chat composer bar (`zwp_text_input_v3`).
    pub inline_chat: Option<InlineChatCompose>,
    /// Equipped 3D **Wardrobe Loadout** (`wardrobe.json`), rendered in 3D mode.
    pub wardrobe: WardrobeState,
    /// Optional `~/.config/kuro-cat-pet/` directory for lazy `.glb` sidecar resolution (`wardrobe-accessories/`).
    pub profile_dir: Option<PathBuf>,
    /// Enable volumetric multi-layer 3D plush fur shells (`PlushShells`, default `true`) for fluffy breeds.
    pub plush_fur_3d: bool,
}

impl MainPetScene {
    /// Construct a default `MainPetScene` around `pet`.
    pub fn new(pet: PetState) -> Self {
        let show_key_bubbles = pet.show_key_bubbles;
        let keyboard_orientation = pet.keyboard_orientation;
        Self {
            pet,
            white_keyboard: false,
            trackpad_enabled: false,
            keyboard_orientation,
            desk_peripherals_hidden: false,
            show_key_bubbles,
            collar_color: CollarColor::None,
            name_tag: None,
            name_tag_material: NameTagMaterial::Silver,
            inline_chat: None,
            wardrobe: WardrobeState::default(),
            profile_dir: None,
            plush_fur_3d: true,
        }
    }

    /// Construct a `MainPetScene` populated from `ProfileSettings` (`whiteKeyboard`, `trackpadEnabled`,
    /// `keyboardOrientation`, `deskPeripheralsHidden`, `showKeyBubbles`, `collarColor`, `plushFur3d`,
    /// and optional `catNameTags.<breed>` preserved in `ProfileSettings::extra`).
    pub fn from_profile(mut pet: PetState, settings: &ProfileSettings) -> Self {
        let keyboard_orientation = settings.keyboard_orientation_mode();
        pet.keyboard_orientation = keyboard_orientation;
        let name_tag = settings.visible_cat_name_tag(&pet.breed);
        let name_tag_material = settings.cat_name_tag_material(&pet.breed);
        let collar_color = settings.collar_color();
        let plush_fur_3d = settings.plush_fur_3d_enabled();
        Self {
            pet,
            white_keyboard: settings.white_keyboard,
            trackpad_enabled: settings.trackpad_enabled,
            keyboard_orientation,
            desk_peripherals_hidden: settings.desk_peripherals_hidden(),
            show_key_bubbles: settings.show_key_bubbles,
            collar_color,
            name_tag,
            name_tag_material,
            inline_chat: None,
            wardrobe: WardrobeState::default(),
            profile_dir: None,
            plush_fur_3d,
        }
    }

    /// Set light/dark keyboard theme.
    pub fn with_white_keyboard(mut self, white_keyboard: bool) -> Self {
        self.white_keyboard = white_keyboard;
        self
    }

    /// Set trackpad vs mini wireless mouse desk peripheral mode.
    pub fn with_trackpad_enabled(mut self, trackpad_enabled: bool) -> Self {
        self.trackpad_enabled = trackpad_enabled;
        self
    }

    /// Set desk keyboard & peripheral orientation (`"cat" | "viewer"`).
    pub fn with_keyboard_orientation(mut self, orientation: KeyboardOrientation) -> Self {
        self.keyboard_orientation = orientation;
        self.pet.keyboard_orientation = orientation;
        self
    }

    /// Toggle peripheral-free `pure` desk mode (`deskPeripheralsHidden`).
    pub fn with_desk_peripherals_hidden(mut self, hidden: bool) -> Self {
        self.desk_peripherals_hidden = hidden;
        self
    }

    /// Toggle rising/fading floating keycap pop-up bubbles (`showKeyBubbles`).
    pub fn with_show_key_bubbles(mut self, enabled: bool) -> Self {
        self.show_key_bubbles = enabled;
        self
    }

    /// Set local collar strap color (`none` / `red` / `blue` / `pink` / `green`).
    pub fn with_collar_color(mut self, collar_color: CollarColor) -> Self {
        self.collar_color = collar_color;
        self
    }

    /// Display a visible collar-hung fish name tag.
    pub fn with_name_tag(mut self, name_tag: impl Into<String>) -> Self {
        let trimmed = name_tag.into().trim().to_string();
        self.name_tag = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        };
        self
    }

    /// Set the metallic / enamel material of the collar-hung fish name tag.
    pub fn with_name_tag_material(mut self, material: NameTagMaterial) -> Self {
        self.name_tag_material = material;
        self
    }

    /// Display an active inline-chat compose bar (`zwp_text_input_v3` + IME preedit).
    pub fn with_inline_chat(mut self, compose: InlineChatCompose) -> Self {
        self.inline_chat = Some(compose);
        self
    }

    /// Attach an equipped 3D **Wardrobe Loadout** (`WardrobeState`) to this scene.
    pub fn with_wardrobe(mut self, wardrobe: WardrobeState) -> Self {
        self.wardrobe = wardrobe;
        self
    }

    /// Attach the **Drop-In Profile** directory (`~/.config/kuro-cat-pet/`) for lazy `.glb` sidecar loading.
    pub fn with_profile_dir(mut self, profile_dir: impl Into<PathBuf>) -> Self {
        self.profile_dir = Some(profile_dir.into());
        self
    }

    /// Attach an optional **Drop-In Profile** directory (`None` for pure in-memory scenes).
    pub fn with_optional_profile_dir(mut self, profile_dir: Option<PathBuf>) -> Self {
        self.profile_dir = profile_dir;
        self
    }

    /// Enable or disable volumetric 3D plush fur shells (`PlushShells`) for fluffy breeds.
    pub fn with_plush_fur_3d(mut self, enabled: bool) -> Self {
        self.plush_fur_3d = enabled;
        self
    }

    /// Hit-test a logical coordinate `(logical_x, logical_y)` inside `(logical_w, logical_h)`.
    pub fn hit_test(
        &self,
        logical_x: f32,
        logical_y: f32,
        logical_w: f32,
        logical_h: f32,
    ) -> HitZone {
        hit_test_main(self, logical_x, logical_y, logical_w, logical_h)
    }
}

/// Scene configuration for a visiting friend's `Overlay Surface`.
#[derive(Debug, Clone, PartialEq)]
pub struct GuestPetScene {
    pub guest: GuestPetState,
    /// Overall surface opacity multiplier (`0.2..=1.0`, defaults to `1.0`).
    pub opacity: f32,
    /// Show the visiting friend's `nick` name tag pill when non-empty.
    pub show_name_tag: bool,
    /// Optional visible collar-hung fish name tag synced via Visit (`VisitCatAppearance.name_tag`).
    pub name_tag: Option<String>,
    /// Metallic / enamel material for the guest's collar-hung fish name tag.
    pub name_tag_material: NameTagMaterial,
    /// Equipped built-in **Wardrobe Loadout** synced from the visiting friend.
    pub wardrobe: WardrobeState,
    /// Light/silver keyboard theme when `guest.prop == CompanionProp::Keyboard`.
    pub white_keyboard: bool,
    /// Desk keyboard orientation when `guest.prop == CompanionProp::Keyboard` (`"cat"` by default).
    pub keyboard_orientation: KeyboardOrientation,
    /// Optional inline-chat compose overlay directly on the guest surface.
    pub inline_chat: Option<InlineChatCompose>,
    /// Enable volumetric multi-layer 3D plush fur shells (`PlushShells`, default `true`) for fluffy guest breeds.
    pub plush_fur_3d: bool,
}

impl GuestPetScene {
    /// Construct a `GuestPetScene` around `guest` with full opacity, visible nickname pill,
    /// and any synced built-in wardrobe / collar fish name tag already present on `guest`.
    pub fn new(guest: GuestPetState) -> Self {
        let name_tag = guest
            .name_tag
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let name_tag_material = guest.name_tag_material;
        let wardrobe = WardrobeState::from_loadout(guest.wardrobe.clone());
        Self {
            guest,
            opacity: 1.0,
            show_name_tag: true,
            name_tag,
            name_tag_material,
            wardrobe,
            white_keyboard: false,
            keyboard_orientation: KeyboardOrientation::Cat,
            inline_chat: None,
            plush_fur_3d: true,
        }
    }

    /// Set overall guest surface opacity (`0.05..=1.0`).
    pub fn with_opacity(mut self, opacity: f32) -> Self {
        self.opacity = if opacity.is_finite() {
            opacity.clamp(0.05, 1.0)
        } else {
            1.0
        };
        self
    }

    /// Toggle visibility of the visiting friend's nickname tag pill.
    pub fn with_show_name_tag(mut self, show_name_tag: bool) -> Self {
        self.show_name_tag = show_name_tag;
        self
    }

    /// Display a visible collar-hung fish name tag on the visiting guest cat.
    pub fn with_name_tag(mut self, name_tag: impl Into<String>) -> Self {
        let trimmed = name_tag.into().trim().to_string();
        self.name_tag = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        };
        self
    }

    /// Set an optional collar-hung fish name tag on the visiting guest cat.
    pub fn with_optional_name_tag(mut self, name_tag: Option<String>) -> Self {
        self.name_tag = name_tag
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        self
    }

    /// Set the metallic / enamel material of the visiting guest cat's collar-hung fish name tag.
    pub fn with_name_tag_material(mut self, material: NameTagMaterial) -> Self {
        self.name_tag_material = material;
        self
    }

    /// Attach a synced **Wardrobe Loadout** (`WardrobeState`) onto this guest scene.
    pub fn with_wardrobe(mut self, wardrobe: WardrobeState) -> Self {
        self.wardrobe = wardrobe;
        self
    }

    /// Attach a synced [`AccessoryLoadout`] onto this guest scene.
    pub fn with_loadout(mut self, loadout: AccessoryLoadout) -> Self {
        self.wardrobe = WardrobeState::from_loadout(loadout);
        self
    }

    /// Set light/dark keyboard theme when `guest.prop == CompanionProp::Keyboard`.
    pub fn with_white_keyboard(mut self, white_keyboard: bool) -> Self {
        self.white_keyboard = white_keyboard;
        self
    }

    /// Set desk keyboard orientation when `guest.prop == CompanionProp::Keyboard`.
    pub fn with_keyboard_orientation(mut self, orientation: KeyboardOrientation) -> Self {
        self.keyboard_orientation = orientation;
        self
    }

    /// Attach an active inline-chat compose bar (`zwp_text_input_v3`).
    pub fn with_inline_chat(mut self, compose: InlineChatCompose) -> Self {
        self.inline_chat = Some(compose);
        self
    }

    /// Enable or disable volumetric 3D plush fur shells (`PlushShells`) on this visiting guest cat.
    pub fn with_plush_fur_3d(mut self, enabled: bool) -> Self {
        self.plush_fur_3d = enabled;
        self
    }

    /// Logical bounding rectangle of the `Guest Typing Feedback` badge within `(logical_w, logical_h)`.
    pub fn typing_badge_logical_rect(logical_w: u32, logical_h: u32) -> LogicalRect {
        guest_typing_badge_logical_rect(logical_w as f32, logical_h as f32)
    }

    /// Hit-test a logical coordinate `(logical_x, logical_y)` inside `(logical_w, logical_h)`.
    pub fn hit_test(
        &self,
        logical_x: f32,
        logical_y: f32,
        logical_w: f32,
        logical_h: f32,
    ) -> HitZone {
        hit_test_guest(self, logical_x, logical_y, logical_w, logical_h)
    }
}

/// Unified render scene covering both the host **Main Pet** and visiting **Guest Pet**.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum RenderScene {
    Main(MainPetScene),
    Guest(GuestPetScene),
}

impl RenderScene {
    /// Wrap a `PetState` as a default `RenderScene::Main`.
    pub fn main(pet: PetState) -> Self {
        Self::Main(MainPetScene::new(pet))
    }

    /// Wrap a `PetState` + `ProfileSettings` as a `RenderScene::Main`.
    pub fn main_with_profile(pet: PetState, settings: &ProfileSettings) -> Self {
        Self::Main(MainPetScene::from_profile(pet, settings))
    }

    /// Wrap a `GuestPetState` as a default `RenderScene::Guest`.
    pub fn guest(guest: GuestPetState) -> Self {
        Self::Guest(GuestPetScene::new(guest))
    }

    /// Classify logical pointer coordinate `(logical_x, logical_y)` within `(logical_w, logical_h)`
    /// into an interactive `HitZone` (`Nose` / `Tail` for click reactions, `Body` / `Keyboard` / `NameTag`
    /// for surface dragging or interaction, `None` for empty click-through space).
    pub fn hit_test(
        &self,
        logical_x: f32,
        logical_y: f32,
        logical_w: f32,
        logical_h: f32,
    ) -> HitZone {
        hit_test_scene(self, logical_x, logical_y, logical_w, logical_h)
    }
}

impl From<PetState> for RenderScene {
    fn from(pet: PetState) -> Self {
        Self::main(pet)
    }
}

impl From<GuestPetState> for RenderScene {
    fn from(guest: GuestPetState) -> Self {
        Self::guest(guest)
    }
}

impl From<MainPetScene> for RenderScene {
    fn from(scene: MainPetScene) -> Self {
        Self::Main(scene)
    }
}

impl From<GuestPetScene> for RenderScene {
    fn from(scene: GuestPetScene) -> Self {
        Self::Guest(scene)
    }
}

/// Interactive zone identified by `hit_test(logical_x, logical_y, logical_w, logical_h)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HitZone {
    Nose,
    Chin,
    Tail,
    Head,
    Body,
    Keyboard,
    NameTag,
    None,
}

impl HitZone {
    /// Returns `true` when the pointer landed on any part of the pet/props rather than empty space.
    #[inline]
    pub const fn is_occupied(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// Sanitize a Wayland fractional scale factor (`1.0` fallback for non-positive or non-finite values).
#[inline]
pub fn sanitize_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

/// Derive integer logical surface dimensions `(logical_w, logical_h)` from physical buffer size and scale.
#[inline]
pub fn logical_size_from_physical(physical_w: u32, physical_h: u32, scale: f32) -> (i32, i32) {
    if physical_w == 0 || physical_h == 0 {
        return (0, 0);
    }
    let s = sanitize_scale(scale);
    let lw = ((physical_w as f32) / s).round().max(1.0) as i32;
    let lh = ((physical_h as f32) / s).round().max(1.0) as i32;
    (lw, lh)
}

/// Opaque unique token identifying a mapped surface instance across [`PetRenderer::present_frame`]
/// calls until [`PetRenderer::release_surface`] runs on unmap/teardown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PresentSurfaceId(pub u64);

/// Physical and logical target dimensions for a single [`PetRenderer::present_frame`] pass.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PresentGeometry {
    pub surface_id: PresentSurfaceId,
    pub physical_width: u32,
    pub physical_height: u32,
    pub logical_width: i32,
    pub logical_height: i32,
    pub scale: f32,
}

impl PresentGeometry {
    /// Derive [`PresentGeometry`] from physical pixel dimensions and fractional `scale`.
    pub fn from_physical(
        surface_id: PresentSurfaceId,
        physical_width: u32,
        physical_height: u32,
        scale: f32,
    ) -> Self {
        let clean_scale = sanitize_scale(scale);
        let (logical_width, logical_height) =
            logical_size_from_physical(physical_width, physical_height, clean_scale);
        Self {
            surface_id,
            physical_width,
            physical_height,
            logical_width,
            logical_height,
            scale: clean_scale,
        }
    }
}

/// Error returned when presenting a rendered frame onto a [`SurfacePresenter`] fails.
#[derive(Debug, Error)]
#[error("surface presentation failed: {0}")]
pub struct PresentError(#[source] pub Box<dyn std::error::Error + Send + Sync>);

impl PresentError {
    /// Wrap an arbitrary underlying presentation error.
    pub fn new<E>(err: E) -> Self
    where
        E: std::error::Error + Send + Sync + 'static,
    {
        Self(Box::new(err))
    }

    /// Construct a [`PresentError`] from a diagnostic message string.
    pub fn message(msg: impl Into<String>) -> Self {
        Self(msg.into().into())
    }
}

/// Raw Wayland C handles passed to [`SurfacePresenter::present_wayland_egl`] so the 3D
/// `PetRenderer` can bind `wl_egl_window` + `EGLSurface` and execute `eglSwapBuffers` as the
/// single atomic surface commit (ADR 0007, ADR 0010).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaylandEglHandles {
    pub surface_id: PresentSurfaceId,
    pub wl_display: *mut core::ffi::c_void,
    pub wl_surface: *mut core::ffi::c_void,
}

/// Surface-side presentation adapter owned by `WaylandShell` (or a headless test harness) per ADR 0007.
///
/// Coordinates backing buffer presentation and the single atomic `wl_surface.commit()` after the
/// shell has staged pending double-buffered surface state (`set_input_region`, `wp_viewport`,
/// `buffer_scale`, `window_geometry`, and `wl_surface.frame` callback).
pub trait SurfacePresenter {
    /// Present a `WL_SHM_FORMAT_ARGB8888` (`[B, G, R, A]` little-endian premultiplied) buffer
    /// of `physical_w * physical_h * 4` bytes, attach and damage it on the target surface,
    /// and execute the single atomic surface commit for this frame.
    fn present_shm_argb8888(
        &mut self,
        physical_w: u32,
        physical_h: u32,
        fill_argb_le: &mut dyn FnMut(&mut [u8]),
    ) -> Result<(), PresentError>;

    /// Present a 3D frame directly onto the underlying Wayland `wl_surface` via `wayland-egl`
    /// and `eglSwapBuffers` (performing the single atomic surface commit inside `eglSwapBuffers`).
    fn present_wayland_egl(
        &mut self,
        _physical_w: u32,
        _physical_h: u32,
        _present_egl: &mut dyn FnMut(WaylandEglHandles) -> Result<(), PresentError>,
    ) -> Result<(), PresentError> {
        Err(PresentError::message(
            "Wayland EGL presentation is unavailable on this surface presenter",
        ))
    }
}

/// Presentation-capable rendering boundary (ADR 0007) decoupling CPU **Analytic Hit-Mask**
/// click-through and Wayland shell orchestration from backing surface presentation
/// (`tiny-skia` `wl_shm` in 2D, direct `glow` + `wayland-egl` OpenGL ES 3.0 in `v0.2.0` 3D).
pub trait PetRenderer {
    /// Compute the compact, disjoint logical click-through **Analytic Hit-Mask** for `scene`
    /// inside `(logical_w, logical_h)` purely from analytic geometry (< 10 µs, zero pixel readback).
    fn hit_mask(&self, scene: &RenderScene, logical_w: i32, logical_h: i32) -> Vec<LogicalRect> {
        compute_analytic_hit_mask(scene, logical_w, logical_h)
    }

    /// Render `scene` headlessly at `(physical_w, physical_h)` physical pixels and fractional `scale`,
    /// returning premultiplied RGBA8 pixels on a 100% transparent background along with
    /// compact logical `wl_surface.set_input_region` **Analytic Hit-Mask** rectangles.
    fn render_frame(
        &mut self,
        scene: &RenderScene,
        physical_w: u32,
        physical_h: u32,
        scale: f32,
    ) -> RenderedFrame;

    /// Render and present `scene` onto `presenter` for `geometry`, delegating backing buffer
    /// attachment and the single atomic surface commit without redundant commits.
    fn present_frame(
        &mut self,
        scene: &RenderScene,
        geometry: PresentGeometry,
        presenter: &mut dyn SurfacePresenter,
    ) -> Result<(), PresentError> {
        if geometry.physical_width == 0 || geometry.physical_height == 0 {
            return Ok(());
        }
        let frame = self.render_frame(
            scene,
            geometry.physical_width,
            geometry.physical_height,
            geometry.scale,
        );
        presenter.present_shm_argb8888(
            geometry.physical_width,
            geometry.physical_height,
            &mut |dst| {
                copy_rgba_to_argb8888_le(frame.surface.as_bytes(), dst);
            },
        )
    }

    /// Render and present the single-surface `xdg_popup` **Pet Context Menu** onto `presenter`
    /// via `tiny-skia` + `cosmic-text` `wl_shm` (`WL_SHM_FORMAT_ARGB8888`).
    fn present_context_menu(
        &mut self,
        menu: &ContextMenuState,
        geometry: PresentGeometry,
        presenter: &mut dyn SurfacePresenter,
    ) -> Result<(), PresentError> {
        if geometry.physical_width == 0 || geometry.physical_height == 0 {
            return Ok(());
        }
        let mut text_engine = TextEngine::new();
        let surface = render_context_menu(
            &mut text_engine,
            menu,
            geometry.physical_width,
            geometry.physical_height,
            geometry.scale,
        );
        presenter.present_shm_argb8888(
            geometry.physical_width,
            geometry.physical_height,
            &mut |dst| {
                copy_rgba_to_argb8888_le(surface.as_bytes(), dst);
            },
        )
    }

    /// Release any per-surface renderer resources (such as `v0.2.0` `wl_egl_window` / `EGLSurface`)
    /// strictly before the shell destroys the underlying Wayland surface.
    fn release_surface(&mut self, _surface_id: PresentSurfaceId) {}

    /// Classify a logical pointer coordinate `(logical_x, logical_y)` within `(logical_w, logical_h)`.
    fn hit_test(
        &self,
        scene: &RenderScene,
        logical_x: f32,
        logical_y: f32,
        logical_w: f32,
        logical_h: f32,
    ) -> HitZone {
        scene.hit_test(logical_x, logical_y, logical_w, logical_h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn borrowed_main_and_guest_hit_test_match_render_scene_across_all_zones() {
        let main = MainPetScene::new(PetState::new("ragdoll")).with_name_tag("小黑");
        let main_wrapped = RenderScene::Main(main.clone());
        let mut guest_state = GuestPetState::new("KC-7K9M3P2", "糯米", "calico", true);
        guest_state.set_prop(kurocat_core::CompanionProp::Keyboard);
        let guest = GuestPetScene::new(guest_state);
        let guest_wrapped = RenderScene::Guest(guest.clone());

        let mut saw_nose = false;
        let mut saw_tail = false;
        let mut saw_kb = false;
        let mut saw_tag = false;
        for y in (0..=330).step_by(10) {
            for x in (0..=315).step_by(15) {
                let fx = x as f32;
                let fy = y as f32;
                let mz = main.hit_test(fx, fy, 315.0, 330.0);
                assert_eq!(mz, main_wrapped.hit_test(fx, fy, 315.0, 330.0));
                saw_nose |= mz == HitZone::Nose;
                saw_tail |= mz == HitZone::Tail;
                saw_kb |= mz == HitZone::Keyboard;
                saw_tag |= mz == HitZone::NameTag;

                let gz = guest.hit_test(fx, fy, 315.0, 330.0);
                assert_eq!(gz, guest_wrapped.hit_test(fx, fy, 315.0, 330.0));
            }
        }
        assert!(saw_nose && saw_tail && saw_kb && saw_tag);
    }

    #[test]
    fn rgba_to_argb8888_le_swizzles_four_byte_chunks_and_ignores_trailing_bytes() {
        let mut in_place = vec![10, 20, 30, 40, 50, 60, 70, 80, 99, 100];
        rgba_to_argb8888_le_in_place(&mut in_place);
        assert_eq!(in_place, vec![30, 20, 10, 40, 70, 60, 50, 80, 99, 100]);

        let src = [1, 2, 3, 4, 5, 6, 7, 8, 9];
        let mut dst = [0xEE_u8; 7];
        copy_rgba_to_argb8888_le(&src, &mut dst);
        assert_eq!(dst, [3, 2, 1, 4, 0xEE, 0xEE, 0xEE]);
    }
}
