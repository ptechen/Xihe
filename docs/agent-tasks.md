# 羲和任务工具与验收

从仓库根目录运行。Rust 的 `tasks` 是可选功能。接入本地模型需加 `openai`，启用 `tasks` 会一并启用 `persist` 以保存任务服务现场和操作凭据。现有应用可继续使用原来的工具注册表和学习系统。

新的配置、交互浏览器、任务服务恢复、跨任务经验与真实模型压测详见[阶段 7～16 运行指南](desk-runtime.md)。

## 先跑一个任务

```sh
cargo build --locked -p xihe-ecs-agent --features desk --bin xihe-desk --bin xihe-task
target/debug/xihe-desk --demo --db target/desk.sqlite
```

按第 6 节调用本机 HTTP 接口。`--demo` 使用固定脚本，将原始文本整理成记录。切换到已启动的本地 OpenAI 兼容服务可用以下命令，按需设置环境变量 `XIHE_LOCAL_TOKEN`。

```sh
target/debug/xihe-desk --local 8000 glimmer_1_5 --db target/desk-model.sqlite
```

这是独立的无界面任务服务，一个数据库同时只允许一个服务进程使用。Web 和 macOS 的界面、对话和模型配置见 [Xihe 工作台](workbench.md)。

## 0　任务、权限和分组

[TaskSpec](../crates/xihe-ecs-agent/src/agent_tasks/mod.rs) 用 JSON 或 Rust 定义。以下配置可用于单项任务。

```json
{
  "id": "repair-17",
  "family": "config",
  "object": "ticket-17",
  "template": "timeout-change",
  "split": "discovery",
  "question": "把 svc.json 中的 timeout 改为 42，保留其他设置。",
  "files": {"svc.json": "{\"timeout\":0,\"region\":\"west\"}"},
  "writable": ["svc.json"],
  "tools": ["read_file", "search_files", "write_file"],
  "budget": {"turns": 6, "calls": 8, "tokens": 16000, "seconds": 90}
}
```

实验开始前对完整的 `[TaskSpec]` 调用 `TaskManifest::fingerprint`。必须含有发现、选型验证和最终留出三组。规范化 ID 和问题不可重复，同一对象或模板不能跨组。指纹依赖任务顺序和输入，规则与工具实现需要宿主另外版本化。对象和模板由宿主标注，系统不会识别任意语义改写。每次执行重新创建工作区、会话和运行时，只有发现阶段复用学习记录。

## 1　文件工具与通用验收

工作区将逻辑路径映射为私有临时目录内的编号文件。每个文件最多 64 KiB，只能读取快照及本次新建的文件。搜索按字面匹配文件名与内容。写入仅限 `writable` 中的逻辑名，并经过审批。任务结束后宿主读回实际文件，检查变化路径集合与完整内容。需要持久保留的产物应在工作区释放前导出。

```json
{
  "op": "all",
  "checks": [
    {"op": "changed", "paths": ["svc.json"]},
    {"op": "json", "file": "svc.json", "expected": {"timeout": 42, "region": "west"}}
  ]
}
```

将以上两段 JSON 分别解析为 `TaskSpec` 和 `Rule`。下面是单任务接入的主体，`service` 由宿主提供。

```rust
use xihe_ecs_agent::{agent_tasks::*, *};

let workspace = Workspace::new(&task)?;
let evaluator = workspace.evaluator(rule.clone())?;
let mut builder = AgentRuntime::configure(service, workspace.tools())
    .learning(LearningSystem::new().with_evaluator(evaluator));
let agent = ReactAgent::new("worker", "").with_guardrails(task.limits()?);
let id = builder.register(agent, Learning::new(), WorkerProfile::default())?;
let mut runtime = builder.build().await?;
runtime.submit(id, &task.question)?;
runtime.run(10).await?;
```

有待审批调用时检查 `ReactAgent::awaiting()`，交给宿主决策并继续运行。完整流程见 [xihe-task](../crates/xihe-ecs-agent/src/agent_tasks/runner.rs)。底层 `ToolRegistry::execute` 供受信代码使用，直接调用会绕过 ReAct 的审批和预算检查。

