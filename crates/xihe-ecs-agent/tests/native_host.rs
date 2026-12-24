//! 直接调用公开 Rust API。仅使用本地临时库和脚本化模型。
#![cfg(feature = "host")]
use rusqlite::Connection;
use serde_json::json;
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use xihe_ecs_agent::{
    ChatClient, MockProvider, Reply,
    agent_host::{Result, routing::*, strategy::*, study::*},
    agent_learning::ModelPrice,
    agent_llm::{GenerationRequest, GenerationResponse, LlmError, Provider, TokenUsage},
};

fn route(name: &str, model: impl Provider) -> ModelRoute {
    ModelRoute {
        name: name.into(),
        identity: json!([["demo"], null]),
        client: ChatClient::from_provider(model),
        price: ModelPrice {
            input: 1000.,
            output: 0.,
            estimate: 0.1,
            latency: Duration::ZERO,
        },
        quality: 0.7,
        strategy: None,
    }
}
fn router(root: &Path, routes: Vec<ModelRoute>) -> Result<ModelRouter> {
    ModelRouter::open(
        root,
        "test",
        routes,
        RoutingPolicy {
            cost_scale: 1.,
            seconds_scale: 10.,
            exploration: 0.15,
        },
    )
}
fn check(_: &str, text: &str) -> Option<bool> {
    Some(text == "ok")
}
fn abstain(_: &str, _: &str) -> Option<bool> {
    None
}

// MockProvider 会自动补齐未报告的用量。此处需要原始的空账单。
#[derive(Clone)]
struct Bills(Arc<Mutex<std::vec::IntoIter<u64>>>);

#[async_trait::async_trait]
impl Provider for Bills {
    fn id(&self) -> &str {
        "billing"
    }
    fn default_model(&self) -> &str {
        "metered"
    }
    async fn generate(
        &self,
        _: &GenerationRequest,
    ) -> std::result::Result<GenerationResponse, LlmError> {
        let n = self
            .0
            .lock()
            .unwrap()
            .next()
            .expect("unexpected extra request");
        Ok(GenerationResponse::text("ok").with_usage(TokenUsage::new(n, 0)))
    }
}

#[tokio::test]
async fn measured_bills_survive_missing_usage_and_restart() -> Result<()> {
    let root = tempfile::tempdir()?;
    let model = Bills(Arc::new(Mutex::new(vec![0, 500, 0, 1000].into_iter())));
    let r = router(root.path(), vec![route("a", model.clone())])?;
    for price in [0.1, 0.5, 0.1, 1.] {
        assert_eq!(
            r.solve("private task", 2, None, false, &check).await?.cost,
            price
        );
    }
    assert!(r.scores(2, Some(0.45))?.is_empty());
    assert!(
        r.solve("no budget", 2, Some(0.45), false, &check)
            .await
            .is_err()
    );
    assert!(r.scores(0, None).is_err());
    assert_eq!(model.0.lock().unwrap().len(), 0);
    drop(r);
    assert!(
        !String::from_utf8_lossy(&std::fs::read(root.path().join("routing.db"))?)
            .contains("private task")
    );
    let r = router(root.path(), vec![route("a", MockProvider::text("ok"))])?;
    let s = &r.scores(2, None)?[0];
    assert_eq!(s.attempts, 4);
    assert!((s.cost - 0.6).abs() < 1e-8);
    assert_eq!(r.scores(5, None)?[0].attempts, 0);
    let mut other = route("a", MockProvider::text("ok"));
    other.identity = json!([[8000, "changed"], 32]);
    assert_eq!(
        router(root.path(), vec![other])?.scores(2, None)?[0].attempts,
        0
    );
    Ok(())
}

#[tokio::test]
async fn failure_does_not_replay_and_practice_or_abstentions_do_not_score() -> Result<()> {
    let root = tempfile::tempdir()?;
    let a = MockProvider::text("");
    let b = MockProvider::text("ok");
    let r = router(
        root.path(),
        vec![route("a", a.clone()), route("b", b.clone())],
    )?;
    assert!(r.solve("failed", 3, None, false, &check).await.is_err());
    assert_eq!((a.call_count(), b.call_count()), (1, 0));
    assert_eq!(r.solve("practice", 3, None, true, &check).await?.route, "b");
    assert_eq!(
        r.solve("uncertain", 3, None, false, &abstain)
            .await?
            .accepted,
        None
    );
    let scores = r.scores(3, None)?;
    assert_eq!((scores[0].attempts, scores[1].attempts), (1, 0));
    Ok(())
}

