use super::*;
#[tokio::test]
async fn transfers_only_scores_and_requires_local_authorization() {
    let arm = |id: &str| Strategy {
        id: id.into(),
        model: "local".into(),
        tools: vec!["echo".into(), "write".into()],
        planning: "verify".into(),
    };
    let mut m = MetaRouter::default();
    assert!(m.allow("math", arm("z")));
    let mut b = AgentRuntime::configure(
        crate::LlmService::from_provider(crate::MockProvider::echo("ok")),
        crate::ToolRegistry::new(),
    );
    let mut t = m
        .register(
            &mut b,
            "math",
            "worker",
            Guardrails::new().allow_tools(["echo"]),
            WorkerProfile::default(),
        )
        .unwrap();
    let mut rt = b.build().await.unwrap();
    assert!(
        !rt.app()
            .world()
            .get::<ReactAgent>(t.entity())
            .unwrap()
            .guardrails()
            .is_tool_allowed("write")
    );
    rt.submit(t.entity(), "q").unwrap();
    rt.run(5).await.unwrap();
    assert!(!m.observe(&mut t, &rt));
    let key = rt
        .app()
        .world()
        .get::<Learning>(t.entity())
        .unwrap()
        .experiences()[0]
        .key();
    assert!(rt.review(t.entity(), key, Feedback::Accepted));
    assert!(m.observe(&mut t, &rt));
    assert!(!m.observe(&mut t, &rt));
    m.submit_next(&mut t, &mut rt, "q2").unwrap();
    assert!(m.submit_next(&mut t, &mut rt, "busy").is_err());
    rt.run(5).await.unwrap();
    let key2 = rt
        .app()
        .world()
        .get::<Learning>(t.entity())
        .unwrap()
        .experiences()[1]
        .key();
    assert!(m.allow("math", arm("a")));
    m.submit_next(&mut t, &mut rt, "q3").unwrap();
    assert_eq!(t.strategy(), "a");
    rt.run(5).await.unwrap();
    assert!(rt.review(t.entity(), key2, Feedback::Accepted));
    assert!(m.observe(&mut t, &rt));
    assert_eq!(m.stats["math"]["z"].accepted, 2);
    assert!(!m.stats["math"].contains_key("a"));
    let mut m: MetaRouter = serde_json::from_slice(&serde_json::to_vec(&m).unwrap()).unwrap();
    assert!(m.select("math").is_none());
    for id in ["a", "z"] {
        m.allow("code", arm(id));
    }
    assert_eq!(m.select("code").unwrap().id, "a");
    m.relate("math", "code");
    assert_eq!(m.select("code").unwrap().id, "z");
}

#[tokio::test]
async fn ordinary_submit_switches_and_restores_reviewed_scores() {
    let model = crate::MockProvider::echo("ok");
    let service = || crate::LlmService::from_provider(model.clone());
    let arm = |id: &str| Strategy {
        id: id.into(),
        model: "local".into(),
        tools: vec![],
        planning: id.into(),
    };
    let mut router = MetaRouter::default();
    router.allow("qa", arm("a"));
    router.allow("qa", arm("b"));
    let mut builder = AgentRuntime::configure(service(), crate::ToolRegistry::new());
    let t = router
        .register(
            &mut builder,
            "qa",
            "worker",
            Guardrails::new(),
            WorkerProfile::default(),
        )
        .unwrap();
    let id = t.entity();
    let mut rt = builder
        .routing(router, vec![t])
        .unwrap()
        .build()
        .await
        .unwrap();
    rt.submit(id, "first").unwrap();
    rt.run(3).await.unwrap();
    let key = rt.app().world().get::<Learning>(id).unwrap().experiences()[0].key();
    assert!(rt.review(id, key, Feedback::Rejected));
    rt.submit(id, "second").unwrap();
    let agent = rt.app_mut().world_mut().get_mut::<ReactAgent>(id).unwrap();
    agent.observe("constraint 1");
    agent.observe("constraint 2");
    rt.run(3).await.unwrap();
    let w = rt.app().world();
    let a = w.get::<ReactAgent>(id).unwrap();
    assert_eq!(a.conversation().task_question(), Some("second"));
    let request = model.last_request().unwrap();
    assert_eq!(
        request
            .messages
            .iter()
            .filter(|m| m.role == crate::agent_llm::Role::User)
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>(),
        ["second", "constraint 1", "constraint 2"]
    );
    assert!(
        a.conversation()
            .turns()
            .iter()
            .all(|t| t.content != "first")
    );
    assert!(
        a.conversation()
            .turns()
            .iter()
            .any(|t| t.content == "second")
    );
    let bytes = serde_json::to_vec(w.resource::<MetaRouter>().unwrap()).unwrap();
    let mut restored: MetaRouter = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(restored.stats["qa"]["a"].lifetime, 1);
    assert!(restored.resume(w, id, "qa", Guardrails::new()).is_err());
    restored.allow("qa", arm("b"));
    let mut trial = restored.resume(w, id, "qa", Guardrails::new()).unwrap();
    assert!(!restored.observe(&mut trial, &rt));
}

