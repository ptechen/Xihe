# Xihe

Xihe (羲和) is a tokio-based entity-component-system for building agents. An agent is a component on an entity. A schedule runs systems against the world. The ReAct loop reads an agent, releases its ECS guards, calls a model and runs tools, then borrows the columns needed to write the result back.

## Modules

Everything lives in the `xihe` crate. Modules carry an `ecs_` or `agent_` prefix by domain; `agent` itself is the ReAct core.

| Module | What it owns |
| --- | --- |
| `xihe::ecs_core` | Entities, components, resources, queries |
| `xihe::ecs_schedule` | Systems, stages, deferred commands, per-system tracing spans, the stop token |
| `xihe::agent_llm` | Chat requests, providers, a scripted mock |
| `xihe::agent_memory` | Embeddings, a vector store, conversation windows |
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
a new stage. Use separate calls to `plan` to express dependencies that
`Access` cannot infer, including a dependency on a deferred command.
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
declared partition. Workers take no component or resource locks. A short
directory mutex coordinates handoff and return with external handles.
Views share a structural read guard. Register resources before parallel
work when possible. First registration, structural command application,
child creation and cleanup, and `ctx.with_world_mut(...)` require exclusive
structural access.

For async systems, take a snapshot with `ctx.with_view(...).await`, release
the view before I/O, and recheck the entity when applying results. Queries
see only the selected component shards. Entity IDs remain world-wide.
Custom `Fetch` implementations should use `Storages::get` and `cursor_of`.
`storage_of` exposes only a contiguous, unpartitioned sparse set.
`WorldHandle::read` and `write` return Xihe guards and `inner()` returns a
handle reference.

A started compute closure runs to completion even if the caller is
cancelled. In-place writes persist. Cancelled batches discard unpublished
commands. If a compute batch fails, its buffered commands are discarded
unless error isolation is enabled, in which case successful systems publish
their commands. `without_command_flush` keeps published commands queued.

### ReAct concurrency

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
Model slots are released before tool execution.
`ReactPlugin::new(4)` independently sets the number of rounds per agent per frame.
A private `.with_service(...)` takes precedence over the registered service.

`Guardrails::with_time_limit` covers queueing, generation, async approvals,
stream backpressure and tools. A queued timeout applies only to the task that
set it and is checked against its current limit at writeback. An agent parked
for manual approval consumes no slots. Its deadline is checked when it resumes.
Async cancellation is cooperative. After dropping an `App::run` future, call
`app.recover_world().await` before synchronous access if
`app.needs_recovery()` is true. A subsequent `run` also recovers the world.
Check external effects before retrying an interrupted write.

Install a `Journal` resource to record model responses and tool results.
`ReplayProvider::new(journal)` reads both from that journal. If a tool round
times out or its results are missing or inconsistent, replay stops. On timeout,
the agent and observer retain model usage and completed tool calls. The
conversation marks missing results in the original request order.

Tool descriptors built with `ToolDescriptor::new` allow only declared arguments.
Custom schemas supplied with `with_parameters` allow extra keys by default.
Set `additionalProperties` to `false` to reject them or supply a schema for
their values.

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

The driver validates dependencies, runs ready tasks by priority and appends
predecessor results in declaration order. Child agents inherit the parent's
role, model, guardrails and output format, start fresh conversations and are
removed when their tasks finish. Each child has its own budget. Use
`.retries(n)` and `.fallback(name)` only for work that is safe to repeat.
The graph checks the entity generation and task ID before collecting a result
or removing a child. A missing worker affects only its node and dependents.
A child can be recreated if its parent is available and its name is free.
A replacement worker or a new task on the same entity is left untouched.
If a write was interrupted, the graph skips retries and fallback both after
in-process cancellation and after a restart. Running nodes in older checkpoints
without a verifiable assignment fail without recycling or redispatching.

`SemanticRouter::new(&roster, embedder, min_score).await?` indexes descriptions
using a supplied `Arc<dyn Embedder>`. Its `.task(id, question).await?` returns
`None` below the cosine similarity threshold. Supply a semantic embedding model
for meaning-based matching. The built-in hashing embedder measures lexical overlap.

## SQLite checkpoints

Enable `persist` and register the checkpoint as the last system for automatic
saves at frame boundaries. It applies queued ECS commands before the frame
snapshot. Use a separate slot for each active run and clone the checkpoint
when sharing it across systems.

```rust
use xihe::{SqliteCheckpoint, SystemSpec};

let checkpoint = SqliteCheckpoint::open("runs.sqlite", "team")?;
app.add_system(SystemSpec::new("checkpoint", checkpoint.clone()));
app.run(16).await?;
```

For manual saves, call `checkpoint.save(app.world()).await?` between frames.
A successful save or restore binds that World to the slot for subsequent tool
calls, even if you drop the checkpoint handle. Saving to a different slot
switches the manual binding. Previous slots remain historical snapshots.
Save again after the run to commit the results.

Before the first approved or side-effecting call in a batch, ReAct records
an intent in SQLite. A task already in the snapshot needs only a small marker.
New tasks need a full snapshot to establish their identity and graph assignment.
If persistence fails, the tool stays uncalled. The next full save commits the
results and clears the corresponding markers in one transaction.

On restart, install the systems, tools, model services and pool in a fresh app.
Call `checkpoint.restore(app.world_mut()).await?` before adding agents. It returns
a name-to-entity map for rebuilding external references. The checkpoint includes
ReAct state, budgets, pending requests, the task graph, journal and a memory
snapshot. Memory is restored into an in-memory store. Rebind private services
and custom embedders with `bind_service` and `bind_embedder`. Pending approvals
require confirmation again. If a tool's intent was saved without the result,
the agent resumes in the failed state and the graph skips automatic retries
and fallback for that task. The tool may or may not have started. Check its
external effects before retrying. Elapsed downtime counts against task deadlines.
Saving rejects non-finite memory values and preserves the previous checkpoint.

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

## Features

- `openai` — the HTTP provider in `xihe::agent_llm`
- `hitl` — a terminal approver for tools that require a person
- `persist` — JSONL memory snapshots and SQLite task checkpoints

```bash
cargo test --workspace --all-features
cargo clippy --workspace --all-targets --all-features -- -D warnings
```
