//! A chat owns one approval prompt, shared by its concurrent contributors.
//! Reusable permissions live only in memory. Never put arguments into history.
use super::*;
use sha2::{Digest, Sha256};
use std::{collections::HashSet, time::Duration};
use uuid::Uuid;
use xihe_ecs_agent::agent_llm::ToolCall;

#[derive(Clone, Default)]
pub(crate) struct ManualGrants(Arc<Mutex<HashSet<[u8; 32]>>>);

pub(super) enum Operation<'a> {
    File(&'a crate::workspace::FileApproval),
    Tool,
    Script,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Permit {
    Once,
    Remembered,
    Reused,
}

#[derive(Default)]
pub(super) struct Gate {
    queue: tokio::sync::Mutex<()>,
    pending: Mutex<Option<Pending>>,
}

struct Pending {
    request: ToolApproval,
    reply: oneshot::Sender<Choice>,
}

#[derive(Debug, PartialEq, Eq)]
enum Choice {
    Deny,
    Once,
    Remember,
}

impl Gate {
    pub(super) fn current(&self) -> Option<ToolApproval> {
        self.pending
            .lock()
            .unwrap()
            .as_ref()
            .filter(|p| !p.reply.is_closed())
            .map(|p| p.request.clone())
    }
}

impl Session {
    pub(crate) fn decide(&self, id: &str, allow: bool, remember: bool) -> Result<()> {
        let mut pending = self.gate.pending.lock().unwrap();
        let prompt = pending
            .as_ref()
            .filter(|p| p.request.id == id)
            .ok_or("审批已失效")?;
        let choice = match (allow, remember) {
            (false, _) => Choice::Deny,
            (true, false) => Choice::Once,
            (true, true) if prompt.request.remember_scope.is_some() => Choice::Remember,
            _ => return Err("本次操作只允许单次审批".into()),
        };
        pending
            .take()
            .unwrap()
            .reply
            .send(choice)
            .map_err(|_| "请求已结束".into())
    }
}

impl Job {
    // The room owns the grant set. Only the executable operation and its
    // authority belong here. A new payload or call ID is expected on reuse.
    fn approval_key(
        &self,
        operation: Operation<'_>,
        label: &str,
        call: &ToolCall,
    ) -> (ApprovalScope, [u8; 32]) {
        let (scope, action) = match operation {
            Operation::File(scope) => scope.clone(),
            Operation::Script => {
                let turn = self.progress.lock().unwrap();
                let skill = turn.skill_uses.last().map(|s| &s.version);
                (
                    ApprovalScope::Script,
                    json!([skill, label, call.name, call.arguments]),
                )
            }
            Operation::Tool => {
                let packages = self
                    .packages
                    .iter()
                    .map(|(p, config)| (&p.id, &p.digest, config))
                    .collect::<Vec<_>>();
                // Multi-action tools can expose distinct operations under
                // one name. Keep device requests bound to the selected node.
                let node = (call.name == "device_node").then(|| &call.arguments["node"]);
                (
                    ApprovalScope::Tool,
                    json!([
                        self.desk.connections,
                        packages,
                        label,
                        call.name,
                        call.arguments["action"],
                        node
                    ]),
                )
            }
        };
        (scope, self.grant_key(scope, action))
    }

    fn grant_key(&self, scope: ApprovalScope, action: Value) -> [u8; 32] {
        // The model ID is pinned to its endpoint and protocol. Changing a
        // display name, token budget or streaming preference isn't a new actor.
        let mut key = json!([self.agent.id, self.model.id, scope, action]);
        key.sort_all_objects();
        Sha256::digest(key.to_string()).into()
    }

    // Only a successful create produces this ID. An occupied name, a failed
    // attempt or a later agent with the same name must never inherit access.
    pub(super) fn remember_created_agent(&self, access: &FileTools, id: &str) {
        let Some(grants) = &self.manual else { return };
        let keys = [false, true].map(|profile| {
            let (scope, action) = access.agent_edit_scope(id, profile);
            self.grant_key(scope, action)
        });
        grants.0.lock().unwrap().extend(keys);
    }

    pub(super) async fn approve(
        &self,
        operation: Operation<'_>,
        label: &str,
        call: &ToolCall,
    ) -> std::result::Result<Permit, ToolState> {
        if matches!(self.mode, PermissionMode::Plan | PermissionMode::Auto) {
            return Err(ToolState::Refused);
        }
        self.await_approval(operation, label, call, Duration::from_secs(90))
            .await
    }

    async fn await_approval(
        &self,
        operation: Operation<'_>,
        label: &str,
        call: &ToolCall,
        timeout: Duration,
    ) -> std::result::Result<Permit, ToolState> {
        if !self.interactive && self.manual.is_none() {
            return Err(ToolState::Unavailable);
        }
        // Start the timeout only once this prompt is visible. Cancelling a
        // branch drops its receiver and releases the queue for the next peer.
        let _guard = self.gate.queue.lock().await;
        let key = self
            .manual
            .as_ref()
            .map(|_| self.approval_key(operation, label, call));
        if let (Some(grants), Some((_, key))) = (&self.manual, key)
            && grants.0.lock().unwrap().contains(&key)
        {
            return Ok(Permit::Reused);
        }
        let arguments = call.arguments.to_string();
        if arguments.len() > 32000 {
            return Err(ToolState::Refused);
        }
        let (tx, rx) = oneshot::channel();
        let name = if self.interactive {
            label.into()
        } else {
            format!(
                "{} (@{}) · {label}",
                self.agent.name, self.agent.english_name
            )
        };
        *self.gate.pending.lock().unwrap() = Some(Pending {
            request: ToolApproval {
                id: Uuid::new_v4().to_string(),
                remember_scope: key.map(|(scope, _)| scope),
                name,
                arguments,
            },
            reply: tx,
        });
        let decision = match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Choice::Deny)) => Err(ToolState::Refused),
            Ok(Ok(choice)) => Ok(choice),
            Ok(Err(_)) => Err(ToolState::Cancelled),
            Err(_) => Err(ToolState::Expired),
        };
        self.gate.pending.lock().unwrap().take();
        let remember = decision == Ok(Choice::Remember);
        if remember && let (Some(grants), Some((_, key))) = (&self.manual, key) {
            grants.0.lock().unwrap().insert(key);
        }
        self.tool_log
            .turn
            .lock()
            .unwrap()
            .trace
            .push(RunEvent::Approval {
                branch: self.tool_log.branch,
                name: call.name.clone(),
                allowed: decision.is_ok(),
                remember,
            });
        decision.map(|_| {
            if remember {
                Permit::Remembered
            } else {
                Permit::Once
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn matching_ignores_payloads_but_binds_the_action_actor_model_and_service() {
        let dir = tempfile::tempdir().unwrap();
        let (_session, mut job) = Session::create(
            Agent::default(),
            Model::default(),
            None,
            vec![],
            History::default(),
            String::new(),
            Market::new(dir.path().to_owned()),
        );
        let call = ToolCall::new("first", "echo", json!({"item":{"a":1,"b":2}}));
        let key = job.approval_key(Operation::Tool, "demo", &call);
        let replay = ToolCall::new("second", "echo", json!({"item":"changed"}));
        assert_eq!(key, job.approval_key(Operation::Tool, "demo", &replay));
        let action = ToolCall::new("third", "echo", json!({"action":"delete"}));
        assert_ne!(key, job.approval_key(Operation::Tool, "demo", &action));
        assert_ne!(
            job.approval_key(Operation::Script, "demo", &call),
            job.approval_key(Operation::Script, "demo", &replay)
        );
        let other = ToolCall::new("first", "other", call.arguments.clone());
        assert_ne!(key, job.approval_key(Operation::Tool, "demo", &other));
        job.agent.id = "peer".into();
        assert_ne!(key, job.approval_key(Operation::Tool, "demo", &call));
        job.agent.id.clear();
        job.model.id = "other".into();
        assert_ne!(key, job.approval_key(Operation::Tool, "demo", &call));
        job.model.id.clear();
        job.desk.connections.entry = "updated".into();
        assert_ne!(key, job.approval_key(Operation::Tool, "demo", &call));
    }

    #[tokio::test]
    async fn unavailable_and_expired_approvals_never_dispatch() {
        let root = tempfile::tempdir().unwrap();
        let (session, mut job) = Session::create(
            Agent::default(),
            Model::default(),
            None,
            vec![],
            History::default(),
            String::new(),
            Market::new(root.path().to_owned()),
        );
        let call = ToolCall::new("id", "test", json!({}));
        job.interactive = false;
        assert_eq!(
            job.approve(Operation::Tool, "test", &call).await,
            Err(ToolState::Unavailable)
        );
        assert!(session.progress.lock().unwrap().approval.is_none());
        job.interactive = true;
        let decision = job
            .await_approval(Operation::Tool, "test", &call, std::time::Duration::ZERO)
            .await;
        assert_eq!(decision, Err(ToolState::Expired));
        assert!(session.gate.current().is_none());
        assert!(session.progress.lock().unwrap().approval.is_none());
    }

    #[tokio::test]
    async fn decisions_are_bound_to_one_pending_call() {
        let (tx, rx) = oneshot::channel();
        let session = Session {
            baseline: Default::default(),
            branches: Default::default(),
            gate: Arc::default(),
            progress: Default::default(),
            cancel: None,
        };
        *session.gate.pending.lock().unwrap() = Some(Pending {
            request: ToolApproval {
                id: "first".into(),
                name: "test".into(),
                arguments: "{}".into(),
                remember_scope: Some(ApprovalScope::Tool),
            },
            reply: tx,
        });
        assert!(session.decide("old", true, true).is_err());
        session.decide("first", false, false).unwrap();
        assert_eq!(rx.await.unwrap(), Choice::Deny);
        assert!(session.decide("first", true, true).is_err());
    }
}
