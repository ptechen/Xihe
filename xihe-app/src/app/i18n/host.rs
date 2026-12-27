//! Adapt the existing host protocol to UI keys. Wire strings stay stable even if
//! the Chinese translation changes. Unknown diagnostics retain their original text.
use super::{BuiltinOrigin, FormatKey, TextKey, tr};
use crate::shared::{Agent, EvolutionStatus, Listing, Schedule, SkillCommand, SkillOrigin};

pub(crate) trait AssistantIdentity {
    fn is_default_assistant(&self) -> bool;
}

impl AssistantIdentity for Agent {
    fn is_default_assistant(&self) -> bool {
        self.id == "main" && self.name == "羲和助手"
    }
}

pub(crate) trait CommandHelp {
    fn help(&self) -> String;
}

impl CommandHelp for SkillCommand {
    fn help(&self) -> String {
        if !self.issue.is_empty() {
            return message(&self.issue);
        }
        if self.origin == SkillOrigin::Private {
            return tr(TextKey::PrivateSkill).to_owned();
        }
        self.origin
            .builtin_text()
            .map_or_else(|| self.source.clone(), |item| tr(item.name).to_owned())
    }
}

pub(crate) trait PublisherName {
    fn display_publisher(&self) -> &str;
}

impl PublisherName for Listing {
    fn display_publisher(&self) -> &str {
        match self.publisher.as_str() {
            "" => "ClawHub",
            "本机" => tr(TextKey::Local),
            "专属技能" => tr(TextKey::PrivateSkill),
            publisher => publisher,
        }
    }
}

pub(crate) trait ScheduleStatus {
    fn is_paused(&self) -> bool;
}

impl ScheduleStatus for Schedule {
    fn is_paused(&self) -> bool {
        self.status.starts_with("已暂停")
    }
}

pub(crate) trait ProgramName {
    fn display_program(&self) -> String;
}

impl ProgramName for EvolutionStatus {
    fn display_program(&self) -> String {
        if self.program == "固定参数" {
            return tr(TextKey::FixedParameters).to_owned();
        }
        // Keep the worker's target and learning rate notation intact.
        if let Some((target, parameters)) = self
            .program
            .strip_prefix("Agent · ")
            .and_then(|s| s.split_once(" · 秩 "))
            && let Some((rank, rates)) = parameters.split_once(" · ")
            && let Ok(rank) = rank.parse::<u8>()
        {
            return tr(FormatKey::AgentProgram {
                target,
                rank,
                rates,
            });
        }
        self.program.clone()
    }
}

// Stored logs mix host labels and arbitrary package, server and tool names.
// Translate only fields whose role is known from the producer's format.
pub(in crate::app) trait LogText {
    fn skill_log(&self) -> String;
    fn mcp_log(&self) -> String;
}

impl LogText for str {
    fn skill_log(&self) -> String {
        if let Some((path, status @ ("已批准一次" | "已批准" | "未批准"))) = self
            .strip_prefix("技能脚本 ")
            .and_then(|s| s.rsplit_once(" · "))
        {
            return format!("{} · {}", tr(FormatKey::SkillScript(path)), message(status));
        }
        let Some((head, rest)) = self.split_once(" · ") else {
            return self.to_owned();
        };
        if let Some(step) = head.strip_prefix("第 ").and_then(|s| s.strip_suffix(" 步"))
            && rest.starts_with('/')
        {
            return format!("{} · {rest}", tr(FormatKey::LogStep(step)));
        }
        if !head.starts_with('/') {
            return self.to_owned();
        }
        let (mode, source) = if let Some(source) = rest.strip_prefix("显式调用 · ") {
            (tr(TextKey::ExplicitCall).to_owned(), source)
        } else if let Some((score, source)) = rest
            .strip_prefix("自动匹配 · ")
            .and_then(|s| s.split_once(" 分 · "))
            .filter(|(score, _)| score.parse::<u8>().is_ok())
        {
            let score = tr(FormatKey::LogScore(score));
            (format!("{} · {score}", tr(TextKey::AutomaticMatch)), source)
        } else {
            return self.to_owned();
        };
        if let Some(version) = source
            .strip_prefix("专属技能 · 第 ")
            .and_then(|s| s.strip_suffix(" 版"))
            .and_then(|s| s.parse::<u64>().ok())
        {
            let source = tr(FormatKey::PrivateSkillVersion(version));
            return format!("{head} · {mode} · {source}");
        }
        format!("{head} · {mode} · {source}")
    }

    fn mcp_log(&self) -> String {
        // A server name can start with the global skip prefix. Only the
        // authorization diagnostic embeds a server name (and its separators).
        if let Some(reason) = self.strip_prefix("MCP 已跳过，")
            && (!reason.contains(" · ") || mcp_authorization_server(reason).is_some())
        {
            return tr(FormatKey::McpSkipped(&diagnostic(reason)));
        }
        if let Some((route, status)) = self.rsplit_once(" · ") {
            if let Some(reason) = status.strip_prefix("已跳过，") {
                return tr(FormatKey::McpServerSkipped {
                    server: route,
                    reason: &diagnostic(reason),
                });
            }
            // Only tool calls include both a server and a tool in the route.
            if route.contains(" · ") {
                return format!("{route} · {}", message(status));
            }
        }
        self.to_owned()
    }
}

