//! Pure-Rust `iced` window and responsive card UI for the on-demand `--panel` `Panel Process`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use iced::futures::SinkExt;
use iced::widget::{
    button, column, container, row, rule, scrollable, slider, space, text, text_input, toggler,
};
use iced::window;
use iced::{
    Alignment, Background, Border, Color, Element, Length, Padding, Shadow, Size, Subscription,
    Task, Theme,
};
use kurocat_core::breeds::{all_breeds, breed_palette, BreedPalette, CollarColor};
use kurocat_core::ipc::{
    OverlayMode, PanelTabTarget, PendingFriendRequest, VisitConnectionState, VisitFriendSummary,
    VisitSessionPhase,
};
use kurocat_core::profile::{
    KeyboardOrientation, RenderMode, TailKeyMode, MENU_HEIGHT_MAX, MENU_HEIGHT_MIN, MENU_WIDTH_MAX,
    MENU_WIDTH_MIN, OPACITY_MAX, OPACITY_MIN, SCALE_MAX, SCALE_MIN, SOUND_VOLUME_MAX,
    SOUND_VOLUME_MIN,
};
use kurocat_core::state::{CompanionProp, GuestDockMode};
use kurocat_core::wardrobe::{
    builtin_accessories_for_slot, builtin_accessory_meta, parse_hex_rgb_u8, BuiltinAccessoryMeta,
    WardrobeImportedAccessory, WardrobeSlot, BUILTIN_HEADSET_META, WARDROBE_COLOR_PRESETS,
    WARDROBE_OFFSET_MAX, WARDROBE_OFFSET_MIN, WARDROBE_SCALE_MAX, WARDROBE_SCALE_MIN,
};
use thiserror::Error;
use tokio::sync::mpsc;

use crate::ipc::{
    default_socket_path, DoorPolicy, IpcError, PanelIpcClient, PanelIpcClientGuard, PanelIpcEvent,
    PanelIpcSender,
};
use crate::scroll_opt::scroll_opt;
use crate::state::{
    format_output_scale, initial_panel_size, BannerTone, MonitorOption, PanelEffect, PanelMessage,
    PanelModel, PanelTab, PanelThemeMode, StatusBanner, PANEL_COMPANION_PROPS, PANEL_DOCK_MODES,
    PANEL_EXPRESSIONS, PANEL_KEYBOARD_ORIENTATIONS, PANEL_RENDER_MODES, PANEL_TAIL_KEY_MODES,
    PANEL_WARDROBE_SLOTS,
};

/// Maximum startup wait for the daemon's immediate welcome `DaemonSnapshot` so the
/// panel window opens at the user's persisted `menuWidth` x `menuHeight` on frame 1.
const INITIAL_SNAPSHOT_WAIT: Duration = Duration::from_millis(120);

/// Errors returned by [`run_panel_process`].
#[derive(Debug, Error)]
pub enum PanelError {
    #[error("failed to connect to kurocat-wayland daemon IPC socket: {0}")]
    Ipc(#[from] IpcError),
    #[error("iced panel UI runtime error: {0}")]
    Ui(#[from] iced::Error),
}

/// Launch the on-demand `--panel` `Panel Process`, connecting to `socket_path`
/// (or `$XDG_RUNTIME_DIR/kurocat-wayland.sock` when `None`) and exiting cleanly when closed.
pub fn run_panel_process(socket_path: Option<PathBuf>) -> Result<(), PanelError> {
    run_panel_process_with_tab(socket_path, None)
}

/// Launch the on-demand `--panel` `Panel Process` targeting an optional deep-linked
/// `initial_tab` (`--tab <settings|wardrobe|visit>`).
pub fn run_panel_process_with_tab(
    socket_path: Option<PathBuf>,
    initial_tab: Option<PanelTabTarget>,
) -> Result<(), PanelError> {
    let resolved_path = socket_path.unwrap_or_else(default_socket_path);
    let mut client = PanelIpcClient::connect_at(&resolved_path)?;

    // Attempt to receive the server's immediate welcome snapshot so initial window size
    // and pinned state match settings.json from the very first Wayland configure.
    let deadline = Instant::now() + INITIAL_SNAPSHOT_WAIT;
    let mut initial_snapshot = None;
    let mut ipc_focus_tab = None;
    while Instant::now() < deadline {
        match client.try_recv() {
            Some(PanelIpcEvent::Snapshot(snap)) => {
                initial_snapshot = Some(*snap);
                break;
            }
            Some(PanelIpcEvent::FocusTab(tab)) => {
                ipc_focus_tab = Some(tab);
            }
            Some(PanelIpcEvent::CloseRequested) => {
                return Ok(());
            }
            Some(PanelIpcEvent::Disconnected) => {
                return Err(PanelError::Ipc(IpcError::Disconnected));
            }
            None => thread::sleep(Duration::from_millis(4)),
        }
    }

    if initial_snapshot.is_none() {
        let _ = client.request_snapshot();
    }

    let snapshot = initial_snapshot.unwrap_or_default();
    let (init_w, init_h) = initial_panel_size(&snapshot);
    let theme_mode = PanelThemeMode::detect_from_env();
    let initial_model = PanelModel::from_snapshot(snapshot)
        .with_runtime_launch_defaults(theme_mode)
        .with_initial_tab(ipc_focus_tab.or(initial_tab));

    let (ipc_sender, ipc_rx, ipc_guard) = client.into_parts();
    let shared_rx = Arc::new(Mutex::new(ipc_rx));
    let shared_guard = Arc::new(ipc_guard);

    let window_settings = window::Settings {
        size: Size::new(init_w as f32, init_h as f32),
        min_size: Some(Size::new(MENU_WIDTH_MIN as f32, MENU_HEIGHT_MIN as f32)),
        max_size: Some(Size::new(MENU_WIDTH_MAX as f32, MENU_HEIGHT_MAX as f32)),
        resizable: true,
        exit_on_close_request: false,
        platform_specific: window::settings::PlatformSpecific {
            application_id: "kurocat-panel".to_string(),
            override_redirect: false,
        },
        ..window::Settings::default()
    };

    let boot_model = initial_model;
    let boot_sender = ipc_sender;
    let boot_rx = Arc::clone(&shared_rx);
    let boot_guard = Arc::clone(&shared_guard);

    iced::application(
        move || {
            (
                PanelRuntime {
                    model: boot_model.clone(),
                    ipc_sender: boot_sender.clone(),
                    ipc_rx_slot: IpcReceiverSlot(Arc::clone(&boot_rx)),
                    _ipc_guard: Arc::clone(&boot_guard),
                },
                Task::none(),
            )
        },
        PanelRuntime::update,
        PanelRuntime::view,
    )
    .title(PanelRuntime::title)
    .theme(PanelRuntime::theme)
    .subscription(PanelRuntime::subscription)
    .window(window_settings)
    .antialiasing(true)
    .run()?;

    Ok(())
}

/// Hashable wrapper around the single-consumer IPC event receiver so `Subscription::run_with`
/// attaches cleanly to the pre-connected Unix domain socket stream.
#[derive(Clone)]
struct IpcReceiverSlot(Arc<Mutex<Option<mpsc::UnboundedReceiver<PanelIpcEvent>>>>);

impl std::hash::Hash for IpcReceiverSlot {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

struct PanelRuntime {
    model: PanelModel,
    ipc_sender: PanelIpcSender,
    ipc_rx_slot: IpcReceiverSlot,
    _ipc_guard: Arc<Option<PanelIpcClientGuard>>,
}

#[derive(Debug, Clone)]
enum RuntimeMessage {
    Ui(PanelMessage),
    WindowEvent(window::Id, window::Event),
    WindowScaleResolved(f32),
}

fn map_window_subscription((id, event): (window::Id, window::Event)) -> RuntimeMessage {
    RuntimeMessage::WindowEvent(id, event)
}

fn build_ipc_stream(
    slot: &IpcReceiverSlot,
) -> impl iced::futures::Stream<Item = RuntimeMessage> + Send + 'static {
    let maybe_rx = slot.0.lock().unwrap_or_else(|e| e.into_inner()).take();

    iced::stream::channel(64, async move |mut output| {
        let Some(mut rx) = maybe_rx else {
            return;
        };

        let mut buffered_next: Option<PanelIpcEvent> = None;

        loop {
            let event = match buffered_next.take() {
                Some(ev) => Some(ev),
                None => rx.recv().await,
            };
            let Some(event) = event else {
                break;
            };

            let msg = match event {
                PanelIpcEvent::Snapshot(mut latest_snap) => {
                    // Coalesce burst back-to-back Snapshot frames queued in the channel while
                    // preserving any intervening FocusTab / CloseRequested / Disconnected in order.
                    while let Ok(next_ev) = rx.try_recv() {
                        match next_ev {
                            PanelIpcEvent::Snapshot(newer) => {
                                latest_snap = newer;
                            }
                            other => {
                                buffered_next = Some(other);
                                break;
                            }
                        }
                    }
                    RuntimeMessage::Ui(PanelMessage::IpcSnapshotReceived(latest_snap))
                }
                PanelIpcEvent::FocusTab(tab) => {
                    RuntimeMessage::Ui(PanelMessage::IpcFocusTabReceived(tab))
                }
                PanelIpcEvent::CloseRequested => {
                    let _ = output
                        .send(RuntimeMessage::Ui(PanelMessage::IpcCloseRequested))
                        .await;
                    break;
                }
                PanelIpcEvent::Disconnected => {
                    let _ = output
                        .send(RuntimeMessage::Ui(PanelMessage::IpcDisconnected))
                        .await;
                    break;
                }
            };

            if output.send(msg).await.is_err() {
                break;
            }
        }
    })
}

impl PanelRuntime {
    fn title(&self) -> String {
        if self.model.is_pinned() {
            "KuroCat 面板 (已固定 · Pinned)".to_string()
        } else {
            "KuroCat 面板 · Panel".to_string()
        }
    }

    fn theme(&self) -> Theme {
        match self.model.theme_mode {
            PanelThemeMode::Dark => Theme::Dark,
            PanelThemeMode::Light => Theme::Light,
        }
    }

    fn subscription(&self) -> Subscription<RuntimeMessage> {
        Subscription::batch([
            window::events().map(map_window_subscription),
            Subscription::run_with(self.ipc_rx_slot.clone(), build_ipc_stream),
        ])
    }

    fn update(&mut self, message: RuntimeMessage) -> Task<RuntimeMessage> {
        let mut tasks = Vec::new();

        let maybe_panel_msg = match message {
            RuntimeMessage::Ui(msg) => Some(msg),
            RuntimeMessage::WindowScaleResolved(sf) => Some(PanelMessage::WindowRescaled(sf)),
            RuntimeMessage::WindowEvent(id, event) => match event {
                window::Event::Opened { size, .. } => {
                    tasks.push(window::scale_factor(id).map(RuntimeMessage::WindowScaleResolved));
                    Some(PanelMessage::WindowOpened {
                        width: size.width,
                        height: size.height,
                    })
                }
                window::Event::Resized(size) => Some(PanelMessage::WindowResized {
                    width: size.width,
                    height: size.height,
                }),
                window::Event::Rescaled(sf) => Some(PanelMessage::WindowRescaled(sf)),
                window::Event::Focused => Some(PanelMessage::WindowFocused),
                window::Event::Unfocused => Some(PanelMessage::WindowUnfocused),
                window::Event::FileHovered(path) => Some(PanelMessage::WindowFileHovered(path)),
                window::Event::FileDropped(path) => Some(PanelMessage::WindowFileDropped(path)),
                window::Event::FilesHoveredLeft => Some(PanelMessage::WindowFilesHoveredLeft),
                window::Event::CloseRequested | window::Event::Closed => {
                    Some(PanelMessage::WindowCloseRequested)
                }
                _ => None,
            },
        };

        let Some(panel_msg) = maybe_panel_msg else {
            return if tasks.is_empty() {
                Task::none()
            } else {
                Task::batch(tasks)
            };
        };

        let effects = self.model.update(panel_msg);

        for effect in effects {
            match effect {
                PanelEffect::SendIpc(wire_msg) => {
                    if let Err(IpcError::Disconnected) = self.ipc_sender.send(wire_msg) {
                        let _ = self.model.update(PanelMessage::IpcDisconnected);
                    }
                }
                PanelEffect::CopyToClipboard(content) => {
                    tasks.push(iced::clipboard::write(content));
                }
                PanelEffect::ExitPanel => {
                    return iced::exit();
                }
            }
        }

        if tasks.is_empty() {
            Task::none()
        } else {
            Task::batch(tasks)
        }
    }

    fn view(&self) -> Element<'_, RuntimeMessage> {
        render_panel(&self.model).map(RuntimeMessage::Ui)
    }
}

/// High-contrast cozy color palette for Dark and Light themes.
#[derive(Debug, Clone, Copy)]
struct UiPalette {
    bg_canvas: Color,
    bg_card: Color,
    bg_elevated: Color,
    border_subtle: Color,
    border_strong: Color,
    text_primary: Color,
    text_secondary: Color,
    accent_bg: Color,
    accent_bg_hover: Color,
    accent_fg: Color,
    accent_soft_bg: Color,
    accent_border: Color,
    pin_active_bg: Color,
    pin_active_fg: Color,
    pin_active_border: Color,
    success: Color,
    warning_bg: Color,
    warning_border: Color,
    warning_fg: Color,
    info_bg: Color,
    info_border: Color,
    info_fg: Color,
    danger_bg: Color,
    danger_border: Color,
    danger_fg: Color,
}

impl UiPalette {
    const fn for_mode(mode: PanelThemeMode) -> Self {
        match mode {
            PanelThemeMode::Dark => Self {
                bg_canvas: Color::from_rgb(0.090, 0.098, 0.118),
                bg_card: Color::from_rgb(0.133, 0.145, 0.176),
                bg_elevated: Color::from_rgb(0.176, 0.192, 0.231),
                border_subtle: Color::from_rgb(0.220, 0.243, 0.294),
                border_strong: Color::from_rgb(0.302, 0.333, 0.400),
                text_primary: Color::from_rgb(0.953, 0.961, 0.976),
                text_secondary: Color::from_rgb(0.659, 0.694, 0.757),
                accent_bg: Color::from_rgb(0.310, 0.525, 0.965),
                accent_bg_hover: Color::from_rgb(0.388, 0.588, 0.980),
                accent_fg: Color::WHITE,
                accent_soft_bg: Color::from_rgba(0.310, 0.525, 0.965, 0.20),
                accent_border: Color::from_rgb(0.420, 0.616, 0.988),
                pin_active_bg: Color::from_rgba(0.945, 0.675, 0.220, 0.24),
                pin_active_fg: Color::from_rgb(0.992, 0.855, 0.475),
                pin_active_border: Color::from_rgb(0.945, 0.710, 0.255),
                success: Color::from_rgb(0.290, 0.835, 0.545),
                warning_bg: Color::from_rgba(0.945, 0.655, 0.196, 0.16),
                warning_border: Color::from_rgb(0.898, 0.612, 0.184),
                warning_fg: Color::from_rgb(0.992, 0.867, 0.616),
                info_bg: Color::from_rgba(0.278, 0.608, 0.965, 0.16),
                info_border: Color::from_rgb(0.325, 0.635, 0.965),
                info_fg: Color::from_rgb(0.816, 0.910, 1.000),
                danger_bg: Color::from_rgba(0.925, 0.337, 0.365, 0.18),
                danger_border: Color::from_rgb(0.910, 0.365, 0.392),
                danger_fg: Color::from_rgb(0.996, 0.796, 0.808),
            },
            PanelThemeMode::Light => Self {
                bg_canvas: Color::from_rgb(0.965, 0.957, 0.937),
                bg_card: Color::from_rgb(1.000, 1.000, 1.000),
                bg_elevated: Color::from_rgb(0.937, 0.929, 0.906),
                border_subtle: Color::from_rgb(0.867, 0.851, 0.820),
                border_strong: Color::from_rgb(0.757, 0.737, 0.698),
                text_primary: Color::from_rgb(0.114, 0.129, 0.165),
                text_secondary: Color::from_rgb(0.373, 0.400, 0.463),
                accent_bg: Color::from_rgb(0.169, 0.416, 0.878),
                accent_bg_hover: Color::from_rgb(0.133, 0.357, 0.796),
                accent_fg: Color::WHITE,
                accent_soft_bg: Color::from_rgba(0.169, 0.416, 0.878, 0.13),
                accent_border: Color::from_rgb(0.220, 0.475, 0.910),
                pin_active_bg: Color::from_rgb(0.996, 0.937, 0.780),
                pin_active_fg: Color::from_rgb(0.510, 0.310, 0.024),
                pin_active_border: Color::from_rgb(0.890, 0.620, 0.145),
                success: Color::from_rgb(0.098, 0.592, 0.337),
                warning_bg: Color::from_rgb(0.996, 0.953, 0.855),
                warning_border: Color::from_rgb(0.875, 0.608, 0.165),
                warning_fg: Color::from_rgb(0.455, 0.278, 0.035),
                info_bg: Color::from_rgb(0.914, 0.957, 1.000),
                info_border: Color::from_rgb(0.325, 0.588, 0.925),
                info_fg: Color::from_rgb(0.094, 0.275, 0.545),
                danger_bg: Color::from_rgb(0.996, 0.918, 0.922),
                danger_border: Color::from_rgb(0.867, 0.325, 0.353),
                danger_fg: Color::from_rgb(0.545, 0.118, 0.149),
            },
        }
    }
}

/// Render the full panel widget tree from a pure [`PanelModel`].
pub fn render_panel(model: &PanelModel) -> Element<'_, PanelMessage> {
    let pal = UiPalette::for_mode(model.theme_mode);
    let compact = model.is_compact_width();
    let outer_pad = if compact { 8.0 } else { 12.0 };

