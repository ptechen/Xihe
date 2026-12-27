# Xihe SQLite 存储重构设计

**状态**　A、B 两阶段已接入。C 的跨会话输入历史仍为可选方案。首次启动新版时才会转换对应的工作空间。

## 当前实现

- [连接和串行执行](../crates/xihe-sqlite/src/connection/mod.rs)使用独立 Tokio 运行时，每个句柄固定一条 SQLx 连接。[有序队列](../crates/xihe-sqlite/src/worker.rs)在返回确认 future 前同步入队，队列上限为 1024。ECS 仅保留错误映射。
- [具名操作](../crates/xihe-sqlite/src/repository.rs)在编译期固定绑定个数，常用查询返回具体类型。复杂领域对象由调用方从受限记录转换。事务可在业务层组合具名操作，原生连接、SQLx 事务和原始 SQL 执行器均为私有。
- [迁移管理](../crates/xihe-sqlite/src/migration.rs)按模块记录版本与 SHA-256 摘要，校验列顺序、声明类型及主键。建表脚本与每次启动时的状态恢复单独保存。
- [资料库转换](../crates/xihe-studio/src/workspace/history/migration.rs)先备份完整旧资料，再在同目录临时库中核对配置、会话及轮次，最后通过不覆盖目标的原子安装切换。`.library-sqlite-v1` 防止删除新库后再次导入旧数据。原文件和旧历史表保留。
- [资料库写入](../crates/xihe-sqlite/src/library/mod.rs)检查修订号，配置按实体比较，知识与计划按工作台分组。会话正文按轮保存。正常启动读取全部摘要、前 50 个会话和任务会话的正文。归档按需加载。首次转换和 v1 导出仍需读取全部正文。
- [本地计时测试](../crates/xihe-sqlite/src/library/tests.rs)可用 `cargo test -p xihe-sqlite measure_library_operations -- --ignored --nocapture` 单独运行。统计同进程中重复打开、读取摘要、翻页、追加与模型变更的耗时，不包括桌面渲染和完整冷启动。

## 1. 决策与范围

全仓 Rust 的 SQLite 访问统一由 `crates/xihe-sqlite` 实现，使用 SQLx 的 SQLite 驱动和 Tokio。交付分为两步，先在原有文件和表结构上替换驱动，再单独将工作空间的 `library.json` 迁移到 `library.sqlite`。两步分别验证、分别回滚。

| 问题 | 设计决定 |
| --- | --- |
| 谁操作数据库 | 新 crate 负责打开与关闭、连接配置、SQL、行映射、事务、版本迁移、完整性检查和 SQLite 备份操作。业务包只调用有明确用途的接口。 |
| 谁决定写什么 | 应用、ECS 和 P2P 各自持有业务规则，构造写入参数并处理结果。数据库负责唯一性、版本条件和原子提交。 |
| 哪些文件合并 | 保留各数据库现有用途、路径与生命周期。新建的 `library.sqlite` 只承接工作空间资料库及原先按摘要归档的会话。 |
| 哪些能力保持独立 | PostgreSQL 继续走 ECS 原有的 SQLx 后端。Python SDK、训练进程及推送网关仍由各自进程管理数据库。Leptos 和 P2P 纯协议构建不链接 SQLite。 |
| 怎样判断完成 | 两个 Cargo 工作区的依赖树均无 `rusqlite`。Rust 侧 SQLite 语句、连接和事务只出现在新 crate，应用层没有传入任意 SQL 或连接回调的入口。 |

## 2. 依赖方向

箭头指向被依赖的包。以下仅列存储相关依赖。

```text
xihe-app-ui ──► xihe-protocol ──► xihe-p2p（关闭默认功能，仅协议类型）

xihe-app（Tauri）──► xihe-studio ───────┐
xihe-p2p（runtime）─────────────────────┤
xihe-ecs-agent（persist 及上层功能）────┴──► xihe-sqlite ──► SQLx SQLite
xihe-ecs-agent（postgres）───────────────────────────────► SQLx PostgreSQL
```