fn policy() -> SearchPolicy {
    SearchPolicy {
        minimum: 1,
        floor: 0.9,
        budget: 2,
    }
}

#[tokio::test]
async fn route_uses_verified_prefix_only_after_a_fresh_experiment() -> Result<()> {
    let root = tempfile::tempdir()?;
    let model =
        MockProvider::with_script([Reply::text("no"), Reply::text("ok"), Reply::text("ok")]);
    let eval = MockProvider::with_script([Reply::text("no"), Reply::text("ok")]);
    let mut live = route("a", model.clone());
    live.strategy = Some(
        StrategySearch::open(root.path(), vec!["verify".into()], policy())?
            .with_validation(ChatClient::from_provider(eval.clone()), || {
                vec![("held".into(), "ok".into())]
            }),
    );
    let r = router(root.path(), vec![live])?;
    let result = r.solve("private", 1, None, false, &check).await?;
    assert_eq!(result.experiments, [Outcome::Promoted]);
    let verdict = |q: &str, a: &str| Some(q == "next" && a == "ok");
    assert_eq!(
        r.solve("next", 1, None, false, &verdict).await?.accepted,
        Some(true)
    );
    r.solve("practice", 1, None, true, &check).await?;
    assert_eq!(model.requests()[1].messages[0].content, "verify\nnext");
    assert_eq!(model.requests()[2].messages[0].content, "practice");
    assert_eq!(eval.requests()[0].messages[0].content, "held");
    assert_eq!(eval.requests()[1].messages[0].content, "verify\nheld");
    assert_eq!(r.scores(1, None)?[0].attempts, 2);
    Ok(())
}

#[tokio::test]
async fn no_question_reuse_late_promotion_or_unreviewed_rollback() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let open = || StrategySearch::open(dir.path(), vec!["check".into()], policy());
    let s = open()?;
    let old = s.apply("Straße  A")?;
    s.observe(s.apply("live")?, false)?;
    let model = MockProvider::with_script([Reply::text("bad"), Reply::text("ok")]);
    let client = ChatClient::from_provider(model.clone());
    let cases = |q: &str| vec![(q.into(), "ok".into())];
    assert!(s.experiment(|| cases("STRASSE a"), &client).await.is_err());
    assert_eq!(model.call_count(), 0);
    assert_eq!(
        s.experiment(|| cases("fresh"), &client).await?,
        Outcome::Promoted
    );
    assert!(!s.observe(old, false)?);
    drop(s);
    let s = open()?;
    let applied = s.apply("again")?;
    assert_eq!(applied.prompt, "check\nagain");
    s.observe(applied, false)?;
    assert_eq!(s.apply("after")?.prompt, "after");
    let db = Connection::open(dir.path().join("strategies.db"))?;
    assert_eq!(
        db.query_row("SELECT outcome FROM trials", [], |r| r.get::<_, String>(0))?,
        "rollback"
    );
    assert!(StrategySearch::open(dir.path(), vec!["other".into()], policy()).is_err());
    Ok(())
}

#[tokio::test]
async fn generated_hints_are_approved_revocable_and_share_the_budget() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let allowed = Arc::new(AtomicBool::new(true));
    let grant = allowed.clone();
    let author = MockProvider::with_script([Reply::text("untrusted"), Reply::text("check")]);
    let search = StrategySearch::open(dir.path(), vec![], policy())?.with_author(
        ChatClient::from_provider(author.clone()),
        "math".into(),
        move |text| text == "check" && grant.load(Ordering::SeqCst),
    )?;
    let model = MockProvider::with_script([Reply::text("bad"), Reply::text("ok")]);
    let client = ChatClient::from_provider(model);
    search.observe(search.apply("secret")?, false)?;
    assert_eq!(
        search
            .optimize(|| vec![("held".into(), "ok".into())], &client)
            .await?,
        [Outcome::Rejected, Outcome::Promoted]
    );
    assert!(
        author
            .requests()
            .iter()
            .all(|r| !r.messages[0].content.contains("secret"))
    );
    assert_eq!(search.apply("live")?.prompt, "check\nlive");
    allowed.store(false, Ordering::SeqCst);
    assert!(search.apply("later").is_err());
    assert_eq!(
        search
            .experiment(|| panic!("budget exhausted"), &client)
            .await?,
        Outcome::Idle
    );
    assert!(
        !String::from_utf8_lossy(&std::fs::read(dir.path().join("strategies.db"))?)
            .contains("untrusted")
    );
    Ok(())
}