    let header = render_header(model, pal, compact);
    let body_content = match model.active_tab {
        PanelTab::Settings => render_settings_tab(model, pal, compact),
        PanelTab::Wardrobe => render_wardrobe_tab(model, pal, compact),
        PanelTab::Visit => render_visit_tab(model, pal, compact),
    };

    let scroll_body = scroll_opt(
        scrollable(
            container(body_content)
                .width(Length::Fill)
                .padding(Padding {
                    top: 4.0,
                    right: outer_pad,
                    bottom: 14.0,
                    left: outer_pad,
                }),
        )
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::new()
                .width(8)
                .scroller_width(8)
                .margin(2)
                .spacing(4),
        ))
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |theme, status| panel_scrollable_style(pal, theme, status)),
        model.effective_scale_factor(),
    );

    let root = column![
        container(header).width(Length::Fill).padding(Padding {
            top: outer_pad,
            right: outer_pad,
            bottom: 6.0,
            left: outer_pad,
        }),
        scroll_body,
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    container(root)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_theme| container::Style {
            background: Some(Background::Color(pal.bg_canvas)),
            text_color: Some(pal.text_primary),
            ..container::Style::default()
        })
        .into()
}

fn render_header(model: &PanelModel, pal: UiPalette, compact: bool) -> Element<'_, PanelMessage> {
    let title_label = if compact {
        "KuroCat"
    } else {
        "KuroCat · 小黑猫"
    };

    let theme_label = match model.theme_mode {
        PanelThemeMode::Dark => "☀",
        PanelThemeMode::Light => "☾",
    };
    let theme_btn = button(text(theme_label).size(13))
        .padding([5, 9])
        .on_press(PanelMessage::ToggleTheme)
        .style(move |_theme, status| pill_button_style(pal, false, status));

    let pinned = model.is_pinned();
    let pin_label = if compact {
        if pinned {
            "📌 固定"
        } else {
            "📍 固定"
        }
    } else if pinned {
        "📌 已固定 Pinned"
    } else {
        "📍 固定 Pin"
    };
    let pin_btn = button(text(pin_label).size(12))
        .padding([5, 10])
        .on_press(PanelMessage::TogglePinned)
        .style(move |_theme, status| pin_button_style(pal, pinned, status));

    let top_bar = row![
        text(title_label).size(16).color(pal.text_primary),
        space::horizontal(),
        theme_btn,
        pin_btn,
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .width(Length::Fill);

    let settings_active = model.active_tab == PanelTab::Settings;
    let wardrobe_active = model.active_tab == PanelTab::Wardrobe;
    let visit_active = model.active_tab == PanelTab::Visit;

    let settings_label = if compact {
        "⚙ 设置"
    } else {
        "⚙ 设置 · Settings"
    };
    let wardrobe_badge = if model.snapshot.wardrobe.has_any_equipped() {
        " ●"
    } else {
        ""
    };
    let wardrobe_label = if compact {
        format!("🎀 装扮{wardrobe_badge}")
    } else {
        format!("🎀 装扮 · Wardrobe{wardrobe_badge}")
    };
    let visit_badge = if model.snapshot.visit.incoming_knock_from.is_some()
        || model.snapshot.visit.phase == VisitSessionPhase::IncomingKnock
        || !model.snapshot.visit.pending_friend_requests.is_empty()
    {
        " 🔔"
    } else if model.snapshot.visit.connection == VisitConnectionState::Online {
        " ●"
    } else {
        ""
    };
    let visit_label = if compact {
        format!("🚪 串门{visit_badge}")
    } else {
        format!("🚪 串门 · Visit{visit_badge}")
    };

    let tab_settings = button(
        container(text(settings_label).size(13))
            .width(Length::Fill)
            .align_x(Alignment::Center),
    )
    .width(Length::FillPortion(1))
    .padding([7, 8])
    .on_press(PanelMessage::SelectTab(PanelTab::Settings))
    .style(move |_theme, status| tab_button_style(pal, settings_active, status));

    let tab_wardrobe = button(
        container(text(wardrobe_label).size(13))
            .width(Length::Fill)
            .align_x(Alignment::Center),
    )
    .width(Length::FillPortion(1))
    .padding([7, 8])
    .on_press(PanelMessage::SelectTab(PanelTab::Wardrobe))
    .style(move |_theme, status| tab_button_style(pal, wardrobe_active, status));

    let tab_visit = button(
        container(text(visit_label).size(13))
            .width(Length::Fill)
            .align_x(Alignment::Center),
    )
    .width(Length::FillPortion(1))
    .padding([7, 8])
    .on_press(PanelMessage::SelectTab(PanelTab::Visit))
    .style(move |_theme, status| tab_button_style(pal, visit_active, status));

    let tab_switcher = container(
        row![tab_settings, tab_wardrobe, tab_visit]
            .spacing(4)
            .width(Length::Fill),
    )
    .padding(3)
    .width(Length::Fill)
    .style(move |_theme| container::Style {
        background: Some(Background::Color(pal.bg_elevated)),
        border: Border {
            color: pal.border_subtle,
            width: 1.0,
            radius: 10.0.into(),
        },
        ..container::Style::default()
    });

    card_box(
        pal,
        column![top_bar, tab_switcher]
            .spacing(8)
            .width(Length::Fill)
            .into(),
    )
}

