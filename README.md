# Xihe

**Xihe（羲和）的长期定位是支持持续学习、自主进化和群体协作的通用 Agent ECS Runtime。**

Xihe is a general-purpose agent runtime built on Tokio and an entity-component
system (ECS). Its long-term direction has three parts.

- **Continuous learning** turns verified task outcomes into per-agent memory and reusable skills.
- **Autonomous evolution** tests candidate strategies, promotes improvements and rolls back regressions within host-defined permissions and budgets.
- **Multi-agent collaboration** connects workers through capabilities, shared task graphs and optional distributed execution.

Today, a host can enable learning and strategy evaluation per agent. Evolution
changes task guidance and leaves model weights unchanged. An agent is a
component on an entity. The ReAct loop releases ECS guards before model and
tool calls, then borrows the columns needed to write results back.

## Modules

Everything lives in the `xihe` crate. Modules carry an `ecs_` or `agent_` prefix by domain; `agent` itself is the ReAct core.

| Module | What it owns |
| --- | --- |
| `xihe::ecs_core` | Entities, components, resources, queries |
| `xihe::ecs_schedule` | Systems, stages, deferred commands, per-system tracing spans, the stop token |
| `xihe::agent_llm` | Chat requests, providers, a scripted mock |
| `xihe::agent_memory` | Embeddings, a vector store, conversation windows |
| `xihe::agent_learning` | Per-agent experience, feedback and optional task evaluation |
| `xihe::agent_skill` | Bounded tool sequences, branches and composition |
| `xihe::agent_evaluation` | Isolated benchmarks and paired strategy comparisons |
| `xihe::agent_cluster` | Durable jobs and authenticated workers with the `cluster` feature |
| `xihe::agent_evolution` | Candidate validation, strategy versions and rollback |
| `xihe::agent` | Tools, guardrails, structured output, the ReAct loop |
| `xihe::agent_orchestrator` | Handoffs, semantic routing, a supervisor, fan-out, task graphs and child agents |
| `xihe::agent_observer` | An event log and a snapshot |
| `xihe::agent_runtime` | Plugins, the app, the frame driver |

## Run the demo

```bash
cargo run -p xihe-demo
```

The demo routes a question to a researcher, lets it call a tool, then hands the answer to a scribe. The model is scripted, so it needs no network and no key.

## Run the desktop terminal

From the project directory you want the agent to inspect, run

```bash
cargo run -p xihe-desktop
```

Open **Agent → Settings** while idle to select a model.

| Mode | Configuration |
| --- | --- |
| Demo | Offline script that proposes `ls` for each question. |
| Local | An OpenAI-compatible service on localhost or a loopback IP. Enter the server’s model ID and base URL, e.g. `http://127.0.0.1:8000/v1`. The API key is optional. |
| Remote | An HTTPS base URL, model ID and API key. |

Xihe appends `/chat/completions` and requests a streaming response. A service
must support tool calling to run commands. Local mode bypasses system proxies.
Desktop model requests do not follow HTTP redirects.

**Apply** changes the current session. **Save & apply** also replaces
`~/.xihe-desktop.json` with the mode, base URL and model ID. The key is omitted,
including any key previously saved by older versions. Changing the base URL
clears the key in the editor. Switching configuration starts a new conversation.
Earlier messages remain visible in the panel.

Without a settings file, Xihe reads `OPENAI_API_KEY`, `OPENAI_BASE_URL` and
`OPENAI_MODEL`. A missing key defaults to Demo. Choose Local explicitly for
a keyless server. A saved local or remote configuration can reuse the environment
key only when its base URL matches the environment URL (default
`https://api.openai.com/v1`). Legacy settings files with an `api_key` still load.

### Terminal tools

- `read_file` and `list_dir` can inspect the launch directory without approval.
  Changing directories in the shell leaves this boundary in place. The tools
  reject absolute paths and links that lead outside the directory. File previews
  are limited to 16,000 bytes and directory listings to 8,000 bytes.
- **Approve** runs the proposed single-line command in your interactive shell
  with your shell's permissions. **Reject** skips it. Command tracking requires
  shell integration and a fresh prompt. Once you type or paste into a prompt,
  submit or cancel the line before approving an agent command. Moving the cursor
  or deleting the visible text leaves the prompt reserved for your input.
  Resizing the terminal preserves this protection. For single-line commands up
  to 128 KiB without control characters, the zsh integration reports the command
  before execution so line wrapping does not affect matching. Without that
  information Xihe uses the terminal echo.
