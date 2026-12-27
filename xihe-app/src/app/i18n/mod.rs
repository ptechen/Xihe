//! UI strings only. Never translate user input, stored data or model instructions.
//! Add new keys in `key.rs` and handle them exhaustively in every locale.
//! To add a locale, register its language, tag and translations here.
mod en;
mod host;
mod key;
mod zh;

pub(super) use host::{
    AssistantIdentity, CommandHelp, LogText, ProgramName, PublisherName, ScheduleStatus, message,
};
pub(super) use key::{FormatKey, TextKey};

use crate::shared::{Agent, Listing, SkillOrigin};
use leptos::prelude::*;

pub(super) fn local_time(seconds: u64) -> String {
    use wasm_bindgen::JsValue;
    String::from(
        js_sys::Date::new(&JsValue::from_f64(seconds as f64 * 1000.))
            .to_locale_string(Language::current().tag(), &JsValue::UNDEFINED),
    )
}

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

/// Subscribe just this part of a view to changes in the WebView language.
pub(super) fn localized<T>(render: impl Fn() -> T) -> impl Fn() -> T {
    move || {
        Language::track();
        render()
    }
}

impl TextKey {
    pub fn reactive(self) -> impl Fn() -> &'static str {
        localized(move || tr(self))
    }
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

pub(crate) struct BuiltinText {
    name: TextKey,
    summary: TextKey,
    description: TextKey,
}

trait BuiltinOrigin {
    fn builtin_text(self) -> Option<BuiltinText>;
}

impl BuiltinOrigin for SkillOrigin {
    fn builtin_text(self) -> Option<BuiltinText> {
        match self {
            Self::ProposalReview => Some(BuiltinText {
                name: TextKey::ProposalReview,
                summary: TextKey::ProposalReviewSummary,
                description: TextKey::ProposalReviewDescription,
            }),
            Self::MeetingMinutes => Some(BuiltinText {
                name: TextKey::MeetingMinutes,
                summary: TextKey::MeetingMinutesSummary,
                description: TextKey::MeetingMinutesDescription,
            }),
            Self::WorldClock => Some(BuiltinText {
                name: TextKey::WorldClock,
                summary: TextKey::WorldClockSummary,
                description: TextKey::WorldClockDescription,
            }),
            Self::Private | Self::Package => None,
        }
    }
}

pub(crate) trait CatalogText {
    fn builtin_text(&self) -> Option<BuiltinText>;
    fn matches_builtin(&self, query: &str) -> bool;
    fn display_summary(&self) -> String;
    fn display_description(&self) -> String;
}

impl CatalogText for Listing {
    // The catalog and the installed package have different descriptions.
    fn builtin_text(&self) -> Option<BuiltinText> {
        SkillOrigin::from(self).builtin_text()
    }

    fn matches_builtin(&self, query: &str) -> bool {
        self.builtin_text().is_some_and(|item| {
            [item.name, item.summary, item.description]
                .into_iter()
                .any(|key| tr(key).to_lowercase().contains(query))
        })
    }

    fn display_summary(&self) -> String {
        match self.builtin_text() {
            Some(item) => tr(item.summary).to_owned(),
            None => self.summary.clone(),
        }
    }