fn mcp_authorization_server(source: &str) -> Option<&str> {
    source
        .strip_prefix("请为 ")?
        .strip_suffix(" 授权 1 至 20 个项目")
}

pub(in crate::app) fn message(source: &str) -> String {
    if let Some(reason) = source.strip_prefix("已暂停 · ") {
        return format!("{} · {}", tr(TextKey::Paused), diagnostic(reason));
    }
    if let Some(missing) = source.strip_prefix("暂不可用 · ") {
        return format!("{} · {missing}", tr(TextKey::Unavailable));
    }
    diagnostic(source)
}

fn diagnostic(source: &str) -> String {
    if let Some(name) = source.strip_prefix("设置协作者结果 Schema 后不能使用直调工具的技能 /")
    {
        return tr(FormatKey::DirectSkillWithSchema(name));
    }
    if let Some(path) = source
        .strip_prefix("结果 Schema 无效，请检查 ")
        .and_then(|s| s.strip_suffix("，仅支持文档内引用"))
    {
        return format!("{} {path}", tr(TextKey::InvalidSchemaRule));
    }
    if let Some(path) = source.strip_prefix("协作者的结果不符合 Schema，未通过规则 ")
    {
        return format!("{} {path}", tr(TextKey::ResultMismatch));
    }
    if let Some(name) = source
        .strip_prefix("当前智能体未启用 /")
        .and_then(|s| s.strip_suffix("，请检查「智能体 → 技能与插件」"))
    {
        return tr(FormatKey::SkillNotEnabled(name));
    }
    if let Some(tool) = source.strip_prefix("缺少工具 ") {
        return tr(FormatKey::MissingTool(tool));
    }
    if let Some(server) = mcp_authorization_server(source) {
        return tr(FormatKey::McpAuthorizationRange(server));
    }
    if let Some(count) = source
        .strip_prefix("已导入 ")
        .and_then(|s| s.strip_suffix(" 条独立问答"))
        .and_then(|s| s.parse::<usize>().ok())
    {
        return tr(FormatKey::ImportedPairs(count));
    }
    match key(source) {
        Some(key) => tr(key).to_owned(),
        None => source.to_owned(),
    }
}

