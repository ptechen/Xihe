# Xihe

**Xihe（羲和）是以模型无关的自主进化为核心的通用 Agent ECS Runtime，采用双层进化架构。**

Agent 进化层通过独立验收积累经验、改进技能和协作策略。只提供推理 API 的线上模型也可以使用这一层。
模型进化层按需启用，使用经授权的脱敏样本训练和评测模型，单独管理版本发布与回退。

第 89～94 阶段集中强化 Agent 进化层。线上和本地模型共用任务与验收接口。
切换模型时，目标端复验知识和技能。策略与只读工作流通过独立用例后才能发布。
多验证器无法达成结论时保留待复核状态。路由结合任务难度、验收记录、延迟和费用选择模型。

[Rust 重构记录](docs/rust-refactor.md)列出 R0～R8 的模块边界、调用方式变化和验证结果。

Xihe runs agents on Tokio and an entity-component system (ECS). Each agent
is a component on an entity. The ReAct loop releases ECS guards before
model and tool calls, then borrows the columns needed to write results back.

## Two-layer evolution

| Layer | What changes | How a change earns trust | Rollback |
| --- | --- | --- | --- |
| [Agent evolution](#learning-from-verified-tasks) | Memory, tool sequences, workflows and team strategies | Independent feedback, fresh tasks and optional paired benchmarks | `AgentRuntime::rollback(id)` reverts the agent's tool strategy |
| [Model evolution](#local-transformer-adapters) (optional) | Trained adapters and the serving route | Approved training data, separate held-out cases and canary reviews | `pipeline.rollback()` reverts the model release |

Enable learning per agent. An inference-only [`Provider`](crates/xihe-ecs-agent/src/agent_llm/provider.rs)
is sufficient. For a hosted API, enable the `openai` feature, import
`xihe_ecs_agent::agent_llm::OpenAiProvider` and supply
`LlmService::from_provider(OpenAiProvider::from_env()?)` to
`AgentRuntime::configure`. Keep credentials and grading rules in the host.
The agent can change future requests while the provider's weights stay fixed.
The [offline learning example](crates/xihe-ecs-agent/examples/learning.rs)
demonstrates the same loop with a scripted provider.

When switching models, start a fresh evaluation with a new version ID.
Between tasks call `target.migrate_from(&source, &allowed_tools, &mut verifier, &cases)`
on the receiving `Learning`. The host supplies a destination-only registry,
an implementation of [MigrationVerifier](crates/xihe-ecs-agent/src/agent_learning/layers/migration.rs)
and independent workflow fixtures. The method scans available evidence and
returns a `MigrationReport`. It leaves existing local entries and active versions in place.

- Enable `with_layers` to recheck host facts and read-only procedure summaries.
  Previous counts appear under `Procedure::prior`. Local counts start at zero.
- Enable `with_knowledge` to consider majority claims with at least two votes
  in shared scopes. Each import requires a verified destination experience
  and a local evidence source. Repeated imports cannot add votes to the same topic.
- A verified tool path enters the candidate queue through `Learning::propose`.
  Promotion requires fresh destination evidence. Executable workflows must
  pass the destination sandbox. Use empty fixtures to skip program migration.

The [migration and workflow tests](crates/xihe-ecs-agent/tests/learning.rs)
show how to change providers without copying conversations or feedback tickets.

Training requires a separate opt-in. The [Rust sample interface](crates/xihe-ecs-agent/src/model_evolution.rs)
can feed a corpus or a host queue. The [Python pipeline](sdk/python/xihe_pipeline.py)
can train and serve local adapters. An accepted agent strategy grants no
permission to train or publish a model. A model release grants no additional
tool access.

For an overview of the optional systems and their installation order, see
[Connecting the learning loop](#connecting-the-learning-loop). Deployment
options include [PostgreSQL failover](#postgresql-failover), [runtime
metrics](#runtime-metrics) and [local evaluation](#evaluation-and-training-data).

## Modules

Use `xihe-ecs-agent` in Cargo.toml and `xihe_ecs_agent` in Rust imports.

| Module | What it owns |
| --- | --- |
| `xihe_ecs_agent::ecs_core` | Entities, components, resources, queries |
| `xihe_ecs_agent::ecs_schedule` | Systems, stages, deferred commands, per-system tracing spans, the stop token |
| `xihe_ecs_agent::agent_llm` | Chat requests, providers, a scripted mock |
| `xihe_ecs_agent::agent_memory` | Embeddings, a vector store, conversation windows |
| `xihe_ecs_agent::agent_learning` | Per-agent experience, feedback and optional task evaluation |
| `xihe_ecs_agent::agent_skill` | Bounded tool sequences, branches and composition |
| `xihe_ecs_agent::agent_evaluation` | Isolated benchmarks and paired strategy comparisons |
| `xihe_ecs_agent::agent_cluster` | Durable jobs and authenticated workers with the `cluster` feature |
| `xihe_ecs_agent::agent_evolution` | Candidate validation, strategy versions and rollback |
| `xihe_ecs_agent::model_evolution` | Optional handoff of approved training samples to a host sink |
| `xihe_ecs_agent::agent` | Tools, guardrails, structured output, the ReAct loop |
| `xihe_ecs_agent::agent_orchestrator` | Handoffs, semantic routing, a supervisor, fan-out, task graphs and child agents |
| `xihe_ecs_agent::agent_observer` | An event log and a snapshot |
| `xihe_ecs_agent::agent_runtime` | Plugins, the app, the frame driver |

## Run the demo

```bash
cargo run -p xihe-demo
```

The demo routes a question to a researcher, lets it call a tool, then hands the answer to a scribe. The model is scripted, so it needs no network and no key.

## A minimal agent

```rust
use xihe_ecs_agent::prelude::*;
use xihe_ecs_agent::MockProvider;

let mut app = App::new();
app.add(ToolsPlugin).await?;
app.add(LlmPlugin::new(LlmService::from_provider(MockProvider::text("hello")))).await?;
app.add(ReactPlugin::new(4)).await?;
app.world_mut()
    .spawn_with((ReactAgent::new("scribe", "be brief").ask("hi"),));
assert_eq!(app.run(4).await?, StopReason::Settled);
```

## Learning from verified tasks

Run the offline example to watch the model request change after validation and
return to baseline after two rejected answers. The example clears the conversation
between tasks and checks scripted answers against a reference table.

```bash
cargo run -p xihe-ecs-agent --example learning
```

Learning is opt-in. Attach `Learning` to the same entity as the agent. Register
`LearningSystem` immediately after ReAct, before any system that reassigns or
despawns the worker. Use one entity per task family and trust boundary. Children
start without a learning component.

```rust
use xihe_ecs_agent::{MockProvider, prelude::*};

let mut app = App::new();
app.add(LlmPlugin::new(LlmService::from_provider(MockProvider::text("A")))).await?;
app.add(ReactPlugin::new(4)).await?;
app.add(LearningSystem::new()).await?;
let id = app.world_mut().spawn_with((
    ReactAgent::new("warehouse", "Return only the slot ID.").ask("Slot for red?"),
    Learning::new(),
));
app.run(4).await?;

// The host obtains the expected value independently.
let answer = app.world().get::<ReactAgent>(id).unwrap().answer();
let verdict = if answer == Some("A") { Feedback::Accepted } else { Feedback::Rejected };
let learning = app.world_mut().get_mut::<Learning>(id).unwrap();
if let Some(sample) = learning.experiences().back() {
    learning.feedback(sample.key(), verdict);
}
```

For automatic grading, install `LearningSystem::new().with_evaluator(|entity,
experience, answer| ...)`. The synchronous check runs after ECS guards are released.
Return `Some(Feedback::Accepted)` only when a trusted check passes. Return `None` for
deferred review and retain that experience's key. Repeated or expired feedback
is ignored. A finished answer alone earns no credit.

- **Memory** keeps the latest 64 task summaries by default. They include timing,
  spend, tool names and feedback. Arguments, outputs and questions stay out of
  learning records. The ordinary conversation and journal still contain them.
  `Feedback::Prefer(AnswerStyle::Concise)` records a style preference in this window.
  Tool errors, denials and structured corrections produce a fixed hint for the
  next task.
- **Discovery** nominates a complete sequence after two verified successes.
  The trace accepts up to 16 tool names of 1–64 ASCII letters, digits, underscores
  or hyphens. Longer or invalid traces contribute no skill. These limits apply to
  learning only. Replays and reused journal tool results supply no new evidence.
  When a candidate is rejected, automatic discovery and benchmark selection
  count only new evidence. The host can still submit explicit candidates.
- **Validation** requires a fresh task to independently use the same sequence and
  pass verification. Candidates stay out of prompts. `Learning::propose` imports
  a skill from another agent for local validation. The default selector looks
  for shorter alternatives to an active sequence.
- **Reuse** suggests the sequence on the first model turn of each task only
  when every step is among the currently visible tools. The usual execution
  budgets, permissions and approvals still apply. No tool runs automatically from a recorded sequence.
- **Rollback** restores the previous version after two consecutive failures of
  the active sequence. Rejected answers and tool errors on that sequence
  count as failures. Call `StrategyRollback::rollback` to revert immediately for future
  tasks. Each task keeps the guidance it started with.

Use `Learning::with_policy` to change retention, discovery,
validation and rollback thresholds. Set `discovery_successes` to zero to disable
automatic nomination. With `persist`, SQLite checkpoints include the learning
component, version history and in-flight trace. After restore, read fresh feedback
keys from the restored experiences and reinstall the evaluator. Learning changes
request guidance only. Model weights and ECS concurrency settings stay unchanged.

When recording with `Journal`, ReAct saves the guidance used on each model turn.
Replay the same task sequence with `Learning` attached, starting from the same
task count. `ReplayProvider` supplies the recorded hints even when earlier feedback
is unavailable. Replayed tasks add no learning evidence. Older journals without
these hints may require a new recording if learning changed the original prompt.

### Comparing strategies on held-out tasks

Run the offline [evolution example](crates/xihe-ecs-agent/examples/evolution.rs)
to discover a lookup sequence on two tasks and check it on two different tasks.

```bash
cargo run -p xihe-ecs-agent --example evolution
```

Build a `Benchmark` from `Case::exact` or `Case::graded` with distinct IDs.
Keep the validation set separate from discovery. Supply fixed JSON inputs and
responses with `Case::fixture`. Each run creates a fresh app with only those
tool fixtures. The host controls the model factory and grading function.
A real provider can incur charges for every baseline and candidate run.
The per-case timeout defaults to 60 seconds.

`Benchmark::run` records scores, tool traces, errors, elapsed time, calls and
tokens. `StrategyPromotion::compete` deduplicates discovered and supplied sequences,
including longer alternatives. A competition needs at least two cases and
at least `validation_successes` cases. Each candidate must use its declared
sequence and pass every case without tool errors or denials.
`Report::improves` requires matching providers and configured models.
Both the baseline and the candidate must finish every case.
`Measurement::response_models` records the model returned on each turn.
For each case, the baseline and candidate must use the same actual model
on every turn. Missing model IDs or mixed models prevent promotion.
Candidates must improve quality without regression or match quality while
reducing at least one cost without increasing any others. Timing is informational.
Use `Report::has_complete_usage()` to check token coverage. A zero input or
output count can indicate missing data. If either report has such a turn,
the comparison ignores token totals. Ranking also ignores tokens when the
baseline or any eligible candidate has incomplete usage.

Use `Learning::require_benchmark()` on the agent and register an
`EvolutionSystem` after `LearningSystem` for automatic evaluation.

```rust
let system = EvolutionSystem::new(entity, suite, model_factory)
    .on_report(|reports, installed| {
        println!("{} strategies, installed = {installed}", reports.len());
    });
app.add_system(SystemSpec::new("evolve", system));
```

If no strategy wins, automatic evaluation waits for fresh verified evidence
for that sequence or an explicit `Learning::propose`. Unrelated tasks do
not repeat the experiment. Checkpoints preserve which evidence has already
been evaluated.

For manual control, run the competition outside ECS guards and pass its
result to `StrategyPromotion::promote`. A new trial, feedback, rollback or restore
invalidates outstanding comparisons. Reinstall the benchmark, model factory
and systems after restore. Use `SkillPlan::Choose` and `SkillPlan::Chain`
with `resolve` to build a candidate from named branches and host parameters.
The result still goes through normal tool visibility and permission checks.

### Background evaluation

The [offline example](crates/xihe-ecs-agent/examples/evolution.rs) runs a
competition on a Tokio task. The synchronous API remains available.

```rust
let system = EvolutionSystem::new(entity, suite, model_factory)
    .background(&app, 2, 32)
    .on_error(|error| eprintln!("{error}"));
app.add_system(SystemSpec::new("evolve", system));
```

Each system runs one competition at a time. This example allows two candidate
strategies in parallel and up to 32 samples in total, including the baseline.
The host sets both values. A competition that exceeds the sample budget
fails before calling a model. `Benchmark::with_token_budget` checks each
sample's reported usage before the next turn. A single turn can exceed the
threshold. `Competition::run_bounded` provides the same controls for manual runs.

The app can settle while the experiment runs. Use `run_events` to wait for
the result or drive another frame later. An external command delivers results
at a frame boundary. The system checks the entity and learning identity before
installation. A task, review or rollback during evaluation invalidates the
comparison. Stopping the app cancels background work. After restoring a
checkpoint, register a new system and run a frame to evaluate unconsumed
evidence from scratch. Partially completed model calls may incur charges.

### Continuous evaluation and rollout

Opt in with `EvolutionSystem::background(...).continuous("suite-v1")`.
Ordinary task starts and positive reviews can overlap a frozen experiment.
Strategy changes, negative evidence, explicit nominations and entity replacement
invalidate its result. A running task keeps its original strategy. Checkpoints
save completed sample measurements. The same experiment version, strategy
revision, ordered case IDs and ordered tool sequences permit resumption.
**Change the experiment version** whenever the model, questions, fixtures,
instructions, scorer or budgets change. Only restore trusted checkpoints.

`Learning::with_canary(5, 3)` suggests a newly benchmarked skill on the first
task and then every fifth task until three actual reuses pass review. Control
tasks cannot trigger a rollback of the candidate. `with_retirement(10, 80, 30)`
rolls back if fewer than 80% of the last ten reviewed reuses passed or if
30 eligible completed tasks went by without reuse. Windows are bounded by the
experience capacity. The [offline example](crates/xihe-ecs-agent/examples/evolution.rs)
shows the opt-in configuration.

### Versioned workflows

Use [SkillWorkflow](crates/xihe-ecs-agent/src/agent_skill/workflow/mod.rs) for
host-defined procedures. Bind typed JSON values with `Argument::Input`,
check preconditions with `requires` and compose forward-only steps with
`then`. `WorkflowHistory::start` freezes the selected version and checks
all branches against the task's visible tool registry. Send each proposal
through the host's current permissions, budgets and approval flow. Pass
its actual result to `observe`. Denials stop the workflow. Recovery is
available for read-only calls. A clean successful path yields a tool-name
candidate for independent validation. The [workflow tests](crates/xihe-ecs-agent/tests/workflow.rs)
show input binding, verification, recovery and version rollback.

`Learning::with_mining(3)` nominates common contiguous steps from three
independently accepted tasks for benchmarking. `mine_workflow` also recognizes
repeated read-only substitutions following a tool failure. It maps required
schema fields to inputs by step index and field name, such as `/0/term`.
`WorkflowHistory::publish_checked` tests the draft with supplied
`WorkflowCase` fixtures without running tools. It requires two distinct
cases, matching calls and arguments, successful exits and coverage of every
step and recovery branch. The host still reviews each live proposal.

### Sandboxed skill programs

`agent_skill::program::ProgramSkill` runs signed integer programs in a stack
interpreter with no host calls. Each invocation has 64 stack slots and
4,096 steps. Code can contain jumps and conditional branches. Arithmetic
overflow, invalid stack use, timeout and division by zero fail the call.
Use `install` with reviewed fixtures or `evolve` with a model and attempt
budget. The model sees the specification and previous code. Tests stay
local. The host can serialize the eight-version history, roll back and
register a clone as a read-only tool. Re-register after changing the version.

```rust
use xihe_ecs_agent::agent_skill::program::ProgramSkill;
let mut square = ProgramSkill::new("square").unwrap();
let code = r#"["input","dup","mul","return"]"#;
assert_eq!(square.install(code, &[(-3, 9), (5, 25)]), Some(1));
assert_eq!(square.evaluate(10), Some(100));
```

The optional `wasm` feature adds `agent_skill::wasm::WasmSkill`. Supply
a trusted absolute Node executable, previously tested dependencies, module
bytes, input/output fixtures and a wall-clock timeout to `install`. The
complete chain must pass every fixture. Each invocation runs in a fresh
process. The guest imports only a fixed one-page `env.memory` and exports
`run(i32) -> i32`. Read and write UTF-8 JSON at offset zero, with lengths
in bytes and a limit of 32 KiB in either direction. A chain runs at most
16 modules. The host kills a timed-out process. Use OS resource controls
when executing untrusted workloads. The timeout covers execution and does
not impose an OS memory quota on the Node process.

Use `WasmHistory::new(name, engine, tests, timeout)` for model-generated
modules. `evolve` asks the provider for bytes. The host supplies the tests,
dependency list and attempt budget. `migrate` runs those same tests with
new dependencies. A failed candidate leaves the active chain unchanged.
`rollback` restores the previous chain from a history of up to eight releases.
Register a clone of the active skill after each change. Pass the same
`Arc<Semaphore>` to `with_pool` on each history to share a host-selected
process budget across validation and execution. Waiting counts toward
the timeout. Existing registered clones retain their original pool.
Use `save_to(&mut manifest)` to include the release chain in an
`agent_learning::EvolutionManifest`. On restore, call `restore_from`
with the current host's dependency allowlist. The current engine runs
the host's tests on every release before replacing the history.

### Connecting the learning loop

[AgentRuntime](crates/xihe-ecs-agent/src/agent_runtime/managed/mod.rs) owns an
App and installs the selected systems in frame order. Start with
`AgentRuntime::configure(service, tools)` or use `AgentRuntime::builder(app)`
after restoring a world. Register workers before calling `build`.
The host supplies all tools, models, authorization and evaluation functions.

```rust
use xihe_ecs_agent::*;

let service = LlmService::from_provider(MockProvider::echo("ok"));
let mut builder = AgentRuntime::configure(service, ToolRegistry::new());
let id = builder.register(
    ReactAgent::new("reader", ""),
    Learning::new().with_adaptive_policy(16),
    WorkerProfile::default().offer("read", 1, &[], "read"),
)?;
let mut runtime = builder.build().await?;
runtime.submit(id, "ready?")?;
runtime.run(4).await?;
let learning = runtime.app().world().get::<Learning>(id).unwrap();
let key = learning.experiences().back().unwrap().key();
assert!(runtime.review(id, key, Feedback::Accepted));
```

Use `cancel` at frame boundaries and `listen` for an event-driven application.
Cancellation records the current learning trial and its spend before returning,
so a new submission can safely reuse the worker. A task graph must still
collect its cancelled assignment before the worker can take a direct submission.
The [managed tests](crates/xihe-ecs-agent/tests/managed.rs) exercise generated
goals, multi-round reflection, training capture and supervised workflows.

Choose the following systems independently. The runtime keeps them opt-in.
Install each entity-specific system with the new entity ID after a restore.

| When | System | Behavior |
| --- | --- | --- |
| Before React | `WorkflowSystem::new(entity, minimum, cases)` | Derive workflows from at least two accepted tasks. Require successful fixtures covering every branch before publishing a version. |
| Before React | `CognitionSystem::new(entity, scope, encoder, threshold)` | Use keyword and vector matches, then optionally follow a relation with `with_relation`. |
| After React | `LearningSystem` | Collect completed outcomes and accept host verdicts. |
| After LearningSystem | `ReflectionSystem::new(entity, critic, ["lookup"])` | Classify a rejection and nominate a different read-only sequence for independent testing. |
| Before TeamSystem | `TeamFormation::new(["read", "write"])` | Enroll learning entities offering exactly one allowed capability. Suspend automatic members that lose eligibility. |
| After TeamSystem | `SkillPublisher` | Send a verified tool-name sequence or withdrawal to the coordinator with a monotonic revision. |
| Before local evaluation | `SkillSubscriber` | Receive suggestions via mutual TLS. Require local read-only tools and `Learning::require_benchmark()`. |
| Last | `RuntimeCheckpoint` | Commit the frame and protect tool intents when persistence is enabled. |

Ordinary questions use the model. Call
`agent.ask_workflow("find slot", serde_json::json!([{"term":"green"}]))`
to opt a task into a previously validated workflow. The host provides fresh
arguments for each step. The current tool registry, approvals and budgets
still apply. A rejected result withdraws the matching version. The final
answer may still require the model. See the [execution and withdrawal
tests](crates/xihe-ecs-agent/tests/learning.rs).

Cognition is explicit permission to send the query and topic names to the
configured encoder and up to four supported facts from one scope to the
model as reference data. Each fact requires at least two supporting votes.
The system checks visibility and expiry again before composing each request.
Use trusted sources and enforce tool authorization independently of prompts.
Reflection uses structured counters and tool names. A proposed sequence can
enter the candidate queue only when independent benchmarking is required.
Inspect `Learning::diagnosis()` to see the proposed cause and candidate.

**Knowledge and reflection.** The checkpoint stores topic embeddings for the
latest scope, encoder ID and dimensions. Change the encoder ID when its
semantics change. Forgetting a fact drops its cached vector.
`knowledge_path(scope, from, to, relations, hops)` performs a bounded breadth-first
search within a single scope, using edges with two or more supporting votes.
`ReflectionSystem::with_rounds(3)` requests up to three diagnoses, considers six
prior redacted outcomes and submits distinct read-only alternatives to the
same independent competition. The upper bound is four rounds.

**Skill programming.** `WorkflowSystem::with_author(service, spec, allowed, attempts)`
uses a separate model after sufficient accepted samples. It receives the host
specification and up to eight verified paths containing only permitted read-only
tool names. A failed program can be revised on the next frame within the
original attempt budget. The author sees the failure category, applicable
step index and previous input mappings. Fixture IDs, values and expected
outputs remain in the sandbox. The compiler accepts a JSON array
with up to 16 forward-only steps and a 16 KiB source limit.

```json
[{"tool":"echo","inputs":{"text":"/value"}}]
```

Each step can specify an `expect` pair of JSON pointer and expected value,
a `pass` flag for early success or a zero-based `recover` target for failure.
The sandbox replays fixtures without invoking real tools. At least two tests
must cover every step and recovery branch. The workflow is used only on
explicit `ask_workflow` requests. Use `Learning::withdraw_workflow` for rollback.
The language has no shell, file, network or arbitrary code primitives.

**Adaptive evidence.** `with_adaptive_policy(window)` counts disjoint groups
of 4 to 4,096 eligible reviews. At least 25% negative outcomes raise discovery
and validation thresholds by one, up to four additional observations.
A clean window removes one increment. Host minima, disabled discovery,
rollback rules and required independent evaluations remain in force.
`set_adaptive_policy(None)` restores the original thresholds. This is an
online feedback rule over evidence thresholds.

`Learning::with_policy_search(window)` enables a separate UCB1 experiment
across the host thresholds and variants requiring one or two additional
observations. Each arm earns the fraction of clean, accepted outcomes in
its window. Delayed feedback from a closed window cannot influence the next
arm. The checkpoint preserves trial counts and rewards. Inspect
`LearningStats::policy_trials` for exploration counts. Compare against
an independent baseline before drawing conclusions about quality.

### Evaluation and training data

`Corpus::partition(question)` assigns a normalized question to a stable group
before discovery. About 20% are reserved for independent evaluation. Submit
only reviewed, de-identified questions and answers with `add_reviewed`.
`capture` accepts a completed and approved experience only in the training
group. The host is responsible for matching the sanitized pair to the
experience. Use `remove` to forget a question and regenerate downstream
exports. Deduplication folds case and whitespace. Separate paraphrases and
related tasks at the source when constructing a benchmark.

`export_training(writer)` emits training-only JSONL in chat messages format.
`fixture` installs static tool responses for held-out cases. Call
`experiment(instruction, model_revision)` to build an exact-match benchmark.
Include provider, model revision and sampling settings in the model revision
string. The content version covers these inputs, the dataset and fixtures.
`Experiment::into_evolution` carries the version into continuous evaluation.
The running agent keeps its existing model. For opt-in automatic collection,
use `LearningSystem::with_training_corpus` for the built-in corpus or
`with_training_sink` for a host implementation of `TrainingSink`. Both call
the host redactor only for synchronously accepted, error-free training
samples. The runtime checks the original task question before redaction
and the redacted question afterward. JSON
repair prompts never replace the question. Collection skips a task if the
window has dropped the question or an older checkpoint lacks its position.
Return `None` to discard a pair. The sink receives only the redacted
`TrainingSample { question, answer }`. Its synchronous `record` method runs
outside ECS guards. Queue slow work and handle duplicates at the sink.
A write error logs a warning and leaves the agent's verdict intact.
Keep independent evaluation prompts out of online learning.
`export_holdout` emits a distinct question/expected format for final evaluation.

The [offline trainer](sdk/python/xihe_train.py) uses NumPy. The following
example creates a synthetic corpus, trains a small byte-level causal model,
fits a rank-six output adapter with frozen base weights and distills a
smaller student from teacher probabilities and reviewed targets. The model
uses the last 24 bytes of context. It is intended for small tasks with short
answers. Use a fresh directory for each version.

```sh
cargo run -p xihe-ecs-agent --example produce -- target/samples
python3 -B sdk/python/xihe_train.py train target/samples target/v1
python3 -B sdk/python/xihe_train.py predict target/v1/student.npz "sample 181 color blue"
```

Use `--base target/v1/base.npz` to fine-tune an existing Xihe base artifact.
The trainer checks the split again and reads evaluation answers after fitting.
Compare `report.json` before selecting a version. Keep the previous directory
for rollback. This format is specific to the offline trainer. Production
providers and their weights are never changed by these commands.

Run the [local evaluator](crates/xihe-ecs-agent/examples/evaluate.rs)
against an existing OpenAI-compatible server on 127.0.0.1. Set
`XIHE_EVAL_TOKEN` if authentication is required. The first command uses
synthetic arithmetic. The second compares a baseline and a tool suggestion
on the same synthetic warehouse tasks with a read-only lookup fixture.
Both spend real inference tokens. Neither changes a live policy.

```sh
cargo run -p xihe-ecs-agent --features openai --example evaluate -- 8000 MODEL_ID
cargo run -p xihe-ecs-agent --features openai --example evaluate -- 8000 MODEL_ID --tools
```

### Local transformer adapters

The [transformer trainer](sdk/python/xihe_transformer.py) reads the same
training and held-out files. Supply two immutable local Hugging Face model
directories with matching fast tokenizers, context limits sufficient for
the samples, safetensors weights and linear `q_proj` and `v_proj` layers.
The student must have fewer parameters. The trainer freezes both models,
fits teacher LoRA matrices, then fits the student against a mixture of
reviewed answers and teacher distributions. Only answer tokens contribute
to the loss. Both models must fit the chosen device at once.

For a cold student with a linear `lm_head`, pass `--adapt-head` or
`adapt_head=True` to also train a low-rank output projection. Its memory
cost grows with vocabulary size. The teacher retains the attention-only
configuration. The report records the setting for serving and subsequent
fits must use the same configuration as their parent.

```sh
python3 -B sdk/python/xihe_transformer.py target/samples target/v2 /models/teacher /models/student --rank 8 --epochs 1
HF_HUB_OFFLINE=1 python3 -B sdk/python/test_transformer.py
```

The test uses small synthetic Llama fixtures and the Rust `produce` example.
See the transformer CI job for dependency versions. Keep the model and
version directories private and immutable. `Canary(version, "student")`
checks the held-out floor and baseline, then routes a stable fraction of
sessions to the adapter. `predict(session, question)` returns the answer
and an optional review ticket. Call `review(ticket, accepted)` with an
independent result. Each completed review window can promote or revert
the adapter. `rollback()` returns to the frozen model. Traffic state is
process-local and resets to canary on restart. Tickets are opaque and
single-use. They expire on restart and on rollout transitions. A successful
review window for an already active adapter preserves outstanding tickets.

For CPU data parallelism, start the trainer with `torchrun` on an isolated
host-provisioned Gloo network. All ranks require identical immutable models,
tokenizers and training files. Each rank computes gradients for disjoint
examples. The final batch uses only the remaining examples, without padding
or duplicating samples. Before training, ranks compare the data, model
weights and configurations, including chat templates and special tokens.
They check the adapter weights again after synchronization. Rank zero alone
evaluates and publishes the adapter.

```sh
torchrun --standalone --nproc-per-node 2 sdk/python/xihe_transformer.py target/samples target/dist-v1 /models/teacher /models/student --distributed --rank 4 --epochs 2
```

For multiple hosts, configure the rendezvous and network interfaces through
your private launcher. The runtime's worker certificates do not protect the
Gloo data plane. Keep it within a trusted network. Review the artifact ID
reported by rank zero separately. Pass the host-mounted release directory,
a local cache directory and that trusted ID to
`xihe_distributed.import_artifact` before loading. Use identical local base
model paths on serving nodes. Distributed training restarts from the last
accepted parent. Epoch-level resume applies to single-host pipeline fits.

For a durable single-writer workflow, use
[`EvolutionPipeline`](sdk/python/xihe_pipeline.py). Supply a private
directory, local teacher and student paths and a host approval function
that returns a sanitized pair or `None`. Call `capture(question, answer,
accepted=verdict)` after independent review. A maintenance worker calls
`advance()` when ready for training. The default gate requires 100 new
training samples and 20 held-out samples. Normalized prompt hashes keep
the two partitions separate. Duplicate prompts carry no extra weight and
conflicting labels raise an error.

With an explicit `pipeline` and nonempty `session`, `Xihe.solve` tries the
serving model first. The agent runs the task in the configured MCP session
only when no local release was selected. If a selected release produces
an incomplete answer, the question stays local even for sessions outside
the canary. An immediate end-of-sequence token or a decoded answer containing
only whitespace or special tokens counts as incomplete.
`EvolutionPipeline.predict_routed(session, question)` returns
the answer, review ticket and an explicit routing flag. Direct callers of
`predict` still receive the original pair. Model-only answers receive no
agent feedback. Supply an independent verifier
returning a boolean. Failed or incomplete MCP work cannot enter training.
Online prompts are excluded from the holdout before and after sanitization.
Prepare an independent set of reviewed examples with `capture` before
starting live traffic. Online feedback alone cannot create this set.
Alternatively, provide `validation_source` as a callable returning an
independent stream of reviewed pairs. While the holdout is short, each
fit reads a bounded prefix. Advance the stream between calls if needed.
This option requires an `audit(q, a)` callback. It runs on both partitions
after redaction and must return `True` to admit a sample. Set `retries` to
bound extra attempts for I/O and SQLite operational errors. A quality
rejection never triggers an automatic retry.

```python
from xihe import Xihe
from xihe_pipeline import EvolutionPipeline

# approve and verify are host functions. Approve returns a sanitized pair or None.
pipeline = EvolutionPipeline(private_dir, teacher, student, approve)
try:
    with Xihe(binary, local=(port, model)) as client:
        decision = client.solve(question, session=session_id, pipeline=pipeline, verify=verify)
finally:
    pipeline.close()
```

With the pipeline enabled, `solve` schedules background training after review.
If a rollout change expires the ticket during verification, `solve` keeps the verified result
and applies the usual capture policy without scoring the new release.
Calling `review` directly with an expired ticket raises `StaleReviewTicket`,
a subclass of `ValueError`. Direct callers can
inspect the future returned by `schedule()`. A single worker coalesces
requests. It copies a training snapshot under the lock and trains outside
the serving lock. A failed job can be retried. `close()` waits for this
worker. Size the host for concurrent serving, training and candidate loading.
The SQLite training queue stores the last coalesced request and failure
count. Call `pipeline.recover()` after rebinding host policy to resume a
queued, interrupted or failed request. During an identical single-host fit,
the most recent completed teacher and student epochs are restored from
private safetensors files, including AdamW moments and permutation state.
A changed training partition, model path, parent, generation or training
configuration prevents reuse. Keep base model paths immutable.
Subsequent fits start from the active adapters, use new samples and replay
a bounded subset of earlier data. `versions()` lists model IDs, parent IDs,
sample counts and rollout decisions.

Candidates must meet the quality floor and preserve every answer the
frozen student or active adapter got right on the same holdout. Use `predict` and
`review` to manage the canary. Before the first release the host must
supply its own baseline. SQLite stores sanitized samples, release names
and review counts. On restart use the same policy and immutable model
directories. Pending tickets expire. A failed review window restores the
previous adapter when available, otherwise it disables the adapter.
Keep a separate final test set for independent release decisions.

If a reviewed label is withdrawn, call `pipeline.withdraw(sanitized_question)`
with the exact prompt returned by the approval function. This blocks future
capture of the normalized prompt and removes the sample if present. Removing
a stored sample retires the pipeline's routes, makes in-flight fits stale
and resets the next fit to the frozen models. The host remains responsible
for retiring any exported artifacts and managing older files or backups.
A failed SQLite commit during review leaves the ticket available for retry.

### Autonomous study

[`StudyLoop`](sdk/python/xihe_autonomy.py) runs in a host process. It picks
due topics by failed checks and freshness. With a dedicated MCP client,
it resets the session and tests the current answer first. A correct answer
defers study until the next review. A failed check triggers retrieval.
Unavailable inference defers the topic without fetching evidence. Interrupted
practice and transport errors leave the topic's failure count unchanged.
Practice has no authority to approve a release, reward the runtime or add
a training pair. With no client the loop goes straight to retrieval.

```python
from xihe_autonomy import StudyLoop, Topic

# The host provides a public question, fixed URLs, a parser and an independent verifier.
study = StudyLoop(private_dir, "study-v1", {
    "units": Topic(public_question, (first_url, second_url), ttl=86400, train=True)
}, extract, verify, budget=20, pipeline=pipeline)
try:
    study.run(stop_event, interval=60, client=dedicated_client)
finally:
    study.close()
```

Use one owner per campaign. `tick()` runs one attempt. `run()` waits
between attempts until the host signals stop, the campaign is paused or
the attempt budget is exhausted. `observe(name, False)` raises the priority
of a known topic. `pause()` and `pause(False)` persist across restarts as
does budget usage. Stop and join the runner before closing its database.
A pause prevents new study attempts. It does not cancel a training job
already submitted. Call `pipeline.rollback()` to revert a release.
`study.revoke(name)` clears the topic's evidence, cancels publication of
pending downloads and disables the topic across restarts of that campaign.
On new captures, the pipeline records an opaque campaign/topic identifier
alongside the sanitized key. Revocation also retires derived topics,
withdraws linked samples, disables dependent local routes and fences
in-flight fits. Reopening the study loop replays pending revocations. Use
a unique campaign name per pipeline. Older unlinked samples still need
`pipeline.withdraw(sanitized_question)`. Exported copies on other hosts
require separate retirement. A pause followed by a resume invalidates
pending downloads.

The host chooses independently operated HTTPS endpoints and enforces its
own egress policy. Use public URLs without secrets. Xihe sends fixed GETs,
does not follow redirects and accepts up to 256 KiB of JSON or plain text
per source. `extract(name, text)` returns a value from a known schema.
Treat it as data. Do not execute responses or grant tools based on them.
Two distinct hostnames must agree, no parsed answer may disagree, and
`verify(question, value)` must independently confirm the value. The host
can read `recall(name)` to get an unexpired answer and source fingerprints.
Exercise care when changing the verification policy or dataset. Expiry
and conflicting refreshes clear study access but cannot untrain a model.
Training is opt-in per topic and still requires the pipeline's approval,
partition and evaluation checks. Network access alone never updates weights.

Run `python3 -B scripts/public_study.py` to test two fixed public HTTPS
requests against PyPI and GitHub. It verifies release metadata for a known tag
in a temporary campaign without training. The endpoints share the upstream
project, so this checks transport and parsing only.

### Discovering topics and testing strategies

Pass `study=study` to `Xihe.solve` and provide a `discover(question)`
function to `StudyLoop`. This local approval function may return `None`
or a pair of an existing template name and a sanitized public question.
Only an explicit negative verdict on a non-practice answer triggers discovery.
Missing answers and tool failures alone cannot open a new topic. The loop
deduplicates the public question, prioritizes it, persists the new topic
and inherits the template's fixed URLs, expiry and training permission.
Use `max_discovered` to bound additions. Never derive a URL from task text.

Pass a `xihe_strategy.StrategySearch` instance as `strategies` to `solve`
for the MCP baseline. Supply a private directory and approved prompt hints.
The search records a fingerprint of each live question before returning
the prompt. Pending reviews and feedback for older strategies keep those
questions out of future validation sets.
The SDK sends the approved prefix separately from the question. The MCP
runtime renders it in the original user turn for that task and discards
it at completion or cancellation. Subsequent tasks and restored sessions
retain the original question. Upgrade the SDK and MCP binary together.
Earlier checkpoints may already contain hints embedded in user text.
After a rejected answer the search can combine hints, compare candidates
with the serving prompt on fresh cases, reject regressions, promote gains
and roll back after poor live reviews. Automatic experiments require both
`validation_source()` and `infer(prompt)`. The former yields fresh reviewed
question/answer pairs. The latter must use an isolated, reset client without
access to labels or feedback. Calls are synchronous. Without these callbacks
use `optimize(source, infer)` on a maintenance turn. The persistent budget
limits the number of variants. Retain a separate final test set.

For generated strategies, supply `author=PromptAuthor(author_client, goal)`
and a host callback `approve(hint)` to `StrategySearch` from
[`xihe_strategy`](sdk/python/xihe_strategy.py). Use a separate client that
can be reset on each attempt. The author receives approved instructions
and experiment summaries. Keep evaluation questions and labels private.
With an empty hint list every candidate is generated. With presets the
search alternates between generation and combinations. Approval is checked
again before use, including after restart. Invalid and interrupted generations
consume budget. Only paired gains with zero regressions and the configured
minimum accuracy can replace the serving strategy.

### Local model checks

Use `scripts/model_suite.py --local PORT MODEL` via Python after building
`xihe-mcp` with `openai`. Repeat the flag for multiple loopback endpoints.
Set `XIHE_LOCAL_TOKEN` if needed. Each case starts a new session. The report
contains exact-match counts and median elapsed times for four synthetic
domains. It is a smoke test for the model and MCP integration.
`--repeat 2` repeats each case in an isolated session. `--require-models 2`
requires two distinct model IDs. `--domain-floor 0.9` checks each domain
separately. `--compare` alternates request order for a paired test with fixed
format guidance. The check requires at least one gain and zero individual
regressions per model. It reports the results without changing routing.
Use `--baseline-tokens 64 --candidate-tokens 1024` for a paired comparison
of identical prompts with two positive token budgets. Separately, `--planning-check
--baseline-tokens 1024 --repeat 2 --domain-floor 0.9` tests a prerequisite
hint on six separate questions. Repetitions measure consistency and do
not increase the number of distinct questions. `--chain-check` compares
a worked example against the same unassisted prompts on 20 reproducible
four-step chains. `--cases reviewed.jsonl` replaces the synthetic set with
host-provided data. Each line has three string fields, `domain`, `question`
and `expected`. Repeated normalized questions are rejected. Use domain
labels suitable for the report and questions approved for local inference.

For structured task graphs, `client.verify_order(nodes, proposed_ids)`
keeps valid proposals and only corrects invalid proposals when the Rust
planner establishes a unique execution order. Ambiguous repairs return
`None`. Run `python3 -B scripts/check_planning.py --local PORT MODEL` to
measure raw and tool-assisted answers separately. `--retry` allows one
fresh request for incomplete synthetic tasks. Corrected answers never
earn positive model feedback.

### Layered memory

`Learning::new().with_layers(32, 128)` keeps up to 32 facts and 32 procedure
summaries for up to 128 subsequent task starts. `working_memory()` returns
guidance frozen for the current trial. `experiences()` retains the original
episode window. `procedures()` aggregates verified outcomes by tool sequence.
Late feedback contributes to counts without replacing newer corrections.

Use `remember_fact(key, value, None, related_skill)` to add a fact. Updating it
requires its current version from `fact(key)`. A stale version fails without
overwriting the value. `related_procedure(key)` looks up the associated
summary. Fact values stay out of automatic prompts. SQLite checkpoints
include these layers, so protect the checkpoint as application data.

For evidence-based knowledge, use `Learning::with_knowledge(scopes, capacity,
lifetime)`. Select personal, project or team scopes explicitly. These labels
partition the agent's own evidence. The host controls who may access the
component. A trusted `LearningSystem::with_extractor` can extract structured
claims after acceptance. For delayed feedback use `learn_fact` with the
experience key. Each task contributes at most one vote per scope and key
in the retained evidence. A value needs a strict majority. Queries match
topic terms and rank results by importance, support and age. `recalled()`
exposes up to four matches frozen at task start. Sending evidence to the model
requires explicit enrollment in `CognitionSystem`.

Call `consolidate(minimum, lifetime)` after `with_knowledge` for a separate
bounded archive. Unanimous evidence from at least two sources can outlive
the short window. A contradictory observation removes the old summary.
`forget_fact` clears a key from evidence, summaries and current recall.
`follow` traverses same-scope `subject/relation` links and returns each
supporting record. `SemanticIndex` caches topic vectors, rechecks access and
validity on lookup and sends only the query and topic names to the chosen
embedder. The bundled hashing embedder measures lexical overlap. Supply a
semantic model for synonym matching.

### Approximate recall and strategy transfer

`agent_learning::RecallIndex` maintains a mutable per-scope index over
majority conclusions. Use `upsert` and `remove` to synchronize changes
and expiry. `compact(key)` reduces a cold vector to signed 8-bit coordinates.
Quantization can change similarity near a threshold. The original bucket
keys remain available for deletion. `path` traverses an adjacency index with a relation allowlist.
`nearest` probes six random-hyperplane tables, then ranks at most the supplied
candidate budget by cosine similarity. Approximation can miss results.
`SemanticIndex::approximate(budget)` refreshes the snapshot on evidence
changes. It updates newly observed topics incrementally, checks current
evidence for hits and rebuilds on deletion, expiry or an unknown revision.
Archived topics use the cold index while the reusable embedding cache
keeps full precision. The corresponding
`CognitionSystem` option limits vector comparisons. After a cancelled
search, the next request rebuilds the index with the same budget. Evidence checks and
keyword recall can still visit all live records. To measure self-retrieval
on synthetic vectors, run `cargo run --release -p xihe-ecs-agent --example recall -- 100000`.

With `persist`, `agent_learning::RecallStore::open(path, scope, encoder, dimensions)`
maintains SQLite buckets and relations. Use a stable, nonzero vector for
each topic. Call `vote` with the authenticated source and increasing revision.
Two distinct sources and a strict majority publish a fact. A tie removes it
from `nearest` and `path` atomically. Use a key like `A/next` with value
`B` for a directed edge. A vote with `None` retracts one source. `forget`
clears all current values, vectors and edges for that topic. Source IDs,
topic keys and revision numbers remain to reject stale votes. Use a private
database and apply host retention and access rules to backups as well.

To use disk recall before inference, configure
`CognitionSystem::new(...).persistent(path, owner, budget)?` with a stable
owner unique in the database and a nonzero candidate budget. The system
reconciles changes to eligible evidence before new tasks, including
withdrawals and expiry. Zero-vector topics remain available to keyword
lookup, and zero-vector questions skip semantic matching. Invalid dimensions
and non-finite embeddings still raise errors. The system checks current scope and support before sending
retrieved context. Rebind the owner, encoder and index after restore.

`agent_learning::MetaRouter` chooses a host-approved model, planning
instruction and tool subset. Use `allow` to register local strategies and
`relate(source, target)` to transfer a bounded prior for identical strategy
IDs. Use a new ID when behavior changes. `register` creates a fresh trial
agent with the intersection of host and strategy tool permissions. Use
`submit_next` to collect reviewed outcomes and select a strategy before
each task. Switching strategy clears the conversation. Delayed feedback
is credited to the original strategy. Call `observe` after the final review.
Lifetime scores supply a bounded prior alongside discounted recent scores.
Serialization retains scores. Hosts must reauthorize strategies and transfer
directions after loading. Unreviewed successful tasks supply no reward.

For cost-aware selection, call `MetaRouter::set_costs(domain, RoutingCosts { ... })`
after registering strategies. Provide a `ModelPrice` per eligible model,
positive cost and latency scales, and a difficulty from 1 to 5. Update the
domain with `set_difficulty` before dispatch. Use separate domains for
concurrent difficulty classes. Only priced, authorized models participate.
The score subtracts normalized latency and cost divided by difficulty.
Local usage and latency averages give the latest task 20% weight after
initialization. When both token counts are zero, the router updates latency
only. It uses the host estimate until it receives the first usage report.
Prices and difficulty must be supplied again after restore.

For ordinary submissions and graph dispatch, pass the router and registered
trials to `RuntimeBuilder::routing`. The system reads feedback on the next
frame and switches strategy before inference, keeping the new question.
Run a frame after the final review before taking a SQLite checkpoint.
It saves router scores automatically. Install an `EvolutionManifest`
resource with `bind_model(domain, version)` and any saved skill histories
to include their approved IDs and chains. Hosts resolve and reauthorize
artifacts, models, strategies and transfer directions on restore. Restore
fails before replacing an existing `MetaRouter` or `EvolutionManifest` if
the checkpoint contains the same resource. Use
`MetaRouter::resume` on an idle or completed agent to track new trials.
The routing system watches changes per shard and rebuilds its view after
structural changes. To measure a sparse team run
`cargo run --release -p xihe-ecs-agent --example routing -- 10000 10 60`. Arguments
are registered agents, active agents per batch and number of batches.

### Sharing verified skills

Use one `TeamLibrary` per trust domain. Publish a locally active skill for a
task family. `offer_to` nominates it on another agent, which must validate
it under its own learning policy. `record` checks the receiving instance,
task sequence and verdict. Each recipient can vote once per publication.
The quorum controls team verification and withdrawal. Team rollback affects
distribution. Each agent retains control over its installed version.
Keep the library in the host process. After restart, rebuild it and collect
fresh votes before republishing.

For automatic transfer, insert a `TeamExchange` resource, enroll permanent
worker names in one family each and install `TeamSystem` after `LearningSystem`.
Names identify trusted principals across checkpoints. Never reassign a name
to another principal. The exchange saves nominations, votes and publication
history with the world. Withdrawal cancels outstanding team nominations.
Reviewed outcomes also update matching `WorkerProfile` scores in units of
turns. Use one source of scoring per task to avoid counting it again through
`GoalDriver::with_cost`.

`Learning::stats()` reports accepted and reviewed tasks, actual sequence reuse
and reported tokens over the retained experience window. It also tracks
lifetime automatic comparisons, promotions, the last winning quality change
and rollback count. `TeamLibrary::report` exposes transfer and vote counts.

## Orchestration

Handoffs, routing, fan-out and a supervisor are ordinary systems, so a team is
just a schedule. `RouteTask` dispatches a question, `ReactPlugin` advances every
agent with work, and `HandoffWhenFinished` passes the answer on — all in one
`app.run`. The driver keeps going until the world settles.

On an `app` that already has `ToolsPlugin`, `LlmPlugin` and an `EchoTool` registered:

```rust
use xihe_ecs_agent::prelude::*;
use xihe_ecs_agent::{Handoff, HandoffWhenFinished, Roster, RouteTask, Router};

let mut roster = Roster::new();
roster.spawn(app.world_mut(), "looks facts up", ReactAgent::new("researcher", "find the fact"));
roster.spawn(app.world_mut(), "writes the answer", ReactAgent::new("scribe", "one sentence"));

app.add_system(SystemSpec::new("route", RouteTask::new(
    Router::new().when_contains("export", "researcher"), roster.clone(), "when does the export refresh?")));
app.add(ReactPlugin::new(6)).await?;
app.add_system(SystemSpec::new("handoff", HandoffWhenFinished::new(
    Handoff::new("researcher", "scribe", "write this up"), roster.clone())));

assert_eq!(app.run(8).await?, StopReason::Settled);
```

`cargo run -p xihe-demo` runs this team end to end; `crates/xihe-ecs-agent/tests/full_stack.rs`
asserts on it through the facade alone.

## Concurrency and cancellation

### ECS storage and scheduling

`Schedule::plan` groups consecutive compatible `SystemSpec::compute` systems
when the schedule is built. A conflicting access or an async system starts
a new stage. Use separate calls to `plan` for independent groups that must
run in a particular order.
`Schedule::add` keeps sequential ordering. `Schedule::parallel` checks an
explicit group and rejects conflicts.

Each component type has 16 logical shards, selected by entity slot. Two
systems can write the same component type concurrently on disjoint shards.
A full-column reader waits for every writer of that type. Resources have
separate access declarations, even for the same Rust type. Shard count is
independent of the ReAct concurrency policy.

```rust
use xihe_ecs_agent::{Access, Schedule, Shard, SystemSpec};

struct Age(u64);
let mut schedule = Schedule::new();
let updates = Shard::all().map(|shard| {
    SystemSpec::compute(format!("age-{}", shard.index()),
        Access::write_shard::<Age>(shard), |view, commands| {
            view.edit::<Age, _>(|entity, age| {
                age.0 += 1;
                if age.0 >= 100 { commands.despawn(entity); }
            });
            Ok(())
        })
});
let count = SystemSpec::compute("count",
    Access::read_component::<Age>().and_write_resource::<usize>(), |view, _| {
        let live = view.count::<Age>();
        if let Some(total) = view.resource_mut::<usize>() { *total = live; }
        Ok(())
    });
schedule.plan("age-and-count", updates.chain([count]));
```

The example runs the shard updates in one batch, applies the commands in
registration order, then counts the remaining entities. A compute closure
runs on the Tokio blocking pool with an exclusive or shared view of each
declared partition. Each component shard and resource has its own handoff
lock and wait queue. The scheduler maps declared shards to their readers or
writer when it builds a compute batch. It acquires the selected slots in a
fixed order and releases their locks before the workers run. A blocked batch
waits without holding any columns.

Each view keeps its generation of the entity index and column directory.
The driver briefly withdraws the directory to publish structural changes.
Typed inserts, removals, despawns and tuple spawns can reuse unrelated slots
while existing views keep working. Consecutive spawns follow the allocator's
free list. A spawn after a despawn in the same batch reserves every shard of
its component types. A busy commit queues for the affected slots first.
Repeated contention, arbitrary command closures, custom bundles and explicit
World writes require a full boundary that waits for all generations to return.
Cancelling a wait leaves queued commands available for a later commit.

By default, `Schedule::execute` commits queued structural changes at frame end.
A later stage that declares access to a component affected by `spawn`,
`despawn`, `insert` or `remove` first commits the queue in order.
For same-stage dependencies, entity counts or arbitrary command closures, use
`ctx.apply_commands().await` where the results are needed.
`Schedule::new().with_stage_command_flush()` restores per-stage commits.

The runtime registers its observer and work tracker before parallel execution
when needed. Registering a new resource publishes a new directory. Use
`ctx.with_resource::<T, _>(...)` to read a single resource. Release views
before requesting `ctx.with_world_mut(...)` or flushing commands.

For async systems, take a snapshot with `ctx.with_view(...).await`, release
the view before I/O, and recheck the entity when applying results. Queries
see only the selected component shards. Entity IDs remain world-wide.
Custom `Fetch` implementations should use `Storages::get` and `cursor_of`.
`storage_of` exposes only a contiguous, unpartitioned sparse set.
Standalone `WorldHandle::new` retains explicit read and write guards.
In a driver-managed context, `try_write()` returns `None` and `write().await`
requests a boundary through the owner. System handles are valid only for
that driver run. Holding a live view over an await can delay a commit.

A started compute closure runs to completion even if the caller is
cancelled. In-place writes persist. Each parallel member buffers its own
deferred commands. The stage publishes them in registration order after all
members finish. An explicit flush inside a member includes earlier stages and
that member's commands. Sibling buffers stay private. Cancellation and stage
failure discard unpublished commands. With error isolation enabled, successful
members still publish their commands. `without_command_flush` keeps published
commands queued.

### Resident event loop

Use `run_events` to keep an application waiting for work between frames.
An idle app needs an initial signal. Explicitly mark entities when their
inputs change or enqueue a component update together with its notification.

```rust
let id = app.world_mut().spawn_with((0_u32,));
let wakes = app.wakes();
app.add_system(SystemSpec::on_wake::<u32>("count", |_, value, _| *value += 1));
app.commands().insert_and_wake(id, 8_u32, &wakes);
app.run_events(1).await?;
assert_eq!(app.world().get::<u32>(id), Some(&9));
```

`wakes.mark(id)` requests immediate processing. `after` and `at` schedule a
timer. The earliest pending deadline wins for each entity. `cancel` removes a
pending wake. All wake systems share the same frame batch and skip stale
entity generations. If a stop skips part of a frame, the batch is queued
again for the next `run_events` after `reset_stop_token()`. Handlers with
external effects need their own deduplication.

Each periodic `on_wake` handler keeps its own set of notified entities until
it runs. Repeated marks coalesce for that handler. With `every_frames(n)`,
pending notifications advance the event loop to the next due frame, counting
against the frame budget across calls to `run_events`. With `every_millis(ms)`,
an idle loop sleeps until the earliest deadline or new work arrives.

Active `Work` keeps frames running. Ordinary systems still run each frame.
Only wake systems restrict their component lookups to notified entities.
Use the stop token to interrupt an idle wait. The frame budget counts
executed frames. `App::run` retains its usual return-on-settle behavior.

### External commands and snapshots

Get external handles before calling `App::run`. The driver drains
`App::commands()` in order at the start of each frame. Commands received
during a frame cause another frame while the budget allows. Pending commands
survive a stop or an exhausted budget and run on the next invocation.

```rust
use xihe_ecs_agent::{App, ReactAgent};

let mut app = App::new();
let count = app.watch(|world| world.count::<ReactAgent>());
let commands = app.commands();
let before = count.load();
commands.spawn((ReactAgent::new("worker", ""),));
app.run(1).await?;
assert_eq!(*before, 0);
assert_eq!(*count.load(), 1);
```

`App::watch` computes a projection at registration and after each successful
frame. `WorldSnapshot::load()` returns an owned `Arc<T>`. Keeping it across
frames does not hold any ECS columns. Project only the values you need,
using owned copies for data that contains shared mutable state. The driver
stops computing a projection when the last subscriber is dropped.

### ReAct concurrency

ReAct, the worker directory, trial collection and team systems track point
writes with independent cursors. Each observed component shard retains up
to 4,096 entity IDs. Structural edits, bulk mutable iteration and cursor
overflow trigger a full refresh of that shard. Dispatch and learning request
write access only to candidate shards. Duplicate
agent names require checking ownership across the full agent column.

Agent writebacks queue events for the current `Observer`. ReAct publishes the
batch before returning. Cancelling a standalone run leaves completed events
available to `Observer::flush()` or the next record. Tool intents update the
assigned graph node while holding shared access to the graph. Graph snapshots
copy the current flags.

The caller sets the concurrency policy for ReAct. With no `ExecutionPool` in
the world, every ready agent can proceed. Install
`ExecutionPool::default()` to allow 32 active steps, 8 model requests and 8 tool
calls. These settings leave ECS queries and other systems unchanged.

```rust
use xihe_ecs_agent::{ExecutionPool, LlmService, MockProvider};

let mut pool = ExecutionPool::new(64, 16, 4);
pool.register("local", LlmService::from_provider(MockProvider::echo("ok")), 2);
app.insert_resource(pool);
```

Each ReAct system above can advance 64 steps at once. Agents using
`.with_model("local")` share two of the 16 model slots. A saturated model
waits in its own queue. A step includes generation and its tools, or resuming
a pending approval. If an agent changes models while queued, it releases the
old slot and queues for the current model before summarising or generating.
Queued tasks also pick up changes to the default model service and time
limit. A task waiting to read an edited shard leaves other shards free to run.
Model slots are released before tool execution. When all active steps are
busy, pending requests for model slots are withdrawn so other worlds can
use the shared pool.
`ReactPlugin::new(4)` independently sets the number of rounds per agent per frame.
A private `.with_service(...)` takes precedence over the registered service.

`Guardrails::with_time_limit` covers queueing, generation, async approvals,
stream backpressure and tools. A queued timeout applies only to the task that
set it and is checked against its current limit at writeback. An agent parked
for manual approval consumes no slots. Its deadline is checked when it resumes.
ReAct checks the registered tool instance when a slot becomes available and
again after recording a write intent. Removing or replacing a queued tool
causes that call to be refused, even if the replacement has the same name.
Manual approvals stay bound to the tool instance that requested them.
Async cancellation is cooperative. After dropping an `App::run` future, call
`app.recover_world().await` before synchronous access if
`app.needs_recovery()` is true. A subsequent `run` also recovers the world.
If you cancel while waiting for async approval or a tool slot before any
write starts, the next run can request a fresh model response for that step.
Check external effects before retrying an interrupted write.

Install a `Journal` resource to record model responses and tool results.
Each table partitions records by key. Exports take a consistent snapshot in
a fixed partition order and serialize entries in key order.
`ReplayProvider::new(journal)` reads both from that journal. If a tool round
times out or its results are missing or inconsistent, replay stops. When you
restore a pending approval with a replay provider, the saved request, completed
results and new decision must match the recording. Replay never runs the
remaining tools. On timeout,
the agent and observer retain model usage and completed tool calls. The
conversation marks missing results in the original request order. Replay
also accepts older recordings made before the default tool schema began
rejecting undeclared arguments. Compatibility applies only to the original
entries. Appending new recordings preserves their exact tool schemas.

Tool descriptors built with `ToolDescriptor::new` allow only declared arguments.
Custom schemas supplied with `with_parameters` allow extra keys by default.
Set `additionalProperties` to `false` to reject them or supply a schema for
their values. Both named and extra fields support type unions such as
`{"type": ["string", "null"]}`.

## Task graphs

Add a graph to an app with an LLM service and a resident agent named `lead`.

```rust
use xihe_ecs_agent::{GraphDriver, GraphTask, ReactPlugin, SystemSpec, TaskGraph};

let mut graph = TaskGraph::new(2);
graph.add(GraphTask::child("facts", "lead", "Collect facts"))?
     .add(GraphTask::child("risks", "lead", "List risks"))?
     .add(GraphTask::new("report", "lead", "Write a report")
         .after("facts").after("risks"))?;
app.insert_resource(graph);
app.add_system(SystemSpec::new("task_graph", GraphDriver));
app.add(ReactPlugin::new(4)).await?;
app.run(16).await?;
let result = app.world().resource::<TaskGraph>().unwrap().state("report");
```

The driver validates dependencies and appends predecessor results in declaration
order. ReAct queues ready graph workers by descending priority, breaking ties
by node ID. Independent agents keep their positions in the initial queue.
Priority leaves running steps and per-model capacity limits unchanged.
In the default sequential schedule, child creation and cleanup commit with
their graph assignments at frame end or before a dependent system such as
ReAct. Standalone, parallel and error-isolated graph drivers commit directly.
Child agents inherit the parent's role, model, guardrails, output format
and per-request output limit. Each child starts a fresh conversation, tracks
its own spending and is removed when its task finishes. Use
`.retries(n)` and `.fallback(name)` only for work that is safe to repeat.
The fallback gets one attempt, even if the primary worker disappears with
retries left.

Each world numbers graph runs in the order they first dispatch a task.
Journal keys distinguish the graph run, node, attempt and worker, including
when a resident worker handles several nodes with identical prompts.
Checkpoints preserve the sequence and pending approvals. To replay from
the beginning, run the graphs in the same order in a fresh world.
Older recordings that only identify a resident by name cannot reliably
distinguish nodes and may need to be recorded again. The journal prefixes
resident names starting with `graph/`, `retry/` or
`agent/` with `agent/` to keep them distinct from generated identifiers.
Tools and external bindings still see the original name. Older recordings
did not distinguish a child from a resident with the same name. The loader
treats legacy `child/<id>` and `retry/<n>/child/<id>` keys as graph tasks.

The graph checks the entity generation and task ID before collecting a result
or removing a child. A missing worker affects only its node and dependents.
A child can be recreated if its parent is available and its name is free.
A replacement worker or a new task on the same entity is left untouched.
The graph tracks unconfirmed writes on each assignment. It skips retries
and fallback after an interruption, even if the worker was removed before
the graph collected its result or a checkpoint was taken. If an older
checkpoint lacks the task identity needed to verify a running assignment, restoration fails
both the node and its active agent task. The worker entity is retained.

`SemanticRouter::new(&roster, embedder, min_score).await?` indexes descriptions
using a supplied `Arc<dyn Embedder>`. Its `.task(id, question).await?` returns
`None` below the cosine similarity threshold. Supply a semantic embedding model
for meaning-based matching. The built-in hashing embedder measures lexical overlap.

`InMemoryStore` scores and ranks records against an immutable snapshot.
Writers share unchanged records with active searches. Hit counters update
only if the current record still matches the version that was scored.

### Planning a team by capability

Attach a `WorkerProfile` to each participating resident agent. Offers specify
a capability, positive cost, prerequisite capabilities and an instruction.
The managed agenda tracks providers by capability and refreshes changed
offers from shard updates. A plan follows transitive prerequisites, then
prices each offer when all its dependencies have a cost. One-off plans
and retries may still enumerate workers. The caller controls parallelism.

```rust
app.world_mut().spawn_with((
    ReactAgent::new("reader", ""),
    WorkerProfile::default().offer("facts", 1, &[], "Collect facts"),
));
app.world_mut().spawn_with((
    ReactAgent::new("writer", ""),
    WorkerProfile::default().offer("report", 2, &["facts"], "Summarize the facts"),
));
let graph = TaskGraph::plan(app.world(), "report", "Weekly update", 1)?;
app.insert_resource(graph);
app.add_system(SystemSpec::new("graph", GraphDriver));
app.add(ReactPlugin::new(4)).await?;
app.run(16).await?;
```

The planner estimates each offer's cost by adding prerequisite costs and
breaks ties by worker name. Shared prerequisites execute once. The driver
checks offers before dispatch. If the goal fails, the driver stops launching
prerequisites from the old plan and waits for running tasks before replanning.
It excludes failed assignments, reuses completed results and considers
new offers. The last argument to `plan` is the replan budget. Use zero for
work that cannot safely repeat. Unresolved writes block automatic replanning.
Profiles, the request and graph state are included in SQLite checkpoints.
An offer affects routing only. Each worker retains its own tool permissions.

### Long-running goals

```rust
let plan = Goal {
    first: SubGoal::new("report", "Summarize the verified facts"),
    revisions: 2,
}.plan(app.world())?;
app.insert_resource(plan);
app.add_system(SystemSpec::new("graph", GraphDriver));
let verify = GoalDriver::new(|evidence| {
    if evidence.answer == "expected result" {
        Verification::Accept
    } else {
        Verification::Retry
    }
}).with_cost(|spend| spend.turns as u32);
app.add_system(SystemSpec::new("verify", verify));
```

Install the verifier immediately after the graph driver. The verifier sees
the answer outside ECS views and may accept it, reject it, request another
worker or continue with a new `SubGoal`. Retries and new goals share the
revision budget with automatic replanning. Only permit retries for tasks
that are safe to repeat. A new goal builds a fresh dependency graph.
Pass on only verified inputs. Use `TaskGraph::progress().unwrap().outcome()`
for the overall result. The checkpoint stores the current goal and decisions.
Reinstall the verification callback on restore.

`with_cost` maps local model spend into the same units as worker offers.
Future plans incorporate verified cost, delay and failure history. Use
`WorkerProfile::record` for host-supplied measurements and `set_load` for
live queue pressure. Load is sampled again after restart.

### Persistent agenda

Insert an empty `TaskGraph` and an `Agenda::new(capacity)`. Add `GraphDriver`,
`GoalDriver`, and `AgendaDriver` in that order. Run agenda discovery after
feedback collection. `enqueue(goal, priority, &dependencies)` accepts existing
goal IDs as prerequisites. Higher numbers run first among ready goals.
Independent branches inside a goal can run concurrently. A failed prerequisite
fails dependent goals. `on_rejection(worker, subgoal, priority, limit)`
authorizes bounded follow-up work from reviewed failures. Completed goals
may be evicted when no pending goal depends on them. The queue, active ID
and consumed feedback survive [checkpoint recovery](crates/xihe-ecs-agent/tests/team.rs).

Use `Agenda::new(capacity).concurrent()` for multiple active graphs in a single
World. Register it with `RuntimeBuilder::agenda` as usual. Each graph owns
its own node IDs, revision budget, verification and remote job keys. Ready
goals reserve workers in priority order. Equal-cost offers favor unreserved
workers. A shared worker keeps its previous assignment until its result is
collected. Inspect `Agenda::running()` and `TaskGraph::goal_graph(id)` before
completed graphs are retired. Restore the graph and agenda together.

For process-local isolation, supply one independent local runtime per execution
slot with `RuntimeBuilder::lane(verify)`. Call
`agenda.run_parallel(&mut lanes, frames).await` repeatedly. The host chooses
the number of slots. Keep the queue and the same ordered lane checkpoints
together when restoring. A dropped or reordered active lane fails validation.
Waiting goals and approved backlog entries age by the largest number of
frames actually run by any lane in that call. Unused frame budget is free.
Use separate queues for the external lanes and the in-world driver.

`RuntimeBuilder::discovery(GoalDiscovery::new(id, planner, limit, accept))`
can turn a fresh negative review into a scoped remediation. Also install
`agenda` on the builder. The planner receives the host objective and allowed
capabilities. The host predicate checks the specific generated request.
The queue persists consumed evidence and counts unsuccessful attempts
against the shared discovery budget. For an external queue use
`Agenda::discover_goal` before advancing the lanes.

Approved discoveries that cannot enter the queue stay in the checkpoint.
Inspect `Agenda::awaiting_capacity()` for backpressure. When a slot becomes
available, the queued goal retains its priority, permissions and budget.

`RuntimeBuilder::initiative(Initiative::new(name, planner, budget,
cooldown_frames, revisions, approve))` allows a host-authorized planner
to propose new work without waiting for negative feedback. Use a stable
unique name for each objective. Attempts, cooldowns and accepted proposals
survive recovery. By default the planner runs on host-driven frames.
Use `every(interval)` to wake a dormant event loop until the attempt
budget runs out. Cooldown then counts timer ticks. Use
`with_value(lifetime_frames, score)` to reject a proposal with `None`
or assign a priority with `Some(priority)`. Use `Agenda::limit_wait`
to expire queued goals. Expiry propagates to dependents and leaves
running work alone. A value function also reevaluates pending proposals
on subsequent initiative ticks. Returning `None` retires a pending goal.

Use `horizon(NonZeroUsize)` above one to request an ordered JSON array of
milestones bounded by the remaining capacity. Each item has a target and a
request. Approval and insertion apply to the whole batch. Each milestone
requires acceptance of its predecessor. Rejection blocks its dependents.

### Model-assisted goals

`Planner::new(service, objective, allowed).start(revisions).await?.plan(world)?`
chooses a typed initial goal and expands its prerequisites. Register
`planner.driver(assess)` after the graph driver. The host returns
`Assessment::Complete`, `Advance`, `Retry` or `Stop`. Advance sends the previous
answer to the planning provider. Use a trusted provider for this data.
Only request retries for repeatable tasks. Both prerequisites and new goals
must be in the allowed capability set. On restore bind the original objective
and permissions. See the [planning tests](crates/xihe-ecs-agent/tests/team.rs).

## SQLite checkpoints

Call `checkpoint.encrypted(key)?` with 32 host-managed random bytes before
cloning or installing a SQLite or PostgreSQL checkpoint. Keep keys outside
the database. Encrypted payloads use AES-256-GCM with a fresh nonce and
authenticated slot name. To rotate a key, restore with the old handle and
save to a fresh slot under the new key. Protect old snapshots separately.
Queue prompts, results, effect markers, agent names in those markers,
and other database metadata remain outside this
payload encryption. Use a trusted store and enforce access control.

Enable `persist` and register the checkpoint as the last system for automatic
saves at frame boundaries. It applies queued ECS commands before the frame
snapshot. Use a separate slot for each active run and clone the checkpoint
when sharing it across systems. A nested schedule inherits checkpoints
from its parent through the supplied system context. Sharing the same
checkpoint instance across schedules records each write intent once.
Each `SqliteCheckpoint::open` starts a dedicated thread for its connection.
Clones share the same queue. Submitted operations run in order even if the
caller drops the acknowledgement future. The worker drains the queue and
exits once all handles and World bindings are released.

```rust
use xihe_ecs_agent::{SqliteCheckpoint, SystemSpec};

let checkpoint = SqliteCheckpoint::open("runs.sqlite", "team")?;
app.add_system(SystemSpec::new("checkpoint", checkpoint.clone()));
app.run(16).await?;
```

For manual saves, call `checkpoint.save(app.world()).await?` between frames.
With a shared world, use the full read guard returned by `WorldHandle::read`.
Manual saves reject views restricted to selected columns or shards.
Automatic saves and first-time tool intents release their World view before
waiting for a busy slot. They read the current state once the slot is available.
A successful save or restore binds that World to the slot for subsequent tool
calls, even if you drop the checkpoint handle. Saving to a different slot
switches the manual binding. Previous slots remain historical snapshots.
Save again after the run to commit the results.

Before the first approved or side-effecting call in a batch, ReAct records
an intent in SQLite. A task already in the snapshot needs only a small marker.
New tasks need a full snapshot to establish their identity and graph assignment.
If persistence fails, the tool stays uncalled. The next full save commits the
results and clears the corresponding markers in one transaction.

If another worker triggers a snapshot while an async approver is still
deciding and no tool effect has begun, the waiting worker resumes from its
last committed step. The model and approver may be called again. During a
pending manual approval, `push_question`, `ask` and `observe` queue inputs
in order. They survive a restart and follow all tool results in that batch.

On restart, install the systems, tools, model services and pool in a fresh app.
Call `checkpoint.restore(app.world_mut()).await?` before adding agents. It returns
a name-to-entity map for rebuilding external references. The checkpoint includes
ReAct state, budgets, pending requests, the task graph, journal and a memory
snapshot. Memory is restored into an in-memory store. Rebind private services
and custom embedders with `bind_service` and `bind_embedder`. Pending approvals
require confirmation again. Restore binds each request to the installed tool.
If you install tools later, run ReAct once to bind them before approving.
An earlier approval prompts for confirmation again when the tool is bound.
The loader upgrades older approval keys using the original request, including
when node names or tool call IDs contain colons.
If a tool's intent was saved without the result,
the agent resumes in the failed state and the graph skips automatic retries
and fallback for that task. The tool may or may not have started. Check its
external effects before retrying. Elapsed downtime counts against task deadlines.
Saving rejects inconsistent approval state and non-finite memory values.
It also checks that the entire snapshot can be decoded before replacing
the previous checkpoint, including deeply nested JSON answers.

Keep the database private and trusted. Prompts, results and memories are
stored in plaintext. A checkpoint cannot make an external side effect atomic
with a database write. Use idempotency keys for operations that may be retried
after a crash.

## Capabilities

- **Memory folding** — `React::new().with_fold(threshold, keep_last)` summarises old turns before the model call.
- **Streaming** — `.with_bounded_stream(tx)` applies backpressure through a bounded Tokio channel. Consume concurrently. The unbounded `.with_stream_sink(tx)` API remains available.
- **Parallel read-only tools** — tools marked `readonly()` (or `FnTool::with_readonly()`) run concurrently within a turn.
- **Custom systems drive the loop** — the driver runs until the `Work` resource is idle; any system can `Work::ensure(world).set(label, busy)`.
- **Tracing** — every system activation runs in a `system` span; install any `tracing` subscriber to see per-system timing and failures.
- **Responsive cancellation** — the stop token is honoured mid-model-call, dropping the in-flight request instead of waiting it out.
- **Observability** — `Observer` records frames, systems, models, tools and agents; `snapshot()` and `to_json()` export plain data.

## Distributed workers

The optional [cluster example](crates/xihe-ecs-agent/examples/cluster.rs)
starts two local processes using temporary certificates, a SQLite queue and
a mock model. It uses the loopback interface and needs no API key.

```bash
cargo run -p xihe-ecs-agent --features cluster --example cluster
```

1. Open a `Coordinator` with a durable SQLite path and a lease duration from
   300 ms to one day. Submit a `Job` with a stable ID, capability and prompt.
   The same ID with different content is rejected. Read results with `status`.
2. Bind a listener and call `serve` with a server identity and an `Enrollment`
   per worker. TLS 1.3 authenticates both endpoints. The coordinator maps each
   client certificate to one worker and one capability. Provide DER certificates
   and PKCS#8 keys separately. Protect keys, prompts and stored outputs.
3. Configure a `RemoteWorker` with the endpoint, server name, trusted certificate
   and its own identity. `react_once` runs a text-only local agent. `run_once`
   accepts an async handler and `serve` polls until stopped. The host chooses
   worker concurrency. `with_connection_limit` bounds concurrent requests per
   listener (default 128). Workers hold no connection while computing.

Prompts and results are limited to 32 KiB each. Workers start the local
lease timer when sending a claim after the TLS handshake. The worker renews
after one third of the lease. The example uses a 30-second lease and renews
about every 10 seconds. Shorter leases detect failures sooner and require
more TLS connections and SQLite writes. Each renewal must be acknowledged
within the old lease. The coordinator accepts results only
from the current worker and attempt before expiry. By default, an expired
lease fails the job. `Job::idempotent(n)`
allows up to `n` attempts including the first when a lease expires. External
effects can outlive the lease, so use the job ID for downstream deduplication.
If a task is cancelled or loses its lease, `run_once` reports the loss.
`serve` and `serve_scaled` continue polling for other jobs.

`with_standby` adds a fallback for connection failures, including a
disconnect during the TLS handshake. Each job tries the
endpoint that last granted or renewed its lease first, sharing the remaining
connection time across endpoints. Certificate errors stop the request.
All endpoints must share the SQLite queue, lease settings, server identity
and enrollments.
A sent request is never automatically replayed on a second connection.
This handles process restarts and endpoint outages while the database is
available. Storage replication and host-level failover require separate
infrastructure.

Use `KnowledgeBridge::new(worker, team, key, quorum)` to share a short
reviewed value within a certificate capability. Allow its `topic()` on
the coordinator. Publishing requires two local supporting tasks and a
host disclosure check. Adopting the majority result requires an independent
local verification and a locally accepted experience. Use a new topic
when changing trusted membership. Automatic team formation can reassign
a discovered worker after a capability change. It clears old votes and
avoids rescoring historical work in the new role. Busy members stay
enrolled and are excluded from the preferred-worker ranking.

Use `Negotiation::new(session, rounds, quorum, window)` with a fresh
session name and register its `topics()` on every coordinator. Run the
participants concurrently. Each authenticated member may vote once per
round. The host can revise its proposal after each window. A tie returns
no suggestion. Only an independently verified final suggestion is returned.
The coordinator stores the deadline, duration and votes for each round.
Late votes cannot alter a completed decision. A premature consensus query
returns no decision. Set the window long enough to accommodate network delay.

`TeamFormation::flexible()` selects the lowest estimated cost among permitted
roles for workers with several offers. After a role change, delayed feedback
still counts toward the role that started the task if the worker retains
that capability. A delayed review can promote a skill locally. Sharing it
with the new team requires an accepted use of that skill in the new role.
`StrategyCouncil` starts a negotiation
after a host-defined number of local observations. Chain `then(reviews,
session)` with distinct topics to require additional local evidence for
each subsequent negotiation. Only authorized
strategy IDs are eligible. An accepted recommendation contributes at most
one prior vote and expires after eight local reviews. The router does not
persist recommendations or count them as observations. If the router is
replaced while a negotiation is running, its successor discards the response.

A coordinator can enqueue `TrainingJob::job()` for a separate training
capability. The trainer uses `TrainingJob::parse`, authorizes the dataset
and parent version locally, and returns an immutable artifact ID.
`Coordinator::release_training` requires a finished job, independent
host approval and an unchanged parent revision. Inference workers read
`RemoteWorker::model_version()` for their certified capability and verify
the corresponding artifact locally. The queue distributes jobs and IDs.
The host provides artifact storage, model loading and any tensor distribution.

`Coordinator::rollback_training(capability, &current, &previous, approved)`
checks a prior revision and artifact ID against that capability's history.
The host must approve the artifact again. The operation atomically advances
the revision while restoring the previous ID. A concurrent release or stale
rollback returns `None`. SQLite and PostgreSQL record displaced revisions
from the first change made with this schema.

Use `StrategyCouncil::on_failures` to trigger negotiations on new failed
reviews or execution errors. Configured follow-up sessions each need fresh
evidence. The router checkpoint stores completed session watermarks.
Reinstall the same sessions, thresholds and authorization after restart.
Unfinished sessions use the coordinator's existing deadline and votes.
Pair this with `TeamFormation::flexible()` for load-sensitive role changes.

`KubernetesDeployment::new(absolute_kubectl_path, namespace, deployment,
capability)` binds one existing deployment to a replica policy. Use
`follow` with an elected coordinator, a policy and a stop token. The adapter
uses the host's configured kubectl context. It checks resource versions
and writes the leader epoch and replica count in a single JSON Patch.
On takeover, the scale-down window starts from the Deployment's
`spec.replicas` even when pod metrics are disabled, empty or incomplete.
Every interval it checks actual replicas and skips writes when the epoch
and count already match. `Coordinator::reconcile_capacity` also accepts
host-sampled `Utilization`. The larger of resource and queue demand sets
the target within policy bounds, subject to the scale-down window.
Give the controller get and patch access only to the intended deployment.
Provision worker certificates separately. A stale term or concurrent edit
stops this controller so the supervisor can reconcile again.

Use `with_metrics(selector, millicores, memory_mib, target_percent)` for
per-pod CPU and memory budgets. The selector must isolate the intended
workers. Grant access to pod metrics in that namespace. A failed metrics
command stops reconciliation. An empty result leaves queue demand in
control. `CapacityWatcher` follows `ClusterDriver::failover_handle().subscribe()`
and adjusts only existing remote offers using pending work per worker or
the host's offline penalty.

To check a real deployment, label each worker pod with its unique enrolled
name under `xihe.runtime/worker` or specify `--worker-label`. The following
probe reads pods and metrics, then matches Ready pods against the coordinator's
live identities. It requires two distinct node names by default. It submits
no jobs and issues no Kubernetes patches. The first monitor call enables
event retention. This check covers placement and visibility. Test failover
and scaling separately on an isolated deployment.

```sh
python3 -B scripts/check_deployment.py --kubectl /absolute/path/to/kubectl \
  --context staging --namespace xihe --selector app=worker \
  --config /private/controller.json --capability qa
```

Pass `--samples 10 --interval 30 --require-replacement` to watch an
operator-initiated rollout. Every sample must satisfy the node and metrics
checks. A Ready worker identity must appear under a different pod UID
during the window. The command makes no cluster changes and cannot verify
what happened between samples or whether jobs were replayed.
Add `--scale-by 2` to require at least two more Ready workers than the
initial count, followed by a return to that count or lower. Use at least
three samples. A truncated monitor snapshot fails the check. Replica counts
alone cannot identify what triggered a change.

### Process failover

`Coordinator::supervise` waits for leadership, renews it and cancels its
host future on leadership loss. Use the supplied term-bound handle for all
writes. Restart a cancelled task only from durable state. The worker API
`serve_scaled(stop, idle, min, max, execute)` expands when it claims work and
contracts on empty polls. The host supplies both bounds. Stop drains work
already in flight. This adjusts pull concurrency within a process.

For process-level scaling, run `Coordinator::autoscale` under the elected
primary. `ReplicaPolicy` maps pending and running jobs to replica counts
between host-defined bounds. It can start at zero, expands immediately and
waits for sustained low demand before scaling down. The host supplies an
idempotent deployment callback that checks the current epoch and drains
workers safely. The library does not provision machines or store cloud keys.

`Coordinator::with_topics` enables specific short knowledge keys. Workers
call `vote(topic, value, revision)` and `consensus(topic, quorum)`. Values are
scoped by the capability mapped from the authenticated certificate. Each
identity has one vote per topic. Revisions must strictly increase. A value
needs a strict majority of the voters and at least two distinct identities.
Give a new membership a new topic name. Only share sanitized facts and
validate any result before using it as evidence. The runtime does not inject
votes into a prompt. Use `SkillPublisher::resumable` for one publisher per
capability with database-assigned monotonic revisions.

Processes using the same local SQLite database can opt into exclusive
leadership with `campaign(node, ttl)` or `wait_primary(node, ttl, stop)`.
Start the listener only after acquisition. From the first election onward
all queue operations require the returned primary handle. TLS serving renews
its term every third of the TTL. Other hosts must call `renew_primary`.
Every transaction checks the epoch and deadline. Use the same clock and
database across processes. `backup` creates a consistent offline snapshot
at a new absolute path. Stop the old writers before restoring a snapshot.
Reconcile any external effects since the snapshot before resuming work.
Keep SQLite on local storage.

### PostgreSQL failover

Enable `postgres` for the [shared coordinator](crates/xihe-ecs-agent/src/agent_cluster/postgres/mod.rs).
Run one PostgreSQL write endpoint per trust domain. Protect the database
and its backups as they contain task prompts, results and checkpoint data.
The database operator controls replication, backup, promotion and fencing of
the old database writer. Use synchronous replication for acknowledged data
that must survive a primary loss. Xihe checks its own leader epoch and
deadlines with the database clock inside transactions. PostgreSQL instances
that can accept divergent writes violate this contract.

1. Open `Coordinator::postgres(url, lease).await` against the current writer.
   TCP connections verify the server certificate and hostname. Configure
   trusted roots in the connection options. Initialization creates tables
   and indexes in the application's schema.
2. Use `wait_primary(node, ttl, stop)` on each coordinator. Only the elected
   handle can serve workers, submit work and open shared checkpoint slots.
   Allow time for database and network latency when selecting both leases.
3. Save via `leader.checkpoint("team")?` and install that handle as the
   checkpoint system. On takeover open a fresh handle, rebind private
   services, then restore into an empty World. A revision check fences
   stale writers even within the same epoch. Interrupted side effects
   require reconciliation. External systems still need idempotency keys.
4. Restore the same graph run ID. For a running observer, send the new
   handle through `ClusterDriver::failover_handle().send_replace(leader)`.
   Already accepted jobs remain under observation during outages. A missing
   accepted job requires checking the queue identity and data recovery.
5. Configure worker standby endpoints with the same identity and enrollment.
   The worker switches during connection setup. Reconcile lost acknowledgements
   before retrying side effects. Give each skill family one publisher and
   persist its next revision in host-managed state.

Run the opt-in physical recovery test on a Unix host with PostgreSQL tools
on PATH. It creates temporary clusters using private Unix sockets, checks WAL
replay, stops the primary, promotes the replica and verifies the recovered
jobs, checkpoint, execution intents and publication ordering.

```sh
cargo test -p xihe-ecs-agent --features postgres --lib physical_standby_recovers_jobs_and_fences_old_attempts -- --ignored
```

### Coordinator takeover drill

```sh
cargo build -p xihe-ecs-agent --features postgres --example failover --bin xihe-mcp
python3 -B scripts/failover.py
```

The [drill](scripts/failover.py) needs PostgreSQL binaries, OpenSSL and
a Unix host. It creates a disposable private database, two coordinators
and a worker on loopback. It terminates the first coordinator with two
jobs leased, then checks the new term and 16 exact results. A dedicated
control identity checks MCP submission, cancellation and retry across
takeover.

For a multi-host exercise, build the same [probe](crates/xihe-ecs-agent/examples/failover.rs).
Both coordinators require a dedicated test database in `XIHE_PROBE_DATABASE_URL`.
Provide DER leaf certificates `server.der` and `worker.der` on all nodes.
Provide PKCS#8 DER `server-key.der` only on coordinators and `worker-key.der`
only on the worker. Use the same fresh run ID and server identity.
Use socket addresses including ports. Start one coordinator per host and
a worker on another host. Stop the elected process during execution and
check that the successor prints `verified=16`. Stop the worker with Ctrl-C.

```sh
failover coordinator DIR NODE_NAME LISTEN_ADDRESS RUN_ID
failover worker DIR SERVER_DNS_NAME FIRST_ADDRESS SECOND_ADDRESS
```

When a checkpoint write fails, `Coordinator::reservations(age)` lists
unactivated job IDs old enough to investigate. Restore the owning run
first. Only call `abandon_reservation(id)` after confirming that the run
was abandoned. This preserves the business key and prevents reactivation.

### Mixed task graphs

Use `GraphTask::remote` for an explicit remote dependency. For automatic
planning, attach a `WorkerProfile::remote_offer` to an idle proxy agent.
The proxy represents the queue for a capability. The coordinator grants
leases to authenticated workers. `Coordinator::discover(window)` reports
recently active workers and outstanding jobs by capability. Convert a
sample to a profile with `Availability::profile`. Each `CapacityWatcher`
refresh replaces that capability's queue cost. `WorkerProfile::set_load`
sets a separate host cost shared by all offers on the worker.
A recent observation cannot guarantee a worker is online.

Install `ClusterDriver::new(&app, coordinator, run_id, poll_interval)` in
place of `GraphDriver`. Use a fresh run ID for each distinct graph. Restore
with the same ID and queue. Generated job IDs encode the run, goal offset,
node and attempt as JSON and must fit the queue's 128-byte ID limit.
When a checkpoint is installed, the driver reserves the job IDs in a
non-claimable state, saves the graph's dispatch intent, then activates exact
matches. A failed checkpoint can leave unclaimed reservations. Resume with
the same run ID, job data and queue. Losing the checkpoint and queue together
requires external recovery. Direct submissions without checkpoints retain
their original queue semantics.
Background watchers deliver results through the external command queue.
After starting the graph with a normal frame, drive `run_events` for
asynchronous completions. Stopping local observation leaves submitted
jobs in the durable queue. Recovery checks job ID, capability, prompt and
attempt budget. An already dispatched job is queried without resubmission.
Continuous absence or transport loss ends with an unknown-outcome error
after the reconciliation window (60 seconds by default). Inspect external
effects before any manual retry. Configure this window with
`ClusterDriver::with_reconciliation_timeout`. See the [recovery test](crates/xihe-ecs-agent/tests/cluster.rs).

A trusted coordinator can publish a quorum-verified sequence with
`sync_skill(capability, &library)`. Call it again after withdrawal to remove
or replace that suggestion. `RemoteWorker::suggested_skill` retrieves only
the capability mapped to its certificate. Pass it to `Learning::propose`
for local validation. Arguments, answers and permissions stay local.
Use `sync_skill_at` with a strictly increasing publication sequence for
ordered updates, including withdrawals. Once enabled, the capability rejects
unversioned writes. `submit_many` commits a batch atomically. `status_many`
returns states in request order in a single transaction. Remote graph nodes
dispatched together share one polling task.

### Measuring scheduling

Enable `app.schedule_mut().profile_frames(true)` and read `frame_timing()`
for the last successful schedule duration, time spent selecting due systems
and their count. To run the offline 10,000-entity notification workload use
`cargo test -p xihe-ecs-agent --test event_runtime profile_sparse -- --nocapture`.
This workload measures component updates and excludes inference.

The [scale workload](crates/xihe-ecs-agent/examples/scale.rs) checks 1,000
writes per frame for a million lightweight entities and 100,000 agents.
The [soak workload](crates/xihe-ecs-agent/examples/soak.rs) injects failed
reviews, checks the experience bound and restores a team every 250 tasks.
Its arguments are minimum task count and optional minimum duration in seconds.
Both workloads run offline.

```sh
cargo run --offline -p xihe-ecs-agent --example scale -- 50
cargo run --offline -p xihe-ecs-agent --features persist --example soak -- 100000
```

## Runtime metrics

Call `RuntimeMonitor::observe` after each task with an observer snapshot,
elapsed time and success flag. The last 128 tasks determine P95 latency
and failure rate.

To opt into file export, set `XIHE_METRICS_DIR` to a private existing
directory, one writer per directory. The soak example publishes
numeric `xihe.json` and Prometheus textfile `xihe.prom` snapshots. Each
file is replaced atomically. Check `xihe_last_update_seconds` for staleness.
The following command exercises the offline workload for at least 24 hours
and at least 100,000 tasks. The example restores an encrypted temporary SQLite
checkpoint every 250 tasks. It uses a public test key with synthetic data.
Pass 259200 seconds for a 72-hour run.

```sh
cargo run --offline -p xihe-ecs-agent --features persist --example soak -- 100000 86400
```

The [relay workload](crates/xihe-ecs-agent/examples/relay.rs) delivers a
message from each resident ReactAgent to its successor at the frame boundary.
It verifies the sender and delivery count for every recipient. It exercises
ECS messaging without LLM inference. Set `XIHE_RELAY_P95_US` on a calibrated
runner to enforce an upper limit on batch latency.

```sh
cargo run --offline -p xihe-ecs-agent --example relay -- 1000000 1000
```

The [endurance runner](scripts/endurance.py) samples child RSS, checks
progress and verifies the restore count. It requires `ps` on macOS or Linux.
Use a new output directory. Each run writes samples, metrics and a report.
Pass `--pause-ms 1000` to wait a second after each 250-task restore for a
lower write rate. The runner rejects gaps longer than the stall budget,
regressing counters, incorrect call counts and missing recovery evidence.
When an RSS limit is set, allow time for at least one sample.

```sh
cargo build --release -p xihe-ecs-agent --features persist --example soak
python3 -B scripts/endurance.py target/soak-24h --seconds 86400 --max-rss-kib 262144
```

### Repeating local validation

Run `python3 -B scripts/validation_cycles.py target/cycles --rounds 20`
from the repository root with the transformer test dependencies and cached
Cargo dependencies. The runner builds the test binaries offline and uses
loopback sockets and disposable databases. Each pass changes the cold
student initialization and active worker count. It tests learning, durable
review, memory updates, autonomous study, negotiation, remote recovery,
routing and a short mock workload. It records each stage in a fresh JSONL
file and exits unsuccessfully if any stage fails. Repeating these local
checks does not establish long-duration stability or multi-host availability.

For stages 79–88 run `python3 -B scripts/validation_cycles.py target/cycles-79 --stages 79-88 --rounds 20`.
Each pass uses new synthetic dependency chains, checks both valid and reversed
orders against the MCP validator, resumes an interrupted fit, and runs two
Gloo processes on loopback. It also exercises topic discovery, withdrawal,
strategy selection, council recovery, session restore, console controls and
the deployment checks with fixture data. Run the local model and live
deployment checks separately.

### Coordinated session recovery and operator console

With `persist` enabled, start the Python client with `session_db` pointing
to a private SQLite file. The file holds conversation data. Use a separate
file per trust domain. Keep the same runtime settings and campaign when
restarting. Call `xihe_recovery.save(client, study)` between tasks and
`xihe_recovery.restore(client, study)` on a fresh MCP session. The recovery
pointer is committed in the study database after writing the ECS slot.
Recovery checks the study identity, budget counter and runtime settings.

If the study uses a model pipeline, pass that pipeline as the third argument
to both calls. This mode keeps its recovery pointer in the pipeline database
and also checks the model, rollout state and withdrawal generation.
Current pause and revocation decisions take precedence over older
checkpoints. If the model changed, create a fresh
recovery point. Old slots remain in the private file for host-managed retention.
The host must serialize MCP commands and checkpoint operations.

`xihe_console.server` accepts optional study, pipeline, strategies, cluster
and metrics inputs. Pass a dedicated monitor client for cluster visibility.
The generated loopback URL grants access to this view and to study pause and
resume controls. Keep the URL private. The host controls the lifetime of the
study worker. When using the blocking `run` helper, a pause ends its current
run. A host that polls `tick` can resume directly.

```python
from xihe_console import server

httpd, url = server(study=study, pipeline=pipeline, metrics=metrics_directory)
try:
    print(url)
    httpd.serve_forever()
finally:
    httpd.server_close()
```

The view refreshes every five seconds. It shows topic labels, parent links,
source counts, model lineage, experiments and worker activity. Raw questions,
answers and source URLs are omitted. Use `render(snapshot(...))` for a static
HTML export without controls.

## Local MCP and Python SDK

Build the [stdio server](crates/xihe-ecs-agent/src/bin/xihe-mcp/main.rs) and
run the [Python client](sdk/python/xihe.py) test from the repository root.

```sh
cargo build --offline -p xihe-ecs-agent --bin xihe-mcp
python3 -B sdk/python/test_xihe.py
```

Configure an MCP client to launch the absolute path of `target/debug/xihe-mcp`
with no arguments. The server implements the tools subset of
[MCP 2025-06-18](https://modelcontextprotocol.io/specification/2025-06-18/server/tools)
over stdio. `xihe_validate_graph` checks dependencies and returns topological
order. `xihe_plan` selects workers in a fresh world using supplied offers.
Both accept up to 256 entries and 64 dependencies per entry, with a 256 KiB
message limit. `xihe_simulate` executes up to 32 nodes with a mock worker
inside a separate World. `xihe_metrics` reads a typed numeric snapshot from
the host-configured directory and accepts no path arguments. The Python
client exposes `plan`, `validate`, `simulate` and `metrics` with only the
standard library. These operations cannot invoke production tools or models.

To enable a fifth tool, `xihe_runtime`, start the binary with
`--runtime-demo` or build with `--features openai` and start it with
`--local PORT MODEL_ID` or `--online`. Local mode uses a fixed loopback endpoint
and `XIHE_LOCAL_TOKEN` when provided. Set `--max-output-tokens N` for a positive
per-request budget, or pass `max_output_tokens=N` to the Python client.
Rust callers can use `ReactAgent::with_output_limit`. A truncated, filtered
or aborted response fails before tool execution and still counts billed
tokens. Blank final text is a failure. Each process has one isolated agent with
only the echo tool, a six-turn limit and a 60-second task deadline.
The stdio client can read answers and provide feedback. Grant access only
to a trusted client. Calls are synchronous and cancellation occurs between
calls. The client cannot choose a service URL.

```python
from xihe import Xihe

with Xihe("target/debug/xihe-mcp", demo=True) as client:
    task = client.submit("hello")
    result = client.run(frames=8)
    client.feedback(task, result["answer"] == "ok")
    print(client.runtime()["learning"])
```

Use `cancel(task)`, `rollback()` and `reset()` for the current session.
`local=(port, model)` selects a host-managed model when launching the client.

### Hosted inference and independent verification

Build `cargo build -p xihe-ecs-agent --features openai --bin xihe-mcp`
and set `PYTHONPATH=sdk/python`. The following example sends the question to
the configured provider. Use `XIHE_OPENAI_BASE_URL` or `OPENAI_BASE_URL`
for the HTTPS base URL, `XIHE_MODEL` or `OPENAI_MODEL` for the model and
`OPENAI_API_KEY` for authentication. The defaults match Rust's
`OpenAiConfig::from_env` (OpenAI's v1 endpoint and `gpt-4o-mini`).

```python
from xihe import InconclusiveReview, OnlineModel, VerificationPanel, Xihe

panel = VerificationPanel({
    "format": lambda q, a: a.strip().isdigit(),
    "reference": lambda q, a: a.strip() == "42",
}, required=["reference"])
with Xihe("target/debug/xihe-mcp", online=OnlineModel.from_env(), max_output_tokens=64) as client:
    try:
        print(client.solve("Return only the integer 6 * 7.", verify=panel))
    except InconclusiveReview as review:
        print(review.votes)
```

For a custom gateway pass `OnlineModel(model, base_url, key_env="GATEWAY_KEY")`.
Use `ca_file` or `XIHE_ONLINE_CA_FILE` with `from_env()` to add a trusted
PEM root for a private endpoint. Hosted mode refuses redirects, embedded
credentials, query strings and fragments. The token is supplied through
the child environment. Hosted checkpoints bind the endpoint, model and
output limit. Only the launching host can configure these settings.

Use independent named checks. A strict majority is required by default.
An explicit rejection by a required check vetoes acceptance. An unavailable
check abstains. Unresolved votes produce no training pair, study penalty,
strategy score or rollout review. Rust hosts can use
`LearningSystem::with_verifiers(checks, quorum)` with `AnswerVerifier`
implementations. Return `None` to abstain. The host is responsible for
choosing genuinely independent sources.

### Routing across providers

Use [ModelRouter](sdk/python/xihe_routing.py) with one dedicated client per
route and a private directory. The example assumes two open clients and
uses illustrative prices in the same currency.

```python
from contextlib import closing
from xihe_routing import ModelRoute, ModelRouter

routes = {
    "local": ModelRoute(local_client, estimate=0.001, quality=0.7, seconds=1),
    "hosted": ModelRoute(hosted_client, estimate=0.02, quality=0.9, seconds=2,
                         input_per_million=2, output_per_million=5),
}
with closing(ModelRouter("./private", "arithmetic", routes, cost_scale=0.1)) as router:
    print(router.scores(4))
    print(router.solve("Return only the integer 6 * 7.", verify=panel, difficulty=4))
```

Supply difficulty 1–5 or a host classifier via `classify(question)`.
Higher difficulty gives accuracy more weight. The router combines reviewed
success with an exploration bonus and measured latency and cost. It stores
aggregate statistics by domain, route, endpoint, model, output limit and
difficulty. Assign a new route name when changing deployments or pricing.
`max_cost` filters estimated costs before dispatch. Actual bills can differ
when token counts change or a provider omits usage. The router issues one
task and never replays a failure on another model. Practice leaves scores
unchanged. The [offline integration tests](sdk/python/test_evolution.py)
use a local HTTPS server and temporary certificates.

For agent evolution alone, supply a verifier to `solve`. The Python standard
library suffices. Add `strategies=search` for prompt experiments or
`study=study` for host-approved topic discovery. An accepted result can
improve agent guidance even when `captured` is false. That field reports
only whether the model pipeline stored a new training pair.

```python
from xihe import Xihe

with Xihe("target/debug/xihe-mcp", demo=True) as client:
    result = client.solve("health check", verify=lambda q, a: a == "ok")
    assert result["accepted"] and not result["captured"]
    assert client.runtime()["learning"]["accepted"] == 1
```

### Cluster control

Build `xihe-mcp` with `cluster` and start it with
`--cluster EXISTING_QUEUE_DB CAPABILITY`. Add `--allow-submit` only for
trusted clients. The tool `xihe_cluster` accepts `capacity`, `status` and
optionally `submit`. The Python client accepts `cluster=(path, capability)`
and `allow_submit=True`. Call `capacity()`, `job(id)` or `dispatch(id, prompt)`.
Job IDs are scoped to this interface and capability. The combined JSON key
must fit 128 bytes. Status excludes prompts and outputs.

The file-based interface uses an existing single-coordinator SQLite queue. Status reads can expire leases. For elected SQLite or
PostgreSQL, construct `ClusterControl::new` in the current leader process.

The control interface also supports `--remote-cluster CONFIG CAPABILITY`
for a running coordinator. On the server, enroll a dedicated certificate
and configure `with_controller(name, capability, ControlPermissions { submit,
manage })` on every leader candidate. A controller cannot claim jobs or
vote. The server checks both identity and capability for every operation.
The host JSON config includes `address`, `server`, `ca`, `certificate`,
`key` and an optional list of `standby` addresses. Use a matching server
DNS name and DER credentials. The Python client takes
`remote_cluster=(config, capability)`.

Management requires `--allow-manage` or `allow_manage=True` on the client
and explicit management permission on a remote server. `cancel_job(id)` marks queued or running work as failed
and blocks stale completions. External effects can still finish.
`retry_job(id, new_id)` copies a failed job to a fresh key. Check that the
operation tolerates repeated execution before retrying.

Use `grant_controller(name, capability, ControlGrants { ... })` to grant
submit, cancel, retry and monitor independently. The legacy manage grant
includes cancel and retry. On the client side, enable only the actions
needed by the operator.

| Action | MCP flag | Python keyword |
| --- | --- | --- |
| Submit | `--allow-submit` | `allow_submit=True` |
| Cancel | `--allow-cancel` | `allow_cancel=True` |
| Retry | `--allow-retry` | `allow_retry=True` |
| Monitor | `--allow-monitor` | `allow_monitor=True` |

`monitor(after=0)` starts retention for this capability on first use.
SQLite and PostgreSQL triggers keep the latest 4,096 state transitions.
The database initializer needs permission to install triggers. Each page
contains at most 64 events, a cursor, a gap flag and up to 256 workers
seen within 60 seconds. `workers_more` indicates a truncated worker list. Worker names and running counts are visible.
Prompts and outputs are excluded. On a gap, refresh the current state
before resuming from the returned cursor. Python `events(after=cursor)`
polls and raises on gaps.

## Features

- `openai` — the HTTP provider in `xihe_ecs_agent::agent_llm`
- `wasm` — tested JSON transformations with a host-supplied Node executable
- `hitl` — a terminal approver for tools that require a person
- `persist` — JSONL memory snapshots and SQLite task checkpoints
- `cluster` — SQLite job coordination and mutual TLS transport, includes `persist`
- `postgres` — shared job coordination and runtime checkpoints, includes `cluster`

```bash
cargo test --workspace --all-features
cargo clippy --workspace --all-targets --all-features -- -D warnings
```