    fn display_description(&self) -> String {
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

    #[test]
    fn skill_help_never_infers_origin_from_the_display_name() {
        use crate::shared::SkillCommand;

        LANGUAGE.with(|lang| lang.set(Language::English));
        let mut command: SkillCommand = serde_json::from_value(serde_json::json!({
            "name": "local", "source": "会议纪要", "issue": ""
        }))
        .unwrap();
        assert_eq!(command.help(), "会议纪要");
        command.origin = SkillOrigin::MeetingMinutes;
        assert_eq!(command.help(), "Meeting Minutes");
        command.source = "专属技能".into();
        command.origin = SkillOrigin::Package;
        assert_eq!(command.help(), "专属技能");
        command.origin = SkillOrigin::Private;
        assert_eq!(command.help(), "Private skills");
        command.issue = "缺少工具 已完成".into();
        assert_eq!(command.help(), tr(FormatKey::MissingTool("已完成")));
        LANGUAGE.with(|lang| lang.set(Language::Chinese));
    }

    #[test]
    fn execution_logs_translate_labels_but_preserve_names_and_unknown_fields() {
        let package = "/已完成 · 显式调用 · 已完成 · 90 分 · abcdef0123";
        let private = "/review · 自动匹配 · 90 分 · 专属技能 · 第 2 版";
        let mcp = "已完成 · 任务超时 · 未批准";
        LANGUAGE.with(|lang| lang.set(Language::English));
        assert_eq!(
            package.skill_log(),
            "/已完成 · Explicit call · 已完成 · 90 分 · abcdef0123"
        );
        assert_eq!(
            private.skill_log(),
            "/review · Automatic match · Score 90 · Private skill · v2"
        );
        assert_eq!("第 1 / 2 步 · /已完成".skill_log(), "Step 1 / 2 · /已完成");
        assert_eq!(
            "技能脚本 已完成 · 任务超时 · 已批准一次".skill_log(),
            "Skill script 已完成 · 任务超时 · Approved once"
        );
        assert_eq!(mcp.mcp_log(), "已完成 · 任务超时 · Denied");
        assert_eq!(
            message("暂不可用 · 已完成"),
            format!("{} · 已完成", tr(TextKey::Unavailable))
        );
        let unknown = "custom · 已完成";
        assert_eq!(message(unknown), unknown);
        assert_eq!(unknown.skill_log(), unknown);
        assert_eq!(unknown.mcp_log(), unknown);
        LANGUAGE.with(|lang| lang.set(Language::Chinese));
        assert_eq!(package.skill_log(), package);
        assert_eq!(private.skill_log(), private);
        assert_eq!(mcp.mcp_log(), mcp);
    }

    #[test]
    fn mcp_skip_logs_preserve_server_names_and_unknown_reasons() {
        let cases = [
            (
                "MCP 已跳过，docs · echo · 未批准",
                "MCP 已跳过，docs · echo · Denied",
            ),
            (
                "MCP 已跳过，docs · 已跳过，MCP 握手超时",
                "MCP 已跳过，docs · Skipped · MCP handshake timed out",
            ),
            (
                "MCP 已跳过，docs · echo · MCP HTTP 503",
                "MCP 已跳过，docs · echo · MCP HTTP 503",
            ),
            (
                "已完成 · docs · 已跳过，MCP 握手超时",
                "已完成 · docs · Skipped · MCP handshake timed out",
            ),
            (
                "docs · 已跳过，定义已变化，请重新发现并授权",
                "docs · Skipped · Definitions changed. Discover and authorize again.",
            ),
            (
                "docs · 已跳过，MCP HTTP 503",
                "docs · Skipped · MCP HTTP 503",
            ),
            (
                "MCP 已跳过，服务名称不能重复",
                "MCP skipped · Server names must be unique",
            ),
            (
                "MCP 已跳过，请为 docs · 已完成 · 本机 授权 1 至 20 个项目",
                "MCP skipped · Authorize 1 to 20 items for docs · 已完成 · 本机",
            ),
        ];
        LANGUAGE.with(|lang| lang.set(Language::English));
        for (source, english) in cases {
            assert_eq!(source.mcp_log(), english);
        }
        LANGUAGE.with(|lang| lang.set(Language::Chinese));
        for (source, _) in cases {
            assert_eq!(source.mcp_log(), source);
        }
    }

    #[test]
    fn training_programs_preserve_targets_rates_and_unknown_formats() {
        use crate::shared::EvolutionStatus;

        for (source, english) in [
            ("固定参数", "Fixed parameters"),
            (
                "Agent · QKVO · 秩 8 · 0.0003 → 1e-05",
                "Agent · QKVO · Rank 8 · 0.0003 → 1e-05",
            ),
            ("Agent · QV · 秩未知", "Agent · QV · 秩未知"),
        ] {
            let status = EvolutionStatus {
                program: source.into(),
                ..Default::default()
            };
            LANGUAGE.with(|lang| lang.set(Language::English));
            assert_eq!(status.display_program(), english);
            LANGUAGE.with(|lang| lang.set(Language::Chinese));
            assert_eq!(status.display_program(), source);
        }
    }

    #[test]
    fn worker_notices_and_mps_errors_follow_the_ui_language() {
        let interrupted = "上次训练已中断，可手动重新启动。";
        let failed = "训练失败。请检查模型大小、注意力层、样本长度和可用内存后重试。";
        let mps = "当前 Python 环境无法使用 MPS，请改用 CPU";
        LANGUAGE.with(|lang| lang.set(Language::English));
        assert_eq!(
            message("已导入 1 条独立问答"),
            "Imported 1 independent Q&A pair"
        );
        assert_eq!(
            message("已导入 42 条独立问答"),
            "Imported 42 independent Q&A pairs"
        );
        assert_eq!(message("已导入 N 条独立问答"), "已导入 N 条独立问答");
        assert!(message(interrupted).contains("interrupted"));
        assert!(message(failed).starts_with("Training failed"));
        assert!(message(mps).contains("Uncheck"));
        assert!(tr(TextKey::UseAppleGpu).contains("Uncheck"));
        LANGUAGE.with(|lang| lang.set(Language::Chinese));
        for source in [interrupted, failed, mps, "已导入 42 条独立问答"] {
            assert_eq!(message(source), source);
        }
    }
}
