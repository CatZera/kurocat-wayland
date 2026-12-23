//! Official `wss://*.kurocat.org` Visit WebSocket wire-protocol client (transport-only, UI-agnostic).
//!
//! Enforces the official KuroCat host allowlist, implements 100% verbatim JSON frame parity
//! with `visitClient.ts` / `visitTypes.ts` / `desktopVisit.ts` (zero fork-only wire fields per
//! ADR 0002), and provides an async channel-based [`VisitClientHandle`] with Christian's
//! algorithm NTP RTT/clock-offset tracking and exponential-backoff reconnect.

pub mod client;
pub mod endpoint;
pub mod protocol;

pub use client::{
    next_backoff_delay, VisitClientConfig, VisitClientHandle, VisitCommand, VisitCommandSender,
    VisitError, VisitEvent, DEFAULT_CONNECT_TIMEOUT, DEFAULT_PING_INTERVAL,
    DEFAULT_RECONNECT_MAX_DELAY, DEFAULT_RECONNECT_MIN_DELAY,
};
pub use endpoint::{
    is_loopback_endpoint, is_official_kurocat_domain, validate_production_visit_ws_url,
    validate_visit_ws_url, validate_visit_ws_url_with_policy, EndpointError, EndpointPolicy,
    DEFAULT_VISIT_WS_URL, MAX_VISIT_WS_URL_LEN,
};
pub use protocol::{
    is_valid_visit_uid, normalize_uid_input, sanitize_friend_uids, FriendOnlineStatus,
    InboundFrame, NtpClockState, OutboundFrame, ProtocolError, VisitAccessoryPayload,
    VisitCatAppearance, VisitCollarColor, VisitCrownConfig, VisitCrownVariant, VisitDoorPolicy,
    VisitHubMode, VisitIncomingFriendRequest, VisitIncomingKnock, VisitLobbyModeCounts,
    VisitMatchLobbyStats, VisitNameTagConfig, VisitPeerProfile, VisitPetKind, VisitRenderDim,
    VisitRoomInfo, VisitRoomRole, VisitSkinConfig, VisitWireProp,
};
