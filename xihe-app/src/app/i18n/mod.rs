//! UI strings only. Never translate user input, stored data or model instructions.
//! Add new keys in `key.rs` and handle them exhaustively in every locale.
//! To add a locale, register its language, tag and translations here.
mod en;
mod host;
mod key;
mod zh;

pub(super) use host::message;
pub(super) use key::{FormatKey, TextKey};

use crate::shared::{Agent, Listing};
use leptos::prelude::*;

const LANGUAGE_STORAGE_KEY: &str = "xihe.language";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Language {
    #[default]
    Chinese,
    English,
}

// A WebView has one locale, also used in callbacks outside a reactive owner.
thread_local! {
    static LANGUAGE: ArcRwSignal<Language> = ArcRwSignal::new(Language::default());
}

impl Language {
    fn from_storage(value: Option<&str>) -> Self {
        [Self::Chinese, Self::English]
            .into_iter()
            .find(|language| Some(language.tag()) == value)
            .unwrap_or_default()
    }

    pub fn tag(self) -> &'static str {
        match self {
            Self::Chinese => "zh-CN",
            Self::English => "en",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Chinese => Self::English,
            Self::English => Self::Chinese,
        }
    }

    pub fn current() -> Self {
        LANGUAGE.with(GetUntracked::get_untracked)
    }

    pub fn track() {
        LANGUAGE.with(Track::track);
    }

    fn apply(self) {
        if let Some(root) = document().document_element() {
            let _ = root.set_attribute("lang", self.tag());
        }
        LANGUAGE.with(|lang| lang.set(self));
    }
}

pub(super) trait LanguagePreference {
    fn restore_language(&self);
    fn toggle_language(&self);
}

impl LanguagePreference for web_sys::Window {
    fn restore_language(&self) {
        let value = self
            .local_storage()
            .ok()
            .flatten()
            .and_then(|storage| storage.get_item(LANGUAGE_STORAGE_KEY).ok().flatten());
        Language::from_storage(value.as_deref()).apply();
    }

    fn toggle_language(&self) {
        let language = Language::current().next();
        language.apply();
        if let Ok(Some(storage)) = self.local_storage() {
            let _ = storage.set_item(LANGUAGE_STORAGE_KEY, language.tag());
        }
    }
}

pub(super) trait Translate {
    type Output;
    fn translate(self, language: Language) -> Self::Output;
}

impl Translate for TextKey {
    type Output = &'static str;

    fn translate(self, language: Language) -> Self::Output {
        match language {
            Language::Chinese => zh::text(self),
            Language::English => en::text(self),
        }
    }
}

impl Translate for FormatKey<'_> {
    type Output = String;

    fn translate(self, language: Language) -> Self::Output {
        match language {
            Language::Chinese => zh::format(self),
            Language::English => en::format(self),
        }
    }
}

pub(super) fn tr<K: Translate>(key: K) -> K::Output {
    key.translate(Language::current())
}

pub(super) trait DisplayName {
    fn display_name(&self) -> String;
}

impl DisplayName for Agent {
    fn display_name(&self) -> String {
        if self.is_default_assistant() {
            tr(TextKey::XiheAssistant).to_owned()
        } else {
            self.name.clone()
        }
    }
}

struct BuiltinText {
    name: TextKey,
    summary: TextKey,
    description: TextKey,
}

impl Listing {
    // The catalog and the installed package have different descriptions.
    fn builtin_text(&self) -> Option<BuiltinText> {
        match self.source.as_str() {
            "xihe:review" => Some(BuiltinText {
                name: TextKey::ProposalReview,
                summary: TextKey::ProposalReviewSummary,
                description: TextKey::ProposalReviewDescription,
            }),
            "xihe:minutes" => Some(BuiltinText {
                name: TextKey::MeetingMinutes,
                summary: TextKey::MeetingMinutesSummary,
                description: TextKey::MeetingMinutesDescription,
            }),
            "xihe:clock" => Some(BuiltinText {
                name: TextKey::WorldClock,
                summary: TextKey::WorldClockSummary,
                description: TextKey::WorldClockDescription,
            }),
            _ => None,
        }
    }

    pub(super) fn matches_builtin(&self, query: &str) -> bool {
        self.builtin_text().is_some_and(|item| {
            [item.name, item.summary, item.description]
                .into_iter()
                .any(|key| tr(key).to_lowercase().contains(query))
        })
    }

    pub(super) fn display_summary(&self) -> String {
        match self.builtin_text() {
            Some(item) => tr(item.summary).to_owned(),
            None => self.summary.clone(),
        }
    }

    pub(super) fn display_description(&self) -> String {
        match self.builtin_text() {
            Some(item) => tr(item.description).to_owned(),
            None => self.summary.clone(),
        }
    }
}

impl DisplayName for Listing {
    fn display_name(&self) -> String {
        match self.builtin_text() {
            Some(item) => tr(item.name).to_owned(),
            None => self.name.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_and_unknown_preferences_use_chinese() {
        for value in [None, Some(""), Some("zh-CN"), Some("fr")] {
            assert_eq!(Language::from_storage(value), Language::Chinese);
        }
        assert_eq!(Language::default().tag(), "zh-CN");
        assert_eq!(Language::from_storage(Some("en")).tag(), "en");
    }

    #[test]
    fn keys_resolve_in_each_language_without_changing_preferences() {
        let title = TextKey::NewChat;
        assert_eq!(title.translate(Language::Chinese), "新对话");
        assert_eq!(title.translate(Language::English), "New chat");
        let interval = FormatKey::EveryMinutes(15);
        assert_eq!(interval.translate(Language::Chinese), "每 15 分钟");
        assert_eq!(interval.translate(Language::English), "Every 15 min");
        let uninstall = FormatKey::UninstallAllVersions {
            name: "Test",
            count: 3,
            scope: "...",
        };
        assert!(
            uninstall
                .translate(Language::Chinese)
                .starts_with("从全局库卸载「Test」的全部 3 个版本")
        );
        assert!(
            uninstall
                .translate(Language::English)
                .starts_with("Uninstall all 3 versions of “Test”")
        );
    }

    #[test]
    fn english_translates_ui_and_builtins_only() {
        LANGUAGE.with(|lang| lang.set(Language::English));
        assert_eq!(tr(TextKey::NewChat), "New chat");
        assert_eq!(tr(FormatKey::EveryMinutes(15)), "Every 15 min");
        assert_eq!(
            message("已暂停 · 模型响应超时"),
            "Paused · Model response timed out"
        );
        assert_eq!(message("other diagnostic"), "other diagnostic");
        let mut agent = Agent {
            id: "main".into(),
            name: "羲和助手".into(),
            ..Default::default()
        };
        assert_eq!(agent.display_name(), "Xihe Assistant");
        agent.name = "新对话".into();
        assert_eq!(agent.display_name(), "新对话");
        let mut listing = Listing {
            source: "xihe:review".into(),
            name: "方案评审".into(),
            ..Default::default()
        };
        assert_eq!(listing.display_name(), "Proposal Review");
        assert!(listing.matches_builtin("proposal review"));
        listing.source = "/local".into();
        assert_eq!(listing.display_name(), "方案评审");
        assert!(!listing.matches_builtin("proposal review"));
        LANGUAGE.with(|lang| lang.set(Language::Chinese));
        assert_eq!(tr(TextKey::NewChat), "新对话");
        assert_eq!(message("已暂停 · 模型响应超时"), "已暂停 · 模型响应超时");
    }
}
