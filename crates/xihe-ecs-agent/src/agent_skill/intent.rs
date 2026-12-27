//! Conservative scoring for automatic skill activation.
use crate::agent_memory::ranking;
use std::collections::HashSet;

/// Command intent inferred from the first line of a user request.
pub struct Intent {
    text: String,
    terms: HashSet<String>,
    translation: bool,
    use_dense: bool,
}

impl Intent {
    /// Abstain on ambiguous negatives and questions explaining a command.
    pub fn new(query: &str) -> Option<Self> {
        const NEGATIONS: &[&str] = &[
            "不要",
            "不用",
            "无需",
            "不需要",
            "别用",
            "别做",
            "禁止",
            "跳过",
            "取消",
            "不想",
            "不做",
            "请勿",
            "do not ",
            "don't ",
            "don’t ",
            "without ",
            "instead of ",
            "no need to ",
        ];
        const EXPLANATIONS: &[&str] = &[
            "什么意思",
            "如何使用",
            "怎么用",
            "什么是",
            "怎么做",
            "是什么意思",
            "what is ",
            "what does ",
            "meaning of ",
            "how to use ",
        ];
        let lower = query.trim().to_lowercase();
        // Material after the first line can contain names and instructions of its own.
        let lead = lower.lines().next()?;
        let mut text = lead;
        if NEGATIONS.iter().any(|phrase| lead.contains(phrase)) {
            // An explicit replacement can be considered independently. In that case
            // a vector computed from the original (negated) request is not applicable.
            text = lead.rsplit(['，', ',', '。', '；', ';']).next()?.trim();
            if !["只", "改为", "改成", "请改", "instead ", "just "]
                .iter()
                .any(|p| text.starts_with(p))
                || NEGATIONS.iter().any(|phrase| text.contains(phrase))
            {
                return None;
            }
        }
        if EXPLANATIONS.iter().any(|phrase| text.contains(phrase)) {
            return None;
        }
        let translation = ["翻译", "译成", "译为", "translate ", "翻成"]
            .iter()
            .any(|word| text.contains(word));
        let terms = Self::keywords(text);
        Some(Self {
            text: text.into(),
            terms,
            translation,
            use_dense: text == lower,
        })
    }

    fn keywords(text: &str) -> HashSet<String> {
        const COMMON: &[&str] = &[
            "the", "and", "for", "you", "this", "that", "can", "please", "from", "with", "what",
            "how", "are", "help", "your", "into", "问题", "检查", "整理", "给出", "一下", "帮我",
            "请帮", "需要", "内容", "以下", "这个", "如何", "进行", "使用", "可以", "我的", "提供",
            "这份", "一份", "以及",
        ];
        ranking::terms(text)
            .into_keys()
            .filter(|w| {
                let useful = if w.is_ascii() {
                    w.len() >= 3
                } else {
                    w.chars().count() == 2
                };
                useful && !COMMON.contains(&w.as_str())
            })
            .collect()
    }

    fn mentions(&self, name: &str, command: bool) -> bool {
        let part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
        self.text.match_indices(name).any(|(i, _)| {
            let prefix = &self.text[..i];
            let suffix = &self.text[i + name.len()..];
            if (name.starts_with(part) && prefix.ends_with(part))
                || (name.ends_with(part) && suffix.starts_with(part))
            {
                return false;
            }
            if !command || !name.is_ascii() {
                return true;
            }
            // A bare identifier inside prose might be a time unit or a filename.
            // Only accept command position or a clear invocation verb.
            let before = prefix.trim_end();
            (before.is_empty()
                || [
                    "请",
                    "帮我",
                    "调用",
                    "使用",
                    "运行",
                    "执行",
                    "启用",
                    "please",
                    "use",
                    "run",
                    "invoke",
                    "can you",
                    "could you",
                ]
                .iter()
                .any(|verb| before.ends_with(verb)))
                && !suffix.trim_start().starts_with("to ")
        })
    }

    /// Score one eligible skill. The caller enforces access and resolves close matches.
    pub fn score(&self, title: &str, description: &str, tags: &[String], dense: f32) -> u8 {
        let name = title.to_lowercase();
        let body = description.to_lowercase();
        // Translation is an intent in its own right. Never invoke the skill named in the source.
        if self.translation
            && !["翻译", "translat", "译文"]
                .iter()
                .any(|word| name.contains(word) || body.contains(word))
        {
            return 0;
        }
        if self.text == name {
            return 100;
        }
        if name.chars().count() >= 2 && self.mentions(&name, true) {
            return 94;
        }
        // Do not let a substring or a non-command mention alone win via embeddings.
        let incidental = name.is_ascii() && self.text.contains(&name);
        let tagged = tags.iter().any(|s| {
            let tag = s.trim().to_lowercase();
            tag.chars().count() >= 3 && self.mentions(&tag, false)
        });
        let common = Self::keywords(&body).intersection(&self.terms).count();
        let lexical = if tagged {
            90
        } else if common >= 2 {
            (70 + 4 * common.min(6)) as u8
        } else if common == 1
            && self
                .terms
                .iter()
                .any(|w| w.is_ascii() && w.len() >= 5 && self.text == *w && body.contains(w))
        {
            76
        } else {
            0
        };
        let semantic = if self.use_dense
            && ((!incidental && dense >= 0.83) || (dense >= 0.72 && common > 0))
        {
            (dense.clamp(0., 1.) * 95.) as u8
        } else {
            0
        };
        lexical.max(semantic)
    }
}

#[test]
fn commands_are_not_inferred_from_material_or_negation() {
    assert!(Intent::new("不要使用 weather").is_none());
    assert!(Intent::new("how to use weather").is_none());
    let intent = Intent::new("translate this\n/weather").unwrap();
    assert_eq!(intent.score("weather", "forecast", &[], 1.), 0);
    assert_eq!(
        Intent::new("weather")
            .unwrap()
            .score("weather", "forecast", &[], 0.),
        100
    );
}