- 在[根工作区](../Cargo.toml)注册 `crates/xihe-sqlite`，沿用 Rust 2024、Rust 1.88 最低版本和工作区 lint。SQLx 以现有 PostgreSQL 后端采用的 `0.8.6` 为基线，关闭默认功能。根依赖只声明共享版本，SQLite 仅在新 crate 开启 `sqlite`、`runtime-tokio`，PostgreSQL 和 TLS 功能由 ECS 的可选依赖开启。先使用绑定参数的运行时查询和随包嵌入的迁移 SQL，构建无需连接开发数据库。
- [ECS](../crates/xihe-ecs-agent/Cargo.toml) 的 `persist` 和 [P2P](../crates/xihe-p2p/Cargo.toml) 的 `runtime` 分别启用可选的 `xihe-sqlite` 依赖。保留 `host`、`tasks`、`desk`、`cluster`、`workbench`、`postgres` 的现有组合。无持久化功能的构建不引入 SQLx SQLite。
- [Tauri](../xihe-app/src-tauri/Cargo.toml) 属于[另一个工作区](../xihe-app/Cargo.toml)，通过 [xihe-studio](studio.md) 间接使用 `xihe-sqlite`。两份 `Cargo.lock` 分别更新和验证。检查两个工作区的 `libsqlite3-sys` 解析，迁移期间新旧驱动共存时也必须能完成链接。
- 新 crate 不依赖 `xihe-app`、`xihe-ecs-agent`、`xihe-p2p`、Tauri 或 libp2p。入口使用小型参数、记录和错误类型。各调用方在本包内做领域对象转换，避免引入反向依赖或让存储层依赖 `xihe-protocol`。
- 放入项目内依赖时同时声明版本，升级现有 `cargo package` 检查以覆盖新包与下游包的联合打包。发布前验证包内包含迁移脚本，独立安装时能解析正确版本。

## 3. 模块与调用方

```text
crates/xihe-sqlite/
├── Cargo.toml
├── src/
│   ├── lib.rs
│   ├── error.rs
│   ├── connection/       mod.rs、values.rs
│   ├── migration.rs      版本记录、旧库识别与校验
│   ├── worker.rs         有序异步提交
│   ├── repository.rs     具名操作定义
│   ├── library/          mod.rs、config.rs、turns.rs、tests.rs
│   ├── dispatch.rs       收件、投递、路由、凭据引用
│   ├── devices.rs        设备、地址、消息队列
│   ├── desk.rs           任务、依赖、目标、验收、恢复
│   ├── host.rs           路由、策略、学习
│   ├── cluster.rs        任务、租约、任期、监控
│   ├── checkpoint.rs
│   ├── operations.rs
│   ├── recall.rs
│   ├── workbench.rs
│   ├── maintenance.rs
│   └── fixtures.rs       仅用于 test-support
└── migrations/           按数据库用途分目录维护版本化 SQL
```

目录模块统一以 `mod.rs` 为入口。表中列出的路径以对应调用方的 `src/` 为根。[ECS 适配层](../crates/xihe-ecs-agent/src/sql_worker.rs)将工作队列错误映射为 SystemError。