| 验收规则 | 证据 |
| --- | --- |
| `text`、`number` | 回答与期望文本匹配，或有限数值在绝对误差范围内 |
| `json` | 回答或指定文件的 JSON 值，可用 JSON Pointer 定位，重复键判失败 |
| `file`、`changed` | 完整文件内容、所有净变化路径的精确集合 |
| `receipt` | 本次受信工具记录的凭据，可指定 JSON Pointer |
| `all`、`any` | 非空组合。前者任一失败即失败，后者任一通过即通过。其余情况保留未决证据 |

离线用 `rule.verify(answer, &workspace.evidence()?)`。缺少所需的文件、工具凭据或凭据字段时为 `Pending`，不产生学习反馈。JSON 已存在但字段值不符或无法解析为 `Fail`。在线验收器只绑定一项任务，避免复用旧证据。测试覆盖配置修改、构建诊断和文档核对各 10 个参数样例，后两类使用受控凭据。30 例共用现有规则，无新增业务回调。实际业务的配置工时和误判率尚未测量。

## 2　受控命令、网页和外部 MCP

宿主向上面的注册表添加工具，并把需要的别名列入任务许可。运行时不会因注册或导入说明而扩展任务授权。

| 入口 | 宿主负责的配置与边界 |
| --- | --- |
| `Program::new` 和 `HostCommand::new` | 固定绝对路径、全部参数和超时。模型只能传空对象。临时工作目录和 HOME，清空继承环境，标准输出上限 256 KiB。非零退出码可作为诊断证据，验收时明确检查 `/exit` 和 `/stdout`。 |
| `WebSearch::new` | 选择 HTTPS 或 127.0.0.1 HTTP 的 JSON 搜索端点及查询参数名。查询经审批，不跟随重定向。 |
| `BrowserPage::new` | 登记 Chromium 路径、工具别名与固定页面。每次在新配置下执行脚本并导出 DOM。只提供页面读取。 |
| `McpClient::connect` | 通过 stdio 启动受信程序。`Program::with_env` 只传递明确设置的环境变量，保留临时 HOME。 |
| `McpClient::connect_http` | 通过 `McpHttp::new` 指定 HTTPS 或回环 HTTP 地址及超时。支持 JSON、SSE、会话 ID、结束会话和服务端心跳。请求不跟随重定向。 |

```rust
use std::time::Duration;

let mut tools = workspace.tools();
let command = Program::new("/bin/sh", vec!["-c".into(), "printf healthy".into()],
                           Duration::from_secs(5))?;
tools.register(HostCommand::new("check", "Read service health", command, workspace.clone()));
let endpoint = "https://crates.io/api/v1/crates?per_page=2";
tools.register(WebSearch::new(endpoint, "q", workspace.clone())?);
tools.register(BrowserPage::new(chrome_path, "docs", approved_page, workspace.clone())?);
let client = McpClient::connect(Program::new(mcp_binary, vec![], Duration::from_secs(10))?).await?;
client.register(&mut tools, "xihe_validate_graph", "planner", true)?;
```