fn render_settings_tab(
    model: &PanelModel,
    pal: UiPalette,
    compact: bool,
) -> Element<'_, PanelMessage> {
    let mut sections: Vec<Element<'_, PanelMessage>> = Vec::new();

    // 1. Status Banners (Graceful Fallback, evdev PermissionDenied, Disconnected)
    for banner in model.settings_status_banners() {
        sections.push(render_status_banner(banner, pal));
    }

    // 2. Breed Picker Card
    let active_breed = model.active_breed_id();
    let breed_chips: Vec<Element<'_, PanelMessage>> = all_breeds()
        .iter()
        .map(|breed| render_breed_chip(*breed, active_breed == breed.id, pal, compact))
        .collect();

    let breed_card = card_box(
        pal,
        column![
            section_heading("猫咪品种 · Cat Breed", pal),
            row(breed_chips).spacing(6).wrap(),
        ]
        .spacing(8)
        .width(Length::Fill)
        .into(),
    );
    sections.push(breed_card);

    // 2b. Quick Facial Expressions Card
    let active_expr = model.snapshot.active_expression;
    let expr_chips: Vec<Element<'_, PanelMessage>> = PANEL_EXPRESSIONS
        .into_iter()
        .map(|expr| {
            let selected = active_expr == expr;
            let label = if compact {
                expr.name_zh().to_string()
            } else {
                format!("{} · {}", expr.name_zh(), expr.name_en())
            };
            button(text(label).size(12))
                .padding([5, 10])
                .on_press(PanelMessage::SelectExpression(expr))
                .style(move |_theme, status| pill_button_style(pal, selected, status))
                .into()
        })
        .collect();
    sections.push(card_box(
        pal,
        column![
            section_heading("快捷表情 · Quick Expressions", pal),
            row(expr_chips).spacing(6).wrap(),
        ]
        .spacing(8)
        .width(Length::Fill)
        .into(),
    ));

    // 3. Scale & Opacity Sliders + Position Reset Card
    let s = &model.snapshot.settings;
    let scale_val = (s.scale as f32).clamp(SCALE_MIN as f32, SCALE_MAX as f32);
    let opacity_val = (s.opacity as f32).clamp(OPACITY_MIN as f32, OPACITY_MAX as f32);

    let scale_row = column![
        row![
            text("缩放大小 · Scale").size(13).color(pal.text_primary),
            space::horizontal(),
            badge_pill(format!("{:.2}x", s.scale), pal),
        ]
        .align_y(Alignment::Center),
        slider(
            (SCALE_MIN as f32)..=(SCALE_MAX as f32),
            scale_val,
            PanelMessage::ScaleChanged
        )
        .step(0.01_f32)
        .on_release(PanelMessage::ScaleReleased),
    ]
    .spacing(4);

    let opacity_row = column![
        row![
            text("不透明度 · Opacity").size(13).color(pal.text_primary),
            space::horizontal(),
            badge_pill(format!("{:.0}%", s.opacity * 100.0), pal),
        ]
        .align_y(Alignment::Center),
        slider(
            (OPACITY_MIN as f32)..=(OPACITY_MAX as f32),
            opacity_val,
            PanelMessage::OpacityChanged
        )
        .step(0.01_f32)
        .on_release(PanelMessage::OpacityReleased),
    ]
    .spacing(4);

    let pos_text = match (s.x, s.y) {
        (Some(x), Some(y)) => format!("坐标 ({x}, {y})"),
        _ => "默认位置 · Default".to_string(),
    };
    let reset_btn = button(text("↺ 重置位置 · Reset Position").size(12))
        .padding([6, 11])
        .on_press(PanelMessage::ResetPosition)
        .style(move |_theme, status| secondary_button_style(pal, status));

    let reset_row: Element<'_, PanelMessage> = if compact {
        column![
            text(pos_text).size(12).color(pal.text_secondary),
            reset_btn.width(Length::Fill),
        ]
        .spacing(6)
        .into()
    } else {
        row![
            text(pos_text).size(12).color(pal.text_secondary),
            space::horizontal(),
            reset_btn,
        ]
        .align_y(Alignment::Center)
        .into()
    };

    sections.push(card_box(
        pal,
        column![
            section_heading("尺寸与位置 · Scale & Position", pal),
            scale_row,
            opacity_row,
            rule::horizontal(1),
            reset_row,
        ]
        .spacing(10)
        .width(Length::Fill)
        .into(),
    ));

    // 3b. Monitor Selector Card (`Output Affinity` — ADR 0009)
    sections.push(render_monitor_card(model, pal, compact));

    // 3c. Generalized `Compositor Awareness` Card (`NiriIpc` / `ForeignToplevel` / standard `None` — ADR 0012)
    sections.push(render_compositor_awareness_card(model, pal, compact));

    // 3d. Desk Peripherals, Collar & Per-Breed Name Tag Card
    sections.push(render_desk_appearance_card(model, pal, compact));

    // 4. Window & Hotkeys Card
    let active_pause_hk = if s.pause_hotkey.trim().is_empty() {
        "未启用 Off".to_string()
    } else {
        s.pause_hotkey.trim().to_string()
    };
    let hk_input = text_input(
        "暂停热键 (如 Alt+Shift+P，留空关闭)…",
        &model.pause_hotkey_input,
    )
    .on_input(PanelMessage::PauseHotkeyInputChanged)
    .on_submit(PanelMessage::SubmitPauseHotkey)
    .size(13)
    .padding([6, 8])
    .width(Length::Fill);

    let hk_apply_label = if compact { "应用" } else { "应用 · Apply" };
    let hk_apply_btn = button(text(hk_apply_label).size(12))
        .padding([6, 11])
        .on_press(PanelMessage::SubmitPauseHotkey)
        .style(move |_theme, status| secondary_button_style(pal, status));

    let behavior_card = card_box(
        pal,
        column![
            section_heading("窗口与快捷键 · Window & Hotkeys", pal),
            setting_toggle_row(
                "置顶显示 · Always on Top",
                s.always_on_top,
                PanelMessage::ToggleAlwaysOnTop,
                pal,
            ),
            setting_toggle_row(
                "全屏避让 · Yield on Fullscreen",
                s.yield_on_fullscreen,
                PanelMessage::ToggleYieldOnFullscreen,
                pal,
            ),
            setting_toggle_row(
                "穿透锁定 · Click-Through Lock",
                s.click_through_locked,
                PanelMessage::ToggleClickThroughLocked,
                pal,
            ),
            setting_toggle_row(
                "悬停半透明避让 · Hover Fade (~25%)",
                s.hover_fade_enabled(),
                PanelMessage::ToggleHoverFadeMode,
                pal,
            ),
            setting_toggle_row(
                "开机自动启动 · Launch at Login",
                s.autostart_enabled(),
                PanelMessage::ToggleAutostart,
                pal,
            ),
            setting_toggle_row(
                "暂停动画 · Pause Pet",
                model.snapshot.paused,
                PanelMessage::TogglePaused,
                pal,
            ),
            rule::horizontal(1),
            setting_toggle_row(
                "表情快捷键 · Expression Hotkeys",
                s.expression_hotkeys,
                PanelMessage::ToggleExpressionHotkeys,
                pal,
            ),
            row![
                text("暂停快捷键 · Pause Hotkey")
                    .size(13)
                    .color(pal.text_primary),
                space::horizontal(),
                badge_pill(active_pause_hk, pal),
            ]
            .align_y(Alignment::Center),
            row![hk_input, hk_apply_btn]
                .spacing(6)
                .align_y(Alignment::Center),
        ]
        .spacing(9)
        .width(Length::Fill)
        .into(),
    );
    sections.push(behavior_card);

    // 5. Audio & Guest Typing Feedback Toggles Card
    let volume_val =
        (s.sound_volume as f32).clamp(SOUND_VOLUME_MIN as f32, SOUND_VOLUME_MAX as f32);
    let volume_row = column![
        row![
            text("音量大小 · Sound Volume")
                .size(13)
                .color(pal.text_primary),
            space::horizontal(),
            badge_pill(format!("{:.0}%", s.sound_volume * 100.0), pal),
        ]
        .align_y(Alignment::Center),
        slider(
            (SOUND_VOLUME_MIN as f32)..=(SOUND_VOLUME_MAX as f32),
            volume_val,
            PanelMessage::SoundVolumeChanged
        )
        .step(0.01_f32)
        .on_release(PanelMessage::SoundVolumeReleased),
    ]
    .spacing(4);

    let audio_visit_card = card_box(
        pal,
        column![
            section_heading("音效与访客反馈 · Audio & Guest Feedback", pal),
            setting_toggle_row(
                "启用音效 · Sound Enabled",
                s.sound_enabled,
                PanelMessage::ToggleSoundEnabled,
                pal,
            ),
            setting_toggle_row(
                "打字音效 · Typing Sound",
                s.typing_sound_enabled,
                PanelMessage::ToggleTypingSound,
                pal,
            ),
            setting_toggle_row(
                "抚摸与打盹呼噜声 · Purr Sound",
                s.idle_purr_enabled,
                PanelMessage::ToggleIdlePurr,
                pal,
            ),
            setting_toggle_row(
                "全局静音 · Mute",
                s.sound_muted,
                PanelMessage::ToggleSoundMuted,
                pal,
            ),
            volume_row,
            rule::horizontal(1),
            setting_toggle_row(
                "访客打字反馈 · Guest Typing Feedback",
                s.visit_guest_show_typing,
                PanelMessage::ToggleGuestTypingFeedback,
                pal,
            ),
            text("在到访好友桌宠旁显示本地打字状态角标与轻拍动作 (visitGuestShowTyping)")
                .size(11)
                .color(pal.text_secondary),
        ]
        .spacing(9)
        .width(Length::Fill)
        .into(),
    );
    sections.push(audio_visit_card);

    column(sections).spacing(10).width(Length::Fill).into()
}

fn hex_swatch_color(hex: &str, fallback: Color) -> Color {
    match parse_hex_rgb_u8(hex) {
        Some([r, g, b]) => Color::from_rgba8(r, g, b, 1.0),
        None => fallback,
    }
}

fn render_wardrobe_accessory_card<'a>(
    item: &'static BuiltinAccessoryMeta,
    equipped: bool,
    swatch_hex: &str,
    pal: UiPalette,
    compact: bool,
) -> Element<'a, PanelMessage> {
    let swatch = hex_swatch_color(swatch_hex, pal.accent_bg);
    let title = if compact {
        format!("{} {}", item.emoji, item.name_zh)
    } else {
        format!("{} {} · {}", item.emoji, item.name_zh, item.name_en)
    };
    let status_label = if equipped {
        if compact {
            "✓ 已戴"
        } else {
            "✓ 已佩戴 · Equipped"
        }
    } else if compact {
        "佩戴"
    } else {
        "点击佩戴 · Equip"
    };

    let next_id = if equipped {
        None
    } else {
        Some(item.id.to_string())
    };

    let header_row = row![
        text("●").size(13).color(swatch),
        text(title)
            .size(13)
            .color(pal.text_primary)
            .width(Length::Fill),
        badge_pill(status_label.to_string(), pal),
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .width(Length::Fill);

    let card_body = column![
        header_row,
        text(item.description_zh).size(11).color(pal.text_secondary),
    ]
    .spacing(4)
    .width(Length::Fill);

    button(card_body)
        .width(Length::Fill)
        .padding([8, 10])
        .on_press(PanelMessage::EquipWardrobeAccessory {
            slot: item.slot,
            item_id: next_id,
        })
        .style(move |_theme, status| {
            if equipped {
                let border_col = match status {
                    button::Status::Hovered | button::Status::Pressed => pal.accent_bg_hover,
                    _ => pal.accent_border,
                };
                button::Style {
                    background: Some(Background::Color(pal.accent_soft_bg)),
                    text_color: pal.text_primary,
                    border: Border {
                        color: border_col,
                        width: 1.4,
                        radius: 10.0.into(),
                    },
                    ..button::Style::default()
                }
            } else {
                secondary_button_style(pal, status)
            }
        })
        .into()
}

fn render_imported_glb_accessory_card<'a>(
    item: &'a WardrobeImportedAccessory,
    item_slot: WardrobeSlot,
    equipped: bool,
    pal: UiPalette,
    compact: bool,
) -> Element<'a, PanelMessage> {
    let slot_tag = format!("{} {}", item_slot.emoji(), item_slot.name_zh());
    let equip_label = if equipped {
        if compact {
            "卸下"
        } else {
            "卸下 · Unequip"
        }
    } else if compact {
        "佩戴"
    } else {
        "佩戴 · Equip"
    };
    let remove_label = if compact {
        "删除"
    } else {
        "删除 · Remove"
    };

    let next_id = if equipped {
        None
    } else {
        Some(item.accessory_id.clone())
    };

    let equip_btn = button(text(equip_label).size(12))
        .padding([4, 9])
        .on_press(PanelMessage::EquipWardrobeAccessory {
            slot: item_slot,
            item_id: next_id,
        })
        .style(move |_theme, status| pill_button_style(pal, equipped, status));

    let remove_btn = button(text(remove_label).size(12))
        .padding([4, 9])
        .on_press(PanelMessage::RemoveWardrobeImportedAccessory(
            item.id.clone(),
        ))
        .style(move |_theme, status| danger_button_style(pal, status));

    let (mode_icon, mode_badge) = match item.community_mode.as_deref() {
        Some("sticker_2d") => ("🖼️", "贴纸 2D/3D"),
        Some("procedural_3d") => ("🧩", "Procedural 3D"),
        _ => ("📦", "GLB 3D"),
    };

    let info_col = column![
        text(format!("{mode_icon} {}", item.name))
            .size(13)
            .color(pal.text_primary),
        row![
            badge_pill(slot_tag, pal),
            badge_pill(mode_badge.to_string(), pal),
        ]
        .spacing(5)
        .wrap(),
    ]
    .spacing(4);

    let bg = if equipped {
        pal.accent_soft_bg
    } else {
        pal.bg_elevated
    };
    let border_col = if equipped {
        pal.accent_border
    } else {
        pal.border_subtle
    };

    container(
        row![info_col, space::horizontal(), equip_btn, remove_btn]
            .spacing(6)
            .align_y(Alignment::Center)
            .wrap(),
    )
    .width(Length::Fill)
    .padding([8, 10])
    .style(move |_theme| container::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            color: border_col,
            width: if equipped { 1.4 } else { 1.0 },
            radius: 10.0.into(),
        },
        ..container::Style::default()
    })
    .into()
}

