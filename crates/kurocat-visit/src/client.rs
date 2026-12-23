//! Async channel-based WebSocket client for official KuroCat Visit (`wss://*.kurocat.org`).
//!
//! Features:
//! - Strict endpoint allowlist enforcement on initial connect and server `redirect` frames
//! - Immediate `register` handshake, dirty `profile`/`door_policy` flush on `registered`
//! - Periodic NTP `ping` keepalive + Christian's algorithm RTT & clock-offset tracking
//! - Exponential-backoff reconnect (`1s..=30s` default) + redirected-node gateway failback
//! - Clean channel-based `VisitClientHandle` (`send`, `recv`, `take_receiver`, `subscribe`, `shutdown`)

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use kurocat_core::VisitConnectionState;
use serde_json::{Map, Value};
use thiserror::Error;
use tokio::net::TcpStream;
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::{Message, Utf8Bytes};
use tokio_tungstenite::{
    connect_async_tls_with_config, Connector, MaybeTlsStream, WebSocketStream,
};
use url::Url;

use crate::endpoint::{
    is_loopback_endpoint, validate_visit_ws_url_with_policy, EndpointError, EndpointPolicy,
    DEFAULT_VISIT_WS_URL,
};
use crate::protocol::{
    is_valid_visit_uid, normalize_uid_input, sanitize_friend_uids, trim_and_bound_chars,
    FriendOnlineStatus, InboundFrame, NtpClockState, OutboundFrame, VisitCatAppearance,
    VisitDoorPolicy, VisitHubMode, VisitIncomingFriendRequest, VisitIncomingKnock,
    VisitMatchLobbyStats, VisitPeerProfile, VisitPetKind, VisitRenderDim, VisitRoomInfo,
    VisitWireProp, MAX_BUBBLE_OR_NOTE_CHARS, MAX_NICK_CHARS, MAX_WIRE_FRIENDS,
};

/// Default initial reconnect backoff delay (`1s`).
pub const DEFAULT_RECONNECT_MIN_DELAY: Duration = Duration::from_secs(1);

/// Default maximum reconnect backoff ceiling (`30s`).
pub const DEFAULT_RECONNECT_MAX_DELAY: Duration = Duration::from_secs(30);

/// Default periodic NTP `ping` keepalive interval (`15s`, matching `visitClient.ts` `NTP_PING_BASE_MS`).
pub const DEFAULT_PING_INTERVAL: Duration = Duration::from_secs(15);

/// Default TCP + TLS + WebSocket upgrade handshake timeout (`15s`).
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

const REDIRECT_MAX_COUNT: usize = 3;
const REDIRECT_WINDOW: Duration = Duration::from_secs(30);
const REDIRECT_DELAY: Duration = Duration::from_millis(50);
const REDIRECT_FAILBACK_THRESHOLD: u32 = 3;
const EVENT_BROADCAST_CAPACITY: usize = 256;
const MAX_PENDING_FRIEND_COMMANDS: usize = 32;
const GRACEFUL_CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Errors returned by [`VisitClientHandle`] configuration, command transmission, or shutdown.
#[derive(Debug, Error)]
pub enum VisitError {
    #[error("invalid Visit WebSocket endpoint: {0}")]
    InvalidEndpoint(#[from] EndpointError),
    #[error("invalid Visit client UID `{0}`")]
    InvalidUid(String),
    #[error("failed to initialize Rustls TLS configuration: {0}")]
    TlsConfig(String),
    #[error("Visit client background task has already stopped")]
    ClientStopped,
    #[error("Visit client background task panicked during shutdown")]
    TaskJoin(String),
}

/// Configuration used to launch a [`VisitClientHandle`].
#[derive(Debug, Clone)]
pub struct VisitClientConfig {
    /// Target Visit relay WebSocket URL (defaults to [`DEFAULT_VISIT_WS_URL`]).
    pub ws_url: String,
    /// Endpoint host allowlist policy (defaults to [`EndpointPolicy::AllowLoopback`]).
    pub endpoint_policy: EndpointPolicy,
    /// Client Visit UID (`KC-XXXXXXX`, `KC-DDDDDD`, or canonical vanity UID).
    pub uid: String,
    /// Optional hex session token for vanity/renamed UIDs (`32..=64` hex chars).
    pub token: Option<String>,
    /// Display nickname (trimmed to 16 chars; defaults to `"小黑猫"` if empty).
    pub nick: String,
    /// Current cat breed identifier (defaults to `"black"` if empty).
    pub breed: String,
    /// Initial door policy (`All`, `Friends`, `Dnd`).
    pub door_policy: VisitDoorPolicy,
    /// Initial saved friend UIDs (normalized, deduplicated, capped at 200).
    pub friend_uids: Vec<String>,
    /// Minimum exponential reconnect backoff delay (default `1s`).
    pub reconnect_min_delay: Duration,
    /// Maximum exponential reconnect backoff delay (default `30s`).
    pub reconnect_max_delay: Duration,
    /// Periodic NTP `ping` keepalive interval while `Online` (default `15s`).
    pub ping_interval: Duration,
    /// Per-attempt WebSocket connect/handshake timeout (default `15s`).
    pub connect_timeout: Duration,
    /// Send an immediate NTP `ping` frame upon receiving `registered` (default `true`).
    pub immediate_ping_on_register: bool,
}

impl VisitClientConfig {
    /// Create a new configuration for `uid`, `nick`, and `breed` targeting [`DEFAULT_VISIT_WS_URL`].
    pub fn new(uid: impl Into<String>, nick: impl Into<String>, breed: impl Into<String>) -> Self {
        Self {
            ws_url: DEFAULT_VISIT_WS_URL.to_string(),
            endpoint_policy: EndpointPolicy::AllowLoopback,
            uid: uid.into(),
            token: None,
            nick: nick.into(),
            breed: breed.into(),
            door_policy: VisitDoorPolicy::Friends,
            friend_uids: Vec::new(),
            reconnect_min_delay: DEFAULT_RECONNECT_MIN_DELAY,
            reconnect_max_delay: DEFAULT_RECONNECT_MAX_DELAY,
            ping_interval: DEFAULT_PING_INTERVAL,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            immediate_ping_on_register: true,
        }
    }

    /// Override the relay WebSocket URL (validated against `self.endpoint_policy` on spawn).
    pub fn with_ws_url(mut self, ws_url: impl Into<String>) -> Self {
        self.ws_url = ws_url.into();
        self
    }

    /// Override the endpoint allowlist policy (e.g. [`EndpointPolicy::ProductionOnly`]).
    pub fn with_endpoint_policy(mut self, policy: EndpointPolicy) -> Self {
        self.endpoint_policy = policy;
        self
    }

