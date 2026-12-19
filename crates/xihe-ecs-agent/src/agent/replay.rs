//! 对一个世界的模型调用与工具结果进行录制与回放。
//!
//! [`Journal`] 捕获一次运行产出的每个 [`GenerationResponse`]，以发起它的
//! 请求的确定性指纹为键，连同随后产生的工具结果。[`ReplayProvider`]
//! 从该日志而非实时模型作答，循环反馈录制的工具结果而非重新运行它们，
//! 因此第二次运行能逐轮复现第一次，即便原提供方是非确定性的、
//! 工具带有副作用。
//!
//! 指纹覆盖关联标识、消息与工具描述符（按名字排序），而非模型名：
//! 客户端在请求构建后才填入模型，因此以它为键会在录制与回放之间不同。
//! 已持有某请求工具结果的日志会回放它们；空日志则录制它们，
//! 因此同一资源处理两个方向。一个在人工审批处挂起的轮次，
//! 会在人工决定后把其结果记入日志，因此回放既不重新审批、
//! 也不重新运行已批准的工具。回放时，[`ReplayProvider`] 直接从其持有的
//! [`Journal`] 读取工具结果。结果缺失、未完成或与请求不符时，回放会停止。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{BuildHasher, Hash, RandomState};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::agent_llm::{
    GenerationRequest, GenerationResponse, LlmError, Provider, ToolCall, ToolDescriptor,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::agent::error::AgentError;
use crate::agent::tool::ToolOutcome;

// 单键操作只访问一个分区。跨表操作按 drafts、guidance、entries、tools、pending
// 的顺序加锁，全量导出在每张表内按分区号升序访问。
struct Table<K, V> {
    hash: RandomState,
    partitions: [Mutex<HashMap<K, V>>; 16],
}

impl<K, V> Default for Table<K, V> {
    fn default() -> Self {
        Self {
            hash: RandomState::new(),
            partitions: Default::default(),
        }
    }
}

impl<K: Hash + Eq, V> Table<K, V> {
    fn partition(&self, key: &(impl Hash + ?Sized)) -> usize {
        self.hash.hash_one(key) as usize % self.partitions.len()
    }

    fn lock(&self, key: &(impl Hash + ?Sized)) -> MutexGuard<'_, HashMap<K, V>> {
        self.partitions[self.partition(key)]
            .lock()
            .expect("journal lock")
    }

    fn all(&self) -> Vec<MutexGuard<'_, HashMap<K, V>>> {
        self.partitions
            .iter()
            .map(|part| part.lock().expect("journal lock"))
            .collect()
    }

    fn load(entries: BTreeMap<K, V>) -> Arc<Self> {
        let mut table = Self::default();
        for (key, value) in entries {
            let i = table.partition(&key);
            table.partitions[i].get_mut().unwrap().insert(key, value);
        }
        Arc::new(table)
    }
}