fn render_wardrobe_tab(
    model: &PanelModel,
    pal: UiPalette,
    compact: bool,
) -> Element<'_, PanelMessage> {
    let mut sections: Vec<Element<'_, PanelMessage>> = Vec::new();
    let s = &model.snapshot.settings;
    let w = &model.snapshot.wardrobe;
    let active_slot = model.active_wardrobe_slot;

    if !model.daemon_connected {
        sections.push(
            container(
                column![
                    text("守护进程已断开 · Daemon Disconnected")
                        .size(13)
                        .color(pal.danger_fg),
                    text("与 kurocat-wayland 后台进程的连接已关闭，装扮变更将无法保存。")
                        .size(11)
                        .color(pal.danger_fg),
                ]
                .spacing(4)
                .width(Length::Fill),
            )
            .width(Length::Fill)
            .padding([9, 11])
            .style(move |_theme| tinted_banner_style(pal.danger_bg, pal.danger_border))
            .into(),
        );
    }

    // 1. 2D / 3D Mode Switcher + EGL Fallback Warning + 2D Mode Informational Notice
    let desired_render_mode = s.render_mode_enum();
    let render_mode_chips: Vec<Element<'_, PanelMessage>> = PANEL_RENDER_MODES
        .into_iter()
        .map(|mode| {
            let selected = desired_render_mode == mode;
            let label = match mode {
                RenderMode::TwoD => "2D (CPU)",
                RenderMode::ThreeD => "3D (EGL)",
            };
            button(text(label).size(12))
                .padding([5, 10])
                .on_press(PanelMessage::SelectRenderMode(mode))
                .style(move |_theme, status| pill_button_style(pal, selected, status))
                .into()
        })
        .collect();

    let active_render_badge = if model.snapshot.render_fallback_notice.is_some() {
        "回退 2D · Fallback".to_string()
    } else {
        match model.snapshot.active_render_mode {
            RenderMode::TwoD => "生效: 2D (CPU)".to_string(),
            RenderMode::ThreeD => "生效: 3D (EGL)".to_string(),
        }
    };

    let mut render_col = column![
        row![
            section_heading("渲染模式 · Render Mode", pal),
            space::horizontal(),
            badge_pill(active_render_badge, pal),
        ]
        .align_y(Alignment::Center),
        row(render_mode_chips).spacing(6).wrap(),
    ]
    .spacing(8)
    .width(Length::Fill);

    if let Some(fallback_msg) = model
        .snapshot
        .render_fallback_notice
        .as_deref()
        .map(str::trim)
        .filter(|msg| !msg.is_empty())
    {
        render_col = render_col.push(
            container(text(fallback_msg).size(11).color(pal.warning_fg))
                .width(Length::Fill)
                .padding([7, 9])
                .style(move |_theme| tinted_banner_style(pal.warning_bg, pal.warning_border)),
        );
    }

    if model.should_show_wardrobe_2d_notice() {
        render_col = render_col.push(
            container(
                column![
                    text("✨ 内置饰品与 2D 贴纸支持 2D / 3D 双模式 · Built-ins & Stickers Render in 2D & 3D")
                        .size(12)
                        .color(pal.info_fg),
                    text(
                        "当前处于 2D (CPU) 渲染模式：全部 12 款官方内置饰品、霓虹电竞耳机以及本地导入的 .png / .webp / .jpg 贴纸均在 2D 与 3D 模式下同步显示；本地 .glb 与 procedural_3d 3D 模型需切换至 3D (EGL) 模式渲染。"
                    )
                    .size(11)
                    .color(pal.info_fg),
                ]
                .spacing(4)
                .width(Length::Fill),
            )
            .width(Length::Fill)
            .padding([8, 10])
            .style(move |_theme| tinted_banner_style(pal.info_bg, pal.info_border)),
        );
    }

    sections.push(card_box(pal, render_col.into()));

    // 2. Built-in 3D Neon Gaming Headset Toggle Card
    let headset_on = w.headset_enabled();
    let headset_badge = if headset_on {
        "已佩戴 · Equipped".to_string()
    } else {
        "未佩戴 · Off".to_string()
    };
    let headset_toggle_label = if compact {
        "🎧 霓虹电竞耳机"
    } else {
        "🎧 霓虹电竞耳机 · Neon Gaming Headset"
    };
    sections.push(card_box(
        pal,
        column![
            row![
                section_heading("独立头戴配件 · Headset", pal),
                space::horizontal(),
                badge_pill(headset_badge, pal),
            ]
            .align_y(Alignment::Center),
            setting_toggle_row(
                headset_toggle_label,
                headset_on,
                PanelMessage::ToggleWardrobeHeadset,
                pal,
            ),
            text(BUILTIN_HEADSET_META.description_zh)
                .size(11)
                .color(pal.text_secondary),
        ]
        .spacing(7)
        .width(Length::Fill)
        .into(),
    ));

    // 3. Slot Filter (`headTop`, `face`, `neck`) + Built-in 3D Accessory Cards + Unequip
    let slot_chips: Vec<Element<'_, PanelMessage>> = PANEL_WARDROBE_SLOTS
        .into_iter()
        .map(|slot| {
            let selected = active_slot == slot;
            let dot = if w.equipped_slot(slot).is_some() {
                " ●"
            } else {
                ""
            };
            let label = if compact {
                format!("{} {}{}", slot.emoji(), slot.name_zh(), dot)
            } else {
                format!(
                    "{} {} ({}){}",
                    slot.emoji(),
                    slot.name_zh(),
                    slot.as_wire_str(),
                    dot
                )
            };
            button(text(label).size(12))
                .padding([6, 10])
                .on_press(PanelMessage::SelectWardrobeSlot(slot))
                .style(move |_theme, status| pill_button_style(pal, selected, status))
                .into()
        })
        .collect();

    let equipped_id = w.equipped_slot(active_slot);
    let equipped_meta = equipped_id.and_then(builtin_accessory_meta);
    let equipped_imported = equipped_id.and_then(|id| w.imported_accessory_for_id(id));
    let equipped_summary = match (equipped_id, equipped_meta, equipped_imported) {
        (_, Some(meta), _) => format!("当前: {} {}", meta.emoji, meta.name_zh),
        (_, None, Some(imp)) => {
            let icon = match imp.community_mode.as_deref() {
                Some("sticker_2d") => "🖼️",
                Some("procedural_3d") => "🧩",
                _ => "📦",
            };
            format!("当前: {icon} {}", imp.name)
        }
        (Some(custom_id), None, None) => format!("当前: {custom_id}"),
        (None, None, None) => "当前: 未佩戴 · Empty".to_string(),
    };

    let unequip_label = if compact {
        "✕ 不佩戴"
    } else {
        "✕ 不佩戴 · Unequip"
    };
    let unequip_btn = button(text(unequip_label).size(12))
        .padding([5, 10])
        .on_press(PanelMessage::EquipWardrobeAccessory {
            slot: active_slot,
            item_id: None,
        })
        .style(move |_theme, status| pill_button_style(pal, equipped_id.is_none(), status));

    let slot_status_row: Element<'_, PanelMessage> = if compact {
        column![
            badge_pill(equipped_summary, pal),
            unequip_btn.width(Length::Fill),
        ]
        .spacing(6)
        .into()
    } else {
        row![
            badge_pill(equipped_summary, pal),
            space::horizontal(),
            unequip_btn,
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .into()
    };

    let (eff_primary_hex, _eff_accent_hex) = w.effective_slot_colors(active_slot);
    let slot_items = builtin_accessories_for_slot(active_slot);
    let mut item_cards = column![].spacing(7).width(Length::Fill);
    for item in slot_items {
        let is_equipped = equipped_id == Some(item.id);
        let swatch_hex = if is_equipped {
            eff_primary_hex.as_str()
        } else {
            item.default_color
        };
        item_cards = item_cards.push(render_wardrobe_accessory_card(
            item,
            is_equipped,
            swatch_hex,
            pal,
            compact,
        ));
    }

    sections.push(card_box(
        pal,
        column![
            section_heading("装扮槽位与内置饰品 · Built-in Accessories", pal),
            row(slot_chips).spacing(6).wrap(),
            slot_status_row,
            rule::horizontal(1),
            item_cards,
        ]
        .spacing(8)
        .width(Length::Fill)
        .into(),
    ));

    // 4. Color Presets + X / Y / Scale Adjustment Sliders + Reset Slot Button
    let custom_col = w.slot_color(active_slot);
    let custom_acc = w.slot_accent(active_slot);

    let default_color_selected = custom_col.is_none();
    let default_color_label = if compact {
        "默认色"
    } else {
        "默认配色 · Default"
    };
    let mut color_chips: Vec<Element<'_, PanelMessage>> =
        Vec::with_capacity(WARDROBE_COLOR_PRESETS.len() + 1);
    color_chips.push(
        button(text(default_color_label).size(12))
            .padding([5, 9])
            .on_press(PanelMessage::SelectWardrobeColor {
                slot: active_slot,
                color: String::new(),
                accent: None,
            })
            .style(move |_theme, status| pill_button_style(pal, default_color_selected, status))
            .into(),
    );

    for preset in WARDROBE_COLOR_PRESETS {
        let preset_selected = custom_col.is_some_and(|c| c.eq_ignore_ascii_case(preset.color))
            && custom_acc
                .map(|a| a.eq_ignore_ascii_case(preset.accent))
                .unwrap_or(true);
        let p_col = hex_swatch_color(preset.color, pal.accent_bg);
        let p_acc = hex_swatch_color(preset.accent, pal.pin_active_fg);
        let label = if compact {
            preset.name_zh.to_string()
        } else {
            format!("{} · {}", preset.name_zh, preset.name_en)
        };
        color_chips.push(
            button(
                row![
                    text("●").size(12).color(p_col),
                    text("●").size(10).color(p_acc),
                    text(label).size(12),
                ]
                .spacing(4)
                .align_y(Alignment::Center),
            )
            .padding([5, 9])
            .on_press(PanelMessage::SelectWardrobeColor {
                slot: active_slot,
                color: preset.color.to_string(),
                accent: Some(preset.accent.to_string()),
            })
            .style(move |_theme, status| pill_button_style(pal, preset_selected, status))
            .into(),
        );
    }

    let tf = w.slot_transform(active_slot);
    let x_row = column![
        row![
            text("水平偏移 · Offset X").size(13).color(pal.text_primary),
            space::horizontal(),
            badge_pill(format!("{:+.2}", tf.x), pal),
        ]
        .align_y(Alignment::Center),
        slider(
            WARDROBE_OFFSET_MIN..=WARDROBE_OFFSET_MAX,
            tf.x,
            PanelMessage::WardrobeOffsetXChanged,
        )
        .step(0.01_f32)
        .on_release(PanelMessage::WardrobeTransformReleased),
    ]
    .spacing(4);

    let y_row = column![
        row![
            text("垂直偏移 · Offset Y").size(13).color(pal.text_primary),
            space::horizontal(),
            badge_pill(format!("{:+.2}", tf.y), pal),
        ]
        .align_y(Alignment::Center),
        slider(
            WARDROBE_OFFSET_MIN..=WARDROBE_OFFSET_MAX,
            tf.y,
            PanelMessage::WardrobeOffsetYChanged,
        )
        .step(0.01_f32)
        .on_release(PanelMessage::WardrobeTransformReleased),
    ]
    .spacing(4);

    let scale_row = column![
        row![
            text("饰品缩放 · Scale").size(13).color(pal.text_primary),
            space::horizontal(),
            badge_pill(format!("{:.2}x", tf.scale), pal),
        ]
        .align_y(Alignment::Center),
        slider(
            WARDROBE_SCALE_MIN..=WARDROBE_SCALE_MAX,
            tf.scale,
            PanelMessage::WardrobeScaleChanged,
        )
        .step(0.01_f32)
        .on_release(PanelMessage::WardrobeTransformReleased),
    ]
    .spacing(4);

    let reset_slot_label = if compact {
        "↺ 重置当前槽位配色与位置"
    } else {
        "↺ 重置当前槽位配色与位置 · Reset Slot Style & Transform"
    };
    let reset_slot_btn = button(text(reset_slot_label).size(12))
        .padding([6, 11])
        .on_press(PanelMessage::ResetWardrobeSlot(active_slot))
        .style(move |_theme, status| secondary_button_style(pal, status));

    let style_heading = if compact {
        format!("配色与位置微调 ({})", active_slot.name_zh())
    } else {
        format!(
            "配色与位置微调 ({}) · Color & Transform",
            active_slot.name_zh()
        )
    };

    sections.push(card_box(
        pal,
        column![
            section_heading(&style_heading, pal),
            text("预设配色 · Color Presets")
                .size(12)
                .color(pal.text_secondary),
            row(color_chips).spacing(6).wrap(),
            rule::horizontal(1),
            x_row,
            y_row,
            scale_row,
            rule::horizontal(1),
            reset_slot_btn,
        ]
        .spacing(9)
        .width(Length::Fill)
        .into(),
    ));

    // 5. Local `.glb` (3D) & `.png`/`.webp`/`.jpg` Sticker (2D + 3D) Import & Imported Accessories List
    let import_slot_badge = format!(
        "目标槽位: {} {}",
        active_slot.emoji(),
        active_slot.name_zh()
    );
    let dropzone_text = if model.wardrobe_file_hovered {
        "📥 松开鼠标即可导入 .glb (3D) 或 .png/.webp/.jpg 贴纸 (2D+3D) 至当前槽位 · Release to import into active slot"
    } else {
        "📥 将本地 .glb 模型 (3D, ≤ 12 MiB) 或 .png / .webp / .jpg 贴纸 (2D+3D, ≤ 4 MiB, ≤ 2048 px) 拖入窗口自动导入，或在下方输入路径 / file:// 地址"
    };
    let (dz_bg, dz_border, dz_fg) = if model.wardrobe_file_hovered {
        (pal.accent_soft_bg, pal.accent_border, pal.text_primary)
    } else {
        (pal.bg_elevated, pal.border_strong, pal.text_secondary)
    };
    let dropzone_box = container(text(dropzone_text).size(11).color(dz_fg))
        .width(Length::Fill)
        .padding([9, 10])
        .style(move |_theme| tinted_banner_style(dz_bg, dz_border));

    let glb_path_input = text_input(
        "输入本地 .glb 或 .png/.webp/.jpg 路径（如 ~/Stickers/bow.png）…",
        &model.wardrobe_glb_path_input,
    )
    .on_input(PanelMessage::WardrobeGlbPathInputChanged)
    .on_submit(PanelMessage::SubmitWardrobeGlbImport)
    .size(13)
    .padding([6, 8])
    .width(Length::Fill);

    let import_btn_label = if compact {
        "导入"
    } else {
        "导入 · Import"
    };
    let import_glb_btn = button(text(import_btn_label).size(12))
        .padding([6, 11])
        .on_press(PanelMessage::SubmitWardrobeGlbImport)
        .style(move |_theme, status| primary_button_style(pal, status));

    let mut glb_col = column![
        row![
            section_heading("本地饰品导入 (.glb / 贴纸) · Local Asset Import", pal),
            space::horizontal(),
            badge_pill(import_slot_badge, pal),
        ]
        .align_y(Alignment::Center)
        .wrap(),
        dropzone_box,
        row![glb_path_input, import_glb_btn]
            .spacing(6)
            .align_y(Alignment::Center),
    ]
    .spacing(8)
    .width(Length::Fill);

    if let Some(err_msg) = model
        .wardrobe_glb_error
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
    {
        glb_col = glb_col.push(
            container(text(err_msg).size(11).color(pal.danger_fg))
                .width(Length::Fill)
                .padding([7, 9])
                .style(move |_theme| tinted_banner_style(pal.danger_bg, pal.danger_border)),
        );
    } else if let Some(notice_msg) = model
        .snapshot
        .wardrobe_notice
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
    {
        let lower = notice_msg.to_ascii_lowercase();
        let is_err = notice_msg.contains("失败")
            || lower.contains("fail")
            || lower.contains("error")
            || lower.contains("invalid");
        let (nbg, nborder, nfg) = if is_err {
            (pal.danger_bg, pal.danger_border, pal.danger_fg)
        } else {
            (pal.info_bg, pal.info_border, pal.info_fg)
        };
        glb_col = glb_col.push(
            container(text(notice_msg).size(11).color(nfg))
                .width(Length::Fill)
                .padding([7, 9])
                .style(move |_theme| tinted_banner_style(nbg, nborder)),
        );
    }

    let imported_sidecars = w.imported_sidecar_accessories(None);
    glb_col = glb_col.push(rule::horizontal(1));
    if imported_sidecars.is_empty() {
        glb_col = glb_col.push(
            text("尚未导入自定义饰品；可拖入或输入 .glb (3D) 或 .png / .webp / .jpg 贴纸 (2D + 3D 双模式) 自动挂载至所选槽位。")
                .size(11)
                .color(pal.text_secondary),
        );
    } else {
        let mut imported_list = column![].spacing(7).width(Length::Fill);
        for item in imported_sidecars {
            if let Some(item_slot) = WardrobeSlot::from_wire_str(&item.slot) {
                let is_equipped = w
                    .equipped_slot(item_slot)
                    .is_some_and(|eq| eq == item.accessory_id || eq == item.id);
                imported_list = imported_list.push(render_imported_glb_accessory_card(
                    item,
                    item_slot,
                    is_equipped,
                    pal,
                    compact,
                ));
            }
        }
        glb_col = glb_col.push(imported_list);
    }

    sections.push(card_box(pal, glb_col.into()));

    column(sections).spacing(10).width(Length::Fill).into()
}

