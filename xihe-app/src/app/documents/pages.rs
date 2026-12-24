pub(super) struct Page {
    pub title: &'static str,
    pub file: &'static str,
    pub icon: &'static str,
    pub note: &'static str,
    pub scope: &'static str,
    pub example: &'static str,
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
        title: "身份",
        file: "IDENTITY.md",
        icon: "face",
        note: "设定智能体的身份和卡片简介。",
        scope: "以「简介：」开头的一行会显示在智能体卡片上。{{name}} 代表当前名称。协作、消息渠道和看板任务也会使用这份身份。",
        example: "简介：用一句话介绍智能体的职责。",
    },
    Page {
        title: "人格",
        file: "SOUL.md",
        icon: "skill",
        note: "设定智能体的表达风格、判断原则和行为边界。",
        scope: "这份人格会用于日常对话、协作、消息渠道和看板任务。请勿写入个人隐私或密钥。",
        example: "用简短的中文回答，清楚区分事实和推测。",
    },
    Page {
        title: "工作规则",
        file: "AGENTS.md",
        icon: "rules",
        note: "写下职责、工作流程和交付要求。",
        scope: "协作、消息渠道和看板任务也会使用这份规则。可在「智能体 → 工具与权限」中配置工具。",
        example: "交付之前先验证结果。",
    },
    Page {
        title: "用户偏好",
        file: "USER.md",
        icon: "person",
        note: "记录你希望的称呼和沟通习惯。",
        scope: "普通对话和不推送的手动任务会把内容发给当前模型。暂停学习后仍然生效。",
        example: "我希望先看到结论。",
    },
    Page {
        title: "长期记忆",
        file: "MEMORY.md",
        icon: "brain",
        note: "只记录适合跨模型共享的事实和决定。",
        scope: "普通对话和不推送的手动任务会把全文发给当前模型。暂停学习时停用。",
        example: "记录值得长期保留的事实和约定。",
    },
    Page {
        title: "每日日志",
        file: "today",
        icon: "date",
        note: "按日期记录进展、决定和待办事项。",
        scope: "最近 14 天的日志会参与普通对话和不推送的手动任务检索。匹配内容会发给当前模型。暂停学习时停用。",
        example: "今天有什么值得记下的事？",
    },
    Page {
        title: "首次引导",
        file: "BOOTSTRAP.md",
        icon: "compass",
        note: "下次普通对话成功后自动清空，留空可跳过。",
        scope: "重新填写即可再次启用。技能命令、协作和定时任务不会触发引导。",
        example: "第一次交流时，请询问我希望你承担哪些职责。",
    },
];
