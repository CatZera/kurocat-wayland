//! Unix domain socket IPC transport and newline-delimited JSON protocol between
//! the resident `kurocat-wayland` daemon and the on-demand `--panel` `Panel Process`.

use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener as StdUnixListener, UnixStream as StdUnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::thread::{self, JoinHandle as ThreadJoinHandle};

use kurocat_core::ipc::{default_ipc_socket_path, DaemonSnapshot, PanelCommand, PanelTabTarget};
use kurocat_core::profile::{
    normalize_display_id, normalize_menu_height, normalize_menu_width, normalize_opacity,
    normalize_scale, normalize_sound_volume, ProfileSettings, RenderMode,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener as TokioUnixListener, UnixStream as TokioUnixStream};
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinHandle as TokioJoinHandle;

/// Maximum permitted byte length of a single newline-delimited IPC JSON frame (512 KiB).
pub const MAX_IPC_LINE_BYTES: usize = 512 * 1024;

/// `ProfileSettings.extra` key storing the local Visit door policy selection across restarts.
pub const EXTRA_KEY_VISIT_DOOR_POLICY: &str = "visitDoorPolicy";

const BROADCAST_CHANNEL_CAPACITY: usize = 64;

/// Resolve the default Unix domain socket path (`$XDG_RUNTIME_DIR/kurocat-wayland.sock`,
/// falling back to `/tmp/kurocat-wayland.sock`).
pub fn default_socket_path() -> PathBuf {
    default_ipc_socket_path()
}

/// Errors produced by `PanelIpcServer` or `PanelIpcClient`.
#[derive(Debug, Error)]
pub enum IpcError {
    #[error("IPC socket I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("refusing to overwrite non-socket path {0}")]
    NotASocket(PathBuf),
    #[error("another kurocat-wayland daemon is already listening on {0}")]
    SocketAlreadyActive(PathBuf),
    #[error("IPC JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("IPC JSON frame exceeded maximum length of {MAX_IPC_LINE_BYTES} bytes")]
    FrameTooLarge,
    #[error("IPC connection to daemon is closed")]
    Disconnected,
}

/// Visit door policy selectable in the `Panel Process` Visit tab (`open` / `friends` / `closed`),
/// mapping 1:1 to official KuroCat Visit wire policies (`all` / `friends` / `dnd`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DoorPolicy {
    /// Anyone online may knock (`open`, wire `"all"`).
    #[serde(alias = "all")]
    Open,
    /// Only saved friends may knock (`friends`, wire `"friends"`).
    #[default]
    Friends,
    /// Do not disturb / closed (`closed`, wire `"dnd"`).
    #[serde(alias = "dnd")]
    Closed,
}

impl DoorPolicy {
    /// All selectable door policies in UI display order.
    pub const ALL: [Self; 3] = [Self::Open, Self::Friends, Self::Closed];

    /// UI identifier (`"open" | "friends" | "closed"`).
    pub const fn as_ui_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Friends => "friends",
            Self::Closed => "closed",
        }
    }

    /// Official KuroCat Visit WebSocket wire identifier (`"all" | "friends" | "dnd"`).
    pub const fn as_wire_str(self) -> &'static str {
        match self {
            Self::Open => "all",
            Self::Friends => "friends",
            Self::Closed => "dnd",
        }
    }

    /// Parse either UI (`open`/`friends`/`closed`) or wire (`all`/`friends`/`dnd`) string,
    /// defaulting unrecognized values to [`DoorPolicy::Friends`].
    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "open" | "all" => Self::Open,
            "closed" | "dnd" => Self::Closed,
            _ => Self::Friends,
        }
    }

    /// Extract the persisted `DoorPolicy` from `ProfileSettings.extra`, defaulting to `Friends`.
    pub fn from_settings(settings: &ProfileSettings) -> Self {
        settings
            .extra
            .get(EXTRA_KEY_VISIT_DOOR_POLICY)
            .and_then(serde_json::Value::as_str)
            .map(Self::from_str_lossy)
            .unwrap_or_default()
    }

    /// Store the official wire representation (`"all" | "friends" | "dnd"`) into `ProfileSettings.extra`.
    pub fn apply_to_settings(self, settings: &mut ProfileSettings) {
        settings.extra.insert(
            EXTRA_KEY_VISIT_DOOR_POLICY.to_string(),
            serde_json::Value::String(self.as_wire_str().to_string()),
        );
    }
}

/// Newline-delimited JSON message pushed from the resident daemon to the `--panel` `Panel Process`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum DaemonToPanel {
    /// Full daemon state snapshot pushed upon connection and whenever state changes.
    Snapshot(Box<DaemonSnapshot>),
    /// Switch the active top-level tab of an already-running `--panel` `Panel Process`.
    FocusTab(PanelTabTarget),
    /// Signal instructing the `--panel` process to close its window and exit cleanly.
    Close,
}

impl DaemonToPanel {
    /// Convenience constructor wrapping a [`DaemonSnapshot`].
    pub fn snapshot(snapshot: DaemonSnapshot) -> Self {
        Self::Snapshot(Box::new(snapshot))
    }
}

