//! Pure 65% mechanical keyboard geometry & orientation helpers shared across `CatRig`,
//! `PetState`, and 2D/3D `PetRenderer` backends.

use crate::animation::PawSide;
use crate::profile::{canonical_tail_key_id, KeyboardOrientation};

/// Total horizontal 1U key units across the 65% compact keyboard matrix.
pub const KEY_GRID_65_UNITS: f32 = 15.0;

/// Total rows across the 65% compact keyboard matrix.
pub const KEY_GRID_65_ROWS: usize = 5;

/// Keycap color accent archetype matching official KuroCat mechanical keycaps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyAccent {
    Normal,
    Mod,
    /// Warm orange gamer accent keycaps (`W`, `A`, `S`, `D`, `Enter`).
    Orange,
}

/// Canonical 65% keyboard key specification in un-rotated viewer coordinates (`row 0` = Esc/number row,
/// `row 4` = Spacebar row; `u_start` in `0.0..15.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Key65Spec {
    pub id: &'static str,
    pub label: &'static str,
    pub row: usize,
    pub u_start: f32,
    pub u_width: f32,
    pub accent: KeyAccent,
}

const fn k(
    id: &'static str,
    label: &'static str,
    row: usize,
    u_start: f32,
    u_width: f32,
    accent: KeyAccent,
) -> Key65Spec {
    Key65Spec {
        id,
        label,
        row,
        u_start,
        u_width,
        accent,
    }
}

/// Official 65% mechanical keyboard layout (`15.0U x 5 rows`, 66 keys).
pub const KEYBOARD_KEYS_65: &[Key65Spec] = &[
    // Row 0: Esc + 1..0 + - + = + Backspace (15U)
    k("esc", "ESC", 0, 0.0, 1.0, KeyAccent::Mod),
    k("1", "1", 0, 1.0, 1.0, KeyAccent::Normal),
    k("2", "2", 0, 2.0, 1.0, KeyAccent::Normal),
    k("3", "3", 0, 3.0, 1.0, KeyAccent::Normal),
    k("4", "4", 0, 4.0, 1.0, KeyAccent::Normal),
    k("5", "5", 0, 5.0, 1.0, KeyAccent::Normal),
    k("6", "6", 0, 6.0, 1.0, KeyAccent::Normal),
    k("7", "7", 0, 7.0, 1.0, KeyAccent::Normal),
    k("8", "8", 0, 8.0, 1.0, KeyAccent::Normal),
    k("9", "9", 0, 9.0, 1.0, KeyAccent::Normal),
    k("0", "0", 0, 10.0, 1.0, KeyAccent::Normal),
    k("minus", "-", 0, 11.0, 1.0, KeyAccent::Normal),
    k("equal", "=", 0, 12.0, 1.0, KeyAccent::Normal),
    k("backspace", "BS", 0, 13.0, 2.0, KeyAccent::Mod),
    // Row 1: Tab + Q..P + [ ] \ (15U; W orange gamer accent)
    k("tab", "TAB", 1, 0.0, 1.5, KeyAccent::Mod),
    k("q", "Q", 1, 1.5, 1.0, KeyAccent::Normal),
    k("w", "W", 1, 2.5, 1.0, KeyAccent::Orange),
    k("e", "E", 1, 3.5, 1.0, KeyAccent::Normal),
    k("r", "R", 1, 4.5, 1.0, KeyAccent::Normal),
    k("t", "T", 1, 5.5, 1.0, KeyAccent::Normal),
    k("y", "Y", 1, 6.5, 1.0, KeyAccent::Normal),
    k("u", "U", 1, 7.5, 1.0, KeyAccent::Normal),
    k("i", "I", 1, 8.5, 1.0, KeyAccent::Normal),
    k("o", "O", 1, 9.5, 1.0, KeyAccent::Normal),
    k("p", "P", 1, 10.5, 1.0, KeyAccent::Normal),
    k("lb", "[", 1, 11.5, 1.0, KeyAccent::Normal),
    k("rb", "]", 1, 12.5, 1.0, KeyAccent::Normal),
    k("bslash", "\\", 1, 13.5, 1.5, KeyAccent::Mod),
    // Row 2: Caps + A..L + ; ' + Enter (15U; A/S/D/Enter orange gamer accents)
    k("caps", "CAP", 2, 0.0, 1.75, KeyAccent::Mod),
    k("a", "A", 2, 1.75, 1.0, KeyAccent::Orange),
    k("s", "S", 2, 2.75, 1.0, KeyAccent::Orange),
    k("d", "D", 2, 3.75, 1.0, KeyAccent::Orange),
    k("f", "F", 2, 4.75, 1.0, KeyAccent::Normal),
    k("g", "G", 2, 5.75, 1.0, KeyAccent::Normal),
    k("h", "H", 2, 6.75, 1.0, KeyAccent::Normal),
    k("j", "J", 2, 7.75, 1.0, KeyAccent::Normal),
    k("k", "K", 2, 8.75, 1.0, KeyAccent::Normal),
    k("l", "L", 2, 9.75, 1.0, KeyAccent::Normal),
    k("semi", ";", 2, 10.75, 1.0, KeyAccent::Normal),
    k("quote", "'", 2, 11.75, 1.0, KeyAccent::Normal),
    k("enter", "ENT", 2, 12.75, 2.25, KeyAccent::Orange),
    // Row 3: LShift + Z..M + , . / + RShift (15U)
    k("lshift", "SHF", 3, 0.0, 2.25, KeyAccent::Mod),
    k("z", "Z", 3, 2.25, 1.0, KeyAccent::Normal),
    k("x", "X", 3, 3.25, 1.0, KeyAccent::Normal),
    k("c", "C", 3, 4.25, 1.0, KeyAccent::Normal),
    k("v", "V", 3, 5.25, 1.0, KeyAccent::Normal),
    k("b", "B", 3, 6.25, 1.0, KeyAccent::Normal),
    k("n", "N", 3, 7.25, 1.0, KeyAccent::Normal),
    k("m", "M", 3, 8.25, 1.0, KeyAccent::Normal),
    k("comma", ",", 3, 9.25, 1.0, KeyAccent::Normal),
    k("dot", ".", 3, 10.25, 1.0, KeyAccent::Normal),
    k("slash", "/", 3, 11.25, 1.0, KeyAccent::Normal),
    k("rshift", "SHF", 3, 12.25, 2.75, KeyAccent::Mod),
    // Row 4: Ctrl + Win + Alt + Space + RAlt + Left/Down/Up/Right (15U)
    k("lctrl", "CTL", 4, 0.0, 1.25, KeyAccent::Mod),
    k("lwin", "WIN", 4, 1.25, 1.25, KeyAccent::Mod),
    k("lalt", "ALT", 4, 2.5, 1.25, KeyAccent::Mod),
    k("space", "", 4, 3.75, 6.25, KeyAccent::Normal),
    k("ralt", "ALT", 4, 10.0, 1.0, KeyAccent::Mod),
    k("left", "<", 4, 11.0, 1.0, KeyAccent::Mod),
    k("down", "v", 4, 12.0, 1.0, KeyAccent::Mod),
    k("up", "^", 4, 13.0, 1.0, KeyAccent::Mod),
    k("right", ">", 4, 14.0, 1.0, KeyAccent::Mod),
];

