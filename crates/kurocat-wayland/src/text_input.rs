//! Native Wayland `zwp_text_input_v3` IME client and `InlineChatCompose` controller
//! supporting `fcitx5` CJK preedit/commit alongside raw `wl_keyboard` editing keys.

use kurocat_render::{
    InlineChatCompose, LogicalRect, CANONICAL_LOGICAL_HEIGHT, CANONICAL_LOGICAL_WIDTH,
};
use smithay_client_toolkit::seat::keyboard::{Keysym, Modifiers};
use wayland_client::{
    protocol::{wl_seat::WlSeat, wl_surface::WlSurface},
    Dispatch, QueueHandle,
};
use wayland_protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3::ZwpTextInputManagerV3,
    zwp_text_input_v3::{ChangeCause, ContentHint, ContentPurpose, ZwpTextInputV3},
};

use crate::geometry::SurfaceId;

/// Safe maximum byte length for `zwp_text_input_v3.set_surrounding_text`
/// (Wayland spec limits surrounding text messages to <= 4000 bytes).
pub const MAX_WAYLAND_SURROUNDING_TEXT_BYTES: usize = 3800;

/// Maximum UTF-8 byte length permitted in an inline chat message buffer.
pub const MAX_INLINE_CHAT_TEXT_BYTES: usize = 1024;

/// Compute the surface-local logical cursor rectangle of the inline chat bar
/// so `fcitx5` / compositor IME candidate popups align directly with the rendered pill.
///
/// Matches `draw_inline_chat_overlay` (`DesignRect::new(20.0, 282.0, 275.0, 28.0)`)
/// in `kurocat-render`.
pub fn inline_chat_cursor_rect(logical_w: u32, logical_h: u32) -> LogicalRect {
    let lw = logical_w.max(1) as f32;
    let lh = logical_h.max(1) as f32;
    let scale = (lw / CANONICAL_LOGICAL_WIDTH).min(lh / CANONICAL_LOGICAL_HEIGHT);
    let offset_x = (lw - CANONICAL_LOGICAL_WIDTH * scale) * 0.5;
    let offset_y = (lh - CANONICAL_LOGICAL_HEIGHT * scale) * 0.5;

    let x = (offset_x + 20.0 * scale).round() as i32;
    let y = (offset_y + 282.0 * scale).round() as i32;
    let w = (275.0 * scale).round().max(1.0) as i32;
    let h = (28.0 * scale).round().max(1.0) as i32;
    LogicalRect::new(x, y, w, h)
}

/// Extract a valid UTF-8 window of at most `max_bytes` around `cursor_offset` for
/// `zwp_text_input_v3.set_surrounding_text`, returning `(window_str, relative_cursor_bytes)`.
pub fn surrounding_text_window(text: &str, cursor_offset: usize, max_bytes: usize) -> (&str, i32) {
    let cursor = clamp_utf8_backward(text, cursor_offset);
    let cap = max_bytes.max(4);
    if text.len() <= cap {
        return (text, cursor as i32);
    }

    let half = cap / 2;
    let mut start = cursor.saturating_sub(half);
    start = clamp_utf8_forward(text, start);

    let mut end = start.saturating_add(cap).min(text.len());
    end = clamp_utf8_backward(text, end);

    if end < cursor {
        end = cursor;
        start = clamp_utf8_forward(text, end.saturating_sub(cap));
    }

    let rel_cursor = cursor.saturating_sub(start) as i32;
    (&text[start..end], rel_cursor)
}