/// Newline-delimited JSON message sent from the `--panel` `Panel Process` to the resident daemon.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum PanelToDaemon {
    /// Core `kurocat_core::ipc::PanelCommand` forwarded to the daemon.
    Command(PanelCommand),
    /// Request an immediate [`DaemonSnapshot`] push from the daemon.
    RequestSnapshot,
    /// Persist user-resized logical panel dimensions (`260..=720` x `360..=1100`).
    PanelResized { width: f64, height: f64 },
    /// Persist `menuPinned` state (`true` suppresses blur auto-hide).
    SetPinned(bool),
    /// Reset pet overlay logical coordinates (`x = None, y = None`).
    ResetPosition,
    /// Update online Visit door policy (`open` / `friends` / `closed`).
    SetDoorPolicy(DoorPolicy),
    /// Immediately flush any debounced `settings.json` / `wardrobe.json` saves to disk.
    FlushPendingSaves,
}

impl From<PanelCommand> for PanelToDaemon {
    fn from(cmd: PanelCommand) -> Self {
        Self::Command(cmd)
    }
}

impl PanelToDaemon {
    /// Convenience constructor for quick chat messages from the Visit tab fallback chat box.
    pub fn send_chat(text: impl Into<String>) -> Self {
        Self::Command(PanelCommand::VisitSendChat { text: text.into() })
    }

    /// Translate this panel wire message into a canonical [`PanelCommand`] against `snapshot`.
    pub fn to_panel_command(&self, snapshot: &DaemonSnapshot) -> PanelCommand {
        self.clone().into_panel_command(snapshot)
    }

    /// Consume this panel wire message and convert it into a canonical [`PanelCommand`].
    pub fn into_panel_command(self, snapshot: &DaemonSnapshot) -> PanelCommand {
        match self {
            Self::Command(cmd) => cmd,
            Self::RequestSnapshot => PanelCommand::GetSnapshot,
            Self::PanelResized { width, height } => PanelCommand::SetMenuGeometry {
                width: normalize_menu_width(Some(width)),
                height: normalize_menu_height(Some(height)),
                pinned: snapshot.settings.menu_pinned,
            },
            Self::SetPinned(pinned) => PanelCommand::SetMenuGeometry {
                width: snapshot.settings.menu_width,
                height: snapshot.settings.menu_height,
                pinned,
            },
            Self::ResetPosition => {
                let mut settings = snapshot.settings.clone();
                settings.x = None;
                settings.y = None;
                PanelCommand::UpdateSettings {
                    settings: Box::new(settings),
                }
            }
            Self::SetDoorPolicy(policy) => {
                let mut settings = snapshot.settings.clone();
                policy.apply_to_settings(&mut settings);
                PanelCommand::UpdateSettings {
                    settings: Box::new(settings),
                }
            }
            Self::FlushPendingSaves => PanelCommand::FlushPendingSaves,
        }
    }
}