#[tokio::test]
async fn graph_uses_local_advice_before_inference_and_expires_it_after_eight_reviews() {
    let mut router = MetaRouter::default();
    for name in ["a", "b"] {
        router.allow(
            "qa",
            Strategy {
                id: name.into(),
                model: "local".into(),
                tools: vec![],
                planning: name.into(),
            },
        );
    }
    let mut builder = AgentRuntime::configure(
        crate::LlmService::from_provider(crate::MockProvider::echo("ok")),
        crate::ToolRegistry::new(),
    );
    let trial = router
        .register(
            &mut builder,
            "qa",
            "worker",
            Guardrails::new(),
            WorkerProfile::default(),
        )
        .unwrap();
    let id = trial.entity();
    assert_eq!(trial.strategy(), "a");
    assert!(!router.advise("qa", "foreign"));
    assert!(router.advise("qa", "b"));
    assert_eq!(router.observations("qa"), 0);
    let mut graph = crate::TaskGraph::new(1);
    graph
        .add(crate::GraphTask::new("step", "worker", "graph-input"))
        .unwrap();
    let mut rt = builder
        .routing(router, vec![trial])
        .unwrap()
        .task_graph(graph)
        .build()
        .await
        .unwrap();
    rt.run(5).await.unwrap();
    let w = rt.app().world();
    let a = w.get::<ReactAgent>(id).unwrap();
    assert_eq!(a.system_text(), "b");
    assert!(
        a.conversation()
            .turns()
            .iter()
            .any(|t| t.content.contains("graph-input"))
    );
    assert!(matches!(
        w.resource::<crate::TaskGraph>().unwrap().state("step"),
        Some(crate::TaskState::Finished(_))
    ));
    for i in 0..8 {
        if i > 0 {
            rt.submit(id, "normal").unwrap();
            rt.run(4).await.unwrap();
        }
        let key = rt
            .app()
            .world()
            .get::<Learning>(id)
            .unwrap()
            .experiences()
            .back()
            .unwrap()
            .key();
        assert!(rt.review(id, key, Feedback::Accepted));
        rt.run(1).await.unwrap();
        let router = rt.app().world().resource::<MetaRouter>().unwrap();
        assert_eq!(router.observations("qa"), i + 1);
        assert_eq!(router.advice["qa"].1 as u64, 7 - i);
    }
}

#[cfg(feature = "persist")]
#[tokio::test]
async fn checkpoint_restores_scores_and_release_ids_without_granting_permissions() {
    let mut router = MetaRouter::default();
    router.stats.entry("qa".into()).or_default().insert(
        "a".into(),
        Stats {
            lifetime: 2,
            accepted: 1,
            ..Default::default()
        },
    );
    router.allow(
        "qa",
        Strategy {
            id: "a".into(),
            model: "m".into(),
            planning: String::new(),
            tools: vec![],
        },
    );
    let mut world = crate::World::new();
    world.insert_resource(router);
    let mut refs = super::EvolutionManifest::default();
    refs.bind_model("qa", "v2").unwrap();
    world.insert_resource(refs);
    let cp = crate::RuntimeCheckpoint::open(":memory:", "qa").unwrap();
    cp.save(&world).await.unwrap();
    let mut restored = crate::World::new();
    cp.restore(&mut restored).await.unwrap();
    let r = restored.resource::<MetaRouter>().unwrap();
    assert_eq!(r.observations("qa"), 2);
    assert!(r.select("qa").is_none());
    assert_eq!(
        restored
            .resource::<super::EvolutionManifest>()
            .unwrap()
            .model("qa"),
        Some("v2")
    );
}

