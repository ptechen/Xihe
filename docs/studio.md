# 在 Rust 中接入工作台

[工作台核心](../crates/xihe-studio/README.md)可以由 Tauri、命令行服务或测试进程调用。单独构建工作台后端需要 Rust 1.91 或更高版本。桌面端锁定的 Tauri 依赖要求 Rust 1.92 或更高版本。根目录和 [xihe-app](../xihe-app/Cargo.toml) 分属两个 Cargo 工作区，各自使用锁文件。下表的包均通过本地路径引用。

## 如何选择依赖

| 需求 | 包与入口 | 调用方负责 |
| --- | --- | --- |
| 在 WASM 或原生端编解码请求、快照和旧配置 | [xihe-protocol](../crates/xihe-protocol/README.md) 的 `Request` 和数据类型 | 传输、鉴权、界面文本。设备类型只依赖关闭默认功能的 `xihe-p2p` |
| 提取文档正文 | [xihe-documents](../crates/xihe-documents/README.md) 的 `Import` 和 `DocumentText` | 解码 Base64、限制传输体积，在阻塞线程运行解析。原始文件上限为 6 MiB |
| 安装扩展、解析技能、连接 MCP | [xihe-extensions](../crates/xihe-extensions/README.md) 的 `Market`、`Packages`、`McpConnections` | 选择绑定的智能体、审批工具调用和保管密钥 |
| 对接消息渠道 | [xihe-channels](../crates/xihe-channels/README.md) 的 `ChannelSender`、`ChannelReceiver` 和 `InboxHost` | 入队去重、文件授权、游标持久化和状态展示 |
| 在授权目录内读写、搜索和移动文件 | [xihe-files](../crates/xihe-files/README.md) 的 `Files`、`FileOperations` 和 `FileCommand` | 根据当前身份解析工作目录，执行前复核权限，处理智能体注册及配置变更 |
| 计算时区与 Cron 触发时间，监控文件、网页或事件 | [xihe-scheduler](../crates/xihe-scheduler/README.md) 的 `CalendarTime`、`WatchCondition`、`ScheduleCondition` 和 `ClaimSchedule` | 限制并发、鉴别事件来源，在启动任务的同一事务中保存调度状态 |
| 检查权重、运行本地训练和推理 | [xihe-evolution](../crates/xihe-evolution/README.md) 的 `TrainingTarget`、`Worker` 和 `WorkerCommand` | 确认本机连接，检查样本来源和反馈，管理每个模型的进程与配置 |
| 运行完整会话、审批、任务、设备同步和学习 | [xihe-studio](../crates/xihe-studio/src/workspace/mod.rs) 的 `Workspace` | 决定工作目录、进程生命周期、凭据存储方式和系统通知 |

模型连接与图像请求、上下文裁剪、工具预算、检索排序和技能意图匹配在 [xihe-ecs-agent](../crates/xihe-ecs-agent/src/lib.rs) 中实现。工作台决定可调用哪些工具、什么情况下增加文件操作预算，以及哪些数据能进入上下文。学习记录和策略由 ECS 的 `Learning`、`HostTask` 管理。工作台的 [Profile](../crates/xihe-studio/src/learning.rs) 转换用户反馈、处理暂停与清空，并生成界面摘要。训练和知识复盘共用已验收样本规则。

### 选择构建范围

需要单项能力时，直接依赖对应的库。完整 Studio 同时支持上表中的请求，启动时还要恢复已保存的任务、绑定和进化配置，因此目前没有为它们添加可选的 Cargo 功能开关。模型训练只在用户启用后才需要 Python 环境。

按 macOS 上锁定的普通依赖统计，单独接入协议、文件、文档、调度分别包含 13、65、85、126 个包，完整 Studio 包含 382 个包，均计入入口包。同一包的传递依赖会重叠。对于只需要某一能力的宿主，直接选择单项库可以缩小构建范围。将来若支持裁剪完整工作台，需要先定义禁用能力时如何响应请求、保留配置并恢复未完成的任务。

### 工作台内部流程

[请求分发](../crates/xihe-studio/src/workspace/dispatch/mod.rs)逐项匹配协议操作。[配置修改](../crates/xihe-studio/src/workspace/settings.rs)负责校验和失败回退。[会话启动](../crates/xihe-studio/src/workspace/session/mod.rs)先绑定工具权限与模型，再运行[推理流程](../crates/xihe-studio/src/runtime/generation.rs)。[模型请求](../crates/xihe-studio/src/runtime/provider.rs)统一计算重试预算。[工具执行](../crates/xihe-studio/src/runtime/workflow.rs)复核整批调用，再逐个执行。最后由[会话结算](../crates/xihe-studio/src/workspace/session/completion.rs)在同一把锁下处理学习记录、会话和待投递数据。

