use super::*;
use xihe_ecs_agent::{
    agent_llm::ToolCall,
    agent_skill::workflow::{
        Argument, Route, SkillStep, SkillWorkflow, WorkflowHistory, WorkflowRun,
    },
};

impl Toolbox {
    /// Compile only the pinned skill reader. Descriptions from a plugin or
    /// an MCP server cannot declare a tool eligible for this path.
    pub(crate) fn read_plan(&self, call: &ToolCall) -> Result<(WorkflowRun, usize)> {
        let name = "read_skill_file";
        if call.name != name
            || !self.readers.is_readonly(name)
            || !self.descriptors.iter().any(|d| {
                d.name == name && d.parameters["properties"]["additional_paths"].is_object()
            })
            || call.raw_arguments.as_ref().is_some_and(|raw| {
                serde_json::from_str::<Value>(raw).ok().as_ref() != Some(&call.arguments)
            })
        {
            return Err("本步未授权批量读取".into());
        }
        let args = call.arguments.as_object().ok_or("缺少读取参数")?;
        let mut first = args.clone();
        let others = first.remove("additional_paths").ok_or("缺少文件列表")?;
        let paths = others
            .as_array()
            .filter(|paths| (1..=3).contains(&paths.len()))
            .ok_or("仅可追加 1 至 3 个文件")?;
        let count = paths.len() + 1;
        let mut steps = Vec::with_capacity(count);
        let mut seen = HashSet::new();
        for i in 0..count {
            let route = if i + 1 == count {
                Route::Passed
            } else {
                Route::Step(i + 1)
            };
            let mut step = SkillStep::new(name, route);
            let mut args = first.clone();
            if i > 0 {
                args.remove("offset");
                args.insert("path".into(), paths[i - 1].clone());
            }
            let path = args
                .get("path")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= 1024)
                .ok_or("无效的文件路径")?;
            if !seen.insert(path.trim_start_matches("./").to_owned()) {
                return Err("批量读取不允许重复路径".into());
            }
            step.arguments = args
                .into_iter()
                .map(|(k, v)| (k, Argument::Literal(v)))
                .collect();
            steps.push(step);
        }
        let mut history = WorkflowHistory::default();
        history.publish(SkillWorkflow::new(steps).ok_or("无法创建只读流程")?, 1);
        let run = history
            .start("read", &Value::Null, &self.readers)
            .ok_or("批量读取参数不符合工具定义")?;
        Ok((run, count))
    }
}