    /// Set initial door policy and saved friend UIDs.
    pub fn with_door_policy(mut self, policy: VisitDoorPolicy, friend_uids: Vec<String>) -> Self {
        self.door_policy = policy;
        self.friend_uids = friend_uids;
        self
    }
}

/// Strongly typed commands sent from the daemon to the async Visit client task.
#[derive(Debug, Clone, PartialEq)]
pub enum VisitCommand {
    /// Connect (or resume reconnecting after [`VisitCommand::Disconnect`]).
    Connect,
    /// Gracefully close the WebSocket (`1000`, `"idle"`) and remain `Offline` until `Connect`.
    Disconnect,
    /// Trigger an immediate NTP `{ "t": "ping", "c0": ... }` frame.
    Ping,
    /// Update nickname and breed (sends `profile` if `Online`, or queues until `registered`).
    UpdateProfile { nick: String, breed: String },
    /// Update door policy and friend UIDs (sends `door_policy` if `Online`, or queues until `registered`).
    UpdateDoorPolicy {
        policy: VisitDoorPolicy,
        friend_uids: Vec<String>,
    },
    /// Query online presence for up to 200 friend UIDs (`check_friends`).
    CheckFriends { uids: Vec<String> },
    /// Knock on a friend's door (`knock`).
    Knock {
        target_uid: String,
        mode: VisitHubMode,
        appearance: Option<VisitCatAppearance>,
    },
    /// Accept or decline an incoming knock (`knock_reply`).
    ReplyKnock {
        from_uid: String,
        accept: bool,
        mode: VisitHubMode,
    },
    /// Cancel an outgoing pending knock (`knock_cancel`).
    CancelKnock { target_uid: String },
    /// Leave the current Visit room (`leave`).
    Leave,
    /// Send an asynchronous UID friend request (`uid_friend_req`).
    SendUidFriendRequest { target_uid: String, note: String },
    /// Accept or decline an asynchronous UID friend request (`uid_friend_reply`).
    ReplyUidFriendRequest {
        req_id: String,
        from_uid: String,
        accept: bool,
    },
    /// Remove a mutual UID friend (`uid_friend_remove`).
    RemoveUidFriend { target_uid: String },
    /// Request mutual friend exchange during an anonymous matched room (`friend_req`).
    SendRoomFriendRequest,
    /// Reply to an in-room friend exchange request (`friend_reply`).
    ReplyRoomFriendRequest { accept: bool },
    /// Join random matchmaking queue (`match_join`).
    JoinRandomMatch {
        vibe: String,
        dim: Option<VisitRenderDim>,
        locale: Option<String>,
        appearance: Option<VisitCatAppearance>,
    },
    /// Cancel active random matchmaking (`match_cancel`).
    CancelRandomMatch,
    /// Request live matchmaking lobby statistics (`match_stats`).
    RequestMatchStats,
    /// Send a privacy-redacted 4-zone typing keystroke pulse (`v_key`).
    SendKeyPulse { zone: u8 },
    /// Broadcast local cat appearance to visiting peer (`v_skin`).
    SendSkin { appearance: VisitCatAppearance },
    /// Broadcast companion prop selection to visiting peer (`v_prop`).
    SendProp { prop: VisitWireProp, detach: bool },
    /// Send a chat or preset speech bubble to visiting peer (`v_bubble`).
    SendBubble {
        text: String,
        preset_id: Option<String>,
    },
    /// Pet the visiting peer's cat on `head` or `chin` (`v_pet`).
    SendPet { kind: VisitPetKind },
    /// Send a head pat interaction (`v_pat`).
    SendPat,
    /// Send a nose boop interaction (`v_boop`).
    SendBoop,
    /// Send a tail poke interaction (`v_tail`).
    SendTail { escalated: bool },
    /// Gracefully close the WebSocket (`1000`, `"bye"`) and terminate the background client task.
    Shutdown,
}

/// Strongly typed domain events emitted by the async Visit client task.
#[derive(Debug, Clone, PartialEq)]
pub enum VisitEvent {
    ConnectionChanged {
        state: VisitConnectionState,
        rtt_ms: Option<u32>,
        clock_offset_ms: i64,
        online_count: u32,
    },
    Registered {
        uid: String,
        reassigned: bool,
        nick: String,
        online_count: u32,
        server_ms: Option<u64>,
    },
    UidRenamed {
        uid: String,
        token: Option<String>,
    },
    Pong {
        rtt_ms: u32,
        clock_offset_ms: i64,
        server_ms: u64,
    },
    FriendsStatus {
        friends: BTreeMap<String, FriendOnlineStatus>,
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
    MatchWaiting {
        vibe: String,
        queue_size: u32,
    },
    MatchCancelled {
        reason: Option<String>,
    },
    MatchStats(VisitMatchLobbyStats),
    RoomFriendReqSent,
    RoomFriendReqReceived {
        from_nick: String,
        from_breed: String,
    },
    RoomFriendReqDeclined,
    RoomFriendReqClosed,
    RoomFriendExchanged {
        peer_uid: String,
        peer_nick: String,
        peer_breed: String,
        free_chat_unlocked: bool,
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
    RemoteKeyPulse {
        zone: u8,
    },
    RemoteSkin {
        appearance: Option<VisitCatAppearance>,
    },
    RemoteProp {
        prop: VisitWireProp,
        detach: bool,
    },
    RemoteBubble {
        text: String,
        preset_id: Option<String>,
    },
    BubbleModerated {
        text: String,
        level: String,
        muted: bool,
    },
    RemotePet {
        kind: VisitPetKind,
    },
    RemotePat,
    RemoteBoop,
    RemoteTail {
        escalated: bool,
    },
    OtherRelay {
        t: String,
        payload: Map<String, Value>,
    },
    ServerError {
        code: String,
        message: String,
    },
}

/// Lightweight cloneable sender for issuing [`VisitCommand`]s from multiple tasks.
#[derive(Debug, Clone)]
pub struct VisitCommandSender {
    tx: mpsc::UnboundedSender<VisitCommand>,
}

impl VisitCommandSender {
    pub fn send(&self, command: VisitCommand) -> Result<(), VisitError> {
        self.tx.send(command).map_err(|_| VisitError::ClientStopped)
    }
}

/// Primary handle to a running async Visit WebSocket client task.
///
/// Supports non-blocking command sending (`send` + typed helper methods), lossless
/// FIFO event consumption from startup (`recv` / `take_receiver`), multi-consumer
/// live event subscription (`subscribe`), and deterministic graceful `shutdown()`.
#[derive(Debug)]
pub struct VisitClientHandle {
    cmd_tx: mpsc::UnboundedSender<VisitCommand>,
    event_rx: Option<mpsc::UnboundedReceiver<VisitEvent>>,
    event_bcast_tx: broadcast::Sender<VisitEvent>,
    task: Option<JoinHandle<()>>,
}

impl VisitClientHandle {
    /// Validate `config`, spawn the background WebSocket client task, and start connecting immediately.
    pub fn connect(config: VisitClientConfig) -> Result<Self, VisitError> {
        Self::spawn_internal(config, false)
    }

    /// Validate `config` and spawn the background client task in `Offline` mode
    /// (zero network sockets opened until [`VisitCommand::Connect`] is sent).
    pub fn spawn_offline(config: VisitClientConfig) -> Result<Self, VisitError> {
        Self::spawn_internal(config, true)
    }

    fn spawn_internal(
        config: VisitClientConfig,
        initially_offline: bool,
    ) -> Result<Self, VisitError> {
        let initial_url =
            validate_visit_ws_url_with_policy(&config.ws_url, config.endpoint_policy)?;
        let normalized_uid = normalize_uid_input(&config.uid);
        if normalized_uid.is_empty() || !is_valid_visit_uid(&normalized_uid) {
            return Err(VisitError::InvalidUid(config.uid));
        }

        let connector = build_rustls_connector()?;
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (event_bcast_tx, _) = broadcast::channel(EVENT_BROADCAST_CAPACITY);

        let worker = VisitWorker::new(
            config,
            initial_url,
            normalized_uid,
            initially_offline,
            connector,
            cmd_rx,
            event_tx,
            event_bcast_tx.clone(),
        );
        let task = tokio::spawn(worker.run());

        Ok(Self {
            cmd_tx,
            event_rx: Some(event_rx),
            event_bcast_tx,
            task: Some(task),
        })
    }

    /// Obtain a cloneable [`VisitCommandSender`] handle.
    pub fn command_sender(&self) -> VisitCommandSender {
        VisitCommandSender {
            tx: self.cmd_tx.clone(),
        }
    }

    /// Send a [`VisitCommand`] to the background client task.
    pub fn send(&self, command: VisitCommand) -> Result<(), VisitError> {
        self.cmd_tx
            .send(command)
            .map_err(|_| VisitError::ClientStopped)
    }

    /// Subscribe to live [`VisitEvent`] broadcasts (can be called multiple times).
    pub fn subscribe(&self) -> broadcast::Receiver<VisitEvent> {
        self.event_bcast_tx.subscribe()
    }

    /// Receive the next [`VisitEvent`] from the primary lossless FIFO event queue.
    ///
    /// Returns `None` if the background client task has exited or if [`Self::take_receiver`]
    /// was already used to move the receiver into an external `tokio::select!` loop.
    pub async fn recv(&mut self) -> Option<VisitEvent> {
        match &mut self.event_rx {
            Some(rx) => rx.recv().await,
            None => None,
        }
    }

    /// Take ownership of the primary lossless `mpsc::UnboundedReceiver<VisitEvent>`
    /// for integration into a `tokio::select!` event loop.
    pub fn take_receiver(&mut self) -> Option<mpsc::UnboundedReceiver<VisitEvent>> {
        self.event_rx.take()
    }

    /// Convenience helper: send [`VisitCommand::Ping`].
    pub fn ping(&self) -> Result<(), VisitError> {
        self.send(VisitCommand::Ping)
    }

    /// Convenience helper: send [`VisitCommand::CheckFriends`].
    pub fn check_friends(&self, uids: Vec<String>) -> Result<(), VisitError> {
        self.send(VisitCommand::CheckFriends { uids })
    }

    /// Convenience helper: send [`VisitCommand::Knock`].
    pub fn knock(
        &self,
        target_uid: impl Into<String>,
        mode: VisitHubMode,
        appearance: Option<VisitCatAppearance>,
    ) -> Result<(), VisitError> {
        self.send(VisitCommand::Knock {
            target_uid: target_uid.into(),
            mode,
            appearance,
        })
    }

    /// Convenience helper: send [`VisitCommand::ReplyKnock`].
    pub fn reply_knock(
        &self,
        from_uid: impl Into<String>,
        accept: bool,
        mode: VisitHubMode,
    ) -> Result<(), VisitError> {
        self.send(VisitCommand::ReplyKnock {
            from_uid: from_uid.into(),
            accept,
            mode,
        })
    }

    /// Convenience helper: send [`VisitCommand::CancelKnock`].
    pub fn cancel_knock(&self, target_uid: impl Into<String>) -> Result<(), VisitError> {
        self.send(VisitCommand::CancelKnock {
            target_uid: target_uid.into(),
        })
    }

    /// Convenience helper: send [`VisitCommand::Leave`].
    pub fn leave(&self) -> Result<(), VisitError> {
        self.send(VisitCommand::Leave)
    }

    /// Convenience helper: send [`VisitCommand::SendKeyPulse`] (`v_key`).
    pub fn send_key_pulse(&self, zone: u8) -> Result<(), VisitError> {
        self.send(VisitCommand::SendKeyPulse { zone })
    }

    /// Convenience helper: send [`VisitCommand::SendSkin`] (`v_skin`).
    pub fn send_skin(&self, appearance: VisitCatAppearance) -> Result<(), VisitError> {
        self.send(VisitCommand::SendSkin { appearance })
    }

    /// Convenience helper: send [`VisitCommand::SendProp`] (`v_prop`).
    pub fn send_prop(&self, prop: VisitWireProp, detach: bool) -> Result<(), VisitError> {
        self.send(VisitCommand::SendProp { prop, detach })
    }

    /// Convenience helper: send [`VisitCommand::SendBubble`] (`v_bubble`).
    pub fn send_bubble(
        &self,
        text: impl Into<String>,
        preset_id: Option<String>,
    ) -> Result<(), VisitError> {
        self.send(VisitCommand::SendBubble {
            text: text.into(),
            preset_id,
        })
    }

    /// Convenience helper: send [`VisitCommand::SendPet`] (`v_pet`).
    pub fn send_pet(&self, kind: VisitPetKind) -> Result<(), VisitError> {
        self.send(VisitCommand::SendPet { kind })
    }

    /// Gracefully close any active WebSocket connection (`1000`, `"bye"`) and await clean
    /// termination of the background task.
    pub async fn shutdown(&mut self) -> Result<(), VisitError> {
        let _ = self.cmd_tx.send(VisitCommand::Shutdown);
        if let Some(join_handle) = self.task.take() {
            join_handle
                .await
                .map_err(|e| VisitError::TaskJoin(e.to_string()))?;
        }
        Ok(())
    }
}

/// Compute the next exponential reconnect backoff delay clamped to `[min_delay, max_delay]`.
pub fn next_backoff_delay(current: Duration, min_delay: Duration, max_delay: Duration) -> Duration {
    let floor = min_delay.max(Duration::from_millis(10));
    let ceiling = max_delay.max(floor);
    current.saturating_mul(2).clamp(floor, ceiling)
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

#[allow(deprecated)]
fn build_rustls_connector() -> Result<Connector, VisitError> {
    let mut root_store = rustls::RootCertStore::empty();
    root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls_config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| VisitError::TlsConfig(e.to_string()))?
        .with_root_certificates(root_store)
        .with_no_client_auth();
    Ok(Connector::Rustls(Arc::new(tls_config)))
}

fn clean_nick(raw: &str) -> String {
    let s = trim_and_bound_chars(raw, MAX_NICK_CHARS);
    if s.is_empty() {
        "小黑猫".to_string()
    } else {
        s
    }
}

fn clean_breed(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        "black".to_string()
    } else {
        s.to_string()
    }
}

fn clean_token(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|t| (32..=64).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(ToString::to_string)
}

enum SessionOutcome {
    Disconnected,
    Redirected,
    StayOffline,
    Shutdown,
}

#[derive(Debug, Clone)]
struct PendingKnockCommand {
    target_uid: String,
    mode: VisitHubMode,
    appearance: Option<VisitCatAppearance>,
}

#[derive(Debug, Clone)]
struct PendingUidFriendReply {
    req_id: String,
    from_uid: String,
    accept: bool,
}

struct VisitWorker {
    initial_url: Url,
    active_url: Url,
    redirect_policy: EndpointPolicy,
    uid: String,
    token: Option<String>,
    nick: String,
    breed: String,
    door_policy: VisitDoorPolicy,
    friend_uids: Vec<String>,
    reconnect_min_delay: Duration,
    reconnect_max_delay: Duration,
    ping_interval: Duration,
    connect_timeout: Duration,
    immediate_ping_on_register: bool,
    intentionally_offline: bool,
    state: VisitConnectionState,
    ntp: NtpClockState,
    online_count: u32,
    active_room: Option<VisitRoomInfo>,
    pending_knock: Option<PendingKnockCommand>,
    pending_uid_friend_reqs: VecDeque<(String, String)>,
    pending_uid_friend_replies: VecDeque<PendingUidFriendReply>,
    pending_check_friends: Vec<String>,
    consecutive_failures: u32,
    current_backoff: Duration,
    redirect_timestamps: VecDeque<Instant>,
    connector: Connector,
    cmd_rx: mpsc::UnboundedReceiver<VisitCommand>,
    event_tx: mpsc::UnboundedSender<VisitEvent>,
    event_bcast_tx: broadcast::Sender<VisitEvent>,
}

impl VisitWorker {
    #[allow(clippy::too_many_arguments)]
    fn new(
        config: VisitClientConfig,
        initial_url: Url,
        normalized_uid: String,
        initially_offline: bool,
        connector: Connector,
        cmd_rx: mpsc::UnboundedReceiver<VisitCommand>,
        event_tx: mpsc::UnboundedSender<VisitEvent>,
        event_bcast_tx: broadcast::Sender<VisitEvent>,
    ) -> Self {
        // Production endpoints may NEVER be redirected by a remote frame to loopback.
        let redirect_policy = if config.endpoint_policy == EndpointPolicy::AllowLoopback
            && is_loopback_endpoint(&initial_url)
        {
            EndpointPolicy::AllowLoopback
        } else {
            EndpointPolicy::ProductionOnly
        };
        let min_delay = config.reconnect_min_delay.max(Duration::from_millis(10));
        let max_delay = config.reconnect_max_delay.max(min_delay);
        let ping_interval = config.ping_interval.max(Duration::from_millis(25));
        let connect_timeout = config.connect_timeout.max(Duration::from_millis(100));

        Self {
            active_url: initial_url.clone(),
            initial_url,
            redirect_policy,
            uid: normalized_uid,
            token: clean_token(config.token.as_deref()),
            nick: clean_nick(&config.nick),
            breed: clean_breed(&config.breed),
            door_policy: config.door_policy,
            friend_uids: sanitize_friend_uids(&config.friend_uids),
            reconnect_min_delay: min_delay,
            reconnect_max_delay: max_delay,
            ping_interval,
            connect_timeout,
            immediate_ping_on_register: config.immediate_ping_on_register,
            intentionally_offline: initially_offline,
            state: VisitConnectionState::Offline,
            ntp: NtpClockState::new(),
            online_count: 1,
            active_room: None,
            pending_knock: None,
            pending_uid_friend_reqs: VecDeque::new(),
            pending_uid_friend_replies: VecDeque::new(),
            pending_check_friends: Vec::new(),
            consecutive_failures: 0,
            current_backoff: min_delay,
            redirect_timestamps: VecDeque::new(),
            connector,
            cmd_rx,
            event_tx,
            event_bcast_tx,
        }
    }

