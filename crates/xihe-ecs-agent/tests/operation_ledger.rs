//! 在真实 SQLite 文件上模拟副作用之后、结果落盘之前的取消与重启。
#![cfg(all(feature = "tasks", feature = "persist"))]
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use xihe_ecs_agent::{
    agent_llm::{ToolCall, ToolDescriptor},
    agent_tasks::*,
    *,
};
struct Interrupted(Arc<AtomicUsize>);
#[async_trait::async_trait]
impl Tool for Interrupted {
    fn descriptor(&self) -> ToolDescriptor {
        ToolDescriptor::new("write", "test")
    }
    async fn run(&self, _: &ToolContext, _: &ToolCall) -> ToolOutcome {
        self.0.fetch_add(1, Ordering::SeqCst);
        std::future::pending().await
    }
}
async fn call(tools: &ToolRegistry) -> ToolOutcome {
    tools
        .execute(
            &ToolContext::new(Entity::from_raw(1, 1)),
            &ToolCall::new("new", "write", json!({})),
        )
        .await
        .unwrap()
}
#[tokio::test]
async fn no_repeat_after_cancel_reopen_or_stale_approval() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("db");
    let open = || OperationLedger::open(&path, 2, 1).unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let ledger = open();
    let mut tools = ToolRegistry::new();
    tools.register(Interrupted(count.clone()));
    ledger.protect(&mut tools, "write", "job-1").unwrap();
    let join = tokio::spawn(async move { call(&tools).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while count.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    join.abort();
    assert!(join.await.is_err());
    drop(ledger);
    let ledger = open();
    let prepare = |key: &str| {
        let mut t = ToolRegistry::new();
        let n = count.clone();
        t.register(FnTool::new("write", "test", move |_, _| {
            n.fetch_add(1, Ordering::SeqCst);
            ToolOutcome::text("done")
        }));
        ledger.protect(&mut t, "write", key).unwrap();
        t
    };
    assert_eq!(ledger.pending().await.unwrap().len(), 1);
    assert_eq!(
        ledger.status("job-1").await.unwrap(),
        Some(OperationStatus::Pending)
    );
    assert!(call(&prepare("job-1")).await.is_refused());
    assert!(call(&prepare("job-2")).await.is_refused());
    assert!(
        ledger
            .reconcile("job-1", Some(b"external proof"))
            .await
            .unwrap()
    );
    assert!(!ledger.reconcile("job-1", None).await.unwrap());
    ledger.pause(true).await.unwrap();
    assert!(call(&prepare("job-2")).await.is_refused());
    open().pause(false).await.unwrap();
    ledger.revoke("job-X".into()).await.unwrap();
    assert!(call(&prepare("job-X")).await.is_refused());
    let (a, b) = (prepare("job-2"), prepare("job-2"));
    let (x, y) = tokio::join!(call(&a), call(&b));
    assert_ne!(x.ok, y.ok);
    assert!(call(&prepare("job-3")).await.is_refused());
    assert_eq!(count.load(Ordering::SeqCst), 2);
    assert!(OperationLedger::open(&path, 100, 1).is_err());
}

#[tokio::test]
async fn failed_file_review_discovers_one_repair_and_waits_for_the_owner() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("repairs.db");
    let ledger = OperationLedger::open(&db, 1, 1).unwrap();
    let task: TaskSpec = serde_json::from_value(json!({
        "id":"config", "family":"repair", "object":"service", "template":"timeout",
        "split":"discovery", "question":"check the timeout", "files":{"timeout":"0"},
        "tools":["read_file","write_file"], "writable":["timeout"]
    }))
    .unwrap();
    let work = Workspace::new(&task).unwrap();
    let mut tools = work.tools();
    ledger
        .protect(&mut tools, "write_file", "service/repair-1")
        .unwrap();
    let rule = Rule::File {
        path: "timeout".into(),
        expected: "42".into(),
    };
    let system = LearningSystem::new().with_evaluator(work.evaluator(rule.clone()).unwrap());
    let model = MockProvider::with_script([
        Reply::text("done"),
        Reply::tool("write_file", json!({"path":"timeout","text":"42"})),
        Reply::text("saved"),
    ]);
    let planner = MockProvider::echo(r#"{"target":"qa","request":"fix"}"#);
    let mut builder = AgentRuntime::configure(LlmService::from_provider(model), tools);
    let id = builder
        .register(
            ReactAgent::new("worker", "").with_guardrails(task.limits().unwrap()),
            Learning::new(),
            WorkerProfile::default().offer("qa", 1, &[], "write"),
        )
        .unwrap();
    let copy = work.clone();
    let mut rt = builder
        .learning(system)
        .discovery(GoalDiscovery::new(
            id,
            Planner::new(LlmService::from_provider(planner.clone()), "repair", ["qa"]),
            1,
            |g| g.request == "fix",
        ))
        .agenda(
            Agenda::new(2),
            GoalDriver::new(move |_| {
                if rule.verify("", &copy.evidence().unwrap()).unwrap() == Verdict::Pass {
                    Verification::Accept
                } else {
                    Verification::Reject("no verified change".into())
                }
            }),
        )
        .build()
        .await
        .unwrap();
    rt.submit(id, &task.question).unwrap();
    for _ in 0..6 {
        rt.run(4).await.unwrap();
    }
    assert_eq!(work.read("timeout").unwrap(), "0");
    assert_eq!(ledger.status("service/repair-1").await.unwrap(), None);
    assert!(
        rt.app_mut()
            .world_mut()
            .get_mut::<ReactAgent>(id)
            .unwrap()
            .approve()
    );
    for _ in 0..6 {
        rt.run(4).await.unwrap();
    }
    assert_eq!(work.read("timeout").unwrap(), "42");
    assert_eq!(planner.call_count(), 1);
    assert_eq!(
        rt.app().world().resource::<Agenda>().unwrap().state(1),
        Some(&GoalState::Done(Ok(())))
    );
    assert!(matches!(
        OperationLedger::open(&db, 1, 1)
            .unwrap()
            .status("service/repair-1")
            .await
            .unwrap(),
        Some(OperationStatus::Completed(_))
    ));
}