fn render_visit_tab(
    model: &PanelModel,
    pal: UiPalette,
    compact: bool,
) -> Element<'_, PanelMessage> {
    let mut sections: Vec<Element<'_, PanelMessage>> = Vec::new();
    let v = &model.snapshot.visit;

    // 1. Connection Status, Own UID & Door Policy Card
    let (conn_dot_color, conn_text, conn_btn_label) = match v.connection {
        VisitConnectionState::Online => (pal.success, "● 在线 Online", "断开 · Disconnect"),
        VisitConnectionState::Connecting => {
            (pal.warning_border, "◌ 连接中 Connecting", "取消 · Cancel")
        }
        VisitConnectionState::Reconnecting => (
            pal.warning_border,
            "↻ 重连中 Reconnecting",
            "断开 · Disconnect",
        ),
        VisitConnectionState::Offline => (pal.text_secondary, "○ 离线 Offline", "连接 · Connect"),
    };

    let stats_text = match v.rtt_ms {
        Some(rtt) => format!("在线 {} · {} ms", v.online_count, rtt),
        None => format!("在线 {}", v.online_count),
    };

    let conn_btn = button(text(conn_btn_label).size(12))
        .padding([5, 10])
        .on_press(PanelMessage::ToggleVisitConnection)
        .style(move |_theme, status| {
            if v.connection == VisitConnectionState::Offline {
                primary_button_style(pal, status)
            } else {
                secondary_button_style(pal, status)
            }
        });

    let status_header = row![
        text(conn_text).size(13).color(conn_dot_color),
        badge_pill(stats_text, pal),
        space::horizontal(),
        conn_btn,
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .wrap();

    let display_uid = if v.my_uid.trim().is_empty() {
        "未分配 · Pending"
    } else {
        v.my_uid.trim()
    };
    let copy_label = if model.uid_copied_feedback {
        "✓ 已复制 Copied"
    } else if compact {
        "复制 UID"
    } else {
        "复制 UID · Copy"
    };
    let mut copy_btn = button(text(copy_label).size(12))
        .padding([5, 10])
        .style(move |_theme, status| secondary_button_style(pal, status));
    if !v.my_uid.trim().is_empty() {
        copy_btn = copy_btn.on_press(PanelMessage::CopyOwnUid);
    }

    let uid_row = row![
        text("我的 UID:").size(12).color(pal.text_secondary),
        badge_pill(display_uid.to_string(), pal),
        space::horizontal(),
        copy_btn,
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .wrap();

    let nick_input = text_input("串门昵称 (最多 16 字)…", &model.visit_nick_input)
        .on_input(PanelMessage::VisitNickInputChanged)
        .on_submit(PanelMessage::SubmitVisitNick)
        .size(13)
        .padding([5, 8])
        .width(Length::Fill);
    let nick_save_label = if compact { "保存" } else { "保存 · Save" };
    let nick_save_btn = button(text(nick_save_label).size(12))
        .padding([5, 10])
        .on_press(PanelMessage::SubmitVisitNick)
        .style(move |_theme, status| secondary_button_style(pal, status));
    let nick_row = column![
        text("我的昵称 · Visit Nickname")
            .size(12)
            .color(pal.text_secondary),
        row![nick_input, nick_save_btn]
            .spacing(6)
            .align_y(Alignment::Center),
    ]
    .spacing(4)
    .width(Length::Fill);

    let door_chips: Vec<Element<'_, PanelMessage>> = DoorPolicy::ALL
        .into_iter()
        .map(|policy| {
            let active = model.door_policy == policy;
            let label = match policy {
                DoorPolicy::Open => "开放 open",
                DoorPolicy::Friends => "仅好友 friends",
                DoorPolicy::Closed => "免打扰 closed",
            };
            button(text(label).size(12))
                .padding([5, 10])
                .on_press(PanelMessage::SelectDoorPolicy(policy))
                .style(move |_theme, status| pill_button_style(pal, active, status))
                .into()
        })
        .collect();

    let mut status_col = column![
        section_heading("联机串门 · Online Visit", pal),
        status_header,
        uid_row,
        nick_row,
        rule::horizontal(1),
        text("门禁策略 · Door Policy")
            .size(12)
            .color(pal.text_secondary),
        row(door_chips).spacing(6).wrap(),
    ]
    .spacing(8)
    .width(Length::Fill);

    if let Some(notice) = v.notice.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        status_col = status_col.push(
            container(text(notice).size(12).color(pal.info_fg))
                .width(Length::Fill)
                .padding([6, 8])
                .style(move |_theme| tinted_banner_style(pal.info_bg, pal.info_border)),
        );
    }

    sections.push(card_box(pal, status_col.into()));

    // 2. Incoming / Outgoing Knock Banner (when present)
    if let Some(knocker) = &v.incoming_knock_from {
        let who = friend_display_label(knocker);
        let knock_card = container(
            column![
                text(format!("🔔 {who} 正在敲门串门！ · Incoming Knock"))
                    .size(13)
                    .color(pal.warning_fg),
                row![
                    button(text("接受 · Accept").size(12))
                        .padding([6, 12])
                        .on_press(PanelMessage::ReplyIncomingKnock(true))
                        .style(move |_theme, status| primary_button_style(pal, status)),
                    button(text("婉拒 · Decline").size(12))
                        .padding([6, 12])
                        .on_press(PanelMessage::ReplyIncomingKnock(false))
                        .style(move |_theme, status| secondary_button_style(pal, status)),
                ]
                .spacing(8)
                .wrap(),
            ]
            .spacing(8)
            .width(Length::Fill),
        )
        .width(Length::Fill)
        .padding(10)
        .style(move |_theme| tinted_banner_style(pal.warning_bg, pal.warning_border));
        sections.push(knock_card.into());
    } else if v.phase == VisitSessionPhase::OutgoingKnock {
        let outgoing_card = container(
            row![
                text("🚪 正在敲门等待好友回应… · Knocking…")
                    .size(12)
                    .color(pal.info_fg),
                space::horizontal(),
                button(text("取消 · Cancel").size(12))
                    .padding([5, 10])
                    .on_press(PanelMessage::CancelOutgoingKnock)
                    .style(move |_theme, status| secondary_button_style(pal, status)),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .wrap(),
        )
        .width(Length::Fill)
        .padding(10)
        .style(move |_theme| tinted_banner_style(pal.info_bg, pal.info_border));
        sections.push(outgoing_card.into());
    }

    // 3. Active Visit Banner + All 7 Dock Modes + Companion Prop Picker + Leave
    sections.push(render_active_visit_card(model, pal));
    sections.push(render_companion_prop_card(model, pal, compact));

    // 3b. Pending Incoming UID Friend Requests Banner (when present)
    if !v.pending_friend_requests.is_empty() {
        let mut req_list = column![section_heading(
            &format!(
                "📩 待处理好友申请 · Friend Requests ({})",
                v.pending_friend_requests.len()
            ),
            pal
        )]
        .spacing(7)
        .width(Length::Fill);

        for req in &v.pending_friend_requests {
            req_list = req_list.push(render_pending_friend_request_row(req, pal, compact));
        }
        sections.push(
            container(req_list)
                .width(Length::Fill)
                .padding(10)
                .style(move |_theme| tinted_banner_style(pal.warning_bg, pal.warning_border))
                .into(),
        );
    }

    // 4. Friends List + Send UID Friend Request Card
    let uid_input = text_input("输入好友 UID (如 KC-7K9M3P2)…", &model.add_friend_uid_input)
        .on_input(PanelMessage::FriendUidInputChanged)
        .on_submit(PanelMessage::SubmitAddFriend)
        .size(13)
        .padding([6, 8])
        .width(Length::Fill);

    let note_input = text_input(
        "好友申请附言 (可选 · Optional note)…",
        &model.add_friend_note_input,
    )
    .on_input(PanelMessage::FriendNoteInputChanged)
    .on_submit(PanelMessage::SubmitAddFriend)
    .size(12)
    .padding([5, 8])
    .width(Length::Fill);

    let add_btn_label = if compact {
        "申请"
    } else {
        "加好友 · Request"
    };
    let add_btn = button(text(add_btn_label).size(12))
        .padding([6, 11])
        .on_press(PanelMessage::SubmitAddFriend)
        .style(move |_theme, status| primary_button_style(pal, status));

    let mut friends_col = column![
        row![
            section_heading(&format!("好友列表 · Friends ({})", v.friends.len()), pal),
            space::horizontal(),
            button(text("↻ 刷新").size(11))
                .padding([4, 8])
                .on_press(PanelMessage::RefreshFriends)
                .style(move |_theme, status| secondary_button_style(pal, status)),
        ]
        .align_y(Alignment::Center),
        row![uid_input, add_btn]
            .spacing(6)
            .align_y(Alignment::Center),
        note_input,
    ]
    .spacing(8)
    .width(Length::Fill);

    if let Some(err) = &model.add_friend_error {
        friends_col = friends_col.push(text(err).size(11).color(pal.danger_fg));
    }

    if v.friends.is_empty() {
        friends_col = friends_col.push(
            text("暂无好友，添加好友 UID 后即可敲门串门 · No friends saved yet")
                .size(12)
                .color(pal.text_secondary),
        );
    } else {
        let mut list_col = column![].spacing(6).width(Length::Fill);
        for friend in &v.friends {
            list_col = list_col.push(render_friend_row(friend, pal, compact));
        }
        friends_col = friends_col.push(list_col);
    }

    sections.push(card_box(pal, friends_col.into()));

    // 5. Fallback Quick Chat Input Card (supports fcitx5 Chinese IME cleanly everywhere)
    let chat_input = text_input("输入聊天内容 (支持 fcitx5 中文)…", &model.chat_input)
        .on_input(PanelMessage::ChatInputChanged)
        .on_submit(PanelMessage::SubmitChat)
        .size(13)
        .padding([6, 8])
        .width(Length::Fill);

    let send_label = if compact { "发送" } else { "发送 · Send" };
    let send_btn = button(text(send_label).size(12))
        .padding([6, 11])
        .on_press(PanelMessage::SubmitChat)
        .style(move |_theme, status| primary_button_style(pal, status));

    let inline_host_label = if compact {
        "💬 桌宠原位输入"
    } else {
        "💬 在桌宠唤起内联输入 · Inline Chat on Pet"
    };
    let mut inline_actions = row![button(text(inline_host_label).size(12))
        .padding([5, 10])
        .on_press(PanelMessage::OpenInlineChat { guest: false })
        .style(move |_theme, status| secondary_button_style(pal, status)),]
    .spacing(6);
    if model.has_active_visit() {
        let inline_guest_label = if compact {
            "💬 访客原位输入"
        } else {
            "💬 在访客唤起 · Inline Chat on Guest"
        };
        inline_actions = inline_actions.push(
            button(text(inline_guest_label).size(12))
                .padding([5, 10])
                .on_press(PanelMessage::OpenInlineChat { guest: true })
                .style(move |_theme, status| secondary_button_style(pal, status)),
        );
    }
    let inline_actions = inline_actions.wrap();

    let chat_card = card_box(
        pal,
        column![
            section_heading("快捷聊天 · Quick Chat", pal),
            row![chat_input, send_btn]
                .spacing(6)
                .align_y(Alignment::Center),
            inline_actions,
            text(
                "💡 提示：直接点击主桌宠或到访好友的键盘 / 名牌，也可在对应猫咪原位唤起内联输入框（回车发送 / Esc 关闭） · Tip: Click the pet's or guest's keyboard/name tag to open inline chat directly on that surface."
            )
            .size(11)
            .color(pal.text_secondary),
        ]
        .spacing(7)
        .width(Length::Fill)
        .into(),
    );
    sections.push(chat_card);

    column(sections).spacing(10).width(Length::Fill).into()
}

fn render_active_visit_card<'a>(
    model: &'a PanelModel,
    pal: UiPalette,
) -> Element<'a, PanelMessage> {
    let v = &model.snapshot.visit;
    let active = model.has_active_visit();

    let dock_chips: Vec<Element<'_, PanelMessage>> = PANEL_DOCK_MODES
        .into_iter()
        .map(|mode| {
            let selected = v.dock_mode == mode;
            let label = match mode {
                GuestDockMode::Beside => "并排 beside",
                GuestDockMode::Free => "自由 free",
                GuestDockMode::Stack => "叠猫猫 stack",
                GuestDockMode::StackHostTop => "主猫在上 stack-host-top",
                GuestDockMode::CoType => "共敲键盘 co-type",
                GuestDockMode::EdgeLeft => "靠左边缘 edge-left",
                GuestDockMode::EdgeRight => "靠右边缘 edge-right",
            };
            button(text(label).size(12))
                .padding([5, 9])
                .on_press(PanelMessage::SelectDockMode(mode))
                .style(move |_theme, status| pill_button_style(pal, selected, status))
                .into()
        })
        .collect();

    if active {
        let guest_name = v
            .active_guest_nick
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("好友 · Guest");
        let guest_uid = v.active_guest_uid.as_deref().unwrap_or("");
        let guest_label = if guest_uid.is_empty() {
            format!("🐾 串门进行中：{guest_name}")
        } else {
            format!("🐾 串门进行中：{guest_name} ({guest_uid})")
        };

        let leave_btn = button(text("离开 · Leave").size(12))
            .padding([5, 10])
            .on_press(PanelMessage::LeaveVisit)
            .style(move |_theme, status| danger_button_style(pal, status));

        container(
            column![
                row![
                    text(guest_label).size(13).color(pal.text_primary),
                    space::horizontal(),
                    leave_btn,
                ]
                .spacing(6)
                .align_y(Alignment::Center)
                .wrap(),
                text("停靠模式 · Dock Mode")
                    .size(12)
                    .color(pal.text_secondary),
                row(dock_chips).spacing(6).wrap(),
            ]
            .spacing(8)
            .width(Length::Fill),
        )
        .width(Length::Fill)
        .padding(11)
        .style(move |_theme| tinted_banner_style(pal.accent_soft_bg, pal.accent_border))
        .into()
    } else {
        card_box(
            pal,
            column![
                section_heading("访客停靠布局 · Guest Dock Mode", pal),
                text("当前无活跃串门房间，可预先选择访客停靠位置")
                    .size(11)
                    .color(pal.text_secondary),
                row(dock_chips).spacing(6).wrap(),
            ]
            .spacing(7)
            .width(Length::Fill)
            .into(),
        )
    }
}