| 调用方与现有位置 | 迁入新 crate | 留在调用方 |
| --- | --- | --- |
| Studio · `workspace/{mod,history}.rs` | `library` 管理资料库和分页查询，`dispatch` 提供只读的旧 `history` 查询 | 旧 JSON 解码、业务字段转换、会话上下文与界面快照 |
| Studio · `workspace/{mail,remote}/mod.rs`、`workspace/{vault,jobs,conditions,automation,channels}.rs`、`workspace/devices/mod.rs` | `dispatch` 管理 `dispatch.sqlite` 的消息去重、队列、回执、游标、授权及凭据索引 | 渠道协议、审批决策、发送动作、系统凭据库调用和设备联动 |
| Studio · `workspace/maintenance.rs` | `maintenance` 与 `desk` 负责数据库导出、只读校验、恢复时的状态更新 | 工作空间锁、目录复制、备份清单、恢复策略和目录切换 |
| P2P · `runtime/ledger.rs` | `devices` 管理 `devices.sqlite` 的设置、设备、路由、待投递记录和变更计数 | 设备密钥、身份核对、配对、签名、协议校验和网络状态机 |
| ECS · `agent/react/snapshot/{mod,storage}.rs` | `checkpoint` 读写快照和副作用标记 | 编解码、保护与验证、World 恢复、内存索引更新 |
| ECS · `agent_tasks/ledger.rs`、`agent_learning/recall_store.rs` | `operations` 管理意图、预算、撤权和回执，`recall` 管理投票、向量及索引 | 工具执行、对账决策、嵌入计算与召回排序 |
| ECS · `agent_host/{mod,routing,strategy,study}.rs` | `host` 保持 `routing.db`、`strategies.db`、`study.db` 独立 | 路由评分、策略晋升、研究计划和历史指纹编码 |
| ECS · `agent_host/desk/` | `desk` 接管 `schema.sql` 及 `mod`、`board`、`goals`、`quality`、`remote`、`worker` 中的读写 | 调度、验收规则、进程控制、审批与发布 |
| ECS · `agent_cluster/` | `cluster` 接管 `monitor.sql` 和 `mod`、`primary`、`control`、`scaling`、`training` 的 SQLite 路径 | 协调器策略、租约参数、传输、鉴权和 `postgres/` 后端 |
| ECS · `bin/xihe-workbench/{main,store}.rs` | `workbench` 负责原有 catalog 和 rooms 表，保持其数据格式 | HTTP、命令校验和运行中对话。旧 Workbench 与桌面资料库中同名的表各自独立 |

**测试和脚本也在迁移范围内。** 设计时有 34 个 Rust 文件直接引用 `rusqlite`，其中 ECS 源码 17 个、ECS 集成测试 6 个、P2P 1 个、Tauri 10 个。另有模块借用上级导入或通过 `Workspace::query` 执行 SQL。验收需要扫描 SQL 和回调调用点，不能只统计依赖名。

- ECS 的 `checkpoints`、`cluster`、`learning`、`mcp`、`native_desk`、`native_host` 集成测试，以及各包内嵌测试改用公开行为验证。需要伪造旧库、构造损坏行和制造锁冲突的用例放到新 crate 的测试中。跨包测试若需夹具，仅通过开发依赖开启专用测试支持。
- [runtime.py](../xihe-app/scripts/runtime.py) 在临时目录写入旧格式测试夹具，首次启动验证迁移。[remote_jobs.py](../xihe-app/scripts/remote_jobs.py) 的只读看板校验保留为跨语言兼容检查。测试脚本不承担正式迁移。
- [Python SDK](../sdk/python/xihe_pipeline.py)、[训练进程](../crates/xihe-evolution/src/worker.py)和[推送网关](../xihe-app/scripts/push_gateway.py)独立运行，保留原有 Python 数据访问方式。将来如需统一到 Rust 进程，另行设计跨进程接口。

## 4. 接口与事务边界

以下是按用途划分的逻辑接口，具体实现名称以各模块源码为准。具体数据库句柄实现对应 trait，调用方只获得必要的读写能力。公共接口返回记录、分页结果或明确的业务冲突结果，SQLx 的连接、行、执行器、事务和错误类型都留在 crate 内。

| 接口 | 主要操作 | 一次提交必须保证的结果 |
| --- | --- | --- |
| `RoomReader`、`TurnReader` | 会话摘要、按游标翻页、标题和正文检索 | 使用稳定次序和唯一键，保留旧会话的轮次索引 |
| `ConversationWriter` | 接受输入、完成一轮、评价、删除会话 | 完成一轮时追加问答、更新会话统计与学习记录。评价同时修改轨迹与关联反馈。删除同步清理关联输入及计划引用 |
| `InputHistory` | 向前或向后翻阅、清空历史 | 只清理输入记录，保留会话问答 |
| `InboxStore`、`OutboxStore` | 接收去重、领取投递、记录回执 | 同库内原子记录消息与上下文，重复事件不能二次入队 |
| `PeerStore`、`DeliveryStore` | 绑定、撤销、保存待发消息 | 设备与其地址一起更新，撤销时同步处置待发消息 |
| `BoardStore`、`LeaseStore` | 任务状态转换、领取工作、续租 | 在事务内核对旧版本、任期和期限，拒绝过期提交 |
| `CheckpointStore`、`OperationStore` | 读写快照、记录副作用、登记执行意图 | 快照替换与标记清理共同提交。先持久化执行意图，结果未知时交给上层对账 |

