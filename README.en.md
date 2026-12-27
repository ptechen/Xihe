# Xihe

[简体中文](README.md) · **English**

**Xihe is a multi-agent runtime written in Rust.** Built on Tokio and an entity-component system (ECS), it lets agents divide work, call tools and improve their strategies based on independently verified results. Agents can learn even when the model only exposes an inference API.

[Quick start](#quick-start) · [Desktop and web](#desktop-and-web) · [Integration](#integration) · [Two-layer evolution](#two-layer-evolution) · [Documentation](#documentation)

## Quick start

Use Rust 1.88 or later and Cargo. Run the commands below from the repository root. Both examples use scripted models and run offline once Cargo has downloaded the dependencies. Neither requires API keys, model weights or Python.

**Watch two agents hand off a task**

```sh
cargo run --locked -p xihe-demo
```

The `researcher` calls a tool to find the export refresh time, then hands the result to the `scribe`. The terminal shows the routing decision, tool call and handoff. Look for the final answer `The export refreshes at 03:00.`

**Watch a strategy take effect and roll back**

```sh
cargo run --locked -p xihe-ecs-agent --example learning
```

Two verified successes make a tool sequence a candidate. Task 3 independently validates it and activates the strategy. Tasks 4 and 5 both fail verification, triggering a rollback. Task 6 receives no hint about that sequence.

## Desktop and web

[GitHub Releases](https://github.com/ptechen/Xihe/releases) provides Android, iOS, macOS, Windows and Linux packages with SHA-256 checksums. Android builds marked `test` use a one-time key and cannot update an earlier installation. Sign an `unsigned` iOS IPA before installing it on a device. The macOS ZIP is ad hoc signed and has no Apple notarization.

### macOS desktop app

The standalone desktop app uses Tauri 2 and Leptos. It has been tested on Apple Silicon Macs. Install stable Rust and the Xcode Command Line Tools, then run the following commands for the first build.

```sh
rustup target add wasm32-unknown-unknown
cargo install --locked trunk --version 0.22.2
cargo install --locked tauri-cli --version 2.13.0
scripts/build_macos.sh
open target/Xihe.app
```

The build script also creates `target/Xihe-macOS.zip`. On first launch, add a model under Model Services (模型服务), then assign it under Agents (智能体). See the [desktop guide](xihe-app/README.md#第一次使用).

- Each [agent workspace](xihe-app/README.md#智能体工作空间) keeps editable Markdown files for identity, personality, instructions, user preferences, long-term memory and daily notes. The files stay with the agent across model changes.
- Press `Shift+Tab` in the composer to switch [permission modes](xihe-app/README.md#对话模式). Manual allows authorized reads and can remember approval for writes and other tool actions in the current chat. Accept edits permits file changes, Plan keeps the team read-only, and Auto uses local rules to allow or block actions.
- The lead can [invite other agents in chat](xihe-app/README.md#在对话中邀请其他智能体), run assignments in parallel, ask follow-up questions and summarize the replies. Authorized collaborators can delegate subtasks and use [their own plugins, MCP servers and web tools](xihe-app/README.md#子智能体外接工具). Each assignment can require a [validated JSON result](xihe-app/README.md#协作者结果-schema). Neither @mentions nor invitations from agents require manual confirmation.
- [File artifacts](xihe-app/README.md#文件产物与跨智能体交接) support image previews, audio and video playback, and downloads. Agents can hand off large files by ID. Long text and JSON results are saved automatically when the recipient can read artifacts.
- [Devices](xihe-app/README.md#设备互联) supports mobile QR pairing with desktop approval, cross-device tasks and content sharing. The [xihe-p2p crate](crates/xihe-p2p) supports direct routes, VPN addresses and optional desktop relays.
- The [Task Center](xihe-app/README.md#任务中心) supports model-pinned schedules, cross-model approvals, change monitors, sequential review and [local grading](xihe-app/README.md#本地验收与成长报告). [Agent settings](xihe-app/README.md#智能体连接设置) cover tool permissions, WeChat iLink, Feishu and SSH devices.
- [Memory and Learning](xihe-app/README.md#记忆与学习) separates shared and model-specific memories and supports draft review, hybrid search and paired evaluations.
- The [shared skill library](xihe-app/README.md#技能调用与版本管理) lets you import Hermes skills, bind, disable or remove skills per agent, and choose versions and tool permissions. Skills load on demand. Fixed scripts require approval for each run. You can publish skills from an agent’s Skills and Plugins tab, export them and roll back versions.

### Web workbench

Assign different models to agents and ask them the same question in parallel. Compare their answers and stop any response independently.

```sh
cargo run --locked -p xihe-ecs-agent --features workbench --bin xihe-workbench -- \
  --db target/chats.sqlite --discover 8000
```

Open the full local URL printed in the terminal. Keep it private because it includes an access token. The optional `--discover 8000` flag looks for OpenAI-compatible models on local port 8000. You can also add OpenAI Chat Completions or [Anthropic Messages](docs/workbench.md#接入-anthropic-messages) endpoints manually under Model Services (模型服务).

## Integration

Use [xihe-studio](docs/studio.md) to run the desktop workspace, approvals and scheduled tasks without Tauri. The full root workspace requires Rust 1.91 or later. The desktop app’s locked Tauri dependencies require Rust 1.92 or later. The core examples and protocol crate still target Rust 1.88.

| Goal | Start here | Cargo feature |
| --- | --- | --- |
| Create agents and register tools in a Rust application | [Minimal agent](docs/runtime.md#a-minimal-agent) · [Rust integration guide](docs/rust-host.md) | Default |
| Route requests by difficulty, verified outcomes, latency and cost, and compare prompt strategies | [Model routing](docs/runtime.md#routing-across-providers) · [Offline example](crates/xihe-ecs-agent/examples/host.rs) | `host` |
| Plan and simulate tasks from an MCP client | [Local stdio server](docs/runtime.md#local-mcp) | Default |
| Connect Xihe to external MCP servers | [Rust client](docs/agent-tasks.md) · [Desktop setup](xihe-app/README.md#mcp-服务) | `tasks` for the Rust client |
| Submit, approve, verify and recover tasks over HTTP | [Start the service](docs/desk-runtime.md#启动与配置) · [Request examples](docs/rust-host.md#使用任务服务) | `desk` |

Use `xihe-ecs-agent` in Cargo and `xihe_ecs_agent` in Rust imports. Run the following example to see how a failed check triggers a comparison of prompt strategies and how the winning strategy changes the next request.

```sh
cargo run --locked -p xihe-ecs-agent --features host --example host
```

## Two-layer evolution

| Layer | What changes | Verification and rollback |
| --- | --- | --- |
| [Agent evolution](docs/runtime.md#learning-from-verified-tasks) | Memory, tool sequences and team strategies. Model weights stay fixed. | Candidates must pass fresh tasks before activation. Use `AgentRuntime::rollback(id)` to revert a tool strategy. |
| [Model evolution](docs/runtime.md#local-transformer-adapters) (optional) | Local adapters trained on approved, redacted samples | Evaluate on held-out cases before a canary rollout. Use `pipeline.rollback()` to revert a release. |

When migrating to a different model, the destination rechecks knowledge, skills and read-only workflows. Inconclusive verdicts from multiple verifiers leave the task pending review. Tool permissions and training consent are managed separately.

Model routing, agent learning and scheduling run entirely in Rust. The desktop app uses a Python training environment only when local model evolution is enabled. When you confirm a training run, the [local training agent](xihe-app/README.md#训练-agent) can generate a constrained set of instructions for the model architecture. Rust validates and schedules them.

## Documentation

The runtime guide is in English. The desktop, web, task service and Rust integration guides are in Chinese.

- **User guides** · [macOS desktop](xihe-app/README.md) · [Web workbench](docs/workbench.md) · [Task tools and verification](docs/agent-tasks.md) · [Long-running tasks and capacity tests](docs/desk-runtime.md)
- **[Runtime reference](docs/runtime.md)** · [Modules](docs/runtime.md#modules) · [Cargo features](docs/runtime.md#features) · [Learning loop](docs/runtime.md#connecting-the-learning-loop) · [Task graphs](docs/runtime.md#task-graphs) · [Concurrency and cancellation](docs/runtime.md#concurrency-and-cancellation)
- **Operations and maintenance** · [SQLite checkpoints](docs/runtime.md#sqlite-checkpoints) · [Distributed workers](docs/runtime.md#distributed-workers) · [Runtime metrics](docs/runtime.md#runtime-metrics) · [Rust refactoring notes](docs/rust-refactor.md)