#[inline]
fn clamp_utf8_backward(s: &str, offset: usize) -> usize {
    let mut idx = offset.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

#[inline]
fn clamp_utf8_forward(s: &str, offset: usize) -> usize {
    let mut idx = offset.min(s.len());
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

/// Outcome of applying a double-buffered `zwp_text_input_v3::Event::Done` event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ImeDoneOutcome {
    /// True if committed `text` or `cursor_offset` changed (`CommitString` / `DeleteSurroundingText`).
    pub committed_changed: bool,
    /// True if `preedit` text or `preedit_cursor` changed.
    pub preedit_changed: bool,
}

impl ImeDoneOutcome {
    /// True if any visual field of `InlineChatCompose` changed and requires a scene redraw.
    #[inline]
    pub const fn any_changed(self) -> bool {
        self.committed_changed || self.preedit_changed
    }

    /// True when updated surrounding text should be synchronized back to `zwp_text_input_v3`.
    ///
    /// Pure `PreeditString` updates and empty `Done` acks must NEVER trigger `set_surrounding_text`
    /// + `commit`, which would otherwise reset active IME preedit or create a feedback loop.
    #[inline]
    pub const fn should_sync_surrounding_text(
        self,
        done_serial: u32,
        current_commit_serial: u32,
    ) -> bool {
        self.committed_changed && done_serial == current_commit_serial
    }
}

/// Outcome of processing a keyboard event in `InlineChatController`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineChatAction {
    /// Key was ignored or had no effect.
    Noop,
    /// Committed text or cursor position changed; caller should update `zwp_text_input_v3` and redraw.
    Updated,
    /// User pressed `Return` with non-empty text; inline chat is now closed and ready to send.
    Submitted { surface: SurfaceId, text: String },
    /// User cancelled (`Escape`) or pressed `Return` on an empty buffer; inline chat is now closed.
    Closed { surface: SurfaceId },
}

#[derive(Debug, Clone, Default)]
struct PendingImeState {
    preedit: Option<(String, i32, i32)>,
    commit: Option<String>,
    delete_surrounding: Option<(u32, u32)>,
}

impl PendingImeState {
    fn clear(&mut self) {
        self.preedit = None;
        self.commit = None;
        self.delete_surrounding = None;
    }
}

/// Pure deterministic inline-chat text + `zwp_text_input_v3` double-buffered composition engine.
#[derive(Debug, Clone, Default)]
pub struct InlineChatController {
    active_surface: Option<SurfaceId>,
    compose: InlineChatCompose,
    pending: PendingImeState,
}

impl InlineChatController {
    /// Create an inactive `InlineChatController`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Open inline chat on `surface`, resetting the compose buffer.
    ///
    /// If inline chat was previously open on a *different* surface, returns `Some(previous_surface)`
    /// so the caller can restore keyboard interactivity and emit `InlineChatClosed` for it.
    pub fn open(&mut self, surface: SurfaceId) -> Option<SurfaceId> {
        let prev = self.active_surface.replace(surface);
        self.compose = InlineChatCompose::default();
        self.pending.clear();
        prev.filter(|&p| p != surface)
    }

    /// Close any active inline chat session, returning the surface that was closed.
    pub fn close(&mut self) -> Option<SurfaceId> {
        let prev = self.active_surface.take();
        self.compose = InlineChatCompose::default();
        self.pending.clear();
        prev
    }

    /// Surface currently hosting inline chat, if any.
    #[inline]
    pub const fn active_surface(&self) -> Option<SurfaceId> {
        self.active_surface
    }

    /// Returns `true` when inline chat is open on `surface`.
    #[inline]
    pub fn is_active_on(&self, surface: SurfaceId) -> bool {
        self.active_surface == Some(surface)
    }

    /// Current `InlineChatCompose` state.
    #[inline]
    pub const fn compose(&self) -> &InlineChatCompose {
        &self.compose
    }

    /// Return `Some(&InlineChatCompose)` if inline chat is currently active on `surface`.
    #[inline]
    pub fn compose_for(&self, surface: SurfaceId) -> Option<&InlineChatCompose> {
        if self.is_active_on(surface) {
            Some(&self.compose)
        } else {
            None
        }
    }

    /// Stage a double-buffered `zwp_text_input_v3::Event::PreeditString`.
    pub fn stage_preedit_string(
        &mut self,
        text: Option<String>,
        cursor_begin: i32,
        cursor_end: i32,
    ) {
        if self.active_surface.is_none() {
            return;
        }
        self.pending.preedit = Some((text.unwrap_or_default(), cursor_begin, cursor_end));
    }

    /// Stage a double-buffered `zwp_text_input_v3::Event::CommitString`.
    pub fn stage_commit_string(&mut self, text: Option<String>) {
        if self.active_surface.is_none() {
            return;
        }
        self.pending.commit = Some(text.unwrap_or_default());
    }

