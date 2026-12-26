//! Pure-Rust D-Bus StatusNotifierItem system tray (`ksni`, zero `libayatana-appindicator` / GTK).
//!
//! Renders a crisp supersampled cat silhouette icon in StatusNotifierItem ARGB32 network byte
//! order (`[A, R, G, B]`), exposes live toggle/action menu items, and degrades gracefully
//! without failing startup when no D-Bus session bus or `StatusNotifierWatcher` is running.

use std::sync::Arc;

use ksni::menu::{CheckmarkItem, StandardItem, SubMenu};
use ksni::{Category, Handle, Icon, MenuItem, OfflineReason, Status, ToolTip, Tray, TrayMethods};
use kurocat_core::ipc::{DaemonSnapshot, VisitConnectionState, VisitSessionPhase};
use kurocat_core::{
    all_breeds, breed_palette, canonical_breed_id, next_breed_id, BreedPalette, PetExpression,
};

/// User action dispatched from the StatusNotifierItem tray menu or primary tray click.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrayAction {
    OpenPanel,
    TogglePetVisible,
    ToggleMuted,
    TogglePaused,
    ToggleClickThroughLock,
    ToggleAlwaysOnTop,
    CycleBreed,
    SetBreed(&'static str),
    CycleExpression,
    SetExpression(PetExpression),
    ResetPosition,
    Quit,
}

/// Compact state projection synchronized from the daemon onto the tray icon and menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayState {
    pub breed_id: String,
    pub pet_visible: bool,
    pub sound_muted: bool,
    pub expression: PetExpression,
    pub paused: bool,
    pub click_through_locked: bool,
    pub always_on_top: bool,
    pub visit_online: bool,
    pub active_guest_nick: Option<String>,
}

impl Default for TrayState {
    fn default() -> Self {
        Self {
            breed_id: "black".to_string(),
            pet_visible: true,
            sound_muted: false,
            expression: PetExpression::Neutral,
            paused: false,
            click_through_locked: false,
            always_on_top: true,
            visit_online: false,
            active_guest_nick: None,
        }
    }
}

impl TrayState {
    /// Project live tray state from a [`DaemonSnapshot`].
    pub fn from_snapshot(snapshot: &DaemonSnapshot) -> Self {
        let active_guest_nick = if snapshot.visit.phase == VisitSessionPhase::Visiting
            || snapshot.visit.active_guest_uid.is_some()
        {
            snapshot
                .visit
                .active_guest_nick
                .clone()
                .or_else(|| snapshot.visit.active_guest_uid.clone())
        } else {
            None
        };

        Self {
            breed_id: snapshot.settings.cat_breed.clone(),
            pet_visible: snapshot.pet_visible,
            sound_muted: snapshot.settings.sound_muted,
            expression: snapshot.active_expression,
            paused: snapshot.paused,
            click_through_locked: snapshot.settings.click_through_locked,
            always_on_top: snapshot.settings.always_on_top,
            visit_online: snapshot.visit.connection == VisitConnectionState::Online,
            active_guest_nick,
        }
    }
}

/// Convert straight RGBA8 (`[R, G, B, A]`) pixel bytes into StatusNotifierItem `icon_pixmap`
/// ARGB32 network byte order (`[A, R, G, B]`, big-endian `0xAARRGGBB`).
pub fn rgba_to_sni_argb32_be(rgba: &[u8]) -> Vec<u8> {
    let clean_len = rgba.len() & !3;
    let mut argb = Vec::with_capacity(clean_len);
    for px in rgba[..clean_len].chunks_exact(4) {
        argb.push(px[3]); // A
        argb.push(px[0]); // R
        argb.push(px[1]); // G
        argb.push(px[2]); // B
    }
    argb
}

