//! 离线演示。脚本提供候选答案，宿主独立验收，输出实际发送给模型的策略变化。
use serde_json::json;
use xihe_ecs_agent::{LookupTool, MockProvider, Reply, prelude::*};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let slots = [("red", "A"), ("green", "B"), ("blue", "C")];
    let cases = ["red", "green", "blue", "red", "green", "blue"];
    let answers = ["A", "B", "C", "wrong", "wrong", "C"];
    let model =
        MockProvider::with_script(cases.into_iter().zip(answers).flat_map(|(key, answer)| {
            [
                Reply::tool("lookup", json!({"term":key})),
                Reply::text(answer),
            ]
        }));
    let mut tools = ToolRegistry::new();
    tools.register(LookupTool::new(slots));
    let mut app = App::new();
    app.insert_resource(tools)
        .insert_resource(LlmService::from_provider(model.clone()));
    app.add(ReactPlugin::new(4)).await?;
    app.add(LearningSystem::new()).await?;
    let id = app.world_mut().spawn_with((
        ReactAgent::new("warehouse", "Return only the slot ID."),
        Learning::new(),
    ));

    for (index, key) in cases.into_iter().enumerate() {
        let agent = app.world_mut().get_mut::<ReactAgent>(id).unwrap();
        // 每次都从空白对话开始，只有学习组件会跨任务传递提示。
        agent.conversation_mut().clear();
        agent.push_question(format!("Find the slot for {key}."));
        let first = model.call_count();
        app.run(4).await?;
        let answer = app.world().get::<ReactAgent>(id).unwrap().answer().unwrap();
        let expected = slots.iter().find(|(color, _)| *color == key).unwrap().1;
        let feedback = if answer == expected {
            Feedback::Accepted
        } else {
            Feedback::Rejected
        };
        let learning = app.world_mut().get_mut::<Learning>(id).unwrap();
        let last = learning.experiences().back().unwrap().key();
        assert!(learning.feedback(last, feedback));
        let state = learning.evolution();
        let suggested = model.requests()[first]
            .system_prompt()
            .unwrap()
            .contains("lookup");
        println!(
            "任务 {}  收到技能提示={}  验收={feedback:?}  候选={}  生效版本={:?}",
            index + 1,
            suggested,
            state.candidate().is_some(),
            state.active().map(|s| s.version)
        );
    }
    Ok(())
}
