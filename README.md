# Xihe

**简体中文** · [English](README.en.md)

**羲和（Xihe）是用 Rust 构建的多智能体运行时。** 它基于 Tokio 和实体组件系统（ECS），让智能体分工协作、调用工具，并根据独立验收结果改进后续任务的执行策略。只提供推理 API 的模型也能使用这套学习机制。

[快速开始](#快速开始) · [桌面端与网页端](#桌面端与网页端) · [开发接入](#开发接入) · [双层进化](#双层进化) · [文档索引](#文档索引)

## 快速开始

准备 Rust 1.88 或更高版本和 Cargo，在仓库根目录运行以下命令。两个示例都使用模拟模型，依赖下载完成后即可离线运行，无需 API 密钥、模型权重或 Python。

**观察两个智能体如何交接任务**

```sh
cargo run --locked -p xihe-demo
```

`researcher` 调用工具查询导出数据的刷新时间，再交给 `scribe` 整理答案。终端会显示任务路由、工具调用和交接记录，最后得到 `The export refreshes at 03:00.`。

**观察策略如何生效和回滚**

```sh
cargo run --locked -p xihe-ecs-agent --example learning
```

同一工具流程通过两次验收后成为候选。第 3 个任务独立验证通过，策略生效。第 4、5 个任务连续未通过验收，策略回滚，第 6 个任务就不再收到这条技能提示。

## 桌面端与网页端

[GitHub Releases](https://github.com/ptechen/Xihe/releases) 提供 Android、iOS、macOS、Windows 和 Linux 安装包及 SHA-256 校验文件。安装前请查阅[平台与签名说明](xihe-app/README.md#自动发布)，特别是 Android 测试签名和 iOS 真机签名要求。

### macOS 桌面端

桌面端基于 Tauri 2 和 Leptos，可独立运行，已在 Apple Silicon Mac 上验证。首次构建前请安装 Rust 稳定版和 Xcode 命令行工具，然后运行以下命令。

```sh
rustup target add wasm32-unknown-unknown
cargo install --locked trunk --version 0.22.2
cargo install --locked tauri-cli --version 2.13.0
scripts/build_macos.sh
open target/Xihe.app
```

构建脚本还会生成 `target/Xihe-macOS.zip`。首次启动时，在「模型服务」添加模型，再到「智能体」分配默认模型。详见[桌面端使用指南](xihe-app/README.md#第一次使用)。

- [智能体工作空间](xihe-app/README.md#智能体工作空间)支持直接编辑人格、工作规则、用户偏好、长期记忆和每日日志。同一智能体切换模型后仍能使用这些文件。
- 在输入框按 `Shift+Tab` 切换[对话模式](xihe-app/README.md#对话模式)。Manual 允许直接读取已授权资料，写入和其他工具操作可按会话记住许可。Accept edits 自动接受文件修改，Plan 先只读规划，Auto 按本地规则自动执行。
- 主助手可以[在对话中邀请其他智能体](xihe-app/README.md#在对话中邀请其他智能体)，并行分工、追问并汇总结果。获准的子智能体可以继续委派，调用[自己的插件、MCP 和网页工具](xihe-app/README.md#子智能体外接工具)，并按[结果 Schema](xihe-app/README.md#协作者结果-schema)返回经过校验的 JSON。用户用 `@` 点名或智能体自行邀请同伴时，均无需手动确认分工。
- [文件产物](xihe-app/README.md#文件产物与跨智能体交接)支持在会话中预览和下载图片、音频及视频。协作者可按 ID 授权交接大文件。接收方能读取产物时，超长文本和 JSON 会自动转存。
- [设备互联](xihe-app/README.md#设备互联)支持手机扫码、电脑确认、跨端审批和模型协作。跨网连接可使用公网地址、VPN 或电脑中继。详见 [xihe-p2p](crates/xihe-p2p/README.md)。
- [任务中心](xihe-app/README.md#任务中心)按原模型执行计划，支持跨模型审批、重启恢复、条件监控和多人复核。看板支持[本地验收与成长报告](xihe-app/README.md#本地验收与成长报告)。可在[智能体详情](xihe-app/README.md#智能体连接设置)配置工具权限、微信 iLink、飞书和 SSH 设备节点。
- [记忆与学习](xihe-app/README.md#记忆与学习)区分共享记忆和模型专属记忆，支持审核学习草稿、混合检索和对照评测。
- [全局技能库](xihe-app/README.md#技能调用与版本管理)支持导入 Hermes 技能，按智能体绑定、停用或移除技能，并分别指定版本和工具权限。技能按需加载，固定脚本逐次审批，可在「智能体 → 技能与插件」发布、导出和回滚。

### Web 工作台

在浏览器中给多个智能体分配不同模型，让它们并行回答同一问题。你可以逐条停止生成，也可以比较各模型的回复。

```sh
cargo run --locked -p xihe-ecs-agent --features workbench --bin xihe-workbench -- \
  --db target/chats.sqlite --discover 8000
```

打开终端打印的完整本机链接。链接含访问令牌，请勿分享。`--discover 8000` 用于发现本机端口 8000 上的 OpenAI 兼容模型，可省略。也可以在「模型服务」中手动添加 OpenAI Chat Completions 或 [Anthropic Messages](docs/workbench.md#接入-anthropic-messages) 服务。

## 开发接入

复用桌面端的会话、审批和定时任务，可直接接入 [xihe-studio](docs/studio.md)。根工作区完整构建需要 Rust 1.91 或更高版本。桌面端锁定的 Tauri 依赖要求 Rust 1.92 或更高版本。核心示例和协议包保留 Rust 1.88 的最低版本声明。

| 目标 | 入口 | Cargo 功能 |
| --- | --- | --- |
| 在 Rust 应用中创建智能体并注册工具 | [最小示例](docs/runtime.md#a-minimal-agent) · [Rust 接入指南](docs/rust-host.md) | 默认启用 |
| 按难度、验收记录、延迟和费用选择模型，比较提示策略 | [模型路由](docs/runtime.md#routing-across-providers) · [离线示例](crates/xihe-ecs-agent/examples/host.rs) | `host` |
| 让 MCP 客户端调用 Xihe 规划和模拟任务 | [本地 stdio 服务](docs/runtime.md#local-mcp) | 默认启用 |
| 从 Xihe 连接外部 MCP 服务 | [Rust 客户端](docs/agent-tasks.md) · [桌面端配置](xihe-app/README.md#mcp-服务) | Rust 客户端使用 `tasks` |
| 通过 HTTP 提交、审批、验收和恢复任务 | [启动任务服务](docs/desk-runtime.md#启动与配置) · [请求示例](docs/rust-host.md#使用任务服务) | `desk` |

在 Cargo 中使用包名 `xihe-ecs-agent`，在 Rust 中使用 `xihe_ecs_agent`。运行下面的示例，可以看到一次验收失败如何触发提示策略对照实验，以及新策略如何影响下一次请求。

```sh
cargo run --locked -p xihe-ecs-agent --features host --example host
```

## 双层进化

| 层级 | 改进内容 | 验证与回滚 |
| --- | --- | --- |
| [智能体进化](docs/runtime.md#learning-from-verified-tasks) | 记忆、工具流程和协作策略，模型权重保持不变 | 候选策略通过新任务验证后才能生效。可用 `AgentRuntime::rollback(id)` 回滚工具策略。 |
| [模型进化](docs/runtime.md#local-transformer-adapters)（可选） | 用经授权、脱敏的样本训练本地适配器 | 使用独立测试集评测并灰度发布。可用 `pipeline.rollback()` 回退模型版本。 |

迁移到其他模型时，目标端会重新验证知识、技能和只读工作流。多个验证器无法得出一致结论时，任务保留为待复核状态。工具权限和训练授权分别管理。

模型路由、智能体学习和任务调度都可以直接在 Rust 中运行。桌面端仅在启用本地模型进化时使用 Python 训练环境。[本机训练 Agent](xihe-app/README.md#训练-agent) 可在确认训练时按模型结构生成受限指令，由 Rust 校验并调度。

## 文档索引

- **使用指南** · [macOS 桌面端](xihe-app/README.md) · [Web 工作台](docs/workbench.md) · [任务工具与验收](docs/agent-tasks.md) · [长期任务与容量测试](docs/desk-runtime.md)
- **[运行时参考（英文）](docs/runtime.md)** · [模块](docs/runtime.md#modules) · [功能开关](docs/runtime.md#features) · [学习流程](docs/runtime.md#connecting-the-learning-loop) · [任务图](docs/runtime.md#task-graphs) · [并发与取消](docs/runtime.md#concurrency-and-cancellation)
- **部署与维护** · [SQLite 检查点](docs/runtime.md#sqlite-checkpoints) · [分布式执行](docs/runtime.md#distributed-workers) · [运行指标](docs/runtime.md#runtime-metrics) · [Rust 重构记录](docs/rust-refactor.md)