跨表操作直接提供完整的写入方法。例如完成对话时由应用准备本轮数据、预期轮次和学习变更，调用一次 `finish_turn`。新 crate 在同一事务内检查预期轮次并完成关联写入。版本冲突返回明确结果，业务层重新读取后决定是否重试。禁止将多次独立提交拼成一次业务写入。

统一错误类型区分未找到、约束冲突、锁忙、只读、版本不兼容、数据损坏和 I/O 失败。业务层负责转换为现有 `SystemError`、P2P 错误或界面消息。错误和日志不输出凭据、完整提示词或消息正文。

### 4.1 连接和执行顺序

| 连接用途 | 设计 |
| --- | --- |
| 资料库、消息投递 | 每个文件一个受控写入入口。首版先用单写连接，按工作负载验证后再引入有限的只读池。现有工作空间锁继续生效 |
| 看板、旧 Workbench | 长期持有专属 `SqliteConnection`，保持独占语义。看板继续在占用时立即报错。已打开的看板通过原句柄查询 |
| 检查点、操作账本、召回、集群 | 每个原有工作队列维持串行执行。对争抢主身份和领取任务等路径保留立即写事务。操作账本保留原有同步级别 |
| 设备 | 保持连接级变更计数的含义，首版使用同一条长连接读取和写入。更新完成后才通知前端 |
| 只读检查、备份和测试 | 只读打开禁止建库、迁移或触发任务恢复。内存测试使用单连接。保留路径校验、私有文件权限、外键及安全删除设置 |

SQLx 负责异步数据库 I/O。[同步入队](../crates/xihe-sqlite/src/worker.rs)的路径额外保证提交顺序。生产者在释放相关业务锁前完成入队，随后异步等待结果。队列满时明确返回忙，已经接受的写入在调用方取消等待后仍按序执行。正常退出停止接收新请求，等待已接收操作完成并关闭连接。

已有同步公开接口先保持兼容。独立执行线程持有需要串行访问的 SQLx 连接和运行时，向同步调用方提供受限的请求与响应接口。异步调用方直接等待结果。禁止在现有 Tokio 运行时内嵌套 `block_on`，禁止持有 `std::sync::MutexGuard` 跨越 `.await`。同步适配器不能回调等待它的业务线程。新接口优先采用异步方式。

### 4.2 不能丢失的行为

- **启动恢复与建表分开。** [看板恢复脚本](../crates/xihe-sqlite/migrations/desk/recover.sql)负责恢复任务和清理验收资料。[消息库](../crates/xihe-studio/src/workspace/mail/mod.rs)也在打开时修正中断状态。建表按版本执行，恢复在取得所有权后每次启动执行一次，连接池新建连接不得再次运行恢复流程。
- **检查点保留原有验证顺序。** [本地快照](../crates/xihe-ecs-agent/src/agent/react/snapshot/storage.rs)覆盖前必须验证已有受保护内容。可向存储操作传入仅接收旧字节的同步校验函数，校验、替换与标记清理在同一事务执行。密钥及编解码留在 ECS。校验失败时保留原快照和标记。
- **跨数据库操作显式恢复。** 使用稳定的操作 ID。在 `library.sqlite` 中与业务结果一同记录待投递意图，转交 `dispatch.sqlite` 时按该 ID 去重，再确认转交。进程中断后只补未确认的内部转交。外部发送结果未知时沿用原有对账策略。文件变更继续采用暂存、提交、失败恢复。每个数据库事务只保证本库内的原子性。
- **业务状态与提交结果一致。** 应用按工作空间或会话修订号校验写入，提交成功后发布缓存、修订号和 UI 通知。写入失败时回滚临时变更并保留错误提示。网络发送、模型调用及等待用户操作均在事务外完成。