/// Deterministically resolve any XKB / DOM / wire key identifier onto a 65% [`Key65Spec`].
pub fn resolve_65_key_spec(raw: &str) -> &'static Key65Spec {
    let cid = canonical_tail_key_id(raw);
    let mapped = match cid.as_str() {
        "esc" | "grave" | "`" => "esc",
        "1" | "f1" => "1",
        "2" | "f2" => "2",
        "3" | "f3" => "3",
        "4" | "f4" => "4",
        "5" | "f5" => "5",
        "6" | "f6" => "6",
        "7" | "f7" => "7",
        "8" | "f8" => "8",
        "9" | "f9" => "9",
        "0" | "f10" => "0",
        "minus" | "-" | "f11" => "minus",
        "equal" | "=" | "f12" => "equal",
        "backspace" | "delete" | "ins" | "insert" => "backspace",
        "tab" => "tab",
        "q" => "q",
        "w" => "w",
        "e" => "e",
        "r" => "r",
        "t" => "t",
        "y" => "y",
        "u" => "u",
        "i" => "i",
        "o" => "o",
        "p" => "p",
        "lb" | "bracketleft" | "[" => "lb",
        "rb" | "bracketright" | "]" => "rb",
        "bslash" | "backslash" | "\\" | "home" | "pageup" => "bslash",
        "caps" => "caps",
        "a" => "a",
        "s" => "s",
        "d" => "d",
        "f" => "f",
        "g" => "g",
        "h" => "h",
        "j" => "j",
        "k" => "k",
        "l" => "l",
        "semi" | "semicolon" | ";" => "semi",
        "quote" | "'" => "quote",
        "enter" | "pagedown" => "enter",
        "lshift" | "shift" => "lshift",
        "z" => "z",
        "x" => "x",
        "c" => "c",
        "v" => "v",
        "b" => "b",
        "n" => "n",
        "m" => "m",
        "comma" | "," => "comma",
        "dot" | "period" | "." => "dot",
        "slash" | "/" => "slash",
        "rshift" => "rshift",
        "lctrl" | "ctrl" => "lctrl",
        "lwin" | "rwin" | "super" | "meta" | "win" => "lwin",
        "lalt" | "alt" => "lalt",
        "space" => "space",
        "ralt" | "rctrl" | "fn" | "menu" => "ralt",
        "left" | "end" => "left",
        "down" => "down",
        "up" => "up",
        "right" => "right",
        other => {
            let hash = other.bytes().fold(2166136261_u32, |acc, b| {
                (acc ^ u32::from(b)).wrapping_mul(16777619)
            });
            let idx = (hash as usize) % KEYBOARD_KEYS_65.len();
            return &KEYBOARD_KEYS_65[idx];
        }
    };

    KEYBOARD_KEYS_65
        .iter()
        .find(|spec| spec.id == mapped)
        .unwrap_or(&KEYBOARD_KEYS_65[0])
}

