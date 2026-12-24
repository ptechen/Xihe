//! 受限的训练指令。模型只可选已发现的适配层及有限的优化步骤。
//! 设备、文件、样本和发布决策留在宿主中。不会把模型文本传给解释器。
use crate::agent_llm::{
    ChatClient, FinishReason, GenerationParams, GenerationRequest, RetryPolicy,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Copy, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Target {
    Qv,
    Qkvo,
    Fused,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Adapter {
    target: Target,
    rank: u8,
}

/// 在本机检查权重结构后产生的有限元数据。拒绝样本正文、目录和自定义指令。
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TrainingSpec {
    family: String,
    glimmer: bool,
    mps: bool,
    layers: u32,
    width: u32,
    context: u32,
    fresh: u64,
    holdout: u64,
    targets: Vec<Target>,
    max_rank: u8,
    parent: Option<Adapter>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Instruction {
    Lora { target: Target, rank: u8 },
    Probe {},
    Fit { rate_ppm: u16 },
    Evaluate {},
}

/// 由 Rust 校验后生成的执行参数。固定执行顺序为挂载适配器、合成样本探测、训练和独立评测。
/// 每个学习率对应一个完整的训练轮次，单位是百万分之一。
#[derive(Debug, Serialize)]
pub struct TrainingProgram {
    target: Target,
    rank: u8,
    rates_ppm: Vec<u16>,
}

impl TrainingSpec {
    fn validate(&self) -> Result<(), &'static str> {
        if self.family.is_empty()
            || self.family.len() > 64
            || !self
                .family
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
            || self.width == 0
            || self.layers == 0
            || self.context == 0
            || self.targets.is_empty()
            || self.targets.len() > 3
            || self.max_rank < 2
            || self.max_rank > 16
            || self.fresh < 100
            || self.holdout < 20
            || (self.glimmer && (self.targets != [Target::Qv] || self.max_rank > 8))
        {
            return Err("不支持的模型结构或训练条件不足");
        }
        if let Some(parent) = &self.parent {
            self.check_adapter(parent.target, parent.rank)?;
        }
        Ok(())
    }

    fn check_adapter(&self, target: Target, rank: u8) -> Result<(), &'static str> {
        if !self.targets.contains(&target)
            || !matches!(rank, 2 | 4 | 8 | 16)
            || rank > self.max_rank
            || u32::from(rank) > self.width
            || self
                .parent
                .as_ref()
                .is_some_and(|p| p.rank != rank || p.target != target)
        {
            return Err("训练层或秩与本机模型、已发布适配器不兼容");
        }
        Ok(())
    }

    /// 将完整指令序列编译成固定操作，未知字段、多余步骤和非整数参数一律拒绝。
    pub fn compile(&self, code: &str) -> Result<TrainingProgram, &'static str> {
        self.validate()?;
        if code.len() > 2048 {
            return Err("训练指令过长");
        }
        let ops: Vec<Instruction> =
            serde_json::from_str(code).map_err(|_| "训练 Agent 未返回合法指令")?;
        let [
            Instruction::Lora { target, rank },
            Instruction::Probe {},
            steps @ ..,
            Instruction::Evaluate {},
        ] = ops.as_slice()
        else {
            return Err("训练指令必须依次包含适配、试跑、训练和评测");
        };
        self.check_adapter(*target, *rank)?;
        if !(1..=3).contains(&steps.len()) {
            return Err("仅允许 1 至 3 轮训练");
        }
        let mut rates_ppm = Vec::new();
        for op in steps {
            let Instruction::Fit { rate_ppm } = op else {
                return Err("不允许的训练步骤");
            };
            if !(10..=2000).contains(rate_ppm) {
                return Err("学习率超出允许范围");
            }
            rates_ppm.push(*rate_ppm);
        }
        Ok(TrainingProgram {
            target: *target,
            rank: *rank,
            rates_ppm,
        })
    }

    fn request(&self) -> Result<GenerationRequest, &'static str> {
        self.validate()?;
        let prompt = r#"你是 Xihe 训练 Agent。只返回一个紧凑的 JSON 指令数组，无注释、Markdown 或其他文字。
任务是对已审核问答做文本 LoRA 微调，基础权重和视觉层冻结。根据结构、设备和样本量选择适配层、秩和各轮学习率。
严格按顺序输出 lora、probe、1 至 3 个 fit、evaluate。每个 fit 训练一轮，rate_ppm 是 10 到 2000 的整数，1000 表示 0.001。
target 只能从 targets 选择，qv 表示查询和值，qkvo 表示全部四个注意力投影，fused 表示融合的 QKV。rank 只能取 2、4、8、16，不能超过 max_rank。parent 非空时必须沿用其 target 和 rank。小样本优先一轮。
格式示例 [{"op":"lora","target":"qv","rank":8},{"op":"probe"},{"op":"fit","rate_ppm":1000},{"op":"evaluate"}]"#;
        Ok(GenerationRequest::new("")
            .with_system(prompt)
            .with_user(serde_json::to_string(self).map_err(|_| "模型结构编码失败")?)
            .with_params(GenerationParams::deterministic().with_max_output_tokens(384)))
    }
}