#[inline]
fn point_in_triangle(px: f32, py: f32, a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> bool {
    let d1 = (px - b.0) * (a.1 - b.1) - (a.0 - b.0) * (py - b.1);
    let d2 = (px - c.0) * (b.1 - c.1) - (b.0 - c.0) * (py - c.1);
    let d3 = (px - a.0) * (c.1 - a.1) - (c.0 - a.0) * (py - a.1);
    let has_neg = (d1 < 0.0) || (d2 < 0.0) || (d3 < 0.0);
    let has_pos = (d1 > 0.0) || (d2 > 0.0) || (d3 > 0.0);
    !(has_neg && has_pos)
}

#[inline]
fn sample_cat_icon_subpixel(nx: f32, ny: f32, pal: &BreedPalette, paused: bool) -> Option<[u8; 3]> {
    // Normalized [0.0, 1.0] x [0.0, 1.0] canvas coordinates
    // Left & right pointed ears (outer + inner pink triangles)
    let left_ear_outer = point_in_triangle(nx, ny, (0.14, 0.44), (0.20, 0.10), (0.43, 0.27));
    let right_ear_outer = point_in_triangle(nx, ny, (0.86, 0.44), (0.80, 0.10), (0.57, 0.27));
    let left_ear_inner = point_in_triangle(nx, ny, (0.20, 0.39), (0.23, 0.17), (0.37, 0.28));
    let right_ear_inner = point_in_triangle(nx, ny, (0.80, 0.39), (0.77, 0.17), (0.63, 0.28));

    // Plump cat head ellipse centered at (0.50, 0.56)
    let hx = (nx - 0.50) / 0.36;
    let hy = (ny - 0.56) / 0.31;
    let head_dist_sq = hx * hx + hy * hy;
    let in_head_outer = head_dist_sq <= 1.0;

    // Collar band + golden/breed accent bell at chin
    let cx = (nx - 0.50) / 0.22;
    let cy = (ny - 0.85) / 0.055;
    let in_collar = cx * cx + cy * cy <= 1.0;
    let bell_dist_sq = (nx - 0.50).powi(2) + (ny - 0.87).powi(2);
    let in_bell = bell_dist_sq <= 0.048 * 0.048;

    if !in_head_outer && !left_ear_outer && !right_ear_outer && !in_collar && !in_bell {
        return None;
    }

    // Features inside head
    if in_bell {
        return Some([
            pal.collar_accent[0],
            pal.collar_accent[1],
            pal.collar_accent[2],
        ]);
    }

    if in_head_outer {
        // Nose triangle at center-lower face
        if point_in_triangle(nx, ny, (0.455, 0.61), (0.545, 0.61), (0.50, 0.665)) {
            return Some([
                pal.nose_paw_pads[0],
                pal.nose_paw_pads[1],
                pal.nose_paw_pads[2],
            ]);
        }

        // Eyes (open gleaming eyes when active; peaceful sleeping arcs when paused)
        for eye_cx in [0.365_f32, 0.635_f32] {
            if paused {
                let dx = (nx - eye_cx).abs();
                let arc_y = 0.535 + (nx - eye_cx).powi(2) * 1.4;
                if dx <= 0.075 && (ny - arc_y).abs() <= 0.022 {
                    return Some([pal.eyes[0], pal.eyes[1], pal.eyes[2]]);
                }
            } else {
                let ex = (nx - eye_cx) / 0.072;
                let ey = (ny - 0.53) / 0.082;
                if ex * ex + ey * ey <= 1.0 {
                    // Tiny white specular catchlight
                    let hl_x = nx - (eye_cx - 0.022);
                    let hl_y = ny - 0.505;
                    if hl_x * hl_x + hl_y * hl_y <= 0.022 * 0.022 {
                        return Some([255, 255, 255]);
                    }
                    return Some([pal.eyes[0], pal.eyes[1], pal.eyes[2]]);
                }
            }
        }

        // Soft muzzle patch for two-tone breeds (tuxedo / ragdoll / calico / bicolor)
        let mx = (nx - 0.50) / 0.16;
        let my = (ny - 0.66) / 0.11;
        if pal.fur_secondary != pal.fur_primary && mx * mx + my * my <= 1.0 && ny >= 0.60 {
            return Some([
                pal.fur_secondary[0],
                pal.fur_secondary[1],
                pal.fur_secondary[2],
            ]);
        }

        // Crisp outer rim outline so dark cats pop on dark bars and light cats pop on light bars
        if head_dist_sq >= 0.84 {
            let rim = brighten_outline(pal.outline);
            return Some(rim);
        }

        return Some([pal.fur_primary[0], pal.fur_primary[1], pal.fur_primary[2]]);
    }

    if in_collar {
        return Some([
            pal.collar_accent[0],
            pal.collar_accent[1],
            pal.collar_accent[2],
        ]);
    }

    if left_ear_inner || right_ear_inner {
        return Some([pal.inner_ear[0], pal.inner_ear[1], pal.inner_ear[2]]);
    }

    Some([pal.fur_primary[0], pal.fur_primary[1], pal.fur_primary[2]])
}

#[inline]
fn brighten_outline(outline: [u8; 4]) -> [u8; 3] {
    // Lift very dark outlines slightly so the cat silhouette stays legible on dark Waybar/panel backgrounds.
    let lift = |c: u8| c.max(68);
    [lift(outline[0]), lift(outline[1]), lift(outline[2])]
}

/// Procedurally render a supersampled `size x size` cat tray icon directly into
/// StatusNotifierItem ARGB32 network byte order (`[A, R, G, B]`).
pub fn generate_cat_tray_icon(size: u32, breed_id: &str, paused: bool) -> Icon {
    let dim = size.max(8);
    let pal = breed_palette(breed_id);
    let mut rgba = Vec::with_capacity((dim as usize) * (dim as usize) * 4);
    let samples_per_axis = 4_u32;
    let total_sub = samples_per_axis * samples_per_axis;

    for y in 0..dim {
        for x in 0..dim {
            let mut hit_count = 0_u32;
            let mut r_sum = 0_u32;
            let mut g_sum = 0_u32;
            let mut b_sum = 0_u32;

            for sy in 0..samples_per_axis {
                let ny =
                    ((y as f32) + ((sy as f32) + 0.5) / (samples_per_axis as f32)) / (dim as f32);
                for sx in 0..samples_per_axis {
                    let nx = ((x as f32) + ((sx as f32) + 0.5) / (samples_per_axis as f32))
                        / (dim as f32);
                    if let Some(rgb) = sample_cat_icon_subpixel(nx, ny, &pal, paused) {
                        hit_count += 1;
                        r_sum += u32::from(rgb[0]);
                        g_sum += u32::from(rgb[1]);
                        b_sum += u32::from(rgb[2]);
                    }
                }
            }

            if hit_count == 0 {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                let alpha = ((hit_count * 255 + total_sub / 2) / total_sub).min(255) as u8;
                let r = ((r_sum + hit_count / 2) / hit_count).min(255) as u8;
                let g = ((g_sum + hit_count / 2) / hit_count).min(255) as u8;
                let b = ((b_sum + hit_count / 2) / hit_count).min(255) as u8;
                rgba.extend_from_slice(&[r, g, b, alpha]);
            }
        }
    }

    Icon {
        width: dim as i32,
        height: dim as i32,
        data: rgba_to_sni_argb32_be(&rgba),
    }
}

/// Generate the standard multi-resolution StatusNotifierItem `icon_pixmap` set (`24x24` + `32x32`).
pub fn build_tray_icon_pixmaps(breed_id: &str, paused: bool) -> Vec<Icon> {
    vec![
        generate_cat_tray_icon(24, breed_id, paused),
        generate_cat_tray_icon(32, breed_id, paused),
    ]
}

struct KuroCatTray {
    state: TrayState,
    icons: Vec<Icon>,
    on_action: Arc<dyn Fn(TrayAction) + Send + Sync>,
}

impl KuroCatTray {
    fn new<F>(initial: TrayState, on_action: F) -> Self
    where
        F: Fn(TrayAction) + Send + Sync + 'static,
    {
        let icons = build_tray_icon_pixmaps(&initial.breed_id, initial.paused);
        Self {
            state: initial,
            icons,
            on_action: Arc::new(on_action),
        }
    }

    fn apply_state(&mut self, next: TrayState) {
        let icon_dirty = self.state.breed_id != next.breed_id || self.state.paused != next.paused;
        self.state = next;
        if icon_dirty {
            self.icons = build_tray_icon_pixmaps(&self.state.breed_id, self.state.paused);
        }
    }
}

impl Tray for KuroCatTray {
    const MENU_ON_ACTIVATE: bool = false;

    fn id(&self) -> String {
        "kurocat-wayland".to_string()
    }

    fn category(&self) -> Category {
        Category::ApplicationStatus
    }

    fn title(&self) -> String {
        "KuroCat".to_string()
    }

    fn status(&self) -> Status {
        Status::Active
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        self.icons.clone()
    }

    fn tool_tip(&self) -> ToolTip {
        let pal = breed_palette(&self.state.breed_id);
        let vis_desc = if self.state.pet_visible {
            "显示中 Visible"
        } else {
            "已隐藏 Hidden"
        };
        let input_desc = if self.state.paused {
            "已暂停 Paused"
        } else {
            "监听中 Active"
        };
        let audio_desc = if self.state.sound_muted {
            "静音 Muted"
        } else {
            "有声 Audio On"
        };
        let visit_desc = if let Some(guest) = &self.state.active_guest_nick {
            format!("串门中 Visiting: {guest}")
        } else if self.state.visit_online {
            "联机在线 Visit Online".to_string()
        } else {
            "联机离线 Visit Offline".to_string()
        };

        ToolTip {
            icon_name: String::new(),
            icon_pixmap: self.icons.clone(),
            title: format!("KuroCat · {}", pal.name_zh),
            description: format!("{vis_desc} · {input_desc} · {audio_desc} · {visit_desc}"),
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        (self.on_action)(TrayAction::OpenPanel);
    }

    fn watcher_offline(&self, reason: OfflineReason) -> bool {
        tracing::info!(
            "StatusNotifierWatcher offline ({reason:?}); tray standing by for watcher recovery"
        );
        true
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let show_hide_label = if self.state.pet_visible {
            "显示桌宠 · Show Pet".to_string()
        } else {
            "显示桌宠 (已隐藏) · Show Pet".to_string()
        };
        let pause_label = if self.state.paused {
            "恢复输入监听 · Resume Input".to_string()
        } else {
            "暂停输入监听 · Pause Input".to_string()
        };

        let cur_breed_id = canonical_breed_id(&self.state.breed_id);
        let cur_breed = breed_palette(cur_breed_id);
        let next_breed = breed_palette(next_breed_id(cur_breed_id));
        let cycle_breed_label = format!(
            "切换品种 · Next Breed ({} → {})",
            cur_breed.name_zh, next_breed.name_zh
        );

        let cur_expr = self.state.expression;
        let next_expr = cur_expr.next();
        let cycle_expr_label = format!(
            "切换表情 · Next Expression ({} → {})",
            cur_expr.name_zh(),
            next_expr.name_zh()
        );

        let breed_submenu_items: Vec<MenuItem<Self>> = all_breeds()
            .iter()
            .map(|breed| {
                let target_id = breed.id;
                CheckmarkItem {
                    label: format!("{} · {}", breed.name_zh, breed.name_en),
                    checked: cur_breed_id == target_id,
                    activate: Box::new(move |tray: &mut Self| {
                        (tray.on_action)(TrayAction::SetBreed(target_id));
                    }),
                    ..Default::default()
                }
                .into()
            })
            .collect();

        let expr_submenu_items: Vec<MenuItem<Self>> = PetExpression::ALL
            .into_iter()
            .map(|expr| {
                CheckmarkItem {
                    label: format!("{} · {}", expr.name_zh(), expr.name_en()),
                    checked: cur_expr == expr,
                    activate: Box::new(move |tray: &mut Self| {
                        (tray.on_action)(TrayAction::SetExpression(expr));
                    }),
                    ..Default::default()
                }
                .into()
            })
            .collect();

        vec![
            StandardItem {
                label: "打开设置 / 串门面板 · Open Settings / Visit".to_string(),
                activate: Box::new(|tray: &mut Self| {
                    (tray.on_action)(TrayAction::OpenPanel);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            CheckmarkItem {
                label: show_hide_label,
                checked: self.state.pet_visible,
                activate: Box::new(|tray: &mut Self| {
                    (tray.on_action)(TrayAction::TogglePetVisible);
                }),
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "全局静音 · Mute Audio".to_string(),
                checked: self.state.sound_muted,
                activate: Box::new(|tray: &mut Self| {
                    (tray.on_action)(TrayAction::ToggleMuted);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: pause_label,
                activate: Box::new(|tray: &mut Self| {
                    (tray.on_action)(TrayAction::TogglePaused);
                }),
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "穿透锁定 · Click-Through Lock".to_string(),
                checked: self.state.click_through_locked,
                activate: Box::new(|tray: &mut Self| {
                    (tray.on_action)(TrayAction::ToggleClickThroughLock);
                }),
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "置顶显示 · Always on Top".to_string(),
                checked: self.state.always_on_top,
                activate: Box::new(|tray: &mut Self| {
                    (tray.on_action)(TrayAction::ToggleAlwaysOnTop);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: cycle_breed_label,
                activate: Box::new(|tray: &mut Self| {
                    (tray.on_action)(TrayAction::CycleBreed);
                }),
                ..Default::default()
            }
            .into(),
            SubMenu {
                label: "选择猫咪品种 · Cat Breed".to_string(),
                submenu: breed_submenu_items,
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: cycle_expr_label,
                activate: Box::new(|tray: &mut Self| {
                    (tray.on_action)(TrayAction::CycleExpression);
                }),
                ..Default::default()
            }
            .into(),
            SubMenu {
                label: "快捷表情 · Expression".to_string(),
                submenu: expr_submenu_items,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "重置位置 · Reset Position".to_string(),
                activate: Box::new(|tray: &mut Self| {
                    (tray.on_action)(TrayAction::ResetPosition);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "退出 · Quit".to_string(),
                activate: Box::new(|tray: &mut Self| {
                    (tray.on_action)(TrayAction::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// Non-blocking controller for the optional background `ksni` StatusNotifierItem service.
///
/// Serializes state updates through a `tokio::sync::watch` channel consumed by a single
/// background task so rapid state transitions never apply out-of-order on D-Bus.
pub struct TrayController {
    state_tx: Option<tokio::sync::watch::Sender<TrayState>>,
    worker_task: Option<tokio::task::JoinHandle<()>>,
    handle: Option<Handle<KuroCatTray>>,
    rt_handle: Option<tokio::runtime::Handle>,
    last_state: TrayState,
}

impl TrayController {
    /// Register the StatusNotifierItem tray on the session D-Bus (running on `rt_handle`),
    /// degrading gracefully without error if D-Bus or `StatusNotifierWatcher` is absent.
    pub fn spawn<F>(rt_handle: &tokio::runtime::Handle, initial: TrayState, on_action: F) -> Self
    where
        F: Fn(TrayAction) + Send + Sync + 'static,
    {
        let tray = KuroCatTray::new(initial.clone(), on_action);
        let spawned =
            rt_handle.block_on(async move { tray.assume_sni_available(true).spawn().await });

        match spawned {
            Ok(handle) => {
                let (state_tx, mut state_rx) = tokio::sync::watch::channel(initial.clone());
                let worker_handle = handle.clone();
                let worker_task = rt_handle.spawn(async move {
                    while state_rx.changed().await.is_ok() {
                        let next = state_rx.borrow_and_update().clone();
                        let _ = worker_handle
                            .update(move |tray| {
                                tray.apply_state(next);
                            })
                            .await;
                    }
                });

                Self {
                    state_tx: Some(state_tx),
                    worker_task: Some(worker_task),
                    handle: Some(handle),
                    rt_handle: Some(rt_handle.clone()),
                    last_state: initial,
                }
            }
            Err(err) => {
                tracing::info!(
                    "D-Bus StatusNotifierItem tray unavailable ({err}); continuing without tray"
                );
                Self {
                    state_tx: None,
                    worker_task: None,
                    handle: None,
                    rt_handle: None,
                    last_state: initial,
                }
            }
        }
    }

    /// Push state changes to the D-Bus tray menu & icon sequentially when tray-visible fields changed.
    pub fn sync_state(&mut self, next: TrayState) {
        if next == self.last_state {
            return;
        }
        self.last_state = next.clone();

        if let Some(tx) = &self.state_tx {
            let _ = tx.send(next);
        }
    }

    /// Cleanly stop the update worker and unregister the D-Bus tray connection.
    pub fn shutdown(&mut self) {
        drop(self.state_tx.take());
        let worker = self.worker_task.take();
        if let (Some(handle), Some(rt)) = (self.handle.take(), self.rt_handle.take()) {
            let in_async_context = std::thread::current().name() == Some("kurocat-async")
                || tokio::runtime::Handle::try_current().is_ok_and(|h| {
                    h.runtime_flavor() == tokio::runtime::RuntimeFlavor::CurrentThread
                });
            if in_async_context {
                rt.spawn(async move {
                    if let Some(w) = worker {
                        let _ = w.await;
                    }
                    handle.shutdown().await;
                });
            } else {
                rt.block_on(async move {
                    if let Some(w) = worker {
                        let _ = w.await;
                    }
                    handle.shutdown().await;
                });
            }
        }
    }
}

impl Drop for TrayController {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn rgba_to_sni_argb32_be_encodes_exact_network_byte_order() {
        // RGBA: R=0x12, G=0x34, B=0x56, A=0x78 ; R=0xFE, G=0xDC, B=0xBA, A=0xFF
        let rgba = [0x12, 0x34, 0x56, 0x78, 0xFE, 0xDC, 0xBA, 0xFF];
        let argb = rgba_to_sni_argb32_be(&rgba);
        assert_eq!(argb, vec![0x78, 0x12, 0x34, 0x56, 0xFF, 0xFE, 0xDC, 0xBA]);

        // Verify big-endian u32 representation is 0xAARRGGBB
        let px0 = u32::from_be_bytes([argb[0], argb[1], argb[2], argb[3]]);
        let px1 = u32::from_be_bytes([argb[4], argb[5], argb[6], argb[7]]);
        assert_eq!(px0, 0x7812_3456);
        assert_eq!(px1, 0xFFFE_DCBA);
    }

    #[test]
    fn procedural_cat_tray_icons_have_transparent_corners_and_breed_distinct_pixels() {
        let icon_black = generate_cat_tray_icon(32, "black", false);
        assert_eq!(icon_black.width, 32);
        assert_eq!(icon_black.height, 32);
        assert_eq!(icon_black.data.len(), 32 * 32 * 4);

        let pixel_argb = |icon: &Icon, x: u32, y: u32| -> [u8; 4] {
            let idx = ((y as usize) * (icon.width as usize) + (x as usize)) * 4;
            [
                icon.data[idx],
                icon.data[idx + 1],
                icon.data[idx + 2],
                icon.data[idx + 3],
            ]
        };

        // Four corners must be 100% transparent [0, 0, 0, 0]
        for (cx, cy) in [(0, 0), (31, 0), (0, 31), (31, 31)] {
            assert_eq!(
                pixel_argb(&icon_black, cx, cy),
                [0, 0, 0, 0],
                "expected transparent corner ({cx}, {cy})"
            );
        }

        // Center of cat face (16, 18) must be fully opaque (A == 255)
        assert_eq!(pixel_argb(&icon_black, 16, 18)[0], 255);

        // Different breed and paused sleeping-eyes state visibly change icon pixels
        let icon_ragdoll = generate_cat_tray_icon(32, "ragdoll", false);
        let icon_paused = generate_cat_tray_icon(32, "black", true);
        assert_ne!(icon_black.data, icon_ragdoll.data);
        assert_ne!(icon_black.data, icon_paused.data);

        let pixmaps = build_tray_icon_pixmaps("orange-tabby", false);
        assert_eq!(pixmaps.len(), 2);
        assert_eq!((pixmaps[0].width, pixmaps[0].height), (24, 24));
        assert_eq!((pixmaps[1].width, pixmaps[1].height), (32, 32));
    }

    #[test]
    fn tray_menu_exposes_all_required_items_and_dispatches_actions_including_flat_host_degradation()
    {
        let recorded: Arc<Mutex<Vec<TrayAction>>> = Arc::new(Mutex::new(Vec::new()));
        let rec_clone = Arc::clone(&recorded);

        let mut tray = KuroCatTray::new(
            TrayState {
                breed_id: "calico".to_string(),
                pet_visible: true,
                sound_muted: false,
                expression: PetExpression::Happy,
                paused: false,
                click_through_locked: true,
                always_on_top: true,
                visit_online: true,
                active_guest_nick: Some("糯米".to_string()),
            },
            move |action| {
                rec_clone.lock().unwrap().push(action);
            },
        );

        // Primary click opens panel
        tray.activate(0, 0);
        assert_eq!(*recorded.lock().unwrap(), vec![TrayAction::OpenPanel]);
        recorded.lock().unwrap().clear();

        // 1. Flat-menu host simulation: ignore SubMenus completely and invoke only top-level flat items
        for item in tray.menu() {
            match item {
                MenuItem::Standard(std_item) => (std_item.activate)(&mut tray),
                MenuItem::Checkmark(chk_item) => (chk_item.activate)(&mut tray),
                MenuItem::Separator | MenuItem::SubMenu(_) => {}
                other => panic!("unexpected menu item variant: {other:?}"),
            }
        }

        assert_eq!(
            *recorded.lock().unwrap(),
            vec![
                TrayAction::OpenPanel,
                TrayAction::TogglePetVisible,
                TrayAction::ToggleMuted,
                TrayAction::TogglePaused,
                TrayAction::ToggleClickThroughLock,
                TrayAction::ToggleAlwaysOnTop,
                TrayAction::CycleBreed,
                TrayAction::CycleExpression,
                TrayAction::ResetPosition,
                TrayAction::Quit,
            ]
        );
        recorded.lock().unwrap().clear();

        // 2. Full SNI host simulation: inspect SubMenus and verify all 8 breeds & 8 expressions dispatch cleanly
        let mut checked_breeds = Vec::new();
        let mut checked_exprs = Vec::new();
        for item in tray.menu() {
            if let MenuItem::SubMenu(sub) = item {
                for child in sub.submenu {
                    match child {
                        MenuItem::Checkmark(chk) => {
                            let is_checked = chk.checked;
                            let label = chk.label.clone();
                            (chk.activate)(&mut tray);
                            if is_checked {
                                if label.contains("三花猫") {
                                    checked_breeds.push(label);
                                } else {
                                    checked_exprs.push(label);
                                }
                            }
                        }
                        MenuItem::Standard(std_item) => (std_item.activate)(&mut tray),
                        MenuItem::Separator => {}
                        other => panic!("unexpected submenu child: {other:?}"),
                    }
                }
            }
        }

        assert_eq!(checked_breeds.len(), 1);
        assert_eq!(checked_exprs.len(), 1);
        assert!(checked_exprs[0].contains("Happy"));

        let sub_actions = recorded.lock().unwrap().clone();
        assert_eq!(sub_actions.len(), 16); // 8 breeds + 8 expressions
        assert!(sub_actions.contains(&TrayAction::SetBreed("ragdoll")));
        assert!(sub_actions.contains(&TrayAction::SetBreed("black")));
        assert!(sub_actions.contains(&TrayAction::SetExpression(PetExpression::Wink)));
        assert!(sub_actions.contains(&TrayAction::SetExpression(PetExpression::Sleepy)));
    }
}
