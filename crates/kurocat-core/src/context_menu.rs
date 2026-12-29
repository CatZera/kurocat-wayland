//! Renderer-agnostic **Pet Context Menu** model, inline accordion expansion,
//! and keyboard/pointer selection state for Main and Guest pets (ADR 0011).

use serde::{Deserialize, Serialize};

use crate::animation::PetExpression;
use crate::breeds::{all_breeds, canonical_breed_id, Rgba};
use crate::ipc::{DaemonSnapshot, PanelTabTarget, VisitSessionPhase};
use crate::profile::RenderMode;
use crate::state::{CompanionProp, GuestDockMode};

/// Which desktop pet surface owns the active **Pet Context Menu**.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ContextMenuTarget {
    #[default]
    Main,
    Guest,
}

/// Inline expandable multi-choice accordion categories inside the single `xdg_popup` surface
/// (zero nested child `xdg_popup`s).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextMenuSection {
    Breed,
    Expression,
    CompanionProp,
    DockMode,
}

/// Semantic shortcut action triggered from a **Pet Context Menu** row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", content = "value", rename_all = "snake_case")]
pub enum ContextMenuAction {
    OpenPanelTab(PanelTabTarget),
    SetRenderMode(RenderMode),
    ToggleSection(ContextMenuSection),
    SetBreed(String),
    SetExpression(PetExpression),
    SetPaused(bool),
    SetSoundMuted(bool),
    SetClickThroughLocked(bool),
    HidePet,
    ResetPosition,
    Quit,
    PetGuest,
    SetCompanionProp(CompanionProp),
    SetDockMode(GuestDockMode),
    SetGuestTypingFeedback(bool),
    DisconnectVisit,
}

impl ContextMenuAction {
    /// Returns `true` when activating this action should execute and dismiss the popup,
    /// or `false` when it toggles an inline accordion section inside the open popup.
    #[inline]
    pub const fn dismisses_menu(&self) -> bool {
        !matches!(self, Self::ToggleSection(_))
    }
}

/// Logical keyboard navigation input delivered to an open **Pet Context Menu**.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextMenuKey {
    Up,
    Down,
    Activate,
    Escape,
}

/// Visual tone for a selectable menu row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ContextMenuRowTone {
    #[default]
    Normal,
    Danger,
}

/// Projected selectable row in a **Pet Context Menu**.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextMenuItem {
    pub label: String,
    pub badge: Option<String>,
    pub checked: Option<bool>,
    pub chevron_expanded: Option<bool>,
    pub indented: bool,
    pub swatch_rgba: Option<Rgba>,
    pub tone: ContextMenuRowTone,
    pub action: ContextMenuAction,
}

/// Projected entry in a **Pet Context Menu** (`Item` or horizontal `Separator`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextMenuEntry {
    Item(ContextMenuItem),
    Separator,
}

impl ContextMenuEntry {
    /// Returns `true` when this entry is a selectable [`ContextMenuItem`].
    #[inline]
    pub const fn is_item(&self) -> bool {
        matches!(self, Self::Item(_))
    }

    /// Borrow the inner [`ContextMenuItem`] if this is an `Item`.
    #[inline]
    pub const fn as_item(&self) -> Option<&ContextMenuItem> {
        match self {
            Self::Item(item) => Some(item),
            Self::Separator => None,
        }
    }
}

/// Result of clicking or activating a selectable entry in [`ContextMenuState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextMenuActivation {
    /// Inline accordion section expanded or collapsed in-place; resize/reposition and redraw popup.
    SectionToggled(ContextMenuSection),
    /// Execute the selected shortcut action and dismiss the popup.
    ExecuteAndClose(ContextMenuAction),
}

/// Result of delivering a [`ContextMenuKey`] to [`ContextMenuState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextMenuKeyOutcome {
    Noop,
    FocusMoved,
    SectionToggled(ContextMenuSection),
    ExecuteAndClose(ContextMenuAction),
    Dismiss,
}

/// Live **Pet Context Menu** projection and interaction controller for Main and Guest pets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextMenuState {
    pub target: ContextMenuTarget,
    pub expanded_section: Option<ContextMenuSection>,
    pub hovered_entry: Option<usize>,
    pub focused_entry: Option<usize>,
    entries: Vec<ContextMenuEntry>,
}