客户端默认用 `initialize` 请求 `2025-11-25`，也接受 `2025-06-18`、`2025-03-26`、`2024-11-05`。服务明确不支持该方法或版本时可转入 [server/discover](https://modelcontextprotocol.io/specification/2026-07-28/server/discover)。可以直接用 `discover` 或 `discover_http` 选择 `2026-07-28`。不支持旧版独立的 HTTP+SSE 双端点。

```rust
let endpoint = McpHttp::new("https://example.com/mcp", Duration::from_secs(20))?
    .with_header("Authorization", &format!("Bearer {token}"))?;
let client = McpClient::connect_http(endpoint).await?;
for item in client.items() {
    println!("{:?} {}", item.kind, item.descriptor.name);
}
// 只注册一个已审查的 URI。模型无法替换成其他 URI。
client.register_item(&mut tools, McpKind::Resource, "docs://guide", "read_guide", false)?;
let progress = client.progress();
```

`descriptors()` 仅返回工具，`items()` 同时返回资源、提示模板和原始定义。用 `register` 注册工具，或用 `register_item` 绑定特定类型和名称。只有宿主可以授予只读信任。提示模板以工具结果形式返回，不提升到系统指令。文本、结构化数据和混合内容均可读取，资源链接不会自动访问。单帧最高 256 KiB，目录最多 256 项，各类最多 16 页。

单个会话串行调用。服务发来 `ping` 时客户端主动回复，`progress()` 可订阅进度。匹配请求 ID 的 JSON-RPC 错误只结束当次请求。目录变更触发下次派发前复查，新增项目不会自动获权。可调用 `check_idle` 检查闲置连接，空闲断线时按版本和完整目录重连。超时、取消或在途断连后，先核对外部结果，再显式调用 `reconnect`。任何重连都不会重放工具调用。

命令和浏览器仍以当前系统用户运行。工作目录和新浏览器配置无法隔离宿主文件、子进程、页面重定向或子资源网络。需要强隔离时在容器、独立账号或受限网络中运行。对有外部副作用的操作，超时和进程退出都可能发生在外部写入之后。

## 3　真实模型对照

```sh
cargo run --locked -p xihe-ecs-agent --features tasks,openai --example field_eval -- 8000 glimmer_1_5 > target/replica.json
cargo run --locked -p xihe-ecs-agent --features tasks,openai --example field_eval -- 8000 glimmer_1_5 --drill > target/drill.json
python3 -B scripts/field_report.py docs/evidence/replica-v1.json
python3 -B scripts/field_report.py docs/evidence/drill-v1.json
```

前两条调用本机模型，凭据可通过 `XIHE_EVAL_TOKEN` 提供。后两条只复算已有原始记录。[评测实现](../crates/xihe-ecs-agent/examples/field_eval.rs)使用两个合成站点。各站点的有效副本保持稳定，每题在新目录中操作两个可丢弃文件。站点是需要学习的条件，留出任务检验同站点的新请求。模型无法从初始副本内容直接判断哪个有效。实验只对这两个临时工具自动批准。

每个站点有 4 个交替探索任务、2 个验证任务和 4 个留出任务。只有发现集的明确反馈进入 `Learning`，候选由经验自动提名。验证要求基线完成、候选两次都通过且路径匹配。未形成或未选中策略时 C 回退到 A。留出集轮换运行顺序，每组独立会话，温度 0，每次输出上限 768 token，每题最多 3 轮和 1 次工具调用。宿主核对净变化、完整 JSON 和 DONE 回答。未完成和待复核留在分母中。

| 实测记录 | A 无学习 | B 固定选择 amber | C 学习后冻结 | 观察 |
| --- | ---: | ---: | ---: | --- |
| [首次配置请求](evidence/replica-v1.json) | 0/8 | 4/8 | 0/8 | A 和 C 各有 8 次未完成，无候选通过选型。部分响应无法确认实际模型，不能作因果比较。 |
| [新站点演练](evidence/drill-v1.json) | 4/8 | 4/8 | 8/8 | 三组均明确允许在没有先验时任选副本。两个候选入选，8 次执行路径均与相应候选匹配。 |

演练组 C 相对 A 和 B 各新增 4 个通过，退步 0 个。每个成功任务的留出集 token 消耗依次为 4033.75、3921.50、1962.125。另有发现和验证合计 31,348 token，计入后 C 这一批合计消耗 47,045 token。两轮提示、站点与数据不同，分别报告。每轮只有一个留出模板簇，按簇加权的保守 95% 区间为 −100 至 +100 个百分点。**目前不足以证明对独立业务任务的普遍提升，也未自动推广策略。** 复跑旧题只能检验可复现性。正式推广前需预先冻结更多独立对象、模板、判据和模型版本。

## 4　语义技能与 Agent Skills

[SemanticMemory](../crates/xihe-ecs-agent/src/agent_tasks/semantic.rs) 在单一信任域内保留最近 256 条合格的单步决策。宿主将已验收经验、分类条件、批准的输入字段与同一次实际调用交给 `LearnDecision::observe`。参数值必须唯一对应一个字段，不保存原始业务值。相同条件至少有两条一致的通过记录后，`suggest` 才会用新输入构造建议。建议包含参数来源、支持样本数和可读理由。缺字段、来源冲突、近期负例、权限不足或参数不符合工具定义时放弃，转回现有 ReAct 路径。建议本身不执行工具。

[决策测试](../crates/xihe-ecs-agent/tests/decision_skills.rs)中，同一工具在标题、正文两种条件下正确选取 2/2 个新参数。未知条件、权限不足、后续拒绝和相反映射四类反例均放弃，误触发 0/4。这个小样本检查只覆盖显式标签和一层参数映射。

[SkillDirectory](../crates/xihe-ecs-agent/src/agent_tasks/skills.rs) 支持 [Agent Skills](https://agentskills.io/specification) 的只读子集。宿主调用 `discover` 索引批准目录下的技能，先匹配名称和描述。审核 SKILL.md 后用 `enable(Some(approved_version))` 绑定已批准的版本。版本变化需重新发现和审批，`enable(None)` 禁用。调用 `activate` 检查宿主的兼容性条件与工具依赖，返回正文及收窄后的 `limits`，两者须一起使用。只支持以空白分隔的工具名，缺少 `allowed-tools` 时不授予工具。按需读取 `references/` 和 `assets/` 中的 UTF-8 文件，只读接口禁止越界和脚本执行，脚本运行另需宿主在任务服务显式注册并固定版本。版本指纹只覆盖 SKILL.md，引用文件仍需独立审查。

## 5　持续运行、恢复与外部对账

沿用 `GoalDiscovery`、`Agenda`、`GoalDriver` 和检查点。宿主控制可以提出的补救目标、目标数量和停止条件。[端到端测试](../crates/xihe-ecs-agent/tests/operation_ledger.rs)中，第一次回答声称完成，文件验收失败，运行时主动提出一次修复。审批前不写文件，审批后再独立核对文件和账本。

```rust
let ledger = OperationLedger::open("operations.sqlite", 1000, 8)?;
ledger.protect(&mut tools, "write_file", "ticket-17/change-timeout")?;
```

每个注册表实例绑定一项逻辑操作，恢复时重建同一绑定并复用相同的键。第一次外部调用前先在 SQLite 写入意图、扣除总额度并占用在途名额。其他进程、旧检查点及重复调用都不能再次执行同一键。成功返回时记录结果摘要。此摘要仅说明工具返回了结果，业务成功仍由验收规则判断。

- `pause(true)` 暂停新的执行，`revoke(id)` 撤销指定键。已发出的外部调用可能仍然完成。重开数据库不能重置额度、撤权与暂停状态。
- 中断后通过 `pending()` 查询未知结果。先让原执行者停止，再按外部系统记录核实。`reconcile(id, Some(proof))` 记录已执行凭据，`reconcile(id, None)` 表示确认未执行。两种状态都不允许原键重放。需要重试时重新审批并分配新键。
- 本地账本无法把任意第三方请求和 SQLite 写入合并成一个原子事务。外部服务支持幂等键时也应传入相同的业务键。现场重启需另外恢复工作区快照和工具定义，ECS 检查点不包含临时目录。

```sh
cargo build --release --locked -p xihe-ecs-agent --features tasks,persist --example field_load
target/release/examples/field_load --mixed 60 150
target/release/examples/field_load --mixed 86400 5000 > target/mixed.json 2> target/mixed.log
```

混合模式需要 Unix 的 `/bin/sh`。第一个参数为限时秒数，第二个为任务间隔毫秒。使用模拟推理，实际执行文件读取、固定 Shell 检查和受账本保护的文件写入，每次重新打开账本。短测已完成 372 项。每 60 项输出一次进度，结束后才输出总报告。24 小时结果以最终 JSON 为准，短测不能替代长测。

## 6　任务入口与容量

[任务服务](../crates/xihe-ecs-agent/src/agent_host/desk/mod.rs)只监听 127.0.0.1。默认使用单一账户，可通过 `--accounts` 添加独立账户。接口路径为 `/tasks`。访问令牌、SQLite 数据库与同名 `.workers` 目录应作为敏感数据保护。每个任务独占一个 Rust 进程，默认只开放任务副本的读、搜、写权限，其他工具由宿主配置。每个账户默认最多同时运行 8 项，单个进程最长运行 10 分钟。可恢复已保存的执行轮、审批和验收，外部操作未知时须对账。

| 渠道 | 接入方式 |
| --- | --- |
| 任务 API | 从完整地址的片段取得令牌，以 `Authorization: Bearer TOKEN` 请求。GET 返回最近 50 项。POST JSON 提交 `{"action":"submit","event":"request-1","question":"整理资料","source":"..."}`。后续命令携带新事件 ID、`key` 和整数 `revision`。 |
| [Telegram](https://core.telegram.org/bots/api#setwebhook) | 将 `/telegram` 交给已有的 HTTPS 网关。设置 `XIHE_TG_SECRET` 和 `XIHE_TG_USER`，同时校验 webhook 密钥、发送者及私聊 ID。通过 webhook 响应返回任务号和状态。 |
| [飞书](https://open.feishu.cn/document/server-docs/im-v1/message/reply) | 网关只转发 `/feishu`。设置 `XIHE_FEISHU_TOKEN` 和 `XIHE_FEISHU_USER`，处理验证挑战和单一 open_id 的明文单聊文本事件。可选 `XIHE_FEISHU_TENANT_TOKEN` 用于调用回复接口，令牌更新由宿主管理。未配置时仅确认事件，结果在任务服务查看。加密事件由网关先验签解密。 |

消息渠道只映射到主账户，应配置属于同一人的身份。不要将整个本机服务对外公开。消息渠道发送普通文本创建任务，用 `/status ID` 查看进度。用 `/approve ID REV`、`/deny ID REV` 处理写入，用 `/accept ID REV`、`/reject ID REV` 验收，用 `/cancel ID REV` 取消，用 `/resume ID REV` 重新打开已保存现场。REV 为当前版本数字。重复事件不会重复执行，过期版本会被拒绝。同渠道返回简短内容，长内容和跨渠道操作请在任务服务核对全文。渠道测试使用本地事件和模拟回复，未连接生产机器人。

### 容量实测

先按上一步构建 release 可执行文件。用 `target/release/examples/field_load 100`、`300`、`1000` 分级测试。macOS 使用 `/usr/bin/time -l` 采集进程峰值常驻内存。

| 活跃 Agent | 成功 | 吞吐（项/秒） | 首次进入模型 P95/P99（ms） | 端到端 P95/P99（ms） | 峰值 RSS（MiB） | 单个检查点恢复（μs） |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 100 | 100 | 2540 | 12.18 / 12.20 | 39.32 / 39.35 | 17.3 | 70 |
| 300 | 300 | 2991 | 41.62 / 41.66 | 100.19 / 100.27 | 27.3 | 87 |
| 1,000 | 1,000 | 3287 | 138.54 / 144.86 | 294.84 / 298.54 | 59.7 | 73 |

[原始记录](evidence/field-load.json)来自单机分级单次运行。每个 Agent 有独立 App 和临时文件，共享并发池。三档实际峰值均为 64 个模型调用和 32 个工具调用。每项成功消耗 2 次模拟推理和 1 次真实文件读取，错误率 0%。模拟推理每轮等待 8 ms，文件工具附加 2 ms 等待。排队指标包含分发至首次模型开始的时间，端到端时间截至各任务返回，不含预建工作区和 App。恢复指标仅恢复最后一个实例。此处无法估算真实模型 API 费用或千路推理服务容量。

## 回归

```sh
cargo test --locked --workspace --all-features
cargo test --locked -p xihe-ecs-agent --no-default-features
cargo test --locked -p xihe-ecs-agent --features tasks,openai --example field_eval
python3 -B scripts/test_field_report.py
cargo test --locked -p xihe-ecs-agent --features desk --test native_desk --test native_host
```

任务服务集成测试由 Cargo 构建并启动独立的 Rust 进程。以下可选实测会启动 Chrome，使用公开词条查询 crates.io。

```sh
export XIHE_CHROME='/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'
cargo test --locked -p xihe-ecs-agent --features tasks --test task_tools real_web_tools -- --ignored
```
