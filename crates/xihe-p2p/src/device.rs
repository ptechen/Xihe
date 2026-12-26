//! Shared device UI types. The wire protocol has a separate, narrow allowlist.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
/// Purpose of a delivery.
pub enum Kind {
    #[default]
    /// Ask a remote model.
    Ask,
    /// Request approval for local inference.
    Review,
    /// Request a predefined browser recipe.
    Web,
    /// Request a local document draft.
    Draft,
    /// A sandboxed task or a versioned decision on the sender's own job.
    Board,
    /// A notification from a paired task host. Never interpreted as a command.
    Notice,
    /// Share a conversation excerpt.
    Chat,
    /// Share a memory.
    Memory,
    /// Share skill text.
    Skill,
    /// Share a reviewed workflow.
    Experience,
}

impl Kind {
    /// Whether this operation requires per-request approval.
    pub fn task(&self) -> bool {
        matches!(
            self,
            Self::Board | Self::Ask | Self::Review | Self::Web | Self::Draft
        )
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
/// Durable application state independent of packet acknowledgements.
pub enum Phase {
    /// Shared for review.
    Shared,
    /// Awaiting an explicit decision.
    Waiting,
    /// Ready for local execution.
    Approved,
    /// Execution claimed.
    Running,
    /// Completed successfully.
    Completed,
    /// Declined or revoked.
    Rejected,
    /// Execution failed.
    Failed,
    /// Interrupted without automatic replay.
    Interrupted,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
/// User-selected data allowed in an offer.
pub struct Content {
    /// Type of request or shared text.
    pub kind: Kind,
    /// Optional display title.
    pub title: String,
    /// Plain text payload.
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    /// Optional JPEG or PNG data URL for a model request.
    pub image: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
/// Local delivery record. Only the packet fields cross the network.
pub struct Item {
    #[serde(default)]
    /// Optional group for a multi-device question.
    pub batch: String,
    /// Stable delivery UUID.
    pub id: String,
    /// Remote peer ID.
    pub peer: String,
    /// Whether the offer originated remotely.
    pub incoming: bool,
    /// Creation time in Unix seconds.
    pub created: u64,
    /// Earliest send time in Unix seconds.
    pub due: u64,
    /// Whether a receipt is outstanding.
    pub pending: bool,
    /// User-selected payload.
    pub content: Content,
    /// Current execution or review state.
    pub phase: Phase,
    /// Result or failure message.
    pub answer: String,
    /// Local agent selection.
    pub agent: String,
    /// Local model selection.
    pub model: String,
}

/// Ordered from most to least preferred. Only verified live connections have a path.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum PathKind {
    /// Local QUIC route found via mDNS.
    LanQuic,
    /// Local TCP route found via mDNS.
    LanTcp,
    /// Direct QUIC.
    Quic,
    /// Direct TCP with Noise and Yamux.
    Tcp,
    /// Circuit Relay v2 route.
    Relay,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
/// One explicitly paired device.
pub struct Peer {
    #[serde(default)]
    /// Best authenticated path.
    pub path: Option<PathKind>,
    #[serde(default)]
    /// Fallback addresses pinned to this identity.
    pub alternatives: Vec<String>,
    /// Remote peer ID.
    pub id: String,
    /// Local display name.
    pub name: String,
    /// Primary multiaddress or an inbound-only peer ID.
    pub address: String,
    /// Permit task requests subject to individual approval.
    pub tasks: bool,
    /// Whether an authenticated path is available.
    pub online: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
/// Local application snapshot for the device page.
pub struct Devices {
    /// Operating system of this device.
    pub platform: String,
    /// Whether the network driver is active.
    pub enabled: bool,
    /// Local peer ID.
    pub identity: String,
    /// Local, forwarded and relayed addresses.
    pub addresses: Vec<String>,
    /// Requested relay server endpoint.
    pub relay: String,
    /// Desktop hosting settings.
    pub hosting: Hosting,
    /// Temporary pairing state.
    pub pairing: Pairing,
    /// External addresses confirmed by AutoNAT.
    pub verified: Vec<String>,
    /// Network diagnostics for this host.
    pub diagnostics: crate::address::Diagnostics,
    /// Remembered peers.
    pub peers: Vec<Peer>,
    /// Local inbox and outbox.
    pub items: Vec<Item>,
    /// Last local error.
    pub issue: String,
    /// Whether delivery notifications are enabled.
    pub notifications: bool,
    /// Activity counter for notifications.
    pub revision: u64,
    /// Cache validator for polling.
    pub version: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, Eq, PartialEq)]
/// Optional services on desktop operating systems.
pub struct Hosting {
    /// Public IPv4 with same-port forwarding, or empty.
    pub public_ip: String,
    /// Request router mappings using UPnP.
    pub auto_map: bool,
    /// Serve bounded circuits for paired reservation holders.
    pub serve_relay: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, Hash, Eq, PartialEq)]
/// Transient pairing state for the local UI.
pub struct Pairing {
    /// Single-use QR content during the invitation window.
    pub code: String,
    /// Remote peer ID.
    pub remote: String,
    /// Suggested display name.
    pub name: String,
    /// Current handshake stage.
    pub status: PairStatus,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, Hash, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
/// Current stage of a pairing session.
pub enum PairStatus {
    #[default]
    /// No handshake.
    Idle,
    /// Desktop showing a fresh code.
    Showing,
    /// Scanner dialing advertised routes.
    Connecting,
    /// Scanner awaiting a desktop decision.
    Waiting,
    /// Desktop awaiting a local decision.
    Confirm,
    /// Pairing approved.
    Approved,
    /// Request refused.
    Rejected,
    /// Invitation or dial window elapsed.
    Expired,
}

/// Desktop v2 codes carry a single-use capability. Task permissions stay local.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invitation {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    /// Random desktop token, absent for legacy codes.
    pub token: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    /// Other endpoints for the same peer.
    pub alternatives: Vec<String>,
    /// Invitation format identifier.
    pub protocol: String,
    /// Operating system hint.
    pub platform: String,
    /// First endpoint with the desktop peer ID.
    pub address: String,
}

impl Invitation {
    /// Desktop-confirmed pairing.
    pub const BOOTSTRAP: &'static str = "xihe.device/2";
    /// Manual address exchange.
    pub const PROTOCOL: &'static str = "xihe.device/1";
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
/// Local UI commands. Network peers cannot dispatch these commands.
pub enum Action {
    /// Return a full snapshot.
    List,
    /// Change automatic desktop discovery or run one explicit check.
    Diagnose {
        /// An absent preference requests a one-time refresh.
        automatic: Option<bool>,
    },
    /// Validate a QR code without dialing.
    Inspect {
        /// Scanned QR payload.
        code: String,
    },
    /// Generate a one-time desktop invitation.
    Invite {
        /// Selected multiaddress.
        address: String,
    },
    /// Close a pairing window.
    CancelPairing,
    /// Begin a connection from a scanned invitation.
    Join {
        /// Scanned QR payload.
        code: String,
    },
    /// Decide a pending pairing request.
    AnswerPairing {
        /// Remote peer ID.
        peer: String,
        /// Whether to approve the displayed device.
        accept: bool,
    },
    /// Change desktop services.
    Hosting {
        /// Desired hosting settings.
        config: Hosting,
    },
    /// Check notification activity.
    Pulse,
    /// Poll for changed state.
    Changes {
        /// Previous cache validator.
        version: String,
    },
    /// Start or stop networking.
    Enable {
        /// Desired switch state.
        enabled: bool,
    },
    /// Set the relay reservation endpoint.
    Relay {
        /// Selected multiaddress.
        address: String,
    },
    /// Configure delivery notifications.
    Notifications {
        /// Desired switch state.
        enabled: bool,
    },
    /// Add or edit a manual pairing.
    Pair {
        #[serde(default)]
        /// Fallback addresses for the same device.
        alternatives: Vec<String>,
        /// Local label.
        name: String,
        /// Selected multiaddress.
        address: String,
        /// Allow task requests with individual approval.
        tasks: bool,
    },
    /// Remove a peer and its local data.
    Revoke {
        /// Remote peer ID.
        peer: String,
    },
    /// Queue content for delivery.
    Send {
        /// Destination peer IDs.
        peers: Vec<String>,
        /// Selected content.
        content: Content,
        /// Local agent name.
        agent: String,
        /// Local model name.
        model: String,
        /// Minutes to wait before delivery.
        delay: u32,
    },
    /// Decide a task request.
    Decide {
        /// Delivery UUID.
        id: String,
        /// Whether to approve execution.
        allow: bool,
        /// Local agent name.
        agent: String,
        /// Local model name.
        model: String,
    },
    /// Remove a completed or scheduled record.
    Dismiss {
        /// Delivery UUID.
        id: String,
    },
}