impl ContextMenuState {
    /// Construct a fresh **Pet Context Menu** projected from `snapshot` for `target`.
    pub fn new(target: ContextMenuTarget, snapshot: &DaemonSnapshot) -> Self {
        let entries = build_menu_entries(target, None, snapshot);
        Self {
            target,
            expanded_section: None,
            hovered_entry: None,
            focused_entry: None,
            entries,
        }
    }

    /// Projected list of menu entries (`Item`s and `Separator`s).
    #[inline]
    pub fn entries(&self) -> &[ContextMenuEntry] {
        &self.entries
    }

    /// Currently highlighted entry index (`hovered_entry` takes visual precedence over `focused_entry`).
    #[inline]
    pub fn highlighted_entry(&self) -> Option<usize> {
        self.hovered_entry.or(self.focused_entry)
    }

    /// Re-project entries against an updated [`DaemonSnapshot`] while preserving accordion & focus state.
    pub fn sync_snapshot(&mut self, snapshot: &DaemonSnapshot) {
        self.entries = build_menu_entries(self.target, self.expanded_section, snapshot);
        if self
            .hovered_entry
            .is_some_and(|idx| !self.is_valid_item_index(idx))
        {
            self.hovered_entry = None;
        }
        if self
            .focused_entry
            .is_some_and(|idx| !self.is_valid_item_index(idx))
        {
            self.focused_entry = self.first_item_index();
        }
    }

    /// Update pointer-hovered entry index (`None` if out-of-bounds or on a `Separator`).
    ///
    /// Returns `true` if the visual highlight state changed.
    pub fn set_hovered_entry(&mut self, entry_idx: Option<usize>) -> bool {
        let valid = entry_idx.filter(|&idx| self.is_valid_item_index(idx));
        let prev = (self.hovered_entry, self.focused_entry);
        self.hovered_entry = valid;
        if let Some(idx) = valid {
            self.focused_entry = Some(idx);
        }
        (self.hovered_entry, self.focused_entry) != prev
    }

    /// Clear pointer hover when the cursor leaves the popup surface.
    ///
    /// Returns `true` if `hovered_entry` was previously `Some`.
    pub fn clear_hover(&mut self) -> bool {
        self.hovered_entry.take().is_some()
    }

    /// Toggle an inline accordion section (`at most one expanded section at a time`),
    /// rebuilding `entries` and keeping keyboard focus anchored on the toggled section header.
    pub fn toggle_section(&mut self, section: ContextMenuSection, snapshot: &DaemonSnapshot) {
        if !section_belongs_to_target(section, self.target) {
            return;
        }
        self.expanded_section = if self.expanded_section == Some(section) {
            None
        } else {
            Some(section)
        };
        self.entries = build_menu_entries(self.target, self.expanded_section, snapshot);
        self.hovered_entry = None;
        self.focused_entry = self.find_section_header_index(section);
    }

    /// Move keyboard focus by `delta` (`-1` for `Up`, `+1` for `Down`) across selectable `Item`
    /// rows, skipping `Separator`s and wrapping cleanly at the top/bottom.
    ///
    /// Returns `true` if focus or highlight changed.
    pub fn move_focus(&mut self, delta: isize) -> bool {
        let item_indices: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| e.is_item().then_some(i))
            .collect();
        if item_indices.is_empty() || delta == 0 {
            return false;
        }

        let prev = (self.hovered_entry, self.focused_entry);
        let anchor = self.focused_entry.or(self.hovered_entry);
        let next_idx = match anchor.and_then(|cur| item_indices.iter().position(|&i| i == cur)) {
            Some(pos) => {
                let len = item_indices.len() as isize;
                let wrapped = (pos as isize + delta).rem_euclid(len) as usize;
                item_indices[wrapped]
            }
            None => {
                if delta > 0 {
                    item_indices[0]
                } else {
                    *item_indices.last().expect("non-empty item_indices")
                }
            }
        };

