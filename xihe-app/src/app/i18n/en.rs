use super::{FormatKey, TextKey};

pub(super) fn text(key: TextKey) -> &'static str {
    match key {
        TextKey::DeviceHub => "Devices",
        TextKey::MeshEnabled => "Enabled",
        TextKey::MeshCancel => "Cancel",
        TextKey::MeshManual => "Pair manually",
        TextKey::MeshScanInfo => "Scan the code shown in Xihe on your computer.",
        TextKey::MeshNetwork => "Public network and relay",
        TextKey::MeshApprovals => "Needs approval",
        TextKey::MeshAdvanced => "Advanced · Loopback addresses",
        TextKey::MeshConnectionDetails => "Connection details",
        TextKey::MeshCurrentPath => "Active connections",
        TextKey::MeshListening => "Listening",
        TextKey::MeshNoAddress => "No address available for pairing",
        TextKey::MeshPartial => "Partially verified",
        TextKey::MeshSmartDial => "QUIC gets a head start. TCP is tried automatically if needed.",
        TextKey::MeshLocalNet => "LAN",
        TextKey::MeshLoopback => "This device only",
        TextKey::MeshGlobalV4 => "Public IPv4",
        TextKey::MeshGlobalV6 => "Public IPv6",
        TextKey::MeshUnverified => "Unverified",
        TextKey::MeshConfirmed => "Verified",
        TextKey::MeshUnreachable => "Dial-back failed",
        TextKey::MeshCallbackHint => {
            "This port is unverified. Connect to an external AutoNAT server to check inbound reachability."
        }
        TextKey::MeshFailedHint => {
            "Dial-back failed for this port. Check the firewall and port forwarding, or use a relay."
        }
        TextKey::MeshDiagnostics => "Public network",
        TextKey::MeshAutomatic => "Auto-check",
        TextKey::MeshDetect => "Check now",
        TextKey::MeshChecking => "Checking…",
        TextKey::MeshNotDetected => "Not detected",
        TextKey::MeshUnchecked => "Not checked",
        TextKey::MeshNatUnknown => "Inconclusive",
        TextKey::MeshNatDirect => "No translation observed",
        TextKey::MeshNatTranslated => "Translation observed",
        TextKey::MeshNatStable => "Same mapping observed",
        TextKey::MeshNatVaries => "Mapping varies by destination",
        TextKey::MeshMapDisabled => "Off",
        TextKey::MeshMapSearching => "Waiting for gateway",
        TextKey::MeshMapPrivate => "Non-public gateway",
        TextKey::MeshMapExpired => "Mapping expired",
        TextKey::MeshMapActive => "Mapped",
        TextKey::MeshIpHelp => "How the check works",
        TextKey::MeshProbeInfo => {
            "While this page is open, automatic checks use Cloudflare and Google STUN every 10 minutes and ipify as needed. Providers see the public IP, without device IDs or pairing codes. UDP mapping describes the sampled destinations only. Public addresses require a successful dial-back on at least one transport before pairing."
        }
        TextKey::MeshUseDetected => "Use detected IP",
        TextKey::MeshMapHelp => {
            "Forward both UDP (QUIC) and TCP on the same port number to this computer before saving the public IPv4 address."
        }
        TextKey::MeshTitle => "Connect my devices",
        TextKey::MeshInfo => "Scan with Xihe on your phone, then confirm on this computer.",
        TextKey::MeshCodeDesktop => {
            "Scan with your phone and confirm here. This single-use code expires in two minutes."
        }
        TextKey::MeshIncoming => "Pairing request",
        TextKey::MeshVerifyPhone => {
            "Check the device ID shown on the phone. New devices can only share content until you enable tasks."
        }
        TextKey::MeshContacting => "Connecting to computer…",
        TextKey::MeshAwaiting => "Confirm pairing on your computer",
        TextKey::MeshPaired => "Devices paired",
        TextKey::MeshPairDeclined => "Pairing declined or code invalid. Scan a new code.",
        TextKey::MeshPairExpired => {
            "Pairing timed out. Check the network and relay address, then show a new code."
        }
        TextKey::MeshCancelPair => "Cancel pairing",
        TextKey::MeshRejectPair => "Decline pairing",
        TextKey::MeshHosting => "Remote connections and relay hosting",
        TextKey::MeshHostingHelp => {
            "Pair across Wi-Fi networks or 5G using a public address, VPN or relay."
        }
        TextKey::MeshMapping => "Map this computer’s ports using UPnP",
        TextKey::MeshMappingFailed => "No gateway found",
        TextKey::MeshPublicIp => "Public IPv4 for manual forwarding (optional)",
        TextKey::MeshHostRelay => "Host a relay on this computer",
        TextKey::MeshHostNotice => {
            "Only paired devices can reserve a circuit here. Hosting accepts incoming connections and uses bandwidth. Saving restarts the network."
        }
        TextKey::MeshRemoteHint => "For remote pairing, use port forwarding, a relay or a VPN.",
        TextKey::MeshVerified => "Reachability verified by AutoNAT",
        TextKey::MeshRelayReady => "Relay reservation active",
        TextKey::MeshRelayPending => {
            "Waiting for a relay. Check its address and reservation permissions."
        }
        TextKey::MeshEnable => "Enable",
        TextKey::MeshDisable => "Stop network",
        TextKey::MeshAddress => "This device’s address",
        TextKey::MeshCopy => "Copy address",
        TextKey::MeshCopied => "Copied",
        TextKey::MeshName => "Device label",
        TextKey::MeshOther => "Other device address",
        TextKey::MeshTrust => "Accept task requests from this device with individual approval",
        TextKey::MeshAdd => "Confirm pairing",
        TextKey::MeshRemove => "Remove device",
        TextKey::MeshConfirm => {
            "Remove local records and stop syncing with this device. Completed actions cannot be undone."
        }
        TextKey::MeshPeers => "My devices",
        TextKey::MeshOnline => "Online",
        TextKey::MeshOffline => "Waiting for peer",
        TextKey::MeshShare => "Receive shares only",
        TextKey::MeshTasks => "Accept tasks",
        TextKey::MeshRelay => "Optional relay address",
        TextKey::MeshMore => "Connection settings",
        TextKey::MeshNotice => "Task and inbox notifications",
        TextKey::MeshSend => "Send to devices",
        TextKey::MeshJob => "Submit computer task",
        TextKey::MeshJobNotice => "Task update",
        TextKey::MeshJobHint => {
            "Requires a host grant. Put the goal on line one and source on subsequent lines. Decisions return here."
        }
        TextKey::RemoteReject => "Reject",
        TextKey::RemoteAccept => "Accept and learn",
        TextKey::RemoteCancel => "Cancel task",
        TextKey::RemoteResume => "Resume",
        TextKey::RemoteGrant => "Allow remote jobs",
        TextKey::RemoteRevoke => "Revoke remote jobs",
        TextKey::RemoteWarning => {
            "Allow this source to run board jobs with the selected model and review its own jobs. Model charges may apply. This source can also approve the selected tool, including web requests. Trust only your devices or accounts."
        }
        TextKey::PrimaryTarget => "Make primary",
        TextKey::CurrentTarget => "Primary",
        TextKey::DeliveryTitle => "Delivery history",
        TextKey::ResendOnly => "Resend result",
        TextKey::RetryConfirm => {
            "Check for prior delivery first. Sending again may create a duplicate. Continue?"
        }
        TextKey::DeliveryUnknown => "Delivery uncertain",
        TextKey::DeliveryFailed => "Failed",
        TextKey::DeliverySent => "Delivered",
        TextKey::DeliveryQueued => "Pending",
        TextKey::SaveSecret => "Remember in system vault",
        TextKey::ForgetSecret => "Forget saved secret",
        TextKey::LoginStart => "Start at login",
        TextKey::KeepOpen => "Keep the app running on this platform.",
        TextKey::ProbeConnection => "Test model",
        TextKey::ProbeWarning => {
            "Send up to four short probes including a test image? Charges may apply. No tools will run."
        }
        TextKey::FallbackModel => "Fallback model",
        TextKey::FallbackHint => {
            "On transient text failures, send only this question to the fallback. No history or memory. Charges may apply."
        }
        TextKey::OlderMessages => "Earlier messages",
        TextKey::LatestMessage => "Jump to latest",
        TextKey::OlderRooms => "More conversations",
        TextKey::CronMode => "Weekly or custom Cron",
        TextKey::ZoneName => "Time zone (blank for system)",
        TextKey::NextThree => "Next three runs (local time)",
        TextKey::HookWarning => {
            "Loopback only. Tokens permit billable submissions. Save the example now. Stops on restart."
        }
        TextKey::HookOpen => "Enable local webhook",
        TextKey::HookClose => "Stop local webhook",
        TextKey::DiagnoseNow => "Workspace diagnostics",
        TextKey::ReadAnswer => "Read / stop",
        TextKey::ImageScope => "Send only this image and message to the current vision model",
        TextKey::Dictation => "Dictate",
        TextKey::DictateInfo => {
            "Speech recognition may send audio to your system provider. Text is added to the draft."
        }
        TextKey::VoiceUnavailable => {
            "Dictation is unavailable. Check permissions or use system dictation."
        }
        TextKey::AttachFile => "Attach file",
        TextKey::AttachmentLimit => {
            "PDF (up to 512 pages), DOCX, XLSX, PPTX up to 6 MiB each (text only), UTF-8 text up to 48 KiB or PNG/JPEG up to 384 KiB"
        }
        TextKey::StopBranch => "Stop branch",
        TextKey::CliMissing => "Requires OpenClaw CLI",
        TextKey::NodeMissing => "Node.js not found. Plugin execution may be unavailable.",
        TextKey::CliInstall => "Install via OpenClaw CLI",
        TextKey::NativeInstall => "Local installation available",
        TextKey::ReviewSteps => {
            "\nOrganize the material. Ask two independent reviewers to check evidence and missing risks. Synthesize their sources, disagreements and uncertainties into a draft for human review."
        }
        TextKey::ReviewTemplate => "Use two-reviewer template",
        TextKey::GraphTitle => "Dependencies and acceptance",
        TextKey::HasAdvice => "With guidance",
        TextKey::NoAdvice => "Without guidance",
        TextKey::ObservedHint => {
            "Visible accepted and rejected tasks only. Difficulty can differ across groups, so this is not a causal estimate."
        }
        TextKey::RemoteSource => "Remote source",
        TextKey::TextOnlyInstall => {
            "Without the CLI, only verified single-file skills are supported"
        }
        TextKey::MailPending => "Pending messages",
        TextKey::ConfirmRecipient => {
            "Check the scheduled model and channel below. Resume delivery?"
        }
        TextKey::ConfirmOriginalModels => {
            "Check the original models for the agent and collaborators"
        }
        TextKey::MeshAsk => "Ask a remote model",
        TextKey::MeshReview => "Request approval for local inference",
        TextKey::MeshWeb => "Run a preset web recipe",
        TextKey::MeshDraft => "Create a draft on a remote Mac",
        TextKey::MeshChat => "Share chat excerpt",
        TextKey::MeshMemory => "Share memory",
        TextKey::MeshSkill => "Share text skill",
        TextKey::MeshExperience => "Share verified workflow",
        TextKey::MeshHint => {
            "Choose up to four devices for questions. Recipients can preview or decline. Shares carry no tool permissions."
        }
        TextKey::MeshImage => "Attach PNG or JPEG up to 384 KiB",
        TextKey::MeshImageError => "Select a PNG or JPEG up to 384 KiB",
        TextKey::MeshPick => "Choose local content",
        TextKey::MeshInbox => "Activity",
        TextKey::MeshEmpty => "Sent tasks, incoming shares and decisions appear here.",
        TextKey::MeshSent => "To",
        TextKey::MeshFrom => "From",
        TextKey::MeshWaiting => "Awaiting approval",
        TextKey::MeshPending => "Pending sync",
        TextKey::MeshSaved => "Synced",
        TextKey::MeshApproved => "Approved",
        TextKey::MeshDenied => "Declined",
        TextKey::MeshReviewImport => "Review and import",
        TextKey::MeshContinue => "Add to draft",
        TextKey::MeshDelete => "Clear record",
        TextKey::MeshDrop => "Remove image",
        TextKey::MeshSelect => "Choose recipients",
        TextKey::MeshAccept => "Run and return result",
        TextKey::MeshRemote => {
            "After approval your selected model will run the task and return its result to the reviewer."
        }
        TextKey::MeshApproveHint => {
            "Review the content and current agent. The model may run in the cloud. Results go back to this device."
        }
        TextKey::MeshOwner => "Run on the requesting device after approval.",
        TextKey::MeshMerge => "Combine device replies",
        TextKey::MeshCombine => {
            "Compare these replies from different devices, check disagreements and summarize."
        }
        TextKey::MeshPhoto => "Image preview",
        TextKey::MeshLabel => "Title (optional)",
        TextKey::MeshNotifyHint => {
            "Alerts contain no message content. When a push service is configured, phones register their token and paired device IDs with it. Reopen to sync."
        }
        TextKey::MeshStopHint => "Stop running device tasks and keep unsent records for next time.",
        TextKey::MeshReset => "Cancel scheduled send",
        TextKey::MeshRelayHint => {
            "Use a trusted relay address or leave blank for direct connections. Saving reconnects the network."
        }
        TextKey::MeshWork => "Type",
        TextKey::MeshDelay => "Send after (minutes)",
        TextKey::Enterprise => "Enterprise webhook",
        TextKey::EnterpriseHint => {
            "Send opted-in task results to a WeCom group bot, Slack or a custom HTTPS endpoint."
        }
        TextKey::CalendarMode => "Frequency",
        TextKey::CalendarInterval => "Interval or once",
        TextKey::CalendarDaily => "Daily",
        TextKey::CalendarWeekdays => "Monday to Friday",
        TextKey::CalendarTime => "Local run time",
        TextKey::InvalidRunTime => "Invalid schedule time",
        TextKey::MeshShowCode => "Show pairing code",
        TextKey::MeshHideCode => "Hide pairing code",
        TextKey::MeshCodeHint => {
            "Scan with Xihe on the other phone. Confirm pairing on both devices."
        }
        TextKey::MeshLocalOnly => {
            "Loopback addresses work only on this device and cannot be used for QR pairing."
        }
        TextKey::MeshScan => "Scan device code",
        TextKey::MeshScanHint => "Point at the pairing code on your other device",
        TextKey::MeshCancelScan => "Cancel scan",
        TextKey::MeshPermission => {
            "Camera unavailable. Check camera access or paste the address manually."
        }
        TextKey::MeshInvalidCode => "Invalid code. Scan the pairing code on another Xihe device.",
        TextKey::MeshVerify => "Check this ID on the other device before confirming.",
        TextKey::MeshIntro => {
            "Share chats, consult models and approve tasks across your phone and computer."
        }
        TextKey::MeshPrivate => {
            "Only paired devices can exchange data. You can remove them at any time."
        }
        TextKey::MeshPairTitle => "Add a device",
        TextKey::MeshLan => "LAN · mDNS",
        TextKey::MeshCircuit => "Relay",
        TextKey::MeshPaths => "Fallback addresses (optional)",
        TextKey::MeshPathsHelp => {
            "Enter up to five full addresses for the same device, one per line. Prefer peers discovered via mDNS, then remote QUIC, TCP and relay. Remote access requires a reachable address."
        }
        TextKey::MeshEditPeer => "Edit connection",
        TextKey::MeshMismatch => "All fallback addresses must use the same peer ID",
        TextKey::MeshAddressLimit => "Add up to five fallback addresses",
        // shell
        TextKey::SidebarSettings => "Navigation settings",
        TextKey::SidebarWidth => "Resize sidebar",
        TextKey::ResetSidebarWidth => "Reset sidebar width",
        TextKey::ShowChatTime => "Show chat times",
        TextKey::Yesterday => "Yesterday",
        TextKey::PastWeek => "Previous 7 days",
        TextKey::OlderChats => "Earlier",
        TextKey::UndatedChats => "Chat history",
        TextKey::PinnedChats => "Pinned",
        TextKey::ChatActions => "Chat actions",
        TextKey::PinChat => "Pin chat",
        TextKey::UnpinChat => "Unpin chat",
        TextKey::RenameChat => "Rename chat",
        TextKey::ChatName => "Chat title",
        TextKey::ChatMatches => "Search results",
        TextKey::CollapseSidebar => "Collapse sidebar",
        TextKey::NewChat => "New chat",
        TextKey::MainNavigation => "Main navigation",
        TextKey::RecentChats => "Recent chats",
        TextKey::SearchChats => "Search chats",
        TextKey::CloseSearch => "Close search",
        TextKey::NoChats => "No chats yet",
        TextKey::NoChatsFound => "No chats found",
        TextKey::DeleteChat => "Delete chat",
        TextKey::LocalWorkspace => "Local workspace",
        TextKey::CheckAppUpdate => "Check app updates",
        TextKey::CheckingAppUpdate => "Checking for updates…",
        TextKey::AppUpToDate => "Xihe is up to date.",
        TextKey::AppUpdateAvailable => "New version available",
        TextKey::AppUpdateCheckFailed => {
            "Could not check for updates. Check your connection or try again later."
        }
        TextKey::AppUpdatePackagedOnly => "Install updates from a packaged build of Xihe.",
        TextKey::AppUpdateDrafts => {
            "Save documents and video projects, then send or clear drafts and attachments in all chats."
        }
        TextKey::AppUpdateBackground => {
            "Turn off background mode in Tasks → Board before installing."
        }
        TextKey::AppUpdateBusy => "Wait for chats or model training to finish before installing.",
        TextKey::AppUpdateNotice => {
            "Xihe will restart after installation. Save your work and close other Xihe windows first. You may need to re-enter credentials."
        }
        TextKey::InstallAppUpdate => "Install and restart",
        TextKey::DownloadingAppUpdate => "Downloading update…",
        TextKey::InstallingAppUpdate => "Verifying and installing the update…",
        TextKey::AppUpdateInstallFailed => "Installation failed. Check for updates again.",
        TextKey::Models => "Models",
        TextKey::ConfigureModels => "Configure model services",
        TextKey::OpenNavigation => "Open navigation",
        TextKey::CurrentAgent => "Current agent",
        TextKey::NoModelConnected => "No model connected",
        TextKey::ManageAgents => "Manage agents",
        TextKey::NotReady => "Not ready",
        TextKey::EngineReady => "Engine ready",
        TextKey::Running => "Running",
        TextKey::ManageCurrentAgentExtensions => "Manage skills and plugins for this agent",
        TextKey::Extensions => "Extensions",
        TextKey::SwitchTheme => "Switch theme",
        // navigation
        TextKey::Video => "Video studio",
        TextKey::Chat => "Chat",
        TextKey::TaskCenter => "Tasks",
        TextKey::Agents => "Agents",
        TextKey::MemoryAndLearning => "Memory & learning",
        TextKey::Marketplace => "Marketplace",
        TextKey::TaskOverview => "Overview",
        TextKey::TaskBoard => "Board",
        TextKey::SearchUrl => "JSON search endpoint (public terms only, appends q)",
        TextKey::SearchTask => "Search configured JSON service",
        TextKey::BrowseTask => "Run approved browser steps",
        TextKey::ImportSource => "Import PDF, Word, Excel, PowerPoint or text",
        TextKey::ExportArtifact => "Download result",
        TextKey::RemoteScope => "Remote job permissions",
        TextKey::TestPush => "Send test notification",
        TextKey::PushSent => "Gateway responded. Check the phone. One alert per minute at most.",
        TextKey::WechatQr => "Pair your own WeChat iLink",
        TextKey::WechatPin => "Enter the code shown in WeChat",
        TextKey::WechatCheck => "Check scan status",
        TextKey::WechatReady => "Check the populated account before connecting.",
        TextKey::WechatWait => "Confirm in WeChat, then check again.",
        TextKey::MyJobs => "List recent jobs",
        TextKey::CrossNet => "Select cross-network address",
        TextKey::NoCrossNet => {
            "No verified public or relay address. Check reachability or use a VPN."
        }
        TextKey::WatchSource => "Watch source (optional)",
        TextKey::WatchKeyword => "Required text after a change (optional)",
        TextKey::WatchHint => {
            "Select a repeat interval or calendar. Only matching changes after the baseline run the task. Source content stays local. For event:name, use an interval as cooldown and send /trigger name to the local webhook. Leave the keyword empty."
        }
        TextKey::ReviewLast => {
            "Gather in parallel → last selected collaborator reviews → lead synthesizes"
        }
        TextKey::Reviewer => "Reviewer",
        TextKey::ReviewLastHint => {
            "The reviewer receives all other replies. Failed reviews block synthesis and delivery. Collaborator tools are off."
        }
        TextKey::GrowthReport => "View or refresh growth report",
        TextKey::Recent20 => "Latest 20 reviews",
        TextKey::Earlier20 => "Previous 20 reviews",
        TextKey::LocalCheck => "Local check",
        TextKey::HumanOnly => "Manual review only",
        TextKey::MatchExactly => "Exact text",
        TextKey::MatchLines => "Contains every line or reference",
        TextKey::MatchJson => "Equivalent JSON",
        TextKey::ExpectedCopy => "Reference output",
        TextKey::CheckHint => {
            "Check result.md first, then the reply if empty. The reference stays local. Failed checks block acceptance. Passed checks still need human review."
        }
        TextKey::CheckPassed => "Local check passed",
        TextKey::CheckFailed => "Local check failed. Return the job.",
        TextKey::PausedCount => "Hints paused",
        TextKey::SuggestionsPaused => {
            "Two recent guided jobs were returned. Workflow suggestions are paused for this job."
        }
        TextKey::UnresolvedJobs => "Interrupted, blocked or suspended",
        TextKey::TooFewSamples => "Fewer than 5 reviews",
        TextKey::GrowthHint => {
            "Includes all accepted and returned jobs for the current model. Task difficulty varies. These rates do not establish causality. Two guided returns in the last eight training records pause hints within that scope unless the last four passed."
        }
        TextKey::RunOnResume => "Resume and run once now",
        TextKey::ChannelsPinned => "Channels",
        TextKey::KeepPinned => "Changing the chat model leaves these bindings intact.",
        TextKey::TaskSchedules => "Schedules",
        TextKey::RunHistory => "Run history",
        TextKey::Profile => "Profile",
        TextKey::Workspace => "Workspace",
        TextKey::SkillsAndPlugins => "Skills & plugins",
        TextKey::ToolsAndPermissions => "Tools & permissions",
        TextKey::Channels => "Channels",
        TextKey::Memory => "Memory",
        TextKey::Journal => "Journal",
        TextKey::LearningHistory => "Learning",
        TextKey::PendingReview => "Review",
        TextKey::Evaluation => "Evaluation",
        TextKey::PageNavigation => "Page navigation",
        TextKey::PendingReviews => "Pending reviews",
        // mod
        TextKey::DesktopAppRequired => "Open the workspace in the Xihe desktop app",
        // chat
        TextKey::ApprovalTimeoutHint => {
            "This applies once. The request will be denied automatically in 90 seconds."
        }
        TextKey::Deny => "Deny",
        TextKey::Allow => "Allow",
        TextKey::AllowOnce => "Allow once",
        TextKey::AllowSame => "Allow same operation",
        TextKey::RememberApprovalHint => {
            "In this chat, the same agent and model can repeat this tool action with different arguments. Denied after 90 seconds without a reply."
        }
        TextKey::RememberAgentCreationHint => {
            "In this chat, the same agent and model can create more agents and write their settings and files. Existing agents are excluded. Denied after 90 seconds without a reply."
        }
        TextKey::RememberRootHint => {
            "In this chat, the same agent and model can create, write and edit files under this root without asking again. Denied after 90 seconds without a reply."
        }
        TextKey::RememberPathHint => {
            "In this chat, the same agent and model can repeat this operation on the same paths. A new path requires approval. Denied after 90 seconds without a reply."
        }
        TextKey::RememberScriptHint => {
            "In this chat, the same agent and model can rerun this script until the script or skill version changes. Denied after 90 seconds without a reply."
        }
        TextKey::RatedCorrectMatch => "Rated · Correct match",
        TextKey::RatedFalseTrigger => "Rated · False trigger",
        TextKey::CorrectMatch => "Correct match",
        TextKey::FalseTrigger => "False trigger",
        TextKey::ToolImage => "Image returned by a tool",
        TextKey::OpenArtifact => "Open artifact",
        TextKey::DownloadArtifact => "Download file",
        TextKey::ArtifactOpening => "Opening…",
        TextKey::EditMessage => "Edit message",
        TextKey::SkillChainLimit => "Chain up to 4 skills",
        TextKey::DirectToolOnly => "Call direct tools individually",
        TextKey::AddModel => "Add model",
        TextKey::XiheGreeting => "Hi, I’m Xihe",
        TextKey::Message => "Message",
        TextKey::MessagePlaceholder => "Type a message or press / to choose a skill",
        TextKey::MessageHistoryPlaceholder => {
            "Type a message, / for skills, or ↑ ↓ for input history"
        }
        TextKey::PermissionMode => "Permission mode",
        TextKey::ManualHint => "Read and invite freely. Ask before writes and other tool calls.",
        TextKey::AcceptEditsHint => "Allow edits and deletions in this agent’s files.",
        TextKey::PlanHint => "Plan with read-only access for all agents.",
        TextKey::AutoHint => "Edit in workspace/. Block deletes and calls needing approval.",
        TextKey::ExecutePlan => "Implement plan",
        TextKey::ExecutePlanRequest => {
            "Implement the plan in your previous reply and report the verification results. Ask me first if the full plan is unavailable."
        }
        TextKey::ChangeAgentModel => "Change this agent’s default model",
        TextKey::ConnectModel => "Connect model",
        TextKey::Skills => "Skills",
        TextKey::Stop => "Stop",
        TextKey::Send => "Send",
        TextKey::SkillChainHint => {
            "Use + to chain up to 4 steps. Each step calls the model separately."
        }
        TextKey::NoMatchingSkills => "No matching skills",
        TextKey::NoEnabledSkills => "No skills enabled for this agent",
        TextKey::ManageSkillsAndPlugins => "Manage skills & plugins",
        TextKey::PolishText => "Polish text",
        TextKey::PolishTextPrompt => {
            "Please make the following text more concise while preserving its meaning.\n"
        }
        TextKey::ReviewCode => "Review code",
        TextKey::ReviewCodePrompt => {
            "Please review the following code, explain potential issues and suggest fixes.\n"
        }
        TextKey::Summarize => "Summarize",
        TextKey::SummarizePrompt => {
            "Summarize the key conclusions, supporting evidence and open questions in this material.\n"
        }
        TextKey::Brainstorm => "Brainstorm",
        TextKey::BrainstormPrompt => "Suggest five distinct ideas for the following topic.\n",
        // forms
        TextKey::NewAgent => "New agent",
        TextKey::AgentSettingsHint => "Configure models, workspaces and tool permissions",
        TextKey::ModelSettingsHint => "Manage local and remote model connections",
        TextKey::ViewAgentDetails => "View agent details",
        TextKey::AddDescription => "Add description",
        TextKey::LearningPaused => "Learning paused",
        TextKey::SelfLearning => "Learning",
        TextKey::EditAgent => "Edit agent",
        TextKey::DeleteAgent => "Delete agent",
        TextKey::NoModelsConnected => "No models connected",
        TextKey::SupportedModelsHint => {
            "Add an OpenAI-compatible service, Anthropic Messages or an OpenClaw Gateway."
        }
        TextKey::FirstModelHint => "Existing agents will use the first model you add.",
        TextKey::EnterCredentials => "Enter credentials",
        TextKey::Settings => "Settings",
        TextKey::ReenterCredentials => "Re-enter credentials",
        TextKey::Streaming => "Streaming",
        TextKey::FullReplies => "Full replies",
        TextKey::LocalModelEvolution => "Local model evolution",
        TextKey::EvolutionEnabled => "Evolution on",
        TextKey::EvolutionDisabled => "Evolution off",
        TextKey::DeleteModel => "Delete model",
        TextKey::Processing => "Processing…",
        TextKey::Name => "Name",
        TextKey::AgentEnglishName => "English name (workspace folder)",
        TextKey::AgentEnglishHint => {
            "For example, product-researcher. Leave blank to generate a name. Changing it moves the entire workspace."
        }
        TextKey::AgentNameExample => "e.g. Product researcher",
        TextKey::Avatar => "Avatar",
        TextKey::Auto => "Auto",
        TextKey::Assistant => "Assistant",
        TextKey::Developer => "Developer",
        TextKey::Researcher => "Researcher",
        TextKey::Writer => "Writer",
        TextKey::DefaultModel => "Default model",
        TextKey::AddModelFirst => "Add a model first",
        TextKey::AgentMode => "Chat and task mode",
        TextKey::Collaboration => "Collaboration",
        TextKey::KnowledgeQa => "Knowledge Q&A",
        TextKey::IsolatedQa => "Isolated Q&A",
        TextKey::CollaborationHint => "Use the current skills, memory and authorized tools.",
        TextKey::KnowledgeQaHint => {
            "Use memory, text skills and skill files. External tools, scripts and collaborator tools are disabled."
        }
        TextKey::IsolatedQaHint => {
            "Use only the role and the current question. History, personal details, learning, skills, tools and collaboration are disabled."
        }
        TextKey::WorkspaceSettingsHint => {
            "Set the agent’s identity, personality and working rules in its workspace."
        }
        TextKey::SaveAgent => "Save agent",
        TextKey::Protocol => "API protocol",
        TextKey::OpenClawConnectionHint => {
            "Connect to a gateway with Chat Completions enabled. Enter openclaw:agentID to use the gateway’s plugins and skills."
        }
        TextKey::ServiceUrl => "Service URL",
        TextKey::ModelId => "Model ID",
        TextKey::ModelIdHint => "Enter the model name used by the service",
        TextKey::Authentication => "Authentication",
        TextKey::GatewayToken => "Gateway token",
        TextKey::AccessToken => "Access token",
        TextKey::ApiKey => "API key",
        TextKey::CredentialsHint => "Kept in memory. Optional for local services.",
        TextKey::StreamingHint => "Stream replies (tool calls return full turns)",
        TextKey::TokenBudget => "Context and output limits",
        TextKey::ContextWindow => "Context window (tokens)",
        TextKey::DefaultContextWindow => "Default 32768",
        TextKey::ReservedOutput => "Reserved output (tokens)",
        TextKey::DefaultReservedOutput => "Default ¼ of window, up to 4096",
        TextKey::TokenBudgetHint => {
            "Use the service’s actual limits. Older turns are compressed first when space runs low. A custom output limit also caps response length."
        }
        TextKey::SaveModel => "Save model",
        TextKey::CorrectionsAndPreferences => "Corrections & preferences",
        TextKey::ConfirmAction => "Confirm action",
        TextKey::ImportReviewedSamples => "Import reviewed samples",
        TextKey::ModelEvolution => "Model evolution",
        TextKey::ModelSettings => "Model settings",
        TextKey::ConfirmRemoval => "Confirm removal",
        TextKey::DeleteAgentDataWarning => {
            "This also deletes the associated model-specific memories, skills, schedules and tool permissions. Board jobs and workspace Markdown files stay on this device. "
        }
        TextKey::DeleteModelTrainingWarning => {
            "This also deletes the model’s training samples and adapters. "
        }
        TextKey::BindingSettings => "Binding settings",
        TextKey::RemoveBinding => "Remove binding",
        TextKey::UninstallGlobally => "Uninstall globally",
        TextKey::SkillsAndVersions => "Skills & versions",
        TextKey::CompareVersions => "Compare versions",
        TextKey::PublishGlobalSkill => "Publish to the global library",
        TextKey::ExportSkill => "Export skill",
        TextKey::LocalImport => "Local import",
        TextKey::LocalExtension => "Local extension",
        TextKey::ExtensionType => "Extension type",
        TextKey::SkillManifest => "Skill · SKILL.md",
        TextKey::PluginManifest => "Plugin · openclaw.plugin.json",
        TextKey::ExtensionDirectory => "Extension folder",
        TextKey::AbsolutePath => "Enter an absolute path",
        TextKey::ImportDirectoryHint => {
            "Only this folder will be copied. Check it for private files first."
        }
        TextKey::Next => "Next",
        TextKey::PluginSettings => "Plugin settings",
        TextKey::PluginSettingsHint => {
            "This JSON object applies only to this agent. Enter {} to clear it. Removing the binding, changing versions or stopping the service clears the settings."
        }
        TextKey::ApplySettings => "Apply settings",
        TextKey::ConfirmInstall => "Confirm installation",
        TextKey::InstallPluginWarning => {
            "Plugins may run local code. Installing a package accepts its declared capabilities. Verify the source first. The plugin will be added to the global library without binding it to an agent."
        }
        TextKey::InstallSkillWarning => {
            "Skills may include third-party instructions and files. Installation adds the skill to the global library. The model receives its contents only after you enable it."
        }
        TextKey::TrustAndInstall => "Trust and install",
        TextKey::EnablePlugin => "Enable plugin",
        TextKey::RegisteredByPlugin => "Registered dynamically by the plugin",
        TextKey::EnablePluginWarning => {
            "This agent can call the plugin automatically. It runs in a local read-only sandbox with no network access, file writes or child processes. Enable only trusted plugins."
        }
        TextKey::TrustAndEnable => "Trust and enable",
        TextKey::Close => "Close",
        // documents/pages
        TextKey::Identity => "Identity",
        TextKey::IdentityNote => "Set the agent’s identity and card description.",
        TextKey::IdentityScope => {
            "A line beginning with “Description:” appears on the agent card. {{name}} stands for the current name. Collaboration, messaging channels and board jobs also use this identity."
        }
        TextKey::IdentityExample => {
            "Description: Summarize the agent’s responsibilities in one sentence."
        }
        TextKey::Personality => "Personality",
        TextKey::PersonalityNote => "Describe the agent’s voice, judgment and boundaries.",
        TextKey::PersonalityScope => {
            "Applies to chats, collaboration, messaging channels and board jobs. Keep private details and secrets out of this file."
        }
        TextKey::PersonalityExample => "Keep answers brief and distinguish facts from assumptions.",
        TextKey::WorkingRules => "Working rules",
        TextKey::WorkingRulesNote => {
            "Define responsibilities, workflows and delivery requirements."
        }
        TextKey::WorkingRulesScope => {
            "Collaboration, messaging channels and board jobs also follow these rules. Configure tools under Agents → Tools & permissions."
        }
        TextKey::WorkingRulesExample => "Verify results before delivery.",
        TextKey::UserPreferences => "Preferences",
        TextKey::PreferencesNote => {
            "Record how you like to be addressed and how you prefer to communicate."
        }
        TextKey::PreferencesScope => {
            "Chats and manual tasks without delivery send this to the current model, even when learning is paused."
        }
        TextKey::PreferencesExample => "Start with the conclusion.",
        TextKey::LongTermMemory => "Long-term memory",
        TextKey::MemoryNote => {
            "Record only facts and decisions suitable for sharing across models."
        }
        TextKey::MemoryScope => {
            "Chats and manual tasks without delivery send the full text to the current model. Pausing learning disables this."
        }
        TextKey::MemoryExample => "Record facts and agreements worth keeping.",
        TextKey::JournalNote => "Track progress, decisions and to-dos by date.",
        TextKey::JournalScope => {
            "Chats and manual tasks without delivery search the last 14 days and send matches to the current model. Pausing learning disables this."
        }
        TextKey::JournalExample => "What’s worth remembering today?",
        TextKey::Bootstrap => "Onboarding",
        TextKey::BootstrapNote => "Cleared after the next successful chat. Leave blank to skip.",
        TextKey::BootstrapScope => {
            "Fill this in again to restart onboarding. Skill commands, collaboration and scheduled tasks skip it."
        }
        TextKey::BootstrapExample => {
            "When we first talk, ask what responsibilities I’d like you to take on."
        }
        // documents/editor
        TextKey::PreviousDay => "Previous day",
        TextKey::JournalDate => "Journal date",
        TextKey::NextDay => "Next day",
        TextKey::Today => "Today",
        TextKey::OtherDraftDates => "Drafts for other dates",
        TextKey::ExitFocusMode => "Exit focus mode (Esc)",
        TextKey::FocusMode => "Focus mode",
        TextKey::CopyFilePath => "Copy file path",
        TextKey::ViewScope => "See where this applies",
        TextKey::Scope => "Where this applies",
        TextKey::HideDescription => "Hide details",
        TextKey::Edit => "Edit",
        TextKey::Preview => "Preview",
        TextKey::OverLimit => "Over limit",
        TextKey::Unsaved => "Unsaved",
        TextKey::EmptyFile => "Empty file",
        TextKey::Saved => "Saved",
        TextKey::RedoChanges => "Restore edits",
        TextKey::UndoChanges => "Undo edits",
        TextKey::SaveFile => "Save file",
        TextKey::SaveFileShortcut => "Save current file ⌘ S",
        TextKey::Save => "Save",
        TextKey::FileChangedWarning => "The file changed on disk. You’re viewing your draft.",
        TextKey::ViewDiskContent => "View file on disk",
        TextKey::LoadDiskVersion => "Load from disk",
        TextKey::KeepEditingDraft => "Keep editing draft",
        TextKey::FileContent => "File contents",
        TextKey::MarkdownPreview => "Markdown preview",
        // documents/mod
        TextKey::AgentWorkspace => "Agent workspace",
        TextKey::AllAgents => "All agents",
        TextKey::BackToMemory => "Back to memory",
        TextKey::IdentityAndRules => "Identity and working rules",
        TextKey::SharedAcrossModels => "Shared across models",
        TextKey::WorkspaceFiles => "Workspace files",
        TextKey::AllFiles => "All files",
        TextKey::Reload => "Reload",
        TextKey::NoAgents => "No agents yet",
        TextKey::ReadingFile => "Reading file…",
        // center/mod
        TextKey::NewTask => "New task",
        TextKey::NewJob => "New job",
        TextKey::LearningComparison => "Learning comparison",
        TextKey::RetrievalAndSuggestions => "Retrieval and model suggestions",
        TextKey::NewPrivateSkill => "New private skill",
        TextKey::EditPrivateSkill => "Edit private skill",
        TextKey::NewModelMemory => "New model-specific memory",
        TextKey::EditModelMemory => "Edit model-specific memory",
        TextKey::DeleteEntry => "Delete entry",
        TextKey::DeleteEntryWarning => {
            "This deletes the entry and its revision history. Saved chats are unchanged."
        }
        TextKey::ConfirmDelete => "Confirm deletion",
        TextKey::ConfigureTools => "Configure tools",
        TextKey::ConnectMessagingChannel => "Connect a channel",
        TextKey::DeleteSchedule => "Delete schedule",
        TextKey::DeleteScheduleWarning => {
            "No new tasks will be scheduled. Running tasks and existing chats will be kept."
        }
        TextKey::ChooseAgentModelFirst => "Choose a model for this agent",
        TextKey::ConnectModelFirst => "Connect a model to use this feature.",
        TextKey::ChooseModel => "Select model",
        TextKey::Refresh => "Refresh",
        TextKey::NoModelSelected => "No model selected",
        // center/board
        TextKey::BackgroundMode => "Background service",
        TextKey::BackgroundEnabledHint => {
            "Scheduling continues when windows close. On Windows, quit from the tray. Credentials are session-only unless saved to the system credential store."
        }
        TextKey::BackgroundDisabledHint => {
            "The service stops when you quit. Enable it to keep schedules and board jobs running while signed in to this device."
        }
        TextKey::DisableBackground => "Disable",
        TextKey::EnableBackground => "Enable",
        TextKey::SharedBoardHint => {
            "Agents using the same model share a board. Writes and commands require approval."
        }
        TextKey::RunHistoryHint => {
            "Task chats for this agent and model, plus recent board jobs for the same model."
        }
        TextKey::TaskSchedulesHint => {
            "Schedule one-time or recurring tasks and invite other agents to collaborate."
        }
        TextKey::TaskOverviewHint => {
            "Pending actions across models, this agent’s schedules and recent jobs for the current model."
        }
        TextKey::NoJobs => "No jobs yet",
        TextKey::NewJobHint => {
            "Paste your materials and pick an agent. After review, you can pass the result to another agent."
        }
        TextKey::NeedsAttention => "Needs attention",
        TextKey::QueuedAndRunning => "Active",
        TextKey::FinishedJobs => "Closed jobs",
        TextKey::TaskChats => "Task chats",
        TextKey::NoTaskChats => "No task chats yet",
        TextKey::InProgress => "Running",
        TextKey::Pending => "Pending",
        TextKey::Scheduled => "Scheduled",
        TextKey::Finished => "Finished",
        TextKey::Upcoming => "Up next",
        TextKey::Repeating => "Recurring",
        TextKey::Once => "Once",
        TextKey::NoUpcomingTasks => "No pending or upcoming tasks",
        TextKey::NewTaskHint => {
            "Run a task now, schedule a collaboration or submit a board job for review."
        }
        TextKey::BackgroundActive => "Enabled. Tasks continue when windows close.",
        TextKey::BackgroundInactive => {
            "Disabled. Scheduling stops when you close all desktop windows."
        }
        TextKey::ManageBoard => "Manage board",
        TextKey::AwaitingApproval => "Awaiting approval",
        TextKey::AwaitingAcceptance => "Awaiting review",
        TextKey::AwaitingRecovery => "Awaiting recovery",
        TextKey::WaitingForDependency => "Waiting for prerequisite",
        TextKey::Accepted => "Accepted",
        TextKey::Returned => "Returned",
        TextKey::DependencyBlocked => "Prerequisite blocked",
        TextKey::Cancelled => "Canceled",
        TextKey::Interrupted => "Interrupted",
        TextKey::ApproveOperation => "Approve once",
        TextKey::AcceptJob => "Accept",
        TextKey::ReturnJob => "Return",
        TextKey::ResumeFromCheckpoint => "Resume from checkpoint",
        TextKey::CancelJob => "Cancel job",
        TextKey::RunDateCommand => "Run /bin/date -u",
        TextKey::RunUnameCommand => "Run /usr/bin/uname -sm",
        TextKey::RunSortCommand => "Sort and deduplicate a copy with /usr/bin/sort -u",
        TextKey::RunLineCountCommand => "Count newlines in a copy with /usr/bin/wc -l",
        TextKey::Reply => "Reply",
        TextKey::Reason => "Reason",
        TextKey::SystemQuery => "System info",
        TextKey::UtcTime => "UTC time",
        TextKey::CountNewlines => "Count newlines",
        TextKey::SortUnique => "Sort and deduplicate",
        TextKey::FileCopy => "File copy",
        TextKey::TaskRole => "Task and workspace role",
        TextKey::AddFollowUpJob => "Add follow-up job",
        TextKey::RetryWithEdits => "Edit and retry",
        TextKey::ChatTask => "Chat task",
        TextKey::BoardJob => "Board job",
        TextKey::Assignee => "Assignee",
        TextKey::Deliverables => "Deliverables",
        TextKey::OptionalSourceCopy => "Copy of materials (optional)",
        TextKey::Prerequisite => "Prerequisite",
        TextKey::QueueNow => "Queue now",
        TextKey::ExecutionPermissions => "Execution permissions",
        TextKey::SourceCopyOnly => "Process only a copy of the materials",
        TextKey::AllowSort => "Also sort and deduplicate (sort -u)",
        TextKey::AllowLineCount => "Also count newlines (wc -l)",
        TextKey::AllowSystemQuery => "Also get system info (uname -sm)",
        TextKey::AllowUtcTime => "Also get UTC time (date -u)",
        TextKey::JobExecutionHint => {
            "Can read source.txt and write result.md. Once accepted, the prerequisite’s output or reply is appended to the materials. A retry creates a new job. Check previous actions first."
        }
        TextKey::SubmitJob => "Submit job",
        // center/tasks
        TextKey::ScheduleScopeHint => {
            "All schedules for this agent keep their original model. Enable background runs on the board. Missed runs are made up only once."
        }
        TextKey::NoSchedules => "No schedules yet",
        TextKey::CollaboratorHint => {
            "Choose collaborators to have this agent assign subtasks and summarize their responses."
        }
        TextKey::SchedulingStoppedSuffix => " · Scheduling stopped",
        TextKey::DeliverResultsSuffix => " · Deliver results",
        TextKey::ViewChat => "View chat",
        TextKey::PauseSchedule => "Pause schedule",
        TextKey::ResumeWithDelivery => "Confirm channel and resume",
        TextKey::ResumeSchedule => "Resume schedule",
        TextKey::Retrying => "Retrying",
        TextKey::CollaborationRetryPending => "Retry needed",
        TextKey::FileIssueNameOccupied => "Folder name already in use",
        TextKey::FileIssueRegistered => "Agent folder already registered",
        TextKey::FileIssueInvalidName => {
            "Use a lowercase folder name starting with a letter, with optional digits and hyphens"
        }
        TextKey::FileIssueDirectoryRequired => "Specify an agent folder and use kind=directory",
        TextKey::FileIssueInvalidArguments => "Invalid tool arguments",
        TextKey::FileIssueAlreadyExists => {
            "Target already exists and cannot be overwritten by create"
        }
        TextKey::FileIssueNotFound => "File or parent folder not found",
        TextKey::FileIssuePermissionDenied => "Folder access denied",
        TextKey::FileIssueInvalidPath => "Invalid or protected path",
        TextKey::RunFailed => "Failed",
        TextKey::Completed => "Completed",
        TextKey::ScheduledTask => "Scheduled task",
        TextKey::ManualTask => "Manual task",
        // center/stats
        TextKey::UninstalledExtension => "Uninstalled extension",
        TextKey::RunStatsHint => {
            "Based on chats with this agent and model. Match and false trigger rates count only automatic matches you rated. A task succeeds when the whole turn finishes without tool errors. Feedback counts for each skill in the turn."
        }
        TextKey::EmptyStatsHint => {
            "Results appear here by version after use. Chain skills with /skill1+skill2."
        }
        TextKey::InvocationCount => "Calls",
        TextKey::MatchRate => "Match rate",
        TextKey::FalseTriggerRate => "False trigger rate",
        TextKey::TaskSuccessRate => "Task success rate",
        // center/agents
        TextKey::NoServices => "No services added",
        TextKey::ToolPermissions => "Tool permissions",
        TextKey::ToolPermissionsHint => {
            "Configured per agent and model. MCP supports local and remote services."
        }
        TextKey::McpServices => "MCP servers",
        TextKey::Browser => "Browser",
        TextKey::NoAllowedPages => "No pages allowed yet",
        TextKey::DeviceNodes => "Device nodes",
        TextKey::Unauthorized => "Unauthorized",
        TextKey::MacDesktop => "macOS desktop",
        TextKey::DesktopAuthorized => "Can open approved apps and create drafts",
        TextKey::ChannelScopeHint => {
            "One recipient per service. Use the system credential store to reconnect on restart. Channels keep their original model."
        }
        TextKey::DisconnectChannel => "Disconnect",
        TextKey::ConnectChannel => "Connect channel",
        TextKey::PrivateChatBotHint => {
            "Read and reply to direct messages from selected users and deliver task results."
        }
        TextKey::WechatIlink => "WeChat iLink",
        TextKey::WechatHint => "Read and reply to direct messages from selected users.",
        TextKey::FeishuApp => "Feishu custom app",
        TextKey::FeishuChatHint => {
            "Read and reply to messages from selected users in a specific chat."
        }
        TextKey::FeishuGroupBot => "Feishu group bot",
        TextKey::DeliveryOnlyHint => "Deliver only results explicitly marked for delivery.",
        TextKey::Disconnected => "Disconnected",
        TextKey::IsolatedModeSummary => {
            "Role and current question only. Local memory, tools, learning and collaboration are off."
        }
        TextKey::NeverChecked => "Never checked",
        TextKey::BindingDisabled => "Binding disabled",
        TextKey::PluginTools => "Plugin tools",
        TextKey::KnowledgeModeSummary => {
            "Text skills and verified materials only. External tools, scripts and collaborator tools are off."
        }
        TextKey::InteractiveDesktop => "Desktop actions · Interactive chat only",
        TextKey::RestrictedWebTools => "Restricted browser",
        TextKey::Authorized => "Authorized",
        TextKey::PerCallApproval => "Ask every time",
        TextKey::NoSkillsOrTools => "No skills or tools bound",
        TextKey::BindingScopeHint => {
            "Shows saved bindings. Connections, dependencies and step permissions are checked again at runtime."
        }
        TextKey::MissingDescription => "Add a description in the identity file.",
        TextKey::EditDescription => "Edit description",
        TextKey::ModelNotConnected => "No model connected",
        TextKey::ModelDataScopeHint => {
            "Each model keeps separate memories, skills, schedules and permissions. The workspace and extension bindings carry over when you switch models."
        }
        TextKey::IsolatedLearningHint => "Isolated Q&A does not read or update learning records.",
        TextKey::LearningEnabled => "Learning is on. Feedback stays with this agent.",
        TextKey::PrivateSkill => "Private skills",
        TextKey::PrivateSkillHint => {
            "For this agent and model only. Publish to the global library so other agents can bind their own copies."
        }
        TextKey::SkillPerformance => "Skill performance",
        TextKey::WorkspaceSkills => "Workspace skills",
        TextKey::SkillDirectory => "Skill directory",
        TextKey::WorkspaceSkillsHint => {
            "Add a SKILL.md file in a separate folder for each skill. Disabling a skill creates a disabled file beside it."
        }
        TextKey::ExtensionBindings => "Marketplace extensions",
        TextKey::CurrentBindingsOnly => "Bound only",
        TextKey::AddFromInstalled => "Add installed",
        TextKey::BrowseMarketplace => "Browse marketplace",
        // center/forms
        TextKey::SkillName => "Skill name",
        TextKey::MemoryTitle => "Memory title",
        TextKey::SkillNameExample => "e.g. review-report",
        TextKey::MemoryTitleExample => "e.g. Project conventions",
        TextKey::SkillInstructions => "When to use it and steps to follow",
        TextKey::MemoryContent => "Memory content",
        TextKey::AllowedTools => "Allowed tools",
        TextKey::AllowedToolsHint => "Separate tool names with spaces. Leave blank for text only.",
        TextKey::SkillUsageHint => {
            "Run with /skill-name arguments or let the agent use it when relevant. Only authorized tools are available."
        }
        TextKey::PrioritizeMemory => "Prioritize this memory",
        TextKey::MemoryPrivacyHint => {
            "Takes effect on save. Referenced content is sent to the current model. Leave out credentials."
        }
        TextKey::SaveAndEnable => "Save and enable",
        TextKey::TaskContent => "Task",
        TextKey::TaskPlaceholder => "Describe your goal and deliverables",
        TextKey::OptionalCollaborators => "Collaborators (optional)",
        TextKey::CollaboratorPermissionsHint => {
            "Each turn allows up to 32 assignments, with 12 running at once. Collaborators use their own unattended file permissions. In manual tasks without delivery or sequential review, authorized collaborators can invite others. Sequential review disables collaborator tools."
        }
        TextKey::AllowCollaboratorTools => {
            "Also allow plugins, MCP and web tools for collaborators"
        }
        TextKey::CollaboratorToolsHint => {
            "For this run, collaborators can use their approved plugins, MCP servers and web pages. The lead agent receives tool results. Chat history, device and desktop permissions stay private."
        }
        TextKey::ScheduleTask => "Schedule",
        TextKey::InitialDelay => "Initial delay (minutes)",
        TextKey::RepeatInterval => "Repeat every (minutes, 0 for once)",
        TextKey::SchedulePermissionsHint => {
            "Scheduled tasks use this agent’s memory and authorized tools except desktop actions. Schedules keep their original model."
        }
        TextKey::SaveSchedule => "Save schedule",
        TextKey::RunNow => "Run now",
        TextKey::DeviceAliases => "Device nodes (one SSH alias per line)",
        TextKey::DeviceAuthorizationHint => {
            "Only authorize devices with verified host keys. Chats can use SSH to query status, read materials and ask questions. Install xihe-node on each remote device."
        }
        TextKey::AllowedPages => "Allowed web page",
        TextKey::BrowserSteps => "Browser steps (JSON array)",
        TextKey::BrowserStepsHint => {
            "Supports read, wait, fill and click. Leave blank to read the page body. Only GET requests to the specified URL are allowed. Redirects and other resources are blocked. Requires Chrome and Playwright in ~/.local/share/xihe/browser."
        }
        TextKey::AllowDesktop => "Allow desktop actions",
        TextKey::AgentDelegation => "Invite other agents",
        TextKey::DelegatedTools => "Allow external tools when invited",
        TextKey::DelegatedToolsHint => {
            "When invited dynamically in standard collaboration, this agent can use the plugins, MCP tools and web pages enabled for its model. Manual chat prompts for approval as needed. Other modes allow only automatic MCP items. Plan mode disables external tools."
        }
        TextKey::OutputSchema => "Collaborator result schema",
        TextKey::OutputSchemaHint => {
            "Optional JSON Schema (Draft 2020-12). Each contributor’s result is validated separately. The final reviewer still uses the PASS rule."
        }
        TextKey::InvalidSchemaObject => "Enter a JSON object for the result schema",
        TextKey::InvalidSchemaRule => {
            "Invalid result schema. Only local references are supported. Check"
        }
        TextKey::SchemaNeedsPeer => "Select a collaborator to use a result schema",
        TextKey::BranchLimit => {
            "Each turn allows up to 32 assignments, including follow-ups and nested tasks"
        }
        TextKey::ResultMismatch => "The result failed schema validation at",
        TextKey::InvalidJsonResult => "The collaborator did not return valid JSON",
        TextKey::DelegationHint => {
            "In standard collaboration, this agent can invite others even when working on a subtask. Invitations need no confirmation. Collaborators use their own unattended file permissions. Model charges may apply."
        }
        TextKey::ChatFileAccess => "File access in chat and manual tasks",
        TextKey::AskBeforeChanges => "Ask before each change",
        TextKey::ChatFileHint => {
            "Manual chats ask before writes and allow reads within granted folders. Access to all folders includes creating, renaming and deleting agents. Deletion clears their schedules and permissions."
        }
        TextKey::AutomaticAgentWrites => "Unattended file access",
        TextKey::OwnAgentFiles => "This agent’s workspace",
        TextKey::AllAgentFiles => "All agent folders, including creation and removal",
        TextKey::AutomaticAgentHint => {
            "Schedules, channel messages, approved device questions and subtasks use the executing agent’s file permissions. In Manual chats, collaborators can read authorized files and need approval for writes. Enable only for trusted sources."
        }
        TextKey::BasicFiles => {
            "In collaboration mode agents can list, read, create, write, edit, delete, move and search their own files by default. File contents are sent to the current model when read."
        }
        TextKey::FileRoots => "Authorized external folders (one per line)",
        TextKey::FileRootsHint => {
            "Enter existing absolute paths or paths under ~/. Access includes editing and deleting files in subfolders, including unattended runs when enabled. Remove a path and save to revoke access."
        }
        TextKey::DesktopActionsHint => {
            "Manual tasks and chats can open Calculator, Calendar, Finder or TextEdit, or create plain text drafts. After saving, the model can call selected tools directly."
        }
        TextKey::SaveToolPermissions => "Save permissions",
        TextKey::IlinkBotToken => "iLink bot token",
        TextKey::BotToken => "Bot token",
        TextKey::BotWebhook => "Bot webhook URL",
        TextKey::Service => "Service",
        TextKey::WechatUser => "Allowed WeChat user (…@im.wechat)",
        TextKey::FeishuChatAndSender => "Feishu chat and sender (oc_…:ou_…)",
        TextKey::ChannelBotHint => {
            "New text from the selected user runs with unattended file access and replies in the same chat. Group replies are visible to all members. Start a private chat before sending WeChat notifications."
        }
        TextKey::PrivateChatUserId => "Allowed direct message user ID",
        TextKey::PrivateChatHint => {
            "The selected user’s new direct messages go to the current model and receive automatic replies. Each message runs independently with unattended file permissions."
        }
        TextKey::TaskDeliveryHint => {
            "Only tasks explicitly marked for delivery send results. Credentials are kept out of the workspace."
        }
        TextKey::AuthorizeConnection => "I verified the recipient and authorize this connection",
        TextKey::ConfirmConnection => "Connect",
        TextKey::LocalEmbeddingService => "Local embeddings (port/model)",
        TextKey::EmbeddingServiceHint => {
            "Sends the question and candidate content to /v1/embeddings on the specified local port. Uses keyword and character matching if blank or timed out."
        }
        TextKey::SearchOtherChats => "Search other chats for this agent and model",
        TextKey::HistoryRetrievalHint => {
            "Selects excerpts from up to 64 past exchanges. Up to 5 items, including memories, are sent to the current model."
        }
        TextKey::EnableToolSuggestions => "Enable local LoRA tool suggestions",
        TextKey::ToolSuggestionsHint => {
            "Train and evaluate an adapter in Model evolution first. The adapter suggests only authorized tools and parameters. The current model decides whether to use them."
        }
        TextKey::SaveRetrievalSettings => "Save retrieval settings",
        TextKey::CheckEvaluationFields => "Check the question and answer fields on each line",
        TextKey::EvaluationQuestions => "Evaluation questions (one JSON object per line, up to 8)",
        TextKey::EvaluationHint => {
            "Sends two requests per question to compare the workspace role alone with added learning hints, memories and skills. Charges may apply. References stay local. Optionally set rule to exact, contains (all lines) or json. No local tools run or learning records are saved."
        }
        TextKey::Evaluating => "Evaluating…",
        TextKey::StartEvaluation => "Run comparison",
        // center/knowledge
        TextKey::FrequentPrivateMemory => "Private memory · Priority",
        TextKey::PrivateMemory => "Private memory",
        TextKey::DisabledSuffix => " · Disabled",
        TextKey::ViewPreviousVersion => "View previous version",
        TextKey::TextOnly => "Text only",
        TextKey::ApproveDraft => "Accept",
        TextKey::DiscardDraft => "Discard draft",
        TextKey::EditDraft => "Edit draft",
        TextKey::Disable => "Disable",
        TextKey::Enable => "Enable",
        TextKey::CopyToSharedMemory => "Copy to shared memory",
        TextKey::PublishGlobally => "Publish globally",
        TextKey::RestorePreviousVersion => "Restore previous version",
        TextKey::Delete => "Delete",
        TextKey::SharedMemory => "Shared memory",
        TextKey::SharedMemoryHint => {
            "This agent keeps its long-term memory and journal when you change models."
        }
        TextKey::ModelMemory => "Model-specific memory",
        TextKey::ModelMemoryHint => {
            "Used only by this agent with the selected model. Copy entries to shared memory to reuse them."
        }
        TextKey::ReviewDrafts => "Review drafts",
        TextKey::FeedbackReview => "Feedback review",
        TextKey::LearningPausedHint => {
            "Learning is paused for this agent. Memory and skills are also paused."
        }
        TextKey::FeedbackReviewHint => {
            "The current model reviews positive feedback and skill corrections. New memories and skill edits take effect after your approval."
        }
        TextKey::DisableFeedbackReview => "Disable review",
        TextKey::EnableFeedbackReview => "Enable review",
        TextKey::KeywordSearch => "Keyword and character matching",
        TextKey::SemanticSearch => "Keyword and local semantic search",
        TextKey::SearchHistorySuffix => ", search past exchanges",
        TextKey::ToolSuggestionsSuffix => ", use tool suggestions",
        TextKey::ConfigureRetrieval => "Configure retrieval",
        TextKey::Comparison => "Comparison",
        TextKey::SearchPrivateSkills => "Search private skills",
        TextKey::NoPrivateSkills => "No private skills yet",
        TextKey::SearchDrafts => "Search memory and skill drafts",
        TextKey::NoPendingDrafts => "No drafts to review",
        TextKey::SearchModelMemory => "Search model-specific memory",
        TextKey::NoModelMemory => "No model-specific memories yet",
        TextKey::NewSkill => "New skill",
        TextKey::NewMemory => "New memory",
        TextKey::NoMatchingEntries => "No matching entries",
        // center/mcp
        TextKey::NotTested => "Untested",
        TextKey::Connecting => "Connecting…",
        TextKey::DefinitionsChangedSuffix => ". Definitions changed. Select items again.",
        TextKey::BrowserApprovalPending => {
            "Complete authorization in your browser within 3 minutes"
        }
        TextKey::AuthorizationSucceeded => "Authorized. Test the connection.",
        TextKey::TemporaryCredentialsCleared => {
            "Temporary credentials cleared. Import again or authorize."
        }
        TextKey::Resources => "Resource",
        TextKey::Templates => "Template",
        TextKey::Tools => "Tool",
        TextKey::AutomaticCall => "Allow automatically",
        TextKey::Enabled => "Enabled",
        TextKey::TrustCommandWarning => {
            "I trust this command. Discovery runs it with my user privileges, including network access, file reads and writes, and starting processes."
        }
        TextKey::BrowserAuthorization => "Authorize in browser",
        TextKey::DiscoverTools => "Discover tools",
        TextKey::Reconnect => "Reconnect",
        TextKey::ClearTemporaryCredentials => "Clear temporary credentials",
        TextKey::Remove => "Remove",
        TextKey::ServiceLimit => "Up to 8 servers per group",
        TextKey::DuplicateService => "Name in use. Remove the existing server first.",
        TextKey::ServiceSelectionHint => {
            "Select up to 20 items per server. By default, each call needs approval. Automatic calls are also available to scheduled tasks and authorized collaborators. Changes apply to new requests after saving."
        }
        TextKey::AddService => "Add server",
        TextKey::NodeSandbox => "Local Node.js · Read-only sandbox",
        TextKey::RemoteStreamableHttp => "Remote Streamable HTTP",
        TextKey::ImportMcpServers => "Import mcpServers JSON",
        TextKey::ServiceName => "Server name",
        TextKey::ServiceNameExample => "e.g. docs",
        TextKey::McpEntry => "MCP server entry point",
        TextKey::ServerPathExample => "/dedicated-folder/server.mjs",
        TextKey::ServerDirectoryHint => {
            "The server can read its entry point’s folder. Use a dedicated folder."
        }
        TextKey::LocalHttpHint => {
            "Loopback HTTP is allowed locally. Import JSON for credentials or OAuth."
        }
        TextKey::ServiceConfiguration => "Server configuration",
        TextKey::McpConfigurationHint => {
            "Supports command, args, env, url and headers. OAuth uses clientId, scope and port. Only env and headers are kept in memory. Keep secrets out of commands and arguments."
        }
        TextKey::ImportConfiguration => "Import settings",
        // Built-in packages only. User-installed extensions keep their own metadata.
        TextKey::WorldClock => "World Clock",
        TextKey::WorldClockSummary => "Look up the date and time here or in other time zones.",
        TextKey::WorldClockDescription => {
            "Let the agent check local time and time zones worldwide."
        }
        TextKey::MeetingMinutes => "Meeting Minutes",
        TextKey::MeetingMinutesDescription => {
            "Summarize decisions, action items, owners and open questions."
        }
        TextKey::ProposalReview => "Proposal Review",
        TextKey::ProposalReviewSummary => {
            "Check assumptions, risks and omissions and suggest improvements."
        }
        TextKey::ProposalReviewDescription => {
            "Review assumptions, risks and gaps in proposals and launch plans. Prioritize fixes by impact."
        }
        TextKey::Local => "Local",
        // market
        TextKey::Plugin => "Plugins",
        TextKey::BoundVersionUnavailable => "Bound version unavailable",
        TextKey::Unbound => "Unbound",
        TextKey::Disabled => "Disabled",
        TextKey::OffMarker => " (off)",
        TextKey::NoManualCommand => " (no manual command)",
        TextKey::NonDefaultVersionSuffix => " · Non-default version",
        TextKey::AddBinding => "Add binding",
        TextKey::GatewayRequired => {
            "Requires the OpenClaw runtime. Use this built-in plugin through the gateway."
        }
        TextKey::GatewayBuiltin => "Gateway plugin",
        TextKey::Installed => "Installed",
        TextKey::Install => "Install",
        TextKey::NoInstalledMatches => "No matching installed extensions",
        TextKey::Search => "Search",
        TextKey::SearchExtensions => "Search extensions",
        TextKey::SearchInstalledExtensions => "Search installed extensions",
        TextKey::SearchCatalog => "Search ClawHub and local extensions",
        TextKey::All => "All",
        TextKey::SortByName => "By name",
        TextKey::SortRecommended => "Top picks",
        TextKey::CurrentBindings => "Current bindings",
        TextKey::GlobalSkillLibrary => "Global library",
        TextKey::ViewGlobalSkillLibrary => "View global library",
        TextKey::ReadingExtensions => "Reading extensions…",
        TextKey::BackToLocal => "Back to local",
        TextKey::SearchClawHub => "Search ClawHub",
        TextKey::BrowseClawHub => "Browse ClawHub",
        TextKey::ClawHubCliRequired => {
            "Without the OpenClaw CLI, only verified single-file SKILL.md downloads are supported."
        }
        TextKey::LoadingClawHub => "Loading ClawHub…",
        TextKey::Retry => "Retry",
        TextKey::LoadMore => "Load more",
        TextKey::LoadMoreClawHub => "Load more from ClawHub",
        TextKey::SearchLimit => "Search limit reached. Try a more specific keyword.",
        TextKey::NoLocalMatches => "No local matches. Press Enter to search ClawHub.",
        TextKey::NoMatches => "No matches",
        TextKey::AllResultsShown => "All results shown",
        // skills
        TextKey::LocalSnapshot => "Local snapshot",
        TextKey::ManualCall => "Manual",
        TextKey::AutoMatch => "Automatic matching",
        TextKey::NoSlashCommandSuffix => " · No slash command",
        TextKey::ExtensionRemoved => "Extension removed",
        TextKey::PrivateSkillSnapshot => {
            "Private skill snapshot · Republish the original entry to update the global version"
        }
        TextKey::ScriptApprovalHint => {
            "Only available by explicit request in interactive chats. Runs in the system sandbox after approval. Dependencies are never installed automatically."
        }
        TextKey::CheckUpdatesHint => {
            "Checking for updates fetches a copy from the original source. Multi-file extensions use the local OpenClaw CLI. Your current version stays in place until you confirm."
        }
        TextKey::Checking => "Checking…",
        TextKey::CheckUpdates => "Check for updates",
        TextKey::RecheckDependencies => "Recheck dependencies",
        TextKey::RollbackVersion => "Roll back version",
        TextKey::VersionChanges => "Version changes",
        TextKey::UpToDate => "Already up to date",
        TextKey::AddedSkill => "New skills",
        TextKey::GlobalVersionHint => {
            "Changes only the global default. Existing bindings retain their versions and settings. Switch versions separately in each agent’s binding settings."
        }
        TextKey::ConfirmRollback => "Confirm rollback",
        TextKey::ConfirmUpdate => "Confirm update",
        TextKey::BackToDetails => "Back to details",
        TextKey::EntryRemoved => "Entry removed",
        TextKey::PublishSkillHint => {
            "Copy this content to the local global library for other agents to bind independently. Drafts, feedback, history and permissions stay private. Republishing updates the default version and keeps existing bindings on their versions. The original agent keeps its private skill. Only one skill with this name can be enabled per agent."
        }
        TextKey::ConfirmPublish => "Publish",
        TextKey::NewDirectoryPath => "Absolute path for a new folder",
        TextKey::ExportSkillHint => {
            "Creates a folder and writes SKILL.md. Extension skills include bundled public files and scripts. Private skills include only the published version. Reinstall via Local import in the marketplace."
        }
        TextKey::ConfirmExport => "Export",
        TextKey::AllowSkill => "Allow this skill",
        TextKey::ManualOnly => "Manual only",
        TextKey::AllowReferenceFiles => "Allow reading bundled reference files",
        TextKey::SkillToolPermissions => "Allowed tools (scripts always need approval)",
        TextKey::PublicOptionsHint => {
            "Public options are stored locally and sent to the model with the skill. Leave out secrets."
        }
        TextKey::AdditionalInstructions => "Additional instructions",
        TextKey::AgentInstructionsHint => "Only for this agent. Up to 4 KB. Leave out secrets.",
        TextKey::GlobalDefaultPrefix => "Global default · ",
        TextKey::BoundVersion => "Bound version",
        TextKey::BindingVersionHint => {
            "Changes apply only to this agent. New bindings and switched versions start disabled. Changing versions resets permissions and instructions and clears this plugin’s session settings."
        }
        TextKey::PluginToolPermissions => "Plugin tool permissions",
        TextKey::DynamicToolsHint => {
            "Manage dynamically registered tools after first enabling the plugin"
        }
        TextKey::SaveBinding => "Save binding",
        TextKey::NoAgentBindings => "No agents are bound.",
        TextKey::ConfirmUninstall => "Uninstall globally",
        TextKey::ConfirmUnbind => "Remove binding",
        // trajectory
        TextKey::Collaborating => "Collaborating",
        TextKey::ViewCollaboratorFeedback => "View collaborator feedback",
        TextKey::CollaborationFailed => "Collaboration failed",
        TextKey::AwaitingConfirmation => "Awaiting confirmation",
        TextKey::Succeeded => "Succeeded",
        TextKey::Skipped => "Skipped",
        TextKey::AutomaticallyBlocked => "Automatically blocked, did not run",
        TextKey::DeniedNotRun => "Denied, did not run",
        TextKey::ApprovalUnavailable => "Approval unavailable, did not run",
        TextKey::ConnectionExpiredNotSent => "Disconnected, request not sent",
        TextKey::ApprovalTimedOut => "Approval timed out, did not run",
        TextKey::ApprovalCancelled => "Approval canceled, did not run",
        TextKey::VerifyInterruptedRun => "Interrupted. Verify the result.",
        TextKey::Model => "Model",
        TextKey::Context => "Context",
        TextKey::Request => "Request",
        TextKey::ContextLimitExceeded => "Context limit exceeded",
        TextKey::ReducingContext => "Request rejected. Trying a smaller context.",
        TextKey::Response => "Response",
        TextKey::UsageUnavailable => "Received. The service reported no usage.",
        TextKey::StrategyHint => "Strategy hint",
        TextKey::ReusedApproval => "Used saved approval",
        TextKey::Approval => "Approval",
        TextKey::NotApproved => "Denied",
        TextKey::ReadOnlyWorkflow => "Read-only workflow",
        TextKey::ReusedFeedback => "Reused completed feedback",
        TextKey::Collaborator => "Collaborator",
        TextKey::Done => "Finished",
        TextKey::UserFeedback => "User feedback",
        TextKey::Baseline => "Baseline",
        TextKey::CandidateCreated => "Candidate created. Awaiting validation on new tasks.",
        TextKey::CandidateWithdrawn => "Candidate withdrawn",
        TextKey::StrategyChanged => "Strategy change",
        TextKey::CurrentRun => "Run details",
        TextKey::RetryCollaborationHint => "Retry unfinished work and summarize",
        // learning
        TextKey::Helpful => "Helpful",
        TextKey::Unhelpful => "Unhelpful",
        TextKey::CheckToolArguments => "Check tool arguments",
        TextKey::VerifyAnswer => "Verify the answer",
        TextKey::AvoidDeniedRetries => "Avoid retrying denied calls",
        TextKey::AnswerBriefly => "Keep it concise",
        TextKey::ExplainSteps => "Explain the steps",
        TextKey::ResetStyle => "Restore default style",
        TextKey::AddedToTrainingSet => "Added to training set",
        TextKey::AddToTrainingSet => "Add to training set",
        TextKey::FeedbackHint => {
            "Rate each reply once. Your choice applies to future chats with this agent."
        }
        TextKey::CorrectAnswer => "Correct this reply",
        TextKey::AdjustStyleOnly => "Adjust reply style only",
        TextKey::Incomplete => "Incomplete",
        TextKey::TextReply => "Text reply",
        TextKey::Unrated => "Unrated",
        TextKey::ReusedSuffix => " · Reused",
        TextKey::NoSamples => "No samples yet",
        TextKey::DefaultStyle => "Default style",
        TextKey::ResumeLearning => "Resume learning",
        TextKey::PauseLearning => "Pause learning",
        TextKey::PausedLearningHint => {
            "Learning is paused. Saved experience is retained. Chats will neither use nor add experience while paused."
        }
        TextKey::LearningScopeHint => {
            "Feedback applies across this agent’s chats and models. Up to 64 recent tasks are saved locally."
        }
        TextKey::RecentTasks => "Recent tasks",
        TextKey::WorkflowReuse => "Workflow reuse",
        TextKey::LearningComparisonTitle => "Learning outcomes",
        TextKey::ComparisonHint => {
            "Based on recent tool tasks. Positive ratings count only for rated, error-free runs. Style preferences are excluded. Task difficulty may differ between groups."
        }
        TextKey::ReplyStyle => "Reply style",
        TextKey::ActiveWorkflow => "Active workflow",
        TextKey::None => "None",
        TextKey::PendingValidation => "Awaiting validation",
        TextKey::RolledBack => "Rolled back",
        TextKey::RecentHistory => "Recent history",
        TextKey::NoLearningHistory => {
            "No learning records yet. Rate a reply or set preferences below it after a chat."
        }
        TextKey::RollbackWorkflow => "Roll back workflow",
        TextKey::ClearLearningHistory => "Clear learning history",
        TextKey::ClearLearningWarning => {
            "Clear all experience, feedback, preferences and tool workflows for this agent? Chats, private memories and skills will remain. Old replies cannot be rated again. This cannot be undone."
        }
        TextKey::ConfirmClear => "Clear history",
        TextKey::RollbackWorkflowWarning => {
            "Roll back the current tool workflow? Future tasks will use the last verified version. Without an earlier version, workflow suggestions will stop."
        }
        // evolution
        TextKey::On => "On",
        TextKey::Off => "Off",
        TextKey::EvolutionHint => {
            "Fine-tune this model with approved examples. Only LoRA adapters are trained. The original weights stay intact."
        }
        TextKey::GlimmerPackageFound => "Glimmer inference package found (.pte)",
        TextKey::GlimmerWeightsRequired => "Glimmer 1.5 training weights required",
        TextKey::InferenceWeightsHint => {
            "The inference package supports chat only. Provide matching BF16 weights (about 59.6 GB). Agent learning remains available."
        }
        TextKey::PrepareWeights => "Prepare weights",
        TextKey::DownloadWeightsHint => {
            "Download with the Hugging Face CLI in a terminal, then reopen this panel or paste an existing path."
        }
        TextKey::CachedWeightsHint => "Local model cache found. Verify the weights version.",
        TextKey::WeightsDirectoryHint => {
            "Provide the Hugging Face directory matching the model ID, including configuration, tokenizer and safetensors weights."
        }
        TextKey::ModelWeightsDirectory => "Model weights directory",
        TextKey::WeightsPathPlaceholder => "Absolute path to local safetensors folder",
        TextKey::UseAppleGpu => "Use Apple GPU (MPS). Uncheck to use the CPU.",
        TextKey::EnableEvolutionHint => {
            "Approve samples separately and start training manually. A phased trial begins after evaluation passes. Enable tool suggestions separately under Memory & learning → Evaluation."
        }
        TextKey::CheckingTrainingEnvironment => "Checking environment and model…",
        TextKey::EnableEvolution => "Enable model evolution",
        TextKey::ClearEvolutionData => "Clear evolution data",
        TextKey::Published => "Released",
        TextKey::CanaryPercentage => "Trial · 5% of chats",
        TextKey::RevertedToOriginal => "Reverted to original service",
        TextKey::OriginalModelService => "Original model service",
        TextKey::WaitingForStatus => "Waiting for status",
        TextKey::FailedValidation => "Failed",
        TextKey::Canary => "Trial",
        TextKey::Unpublished => "Unreleased",
        TextKey::TrainingRequirements => {
            "Add positively rated exchanges or import independently reviewed samples. Each round requires at least 100 new training samples and 20 independent evaluation samples."
        }
        TextKey::TotalTrainingSamples => "Training total",
        TextKey::NewTrainingSamples => "New this round",
        TextKey::IndependentEvaluation => "Evaluation",
        TextKey::TrainingMethod => "Training method",
        TextKey::CurrentModelLora => "Current model · LoRA fine-tuning",
        TextKey::TrainingInstructions => "Training instructions",
        TextKey::CurrentService => "Current service",
        TextKey::AdapterVersion => "Adapter version",
        TextKey::RoundValidation => "Validation this round",
        TextKey::LatestTraining => "Last training run",
        TextKey::ReleaseCriteria => {
            "Only chats without tools try the adapter. Release requires at least 18 positive ratings in 20 consecutive valid ratings. Otherwise it rolls back automatically."
        }
        TextKey::ImportSamples => "Import samples",
        TextKey::TrainingAndEvaluating => "Training and evaluating…",
        TextKey::StartTraining => "Start training",
        TextKey::RefreshStatus => "Refresh status",
        TextKey::RollbackModel => "Roll back model",
        TextKey::DisableEvolution => "Disable evolution",
        TextKey::ImportSamplesHint => {
            "Paste independent, redacted question and answer pairs as one JSON object per line, up to 4 MB. About 20% are reserved for independent evaluation based on the question. Do not paste chat logs."
        }
        TextKey::ToolSampleHint => {
            "Use this format for tool examples and redact arguments. After training, enable suggestions under Memory & learning → Evaluation."
        }
        TextKey::ReviewedSamples => "Reviewed samples (JSONL)",
        TextKey::ReviewAuthorization => {
            "I verified the content and have permission to use it for training and evaluation"
        }
        TextKey::ConfirmImport => "Import",
        TextKey::TrainingConsentHint => {
            "Is this exchange correct and approved for training? Some common sensitive data is masked. Review it manually first. Samples are saved locally and kept even if you delete the chat."
        }
        TextKey::AuthorizeTraining => "Authorize for training",
        TextKey::DisableEvolutionHint => {
            "Disabling stops local training immediately. All new chats use the original service. Samples and versions are retained."
        }
        TextKey::ConfirmDisable => "Disable",
        TextKey::ClearEvolutionWarning => {
            "Permanently delete training data, evaluation data and adapter versions for this connection? Original model files and chats will remain."
        }
        TextKey::ConfirmClearEvolution => "Delete evolution data",
        TextKey::RollbackModelHint => {
            "Roll back this connection to its previous version. If none exists, use the original model service."
        }
        TextKey::TrainModelHint => {
            "Load the model locally to train and evaluate a LoRA adapter on authorized samples. If evaluation passes, 5% of eligible chats will try it, including tool suggestions if enabled."
        }
        TextKey::ConfirmTraining => "Confirm training",
        TextKey::GenerateTrainingInstructions => {
            "Generate instructions with the local training agent"
        }
        TextKey::TrainingInstructionsHint => {
            "The model chooses layers, rank and learning rate based on its architecture, device, adapters and sample count. No samples are sent during generation. Training starts only after validation and a trial with synthetic data."
        }
        TextKey::FixedTrainingParameters => {
            "Train with fixed parameters without asking the model for instructions."
        }
        TextKey::GeneratingInstructions => "Generating and validating instructions…",
        // common
        TextKey::ListSeparator => ", ",
        TextKey::EmptyMarkdown => "Nothing here yet. Switch to Edit to start writing.",
        TextKey::XiheAssistant => "Xihe Assistant",
        TextKey::SwitchLanguage => "Switch language",
        TextKey::EvaluationExample => {
            "{\"question\":\"What color marks the staging environment?\",\"answer\":\"Blue\"}"
        }
        TextKey::ToolCallExample => {
            "{\"question\":\"Time in Tokyo\",\"tools\":[\"world_clock\"],\"tool_call\":{\"name\":\"world_clock\",\"arguments\":{\"zone\":\"Asia/Tokyo\"}}}"
        }
        TextKey::ReferenceAnswerExample => {
            "{\"question\":\"Question\",\"answer\":\"Reference answer\"}"
        }
        TextKey::LanguageName => "English",
        TextKey::MeetingMinutesSummary => {
            "Summarize decisions, action items, owners and open questions."
        }
        // Host · runtime/model
        TextKey::InvalidContextWindow => {
            "The context window must be 1024 to 4194304 tokens, with at least 256 tokens left for input"
        }
        TextKey::FullServiceUrlRequired => "Enter the full service URL",
        TextKey::InvalidModelConnection => {
            "Enter a model ID and an HTTPS URL ending in /v1. Local services may use HTTP. Omit credentials and endpoint names."
        }
        TextKey::CheckAnthropicSettings => "Check your Anthropic settings",
        TextKey::CheckOpenAiSettings => "Check your OpenAI-compatible service settings",
        TextKey::ServiceAccessDenied => {
            "Access denied. Check your API key and authentication method."
        }
        TextKey::RateLimited => "Too many requests. Try again later.",
        TextKey::ModelEndpointNotFound => "Service path or model ID not found",
        TextKey::ModelRequestRejected => "Request rejected. Check tool support and context length.",
        TextKey::ModelTimeout => "Model response timed out",
        TextKey::IncompatibleModelResponse => {
            "Incompatible response format. Check the protocol and streaming settings."
        }
        TextKey::ModelConnectionFailed => {
            "Couldn’t connect to the model. Check the service URL and network."
        }
        // Host · runtime/mod
        TextKey::ModelOutputTruncated => {
            "The model reached its output limit. The reply was truncated."
        }
        TextKey::ModelResponseFiltered => "The model service filtered this reply",
        TextKey::ModelGenerationStopped => "The model service stopped generation",
        TextKey::IncompleteToolCall => "The model returned an incomplete tool call",
        TextKey::ReasoningLimit => "Inference limit reached for this turn",
        TextKey::EmbeddingFallback => "Embedding service unavailable. Using local search.",
        TextKey::DirectToolFailed => "Direct tool call failed",
        TextKey::ToolOutputLimit => "Tool output exceeds 96 KB",
        TextKey::UnexpectedToolCall => "Unexpected tool call in a text-only chat",
        TextKey::CheckStreamingSettings => "The model returned no text. Check streaming settings.",
        TextKey::EmptyModelReply => "The model returned no text",
        TextKey::IntermediateResultLimit => "Intermediate result exceeds 64 KB",
        TextKey::ToolRoundLimit => "Tool call round limit reached",
        TextKey::Stopped => "Stopped",
        TextKey::TaskTimeout => "Task timed out",
        // Host · runtime/context
        TextKey::ContextTooLong => "Context limit exceeded",
        // Host · runtime/team
        TextKey::InvalidCollaboratorReply => "The collaborating model returned no usable text",
        TextKey::PartialCollaboration => {
            "Some collaborators didn’t finish. Other replies were saved without summarizing or sending them."
        }
        // Host · workspace/jobs
        TextKey::ModelSelectionChanged => {
            "Choose a model first. The agent or model may have changed."
        }
        TextKey::CollaboratorCredentialsRequired => {
            "Enter credentials for the collaborating model first"
        }
        TextKey::TaskSizeLimit => "Enter a task of up to 16 KB.",
        TextKey::IsolatedCollaborationDenied => {
            "Switch modes to collaborate. Isolated Q&A disables collaboration."
        }
        TextKey::InvalidCollaborator => "Invalid collaborator",
        TextKey::DuplicateCollaborator => {
            "Choose distinct collaborators and exclude the current agent"
        }
        TextKey::IsolatedCollaborator => "A collaborator is in isolated Q&A mode",
        TextKey::CollaboratorModeRequired => "Only collaboration mode allows collaborator tools",
        TextKey::ManualDelegationOnly => "Subtask tools can only be authorized for manual runs",
        TextKey::ChatRemoved => "Chat removed",
        TextKey::NoRetryableBranch => "No branches to retry for this turn",
        TextKey::ToolConfigurationLimit => "Tool settings are too large",
        TextKey::ScheduledDelegationDenied => {
            "Scheduled tasks cannot inherit one-time subtask permissions"
        }
        // Host · workspace/board
        TextKey::WorkspaceConnectionRequired => "Create a new model connection in the workspace",
        TextKey::ReenterModelCredentials => "Re-enter your credentials in Models",
        // Host · workspace/knowledge
        TextKey::InvalidEntryContent => {
            "Enter a title up to 48 characters and a body up to 4 KB. Both are required. Leave out private keys."
        }
        TextKey::InvalidSkillName => {
            "Skill names allow only letters, digits, hyphens and underscores"
        }
        TextKey::InvalidEmbeddingModel => "Invalid embedding model name",
        TextKey::MemoryToolsDenied => "Memory entries cannot specify tools",
        TextKey::DuplicateEntry => "An entry with this name already exists. Edit it instead.",
        TextKey::MemoryLimit => "Memory limit reached. Remove some of the 256 entries first.",
        TextKey::EntryChanged => "Entry changed",
        TextKey::PreviousNameTaken => {
            "The previous name is in use. Rename the conflicting entry first."
        }
        TextKey::NoEarlierVersion => "No earlier version",
        TextKey::RefreshEntry => "Entry changed. Refresh the page.",
        TextKey::InvalidSchedule => {
            "Set an initial delay of 1 to 525600 minutes. Each model supports up to 32 schedules."
        }
        TextKey::WaitingToRun => "Waiting to run",
        TextKey::ScheduleRemoved => "Schedule removed",
        TextKey::Paused => "Paused",
        TextKey::DraftReadyForReview => "Draft ready for review",
        TextKey::NoNewContent => "Nothing new",
        TextKey::InvalidReviewResult => {
            "The review returned no usable results. Existing knowledge is unchanged."
        }
        // Host · workspace/evaluation
        TextKey::InvalidEvaluationQuestions => {
            "Provide 1 to 8 valid questions and reference answers"
        }
        TextKey::ResumeLearningFirst => "Resume learning first",
        TextKey::SingleSkillEvaluationRequired => {
            "Comparisons support one skill at a time. Split the chain into separate questions."
        }
        TextKey::EvaluationEmbeddingUnavailable => {
            "The embedding service didn’t respond. Restore it before evaluating again."
        }
        // Host · workspace/documents
        TextKey::AgentRemoved => "Agent removed",
        // Host · workspace/channels/mod
        TextKey::CheckBotCredentials => "Check the bot credentials and private chat ID",
        TextKey::MessagingUnavailable => "Messaging client unavailable",
        TextKey::ChannelConnecting => "Connecting",
        TextKey::AwaitingDelivery => "Waiting for task results",
        TextKey::MessagingConnectionFailed => "Couldn’t connect to the messaging service",
        TextKey::MessagingRequestDenied => "Request rejected. Check your credentials and network.",
        TextKey::MessageReadFailed => "Couldn’t read the message",
        TextKey::MessageResponseLimit => "Messaging response is too large",
        TextKey::InvalidMessageResponse => "Invalid messaging response",
        TextKey::MessageUnconfirmed => "Message unconfirmed",
        TextKey::PollingFailed => "Polling failed. Retrying later.",
        TextKey::ListeningToPrivateChat => "Listening for direct messages",
        TextKey::IncomingTaskFailed => "Task did not start. Check the model and credentials.",
        TextKey::ConnectChannelFirst => "Connect a channel first",
        TextKey::ConnectionExpired => "Connection expired",
        TextKey::ChannelChanged => {
            "The channel changed. Verify the recipient before resuming the schedule."
        }
        TextKey::ConnectionLost => "Disconnected",
        TextKey::BotAlreadyBound => "This bot is already bound to another agent",
        TextKey::LastDeliverySucceeded => "Last delivery successful",
        TextKey::UnconfirmedDelivery => "Delivery unconfirmed. Check the channel.",
        // Host · learning
        TextKey::ResumeAgentLearningFirst => "Resume learning for this agent first",
        TextKey::FeedbackExpired => "The learning record for this reply has expired",
        TextKey::FeedbackUnavailable => "Feedback is unavailable or has already been given",
        TextKey::NoWorkflowRollback => "No tool workflow to roll back",
        // Host · workspace/skills/bindings
        TextKey::PluginSpawnDenied => {
            "The plugin cannot start a subprocess. Use an in-process operation."
        }
        TextKey::BindingSettingsChanged => "Plugin tools changed or binding settings are too long",
        TextKey::SkillMissingInVersion => "Skill unavailable in this version",
        TextKey::AgentNotFound => "Agent not found",
        TextKey::ChooseExtensionVersion => "Select an available version of the extension",
        TextKey::ExtensionNotBound => "This agent has no binding for the extension",
        TextKey::BindPluginFirst => "Bind the matching plugin version first",
        TextKey::JsonObjectRequired => "Enter a JSON object",
        TextKey::InvalidPluginConfiguration => "Use a JSON object up to 64 KB",
        TextKey::BoundVersionMissing => "Bound version not found",
        TextKey::VersionChanged => "Version changed. Check again.",
        TextKey::DependenciesChanged => "Extension dependencies changed. Recheck them first.",
        TextKey::ReenableExtension => "The extension or its settings changed. Enable it again.",
        TextKey::BindingChanged => "Binding changed. Refresh the page.",
        // Host · workspace/skills/versions
        TextKey::NoPublishedSkill => "No published skills",
        TextKey::SkillChanged => "Skill changed. Confirm again.",
        TextKey::InvalidTempDirectory => "Invalid temporary directory",
        TextKey::RecheckExtensionDependencies => "Extension changed. Recheck dependencies.",
        TextKey::RepublishFromOriginal => {
            "Republish from Skills & plugins with the original agent and model"
        }
        TextKey::NoPreviousVersion => "No previous version",
        TextKey::RecheckExtension => "Extension changed. Check again.",
        TextKey::ExpiredVersionPreview => "Version preview expired",
        TextKey::InvalidInstallDirectory => "Invalid installation directory",
        TextKey::InstallCleanupFailed => {
            "Binding removed. Couldn’t clean up the installation directory."
        }
        TextKey::AbsoluteExportPathRequired => "Enter an absolute path for a new directory",
        TextKey::ParentDirectoryMissing => "Parent directory does not exist",
        TextKey::ExportOutsideWorkspace => "Export to a directory outside the workspace",
        TextKey::DirectoryCreationFailed => {
            "Couldn’t create the directory. Choose a new writable path."
        }
        // Host · workspace/skills/sequence
        TextKey::InvalidSkillChain => "Use /skill1+skill2 followed by the task",
        TextKey::SkillChainSizeLimit => "Chain up to 4 distinct skills",
        TextKey::MissingChainCommand => "Missing skill chain",
        // Host · extensions/mod
        TextKey::InvalidExtensionId => "Invalid extension ID",
        TextKey::ExtensionDirectoryMissing => "Extension directory missing",
        TextKey::UnknownBuiltin => "Unknown built-in extension",
        TextKey::AbsoluteLocalPathRequired => "Enter an absolute local path",
        TextKey::CheckDirectory => "Check that the directory exists",
        TextKey::UnsupportedDirectory => "Unsupported directory",
        TextKey::InvalidPath => "Invalid path",
        TextKey::ExtensionSymlinkDenied => "Remove symbolic links from the extension",
        TextKey::InvalidExtensionFiles => {
            "Local extension contains special files or exceeds the size limit"
        }
        TextKey::ExtensionFileOutOfBounds => "The extension references files outside its directory",
        // Host · extensions/registry
        TextKey::OpenClawCliMissing => {
            "OpenClaw CLI not found. You can import existing local skills and plugins directly."
        }
        TextKey::ClawHubTimeout => "ClawHub connection timed out. Try again later.",
        TextKey::InvalidClawHubId => "Invalid ClawHub ID",
        TextKey::ClawHubParseFailed => "Couldn’t parse the ClawHub response",
        TextKey::InvalidClawHubList => "Invalid list format from ClawHub",
        TextKey::InvalidSearchTerm => "Shorten or change the search term",
        TextKey::RefreshClawHub => "Browse ClawHub again",
        TextKey::ClawHubInitFailed => "Couldn’t initialize a ClawHub connection",
        TextKey::ClawHubConnectionFailed => "Couldn’t connect to ClawHub. Check your network.",
        TextKey::ClawHubReadTimeout => "ClawHub response timed out",
        TextKey::ClawHubReadFailed => "Couldn’t read the ClawHub response",
        TextKey::ClawHubResponseLimit => "ClawHub response too large",
        TextKey::ReviewExtensionSource => "Verify the source and permissions before installing",
        TextKey::MissingOpenClawDirectory => "OpenClaw didn’t return an extension directory",
        TextKey::UnknownManifest => "No supported manifest found for this extension",
        TextKey::ExtensionTypeMismatch => "Choose the extension type matching the directory",
        // Host · extensions/manifest
        TextKey::ManifestSizeLimit => "Extension manifest or skill exceeds 256 KB",
        TextKey::MissingSkillFrontMatter => "SKILL.md needs YAML front matter",
        TextKey::SkillNameRequired => "Enter a skill name",
        TextKey::SkillDescriptionRequired => "Enter a skill description",
        TextKey::InvalidSkillManifest => {
            "Skill names allow up to 64 letters, numbers, hyphens, underscores or non-leading dots. Descriptions must fit in 4 KB. The body is required."
        }
        TextKey::ToolNameMustBeText => "Tool name must be text",
        TextKey::InvalidAllowedTools => {
            "Use a list of tool names or space-separated names for allowed-tools"
        }
        TextKey::MissingCommandTool => "Direct calls require command-tool",
        TextKey::RawArgumentsOnly => "Only raw command arguments are supported",
        TextKey::CommandToolNotAllowed => "The direct tool is missing from allowed-tools",
        TextKey::UnsupportedCommandDispatch => "Unsupported command-dispatch",
        TextKey::InvalidPluginManifest => "Invalid plugin package manifest",
        TextKey::MissingPluginId => "Plugin ID missing",
        TextKey::MissingPluginConfigSchema => "Plugin configSchema missing",
        TextKey::UnsupportedPluginType => {
            "Only tool plugins and packages containing skills are supported"
        }
        TextKey::PluginRequiresGateway => "This plugin’s capabilities require OpenClaw Gateway",
        TextKey::MissingPluginManifest => "Plugin manifest missing",
        // Host · extensions/connections
        TextKey::AbsoluteMcpPathRequired => {
            "Enter an absolute path to the local MCP server’s JavaScript entry point"
        }
        TextKey::McpFileUnavailable => "MCP file unavailable",
        TextKey::McpDirectoryRequired => "The MCP entry point needs its own directory",
        TextKey::McpSandboxDirectoryRequired => {
            "Use a dedicated directory for this MCP server. The sandbox grants read access to the whole directory."
        }
        TextKey::NodeRequired => "Node.js required",
        TextKey::InvalidMcpPath => "Invalid MCP path",
        TextKey::McpSandboxFailed => "Couldn’t start the isolated MCP server",
        TextKey::McpSandboxHandshakeFailed => {
            "MCP handshake failed. Check the entry point, dependencies, read permissions and protocol version."
        }
        TextKey::NoMcpTools => "No usable MCP tools on this server",
        TextKey::FullPageUrlRequired => "Enter the complete web address",
        TextKey::InvalidPageUrl => "Use HTTPS or local HTTP without credentials or fragments",
        TextKey::InvalidBrowserSteps => "Browser steps must be a JSON array",
        TextKey::InvalidBrowserOperations => {
            "Use up to 12 steps with op and selector. Include at least one read."
        }
        TextKey::ChromeRequired => {
            "Install Google Chrome and Xihe’s Playwright environment. See Agents → Tools & permissions."
        }
        TextKey::BrowserNodeRequired => "Browser tools require Node.js",
        TextKey::BrowserInputLimit => "Browser input too long",
        TextKey::BrowserTempFailed => "Couldn’t create a temporary browser directory",
        TextKey::BrowserSandboxFailed => "Couldn’t start the isolated browser",
        TextKey::BrowserStartFailed => "Browser failed to start",
        TextKey::BrowserInputFailed => "Browser input failed",
        TextKey::BrowserResultFailed => "Couldn’t read browser results",
        TextKey::BrowserAccessFailed => "Page unavailable or action outside the allowed scope",
        TextKey::BrowserTimeout => "Browser action timed out",
        // Host · extensions/mcp/config
        TextKey::McpCredentialsUnavailable => "MCP credentials unavailable",
        TextKey::TemporaryCredentialLimit => "Too many temporary credentials. Clear unused ones.",
        TextKey::TemporaryCredentialsExpired => {
            "Temporary credentials expired. Authorize again or import the settings."
        }
        TextKey::InvalidMcpConnection => "Provide a unique MCP name and one connection method",
        TextKey::InvalidMcpUrl => {
            "Use HTTPS or loopback HTTP without credentials or query parameters"
        }
        TextKey::McpConfigLimit => "MCP configuration exceeds 128 KB",
        TextKey::InvalidMcpConfig => "Check the mcpServers JSON, transport and fields",
        TextKey::InvalidServiceCount => "Each group supports 1 to 8 MCP servers",
        TextKey::McpTransportMismatch => {
            "Connection type and settings don’t match. Use OAuth and custom headers separately."
        }
        TextKey::CompleteOAuthFirst => "Complete OAuth authorization first",
        TextKey::InvalidUrl => "Invalid address",
        TextKey::InvalidOAuthCredentials => "Invalid OAuth credentials",
        TextKey::InvalidHeaders => {
            "Only Authorization, Api-Key and custom X- headers are supported"
        }
        TextKey::HostApprovalRequired => {
            "Confirm host permissions separately to run local commands"
        }
        TextKey::ProgramNotFound => "Local executable not found. Enter an absolute path.",
        TextKey::CheckCommand => "Check the executable, arguments and environment variables",
        TextKey::McpAccessDenied => "Access denied. Check credentials or authorize again.",
        TextKey::McpHandshakeTimeout => "MCP handshake timed out",
        TextKey::McpHandshakeFailed => {
            "MCP handshake failed. Check the launch arguments, server URL and protocol version."
        }
        // Host · extensions/mcp/oauth
        TextKey::OAuthExpired => "OAuth expired. Authorize again.",
        TextKey::TokenRefreshFailed => "Token refresh failed. Authorize again.",
        TextKey::BearerTokenRequired => "Only Bearer tokens are supported",
        TextKey::AuthorizationReadFailed => "Couldn’t read authorization details",
        TextKey::AuthorizationSizeLimit => "Authorization details too large",
        TextKey::OAuthMetadataMissing => "OAuth server metadata not found. Check the server URL.",
        TextKey::OAuthClientIdRequired => "A remote server and registered clientId are required",
        TextKey::InvalidServiceUrl => "Invalid server URL",
        TextKey::OAuthClientFailed => "Couldn’t create an authorization client",
        TextKey::OAuthResourceMismatch => "Authorization details don’t match the MCP resource URL",
        TextKey::OAuthEndpointMissing => "Missing OAuth endpoint",
        TextKey::UnsupportedOAuthUrl => "Unsupported OAuth URL",
        TextKey::InvalidOAuthIssuer => "OAuth issuer mismatch or missing PKCE S256",
        TextKey::CallbackUnavailable => "Callback unavailable",
        TextKey::CallbackInterrupted => "Authorization callback interrupted",
        TextKey::AccessDenied => "Not authorized",
        TextKey::CallbackListenFailed => "Couldn’t listen on the local callback port",
        TextKey::CallbackPortUnavailable => "Callback port unavailable",
        TextKey::InvalidCallbackUrl => "Invalid callback URL",
        TextKey::OAuthExchangeFailed => {
            "OAuth token exchange failed. Check the clientId, callback port and permissions."
        }
        TextKey::BrowserOpenFailed => "Couldn’t open the system browser",
        TextKey::BrowserAuthorizationTimeout => "Browser authorization timed out",
        // Host · workspace/evolution
        TextKey::ModelNotFound => "Model not found",
        TextKey::AnswerNotFound => "Reply not found",
        TextKey::InvalidTrainingReply => {
            "Only positively rated replies from this model since enabling evolution, with no tool errors, are eligible"
        }
        TextKey::TrainingCleanupFailed => {
            "Settings removed. Couldn’t clean up the local training directory."
        }
        TextKey::EvolutionAlreadyEnabled => "Evolution is already enabled for this model",
        TextKey::ClearPreviousWeights => {
            "Clear the original model’s evolution data before changing base weights"
        }
        TextKey::EvolutionNotEnabled => "Evolution is off for this model",
        TextKey::DisableEvolutionFirst => "Disable local model evolution first",
        TextKey::LocalCredentialsRequired => "Enter local model credentials first",
        TextKey::ImportSizeLimit => "Check the operation. Imports are limited to 4 MB each.",
        // Host · evolution/mod
        TextKey::LocalModelRequired => {
            "Only direct connections to local OpenAI-compatible models are supported"
        }
        TextKey::InvalidModelId => "Invalid model ID",
        TextKey::ModelSymlinkDenied => "The model data directory cannot be a symbolic link",
        TextKey::EvolutionStopped => "Evolution disabled for this model",
        TextKey::EvolutionStatusFailed => "Couldn’t read model evolution status",
        TextKey::PreparingTraining => "Preparing training",
        TextKey::ModelStructureMissing => {
            "The training environment returned no usable model architecture"
        }
        TextKey::ModelProcessFailed => "Local model process failed",
        // Host · evolution/weights
        TextKey::ModelConfigReadFailed => "Couldn’t read config.json in the weights directory",
        TextKey::InferenceWeightsUnsupported => {
            "This is an inference file. Select the same model’s safetensors folder for LoRA training."
        }
        TextKey::LocalWeightsRequired => {
            "Use a local Hugging Face folder containing config.json, tokenizer.json and safetensors weights"
        }
        TextKey::WeightsMissing => "Missing safetensors weights or shard index",
        TextKey::InvalidShardIndex => "Invalid shard index",
        TextKey::InvalidShardName => "Invalid shard name",
        TextKey::ModelPathReadFailed => "Couldn’t read model path",
        // Host · evolution/bridge
        TextKey::TrainingEnvironmentMissing => {
            "Local training environment missing. Set XIHE_EVOLUTION_PYTHON or install the dedicated Python environment."
        }
        TextKey::TrainingEnvironmentFailed => "Couldn’t start the local training environment",
        TextKey::TrainingInputUnavailable => "Training input unavailable",
        TextKey::TrainingOutputUnavailable => "Training output unavailable",
        TextKey::TrainingProcessExited => "Training process exited",
        TextKey::TrainingResultFailed => "Couldn’t read training results",
        TextKey::EmptyTrainingResult => {
            "No training result returned. Check dependencies and available memory."
        }
        TextKey::LocalModelTimeout => "Local model operation timed out",
        // Host · evolution/worker
        TextKey::MpsUnavailable => {
            "MPS is unavailable in this Python environment. Uncheck “Use Apple GPU (MPS)” to use the CPU."
        }
        TextKey::FixedParameters => "Fixed parameters",
        TextKey::TrainingInterrupted => {
            "The last training run was interrupted. You can restart it manually."
        }
        TextKey::TrainingFailed => {
            "Training failed. Check the model size, attention layers, sample length and available memory, then try again."
        }
        // Host · service
        TextKey::PrivateIpcRequired => {
            "The workspace .ipc directory must be private to the current user"
        }
        TextKey::BackgroundNotReady => {
            "Background service unavailable. Check the workspace, old processes and socket path."
        }
        TextKey::WorkspaceResponseLimit => "Workspace response exceeds 256 MiB",
        TextKey::ServiceTimeout => "Service timed out. Check task status first.",
        TextKey::RequestSizeLimit => "Request too large",
        TextKey::BackgroundVersionMismatch => {
            "Background API version mismatch. Quit the older service."
        }
        // Host · lib
        TextKey::StartupFailed => "Xihe failed to start",
        // Host · workspace/mod
        TextKey::WorkspaceLocked => {
            "The workspace is in use. Quit the other instance of Xihe first."
        }
        TextKey::WorkspaceCorrupted => "Workspace file corrupted. Writes have stopped.",
        TextKey::PreviousRunInterrupted => "Previous run interrupted",
        TextKey::WorkspaceStopped => "Workspace stopped",
        TextKey::RunSkillMissing => "No skill found for this turn",
        TextKey::SingleMatchRequired => "Only single automatic matches can be rated",
        TextKey::UnratedMatchRequired => "Only unrated automatic matches can be reviewed",
        TextKey::NoAnswerLearning => "No learning record for this reply",
        TextKey::LearningRecordMissing => "Learning record not found",
        TextKey::InvalidAgentName => "Enter an agent name of 1 to 40 characters",
        TextKey::EditRulesInWorkspace => "Edit working rules in AGENTS.md in the agent workspace",
        TextKey::ExistingModelRequired => "Choose an existing model",
        TextKey::MissingAgent => "Agent not found",
        TextKey::InvalidCredentials => "Check the credential format",
        TextKey::NewModelRequired => {
            "Create a new model when changing the URL, protocol or model ID to keep history and credentials separate"
        }
        TextKey::UnfinishedBoardJobs => "Finish or cancel this model’s board jobs first",
        TextKey::UninstallBlockedByTask => {
            "Wait for running tasks to finish or stop them before uninstalling globally"
        }
        TextKey::AgentDeletionBlocked => {
            "End active chats and remove this agent’s chats before deleting it. Keep at least one agent."
        }
        TextKey::InvalidOperation => "Invalid operation",
        TextKey::EvaluationTimeout => "Evaluation timed out",
        TextKey::RequestEnded => "Request ended",
        TextKey::LocalExtensionReadFailed => "Couldn’t read local extensions",
        TextKey::ExtensionIconReadFailed => "Couldn’t read extension icon",
        TextKey::ExtensionAlreadyInstalled => "Extension already installed",
        TextKey::InvalidMessage => "Enter a message up to 64 KB",
        TextKey::ChooseCurrentAgentModel => "Choose a model for this agent first",
        TextKey::ModelCredentialsRequired => "Re-enter your credentials in Models",
        TextKey::ChatBusy => "A reply is already being generated in this chat",
        TextKey::CollaborationChanged => "Collaboration records changed. Refresh the chat.",
        TextKey::AgentMismatch => "Chat and agent do not match",
        TextKey::ScheduleChanged => "Schedule changed",
        // Host · workspace/board
        TextKey::InvalidJob => "Check the task and permissions",
        TextKey::JobSizeLimit => {
            "Task and workspace role files must fit in 8 KiB combined. Materials are limited to 64 KiB."
        }
        TextKey::UnsupportedDecision => "Unsupported decision",
        // Host · workspace/skills/mod
        TextKey::AutomaticMatch => "Automatic match",
        TextKey::ExplicitCall => "Explicit call",
        TextKey::DuplicateSkill => "Duplicate skill name. Disable or rename one first.",
        // Host · extensions/mcp/mod
        TextKey::McpServiceLimit => "Up to 8 MCP servers per group",
        TextKey::DuplicateServiceName => "Server names must be unique",
        TextKey::ConfirmHostCommand => "Check the command and confirm host permissions",
        TextKey::McpAliasConflict => "MCP alias conflict. Change the server name.",
        TextKey::NoMcpItems => "The server offers no tools, resources or prompt templates",
        TextKey::RediscoverMcp => "Definitions changed. Discover and authorize again.",
        TextKey::ToolAliasConflict => "Tool alias conflict",
        TextKey::ToolAliasUnavailable => "Tool alias unavailable",
        // Host · runtime/mcp
        TextKey::ApprovalExpired => "Approval expired",
        TextKey::Script => "Script",
        TextKey::ApprovedOnce => "Approved once",
        TextKey::ApprovalTimeoutNoRetry => {
            "Approval timed out. The tool did not run. Do not retry."
        }
        TextKey::ApprovalCancelledNoRetry => {
            "Approval canceled. The tool did not run. Do not retry."
        }
        TextKey::McpDisconnectedNoRetry => {
            "MCP connection expired. The call was not sent. Do not retry."
        }
        TextKey::ApprovalUnavailableNoRetry => {
            "Approval unavailable. The tool did not run. Do not retry."
        }
        TextKey::ToolDeniedNoRetry => "Permission denied for this turn. Do not retry.",
        TextKey::ToolCallLimit => "Tool call limit reached for this turn",
        TextKey::DisplayedLocally => "Displayed locally",
        TextKey::BinaryOmitted => "Binary content omitted",
        // Host · workspace/channels/inbox
        TextKey::ChannelRequestFailed => "Channel request failed",
        TextKey::ReadInterrupted => "Read interrupted",
        TextKey::EventSizeLimit => "Event too large",
        TextKey::InvalidChannelResponse => "Invalid response from channel",
        TextKey::LoginExpired => "Login expired. Reconnect.",
        TextKey::ChannelRequestDenied => "Channel rejected request",
        TextKey::InvalidAppSettings => "Invalid app settings",
        TextKey::AuthorizationFailed => "Authorization failed",
        TextKey::InvalidSession => "Invalid chat",
        TextKey::MessageFetchFailed => "Couldn’t retrieve messages",
        TextKey::CursorMissing => "Missing cursor",
        TextKey::SessionExpired => "Chat expired",
        TextKey::ContactBotFirst => "Send a private message to the bot first",
        TextKey::FeishuDeliveryUnconfirmed => "Feishu delivery unconfirmed",
        TextKey::ListeningToChat => "Listening to selected chat",
        TextKey::InboundTaskNotStarted => "Incoming task didn’t start. Check the model connection.",
        // Host · extensions/nodes
        TextKey::InvalidSshAliases => {
            "Enter up to eight SSH aliases using letters, digits, periods, hyphens and underscores"
        }
        TextKey::DeviceMissing => "Device missing",
        TextKey::ActionMissing => "Action missing",
        TextKey::NodeAccessDenied => "Unauthorized device or action",
        TextKey::NodeFailed => "Node execution failed",
        TextKey::NodeTimeout => "Node timed out",
        TextKey::CheckSshSettings => {
            "Check the SSH host key, non-interactive login and node script"
        }
        TextKey::NodeRejected => "Node rejected the request or service is not configured",
        TextKey::Unavailable => "Unavailable",
        TextKey::Reconnected => "Reconnected and verified definitions",
        TextKey::VerifyLastCall => "Connection expired. Check the last call and reconnect.",
    }
}

