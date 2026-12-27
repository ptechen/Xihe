use super::{FormatKey, TextKey};

pub(super) fn text(key: TextKey) -> &'static str {
    match key {
        TextKey::DeviceHub => "设备互联",
        TextKey::MeshEnabled => "已开启",
        TextKey::MeshCancel => "取消",
        TextKey::MeshManual => "手动添加",
        TextKey::MeshScanInfo => "扫描电脑上羲和显示的配对码。",
        TextKey::MeshNetwork => "公网与中继",
        TextKey::MeshApprovals => "待我审批",
        TextKey::MeshAdvanced => "高级设置 · 本机回环地址",
        TextKey::MeshConnectionDetails => "连接详情",
        TextKey::MeshCurrentPath => "当前连接",
        TextKey::MeshListening => "正在监听",
        TextKey::MeshNoAddress => "暂无可用于配对的地址",
        TextKey::MeshPartial => "部分通过",
        TextKey::MeshSmartDial => "优先使用 QUIC，连接不畅时自动尝试 TCP。",
        TextKey::MeshLocalNet => "局域网",
        TextKey::MeshLoopback => "仅本机",
        TextKey::MeshGlobalV4 => "公网 IPv4",
        TextKey::MeshGlobalV6 => "公网 IPv6",
        TextKey::MeshUnverified => "未验证",
        TextKey::MeshConfirmed => "回连通过",
        TextKey::MeshUnreachable => "回连失败",
        TextKey::MeshCallbackHint => "尚未验证此端口。连接支持 AutoNAT 的外部节点后可验证回连。",
        TextKey::MeshFailedHint => "此端口回连失败。请检查防火墙与端口转发，或改用中继。",
        TextKey::MeshDiagnostics => "公网检测",
        TextKey::MeshAutomatic => "自动检测",
        TextKey::MeshDetect => "立即检测",
        TextKey::MeshChecking => "检测中…",
        TextKey::MeshNotDetected => "未检测到",
        TextKey::MeshUnchecked => "未检测",
        TextKey::MeshNatUnknown => "无法判断",
        TextKey::MeshNatDirect => "未发现地址转换",
        TextKey::MeshNatTranslated => "检测到地址转换",
        TextKey::MeshNatStable => "两次映射一致",
        TextKey::MeshNatVaries => "映射随目标变化",
        TextKey::MeshMapDisabled => "未开启",
        TextKey::MeshMapSearching => "等待网关响应",
        TextKey::MeshMapPrivate => "网关无公网地址",
        TextKey::MeshMapExpired => "映射已失效",
        TextKey::MeshMapActive => "已映射",
        TextKey::MeshIpHelp => "检测方式与隐私",
        TextKey::MeshProbeInfo => {
            "打开此页时，自动检测每 10 分钟查询一次 Cloudflare 和 Google 的 STUN 服务，必要时通过 ipify 查询出口 IP。服务方可看到出口 IP，不会收到设备身份或配对码。UDP 映射仅反映采样结果。公网地址至少需要一种协议通过回连验证，才能用于配对。"
        }
        TextKey::MeshUseDetected => "填入检测结果",
        TextKey::MeshMapHelp => {
            "请在路由器上将同一个端口号的 UDP（QUIC）和 TCP 都转发到本机同号端口，再保存公网 IPv4。"
        }
        TextKey::MeshTitle => "连接我的设备",
        TextKey::MeshInfo => "用手机上的羲和扫码，再在这台电脑上确认。",
        TextKey::MeshCodeDesktop => "手机扫码后，在电脑上确认。配对码两分钟内有效，只能使用一次。",
        TextKey::MeshIncoming => "收到配对请求",
        TextKey::MeshVerifyPhone => "核对手机上的设备 ID。新设备仅可分享内容，任务权限需另行开启。",
        TextKey::MeshContacting => "正在连接电脑…",
        TextKey::MeshAwaiting => "请在电脑上确认配对",
        TextKey::MeshPaired => "配对成功",
        TextKey::MeshPairDeclined => "配对已拒绝或配对码已失效，请重新扫码。",
        TextKey::MeshPairExpired => "配对超时。请检查网络和中继地址，重新显示配对码。",
        TextKey::MeshCancelPair => "取消配对",
        TextKey::MeshRejectPair => "拒绝配对",
        TextKey::MeshHosting => "跨网连接与中继服务",
        TextKey::MeshHostingHelp => "跨 Wi-Fi 或 5G 可使用公网直连、VPN 或中继。",
        TextKey::MeshMapping => "使用 UPnP 自动映射本机端口",
        TextKey::MeshMappingFailed => "未发现网关",
        TextKey::MeshPublicIp => "手动映射的公网 IPv4（可选）",
        TextKey::MeshHostRelay => "在这台电脑上提供 Relay 中继服务",
        TextKey::MeshHostNotice => {
            "仅已配对设备可在此预约中继。开启后会接收外部连接并消耗本机带宽。保存设置会重启互联。"
        }
        TextKey::MeshRemoteHint => "跨网扫码需要可用的公网端口映射、中继或 VPN。",
        TextKey::MeshVerified => "已通过 AutoNAT 连通性验证",
        TextKey::MeshRelayReady => "中继已就绪",
        TextKey::MeshRelayPending => "等待中继连接，请检查地址和预约权限。",
        TextKey::MeshEnable => "开启互联",
        TextKey::MeshDisable => "停止互联",
        TextKey::MeshAddress => "本机连接地址",
        TextKey::MeshCopy => "复制地址",
        TextKey::MeshCopied => "已复制",
        TextKey::MeshName => "设备备注",
        TextKey::MeshOther => "另一台设备的地址",
        TextKey::MeshTrust => "接受此设备发来的任务，每次执行前由我批准",
        TextKey::MeshAdd => "确认配对",
        TextKey::MeshRemove => "移除设备",
        TextKey::MeshConfirm => {
            "同时删除本机与此设备的互联记录，停止后续同步。已执行的操作无法撤销。"
        }
        TextKey::MeshPeers => "已添加设备",
        TextKey::MeshOnline => "在线",
        TextKey::MeshOffline => "等待对端连接",
        TextKey::MeshShare => "仅接收分享",
        TextKey::MeshTasks => "接受任务",
        TextKey::MeshRelay => "可选中继地址",
        TextKey::MeshMore => "连接设置",
        TextKey::MeshNotice => "任务与收件通知",
        TextKey::MeshSend => "发送到设备",
        TextKey::MeshJob => "发布电脑任务",
        TextKey::MeshJobNotice => "任务通知",
        TextKey::MeshJobHint => {
            "电脑需单独授权。第一行填写目标，换行附资料。审批和验收会返回这里。"
        }
        TextKey::RemoteReject => "退回",
        TextKey::RemoteAccept => "验收并学习",
        TextKey::RemoteCancel => "取消任务",
        TextKey::RemoteResume => "恢复执行",
        TextKey::RemoteGrant => "授权远程任务",
        TextKey::RemoteRevoke => "撤销远程任务",
        TextKey::RemoteWarning => {
            "允许该来源使用当前智能体的模型执行看板任务，并审批、验收自己的作业，可能产生模型费用。群内其他成员可能看到结果。该来源也可批准所选工具，包括访问预设网站或提交搜索词。仅授权本人控制的设备或账号。"
        }
        TextKey::PrimaryTarget => "设为推送目标",
        TextKey::CurrentTarget => "推送目标",
        TextKey::DeliveryTitle => "投递记录",
        TextKey::ResendOnly => "仅重发结果",
        TextKey::RetryConfirm => "请先核实对方尚未收到，重复推送可能导致对方收到两次。继续发送？",
        TextKey::DeliveryUnknown => "送达未确认",
        TextKey::DeliveryFailed => "投递失败",
        TextKey::DeliverySent => "已送达",
        TextKey::DeliveryQueued => "正在投递",
        TextKey::SaveSecret => "保存到系统凭据库",
        TextKey::ForgetSecret => "从凭据库移除",
        TextKey::LoginStart => "登录系统时启动",
        TextKey::KeepOpen => "此平台需要保持应用运行。",
        TextKey::ProbeConnection => "测试模型",
        TextKey::ProbeWarning => {
            "发送最多四次短测试请求（含测试图片），可能产生费用。不会执行工具。"
        }
        TextKey::FallbackModel => "备用模型",
        TextKey::FallbackHint => {
            "纯文本请求临时失败时，只将本次问题发到备用模型，不含历史或记忆，可能额外计费。"
        }
        TextKey::OlderMessages => "加载更早消息",
        TextKey::LatestMessage => "回到最新消息",
        TextKey::OlderRooms => "加载更多会话",
        TextKey::CronMode => "每周或自定义 Cron",
        TextKey::ZoneName => "时区（留空使用本机时区）",
        TextKey::NextThree => "预览后三次（本机时间）",
        TextKey::HookWarning => {
            "仅在本机开启，令牌可提交任务并产生模型费用。请保存一次性显示的请求示例。后台重启自动关闭。"
        }
        TextKey::HookOpen => "开启本机 Webhook",
        TextKey::HookClose => "关闭本机 Webhook",
        TextKey::DiagnoseNow => "工作区自检",
        TextKey::ReadAnswer => "朗读 / 停止",
        TextKey::ImageScope => "图片与本条消息发送给当前视觉模型，不带历史或工具",
        TextKey::Dictation => "听写",
        TextKey::DictateInfo => "系统语音服务可能联网处理音频。识别内容仅加入草稿。",
        TextKey::VoiceUnavailable => "听写不可用，请检查权限或使用系统输入法听写。",
        TextKey::AttachFile => "选择附件",
        TextKey::AttachmentLimit => {
            "支持 PDF（最多 512 页）、DOCX、XLSX、PPTX（各 6 MiB，提取文本）、UTF-8 文档（48 KiB）或 PNG、JPEG（384 KiB）"
        }
        TextKey::StopBranch => "停止该分支",
        TextKey::CliMissing => "需安装 OpenClaw CLI",
        TextKey::NodeMissing => "缺少 Node.js，插件可能无法运行",
        TextKey::CliInstall => "通过 OpenClaw CLI 安装",
        TextKey::NativeInstall => "支持本地安装",
        TextKey::ReviewSteps => {
            "\n整理以上资料，分配两位独立审核者分别检查事实依据和遗漏风险，列出证据、分歧与不确定项，汇总成待人工验收的草稿。"
        }
        TextKey::ReviewTemplate => "使用双人审核模板",
        TextKey::GraphTitle => "依赖关系与验收统计",
        TextKey::HasAdvice => "有经验建议",
        TextKey::NoAdvice => "无经验建议",
        TextKey::ObservedHint => {
            "仅统计当前看板已验收或退回的作业。分组结果受任务难度影响，不能直接归因于学习。"
        }
        TextKey::RemoteSource => "远程来源",
        TextKey::TextOnlyInstall => "无 CLI 时仅支持通过安全检查的单文件技能",
        TextKey::MailPending => "待处理消息",
        TextKey::ConfirmRecipient => "请核对计划绑定的模型和推送渠道，确认恢复投递？",
        TextKey::ConfirmOriginalModels => "请核对主助手和协作者的原模型",
        TextKey::MeshAsk => "调用对方模型",
        TextKey::MeshReview => "请对方审批本机推理",
        TextKey::MeshWeb => "运行对方预设网页步骤",
        TextKey::MeshDraft => "在对方 Mac 新建草稿",
        TextKey::MeshChat => "分享对话摘录",
        TextKey::MeshMemory => "分享记忆",
        TextKey::MeshSkill => "分享文本技能",
        TextKey::MeshExperience => "分享已验证流程",
        TextKey::MeshHint => {
            "模型问答最多选择 4 台设备。接收方可预览并拒绝。记忆和技能不携带工具授权。"
        }
        TextKey::MeshImage => "附加图片（PNG 或 JPEG，最大 384 KiB）",
        TextKey::MeshImageError => "请选择 384 KiB 以内的 PNG 或 JPEG 图片",
        TextKey::MeshPick => "从本机选择内容",
        TextKey::MeshInbox => "互联记录",
        TextKey::MeshEmpty => "发送的任务、收到的内容和审批结果将显示在这里。",
        TextKey::MeshSent => "发往",
        TextKey::MeshFrom => "来自",
        TextKey::MeshWaiting => "待审批",
        TextKey::MeshPending => "待同步",
        TextKey::MeshSaved => "已同步",
        TextKey::MeshApproved => "已批准",
        TextKey::MeshDenied => "已拒绝",
        TextKey::MeshReviewImport => "审核并导入",
        TextKey::MeshContinue => "加入对话草稿",
        TextKey::MeshDelete => "清理记录",
        TextKey::MeshDrop => "清除图片",
        TextKey::MeshSelect => "选择接收设备",
        TextKey::MeshAccept => "批准并回传结果",
        TextKey::MeshRemote => "对方批准后将使用你当前选择的模型执行，结果会返回审批设备。",
        TextKey::MeshApproveHint => {
            "确认完整内容和当前智能体后再批准。模型可能在云端。执行结果将发送给该设备。"
        }
        TextKey::MeshOwner => "交由发起设备的模型执行。",
        TextKey::MeshMerge => "汇总多端回答",
        TextKey::MeshCombine => "请比较下列不同设备返回的回答，核实分歧并汇总。",
        TextKey::MeshPhoto => "图片预览",
        TextKey::MeshLabel => "标题（可选）",
        TextKey::MeshNotifyHint => {
            "提醒不含正文。配置推送服务后，手机会向该服务登记系统令牌和已配对设备 ID。打开应用后同步内容。"
        }
        TextKey::MeshStopHint => "将中断执行中的设备任务，未发送的记录将保留至下次开启。",
        TextKey::MeshReset => "撤销计划",
        TextKey::MeshRelayHint => {
            "填入可信中继节点的完整地址，或留空仅使用直连。保存时会重新连接。"
        }
        TextKey::MeshWork => "任务类型",
        TextKey::MeshDelay => "延迟发送（分钟）",
        TextKey::Enterprise => "企业 Webhook",
        TextKey::EnterpriseHint => {
            "仅发送勾选推送的任务结果。支持企业微信群机器人、Slack 和自定义 HTTPS 接口。"
        }
        TextKey::CalendarMode => "执行频率",
        TextKey::CalendarInterval => "按间隔或仅一次",
        TextKey::CalendarDaily => "每天",
        TextKey::CalendarWeekdays => "周一至周五",
        TextKey::CalendarTime => "本地执行时间",
        TextKey::InvalidRunTime => "计划时间无效",
        TextKey::MeshShowCode => "显示配对码",
        TextKey::MeshHideCode => "收起配对码",
        TextKey::MeshCodeHint => "用另一台手机的羲和扫码。请在两端分别确认配对。",
        TextKey::MeshLocalOnly => "回环地址仅供本机使用，无法扫码配对。",
        TextKey::MeshScan => "扫码添加设备",
        TextKey::MeshScanHint => "将另一台设备的配对码对准取景框",
        TextKey::MeshCancelScan => "取消扫码",
        TextKey::MeshPermission => "相机不可用。请检查相机权限，或手动粘贴设备地址。",
        TextKey::MeshInvalidCode => "配对码无效，请扫描其他羲和设备的配对码。",
        TextKey::MeshVerify => "请与另一台设备核对以下设备 ID，再确认配对。",
        TextKey::MeshIntro => "在手机和电脑之间分享对话、调用模型、审批任务。",
        TextKey::MeshPrivate => "仅与已配对的设备互联。你可以随时移除设备。",
        TextKey::MeshPairTitle => "添加设备",
        TextKey::MeshLan => "局域网 · mDNS",
        TextKey::MeshCircuit => "中继",
        TextKey::MeshPaths => "备用连接地址（可选）",
        TextKey::MeshPathsHelp => {
            "同一设备的完整地址，每行一个，最多 5 个。优先使用 mDNS 发现的局域网连接，离开局域网后优先尝试远端 QUIC，再尝试 TCP 和中继。跨网需要可达的地址。"
        }
        TextKey::MeshEditPeer => "编辑连接",
        TextKey::MeshMismatch => "备用地址必须属于同一设备",
        TextKey::MeshAddressLimit => "最多添加 5 个备用地址",
        // shell
        TextKey::SidebarSettings => "导航设置",
        TextKey::SidebarWidth => "调整侧栏宽度",
        TextKey::ResetSidebarWidth => "恢复默认宽度",
        TextKey::ShowChatTime => "显示会话时间",
        TextKey::Yesterday => "昨天",
        TextKey::PastWeek => "过去 7 天",
        TextKey::OlderChats => "更早",
        TextKey::UndatedChats => "历史会话",
        TextKey::PinnedChats => "已置顶",
        TextKey::ChatActions => "会话操作",
        TextKey::PinChat => "置顶会话",
        TextKey::UnpinChat => "取消置顶",
        TextKey::RenameChat => "重命名",
        TextKey::ChatName => "会话名称",
        TextKey::ChatMatches => "搜索结果",
        TextKey::CollapseSidebar => "收起侧栏",
        TextKey::NewChat => "新对话",
        TextKey::MainNavigation => "主导航",
        TextKey::RecentChats => "最近会话",
        TextKey::SearchChats => "搜索会话",
        TextKey::CloseSearch => "关闭搜索",
        TextKey::NoChats => "暂无会话",
        TextKey::NoChatsFound => "未找到会话",
        TextKey::DeleteChat => "删除会话",
        TextKey::LocalWorkspace => "本机环境",
        TextKey::CheckAppUpdate => "检查应用更新",
        TextKey::CheckingAppUpdate => "正在检查新版本…",
        TextKey::AppUpToDate => "已是最新版本。",
        TextKey::AppUpdateAvailable => "发现新版本",
        TextKey::AppUpdateCheckFailed => "暂时无法检查更新，请确认网络连接或稍后重试。",
        TextKey::AppUpdatePackagedOnly => "请使用正式安装包进行更新。",
        TextKey::AppUpdateDrafts => {
            "重启会丢失草稿。请先保存文档和视频工程，并发送或清空各会话的草稿和附件。"
        }
        TextKey::AppUpdateBackground => "请先到「任务中心 → 任务看板」关闭后台运行，再安装更新。",
        TextKey::AppUpdateBusy => "请等待对话或模型训练完成，再安装更新。",
        TextKey::AppUpdateNotice => {
            "安装后将重启羲和。请先保存工作并关闭其他羲和窗口。重启后可能需要重新输入凭据。"
        }
        TextKey::InstallAppUpdate => "安装并重启",
        TextKey::DownloadingAppUpdate => "正在下载更新…",
        TextKey::InstallingAppUpdate => "正在验证并安装更新…",
        TextKey::AppUpdateInstallFailed => "更新安装失败，请重新检查更新。",
        TextKey::Models => "模型服务",
        TextKey::ConfigureModels => "配置模型服务",
        TextKey::OpenNavigation => "打开导航",
        TextKey::CurrentAgent => "当前智能体",
        TextKey::NoModelConnected => "未连接模型",
        TextKey::ManageAgents => "管理智能体",
        TextKey::NotReady => "尚未就绪",
        TextKey::EngineReady => "引擎就绪",
        TextKey::Running => "运行中",
        TextKey::ManageCurrentAgentExtensions => "管理当前智能体的技能与插件",
        TextKey::Extensions => "扩展",
        TextKey::SwitchTheme => "切换配色",
        // navigation
        TextKey::Video => "视频制作",
        TextKey::Chat => "对话",
        TextKey::TaskCenter => "任务中心",
        TextKey::Agents => "智能体",
        TextKey::MemoryAndLearning => "记忆与学习",
        TextKey::Marketplace => "扩展市场",
        TextKey::TaskOverview => "任务概览",
        TextKey::TaskBoard => "任务看板",
        TextKey::SearchUrl => "JSON 搜索地址（仅公开信息，自动追加 q 参数）",
        TextKey::SearchTask => "联网搜索 · 已配置的 JSON 服务",
        TextKey::BrowseTask => "执行预设网页步骤",
        TextKey::ImportSource => "导入 PDF、Word、Excel、PPT 或文本",
        TextKey::ExportArtifact => "下载结果",
        TextKey::RemoteScope => "远程作业权限",
        TextKey::TestPush => "发送测试提醒",
        TextKey::PushSent => "网关已响应，请在手机核对。每分钟最多提醒一次。",
        TextKey::WechatQr => "扫码绑定本人的微信 iLink",
        TextKey::WechatPin => "输入微信显示的验证码",
        TextKey::WechatCheck => "检查扫码结果",
        TextKey::WechatReady => "绑定信息已填入，请核对账号并确认连接。",
        TextKey::WechatWait => "等待在微信中确认，稍后再检查。",
        TextKey::MyJobs => "查询最近作业",
        TextKey::CrossNet => "选择可用的跨网地址",
        TextKey::NoCrossNet => "尚无已验证的公网或中继地址。请检查回连结果，或使用 VPN。",
        TextKey::WatchSource => "监控来源（可选）",
        TextKey::WatchKeyword => "变化后必须包含的文字（选填）",
        TextKey::WatchHint => {
            "设置重复间隔或日历。首次读取建立基线，后续匹配变化才执行，不发送原文。event:名称 仅用重复间隔作为冷却时间，开启本机事件入口后用 /trigger 名称 触发，无需关键词。"
        }
        TextKey::ReviewLast => "并行收集 → 最后勾选的协作者复核 → 主助手汇总",
        TextKey::Reviewer => "复核者",
        TextKey::ReviewLastHint => {
            "复核者将收到其他协作者的答复。复核未通过时停止汇总和投递，协作者工具关闭。"
        }
        TextKey::GrowthReport => "查看或刷新成长报告",
        TextKey::Recent20 => "最近 20 次验收",
        TextKey::Earlier20 => "此前 20 次验收",
        TextKey::LocalCheck => "本地验收",
        TextKey::HumanOnly => "仅人工验收",
        TextKey::MatchExactly => "全文一致",
        TextKey::MatchLines => "逐行包含全部关键词或引用",
        TextKey::MatchJson => "JSON 内容一致",
        TextKey::ExpectedCopy => "预期交付内容",
        TextKey::CheckHint => {
            "优先检查 result.md，没有内容时检查答复。标准答案仅留在本机，未通过时需退回。通过后仍需人工验收。"
        }
        TextKey::CheckPassed => "本地验收通过",
        TextKey::CheckFailed => "本地验收未通过，请退回",
        TextKey::PausedCount => "暂停建议",
        TextKey::SuggestionsPaused => "近期有两次带建议的作业被退回，本次暂停工作流建议。",
        TextKey::UnresolvedJobs => "中断、阻塞及挂起",
        TextKey::TooFewSamples => "样本不足 5 次",
        TextKey::GrowthHint => {
            "按当前模型的全部已验收和退回作业统计。样本难度不同，通过率变化不能直接归因于策略。相同授权范围最近 8 条训练记录中有两次带建议的退回，且未连续通过 4 次时暂停建议。"
        }
        TextKey::RunOnResume => "恢复并立即补跑一次",
        TextKey::ChannelsPinned => "消息渠道",
        TextKey::KeepPinned => "切换对话模型后仍使用各自原模型。",
        TextKey::TaskSchedules => "任务计划",
        TextKey::RunHistory => "执行记录",
        TextKey::Profile => "基本信息",
        TextKey::Workspace => "工作空间",
        TextKey::SkillsAndPlugins => "技能与插件",
        TextKey::ToolsAndPermissions => "工具与权限",
        TextKey::Channels => "消息渠道",
        TextKey::Memory => "记忆",
        TextKey::Journal => "每日日志",
        TextKey::LearningHistory => "学习记录",
        TextKey::PendingReview => "待审核",
        TextKey::Evaluation => "效果评测",
        TextKey::PageNavigation => "页面导航",
        TextKey::PendingReviews => "待审核数量",
        // mod
        TextKey::DesktopAppRequired => "请从 Xihe 桌面应用打开工作台",
        // chat
        TextKey::ApprovalTimeoutHint => "仅本次有效，90 秒后自动拒绝。",
        TextKey::Deny => "拒绝",
        TextKey::Allow => "允许",
        TextKey::AllowOnce => "允许一次",
        TextKey::AllowSame => "允许相同操作",
        TextKey::RememberApprovalHint => {
            "本会话内，同一智能体和模型可用不同参数重复执行此工具的同一操作。90 秒未选择将拒绝。"
        }
        TextKey::RememberAgentCreationHint => {
            "本会话内，同一智能体和模型可继续创建智能体，写入它们的配置和文件。此许可不涉及已有智能体。90 秒未选择将拒绝。"
        }
        TextKey::RememberRootHint => {
            "本会话内，同一智能体和模型可在这个根目录下新建、写入和编辑普通文件，无需重复确认。90 秒未选择将拒绝。"
        }
        TextKey::RememberPathHint => {
            "本会话内，同一智能体和模型可对相同路径重复执行此操作。路径变化时会再次询问。90 秒未选择将拒绝。"
        }
        TextKey::RememberScriptHint => {
            "本会话内，同一智能体和模型可重复运行此脚本。脚本内容或技能版本变化时会再次询问。90 秒未选择将拒绝。"
        }
        TextKey::RatedCorrectMatch => "已标记 · 匹配正确",
        TextKey::RatedFalseTrigger => "已标记 · 误触发",
        TextKey::CorrectMatch => "匹配正确",
        TextKey::FalseTrigger => "误触发",
        TextKey::ToolImage => "工具返回的图片",
        TextKey::OpenArtifact => "打开产物",
        TextKey::DownloadArtifact => "下载文件",
        TextKey::ArtifactOpening => "正在打开…",
        TextKey::EditMessage => "重新编辑",
        TextKey::SkillChainLimit => "最多串联 4 个技能",
        TextKey::DirectToolOnly => "直调工具需单独调用",
        TextKey::AddModel => "添加模型",
        TextKey::XiheGreeting => "你好，我是羲和",
        TextKey::Message => "消息",
        TextKey::MessagePlaceholder => "输入消息，或按 / 选择技能",
        TextKey::MessageHistoryPlaceholder => "输入消息，按 / 选择技能，按 ↑ ↓ 翻阅历史输入",
        TextKey::PermissionMode => "对话模式",
        TextKey::ManualHint => "读取和邀请同伴免确认，写入和其他工具调用前询问。",
        TextKey::AcceptEditsHint => "自动接受自身文件的增删改，其他权限不变。",
        TextKey::PlanHint => "只读分析并提出计划，协作者也不能修改文件。",
        TextKey::AutoHint => "自动修改 workspace/ 内的文件。拦截删除、其他写入和需确认的操作。",
        TextKey::ExecutePlan => "按计划执行",
        TextKey::ExecutePlanRequest => {
            "请按上一条回复中的计划执行并报告验证结果。如果看不到完整计划，请先向我确认。"
        }
        TextKey::ChangeAgentModel => "切换当前智能体的默认模型",
        TextKey::ConnectModel => "连接模型",
        TextKey::Skills => "技能",
        TextKey::Stop => "停止",
        TextKey::Send => "发送",
        TextKey::SkillChainHint => "用 + 串联，最多 4 步。每步分别请求模型。",
        TextKey::NoMatchingSkills => "没有匹配的技能",
        TextKey::NoEnabledSkills => "当前智能体还没有启用技能",
        TextKey::ManageSkillsAndPlugins => "管理技能与插件",
        TextKey::PolishText => "写作润色",
        TextKey::PolishTextPrompt => "请帮我润色以下内容，保留原意，让表达更简洁。\n",
        TextKey::ReviewCode => "代码分析",
        TextKey::ReviewCodePrompt => "请检查下面的代码，说明潜在问题并给出修复建议。\n",
        TextKey::Summarize => "总结资料",
        TextKey::SummarizePrompt => "请提炼这份材料的核心结论、关键证据和待确认的问题。\n",
        TextKey::Brainstorm => "头脑风暴",
        TextKey::BrainstormPrompt => "请围绕下面的主题，提出五个不同方向的创意。\n",
        // forms
        TextKey::NewAgent => "新建智能体",
        TextKey::AgentSettingsHint => "配置模型、工作空间和工具权限",
        TextKey::ModelSettingsHint => "管理本机推理和远程模型连接",
        TextKey::ViewAgentDetails => "查看智能体详情",
        TextKey::AddDescription => "添加简介",
        TextKey::LearningPaused => "学习已暂停",
        TextKey::SelfLearning => "自我学习",
        TextKey::EditAgent => "编辑智能体",
        TextKey::DeleteAgent => "删除智能体",
        TextKey::NoModelsConnected => "还没有连接模型",
        TextKey::SupportedModelsHint => {
            "可以添加 OpenAI 兼容服务、Anthropic Messages 或 OpenClaw Gateway。"
        }
        TextKey::FirstModelHint => "第一个模型会自动绑定到已有智能体。",
        TextKey::EnterCredentials => "输入凭据",
        TextKey::Settings => "设置",
        TextKey::ReenterCredentials => "需要重新输入凭据",
        TextKey::Streaming => "流式回复",
        TextKey::FullReplies => "按轮回复",
        TextKey::LocalModelEvolution => "本地模型进化",
        TextKey::EvolutionEnabled => "模型进化 · 已开启",
        TextKey::EvolutionDisabled => "模型进化 · 已关闭",
        TextKey::DeleteModel => "删除模型",
        TextKey::Processing => "处理中…",
        TextKey::Name => "名称",
        TextKey::AgentEnglishName => "英文名（工作空间目录）",
        TextKey::AgentEnglishHint => {
            "例如 product-researcher。留空时自动生成，修改英文名会移动整个工作空间。"
        }
        TextKey::AgentNameExample => "例如，产品研究员",
        TextKey::Avatar => "头像",
        TextKey::Auto => "自动",
        TextKey::Assistant => "助手",
        TextKey::Developer => "开发",
        TextKey::Researcher => "研究",
        TextKey::Writer => "写作",
        TextKey::DefaultModel => "默认模型",
        TextKey::AddModelFirst => "请先添加模型",
        TextKey::AgentMode => "对话与任务场景",
        TextKey::Collaboration => "标准协作",
        TextKey::KnowledgeQa => "知识问答",
        TextKey::IsolatedQa => "独立问答",
        TextKey::CollaborationHint => "按当前绑定使用技能、记忆和已授权工具。",
        TextKey::KnowledgeQaHint => {
            "使用记忆、文本技能和技能资料。关闭外接工具、脚本和协作者工具。"
        }
        TextKey::IsolatedQaHint => {
            "只使用角色和本次问题。关闭历史、个人资料、学习、技能、工具和协作。"
        }
        TextKey::WorkspaceSettingsHint => "在智能体的工作空间里设置身份、人格和工作规则。",
        TextKey::SaveAgent => "保存智能体",
        TextKey::Protocol => "接口协议",
        TextKey::OpenClawConnectionHint => {
            "连接已开启 Chat Completions 的网关。输入 openclaw:智能体ID，使用该网关已配置的插件和技能。"
        }
        TextKey::ServiceUrl => "服务地址",
        TextKey::ModelId => "模型 ID",
        TextKey::ModelIdHint => "填写服务使用的模型名称",
        TextKey::Authentication => "认证方式",
        TextKey::GatewayToken => "Gateway 令牌",
        TextKey::AccessToken => "访问令牌",
        TextKey::ApiKey => "API 密钥",
        TextKey::CredentialsHint => "仅保存在内存中，本机服务可留空",
        TextKey::StreamingHint => "流式回复（使用工具时按轮返回）",
        TextKey::TokenBudget => "上下文与输出预算",
        TextKey::ContextWindow => "上下文窗口（token）",
        TextKey::DefaultContextWindow => "默认 32768",
        TextKey::ReservedOutput => "预留输出（token）",
        TextKey::DefaultReservedOutput => "默认取窗口的 1/4，最多 4096",
        TextKey::TokenBudgetHint => {
            "按服务实际容量填写。窗口紧张时先压缩较早的对话，手动指定的输出预算也会限制生成长度。"
        }
        TextKey::SaveModel => "保存模型",
        TextKey::CorrectionsAndPreferences => "纠正与偏好",
        TextKey::ConfirmAction => "确认操作",
        TextKey::ImportReviewedSamples => "导入审核样本",
        TextKey::ModelEvolution => "模型进化",
        TextKey::ModelSettings => "模型设置",
        TextKey::ConfirmRemoval => "确认移除",
        TextKey::DeleteAgentDataWarning => {
            "对应的模型专属记忆、技能、计划和工具授权也会删除。看板作业和智能体工作空间的 Markdown 文件仍保留在本机。"
        }
        TextKey::DeleteModelTrainingWarning => "该模型的训练样本和适配器也会一并删除。",
        TextKey::BindingSettings => "绑定设置",
        TextKey::RemoveBinding => "移除绑定",
        TextKey::UninstallGlobally => "全局卸载",
        TextKey::SkillsAndVersions => "技能与版本",
        TextKey::CompareVersions => "比较版本",
        TextKey::PublishGlobalSkill => "发布到全局技能库",
        TextKey::ExportSkill => "导出技能",
        TextKey::LocalImport => "本地导入",
        TextKey::LocalExtension => "本地扩展",
        TextKey::ExtensionType => "扩展类型",
        TextKey::SkillManifest => "技能 · SKILL.md",
        TextKey::PluginManifest => "插件 · openclaw.plugin.json",
        TextKey::ExtensionDirectory => "扩展目录",
        TextKey::AbsolutePath => "输入绝对路径",
        TextKey::ImportDirectoryHint => "仅复制指定的扩展目录。请先检查其中是否包含隐私文件。",
        TextKey::Next => "下一步",
        TextKey::PluginSettings => "插件配置",
        TextKey::PluginSettingsHint => {
            "JSON 对象仅用于此智能体。填入 {} 可清空配置。移除绑定、切换版本或停止服务后清除。"
        }
        TextKey::ApplySettings => "应用配置",
        TextKey::ConfirmInstall => "确认安装",
        TextKey::InstallPluginWarning => {
            "插件可能执行本机代码。安装即接受该软件包声明的能力，请仅安装已核对来源的插件。安装后进入全局库，默认未绑定。"
        }
        TextKey::InstallSkillWarning => {
            "技能可能包含第三方指令和文件。安装后进入全局库，仅在你启用后才会向模型提供技能内容。"
        }
        TextKey::TrustAndInstall => "信任并安装",
        TextKey::EnablePlugin => "启用插件",
        TextKey::RegisteredByPlugin => "由插件动态注册",
        TextKey::EnablePluginWarning => {
            "启用后，此智能体可自动调用插件。插件在本机只读沙箱中运行，不能联网、写文件或启动子进程。请只启用可信插件。"
        }
        TextKey::TrustAndEnable => "信任并启用",
        TextKey::Close => "关闭",
        // documents/pages
        TextKey::Identity => "身份",
        TextKey::IdentityNote => "设定智能体的身份和卡片简介。",
        TextKey::IdentityScope => {
            "以「简介：」开头的一行会显示在智能体卡片上。{{name}} 代表当前名称。协作、消息渠道和看板任务也会使用这份身份。"
        }
        TextKey::IdentityExample => "简介：用一句话介绍智能体的职责。",
        TextKey::Personality => "人格",
        TextKey::PersonalityNote => "设定智能体的表达风格、判断原则和行为边界。",
        TextKey::PersonalityScope => {
            "这份人格会用于日常对话、协作、消息渠道和看板任务。请勿写入个人隐私或密钥。"
        }
        TextKey::PersonalityExample => "用简短的中文回答，清楚区分事实和推测。",
        TextKey::WorkingRules => "工作规则",
        TextKey::WorkingRulesNote => "写下职责、工作流程和交付要求。",
        TextKey::WorkingRulesScope => {
            "协作、消息渠道和看板任务也会使用这份规则。可在「智能体 → 工具与权限」中配置工具。"
        }
        TextKey::WorkingRulesExample => "交付之前先验证结果。",
        TextKey::UserPreferences => "用户偏好",
        TextKey::PreferencesNote => "记录你希望的称呼和沟通习惯。",
        TextKey::PreferencesScope => {
            "普通对话和不推送的手动任务会把内容发给当前模型。暂停学习后仍然生效。"
        }
        TextKey::PreferencesExample => "我希望先看到结论。",
        TextKey::LongTermMemory => "长期记忆",
        TextKey::MemoryNote => "只记录适合跨模型共享的事实和决定。",
        TextKey::MemoryScope => "普通对话和不推送的手动任务会把全文发给当前模型。暂停学习时停用。",
        TextKey::MemoryExample => "记录值得长期保留的事实和约定。",
        TextKey::JournalNote => "按日期记录进展、决定和待办事项。",
        TextKey::JournalScope => {
            "最近 14 天的日志会参与普通对话和不推送的手动任务检索。匹配内容会发给当前模型。暂停学习时停用。"
        }
        TextKey::JournalExample => "今天有什么值得记下的事？",
        TextKey::Bootstrap => "首次引导",
        TextKey::BootstrapNote => "下次普通对话成功后自动清空，留空可跳过。",
        TextKey::BootstrapScope => "重新填写即可再次启用。技能命令、协作和定时任务不会触发引导。",
        TextKey::BootstrapExample => "第一次交流时，请询问我希望你承担哪些职责。",
        // documents/editor
        TextKey::PreviousDay => "前一天",
        TextKey::JournalDate => "日志日期",
        TextKey::NextDay => "后一天",
        TextKey::Today => "今天",
        TextKey::OtherDraftDates => "其他日期的草稿",
        TextKey::ExitFocusMode => "退出专注模式 (Esc)",
        TextKey::FocusMode => "专注模式",
        TextKey::CopyFilePath => "复制文件路径",
        TextKey::ViewScope => "查看生效范围",
        TextKey::Scope => "生效范围",
        TextKey::HideDescription => "收起说明",
        TextKey::Edit => "编辑",
        TextKey::Preview => "预览",
        TextKey::OverLimit => "超出限制",
        TextKey::Unsaved => "未保存",
        TextKey::EmptyFile => "空白文件",
        TextKey::Saved => "已保存",
        TextKey::RedoChanges => "恢复修改",
        TextKey::UndoChanges => "撤销修改",
        TextKey::SaveFile => "保存文件",
        TextKey::SaveFileShortcut => "保存当前文件 ⌘ S",
        TextKey::Save => "保存",
        TextKey::FileChangedWarning => "磁盘文件已更改，当前显示你的草稿。",
        TextKey::ViewDiskContent => "查看磁盘内容",
        TextKey::LoadDiskVersion => "载入磁盘版本",
        TextKey::KeepEditingDraft => "继续编辑草稿",
        TextKey::FileContent => "文件内容",
        TextKey::MarkdownPreview => "Markdown 预览",
        // documents/mod
        TextKey::AgentWorkspace => "智能体工作空间",
        TextKey::AllAgents => "智能体列表",
        TextKey::BackToMemory => "返回记忆",
        TextKey::IdentityAndRules => "身份与工作规则",
        TextKey::SharedAcrossModels => "跨模型共享",
        TextKey::WorkspaceFiles => "工作空间文件",
        TextKey::AllFiles => "全部文件",
        TextKey::Reload => "重新读取",
        TextKey::NoAgents => "还没有智能体",
        TextKey::ReadingFile => "正在读取文件…",
        // center/mod
        TextKey::NewTask => "新建任务",
        TextKey::NewJob => "新建作业",
        TextKey::LearningComparison => "学习对照评测",
        TextKey::RetrievalAndSuggestions => "检索与模型建议",
        TextKey::NewPrivateSkill => "新建专属技能",
        TextKey::EditPrivateSkill => "编辑专属技能",
        TextKey::NewModelMemory => "新建模型专属记忆",
        TextKey::EditModelMemory => "编辑模型专属记忆",
        TextKey::DeleteEntry => "删除条目",
        TextKey::DeleteEntryWarning => "此条目和它的修订历史会被删除，已保存的对话不变。",
        TextKey::ConfirmDelete => "确认删除",
        TextKey::ConfigureTools => "配置工具",
        TextKey::ConnectMessagingChannel => "连接消息渠道",
        TextKey::DeleteSchedule => "删除计划",
        TextKey::DeleteScheduleWarning => "删除后不再安排新任务，正在执行的任务和已有会话会保留。",
        TextKey::ChooseAgentModelFirst => "先为当前智能体选择模型",
        TextKey::ConnectModelFirst => "连接模型后即可使用此功能。",
        TextKey::ChooseModel => "选择模型",
        TextKey::Refresh => "刷新",
        TextKey::NoModelSelected => "未选择模型",
        // center/board
        TextKey::BackgroundMode => "后台运行",
        TextKey::BackgroundEnabledHint => {
            "关闭窗口后继续调度，Windows 可从托盘退出。默认仅在本次运行保留凭据，可选用系统凭据库。"
        }
        TextKey::BackgroundDisabledHint => {
            "退出后停止服务。开启后，计划任务和看板可在本机登录期间继续执行。"
        }
        TextKey::DisableBackground => "关闭后台",
        TextKey::EnableBackground => "开启后台",
        TextKey::SharedBoardHint => "同一模型的智能体共用看板。写入或运行命令前需要批准。",
        TextKey::RunHistoryHint => "查看当前智能体和模型的任务会话，以及同一模型下最近的看板作业。",
        TextKey::TaskSchedulesHint => "安排一次或重复执行的任务，也可以邀请其他智能体协作。",
        TextKey::TaskOverviewHint => "汇总所有模型的待办、当前智能体的计划及当前模型的近期作业。",
        TextKey::NoJobs => "还没有作业",
        TextKey::NewJobHint => "粘贴资料，选择执行者。可以在验收后把结果交给下一位智能体。",
        TextKey::NeedsAttention => "待你处理",
        TextKey::QueuedAndRunning => "排队与执行",
        TextKey::FinishedJobs => "已结束作业",
        TextKey::TaskChats => "任务会话",
        TextKey::NoTaskChats => "暂无任务会话",
        TextKey::InProgress => "执行中",
        TextKey::Pending => "待处理",
        TextKey::Scheduled => "已计划",
        TextKey::Finished => "已结束",
        TextKey::Upcoming => "即将执行",
        TextKey::Repeating => "重复",
        TextKey::Once => "单次",
        TextKey::NoUpcomingTasks => "暂无待处理或即将执行的任务",
        TextKey::NewTaskHint => "新建任务可立即执行、定时协作，或在看板上提交需要验收的作业。",
        TextKey::BackgroundActive => "已开启，关闭窗口后继续执行。",
        TextKey::BackgroundInactive => "未开启，退出所有桌面窗口后调度将停止。",
        TextKey::ManageBoard => "管理看板",
        TextKey::AwaitingApproval => "待批准",
        TextKey::AwaitingAcceptance => "待验收",
        TextKey::AwaitingRecovery => "待恢复",
        TextKey::WaitingForDependency => "等待前置任务",
        TextKey::Accepted => "已验收",
        TextKey::Returned => "已退回",
        TextKey::DependencyBlocked => "前置任务受阻",
        TextKey::Cancelled => "已取消",
        TextKey::Interrupted => "已中断",
        TextKey::ApproveOperation => "批准本次操作",
        TextKey::AcceptJob => "通过验收",
        TextKey::ReturnJob => "退回",
        TextKey::ResumeFromCheckpoint => "从检查点继续",
        TextKey::CancelJob => "取消作业",
        TextKey::RunDateCommand => "运行 /bin/date -u",
        TextKey::RunUnameCommand => "运行 /usr/bin/uname -sm",
        TextKey::RunSortCommand => "将资料副本交给 /usr/bin/sort -u 排序去重",
        TextKey::RunLineCountCommand => "将资料副本交给 /usr/bin/wc -l 统计换行",
        TextKey::Reply => "答复",
        TextKey::Reason => "原因",
        TextKey::SystemQuery => "系统查询",
        TextKey::UtcTime => "UTC 时间",
        TextKey::CountNewlines => "统计换行",
        TextKey::SortUnique => "排序去重",
        TextKey::FileCopy => "文件副本",
        TextKey::TaskRole => "任务与工作空间角色设定",
        TextKey::AddFollowUpJob => "添加后续作业",
        TextKey::RetryWithEdits => "重新填写并重试",
        TextKey::ChatTask => "会话任务",
        TextKey::BoardJob => "看板作业",
        TextKey::Assignee => "执行者",
        TextKey::Deliverables => "交付要求",
        TextKey::OptionalSourceCopy => "资料副本（可选）",
        TextKey::Prerequisite => "前置任务",
        TextKey::QueueNow => "立即排队",
        TextKey::ExecutionPermissions => "执行权限",
        TextKey::SourceCopyOnly => "只处理资料副本",
        TextKey::AllowSort => "附加排序去重（sort -u）",
        TextKey::AllowLineCount => "附加统计换行（wc -l）",
        TextKey::AllowSystemQuery => "附加系统查询（uname -sm）",
        TextKey::AllowUtcTime => "附加 UTC 时间（date -u）",
        TextKey::JobExecutionHint => {
            "可读 source.txt，写入 result.md。前置任务通过验收后，其产物或答复会附加到资料中。重试会新建作业，请先核对已有操作。"
        }
        TextKey::SubmitJob => "提交作业",
        // center/tasks
        TextKey::ScheduleScopeHint => {
            "显示此智能体的所有计划。切换聊天模型不改变计划使用的模型。可在任务看板开启后台运行，错过的任务只补一次。"
        }
        TextKey::NoSchedules => "暂无计划",
        TextKey::CollaboratorHint => "选择协作者后，当前智能体会分配子任务并汇总各自的意见。",
        TextKey::SchedulingStoppedSuffix => " · 已停止调度",
        TextKey::DeliverResultsSuffix => " · 推送结果",
        TextKey::ViewChat => "查看会话",
        TextKey::PauseSchedule => "暂停计划",
        TextKey::ResumeWithDelivery => "确认渠道并恢复",
        TextKey::ResumeSchedule => "恢复计划",
        TextKey::Retrying => "重试中",
        TextKey::CollaborationRetryPending => "协作待重试",
        TextKey::FileIssueNameOccupied => "目录名已被占用",
        TextKey::FileIssueRegistered => "智能体目录已登记",
        TextKey::FileIssueInvalidName => "目录名须为小写英文名，以字母开头，可含数字和连字符",
        TextKey::FileIssueDirectoryRequired => "请指定智能体目录并使用 kind=directory",
        TextKey::FileIssueInvalidArguments => "工具参数格式不正确",
        TextKey::FileIssueAlreadyExists => "目标已存在，创建操作不会覆盖原文件",
        TextKey::FileIssueNotFound => "找不到文件或父目录",
        TextKey::FileIssuePermissionDenied => "未获目录访问权限",
        TextKey::FileIssueInvalidPath => "文件路径无效或受保护",
        TextKey::RunFailed => "执行失败",
        TextKey::Completed => "已完成",
        TextKey::ScheduledTask => "计划任务",
        TextKey::ManualTask => "手动任务",
        // center/stats
        TextKey::UninstalledExtension => "已卸载扩展",
        TextKey::RunStatsHint => {
            "当前智能体和模型的会话记录。命中率和误触发率仅统计你标记过的自动匹配。任务成功要求整轮完成且无工具错误，回答反馈按整轮归入各参与技能。"
        }
        TextKey::EmptyStatsHint => "调用后会在这里按版本显示结果。可用 /技能一+技能二 串联任务。",
        TextKey::InvocationCount => "调用次数",
        TextKey::MatchRate => "命中率",
        TextKey::FalseTriggerRate => "误触发率",
        TextKey::TaskSuccessRate => "任务成功率",
        // center/agents
        TextKey::NoServices => "尚未添加服务",
        TextKey::ToolPermissions => "工具权限",
        TextKey::ToolPermissionsHint => "每个智能体和模型单独配置。MCP 可连接本机或远程服务。",
        TextKey::McpServices => "MCP 服务",
        TextKey::Browser => "浏览器",
        TextKey::NoAllowedPages => "尚未指定可访问的页面",
        TextKey::DeviceNodes => "设备节点",
        TextKey::Unauthorized => "未授权",
        TextKey::MacDesktop => "macOS 桌面",
        TextKey::DesktopAuthorized => "已授权打开指定应用与新建草稿",
        TextKey::ChannelScopeHint => {
            "每种渠道可连接一个接收方。可选用系统凭据库恢复。切换聊天模型后原渠道仍使用原模型。"
        }
        TextKey::DisconnectChannel => "断开渠道",
        TextKey::ConnectChannel => "连接渠道",
        TextKey::PrivateChatBotHint => "监听指定用户的私聊并回复，支持推送任务结果。",
        TextKey::WechatIlink => "微信 iLink",
        TextKey::WechatHint => "接收指定用户的私聊并回复。",
        TextKey::FeishuApp => "飞书自建应用",
        TextKey::FeishuChatHint => "在指定会话中读取指定用户的消息并回复。",
        TextKey::FeishuGroupBot => "飞书群机器人",
        TextKey::DeliveryOnlyHint => "只推送已勾选发送结果的任务。",
        TextKey::Disconnected => "未连接",
        TextKey::IsolatedModeSummary => "仅角色和本次问题，关闭本机记忆、工具、学习与协作",
        TextKey::NeverChecked => "无核对时间",
        TextKey::BindingDisabled => "绑定已禁用",
        TextKey::PluginTools => "插件工具",
        TextKey::KnowledgeModeSummary => {
            "仅使用文本技能和已核对的资料，关闭外接工具、脚本和协作者工具"
        }
        TextKey::InteractiveDesktop => "桌面操作 · 仅交互对话",
        TextKey::RestrictedWebTools => "受限网页工具",
        TextKey::Authorized => "已授权",
        TextKey::PerCallApproval => "逐次审批",
        TextKey::NoSkillsOrTools => "尚未绑定技能或工具",
        TextKey::BindingScopeHint => "按已保存的绑定显示。运行时还会检查连接、依赖和本步权限。",
        TextKey::MissingDescription => "还没有简介。可在身份文件中添加。",
        TextKey::EditDescription => "编辑简介",
        TextKey::ModelNotConnected => "尚未连接模型",
        TextKey::ModelDataScopeHint => {
            "每个模型单独保存专属记忆、技能、计划和授权。切换模型后保留工作空间和扩展绑定。"
        }
        TextKey::IsolatedLearningHint => "独立问答不读取或写入学习记录。",
        TextKey::LearningEnabled => "学习已开启，反馈跟随当前智能体。",
        TextKey::PrivateSkill => "专属技能",
        TextKey::PrivateSkillHint => {
            "仅在当前智能体和模型下生效。发布到全局库后，其他智能体可独立绑定。"
        }
        TextKey::SkillPerformance => "技能效果",
        TextKey::WorkspaceSkills => "工作空间技能",
        TextKey::SkillDirectory => "技能目录",
        TextKey::WorkspaceSkillsHint => {
            "每个技能放在独立的子目录里。添加 SKILL.md 后自动启用，停用时会在同目录创建 disabled 文件。"
        }
        TextKey::ExtensionBindings => "市场扩展",
        TextKey::CurrentBindingsOnly => "只看当前绑定",
        TextKey::AddFromInstalled => "从已安装中添加",
        TextKey::BrowseMarketplace => "浏览扩展市场",
        // center/forms
        TextKey::SkillName => "技能名",
        TextKey::MemoryTitle => "记忆标题",
        TextKey::SkillNameExample => "例如 评审报告",
        TextKey::MemoryTitleExample => "例如 项目约定",
        TextKey::SkillInstructions => "适用场景与步骤",
        TextKey::MemoryContent => "记忆内容",
        TextKey::AllowedTools => "允许的工具",
        TextKey::AllowedToolsHint => "工具名以空格分隔，留空只用文本",
        TextKey::SkillUsageHint => {
            "可通过 /技能名 参数 调用，也会按相关性引用。仅可使用已授权的工具。"
        }
        TextKey::PrioritizeMemory => "优先引用这条记忆",
        TextKey::MemoryPrivacyHint => "保存后立即生效。引用的内容会发给当前模型，请勿填写凭据。",
        TextKey::SaveAndEnable => "保存并启用",
        TextKey::TaskContent => "任务内容",
        TextKey::TaskPlaceholder => "描述目标和交付要求",
        TextKey::OptionalCollaborators => "协作者（可选）",
        TextKey::CollaboratorPermissionsHint => {
            "每轮最多分派 32 项任务，同时执行 12 项。协作者使用各自的无人值守文件权限。手动任务未开启推送和顺序复核时，获准的协作者可以继续邀请同伴。顺序复核关闭协作者工具。"
        }
        TextKey::AllowCollaboratorTools => "额外允许协作者调用插件、MCP 和网页工具",
        TextKey::CollaboratorToolsHint => {
            "仅本次使用各自已批准的插件、MCP 与网页。工具结果会交给主助手，不共享聊天、设备或桌面权限。"
        }
        TextKey::ScheduleTask => "定时执行",
        TextKey::InitialDelay => "首次延迟（分钟）",
        TextKey::RepeatInterval => "重复间隔（分钟，0 表示仅一次）",
        TextKey::SchedulePermissionsHint => {
            "计划执行时将使用当前智能体的记忆和已授权工具，桌面操作除外。计划固定使用创建时的模型。"
        }
        TextKey::SaveSchedule => "保存计划",
        TextKey::RunNow => "立即执行",
        TextKey::DeviceAliases => "设备节点（每行一个 SSH 别名）",
        TextKey::DeviceAuthorizationHint => {
            "仅授权已核对主机密钥的设备。允许对话经 SSH 调用节点的状态、只读资料和问答。远端需安装 xihe-node。"
        }
        TextKey::AllowedPages => "浏览器允许访问的页面",
        TextKey::BrowserSteps => "网页步骤（JSON 数组）",
        TextKey::BrowserStepsHint => {
            "支持 read、wait、fill、click。留空读取正文。只允许指定网址的 GET 请求，禁用重定向和其他资源。需要 Chrome 与 ~/.local/share/xihe/browser 下的 Playwright。"
        }
        TextKey::AllowDesktop => "允许桌面操作",
        TextKey::AgentDelegation => "主动邀请其他智能体",
        TextKey::DelegatedTools => "受邀时允许使用外接工具",
        TextKey::DelegatedToolsHint => {
            "在标准协作中被动态邀请时，可使用当前智能体和模型已启用的插件、MCP 和网页。Manual 对话按需审批，其他模式仅开放可自动调用的 MCP 项目。Plan 模式关闭外接工具。"
        }
        TextKey::OutputSchema => "协作者结果 Schema",
        TextKey::OutputSchemaHint => {
            "可选。填写 JSON Schema（Draft 2020-12），每位协作者的结果都会单独校验。最后的复核员仍按 PASS 规则回复。"
        }
        TextKey::InvalidSchemaObject => "结果 Schema 必须是 JSON 对象",
        TextKey::InvalidSchemaRule => "结果 Schema 无效，仅支持文档内引用。请检查",
        TextKey::SchemaNeedsPeer => "设置结果 Schema 需要选择协作者",
        TextKey::BranchLimit => "每轮最多分派 32 项协作任务，含下级委派和追问",
        TextKey::ResultMismatch => "协作者的结果不符合 Schema，未通过规则",
        TextKey::InvalidJsonResult => "协作者未返回有效的 JSON 结果",
        TextKey::DelegationHint => {
            "开启后，该智能体在标准协作中可主动邀请同伴，接到分工时也可继续委派。分派无需确认，协作者使用各自的无人值守文件权限，模型调用可能产生费用。"
        }
        TextKey::ChatFileAccess => "对话和手动任务文件权限",
        TextKey::AskBeforeChanges => "修改前逐次确认",
        TextKey::ChatFileHint => {
            "Manual 对话读取已授权文件时无需确认，写入前会询问。授权全部目录可创建、改名和删除智能体，删除时也会清除相关计划和授权。"
        }
        TextKey::AutomaticAgentWrites => "无人值守文件权限",
        TextKey::OwnAgentFiles => "自己的工作空间",
        TextKey::AllAgentFiles => "全部智能体目录（含创建和删除）",
        TextKey::AutomaticAgentHint => {
            "定时任务、渠道消息、已批准的设备问答和协作子任务使用执行者的文件权限。Manual 对话中的同伴读取已授权文件时无需确认，写入前会询问。仅向可信来源开放。"
        }
        TextKey::BasicFiles => {
            "标准协作默认可在自己的工作空间列出、读取、创建、写入、编辑、删除、移动和搜索文件。读取的内容会发给当前模型。"
        }
        TextKey::FileRoots => "授权外部目录（每行一个）",
        TextKey::FileRootsHint => {
            "填写已有目录的绝对路径或 ~/ 下的路径。授权包含子目录，可读写和删除。无人值守文件权限开启时同样生效。移除路径并保存即可撤销。"
        }
        TextKey::DesktopActionsHint => {
            "仅在手动任务和对话中允许打开计算器、日历、访达、文本编辑，或新建纯文本草稿。保存后模型可直接调用选中的工具。"
        }
        TextKey::SaveToolPermissions => "保存工具权限",
        TextKey::IlinkBotToken => "iLink 机器人令牌",
        TextKey::BotToken => "机器人 Token",
        TextKey::BotWebhook => "机器人 Webhook 地址",
        TextKey::Service => "服务",
        TextKey::WechatUser => "允许的微信用户（…@im.wechat）",
        TextKey::FeishuChatAndSender => "飞书会话与发送者（oc_…:ou_…）",
        TextKey::ChannelBotHint => {
            "只接收连接后指定用户发来的文本，按无人值守文件权限执行并回复到原会话。群内回复对群成员可见。微信推送前需先私聊。"
        }
        TextKey::PrivateChatUserId => "允许的私聊用户 ID",
        TextKey::PrivateChatHint => {
            "指定用户的私聊将发送给当前模型并自动回复。每条消息独立处理，可使用无人值守文件权限。"
        }
        TextKey::TaskDeliveryHint => "只有明确勾选推送的任务才会发送结果。凭据不会写入工作空间。",
        TextKey::AuthorizeConnection => "已核对接收方并授权此连接",
        TextKey::ConfirmConnection => "确认连接",
        TextKey::LocalEmbeddingService => "本机嵌入服务（端口/模型）",
        TextKey::EmbeddingServiceHint => {
            "填写后将问题和候选内容发送至本机指定端口的 /v1/embeddings。留空或服务超时时使用关键词与字符匹配。"
        }
        TextKey::SearchOtherChats => "检索同一智能体和模型的其他会话",
        TextKey::HistoryRetrievalHint => {
            "最多从 64 条历史问答选取片段，与记忆合计引用 5 条。引用内容会发送给当前模型。"
        }
        TextKey::EnableToolSuggestions => "启用本地 LoRA 工具建议",
        TextKey::ToolSuggestionsHint => {
            "需要在模型进化中训练并通过评测。适配器只建议已授权的工具和参数，当前模型会收到建议并决定是否调用。"
        }
        TextKey::SaveRetrievalSettings => "保存检索设置",
        TextKey::CheckEvaluationFields => "请检查每行的 question、answer 字段",
        TextKey::EvaluationQuestions => "评测题（每行一个 JSON，最多 8 题）",
        TextKey::EvaluationHint => {
            "每题向当前模型发两次请求，比较仅用工作空间角色设定和加入学习提示、相关记忆与技能后的答案。可能产生费用。标准答案只在本机比对。可选 rule 字段使用 exact 全文一致、contains 逐行包含或 json 内容一致，不执行本机工具、不记录学习。"
        }
        TextKey::Evaluating => "正在评测…",
        TextKey::StartEvaluation => "开始对照评测",
        // center/knowledge
        TextKey::FrequentPrivateMemory => "专属记忆 · 常用",
        TextKey::PrivateMemory => "专属记忆",
        TextKey::DisabledSuffix => " · 已停用",
        TextKey::ViewPreviousVersion => "查看上一版",
        TextKey::TextOnly => "仅文本",
        TextKey::ApproveDraft => "确认采用",
        TextKey::DiscardDraft => "舍弃草稿",
        TextKey::EditDraft => "编辑草稿",
        TextKey::Disable => "停用",
        TextKey::Enable => "启用",
        TextKey::CopyToSharedMemory => "复制到共享记忆",
        TextKey::PublishGlobally => "发布到全局库",
        TextKey::RestorePreviousVersion => "恢复上一版",
        TextKey::Delete => "删除",
        TextKey::SharedMemory => "共享记忆",
        TextKey::SharedMemoryHint => "当前智能体切换模型后，仍可使用长期记忆和每日日志。",
        TextKey::ModelMemory => "模型专属记忆",
        TextKey::ModelMemoryHint => "仅在当前智能体使用所选模型时引用。可将条目复制到共享记忆。",
        TextKey::ReviewDrafts => "审核草稿",
        TextKey::FeedbackReview => "反馈复盘",
        TextKey::LearningPausedHint => "当前智能体已暂停学习，也暂停引用记忆和技能。",
        TextKey::FeedbackReviewHint => {
            "开启后，好评和技能纠错会交给当前模型复盘。新记忆和技能修订经你审核后生效。"
        }
        TextKey::DisableFeedbackReview => "关闭复盘",
        TextKey::EnableFeedbackReview => "开启复盘",
        TextKey::KeywordSearch => "关键词与字符匹配",
        TextKey::SemanticSearch => "关键词与本地语义检索",
        TextKey::SearchHistorySuffix => "，检索历史问答",
        TextKey::ToolSuggestionsSuffix => "，使用工具建议",
        TextKey::ConfigureRetrieval => "配置检索",
        TextKey::Comparison => "对照评测",
        TextKey::SearchPrivateSkills => "搜索专属技能",
        TextKey::NoPrivateSkills => "还没有专属技能",
        TextKey::SearchDrafts => "搜索记忆和技能草稿",
        TextKey::NoPendingDrafts => "暂无待审核的草稿",
        TextKey::SearchModelMemory => "搜索模型专属记忆",
        TextKey::NoModelMemory => "还没有模型专属记忆",
        TextKey::NewSkill => "新技能",
        TextKey::NewMemory => "新记忆",
        TextKey::NoMatchingEntries => "没有匹配的条目",
        // center/mcp
        TextKey::NotTested => "尚未测试",
        TextKey::Connecting => "正在连接…",
        TextKey::DefinitionsChangedSuffix => "，定义已变化，请重新勾选",
        TextKey::BrowserApprovalPending => "请在系统浏览器完成授权，等待时间最多 3 分钟",
        TextKey::AuthorizationSucceeded => "授权成功，请测试连接",
        TextKey::TemporaryCredentialsCleared => "临时凭据已清除，请重新导入或授权",
        TextKey::Resources => "资源",
        TextKey::Templates => "模板",
        TextKey::Tools => "工具",
        TextKey::AutomaticCall => "自动调用",
        TextKey::Enabled => "已启用",
        TextKey::TrustCommandWarning => {
            "信任此命令。发现时就会以本机用户权限运行，可联网、读写文件和启动进程。"
        }
        TextKey::BrowserAuthorization => "浏览器授权",
        TextKey::DiscoverTools => "发现工具",
        TextKey::Reconnect => "重新连接",
        TextKey::ClearTemporaryCredentials => "清除临时凭据",
        TextKey::Remove => "移除",
        TextKey::ServiceLimit => "每组最多 8 个服务",
        TextKey::DuplicateService => "名称重复，请先移除同名服务再添加",
        TextKey::ServiceSelectionHint => {
            "每个服务最多选择 20 项。默认每次询问，勾选自动调用后，计划任务和获授权的协作者也能使用。保存后对新请求生效。"
        }
        TextKey::AddService => "添加服务",
        TextKey::NodeSandbox => "本机 Node.js · 只读沙箱",
        TextKey::RemoteStreamableHttp => "远程 Streamable HTTP",
        TextKey::ImportMcpServers => "导入 mcpServers JSON",
        TextKey::ServiceName => "服务名称",
        TextKey::ServiceNameExample => "例如 docs",
        TextKey::McpEntry => "MCP 服务入口",
        TextKey::ServerPathExample => "/独立目录/server.mjs",
        TextKey::ServerDirectoryHint => "服务可读取入口所在目录，请使用独立目录。",
        TextKey::LocalHttpHint => "本机允许回环 HTTP。需要凭据或 OAuth 时请导入 JSON。",
        TextKey::ServiceConfiguration => "服务配置",
        TextKey::McpConfigurationHint => {
            "支持 command、args、env、url、headers。OAuth 使用 clientId、scope 和 port。仅 env 和 headers 保存在内存，请勿把密钥写进命令或参数。"
        }
        TextKey::ImportConfiguration => "导入配置",
        // Built-in packages only. User-installed extensions keep their own metadata.
        TextKey::WorldClock => "世界时钟",
        TextKey::WorldClockSummary => "查询本地和全球时区的日期与时间。",
        TextKey::WorldClockDescription => "让智能体查询本地时间和全球城市时区。",
        TextKey::MeetingMinutes => "会议纪要",
        TextKey::MeetingMinutesDescription => "将会议记录整理成决定、待办与负责人，保留未决问题。",
        TextKey::ProposalReview => "方案评审",
        TextKey::ProposalReviewSummary => "检查方案中的前提、风险和遗漏，给出修改意见。",
        TextKey::ProposalReviewDescription => {
            "检查方案和上线计划中的前提、风险、漏洞和遗漏，按影响给出可执行的修改意见。"
        }
        TextKey::Local => "本机",
        // market
        TextKey::Plugin => "插件",
        TextKey::BoundVersionUnavailable => "绑定的版本不可用",
        TextKey::Unbound => "未绑定",
        TextKey::Disabled => "已停用",
        TextKey::OffMarker => "（已关闭）",
        TextKey::NoManualCommand => "（无手动命令）",
        TextKey::NonDefaultVersionSuffix => " · 非默认版本",
        TextKey::AddBinding => "添加绑定",
        TextKey::GatewayRequired => "此内置插件依赖 OpenClaw 运行时，请通过网关使用",
        TextKey::GatewayBuiltin => "网关内置",
        TextKey::Installed => "已安装",
        TextKey::Install => "安装",
        TextKey::NoInstalledMatches => "没有匹配的已安装扩展",
        TextKey::Search => "搜索",
        TextKey::SearchExtensions => "搜索扩展",
        TextKey::SearchInstalledExtensions => "搜索已安装扩展",
        TextKey::SearchCatalog => "搜索 ClawHub 和本机扩展",
        TextKey::All => "全部",
        TextKey::SortByName => "按名称",
        TextKey::SortRecommended => "推荐排序",
        TextKey::CurrentBindings => "当前绑定",
        TextKey::GlobalSkillLibrary => "全局技能库",
        TextKey::ViewGlobalSkillLibrary => "查看全局技能库",
        TextKey::ReadingExtensions => "正在读取扩展…",
        TextKey::BackToLocal => "返回本机",
        TextKey::SearchClawHub => "搜索 ClawHub",
        TextKey::BrowseClawHub => "浏览 ClawHub",
        TextKey::ClawHubCliRequired => {
            "无 OpenClaw CLI 时仅可直接获取已通过安全检查的单文件 SKILL.md。"
        }
        TextKey::LoadingClawHub => "正在加载 ClawHub…",
        TextKey::Retry => "重试",
        TextKey::LoadMore => "加载更多",
        TextKey::LoadMoreClawHub => "加载更多 ClawHub 扩展",
        TextKey::SearchLimit => "已达到搜索上限，试试更具体的关键词。",
        TextKey::NoLocalMatches => "本机暂无匹配结果，按回车搜索 ClawHub。",
        TextKey::NoMatches => "暂无匹配结果",
        TextKey::AllResultsShown => "已显示全部结果",
        // skills
        TextKey::LocalSnapshot => "本机快照",
        TextKey::ManualCall => "手动调用",
        TextKey::AutoMatch => "可自动匹配",
        TextKey::NoSlashCommandSuffix => " · 不提供斜杠命令",
        TextKey::ExtensionRemoved => "扩展已移除",
        TextKey::PrivateSkillSnapshot => "专属技能快照 · 在原条目上重新发布可更新全局版本",
        TextKey::ScriptApprovalHint => {
            "仅在交互对话中显式调用。批准后在系统沙箱中执行，不自动安装依赖。"
        }
        TextKey::CheckUpdatesHint => {
            "检查更新会从原来源获取副本。多文件扩展使用本机 OpenClaw CLI，确认前保留当前版本。"
        }
        TextKey::Checking => "检查中…",
        TextKey::CheckUpdates => "检查更新",
        TextKey::RecheckDependencies => "重新检查依赖",
        TextKey::RollbackVersion => "回滚版本",
        TextKey::VersionChanges => "版本变化",
        TextKey::UpToDate => "当前已是最新版本",
        TextKey::AddedSkill => "新增技能",
        TextKey::GlobalVersionHint => {
            "仅更改全局默认版本。已有绑定继续使用原版本和配置，可在各智能体的绑定设置中单独切换。"
        }
        TextKey::ConfirmRollback => "确认回滚",
        TextKey::ConfirmUpdate => "确认更新",
        TextKey::BackToDetails => "返回详情",
        TextKey::EntryRemoved => "条目已移除",
        TextKey::PublishSkillHint => {
            "将以上内容复制到本机全局库，其他智能体可独立绑定。不会复制草稿、反馈、历史或授权。再次发布会更新默认版本，已有绑定保持原版本。原智能体仍保留这项专属技能，同一智能体只能启用一个同名技能。"
        }
        TextKey::ConfirmPublish => "确认发布",
        TextKey::NewDirectoryPath => "新目录的绝对路径",
        TextKey::ExportSkillHint => {
            "会创建新目录并写入 SKILL.md。扩展技能同时导出随附的公开文件和脚本，专属技能仅导出已发布的版本。可从扩展市场的本地导入重新安装。"
        }
        TextKey::ConfirmExport => "确认导出",
        TextKey::AllowSkill => "允许使用此技能",
        TextKey::ManualOnly => "仅手动调用",
        TextKey::AllowReferenceFiles => "允许读取附带参考文件",
        TextKey::SkillToolPermissions => "允许调用的工具（脚本仍需批准）",
        TextKey::PublicOptionsHint => "公开选项会保存在本机并随技能发送给模型，请勿填写密钥。",
        TextKey::AdditionalInstructions => "补充说明",
        TextKey::AgentInstructionsHint => "仅用于此智能体，限 4 KB，请勿填写密钥",
        TextKey::GlobalDefaultPrefix => "全局默认 · ",
        TextKey::BoundVersion => "绑定版本",
        TextKey::BindingVersionHint => {
            "只影响此智能体。新绑定和切换后的版本默认停用。切换版本会重置权限与说明，并清空此插件的会话配置。"
        }
        TextKey::PluginToolPermissions => "插件工具权限",
        TextKey::DynamicToolsHint => "首次启用后可管理动态注册的工具",
        TextKey::SaveBinding => "保存绑定",
        TextKey::NoAgentBindings => "暂无智能体绑定。",
        TextKey::ConfirmUninstall => "确认全局卸载",
        TextKey::ConfirmUnbind => "确认移除绑定",
        // trajectory
        TextKey::Collaborating => "协作中",
        TextKey::ViewCollaboratorFeedback => "查看协作意见",
        TextKey::CollaborationFailed => "协作失败",
        TextKey::AwaitingConfirmation => "等待确认",
        TextKey::Succeeded => "成功",
        TextKey::Skipped => "已跳过",
        TextKey::AutomaticallyBlocked => "已自动拦截，未执行",
        TextKey::DeniedNotRun => "已拒绝，未执行",
        TextKey::ApprovalUnavailable => "无法审批，未执行",
        TextKey::ConnectionExpiredNotSent => "连接失效，未发送",
        TextKey::ApprovalTimedOut => "审批超时，未执行",
        TextKey::ApprovalCancelled => "审批取消，未执行",
        TextKey::VerifyInterruptedRun => "已中断，请核实执行结果",
        TextKey::Model => "模型",
        TextKey::Context => "上下文",
        TextKey::Request => "请求",
        TextKey::ContextLimitExceeded => "窗口超限",
        TextKey::ReducingContext => "服务拒绝请求，尝试缩减上下文",
        TextKey::Response => "响应",
        TextKey::UsageUnavailable => "已收到，服务未报告用量",
        TextKey::StrategyHint => "策略提示",
        TextKey::ReusedApproval => "已自动复用授权",
        TextKey::Approval => "审批",
        TextKey::NotApproved => "未批准",
        TextKey::ReadOnlyWorkflow => "只读流程",
        TextKey::ReusedFeedback => "沿用已完成意见",
        TextKey::Collaborator => "协作者",
        TextKey::Done => "完成",
        TextKey::UserFeedback => "用户反馈",
        TextKey::Baseline => "基线",
        TextKey::CandidateCreated => "产生候选，等待新任务验证",
        TextKey::CandidateWithdrawn => "候选已撤下",
        TextKey::StrategyChanged => "策略变化",
        TextKey::CurrentRun => "本次执行",
        TextKey::RetryCollaborationHint => "仅重试未完成的协作并汇总",
        // learning
        TextKey::Helpful => "有帮助",
        TextKey::Unhelpful => "没帮助",
        TextKey::CheckToolArguments => "检查工具参数",
        TextKey::VerifyAnswer => "核实回答结果",
        TextKey::AvoidDeniedRetries => "避免重试被拒的调用",
        TextKey::AnswerBriefly => "简洁回答",
        TextKey::ExplainSteps => "解释步骤",
        TextKey::ResetStyle => "恢复默认风格",
        TextKey::AddedToTrainingSet => "已加入训练集",
        TextKey::AddToTrainingSet => "加入训练集",
        TextKey::FeedbackHint => "每条回答只能反馈一次。选择后会应用到这个智能体的后续对话。",
        TextKey::CorrectAnswer => "纠正这次回答",
        TextKey::AdjustStyleOnly => "只调整回答风格",
        TextKey::Incomplete => "未完成",
        TextKey::TextReply => "文本回答",
        TextKey::Unrated => "未反馈",
        TextKey::ReusedSuffix => " · 已复用",
        TextKey::NoSamples => "暂无样本",
        TextKey::DefaultStyle => "默认风格",
        TextKey::ResumeLearning => "恢复学习",
        TextKey::PauseLearning => "暂停学习",
        TextKey::PausedLearningHint => {
            "学习已暂停。已保存的经验会保留，期间的对话不读取或新增经验。"
        }
        TextKey::LearningScopeHint => {
            "在此智能体的各个会话和模型间沿用反馈。学习记录保存在本机，最多保留最近 64 次任务。"
        }
        TextKey::RecentTasks => "近期任务",
        TextKey::WorkflowReuse => "流程复用",
        TextKey::LearningComparisonTitle => "学习效果对比",
        TextKey::ComparisonHint => {
            "统计近期工具任务。有效好评只计已评价且无错完成的好评，忽略风格偏好。两组任务难度可能不同。"
        }
        TextKey::ReplyStyle => "回答风格",
        TextKey::ActiveWorkflow => "生效流程",
        TextKey::None => "暂无",
        TextKey::PendingValidation => "待验证",
        TextKey::RolledBack => "已回滚",
        TextKey::RecentHistory => "近期记录",
        TextKey::NoLearningHistory => "还没有学习记录。对话完成后，可在回答下方评价或设置偏好。",
        TextKey::RollbackWorkflow => "回滚流程",
        TextKey::ClearLearningHistory => "清除学习记录",
        TextKey::ClearLearningWarning => {
            "清除该智能体的全部经验、反馈、偏好和工具流程？聊天记录、专属记忆和技能会保留，旧回答将无法再次反馈。此操作不可撤销。"
        }
        TextKey::ConfirmClear => "确认清除",
        TextKey::RollbackWorkflowWarning => {
            "回滚当前工具流程？后续任务将使用上一个已验证的版本。没有更早版本时，将停止推荐流程。"
        }
        // evolution
        TextKey::On => "已开启",
        TextKey::Off => "已关闭",
        TextKey::EvolutionHint => {
            "用你授权的问答微调当前模型，只训练 LoRA 适配器。原始权重保持不变。"
        }
        TextKey::GlimmerPackageFound => "已找到 Glimmer 推理包（.pte）",
        TextKey::GlimmerWeightsRequired => "需要 Glimmer 1.5 的训练权重",
        TextKey::InferenceWeightsHint => {
            "推理包只能用于对话。请提供同版本的 BF16 权重（约 59.6 GB）。智能体的经验学习不受影响。"
        }
        TextKey::PrepareWeights => "如何准备权重",
        TextKey::DownloadWeightsHint => {
            "在终端使用 Hugging Face CLI 下载，完成后重新打开此面板，或粘贴已有目录。"
        }
        TextKey::CachedWeightsHint => "已找到本机缓存的模型目录，请核对权重版本。",
        TextKey::WeightsDirectoryHint => {
            "请填写与模型 ID 对应的 Hugging Face 目录，需包含配置、分词器和 safetensors 权重。"
        }
        TextKey::ModelWeightsDirectory => "当前模型权重目录",
        TextKey::WeightsPathPlaceholder => "输入本机 safetensors 目录的绝对路径",
        TextKey::UseAppleGpu => "使用 Apple GPU（MPS），取消勾选则使用 CPU",
        TextKey::EnableEvolutionHint => {
            "开启后需单独授权样本并手动启动训练。评测通过后将分批试用。工具建议需在「记忆与学习 → 效果评测」另行开启。"
        }
        TextKey::CheckingTrainingEnvironment => "检查环境和模型…",
        TextKey::EnableEvolution => "开启模型进化",
        TextKey::ClearEvolutionData => "清除进化数据",
        TextKey::Published => "已发布",
        TextKey::CanaryPercentage => "灰度试用 · 5% 会话",
        TextKey::RevertedToOriginal => "已回退到原服务",
        TextKey::OriginalModelService => "原模型服务",
        TextKey::WaitingForStatus => "等待读取状态",
        TextKey::FailedValidation => "未通过",
        TextKey::Canary => "灰度试用",
        TextKey::Unpublished => "未发布",
        TextKey::TrainingRequirements => {
            "手动加入已获好评的问答，或导入独立审核样本。每轮至少需 100 条新增训练样本和 20 条独立评测样本。"
        }
        TextKey::TotalTrainingSamples => "训练总数",
        TextKey::NewTrainingSamples => "本轮新增",
        TextKey::IndependentEvaluation => "独立评测",
        TextKey::TrainingMethod => "训练方式",
        TextKey::CurrentModelLora => "当前模型 · LoRA 微调",
        TextKey::TrainingInstructions => "训练指令",
        TextKey::CurrentService => "当前服务",
        TextKey::AdapterVersion => "适配器版本",
        TextKey::RoundValidation => "本轮验证",
        TextKey::LatestTraining => "最近一次训练",
        TextKey::ReleaseCriteria => {
            "只为无工具的对话试用适配器。连续 20 条有效评价中至少 18 条获认可才会发布，否则自动回滚。"
        }
        TextKey::ImportSamples => "导入样本",
        TextKey::TrainingAndEvaluating => "训练与评测中…",
        TextKey::StartTraining => "开始训练",
        TextKey::RefreshStatus => "刷新状态",
        TextKey::RollbackModel => "回滚模型",
        TextKey::DisableEvolution => "关闭进化",
        TextKey::ImportSamplesHint => {
            "粘贴已脱敏的独立标准问答，每行一个 JSON 对象，最多 4 MB。按问题固定划分约 20% 用于独立评测。请勿粘贴聊天记录。"
        }
        TextKey::ToolSampleHint => {
            "工具示例可用以下格式，参数需脱敏。训练完成后在「记忆与学习 → 效果评测」开启调用建议。"
        }
        TextKey::ReviewedSamples => "审核样本（JSONL）",
        TextKey::ReviewAuthorization => "已核对内容正确，且有权用于训练和评测",
        TextKey::ConfirmImport => "确认导入",
        TextKey::TrainingConsentHint => {
            "确认这条问答内容正确且可用于训练？系统会遮盖部分常见敏感信息，请先人工核对。提交后会单独保存在本机，删除会话不会删除样本。"
        }
        TextKey::AuthorizeTraining => "授权加入训练集",
        TextKey::DisableEvolutionHint => {
            "关闭后立即停止本地训练，所有新对话恢复使用原模型服务。样本和版本会保留。"
        }
        TextKey::ConfirmDisable => "确认关闭",
        TextKey::ClearEvolutionWarning => {
            "永久删除此连接的训练集、评测集和适配器版本？原模型文件和对话会保留。"
        }
        TextKey::ConfirmClearEvolution => "确认清除",
        TextKey::RollbackModelHint => "将此连接回滚到上一版本。若无上一版本，将使用原模型服务。",
        TextKey::TrainModelHint => {
            "将在本机加载当前模型，使用授权样本训练并评测 LoRA 适配器。评测通过后，5% 的适用会话将进入灰度试用，包含已开启的工具建议。"
        }
        TextKey::ConfirmTraining => "确认训练",
        TextKey::GenerateTrainingInstructions => "由本机训练 Agent 生成训练指令",
        TextKey::TrainingInstructionsHint => {
            "当前模型根据结构、设备、已有适配器和样本数量选择训练层、秩与学习率。生成时不发送样本。指令通过检查和合成数据试跑后才开始训练。"
        }
        TextKey::FixedTrainingParameters => "使用固定参数训练，不请求模型生成指令。",
        TextKey::GeneratingInstructions => "正在生成并校验指令…",
        // common
        TextKey::ListSeparator => "、",
        TextKey::EmptyMarkdown => "还没有内容，切换到编辑即可开始书写。",
        TextKey::XiheAssistant => "羲和助手",
        TextKey::SwitchLanguage => "切换语言",
        TextKey::EvaluationExample => {
            "{\"question\":\"预发布环境的标记颜色？\",\"answer\":\"蓝色\"}"
        }
        TextKey::ToolCallExample => {
            "{\"question\":\"东京时间\",\"tools\":[\"world_clock\"],\"tool_call\":{\"name\":\"world_clock\",\"arguments\":{\"zone\":\"Asia/Tokyo\"}}}"
        }
        TextKey::ReferenceAnswerExample => "{\"question\":\"问题\",\"answer\":\"标准答案\"}",
        TextKey::LanguageName => "中文",
        TextKey::MeetingMinutesSummary => "整理决策、待办和负责人，保留未决问题。",
        // Host · runtime/model
        TextKey::InvalidContextWindow => {
            "上下文窗口应为 1024 到 4194304 个 token，至少为输入留出 256 个 token"
        }
        TextKey::FullServiceUrlRequired => "请填写完整服务地址",
        TextKey::InvalidModelConnection => {
            "请填写模型 ID 和 HTTPS 服务地址，本机可用 HTTP。地址填写到 /v1，不含凭据和接口名。"
        }
        TextKey::CheckAnthropicSettings => "请检查 Anthropic 配置",
        TextKey::CheckOpenAiSettings => "请检查 OpenAI 兼容配置",
        TextKey::ServiceAccessDenied => "服务拒绝访问，请检查密钥和认证方式",
        TextKey::RateLimited => "请求过多，请稍后重试",
        TextKey::ModelEndpointNotFound => "找不到服务路径或模型 ID",
        TextKey::ModelRequestRejected => "模型拒绝请求，请检查工具支持和上下文长度",
        TextKey::ModelTimeout => "模型响应超时",
        TextKey::IncompatibleModelResponse => "模型响应格式不兼容，请检查协议和流式设置",
        TextKey::ModelConnectionFailed => "无法连接模型，请检查服务地址和网络",
        // Host · runtime/mod
        TextKey::ModelOutputTruncated => "模型输出达到长度上限，回复已截断",
        TextKey::ModelResponseFiltered => "模型服务过滤了本次回复",
        TextKey::ModelGenerationStopped => "模型服务中止了本次生成",
        TextKey::IncompleteToolCall => "模型未返回完整的工具调用",
        TextKey::ReasoningLimit => "本轮推理已达上限",
        TextKey::EmbeddingFallback => "向量服务不可用，已改用本地检索",
        TextKey::DirectToolFailed => "直调工具执行失败",
        TextKey::ToolOutputLimit => "工具输出超过 96 KB",
        TextKey::UnexpectedToolCall => "纯文本对话收到意外的工具调用",
        TextKey::CheckStreamingSettings => "模型没有返回文本，请检查流式设置",
        TextKey::EmptyModelReply => "模型没有返回文本",
        TextKey::IntermediateResultLimit => "中间结果超过 64 KB",
        TextKey::ToolRoundLimit => "达到工具调用轮次上限",
        TextKey::Stopped => "已停止",
        TextKey::TaskTimeout => "任务超时",
        // Host · runtime/context
        TextKey::ContextTooLong => "上下文长度超限",
        // Host · runtime/team
        TextKey::InvalidCollaboratorReply => "协作模型未返回有效文本",
        TextKey::PartialCollaboration => "部分协作者未完成，已保留其他意见，未汇总或推送。",
        // Host · workspace/jobs
        TextKey::ModelSelectionChanged => "请先选择模型，智能体或模型可能已切换",
        TextKey::CollaboratorCredentialsRequired => "请先补充协作模型凭据",
        TextKey::TaskSizeLimit => "任务内容不能为空且不得超过 16 KB",
        TextKey::IsolatedCollaborationDenied => "独立问答不允许协作，请切换场景",
        TextKey::InvalidCollaborator => "协作者无效",
        TextKey::DuplicateCollaborator => "协作者不能重复或包含自己",
        TextKey::IsolatedCollaborator => "协作者处于独立问答场景",
        TextKey::CollaboratorModeRequired => "只有标准协作场景可以启用协作者工具",
        TextKey::ManualDelegationOnly => "子任务工具授权仅限手动执行",
        TextKey::ChatRemoved => "会话已移除",
        TextKey::NoRetryableBranch => "本轮没有可重试的分支",
        TextKey::ToolConfigurationLimit => "工具配置过大",
        TextKey::ScheduledDelegationDenied => "计划任务不能继承一次性子任务授权",
        // Host · workspace/board
        TextKey::WorkspaceConnectionRequired => "请使用工作台新建的模型连接",
        TextKey::ReenterModelCredentials => "请在模型服务重新输入凭据",
        // Host · workspace/knowledge
        TextKey::InvalidEntryContent => "标题限 48 字，正文限 4 KB，均不能为空或包含私钥",
        TextKey::InvalidSkillName => "技能名只支持文字、数字、连字符和下划线",
        TextKey::InvalidEmbeddingModel => "嵌入模型名称无效",
        TextKey::MemoryToolsDenied => "记忆不能设置工具",
        TextKey::DuplicateEntry => "同名条目已存在，请编辑原条目",
        TextKey::MemoryLimit => "已达 256 条，请先整理记忆",
        TextKey::EntryChanged => "条目已变更",
        TextKey::PreviousNameTaken => "上一版名称已被占用，请先重命名同名条目",
        TextKey::NoEarlierVersion => "没有更早的版本",
        TextKey::RefreshEntry => "条目已变更，请刷新",
        TextKey::InvalidSchedule => "首次延迟为 1 至 525600 分钟，每个模型最多 32 个计划",
        TextKey::WaitingToRun => "等待执行",
        TextKey::ScheduleRemoved => "计划已移除",
        TextKey::Paused => "已暂停",
        TextKey::DraftReadyForReview => "已生成草稿，请审核",
        TextKey::NoNewContent => "没有新增内容",
        TextKey::InvalidReviewResult => "本次复盘未返回有效结果，原有知识未变",
        // Host · workspace/evaluation
        TextKey::InvalidEvaluationQuestions => "请提供 1 至 8 条有效问题和标准答案",
        TextKey::ResumeLearningFirst => "请先恢复学习",
        TextKey::SingleSkillEvaluationRequired => {
            "对照评测一次只能验证一个技能，请将串联拆成单独问题"
        }
        TextKey::EvaluationEmbeddingUnavailable => "向量服务未响应，请修复后重新评测",
        // Host · workspace/documents
        TextKey::AgentRemoved => "智能体已移除",
        // Host · workspace/channels/mod
        TextKey::CheckBotCredentials => "请检查机器人凭据和私聊 ID",
        TextKey::MessagingUnavailable => "消息客户端不可用",
        TextKey::ChannelConnecting => "正在连接",
        TextKey::AwaitingDelivery => "等待任务推送",
        TextKey::MessagingConnectionFailed => "消息服务连接失败",
        TextKey::MessagingRequestDenied => "消息服务拒绝请求，请检查凭据与网络",
        TextKey::MessageReadFailed => "消息读取失败",
        TextKey::MessageResponseLimit => "消息响应过大",
        TextKey::InvalidMessageResponse => "消息响应无效",
        TextKey::MessageUnconfirmed => "消息未获确认",
        TextKey::PollingFailed => "轮询失败，稍后重试",
        TextKey::ListeningToPrivateChat => "私聊监听中",
        TextKey::IncomingTaskFailed => "未启动任务，请检查模型和凭据",
        TextKey::ConnectChannelFirst => "请先连接消息渠道",
        TextKey::ConnectionExpired => "连接已失效",
        TextKey::ChannelChanged => "渠道已变化，请核对接收方再恢复计划",
        TextKey::ConnectionLost => "连接已断开",
        TextKey::BotAlreadyBound => "该机器人已绑定其他智能体",
        TextKey::LastDeliverySucceeded => "最近一次已送达",
        TextKey::UnconfirmedDelivery => "未确认送达，请检查渠道",
        // Host · learning
        TextKey::ResumeAgentLearningFirst => "请先恢复该智能体的自我学习",
        TextKey::FeedbackExpired => "该回答的学习记录已过期",
        TextKey::FeedbackUnavailable => "此回答无法反馈或已反馈",
        TextKey::NoWorkflowRollback => "当前没有可回滚的工具流程",
        // Host · workspace/skills/bindings
        TextKey::PluginSpawnDenied => "插件无法启动子进程，请使用进程内操作",
        TextKey::BindingSettingsChanged => "插件工具已变化或绑定设置过长",
        TextKey::SkillMissingInVersion => "当前版本中没有该技能",
        TextKey::AgentNotFound => "找不到智能体",
        TextKey::ChooseExtensionVersion => "请选择该扩展的可用版本",
        TextKey::ExtensionNotBound => "此智能体未绑定该扩展",
        TextKey::BindPluginFirst => "请先绑定对应版本的插件",
        TextKey::JsonObjectRequired => "请填写 JSON 对象",
        TextKey::InvalidPluginConfiguration => "配置应为 JSON 对象，限 64 KB",
        TextKey::BoundVersionMissing => "找不到已绑定的版本",
        TextKey::VersionChanged => "版本已变化，请重新核对",
        TextKey::DependenciesChanged => "扩展依赖已变化，请先重新检查依赖",
        TextKey::ReenableExtension => "扩展或配置已变更，请重新启用",
        TextKey::BindingChanged => "绑定已变更，请刷新",
        // Host · workspace/skills/versions
        TextKey::NoPublishedSkill => "没有已发布的技能",
        TextKey::SkillChanged => "技能已变化，请重新确认",
        TextKey::InvalidTempDirectory => "无效的临时目录",
        TextKey::RecheckExtensionDependencies => "扩展已变化，请重新检查依赖",
        TextKey::RepublishFromOriginal => "请在原智能体和模型的「技能与插件」中重新发布",
        TextKey::NoPreviousVersion => "没有上一版",
        TextKey::RecheckExtension => "扩展已变更，请重新检查",
        TextKey::ExpiredVersionPreview => "版本预览已过期",
        TextKey::InvalidInstallDirectory => "无效的安装目录",
        TextKey::InstallCleanupFailed => "已移除绑定，但安装目录未能清理",
        TextKey::AbsoluteExportPathRequired => "请指定新目录的绝对路径",
        TextKey::ParentDirectoryMissing => "上级目录不存在",
        TextKey::ExportOutsideWorkspace => "请导出到工作空间以外的目录",
        TextKey::DirectoryCreationFailed => "无法创建目录，请选择不存在且可写的新路径",
        // Host · workspace/skills/sequence
        TextKey::InvalidSkillChain => "技能串联格式为 /技能一+技能二 任务内容",
        TextKey::SkillChainSizeLimit => "一次最多串联 4 个不同的技能",
        TextKey::MissingChainCommand => "缺少串联命令",
        // Host · extensions/mod
        TextKey::InvalidExtensionId => "扩展 ID 无效",
        TextKey::ExtensionDirectoryMissing => "扩展目录缺失",
        TextKey::UnknownBuiltin => "未知的内置扩展",
        TextKey::AbsoluteLocalPathRequired => "请填写本地绝对路径",
        TextKey::CheckDirectory => "请检查目录是否存在",
        TextKey::UnsupportedDirectory => "不支持该目录",
        TextKey::InvalidPath => "无效路径",
        TextKey::ExtensionSymlinkDenied => "请移除扩展中的符号链接",
        TextKey::InvalidExtensionFiles => "本地扩展包含特殊文件或超过大小限制",
        TextKey::ExtensionFileOutOfBounds => "扩展引用的文件超出安装目录",
        // Host · extensions/registry
        TextKey::OpenClawCliMissing => "未找到 OpenClaw CLI。可直接导入已有的本地技能和插件。",
        TextKey::ClawHubTimeout => "连接 ClawHub 超时，请稍后重试",
        TextKey::InvalidClawHubId => "无效的 ClawHub 标识",
        TextKey::ClawHubParseFailed => "无法解析 ClawHub 的响应",
        TextKey::InvalidClawHubList => "ClawHub 返回的列表格式不正确",
        TextKey::InvalidSearchTerm => "请缩短或更换搜索词",
        TextKey::RefreshClawHub => "请重新浏览 ClawHub",
        TextKey::ClawHubInitFailed => "无法初始化 ClawHub 连接",
        TextKey::ClawHubConnectionFailed => "无法连接 ClawHub，请检查网络",
        TextKey::ClawHubReadTimeout => "读取 ClawHub 响应超时",
        TextKey::ClawHubReadFailed => "读取 ClawHub 响应失败",
        TextKey::ClawHubResponseLimit => "ClawHub 响应过大",
        TextKey::ReviewExtensionSource => "安装前请核对来源和权限",
        TextKey::MissingOpenClawDirectory => "OpenClaw 没有返回扩展目录",
        TextKey::UnknownManifest => "该扩展没有可识别的清单，暂不支持",
        TextKey::ExtensionTypeMismatch => "请选择与目录一致的扩展类型",
        // Host · extensions/manifest
        TextKey::ManifestSizeLimit => "扩展清单或技能超过 256 KB",
        TextKey::MissingSkillFrontMatter => "SKILL.md 缺少 YAML 头部",
        TextKey::SkillNameRequired => "请补充技能名称",
        TextKey::SkillDescriptionRequired => "请补充技能描述",
        TextKey::InvalidSkillManifest => {
            "技能名限 64 字，可用文字、数字、连字符、下划线和非开头的点。说明限 4 KB，正文不能为空"
        }
        TextKey::ToolNameMustBeText => "工具名必须为文本",
        TextKey::InvalidAllowedTools => "allowed-tools 须为工具名列表或空格分隔的名称",
        TextKey::MissingCommandTool => "工具直调缺少 command-tool",
        TextKey::RawArgumentsOnly => "仅支持 raw 命令参数",
        TextKey::CommandToolNotAllowed => "直调工具不在 allowed-tools 内",
        TextKey::UnsupportedCommandDispatch => "不支持的 command-dispatch",
        TextKey::InvalidPluginManifest => "插件包清单格式错误",
        TextKey::MissingPluginId => "插件缺少 id",
        TextKey::MissingPluginConfigSchema => "插件缺少 configSchema",
        TextKey::UnsupportedPluginType => "当前只支持工具插件和含技能的插件包",
        TextKey::PluginRequiresGateway => "该插件声明的能力需要 OpenClaw Gateway",
        TextKey::MissingPluginManifest => "插件清单缺失",
        // Host · extensions/connections
        TextKey::AbsoluteMcpPathRequired => "请填写本机 MCP 服务 JavaScript 入口的绝对路径",
        TextKey::McpFileUnavailable => "MCP 文件不可用",
        TextKey::McpDirectoryRequired => "MCP 入口需要独立目录",
        TextKey::McpSandboxDirectoryRequired => {
            "请将 MCP 服务放在独立目录，沙箱会授予该目录读取权限"
        }
        TextKey::NodeRequired => "需要 Node.js",
        TextKey::InvalidMcpPath => "MCP 路径无效",
        TextKey::McpSandboxFailed => "无法启动隔离的 MCP 服务",
        TextKey::McpSandboxHandshakeFailed => "MCP 握手失败，请核对入口、依赖、只读权限和协议版本",
        TextKey::NoMcpTools => "服务没有可用的 MCP 工具",
        TextKey::FullPageUrlRequired => "请填写完整网页地址",
        TextKey::InvalidPageUrl => "仅支持无凭据、无片段的 HTTPS 页面或本机 HTTP 页面",
        TextKey::InvalidBrowserSteps => "网页步骤必须为 JSON 数组",
        TextKey::InvalidBrowserOperations => {
            "最多 12 步，每步指定 op 和 selector，至少包含一次 read"
        }
        TextKey::ChromeRequired => {
            "需要本机 Google Chrome 和 Xihe 专用 Playwright，请查看「智能体 → 工具与权限」"
        }
        TextKey::BrowserNodeRequired => "浏览器工具需要 Node.js",
        TextKey::BrowserInputLimit => "网页输入过长",
        TextKey::BrowserTempFailed => "无法创建临时浏览器目录",
        TextKey::BrowserSandboxFailed => "无法启动隔离浏览器",
        TextKey::BrowserStartFailed => "浏览器启动失败",
        TextKey::BrowserInputFailed => "浏览器输入失败",
        TextKey::BrowserResultFailed => "无法读取浏览器结果",
        TextKey::BrowserAccessFailed => "页面未能访问，或页面操作超出已允许的范围",
        TextKey::BrowserTimeout => "浏览器操作超时",
        // Host · extensions/mcp/config
        TextKey::McpCredentialsUnavailable => "MCP 凭据不可用",
        TextKey::TemporaryCredentialLimit => "临时凭据过多，请清除不用的凭据",
        TextKey::TemporaryCredentialsExpired => "临时凭据已失效，请重新授权或导入配置",
        TextKey::InvalidMcpConnection => "请填写唯一的 MCP 名称和一种连接方式",
        TextKey::InvalidMcpUrl => "仅支持无凭据、无查询参数的 HTTPS 或回环 HTTP",
        TextKey::McpConfigLimit => "MCP 配置超过 128 KB",
        TextKey::InvalidMcpConfig => "请检查 mcpServers JSON、传输方式和字段",
        TextKey::InvalidServiceCount => "每组支持 1 至 8 个 MCP 服务",
        TextKey::McpTransportMismatch => "连接类型与配置不匹配，OAuth 和自定义请求头请分开使用",
        TextKey::CompleteOAuthFirst => "请先完成 OAuth 授权",
        TextKey::InvalidUrl => "地址无效",
        TextKey::InvalidOAuthCredentials => "无效的 OAuth 凭据",
        TextKey::InvalidHeaders => "请求头仅支持 Authorization、Api-Key 和自定义 X- 字段",
        TextKey::HostApprovalRequired => "运行本机命令需单独确认宿主权限",
        TextKey::ProgramNotFound => "找不到本机程序，请填写绝对路径",
        TextKey::CheckCommand => "请检查程序、参数及环境变量",
        TextKey::McpAccessDenied => "服务拒绝访问，请核对凭据或重新授权",
        TextKey::McpHandshakeTimeout => "MCP 握手超时",
        TextKey::McpHandshakeFailed => "MCP 握手失败，请检查启动参数、服务地址及协议版本",
        // Host · extensions/mcp/oauth
        TextKey::OAuthExpired => "OAuth 已过期，请重新授权",
        TextKey::TokenRefreshFailed => "令牌续期失败，请重新授权",
        TextKey::BearerTokenRequired => "仅支持 Bearer 类型的令牌",
        TextKey::AuthorizationReadFailed => "无法读取授权信息",
        TextKey::AuthorizationSizeLimit => "授权信息过大",
        TextKey::OAuthMetadataMissing => "未找到 OAuth 服务元数据，请核对服务地址",
        TextKey::OAuthClientIdRequired => "需要远程服务和已注册的 clientId",
        TextKey::InvalidServiceUrl => "服务地址无效",
        TextKey::OAuthClientFailed => "无法创建授权客户端",
        TextKey::OAuthResourceMismatch => "授权信息与 MCP 资源地址不符",
        TextKey::OAuthEndpointMissing => "OAuth 端点缺失",
        TextKey::UnsupportedOAuthUrl => "OAuth 地址不受支持",
        TextKey::InvalidOAuthIssuer => "OAuth 颁发者不匹配或缺少 PKCE S256",
        TextKey::CallbackUnavailable => "回调不可用",
        TextKey::CallbackInterrupted => "授权回调中断",
        TextKey::AccessDenied => "未获授权",
        TextKey::CallbackListenFailed => "无法监听本机回调端口",
        TextKey::CallbackPortUnavailable => "回调端口不可用",
        TextKey::InvalidCallbackUrl => "回调地址无效",
        TextKey::OAuthExchangeFailed => "OAuth 换取凭据失败，请核对 clientId、回调端口及权限",
        TextKey::BrowserOpenFailed => "无法打开系统浏览器",
        TextKey::BrowserAuthorizationTimeout => "浏览器授权已超时",
        // Host · workspace/evolution
        TextKey::ModelNotFound => "未找到模型",
        TextKey::AnswerNotFound => "找不到回答",
        TextKey::InvalidTrainingReply => {
            "仅能提交本次开启后由此模型完成、无工具错误且已获好评的回答"
        }
        TextKey::TrainingCleanupFailed => "配置已移除，但未能清理本地训练目录",
        TextKey::EvolutionAlreadyEnabled => "此模型已开启进化",
        TextKey::ClearPreviousWeights => "更换基础权重前请先清除原模型的进化数据",
        TextKey::EvolutionNotEnabled => "此模型未开启进化",
        TextKey::DisableEvolutionFirst => "请先关闭本地模型进化",
        TextKey::LocalCredentialsRequired => "请先补充本机模型凭据",
        TextKey::ImportSizeLimit => "请检查操作，单次导入限 4 MB",
        // Host · evolution/mod
        TextKey::LocalModelRequired => "仅支持本机直连的 OpenAI 兼容模型",
        TextKey::InvalidModelId => "无效模型标识",
        TextKey::ModelSymlinkDenied => "模型数据目录不能是符号链接",
        TextKey::EvolutionStopped => "此模型的进化已关闭",
        TextKey::EvolutionStatusFailed => "无法读取模型进化状态",
        TextKey::PreparingTraining => "正在准备训练",
        TextKey::ModelStructureMissing => "训练环境未返回可用的模型结构",
        TextKey::ModelProcessFailed => "本地模型进程异常",
        // Host · evolution/weights
        TextKey::ModelConfigReadFailed => "无法读取权重目录的 config.json",
        TextKey::InferenceWeightsUnsupported => {
            "这是推理文件，无法直接训练 LoRA。请选择同一模型的 safetensors 权重目录"
        }
        TextKey::LocalWeightsRequired => {
            "需要本机 Hugging Face 模型目录，包含 config.json、tokenizer.json 和 safetensors 权重"
        }
        TextKey::WeightsMissing => "缺少 safetensors 权重或分片索引",
        TextKey::InvalidShardIndex => "无效的权重分片索引",
        TextKey::InvalidShardName => "无效的权重分片名",
        TextKey::ModelPathReadFailed => "无法读取模型路径",
        // Host · evolution/bridge
        TextKey::TrainingEnvironmentMissing => {
            "缺少本地训练环境，请配置 XIHE_EVOLUTION_PYTHON 或安装专用 Python 环境"
        }
        TextKey::TrainingEnvironmentFailed => "无法启动本地训练环境",
        TextKey::TrainingInputUnavailable => "训练输入通道不可用",
        TextKey::TrainingOutputUnavailable => "训练输出通道不可用",
        TextKey::TrainingProcessExited => "训练进程已退出",
        TextKey::TrainingResultFailed => "读取训练结果失败",
        TextKey::EmptyTrainingResult => "训练进程未返回结果，请检查依赖和内存",
        TextKey::LocalModelTimeout => "本地模型操作超时",
        // Host · evolution/worker
        TextKey::MpsUnavailable => "当前 Python 环境无法使用 MPS，请改用 CPU",
        TextKey::FixedParameters => "固定参数",
        TextKey::TrainingInterrupted => "上次训练已中断，可手动重新启动。",
        TextKey::TrainingFailed => "训练失败。请检查模型大小、注意力层、样本长度和可用内存后重试。",
        // Host · service
        TextKey::PrivateIpcRequired => "工作空间的 .ipc 目录必须为当前用户私有",
        TextKey::BackgroundNotReady => "后台未就绪，请检查工作空间、旧进程和套接字路径",
        TextKey::WorkspaceResponseLimit => "工作空间响应超过 256 MiB",
        TextKey::ServiceTimeout => "服务超时，请先核对任务状态",
        TextKey::RequestSizeLimit => "请求过大",
        TextKey::BackgroundVersionMismatch => "后台接口版本不一致，请退出旧后台",
        // Host · lib
        TextKey::StartupFailed => "Xihe 启动失败",
        // Host · workspace/mod
        TextKey::WorkspaceLocked => "工作空间已被其他 Xihe 实例占用，请先退出该实例",
        TextKey::WorkspaceCorrupted => "工作空间文件损坏，已停止写入",
        TextKey::PreviousRunInterrupted => "上次运行中断",
        TextKey::WorkspaceStopped => "工作空间已停止",
        TextKey::RunSkillMissing => "找不到本轮技能",
        TextKey::SingleMatchRequired => "只可标记单次自动匹配",
        TextKey::UnratedMatchRequired => "仅可评价尚未标记的自动匹配",
        TextKey::NoAnswerLearning => "该回答没有可用的学习记录",
        TextKey::LearningRecordMissing => "未找到学习记录",
        TextKey::InvalidAgentName => "智能体名称不能为空，最多 40 字",
        TextKey::EditRulesInWorkspace => "请在智能体工作空间的 AGENTS.md 中编辑工作规则",
        TextKey::ExistingModelRequired => "请选择已有模型",
        TextKey::MissingAgent => "未找到智能体",
        TextKey::InvalidCredentials => "请检查凭据格式",
        TextKey::NewModelRequired => "地址、协议和模型 ID 变更时请新建模型，以隔离历史和凭据",
        TextKey::UnfinishedBoardJobs => "此模型还有未结束的看板作业，请先完成或取消。",
        TextKey::UninstallBlockedByTask => "有任务正在运行，请等待完成或停止后再全局卸载",
        TextKey::AgentDeletionBlocked => {
            "请先结束对话。删除智能体需要先移除其会话，并至少保留一个智能体。"
        }
        TextKey::InvalidOperation => "无效操作",
        TextKey::EvaluationTimeout => "评测超时",
        TextKey::RequestEnded => "请求已结束",
        TextKey::LocalExtensionReadFailed => "读取本机扩展失败",
        TextKey::ExtensionIconReadFailed => "读取扩展图标失败",
        TextKey::ExtensionAlreadyInstalled => "已安装此扩展",
        TextKey::InvalidMessage => "请输入消息，单次限 64 KB",
        TextKey::ChooseCurrentAgentModel => "请先为当前智能体选择模型",
        TextKey::ModelCredentialsRequired => "请在模型服务中重新输入凭据",
        TextKey::ChatBusy => "本次会话正在生成",
        TextKey::CollaborationChanged => "协作记录已变化，请刷新会话",
        TextKey::AgentMismatch => "会话和智能体不匹配",
        TextKey::ScheduleChanged => "计划已变更",
        // Host · workspace/board
        TextKey::InvalidJob => "请检查任务和权限",
        TextKey::JobSizeLimit => "任务和工作空间角色文件合计限 8 KiB，资料限 64 KiB",
        TextKey::UnsupportedDecision => "不支持的决定",
        // Host · workspace/skills/mod
        TextKey::AutomaticMatch => "自动匹配",
        TextKey::ExplicitCall => "显式调用",
        TextKey::DuplicateSkill => "技能重名，请先停用或重命名",
        // Host · extensions/mcp/mod
        TextKey::McpServiceLimit => "每组最多 8 个 MCP 服务",
        TextKey::DuplicateServiceName => "服务名称不能重复",
        TextKey::ConfirmHostCommand => "请核对命令并确认宿主权限",
        TextKey::McpAliasConflict => "MCP 别名冲突，请更换服务名称",
        TextKey::NoMcpItems => "服务未提供工具、资源或提示模板",
        TextKey::RediscoverMcp => "定义已变化，请重新发现并授权",
        TextKey::ToolAliasConflict => "工具别名冲突",
        TextKey::ToolAliasUnavailable => "工具别名不可用",
        // Host · runtime/mcp
        TextKey::ApprovalExpired => "审批已失效",
        TextKey::Script => "脚本",
        TextKey::ApprovedOnce => "已批准一次",
        TextKey::ApprovalTimeoutNoRetry => "审批超时，未执行，请勿重试",
        TextKey::ApprovalCancelledNoRetry => "审批已取消，未执行，请勿重试",
        TextKey::McpDisconnectedNoRetry => "MCP 连接已失效，未发送本次调用，请勿重试",
        TextKey::ApprovalUnavailableNoRetry => "当前无法审批，未执行，请勿重试",
        TextKey::ToolDeniedNoRetry => "本轮未授权或用户未批准该操作，请勿重试",
        TextKey::ToolCallLimit => "本轮工具调用已达上限",
        TextKey::DisplayedLocally => "已在本机展示",
        TextKey::BinaryOmitted => "已省略二进制内容",
        // Host · workspace/channels/inbox
        TextKey::ChannelRequestFailed => "渠道请求失败",
        TextKey::ReadInterrupted => "读取中断",
        TextKey::EventSizeLimit => "事件过大",
        TextKey::InvalidChannelResponse => "渠道返回格式错误",
        TextKey::LoginExpired => "登录已失效，请重新连接",
        TextKey::ChannelRequestDenied => "渠道拒绝请求",
        TextKey::InvalidAppSettings => "应用配置错误",
        TextKey::AuthorizationFailed => "授权失败",
        TextKey::InvalidSession => "会话无效",
        TextKey::MessageFetchFailed => "消息获取失败",
        TextKey::CursorMissing => "缺少游标",
        TextKey::SessionExpired => "会话失效",
        TextKey::ContactBotFirst => "请先私聊机器人",
        TextKey::FeishuDeliveryUnconfirmed => "飞书发送未确认",
        TextKey::ListeningToChat => "正在监听指定会话",
        TextKey::InboundTaskNotStarted => "入站任务未启动，请检查模型连接",
        // Host · extensions/nodes
        TextKey::InvalidSshAliases => "最多八个 SSH 别名，只能使用字母、数字、点、短横线和下划线",
        TextKey::DeviceMissing => "缺少设备",
        TextKey::ActionMissing => "缺少动作",
        TextKey::NodeAccessDenied => "设备或操作未经授权",
        TextKey::NodeFailed => "节点执行失败",
        TextKey::NodeTimeout => "节点等待超时",
        TextKey::CheckSshSettings => "请核对 SSH 主机密钥、免交互登录与节点脚本",
        TextKey::NodeRejected => "节点拒绝请求或服务未配置",
        TextKey::Unavailable => "暂不可用",
        TextKey::Reconnected => "已重连并核对定义",
        TextKey::VerifyLastCall => "连接已失效，请核对上次调用并重新连接",
    }
}