    /// Stage a double-buffered `zwp_text_input_v3::Event::DeleteSurroundingText`.
    pub fn stage_delete_surrounding_text(&mut self, before_length: u32, after_length: u32) {
        if self.active_surface.is_none() {
            return;
        }
        self.pending.delete_surrounding = Some((before_length, after_length));
    }

    /// Clear any active preedit string when `zwp_text_input_v3::Event::Leave` arrives.
    pub fn clear_preedit_on_leave(&mut self) -> bool {
        self.pending.clear();
        if !self.compose.preedit.is_empty() || self.compose.preedit_cursor.is_some() {
            self.compose.preedit.clear();
            self.compose.preedit_cursor = None;
            true
        } else {
            false
        }
    }

    /// Apply all staged `zwp_text_input_v3` changes on `zwp_text_input_v3::Event::Done`
    /// in the exact 7-step order mandated by the protocol specification.
    ///
    /// Distinguishes committed text/cursor mutations (`committed_changed`) from
    /// preedit-only composition updates (`preedit_changed`).
    pub fn apply_done(&mut self) -> ImeDoneOutcome {
        if self.active_surface.is_none() {
            self.pending.clear();
            return ImeDoneOutcome::default();
        }

        let prev_text = self.compose.text.clone();
        let prev_cursor = self.compose.clamped_cursor_offset();
        let prev_preedit = self.compose.preedit.clone();
        let prev_preedit_cursor = self.compose.preedit_cursor;

        // Step 1: Replace existing preedit string with the cursor.
        self.compose.preedit.clear();
        self.compose.preedit_cursor = None;
        self.compose.cursor_offset = prev_cursor;

        // Step 2: Delete requested surrounding text around cursor.
        if let Some((before_len, after_len)) = self.pending.delete_surrounding.take() {
            let cursor = self.compose.clamped_cursor_offset();
            let del_start = clamp_utf8_backward(
                &self.compose.text,
                cursor.saturating_sub(before_len as usize),
            );
            let del_end = clamp_utf8_forward(
                &self.compose.text,
                cursor.saturating_add(after_len as usize),
            );
            if del_start < del_end {
                self.compose.text.replace_range(del_start..del_end, "");
                self.compose.cursor_offset = del_start;
            }
        }

        // Step 3: Insert commit string at cursor and move cursor to its end.
        if let Some(commit_raw) = self.pending.commit.take() {
            let sanitized: String = commit_raw.chars().filter(|c| !c.is_control()).collect();
            if !sanitized.is_empty() {
                self.insert_str_at_cursor(&sanitized);
            }
        }

        // Steps 5 & 6: Insert new preedit text at cursor position and place caret inside preedit.
        if let Some((preedit_raw, cursor_begin, cursor_end)) = self.pending.preedit.take() {
            if !preedit_raw.is_empty() {
                let caret = if cursor_begin < 0 && cursor_end < 0 {
                    None
                } else {
                    Some(clamp_utf8_backward(
                        &preedit_raw,
                        cursor_begin.max(0) as usize,
                    ))
                };
                self.compose.preedit = preedit_raw;
                self.compose.preedit_cursor = caret;
            }
        }

        let committed_changed =
            self.compose.text != prev_text || self.compose.cursor_offset != prev_cursor;
        let preedit_changed = self.compose.preedit != prev_preedit
            || self.compose.preedit_cursor != prev_preedit_cursor;

        ImeDoneOutcome {
            committed_changed,
            preedit_changed,
        }
    }