pub(super) fn format(key: FormatKey<'_>) -> String {
    match key {
        // center/agents
        FormatKey::ServiceItems { name, count } => format!("{name} ({count} items)"),
        FormatKey::DisabledService(name) => format!("{name} (disabled)"),
        FormatKey::LastChecked(time) => format!("Last checked {time}"),
        FormatKey::MissingBoundVersion(id) => format!("{id} · Bound version missing"),
        FormatKey::DisabledBinding(name) => format!("{name} · Binding disabled"),
        FormatKey::MissingDependencies { name, missing } => format!("{name} · Missing {missing}"),
        FormatKey::DisabledSkill(skill) => format!("/{skill} · Disabled"),
        FormatKey::ManualSkill(skill) => format!("/{skill} · Manual only"),
        FormatKey::NodeCount(count) => format!("Device nodes · {count}"),
        FormatKey::DisabledMcpServer(name) => format!("MCP {name} · Disabled"),
        FormatKey::SceneSettings(scene) => format!("{scene} · View settings"),
        FormatKey::ModelContext {
            name,
            window,
            reserve,
        } => format!("{name} · Context {window} · Reserved output {reserve} tokens"),
        FormatKey::ExtensionSummary { enabled, total } => {
            format!("{enabled} of {total} enabled. Settings carry over when switching models.")
        }
        // center/board
        FormatKey::WriteJobCopy { path, text } => format!("Write job copy {path}\n{text}"),
        FormatKey::WaitingForJob(job) => format!("Waiting for #{job}"),
        // center/forms
        FormatKey::DeliverToChannel(service) => {
            format!("Send results to the connected {service} channel")
        }
        FormatKey::EvaluationScore {
            before,
            total,
            after,
            lost,
        } => format!(
            "Baseline {before}/{total} · With learning {after}/{total} · Regressions {lost}"
        ),
        FormatKey::EvaluationAnswers {
            before,
            after,
            references,
        } => format!("Baseline  {before}\nWith learning  {after}\nReferences  {references}"),
        // center/knowledge
        FormatKey::SkillFeedback {
            positive,
            corrections,
        } => format!("Skill · {positive} positive / {corrections} corrections"),
        FormatKey::AllowedTools(tools) => format!("Allowed tools  {tools}"),
        // center/mcp
        FormatKey::ServiceTestPassed {
            version,
            count,
            changes,
        } => format!("Test passed · {version} · Items {count}{changes}"),
        FormatKey::HostCommand { command, args } => format!("Host command  {command} {args}"),
        FormatKey::ReadOnlySandbox(entry) => format!("Read-only sandbox  {entry}"),
        // center/mod
        FormatKey::DefaultModel(model) => format!("Default model · {model}"),
        // center/stats
        FormatKey::PrivateSkillVersion(version) => format!("Private skill · v{version}"),
        FormatKey::SkillPerformance { versions, total } => {
            format!("Skill performance · Versions {versions} · Calls {total}")
        }
        FormatKey::CallCounts { calls, automatic } => format!("{calls} · Automatic {automatic}"),
        FormatKey::SkillOutcomes {
            successes,
            helpful,
            corrections,
            unrated,
        } => format!(
            "Successful steps {successes} · Helpful {helpful} · Negative or corrected {corrections} · Unrated matches {unrated}"
        ),
        // center/tasks
        FormatKey::NextRunSuffix(time) => format!(" · Next run {time}"),
        FormatKey::EveryMinutes(minutes) => format!("Every {minutes} min"),
        FormatKey::Collaborators { count, delivery } => {
            format!("Collaborators · {count}{delivery}")
        }
        FormatKey::CollaboratorCountSuffix(count) => format!(" · Collaborators · {count}"),
        // chat
        FormatKey::AllowTool(name) => format!("Allow {name} to run?"),
        FormatKey::RateSkill(name) => format!("Was /{name} the right skill?"),
        FormatKey::LocalAdapter(version) => format!("Local adapter · {version}"),
        FormatKey::RecalledItems(recalled) => format!("Used {recalled}"),
        FormatKey::AgentDefaultModel(agent) => format!("Default model for {agent}"),
        FormatKey::AgentGreeting(name) => format!("Hi, I’m {name}"),
        // documents/editor
        FormatKey::OtherDrafts(count) => format!("Other drafts ({count})"),
        FormatKey::FilePath(content) => format!("File path · {content}"),
        FormatKey::CopyPathFailed(content) => format!("Couldn’t copy the file path. {content}"),
        // evolution
        FormatKey::AgentProgram {
            target,
            rank,
            rates,
        } => {
            format!("Agent · {target} · Rank {rank} · {rates}")
        }
        FormatKey::ImportedPairs(1) => "Imported 1 independent Q&A pair".into(),
        FormatKey::ImportedPairs(count) => format!("Imported {count} independent Q&A pairs"),
        FormatKey::ReleaseRatings { reviewed, accepted } => {
            format!("Rated {reviewed}/20 · Positive {accepted}")
        }
        FormatKey::TrainingResult {
            last,
            passed,
            evaluated,
            regressions,
        } => format!("{last} · Passed {passed}/{evaluated} · Regressions {regressions}"),
        // forms
        FormatKey::AgentDetails(name) => format!("View details for {name}"),
        FormatKey::EnabledExtensions { enabled, total } => {
            format!("Extensions · {enabled}/{total} enabled")
        }
        FormatKey::RemoveItem {
            label,
            data_warning,
            training_warning,
        } => format!(
            "Remove “{label}” from Xihe? {data_warning}{training_warning}This cannot be undone."
        ),
        FormatKey::DeclaredPluginTools(tools) => format!("Declared tools · {tools}"),
        // learning
        FormatKey::Feedback(review) => format!("Feedback · {review}"),
        FormatKey::DeniedCount(count) => format!("Denied · {count}"),
        FormatKey::ToolErrorCount(count) => format!("Tool errors · {count}"),
        FormatKey::RatingRatio { x, n, percent } => format!("{x}/{n} ({percent:.0}%)"),
        FormatKey::LearningRates { clean, positive } => {
            format!("Error-free {clean} · Valid positive ratings {positive}")
        }
        FormatKey::WithoutReuse(stats) => format!("Without reuse  {stats}"),
        FormatKey::WithReuse(stats) => format!("With reuse  {stats}"),
        FormatKey::RollbackCount(count) => format!("{count}"),
        FormatKey::WorkflowThresholds { discover, verify } => format!(
            "A tool workflow becomes a candidate after {discover} positive ratings. It needs {verify} more on new tasks before it is recommended."
        ),
        // market
        FormatKey::ToolDisabled(tool) => format!("{tool} (off)"),
        FormatKey::MissingSkillRequirements { name, missing } => {
            format!("/{name} requires {missing}")
        }
        FormatKey::UnavailableDependencies(missing) => format!("Unavailable  {missing}"),
        FormatKey::ListedSkills(names) => format!("Skills  {names}"),
        FormatKey::ListedTools(tools) => format!("Tools  {tools}"),
        FormatKey::CatalogLoadFailed { kind, error } => format!("{kind} failed to load · {error}"),
        FormatKey::MarketplaceFor(agent) => format!("Add skills and plugins for {agent}"),
        FormatKey::MarketplaceBindings {
            scope,
            agent,
            bound,
            enabled,
        } => format!("{scope} · {agent} · {bound} bound · {enabled} enabled"),
        FormatKey::ClawHubCount(count) => format!("ClawHub · {count} loaded"),
        FormatKey::MatchCount(count) => format!("Matches · {count}"),
        FormatKey::CombinedCatalogCount(count) => format!("Local and ClawHub · {count} loaded"),
        FormatKey::LocalCount(count) => format!("Local · {count}"),
        // skills
        FormatKey::SkillTools(tools) => format!("Tools {tools}"),
        FormatKey::DirectToolSuffix(tool) => format!(" · Calls {tool} directly"),
        FormatKey::ApprovalRequired(scripts) => format!("Approval required · {scripts}"),
        FormatKey::PythonModules(modules) => format!("Python standard library · {modules}"),
        FormatKey::NodeModules(modules) => format!("Node.js built-ins · {modules}"),
        FormatKey::AgentBinding { name, status } => format!("{name} ({status})"),
        FormatKey::GlobalDefaultVersion(version) => format!("Global default · {version}"),
        FormatKey::VersionCount(count) => format!("Versions and agent bindings · {count} total"),
        FormatKey::MissingItems(missing) => format!("Missing {missing}"),
        FormatKey::CurrentVersion(version) => format!("Current  {version}"),
        FormatKey::TargetVersion(version) => format!("Target  {version}"),
        FormatKey::ChangedFiles(count) => format!("Changed files · {count}"),
        FormatKey::SkillRevision { name, version } => format!("/{name} · v{version}"),
        FormatKey::DeclaredSkillTools(tools) => format!("Declared tools · {tools}"),
        FormatKey::DeclaredSkills(skills) => format!("Declared skills · {skills}"),
        FormatKey::RequiredToolsets(toolsets) => format!("Requires tool set {toolsets}"),
        FormatKey::FallbackToolsets(toolsets) => {
            format!("Fallback when the tool set is unavailable · {toolsets}")
        }
        FormatKey::RemoveAgentBindings { count, agents } => format!(
            "Also remove bindings and settings for {count} agents, including disabled bindings. Affected agents · {agents}."
        ),
        FormatKey::UninstallAllVersions { name, count, scope } => format!(
            "Uninstall all {count} versions of “{name}” from the global library? {scope} The original import folder will remain. This cannot be undone."
        ),
        FormatKey::UnbindExtension { agent, name } => format!(
            "Remove the binding between “{agent}” and “{name}”? This clears this agent’s permissions, instructions and session settings. The global library and other agents are unaffected."
        ),
        // trajectory
        FormatKey::RunContext {
            step,
            recalled,
            tools,
        } => format!("Step {step} · References {recalled} · Available tools {tools}"),
        FormatKey::Version(version) => format!("Version {version}"),
        FormatKey::TokenBudget { estimated, budget } => {
            format!("Estimated input {estimated} / {budget} tokens")
        }
        FormatKey::OmittedTurnsSuffix(removed) => format!(" · Turns omitted {removed}"),
        FormatKey::CompressedMessagesSuffix(compacted) => {
            format!(" · Messages compressed {compacted}")
        }
        FormatKey::TokenUsage { input, output } => {
            format!("Input {input} · Output {output} tokens")
        }
        FormatKey::WorkflowHint(version) => format!("Provided workflow hint v{version}"),
        FormatKey::ReadSkillFiles(count) => format!("Reading skill files in order · {count} total"),
        FormatKey::ElapsedSeconds(seconds) => format!("Elapsed {seconds:.2} s"),
        FormatKey::ValidationCount(validations) => {
            format!("Independent checks passed · {validations}")
        }
        FormatKey::StrategyActivated(current) => format!("Validated and activated {current}"),
        FormatKey::StrategyRolledBack(current) => format!("Automatically rolled back to {current}"),
        FormatKey::StrategyManualRollback(current) => format!("User rolled back to {current}"),
        FormatKey::EvidenceSuffix(ids) => format!(" · Evidence {ids}"),
        FormatKey::RequestCounts { calls, tools } => {
            format!("Model requests {calls} · Tool calls {tools}")
        }
        // host
        FormatKey::SkillScript(path) => format!("Skill script {path}"),
        FormatKey::LogScore(score) => format!("Score {score}"),
        FormatKey::LogStep(step) => format!("Step {step}"),
        FormatKey::McpServerSkipped { server, reason } => format!("{server} · Skipped · {reason}"),
        FormatKey::McpSkipped(reason) => format!("MCP skipped · {reason}"),
        FormatKey::McpAuthorizationRange(server) => format!("Authorize 1 to 20 items for {server}"),
        FormatKey::DirectSkillWithSchema(name) => {
            format!("/{name} calls a tool directly and cannot use a collaborator result schema")
        }
        FormatKey::SkillNotEnabled(name) => {
            format!("/{name} is disabled for this agent. Check Agents → Skills & plugins.")
        }
        FormatKey::MissingTool(tool) => format!("Missing tool {tool}"),
    }
}