/// Apply local settings/geometry mutations implied by an incoming [`PanelToDaemon`] message
/// to the server's cached [`DaemonSnapshot`] so back-to-back geometry/pin commands never
/// overwrite each other with stale fields before the daemon's next broadcast.
fn apply_optimistic_mutation(snapshot: &mut DaemonSnapshot, msg: &PanelToDaemon) {
    match msg {
        PanelToDaemon::PanelResized { width, height } => {
            snapshot.settings.menu_width = normalize_menu_width(Some(*width));
            snapshot.settings.menu_height = normalize_menu_height(Some(*height));
        }
        PanelToDaemon::SetPinned(pinned) => {
            snapshot.settings.menu_pinned = *pinned;
        }
        PanelToDaemon::ResetPosition => {
            snapshot.settings.x = None;
            snapshot.settings.y = None;
        }
        PanelToDaemon::SetDoorPolicy(policy) => {
            policy.apply_to_settings(&mut snapshot.settings);
        }
        PanelToDaemon::Command(PanelCommand::SetMenuGeometry {
            width,
            height,
            pinned,
        }) => {
            if width.is_some() {
                snapshot.settings.menu_width = normalize_menu_width(*width);
            }
            if height.is_some() {
                snapshot.settings.menu_height = normalize_menu_height(*height);
            }
            snapshot.settings.menu_pinned = *pinned;
        }
        PanelToDaemon::Command(PanelCommand::SetOutputAffinity { display_id }) => {
            snapshot.settings.display_id = normalize_display_id(display_id.as_deref());
        }
        PanelToDaemon::Command(PanelCommand::SetNiriAwarenessConfig {
            hide_on_overview,
            hide_app_ids,
        }) => {
            snapshot
                .settings
                .set_hide_on_niri_overview(*hide_on_overview);
            snapshot
                .settings
                .set_niri_hide_app_ids(hide_app_ids.clone());
        }
        PanelToDaemon::Command(PanelCommand::SetBreed { breed }) => {
            let clean = breed.trim();
            if !clean.is_empty() {
                snapshot.settings.cat_breed = clean.to_string();
            }
        }
        PanelToDaemon::Command(PanelCommand::SetScale { scale }) => {
            snapshot.settings.scale = normalize_scale(*scale);
        }
        PanelToDaemon::Command(PanelCommand::SetOpacity { opacity }) => {
            snapshot.settings.opacity = normalize_opacity(*opacity);
        }
        PanelToDaemon::Command(PanelCommand::SetClickThroughLocked { locked }) => {
            snapshot.settings.click_through_locked = *locked;
        }
        PanelToDaemon::Command(PanelCommand::SetHoverFadeMode { enabled }) => {
            snapshot.settings.set_hover_fade_enabled(*enabled);
        }
        PanelToDaemon::Command(PanelCommand::SetAutostart { enabled }) => {
            snapshot.settings.set_autostart_enabled(*enabled);
        }
        PanelToDaemon::Command(PanelCommand::SetKeyboardOrientation { orientation }) => {
            snapshot
                .settings
                .set_keyboard_orientation_mode(*orientation);
        }
        PanelToDaemon::Command(PanelCommand::SetRenderMode { mode }) => {
            snapshot.settings.set_render_mode_enum(*mode);
            snapshot.active_render_mode = *mode;
            if *mode == RenderMode::TwoD {
                snapshot.render_fallback_notice = None;
            }
        }
        PanelToDaemon::Command(PanelCommand::SetPlushFur3d { enabled }) => {
            snapshot.settings.set_plush_fur_3d_enabled(*enabled);
        }
        PanelToDaemon::Command(PanelCommand::SetTailKeyMode { mode }) => {
            snapshot.settings.set_tail_key_mode(*mode);
        }
        PanelToDaemon::Command(PanelCommand::SetPetVisible { visible }) => {
            snapshot.pet_visible = *visible;
        }
        PanelToDaemon::Command(PanelCommand::SetExpression { expression }) => {
            snapshot.active_expression = *expression;
        }
        PanelToDaemon::Command(PanelCommand::EquipWardrobeSlot { slot, item_id }) => {
            snapshot.wardrobe.equip_slot(*slot, item_id.clone());
        }
        PanelToDaemon::Command(PanelCommand::SetWardrobeHeadset { enabled }) => {
            snapshot.wardrobe.set_headset_enabled(*enabled);
        }
        PanelToDaemon::Command(PanelCommand::SetWardrobeSlotColor {
            slot,
            color,
            accent,
        }) => {
            snapshot
                .wardrobe
                .set_slot_color(*slot, color, accent.as_deref());
        }
        PanelToDaemon::Command(PanelCommand::SetWardrobeTransform { slot, transform }) => {
            snapshot.wardrobe.set_slot_transform(*slot, *transform);
        }
        PanelToDaemon::Command(PanelCommand::ResetWardrobeSlot { slot }) => {
            snapshot.wardrobe.reset_slot(*slot);
        }
        PanelToDaemon::Command(
            PanelCommand::ImportWardrobeGlb { .. } | PanelCommand::ImportWardrobeSticker { .. },
        ) => {
            snapshot.wardrobe_notice = None;
        }
        PanelToDaemon::Command(PanelCommand::RemoveWardrobeAccessory { item_id }) => {
            snapshot
                .wardrobe
                .remove_imported_accessory_in_memory(item_id);
        }
        PanelToDaemon::Command(PanelCommand::SetSoundConfig {
            sound_enabled,
            typing_sound_enabled,
            idle_purr_enabled,
            sound_muted,
            sound_volume,
        }) => {
            snapshot.settings.sound_enabled = *sound_enabled;
            snapshot.settings.typing_sound_enabled = *typing_sound_enabled;
            snapshot.settings.idle_purr_enabled = *idle_purr_enabled;
            snapshot.settings.sound_muted = *sound_muted;
            snapshot.settings.sound_volume = normalize_sound_volume(*sound_volume);
        }
        PanelToDaemon::Command(PanelCommand::SetPauseHotkey { hotkey }) => {
            snapshot.settings.pause_hotkey = hotkey.trim().to_string();
        }
        PanelToDaemon::Command(PanelCommand::SetVisitGuestShowTyping { enabled }) => {
            snapshot.settings.visit_guest_show_typing = *enabled;
        }
        PanelToDaemon::Command(PanelCommand::VisitUpdateNick { nick }) => {
            let clean: String = nick.trim().chars().take(16).collect();
            if !clean.is_empty() {
                snapshot.visit.my_nick = clean;
            }
        }
        PanelToDaemon::Command(PanelCommand::VisitSetDockMode { mode }) => {
            snapshot.visit.dock_mode = *mode;
        }
        PanelToDaemon::Command(PanelCommand::VisitSetProp { prop }) => {
            snapshot.visit.my_prop = *prop;
        }
        PanelToDaemon::Command(PanelCommand::UpdateSettings { settings }) => {
            snapshot.settings = (**settings).clone().normalized();
        }
        _ => {}
    }
}

/// Event received by [`PanelIpcClient`] from the resident daemon.
#[derive(Debug, Clone, PartialEq)]
pub enum PanelIpcEvent {
    /// Fresh [`DaemonSnapshot`] pushed by the daemon.
    Snapshot(Box<DaemonSnapshot>),
    /// Daemon requested focusing a specific top-level tab (`Settings` / `Wardrobe` / `Visit`).
    FocusTab(PanelTabTarget),
    /// Daemon asked the `--panel` child process to close cleanly.
    CloseRequested,
    /// Socket connection to the daemon closed or broke.
    Disconnected,
}