## 5. 资料库改造

### 5.1 数据归属

| 数据 | 新位置及约束 |
| --- | --- |
| 会话、问答 | `library.sqlite` 的 `rooms` 和 `turns`。保留会话 ID、原有显示次序、任务来源、模型及模式。`(room_id, turn_index)` 唯一。文本独立建列，执行轨迹等低频复杂字段保留 JSON |
| 智能体、模型、工作台 | `agents`、`models`、`desks`、`knowledge`、`schedules`。可编辑的 `agent.json`、Markdown 和技能目录维持既有优先级，SQLite 记录索引及关联。删除模型保留历史模型标识 |
| 学习、扩展、模型进化 | `learning_profiles`、`addons`、`addon_versions`、`extension_grants`、`evolution_configs`、`settings`。扩展实体仍由文件系统持有，临时授权和运行中任务留在内存 |
| 输入历史 | 独立 `input_history` 表作为可选后续能力。驱动及资料库切换期间，↑ ↓ 继续读取当前会话的问题和正在运行的提问 |

[现有快照](../crates/xihe-studio/src/workspace/mod.rs)组合会话摘要和当前页，沿用 `RoomPage`、`SearchRooms` 与 `Changes`。任务中心、学习记录、跨会话检索、重试、渠道上下文和技能统计分别迁到有范围限制的查询，禁止依靠前端已加载的页推算全库统计。模型上下文保持原有智能体、模型、场景与渠道隔离。

**输入历史单独验收。** 如果启用上一版提出的跨会话翻阅，建议按智能体隔离，以稳定提交 ID 去重并按递增序号翻页。接收用户输入时记录文本，排除定时任务、渠道消息、自动执行、附件正文和语音原始数据。应用需要在拼入附件前保留用户文本来源。删除会话时删除对应记录，清空输入历史保留聊天正文。旧问答无法可靠区分来源时不自动汇入跨会话历史，仍可在原会话翻阅。范围和保留上限是独立的产品决策。

### 5.2 数据迁移与回滚

1. **更换驱动。** 先用旧版本生成小库、归档库、独占看板、设备、检查点、账本和集群样本。新驱动在副本上验证读写、重启和旧版本回读。保留原表名、列类型、JSON 与 BLOB 编码、索引及连接参数。已有文件按用途识别，未知结构停止写入。
2. **建立版本管理。** 各类库维护独立的迁移序列，使用模块名和版本号标识已应用脚本，校验脚本摘要。允许多个逻辑模块共享同一物理文件。仅拥有写权限的初始化入口运行迁移。旧库结构和版本都验证通过后才能登记基线。
3. **离线转换资料库。** 持有工作空间独占锁，创建可验证的转换前备份。在同目录临时库中导入 `library.json` 内嵌会话，或按 `room_refs` 从 `dispatch.sqlite.history` 只读加载并核验摘要。遇到引用缺失、摘要错误或两种来源冲突时中止。沿用旧版解码及授权拆分规则。
4. **校验并切换。** 比对各类记录数、会话 ID 与顺序、逐轮内容、关联引用、配置和学习记录。旧数据缺少时间戳时保留原序号。临时库通过完整性检查并关闭连接后原子改名，记录已完成迁移的版本。重启优先识别已完成的新库，禁止从旧资料重复导入。已切换后新库丢失或损坏时报告恢复错误，避免静默新建空库。
5. **备份和回退。** 保留[原有 v1 备份](../crates/xihe-studio/src/workspace/maintenance.rs)的导入和自包含导出能力。备份排除设备身份、凭据、运行队列和临时授权，恢复后仍暂停计划、外发和后台任务。单独复制数据库主文件可能遗漏未合并的日志，导出使用一致性快照。切换失败继续使用原库。成功切换且已有新增写入时，降级须先导出兼容快照并验证，禁止直接打开过期旧库。旧库清理另行安排。

## 6. 落地顺序

以完整的数据库用途为切换单位。同一个文件在同一进程中只允许一个写入实现，避免新旧驱动各自持锁。每一步先建立旧版本行为测试，再替换调用方和删除原 SQL。

