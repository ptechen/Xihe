//! 宿主只安装通过样例的不可变模块链。ABI 为 env.memory 和 run(i32) -> i32。
//! 内存首部存放 UTF-8 JSON，输入和返回值都是字节数。执行时限覆盖整个依赖链。
use crate::{
    Tool, ToolContext, ToolOutcome,
    agent_llm::{ToolCall, ToolDescriptor},
};
use serde_json::{Value, json};
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{io::AsyncWriteExt, process::Command};

/// 已通过端到端测试的纯数据变换。依赖在安装时固定，不能由调用参数替换。
#[derive(Clone)]
pub struct WasmSkill {
    name: String,
    engine: PathBuf,
    modules: Vec<Vec<u8>>,
    dependencies: Vec<String>,
    permits: Option<std::sync::Arc<tokio::sync::Semaphore>>,
    timeout: Duration,
}
impl WasmSkill {
    /// 指定可信 Node 绝对路径，按顺序串接已验收的前置技能，再执行本模块。
    pub async fn install(
        name: &str,
        engine: PathBuf,
        dependencies: &[Self],
        module: Vec<u8>,
        tests: &[(Value, Value)],
        timeout: Duration,
    ) -> Option<Self> {
        Self::install_with_pool(name, engine, dependencies, module, tests, timeout, None).await
    }
    async fn install_with_pool(
        name: &str,
        engine: PathBuf,
        dependencies: &[Self],
        module: Vec<u8>,
        tests: &[(Value, Value)],
        timeout: Duration,
        permits: Option<std::sync::Arc<tokio::sync::Semaphore>>,
    ) -> Option<Self> {
        if !super::valid_name(name)
            || !engine.is_absolute()
            || tests.is_empty()
            || timeout.is_zero()
            || module.len() > 65536
            || !module.starts_with(b"\0asm")
        {
            return None;
        }
        let mut modules = Vec::new();
        let mut names = Vec::new();
        for dep in dependencies {
            if dep.engine != engine
                || dep.name == name
                || dep.dependencies.iter().any(|n| n == name)
                || modules.len() + dep.modules.len() >= super::MAX_STEPS
            {
                return None;
            }
            modules.extend_from_slice(&dep.modules);
            names.extend_from_slice(&dep.dependencies);
            names.push(dep.name.clone());
        }
        modules.push(module);
        let skill = Self {
            name: name.into(),
            engine,
            modules,
            dependencies: names,
            permits,
            timeout,
        };
        for (x, y) in tests {
            if &skill.evaluate(x).await? != y {
                return None;
            }
        }
        Some(skill)
    }
    /// 共享宿主给出的子进程预算。未设置时由调用者决定并发度，等待也计入时限。
    pub fn with_pool(mut self, pool: std::sync::Arc<tokio::sync::Semaphore>) -> Self {
        self.permits = Some(pool);
        self
    }
    /// 在新进程中运行。失败、超时或非 JSON 结果都不写回。
    pub async fn evaluate(&self, input: &Value) -> Option<Value> {
        let input = serde_json::to_string(input).ok()?;
        if input.len() > 32768 {
            return None;
        }
        tokio::time::timeout(self.timeout, async {
            let _permit = match &self.permits {
                Some(pool) => Some(pool.acquire().await.ok()?),
                None => None,
            };
            #[derive(serde::Serialize)]
            struct Request<'a> {
                modules: &'a [Vec<u8>],
                input: &'a str,
            }
            let bytes = serde_json::to_vec(&Request {
                modules: &self.modules,
                input: &input,
            })
            .ok()?;
            let mut child = Command::new(&self.engine)
                .env_clear()
                .args(["--max-old-space-size=64", "-e", include_str!("wasm.js")])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .ok()?;
            child.stdin.take()?.write_all(&bytes).await.ok()?;
            let out = child.wait_with_output().await.ok()?;
            if !out.status.success() || out.stdout.len() > 32768 {
                return None;
            }
            serde_json::from_slice(&out.stdout).ok()
        })
        .await
        .ok()
        .flatten()
    }
}
#[async_trait::async_trait]
impl Tool for WasmSkill {
    fn descriptor(&self) -> ToolDescriptor {
        ToolDescriptor::new(&self.name, "Apply a verified WebAssembly transformation")
            .with_required_string("input", "JSON")
    }
    fn readonly(&self) -> bool {
        true
    }
    async fn run(&self, _: &ToolContext, call: &ToolCall) -> ToolOutcome {
        if let Some(x) = call
            .string_argument("input")
            .and_then(|s| serde_json::from_str(s).ok())
            && let Some(y) = self.evaluate(&x).await
        {
            return ToolOutcome::ok(y.clone(), y.to_string());
        }
        ToolOutcome::error("invalid input or WebAssembly failed")
    }
}
/// 宿主控制的已验收版本。模型只能生成模块字节，不能修改依赖、引擎或验收集。
pub struct WasmHistory {
    name: String,
    engine: PathBuf,
    tests: Vec<(Value, Value)>,
    timeout: Duration,
    permits: Option<std::sync::Arc<tokio::sync::Semaphore>>,
    next: u64,
    releases: std::collections::VecDeque<(u64, WasmSkill)>,
}
#[derive(serde::Serialize, serde::Deserialize)]
struct StoredChain {
    version: u64,
    names: Vec<String>,
    modules: Vec<Vec<u8>>,
}
impl WasmHistory {
    /// 将版本及其依赖快照保存到宿主的检查点资源。不会持久化引擎或宿主测试。
    pub fn save_to(&self, manifest: &mut crate::agent_learning::EvolutionManifest) -> Option<()> {
        let versions: Vec<_> = self
            .releases
            .iter()
            .map(|(n, s)| StoredChain {
                version: *n,
                names: s.dependencies.clone(),
                modules: s.modules.clone(),
            })
            .collect();
        manifest.wasm.insert(
            self.name.clone(),
            serde_json::to_vec(&(self.next, versions)).ok()?,
        );
        Some(())
    }
    /// 在新宿主的引擎、预算、依赖许可和测试集下逐版复验。任意失败都保留原版本。
    pub async fn restore_from(
        &mut self,
        manifest: &crate::agent_learning::EvolutionManifest,
        allowed: impl Fn(&str) -> bool,
    ) -> Option<()> {
        let (next, versions): (u64, Vec<StoredChain>) =
            serde_json::from_slice(manifest.wasm.get(&self.name)?).ok()?;
        if versions.len() > 8 || next < self.next {
            return None;
        }
        let mut releases = std::collections::VecDeque::new();
        let mut last = 0;
        for v in versions {
            if v.version <= last
                || v.version > next
                || v.modules.len() != v.names.len() + 1
                || v.modules.len() > super::MAX_STEPS
                || v.names
                    .iter()
                    .any(|n| n == &self.name || !super::valid_name(n) || !allowed(n))
                || v.modules
                    .iter()
                    .any(|m| m.len() > 65536 || !m.starts_with(b"\0asm"))
            {
                return None;
            }
            let skill = WasmSkill {
                name: self.name.clone(),
                engine: self.engine.clone(),
                modules: v.modules,
                dependencies: v.names,
                permits: self.permits.clone(),
                timeout: self.timeout,
            };
            for (x, y) in &self.tests {
                if &skill.evaluate(x).await? != y {
                    return None;
                }
            }
            last = v.version;
            releases.push_back((last, skill));
        }
        self.next = next;
        self.releases = releases;
        Some(())
    }