    fn emit(&self, event: VisitEvent) {
        let _ = self.event_tx.send(event.clone());
        let _ = self.event_bcast_tx.send(event);
    }

    fn set_state(&mut self, next: VisitConnectionState) {
        if self.state != next {
            self.state = next;
            self.emit(VisitEvent::ConnectionChanged {
                state: next,
                rtt_ms: self.ntp.rtt_ms(),
                clock_offset_ms: self.ntp.clock_offset_ms(),
                online_count: self.online_count,
            });
        }
    }

    fn queue_pending_knock(
        &mut self,
        target_uid: &str,
        mode: VisitHubMode,
        appearance: Option<VisitCatAppearance>,
    ) {
        let clean_target = normalize_uid_input(target_uid);
        if !clean_target.is_empty() && is_valid_visit_uid(&clean_target) {
            self.pending_knock = Some(PendingKnockCommand {
                target_uid: clean_target,
                mode,
                appearance,
            });
        }
    }

    fn cancel_pending_knock(&mut self, target_uid: &str) -> bool {
        let clean_target = normalize_uid_input(target_uid);
        if self
            .pending_knock
            .as_ref()
            .is_some_and(|k| k.target_uid.eq_ignore_ascii_case(&clean_target))
        {
            self.pending_knock = None;
            true
        } else {
            false
        }
    }