| 批次 | 实施内容 | 通过条件 |
| --- | --- | --- |
| A0 | 生成旧库夹具，记录性能基线，建立新 crate、连接策略、错误映射和 CI | 两个工作区能解析依赖，新旧驱动过渡期可编译，WASM 与纯协议构建没有数据库依赖 |
| A1 | 先迁移独立的 `routing.db`，再迁移 `strategies.db`、`study.db` 和旧 Workbench | 证明同步接口、历史兼容、独占锁和错误转换可行 |
| A2 | 迁移召回、操作账本、检查点、集群的 SQLite 路径 | 取消等待、并发提交、错误密钥、旧任期写入和重复操作测试通过。PostgreSQL 主备恢复测试仍通过 |
| A3 | 迁移看板及其维护入口、P2P 设备库 | 第二个写入者被拒绝，重启后任务状态正确，重复消息与设备重连不会重复执行任务 |
| A4 | 迁移 Tauri 消息库及所有 `Workspace::query` 调用、旧会话读写、测试与夹具 | 原 `library.json` 仍可加载及保存。移除旧工作线程和全部 Rust `rusqlite` 依赖，完成第一步交付 |
| B1 | 新建 `library.sqlite`，实现转换工具、版本检查、v1 备份导入导出和故障恢复 | 只在临时工作空间验证，尚不切换正式读写。导入中断、重复启动、缺少归档记录均可预期处理 |
| B2 | 按资料类别完成增量写入、摘要、分页和查询适配，再统一切换工作空间读写 | 操作单条数据不复制或重写全部会话。启动时不加载所有正文。通过兼容备份恢复后完成第二步交付 |
| C | 按产品决定启用独立输入历史 | 验证跨会话范围、智能体隔离、保留上限、清空、删除、重启、草稿恢复和多行编辑 |

### 验收清单

- **依赖与边界**　检查两份锁文件、全功能依赖树、开发依赖及内嵌 SQL。允许 ECS 的 PostgreSQL 专用路径继续引用 SQLx。禁止在业务包重新引入 SQLite 驱动、原始查询、建表脚本或暴露原生连接的通用接口。
- **数据一致性**　覆盖旧版 50 个会话和 256 轮的阈值两侧、归档摘要缺失、重复 ID、空库、旧看板缺表、未知新版本、迁移中断、写盘失败、转交前后进程中断和恢复后重复启动。比对会话内容与顺序、授权、反馈、附件及任务状态。
- **并发与资源**　检查同一键并发写入、跨进程争锁、队列背压、已入队请求取消、运行时关闭及只读打开。验证没有连接回收造成独占锁丢失，没有在等待数据库时阻塞单线程 Tokio 执行器。
- **性能**　在同一台设备、相同构建与数据集下比较迁移前后。小库和 1 万会话、10 万轮样本各记录冷启动、峰值内存、追加一轮、修改模型、历史翻页的 p50 与 p95。另用受影响行数和查询跟踪确认修改模型不读取聊天正文、追加一轮不改写其他会话。
- **平台与发布**　沿用[运行检查](../.github/workflows/runtime.yml)和[发布构建](../.github/workflows/release.yml)，覆盖桌面三平台、Android、iOS、WebAssembly、独立包验证、旧 Workbench 和 Tauri 界面回归。以下命令可在本地复核基础检查。

```sh
cargo test --locked --workspace --all-features
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked -p xihe-ecs-agent --no-default-features
cargo check --locked -p xihe-p2p --no-default-features
cargo tree --locked --workspace --all-features
cargo test --locked -p xihe-studio --lib
cargo test --locked --manifest-path xihe-app/Cargo.toml -p xihe-app --lib
cargo test --locked --manifest-path xihe-app/Cargo.toml -p xihe-app-ui
cargo tree --locked --manifest-path xihe-app/Cargo.toml --workspace --all-features
cargo tree --locked --manifest-path xihe-app/Cargo.toml -p xihe-app-ui --target wasm32-unknown-unknown
```