/// Project a [`Key65Spec`] into screen-oriented `(screen_u_start, u_width, screen_row)`:
/// - In [`KeyboardOrientation::Cat`] (default): Spacebar (`row 4`) maps to `screen_row = 0` (TOP,
///   closest to the cat's paws), Esc (`row 0`) maps to `screen_row = 4` (BOTTOM, closest to viewer),
///   and columns mirror horizontally (`15.0 - (u_start + u_width)`).
/// - In [`KeyboardOrientation::Viewer`]: un-mirrored viewer orientation.
#[inline]
pub fn screen_oriented_key_bounds(
    spec: &Key65Spec,
    orientation: KeyboardOrientation,
) -> (f32, f32, usize) {
    match orientation {
        KeyboardOrientation::Cat => (
            KEY_GRID_65_UNITS - (spec.u_start + spec.u_width),
            spec.u_width,
            (KEY_GRID_65_ROWS - 1).saturating_sub(spec.row),
        ),
        KeyboardOrientation::Viewer => (spec.u_start, spec.u_width, spec.row),
    }
}

/// Normalized `(u, v)` in `[0.0, 1.0] x [0.0, 1.0]` of a key's strike center in screen-oriented
/// keyboard space (`u = 0` viewer-left .. `1` viewer-right; `v = 0` top/cat-near .. `1` bottom/viewer-near).
#[inline]
pub fn screen_oriented_key_uv(
    spec: &Key65Spec,
    orientation: KeyboardOrientation,
    for_tail: bool,
) -> (f32, f32) {
    let (su_start, uw, srow) = screen_oriented_key_bounds(spec, orientation);
    let u_center = if for_tail && spec.id == "space" {
        // Tail taps the right-side end of the spacebar closest to the right hip!
        su_start + uw * 0.76
    } else {
        (su_start + uw * 0.5).clamp(0.55, KEY_GRID_65_UNITS - 0.55)
    };
    let v_center = (srow as f32 + 0.5) / (KEY_GRID_65_ROWS as f32);
    (
        (u_center / KEY_GRID_65_UNITS).clamp(0.0, 1.0),
        v_center.clamp(0.0, 1.0),
    )
}

/// Choose the viewer-side forepaw (`PawSide::Left` = viewer-left arm,
/// `PawSide::Right` = viewer-right arm) that strikes `spec` without
/// crossing arms in `orientation`.
#[inline]
pub fn screen_paw_for_key(
    spec: &Key65Spec,
    orientation: KeyboardOrientation,
    human_paw: Option<PawSide>,
) -> PawSide {
    let (su, _) = screen_oriented_key_uv(spec, orientation, false);
    if su < 0.48 {
        PawSide::Left
    } else if su > 0.52 {
        PawSide::Right
    } else if let Some(p) = human_paw {
        match orientation {
            KeyboardOrientation::Cat => p.opposite(),
            KeyboardOrientation::Viewer => p,
        }
    } else if su < 0.5 {
        PawSide::Left
    } else {
        PawSide::Right
    }
}

