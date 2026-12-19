//! 无宿主调用的整数栈虚拟机。模型只提交字节码，验收输入由宿主持有。
use crate::{
    LlmService, Tool, ToolContext, ToolOutcome,
    agent_llm::{ChatMessage, FinishReason, ToolCall, ToolDescriptor},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Op {
    Input,
    Const(i64),
    Dup,
    Drop,
    Swap,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Jump(usize),
    Zero(usize),
    Return,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Program {
    revision: u64,
    code: Vec<Op>,
}

impl Program {
    fn run(&self, x: i64) -> Option<i64> {
        let mut stack = Vec::<i64>::new();
        let mut pc = 0;
        for _ in 0..4096 {
            if stack.len() > 64 {
                return None;
            }
            let op = self.code.get(pc)?;
            pc += 1;
            match op {
                Op::Input => stack.push(x),
                Op::Const(n) => stack.push(*n),
                Op::Dup => stack.push(*stack.last()?),
                Op::Drop => {
                    stack.pop()?;
                }
                Op::Swap => {
                    let b = stack.pop()?;
                    let a = stack.pop()?;
                    stack.extend([b, a]);
                }
                Op::Jump(to) => pc = *to,
                Op::Zero(to) => {
                    if stack.pop()? == 0 {
                        pc = *to
                    }
                }
                Op::Return => return if stack.len() == 1 { stack.pop() } else { None },
                _ => {
                    let b = stack.pop()?;
                    let a = stack.pop()?;
                    stack.push(match op {
                        Op::Add => a.checked_add(b)?,
                        Op::Sub => a.checked_sub(b)?,
                        Op::Mul => a.checked_mul(b)?,
                        Op::Div => a.checked_div(b)?,
                        Op::Rem => a.checked_rem(b)?,
                        _ => return None,
                    });
                }
            }
        }
        None
    }
}

/// 一个可注册的只读技能。每次运行均在独立栈上执行，无文件、网络、时钟或工具接口。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProgramSkill {
    name: String,
    next: u64,
    versions: std::collections::VecDeque<Program>,
}
impl ProgramSkill {
    /// 由宿主分配工具名，模型不能更改名称。
    pub fn new(name: &str) -> Option<Self> {
        super::valid_name(name).then(|| Self {
            name: name.into(),
            next: 0,
            versions: Default::default(),
        })
    }
    /// 编译并按独立测试集验收。保留最近八个版本，失败时不改变线上行为。
    pub fn install(&mut self, source: &str, tests: &[(i64, i64)]) -> Option<u64> {
        if source.len() > 8192 || tests.is_empty() {
            return None;
        }
        let code: Vec<Op> = serde_json::from_str(source).ok()?;
        if code.is_empty()
            || code.len() > 256
            || code
                .iter()
                .any(|op| matches!(op,Op::Jump(n)|Op::Zero(n) if *n>=code.len()))
            || self.versions.back().is_some_and(|p| p.code == code)
        {
            return None;
        }
        let program = Program {
            revision: self.next.checked_add(1)?,
            code,
        };
        if tests.iter().any(|&(x, y)| program.run(x) != Some(y)) {
            return None;
        }
        self.next = program.revision;
        self.versions.push_back(program);
        if self.versions.len() > 8 {
            self.versions.pop_front();
        }
        Some(self.next)
    }
    /// 将需求和上个版本交给模型。测试集留在本地，尝试次数由宿主指定。
    pub async fn evolve(
        &mut self,
        model: &LlmService,
        task: &str,
        tests: &[(i64, i64)],
        attempts: usize,
    ) -> Option<u64> {
        if tests.is_empty() || task.trim().is_empty() {
            return None;
        }
        let mut last = self
            .versions
            .back()
            .map(|p| serde_json::to_string(&p.code).unwrap());
        for _ in 0..attempts {
            let prompt = serde_json::json!({"specification":task,"previous":last});
            let reply=tokio::time::timeout(std::time::Duration::from_secs(30),model.client().complete(vec![
                ChatMessage::system(r#"Write a JSON array for an i64 stack machine. Use strings input, dup, drop, swap, add, sub, mul, div, rem, return, or objects {"const":integer}, {"jump":index}, {"zero":index} (pop, branch if zero). Zero-based indices. Return one integer. Limit 256 instructions and 4096 executed steps. Improve the previous program. Return only JSON."#),
                ChatMessage::user(prompt.to_string())])).await.ok()?.ok()?;
            if !reply.tool_calls.is_empty()
                || reply.content.len() > 8192
                || !matches!(reply.finish_reason, None | Some(FinishReason::Stop))
            {
                continue;
            }
            if let Some(v) = self.install(&reply.content, tests) {
                return Some(v);
            }
            last = Some(reply.content);
        }
        None
    }
    /// 回退一个版本。修订号永不复用。
    pub fn rollback(&mut self) -> bool {
        if self.versions.len() < 2 {
            return false;
        }
        self.versions.pop_back();
        true
    }
    /// 当前已验收版本。
    pub fn revision(&self) -> Option<u64> {
        self.versions.back().map(|p| p.revision)
    }
    /// 执行当前版本。超步数、栈越界、除零、整数溢出均拒绝结果。
    pub fn evaluate(&self, input: i64) -> Option<i64> {
        self.versions.back()?.run(input)
    }
}
#[async_trait::async_trait]
impl Tool for ProgramSkill {
    fn descriptor(&self) -> ToolDescriptor {
        ToolDescriptor::new(&self.name, "Apply a verified integer program")
            .with_required_string("input", "Signed decimal integer")
    }
    fn readonly(&self) -> bool {
        true
    }
    async fn run(&self, _: &ToolContext, call: &ToolCall) -> ToolOutcome {
        match call
            .string_argument("input")
            .and_then(|s| s.parse().ok())
            .and_then(|x| self.evaluate(x))
        {
            Some(y) => ToolOutcome::ok(serde_json::json!({"value":y}), y.to_string()),
            None => ToolOutcome::error("integer program did not produce a result"),
        }
    }
}
#[tokio::test]
async fn program_evolves_only_after_passing_and_fails_closed() {
    use crate::agent_llm::{MockProvider, Reply};
    let m = LlmService::from_provider(MockProvider::with_script([
        Reply::text(r#"[{"jump":0}]"#),
        Reply::text(r#"["input","dup","mul","return"]"#),
    ]));
    let mut s = ProgramSkill::new("square").unwrap();
    assert_eq!(
        s.evolve(&m, "square", &[(0, 0), (-4, 16)], 2).await,
        Some(1)
    );
    assert_eq!(s.evaluate(i64::MAX), None);
    assert_eq!(
        s.install(r#"["input",{"const":0},"div","return"]"#, &[(1, 1)]),
        None
    );
    assert_eq!(
        s.install(r#"["input","input","mul","return"]"#, &[(3, 9)]),
        Some(2)
    );
    assert!(s.rollback());
    assert_eq!(s.revision(), Some(1));
    assert_eq!(s.evaluate(5), Some(25));
}