    /// Handle a raw `wl_keyboard` key press while inline chat is active.
    pub fn handle_key_press(
        &mut self,
        keysym: Keysym,
        utf8: Option<&str>,
        modifiers: Modifiers,
    ) -> InlineChatAction {
        let Some(surface) = self.active_surface else {
            return InlineChatAction::Noop;
        };

        match keysym {
            Keysym::Escape => {
                self.close();
                InlineChatAction::Closed { surface }
            }
            Keysym::Return | Keysym::KP_Enter => {
                if !self.compose.preedit.is_empty() {
                    let leftover = std::mem::take(&mut self.compose.preedit);
                    self.compose.preedit_cursor = None;
                    let clean: String = leftover.chars().filter(|c| !c.is_control()).collect();
                    self.insert_str_at_cursor(&clean);
                }
                let submitted = self.compose.text.trim().to_string();
                self.close();
                if submitted.is_empty() {
                    InlineChatAction::Closed { surface }
                } else {
                    InlineChatAction::Submitted {
                        surface,
                        text: submitted,
                    }
                }
            }
            Keysym::BackSpace => {
                if !self.compose.preedit.is_empty() {
                    return InlineChatAction::Noop;
                }
                let cursor = self.compose.clamped_cursor_offset();
                if cursor == 0 {
                    return InlineChatAction::Noop;
                }
                let prev = self.compose.text[..cursor]
                    .char_indices()
                    .next_back()
                    .map_or(0, |(idx, _)| idx);
                self.compose.text.replace_range(prev..cursor, "");
                self.compose.cursor_offset = prev;
                InlineChatAction::Updated
            }
            Keysym::Delete => {
                if !self.compose.preedit.is_empty() {
                    return InlineChatAction::Noop;
                }
                let cursor = self.compose.clamped_cursor_offset();
                if cursor >= self.compose.text.len() {
                    return InlineChatAction::Noop;
                }
                let next = self.compose.text[cursor..]
                    .chars()
                    .next()
                    .map_or(cursor, |ch| cursor + ch.len_utf8());
                self.compose.text.replace_range(cursor..next, "");
                InlineChatAction::Updated
            }
            Keysym::Left => {
                if !self.compose.preedit.is_empty() {
                    return InlineChatAction::Noop;
                }
                let cursor = self.compose.clamped_cursor_offset();
                if cursor == 0 {
                    return InlineChatAction::Noop;
                }
                let prev = self.compose.text[..cursor]
                    .char_indices()
                    .next_back()
                    .map_or(0, |(idx, _)| idx);
                self.compose.cursor_offset = prev;
                InlineChatAction::Updated
            }
            Keysym::Right => {
                if !self.compose.preedit.is_empty() {
                    return InlineChatAction::Noop;
                }
                let cursor = self.compose.clamped_cursor_offset();
                if cursor >= self.compose.text.len() {
                    return InlineChatAction::Noop;
                }
                let next = self.compose.text[cursor..]
                    .chars()
                    .next()
                    .map_or(cursor, |ch| cursor + ch.len_utf8());
                self.compose.cursor_offset = next;
                InlineChatAction::Updated
            }
            Keysym::Home => {
                if !self.compose.preedit.is_empty() {
                    return InlineChatAction::Noop;
                }
                if self.compose.clamped_cursor_offset() == 0 {
                    InlineChatAction::Noop
                } else {
                    self.compose.cursor_offset = 0;
                    InlineChatAction::Updated
                }
            }
            Keysym::End => {
                if !self.compose.preedit.is_empty() {
                    return InlineChatAction::Noop;
                }
                let end = self.compose.text.len();
                if self.compose.clamped_cursor_offset() == end {
                    InlineChatAction::Noop
                } else {
                    self.compose.cursor_offset = end;
                    InlineChatAction::Updated
                }
            }
            _ => {
                if modifiers.ctrl || modifiers.alt || modifiers.logo {
                    return InlineChatAction::Noop;
                }
                let Some(raw) = utf8 else {
                    return InlineChatAction::Noop;
                };
                let printable: String = raw.chars().filter(|c| !c.is_control()).collect();
                if printable.is_empty() {
                    return InlineChatAction::Noop;
                }
                if self.insert_str_at_cursor(&printable) {
                    InlineChatAction::Updated
                } else {
                    InlineChatAction::Noop
                }
            }
        }
    }

    fn insert_str_at_cursor(&mut self, addition: &str) -> bool {
        if addition.is_empty() {
            return false;
        }
        let remaining = MAX_INLINE_CHAT_TEXT_BYTES.saturating_sub(self.compose.text.len());
        if remaining == 0 {
            return false;
        }
        let slice_end = clamp_utf8_backward(addition, remaining);
        let clipped = &addition[..slice_end];
        if clipped.is_empty() {
            return false;
        }

        let cursor = self.compose.clamped_cursor_offset();
        self.compose.text.insert_str(cursor, clipped);
        self.compose.cursor_offset = cursor + clipped.len();
        true
    }
}

