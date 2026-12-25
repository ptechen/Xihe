//! Shared device UI types. The wire protocol has a separate, narrow allowlist.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Ask,
    Review,
    Web,
    Draft,
    Chat,
    Memory,
    Skill,
    Experience,
}

impl Kind {
    pub fn task(&self) -> bool {
        matches!(self, Self::Ask | Self::Review | Self::Web | Self::Draft)
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Shared,
    Waiting,
    Approved,
    Running,
    Completed,
    Rejected,
    Failed,
    Interrupted,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Content {
    pub kind: Kind,
    pub title: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub image: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Item {
    #[serde(default)]
    pub batch: String,
    pub id: String,
    pub peer: String,
    pub incoming: bool,
    pub created: u64,
    pub due: u64,
    pub pending: bool,
    pub content: Content,
    pub phase: Phase,
    pub answer: String,
    pub agent: String,
    pub model: String,
}

/// Ordered from most to least preferred. Only verified live connections have a path.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum PathKind {
    LanQuic,
    LanTcp,
    Quic,
    Tcp,
    Relay,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Peer {
    #[serde(default)]
    pub path: Option<PathKind>,
    #[serde(default)]
    pub alternatives: Vec<String>,
    pub id: String,
    pub name: String,
    pub address: String,
    pub tasks: bool,
    pub online: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Devices {
    pub platform: String,
    pub enabled: bool,
    pub identity: String,
    pub addresses: Vec<String>,
    pub relay: String,
    pub peers: Vec<Peer>,
    pub items: Vec<Item>,
    pub issue: String,
    pub notifications: bool,
    pub revision: u64,
    pub version: String,
}

/// Pairing codes carry a public endpoint. Permissions always come from the local UI.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invitation {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alternatives: Vec<String>,
    pub protocol: String,
    pub platform: String,
    pub address: String,
}

impl Invitation {
    pub const PROTOCOL: &'static str = "xihe.device/1";
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    List,
    Inspect {
        code: String,
    },
    Pulse,
    Changes {
        version: String,
    },
    Enable {
        enabled: bool,
    },
    Relay {
        address: String,
    },
    Notifications {
        enabled: bool,
    },
    Pair {
        #[serde(default)]
        alternatives: Vec<String>,
        name: String,
        address: String,
        tasks: bool,
    },
    Revoke {
        peer: String,
    },
    Send {
        peers: Vec<String>,
        content: Content,
        agent: String,
        model: String,
        delay: u32,
    },
    Decide {
        id: String,
        allow: bool,
        agent: String,
        model: String,
    },
    Dismiss {
        id: String,
    },
}
