# 任务服务、跨任务学习与真实推理验证

本文介绍独立的无界面任务 SDK。Web 和 macOS 用户请阅读 [Xihe 工作台](workbench.md)。

本轮扩展原有的 [Agent 任务接口](agent-tasks.md)。默认显式审批，不会自动开放网络、Shell 或外部 MCP 服务。代码在本机验证，未把应用发布到第三方渠道。

## 启动与配置

在仓库根目录构建 Rust 服务和任务执行器。默认在同一目录查找 `xihe-task`，也可用 `--binary` 指定受信的可执行文件。默认演示只会读资料并生成记录。要让工具选择、技能和学习提示影响实际推理，使用支持工具调用的本地模型。

```sh
cargo build --locked -p xihe-ecs-agent --features desk --bin xihe-desk --bin xihe-task --bin xihe-mcp
target/debug/xihe-desk --db target/desk.sqlite --demo --recover
```

任务服务在建表和恢复任务前取得 SQLite 独占锁，直到关闭服务才释放。第二个服务打开同一数据库会立即收到 `database is locked`，不会改写进行中的任务。从终端输出提取回环地址和片段中的 Bearer 令牌，调用 `/tasks`。接入本机模型时使用独立库，按需提供环境变量 `XIHE_LOCAL_TOKEN`。

```sh
target/debug/xihe-desk --db target/desk-model.sqlite --recover \
  --profiles docs/desk-profiles.example.json --local 8000 glimmer_1_5
```

在 [示例配置](desk-profiles.example.json)下提交“执行合成健康检查，调用 check 一次，只回复 stdout 原文”。批准后，宿主检查命令、退出码和回答。演示命令只打印固定文本，不能用它判断真实服务是否健康。

### 7　统一工具注册

[TaskProfile](../crates/xihe-ecs-agent/src/agent_tasks/profile.rs)从宿主接收 `allow`、`external` 和可选 `skill`。任务服务请求只能选择已有配置名。自动匹配的关键词须写成列表，如 `"match": ["发票"]`。单个字符串、空白关键词和非字符串元素会在启动时被拒绝。省略 `match` 或使用空列表时，该配置不参与关键词匹配。只有唯一匹配才选中，多项或零项匹配回到 `default`。每个外部工具的键就是模型可见的名称，需同时出现在 `allow`。以下是各类配置的示意，路径和网址要换成本机受信资源。

| kind | 必需字段 | 执行范围 |
| --- | --- | --- |
| `command` | `program`、`args`、`description` | 沙箱内固定系统命令，不接受额外参数 |
| `mcp` | `program`、`remote`，可选 `args`、`env` | 受信 stdio 程序，保留临时 HOME |
| `mcp_http` | `url`、`remote`，可选 `header_env` | Streamable HTTP。`header_env` 将请求头名映射到宿主环境变量名，变量值需包含认证方案 |
| `page` | `chrome`、`url` | 临时浏览器配置执行固定页的脚本，读取 DOM |
| `browser` | `node`、`recipe` | 按批准步骤填写、点击、等待、读取、跟随链接 |
| `search` | `endpoint`、`key` | 工具必须命名为 `web_search`，向固定 JSON 端点发起查询 |
| `script` | `relative`、`sha256`、`description` | 仅执行已核实技能包中单独批准的 Shell 脚本 |

两种 MCP 配置都支持 `item`，可选 `tool`（默认）、`resource` 和 `prompt`。`remote` 对资源填写精确 URI，对工具或提示模板填写名称。设置 `modern: true` 可直接使用 `server/discover`。每个别名单独审批。只在受信宿主配置中设置这些字段。

外部别名在同一任务中只能执行一次。任务服务用单任务账本绑定别名与执行结果。需要多步交互时把步骤登记在同一个浏览器配方中。工具返回、网页和技能说明都属于外部输入。MCP 服务在发现工具时就会启动，须由宿主信任其程序、参数与文件权限，不能靠调用审批来隔离服务进程。

### 8、11　跨任务记忆与多步建议

每个用户使用独立数据库，按工具配置、模型和启动模式进一步区分经验。每次执行使用新的推理会话。验收后按实际完整路径写入 [FlowRecord](../crates/xihe-ecs-agent/src/agent_tasks/flow.rs)，保留工具名、参数来源、验收和反馈类别。下一次读取同一范围最近 32 条记录。至少两次连续验收一致才能推荐，冲突、缺失输入、工具撤权及最近一次否决都会阻止推荐。确实执行了工具但返回错误、凭据不足或处于待复核状态的任务不能生成成功经验。

明确否决的任务即使缺少完整轨迹或出现工具错误，也会留下一条不含工具参数的否决记录。此后同一范围内的相同流程须重新连续通过两次验收，才能恢复推荐。验收结论为 `pending` 时不写入学习记录。

