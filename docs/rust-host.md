# 用 Rust 接入羲和

在仓库根目录运行以下命令。示例使用脚本化模型和临时数据库，不需要在线服务、模型权重或 Python。

```sh
cargo run --locked -p xihe-ecs-agent --features host --example host
```

[完整示例](../crates/xihe-ecs-agent/examples/host.rs)先让一次回答未通过验收，再用独立样例比较两个提示。验证通过后，下一个符合预算的请求会带上新提示，验收器始终看到原问题。示例只演示流程，不能用于衡量模型质量。

## 选择接入方式

| 使用场景 | 入口 | 功能开关 |
|---|---|---|
| 在 Rust 程序内组装智能体、工具、学习和运行时 | [xihe_ecs_agent](../crates/xihe-ecs-agent/src/lib.rs) | 默认即可 |
| 跨模型选路、持续学习和提示实验 | [agent_host](../crates/xihe-ecs-agent/src/agent_host/mod.rs) | `host` |
| 让现有 MCP 客户端启动服务 | [xihe-mcp](../crates/xihe-ecs-agent/src/bin/xihe-mcp/main.rs) | 默认支持离线规划，调用兼容模型加 `openai` |
| 从其他语言提交任务、审批、验收和定时派发 | [xihe-desk](../crates/xihe-ecs-agent/src/bin/xihe-desk/main.rs) 和 `xihe-task` | `desk` |
| 在 Rust 中生成并检查训练指令 | [TrainingAgent](../crates/xihe-ecs-agent/src/model_evolution/program.rs) | 默认即可，桌面端用本机模型生成 |

## 为智能体加载 Markdown 工作空间

默认功能包含 [agent_workspace](../crates/xihe-ecs-agent/src/agent_workspace/mod.rs)。宿主传入可信的根目录和稳定的智能体 ID，每次构建请求时按需加载。下面的 `personal` 只适用于允许读取个人资料的对话。

```rust
use std::{io, path::Path};
use xihe_ecs_agent::{
    ReactAgent,
    agent_workspace::{AgentWorkspace, WorkspacePrompt},
};

fn writer(studio: &Path, private: bool) -> io::Result<ReactAgent> {
    let files = AgentWorkspace::open(studio, "writer")?;
    files.initialize(false)?;
    let mut prompt = files.role("编辑")?;
    if private {
        files.personal(&mut prompt, true)?;
    }
    Ok(ReactAgent::new("writer", prompt))
}
```

`initialize(false)` 只补齐缺失文件。创建新智能体时传入 `true` 可生成首次引导词。`role` 读取身份、人格和工作规则，`personal` 追加用户偏好，第二个参数决定是否附上长期记忆。首次引导的消费时机和日志检索由宿主决定，参见[工作空间实现](../crates/xihe-studio/src/workspace/documents.rs)。通过 `WorkspaceFiles::read` 和 `save` 读写时，宿主应串行处理写入，并把读到的原文作为 `previous` 传给 `save`，避免覆盖外部修改。

## 使用任务服务

```sh
cargo build --locked -p xihe-ecs-agent --features desk --bin xihe-desk --bin xihe-task
target/debug/xihe-desk --db target/desk.sqlite --demo --recover
```

启动后终端打印 `http://127.0.0.1:端口/#令牌`。令牌只给本机获准调用方使用。将井号前的地址去掉末尾斜杠作为 `BASE`，井号后的部分作为 `TOKEN`。在另一终端提交任务并查询状态。

```sh
curl -fsS -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{"action":"submit","event":"example-1","question":"整理记录","source":"周三发布"}' "$BASE/tasks"
curl -fsS -H "Authorization: Bearer $TOKEN" "$BASE/tasks"
```

修改任务时使用上一轮返回的 `id` 作为 `key`，同时提交当前 `revision` 和新的 `event`。重试同一操作时复用原事件号。首次写入需要批准，完成后进入验收。详见[消息渠道和授权](agent-tasks.md)以及[配置与恢复](desk-runtime.md)。嵌入式宿主可直接调用 `Desk::open`，用 `TaskService` 处理请求，并周期性调用 `ScheduleTasks::tick`。

## 迁移已有调用

| 旧接口 | Rust 对应接口 | 保留的数据 |
|---|---|---|
| `xihe_desk.Desk` | `agent_host::desk::Desk` | 指定的 SQLite 文件及同名 `.workers` 目录 |
| `xihe_profiles.install` | `desk::install_skill` 或 `xihe-desk --install` | 同一内容指纹、技能版本和工具许可 |
| `xihe_routing.ModelRouter` | `routing::ModelRouter`、`RankModels` | `routing.db` 中分领域、路由和难度的评分 |
| `xihe_strategy.StrategySearch` | `strategy::StrategySearch`、`PromptPolicy` | `strategies.db` 中的策略、试验和问题摘要 |
| `xihe_autonomy.StudyLoop` | `study::StudyLoop`、`StudyControl` | `study.db` 中的预算、到期时间、证据和撤销记录 |

切换服务前停止旧进程，保留数据库和任务目录的配套副本。沿用启动模式、端口、模型、工具配置、策略顺序和活动名。更换执行环境时，进行中的审批无法自动恢复。每个任务服务数据库只能由一个服务实例管理。

- **模型路由**。每条路由提供独立的 `ChatClient`。要继续使用原评分，`identity` 应与原客户端的 `session_identity` 相同，例如 `[[8000,"model-id"],null]`。不要放入密钥。估算费用上限用来筛选候选，并不保证最终账单。推理失败只计入所选路由。验收返回 `None` 或启用练习时不计分。
- **提示优化**。每个任务域有独立目录。用 `with_validation` 注册独立评测客户端和新题来源，按需用 `with_author` 提供生成器和审批函数。只有已验收的失败才触发自动试验。新策略须有改善、无退步并达到通过率门槛。线上表现下降后回滚。
- **自主学习**。用 `StudyLoop::tick` 单次运行，或用 `run` 配合停止信号周期执行。宿主自行脱敏失败问题后调用 `learn_from_failure`。至少两个不同主机给出一致数据且独立复核通过后才可读取证据。生产环境用 `HttpsSource`。训练另需显式的主题授权和可撤销的 `StudyTraining` 实现。
- **本机训练**。桌面端[训练 Agent](../xihe-app/README.md#训练-agent)按请求生成受限指令。Rust 负责生成请求、校验、限制执行步骤和调度。PyTorch 工作进程负责本地张量运算、评测及适配器管理。普通对话和上述服务不启动训练解释器。

旧 Python SDK、独立任务脚本和控制台已移除。原有调用方可以直接使用 Rust 接口，或通过 MCP 和 HTTP 接入。`sdk/python` 仅保留离线训练、适配器和相关测试。`scripts` 中的评测和部署检查独立运行。

## 离线验证

```sh
cargo test --locked -p xihe-ecs-agent --features desk --test native_host --test native_desk
cargo test --locked -p xihe-ecs-agent --lib model_evolution::program
cargo test --locked -p xihe-ecs-agent --test mcp
```
