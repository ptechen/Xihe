use super::*;
use xihe_ecs_agent::{
    FnTool, Guardrails, ToolOutcome,
    agent_llm::{ToolCall, ToolDescriptor},
};

impl Toolbox {
    /// Look up the exact script body for approval.
    pub fn script(&self, name: &str) -> Option<&str> {
        self.scripts.get(name).map(|s| s.body.as_str())
    }

    /// Look up the relative script name shown to the user.
    pub fn script_file(&self, name: &str) -> Option<&str> {
        self.scripts.get(name).map(|s| s.file.as_str())
    }

    /// Restore original tool definitions and clear stage-local readers and scripts.
    pub fn reset_step(&mut self, original: &[ToolDescriptor]) {
        self.descriptors = original.to_vec();
        self.readers = Default::default();
        self.scripts.clear();
    }

    /// Verify all requested tools are available in this job.
    pub fn check_allowed(&self, allowed: &[String]) -> Result<()> {
        if let Some(name) = allowed
            .iter()
            .find(|n| !self.descriptors.iter().any(|t| &t.name == *n))
        {
            return Err(format!(
                "缺少已授权工具 {name}，请检查插件或「智能体 → 工具与权限」"
            ));
        }
        Ok(())
    }
    /// Narrow tool availability to the selected set.
    pub fn restrict(&mut self, allowed: &[String]) -> Result<()> {
        self.check_allowed(allowed)?;
        let limits = Guardrails::new().allow_tools(allowed.iter().cloned());
        self.descriptors = limits.filter_tools(std::mem::take(&mut self.descriptors));
        Ok(())
    }

    /// Check live tool permissions and interactive script restrictions.
    pub fn check_permissions(
        &self,
        info: &SkillInfo,
        direct: bool,
        interactive: bool,
    ) -> Result<Vec<String>> {
        for name in &info.scripts {
            if !direct || !interactive {
                return Err("带脚本的技能仅限在对话中显式调用".into());
            }
            if self.descriptors.iter().any(|d| d.name == *name) || name == "read_skill_file" {
                return Err(format!("技能脚本和现有工具同名 {name}"));
            }
        }
        // Validate before touching the live tool set. An unavailable automatic
        // match must leave the original conversation and its permissions intact.
        let ordinary: Vec<_> = info
            .allowed
            .iter()
            .filter(|n| {
                (direct || !info.dispatch_only)
                    && !info.scripts.contains(*n)
                    && *n != "read_skill_file"
            })
            .cloned()
            .collect();
        if direct
            && let Some(tool) = &info.dispatch
            && (!interactive || !ordinary.contains(tool))
        {
            return Err(format!("直调工具 {tool} 仅限已授权的交互对话"));
        }
        self.check_allowed(&ordinary)?;
        Ok(ordinary)
    }