/// Manages the Wayland `zwp_text_input_manager_v3` and seat `zwp_text_input_v3` protocol objects.
#[derive(Debug)]
pub(crate) struct WaylandTextInput {
    manager: Option<ZwpTextInputManagerV3>,
    seat: Option<WlSeat>,
    text_input: Option<ZwpTextInputV3>,
    entered_surface: Option<WlSurface>,
    commit_serial: u32,
    enabled: bool,
}

impl WaylandTextInput {
    pub(crate) fn new(manager: Option<ZwpTextInputManagerV3>) -> Self {
        Self {
            manager,
            seat: None,
            text_input: None,
            entered_surface: None,
            commit_serial: 0,
            enabled: false,
        }
    }

    #[inline]
    pub(crate) fn is_available(&self) -> bool {
        self.manager.is_some()
    }

    #[inline]
    pub(crate) fn commit_serial(&self) -> u32 {
        self.commit_serial
    }

    #[inline]
    pub(crate) fn owns_seat(&self, seat: &WlSeat) -> bool {
        self.seat.as_ref() == Some(seat)
    }

    pub(crate) fn ensure_for_seat<D>(&mut self, seat: &WlSeat, qh: &QueueHandle<D>)
    where
        D: Dispatch<ZwpTextInputV3, ()> + 'static,
    {
        if self.text_input.is_some() {
            return;
        }
        if let Some(manager) = &self.manager {
            self.seat = Some(seat.clone());
            self.text_input = Some(manager.get_text_input(seat, qh, ()));
            self.commit_serial = 0;
            self.enabled = false;
        }
    }

    pub(crate) fn release_seat_input(&mut self) {
        if let Some(ti) = self.text_input.take() {
            ti.destroy();
        }
        self.seat = None;
        self.entered_surface = None;
        self.commit_serial = 0;
        self.enabled = false;
    }

    pub(crate) fn on_enter(&mut self, surface: WlSurface) {
        self.entered_surface = Some(surface);
        // Per zwp_text_input_v3 spec: after an `enter` event, all previous state is invalidated.
        self.enabled = false;
    }

    pub(crate) fn on_leave(&mut self, surface: &WlSurface) -> bool {
        if self.entered_surface.as_ref() == Some(surface) {
            self.entered_surface = None;
            self.enabled = false;
            true
        } else {
            false
        }
    }

    #[inline]
    pub(crate) fn is_entered_on(&self, surface: &WlSurface) -> bool {
        self.entered_surface.as_ref() == Some(surface)
    }

    /// Enable and synchronize `zwp_text_input_v3` state if `target_surface` currently holds
    /// text-input focus on the seat.
    pub(crate) fn enable_or_sync(
        &mut self,
        target_surface: &WlSurface,
        logical_size: (u32, u32),
        compose: &InlineChatCompose,
        cause: ChangeCause,
    ) {
        if !self.is_entered_on(target_surface) {
            return;
        }
        let Some(ti) = &self.text_input else {
            return;
        };

        if !self.enabled {
            ti.enable();
            self.enabled = true;
        }

        ti.set_content_type(ContentHint::None, ContentPurpose::Normal);
        let rect = inline_chat_cursor_rect(logical_size.0, logical_size.1);
        ti.set_cursor_rectangle(rect.x, rect.y, rect.width, rect.height);

        let (surrounding, rel_cursor) = surrounding_text_window(
            &compose.text,
            compose.clamped_cursor_offset(),
            MAX_WAYLAND_SURROUNDING_TEXT_BYTES,
        );
        ti.set_text_change_cause(cause);
        ti.set_surrounding_text(surrounding.to_string(), rel_cursor, rel_cursor);
        ti.commit();
        self.commit_serial = self.commit_serial.wrapping_add(1);
    }

    /// Disable `zwp_text_input_v3` if currently enabled on a focused surface.
    pub(crate) fn disable(&mut self) {
        if !self.enabled {
            return;
        }
        if let Some(ti) = &self.text_input {
            if self.entered_surface.is_some() {
                ti.disable();
                ti.commit();
                self.commit_serial = self.commit_serial.wrapping_add(1);
            }
        }
        self.enabled = false;
    }
}