| 变更场景 | 入口和不变量 |
| --- | --- |
| 会话分页与升级 | [会话历史](../crates/xihe-studio/src/workspace/history/mod.rs)按需读取归档。[存储](../crates/xihe-studio/src/workspace/history/storage.rs)写入变更轮次。[迁移](../crates/xihe-studio/src/workspace/history/migration.rs)先验证再安装。 |
| 技能安装与发布 | [版本管理](../crates/xihe-studio/src/workspace/skills/versions.rs)在配置持久化成功后保留暂存目录。[命令检查](../crates/xihe-studio/src/workspace/skills/commands.rs)与[召回](../crates/xihe-studio/src/workspace/skills/recall.rs)分别处理已配置的命令和本轮可用工具。 |
| 渠道投递 | [收件](../crates/xihe-studio/src/workspace/mail/inbox.rs)先恢复中断的回复。[发件](../crates/xihe-studio/src/workspace/mail/outbox.rs)先认领消息，网络等待期间释放数据库锁，送达状态不明确时等待人工重试。 |
| 远程任务 | [协议](../crates/xihe-studio/src/workspace/remote/protocol.rs)解析命令和生成通知。[授权检查](../crates/xihe-studio/src/workspace/remote/grants.rs)重新核对路由和模型。 |
| 工具及反馈 | `ToolSelection` 校验工具名与原始参数，`CollectMedia` 隔离工具输出中的媒体。ECS 的 `FeedbackOutcome` 区分验收、纠正与偏好，回答风格不参与技能评分。 |

## 宿主接入

1. 在 Tokio 运行时中，用 `Arc` 持有一个 `Workspace`。每个目录只允许一个实例持有工作空间锁。`Workspace::open` 适合无系统凭据存储的宿主。需要记住密钥时，用 `Workspace::with_vault` 注入 [Vault 实现](../xihe-app/src-tauri/src/vault.rs)。
2. 在启动时调用一次 `background()`，恢复凭据、设备连接、消息接收和定时检查。通过 `dispatch(Request::Load).await` 读取首个快照。后续请求使用同一个实例。保留请求的 `op` 标签、字段名和旧配置的反序列化默认值。
3. 运行任务看板时，宿主应像[桌面入口](../xihe-app/src-tauri/src/main.rs)一样，在初始化 Tokio 前调用 `xihe_studio::run_task_worker_if_requested()`。收到 `Some(code)` 时立即返回该退出码。桌面进程的 IPC 和生命周期见 [service.rs](../xihe-app/src-tauri/src/service.rs)。
4. 备份或恢复时先停止占用相关目录的实例，再调用 `xihe_studio::maintain`。数据库格式与升级过程见 [SQLite 设计](xihe-sqlite.md)。

## 在仓库根目录验证

每个库的 README 同时作为 Rust API 文档，示例由文档测试验证。依赖检查读取两个工作区的 Cargo 元数据，包含可选、平台限定、开发和构建依赖。Tauri 由原生宿主接入，前端与协议包只使用设备类型，禁止通过别名或 Cargo feature 转发启用设备运行时。新增工作区成员或修改依赖方向时，同步更新 `scripts/check_crate_boundaries.py` 中允许的直接依赖，缺少规则的成员会导致检查失败。

```sh
python3 -B scripts/test_crate_boundaries.py
python3 -B scripts/check_crate_boundaries.py
cargo test --locked -p xihe-files -p xihe-scheduler -p xihe-evolution
cargo test --locked --workspace --all-features
cargo check --locked -p xihe-protocol --target wasm32-unknown-unknown
cargo test --locked --manifest-path xihe-app/Cargo.toml -p xihe-app --lib
cargo test --locked --manifest-path xihe-app/Cargo.toml -p xihe-app-ui
```

只验证工作台时可运行 `cargo test --locked -p xihe-studio --lib`。浏览器测试通过 [ui.cjs](../xihe-app/scripts/ui.cjs) 启动工作台的 `tests::stdio` 测试进程，使用临时目录与真实前端通信。完整步骤见[桌面指南](../xihe-app/README.md)。

[运行时基准](studio-benchmark.md)记录拆分前后构建、首个请求和内存的测量方法。可在 GitHub Actions 手动触发 [Runtime checks](../.github/workflows/runtime.yml) 执行跨平台检查，该工作流本身不会发布版本。