        self.hovered_entry = None;
        self.focused_entry = Some(next_idx);
        (self.hovered_entry, self.focused_entry) != prev
    }

    /// Activate `entry_idx` (from pointer click or keyboard `Enter`/`Space`).
    pub fn activate_entry(
        &mut self,
        entry_idx: usize,
        snapshot: &DaemonSnapshot,
    ) -> Option<ContextMenuActivation> {
        let action = self.entries.get(entry_idx)?.as_item()?.action.clone();
        match action {
            ContextMenuAction::ToggleSection(section) => {
                self.toggle_section(section, snapshot);
                Some(ContextMenuActivation::SectionToggled(section))
            }
            other => Some(ContextMenuActivation::ExecuteAndClose(other)),
        }
    }

    /// Process a keyboard navigation key (`Up` / `Down` / `Activate` / `Escape`).
    pub fn handle_key(
        &mut self,
        key: ContextMenuKey,
        snapshot: &DaemonSnapshot,
    ) -> ContextMenuKeyOutcome {
        match key {
            ContextMenuKey::Up => {
                if self.move_focus(-1) {
                    ContextMenuKeyOutcome::FocusMoved
                } else {
                    ContextMenuKeyOutcome::Noop
                }
            }
            ContextMenuKey::Down => {
                if self.move_focus(1) {
                    ContextMenuKeyOutcome::FocusMoved
                } else {
                    ContextMenuKeyOutcome::Noop
                }
            }
            ContextMenuKey::Activate => {
                let Some(idx) = self.focused_entry.or(self.hovered_entry) else {
                    return ContextMenuKeyOutcome::Noop;
                };
                match self.activate_entry(idx, snapshot) {
                    Some(ContextMenuActivation::SectionToggled(sec)) => {
                        ContextMenuKeyOutcome::SectionToggled(sec)
                    }
                    Some(ContextMenuActivation::ExecuteAndClose(act)) => {
                        ContextMenuKeyOutcome::ExecuteAndClose(act)
                    }
                    None => ContextMenuKeyOutcome::Noop,
                }
            }
            ContextMenuKey::Escape => ContextMenuKeyOutcome::Dismiss,
        }
    }

    #[inline]
    fn is_valid_item_index(&self, idx: usize) -> bool {
        self.entries.get(idx).is_some_and(ContextMenuEntry::is_item)
    }

    fn first_item_index(&self) -> Option<usize> {
        self.entries.iter().position(ContextMenuEntry::is_item)
    }

    fn find_section_header_index(&self, section: ContextMenuSection) -> Option<usize> {
        self.entries.iter().position(|entry| {
            entry
                .as_item()
                .is_some_and(|item| item.action == ContextMenuAction::ToggleSection(section))
        })
    }
}

#[inline]
const fn section_belongs_to_target(section: ContextMenuSection, target: ContextMenuTarget) -> bool {
    matches!(
        (target, section),
        (
            ContextMenuTarget::Main,
            ContextMenuSection::Breed | ContextMenuSection::Expression
        ) | (
            ContextMenuTarget::Guest,
            ContextMenuSection::CompanionProp | ContextMenuSection::DockMode
        )
    )
}

fn plain_item(label: impl Into<String>, action: ContextMenuAction) -> ContextMenuEntry {
    ContextMenuEntry::Item(ContextMenuItem {
        label: label.into(),
        badge: None,
        checked: None,
        chevron_expanded: None,
        indented: false,
        swatch_rgba: None,
        tone: ContextMenuRowTone::Normal,
        action,
    })
}

fn check_item(
    label: impl Into<String>,
    checked: bool,
    action: ContextMenuAction,
) -> ContextMenuEntry {
    ContextMenuEntry::Item(ContextMenuItem {
        label: label.into(),
        badge: None,
        checked: Some(checked),
        chevron_expanded: None,
        indented: false,
        swatch_rgba: None,
        tone: ContextMenuRowTone::Normal,
        action,
    })
}

fn section_header_item(
    label: impl Into<String>,
    section: ContextMenuSection,
    expanded: Option<ContextMenuSection>,
) -> ContextMenuEntry {
    ContextMenuEntry::Item(ContextMenuItem {
        label: label.into(),
        badge: None,
        checked: None,
        chevron_expanded: Some(expanded == Some(section)),
        indented: false,
        swatch_rgba: None,
        tone: ContextMenuRowTone::Normal,
        action: ContextMenuAction::ToggleSection(section),
    })
}

fn danger_item(label: impl Into<String>, action: ContextMenuAction) -> ContextMenuEntry {
    ContextMenuEntry::Item(ContextMenuItem {
        label: label.into(),
        badge: None,
        checked: None,
        chevron_expanded: None,
        indented: false,
        swatch_rgba: None,
        tone: ContextMenuRowTone::Danger,
        action,
    })
}