#[tokio::test]
async fn paired_regression_and_incomplete_experiments_never_promote() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let search = StrategySearch::open(
        dir.path(),
        vec!["first".into(), "second".into()],
        SearchPolicy {
            minimum: 2,
            floor: 0.5,
            budget: 2,
        },
    )?;
    search.observe(search.apply("live")?, false)?;
    let eval = MockProvider::with_script(["bad", "ok", "bad", "ok", ""].map(Reply::text));
    let client = ChatClient::from_provider(eval.clone());
    let cases = |a: &str, b: &str| vec![(a.into(), "ok".into()), (b.into(), "ok".into())];
    assert_eq!(
        search.experiment(|| cases("one", "two"), &client).await?,
        Outcome::Rejected
    );
    assert_eq!(eval.requests()[2].messages[0].content, "first\ntwo");
    assert_eq!(
        search
            .experiment(|| cases("three", "four"), &client)
            .await?,
        Outcome::Interrupted
    );
    assert_eq!(search.apply("next")?.prompt, "next");
    assert_eq!(eval.call_count(), 5);
    Ok(())
}

struct Fixtures<F>(F);
#[async_trait::async_trait]
impl<F: Fn(&reqwest::Url) -> String + Sync> StudySource for Fixtures<F> {
    async fn fetch(&self, url: &reqwest::Url) -> Result<String> {
        Ok((self.0)(url))
    }
}
fn extract(_: &str, raw: &str) -> Option<String> {
    Some(raw.into())
}
fn topic() -> Topic {
    Topic {
        question: "Q".into(),
        sources: vec![
            "https://example.org/a".into(),
            "https://example.net/b".into(),
        ],
        train: false,
        ttl: 120,
    }
}
fn study(root: &Path, topics: BTreeMap<String, Topic>) -> Result<StudyLoop> {
    StudyLoop::open(
        root,
        "trial",
        topics,
        StudyPolicy {
            budget: 3,
            cooldown: 90,
            max_discovered: 1,
        },
        None,
    )
}
fn release_version(name: &str, raw: &str) -> Option<String> {
    if name != "release" {
        return None;
    }
    let record = serde_json::from_str::<serde_json::Value>(raw).ok()?;
    if record["info"]["name"] == "requests" {
        return Some(record["info"]["version"].as_str()?.into());
    }
    if record["html_url"] == "https://github.com/psf/requests/releases/tag/v2.32.3" {
        return Some(record["tag_name"].as_str()?.strip_prefix('v')?.into());
    }
    None
}

#[test]
fn public_release_metadata_must_identify_the_expected_project() {
    let valid = json!({"info":{"name":"requests","version":"2.32.3"}});
    assert_eq!(
        release_version("release", &valid.to_string()).as_deref(),
        Some("2.32.3")
    );
    for invalid in [
        json!([]),
        json!({}),
        json!({"tag_name":"v2.32.3"}),
        json!({"info":{"name":"other","version":"2.32.3"}}),
    ] {
        assert!(release_version("release", &invalid.to_string()).is_none());
    }
}

#[tokio::test]
#[ignore = "requires live PyPI and GitHub access"]
async fn verify_public_release_from_two_hosts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let question = "What version corresponds to the requests tag v2.32.3?";
    let topic = Topic {
        question: question.into(),
        sources: vec![
            "https://pypi.org/pypi/requests/2.32.3/json".into(),
            "https://api.github.com/repos/psf/requests/releases/tags/v2.32.3".into(),
        ],
        train: false,
        ttl: 120,
    };
    let study = study(dir.path(), [("release".into(), topic)].into())?;
    let review = |q: &str, a: &str| Some(q == question && a == "2.32.3");
    assert_eq!(
        study
            .tick(&HttpsSource::new()?, release_version, &review, None)
            .await?,
        StudyOutcome::Verified
    );
    assert_eq!(study.recall("release", &review)?.unwrap().sources.len(), 2);
    Ok(())
}

fn one() -> BTreeMap<String, Topic> {
    [("a".into(), topic())].into()
}