/// Internal driver running background I/O tasks either on the caller's active Tokio runtime
/// or on a dedicated lightweight current-thread Tokio runtime when called from a synchronous thread.
enum WorkerRuntime {
    Ambient(TokioJoinHandle<()>),
    Dedicated {
        thread: Option<ThreadJoinHandle<()>>,
    },
}

impl WorkerRuntime {
    fn spawn<F>(name: &'static str, fut: F) -> io::Result<Self>
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let task = handle.spawn(fut);
            Ok(Self::Ambient(task))
        } else {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .enable_time()
                .build()?;
            let thread = thread::Builder::new()
                .name(name.to_string())
                .spawn(move || {
                    rt.block_on(fut);
                })?;
            Ok(Self::Dedicated {
                thread: Some(thread),
            })
        }
    }

    fn shutdown(&mut self) {
        match self {
            Self::Ambient(task) => {
                task.abort();
            }
            Self::Dedicated { thread } => {
                if let Some(join) = thread.take() {
                    if join.thread().id() != thread::current().id() {
                        let _ = join.join();
                    }
                }
            }
        }
    }
}

/// Safely prepare `socket_path` for binding:
/// - Ensures parent directory exists.
/// - Refuses to unlink non-socket files (`IpcError::NotASocket`).
/// - Refuses to clobber a live listening daemon (`IpcError::SocketAlreadyActive`).
/// - Removes genuinely stale sockets (`ConnectionRefused` / `NotFound`).
fn prepare_socket_path(socket_path: &Path) -> Result<(), IpcError> {
    if let Some(parent) = socket_path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent).map_err(|source| IpcError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
    }

    match fs::symlink_metadata(socket_path) {
        Ok(meta) => {
            if !meta.file_type().is_socket() {
                return Err(IpcError::NotASocket(socket_path.to_path_buf()));
            }
            match StdUnixStream::connect(socket_path) {
                Ok(_active_stream) => {
                    return Err(IpcError::SocketAlreadyActive(socket_path.to_path_buf()));
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        ErrorKind::ConnectionRefused | ErrorKind::NotFound
                    ) =>
                {
                    match fs::remove_file(socket_path) {
                        Ok(()) => {}
                        Err(rm_err) if rm_err.kind() == ErrorKind::NotFound => {}
                        Err(rm_err) => {
                            return Err(IpcError::Io {
                                path: socket_path.to_path_buf(),
                                source: rm_err,
                            });
                        }
                    }
                }
                Err(err) => {
                    return Err(IpcError::Io {
                        path: socket_path.to_path_buf(),
                        source: err,
                    });
                }
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => {
            return Err(IpcError::Io {
                path: socket_path.to_path_buf(),
                source: err,
            });
        }
    }

    Ok(())
}

/// Read a single newline-delimited UTF-8 line bounded to [`MAX_IPC_LINE_BYTES`].
///
/// Returns `Ok(None)` on clean EOF.
async fn read_bounded_line<R>(reader: &mut R, buf: &mut Vec<u8>) -> Result<Option<String>, IpcError>
where
    R: AsyncBufReadExt + Unpin,
{
    buf.clear();
    loop {
        let available = reader.fill_buf().await.map_err(|source| IpcError::Io {
            path: PathBuf::from("<unix-stream>"),
            source,
        })?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }

        if let Some(newline_pos) = available.iter().position(|&b| b == b'\n') {
            let take_len = newline_pos + 1;
            if buf.len() + newline_pos > MAX_IPC_LINE_BYTES {
                reader.consume(take_len);
                return Err(IpcError::FrameTooLarge);
            }
            buf.extend_from_slice(&available[..newline_pos]);
            reader.consume(take_len);
            break;
        }

        let chunk_len = available.len();
        if buf.len() + chunk_len > MAX_IPC_LINE_BYTES {
            reader.consume(chunk_len);
            return Err(IpcError::FrameTooLarge);
        }
        buf.extend_from_slice(available);
        reader.consume(chunk_len);
    }

    if buf.last() == Some(&b'\r') {
        buf.pop();
    }

    let line = String::from_utf8_lossy(buf).trim().to_string();
    Ok(Some(line))
}

async fn write_json_line<W, T>(writer: &mut W, value: &T) -> Result<(), IpcError>
where
    W: AsyncWriteExt + Unpin,
    T: Serialize,
{
    let mut encoded = serde_json::to_vec(value)?;
    encoded.push(b'\n');
    writer
        .write_all(&encoded)
        .await
        .map_err(|source| IpcError::Io {
            path: PathBuf::from("<unix-stream>"),
            source,
        })?;
    writer.flush().await.map_err(|source| IpcError::Io {
        path: PathBuf::from("<unix-stream>"),
        source,
    })
}

/// Incoming item paired with the converted [`PanelCommand`] at the exact moment it arrived.
#[derive(Debug, Clone, PartialEq)]
struct ReceivedPanelMessage {
    raw: PanelToDaemon,
    command: PanelCommand,
}

type WakeCallback = Arc<dyn Fn() + Send + Sync>;