impl Drop for WaylandTextInput {
    fn drop(&mut self) {
        if let Some(ti) = self.text_input.take() {
            ti.destroy();
        }
        if let Some(mgr) = self.manager.take() {
            mgr.destroy();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fcitx5_chinese_ime_preedit_commit_and_submit_lifecycle() {
        let mut ctrl = InlineChatController::new();
        assert_eq!(ctrl.open(SurfaceId::Main), None);
        assert!(ctrl.is_active_on(SurfaceId::Main));

        // 1. User types Pinyin "ni'hao" in fcitx5 -> preedit_string + done
        ctrl.stage_preedit_string(Some("ni'hao".to_string()), 6, 6);
        let preedit_done = ctrl.apply_done();
        assert!(preedit_done.any_changed());
        assert!(!preedit_done.committed_changed);
        assert!(preedit_done.preedit_changed);
        assert!(!preedit_done.should_sync_surrounding_text(1, 1));
        assert_eq!(ctrl.compose().text, "");
        assert_eq!(ctrl.compose().preedit, "ni'hao");
        assert_eq!(ctrl.compose().preedit_cursor, Some(6));

        // 2. User selects candidate "你好" -> commit_string("你好") + empty preedit + done
        ctrl.stage_commit_string(Some("你好".to_string()));
        ctrl.stage_preedit_string(None, 0, 0);
        let commit_done = ctrl.apply_done();
        assert!(commit_done.any_changed());
        assert!(commit_done.committed_changed);
        assert!(commit_done.preedit_changed);
        assert!(commit_done.should_sync_surrounding_text(1, 1));
        assert!(!commit_done.should_sync_surrounding_text(0, 1));
        assert_eq!(ctrl.compose().text, "你好");
        assert_eq!(ctrl.compose().cursor_offset, "你好".len());
        assert!(ctrl.compose().preedit.is_empty());
        assert_eq!(ctrl.compose().preedit_cursor, None);

        // 3. User types ASCII "!" directly via wl_keyboard
        let act = ctrl.handle_key_press(Keysym::exclam, Some("!"), Modifiers::default());
        assert_eq!(act, InlineChatAction::Updated);
        assert_eq!(ctrl.compose().text, "你好!");

        // 4. User presses Return -> submits trimmed text and closes session
        let submit = ctrl.handle_key_press(Keysym::Return, Some("\r"), Modifiers::default());
        assert_eq!(
            submit,
            InlineChatAction::Submitted {
                surface: SurfaceId::Main,
                text: "你好!".to_string(),
            }
        );
        assert_eq!(ctrl.active_surface(), None);
    }

    #[test]
    fn utf8_multibyte_backspace_delete_cursor_navigation_and_surrounding_delete() {
        let mut ctrl = InlineChatController::new();
        ctrl.open(SurfaceId::VisitGuest);

        ctrl.stage_commit_string(Some("小黑猫🐾".to_string()));
        ctrl.apply_done();
        assert_eq!(ctrl.compose().text, "小黑猫🐾");

        // Move Left twice (past '🐾' 4 bytes and '猫' 3 bytes) -> cursor after "小黑" (6 bytes)
        assert_eq!(
            ctrl.handle_key_press(Keysym::Left, None, Modifiers::default()),
            InlineChatAction::Updated
        );
        assert_eq!(
            ctrl.handle_key_press(Keysym::Left, None, Modifiers::default()),
            InlineChatAction::Updated
        );
        assert_eq!(ctrl.compose().cursor_offset, "小黑".len());

        // BackSpace deletes '黑' cleanly on UTF-8 boundary
        assert_eq!(
            ctrl.handle_key_press(Keysym::BackSpace, None, Modifiers::default()),
            InlineChatAction::Updated
        );
        assert_eq!(ctrl.compose().text, "小猫🐾");
        assert_eq!(ctrl.compose().cursor_offset, "小".len());

        // Delete removes '猫' cleanly on UTF-8 boundary
        assert_eq!(
            ctrl.handle_key_press(Keysym::Delete, None, Modifiers::default()),
            InlineChatAction::Updated
        );
        assert_eq!(ctrl.compose().text, "小🐾");

        // IME delete_surrounding_text with non-boundary byte counts clamps safely without panic
        ctrl.stage_delete_surrounding_text(2, 2); // mid-char offsets around boundary
        ctrl.stage_commit_string(Some("布偶".to_string()));
        ctrl.apply_done();
        assert_eq!(ctrl.compose().text, "布偶");

        // Home & End navigation
        assert_eq!(
            ctrl.handle_key_press(Keysym::Home, None, Modifiers::default()),
            InlineChatAction::Updated
        );
        assert_eq!(ctrl.compose().cursor_offset, 0);
        assert_eq!(
            ctrl.handle_key_press(Keysym::End, None, Modifiers::default()),
            InlineChatAction::Updated
        );
        assert_eq!(ctrl.compose().cursor_offset, "布偶".len());

        // Escape cancels and closes
        assert_eq!(
            ctrl.handle_key_press(Keysym::Escape, None, Modifiers::default()),
            InlineChatAction::Closed {
                surface: SurfaceId::VisitGuest
            }
        );
        assert_eq!(ctrl.active_surface(), None);
    }

    #[test]
    fn switching_active_surface_and_surrounding_text_window_respect_limits() {
        let mut ctrl = InlineChatController::new();
        assert_eq!(ctrl.open(SurfaceId::Main), None);
        // Opening on VisitGuest reports Main as previously open surface
        assert_eq!(ctrl.open(SurfaceId::VisitGuest), Some(SurfaceId::Main));
        assert!(ctrl.is_active_on(SurfaceId::VisitGuest));

        let long_cjk = "喵".repeat(2000); // 6000 bytes > 3800 byte cap
        let cursor = 3000; // byte boundary (1000 * 3)
        let (window, rel_cursor) =
            surrounding_text_window(&long_cjk, cursor, MAX_WAYLAND_SURROUNDING_TEXT_BYTES);
        assert!(window.len() <= MAX_WAYLAND_SURROUNDING_TEXT_BYTES);
        assert!(window.is_char_boundary(rel_cursor as usize));

        let rect = inline_chat_cursor_rect(315, 330);
        assert_eq!(rect, LogicalRect::new(20, 282, 275, 28));
    }

    #[test]
    fn done_outcome_prevents_feedback_loop_on_empty_ack_and_pure_preedit_updates() {
        let mut ctrl = InlineChatController::new();
        ctrl.open(SurfaceId::Main);

        // 1. Empty Done ack right after initial enable/commit -> neither changed, never re-commits!
        let empty_done = ctrl.apply_done();
        assert_eq!(
            empty_done,
            ImeDoneOutcome {
                committed_changed: false,
                preedit_changed: false,
            }
        );
        assert!(!empty_done.any_changed());
        assert!(!empty_done.should_sync_surrounding_text(1, 1));

        // 2. Pure PreeditString Done -> preedit_changed only, never calls set_surrounding_text/commit!
        ctrl.stage_preedit_string(Some("miao".to_string()), 4, 4);
        let preedit_only = ctrl.apply_done();
        assert_eq!(
            preedit_only,
            ImeDoneOutcome {
                committed_changed: false,
                preedit_changed: true,
            }
        );
        assert!(preedit_only.any_changed());
        assert!(!preedit_only.should_sync_surrounding_text(1, 1));

        // 3. Clearing preedit without committing text -> preedit_changed only, no surrounding sync!
        let clear_preedit = ctrl.apply_done();
        assert_eq!(
            clear_preedit,
            ImeDoneOutcome {
                committed_changed: false,
                preedit_changed: true,
            }
        );
        assert!(!clear_preedit.should_sync_surrounding_text(1, 1));

        // 4. CommitString Done -> committed_changed is true, requests surrounding-text sync on matching serial!
        ctrl.stage_commit_string(Some("喵~".to_string()));
        let committed = ctrl.apply_done();
        assert!(committed.committed_changed);
        assert!(committed.should_sync_surrounding_text(2, 2));
        assert!(!committed.should_sync_surrounding_text(1, 2));
    }
}