参数来源包括当前字段、获准的文件名、前序结果或按本次输入重新生成。建议只作为提示，模型仍要提供新参数并重新审批。宿主可配置 `"transfer":["lookup","verify"]`，在目标配置没有历史时按顺序组合两个来源的已验证建议。组合仅限目标权限内的只读工具。条件由配置和任务关键词给定，当前不自动归纳任意业务的因果解释。

实测中，任务服务由本地 Glimmer 完成两次文件任务后，第三次收到了 `read_file → write_file` 建议并写入新的项目代号。此项验证的是跨任务复用机制。以下独立对照使用不同的评测程序。

### 9　两款真实模型的配对评测

[评测代码](../scripts/field_matrix.py)生成配置、审计、版本目录、库存、文档五类合成任务。每类有两个站点，每站点 4 条探索、2 条验证和 10 条留出。四次探索交替提示两条路径，只从实际操作通过的样本提名，至少有两条支持。没有候选时跳过该站点的验证，C 回退到 A。冻结全部站点的策略后才开始留出实验。每题三组轮换顺序，每次重建临时数据。评分器从写入结果、日志、CSV、库存求和或归档内容独立核对。

| 模型与原始结果 | 无学习 A | 固定 A 副本 B | 自动选型 C | C 获得建议 | C 对 A 净增 | 前期 token |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| [Glimmer 1.5](evidence/routing-glimmer.json) | 50/100 | 50/100 | 100/100 | 100/100 | +50 | 19,290 |
| [Qwen2.5 0.5B](evidence/routing-qwen.json) | 50/100 | 50/100 | 50/100 | 50/100 | 0 | 4,654 |

两个模型均无退步题。Glimmer 在 C 组每个成功任务消耗 320.35 token，A 组 611.08。计入探索与验证后 C 组本批共消耗 51,325 token。Qwen 对应为 181.76 和 174.76，学习没有提高通过率。探索和验证包含在逐题文件内。Glimmer 使用本地聊天接口，Qwen 使用本地权重的贪心首 token。各自在相同解码设置内比较三组。

**适用范围**为同站点下选择正确副本。业务动作由确定性程序执行，模型只选择 A 或 B。五类任务共享决策形式，无法证明任意业务的端到端完成率会提升。按五个业务簇计算，Glimmer 配对差值保守 95% 区间约为 −71.47 至 +100 个百分点，Qwen 为 −100 至 +100 个百分点。未自动发布策略。

