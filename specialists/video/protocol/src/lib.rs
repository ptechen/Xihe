//! Saved video projects and local requests shared by the native host and Leptos.
use serde::{Deserialize, Serialize};

/// Only these canvas shapes are supported by the editor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Aspect {
    /// Landscape.
    #[default]
    #[serde(rename = "16:9")]
    Wide,
    /// Portrait.
    #[serde(rename = "9:16")]
    Tall,
    /// Square.
    #[serde(rename = "1:1")]
    Square,
}

impl Aspect {
    /// Display ratio independent of locale.
    pub fn label(self) -> &'static str {
        match self {
            Self::Wide => "16:9",
            Self::Tall => "9:16",
            Self::Square => "1:1",
        }
    }
}

/// User-editable fields. Version and storage identity never come from the model.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Draft {
    /// Working title.
    pub title: String,
    /// Creative direction.
    pub brief: String,
    /// Target running time in seconds.
    pub seconds: u32,
    /// Canvas shape.
    pub aspect: Aspect,
}

/// Small library entry, also used for optimistic concurrency.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    /// Stable server-generated identity.
    pub id: String,
    /// Monotonically increasing version.
    pub revision: u64,
    /// Last save as Unix milliseconds.
    pub updated: u64,
    /// Archived projects are read-only until restored.
    pub archived: bool,
    /// Display title.
    pub title: String,
    /// Canvas shape.
    pub aspect: Aspect,
    /// Intended duration.
    pub seconds: u32,
}

/// Document returned when a project is opened or saved.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Project {
    /// Catalog record.
    pub summary: Summary,
    /// Editing data.
    pub draft: Draft,
}

/// Actions are scoped to the current studio, independent of chat or selected model.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum Action {
    List,
    Create {
        draft: Draft,
    },
    Open {
        id: String,
    },
    Save {
        id: String,
        revision: u64,
        draft: Draft,
    },
    Archive {
        id: String,
        revision: u64,
        archived: bool,
    },
}

/// Typed response to each video action.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Reply {
    /// Library sorted by most recent save.
    Library(Vec<Summary>),
    /// Readable projects and the IDs that could not be loaded.
    PartialLibrary {
        /// Projects sorted by most recent save.
        items: Vec<Summary>,
        /// File stems only, never local paths.
        unreadable: Vec<String>,
    },
    /// Current project including its new revision.
    Project(Project),
}
