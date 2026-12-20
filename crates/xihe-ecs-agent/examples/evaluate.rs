//! 仅对显式选择的回环服务发送合成问题。验收输出中不含问答正文。
use std::io;
use xihe_ecs_agent::{
    Corpus, LlmService, Skill,
    agent_llm::{OpenAiConfig, OpenAiProvider, ToolDescriptor},
};
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let port = args
        .next()
        .ok_or("expected local port and model")?
        .parse::<u16>()?;
    let model = args.next().ok_or("expected model name")?;
    let url = format!("http://127.0.0.1:{port}/v1");
    let config = OpenAiConfig::build(
        Some(&url),
        Some(&std::env::var("XIHE_EVAL_TOKEN").unwrap_or_else(|_| "local".into())),
        Some(&model),
    )?;
    let provider = OpenAiProvider::fixed_endpoint(config, true)?;
    let mut corpus = Corpus::default();
    let tools = match args.next().as_deref() {
        Some("--tools") => true,
        None => false,
        _ => return Err("expected --tools or no other arguments".into()),
    };
    let instruction = if tools {
        let mut replies = Vec::new();
        for n in 1..=30 {
            let item = format!("item-{n}");
            let slot = format!("S{}", (n * 67 + 35) % 113);
            corpus.add_reviewed(&format!("Find the warehouse slot for {item}."), &slot)?;
            replies.push((serde_json::json!({"item":item}), slot));
        }
        corpus.fixture(
            ToolDescriptor::new("lookup", "Find the warehouse slot for an item")
                .with_required_string("item", "Exact item ID"),
            replies,
        );
        "Use the tool to look up the item. Answer with only its slot code."
    } else {
        for n in 1..=30 {
            corpus.add_reviewed(&format!("What is {n} plus 7?"), &(n + 7).to_string())?;
        }
        "Answer with the integer only. No other characters."
    };
    let (train, holdout) = corpus.counts();
    let experiment = corpus.experiment(instruction, &model)?;
    let report = experiment
        .benchmark()
        .run(None, |_| LlmService::from_provider(provider.clone()))
        .await?;
    let mut times: Vec<_> = report
        .samples
        .iter()
        .map(|m| m.elapsed.as_millis())
        .collect();
    times.sort_unstable();
    let p95 = times[(times.len() * 95).div_ceil(100) - 1];
    let finished = report.samples.iter().filter(|m| m.finished).count();
    println!(
        "version={} train={train} holdout={holdout} finished={finished} passed={} tokens={} usage_complete={} p95_ms={p95}",
        experiment.version(),
        report.passed(),
        report.costs()[1],
        report.has_complete_usage()
    );
    if finished != holdout {
        return Err(io::Error::other("incomplete evaluation").into());
    }
    if tools {
        let candidate = Skill::sequence(["lookup"]).unwrap();
        let guided = experiment
            .benchmark()
            .run(Some(&candidate), |_| {
                LlmService::from_provider(provider.clone())
            })
            .await?;
        println!(
            "guided_passed={} baseline_calls={} guided_calls={} guided_tokens={} usage_complete={} improves={}",
            guided.passed(),
            report.costs()[2],
            guided.costs()[2],
            guided.costs()[1],
            guided.has_complete_usage(),
            guided.improves(&report)
        );
        if guided.samples.iter().any(|m| !m.finished) {
            return Err(io::Error::other("incomplete candidate evaluation").into());
        }
    }
    Ok(())
}