#[tokio::test]
async fn discovery_deduplicates_public_questions_and_revocation_survives_restart() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let s = study(dir.path(), one())?;
    let name = s.learn_from_failure("a", "Units")?.unwrap();
    assert_eq!(s.learn_from_failure("a", "  uNiTs ")?.unwrap(), name);
    assert!(s.learn_from_failure("a", "capacity")?.is_none());
    drop(s);
    let s = study(dir.path(), one())?;
    let source = Fixtures(|_: &reqwest::Url| "ok".into());
    assert_eq!(
        s.tick(&source, extract, &check, None).await?,
        StudyOutcome::Verified
    );
    let evidence = s.recall(&name, &check)?.unwrap();
    assert_eq!(evidence.answer, "ok");
    assert_eq!(evidence.sources.len(), 2);
    assert!(s.recall(&name, &abstain)?.is_none());
    s.revoke("a")?;
    drop(s);
    let s = study(dir.path(), one())?;
    assert!(s.recall(&name, &check)?.is_none());
    assert!(s.learn_from_failure("a", "next")?.is_none());
    assert_eq!(
        s.tick(&source, extract, &check, None).await?,
        StudyOutcome::Idle
    );
    Ok(())
}

#[tokio::test]
async fn disagreement_pause_and_incomplete_practice_do_not_publish_or_score() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let topics = ["a", "b", "c", "d"].map(|k| (k.into(), topic())).into();
    let s = study(dir.path(), topics)?;
    let mixed = Fixtures(|url: &reqwest::Url| {
        if url.path() == "/a" {
            "ok".into()
        } else {
            "bad".into()
        }
    });
    assert_eq!(
        s.tick(&mixed, extract, &check, None).await?,
        StudyOutcome::Unverified
    );
    let verify = |_: &str, _: &str| {
        s.pause(true).unwrap();
        s.pause(false).unwrap();
        Some(false)
    };
    let never = Fixtures(|_: &reqwest::Url| panic!("must not fetch"));
    let client = ChatClient::from_provider(MockProvider::text("wrong"));
    assert_eq!(
        s.tick(&never, extract, &verify, Some(&client)).await?,
        StudyOutcome::Cancelled
    );
    let blank = ChatClient::from_provider(MockProvider::text(""));
    assert_eq!(
        s.tick(&never, extract, &check, Some(&blank)).await?,
        StudyOutcome::Unavailable
    );
    assert_eq!(
        s.tick(&never, extract, &check, None).await?,
        StudyOutcome::Idle
    );
    let db = Connection::open(dir.path().join("study.db"))?;
    assert_eq!(
        db.query_row("SELECT sum(misses)+count(answer) FROM agenda", [], |r| r
            .get::<_, u64>(0))?,
        0
    );
    Ok(())
}

#[derive(Default)]
struct Queue(Mutex<Vec<String>>);
impl StudyTraining for Queue {
    fn schedule(&self, source: &str, _: &str, _: &str) -> Result<bool> {
        self.0.lock().unwrap().push(source.into());
        Ok(true)
    }
    fn revoke(&self, source: &str) -> Result<()> {
        self.0.lock().unwrap().retain(|s| s != source);
        Ok(())
    }
}

#[tokio::test]
async fn queue_requires_explicit_grant_and_replays_revocations() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let queue = Arc::new(Queue::default());
    let mut topics = one();
    topics.get_mut("a").unwrap().train = true;
    assert!(study(dir.path(), topics.clone()).is_err());
    let open = || {
        StudyLoop::open(
            dir.path(),
            "trial",
            topics.clone(),
            StudyPolicy {
                budget: 1,
                cooldown: 90,
                max_discovered: 0,
            },
            Some(queue.clone()),
        )
    };
    let s = open()?;
    let src = Fixtures(|_: &reqwest::Url| "ok".into());
    let (_tx, stop) = tokio::sync::watch::channel(false);
    s.run(&src, extract, &check, None, Duration::from_secs(60), stop)
        .await?;
    let source = queue.0.lock().unwrap()[0].clone();
    s.revoke("a")?;
    assert!(queue.0.lock().unwrap().is_empty());
    queue.0.lock().unwrap().push(source);
    drop(s);
    let s = open()?;
    assert!(queue.0.lock().unwrap().is_empty());
    assert_eq!(
        s.tick(&src, extract, &check, None).await?,
        StudyOutcome::Idle
    );
    Ok(())
}

#[test]
fn only_fixed_independent_https_sources_are_accepted() -> Result<()> {
    let root = tempfile::tempdir()?;
    for url in [
        "http://example.com",
        "https://user@example.com",
        "https://example.com:8080",
        "https://EXAMPLE.ORG./one",
        "https://example.com/#frag",
    ] {
        let mut topics = one();
        topics.get_mut("a").unwrap().sources[1] = url.into();
        assert!(study(root.path(), topics).is_err());
    }
    Ok(())
}
