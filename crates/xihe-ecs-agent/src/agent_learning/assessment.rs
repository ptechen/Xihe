use super::*;

/// 验收器在释放 ECS 视图后执行。返回 None 时，宿主可以稍后提交反馈。
pub type Evaluator = dyn Fn(Entity, &Experience, &str) -> Option<Feedback> + Send + Sync;

/// 宿主提供的独立验收器。在 ECS 视图外执行，不保存原始问题和回答。
pub trait AnswerVerifier: Send + Sync {
    /// 稳定的独立来源名，同一组中不可重复。
    fn name(&self) -> &str;
    /// 必选验收器拒绝时否决，弃权时不能通过。
    fn required(&self) -> bool {
        false
    }
    /// 只在能够独立判断时投票。无法判定或验收器不可用时返回 None。
    fn verify(
        &self,
        entity: Entity,
        sample: &Experience,
        question: &str,
        answer: &str,
    ) -> Option<bool>;
}

#[derive(Clone)]
pub(super) enum Assessment {
    Single(Arc<Evaluator>),
    Panel {
        checks: Vec<Arc<dyn AnswerVerifier>>,
        quorum: usize,
    },
}
pub(super) trait AssessAnswer {
    fn evaluate(
        &self,
        id: Entity,
        sample: &Experience,
        question: Option<&str>,
        answer: &str,
    ) -> Option<Feedback>;
}
impl AssessAnswer for Assessment {
    fn evaluate(
        &self,
        id: Entity,
        sample: &Experience,
        question: Option<&str>,
        answer: &str,
    ) -> Option<Feedback> {
        match self {
            Self::Single(check) => check(id, sample, answer),
            Self::Panel { checks, quorum } => {
                let question = question?;
                let (mut yes, mut no) = (0, 0);
                let mut required_passed = true;
                for check in checks {
                    match check.verify(id, sample, question, answer) {
                        Some(true) => yes += 1,
                        Some(false) if check.required() => return Some(Feedback::Rejected),
                        Some(false) => no += 1,
                        None if check.required() => required_passed = false,
                        None => {}
                    }
                }
                if no >= *quorum {
                    Some(Feedback::Rejected)
                } else if required_passed && yes >= *quorum {
                    Some(if sample.tool_errors == 0 && sample.spend.denied == 0 {
                        Feedback::Accepted
                    } else {
                        Feedback::Rejected
                    })
                } else {
                    None
                }
            }
        }
    }
}