/// Unix domain socket IPC server hosted by the resident `kurocat-wayland` daemon.
///
/// Safely removes stale socket files on startup, restricts socket permissions to `0600`,
/// immediately pushes the latest [`DaemonSnapshot`] to newly connected `--panel` clients,
/// broadcasts live snapshot updates, and yields incoming [`PanelCommand`]s non-blockingly.
pub struct PanelIpcServer {
    socket_path: PathBuf,
    bound_identity: Option<(u64, u64)>,
    latest_snapshot: Arc<RwLock<DaemonSnapshot>>,
    outbound_tx: broadcast::Sender<DaemonToPanel>,
    inbound_rx: mpsc::UnboundedReceiver<ReceivedPanelMessage>,
    connected_clients: Arc<AtomicUsize>,
    shutdown_tx: watch::Sender<bool>,
    worker: Option<WorkerRuntime>,
    cleaned_up: bool,
}

impl PanelIpcServer {
    /// Bind the IPC server at [`default_socket_path()`] (`$XDG_RUNTIME_DIR/kurocat-wayland.sock`).
    pub fn bind(initial_snapshot: DaemonSnapshot) -> Result<Self, IpcError> {
        Self::bind_at(default_socket_path(), initial_snapshot)
    }

    /// Bind the IPC server at an explicit Unix domain `socket_path` (used by tests and custom setups).
    pub fn bind_at(
        socket_path: impl Into<PathBuf>,
        initial_snapshot: DaemonSnapshot,
    ) -> Result<Self, IpcError> {
        Self::bind_at_inner(socket_path.into(), initial_snapshot, None)
    }

    /// Bind the IPC server at an explicit Unix domain `socket_path` with an immediate wakeup callback
    /// fired right after each incoming [`PanelToDaemon`] message is queued into the server channel.
    pub fn bind_at_with_waker<F>(
        socket_path: impl Into<PathBuf>,
        initial_snapshot: DaemonSnapshot,
        on_wake: F,
    ) -> Result<Self, IpcError>
    where
        F: Fn() + Send + Sync + 'static,
    {
        Self::bind_at_inner(
            socket_path.into(),
            initial_snapshot,
            Some(Arc::new(on_wake)),
        )
    }

    fn bind_at_inner(
        socket_path: PathBuf,
        initial_snapshot: DaemonSnapshot,
        on_wake: Option<WakeCallback>,
    ) -> Result<Self, IpcError> {
        prepare_socket_path(&socket_path)?;

        let std_listener = StdUnixListener::bind(&socket_path).map_err(|source| IpcError::Io {
            path: socket_path.clone(),
            source,
        })?;
        let _ = fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600));
        std_listener
            .set_nonblocking(true)
            .map_err(|source| IpcError::Io {
                path: socket_path.clone(),
                source,
            })?;

        let bound_identity = fs::symlink_metadata(&socket_path)
            .ok()
            .map(|m| (m.dev(), m.ino()));

        let latest_snapshot = Arc::new(RwLock::new(initial_snapshot));
        let (outbound_tx, _) = broadcast::channel(BROADCAST_CHANNEL_CAPACITY);
        let (inbound_tx, inbound_rx) = mpsc::unbounded_channel();
        let connected_clients = Arc::new(AtomicUsize::new(0));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let listener_path = socket_path.clone();
        let snap_for_worker = Arc::clone(&latest_snapshot);
        let bcast_for_worker = outbound_tx.clone();
        let clients_for_worker = Arc::clone(&connected_clients);

        let worker = WorkerRuntime::spawn("kurocat-ipc-server", async move {
            let listener = match TokioUnixListener::from_std(std_listener) {
                Ok(l) => l,
                Err(err) => {
                    tracing::error!(
                        "failed to register UnixListener {} with tokio: {err}",
                        listener_path.display()
                    );
                    return;
                }
            };

            run_server_accept_loop(
                listener,
                snap_for_worker,
                bcast_for_worker,
                inbound_tx,
                on_wake,
                clients_for_worker,
                shutdown_rx,
            )
            .await;
        })
        .map_err(|source| IpcError::Io {
            path: socket_path.clone(),
            source,
        })?;

        Ok(Self {
            socket_path,
            bound_identity,
            latest_snapshot,
            outbound_tx,
            inbound_rx,
            connected_clients,
            shutdown_tx,
            worker: Some(worker),
            cleaned_up: false,
        })
    }

    /// Filesystem path of the bound Unix domain socket.
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Number of currently connected `--panel` clients.
    pub fn connected_clients(&self) -> usize {
        self.connected_clients.load(Ordering::Acquire)
    }

    /// Return a clone of the server's latest cached [`DaemonSnapshot`].
    pub fn latest_snapshot(&self) -> DaemonSnapshot {
        self.latest_snapshot
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Update the server's cached [`DaemonSnapshot`] and broadcast it to all connected panel clients.
    pub fn broadcast_snapshot(&self, snapshot: DaemonSnapshot) {
        {
            let mut guard = self
                .latest_snapshot
                .write()
                .unwrap_or_else(|e| e.into_inner());
            *guard = snapshot.clone();
        }
        let _ = self.outbound_tx.send(DaemonToPanel::snapshot(snapshot));
    }

    /// Broadcast [`DaemonToPanel::FocusTab`] to switch the active tab of any open `--panel` process.
    pub fn broadcast_focus_tab(&self, tab: PanelTabTarget) {
        let _ = self.outbound_tx.send(DaemonToPanel::FocusTab(tab));
    }

    /// Broadcast [`DaemonToPanel::Close`] to ask any open `--panel` process(es) to exit cleanly.
    pub fn broadcast_close(&self) {
        let _ = self.outbound_tx.send(DaemonToPanel::Close);
    }

    /// Non-blockingly pop the next incoming [`PanelCommand`] from connected panel(s).
    pub fn try_recv(&mut self) -> Option<PanelCommand> {
        self.inbound_rx.try_recv().ok().map(|item| item.command)
    }

    /// Asynchronously await the next incoming [`PanelCommand`] from connected panel(s).
    pub async fn recv(&mut self) -> Option<PanelCommand> {
        self.inbound_rx.recv().await.map(|item| item.command)
    }

    /// Non-blockingly pop the next raw [`PanelToDaemon`] wire envelope from connected panel(s).
    pub fn try_recv_message(&mut self) -> Option<PanelToDaemon> {
        self.inbound_rx.try_recv().ok().map(|item| item.raw)
    }

    /// Asynchronously await the next raw [`PanelToDaemon`] wire envelope from connected panel(s).
    pub async fn recv_message(&mut self) -> Option<PanelToDaemon> {
        self.inbound_rx.recv().await.map(|item| item.raw)
    }

    /// Stop accepting connections, close active client streams, and unlink the socket file.
    pub fn shutdown(&mut self) {
        if self.cleaned_up {
            return;
        }
        self.cleaned_up = true;

        let _ = self.shutdown_tx.send(true);
        if let Some(mut worker) = self.worker.take() {
            worker.shutdown();
        }

        if let Ok(meta) = fs::symlink_metadata(&self.socket_path) {
            let matches_bound = self
                .bound_identity
                .is_none_or(|(dev, ino)| meta.dev() == dev && meta.ino() == ino);
            if meta.file_type().is_socket() && matches_bound {
                let _ = fs::remove_file(&self.socket_path);
            }
        }
    }
}