fn export<V: Clone>(parts: &[MutexGuard<'_, HashMap<String, V>>]) -> BTreeMap<String, V> {
    parts
        .iter()
        .flat_map(|map| map.iter())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// 模型响应与工具结果的共享日志，存为世界资源。
///
/// 克隆一个日志会共享同一批条目，因此安装在录制世界中的句柄
/// 与交给 [`ReplayProvider`] 的句柄看到的是同一份日志。
#[derive(Clone, Default)]
pub struct Journal {
    legacy_descriptors: Option<Arc<LegacyDescriptors>>,
    entries: Arc<Table<String, GenerationResponse>>,
    guidance: Arc<Table<String, String>>,
    tools: Arc<Table<String, ToolRecord>>,
    pending: Arc<Table<String, PendingApproval>>,
    drafts: Arc<Table<(crate::Entity, u64), Draft>>,
}

// 提示索引使用未注入提示的请求指纹。响应与工具仍严格匹配注入后的完整指纹。
pub(crate) struct Guidance {
    key: String,
    text: String,
}

impl Guidance {
    fn key(request: &GenerationRequest, sequence: u64) -> String {
        format!("{sequence}/{}", fingerprint(request))
    }

    pub(crate) fn new(request: &GenerationRequest, sequence: u64, text: String) -> Self {
        Self {
            key: Self::key(request, sequence),
            text,
        }
    }
}

// 只追踪本次生成首次写入的记录，不能移除来自既有日志的回放条目。
struct Draft {
    // 仅在生成 future 已被丢弃时，下一次规划才可撤销该轮。
    active: std::sync::Weak<()>,
    key: String,
    new_response: bool,
    new_tools: bool,
    new_guidance: Option<String>,
}

/// 先占用工具轮再执行。一旦写入开始，取消后保留未完成标记，防止重复调用。
/// 已完成记录沿用原有的 JSON 对象格式，未完成记录写为 null。
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum ToolRecord {
    Complete {
        results: Vec<(ToolCall, ToolOutcome)>,
        refused: usize,
    },
    Incomplete,
}

fn refusal_count(results: &[(ToolCall, ToolOutcome)]) -> usize {
    results
        .iter()
        .filter(|(_, outcome)| outcome.is_refused())
        .count()
}

impl ToolRecord {
    fn complete(&self) -> Option<(&[(ToolCall, ToolOutcome)], usize)> {
        match self {
            Self::Complete { results, refused } if *refused == refusal_count(results) => {
                Some((results, *refused))
            }
            _ => None,
        }
    }

    fn matches(&self, calls: &[ToolCall]) -> bool {
        self.complete()
            .is_some_and(|(results, _)| results.iter().map(|(call, _)| call).eq(calls))
    }
}

/// 一次运行中途挂起的审批：发起它的请求，加上已在手的
/// 工具结果，保留以便恢复时能把整轮记入日志。
/// 仅任务检查点保留审批详情。普通回放日志仅为该轮保留未完成标记。
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct PendingApproval {
    request: GenerationRequest,
    done: Vec<(ToolCall, ToolOutcome)>,
    refused: usize,
}

impl PendingApproval {
    // 已写入对话的前缀也必须逐项一致。这里只读取，待写回组件时再消费挂起记录。
    pub(crate) fn replay(
        &self,
        source: &Journal,
        batch: &[ToolCall],
        decision: &super::hitl::Decision,
    ) -> Option<(Vec<(ToolCall, ToolOutcome)>, usize)> {
        let response = source.lookup(&self.request)?;
        let (mut results, refused) = source.lookup_tools(&self.request)?;
        let calls = results.iter().map(|(call, _)| call);
        if !calls.eq(&response.tool_calls) || !results.starts_with(&self.done) {
            return None;
        }
        let rest = results.split_off(self.done.len());
        let refused = refused.checked_sub(self.refused)?;
        let current = &rest.first()?.1;
        if !rest.iter().map(|(call, _)| call).eq(batch)
            || refused != refusal_count(&rest)
            || (decision.is_approved() && current.is_refused())
            || (!decision.is_approved()
                && current != &ToolOutcome::refused(decision.transcript_text()))
        {
            return None;
        }
        Some((rest, refused))
    }
}

/// 日志的磁盘形式。`BTreeMap` 使字节布局确定
/// （独立于实时映射的哈希顺序），因此同一运行的两次录制
/// 序列化完全相同，日志可被 diff 或审计。
#[derive(Serialize, Deserialize)]
pub(crate) struct JournalData {
    #[serde(default)]
    correlation_version: u8,
    // 无版本录制使用未声明 additionalProperties 的旧版默认描述符。
    #[serde(default)]
    descriptor_version: u8,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    legacy_entries: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pending: BTreeMap<String, PendingApproval>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    guidance: BTreeMap<String, String>,
    entries: BTreeMap<String, GenerationResponse>,
    tools: BTreeMap<String, ToolRecord>,
}

pub(super) fn resident_name(name: &str) -> String {
    if ["graph/", "retry/", "agent/"]
        .iter()
        .any(|p| name.starts_with(p))
    {
        format!("agent/{name}")
    } else {
        name.to_owned()
    }
}

// 在加载时一次性迁移，而非查找失败后试去掉前缀。否则同一份旧日志中的
// agent/a 和 agent/agent/a 会被读成同一条记录。
impl JournalData {
    fn upgrade_correlations(&mut self) {
        if self.correlation_version >= 2 {
            return;
        }
        if self.correlation_version == 1 {
            self.upgrade_approval_keys(str::to_owned);
            return;
        }
        let graph_runs = self.descriptor_version != 0;
        let upgrade = |name: &str| {
            if name.starts_with("child/") {
                return format!("graph/0/0/{name}");
            }
            let retry = name
                .strip_prefix("retry/")
                .and_then(|s| s.split_once('/'))
                .is_some_and(|(n, child)| {
                    n.parse::<usize>().is_ok_and(|n| n > 0) && child.starts_with("child/")
                });
            let graph = graph_runs
                && name
                    .strip_prefix("graph/")
                    .and_then(|s| s.split_once('/'))
                    .is_some_and(|(run, rest)| {
                        run.parse::<u64>().is_ok_and(|n| n > 0)
                            && rest.split_once('/').is_some_and(|(attempt, child)| {
                                attempt.parse::<usize>().is_ok() && child.starts_with("child/")
                            })
                    });
            if retry || graph {
                name.to_owned()
            } else {
                resident_name(name)
            }
        };
        let key = |original: String| {
            let Ok(mut parsed) = serde_json::from_str::<serde_json::Value>(&original) else {
                return original;
            };
            let Some(agent) = parsed["correlation"]["agent"].as_str() else {
                return original;
            };
            let name = upgrade(agent);
            if name == agent {
                return original;
            }
            parsed["correlation"]["agent"] = name.into();
            parsed.to_string()
        };
        self.entries = std::mem::take(&mut self.entries)
            .into_iter()
            .map(|(k, v)| (key(k), v))
            .collect();
        self.tools = std::mem::take(&mut self.tools)
            .into_iter()
            .map(|(k, v)| (key(k), v))
            .collect();
        self.legacy_entries = std::mem::take(&mut self.legacy_entries)
            .into_iter()
            .map(key)
            .collect();
        self.upgrade_approval_keys(upgrade);
    }

    fn upgrade_approval_keys(&mut self, upgrade: impl Fn(&str) -> String) {
        // 旧键两侧都可能有冒号。按原请求的完整关联名和轮号去掉前缀，
        // 再同时升级请求和键，不能按分隔符猜测各字段的边界。
        self.pending = std::mem::take(&mut self.pending)
            .into_iter()
            .filter_map(|(key, mut pending)| {
                let correlation = pending.request.correlation.as_mut()?;
                let prefix = format!("{}:{}:", correlation.agent, correlation.turn);
                let call_id = key.strip_prefix(&prefix)?;
                correlation.agent = upgrade(&correlation.agent);
                Some((
                    approval_key(&correlation.agent, correlation.turn, call_id),
                    pending,
                ))
            })
            .collect();
        self.correlation_version = 2;
    }
}

impl Journal {
    /// 一个空日志。
    pub fn new() -> Self {
        Self::default()
    }

    /// 以 `request` 的指纹为键存储 `response`。
    ///
    /// 同一指纹已录有*不同*响应时返回错误而非覆盖：两个智能体共享
    /// 名字会让其关联标识（名字+轮）相撞，使非确定性模型的两次作答
    /// 落到同一个键上。无声覆盖会让回放静默发散，故冲突在录制时
    /// 就响亮失败。重复录入*相同*响应是幂等的。
    pub fn record(
        &self,
        request: &GenerationRequest,
        response: &GenerationResponse,
    ) -> Result<(), AgentError> {
        self.record_key(request, response, fingerprint(request))
            .map(|_| ())
    }

    fn record_key(
        &self,
        request: &GenerationRequest,
        response: &GenerationResponse,
        key: String,
    ) -> Result<bool, AgentError> {
        let mut entries = self.entries.lock(&key);
        if let Some(existing) = entries.get(&key) {
            return if existing == response {
                Ok(false)
            } else {
                Err(collision_error(request, "response"))
            };
        }
        entries.insert(key, response.clone());
        Ok(true)
    }

    pub(crate) fn guidance(&self, request: &GenerationRequest, sequence: u64) -> Option<String> {
        let key = Guidance::key(request, sequence);
        self.guidance.lock(&key).get(&key).cloned()
    }

    // 日志在工具执行前占位，组件直到整步写回才推进。检查点只能包含同一进度的数据。
    pub(crate) fn record_generation(
        &self,
        request: &GenerationRequest,
        response: &GenerationResponse,
        entity: crate::Entity,
        task_id: u64,
        guidance: Option<Guidance>,
    ) -> Result<Option<Arc<()>>, AgentError> {
        let key = fingerprint(request);
        let mut drafts = self.drafts.lock(&(entity, task_id));
        let mut hints = guidance.as_ref().map(|hint| self.guidance.lock(&hint.key));
        if let (Some(hint), Some(index)) = (&guidance, &hints)
            && index.get(&hint.key).is_some_and(|text| text != &hint.text)
        {
            return Err(collision_error(request, "learning guidance"));
        }
        let new_response = self.record_key(request, response, key.clone())?;
        let new_guidance = guidance.zip(hints.as_mut()).and_then(|(hint, index)| {
            index
                .insert(hint.key.clone(), hint.text)
                .is_none()
                .then_some(hint.key)
        });
        let new_tools =
            !response.tool_calls.is_empty() && !self.tools.lock(&key).contains_key(&key);
        if !new_response && !new_tools && new_guidance.is_none() {
            return Ok(None);
        }
        let active = Arc::new(());
        drafts.insert(
            (entity, task_id),
            Draft {
                active: Arc::downgrade(&active),
                key,
                new_response,
                new_tools,
                new_guidance,
            },
        );
        Ok(Some(active))
    }

    // 仅撤销同一任务在副作用开始前被取消的写入。保留此前已提交的录制。
    pub(crate) fn discard_cancelled(&self, entity: crate::Entity, task_id: u64) {
        let id = (entity, task_id);
        let mut drafts = self.drafts.lock(&id);
        if let Some(draft) = drafts.get(&id)
            && draft.active.upgrade().is_none()
        {
            if let Some(key) = &draft.new_guidance {
                self.guidance.lock(key).remove(key);
            }
            if draft.new_response {
                self.entries.lock(&draft.key).remove(&draft.key);
            }
            if draft.new_tools {
                self.tools.lock(&draft.key).remove(&draft.key);
                for partition in &self.pending.partitions {
                    partition
                        .lock()
                        .expect("journal lock")
                        .retain(|_, pending| fingerprint(&pending.request) != draft.key);
                }
            }
            drafts.remove(&id);
        }
    }

    pub(crate) fn finish_generation(&self, entity: crate::Entity, task_id: u64) {
        self.drafts
            .lock(&(entity, task_id))
            .remove(&(entity, task_id));
    }

    #[cfg(feature = "persist")]
    pub(crate) fn checkpoint_data(
        &self,
        before_effect: impl Fn(crate::Entity, u64) -> bool,
    ) -> JournalData {
        let drafts = self.drafts.all();
        let mut data = self.data(true);
        let mut skipped = HashSet::new();
        for (&(entity, task_id), draft) in drafts.iter().flat_map(|part| part.iter()) {
            if !before_effect(entity, task_id) {
                continue;
            }
            if let Some(key) = &draft.new_guidance {
                data.guidance.remove(key);
            }
            if draft.new_response {
                data.entries.remove(&draft.key);
            }
            if draft.new_tools {
                data.tools.remove(&draft.key);
                skipped.insert(&draft.key);
            }
        }
        if !skipped.is_empty() {
            data.pending
                .retain(|_, entry| !skipped.contains(&fingerprint(&entry.request)));
        }
        data
    }

    // 响应和工具结果必须使用同一个指纹，绝不拼接新响应和旧工具结果。
    fn read_key(&self, request: &GenerationRequest) -> String {
        let key = fingerprint(request);
        let Some(legacy) = &self.legacy_descriptors else {
            return key;
        };
        let recorded = |k: &str| self.entries.lock(k).contains_key(k);
        if request.tools.is_empty() || recorded(&key) {
            return key;
        }
        legacy.resolve(request).unwrap_or(key)
    }

    /// 为 `request` 录制的响应（若有）。
    pub fn lookup(&self, request: &GenerationRequest) -> Option<GenerationResponse> {
        let key = self.read_key(request);
        self.entries.lock(&key).get(&key).cloned()
    }

    // 对同一个指纹，只有首次录制者有权调用工具。回放连空槽位也不能认领。
    pub(crate) fn begin_tools(
        &self,
        request: &GenerationRequest,
        calls: &[ToolCall],
        replay: bool,
    ) -> Result<Option<(Vec<(ToolCall, ToolOutcome)>, usize)>, AgentError> {
        use std::collections::hash_map::Entry;
        let key = if replay {
            self.read_key(request)
        } else {
            fingerprint(request)
        };
        let mut tools = self.tools.lock(&key);
        match tools.entry(key) {
            Entry::Vacant(slot) if !replay => {
                slot.insert(ToolRecord::Incomplete);
                return Ok(None);
            }
            Entry::Occupied(slot) if slot.get().matches(calls) => {
                if let ToolRecord::Complete { results, refused } = slot.get() {
                    return Ok(Some((results.clone(), *refused)));
                }
            }
            _ => {}
        }
        Err(AgentError::config(
            "incomplete tool round: refusing to re-execute tools",
        ))
    }

    /// 存储跟随 `request` 的工具结果。
    ///
    /// 与 [`Journal::record`] 同一守卫：同一指纹已录有*不同*工具结果时
    /// 返回错误而非覆盖。确定性模型下两个同名智能体的响应逐字相同、
    /// 绕过响应守卫，但带副作用的工具仍可能产出不同结果——无声覆盖会
    /// 让回放把一个智能体的结果喂给两者。重复录入*相同*结果幂等。
    /// `refused` 必须与结果中实际拒绝的调用数相符。
    pub fn record_tools(
        &self,
        request: &GenerationRequest,
        results: Vec<(ToolCall, ToolOutcome)>,
        refused: usize,
    ) -> Result<(), AgentError> {
        if refused != refusal_count(&results) {
            return Err(AgentError::config(
                "tool refusal count does not match results",
            ));
        }
        let key = fingerprint(request);
        let record = ToolRecord::Complete { results, refused };
        let mut tools = self.tools.lock(&key);
        if let Some(existing @ ToolRecord::Complete { .. }) = tools.get(&key)
            && existing != &record
        {
            return Err(collision_error(request, "tool result"));
        }
        tools.insert(key, record);
        Ok(())
    }

    /// 为 `request` 录制的工具结果（若有）。
    pub fn lookup_tools(
        &self,
        request: &GenerationRequest,
    ) -> Option<(Vec<(ToolCall, ToolOutcome)>, usize)> {
        let key = self.read_key(request);
        self.tools
            .lock(&key)
            .get(&key)
            .and_then(ToolRecord::complete)
            .map(|(results, refused)| (results.to_vec(), refused))
    }

    /// 有多少个不同请求拥有已录制的模型响应。
    pub fn len(&self) -> usize {
        self.entries.all().iter().map(|p| p.len()).sum()
    }

    /// 是否尚未录制任何内容。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 把整个日志序列化为字节，使一次录制可被持久化并在
    /// 另一进程中回放。字节是自包含的：指纹键随响应一起传输，
    /// 因此 [`Journal::from_bytes`] 无需其他东西即可回放该运行。
    pub fn to_bytes(&self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec(&self.data(false))
    }

    pub(crate) fn data(&self, include_pending: bool) -> JournalData {
        let hints = self.guidance.all();
        let entries = self.entries.all();
        let tools = self.tools.all();
        let pending = if include_pending {
            export(&self.pending.all())
        } else {
            BTreeMap::new()
        };
        JournalData {
            correlation_version: 2,
            descriptor_version: 1,
            legacy_entries: self
                .legacy_descriptors
                .as_ref()
                .map(|legacy| legacy.entries.clone())
                .unwrap_or_default(),
            guidance: export(&hints),
            entries: export(&entries),
            tools: export(&tools),
            pending,
        }
    }

    /// 从 [`Journal::to_bytes`] 的输出重建一个日志。结果与产出
    /// 这些字节的日志不共享任何状态，正如第二个进程从磁盘
    /// 加载该录制一样。
    pub fn from_bytes(bytes: &[u8]) -> serde_json::Result<Self> {
        Ok(Self::from_data(serde_json::from_slice(bytes)?))
    }

    pub(crate) fn from_data(mut data: JournalData) -> Self {
        data.upgrade_correlations();
        // 只允许最初来自无版本录制的键回退，追加的新条目始终使用当前规则。
        let legacy = if data.descriptor_version == 0 {
            data.entries.keys().cloned().collect()
        } else {
            data.legacy_entries
                .into_iter()
                .filter(|key| data.entries.contains_key(key))
                .collect::<BTreeSet<_>>()
        };
        Self {
            legacy_descriptors: (!legacy.is_empty())
                .then(|| Arc::new(LegacyDescriptors::index(legacy))),
            guidance: Table::load(data.guidance),
            entries: Table::load(data.entries),
            tools: Table::load(data.tools),
            pending: Table::load(data.pending),
            drafts: Arc::default(),
        }
    }

    /// 把日志持久化到文件，使一次录制可在另一进程中回放。
    /// 对 [`Journal::to_bytes`] 的薄包装；序列化错误以
    /// [`std::io::ErrorKind::InvalidData`] 浮现。
    pub fn save(&self, path: impl AsRef<std::path::Path>) -> std::io::Result<()> {
        let bytes = self
            .to_bytes()
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        std::fs::write(path, bytes)
    }

    /// 加载由 [`Journal::save`] 写出的日志。结果与录制者不共享
    /// 任何状态，正如第二个进程读取该文件一样。
    pub fn load(path: impl AsRef<std::path::Path>) -> std::io::Result<Self> {
        let bytes = std::fs::read(path)?;
        Self::from_bytes(&bytes)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
    }

    /// 记住一个挂起的审批，使其恢复能把整轮记入日志。
    pub(crate) fn record_pending(
        &self,
        key: String,
        request: GenerationRequest,
        done: Vec<(ToolCall, ToolOutcome)>,
        refused: usize,
    ) {
        self.pending.lock(&key).insert(
            key,
            PendingApproval {
                request,
                done,
                refused,
            },
        );
    }

    pub(crate) fn pending_approval(&self, key: &str) -> Option<PendingApproval> {
        self.pending.lock(key).get(key).cloned()
    }

    /// 取出 `key` 的挂起审批（若本日志录制过一个）。
    pub(crate) fn take_pending(
        &self,
        key: &str,
    ) -> Option<(GenerationRequest, Vec<(ToolCall, ToolOutcome)>, usize)> {
        self.pending
            .lock(key)
            .remove(key)
            .map(|pending| (pending.request, pending.done, pending.refused))
    }
}

/// 挂起审批的稳定键：智能体、发起它的生成轮，以及调用 id。
/// 轮是关联标识的轮（模型调用的），而非恢复的轮计数，
/// 因此一轮中的每个审批共享同一个轮。
pub(crate) fn approval_key(agent: &str, turn: usize, call_id: &str) -> String {
    serde_json::to_string(&(agent, turn, call_id)).expect("string and integer approval key")
}

/// 请求的稳定键：其关联标识（存在时）、其消息，以及按名字
/// 排序的工具描述符，使描述符顺序无法改变键。模型名被刻意
/// 排除（见模块文档）。关联标识把发出相同请求的两个智能体分开。
fn fingerprint(request: &GenerationRequest) -> String {
    let mut tools = request.tools.clone();
    tools.sort_by(|a, b| a.name.cmp(&b.name));
    descriptor_fingerprint(request, &tools)
}

fn descriptor_fingerprint(request: &GenerationRequest, tools: &[ToolDescriptor]) -> String {
    serde_json::json!({
        "correlation": request.correlation,
        "messages": request.messages,
        "tools": tools,
    })
    .to_string()
}

// 按旧日志实际出现的工具组合索引每个描述符是否缺少 additionalProperties。
// 一个请求可同时使用默认、显式封闭和开放的自定义工具。避免枚举所有字段组合。
#[derive(Default)]
struct LegacyDescriptors {
    entries: BTreeSet<String>,
    omissions: HashMap<Vec<String>, HashSet<Vec<bool>>>,
}

impl LegacyDescriptors {
    fn index(entries: BTreeSet<String>) -> Self {
        #[derive(Deserialize)]
        struct Recorded {
            tools: Vec<ToolDescriptor>,
        }
        let mut index = Self {
            entries,
            ..Default::default()
        };
        for key in &index.entries {
            let Ok(Recorded { tools }) = serde_json::from_str(key) else {
                continue;
            };
            let names = tools.iter().map(|tool| tool.name.clone()).collect();
            let missing = tools
                .iter()
                .map(|tool| tool.parameters.get("additionalProperties").is_none())
                .collect();
            index.omissions.entry(names).or_default().insert(missing);
        }
        index
    }

    fn resolve(&self, request: &GenerationRequest) -> Option<String> {
        let mut sorted = request.tools.clone();
        sorted.sort_by(|a, b| a.name.cmp(&b.name));
        let names: Vec<_> = sorted.iter().map(|tool| tool.name.clone()).collect();
        let mut matched = None;
        for missing in self.omissions.get(&names)? {
            let mut tools = sorted.clone();
            for (tool, &omitted) in tools.iter_mut().zip(missing) {
                if omitted
                    && let Some(schema) = tool.parameters.as_object_mut()
                    && schema.get("type").and_then(|v| v.as_str()) == Some("object")
                    && schema.get("properties").is_some_and(|v| v.is_object())
                    && schema.get("additionalProperties").and_then(|v| v.as_bool()) == Some(false)
                    && schema.keys().all(|k| {
                        matches!(
                            k.as_str(),
                            "type" | "properties" | "required" | "additionalProperties"
                        )
                    })
                {
                    schema.remove("additionalProperties");
                }
            }
            let key = descriptor_fingerprint(request, &tools);
            if self.entries.contains(&key) {
                // 多份旧记录均能匹配时不能猜测应回放哪个工具结果。
                if matched.as_ref().is_some_and(|previous| previous != &key) {
                    return None;
                }
                matched = Some(key);
            }
        }
        matched
    }
}

/// 指纹冲突的错误，带上肇事关联标识使操作员一眼看到哪个智能体撞了键。
fn collision_error(request: &GenerationRequest, what: &str) -> AgentError {
    let who = request
        .correlation
        .as_ref()
        .map(|c| format!("agent `{}` turn {}", c.agent, c.turn))
        .unwrap_or_else(|| "an uncorrelated request".to_string());
    AgentError::config(format!(
        "journal fingerprint collision: a different {what} is already recorded for {who}; \
         two agents likely share a name, so their correlation keys collide and replay would \
         silently diverge"
    ))
}

/// 从 [`Journal`] 而非实时模型作答的提供方。
///
/// 没有已录制响应的请求是一个错误，而非静默回退：
/// 偏离录制的回放应当响亮地失败。
pub struct ReplayProvider {
    journal: Journal,
}

impl ReplayProvider {
    /// 从 `journal` 回放。
    pub fn new(journal: Journal) -> Self {
        Self { journal }
    }

    /// 工具结果必须来自实际回放源。调用方可以没有安装 World 日志。
    pub(crate) fn source(provider: &dyn Provider) -> Option<&Journal> {
        (provider as &dyn std::any::Any)
            .downcast_ref::<Self>()
            .map(|replay| &replay.journal)
    }
}

#[async_trait]
impl Provider for ReplayProvider {
    fn id(&self) -> &str {
        "replay"
    }

    fn default_model(&self) -> &str {
        "replay"
    }

    async fn generate(&self, request: &GenerationRequest) -> Result<GenerationResponse, LlmError> {
        let key = self.journal.read_key(request);
        let response = self
            .journal
            .entries
            .lock(&key)
            .get(&key)
            .cloned()
            .ok_or_else(|| {
                LlmError::unsupported("replay", "generate: no recorded response for this request")
            })?;
        if !response.tool_calls.is_empty()
            && !self
                .journal
                .tools
                .lock(&key)
                .get(&key)
                .is_some_and(|record| record.matches(&response.tool_calls))
        {
            return Err(LlmError::unsupported(
                "replay",
                "incomplete tool round: missing or mismatched results",
            ));
        }
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_llm::{ChatMessage, ToolDescriptor};

    fn request(text: &str) -> GenerationRequest {
        GenerationRequest::new("m").with_message(ChatMessage::user(text))
    }

    #[test]
    fn other_partitions_progress_while_a_journal_entry_is_locked() {
        let journal = Journal::new();
        let key = fingerprint(&request("busy"));
        let partition = journal.entries.partition(&key);
        let other = (0..512)
            .map(|i| request(&i.to_string()))
            .find(|req| journal.entries.partition(&fingerprint(req)) != partition)
            .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let held = journal.entries.lock(&key);
            scope.spawn(|| {
                journal
                    .record(&other, &GenerationResponse::text("ok"))
                    .unwrap();
                tx.send(journal.lookup(&other).unwrap().content).unwrap();
            });
            let result = rx.recv_timeout(std::time::Duration::from_secs(2));
            drop(held);
            assert_eq!(result.unwrap(), "ok");
        });
    }

    #[test]
    fn concurrent_journal_writers_round_trip_in_a_stable_order() {
        let journal = Journal::new();
        std::thread::scope(|scope| {
            for writer in 0..4 {
                let journal = &journal;
                scope.spawn(move || {
                    for i in 0..50 {
                        let key = format!("{writer}/{i}");
                        journal
                            .record(&request(&key), &GenerationResponse::text(&key))
                            .unwrap();
                        journal
                            .record(&request("shared"), &GenerationResponse::text("once"))
                            .unwrap();
                    }
                });
            }
        });
        assert_eq!(journal.len(), 201);
        let bytes = journal.to_bytes().unwrap();
        let restored = Journal::from_bytes(&bytes).unwrap();
        assert_eq!(restored.to_bytes().unwrap(), bytes);
        assert_eq!(restored.lookup(&request("3/49")).unwrap().content, "3/49");
        assert!(
            restored
                .record(&request("shared"), &GenerationResponse::text("twice"))
                .is_err()
        );
    }

    #[test]
    fn a_cloned_journal_shares_one_log() {
        let journal = Journal::new();
        let other = journal.clone();
        journal
            .record(&request("hi"), &GenerationResponse::text("hello"))
            .expect("record");
        assert_eq!(other.len(), 1);
        assert_eq!(
            other.lookup(&request("hi")).expect("recorded").content,
            "hello"
        );
        assert!(other.lookup(&request("absent")).is_none());
    }

    #[test]
    fn the_fingerprint_ignores_model_and_tool_order() {
        let mut a = request("hi");
        a.tools = vec![
            ToolDescriptor::new("zebra", "z"),
            ToolDescriptor::new("alpha", "a"),
        ];
        let mut b = request("hi");
        b.model = "a-different-model".into();
        b.tools = vec![
            ToolDescriptor::new("alpha", "a"),
            ToolDescriptor::new("zebra", "z"),
        ];
        assert_eq!(fingerprint(&a), fingerprint(&b));
    }

    #[test]
    fn different_messages_get_different_keys() {
        assert_ne!(fingerprint(&request("hi")), fingerprint(&request("bye")));
    }

    #[test]
    fn current_recordings_distinguish_custom_and_default_schemas() {
        let strict = request("hi").with_tools(vec![ToolDescriptor::new("test", "")]);
        let open = request("hi")
            .with_tools(vec![ToolDescriptor::new("test", "").with_parameters(
                serde_json::json!({"type": "object", "properties": {}}),
            )]);
        let journal = Journal::new();
        journal
            .record(&open, &GenerationResponse::text("open"))
            .unwrap();
        let loaded = Journal::from_bytes(&journal.to_bytes().unwrap()).unwrap();
        assert_eq!(loaded.lookup(&open).unwrap().content, "open");
        assert!(loaded.lookup(&strict).is_none());
    }

    #[test]
    fn appending_a_new_record_to_a_legacy_log_keeps_its_strict_fingerprint() {
        let old = include_bytes!("../../tests/fixtures/mixed-df80a347.json");
        let journal = Journal::from_bytes(old).unwrap();
        let strict = request("new").with_tools(vec![ToolDescriptor::new("custom", "")]);
        let open = request("new")
            .with_tools(vec![ToolDescriptor::new("custom", "").with_parameters(
                serde_json::json!({"type": "object", "properties": {}}),
            )]);
        journal
            .record(&open, &GenerationResponse::text("open"))
            .unwrap();
        let loaded = Journal::from_bytes(&journal.to_bytes().unwrap()).unwrap();
        assert_eq!(loaded.lookup(&open).unwrap().content, "open");
        assert!(loaded.lookup(&strict).is_none());
    }

    #[test]
    fn cancellation_preserves_live_reservations_and_prior_responses() {
        let journal = Journal::new();
        let req = request("go");
        let call = ToolCall::new("1", "write", serde_json::json!({}));
        let reply = GenerationResponse {
            tool_calls: vec![call],
            ..Default::default()
        };
        let entity = crate::Entity::from_raw(1, 0);
        journal.record(&req, &reply).unwrap();
        let live = journal
            .record_generation(&req, &reply, entity, 42, None)
            .unwrap();
        assert!(
            journal
                .begin_tools(&req, &reply.tool_calls, false)
                .unwrap()
                .is_none()
        );
        journal.discard_cancelled(entity, 42);
        assert!(journal.begin_tools(&req, &reply.tool_calls, false).is_err());
        drop(live);
        journal.discard_cancelled(entity, 41);
        assert!(journal.begin_tools(&req, &reply.tool_calls, false).is_err());
        journal.discard_cancelled(entity, 42);
        assert_eq!(journal.lookup(&req).as_ref(), Some(&reply));
        assert!(
            journal
                .begin_tools(&req, &reply.tool_calls, false)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn guidance_follows_its_generation_through_snapshot_and_cancellation() {
        let journal = Journal::new();
        let entity = crate::Entity::from_raw(1, 0);
        let base = request("go");
        let mut guided = base.clone();
        crate::Learning::apply_advice(&mut guided, "keep it short");
        let response = GenerationResponse::text("ok");
        let record = |sequence| {
            let hint = Guidance::new(&base, sequence, "keep it short".to_owned());
            journal
                .record_generation(&guided, &response, entity, sequence, Some(hint))
                .unwrap()
        };
        let _first = record(1);
        journal.finish_generation(entity, 1);
        // 第二个任务复用同一响应，只有它的提示索引尚未提交。
        let second = record(2);
        assert_eq!(journal.guidance(&base, 2).as_deref(), Some("keep it short"));
        #[cfg(feature = "persist")]
        {
            let saved = Journal::from_data(journal.checkpoint_data(|_, task| task == 2));
            assert_eq!(saved.guidance(&base, 1).as_deref(), Some("keep it short"));
            assert!(saved.guidance(&base, 2).is_none());
            assert_eq!(saved.lookup(&guided).as_ref(), Some(&response));
        }
        drop(second);
        journal.discard_cancelled(entity, 2);
        assert!(journal.guidance(&base, 2).is_none());
        assert_eq!(journal.guidance(&base, 1).as_deref(), Some("keep it short"));
        assert_eq!(journal.lookup(&guided).as_ref(), Some(&response));
    }

    #[test]
    fn correlation_separates_identical_requests() {
        let alpha = request("hi").with_correlation("alpha", 0);
        let beta = request("hi").with_correlation("beta", 0);
        assert_ne!(
            fingerprint(&alpha),
            fingerprint(&beta),
            "two agents issuing the same request must not share a journal key"
        );
        let alpha_again = request("hi").with_correlation("alpha", 0);
        assert_eq!(fingerprint(&alpha), fingerprint(&alpha_again));
    }

    #[test]
    fn record_rejects_a_conflicting_duplicate_fingerprint() {
        let journal = Journal::new();
        let req = request("hi").with_correlation("worker", 0);
        journal
            .record(&req, &GenerationResponse::text("alpha"))
            .expect("first record");
        let conflict = journal.record(&req, &GenerationResponse::text("beta"));
        assert!(
            conflict.is_err(),
            "a different response under one key must fail"
        );
        assert!(
            conflict.unwrap_err().to_string().contains("collision"),
            "the error must name the collision"
        );
        assert_eq!(
            journal.lookup(&req).expect("recorded").content,
            "alpha",
            "the first recording must survive, not be overwritten"
        );
    }

    #[test]
    fn record_is_idempotent_for_an_identical_response() {
        let journal = Journal::new();
        let req = request("hi").with_correlation("worker", 0);
        let response = GenerationResponse::text("alpha");
        journal.record(&req, &response).expect("first record");
        journal
            .record(&req, &response)
            .expect("identical re-record");
        assert_eq!(journal.len(), 1);
    }

    #[test]
    fn record_tools_rejects_a_conflicting_duplicate_fingerprint() {
        let journal = Journal::new();
        let req = request("hi").with_correlation("worker", 0);
        let call = ToolCall::new("c1", "deploy", serde_json::json!({}));
        journal
            .record_tools(&req, vec![(call.clone(), ToolOutcome::text("a"))], 0)
            .expect("first record");
        let conflict = journal.record_tools(&req, vec![(call, ToolOutcome::text("b"))], 0);
        assert!(
            conflict.is_err(),
            "different tool results under one key must fail"
        );
        assert!(conflict.unwrap_err().to_string().contains("collision"));
        let (got, _) = journal.lookup_tools(&req).expect("recorded");
        assert_eq!(got[0].1.text, "a", "the first recording must survive");
    }

    #[test]
    fn record_tools_is_idempotent_for_identical_results() {
        let journal = Journal::new();
        let req = request("hi").with_correlation("worker", 0);
        let results = vec![(
            ToolCall::new("c1", "deploy", serde_json::json!({})),
            ToolOutcome::text("a"),
        )];
        journal
            .record_tools(&req, results.clone(), 0)
            .expect("first record");
        journal
            .record_tools(&req, results, 0)
            .expect("identical re-record");
    }

    #[tokio::test]
    async fn replay_refuses_missing_and_mismatched_tool_results() {
        let journal = Journal::new();
        let req = request("deploy");
        let call = ToolCall::new("c1", "deploy", serde_json::json!({}));
        journal
            .record(
                &req,
                &GenerationResponse::default().with_tool_calls(vec![call]),
            )
            .unwrap();
        let replay = ReplayProvider::new(journal.clone());
        assert!(replay.generate(&req).await.is_err());

        let other = ToolCall::new("c2", "deploy", serde_json::json!({}));
        journal
            .record_tools(&req, vec![(other, ToolOutcome::text("done"))], 0)
            .unwrap();
        assert!(replay.generate(&req).await.is_err());
    }

    #[test]
    fn recording_rejects_inconsistent_refusal_counts() {
        let journal = Journal::new();
        let req = request("hi");
        let call = ToolCall::new("c1", "sample", serde_json::json!({}));
        assert!(
            journal
                .record_tools(&req, vec![(call, ToolOutcome::text("ok"))], 1)
                .is_err()
        );
        assert!(journal.lookup_tools(&req).is_none());
    }

    #[tokio::test]
    async fn replay_rejects_inconsistent_refusal_counts_in_stored_results() {
        let req = request("hi");
        let call = ToolCall::new("c1", "sample", serde_json::json!({}));
        for (outcome, refused) in [
            (ToolOutcome::text("ok"), 0),
            (ToolOutcome::refused("no"), 1),
        ] {
            let journal = Journal::new();
            journal
                .record(
                    &req,
                    &GenerationResponse::default().with_tool_calls(vec![call.clone()]),
                )
                .unwrap();
            journal
                .record_tools(&req, vec![(call.clone(), outcome)], refused)
                .unwrap();
            assert!(
                ReplayProvider::new(journal.clone())
                    .generate(&req)
                    .await
                    .is_ok()
            );
            let mut data: serde_json::Value =
                serde_json::from_slice(&journal.to_bytes().unwrap()).unwrap();
            data["tools"][fingerprint(&req)]["refused"] = (1 - refused).into();
            let broken = Journal::from_bytes(&serde_json::to_vec(&data).unwrap()).unwrap();
            assert!(
                ReplayProvider::new(broken.clone())
                    .generate(&req)
                    .await
                    .is_err()
            );
            assert!(broken.lookup_tools(&req).is_none());
            assert!(
                broken
                    .begin_tools(&req, std::slice::from_ref(&call), false)
                    .is_err()
            );
        }
    }

    #[test]
    fn a_collision_error_names_the_colliding_agent() {
        let journal = Journal::new();
        let req = request("hi").with_correlation("worker", 3);
        journal
            .record(&req, &GenerationResponse::text("alpha"))
            .expect("first record");
        let error = journal
            .record(&req, &GenerationResponse::text("beta"))
            .unwrap_err();
        let message = error.to_string();
        assert!(message.contains("worker"), "must name the agent: {message}");
        assert!(message.contains("turn 3"), "must name the turn: {message}");
    }

    #[test]
    fn tool_results_round_trip_under_their_request_key() {
        let journal = Journal::new();
        let req = request("hi").with_correlation("ops", 0);
        assert!(journal.lookup_tools(&req).is_none());
        let results = vec![(
            ToolCall::new("c1", "deploy", serde_json::json!({})),
            ToolOutcome::ok(serde_json::json!({"shipped": true}), "shipped"),
        )];
        journal
            .record_tools(&req, results, 0)
            .expect("record tools");
        let (got, refused) = journal.lookup_tools(&req).expect("recorded");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0.name, "deploy");
        assert_eq!(got[0].1.text, "shipped");
        assert_eq!(refused, 0);
        assert!(
            journal
                .lookup_tools(&request("hi").with_correlation("other", 0))
                .is_none(),
            "another agent's identical request must not see these results"
        );
    }

    #[test]
    fn a_journal_round_trips_through_bytes() {
        let journal = Journal::new();
        let req = request("hi").with_correlation("ops", 0);
        journal
            .record(&req, &GenerationResponse::text("hello"))
            .expect("record");
        journal
            .record_tools(
                &req,
                vec![(
                    ToolCall::new("c1", "deploy", serde_json::json!({})),
                    ToolOutcome::refused("denied"),
                )],
                1,
            )
            .expect("record tools");

        let bytes = journal.to_bytes().expect("serialize");
        let restored = Journal::from_bytes(&bytes).expect("deserialize");
        assert_eq!(restored.len(), 1);
        assert_eq!(restored.lookup(&req).expect("response").content, "hello");
        let (results, refused) = restored.lookup_tools(&req).expect("tools");
        assert_eq!(results[0].1.text, "denied");
        assert_eq!(refused, 1);
        assert!(restored.lookup(&request("absent")).is_none());
    }

    #[test]
    fn a_journal_round_trips_through_a_file() {
        let journal = Journal::new();
        let req = request("hi").with_correlation("ops", 0);
        journal
            .record(&req, &GenerationResponse::text("hello"))
            .expect("record");

        let path =
            std::env::temp_dir().join(format!("xihe-journal-unit-{}.json", std::process::id()));
        journal.save(&path).expect("save");
        let restored = Journal::load(&path).expect("load");
        std::fs::remove_file(&path).ok();

        assert_eq!(restored.lookup(&req).expect("response").content, "hello");
    }

    #[tokio::test]
    async fn replay_answers_from_the_journal_and_fails_on_a_miss() {
        let journal = Journal::new();
        journal
            .record(&request("hi"), &GenerationResponse::text("hello"))
            .expect("record");
        let provider = ReplayProvider::new(journal);
        assert_eq!(provider.id(), "replay");
        let answered = provider.generate(&request("hi")).await.expect("recorded");
        assert_eq!(answered.content, "hello");
        let missed = provider.generate(&request("absent")).await;
        assert!(missed.is_err(), "an unrecorded request must fail loudly");
    }
}