    /// 保存固定的本地测试集。每次升级和迁移都必须重新通过。
    pub fn new(
        name: &str,
        engine: PathBuf,
        tests: Vec<(Value, Value)>,
        timeout: Duration,
    ) -> Option<Self> {
        if !super::valid_name(name)
            || !engine.is_absolute()
            || tests.is_empty()
            || timeout.is_zero()
        {
            return None;
        }
        Some(Self {
            name: name.into(),
            engine,
            tests,
            timeout,
            permits: None,
            next: 0,
            releases: Default::default(),
        })
    }
    /// 对验收、迁移和回退后的所有版本使用同一个宿主进程预算。
    pub fn with_pool(mut self, pool: std::sync::Arc<tokio::sync::Semaphore>) -> Self {
        for (_, skill) in &mut self.releases {
            skill.permits = Some(pool.clone());
        }
        self.permits = Some(pool);
        self
    }
    /// 当前版本和可注册到工具表的技能。
    pub fn active(&self) -> Option<&(u64, WasmSkill)> {
        self.releases.back()
    }
    /// 验收成功后原子地替换依赖快照和主模块。保留最近八版。
    pub async fn publish(&mut self, module: Vec<u8>, dependencies: &[WasmSkill]) -> Option<u64> {
        let skill = WasmSkill::install_with_pool(
            &self.name,
            self.engine.clone(),
            dependencies,
            module,
            &self.tests,
            self.timeout,
            self.permits.clone(),
        )
        .await?;
        self.next = self.next.checked_add(1)?;
        self.releases.push_back((self.next, skill));
        if self.releases.len() > 8 {
            self.releases.pop_front();
        }
        Some(self.next)
    }
    /// 在新依赖链上重新测试当前主模块。
    pub async fn migrate(&mut self, dependencies: &[WasmSkill]) -> Option<u64> {
        let bytes = self.active()?.1.modules.last()?.clone();
        self.publish(bytes, dependencies).await
    }
    /// 回退整个模块链，版本号不复用。
    pub fn rollback(&mut self) -> bool {
        if self.releases.len() < 2 {
            return false;
        }
        self.releases.pop_back();
        true
    }
    /// 生成候选并在隔离进程中验收。样例和原始输入不会传给模型。
    pub async fn evolve(
        &mut self,
        model: &crate::LlmService,
        spec: &str,
        dependencies: &[WasmSkill],
        attempts: usize,
    ) -> Option<u64> {
        use crate::agent_llm::{ChatMessage, FinishReason};
        if spec.trim().is_empty() {
            return None;
        }
        for _ in 0..attempts {
            let messages=vec![
                ChatMessage::system("Generate a WebAssembly binary as a JSON array of unsigned bytes. Only import env.memory (one fixed page). Export run(i32)->i32. Transform UTF-8 JSON in place at address zero. Argument and result are byte counts. No table or tools."),
                ChatMessage::user(json!({"spec":spec,"dependencies":dependencies.iter().map(|d|&d.name).collect::<Vec<_>>()}).to_string())
            ];
            let Ok(Ok(reply)) =
                tokio::time::timeout(self.timeout, model.client().complete(messages)).await
            else {
                continue;
            };
            if !reply.tool_calls.is_empty()
                || reply.content.len() > 262145
                || !matches!(reply.finish_reason, None | Some(FinishReason::Stop))
            {
                continue;
            }
            if let Ok(bytes) = serde_json::from_str::<Vec<u8>>(&reply.content)
                && let Some(version) = self.publish(bytes, dependencies).await
            {
                return Some(version);
            }
        }
        None
    }
}
#[tokio::test]
async fn isolated_modules_require_tests_and_stop_on_timeout() {
    let engine = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|p| p.join("node"))
        .find(|p| p.is_file())
        .expect("Node for wasm tests");
    let mut bytes=b"\0asm\x01\0\0\0\x01\x06\x01\x60\x01\x7f\x01\x7f\x02\x10\x01\x03env\x06memory\x02\x01\x01\x01\x03\x02\x01\0\x07\x07\x01\x03run\0\0".to_vec();
    let module = |suffix: &[u8]| [bytes.as_slice(), suffix].concat();
    let identity = module(&[10, 6, 1, 4, 0, 32, 0, 11]);
    let spin = module(&[10, 11, 1, 9, 0, 3, 64, 12, 0, 11, 32, 0, 11]);
    let x = json!({"a":["数据",123]});
    let test = [(x.clone(), x.clone())];
    let timeout = Duration::from_secs(2);
    let mut versions =
        WasmHistory::new("generated", engine.clone(), test.to_vec(), timeout).unwrap();
    let model = crate::LlmService::from_provider(crate::MockProvider::text(
        serde_json::to_string(&identity).unwrap(),
    ));
    assert_eq!(versions.evolve(&model, "identity", &[], 1).await, Some(1));
    let first = WasmSkill::install(
        "first",
        engine.clone(),
        &[],
        identity.clone(),
        &test,
        timeout,
    )
    .await
    .unwrap();
    assert_eq!(
        versions.migrate(std::slice::from_ref(&first)).await,
        Some(2)
    );
    let dep = versions.active().unwrap().1.clone();
    let mut manifest = crate::agent_learning::EvolutionManifest::default();
    versions.save_to(&mut manifest).unwrap();
    let mut restored =
        WasmHistory::new("generated", engine.clone(), test.to_vec(), timeout).unwrap();
    assert!(restored.restore_from(&manifest, |_| false).await.is_none());
    assert!(restored.active().is_none());
    restored
        .restore_from(&manifest, |name| name == "first")
        .await
        .unwrap();
    assert_eq!(restored.active().unwrap().0, 2);
    assert!(restored.rollback());
    assert_eq!(restored.active().unwrap().0, 1);
    assert!(
        WasmSkill::install(
            "first",
            engine.clone(),
            &[dep],
            identity.clone(),
            &test,
            timeout
        )
        .await
        .is_none()
    );
    let pool = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
    versions = versions.with_pool(pool.clone());
    assert_eq!(versions.migrate(&[]).await, Some(3));
    pool.close();
    assert!(versions.active().unwrap().1.evaluate(&x).await.is_none());
    assert!(versions.migrate(&[]).await.is_none());
    assert!(versions.rollback());
    assert!(versions.active().unwrap().1.evaluate(&x).await.is_none());
    assert!(versions.rollback());
    assert_eq!(versions.active().unwrap().0, 1);
    assert!(first.clone().with_pool(pool).evaluate(&x).await.is_none());
    let second = WasmSkill::install(
        "second",
        engine.clone(),
        &[first],
        identity.clone(),
        &test,
        timeout,
    )
    .await
    .unwrap();
    assert_eq!(second.evaluate(&x).await, Some(x));
    assert!(
        WasmSkill::install(
            "bad",
            engine.clone(),
            &[],
            identity,
            &[(json!(1), json!(2))],
            timeout
        )
        .await
        .is_none()
    );
    assert!(
        WasmSkill::install(
            "spin",
            engine.clone(),
            &[],
            spin,
            &test,
            Duration::from_millis(300)
        )
        .await
        .is_none()
    );
    bytes[21] = b'x';
    bytes.extend([10, 6, 1, 4, 0, 32, 0, 11]);
    assert!(
        WasmSkill::install("untrusted", engine, &[], bytes, &test, timeout)
            .await
            .is_none()
    );
}
