# 在 Rust 中接入工作台

[工作台核心](../crates/xihe-studio/src/lib.rs)可以由 Tauri、命令行服务或测试进程调用。单独构建工作台后端需要 Rust 1.91 或更高版本。桌面端锁定的 Tauri 依赖要求 Rust 1.92 或更高版本。根目录和 [xihe-app](../xihe-app/Cargo.toml) 分属两个 Cargo 工作区，各自使用锁文件。新增的五个包均通过本地路径引用。

## 如何选择依赖

| 需求 | 包与入口 | 调用方负责 |
| --- | --- | --- |
| 在 WASM 或原生端编解码请求、快照和旧配置 | [xihe-protocol](../crates/xihe-protocol/src/lib.rs) 的 `Request` 和数据类型 | 传输、鉴权、界面文本。设备类型只依赖关闭默认功能的 `xihe-p2p` |
| 提取文档正文 | [xihe-documents](../crates/xihe-documents/src/lib.rs) 的 `Import` 和 `DocumentText` | 解码 Base64、限制传输体积，在阻塞线程运行解析。原始文件上限为 6 MiB |
| 安装扩展、解析技能、连接 MCP | [xihe-extensions](../crates/xihe-extensions/src/lib.rs) 的 `Market`、`Packages`、`McpConnections` | 选择绑定的智能体、审批工具调用和保管密钥 |
| 对接消息渠道 | [xihe-channels](../crates/xihe-channels/src/lib.rs) 的 `ChannelSender`、`ChannelReceiver` 和 `InboxHost` | 入队去重、文件授权、游标持久化和状态展示 |
| 运行完整会话、审批、任务、设备同步和学习 | [xihe-studio](../crates/xihe-studio/src/workspace/mod.rs) 的 `Workspace` | 决定工作目录、进程生命周期、凭据存储方式和系统通知 |

模型连接与图像请求、上下文裁剪、工具预算、检索排序和技能意图匹配在 [xihe-ecs-agent](../crates/xihe-ecs-agent/src/lib.rs) 中实现。工作台决定可调用哪些工具、什么情况下增加文件操作预算，以及哪些数据能进入上下文。文件授权、定时任务和进化流程共享工作空间状态与恢复规则，仍由工作台内部模块管理。

## 宿主接入

1. 在 Tokio 运行时中，用 `Arc` 持有一个 `Workspace`。每个目录只允许一个实例持有工作空间锁。`Workspace::open` 适合无系统凭据存储的宿主。需要记住密钥时，用 `Workspace::with_vault` 注入 [Vault 实现](../xihe-app/src-tauri/src/vault.rs)。
2. 在启动时调用一次 `background()`，恢复凭据、设备连接、消息接收和定时检查。通过 `dispatch(Request::Load).await` 读取首个快照。后续请求使用同一个实例。保留请求的 `op` 标签、字段名和旧配置的反序列化默认值。
3. 运行任务看板时，宿主可执行文件必须像 [桌面入口](../xihe-app/src-tauri/src/main.rs) 一样，将 `--xihe-worker` 路由到 `xihe_ecs_agent::agent_tasks::run_task_worker`。桌面进程的 IPC 和生命周期见 [service.rs](../xihe-app/src-tauri/src/service.rs)。
4. 备份或恢复时先停止占用相关目录的实例，再调用 `xihe_studio::maintain`。数据库格式与升级过程见 [SQLite 设计](xihe-sqlite.md)。

## 在仓库根目录验证

```sh
cargo test --locked --workspace --all-features
cargo check --locked -p xihe-protocol --target wasm32-unknown-unknown
cargo test --locked --manifest-path xihe-app/Cargo.toml -p xihe-app --lib
cargo test --locked --manifest-path xihe-app/Cargo.toml -p xihe-app-ui
```

只验证工作台时可运行 `cargo test --locked -p xihe-studio --lib`。浏览器测试通过 [ui.cjs](../xihe-app/scripts/ui.cjs) 启动工作台的 `tests::stdio` 测试进程，使用临时目录与真实前端通信。完整步骤见[桌面指南](../xihe-app/README.md)。