#[test]
fn routing_accounts_for_tokens_latency_difficulty_and_missing_prices() {
    let mut router = MetaRouter::default();
    for (id, hits) in [("a", 7), ("b", 10), ("unpriced", 10)] {
        assert!(router.allow(
            "qa",
            Strategy {
                id: id.into(),
                model: id.into(),
                tools: vec![],
                planning: String::new(),
            }
        ));
        router.stats.entry("qa".into()).or_default().insert(
            id.into(),
            Stats {
                trials: 10.,
                reward: hits as f64,
                lifetime: 10,
                accepted: hits,
                usage: Some(Usage {
                    seconds: if id == "b" { 2. } else { 1. },
                    input: 1000.,
                    output: 0.,
                }),
            },
        );
    }
    let price = |input| ModelPrice {
        input,
        output: 0.,
        // 上报用量后，零单价策略也应按实际价格参与选择。
        estimate: 1.,
        latency: Duration::ZERO,
    };
    assert!(router.set_costs(
        "qa",
        RoutingCosts {
            prices: BTreeMap::from([("a".into(), price(0.)), ("b".into(), price(200.))]),
            cost_scale: 1.,
            latency_scale: Duration::from_secs(10),
            difficulty: 1,
        }
    ));
    assert_eq!(router.select("qa").unwrap().id, "a");
    assert!(router.set_difficulty("qa", 5));
    assert!(!router.set_difficulty("qa", 0));
    assert_eq!(router.select("qa").unwrap().id, "b");
    let restored: MetaRouter =
        serde_json::from_slice(&serde_json::to_vec(&router).unwrap()).unwrap();
    assert!(restored.costs.is_empty());
    assert!(restored.select("qa").is_none());
    assert_eq!(
        restored.stats["qa"]["b"].usage.as_ref().unwrap().input,
        1000.
    );
}

#[test]
fn zero_token_prices_use_the_estimate_only_until_usage_arrives() {
    let price = ModelPrice {
        input: 0.,
        output: 0.,
        estimate: 1.,
        latency: Duration::ZERO,
    };
    let costs = RoutingCosts {
        prices: BTreeMap::new(),
        cost_scale: 1.,
        latency_scale: Duration::from_secs(1),
        difficulty: 1,
    };
    let mut usage = Usage {
        seconds: 0.5,
        input: 0.,
        output: 0.,
    };
    assert_eq!(costs.penalty(&price, None), 1.);
    assert_eq!(costs.penalty(&price, Some(&usage)), 1.5);
    usage.output = 10.;
    assert_eq!(costs.penalty(&price, Some(&usage)), 0.5);
}

#[test]
fn missing_token_usage_does_not_discount_measured_cost() {
    use crate::agent_learning::experience::ExperienceRecorder;
    let mut learning = Learning::new();
    let mut worker = ReactAgent::new("worker", "").ask("task");
    learning.begin(&worker, false);
    worker.finish("ok");
    let mut sample = learning.collect(&worker).unwrap().clone();
    sample.elapsed = Duration::from_secs(1);
    let missing = Usage::record(None, &sample);
    sample.spend.input_tokens = 100;
    sample.spend.output_tokens = 50;
    let first = Usage::record(Some(&missing), &sample);
    assert_eq!((first.input, first.output), (100., 50.));
    sample.spend.input_tokens = 0;
    sample.spend.output_tokens = 0;
    sample.elapsed = Duration::from_secs(6);
    let unreported = Usage::record(Some(&first), &sample);
    assert_eq!((unreported.input, unreported.output), (100., 50.));
    assert_eq!(unreported.seconds, 2.);
    sample.spend.input_tokens = 200;
    let partial = Usage::record(Some(&unreported), &sample);
    assert_eq!((partial.input, partial.output), (120., 40.));
}
