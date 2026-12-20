//! 使用合成任务演示脱敏采集、固定分组和独立验收数据导出。只写入新目录。
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use xihe_ecs_agent::*;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .ok_or("expected new corpus directory")?,
    );
    fs::create_dir(&path)?;
    let corpus = Arc::new(Mutex::new(Corpus::default()));
    let verify = Arc::new(Mutex::new(String::new()));
    let check = verify.clone();
    let sys = LearningSystem::new()
        .with_evaluator(move |_, _, answer| {
            Some(if answer == check.lock().unwrap().as_str() {
                Feedback::Accepted
            } else {
                Feedback::Rejected
            })
        })
        .with_training_corpus(corpus.clone(), |_, q, a| {
            q.starts_with("sample ")
                .then(|| (q.to_owned(), a.to_owned()))
        });
    let mut b = AgentRuntime::configure(
        LlmService::from_provider(MockProvider::echo("unused")),
        ToolRegistry::new(),
    );
    let id = b.register(
        ReactAgent::new("classifier", ""),
        Learning::new(),
        WorkerProfile::default(),
    )?;
    let mut rt = b.learning(sys).build().await?;
    for n in 1..=160 {
        let (color, answer) = if n % 2 == 0 {
            ("red", "R")
        } else {
            ("blue", "B")
        };
        let q = format!("sample {n} color {color}");
        if Corpus::partition(&q) == Partition::Holdout {
            corpus.lock().unwrap().add_reviewed(&q, answer)?;
            continue;
        }
        *verify.lock().unwrap() = answer.into();
        rt.app_mut()
            .insert_resource(LlmService::from_provider(MockProvider::text(answer)));
        rt.submit(id, &q)?;
        rt.run(4).await?;
    }
    let data = corpus.lock().unwrap();
    let train = data.export_training(fs::File::create_new(path.join("train.jsonl"))?)?;
    let test = data.export_holdout(fs::File::create_new(path.join("holdout.jsonl"))?)?;
    assert_eq!(train + test, 160);
    println!("train={train} holdout={test}");
    Ok(())
}