    fn queue_pending_uid_friend_req(&mut self, target_uid: &str, note: &str) {
        let clean_target = normalize_uid_input(target_uid);
        if clean_target.is_empty() || !is_valid_visit_uid(&clean_target) {
            return;
        }
        let clean_note = trim_and_bound_chars(note, MAX_BUBBLE_OR_NOTE_CHARS);
        self.pending_uid_friend_reqs
            .retain(|(uid, _)| !uid.eq_ignore_ascii_case(&clean_target));
        if self.pending_uid_friend_reqs.len() >= MAX_PENDING_FRIEND_COMMANDS {
            self.pending_uid_friend_reqs.pop_front();
        }
        self.pending_uid_friend_reqs
            .push_back((clean_target, clean_note));
    }

    fn queue_pending_uid_friend_reply(&mut self, req_id: &str, from_uid: &str, accept: bool) {
        let clean_from = normalize_uid_input(from_uid);
        if clean_from.is_empty() || !is_valid_visit_uid(&clean_from) {
            return;
        }
        self.pending_uid_friend_replies.retain(|item| {
            !(item.from_uid.eq_ignore_ascii_case(&clean_from) && item.req_id == req_id)
        });
        if self.pending_uid_friend_replies.len() >= MAX_PENDING_FRIEND_COMMANDS {
            self.pending_uid_friend_replies.pop_front();
        }
        self.pending_uid_friend_replies
            .push_back(PendingUidFriendReply {
                req_id: req_id.to_string(),
                from_uid: clean_from,
                accept,
            });
    }

    fn queue_pending_check_friends(&mut self, uids: &[String]) {
        for uid in sanitize_friend_uids(uids) {
            if self.pending_check_friends.len() >= MAX_WIRE_FRIENDS {
                break;
            }
            if !self.pending_check_friends.contains(&uid) {
                self.pending_check_friends.push(uid);
            }
        }
    }

    fn fail_or_clear_pending_commands(&mut self, emit_error: bool) {
        let had_knock = self.pending_knock.take().is_some();
        let had_friend_reqs = !self.pending_uid_friend_reqs.is_empty();
        self.pending_uid_friend_reqs.clear();
        self.pending_uid_friend_replies.clear();
        self.pending_check_friends.clear();

        if emit_error && (had_knock || had_friend_reqs) {
            self.emit(VisitEvent::ServerError {
                code: "CONNECT_FAILED".to_string(),
                message: "连接串门服务器失败，待发送请求已取消".to_string(),
            });
        }
    }

    fn apply_offline_mutation(&mut self, cmd: &VisitCommand) {
        match cmd {
            VisitCommand::UpdateProfile { nick, breed } => {
                self.nick = clean_nick(nick);
                self.breed = clean_breed(breed);
            }
            VisitCommand::UpdateDoorPolicy {
                policy,
                friend_uids,
            } => {
                self.door_policy = *policy;
                self.friend_uids = sanitize_friend_uids(friend_uids);
            }
            VisitCommand::RemoveUidFriend { target_uid } => {
                let clean = normalize_uid_input(target_uid);
                if !clean.is_empty() {
                    self.friend_uids.retain(|u| u != &clean);
                }
            }
            VisitCommand::Knock {
                target_uid,
                mode,
                appearance,
            } => {
                self.queue_pending_knock(target_uid, *mode, appearance.clone());
            }
            VisitCommand::CancelKnock { target_uid } => {
                self.cancel_pending_knock(target_uid);
            }
            VisitCommand::Leave => {
                self.pending_knock = None;
            }
            VisitCommand::SendUidFriendRequest { target_uid, note } => {
                self.queue_pending_uid_friend_req(target_uid, note);
            }
            VisitCommand::ReplyUidFriendRequest {
                req_id,
                from_uid,
                accept,
            } => {
                self.queue_pending_uid_friend_reply(req_id, from_uid, *accept);
            }
            VisitCommand::CheckFriends { uids } => {
                self.queue_pending_check_friends(uids);
            }
            _ => {}
        }
    }