fn render_companion_prop_card<'a>(
    model: &'a PanelModel,
    pal: UiPalette,
    compact: bool,
) -> Element<'a, PanelMessage> {
    let active_prop = model.snapshot.visit.my_prop;
    let prop_chips: Vec<Element<'_, PanelMessage>> = PANEL_COMPANION_PROPS
        .into_iter()
        .map(|prop| {
            let selected = active_prop == prop;
            let label = match (prop, compact) {
                (CompanionProp::Cushion, true) => "软垫",
                (CompanionProp::Cushion, false) => "软垫 · Cushion",
                (CompanionProp::Pure, true) => "纯猫",
                (CompanionProp::Pure, false) => "纯猫无道具 · Pure",
                (CompanionProp::Keyboard, true) => "键盘",
                (CompanionProp::Keyboard, false) => "小键盘 · Keyboard",
                (CompanionProp::Book, true) => "书本",
                (CompanionProp::Book, false) => "阅读书本 · Book",
                (CompanionProp::Cafe, true) => "咖啡",
                (CompanionProp::Cafe, false) => "咖啡下午茶 · Cafe",
                (CompanionProp::Scratcher, true) => "猫抓板",
                (CompanionProp::Scratcher, false) => "猫抓板 · Scratcher",
            };
            button(text(label).size(12))
                .padding([5, 9])
                .on_press(PanelMessage::SelectCompanionProp(prop))
                .style(move |_theme, status| pill_button_style(pal, selected, status))
                .into()
        })
        .collect();

    card_box(
        pal,
        column![
            section_heading("串门伴手道具 · Companion Prop", pal),
            row(prop_chips).spacing(6).wrap(),
        ]
        .spacing(7)
        .width(Length::Fill)
        .into(),
    )
}

fn render_pending_friend_request_row<'a>(
    req: &'a PendingFriendRequest,
    pal: UiPalette,
    compact: bool,
) -> Element<'a, PanelMessage> {
    let accept_label = if compact {
        "接受"
    } else {
        "接受 · Accept"
    };
    let decline_label = if compact {
        "婉拒"
    } else {
        "婉拒 · Decline"
    };

    let accept_btn = button(text(accept_label).size(12))
        .padding([5, 10])
        .on_press(PanelMessage::ReplyFriendRequest {
            req_id: req.req_id.clone(),
            from_uid: req.from_uid.clone(),
            accept: true,
        })
        .style(move |_theme, status| primary_button_style(pal, status));

    let decline_btn = button(text(decline_label).size(12))
        .padding([5, 10])
        .on_press(PanelMessage::ReplyFriendRequest {
            req_id: req.req_id.clone(),
            from_uid: req.from_uid.clone(),
            accept: false,
        })
        .style(move |_theme, status| secondary_button_style(pal, status));

    let who = if req.from_nick.trim().is_empty() {
        req.from_uid.clone()
    } else {
        format!("{} ({})", req.from_nick.trim(), req.from_uid)
    };

    let mut info_col = column![text(who).size(13).color(pal.text_primary)].spacing(2);
    if !req.note.trim().is_empty() {
        info_col = info_col.push(
            text(format!("「{}」", req.note.trim()))
                .size(11)
                .color(pal.text_secondary),
        );
    }

    container(
        row![info_col, space::horizontal(), accept_btn, decline_btn]
            .spacing(6)
            .align_y(Alignment::Center)
            .wrap(),
    )
    .width(Length::Fill)
    .padding([7, 9])
    .style(move |_theme| container::Style {
        background: Some(Background::Color(pal.bg_card)),
        border: Border {
            color: pal.border_subtle,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..container::Style::default()
    })
    .into()
}

fn render_friend_row<'a>(
    friend: &'a VisitFriendSummary,
    pal: UiPalette,
    compact: bool,
) -> Element<'a, PanelMessage> {
    let dot_color = if friend.online {
        pal.success
    } else {
        pal.text_secondary
    };
    let dot = if friend.online { "●" } else { "○" };
    let name = friend_display_label(friend);
    let knock_label = if compact { "敲门" } else { "敲门 · Knock" };

    let knock_btn = button(text(knock_label).size(12))
        .padding([4, 9])
        .on_press(PanelMessage::KnockFriend(friend.uid.clone()))
        .style(move |_theme, status| pill_button_style(pal, friend.online, status));

    let remove_btn = button(text("×").size(12))
        .padding([4, 8])
        .on_press(PanelMessage::RemoveFriend(friend.uid.clone()))
        .style(move |_theme, status| secondary_button_style(pal, status));

    container(
        row![
            text(dot).size(13).color(dot_color),
            column![
                text(name).size(13).color(pal.text_primary),
                text(&friend.uid).size(11).color(pal.text_secondary),
            ]
            .spacing(1),
            space::horizontal(),
            knock_btn,
            remove_btn,
        ]
        .spacing(7)
        .align_y(Alignment::Center)
        .wrap(),
    )
    .width(Length::Fill)
    .padding([7, 9])
    .style(move |_theme| container::Style {
        background: Some(Background::Color(pal.bg_elevated)),
        border: Border {
            color: pal.border_subtle,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..container::Style::default()
    })
    .into()
}

fn friend_display_label(friend: &VisitFriendSummary) -> String {
    if let Some(remark) = friend
        .remark
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return remark.to_string();
    }
    let nick = friend.nick.trim();
    if nick.is_empty() {
        friend.uid.clone()
    } else {
        nick.to_string()
    }
}

