# Rust 重构记录

Xihe 的 Agent 进化层使用宿主验收的经验更新技能、知识和路由。训练样本通过独立的 TrainingSink 接口进入模型进化层。只接推理 API 的宿主可以独立使用前一层。

## R0～R8

| 阶段 | 实现与验证重点 |
| --- | --- |
| R0 基线 | 保存原始 release 样例，补充取消、空闲唤醒和不完整回答的回归测试。 |
| R1 目录 | 有子模块的目录使用 mod.rs。MCP 入口位于 bin/xihe-mcp/main.rs。PostgreSQL 代码和 SQL 放在同一目录。 |
| R2 学习 | [学习组件](../crates/xihe-ecs-agent/src/agent_learning/mod.rs)持有状态。经验、反馈、策略、评测、迁移及 ECS 系统各自独立。 |
| R3 记忆 | 存储按读、写、保留拆分。[检索后端](../crates/xihe-ecs-agent/src/agent_learning/reasoning/retrieval.rs)在精确、近似和持久化模式间选择，近似检索取消时保留预算。 |
| R4 技能 | 手工导入、挖掘和模型生成的程序在[独立用例](../crates/xihe-ecs-agent/src/agent_skill/workflow/validation.rs)中检查工具权限和分支覆盖。执行仍受 ReAct 审批限制。 |
| R5 生命周期 | [任务终止](../crates/xihe-ecs-agent/src/agent/react/lifecycle.rs)统一处理答案、错误、取消和挂起调用，审批决定与实际工具实现绑定。 |
| R6 编排 | [任务派发](../crates/xihe-ecs-agent/src/agent_orchestrator/graph/dispatch.rs)先回收终态，再按依赖派发。直接提交和自动路由共享权限交集和策略归属逻辑。 |
| R7 后端 | [检查点后端](../crates/xihe-ecs-agent/src/agent/react/snapshot/storage.rs)分别处理 SQLite 同步入队和 PostgreSQL 写入确认。验证完成后才能接管远程修订。集群控制在派发前检查授权。 |
| R8 验证 | 检查公开接口、功能组合、文档、SDK 和本地性能，另跑主备切换和锁性能测试。 |

## Rust 调用方

使用 `xihe_ecs_agent::prelude::*` 的调用方已引入学习相关 trait。按名称导入时，请按下表添加所需 trait。

| 操作 | 引入的 trait |
| --- | --- |
| feedback | FeedbackReceiver |
| compete、promote | StrategyPromotion |
| rollback | StrategyRollback |
| common_skill、mine_workflow | SkillDiscovery |
| search、recall、get、snapshot、find、stats | agent_memory::MemoryReader |
| insert、remember | agent_memory::MemoryWriter |
| remove、forget_entity、consolidate | agent_memory::MemoryRetention |

自定义记忆后端分别实现三种记忆能力。满足 Send、Sync 和 Any 的实现会自动获得 MemoryStore。只需保存数据时可以单独提供读取能力，恢复时还要能写入和检查已有记录。

## R8 验证

在同一台 macOS 主机上保存 R0 修改前的 release 可执行文件，用相同的 `persist,openai` 功能重新构建。两组各预热一次，再交替执行 11 轮。延迟取各轮样例输出的 p95 中位数，内存取每次进程峰值驻留集的中位数。

| 指标 | R0 修改前 | R8 |
| --- | ---: | ---: |
| routing 1000 10 50 每批 p95 | 91 µs | 84 µs |
| routing 峰值驻留集 | 13,795,328 B | 13,828,096 B |
| recall 10000 查询 p95 | 91 µs | 92 µs |
| recall 峰值驻留集 | 28,327,936 B | 28,278,784 B |
| xihe-mcp 可执行文件 | 13,595,904 B | 13,644,272 B |

路由每轮完成 500 次验收，召回每轮自查询 1,000 次。微秒级时延受机器负载影响，这些结果仅作本地回归参考。两次构建的依赖缓存状态不同，未对比编译耗时。

五轮审核前，工作区全功能测试通过 757 项，无默认功能通过 649 项。另行执行默认忽略的锁性能和 PostgreSQL 主备恢复测试，均通过。Python 测试发现运行通过 46 项，验收脚本通过 9 项，独立解释器另跑进化测试通过 9 项，进化测试与发现运行有重叠。