    async fn run(mut self) {
        loop {
            if self.intentionally_offline {
                self.set_state(VisitConnectionState::Offline);
                match self.cmd_rx.recv().await {
                    None | Some(VisitCommand::Shutdown) => break,
                    Some(VisitCommand::Connect) => {
                        self.intentionally_offline = false;
                        self.consecutive_failures = 0;
                        self.current_backoff = self.reconnect_min_delay;
                        continue;
                    }
                    Some(other) => {
                        self.apply_offline_mutation(&other);
                        continue;
                    }
                }
            }

            let connecting_state = if self.state == VisitConnectionState::Offline {
                VisitConnectionState::Connecting
            } else {
                VisitConnectionState::Reconnecting
            };
            self.set_state(connecting_state);

            let ws_stream = match self.connect_with_cancellation().await {
                ConnectAttempt::Connected(stream) => *stream,
                ConnectAttempt::Failed => {
                    self.fail_or_clear_pending_commands(true);
                    self.record_connection_failure();
                    self.set_state(VisitConnectionState::Reconnecting);
                    if !self.wait_backoff().await {
                        break;
                    }
                    continue;
                }
                ConnectAttempt::StayOffline => {
                    self.fail_or_clear_pending_commands(false);
                    self.intentionally_offline = true;
                    self.set_state(VisitConnectionState::Offline);
                    continue;
                }
                ConnectAttempt::Shutdown => {
                    self.fail_or_clear_pending_commands(false);
                    self.set_state(VisitConnectionState::Offline);
                    break;
                }
            };

            match self.run_connected_session(ws_stream).await {
                SessionOutcome::Disconnected => {
                    self.fail_or_clear_pending_commands(true);
                    self.record_connection_failure();
                    self.set_state(VisitConnectionState::Reconnecting);
                    if !self.wait_backoff().await {
                        break;
                    }
                }
                SessionOutcome::Redirected => {
                    self.set_state(VisitConnectionState::Reconnecting);
                    if !self.wait_fixed_delay(REDIRECT_DELAY).await {
                        break;
                    }
                }
                SessionOutcome::StayOffline => {
                    self.fail_or_clear_pending_commands(false);
                    self.intentionally_offline = true;
                    self.consecutive_failures = 0;
                    self.current_backoff = self.reconnect_min_delay;
                    self.set_state(VisitConnectionState::Offline);
                }
                SessionOutcome::Shutdown => {
                    self.fail_or_clear_pending_commands(false);
                    self.set_state(VisitConnectionState::Offline);
                    break;
                }
            }
        }
    }

    fn record_connection_failure(&mut self) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if self.active_url != self.initial_url
            && self.consecutive_failures >= REDIRECT_FAILBACK_THRESHOLD
        {
            tracing::warn!(
                "redirected Visit relay {} failed {} times; failing back to {}",
                self.active_url,
                self.consecutive_failures,
                self.initial_url
            );
            self.active_url = self.initial_url.clone();
        }
    }

    async fn connect_with_cancellation(&mut self) -> ConnectAttempt {
        let target = self.active_url.as_str().to_string();
        let connector = self.connector.clone();
        let timeout_dur = self.connect_timeout;

        let connect_fut = tokio::time::timeout(
            timeout_dur,
            connect_async_tls_with_config(target.as_str(), None, true, Some(connector)),
        );
        tokio::pin!(connect_fut);

        loop {
            tokio::select! {
                res = &mut connect_fut => {
                    return match res {
                        Ok(Ok((stream, _resp))) => ConnectAttempt::Connected(Box::new(stream)),
                        Ok(Err(err)) => {
                            tracing::debug!("Visit WebSocket connect to {} failed: {}", target, err);
                            ConnectAttempt::Failed
                        }
                        Err(_) => {
                            tracing::debug!("Visit WebSocket connect to {} timed out", target);
                            ConnectAttempt::Failed
                        }
                    };
                }
                cmd = self.cmd_rx.recv() => {
                    match cmd {
                        None | Some(VisitCommand::Shutdown) => return ConnectAttempt::Shutdown,
                        Some(VisitCommand::Disconnect) => return ConnectAttempt::StayOffline,
                        Some(other) => {
                            self.apply_offline_mutation(&other);
                        }
                    }
                }
            }
        }
    }

    /// Wait for `self.current_backoff` and advance exponential backoff; returns `false` on `Shutdown`.
    async fn wait_backoff(&mut self) -> bool {
        let delay = self.current_backoff;
        self.current_backoff = next_backoff_delay(
            self.current_backoff,
            self.reconnect_min_delay,
            self.reconnect_max_delay,
        );
        self.wait_fixed_delay(delay).await
    }

    /// Sleep for `delay` while remaining immediately responsive to `Shutdown`, `Disconnect`, `Connect`, and state updates.
    async fn wait_fixed_delay(&mut self, delay: Duration) -> bool {
        let sleep_fut = tokio::time::sleep(delay);
        tokio::pin!(sleep_fut);

        loop {
            tokio::select! {
                () = &mut sleep_fut => return true,
                cmd = self.cmd_rx.recv() => {
                    match cmd {
                        None | Some(VisitCommand::Shutdown) => {
                            self.fail_or_clear_pending_commands(false);
                            self.set_state(VisitConnectionState::Offline);
                            return false;
                        }
                        Some(VisitCommand::Disconnect) => {
                            self.fail_or_clear_pending_commands(false);
                            self.intentionally_offline = true;
                            self.consecutive_failures = 0;
                            self.current_backoff = self.reconnect_min_delay;
                            self.set_state(VisitConnectionState::Offline);
                            return true;
                        }
                        Some(VisitCommand::Connect) => {
                            // Immediate manual reconnect wake-up
                            self.intentionally_offline = false;
                            return true;
                        }
                        Some(other) => {
                            self.apply_offline_mutation(&other);
                        }
                    }
                }
            }
        }
    }

    async fn send_frame(&self, ws: &mut WsStream, frame: &OutboundFrame) -> Result<(), ()> {
        let json = frame.to_json_string().map_err(|_| ())?;
        ws.send(Message::Text(Utf8Bytes::from(json)))
            .await
            .map_err(|err| {
                tracing::debug!("failed sending Visit WebSocket frame: {}", err);
            })
    }

    async fn close_ws_gracefully(ws: &mut WsStream, reason: &'static str) {
        let _ = tokio::time::timeout(
            GRACEFUL_CLOSE_TIMEOUT,
            ws.close(Some(CloseFrame {
                code: CloseCode::Normal,
                reason: Utf8Bytes::from_static(reason),
            })),
        )
        .await;
    }

    fn emit_peer_left_if_in_room(&mut self, reason: &str) {
        if let Some(old_room) = self.active_room.take() {
            self.emit(VisitEvent::PeerLeft {
                uid: old_room.peer.uid,
                nick: old_room.peer.nick,
                reason: reason.to_string(),
            });
        }
    }