fn key(source: &str) -> Option<TextKey> {
    Some(match source {
        // runtime/model
        "上下文窗口应为 1024 到 4194304 个 token，至少为输入留出 256 个 token" => {
            TextKey::InvalidContextWindow
        }
        "请填写完整服务地址" => TextKey::FullServiceUrlRequired,
        "请填写模型 ID 和 HTTPS 服务地址，本机可用 HTTP。地址填写到 /v1，不含凭据和接口名。" => {
            TextKey::InvalidModelConnection
        }
        "请检查 Anthropic 配置" => TextKey::CheckAnthropicSettings,
        "请检查 OpenAI 兼容配置" => TextKey::CheckOpenAiSettings,
        "服务拒绝访问，请检查密钥和认证方式" => TextKey::ServiceAccessDenied,
        "请求过多，请稍后重试" => TextKey::RateLimited,
        "找不到服务路径或模型 ID" => TextKey::ModelEndpointNotFound,
        "模型拒绝请求，请检查工具支持和上下文长度" => {
            TextKey::ModelRequestRejected
        }
        "模型响应超时" => TextKey::ModelTimeout,
        "模型响应格式不兼容，请检查协议和流式设置" => {
            TextKey::IncompatibleModelResponse
        }
        "无法连接模型，请检查服务地址和网络" => TextKey::ModelConnectionFailed,
        // runtime/mod
        "模型输出达到长度上限，回复已截断" => TextKey::ModelOutputTruncated,
        "模型服务过滤了本次回复" => TextKey::ModelResponseFiltered,
        "模型服务中止了本次生成" => TextKey::ModelGenerationStopped,
        "模型未返回完整的工具调用" => TextKey::IncompleteToolCall,
        "本轮推理已达上限" => TextKey::ReasoningLimit,
        "向量服务不可用，已改用本地检索" => TextKey::EmbeddingFallback,
        "直调工具执行失败" => TextKey::DirectToolFailed,
        "工具输出超过 96 KB" => TextKey::ToolOutputLimit,
        "纯文本对话收到意外的工具调用" => TextKey::UnexpectedToolCall,
        "模型没有返回文本，请检查流式设置" => TextKey::CheckStreamingSettings,
        "模型没有返回文本" => TextKey::EmptyModelReply,
        "中间结果超过 64 KB" => TextKey::IntermediateResultLimit,
        "达到工具调用轮次上限" => TextKey::ToolRoundLimit,
        "已停止" => TextKey::Stopped,
        "任务超时" => TextKey::TaskTimeout,
        // runtime/context
        "上下文长度超限" => TextKey::ContextTooLong,
        // runtime/team
        "协作模型未返回有效文本" => TextKey::InvalidCollaboratorReply,
        "部分协作者未完成，已保留其他意见，未汇总或推送。" => {
            TextKey::PartialCollaboration
        }
        // workspace/jobs
        "请先选择模型，智能体或模型可能已切换" => TextKey::ModelSelectionChanged,
        "请先补充协作模型凭据" => TextKey::CollaboratorCredentialsRequired,
        "任务内容不能为空且不得超过 16 KB" => TextKey::TaskSizeLimit,
        "独立问答不允许协作，请切换场景" => TextKey::IsolatedCollaborationDenied,
        "协作者无效" => TextKey::InvalidCollaborator,
        "协作者不能重复或包含自己" => TextKey::DuplicateCollaborator,
        "协作者处于独立问答场景" => TextKey::IsolatedCollaborator,
        "只有标准协作场景可以启用协作者工具" => TextKey::CollaboratorModeRequired,
        "子任务工具授权仅限手动执行" => TextKey::ManualDelegationOnly,
        "结果 Schema 必须是 JSON 对象" => TextKey::InvalidSchemaObject,
        "设置结果 Schema 需要选择协作者" => TextKey::SchemaNeedsPeer,
        "每轮最多分派 32 项协作任务，含下级委派和追问" => TextKey::BranchLimit,
        "协作者未返回有效的 JSON 结果" => TextKey::InvalidJsonResult,
        "会话已移除" => TextKey::ChatRemoved,
        "本轮没有可重试的分支" => TextKey::NoRetryableBranch,
        "工具配置过大" => TextKey::ToolConfigurationLimit,
        "计划任务不能继承一次性子任务授权" => TextKey::ScheduledDelegationDenied,
        // workspace/board
        "请使用工作台新建的模型连接" => TextKey::WorkspaceConnectionRequired,
        "请在模型服务重新输入凭据" => TextKey::ReenterModelCredentials,
        // workspace/knowledge
        "标题限 48 字，正文限 4 KB，均不能为空或包含私钥" => {
            TextKey::InvalidEntryContent
        }
        "技能名只支持文字、数字、连字符和下划线" => TextKey::InvalidSkillName,
        "嵌入模型名称无效" => TextKey::InvalidEmbeddingModel,
        "记忆不能设置工具" => TextKey::MemoryToolsDenied,
        "同名条目已存在，请编辑原条目" => TextKey::DuplicateEntry,
        "已达 256 条，请先整理记忆" => TextKey::MemoryLimit,
        "条目已变更" => TextKey::EntryChanged,
        "上一版名称已被占用，请先重命名同名条目" => TextKey::PreviousNameTaken,
        "没有更早的版本" => TextKey::NoEarlierVersion,
        "条目已变更，请刷新" => TextKey::RefreshEntry,
        "首次延迟为 1 至 525600 分钟，每个模型最多 32 个计划" => {
            TextKey::InvalidSchedule
        }
        "配对码无效，请扫描其他羲和设备的配对码。" => TextKey::MeshInvalidCode,
        "备用地址必须属于同一设备" => TextKey::MeshMismatch,
        "最多添加 5 个备用地址" => TextKey::MeshAddressLimit,
        "计划时间无效" => TextKey::InvalidRunTime,
        "等待执行" => TextKey::WaitingToRun,
        "计划已移除" => TextKey::ScheduleRemoved,
        "请确认原模型" => TextKey::ConfirmOriginalModels,
        "已暂停" => TextKey::Paused,
        "已生成草稿，请审核" => TextKey::DraftReadyForReview,
        "没有新增内容" => TextKey::NoNewContent,
        "本次复盘未返回有效结果，原有知识未变" => TextKey::InvalidReviewResult,
        // workspace/evaluation
        "请提供 1 至 8 条有效问题和标准答案" => TextKey::InvalidEvaluationQuestions,
        "请先恢复学习" => TextKey::ResumeLearningFirst,
        "对照评测一次只能验证一个技能，请将串联拆成单独问题" => {
            TextKey::SingleSkillEvaluationRequired
        }
        "向量服务未响应，请修复后重新评测" => {
            TextKey::EvaluationEmbeddingUnavailable
        }
        // workspace/documents
        "智能体已移除" => TextKey::AgentRemoved,
        // workspace/channels/mod
        "请检查机器人凭据和私聊 ID" => TextKey::CheckBotCredentials,
        "消息客户端不可用" => TextKey::MessagingUnavailable,
        "正在连接" => TextKey::ChannelConnecting,
        "等待任务推送" => TextKey::AwaitingDelivery,
        "消息服务连接失败" => TextKey::MessagingConnectionFailed,
        "消息服务拒绝请求，请检查凭据与网络" => TextKey::MessagingRequestDenied,
        "消息读取失败" => TextKey::MessageReadFailed,
        "消息响应过大" => TextKey::MessageResponseLimit,
        "消息响应无效" => TextKey::InvalidMessageResponse,
        "消息未获确认" => TextKey::MessageUnconfirmed,
        "轮询失败，稍后重试" => TextKey::PollingFailed,
        "私聊监听中" => TextKey::ListeningToPrivateChat,
        "未启动任务，请检查模型和凭据" => TextKey::IncomingTaskFailed,
        "请先连接消息渠道" => TextKey::ConnectChannelFirst,
        "连接已失效" => TextKey::ConnectionExpired,
        "渠道已变化，请核对接收方再恢复计划" | "请核对原渠道和接收方再恢复计划" => {
            TextKey::ChannelChanged
        }
        "连接已断开" => TextKey::ConnectionLost,
        "该机器人已绑定其他智能体" => TextKey::BotAlreadyBound,
        "最近一次已送达" => TextKey::LastDeliverySucceeded,
        "未确认送达，请检查渠道" => TextKey::UnconfirmedDelivery,
        // learning
        "请先恢复该智能体的自我学习" => TextKey::ResumeAgentLearningFirst,
        "该回答的学习记录已过期" => TextKey::FeedbackExpired,
        "此回答无法反馈或已反馈" => TextKey::FeedbackUnavailable,
        "当前没有可回滚的工具流程" => TextKey::NoWorkflowRollback,
        // workspace/skills/bindings
        "插件无法启动子进程，请使用进程内操作" => TextKey::PluginSpawnDenied,
        "插件工具已变化或绑定设置过长" => TextKey::BindingSettingsChanged,
        "当前版本中没有该技能" => TextKey::SkillMissingInVersion,
        "找不到智能体" => TextKey::AgentNotFound,
        "请选择该扩展的可用版本" => TextKey::ChooseExtensionVersion,
        "此智能体未绑定该扩展" => TextKey::ExtensionNotBound,
        "请先绑定对应版本的插件" => TextKey::BindPluginFirst,
        "请填写 JSON 对象" => TextKey::JsonObjectRequired,
        "配置应为 JSON 对象，限 64 KB" => TextKey::InvalidPluginConfiguration,
        "找不到已绑定的版本" => TextKey::BoundVersionMissing,
        "版本已变化，请重新核对" => TextKey::VersionChanged,
        "扩展依赖已变化，请先重新检查依赖" => TextKey::DependenciesChanged,
        "扩展或配置已变更，请重新启用" => TextKey::ReenableExtension,
        "绑定已变更，请刷新" => TextKey::BindingChanged,
        // workspace/skills/versions
        "没有已发布的技能" => TextKey::NoPublishedSkill,
        "技能已变化，请重新确认" => TextKey::SkillChanged,
        "无效的临时目录" => TextKey::InvalidTempDirectory,
        "扩展已变化，请重新检查依赖" => TextKey::RecheckExtensionDependencies,
        "请在原智能体和模型的「技能与插件」中重新发布" => {
            TextKey::RepublishFromOriginal
        }
        "没有上一版" => TextKey::NoPreviousVersion,
        "扩展已变更，请重新检查" => TextKey::RecheckExtension,
        "版本预览已过期" => TextKey::ExpiredVersionPreview,
        "无效的安装目录" => TextKey::InvalidInstallDirectory,
        "已移除绑定，但安装目录未能清理" => TextKey::InstallCleanupFailed,
        "请指定新目录的绝对路径" => TextKey::AbsoluteExportPathRequired,
        "上级目录不存在" => TextKey::ParentDirectoryMissing,
        "请导出到工作空间以外的目录" => TextKey::ExportOutsideWorkspace,
        "无法创建目录，请选择不存在且可写的新路径" => {
            TextKey::DirectoryCreationFailed
        }
        // workspace/skills/sequence
        "技能串联格式为 /技能一+技能二 任务内容" => TextKey::InvalidSkillChain,
        "一次最多串联 4 个不同的技能" => TextKey::SkillChainSizeLimit,
        "缺少串联命令" => TextKey::MissingChainCommand,
        // extensions/mod
        "扩展 ID 无效" => TextKey::InvalidExtensionId,
        "扩展目录缺失" => TextKey::ExtensionDirectoryMissing,
        "未知的内置扩展" => TextKey::UnknownBuiltin,
        "请填写本地绝对路径" => TextKey::AbsoluteLocalPathRequired,
        "请检查目录是否存在" => TextKey::CheckDirectory,
        "不支持该目录" => TextKey::UnsupportedDirectory,
        "无效路径" => TextKey::InvalidPath,
        "请移除扩展中的符号链接" => TextKey::ExtensionSymlinkDenied,
        "本地扩展包含特殊文件或超过大小限制" => TextKey::InvalidExtensionFiles,
        "扩展引用的文件超出安装目录" => TextKey::ExtensionFileOutOfBounds,
        // extensions/registry
        "未找到 OpenClaw CLI。可直接导入已有的本地技能和插件。" => {
            TextKey::OpenClawCliMissing
        }
        "连接 ClawHub 超时，请稍后重试" => TextKey::ClawHubTimeout,
        "无效的 ClawHub 标识" => TextKey::InvalidClawHubId,
        "无法解析 ClawHub 的响应" => TextKey::ClawHubParseFailed,
        "ClawHub 返回的列表格式不正确" => TextKey::InvalidClawHubList,
        "请缩短或更换搜索词" => TextKey::InvalidSearchTerm,
        "请重新浏览 ClawHub" => TextKey::RefreshClawHub,
        "无法初始化 ClawHub 连接" => TextKey::ClawHubInitFailed,
        "无法连接 ClawHub，请检查网络" => TextKey::ClawHubConnectionFailed,
        "读取 ClawHub 响应超时" => TextKey::ClawHubReadTimeout,
        "读取 ClawHub 响应失败" => TextKey::ClawHubReadFailed,
        "ClawHub 响应过大" => TextKey::ClawHubResponseLimit,
        "安装前请核对来源和权限" => TextKey::ReviewExtensionSource,
        "OpenClaw 没有返回扩展目录" => TextKey::MissingOpenClawDirectory,
        "该扩展没有可识别的清单，暂不支持" => TextKey::UnknownManifest,
        "请选择与目录一致的扩展类型" => TextKey::ExtensionTypeMismatch,
        "本机" => TextKey::Local,
        // extensions/manifest
        "扩展清单或技能超过 256 KB" => TextKey::ManifestSizeLimit,
        "SKILL.md 缺少 YAML 头部" => TextKey::MissingSkillFrontMatter,
        "请补充技能名称" => TextKey::SkillNameRequired,
        "请补充技能描述" => TextKey::SkillDescriptionRequired,
        "技能名限 64 字，可用文字、数字、连字符、下划线和非开头的点。说明限 4 KB，正文不能为空" => {
            TextKey::InvalidSkillManifest
        }
        "工具名必须为文本" => TextKey::ToolNameMustBeText,
        "allowed-tools 须为工具名列表或空格分隔的名称" => {
            TextKey::InvalidAllowedTools
        }
        "工具直调缺少 command-tool" => TextKey::MissingCommandTool,
        "仅支持 raw 命令参数" => TextKey::RawArgumentsOnly,
        "直调工具不在 allowed-tools 内" => TextKey::CommandToolNotAllowed,
        "不支持的 command-dispatch" => TextKey::UnsupportedCommandDispatch,
        "插件包清单格式错误" => TextKey::InvalidPluginManifest,
        "插件缺少 id" => TextKey::MissingPluginId,
        "插件缺少 configSchema" => TextKey::MissingPluginConfigSchema,
        "当前只支持工具插件和含技能的插件包" => TextKey::UnsupportedPluginType,
        "该插件声明的能力需要 OpenClaw Gateway" => TextKey::PluginRequiresGateway,
        "插件清单缺失" => TextKey::MissingPluginManifest,
        // extensions/connections
        "请填写本机 MCP 服务 JavaScript 入口的绝对路径" => {
            TextKey::AbsoluteMcpPathRequired
        }
        "MCP 文件不可用" => TextKey::McpFileUnavailable,
        "MCP 入口需要独立目录" => TextKey::McpDirectoryRequired,
        "请将 MCP 服务放在独立目录，沙箱会授予该目录读取权限" => {
            TextKey::McpSandboxDirectoryRequired
        }
        "需要 Node.js" => TextKey::NodeRequired,
        "MCP 路径无效" => TextKey::InvalidMcpPath,
        "无法启动隔离的 MCP 服务" => TextKey::McpSandboxFailed,
        "MCP 握手失败，请核对入口、依赖、只读权限和协议版本" => {
            TextKey::McpSandboxHandshakeFailed
        }
        "服务没有可用的 MCP 工具" => TextKey::NoMcpTools,
        "请填写完整网页地址" => TextKey::FullPageUrlRequired,
        "仅支持无凭据、无片段的 HTTPS 页面或本机 HTTP 页面" => {
            TextKey::InvalidPageUrl
        }
        "网页步骤必须为 JSON 数组" => TextKey::InvalidBrowserSteps,
        "最多 12 步，每步指定 op 和 selector，至少包含一次 read" => {
            TextKey::InvalidBrowserOperations
        }
        "需要本机 Google Chrome 和 Xihe 专用 Playwright，请查看「智能体 → 工具与权限」" => {
            TextKey::ChromeRequired
        }
        "浏览器工具需要 Node.js" => TextKey::BrowserNodeRequired,
        "网页输入过长" => TextKey::BrowserInputLimit,
        "无法创建临时浏览器目录" => TextKey::BrowserTempFailed,
        "无法启动隔离浏览器" => TextKey::BrowserSandboxFailed,
        "浏览器启动失败" => TextKey::BrowserStartFailed,
        "浏览器输入失败" => TextKey::BrowserInputFailed,
        "无法读取浏览器结果" => TextKey::BrowserResultFailed,
        "页面未能访问，或页面操作超出已允许的范围" => {
            TextKey::BrowserAccessFailed
        }
        "浏览器操作超时" => TextKey::BrowserTimeout,
        // extensions/mcp/config
        "MCP 凭据不可用" => TextKey::McpCredentialsUnavailable,
        "临时凭据过多，请清除不用的凭据" => TextKey::TemporaryCredentialLimit,
        "临时凭据已失效，请重新授权或导入配置" => {
            TextKey::TemporaryCredentialsExpired
        }
        "请填写唯一的 MCP 名称和一种连接方式" => TextKey::InvalidMcpConnection,
        "仅支持无凭据、无查询参数的 HTTPS 或回环 HTTP" => TextKey::InvalidMcpUrl,
        "MCP 配置超过 128 KB" => TextKey::McpConfigLimit,
        "请检查 mcpServers JSON、传输方式和字段" => TextKey::InvalidMcpConfig,
        "每组支持 1 至 8 个 MCP 服务" => TextKey::InvalidServiceCount,
        "连接类型与配置不匹配，OAuth 和自定义请求头请分开使用" => {
            TextKey::McpTransportMismatch
        }
        "请先完成 OAuth 授权" => TextKey::CompleteOAuthFirst,
        "地址无效" => TextKey::InvalidUrl,
        "无效的 OAuth 凭据" => TextKey::InvalidOAuthCredentials,
        "请求头仅支持 Authorization、Api-Key 和自定义 X- 字段" => {
            TextKey::InvalidHeaders
        }
        "运行本机命令需单独确认宿主权限" => TextKey::HostApprovalRequired,
        "找不到本机程序，请填写绝对路径" => TextKey::ProgramNotFound,
        "请检查程序、参数及环境变量" => TextKey::CheckCommand,
        "服务拒绝访问，请核对凭据或重新授权" => TextKey::McpAccessDenied,
        "MCP 握手超时" => TextKey::McpHandshakeTimeout,
        "MCP 握手失败，请检查启动参数、服务地址及协议版本" => {
            TextKey::McpHandshakeFailed
        }
        // extensions/mcp/oauth
        "OAuth 已过期，请重新授权" => TextKey::OAuthExpired,
        "令牌续期失败，请重新授权" => TextKey::TokenRefreshFailed,
        "仅支持 Bearer 类型的令牌" => TextKey::BearerTokenRequired,
        "无法读取授权信息" => TextKey::AuthorizationReadFailed,
        "授权信息过大" => TextKey::AuthorizationSizeLimit,
        "未找到 OAuth 服务元数据，请核对服务地址" => TextKey::OAuthMetadataMissing,
        "需要远程服务和已注册的 clientId" => TextKey::OAuthClientIdRequired,
        "服务地址无效" => TextKey::InvalidServiceUrl,
        "无法创建授权客户端" => TextKey::OAuthClientFailed,
        "授权信息与 MCP 资源地址不符" => TextKey::OAuthResourceMismatch,
        "OAuth 端点缺失" => TextKey::OAuthEndpointMissing,
        "OAuth 地址不受支持" => TextKey::UnsupportedOAuthUrl,
        "OAuth 颁发者不匹配或缺少 PKCE S256" => TextKey::InvalidOAuthIssuer,
        "回调不可用" => TextKey::CallbackUnavailable,
        "授权回调中断" => TextKey::CallbackInterrupted,
        "未获授权" => TextKey::AccessDenied,
        "无法监听本机回调端口" => TextKey::CallbackListenFailed,
        "回调端口不可用" => TextKey::CallbackPortUnavailable,
        "回调地址无效" => TextKey::InvalidCallbackUrl,
        "OAuth 换取凭据失败，请核对 clientId、回调端口及权限" => {
            TextKey::OAuthExchangeFailed
        }
        "无法打开系统浏览器" => TextKey::BrowserOpenFailed,
        "浏览器授权已超时" => TextKey::BrowserAuthorizationTimeout,
        // workspace/evolution
        "未找到模型" => TextKey::ModelNotFound,
        "找不到回答" => TextKey::AnswerNotFound,
        "仅能提交本次开启后由此模型完成、无工具错误且已获好评的回答" => {
            TextKey::InvalidTrainingReply
        }
        "配置已移除，但未能清理本地训练目录" => TextKey::TrainingCleanupFailed,
        "此模型已开启进化" => TextKey::EvolutionAlreadyEnabled,
        "更换基础权重前请先清除原模型的进化数据" => {
            TextKey::ClearPreviousWeights
        }
        "此模型未开启进化" => TextKey::EvolutionNotEnabled,
        "请先关闭本地模型进化" => TextKey::DisableEvolutionFirst,
        "请先补充本机模型凭据" => TextKey::LocalCredentialsRequired,
        "请检查操作，单次导入限 4 MB" => TextKey::ImportSizeLimit,
        // evolution/mod
        "仅支持本机直连的 OpenAI 兼容模型" => TextKey::LocalModelRequired,
        "无效模型标识" => TextKey::InvalidModelId,
        "模型数据目录不能是符号链接" => TextKey::ModelSymlinkDenied,
        "此模型的进化已关闭" => TextKey::EvolutionStopped,
        "无法读取模型进化状态" => TextKey::EvolutionStatusFailed,
        "正在准备训练" => TextKey::PreparingTraining,
        "训练环境未返回可用的模型结构" => TextKey::ModelStructureMissing,
        "本地模型进程异常" => TextKey::ModelProcessFailed,
        // evolution/weights
        "无法读取权重目录的 config.json" => TextKey::ModelConfigReadFailed,
        "这是推理文件，无法直接训练 LoRA。请选择同一模型的 safetensors 权重目录" => {
            TextKey::InferenceWeightsUnsupported
        }
        "需要本机 Hugging Face 模型目录，包含 config.json、tokenizer.json 和 safetensors 权重" => {
            TextKey::LocalWeightsRequired
        }
        "缺少 safetensors 权重或分片索引" => TextKey::WeightsMissing,
        "无效的权重分片索引" => TextKey::InvalidShardIndex,
        "无效的权重分片名" => TextKey::InvalidShardName,
        "无法读取模型路径" => TextKey::ModelPathReadFailed,
        // evolution/bridge
        "缺少本地训练环境，请配置 XIHE_EVOLUTION_PYTHON 或安装专用 Python 环境" => {
            TextKey::TrainingEnvironmentMissing
        }
        "无法启动本地训练环境" => TextKey::TrainingEnvironmentFailed,
        "训练输入通道不可用" => TextKey::TrainingInputUnavailable,
        "训练输出通道不可用" => TextKey::TrainingOutputUnavailable,
        "训练进程已退出" => TextKey::TrainingProcessExited,
        "读取训练结果失败" => TextKey::TrainingResultFailed,
        "训练进程未返回结果，请检查依赖和内存" => TextKey::EmptyTrainingResult,
        "本地模型操作超时" => TextKey::LocalModelTimeout,
        // evolution/worker
        "当前 Python 环境无法使用 MPS，请改用 CPU" => TextKey::MpsUnavailable,
        "上次训练已中断，可手动重新启动。" => TextKey::TrainingInterrupted,
        "训练失败。请检查模型大小、注意力层、样本长度和可用内存后重试。" => {
            TextKey::TrainingFailed
        }
        // service
        "工作空间的 .ipc 目录必须为当前用户私有" => TextKey::PrivateIpcRequired,
        "后台未就绪，请检查工作空间、旧进程和套接字路径" => {
            TextKey::BackgroundNotReady
        }
        "工作空间响应超过 256 MiB" => TextKey::WorkspaceResponseLimit,
        "服务超时，请先核对任务状态" => TextKey::ServiceTimeout,
        "请求过大" => TextKey::RequestSizeLimit,
        "后台接口版本不一致，请退出旧后台" => TextKey::BackgroundVersionMismatch,
        // lib
        "Xihe 启动失败" => TextKey::StartupFailed,
        // workspace/mod
        "工作空间已被其他 Xihe 实例占用，请先退出该实例" => {
            TextKey::WorkspaceLocked
        }
        "工作空间文件损坏，已停止写入" => TextKey::WorkspaceCorrupted,
        "上次运行中断" => TextKey::PreviousRunInterrupted,
        "工作空间已停止" => TextKey::WorkspaceStopped,
        "找不到本轮技能" => TextKey::RunSkillMissing,
        "只可标记单次自动匹配" => TextKey::SingleMatchRequired,
        "仅可评价尚未标记的自动匹配" => TextKey::UnratedMatchRequired,
        "该回答没有可用的学习记录" => TextKey::NoAnswerLearning,
        "未找到学习记录" => TextKey::LearningRecordMissing,
        "智能体名称不能为空，最多 40 字" => TextKey::InvalidAgentName,
        "请在智能体工作空间的 AGENTS.md 中编辑工作规则" => {
            TextKey::EditRulesInWorkspace
        }
        "请选择已有模型" => TextKey::ExistingModelRequired,
        "未找到智能体" => TextKey::MissingAgent,
        "请检查凭据格式" => TextKey::InvalidCredentials,
        "地址、协议和模型 ID 变更时请新建模型，以隔离历史和凭据" => {
            TextKey::NewModelRequired
        }
        "此模型还有未结束的看板作业，请先完成或取消。" => {
            TextKey::UnfinishedBoardJobs
        }
        "有任务正在运行，请等待完成或停止后再全局卸载" => {
            TextKey::UninstallBlockedByTask
        }
        "请先结束对话。删除智能体需要先移除其会话，并至少保留一个智能体。" => {
            TextKey::AgentDeletionBlocked
        }
        "无效操作" => TextKey::InvalidOperation,
        "评测超时" => TextKey::EvaluationTimeout,
        "请求已结束" => TextKey::RequestEnded,
        "读取本机扩展失败" => TextKey::LocalExtensionReadFailed,
        "读取扩展图标失败" => TextKey::ExtensionIconReadFailed,
        "已安装此扩展" => TextKey::ExtensionAlreadyInstalled,
        "请输入消息，单次限 64 KB" => TextKey::InvalidMessage,
        "请先为当前智能体选择模型" => TextKey::ChooseCurrentAgentModel,
        "请在模型服务中重新输入凭据" => TextKey::ModelCredentialsRequired,
        "本次会话正在生成" => TextKey::ChatBusy,
        "协作记录已变化，请刷新会话" => TextKey::CollaborationChanged,
        "会话和智能体不匹配" => TextKey::AgentMismatch,
        "计划已变更" => TextKey::ScheduleChanged,
        // workspace/board
        "请检查任务和权限" => TextKey::InvalidJob,
        "任务和工作空间角色文件合计限 8 KiB，资料限 64 KiB" => {
            TextKey::JobSizeLimit
        }
        "不支持的决定" => TextKey::UnsupportedDecision,
        // workspace/skills/mod
        "自动匹配" => TextKey::AutomaticMatch,
        "显式调用" => TextKey::ExplicitCall,
        "技能重名，请先停用或重命名" => TextKey::DuplicateSkill,
        // extensions/mcp/mod
        "每组最多 8 个 MCP 服务" => TextKey::McpServiceLimit,
        "服务名称不能重复" => TextKey::DuplicateServiceName,
        "请核对命令并确认宿主权限" => TextKey::ConfirmHostCommand,
        "MCP 别名冲突，请更换服务名称" => TextKey::McpAliasConflict,
        "服务未提供工具、资源或提示模板" => TextKey::NoMcpItems,
        "定义已变化，请重新发现并授权" => TextKey::RediscoverMcp,
        "工具别名冲突" => TextKey::ToolAliasConflict,
        "工具别名不可用" => TextKey::ToolAliasUnavailable,
        // runtime/mcp
        "审批已失效" => TextKey::ApprovalExpired,
        "脚本" => TextKey::Script,
        "已批准" => TextKey::MeshApproved,
        "已批准一次" => TextKey::ApprovedOnce,
        "审批超时，未执行，请勿重试" => TextKey::ApprovalTimeoutNoRetry,
        "审批已取消，未执行，请勿重试" => TextKey::ApprovalCancelledNoRetry,
        "MCP 连接已失效，未发送本次调用，请勿重试" => {
            TextKey::McpDisconnectedNoRetry
        }
        "当前无法审批，未执行，请勿重试" => TextKey::ApprovalUnavailableNoRetry,
        "本轮未授权或用户未批准该操作，请勿重试" => TextKey::ToolDeniedNoRetry,
        "本轮工具调用已达上限" => TextKey::ToolCallLimit,
        "已在本机展示" => TextKey::DisplayedLocally,
        "已省略二进制内容" => TextKey::BinaryOmitted,
        // workspace/channels/inbox
        "渠道请求失败" => TextKey::ChannelRequestFailed,
        "读取中断" => TextKey::ReadInterrupted,
        "事件过大" => TextKey::EventSizeLimit,
        "渠道返回格式错误" => TextKey::InvalidChannelResponse,
        "登录已失效，请重新连接" => TextKey::LoginExpired,
        "渠道拒绝请求" => TextKey::ChannelRequestDenied,
        "应用配置错误" => TextKey::InvalidAppSettings,
        "授权失败" => TextKey::AuthorizationFailed,
        "会话无效" => TextKey::InvalidSession,
        "消息获取失败" => TextKey::MessageFetchFailed,
        "缺少游标" => TextKey::CursorMissing,
        "会话失效" => TextKey::SessionExpired,
        "请先私聊机器人" => TextKey::ContactBotFirst,
        "飞书发送未确认" => TextKey::FeishuDeliveryUnconfirmed,
        "正在监听指定会话" => TextKey::ListeningToChat,
        "入站任务未启动，请检查模型连接" => TextKey::InboundTaskNotStarted,
        // extensions/nodes
        "最多八个 SSH 别名，只能使用字母、数字、点、短横线和下划线" => {
            TextKey::InvalidSshAliases
        }
        "缺少设备" => TextKey::DeviceMissing,
        "缺少动作" => TextKey::ActionMissing,
        "设备或操作未经授权" => TextKey::NodeAccessDenied,
        "节点执行失败" => TextKey::NodeFailed,
        "节点等待超时" => TextKey::NodeTimeout,
        "请核对 SSH 主机密钥、免交互登录与节点脚本" => TextKey::CheckSshSettings,
        "节点拒绝请求或服务未配置" => TextKey::NodeRejected,
        "暂不可用" => TextKey::Unavailable,
        "已重连并核对定义" => TextKey::Reconnected,
        "连接已失效，请核对上次调用并重新连接" => TextKey::VerifyLastCall,
        // Shared status labels
        "执行中" => TextKey::InProgress,
        "执行失败" => TextKey::RunFailed,
        "已完成" => TextKey::Completed,
        "已中断" => TextKey::Interrupted,
        "扩展已移除" => TextKey::ExtensionRemoved,
        "条目已移除" => TextKey::EntryRemoved,
        "未批准" => TextKey::NotApproved,
        "完成" => TextKey::Done,
        "专属技能" => TextKey::PrivateSkill,
        "暂停学习" => TextKey::PauseLearning,
        _ => return None,
    })
}