- **Cancel** stops the current turn and expires pending approvals. On cancellation
  or a 30-second command timeout, Xihe sends Ctrl+C only if the current running
  block matches the approved command and block ID and the PTY still belongs to
  that command. User input, command completion or a new prompt disables the
  interrupt. Programs can ignore interrupts and background jobs can continue.

## A minimal agent

```rust
use xihe::prelude::*;
use xihe::MockProvider;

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
cargo run -p xihe --example learning
```

Learning is opt-in. Attach `Learning` to the same entity as the agent. Register
`LearningSystem` immediately after ReAct, before any system that reassigns or
despawns the worker. Use one entity per task family and trust boundary. Children
start without a learning component.

```rust
use xihe::{MockProvider, prelude::*};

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
  count as failures. Call `Learning::rollback` to revert immediately for future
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
cargo run -p xihe --example evolution
```

Build a `Benchmark` from `Case::exact` or `Case::graded` with distinct IDs.
Keep the validation set separate from discovery. Supply fixed JSON inputs and
responses with `Case::fixture`. Each run creates a fresh app with only those
tool fixtures. The host controls the model factory and grading function.
A real provider can incur charges for every baseline and candidate run.
The per-case timeout defaults to 60 seconds.

`Benchmark::run` records scores, tool traces, errors, elapsed time, calls and
tokens. `Learning::compete` deduplicates discovered and supplied sequences,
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
result to `Learning::promote`. A new trial, feedback, rollback or restore
invalidates outstanding comparisons. Reinstall the benchmark, model factory
and systems after restore. Use `SkillPlan::Choose` and `SkillPlan::Chain`
with `resolve` to build a candidate from named branches and host parameters.
The result still goes through normal tool visibility and permission checks.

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

## Orchestration

Handoffs, routing, fan-out and a supervisor are ordinary systems, so a team is
just a schedule. `RouteTask` dispatches a question, `ReactPlugin` advances every
agent with work, and `HandoffWhenFinished` passes the answer on — all in one
`app.run`. The driver keeps going until the world settles.

On an `app` that already has `ToolsPlugin`, `LlmPlugin` and an `EchoTool` registered:

```rust
use xihe::prelude::*;
use xihe::{Handoff, HandoffWhenFinished, Roster, RouteTask, Router};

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
use xihe::{Access, Schedule, Shard, SystemSpec};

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
use xihe::{App, ReactAgent};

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

ReAct keeps a per-shard index of agent names and runnable tasks. A write
invalidates the affected shard. Subsequent reads reuse unchanged entries.
Dispatch and learning request write access only to candidate shards. Duplicate
agent names require checking ownership across the full agent column.

Agent writebacks queue events for the current `Observer`. ReAct publishes the
batch before returning. Cancelling a standalone run leaves completed events
available to `Observer::flush()` or the next record. Tool intents update the
assigned graph node while holding shared access to the graph. Graph snapshots
copy the current flags.

The caller sets the concurrency policy for ReAct. With no `ExecutionPool` in
the world, every ready agent can proceed. The desktop app installs
`ExecutionPool::default()` for 32 active steps, 8 model requests and 8 tool
calls. These settings leave ECS queries and other systems unchanged.

```rust
use xihe::{ExecutionPool, LlmService, MockProvider};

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
use xihe::{GraphDriver, GraphTask, ReactPlugin, SystemSpec, TaskGraph};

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
Child agents inherit the parent's role, model, guardrails and output format,
start fresh conversations and are
removed when their tasks finish. Each child has its own budget. Use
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

## SQLite checkpoints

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
use xihe::{SqliteCheckpoint, SystemSpec};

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
cargo run -p xihe --features cluster --example cluster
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

## Features

- `openai` — the HTTP provider in `xihe::agent_llm`
- `hitl` — a terminal approver for tools that require a person
- `persist` — JSONL memory snapshots and SQLite task checkpoints
- `cluster` — SQLite job coordination and mutual TLS transport, includes `persist`

```bash
cargo test --workspace --all-features
cargo clippy --workspace --all-targets --all-features -- -D warnings
```