## 重构后的五轮审核与修复

每轮先用回归测试复现，再修复并重跑相关测试。下表记录触发条件和验证方式。

| 轮次 | 复现与影响 | 修复和复测 |
| --- | --- | --- |
| 1 运行时唤醒 | 运行时空闲后，宿主提交拒绝反馈，事件循环继续睡眠，反思无法执行。 | [运行时](../crates/xihe-ecs-agent/src/agent_runtime/managed/mod.rs)在接受反馈或成功回滚后请求一帧。重复反馈和无效回滚保持空闲。手动验收和提交唤醒测试通过。 |
| 2 工作流证据 | 第三项任务先验收，第二项后验收。后一次验收已经满足两个样本的门槛，生成器仍未运行。 | [工作流](../crates/xihe-ecs-agent/src/agent_learning/automation.rs)区分已扫描证据和发布、撤回时的任务边界。[乱序验收与生成预算测试](../crates/xihe-ecs-agent/tests/managed.rs)通过，撤回前的反馈不能复活旧版本。 |
| 3 知识召回 | 四个只有一次支持的主题挤掉了有两次支持的主题，精确和近似检索返回空上下文。 | [语义索引](../crates/xihe-ecs-agent/src/agent_learning/knowledge.rs)在向量化和候选截断前检查最低支持数。精确检索和精排预算为 1 的近似检索都能命中已验证主题。 |
| 4 路由费用 | 首次请求没有用量报告，下一次报告 100 个输入和 50 个输出 token，原统计只计入 20 和 10。 | [费用统计](../crates/xihe-ecs-agent/src/agent_learning/meta/cost.rs)分别更新时延和 token 均值。两项用量都为零时保留上次有效用量，单侧为零的样本正常参与统计。6 项路由单元测试通过。 |
| 5 自主学习 | 通信失败或练习途中暂停再恢复时，未得到有效验收却增加了答错次数。 | [自学循环](../sdk/python/xihe_autonomy.py)只对当前轮次仍有效的完整结果评分。通信故障、撤销、暂停和不完整回答保留原有答错次数。12 项自学测试通过。 |

## 最终验证

| 检查 | 结果 |
| --- | --- |
| cargo test --locked --offline --workspace --all-features | 761 项通过，2 项默认忽略 |
| cargo test --locked --offline -p xihe-ecs-agent --no-default-features | 653 项通过，1 项默认忽略 |
| 单独运行默认忽略的锁性能和 PostgreSQL 主备恢复测试 | 2 项均通过 |
| Python SDK 离线测试发现 | 47 项通过，包含推理、集群、恢复和训练 |
| scripts/test_acceptance.py | 9 项通过 |
| 独立解释器运行 test_evolution.py | 9 项通过，与 SDK 测试有重叠 |
| scripts/failover.py 三进程接管演练 | 验证 16 项，临时数据库正常关闭 |
| 格式、Clippy 全目标全功能、rustdoc、git diff --check | 均通过，Clippy 和 rustdoc 将警告视为错误 |
| MCP 分别启用 persist、openai 及组合构建 | 通过 |
| cargo package --locked --offline --allow-dirty -p xihe-ecs-agent | 本地打包并从包中编译通过 |

五轮修复后再次用 R0 保存的可执行文件做 11 轮配对复测。下表只比较本次复测内的数据。

| 指标 | 原始基线复测 | 修复后 |
| --- | ---: | ---: |
| routing 每批 p95 | 87 µs | 90 µs |
| recall 查询 p95 | 87 µs | 87 µs |
| routing 峰值驻留集 | 13,795,328 B | 13,860,864 B |
| recall 峰值驻留集 | 28,327,936 B | 28,344,320 B |
| xihe-mcp 可执行文件 | 13,595,904 B | 13,640,960 B |

本次路由延迟中位数增加 3 µs，原始样例单轮范围为 74～121 µs，修复后为 78～104 µs。两次测量的变化方向不同，无法据此判断存在稳定的性能提升或退化。所有推理和网络验证都使用本地测试环境，未接入真实线上模型。
