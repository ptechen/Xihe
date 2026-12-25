use super::TextKey;

pub(super) struct Page {
    pub title: TextKey,
    pub file: &'static str,
    pub icon: &'static str,
    pub note: TextKey,
    pub scope: TextKey,
    pub example: TextKey,
}

impl Page {
    pub fn matches(&self, name: &str) -> bool {
        self.file == name || (self.file == "today" && name.starts_with("memory/"))
    }

    pub fn for_file(name: &str) -> &'static Self {
        PAGES
            .iter()
            .find(|page| page.matches(name))
            .expect("known workspace document")
    }
}

pub(super) const PAGES: &[Page] = &[
    Page {
        title: TextKey::Identity,
        file: "IDENTITY.md",
        icon: "face",
        note: TextKey::IdentityNote,
        scope: TextKey::IdentityScope,
        example: TextKey::IdentityExample,
    },
    Page {
        title: TextKey::Personality,
        file: "SOUL.md",
        icon: "skill",
        note: TextKey::PersonalityNote,
        scope: TextKey::PersonalityScope,
        example: TextKey::PersonalityExample,
    },
    Page {
        title: TextKey::WorkingRules,
        file: "AGENTS.md",
        icon: "rules",
        note: TextKey::WorkingRulesNote,
        scope: TextKey::WorkingRulesScope,
        example: TextKey::WorkingRulesExample,
    },
    Page {
        title: TextKey::UserPreferences,
        file: "USER.md",
        icon: "person",
        note: TextKey::PreferencesNote,
        scope: TextKey::PreferencesScope,
        example: TextKey::PreferencesExample,
    },
    Page {
        title: TextKey::LongTermMemory,
        file: "MEMORY.md",
        icon: "brain",
        note: TextKey::MemoryNote,
        scope: TextKey::MemoryScope,
        example: TextKey::MemoryExample,
    },
    Page {
        title: TextKey::Journal,
        file: "today",
        icon: "date",
        note: TextKey::JournalNote,
        scope: TextKey::JournalScope,
        example: TextKey::JournalExample,
    },
    Page {
        title: TextKey::Bootstrap,
        file: "BOOTSTRAP.md",
        icon: "compass",
        note: TextKey::BootstrapNote,
        scope: TextKey::BootstrapScope,
        example: TextKey::BootstrapExample,
    },
];