/// 仅在宿主明确请求训练后，调用一个独立、无工具、无历史的模型会话。
#[async_trait::async_trait]
pub trait TrainingAgent {
    /// 一次生成和校验。失败时不启动训练，不静默换用其他参数。
    async fn generate_program(&self, spec: &TrainingSpec) -> Result<TrainingProgram, &'static str>;
}

#[async_trait::async_trait]
impl TrainingAgent for ChatClient {
    async fn generate_program(&self, spec: &TrainingSpec) -> Result<TrainingProgram, &'static str> {
        let request = spec.request()?;
        let reply = self
            .clone()
            .with_policy(RetryPolicy::none())
            .generate(&request)
            .await
            .map_err(|_| "训练 Agent 无法生成指令，请检查本机模型服务")?;
        if !reply.tool_calls.is_empty()
            || !matches!(reply.finish_reason, None | Some(FinishReason::Stop))
        {
            return Err("训练 Agent 返回了工具调用或不完整指令");
        }
        spec.compile(&reply.content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MockProvider, Reply};
    use serde_json::{Value, json};

    fn metadata() -> Value {
        json!({"family":"llama","glimmer":false,"mps":false,"layers":2,"width":32,"context":512,
            "fresh":120,"holdout":25,"targets":["qv","qkvo"],"max_rank":16,"parent":null})
    }
    fn program() -> Value {
        json!([{"op":"lora","target":"qkvo","rank":4},{"op":"probe"},{"op":"fit","rate_ppm":300},
            {"op":"fit","rate_ppm":100},{"op":"evaluate"}])
    }

    #[tokio::test]
    async fn only_bounded_metadata_goes_to_the_agent() {
        let model = MockProvider::text(program().to_string());
        let client = ChatClient::from_provider(model.clone());
        let spec = serde_json::from_value(metadata()).unwrap();
        let compiled = client.generate_program(&spec).await.unwrap();
        assert_eq!(
            serde_json::to_value(compiled).unwrap(),
            json!({"rank":4,"target":"qkvo","rates_ppm":[300,100]})
        );
        let request = &model.requests()[0];
        assert!(request.tools.is_empty());
        assert_eq!(request.messages.len(), 2);
        assert_eq!(
            serde_json::from_str::<Value>(&request.messages[1].content).unwrap(),
            metadata()
        );
        let mut invalid = metadata();
        invalid["fresh"] = json!(99);
        assert!(
            client
                .generate_program(&serde_json::from_value(invalid).unwrap())
                .await
                .is_err()
        );
        assert_eq!(model.call_count(), 1);
        let model = MockProvider::with_script([Reply::tool("shell", json!({}))]);
        assert!(
            ChatClient::from_provider(model)
                .generate_program(&spec)
                .await
                .is_err()
        );
    }

    #[test]
    fn fused_attention_requires_matching_projection_and_parent_rank() {
        let mut model = metadata();
        model["family"] = json!("gpt_neox");
        model["targets"] = json!(["fused"]);
        model["parent"] = json!({"target":"fused","rank":4});
        let spec: TrainingSpec = serde_json::from_value(model).unwrap();
        let mut code = program();
        assert!(spec.compile(&code.to_string()).is_err());
        code[0]["target"] = json!("fused");
        assert!(spec.compile(&code.to_string()).is_ok());
        code[0]["rank"] = json!(8);
        assert!(spec.compile(&code.to_string()).is_err());
    }

    #[test]
    fn rejects_unsafe_or_incompatible_programs() {
        let spec: TrainingSpec = serde_json::from_value(metadata()).unwrap();
        for (index, bad) in [
            (0, json!({"op":"lora","rank":32,"target":"qv"})),
            (0, json!({"op":"lora","rank":8,"target":"fused"})),
            (1, json!({"op":"probe","file":"other"})),
            (1, json!({"op":"shell"})),
            (2, json!({"op":"fit","rate_ppm":2001})),
            (2, json!({"op":"fit","rate_ppm":0.5})),
            (4, json!({"op":"publish"})),
        ] {
            let mut code = program();
            code[index] = bad;
            assert!(spec.compile(&code.to_string()).is_err());
        }
        for raw in ["import os", "[]", "{}", &" ".repeat(2049)] {
            assert!(spec.compile(raw).is_err());
        }
        let mut too_many = program();
        for _ in 0..2 {
            too_many
                .as_array_mut()
                .unwrap()
                .insert(2, json!({"op":"fit","rate_ppm":100}));
        }
        assert!(spec.compile(&too_many.to_string()).is_err());
        let mut active = metadata();
        active["parent"] = json!({"target":"qv","rank":8});
        let active: TrainingSpec = serde_json::from_value(active).unwrap();
        assert!(active.compile(&program().to_string()).is_err());
        let mut glimmer = metadata();
        glimmer["glimmer"] = json!(true);
        glimmer["targets"] = json!(["qv"]);
        glimmer["max_rank"] = json!(8);
        let spec: TrainingSpec = serde_json::from_value(glimmer).unwrap();
        assert!(spec.compile(&program().to_string()).is_err());
        let mut code = program();
        code[0] = json!({"op":"lora","rank":8,"target":"qv"});
        assert!(spec.compile(&code.to_string()).is_ok());
    }
}
