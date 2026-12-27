//! Extension catalog, installed packages, bindings and skill usage.
use super::*;

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct AddonBinding {
    pub version: String,
    pub settings: BindingSettings,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<u64>,
    // Actual plugin tools discovered for this agent after interactive trust.
    pub registered: Option<Vec<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct BindingSettings {
    pub skills: BTreeMap<String, SkillAccess>,
    pub blocked_tools: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SkillAccess {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
    pub manual: bool,
    pub block_files: bool,
    pub blocked_tools: Vec<String>,
    pub instructions: String,
    pub options: BTreeMap<String, String>,
}

/// A stable key even if a binding, title or global default changes later.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SkillVersion {
    Package { id: String, digest: String },
    Desk { id: String, revision: u64 },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SkillUse {
    pub name: String,
    pub version: SkillVersion,
    pub confidence: Option<u8>,
    pub matched: Option<bool>,
    pub succeeded: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct SkillCounts {
    pub runs: usize,
    pub automatic: usize,
    pub matched: usize,
    pub mismatched: usize,
    pub succeeded: usize,
    pub completed: usize,
    pub helpful: usize,
    pub corrections: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SkillStats {
    pub agent: String,
    pub model: String,
    pub name: String,
    pub version: SkillVersion,
    pub counts: SkillCounts,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Listing {
    pub source: String,
    pub name: String,
    pub summary: String,
    pub version: String,
    pub plugin: bool,
    pub publisher: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub gateway_only: bool,
}

impl Listing {
    /// Check the icon identifier before constructing a cache path.
    pub fn valid_icon_hash(hash: &str) -> bool {
        hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CatalogPage {
    pub items: Vec<Listing>,
    pub next_cursor: Option<String>,
    pub limited: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Addon {
    #[serde(skip)]
    pub workspace_dir: Option<std::path::PathBuf>,
    // id identifies the library entry. An update may point at a different installation.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub package: String,
    #[serde(skip)]
    pub restricted: bool,
    pub digest: String,
    pub executable: bool,
    pub index: Vec<SkillInfo>,
    pub previous: bool,
    pub id: String,
    pub info: Listing,
    pub skills: Vec<String>,
    pub tools: Vec<String>,
    pub missing: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct SkillOption {
    pub key: String,
    pub label: String,
    pub default: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ScriptRequirements {
    pub python: Vec<String>,
    pub node: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SkillInfo {
    pub options: Vec<SkillOption>,
    pub dispatch_only: bool,
    pub hidden: bool,
    pub dispatch: Option<String>,
    pub tags: Vec<String>,
    pub requires_toolsets: Vec<String>,
    pub fallback_for_toolsets: Vec<String>,
    pub name: String,
    pub description: String,
    pub folder: String,
    pub manual: bool,
    pub missing: Vec<String>,
    pub allowed: Vec<String>,
    pub scripts: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub script_files: BTreeMap<String, String>,
    pub requirements: ScriptRequirements,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub module_issue: Option<String>,
    #[serde(skip)]
    pub block_files: bool,
    #[serde(skip)]
    pub instructions: String,
}

/// Maximum length of a chained skill request.
pub const MAX_SKILL_STEPS: usize = 4;

/// Only the package identifier determines which names belong to Xihe.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SkillOrigin {
    Private,
    ProposalReview,
    MeetingMinutes,
    WorldClock,
    #[default]
    #[serde(other)]
    Package,
}

impl From<&Listing> for SkillOrigin {
    fn from(listing: &Listing) -> Self {
        match listing.source.as_str() {
            "xihe:review" => Self::ProposalReview,
            "xihe:minutes" => Self::MeetingMinutes,
            "xihe:clock" => Self::WorldClock,
            _ => Self::Package,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SkillCommand {
    #[serde(default)]
    pub dispatch: bool,
    pub name: String,
    pub source: String,
    #[serde(default)]
    pub origin: SkillOrigin,
    pub issue: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UpdatePreview {
    pub token: String,
    pub next: Addon,
    pub changes: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SkillSource {
    Package {
        id: String,
        name: String,
    },
    Desk {
        agent: String,
        model: String,
        id: String,
    },
}

impl Addon {
    /// Use the package key, or the stable add-on ID for legacy installs.
    pub fn version_id(&self) -> &str {
        if self.package.is_empty() {
            &self.id
        } else {
            &self.package
        }
    }
}
