//! Resolve model-selected collaborators against the live workspace. A directory
//! is only issued to a private, interactive leader, never to a child job.
use super::*;
use crate::runtime::{Advisor, PeerTools};
use std::collections::HashSet;

#[cfg(test)]
mod tests;

pub(crate) struct Delegation {
    host: Arc<Workspace>,
    leader: String,
    model: String,
    stopped: HashSet<String>,
}

pub(crate) trait Recruit {
    fn mentioned(&self, text: &str, limit: usize) -> Option<Vec<String>>;
    fn list(&self, query: &str) -> Result<Value>;
    /// Keep a slot for each requested name. None means the user stopped this agent.
    fn resolve(&self, names: &[&str]) -> Result<Vec<Option<Advisor>>>;
    fn stop(&mut self, agent_id: &str);
}

impl Delegation {
    pub(super) fn bind(
        host: &Arc<Workspace>,
        agent: &Agent,
        data: &Library,
        origin: &Origin,
        plan: &Plan,
    ) -> Option<Self> {
        if Self::scope(data, agent) == DelegationScope::Off
            || !matches!(origin, Origin::Chat(_) | Origin::Manual(_))
            || !plan.peers.is_empty()
            || plan.deliver
        {
            return None;
        }
        Some(Self {
            host: host.clone(),
            leader: agent.id.clone(),
            model: agent.model.clone(),
            stopped: HashSet::new(),
        })
    }

    fn scope(data: &Library, agent: &Agent) -> DelegationScope {
        if agent.scene != Scene::Standard {
            return DelegationScope::Off;
        }
        data.desk(&agent.id, &agent.model)
            .map(|d| d.connections.delegation)
            .unwrap_or_default()
    }

    fn checked(&self) -> Result<MutexGuard<'_, State>> {
        let state = self.host.lock()?;
        let leader = state.bound(&self.leader, &self.model)?;
        if Self::scope(&state.saved.data, leader) == DelegationScope::Off {
            return Err("协作权限已变化，请重新发起任务".into());
        }
        Ok(state)
    }

    fn mention(name: &str) -> Option<&str> {
        let name = name.strip_prefix('@')?;
        Some(
            name.strip_prefix('<')
                .and_then(|s| s.strip_suffix('>'))
                .unwrap_or(name),
        )
    }

    fn eligible(&self, agent: &Agent) -> bool {
        agent.id != self.leader && agent.scene != Scene::Isolated && !agent.model.is_empty()
    }

    fn available(state: &State, agent: &Agent) -> bool {
        state
            .model(&agent.model)
            .is_ok_and(|m| !m.needs_key || state.keys.contains_key(&m.id))
    }

    fn find<'a>(&self, state: &'a State, name: &str) -> Result<&'a Agent> {
        let mention = Self::mention(name);
        let mut matches = state.saved.data.agents.iter().filter(|a| {
            self.eligible(a)
                && (a.english_name == mention.unwrap_or(name) || mention == Some(a.name.as_str()))
        });
        let agent = matches
            .next()
            .ok_or("协作者不可用，请核对英文名，不能邀请自己或独立问答智能体")?;
        if matches.next().is_some() {
            return Err("名称对应多位协作者，请用名单中的英文名".into());
        }
        Ok(agent)
    }

    fn mentions(text: &str) -> impl Iterator<Item = &str> {
        text.match_indices('@').filter_map(|(at, _)| {
            // Exclude email addresses. Keep the @ prefix for the same exact
            // lookup used at dispatch, including display names inside <...>.
            if text[..at].ends_with(|c: char| c.is_ascii_alphanumeric() || "._+-".contains(c)) {
                return None;
            }
            let tail = &text[at + 1..];
            let len = if tail.starts_with('<') {
                tail.find('>')? + 1
            } else {
                tail.find(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
                    .unwrap_or(tail.len())
            };
            (len > 0).then(|| &text[at..at + 1 + len])
        })
    }
}

impl Recruit for Delegation {
    fn mentioned(&self, text: &str, limit: usize) -> Option<Vec<String>> {
        let mut mentions = Self::mentions(text).peekable();
        mentions.peek()?;
        let state = self.checked().ok()?;
        let mut names = Vec::new();
        for mention in mentions {
            if names.len() == limit {
                return None;
            }
            let agent = self.find(&state, mention).ok()?;
            if self.stopped.contains(&agent.id) || !Self::available(&state, agent) {
                return None;
            }
            names.push(agent.english_name.clone());
        }
        Some(names)
    }

    fn list(&self, query: &str) -> Result<Value> {
        let state = self.checked()?;
        let query = Self::mention(query).unwrap_or(query);
        let mut agents = state
            .saved
            .data
            .agents
            .iter()
            .filter(|a| {
                self.eligible(a) && (a.english_name.contains(query) || a.name.contains(query))
            })
            .filter(|a| !self.stopped.contains(&a.id) && Self::available(&state, a))
            .take(65)
            .map(|a| json!({"agent":a.english_name,"name":a.name}))
            .collect::<Vec<_>>();
        let truncated = agents.len() > 64;
        agents.truncate(64);
        Ok(json!({"agents": agents, "truncated": truncated}))
    }

    fn resolve(&self, names: &[&str]) -> Result<Vec<Option<Advisor>>> {
        let state = self.checked()?;
        let mut peers = Vec::with_capacity(names.len());
        let mut selected = HashSet::new();
        for &name in names {
            let agent = self.find(&state, name)?;
            if !selected.insert(&agent.id) {
                return Err("同一批不能重复邀请同一位协作者".into());
            }
            if self.stopped.contains(&agent.id) {
                peers.push(None);
                continue;
            }
            let mut peer = state.advisor(&agent.id, &agent.model)?;
            self.host.prepare_peer(&state, &mut peer, true)?;
            peers.push(Some(peer));
        }
        Ok(peers)
    }

    fn stop(&mut self, agent_id: &str) {
        self.stopped.insert(agent_id.to_owned());
    }
}

impl Workspace {
    pub(super) fn prepare_peer(
        self: &Arc<Self>,
        state: &State,
        peer: &mut Advisor,
        files: bool,
    ) -> Result<()> {
        peer.system = self.role(&peer.agent)?;
        if files && let Some(files) = FileTools::bind(self, &state.saved.data, &peer.agent, false) {
            // Preserve external tools only for a manually pre-authorized plan.
            peer.execution
                .get_or_insert_with(|| PeerTools {
                    connections: Connections::default(),
                    packages: vec![],
                    files: None,
                })
                .files = Some(files);
        }
        Ok(())
    }
}