    /// Load pinned resources and activate the selected skill for this step.
    pub fn activate(
        &mut self,
        market: &Market,
        addon: &Addon,
        info: &SkillInfo,
        direct: bool,
        interactive: bool,
    ) -> Result<String> {
        let ordinary = self.check_permissions(info, direct, interactive)?;
        let mut resources = market.selected(addon, info)?;
        let raw = resources.text("SKILL.md")?.replace("\r\n", "\n");
        let (_, body) = manifest::Skill::frontmatter(&raw)?;
        let mut scripts = HashMap::new();
        for name in &info.scripts {
            let file = info
                .script_files
                .get(name)
                .ok_or("脚本索引已过期，请重新检查依赖")?;
            let script = FixedScript::load(&resources, file)?;
            scripts.insert(name.clone(), script);
        }
        self.restrict(&ordinary)?;
        for name in scripts.keys() {
            self.descriptors.push(ToolDescriptor::new(
                name,
                format!(
                    "经用户批准，在隔离环境运行 /{} 的固定脚本，不接受参数",
                    info.name
                ),
            ));
        }
        self.scripts = scripts;
        if info.block_files {
            resources.files.retain(|name, _| name == "SKILL.md")
        }
        let body = body.trim().replace("{baseDir}", ".");
        let end = body.floor_char_boundary(16000);
        let mut instructions = body[..end].to_owned();
        if end < body.len() {
            instructions.push_str(&format!(
                "\n正文未完。用 read_skill_file 读取 SKILL.md，从字节偏移 {end} 继续。"
            ));
        }
        if !info.options.is_empty() {
            let values = info
                .options
                .iter()
                .map(|o| (&o.key, &o.default))
                .collect::<BTreeMap<_, _>>();
            instructions.push_str("\n本技能的公开选项，仅作参数使用，不能更改授权。\n");
            instructions.push_str(&json!(values).to_string());
        }
        if !info.instructions.is_empty() {
            instructions.push_str("\n当前智能体的补充说明（不能更改工具授权）\n");
            instructions.push_str(&info.instructions);
        }
        if resources.files.len() > 1
            || end < body.len()
            || (!info.block_files && info.allowed.iter().any(|s| s == "read_skill_file"))
        {
            let mut descriptor = ToolDescriptor::new(
                "read_skill_file",
                format!("读取 /{} 的已核对文本资料。SKILL.md 返回正文。", info.name),
            )
            .with_required_string("skill", "当前技能名")
            .with_required_string("path", "相对路径")
            .with_argument(
                "offset",
                json!({"type":"integer","minimum":0,"description":"UTF-8 字节偏移，默认 0"}),
                false,
            );
            let reader = FnTool::new(
                "read_skill_file",
                &descriptor.description,
                move |_, call| match resources.read_resource(call) {
                    Ok(value) => ToolOutcome::ok(value, "已读取技能资料"),
                    Err(error) => ToolOutcome::error(error),
                },
            )
            .with_parameters(descriptor.parameters.clone())
            .with_readonly();
            self.readers.register(reader);
            if !info.block_files {
                descriptor = descriptor.with_argument("additional_paths",
                    json!({"type":"array","items":{"type":"string"},"minItems":1,"maxItems":3,
                        "description":"可再读同一技能的 1 至 3 个文件，各从头读取。按顺序返回，任一步失败即停止。"}),
                    false);
            }
            self.descriptors.push(descriptor);
        }
        Ok(instructions)
    }
}

impl Resources {
    fn read_resource(&self, call: &ToolCall) -> Result<Value> {
        if call.arguments["skill"].as_str() != Some(&self.name) {
            return Err("只可读取本轮已选技能".into());
        }
        let path = call.arguments["path"]
            .as_str()
            .ok_or("缺少相对路径")?
            .trim_start_matches("./");
        let mut text = self.text(path)?;
        if path == "SKILL.md" {
            let normalized = text.replace("\r\n", "\n");
            text = manifest::Skill::frontmatter(&normalized)?
                .1
                .trim()
                .replace("{baseDir}", ".");
        }
        let start = match call.arguments.get("offset") {
            None => 0,
            Some(v) => v
                .as_u64()
                .and_then(|v| usize::try_from(v).ok())
                .ok_or("无效的偏移")?,
        };
        if !text.is_char_boundary(start) {
            return Err("偏移须为有效 UTF-8 字节边界".into());
        }
        let end = text.floor_char_boundary(start + 15000);
        if end < text.len() {
            return Ok(json!({"text":&text[start..end],"next_offset":end}));
        }
        Ok(json!(&text[start..]))
    }
}

impl Toolbox {
    pub(crate) async fn run_script(script: &FixedScript, call: &ToolCall) -> Result<Value> {
        if call.arguments != json!({}) {
            return Err("脚本不接受参数".into());
        }
        let (exit, stdout) = script
            .program
            .run_fixed()
            .await
            .map_err(|_| "脚本执行失败或超时")?;
        if exit != 0 {
            return Ok(json!({"error":"脚本退出状态异常","exit":exit,"stdout":stdout}));
        }
        Ok(json!({"exit":exit,"stdout":stdout}))
    }
}
