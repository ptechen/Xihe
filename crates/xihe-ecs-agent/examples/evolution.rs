//! 使用同一个离线提供方对比无提示和有提示两种策略。验收样本不参与技能发现。
use serde_json::json;
use xihe::{
    agent_llm::{
        GenerationRequest, GenerationResponse, LlmError, Provider, Role, ToolCall, ToolDescriptor,
    },
    *,
};

struct Warehouse;

#[async_trait::async_trait]
impl Provider for Warehouse {
    fn id(&self) -> &str {
        "warehouse"
    }
    fn default_model(&self) -> &str {
        "offline"
    }
    async fn generate(&self, request: &GenerationRequest) -> Result<GenerationResponse, LlmError> {
        let key = request.last_user().unwrap_or_default();
        if let Some(last) = request.messages.last().filter(|m| m.role == Role::Tool) {
            let answer = last
                .content
                .split_once(" = ")
                .map_or(last.content.as_str(), |(_, value)| value);
            return Ok(GenerationResponse::text(answer).with_model(self.default_model()));
        }
        let guided = request
            .system_prompt()
            .is_some_and(|prompt| prompt.contains("lookup"));
        if !guided && !matches!(key, "red" | "blue") {
            return Ok(GenerationResponse::text("unknown").with_model(self.default_model()));
        }
        Ok(GenerationResponse::text("")
            .with_model(self.default_model())
            .with_tool_calls(vec![ToolCall::new("slot", "lookup", json!({"term":key}))]))
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut app = App::new();
    let mut tools = ToolRegistry::new();
    let lookup = LookupTool::new([("red", "A"), ("blue", "B")]);
    let descriptor: ToolDescriptor = lookup.descriptor();
    tools.register(lookup);
    app.insert_resource(tools)
        .insert_resource(LlmService::from_provider(Warehouse));
    app.add(ReactPlugin::new(4)).await?;
    app.add(LearningSystem::new()).await?;
    let entity = app.world_mut().spawn_with((
        ReactAgent::new("warehouse", "Find slot."),
        Learning::new().with_layers(8, 50).require_benchmark(),
    ));
    let suite = Benchmark::new(
        "Find slot.",
        [("green", "C"), ("white", "D")]
            .into_iter()
            .map(|(key, slot)| {
                Case::exact(key, key, slot)
                    .fixture(descriptor.clone(), vec![(json!({"term":key}), slot.into())])
            })
            .collect(),
    )?;
    let system = EvolutionSystem::new(entity, suite, |_| LlmService::from_provider(Warehouse))
        .on_report(|reports, promoted| {
            for r in reports {
                println!(
                    "流程 {:?}，验收通过 {}/{}",
                    r.strategy,
                    r.passed(),
                    r.samples.len()
                );
            }
            println!("启用候选 = {promoted}");
        });
    app.add_system(SystemSpec::new("evolve", system));
    for (question, expected) in [("red", "A"), ("blue", "B")] {
        let agent = app.world_mut().get_mut::<ReactAgent>(entity).unwrap();
        agent.conversation_mut().clear();
        agent.push_question(question);
        app.run(4).await?;
        let pass = app.world().get::<ReactAgent>(entity).unwrap().answer() == Some(expected);
        let learning = app.world_mut().get_mut::<Learning>(entity).unwrap();
        let key = learning.experiences().back().unwrap().key();
        assert!(learning.feedback(
            key,
            if pass {
                Feedback::Accepted
            } else {
                Feedback::Rejected
            }
        ));
        app.run(1).await?;
    }
    let memory = app.world().get::<Learning>(entity).unwrap();
    assert_eq!(
        memory.evolution().active().unwrap().skill.tools(),
        ["lookup"]
    );
    Ok(())
}
