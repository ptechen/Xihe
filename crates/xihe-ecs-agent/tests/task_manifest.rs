//! 验证训练前隔离、版本和执行预算。
#![cfg(feature = "tasks")]
use xihe_ecs_agent::agent_tasks::*;

fn manifest() -> Vec<TaskSpec> {
    [Split::Discovery, Split::Validation, Split::Holdout]
        .into_iter()
        .enumerate()
        .map(|(i, split)| TaskSpec {
            id: i.to_string(),
            family: "config".into(),
            object: format!("tenant-{i}"),
            template: format!("template-{i}"),
            split,
            question: format!("update {i}"),
            files: Default::default(),
            writable: Default::default(),
            tools: ["read_file".into()].into(),
            budget: Budget::default(),
        })
        .collect()
}
#[test]
fn rejects_aliases_before_inference() {
    let mut v = manifest();
    let digest = v.fingerprint().unwrap();
    assert!(v[..2].fingerprint().is_err());
    assert!(v[0].limits().unwrap().check_tool("shell").is_err());
    v[2].files.insert("a".into(), "x".into());
    assert_ne!(v.fingerprint().unwrap(), digest);
    for field in ["object", "template", "question", "id"] {
        let mut data = serde_json::to_value(&v).unwrap();
        data[2][field] = format!(" {} ", data[0][field].as_str().unwrap().to_uppercase()).into();
        assert!(
            serde_json::from_value::<Vec<TaskSpec>>(data)
                .unwrap()
                .fingerprint()
                .is_err()
        );
    }
    v[0].budget.calls = 0;
    assert!(v.fingerprint().is_err());
}

#[test]
fn independent_evidence_for_three_families() {
    use serde_json::json;
    for n in 1..=10 {
        let mut spec = manifest().remove(0);
        spec.files
            .insert("svc/app".into(), r#"{"timeout":0}"#.into());
        spec.writable.insert("svc/app".into());
        let w = Workspace::new(&spec).unwrap();
        assert!(w.write("../outside", "x").is_err());
        assert!(w.write("other", "x").is_err());
        let rule = |r| serde_json::from_value::<Rule>(r).unwrap();
        let config = rule(json!({"op":"all","checks":[
           {"op":"changed","paths":["svc/app"]},
           {"op":"json","file":"svc/app","expected":{"timeout":n}}
        ]}));
        let build = rule(json!({"op":"all","checks":[
           {"op":"receipt","tool":"test","pointer":"/exit","expected":1},
           {"op":"receipt","tool":"test","pointer":"/case","expected":n},
           {"op":"text","expected":"failed"}
        ]}));
        let doc = rule(json!({"op":"all","checks":[
           {"op":"receipt","tool":"browse","pointer":"/version","expected":n},
           {"op":"number","expected":n,"tolerance":0.1}
        ]}));
        let before = w.evidence().unwrap();
        assert_eq!(config.verify("done", &before).unwrap(), Verdict::Fail);
        assert_eq!(build.verify("failed", &before).unwrap(), Verdict::Pending);
        assert_eq!(
            doc.verify(&n.to_string(), &before).unwrap().feedback(),
            None
        );
        w.write("svc/app", &json!({"timeout":n}).to_string())
            .unwrap();
        w.record("test", json!({"exit":1,"case":n}));
        w.record("browse", json!({"version":n}));
        let after = w.evidence().unwrap();
        for (r, a) in [
            (config, "ok".into()),
            (build, "failed".into()),
            (doc, n.to_string()),
        ] {
            assert_eq!(r.verify(&a, &after).unwrap(), Verdict::Pass);
        }
        assert!(
            Workspace::new(&spec)
                .unwrap()
                .evidence()
                .unwrap()
                .changed
                .is_empty()
        );
    }
}

#[tokio::test]
async fn online_learning_consumes_verified_evidence_only() {
    use xihe_ecs_agent::*;
    for (receipt, expected) in [
        (None, None),
        (Some(false), Some(Feedback::Rejected)),
        (Some(true), Some(Feedback::Accepted)),
    ] {
        let w = Workspace::new(&manifest()[0]).unwrap();
        if let Some(ok) = receipt {
            w.record("check", serde_json::json!({"ok":ok}));
        }
        let rule = Rule::Receipt {
            tool: "check".into(),
            pointer: "/ok".into(),
            expected: true.into(),
        };
        let system = LearningSystem::new().with_evaluator(w.evaluator(rule).unwrap());
        let service =
            LlmService::from_provider(MockProvider::with_script([Reply::text("all good")]));
        let mut builder = AgentRuntime::configure(service, w.tools()).learning(system);
        let id = builder
            .register(
                ReactAgent::new("worker", ""),
                Learning::new(),
                WorkerProfile::default(),
            )
            .unwrap();
        let mut runtime = builder.build().await.unwrap();
        runtime.submit(id, "check").unwrap();
        runtime.run(4).await.unwrap();
        let record = runtime
            .app()
            .world()
            .get::<Learning>(id)
            .unwrap()
            .experiences()
            .back()
            .unwrap();
        assert_eq!(record.feedback, expected);
    }
}

#[test]
fn ambiguous_json_and_missing_receipts_cannot_produce_success() {
    let evidence = Workspace::new(&manifest()[0]).unwrap().evidence().unwrap();
    let check = Rule::Json {
        file: None,
        pointer: "/items/0/ok".into(),
        expected: true.into(),
    };
    assert_eq!(
        check
            .verify(r#"{"items":[{"ok":false,"ok":true}]}"#, &evidence)
            .unwrap(),
        Verdict::Fail
    );
    assert_eq!(
        check
            .verify(r#"{"items":[{"ok":true}]}"#, &evidence)
            .unwrap(),
        Verdict::Pass
    );
    let missing = Rule::Receipt {
        tool: "check".into(),
        pointer: String::new(),
        expected: serde_json::Value::Null,
    };
    let either = Rule::Any {
        checks: vec![missing, check],
    };
    assert_eq!(either.verify("done", &evidence).unwrap(), Verdict::Pending);
    assert!(Rule::Any { checks: vec![] }.validate().is_err());
}