fn render_desk_appearance_card(
    model: &PanelModel,
    pal: UiPalette,
    compact: bool,
) -> Element<'_, PanelMessage> {
    let s = &model.snapshot.settings;
    let active_collar = s.collar_color();
    let cur_breed = breed_palette(model.active_breed_id());

    let collar_chips: Vec<Element<'_, PanelMessage>> = CollarColor::ALL
        .into_iter()
        .map(|color| {
            let selected = active_collar == color;
            let (zh, en) = match color {
                CollarColor::None => ("无", "None"),
                CollarColor::Red => ("红", "Red"),
                CollarColor::Blue => ("蓝", "Blue"),
                CollarColor::Pink => ("粉", "Pink"),
                CollarColor::Green => ("绿", "Green"),
            };
            let label = if compact {
                zh.to_string()
            } else {
                format!("{zh} · {en}")
            };
            let content: Element<'_, PanelMessage> = if let Some((fill, _)) = color.strap_colors() {
                let dot = Color::from_rgba8(fill[0], fill[1], fill[2], 1.0);
                row![text("●").size(12).color(dot), text(label).size(12)]
                    .spacing(5)
                    .align_y(Alignment::Center)
                    .into()
            } else {
                text(label).size(12).into()
            };

            button(content)
                .padding([5, 9])
                .on_press(PanelMessage::SelectCollarColor(color))
                .style(move |_theme, status| pill_button_style(pal, selected, status))
                .into()
        })
        .collect();

    let tag_heading = if compact {
        format!("猫咪名牌 ({})", cur_breed.name_zh)
    } else {
        format!("猫咪名牌 · Name Tag ({})", cur_breed.name_zh)
    };
    let active_tag_badge = match s.visible_cat_name_tag(&s.cat_breed) {
        Some(tag) => tag,
        None if !s.cat_name_tag_name(&s.cat_breed).is_empty() => "已隐藏 Hidden".to_string(),
        None => "未设置 Off".to_string(),
    };
    let tag_input = text_input("输入当前品种名牌 (留空不显示)…", &model.cat_name_tag_input)
        .on_input(PanelMessage::CatNameTagInputChanged)
        .on_submit(PanelMessage::SubmitCatNameTag)
        .size(13)
        .padding([6, 8])
        .width(Length::Fill);

    let apply_label = if compact { "保存" } else { "保存 · Save" };
    let tag_save_btn = button(text(apply_label).size(12))
        .padding([6, 11])
        .on_press(PanelMessage::SubmitCatNameTag)
        .style(move |_theme, status| secondary_button_style(pal, status));

    let desired_render_mode = s.render_mode_enum();
    let render_mode_chips: Vec<Element<'_, PanelMessage>> = PANEL_RENDER_MODES
        .into_iter()
        .map(|mode| {
            let selected = desired_render_mode == mode;
            let label = match mode {
                RenderMode::TwoD => "2D (CPU)",
                RenderMode::ThreeD => "3D (EGL)",
            };
            button(text(label).size(12))
                .padding([5, 10])
                .on_press(PanelMessage::SelectRenderMode(mode))
                .style(move |_theme, status| pill_button_style(pal, selected, status))
                .into()
        })
        .collect();

    let active_render_badge = if model.snapshot.render_fallback_notice.is_some() {
        "回退 2D · Fallback".to_string()
    } else {
        match model.snapshot.active_render_mode {
            RenderMode::TwoD => "生效: 2D (CPU)".to_string(),
            RenderMode::ThreeD => "生效: 3D (EGL)".to_string(),
        }
    };

    let render_fallback_hint: Option<Element<'_, PanelMessage>> = model
        .snapshot
        .render_fallback_notice
        .as_deref()
        .map(str::trim)
        .filter(|msg| !msg.is_empty())
        .map(|msg| {
            container(text(msg).size(11).color(pal.warning_fg))
                .padding([6, 8])
                .width(Length::Fill)
                .style(move |_theme| container::Style {
                    background: Some(Background::Color(pal.warning_bg)),
                    border: Border {
                        color: pal.warning_border,
                        width: 1.0,
                        radius: 7.0.into(),
                    },
                    ..Default::default()
                })
                .into()
        });

    let active_orientation = s.keyboard_orientation_mode();
    let orientation_chips: Vec<Element<'_, PanelMessage>> = PANEL_KEYBOARD_ORIENTATIONS
        .into_iter()
        .map(|orientation| {
            let selected = active_orientation == orientation;
            let label = match (orientation, compact) {
                (KeyboardOrientation::Cat, true) => "面向小猫",
                (KeyboardOrientation::Cat, false) => "面向小猫 · cat",
                (KeyboardOrientation::Viewer, true) => "面向屏幕",
                (KeyboardOrientation::Viewer, false) => "面向屏幕 · viewer",
            };
            button(text(label).size(12))
                .padding([5, 9])
                .on_press(PanelMessage::SelectKeyboardOrientation(orientation))
                .style(move |_theme, status| pill_button_style(pal, selected, status))
                .into()
        })
        .collect();

    let active_tail_mode = s.tail_key_mode();
    let tail_mode_chips: Vec<Element<'_, PanelMessage>> = PANEL_TAIL_KEY_MODES
        .into_iter()
        .map(|mode| {
            let selected = active_tail_mode == mode;
            let label = match (mode, compact) {
                (TailKeyMode::Smart, true) => "智能",
                (TailKeyMode::Smart, false) => "智能 · smart",
                (TailKeyMode::Edge, true) => "边缘",
                (TailKeyMode::Edge, false) => "边缘 · edge",
                (TailKeyMode::Off, true) => "关闭",
                (TailKeyMode::Off, false) => "关闭 · off",
                (TailKeyMode::Custom, true) => "自定义",
                (TailKeyMode::Custom, false) => "自定义 · custom",
            };
            button(text(label).size(12))
                .padding([5, 9])
                .on_press(PanelMessage::SelectTailKeyMode(mode))
                .style(move |_theme, status| pill_button_style(pal, selected, status))
                .into()
        })
        .collect();

    let tail_heading: Element<'_, PanelMessage> = if active_tail_mode == TailKeyMode::Custom {
        row![
            text("尾巴敲键 · Tail Key Mode")
                .size(12)
                .color(pal.text_secondary),
            space::horizontal(),
            badge_pill("自定义 · custom".to_string(), pal),
        ]
        .align_y(Alignment::Center)
        .into()
    } else {
        text("尾巴敲键 · Tail Key Mode")
            .size(12)
            .color(pal.text_secondary)
            .into()
    };

    let mut render_mode_section = column![
        row![
            text("渲染模式 · Render Mode")
                .size(12)
                .color(pal.text_secondary),
            space::horizontal(),
            badge_pill(active_render_badge, pal),
        ]
        .align_y(Alignment::Center),
        row(render_mode_chips).spacing(6).wrap(),
    ]
    .spacing(6);
    if let Some(hint) = render_fallback_hint {
        render_mode_section = render_mode_section.push(hint);
    }

    card_box(
        pal,
        column![
            section_heading("桌面外设与外观 · Desk & Appearance", pal),
            render_mode_section,
            setting_toggle_row(
                "3D 毛绒质感 · 3D Plush Fur Shells",
                s.plush_fur_3d_enabled(),
                PanelMessage::TogglePlushFur3d,
                pal,
            ),
            rule::horizontal(1),
            setting_toggle_row(
                "纯净无外设模式 · Pure Desk Mode",
                s.desk_peripherals_hidden(),
                PanelMessage::TogglePureDeskMode,
                pal,
            ),
            setting_toggle_row(
                "触控板模式 · Trackpad Mode",
                s.trackpad_enabled,
                PanelMessage::ToggleTrackpadEnabled,
                pal,
            ),
            setting_toggle_row(
                "白色键盘与外设 · White Keyboard",
                s.white_keyboard,
                PanelMessage::ToggleWhiteKeyboard,
                pal,
            ),
            setting_toggle_row(
                "按键气泡提示 · Key Bubbles",
                s.show_key_bubbles,
                PanelMessage::ToggleShowKeyBubbles,
                pal,
            ),
            rule::horizontal(1),
            text("键盘朝向 · Keyboard Orientation")
                .size(12)
                .color(pal.text_secondary),
            row(orientation_chips).spacing(6).wrap(),
            tail_heading,
            row(tail_mode_chips).spacing(6).wrap(),
            rule::horizontal(1),
            text("项圈颜色 · Collar Color")
                .size(12)
                .color(pal.text_secondary),
            row(collar_chips).spacing(6).wrap(),
            rule::horizontal(1),
            row![
                text(tag_heading).size(13).color(pal.text_primary),
                space::horizontal(),
                badge_pill(active_tag_badge, pal),
            ]
            .align_y(Alignment::Center),
            row![tag_input, tag_save_btn]
                .spacing(6)
                .align_y(Alignment::Center),
        ]
        .spacing(9)
        .width(Length::Fill)
        .into(),
    )
}

fn render_monitor_card(
    model: &PanelModel,
    pal: UiPalette,
    compact: bool,
) -> Element<'_, PanelMessage> {
    let mut heading_row = row![section_heading("显示器绑定 · Monitor", pal)]
        .spacing(6)
        .align_y(Alignment::Center)
        .width(Length::Fill);

    if let Some(active) = model
        .snapshot
        .active_output
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let active_badge = if compact {
            active.to_string()
        } else {
            format!("当前 · Active: {active}")
        };
        heading_row = heading_row
            .push(space::horizontal())
            .push(badge_pill(active_badge, pal));
    }

    let monitor_chips: Vec<Element<'_, PanelMessage>> = model
        .monitor_options()
        .into_iter()
        .map(|opt| render_monitor_chip(opt, pal, compact))
        .collect();

    let mut col = column![heading_row, row(monitor_chips).spacing(6).wrap()]
        .spacing(8)
        .width(Length::Fill);

    if let Some(offline_notice) = model.offline_output_notice() {
        col = col.push(
            container(text(offline_notice).size(11).color(pal.warning_fg))
                .width(Length::Fill)
                .padding([7, 9])
                .style(move |_theme| tinted_banner_style(pal.warning_bg, pal.warning_border)),
        );
    }

    if model.snapshot.overlay_mode == OverlayMode::GracefulFallback {
        col = col.push(
            text(
                "当前为 xdg_toplevel 兼容窗口模式，屏幕位置由合成器管理（displayId 偏好仍会保存）",
            )
            .size(11)
            .color(pal.text_secondary),
        );
    }

    card_box(pal, col.into())
}

fn format_niri_app_count_badge(count: usize) -> String {
    match count {
        0 => "未配置 None".to_string(),
        1 => "1 项 · 1 app".to_string(),
        n => format!("{n} 项 · {n} apps"),
    }
}

fn render_compositor_awareness_card(
    model: &PanelModel,
    pal: UiPalette,
    compact: bool,
) -> Element<'_, PanelMessage> {
    let s = &model.snapshot.settings;
    let ui_status = model.compositor_awareness_ui_status(compact);
    let app_ids = s.niri_hide_app_ids();

    let heading_row = row![
        section_heading(&ui_status.heading, pal),
        space::horizontal(),
        badge_pill(ui_status.status_badge, pal),
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .width(Length::Fill);

    let mut col = column![heading_row].spacing(8).width(Length::Fill);

    if ui_status.show_niri_overview_toggle {
        col = col.push(setting_toggle_row(
            "概览时隐藏 · Hide in Niri Overview",
            s.hide_on_niri_overview(),
            PanelMessage::ToggleHideOnNiriOverview,
            pal,
        ));
        col = col.push(rule::horizontal(1));
    } else if ui_status.show_niri_only_overview_note {
        col = col.push(
            text("ℹ 概览模式隐藏仅限 Niri ($NIRI_SOCKET) · Overview auto-hide is Niri-only")
                .size(11)
                .color(pal.text_secondary),
        );
        col = col.push(rule::horizontal(1));
    }

    if ui_status.app_id_editor_enabled {
        let count_badge = format_niri_app_count_badge(app_ids.len());
        let app_ids_label = if ui_status.show_niri_only_overview_note {
            "焦点应用隐藏 · Auto-Hide Focused App IDs"
        } else {
            "自动隐藏应用 · Auto-Hide App IDs"
        };
        let app_ids_input = text_input(
            "输入 app_id，逗号或换行分隔 (如 mpv, obs)…",
            &model.niri_hide_app_ids_input,
        )
        .on_input(PanelMessage::NiriHideAppIdsInputChanged)
        .on_submit(PanelMessage::SubmitNiriHideAppIds)
        .size(13)
        .padding([6, 8])
        .width(Length::Fill);

        let apply_label = if compact { "应用" } else { "应用 · Apply" };
        let apply_btn = button(text(apply_label).size(12))
            .padding([6, 11])
            .on_press(PanelMessage::SubmitNiriHideAppIds)
            .style(move |_theme, status| secondary_button_style(pal, status));

        col = col
            .push(
                row![
                    text(app_ids_label).size(13).color(pal.text_primary),
                    space::horizontal(),
                    badge_pill(count_badge, pal),
                ]
                .align_y(Alignment::Center),
            )
            .push(
                row![app_ids_input, apply_btn]
                    .spacing(6)
                    .align_y(Alignment::Center),
            );

        if !app_ids.is_empty() {
            let chips: Vec<Element<'_, PanelMessage>> =
                app_ids.into_iter().map(|id| badge_pill(id, pal)).collect();
            col = col.push(row(chips).spacing(5).wrap());
        }
    } else if !app_ids.is_empty() {
        let count_badge = format_niri_app_count_badge(app_ids.len());
        let chips: Vec<Element<'_, PanelMessage>> =
            app_ids.into_iter().map(|id| badge_pill(id, pal)).collect();
        col = col
            .push(
                row![
                    text("已无损保留 app_id · Preserved Hide App IDs")
                        .size(12)
                        .color(pal.text_secondary),
                    space::horizontal(),
                    badge_pill(count_badge, pal),
                ]
                .align_y(Alignment::Center),
            )
            .push(row(chips).spacing(5).wrap());
    }

    col = col.push(
        text(ui_status.capability_summary)
            .size(11)
            .color(pal.text_secondary),
    );

    card_box(pal, col.into())
}

fn render_monitor_chip<'a>(
    opt: MonitorOption,
    pal: UiPalette,
    compact: bool,
) -> Element<'a, PanelMessage> {
    let label = match &opt.display_id {
        None => {
            if compact {
                "自动 Auto".to_string()
            } else {
                "自动 (跟随焦点) · Auto (Follow Focused)".to_string()
            }
        }
        Some(name) if opt.offline => {
            if compact {
                format!("⚠ {name} (离线)")
            } else {
                format!("⚠ {name} (未连接 · Offline)")
            }
        }
        Some(name) => match (opt.logical_size, opt.scale) {
            (Some((w, h)), Some(scale)) => {
                if compact {
                    format!("{name} ({w}×{h})")
                } else {
                    format!("{name} ({w}×{h} · {})", format_output_scale(scale))
                }
            }
            _ => name.clone(),
        },
    };

    let selected = opt.selected;
    let offline = opt.offline;
    button(text(label).size(12))
        .padding([6, 10])
        .on_press(PanelMessage::SelectOutputAffinity(opt.display_id))
        .style(move |_theme, status| {
            if offline && selected {
                button::Style {
                    background: Some(Background::Color(pal.warning_bg)),
                    text_color: pal.warning_fg,
                    border: Border {
                        color: pal.warning_border,
                        width: 1.2,
                        radius: 8.0.into(),
                    },
                    ..button::Style::default()
                }
            } else {
                pill_button_style(pal, selected, status)
            }
        })
        .into()
}

