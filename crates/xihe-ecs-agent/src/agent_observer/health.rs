//! 仅含数值的任务指标，可交给本地监控与 Prometheus textfile collector。
use super::Snapshot;
use std::{
    collections::VecDeque,
    io::{self, Write},
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// 单个运行时的无正文指标。窗口最多保留最近 128 个任务。
#[derive(Debug, Default, Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeHealth {
    /// 本次取样的 Unix 时间戳（秒）。
    pub timestamp: u64,
    /// 观察到的任务总数。
    pub tasks: u64,
    /// 窗口内样本数。
    pub window: usize,
    /// 窗口内的失败数。
    pub failures: usize,
    /// 端到端第 95 百分位耗时，包含等待。
    pub p95_ms: u64,
    /// 失败率或时延达到宿主配置的告警条件。
    pub alert: bool,
    /// 当前 Observer 的累计计数器。
    pub counters: Snapshot,
}

/// 在执行结束后取样。可跨多次任务使用，保留固定大小的时延窗口。
pub struct RuntimeMonitor {
    recent: VecDeque<(u64, bool)>,
    tasks: u64,
    latency: Duration,
    max_failure_percent: u8,
}
impl RuntimeMonitor {
    /// 当 P95 或失败比例超过对应上限时告警。
    pub fn new(latency: Duration, max_failure_percent: u8) -> Self {
        Self {
            recent: VecDeque::new(),
            tasks: 0,
            latency,
            max_failure_percent: max_failure_percent.min(100),
        }
    }
    /// 记录一次任务，并返回可导出的汇总。
    pub fn observe(&mut self, counters: Snapshot, elapsed: Duration, ok: bool) -> RuntimeHealth {
        if self.recent.len() == 128 {
            self.recent.pop_front();
        }
        self.tasks = self.tasks.saturating_add(1);
        self.recent
            .push_back((u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX), !ok));
        let window = self.recent.len();
        let failures = self.recent.iter().filter(|(_, f)| *f).count();
        let mut samples: Vec<_> = self.recent.iter().map(|(ms, _)| *ms).collect();
        let p95_ms = *samples
            .select_nth_unstable((window * 95).div_ceil(100) - 1)
            .1;
        let alert = u128::from(p95_ms) > self.latency.as_millis()
            || failures * 100 > window * usize::from(self.max_failure_percent);
        if alert {
            tracing::warn!(window, failures, p95_ms, "runtime threshold exceeded")
        }
        RuntimeHealth {
            timestamp: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            tasks: self.tasks,
            window,
            failures,
            p95_ms,
            alert,
            counters,
        }
    }
}

impl RuntimeHealth {
    /// 在宿主指定的已有目录内原子替换 xihe.json 和 xihe.prom。每个目录仅供一个生产者使用。
    pub fn publish(&self, dir: &Path) -> io::Result<()> {
        let write = |name: &str, data: &[u8]| -> io::Result<()> {
            let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
            tmp.write_all(data)?;
            tmp.persist(dir.join(name))?;
            Ok(())
        };
        write("xihe.json", &serde_json::to_vec(self)?)?;
        let mut out = Vec::new();
        for (name, n) in serde_json::to_value(self.counters)?.as_object().unwrap() {
            writeln!(out, "xihe_{name}_total {n}")?;
        }
        writeln!(
            out,
            "xihe_tasks_total {}\nxihe_window_size {}\nxihe_window_failures {}\nxihe_p95_ms {}\nxihe_alert {}\nxihe_last_update_seconds {}",
            self.tasks,
            self.window,
            self.failures,
            self.p95_ms,
            u8::from(self.alert),
            self.timestamp
        )?;
        write("xihe.prom", &out)
    }
}
#[test]
fn window_expires_and_export_contains_only_counters() {
    let dir = tempfile::tempdir().unwrap();
    let mut monitor = RuntimeMonitor::new(Duration::from_secs(1), 0);
    let first = monitor.observe(Snapshot::default(), Duration::from_secs(2), false);
    assert!(first.alert);
    first.publish(dir.path()).unwrap();
    let mut h = first;
    for _ in 0..128 {
        h = monitor.observe(Snapshot::default(), Duration::from_millis(100), true)
    }
    h.publish(dir.path()).unwrap();
    assert!(!h.alert);
    assert_eq!(h.p95_ms, 100);
    assert!(
        std::fs::read_to_string(dir.path().join("xihe.prom"))
            .unwrap()
            .contains("xihe_tasks_total 129\n")
    );
    let copy: RuntimeHealth =
        serde_json::from_slice(&std::fs::read(dir.path().join("xihe.json")).unwrap()).unwrap();
    assert_eq!(copy.tasks, 129)
}