fn build_menu_entries(
    target: ContextMenuTarget,
    expanded: Option<ContextMenuSection>,
    snapshot: &DaemonSnapshot,
) -> Vec<ContextMenuEntry> {
    match target {
        ContextMenuTarget::Main => build_main_entries(expanded, snapshot),
        ContextMenuTarget::Guest => build_guest_entries(expanded, snapshot),
    }
}

fn build_main_entries(
    expanded: Option<ContextMenuSection>,
    snapshot: &DaemonSnapshot,
) -> Vec<ContextMenuEntry> {
    let mut entries = Vec::with_capacity(24);

    entries.push(plain_item(
        "打开设置 · Open Settings",
        ContextMenuAction::OpenPanelTab(PanelTabTarget::Settings),
    ));
    entries.push(plain_item(
        "打开装扮 · Open Wardrobe",
        ContextMenuAction::OpenPanelTab(PanelTabTarget::Wardrobe),
    ));
    entries.push(plain_item(
        "打开串门 · Open Visit",
        ContextMenuAction::OpenPanelTab(PanelTabTarget::Visit),
    ));
    entries.push(ContextMenuEntry::Separator);

    let (toggle_render_label, active_badge, next_render_mode) =
        if snapshot.active_render_mode == RenderMode::ThreeD {
            ("切换至 2D · Switch to 2D", "3D", RenderMode::TwoD)
        } else {
            ("切换至 3D · Switch to 3D", "2D", RenderMode::ThreeD)
        };
    entries.push(ContextMenuEntry::Item(ContextMenuItem {
        label: toggle_render_label.to_string(),
        badge: Some(active_badge.to_string()),
        checked: None,
        chevron_expanded: None,
        indented: false,
        swatch_rgba: None,
        tone: ContextMenuRowTone::Normal,
        action: ContextMenuAction::SetRenderMode(next_render_mode),
    }));

    entries.push(section_header_item(
        "选择花色 · Breed",
        ContextMenuSection::Breed,
        expanded,
    ));
    if expanded == Some(ContextMenuSection::Breed) {
        let active_breed = canonical_breed_id(&snapshot.settings.cat_breed);
        for breed in all_breeds() {
            entries.push(ContextMenuEntry::Item(ContextMenuItem {
                label: format!("{} · {}", breed.name_zh, breed.name_en),
                badge: None,
                checked: Some(active_breed == breed.id),
                chevron_expanded: None,
                indented: true,
                swatch_rgba: Some(breed.collar_accent),
                tone: ContextMenuRowTone::Normal,
                action: ContextMenuAction::SetBreed(breed.id.to_string()),
            }));
        }
    }

    entries.push(section_header_item(
        "快捷表情 · Expression",
        ContextMenuSection::Expression,
        expanded,
    ));
    if expanded == Some(ContextMenuSection::Expression) {
        for expr in PetExpression::ALL {
            entries.push(ContextMenuEntry::Item(ContextMenuItem {
                label: format!("{} · {}", expr.name_zh(), expr.name_en()),
                badge: None,
                checked: Some(snapshot.active_expression == expr),
                chevron_expanded: None,
                indented: true,
                swatch_rgba: None,
                tone: ContextMenuRowTone::Normal,
                action: ContextMenuAction::SetExpression(expr),
            }));
        }
    }

    entries.push(ContextMenuEntry::Separator);

    entries.push(check_item(
        "暂停输入 · Pause Input",
        snapshot.paused,
        ContextMenuAction::SetPaused(!snapshot.paused),
    ));
    entries.push(check_item(
        "静音音效 · Mute Audio",
        snapshot.settings.sound_muted,
        ContextMenuAction::SetSoundMuted(!snapshot.settings.sound_muted),
    ));
    entries.push(check_item(
        "穿透锁定 · Click-Through Lock",
        snapshot.settings.click_through_locked,
        ContextMenuAction::SetClickThroughLocked(!snapshot.settings.click_through_locked),
    ));
    entries.push(plain_item(
        "隐藏桌宠 · Hide Pet",
        ContextMenuAction::HidePet,
    ));

    entries.push(ContextMenuEntry::Separator);

    entries.push(plain_item(
        "重置位置 · Reset Position",
        ContextMenuAction::ResetPosition,
    ));
    entries.push(danger_item("退出 · Quit", ContextMenuAction::Quit));

    entries
}