fn render_breed_chip<'a>(
    breed: BreedPalette,
    selected: bool,
    pal: UiPalette,
    compact: bool,
) -> Element<'a, PanelMessage> {
    let swatch_color = Color::from_rgba8(
        breed.collar_accent[0],
        breed.collar_accent[1],
        breed.collar_accent[2],
        1.0,
    );
    let label = if compact {
        breed.name_zh.to_string()
    } else {
        format!("{} · {}", breed.name_zh, breed.name_en)
    };

    button(
        row![text("●").size(12).color(swatch_color), text(label).size(12),]
            .spacing(5)
            .align_y(Alignment::Center),
    )
    .padding([6, 10])
    .on_press(PanelMessage::SelectBreed(breed.id.to_string()))
    .style(move |_theme, status| pill_button_style(pal, selected, status))
    .into()
}

fn render_status_banner<'a>(banner: StatusBanner, pal: UiPalette) -> Element<'a, PanelMessage> {
    let (bg, border, fg) = match banner.tone {
        BannerTone::Info => (pal.info_bg, pal.info_border, pal.info_fg),
        BannerTone::Warning => (pal.warning_bg, pal.warning_border, pal.warning_fg),
        BannerTone::Error => (pal.danger_bg, pal.danger_border, pal.danger_fg),
    };

    container(
        column![
            text(banner.title).size(13).color(fg),
            text(banner.detail).size(11).color(fg),
        ]
        .spacing(4)
        .width(Length::Fill),
    )
    .width(Length::Fill)
    .padding([9, 11])
    .style(move |_theme| tinted_banner_style(bg, border))
    .into()
}

fn setting_toggle_row<'a>(
    label: &'a str,
    is_checked: bool,
    on_toggle: fn(bool) -> PanelMessage,
    pal: UiPalette,
) -> Element<'a, PanelMessage> {
    row![
        text(label)
            .size(13)
            .color(pal.text_primary)
            .width(Length::Fill),
        toggler(is_checked).on_toggle(on_toggle).size(18),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .width(Length::Fill)
    .into()
}

fn section_heading<'a>(title: &str, pal: UiPalette) -> Element<'a, PanelMessage> {
    text(title.to_string())
        .size(13)
        .color(pal.text_secondary)
        .into()
}

fn badge_pill<'a>(content: String, pal: UiPalette) -> Element<'a, PanelMessage> {
    container(text(content).size(11).color(pal.text_primary))
        .padding([3, 8])
        .style(move |_theme| container::Style {
            background: Some(Background::Color(pal.bg_elevated)),
            border: Border {
                color: pal.border_subtle,
                width: 1.0,
                radius: 999.0.into(),
            },
            ..container::Style::default()
        })
        .into()
}

fn card_box<'a>(pal: UiPalette, content: Element<'a, PanelMessage>) -> Element<'a, PanelMessage> {
    container(content)
        .width(Length::Fill)
        .padding(11)
        .style(move |_theme| card_box_style(pal))
        .into()
}

/// Bordered card container style with zero drop shadow.
///
/// Upstream `iced_tiny_skia 0.14.1` (`Engine::draw_quad`) computes `rounded_box_sdf` per
/// physical pixel across the entire quad on CPU and blits the shadow pixmap with
/// `clip_mask = None` (ignoring `damage_bounds`), which both stalls HiDPI partial-damage
/// repaints and stacks an unclipped dark mask over cards outside `damage_bounds`.
fn card_box_style(pal: UiPalette) -> container::Style {
    container::Style {
        background: Some(Background::Color(pal.bg_card)),
        text_color: Some(pal.text_primary),
        border: Border {
            color: pal.border_subtle,
            width: 1.0,
            radius: 12.0.into(),
        },
        shadow: Shadow::default(),
        ..container::Style::default()
    }
}

/// Scrollable style matching [`UiPalette`] with `container` and `auto_scroll` shadows
/// forced to [`Shadow::default`] so no widget in `kurocat-panel` ever triggers
/// `iced_tiny_skia`'s unclipped partial-damage shadow blit.
fn panel_scrollable_style(
    pal: UiPalette,
    theme: &Theme,
    status: scrollable::Status,
) -> scrollable::Style {
    let mut style = scrollable::default(theme, status);
    let rail_bg = Some(Background::Color(pal.bg_elevated));
    let idle_scroller_bg = Background::Color(pal.border_strong);

    style.vertical_rail.background = rail_bg;
    style.horizontal_rail.background = rail_bg;

    match status {
        scrollable::Status::Active { .. } => {
            style.vertical_rail.scroller.background = idle_scroller_bg;
            style.horizontal_rail.scroller.background = idle_scroller_bg;
        }
        scrollable::Status::Hovered {
            is_horizontal_scrollbar_hovered,
            is_vertical_scrollbar_hovered,
            ..
        } => {
            style.vertical_rail.scroller.background = if is_vertical_scrollbar_hovered {
                Background::Color(pal.accent_bg_hover)
            } else {
                idle_scroller_bg
            };
            style.horizontal_rail.scroller.background = if is_horizontal_scrollbar_hovered {
                Background::Color(pal.accent_bg_hover)
            } else {
                idle_scroller_bg
            };
        }
        scrollable::Status::Dragged {
            is_horizontal_scrollbar_dragged,
            is_vertical_scrollbar_dragged,
            ..
        } => {
            style.vertical_rail.scroller.background = if is_vertical_scrollbar_dragged {
                Background::Color(pal.accent_bg)
            } else {
                idle_scroller_bg
            };
            style.horizontal_rail.scroller.background = if is_horizontal_scrollbar_dragged {
                Background::Color(pal.accent_bg)
            } else {
                idle_scroller_bg
            };
        }
    }

    style.auto_scroll.background = Background::Color(pal.bg_elevated);
    style.auto_scroll.border.color = pal.border_strong;
    style.auto_scroll.icon = pal.text_primary;
    style.auto_scroll.shadow = Shadow::default();
    style.container.shadow = Shadow::default();
    style
}

fn tinted_banner_style(bg: Color, border_color: Color) -> container::Style {
    container::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 10.0.into(),
        },
        ..container::Style::default()
    }
}

fn primary_button_style(pal: UiPalette, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => pal.accent_bg_hover,
        _ => pal.accent_bg,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: pal.accent_fg,
        border: Border {
            color: pal.accent_border,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..button::Style::default()
    }
}

fn secondary_button_style(pal: UiPalette, status: button::Status) -> button::Style {
    let border_col = match status {
        button::Status::Hovered | button::Status::Pressed => pal.border_strong,
        _ => pal.border_subtle,
    };
    button::Style {
        background: Some(Background::Color(pal.bg_elevated)),
        text_color: pal.text_primary,
        border: Border {
            color: border_col,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..button::Style::default()
    }
}

fn danger_button_style(pal: UiPalette, status: button::Status) -> button::Style {
    let border_col = match status {
        button::Status::Hovered | button::Status::Pressed => pal.danger_fg,
        _ => pal.danger_border,
    };
    button::Style {
        background: Some(Background::Color(pal.danger_bg)),
        text_color: pal.danger_fg,
        border: Border {
            color: border_col,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..button::Style::default()
    }
}

fn pill_button_style(pal: UiPalette, active: bool, status: button::Status) -> button::Style {
    if active {
        primary_button_style(pal, status)
    } else {
        secondary_button_style(pal, status)
    }
}

fn tab_button_style(pal: UiPalette, active: bool, status: button::Status) -> button::Style {
    if active {
        primary_button_style(pal, status)
    } else {
        let bg = match status {
            button::Status::Hovered => Some(Background::Color(pal.bg_card)),
            _ => None,
        };
        button::Style {
            background: bg,
            text_color: pal.text_secondary,
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 8.0.into(),
            },
            ..button::Style::default()
        }
    }
}

fn pin_button_style(pal: UiPalette, pinned: bool, status: button::Status) -> button::Style {
    if pinned {
        button::Style {
            background: Some(Background::Color(pal.pin_active_bg)),
            text_color: pal.pin_active_fg,
            border: Border {
                color: pal.pin_active_border,
                width: 1.2,
                radius: 8.0.into(),
            },
            ..button::Style::default()
        }
    } else {
        secondary_button_style(pal, status)
    }
}

#[cfg(test)]
mod tests {
    use kurocat_core::ipc::DaemonSnapshot;

    use super::*;

    #[test]
    fn formats_niri_app_count_badge_with_singular_and_plural_units() {
        assert_eq!(format_niri_app_count_badge(0), "未配置 None");
        assert_eq!(format_niri_app_count_badge(1), "1 项 · 1 app");
        assert_eq!(format_niri_app_count_badge(2), "2 项 · 2 apps");
        assert_eq!(format_niri_app_count_badge(5), "5 项 · 5 apps");
    }

    #[test]
    fn card_and_scrollable_styles_never_emit_nonzero_shadow_and_all_tabs_render() {
        let scrollable_statuses = [
            scrollable::Status::Active {
                is_horizontal_scrollbar_disabled: false,
                is_vertical_scrollbar_disabled: false,
            },
            scrollable::Status::Active {
                is_horizontal_scrollbar_disabled: true,
                is_vertical_scrollbar_disabled: true,
            },
            scrollable::Status::Hovered {
                is_horizontal_scrollbar_hovered: false,
                is_vertical_scrollbar_hovered: false,
                is_horizontal_scrollbar_disabled: false,
                is_vertical_scrollbar_disabled: false,
            },
            scrollable::Status::Hovered {
                is_horizontal_scrollbar_hovered: true,
                is_vertical_scrollbar_hovered: true,
                is_horizontal_scrollbar_disabled: false,
                is_vertical_scrollbar_disabled: false,
            },
            scrollable::Status::Dragged {
                is_horizontal_scrollbar_dragged: false,
                is_vertical_scrollbar_dragged: false,
                is_horizontal_scrollbar_disabled: false,
                is_vertical_scrollbar_disabled: false,
            },
            scrollable::Status::Dragged {
                is_horizontal_scrollbar_dragged: true,
                is_vertical_scrollbar_dragged: true,
                is_horizontal_scrollbar_disabled: false,
                is_vertical_scrollbar_disabled: false,
            },
        ];
        let button_statuses = [
            button::Status::Active,
            button::Status::Hovered,
            button::Status::Pressed,
            button::Status::Disabled,
        ];

        for (mode, theme) in [
            (PanelThemeMode::Dark, Theme::Dark),
            (PanelThemeMode::Light, Theme::Light),
        ] {
            let pal = UiPalette::for_mode(mode);

            let card_style = card_box_style(pal);
            assert_eq!(card_style.shadow.color.a, 0.0);
            assert_eq!(card_style.border.width, 1.0);
            assert_eq!(card_style.border.color, pal.border_subtle);
            assert_eq!(card_style.border.radius, 12.0.into());

            assert_eq!(
                tinted_banner_style(pal.info_bg, pal.info_border)
                    .shadow
                    .color
                    .a,
                0.0
            );

            for status in scrollable_statuses {
                let scroll_style = panel_scrollable_style(pal, &theme, status);
                assert_eq!(scroll_style.container.shadow.color.a, 0.0);
                assert_eq!(scroll_style.auto_scroll.shadow.color.a, 0.0);
            }

            for status in button_statuses {
                assert_eq!(primary_button_style(pal, status).shadow.color.a, 0.0);
                assert_eq!(secondary_button_style(pal, status).shadow.color.a, 0.0);
                assert_eq!(danger_button_style(pal, status).shadow.color.a, 0.0);
                assert_eq!(pill_button_style(pal, false, status).shadow.color.a, 0.0);
                assert_eq!(pill_button_style(pal, true, status).shadow.color.a, 0.0);
                assert_eq!(tab_button_style(pal, false, status).shadow.color.a, 0.0);
                assert_eq!(tab_button_style(pal, true, status).shadow.color.a, 0.0);
                assert_eq!(pin_button_style(pal, false, status).shadow.color.a, 0.0);
                assert_eq!(pin_button_style(pal, true, status).shadow.color.a, 0.0);
            }

            let mut model = PanelModel::from_snapshot(DaemonSnapshot::default())
                .with_runtime_launch_defaults(mode);
            for tab in [PanelTab::Settings, PanelTab::Wardrobe, PanelTab::Visit] {
                let _ = model.update(PanelMessage::SelectTab(tab));
                drop(render_panel(&model));
                let _ = model.update(PanelMessage::WindowResized {
                    width: 320.0,
                    height: 520.0,
                });
                drop(render_panel(&model));
                let _ = model.update(PanelMessage::WindowResized {
                    width: 460.0,
                    height: 620.0,
                });
            }
        }
    }
}