    async fn run_connected_session(&mut self, mut ws: WsStream) -> SessionOutcome {
        let register_frame = OutboundFrame::Register {
            uid: self.uid.clone(),
            token: self.token.clone(),
            nick: self.nick.clone(),
            breed: self.breed.clone(),
            door_policy: self.door_policy,
            friend_uids: self.friend_uids.clone(),
        };
        if self.send_frame(&mut ws, &register_frame).await.is_err() {
            return SessionOutcome::Disconnected;
        }

        let mut registered_yet = false;
        let mut profile_dirty = false;
        let mut policy_dirty = false;

        let mut ping_ticker = tokio::time::interval(self.ping_interval);
        ping_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Consume the immediate tick at t=0; post-register ping handles initial RTT lock.
        ping_ticker.tick().await;

        loop {
            tokio::select! {
                incoming = ws.next() => {
                    match incoming {
                        Some(Ok(Message::Text(text))) => {
                            match self.handle_text_message(
                                &mut ws,
                                text.as_str(),
                                &mut registered_yet,
                                &mut profile_dirty,
                                &mut policy_dirty,
                            ).await {
                                Ok(Some(outcome)) => return outcome,
                                Ok(None) => {}
                                Err(()) => {
                                    self.emit_peer_left_if_in_room("network_lost");
                                    return SessionOutcome::Disconnected;
                                }
                            }
                        }
                        Some(Ok(Message::Ping(payload))) => {
                            if ws.send(Message::Pong(payload)).await.is_err() {
                                self.emit_peer_left_if_in_room("network_lost");
                                return SessionOutcome::Disconnected;
                            }
                        }
                        Some(Ok(Message::Pong(_))) | Some(Ok(Message::Binary(_))) | Some(Ok(Message::Frame(_))) => {}
                        Some(Ok(Message::Close(_))) | None => {
                            self.emit_peer_left_if_in_room("network_lost");
                            return SessionOutcome::Disconnected;
                        }
                        Some(Err(err)) => {
                            tracing::debug!("Visit WebSocket read error: {}", err);
                            self.emit_peer_left_if_in_room("network_lost");
                            return SessionOutcome::Disconnected;
                        }
                    }
                }

                cmd = self.cmd_rx.recv() => {
                    match cmd {
                        None | Some(VisitCommand::Shutdown) => {
                            self.active_room = None;
                            Self::close_ws_gracefully(&mut ws, "bye").await;
                            return SessionOutcome::Shutdown;
                        }
                        Some(VisitCommand::Disconnect) => {
                            self.active_room = None;
                            Self::close_ws_gracefully(&mut ws, "idle").await;
                            return SessionOutcome::StayOffline;
                        }
                        Some(VisitCommand::Connect) => {
                            // Already connected or registering
                        }
                        Some(other) => {
                            if self.handle_outbound_command(
                                &mut ws,
                                other,
                                registered_yet,
                                &mut profile_dirty,
                                &mut policy_dirty,
                            ).await.is_err() {
                                self.emit_peer_left_if_in_room("network_lost");
                                return SessionOutcome::Disconnected;
                            }
                        }
                    }
                }

                _ = ping_ticker.tick() => {
                    if registered_yet
                        && self.send_frame(&mut ws, &OutboundFrame::Ping { c0: now_epoch_ms() }).await.is_err()
                    {
                        self.emit_peer_left_if_in_room("network_lost");
                        return SessionOutcome::Disconnected;
                    }
                }
            }
        }
    }

    async fn handle_outbound_command(
        &mut self,
        ws: &mut WsStream,
        cmd: VisitCommand,
        registered_yet: bool,
        profile_dirty: &mut bool,
        policy_dirty: &mut bool,
    ) -> Result<(), ()> {
        match cmd {
            VisitCommand::Ping => {
                self.send_frame(ws, &OutboundFrame::Ping { c0: now_epoch_ms() })
                    .await
            }
            VisitCommand::UpdateProfile { nick, breed } => {
                self.nick = clean_nick(&nick);
                self.breed = clean_breed(&breed);
                if registered_yet {
                    *profile_dirty = false;
                    self.send_frame(
                        ws,
                        &OutboundFrame::Profile {
                            nick: self.nick.clone(),
                            breed: self.breed.clone(),
                        },
                    )
                    .await
                } else {
                    *profile_dirty = true;
                    Ok(())
                }
            }
            VisitCommand::UpdateDoorPolicy {
                policy,
                friend_uids,
            } => {
                self.door_policy = policy;
                self.friend_uids = sanitize_friend_uids(&friend_uids);
                if registered_yet {
                    *policy_dirty = false;
                    self.send_frame(
                        ws,
                        &OutboundFrame::DoorPolicy {
                            policy: self.door_policy,
                            friend_uids: self.friend_uids.clone(),
                        },
                    )
                    .await
                } else {
                    *policy_dirty = true;
                    Ok(())
                }
            }
            VisitCommand::CheckFriends { uids } => {
                if !registered_yet {
                    self.queue_pending_check_friends(&uids);
                    return Ok(());
                }
                let clean = sanitize_friend_uids(&uids);
                if clean.is_empty() {
                    return Ok(());
                }
                self.send_frame(ws, &OutboundFrame::CheckFriends { uids: clean })
                    .await
            }
            VisitCommand::Knock {
                target_uid,
                mode,
                appearance,
            } => {
                if !registered_yet {
                    self.queue_pending_knock(&target_uid, mode, appearance);
                    return Ok(());
                }
                let clean_target = normalize_uid_input(&target_uid);
                if clean_target.is_empty() {
                    return Ok(());
                }
                self.send_frame(
                    ws,
                    &OutboundFrame::Knock {
                        target_uid: clean_target,
                        mode,
                        appearance,
                    },
                )
                .await
            }
            VisitCommand::ReplyKnock {
                from_uid,
                accept,
                mode,
            } => {
                let clean_from = normalize_uid_input(&from_uid);
                if clean_from.is_empty() {
                    return Ok(());
                }
                self.send_frame(
                    ws,
                    &OutboundFrame::KnockReply {
                        from_uid: clean_from,
                        accept,
                        mode,
                    },
                )
                .await
            }
            VisitCommand::CancelKnock { target_uid } => {
                if !registered_yet {
                    self.cancel_pending_knock(&target_uid);
                    return Ok(());
                }
                let _ = self.cancel_pending_knock(&target_uid);
                let clean_target = normalize_uid_input(&target_uid);
                if clean_target.is_empty() {
                    return Ok(());
                }
                self.send_frame(
                    ws,
                    &OutboundFrame::KnockCancel {
                        target_uid: clean_target,
                    },
                )
                .await
            }
            VisitCommand::Leave => {
                self.active_room = None;
                self.pending_knock = None;
                if !registered_yet {
                    return Ok(());
                }
                self.send_frame(ws, &OutboundFrame::Leave).await
            }
            VisitCommand::SendUidFriendRequest { target_uid, note } => {
                if !registered_yet {
                    self.queue_pending_uid_friend_req(&target_uid, &note);
                    return Ok(());
                }
                let clean_target = normalize_uid_input(&target_uid);
                if clean_target.is_empty() {
                    return Ok(());
                }
                let clean_note = trim_and_bound_chars(&note, MAX_BUBBLE_OR_NOTE_CHARS);
                self.send_frame(
                    ws,
                    &OutboundFrame::UidFriendReq {
                        target_uid: clean_target,
                        note: clean_note,
                    },
                )
                .await
            }
            VisitCommand::ReplyUidFriendRequest {
                req_id,
                from_uid,
                accept,
            } => {
                if !registered_yet {
                    self.queue_pending_uid_friend_reply(&req_id, &from_uid, accept);
                    return Ok(());
                }
                let clean_from = normalize_uid_input(&from_uid);
                if clean_from.is_empty() {
                    return Ok(());
                }
                self.send_frame(
                    ws,
                    &OutboundFrame::UidFriendReply {
                        req_id,
                        from_uid: clean_from,
                        accept,
                    },
                )
                .await
            }
            VisitCommand::RemoveUidFriend { target_uid } => {
                let clean_target = normalize_uid_input(&target_uid);
                if clean_target.is_empty() {
                    return Ok(());
                }
                self.friend_uids.retain(|u| u != &clean_target);
                self.send_frame(
                    ws,
                    &OutboundFrame::UidFriendRemove {
                        target_uid: clean_target,
                    },
                )
                .await
            }
            VisitCommand::SendRoomFriendRequest => {
                self.send_frame(ws, &OutboundFrame::FriendReq).await
            }
            VisitCommand::ReplyRoomFriendRequest { accept } => {
                self.send_frame(ws, &OutboundFrame::FriendReply { accept })
                    .await
            }
            VisitCommand::JoinRandomMatch {
                vibe,
                dim,
                locale,
                appearance,
            } => {
                let clean_vibe = if vibe.trim().is_empty() {
                    "any".to_string()
                } else {
                    vibe.trim().to_string()
                };
                self.send_frame(
                    ws,
                    &OutboundFrame::MatchJoin {
                        vibe: clean_vibe,
                        dim,
                        locale: locale
                            .map(|l| l.trim().to_string())
                            .filter(|l| !l.is_empty()),
                        appearance,
                    },
                )
                .await
            }
            VisitCommand::CancelRandomMatch => {
                self.send_frame(ws, &OutboundFrame::MatchCancel).await
            }
            VisitCommand::RequestMatchStats => {
                self.send_frame(ws, &OutboundFrame::MatchStats).await
            }
            VisitCommand::SendKeyPulse { zone } => {
                self.send_frame(ws, &OutboundFrame::key_pulse(zone)).await
            }
            VisitCommand::SendSkin { appearance } => {
                self.send_frame(ws, &OutboundFrame::VSkin { appearance })
                    .await
            }
            VisitCommand::SendProp { prop, detach } => {
                self.send_frame(ws, &OutboundFrame::prop(prop, detach))
                    .await
            }
            VisitCommand::SendBubble { text, preset_id } => {
                if let Some(frame) = OutboundFrame::bubble(text, preset_id) {
                    self.send_frame(ws, &frame).await
                } else {
                    Ok(())
                }
            }
            VisitCommand::SendPet { kind } => {
                self.send_frame(ws, &OutboundFrame::VPet { kind }).await
            }
            VisitCommand::SendPat => self.send_frame(ws, &OutboundFrame::VPat).await,
            VisitCommand::SendBoop => self.send_frame(ws, &OutboundFrame::VBoop).await,
            VisitCommand::SendTail { escalated } => {
                self.send_frame(ws, &OutboundFrame::VTail { escalated })
                    .await
            }
            VisitCommand::Connect | VisitCommand::Disconnect | VisitCommand::Shutdown => Ok(()),
        }
    }

