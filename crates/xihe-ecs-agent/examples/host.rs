//! 直接在 Rust 中选择模型、独立验收并在失败后验证候选提示。
//! cargo run -p xihe-ecs-agent --features host --example host
use serde_json::json;
use std::time::Duration;
use xihe_ecs_agent::{
    ChatClient, MockProvider, Reply,
    agent_host::{
        Result,
        routing::{ModelRoute, ModelRouter, RankModels, RoutingPolicy},
        strategy::{Outcome, SearchPolicy, StrategySearch},
    },
    agent_learning::ModelPrice,
};

#[tokio::main]
async fn main() -> Result<()> {
    let dir = tempfile::tempdir()?;
    // 演示仅用一条验证题。正式部署应使用独立样本集和更高的晋级门槛。
    let evaluator = ChatClient::from_provider(MockProvider::with_script([
        Reply::text("two"),
        Reply::text("2"),
    ]));
    let strategy = StrategySearch::open(
        dir.path(),
        vec!["只输出整数。".into()],
        SearchPolicy {
            minimum: 1,
            ..Default::default()
        },
    )?
    .with_validation(evaluator, || vec![("1+1".into(), "2".into())]);

    let route = |name: &str, estimate: f64, provider: MockProvider, strategy| ModelRoute {
        name: name.into(),
        identity: json!([name, "offline-v1"]),
        client: ChatClient::from_provider(provider),
        quality: 0.7,
        price: ModelPrice {
            input: 0.,
            output: 0.,
            estimate,
            latency: Duration::from_millis(10),
        },
        strategy,
    };
    let fast = MockProvider::with_script([Reply::text("six"), Reply::text("8")]);
    let routes = vec![
        route("fast", 0.01, fast.clone(), Some(strategy)),
        route("deep", 0.3, MockProvider::text("8"), None),
    ];
    let router = ModelRouter::open(
        dir.path(),
        "math",
        routes,
        RoutingPolicy {
            cost_scale: 1.,
            seconds_scale: 10.,
            exploration: 0.15,
        },
    )?;
    let verify = |q: &str, a: &str| match q {
        "2*3" => Some(a.trim() == "6"),
        "2*4" => Some(a.trim() == "8"),
        _ => None,
    };
    let first = router.solve("2*3", 2, None, false, &verify).await?;
    assert_eq!(first.experiments, [Outcome::Promoted]);
    let next = router.solve("2*4", 2, Some(0.05), false, &verify).await?;
    assert_eq!(fast.transcript()[0].content, "只输出整数。\n2*4");
    assert_eq!(next.accepted, Some(true));
    println!(
        "首次验收 {:?}，策略试验 {:?}",
        first.accepted, first.experiments
    );
    println!("第二次选择 {}，回答 {}，验收通过", next.route, next.text);
    println!("当前路由评分 {:#?}", router.scores(2, None)?);
    Ok(())
}