pub(super) fn format(key: FormatKey<'_>) -> String {
    match key {
        // center/agents
        FormatKey::ServiceItems { name, count } => format!("{name}（{count} 项）"),
        FormatKey::DisabledService(name) => format!("{name}（停用）"),
        FormatKey::LastChecked(time) => format!("上次核对 {time}"),
        FormatKey::MissingBoundVersion(id) => format!("{id} · 缺少绑定版本"),
        FormatKey::DisabledBinding(name) => format!("{name} · 绑定已停用"),
        FormatKey::MissingDependencies { name, missing } => format!("{name} · 缺少 {missing}"),
        FormatKey::DisabledSkill(skill) => format!("/{skill} · 已禁用"),
        FormatKey::ManualSkill(skill) => format!("/{skill} · 仅手动调用"),
        FormatKey::NodeCount(count) => format!("设备节点 · {count} 个"),
        FormatKey::DisabledMcpServer(name) => format!("MCP {name} · 已停用"),
        FormatKey::SceneSettings(scene) => format!("{scene} · 查看配置"),
        FormatKey::ModelContext {
            name,
            window,
            reserve,
        } => format!("{name} · 窗口 {window}，预留输出 {reserve} token"),
        FormatKey::ExtensionSummary { enabled, total } => {
            format!("已启用 {enabled} 项，共 {total} 项。切换模型后保留设置。")
        }
        // center/board
        FormatKey::WriteJobCopy { path, text } => format!("写入任务副本 {path}\n{text}"),
        FormatKey::WaitingForJob(job) => format!("等待 #{job}"),
        // center/forms
        FormatKey::DeliverToChannel(service) => format!("向已连接的 {service} 发送任务结果"),
        FormatKey::EvaluationScore {
            before,
            total,
            after,
            lost,
        } => format!("基础 {before}/{total}　学习后 {after}/{total}　退步 {lost} 题"),
        FormatKey::EvaluationAnswers {
            before,
            after,
            references,
        } => format!("基础　{before}\n学习后　{after}\n引用　{references}"),
        // center/knowledge
        FormatKey::SkillFeedback {
            positive,
            corrections,
        } => format!("技能 · {positive} 次认可 / {corrections} 次纠正"),
        FormatKey::AllowedTools(tools) => format!("允许的工具　{tools}"),
        // center/mcp
        FormatKey::ServiceTestPassed {
            version,
            count,
            changes,
        } => format!("测试通过 · {version} · {count} 项{changes}"),
        FormatKey::HostCommand { command, args } => format!("宿主命令　{command} {args}"),
        FormatKey::ReadOnlySandbox(entry) => format!("只读沙箱　{entry}"),
        // center/mod
        FormatKey::DefaultModel(model) => format!("默认模型 · {model}"),
        // center/stats
        FormatKey::PrivateSkillVersion(version) => format!("专属技能 · 第 {version} 版"),
        FormatKey::SkillPerformance { versions, total } => {
            format!("技能效果 · {versions} 个版本 · {total} 次调用")
        }
        FormatKey::CallCounts { calls, automatic } => format!("{calls} 次 · 自动 {automatic}"),
        FormatKey::SkillOutcomes {
            successes,
            helpful,
            corrections,
            unrated,
        } => format!(
            "本步成功 {successes} 次 · 有帮助 {helpful} 次 · 负评或纠正 {corrections} 次 · 未标记匹配 {unrated} 次"
        ),
        // center/tasks
        FormatKey::NextRunSuffix(time) => format!(" · 下次执行 {time}"),
        FormatKey::EveryMinutes(minutes) => format!("每 {minutes} 分钟"),
        FormatKey::Collaborators { count, delivery } => format!("{count} 位协作者{delivery}"),
        FormatKey::CollaboratorCountSuffix(count) => format!(" · {count} 位协作者"),
        // chat
        FormatKey::AllowTool(name) => format!("允许调用 {name}？"),
        FormatKey::RateSkill(name) => format!("/{name} 选对了吗？"),
        FormatKey::LocalAdapter(version) => format!("本地适配器 · {version}"),
        FormatKey::RecalledItems(recalled) => format!("参考了 {recalled}"),
        FormatKey::AgentDefaultModel(agent) => format!("{agent}的默认模型"),
        FormatKey::AgentGreeting(name) => format!("你好，我是{name}"),
        // documents/editor
        FormatKey::OtherDrafts(count) => format!("其他草稿 ({count})"),
        FormatKey::FilePath(content) => format!("文件路径为 {content}"),
        FormatKey::CopyPathFailed(content) => format!("无法复制文件路径。{content}"),
        // evolution
        FormatKey::AgentProgram {
            target,
            rank,
            rates,
        } => {
            format!("Agent · {target} · 秩 {rank} · {rates}")
        }
        FormatKey::ImportedPairs(count) => format!("已导入 {count} 条独立问答"),
        FormatKey::ReleaseRatings { reviewed, accepted } => {
            format!("已评价 {reviewed}/20 · 认可 {accepted}")
        }
        FormatKey::TrainingResult {
            last,
            passed,
            evaluated,
            regressions,
        } => format!("{last} · 通过 {passed}/{evaluated} · 退步 {regressions} 题"),
        // forms
        FormatKey::AgentDetails(name) => format!("查看{name}的详情"),
        FormatKey::EnabledExtensions { enabled, total } => {
            format!("扩展 · 已启用 {enabled}/{total}")
        }
        FormatKey::RemoveItem {
            label,
            data_warning,
            training_warning,
        } => format!("从 Xihe 中移除「{label}」？{data_warning}{training_warning}此操作不可撤销。"),
        FormatKey::DeclaredPluginTools(tools) => format!("已声明的工具：{tools}"),
        // learning
        FormatKey::Feedback(review) => format!("已反馈 · {review}"),
        FormatKey::DeniedCount(count) => format!("未获授权 {count} 次"),
        FormatKey::ToolErrorCount(count) => format!("工具出错 {count} 次"),
        FormatKey::RatingRatio { x, n, percent } => format!("{x}/{n}（{percent:.0}%）"),
        FormatKey::LearningRates { clean, positive } => {
            format!("无错完成 {clean}，有效好评 {positive}")
        }
        FormatKey::WithoutReuse(stats) => format!("未复用　{stats}"),
        FormatKey::WithReuse(stats) => format!("已复用　{stats}"),
        FormatKey::RollbackCount(count) => format!("{count} 次"),
        FormatKey::WorkflowThresholds { discover, verify } => format!(
            "同一工具流程获得 {discover} 次好评后进入候选，另需 {verify} 次新任务好评才会推荐。"
        ),
        // market
        FormatKey::ToolDisabled(tool) => format!("{tool}（已关闭）"),
        FormatKey::MissingSkillRequirements { name, missing } => format!("/{name} 缺少 {missing}"),
        FormatKey::UnavailableDependencies(missing) => format!("暂不可用  {missing}"),
        FormatKey::ListedSkills(names) => format!("技能  {names}"),
        FormatKey::ListedTools(tools) => format!("工具  {tools}"),
        FormatKey::CatalogLoadFailed { kind, error } => format!("{kind}加载失败 · {error}"),
        FormatKey::MarketplaceFor(agent) => format!("为{agent}添加技能与插件"),
        FormatKey::MarketplaceBindings {
            scope,
            agent,
            bound,
            enabled,
        } => format!("{scope} · {agent} · {bound} 已绑定 · {enabled} 已启用"),
        FormatKey::ClawHubCount(count) => format!("ClawHub · 已加载 {count} 项"),
        FormatKey::MatchCount(count) => format!("匹配 {count} 项"),
        FormatKey::CombinedCatalogCount(count) => format!("本机和 ClawHub · 已加载 {count} 项"),
        FormatKey::LocalCount(count) => format!("本机 {count} 项"),
        // skills
        FormatKey::SkillTools(tools) => format!("工具 {tools}"),
        FormatKey::DirectToolSuffix(tool) => format!(" · 命令直调 {tool}"),
        FormatKey::ApprovalRequired(scripts) => format!("需要审批 · {scripts}"),
        FormatKey::PythonModules(modules) => format!("Python 标准库 · {modules}"),
        FormatKey::NodeModules(modules) => format!("Node.js 内置模块 · {modules}"),
        FormatKey::AgentBinding { name, status } => format!("{name}（{status}）"),
        FormatKey::GlobalDefaultVersion(version) => format!("全局默认 · {version}"),
        FormatKey::VersionCount(count) => format!("版本与智能体绑定 · {count} 版"),
        FormatKey::MissingItems(missing) => format!("缺少 {missing}"),
        FormatKey::CurrentVersion(version) => format!("当前　{version}"),
        FormatKey::TargetVersion(version) => format!("目标　{version}"),
        FormatKey::ChangedFiles(count) => format!("{count} 个文件变化"),
        FormatKey::SkillRevision { name, version } => format!("/{name} · 第 {version} 版"),
        FormatKey::DeclaredSkillTools(tools) => format!("工具声明 · {tools}"),
        FormatKey::DeclaredSkills(skills) => format!("技能声明 · {skills}"),
        FormatKey::RequiredToolsets(toolsets) => format!("需要工具集 {toolsets}"),
        FormatKey::FallbackToolsets(toolsets) => format!("仅在工具集不可用时使用 · {toolsets}"),
        FormatKey::RemoveAgentBindings { count, agents } => {
            format!("同时移除 {count} 个智能体的绑定和配置，包括已停用的绑定。涉及 {agents}。")
        }
        FormatKey::UninstallAllVersions { name, count, scope } => format!(
            "从全局库卸载「{name}」的全部 {count} 个版本？{scope}保留原始导入目录。此操作不可撤销。"
        ),
        FormatKey::UnbindExtension { agent, name } => format!(
            "移除「{agent}」对「{name}」的绑定？此智能体的权限、补充说明和会话配置将清空。全局库和其他智能体不受影响。"
        ),
        // trajectory
        FormatKey::RunContext {
            step,
            recalled,
            tools,
        } => format!("第 {step} 步 · 引用 {recalled} 项 · 可用工具 {tools} 个"),
        FormatKey::Version(version) => format!("第 {version} 版"),
        FormatKey::TokenBudget { estimated, budget } => {
            format!("输入约 {estimated} / {budget} token")
        }
        FormatKey::OmittedTurnsSuffix(removed) => format!(" · 省略 {removed} 轮"),
        FormatKey::CompressedMessagesSuffix(compacted) => format!(" · 压缩 {compacted} 条"),
        FormatKey::TokenUsage { input, output } => format!("输入 {input} · 输出 {output} token"),
        FormatKey::WorkflowHint(version) => format!("已提供流程提示 v{version}"),
        FormatKey::ReadSkillFiles(count) => format!("按顺序读取 {count} 份技能资料"),
        FormatKey::ElapsedSeconds(seconds) => format!("耗时 {seconds:.2} 秒"),
        FormatKey::ValidationCount(validations) => format!("独立验证已通过 {validations} 次"),
        FormatKey::StrategyActivated(current) => format!("验证通过，启用 {current}"),
        FormatKey::StrategyRolledBack(current) => format!("自动回滚至 {current}"),
        FormatKey::StrategyManualRollback(current) => format!("用户手动回滚至 {current}"),
        FormatKey::EvidenceSuffix(ids) => format!(" · 依据 {ids}"),
        FormatKey::RequestCounts { calls, tools } => {
            format!("{calls} 次主模型请求 · {tools} 次工具请求")
        }
        // host
        FormatKey::SkillScript(path) => format!("技能脚本 {path}"),
        FormatKey::LogScore(score) => format!("{score} 分"),
        FormatKey::LogStep(step) => format!("第 {step} 步"),
        FormatKey::McpServerSkipped { server, reason } => format!("{server} · 已跳过，{reason}"),
        FormatKey::McpSkipped(reason) => format!("MCP 已跳过，{reason}"),
        FormatKey::McpAuthorizationRange(server) => format!("请为 {server} 授权 1 至 20 个项目"),
        FormatKey::DirectSkillWithSchema(name) => {
            format!("设置协作者结果 Schema 后不能使用直调工具的技能 /{name}")
        }
        FormatKey::SkillNotEnabled(name) => {
            format!("当前智能体未启用 /{name}，请检查「智能体 → 技能与插件」")
        }
        FormatKey::MissingTool(tool) => format!("缺少工具 {tool}"),
    }
}