    async fn handle_text_message(
        &mut self,
        ws: &mut WsStream,
        raw: &str,
        registered_yet: &mut bool,
        profile_dirty: &mut bool,
        policy_dirty: &mut bool,
    ) -> Result<Option<SessionOutcome>, ()> {
        let parsed = match InboundFrame::from_json_str(raw) {
            Ok(frame) => frame,
            Err(err) => {
                tracing::debug!("ignoring malformed inbound Visit frame: {}", err);
                return Ok(None);
            }
        };

        match parsed {
            InboundFrame::Redirect { url } => {
                let Ok(next_url) = validate_visit_ws_url_with_policy(&url, self.redirect_policy)
                else {
                    tracing::warn!("rejected disallowed Visit redirect target `{}`", url);
                    return Ok(None);
                };

                let now = Instant::now();
                while let Some(&front) = self.redirect_timestamps.front() {
                    if now.duration_since(front) >= REDIRECT_WINDOW {
                        self.redirect_timestamps.pop_front();
                    } else {
                        break;
                    }
                }
                if self.redirect_timestamps.len() >= REDIRECT_MAX_COUNT {
                    tracing::warn!("throttled excessive Visit redirects within 30s window");
                    return Ok(None);
                }
                self.redirect_timestamps.push_back(now);

                self.active_url = next_url;
                self.consecutive_failures = 0;
                self.current_backoff = self.reconnect_min_delay;
                Self::close_ws_gracefully(ws, "redirect").await;
                self.emit_peer_left_if_in_room("redirect");
                Ok(Some(SessionOutcome::Redirected))
            }

            InboundFrame::UidRenamed { uid, token } => {
                if let Some(tok) = &token {
                    self.token = Some(tok.clone());
                }
                if !uid.is_empty() && is_valid_visit_uid(&uid) {
                    self.uid = uid.clone();
                    self.emit(VisitEvent::UidRenamed { uid, token });
                }
                Ok(None)
            }

            InboundFrame::Registered {
                uid,
                assigned,
                nick,
                online_count,
                server_ms,
            } => {
                *registered_yet = true;
                self.consecutive_failures = 0;
                self.current_backoff = self.reconnect_min_delay;

                let mut reassigned = assigned;
                if let Some(assigned_uid) = uid {
                    if assigned_uid != self.uid {
                        self.uid = assigned_uid;
                        reassigned = true;
                    }
                }
                if let Some(assigned_nick) = nick {
                    if !*profile_dirty {
                        self.nick = clean_nick(&assigned_nick);
                    }
                }

                self.online_count = online_count;
                self.ntp.on_registered(server_ms, now_epoch_ms());

                self.emit(VisitEvent::Registered {
                    uid: self.uid.clone(),
                    reassigned,
                    nick: self.nick.clone(),
                    online_count,
                    server_ms,
                });
                self.set_state(VisitConnectionState::Online);

                if *policy_dirty {
                    *policy_dirty = false;
                    self.send_frame(
                        ws,
                        &OutboundFrame::DoorPolicy {
                            policy: self.door_policy,
                            friend_uids: self.friend_uids.clone(),
                        },
                    )
                    .await?;
                }
                if *profile_dirty {
                    *profile_dirty = false;
                    self.send_frame(
                        ws,
                        &OutboundFrame::Profile {
                            nick: self.nick.clone(),
                            breed: self.breed.clone(),
                        },
                    )
                    .await?;
                }
                if self.immediate_ping_on_register {
                    self.send_frame(ws, &OutboundFrame::Ping { c0: now_epoch_ms() })
                        .await?;
                }
                if !self.pending_check_friends.is_empty() {
                    let uids = std::mem::take(&mut self.pending_check_friends);
                    self.send_frame(ws, &OutboundFrame::CheckFriends { uids })
                        .await?;
                }
                while let Some((target_uid, note)) = self.pending_uid_friend_reqs.pop_front() {
                    self.send_frame(ws, &OutboundFrame::UidFriendReq { target_uid, note })
                        .await?;
                }
                while let Some(reply) = self.pending_uid_friend_replies.pop_front() {
                    self.send_frame(
                        ws,
                        &OutboundFrame::UidFriendReply {
                            req_id: reply.req_id,
                            from_uid: reply.from_uid,
                            accept: reply.accept,
                        },
                    )
                    .await?;
                }
                if let Some(pending_knock) = self.pending_knock.take() {
                    self.send_frame(
                        ws,
                        &OutboundFrame::Knock {
                            target_uid: pending_knock.target_uid,
                            mode: pending_knock.mode,
                            appearance: pending_knock.appearance,
                        },
                    )
                    .await?;
                }
                Ok(None)
            }

            InboundFrame::Pong { c0, s } => {
                if let Some((rtt_ms, clock_offset_ms)) = self.ntp.on_pong(c0, s, now_epoch_ms()) {
                    self.emit(VisitEvent::Pong {
                        rtt_ms,
                        clock_offset_ms,
                        server_ms: s,
                    });
                }
                Ok(None)
            }

            InboundFrame::IncomingKnock(knock) => {
                self.emit(VisitEvent::IncomingKnock(knock));
                Ok(None)
            }

            InboundFrame::KnockSent {
                target_uid,
                target_nick,
            } => {
                self.emit(VisitEvent::KnockSent {
                    target_uid,
                    target_nick,
                });
                Ok(None)
            }

            InboundFrame::KnockDeclined {
                target_uid,
                target_nick,
            } => {
                self.emit(VisitEvent::KnockDeclined {
                    target_uid,
                    target_nick,
                });
                Ok(None)
            }

            InboundFrame::KnockCancelled {
                from_uid,
                from_nick,
            } => {
                self.emit(VisitEvent::KnockCancelled {
                    from_uid,
                    from_nick,
                });
                Ok(None)
            }

            InboundFrame::MatchWaiting { vibe, queue_size } => {
                self.emit(VisitEvent::MatchWaiting { vibe, queue_size });
                Ok(None)
            }

            InboundFrame::MatchStats(stats) => {
                if stats.online > 0 {
                    self.online_count = stats.online;
                }
                self.emit(VisitEvent::MatchStats(stats));
                Ok(None)
            }

            InboundFrame::MatchCancelled { reason } => {
                self.emit(VisitEvent::MatchCancelled { reason });
                Ok(None)
            }

            InboundFrame::FriendReqSent => {
                self.emit(VisitEvent::RoomFriendReqSent);
                Ok(None)
            }

            InboundFrame::FriendReqReceived {
                from_nick,
                from_breed,
            } => {
                self.emit(VisitEvent::RoomFriendReqReceived {
                    from_nick,
                    from_breed,
                });
                Ok(None)
            }

            InboundFrame::FriendReqDeclined => {
                self.emit(VisitEvent::RoomFriendReqDeclined);
                Ok(None)
            }

            InboundFrame::FriendReqClosed => {
                self.emit(VisitEvent::RoomFriendReqClosed);
                Ok(None)
            }

            InboundFrame::FriendExchanged {
                peer_uid,
                peer_nick,
                peer_breed,
                free_chat_unlocked,
            } => {
                if let Some(room) = &mut self.active_room {
                    room.anonymous = false;
                    room.free_chat_unlocked = free_chat_unlocked;
                    if !peer_uid.is_empty() {
                        room.peer.uid = peer_uid.clone();
                    }
                    room.peer.nick = peer_nick.clone();
                    room.peer.breed = peer_breed.clone();
                }
                self.emit(VisitEvent::RoomFriendExchanged {
                    peer_uid,
                    peer_nick,
                    peer_breed,
                    free_chat_unlocked,
                });
                Ok(None)
            }

            InboundFrame::RoomJoined {
                room,
                peer_appearance,
            } => {
                self.active_room = Some(room.clone());
                self.emit(VisitEvent::RoomJoined {
                    room,
                    peer_appearance,
                });
                Ok(None)
            }

            InboundFrame::PeerProfile(peer) => {
                if let Some(room) = &mut self.active_room {
                    room.peer = peer.clone();
                }
                self.emit(VisitEvent::PeerProfile(peer));
                Ok(None)
            }

            InboundFrame::PeerLeft { uid, nick, reason } => {
                self.active_room = None;
                self.emit(VisitEvent::PeerLeft { uid, nick, reason });
                Ok(None)
            }

            InboundFrame::FriendsStatus { friends } => {
                self.emit(VisitEvent::FriendsStatus { friends });
                Ok(None)
            }

            InboundFrame::UidFriendPending { requests } => {
                self.emit(VisitEvent::UidFriendPending { requests });
                Ok(None)
            }

            InboundFrame::UidFriendIncoming(req) => {
                if !req.from_uid.is_empty() {
                    self.emit(VisitEvent::UidFriendIncoming(req));
                }
                Ok(None)
            }

            InboundFrame::UidFriendSent {
                target_uid,
                target_online,
                target_nick,
            } => {
                self.emit(VisitEvent::UidFriendSent {
                    target_uid,
                    target_online,
                    target_nick,
                });
                Ok(None)
            }

            InboundFrame::UidFriendAccepted {
                peer_uid,
                peer_nick,
                peer_breed,
            } => {
                self.emit(VisitEvent::UidFriendAccepted {
                    peer_uid,
                    peer_nick,
                    peer_breed,
                });
                Ok(None)
            }

            InboundFrame::UidFriendDeclined {
                target_uid,
                target_nick,
            } => {
                self.emit(VisitEvent::UidFriendDeclined {
                    target_uid,
                    target_nick,
                });
                Ok(None)
            }

            InboundFrame::UidFriendReqRemoved { req_id, from_uid } => {
                self.emit(VisitEvent::UidFriendReqRemoved { req_id, from_uid });
                Ok(None)
            }

            InboundFrame::UidFriendRemoved { peer_uid } => {
                if !peer_uid.is_empty() {
                    self.friend_uids.retain(|u| u != &peer_uid);
                    self.emit(VisitEvent::UidFriendRemoved { peer_uid });
                }
                Ok(None)
            }

            InboundFrame::ProfileModerated { nick, level } => {
                if !nick.is_empty() {
                    self.nick = nick.clone();
                    self.emit(VisitEvent::ProfileModerated { nick, level });
                }
                Ok(None)
            }

            InboundFrame::Error { code, msg } => {
                self.emit(VisitEvent::ServerError { code, message: msg });
                Ok(None)
            }

            InboundFrame::VKey { z } => {
                self.emit(VisitEvent::RemoteKeyPulse { zone: z });
                Ok(None)
            }

            InboundFrame::VSkin { appearance } => {
                self.emit(VisitEvent::RemoteSkin { appearance });
                Ok(None)
            }

            InboundFrame::VProp { prop, detach } => {
                self.emit(VisitEvent::RemoteProp { prop, detach });
                Ok(None)
            }

            InboundFrame::VBubble { text, preset_id } => {
                if !text.is_empty() {
                    self.emit(VisitEvent::RemoteBubble { text, preset_id });
                }
                Ok(None)
            }

            InboundFrame::VBubbleModerated { text, level, muted } => {
                self.emit(VisitEvent::BubbleModerated { text, level, muted });
                Ok(None)
            }

            InboundFrame::VPet { kind } => {
                self.emit(VisitEvent::RemotePet { kind });
                Ok(None)
            }

            InboundFrame::VPat => {
                self.emit(VisitEvent::RemotePat);
                Ok(None)
            }

            InboundFrame::VBoop => {
                self.emit(VisitEvent::RemoteBoop);
                Ok(None)
            }

            InboundFrame::VTail { escalated } => {
                self.emit(VisitEvent::RemoteTail { escalated });
                Ok(None)
            }

            InboundFrame::OtherRelay { t, payload } => {
                self.emit(VisitEvent::OtherRelay { t, payload });
                Ok(None)
            }

            InboundFrame::Unknown { t, .. } => {
                tracing::debug!("ignoring unknown future Visit server frame `{}`", t);
                Ok(None)
            }
        }
    }
}

enum ConnectAttempt {
    Connected(Box<WsStream>),
    Failed,
    StayOffline,
    Shutdown,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exponential_backoff_progresses_from_1s_to_30s_ceiling() {
        let min = DEFAULT_RECONNECT_MIN_DELAY;
        let max = DEFAULT_RECONNECT_MAX_DELAY;
        let mut cur = min;
        let mut observed = Vec::new();
        for _ in 0..7 {
            observed.push(cur);
            cur = next_backoff_delay(cur, min, max);
        }
        assert_eq!(
            observed,
            vec![
                Duration::from_secs(1),
                Duration::from_secs(2),
                Duration::from_secs(4),
                Duration::from_secs(8),
                Duration::from_secs(16),
                Duration::from_secs(30),
                Duration::from_secs(30),
            ]
        );
    }

    #[tokio::test]
    async fn rejects_disallowed_endpoint_or_invalid_uid_before_spawning() {
        let bad_url_cfg = VisitClientConfig::new("KC-7K9M3P2", "小黑", "black")
            .with_ws_url("wss://evil-kurocat.org/ws/visit");
        assert!(matches!(
            VisitClientHandle::connect(bad_url_cfg),
            Err(VisitError::InvalidEndpoint(_))
        ));

        let bad_uid_cfg = VisitClientConfig::new("anon-12345", "小黑", "black")
            .with_ws_url("ws://127.0.0.1:9999");
        assert!(matches!(
            VisitClientHandle::connect(bad_uid_cfg),
            Err(VisitError::InvalidUid(_))
        ));
    }
}