fn build_guest_entries(
    expanded: Option<ContextMenuSection>,
    snapshot: &DaemonSnapshot,
) -> Vec<ContextMenuEntry> {
    let mut entries = Vec::with_capacity(18);

    entries.push(plain_item(
        "摸摸访客 · Pet Guest",
        ContextMenuAction::PetGuest,
    ));

    entries.push(section_header_item(
        "陪伴道具 · Prop",
        ContextMenuSection::CompanionProp,
        expanded,
    ));
    if expanded == Some(ContextMenuSection::CompanionProp) {
        let active_prop = if snapshot.visit.phase == VisitSessionPhase::Visiting
            || snapshot.visit.active_guest_uid.is_some()
        {
            snapshot.visit.guest_prop
        } else {
            snapshot.visit.my_prop
        };
        for prop in CompanionProp::ALL {
            entries.push(ContextMenuEntry::Item(ContextMenuItem {
                label: format!("{} · {}", prop.name_zh(), prop.name_en()),
                badge: None,
                checked: Some(active_prop == prop),
                chevron_expanded: None,
                indented: true,
                swatch_rgba: None,
                tone: ContextMenuRowTone::Normal,
                action: ContextMenuAction::SetCompanionProp(prop),
            }));
        }
    }

    entries.push(section_header_item(
        "停靠模式 · Dock",
        ContextMenuSection::DockMode,
        expanded,
    ));
    if expanded == Some(ContextMenuSection::DockMode) {
        for mode in GuestDockMode::ALL {
            entries.push(ContextMenuEntry::Item(ContextMenuItem {
                label: format!("{} · {}", mode.name_zh(), mode.name_en()),
                badge: None,
                checked: Some(snapshot.visit.dock_mode == mode),
                chevron_expanded: None,
                indented: true,
                swatch_rgba: None,
                tone: ContextMenuRowTone::Normal,
                action: ContextMenuAction::SetDockMode(mode),
            }));
        }
    }

    entries.push(check_item(
        "访客打字提示 · Guest Typing",
        snapshot.settings.visit_guest_show_typing,
        ContextMenuAction::SetGuestTypingFeedback(!snapshot.settings.visit_guest_show_typing),
    ));

    entries.push(ContextMenuEntry::Separator);

    entries.push(plain_item(
        "打开串门面板 · Open Visit",
        ContextMenuAction::OpenPanelTab(PanelTabTarget::Visit),
    ));
    entries.push(danger_item(
        "结束串门 · Disconnect Visit",
        ContextMenuAction::DisconnectVisit,
    ));

    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_menu_projects_all_items_checkmarks_and_single_expanded_accordion() {
        let mut snap = DaemonSnapshot::default();
        snap.settings.cat_breed = "ragdoll".to_string();
        snap.active_expression = PetExpression::Happy;
        snap.active_render_mode = RenderMode::ThreeD;
        snap.paused = true;
        snap.settings.sound_muted = true;

        let mut menu = ContextMenuState::new(ContextMenuTarget::Main, &snap);
        // Collapsed Main menu has 12 selectable items + 3 separators = 15 entries
        assert_eq!(menu.entries().len(), 15);
        assert_eq!(menu.entries().iter().filter(|e| e.is_item()).count(), 12);

        // Verify 3D -> 2D toggle row reflects active mode 3D and targets 2D
        let toggle_row = menu.entries()[4].as_item().expect("render mode item");
        assert!(toggle_row.label.contains("Switch to 2D"));
        assert_eq!(toggle_row.badge.as_deref(), Some("3D"));
        assert_eq!(
            toggle_row.action,
            ContextMenuAction::SetRenderMode(RenderMode::TwoD)
        );

        // Expand Breed picker (+8 breeds -> 23 entries)
        menu.toggle_section(ContextMenuSection::Breed, &snap);
        assert_eq!(menu.expanded_section, Some(ContextMenuSection::Breed));
        assert_eq!(menu.entries().len(), 23);
        let ragdoll_item = menu
            .entries()
            .iter()
            .filter_map(ContextMenuEntry::as_item)
            .find(|i| i.action == ContextMenuAction::SetBreed("ragdoll".to_string()))
            .expect("ragdoll row");
        assert_eq!(ragdoll_item.checked, Some(true));
        assert!(ragdoll_item.indented);

        // Expanding Expression automatically collapses Breed (+8 expressions -> 23 entries)
        menu.toggle_section(ContextMenuSection::Expression, &snap);
        assert_eq!(menu.expanded_section, Some(ContextMenuSection::Expression));
        assert_eq!(menu.entries().len(), 23);
        let happy_item = menu
            .entries()
            .iter()
            .filter_map(ContextMenuEntry::as_item)
            .find(|i| i.action == ContextMenuAction::SetExpression(PetExpression::Happy))
            .expect("happy row");
        assert_eq!(happy_item.checked, Some(true));

        // Toggling Expression again collapses back to 15 entries
        menu.toggle_section(ContextMenuSection::Expression, &snap);
        assert_eq!(menu.expanded_section, None);
        assert_eq!(menu.entries().len(), 15);
    }

    #[test]
    fn guest_menu_projects_6_props_7_dock_modes_and_keyboard_navigation_skips_separators() {
        let mut snap = DaemonSnapshot::default();
        snap.visit.phase = VisitSessionPhase::Visiting;
        snap.visit.active_guest_uid = Some("KC-7K9M3P2".to_string());
        snap.visit.guest_prop = CompanionProp::Cafe;
        snap.visit.dock_mode = GuestDockMode::CoType;
        snap.settings.visit_guest_show_typing = false;

        let mut menu = ContextMenuState::new(ContextMenuTarget::Guest, &snap);
        // Collapsed Guest menu has 6 selectable items + 1 separator = 7 entries
        assert_eq!(menu.entries().len(), 7);

        // Down starts on item 0 (Pet Guest), Up wraps to last item (6: Disconnect Visit)
        assert_eq!(
            menu.handle_key(ContextMenuKey::Down, &snap),
            ContextMenuKeyOutcome::FocusMoved
        );
        assert_eq!(menu.focused_entry, Some(0));
        assert_eq!(
            menu.handle_key(ContextMenuKey::Up, &snap),
            ContextMenuKeyOutcome::FocusMoved
        );
        assert_eq!(menu.focused_entry, Some(6));

        // Step Up across Separator (entry 4 is Separator, so 6 -> 5 -> 3!)
        let _ = menu.handle_key(ContextMenuKey::Up, &snap);
        assert_eq!(menu.focused_entry, Some(5));
        let _ = menu.handle_key(ContextMenuKey::Up, &snap);
        assert_eq!(menu.focused_entry, Some(3));

        // Navigate to CompanionProp header (entry 1) and press Activate to expand 6 props inline
        let _ = menu.handle_key(ContextMenuKey::Up, &snap); // 2 (Dock)
        let _ = menu.handle_key(ContextMenuKey::Up, &snap); // 1 (Prop)
        assert_eq!(menu.focused_entry, Some(1));
        assert_eq!(
            menu.handle_key(ContextMenuKey::Activate, &snap),
            ContextMenuKeyOutcome::SectionToggled(ContextMenuSection::CompanionProp)
        );
        assert_eq!(menu.entries().len(), 13); // 7 + 6 props
        let cafe_row = menu
            .entries()
            .iter()
            .filter_map(ContextMenuEntry::as_item)
            .find(|i| i.action == ContextMenuAction::SetCompanionProp(CompanionProp::Cafe))
            .expect("cafe prop row");
        assert_eq!(cafe_row.checked, Some(true));

        // Expand DockMode (+7 dock modes -> 14 entries)
        menu.toggle_section(ContextMenuSection::DockMode, &snap);
        assert_eq!(menu.entries().len(), 14); // 7 + 7 dock modes
        let cotype_row = menu
            .entries()
            .iter()
            .filter_map(ContextMenuEntry::as_item)
            .find(|i| i.action == ContextMenuAction::SetDockMode(GuestDockMode::CoType))
            .expect("co-type dock row");
        assert_eq!(cotype_row.checked, Some(true));

        assert_eq!(
            menu.handle_key(ContextMenuKey::Escape, &snap),
            ContextMenuKeyOutcome::Dismiss
        );
    }
}