impl Drop for PanelIpcServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn run_server_accept_loop(
    listener: TokioUnixListener,
    latest_snapshot: Arc<RwLock<DaemonSnapshot>>,
    outbound_tx: broadcast::Sender<DaemonToPanel>,
    inbound_tx: mpsc::UnboundedSender<ReceivedPanelMessage>,
    on_wake: Option<WakeCallback>,
    connected_clients: Arc<AtomicUsize>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut client_tasks: Vec<TokioJoinHandle<()>> = Vec::new();

    loop {
        tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _addr)) => {
                        client_tasks.retain(|t| !t.is_finished());
                        connected_clients.fetch_add(1, Ordering::AcqRel);

                        let snap = Arc::clone(&latest_snapshot);
                        let bcast_rx = outbound_tx.subscribe();
                        let in_tx = inbound_tx.clone();
                        let wake = on_wake.clone();
                        let counter = Arc::clone(&connected_clients);
                        let client_shutdown = shutdown_rx.clone();

                        client_tasks.push(tokio::spawn(async move {
                            handle_server_client(stream, snap, bcast_rx, in_tx, wake, client_shutdown).await;
                            counter.fetch_sub(1, Ordering::AcqRel);
                        }));
                    }
                    Err(err) => {
                        tracing::warn!("PanelIpcServer accept error: {err}");
                        break;
                    }
                }
            }
        }
    }

    for task in client_tasks {
        task.abort();
    }
}

