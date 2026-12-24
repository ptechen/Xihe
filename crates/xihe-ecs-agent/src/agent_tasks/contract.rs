//! 根据宿主给出的目标状态生成验收检查。不会把答案或期望值交给模型。
use super::*;
use serde_json::Value;

/// 可序列化的目标状态。文件目标自动附带完整变化范围检查。
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Target {
    /// 纯文本答案，忽略首尾空白。
    pub answer: Option<String>,
    /// 数值与允许的绝对误差。
    pub number: Option<[f64; 2]>,
    /// 结果文件的目标内容。
    pub files: BTreeMap<String, String>,
    /// 目标 JSON 字段（回答中的 JSON Pointer）。
    pub fields: BTreeMap<String, Value>,
    /// 由宿主注册的命令及预期退出码。
    pub exits: BTreeMap<String, i32>,
    /// 额外必选断言。
    pub required: Vec<Rule>,
    /// 对同一项判断的独立验收器。每个验收器均可弃权。
    pub voters: Vec<Rule>,
    /// 通过所需票数，默认严格多数。
    pub quorum: Option<usize>,
}

/// 独立生成和复用检查，不要求为每种业务实现回调。
pub trait CompileChecks {
    /// 任务执行前拒绝空目标、未知文件及无效门槛。
    fn compile(&self, task: &TaskSpec) -> io::Result<Checks>;
}

/// 所有必要条件和多数意见的组合。
pub struct Checks {
    required: Vec<Rule>,
    voters: Vec<Rule>,
    quorum: usize,
}

/// 仅返回逐项结论，不暴露期望值。
#[derive(Debug, Serialize)]
pub struct Assessment {
    /// 汇总结论。
    pub verdict: Verdict,
    /// 任何一项明确失败即否决。
    pub required: Vec<Verdict>,
    /// 弃权不计入正负票。
    pub votes: Vec<Verdict>,
}

impl Rule {
    fn validate_files(&self, task: &TaskSpec) -> io::Result<()> {
        match self {
            Self::All { checks } | Self::Any { checks } => {
                checks.iter().try_for_each(|r| r.validate_files(task))
            }
            Self::File { path, .. }
            | Self::Json {
                file: Some(path), ..
            } if !task.files.contains_key(path) && !task.writable.contains(path) => {
                Err(invalid(&format!("unknown acceptance file: {path}")))
            }
            Self::Changed { paths } => {
                if let Some(path) = paths.difference(&task.writable).next() {
                    return Err(invalid(&format!("unwritable change target: {path}")));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

impl CompileChecks for Target {
    fn compile(&self, task: &TaskSpec) -> io::Result<Checks> {
        task.validate()?;
        let mut required = self.required.clone();
        if let Some(expected) = &self.answer {
            required.push(Rule::Text {
                expected: expected.clone(),
                trim: true,
            });
        }
        if let Some([expected, tolerance]) = self.number {
            required.push(Rule::Number {
                expected,
                tolerance,
            });
        }
        if !self.files.is_empty() {
            let mut paths = BTreeSet::new();
            for (path, expected) in &self.files {
                if task.files.get(path) != Some(expected) {
                    if !task.writable.contains(path) {
                        return Err(invalid("unwritable target file"));
                    }
                    paths.insert(path.clone());
                }
                required.push(Rule::File {
                    path: path.clone(),
                    expected: expected.clone(),
                });
            }
            required.push(Rule::Changed { paths });
        }
        for (pointer, expected) in &self.fields {
            required.push(Rule::Json {
                file: None,
                pointer: pointer.clone(),
                expected: expected.clone(),
            });
        }
        for (tool, exit) in &self.exits {
            if !task.tools.contains(tool) {
                return Err(invalid("missing command"));
            }
            required.push(Rule::Receipt {
                tool: tool.clone(),
                pointer: "/exit".into(),
                expected: (*exit).into(),
            });
        }
        let n = self.voters.len();
        let quorum = self.quorum.unwrap_or(if n == 0 { 0 } else { n / 2 + 1 });
        if (n == 0 && required.is_empty()) || quorum > n || (n > 0 && quorum <= n / 2) {
            return Err(invalid("empty target or invalid quorum"));
        }
        let mut distinct = BTreeSet::new();
        for r in required.iter().chain(&self.voters) {
            r.validate()?;
            r.validate_files(task)?;
        }
        for v in &self.voters {
            if !distinct.insert(serde_json::to_string(v)?) {
                return Err(invalid("duplicate voter"));
            }
        }
        Ok(Checks {
            required,
            voters: self.voters.clone(),
            quorum,
        })
    }
}
impl Checks {
    /// 未决必要条件或尚无多数的结果必须留给人工核实。
    pub fn assess(&self, answer: &str, e: &Evidence) -> io::Result<Assessment> {
        use Verdict::*;
        let evaluate = |r: &Rule| r.verify(answer, e);
        let required = self
            .required
            .iter()
            .map(evaluate)
            .collect::<io::Result<Vec<_>>>()?;
        let votes = self
            .voters
            .iter()
            .map(evaluate)
            .collect::<io::Result<Vec<_>>>()?;
        let count = |v| votes.iter().filter(|&&x| x == v).count();
        let verdict = if required.contains(&Fail) || (self.quorum > 0 && count(Fail) >= self.quorum)
        {
            Fail
        } else if required.contains(&Pending) || count(Pass) < self.quorum {
            Pending
        } else {
            Pass
        };
        Ok(Assessment {
            verdict,
            required,
            votes,
        })
    }
}