复算原始报告不需要模型。重新试验请使用新的输出路径，程序拒绝覆盖已有结果。权重下载脚本核对本次使用的 [Qwen 模型文件](https://modelscope.cn/models/Qwen/Qwen2.5-0.5B-Instruct)的 SHA-256，约 1 GB，保留许可证。以下命令采用 Python 3.12 的独立环境。

```sh
python3 -B scripts/test_field_report.py
python3 -B scripts/field_report.py docs/evidence/routing-glimmer.json
uv venv --python 3.12 target/field-test-env
uv pip install --python target/field-test-env/bin/python numpy==2.0.2 torch==2.8.0 transformers==4.57.6 safetensors==0.7.0
target/field-test-env/bin/python -B scripts/fetch_field_model.py
target/field-test-env/bin/python -B scripts/field_matrix.py --model Qwen2.5-0.5B-Instruct --weights target/field-model --output target/qwen-rerun.json
python3 -B scripts/field_matrix.py --model glimmer_1_5 --port 8000 --output target/glimmer-rerun.json
```

### 10　由目标状态生成验收

[Target](../crates/xihe-ecs-agent/src/agent_tasks/contract.rs) 将宿主声明的 `answer`、`number`（期望值和误差）、`files`、`fields`（JSON Pointer）及 `exits` 编译为检查。文件还会生成净变化集合断言。额外规则放入 `required`，任一失败直接否决。独立意见放入 `voters`，`quorum` 必须严格过半，重复投票规则会被拒绝。每个检查都能弃权。宿主不将期望值送入模型。系统不会从模型自己的回答生成正确答案。

任务执行前会递归检查 `required` 和 `voters` 中的所有规则，包括 `all` 和 `any` 的每个分支。`file` 规则的 `path` 和 `json` 规则指定的 `file` 必须是任务声明的初始文件或可写文件。`changed` 的 `paths` 只能列出可写文件。

默认由人最终验收，明确失败时不能记为成功。`auto_review: true` 需要配置目标，只对明确结论给出自动反馈。未决检查交给人工，结果不会进入正向策略学习。外部操作审批始终单独进行。

### 12　版本化技能

```sh
target/debug/xihe-desk --install /absolute/path/to/skill-name --store target/approved-skills
```

[安装器](../crates/xihe-ecs-agent/src/agent_host/desk/profiles.rs)校验元数据和所有文件，拒绝链接、特殊文件与超限输入，原子安装到按内容寻址的目录。把输出的 `path`、`version` 和 `bundle` 对象放在 `profile.skill`。更新时安装新版本并替换配置中的指纹，回退时指定已保留的旧版本。安装不会自动授权。按需加上已审核的 `compatibility` 字符串和 `references` 路径列表。缺依赖、未绑定的工具、变更的引用文件或指纹不匹配时拒绝激活。

执行脚本另需技能声明该工具、配置加入别名并单独固定 `scripts/*.sh` 的 SHA-256。脚本按 UTF-8 读取，换行规范化为 LF 后核对摘要，实际执行已验证的内容。缺少授权时外部技能仍是只读说明。宿主自行准备依赖，安装器不会从技能中执行安装命令。

### 13　长期任务、恢复与人工接管

[任务服务](../crates/xihe-ecs-agent/src/agent_host/desk/mod.rs)运行期间每秒检查到期目标。API 可以设置执行周期、次数，暂停、继续或停止后续派发。API 使用 `POST /tasks`，以 Bearer 令牌认证。创建目标发送下列 JSON。

```json
{"action":"schedule","event":"weekly-a1","question":"整理发布记录","source":"已批准的样本","profile":"default","period":86400,"count":7}
```

`GET /tasks` 返回任务、可选配置和目标。对目标使用 `pause`、`continue` 或 `remove`，附上目标 `key`、当前 `revision` 和新的事件 ID。首次立即到期，后续间隔从实际派发时间计算。每个账户最多 64 个活跃目标、8 个在途任务，每个目标最多 10,000 次。上轮仍在进行、等待人工或已挂起时不重叠运行。上轮在首次检查点前中断时，下一次到期检查会暂停目标。核实上轮影响后，用 `continue` 继续剩余轮次。下一轮使用新事件 ID，已中断的任务及其记录不会被重放或覆盖。停止目标不会撤回已派发的外部操作。服务关闭时停止派发，重启后继续检查到期时间。需要开机运行时可由本机的服务管理器启动同一条启动命令，保护其标准输出中的令牌。

每轮将 Rust 执行现场写入同名 `.workers` 目录中的独立任务库，任务服务保存文件副本、凭据、配置指纹和任务版本。用 `--recover` 重开可恢复的任务，或提交 `resume` 操作。配置、工具定义、状态或调用计数不匹配时拒绝继续。恢复审批需重新确认。读文件后中断模型请求的回归用例确认已完成的读取没有重复，尚未完成的推理可能重发。

工作进程意外退出且仍有检查点时，任务进入 `suspended`，可尝试恢复。工作进程明确报告失败、快照不可用或与检查点不符时，服务会清除旧检查点引用，将任务标记为 `interrupted` 并记录原因。对应的定时目标在下一次到期检查时暂停。服务保留 `.workers` 目录中的任务库和操作账本。

外部操作开始后，不能通过重新打开旧审批来重放。支持从账本查询未知操作，确认原执行者已停止后再用外部凭据对账。

```sh
target/debug/xihe-task --operations target/desk-model.sqlite.workers/TASK_ID.db
target/debug/xihe-task --operations target/desk-model.sqlite.workers/TASK_ID.db TOOL_ALIAS PROOF_FILE
```

只有独立确认未执行时才能以 `--not-applied` 替代凭据文件。对账不会重新调用工具。数据库和检查点含原始任务内容，须一起备份、保护和清理。旧版无检查点的中断任务无法还原。

### 14　交互式浏览器与命令隔离

示例配置片段放在工具的 `external` 映射中，同时将 `lookup` 加入 `allow`。下列地址仅作格式示意。

```json
{
  "lookup": {
    "kind":"browser",
    "node":"/absolute/path/to/node",
    "recipe":{
      "module":"/absolute/path/to/node_modules/playwright",
      "chrome":"/absolute/path/to/chrome",
      "url":"https://example.org/",
      "pages":["https://example.org/next"],
      "actions":[
        {"op":"fill","selector":"#kw"},
        {"op":"click","selector":"button"},
        {"op":"read","selector":"p"},
        {"op":"follow","selector":"a"},
        {"op":"read","selector":"h1"}
      ]
    }
  }
}
```

每次按批准的配方打开新会话，模型只能提供最多 512 字节的 `value`。交互适配器只转发已列出的同源 GET，禁止重定向和 WebSocket，阻止 Service Worker。页面需要的额外静态资源也须显式列出。该适配器适合受控网页，不支持任意登录、上传、付款或表单 POST。已有 `page` 工具只读取固定起始页面的 DOM，没有同样的子资源限制。

任务服务的 `command` 和 `script` 使用独立系统后端。macOS 采用预置 sandbox-exec 策略，Linux 依赖 `/usr/bin/bwrap`。没有后端时拒绝执行。macOS 已实测受限命令能输出健康状态，同时无法读取测试目录中的私有文件。Linux 分支未在本机实测。沙箱不覆盖 MCP 服务或受信的 Node 模块。直接使用 Rust `Program::new` 仍以宿主权限运行。

### 15　账户与渠道

默认只监听回环地址。可通过 `--accounts accounts.json` 增加 API 账户。每个键是环境变量名，对应独立的至少 32 字符随机令牌，值是该账户完整的宿主配置。账户不能读取或审批其他账户的任务。每个账户的数据库、账本、长期目标与学习记录分开。客户端从同一地址的 URL 片段取得该账户的令牌。

```json
{"XIHE_DESK_READER":{"default":{"profile":{"allow":["read_file","search_files"]}}}}
```

飞书和 Telegram 的入口、密钥配置和命令见[渠道接入](agent-tasks.md#6任务入口与容量)。只映射主账户，未对外暴露端口。验证覆盖本地入站事件、私聊身份、越权拒绝、重复提交、跨渠道状态和模拟回复。未使用生产机器人凭据，未向真实联系人发消息。

### 16　两个独立模型进程与真实文件负载

使用第 9 节的同一组已核验 Qwen 权重。启动器在回环地址运行两个独立 CPU 推理进程，每个进程单独加载权重，最多 32 条微批。Rust 运行时并发池上限为 64 个模型调用、32 个工具调用。每个 Agent 独立拥有文件副本和 App。第一次真实前向推理按 A/B 两个 token 的得分选择文件，执行真实读取，第二次从读取结果预测应返回的符号，再按预先确定的文件内容验收。底层模型的任务为受限二选一，每次只解码 1 token。为维持与旧版负载一致，文件工具附带 2 ms 等待。

```sh
cargo build --release --locked -p xihe-ecs-agent --features tasks --example field_load
target/field-test-env/bin/python -B scripts/field_nodes.py --nodes 2 --sizes 100 300 1000
```

[原始测量](evidence/real-nodes.json)包含每个进程接收的请求数、token 数、峰值内存、单实例恢复耗时和模型标识。下面的排队时间从分发开始计至首次进入模型提供方。端到端不计 App 初始化和权重加载。

| 活跃 Agent | 成功 | 吞吐（项/秒） | 首次进模型 P95/P99（秒） | 端到端 P95/P99（秒） | Rust 峰值 MiB | 单实例恢复 μs |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 100 | 100 | 51.97 | 0.627 / 0.645 | 1.924 / 1.924 | 21.5 | 75 |
| 300 | 300 | 54.27 | 2.299 / 2.300 | 5.393 / 5.528 | 31.3 | 79 |
| 1,000 | 1,000 | 53.80 | 8.282 / 8.868 | 18.370 / 18.586 | 63.3 | 85 |

三档错误率为 0%，每项消耗 2 次推理、1 次文件调用和 84 个 token。两个 CPU 模型进程各自峰值约 3.12 GiB。内存使用进程高水位，不能把各进程高水位相加当作同一时刻的使用量。本次仅在单机运行，未测多台物理主机、长回答生成、实际云推理费用或连续一天的真实模型压力。独立的 24 小时混合工具测试继续使用模拟推理。

可通过 `field_nodes.py --serve --port PORT` 在独立机器上启动仅绑定本机的节点，使用宿主受限网关转发，在 Rust 端以 `field_load --real 100 HTTPS_URL_1 HTTPS_URL_2` 选择节点。不要直接公开测试服务。

## 回归命令

```sh
cargo test --locked --workspace --all-features
cargo test --locked -p xihe-ecs-agent --no-default-features
cargo test --locked -p xihe-ecs-agent --features tasks,openai --example field_eval
cargo test --locked -p xihe-ecs-agent --features desk --test native_desk --test native_host
python3 -B scripts/test_field_report.py
```

本机额外测试使用 Chrome、Playwright、Node 和第三方 `@modelcontextprotocol/server-filesystem` 2.5.0。把 `XIHE_CHROME` 与 `XIHE_NODE` 指向可执行文件，`XIHE_PLAYWRIGHT` 指向模块绝对路径，`XIHE_MCP_FILESYSTEM` 指向服务器的 `dist/index.js`。执行 `cargo test --locked -p xihe-ecs-agent --features tasks,openai --test task_profiles -- --include-ignored`。测试只把新建的临时目录授权给文件服务。