async fn handle_server_client(
    stream: TokioUnixStream,
    latest_snapshot: Arc<RwLock<DaemonSnapshot>>,
    mut bcast_rx: broadcast::Receiver<DaemonToPanel>,
    inbound_tx: mpsc::UnboundedSender<ReceivedPanelMessage>,
    on_wake: Option<WakeCallback>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line_buf = Vec::with_capacity(1024);

    // Push welcome snapshot immediately on connect so the panel opens with live state.
    let initial = latest_snapshot
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if write_json_line(&mut write_half, &DaemonToPanel::snapshot(initial))
        .await
        .is_err()
    {
        return;
    }

    loop {
        tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            outbound = bcast_rx.recv() => {
                let msg = match outbound {
                    Ok(msg) => msg,
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let snap = latest_snapshot
                            .read()
                            .unwrap_or_else(|e| e.into_inner())
                            .clone();
                        DaemonToPanel::snapshot(snap)
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                if write_json_line(&mut write_half, &msg).await.is_err() {
                    break;
                }
            }
            inbound = read_bounded_line(&mut reader, &mut line_buf) => {
                match inbound {
                    Ok(Some(line)) if line.is_empty() => continue,
                    Ok(Some(line)) => {
                        match serde_json::from_str::<PanelToDaemon>(&line) {
                            Ok(raw) => {
                                let is_snapshot_request = matches!(raw, PanelToDaemon::RequestSnapshot);
                                let (command, reply_snapshot) = {
                                    let mut snap = latest_snapshot
                                        .write()
                                        .unwrap_or_else(|e| e.into_inner());
                                    let cmd = raw.to_panel_command(&snap);
                                    apply_optimistic_mutation(&mut snap, &raw);
                                    let reply = if is_snapshot_request {
                                        Some(snap.clone())
                                    } else {
                                        None
                                    };
                                    (cmd, reply)
                                };

                                if inbound_tx
                                    .send(ReceivedPanelMessage { raw, command })
                                    .is_ok()
                                {
                                    if let Some(wake) = &on_wake {
                                        wake();
                                    }
                                }

                                if let Some(snap) = reply_snapshot {
                                    if write_json_line(&mut write_half, &DaemonToPanel::snapshot(snap))
                                        .await
                                        .is_err()
                                    {
                                        break;
                                    }
                                }
                            }
                            Err(err) => {
                                tracing::warn!("ignoring malformed PanelToDaemon JSON frame: {err}");
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(IpcError::FrameTooLarge) => {
                        tracing::warn!("closing panel IPC client after oversized JSON line");
                        break;
                    }
                    Err(_) => break,
                }
            }
        }
    }
}

/// Cloneable non-blocking sender handle used by the `--panel` UI reducer to transmit
/// [`PanelToDaemon`] messages to the resident daemon.
#[derive(Debug, Clone)]
pub struct PanelIpcSender {
    tx: mpsc::UnboundedSender<PanelToDaemon>,
    connected: Arc<AtomicBool>,
}

impl PanelIpcSender {
    /// Returns `true` while the background socket connection to the daemon remains open.
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    /// Queue a [`PanelToDaemon`] message for immediate delivery to the daemon.
    pub fn send(&self, msg: PanelToDaemon) -> Result<(), IpcError> {
        if !self.is_connected() {
            return Err(IpcError::Disconnected);
        }
        self.tx.send(msg).map_err(|_| IpcError::Disconnected)
    }

    /// Queue a [`PanelCommand`] wrapped inside [`PanelToDaemon::Command`].
    pub fn send_command(&self, command: PanelCommand) -> Result<(), IpcError> {
        self.send(PanelToDaemon::Command(command))
    }

    /// Request an immediate [`DaemonSnapshot`] refresh from the daemon.
    pub fn request_snapshot(&self) -> Result<(), IpcError> {
        self.send(PanelToDaemon::RequestSnapshot)
    }
}

/// Unix domain socket IPC client used by the on-demand `--panel` `Panel Process`.
///
/// Connects to the daemon's Unix socket, transmits [`PanelToDaemon`] commands, streams
/// live [`DaemonSnapshot`] updates, and reports daemon disconnect cleanly without panicking.
pub struct PanelIpcClient {
    socket_path: PathBuf,
    sender: PanelIpcSender,
    event_rx: Option<mpsc::UnboundedReceiver<PanelIpcEvent>>,
    guard: Option<PanelIpcClientGuard>,
}

impl PanelIpcClient {
    /// Connect to the daemon socket at [`default_socket_path()`].
    pub fn connect() -> Result<Self, IpcError> {
        Self::connect_at(default_socket_path())
    }

    /// Connect to the daemon socket at an explicit `socket_path` (synchronously verifying connection).
    pub fn connect_at(socket_path: impl Into<PathBuf>) -> Result<Self, IpcError> {
        let socket_path = socket_path.into();
        let std_stream = StdUnixStream::connect(&socket_path).map_err(|source| IpcError::Io {
            path: socket_path.clone(),
            source,
        })?;
        std_stream
            .set_nonblocking(true)
            .map_err(|source| IpcError::Io {
                path: socket_path.clone(),
                source,
            })?;

        Self::from_std_stream(socket_path, std_stream)
    }

    /// Asynchronously connect to the daemon socket at an explicit `socket_path`.
    pub async fn connect_at_async(socket_path: impl Into<PathBuf>) -> Result<Self, IpcError> {
        let socket_path = socket_path.into();
        let tokio_stream = TokioUnixStream::connect(&socket_path)
            .await
            .map_err(|source| IpcError::Io {
                path: socket_path.clone(),
                source,
            })?;
        let std_stream = tokio_stream.into_std().map_err(|source| IpcError::Io {
            path: socket_path.clone(),
            source,
        })?;
        Self::from_std_stream(socket_path, std_stream)
    }

    fn from_std_stream(socket_path: PathBuf, std_stream: StdUnixStream) -> Result<Self, IpcError> {
        let (outbound_tx, outbound_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let connected = Arc::new(AtomicBool::new(true));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let path_for_worker = socket_path.clone();
        let connected_for_worker = Arc::clone(&connected);

        let worker = WorkerRuntime::spawn("kurocat-ipc-client", async move {
            let stream = match TokioUnixStream::from_std(std_stream) {
                Ok(s) => s,
                Err(err) => {
                    tracing::error!(
                        "failed to register client UnixStream {} with tokio: {err}",
                        path_for_worker.display()
                    );
                    connected_for_worker.store(false, Ordering::Release);
                    let _ = event_tx.send(PanelIpcEvent::Disconnected);
                    return;
                }
            };

            run_client_io_loop(
                stream,
                outbound_rx,
                event_tx,
                connected_for_worker,
                shutdown_rx,
            )
            .await;
        })
        .map_err(|source| IpcError::Io {
            path: socket_path.clone(),
            source,
        })?;

        Ok(Self {
            socket_path,
            sender: PanelIpcSender {
                tx: outbound_tx,
                connected,
            },
            event_rx: Some(event_rx),
            guard: Some(PanelIpcClientGuard {
                shutdown_tx,
                worker: Some(worker),
            }),
        })
    }

    /// Filesystem path of the connected Unix domain socket.
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Obtain a cloneable non-blocking [`PanelIpcSender`].
    pub fn sender(&self) -> PanelIpcSender {
        self.sender.clone()
    }

    /// Returns `true` while the daemon socket connection remains active.
    pub fn is_connected(&self) -> bool {
        self.sender.is_connected()
    }

    /// Send a [`PanelToDaemon`] message to the daemon.
    pub fn send(&self, msg: PanelToDaemon) -> Result<(), IpcError> {
        self.sender.send(msg)
    }

    /// Send a [`PanelCommand`] wrapped inside [`PanelToDaemon::Command`].
    pub fn send_command(&self, command: PanelCommand) -> Result<(), IpcError> {
        self.sender.send_command(command)
    }

    /// Request an immediate [`DaemonSnapshot`] refresh from the daemon.
    pub fn request_snapshot(&self) -> Result<(), IpcError> {
        self.sender.request_snapshot()
    }

    /// Non-blockingly poll the next [`PanelIpcEvent`] from the daemon.
    pub fn try_recv(&mut self) -> Option<PanelIpcEvent> {
        self.event_rx.as_mut()?.try_recv().ok()
    }

    /// Asynchronously await the next [`PanelIpcEvent`] from the daemon.
    pub async fn recv(&mut self) -> Option<PanelIpcEvent> {
        self.event_rx.as_mut()?.recv().await
    }

    /// Split this client into a cloneable [`PanelIpcSender`], raw event receiver, and guard
    /// keeping the background client task alive for `iced` subscriptions.
    pub(crate) fn into_parts(
        mut self,
    ) -> (
        PanelIpcSender,
        Option<mpsc::UnboundedReceiver<PanelIpcEvent>>,
        Option<PanelIpcClientGuard>,
    ) {
        let sender = self.sender.clone();
        let rx = self.event_rx.take();
        let guard = self.guard.take();
        (sender, rx, guard)
    }

    /// Gracefully close the client connection and stop background I/O.
    pub fn disconnect(&mut self) {
        self.sender.connected.store(false, Ordering::Release);
        if let Some(mut guard) = self.guard.take() {
            guard.shutdown();
        }
    }
}

impl Drop for PanelIpcClient {
    fn drop(&mut self) {
        if self.guard.is_some() {
            self.disconnect();
        }
    }
}

pub(crate) struct PanelIpcClientGuard {
    shutdown_tx: watch::Sender<bool>,
    worker: Option<WorkerRuntime>,
}

impl PanelIpcClientGuard {
    fn shutdown(&mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(mut worker) = self.worker.take() {
            worker.shutdown();
        }
    }
}

impl Drop for PanelIpcClientGuard {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn run_client_io_loop(
    stream: TokioUnixStream,
    mut outbound_rx: mpsc::UnboundedReceiver<PanelToDaemon>,
    event_tx: mpsc::UnboundedSender<PanelIpcEvent>,
    connected: Arc<AtomicBool>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line_buf = Vec::with_capacity(2048);
    let mut intentional_shutdown = false;

    loop {
        tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    intentional_shutdown = true;
                    break;
                }
            }
            maybe_out = outbound_rx.recv() => {
                match maybe_out {
                    Some(msg) => {
                        if write_json_line(&mut write_half, &msg).await.is_err() {
                            break;
                        }
                    }
                    None => {
                        intentional_shutdown = true;
                        break;
                    }
                }
            }
            inbound = read_bounded_line(&mut reader, &mut line_buf) => {
                match inbound {
                    Ok(Some(line)) if line.is_empty() => continue,
                    Ok(Some(line)) => {
                        match serde_json::from_str::<DaemonToPanel>(&line) {
                            Ok(DaemonToPanel::Snapshot(snapshot)) => {
                                if event_tx.send(PanelIpcEvent::Snapshot(snapshot)).is_err() {
                                    intentional_shutdown = true;
                                    break;
                                }
                            }
                            Ok(DaemonToPanel::FocusTab(tab)) => {
                                if event_tx.send(PanelIpcEvent::FocusTab(tab)).is_err() {
                                    intentional_shutdown = true;
                                    break;
                                }
                            }
                            Ok(DaemonToPanel::Close) => {
                                let _ = event_tx.send(PanelIpcEvent::CloseRequested);
                                intentional_shutdown = true;
                                break;
                            }
                            Err(err) => {
                                tracing::warn!("ignoring malformed DaemonToPanel JSON frame: {err}");
                            }
                        }
                    }
                    Ok(None) | Err(_) => break,
                }
            }
        }
    }

    connected.store(false, Ordering::Release);
    if !intentional_shutdown {
        let _ = event_tx.send(PanelIpcEvent::Disconnected);
    }
}