/// Returns `true` for gamer movement keys (`W`, `A`, `S`, `D`) protected from edge-mode tail capture.
#[inline]
pub fn is_protected_wasd_key(spec_id: &str) -> bool {
    matches!(spec_id, "w" | "a" | "s" | "d")
}

/// Returns `true` when `spec` lies along the right edge of the keyboard (either screen-right
/// near the cat's tail or right-edge modifier/navigation cluster, excluding protected WASD keys).
#[inline]
pub fn is_right_edge_tail_key(spec: &Key65Spec, orientation: KeyboardOrientation) -> bool {
    if is_protected_wasd_key(spec.id) {
        return false;
    }
    let (su_start, uw, _) = screen_oriented_key_bounds(spec, orientation);
    let screen_u_center = su_start + uw * 0.5;
    screen_u_center >= 11.5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cat_orientation_places_spacebar_at_top_esc_at_bottom_and_mirrors_columns() {
        let space = resolve_65_key_spec("Space");
        let esc = resolve_65_key_spec("Escape");
        let enter = resolve_65_key_spec("Enter");
        let key_w = resolve_65_key_spec("KeyW");

        assert_eq!(key_w.accent, KeyAccent::Orange);
        assert_eq!(enter.accent, KeyAccent::Orange);

        let (cat_space_u, _, cat_space_row) =
            screen_oriented_key_bounds(space, KeyboardOrientation::Cat);
        let (cat_esc_u, _, cat_esc_row) = screen_oriented_key_bounds(esc, KeyboardOrientation::Cat);
        let (cat_enter_u, _, _) = screen_oriented_key_bounds(enter, KeyboardOrientation::Cat);

        assert_eq!(
            cat_space_row, 0,
            "Spacebar must be top row (0) in cat orientation"
        );
        assert_eq!(
            cat_esc_row, 4,
            "Esc must be bottom row (4) in cat orientation"
        );
        assert!(
            cat_esc_u > 13.5,
            "Esc (col 0) mirrors to viewer-right in cat orientation"
        );
        assert!(
            cat_enter_u < 0.5,
            "Enter (right col) mirrors to viewer-left in cat orientation"
        );
        assert!((cat_space_u - 5.0).abs() < 1e-3);

        let (view_space_u, _, view_space_row) =
            screen_oriented_key_bounds(space, KeyboardOrientation::Viewer);
        let (view_esc_u, _, view_esc_row) =
            screen_oriented_key_bounds(esc, KeyboardOrientation::Viewer);
        assert_eq!(view_space_row, 4);
        assert_eq!(view_esc_row, 0);
        assert!((view_space_u - 3.75).abs() < 1e-3);
        assert_eq!(view_esc_u, 0.0);
    }

    #[test]
    fn screen_paw_for_key_maps_viewer_sides_without_crossing_in_cat_and_viewer_orientations() {
        for left_human_key in ["KeyW", "KeyA", "KeyS", "KeyD", "KeyF", "KeyG"] {
            let spec = resolve_65_key_spec(left_human_key);
            assert_eq!(
                screen_paw_for_key(spec, KeyboardOrientation::Cat, Some(PawSide::Left)),
                PawSide::Right,
                "{left_human_key} sits on viewer-right in Cat orientation"
            );
            assert_eq!(
                screen_paw_for_key(spec, KeyboardOrientation::Viewer, Some(PawSide::Left)),
                PawSide::Left,
                "{left_human_key} sits on viewer-left in Viewer orientation"
            );
        }

        for right_human_key in ["KeyJ", "KeyK", "KeyL", "Semicolon", "Enter"] {
            let spec = resolve_65_key_spec(right_human_key);
            assert_eq!(
                screen_paw_for_key(spec, KeyboardOrientation::Cat, Some(PawSide::Right)),
                PawSide::Left,
                "{right_human_key} sits on viewer-left in Cat orientation"
            );
            assert_eq!(
                screen_paw_for_key(spec, KeyboardOrientation::Viewer, Some(PawSide::Right)),
                PawSide::Right,
                "{right_human_key} sits on viewer-right in Viewer orientation"
            );
        }

        // Center-column tie-breaker keys (su within 0.48..=0.52) mirror human_paw in Cat mode
        let key_7 = resolve_65_key_spec("Digit7");
        assert_eq!(
            screen_paw_for_key(key_7, KeyboardOrientation::Cat, Some(PawSide::Right)),
            PawSide::Left
        );
        assert_eq!(
            screen_paw_for_key(key_7, KeyboardOrientation::Viewer, Some(PawSide::Right)),
            PawSide::Right
        );
    }
}
