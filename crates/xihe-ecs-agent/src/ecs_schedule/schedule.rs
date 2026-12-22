//! 调度器：系统的有序阶段，阶段内部可并发。

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use super::{CommandBuffer, SysResult, WorldView, compute};
use crate::ecs_schedule::access::{Access, BatchAccess};
use crate::ecs_schedule::context::{Boundary, SystemContext};
use crate::ecs_schedule::error::{ScheduleError, SystemError};
use crate::ecs_schedule::system::{Period, System, run_guarded};
use crate::ecs_schedule::work::Work;

/// 一个系统加上调度器所需的元数据。
pub struct SystemSpec {
    /// 唯一标签，用于排序提示与错误报告。
    pub label: Cow<'static, str>,
    /// 系统本身。
    pub system: Box<dyn System>,
    /// 生效的世界访问权限（除非被覆盖，否则是系统声明的副本）。
    pub access: Access,
    /// 节奏覆盖。
    pub period: Option<Period>,
}

impl SystemSpec {
    /// 在 Tokio 阻塞线程池中运行同步计算。并行阶段内不冲突的计算可占用不同 CPU 核。
    /// 闭包只收到声明的列和结构命令缓冲区。已开始的同步闭包会运行到返回才释放列。
    /// 原地修改在释放视图后可见。纯计算批次按注册顺序提交结构命令。
    /// 默认丢弃失败批次尚未提交的命令，启用错误隔离时保留成功成员的命令。
    pub fn compute<F>(label: impl Into<Cow<'static, str>>, access: Access, compute: F) -> Self
    where
        F: Fn(&mut WorldView, &CommandBuffer) -> SysResult + Send + Sync + 'static,
    {
        let label = label.into();
        Self::new(
            label.clone(),
            compute::Compute {
                label,
                access,
                task: std::sync::Arc::new(compute),
            },
        )
    }

    /// 接受任意具体系统，读取它自己的名称与访问权限。
    pub fn new<S: System + 'static>(label: impl Into<Cow<'static, str>>, system: S) -> Self {
        let access = system.access();
        let period = system.period();
        Self {
            label: label.into(),
            system: Box::new(system),
            access,
            period,
        }
    }

    /// 包装一个已装箱的系统。
    pub fn boxed(label: impl Into<Cow<'static, str>>, system: Box<dyn System>) -> Self {
        let access = system.access();
        let period = system.period();
        Self {
            label: label.into(),
            system,
            access,
            period,
        }
    }

    /// 覆盖访问权限声明，例如强制独占。
    pub fn with_access(mut self, access: Access) -> Self {
        self.access = access;
        self
    }

    /// 添加一个声明的读取。
    pub fn reads<T: 'static>(mut self) -> Self {
        self.access = self.access.and_read::<T>();
        self
    }

    /// 添加一个声明的写入。
    pub fn writes<T: 'static>(mut self) -> Self {
        self.access = self.access.and_write::<T>();
        self
    }

    /// 将系统声明为纯读者。
    pub fn read_only(mut self) -> Self {
        self.access = Access::read_only();
        self
    }

    /// 设置节奏。
    pub fn every(mut self, period: Period) -> Self {
        self.period = Some(period);
        self
    }

    /// 毫秒节奏。
    pub fn every_millis(self, millis: u64) -> Self {
        self.every(Period::Time(Duration::from_millis(millis)))
    }

    /// 帧数节奏。
    pub fn every_frames(self, frames: u64) -> Self {
        self.every(Period::Frames(frames))
    }

    /// 系统的标签。
    pub fn name(&self) -> &str {
        &self.label
    }
}

impl std::fmt::Debug for SystemSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SystemSpec")
            .field("label", &self.label)
            .field("access", &self.access)
            .field("period", &self.period)
            .finish()
    }
}

/// 调度器的一个步骤：顺序流水线或并发组。
#[derive(Debug)]
pub enum Stage {
    /// 系统按顺序一个接一个运行。
    Sequential(Vec<SystemSpec>),
    /// 系统同时运行；所有访问权限声明必须兼容。
    Parallel {
        /// 组的名称。
        name: Cow<'static, str>,
        /// 组的成员。
        systems: Vec<SystemSpec>,
    },
}

impl Stage {
    /// 由任意 spec 迭代器构建顺序阶段。
    pub fn sequential<I: IntoIterator<Item = SystemSpec>>(specs: I) -> Self {
        Self::Sequential(specs.into_iter().collect())
    }

    /// 并发阶段。
    pub fn parallel(name: impl Into<Cow<'static, str>>, specs: Vec<SystemSpec>) -> Self {
        Self::Parallel {
            name: name.into(),
            systems: specs,
        }
    }

    /// 阶段的成员。
    pub fn systems(&self) -> &[SystemSpec] {
        match self {
            Self::Sequential(specs) => specs,
            Self::Parallel { systems, .. } => systems,
        }
    }

    /// 阶段的可变成员。
    pub fn systems_mut(&mut self) -> &mut Vec<SystemSpec> {
        match self {
            Self::Sequential(specs) => specs,
            Self::Parallel { systems, .. } => systems,
        }
    }

    /// 阶段名称：第一个标签，或并行组的名称。
    pub fn name(&self) -> &str {
        match self {
            Self::Sequential(specs) => specs.first().map_or("empty", |spec| &spec.label),
            Self::Parallel { name, .. } => name,
        }
    }

    /// 并发阶段时为 `true`。
    pub fn is_parallel(&self) -> bool {
        matches!(self, Self::Parallel { .. })
    }

    /// 阶段中系统的数量。
    pub fn len(&self) -> usize {
        self.systems().len()
    }

    /// 阶段不运行任何东西时为 `true`。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Flush {
    Frame,
    Stage,
    Manual,
}

/// 可选的逐帧调度计时，不包括驱动器在帧之间的等待。
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameTiming {
    /// 本次 schedule 执行耗时，包含系统、命令提交和等待。
    pub elapsed: Duration,
    /// 各阶段筛选可执行系统的总耗时，不含系统本身。
    pub selection: Duration,
    /// 通过周期与隔离筛选的系统数。
    pub due: usize,
}

/// 有序的系统，由驱动器每帧执行一次。
///
/// 各阶段按顺序运行；在 [`Stage::Parallel`] 内部，成员用 `join_all`
/// 一起轮询，因此等待 LLM 响应的智能体不会拖住其他智能体。
/// 默认在帧末统一提交命令。后续阶段声明了对待修改组件分片的访问时，
/// 在该阶段开始前先提交已有命令。其他同帧依赖可显式调用 SystemContext::apply_commands。
#[derive(Debug)]
pub struct Schedule {
    timing: Option<FrameTiming>,
    stages: Vec<Stage>,
    // 编排时确定每个并行阶段的访问并集，仅在部分系统到期时临时缩小。
    batch_access: HashMap<usize, BatchAccess>,
    last_run: HashMap<Cow<'static, str>, tokio::time::Instant>,
    // on_wake 的帧周期跨运行预算延续，不受普通 run 或独立调度影响。
    event_frame: u64,
    flush: Flush,
    isolate: bool,
    failed: HashSet<String>,
}

impl Default for Schedule {
    fn default() -> Self {
        Self::new()
    }
}

impl Schedule {
    /// 默认在帧末刷新命令的空调度器。
    pub fn new() -> Self {
        Self {
            timing: None,
            stages: Vec::new(),
            batch_access: HashMap::new(),
            last_run: HashMap::new(),
            event_frame: 0,
            flush: Flush::Frame,
            isolate: false,
            failed: HashSet::new(),
        }
    }

    /// 启用或关闭逐帧计时。默认关闭，启用时从零开始。
    pub fn profile_frames(&mut self, enabled: bool) -> &mut Self {
        self.timing = enabled.then(FrameTiming::default);
        self
    }

    /// 最近一次成功执行的调度耗时。
    pub fn frame_timing(&self) -> Option<FrameTiming> {
        self.timing
    }

    /// 选择启用对失败系统的遏制：它被记录并在本次运行的剩余部分被跳过，
    /// 而不是中止其他每个系统与智能体。默认仍是快速失败，
    /// 因此坏系统仍会作为错误浮现。
    pub fn isolate_system_errors(&mut self) -> &mut Self {
        self.isolate = true;
        self
    }

    /// 失败并被隔离的系统的标签，按排序顺序。
    pub fn failed_labels(&self) -> Vec<String> {
        let mut labels: Vec<String> = self.failed.iter().cloned().collect();
        labels.sort();
        labels
    }

    /// 兼容需要每个阶段后立即看到新实体或任意闭包写入的流水线。
    pub fn with_stage_command_flush(mut self) -> Self {
        self.flush = Flush::Stage;
        self
    }

    /// 禁用自动命令刷新，由调用方负责提交。
    pub fn without_command_flush(mut self) -> Self {
        self.flush = Flush::Manual;
        self
    }

    /// 向当前顺序阶段追加一个系统。
    pub fn add(&mut self, spec: SystemSpec) -> &mut Self {
        match self.stages.last_mut() {
            Some(Stage::Sequential(specs)) => specs.push(spec),
            _ => self.stages.push(Stage::Sequential(vec![spec])),
        }
        self
    }

    /// 将多个系统作为一个顺序阶段追加。
    pub fn add_all<I: IntoIterator<Item = SystemSpec>>(&mut self, specs: I) -> &mut Self {
        let stage = Stage::sequential(specs);
        if !stage.is_empty() {
            self.stages.push(stage);
        }
        self
    }

    /// 按注册顺序将相邻、互不冲突的同步计算编为一个并发阶段。
    /// 遇到读写冲突或异步系统就划分阶段。结构命令默认跨独立阶段累积到帧末。
    /// 未声明的同帧结构依赖需要显式提交或逐阶段提交模式。
    pub fn plan(
        &mut self,
        name: impl Into<Cow<'static, str>>,
        specs: impl IntoIterator<Item = SystemSpec>,
    ) -> &mut Self {
        let name = name.into();
        let mut group = Vec::new();
        let mut union = Access::empty();
        for spec in specs {
            let dynamic = spec.system.compute_task().is_none();
            if !group.is_empty() && (dynamic || union.conflicts(&spec.access)) {
                self.push_batch(
                    name.clone(),
                    std::mem::take(&mut group),
                    std::mem::take(&mut union),
                );
            }
            if dynamic {
                self.stages.push(Stage::Sequential(vec![spec]));
            } else {
                union = union.merged(&spec.access);
                group.push(spec);
            }
        }
        if !group.is_empty() {
            self.push_batch(name, group, union);
        }
        self
    }

    fn push_batch(&mut self, name: Cow<'static, str>, systems: Vec<SystemSpec>, union: Access) {
        let batch = BatchAccess::new(union, systems.iter().map(|s| &s.access));
        self.batch_access.insert(self.stages.len(), batch);
        self.stages.push(Stage::parallel(name, systems));
    }

    /// 追加一个并发阶段，拒绝冲突的访问权限声明。
    pub fn parallel<I: IntoIterator<Item = SystemSpec>>(
        &mut self,
        name: impl Into<Cow<'static, str>>,
        specs: I,
    ) -> Result<&mut Self, ScheduleError> {
        let name = name.into();
        let systems: Vec<SystemSpec> = specs.into_iter().collect();
        if systems.is_empty() {
            return Err(ScheduleError::EmptyStage {
                stage: name.to_string(),
            });
        }
        for (left_index, left) in systems.iter().enumerate() {
            for right in systems[left_index + 1..].iter() {
                if left.access.conflicts(&right.access) {
                    return Err(ScheduleError::Conflict {
                        stage: name.to_string(),
                        left: left.label.to_string(),
                        right: right.label.to_string(),
                    });
                }
            }
        }
        let union = systems
            .iter()
            .fold(Access::empty(), |union, spec| union.merged(&spec.access));
        self.push_batch(name, systems, union);
        Ok(self)
    }

    /// 在 `label` 正前方插入一个系统。
    pub fn insert_before(
        &mut self,
        label: &str,
        spec: SystemSpec,
    ) -> Result<&mut Self, ScheduleError> {
        let (stage, offset) = self.locate(label)?;
        self.insert_at(stage, offset, spec)
    }

    /// 在 `label` 正后方插入一个系统。
    pub fn insert_after(
        &mut self,
        label: &str,
        spec: SystemSpec,
    ) -> Result<&mut Self, ScheduleError> {
        let (stage, offset) = self.locate(label)?;
        self.insert_at(stage, offset + 1, spec)
    }

    fn insert_at(
        &mut self,
        stage: usize,
        offset: usize,
        spec: SystemSpec,
    ) -> Result<&mut Self, ScheduleError> {
        if let Stage::Parallel { name, systems } = &self.stages[stage]
            && let Some(other) = systems
                .iter()
                .find(|other| other.access.conflicts(&spec.access))
        {
            return Err(ScheduleError::Conflict {
                stage: name.to_string(),
                left: other.label.to_string(),
                right: spec.label.to_string(),
            });
        }
        self.stages[stage].systems_mut().insert(offset, spec);
        if let Some(batch) = self.batch_access.get_mut(&stage) {
            let systems = self.stages[stage].systems();
            let union = std::mem::take(&mut batch.union).merged(&systems[offset].access);
            *batch = BatchAccess::new(union, systems.iter().map(|s| &s.access));
        }
        Ok(self)
    }

    /// 某标签的 `(阶段索引, 阶段内索引)`。
    fn locate(&self, label: &str) -> Result<(usize, usize), ScheduleError> {
        for (stage_index, stage) in self.stages.iter().enumerate() {
            if let Some(offset) = stage
                .systems()
                .iter()
                .position(|spec| spec.label.as_ref() == label)
            {
                return Ok((stage_index, offset));
            }
        }
        Err(ScheduleError::UnknownLabel {
            label: label.to_string(),
        })
    }

    /// 此调度器的各阶段。
    pub fn stages(&self) -> &[Stage] {
        &self.stages
    }

    /// 没有调度任何东西时为 `true`。
    pub fn is_empty(&self) -> bool {
        self.stages.iter().all(Stage::is_empty)
    }

    /// 已调度系统的数量。
    pub fn len(&self) -> usize {
        self.stages.iter().map(Stage::len).sum()
    }

    /// 按执行顺序的标签。
    pub fn labels(&self) -> Vec<Cow<'static, str>> {
        self.stages
            .iter()
            .flat_map(|stage| stage.systems())
            .map(|spec| spec.label.clone())
            .collect()
    }

    /// 追加 `other` 的每个阶段。
    pub fn merge(&mut self, other: Schedule) -> &mut Self {
        let offset = self.stages.len();
        self.batch_access.extend(
            other
                .batch_access
                .into_iter()
                .map(|(idx, union)| (offset + idx, union)),
        );
        self.stages.extend(other.stages);
        self
    }

    /// 移除每个阶段与节奏时间戳。
    pub fn clear(&mut self) -> &mut Self {
        self.stages.clear();
        self.batch_access.clear();
        self.last_run.clear();
        self.event_frame = 0;
        self
    }

    /// 遇到重复标签、空阶段与并行冲突时失败。
    pub fn validate(&self) -> Result<(), ScheduleError> {
        let mut seen: HashMap<&str, usize> = HashMap::new();
        for (stage_index, stage) in self.stages.iter().enumerate() {
            if stage.is_empty() {
                return Err(ScheduleError::EmptyStage {
                    stage: format!("{stage_index}:{}", stage.name()),
                });
            }
            for spec in stage.systems() {
                if let Some(first) = seen.insert(spec.label.as_ref(), stage_index) {
                    let _ = first;
                    return Err(ScheduleError::DuplicateLabel {
                        label: spec.label.to_string(),
                    });
                }
            }
            if let Stage::Parallel { name, systems } = stage {
                for (left_index, left) in systems.iter().enumerate() {
                    for right in systems[left_index + 1..].iter() {
                        if left.access.conflicts(&right.access) {
                            return Err(ScheduleError::Conflict {
                                stage: name.to_string(),
                                left: left.label.to_string(),
                                right: right.label.to_string(),
                            });
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// 运行每个到期的系统，然后刷新排队的命令。
    pub async fn execute(&mut self, ctx: &SystemContext) -> Result<(), SystemError> {
        self.execute_frame(ctx).await.map(|_| ())
    }

    /// 有积压的帧周期处理器需要继续推进帧，时间周期处理器可睡到下次到期。
    pub(crate) fn next_wake(&mut self) -> Option<tokio::time::Instant> {
        self.stages
            .iter_mut()
            .flat_map(Stage::systems_mut)
            .filter_map(|spec| {
                let period = spec.period?;
                let timer = matches!(period,Period::Time(t) if !t.is_zero())
                    && spec.system.wake_when_idle();
                if self.failed.contains(spec.label.as_ref())
                    || (!timer && spec.system.deferred_wakes()?.is_empty())
                {
                    return None;
                }
                match (period, self.last_run.get(&spec.label)) {
                    (Period::Time(duration), Some(last)) => last.checked_add(duration),
                    _ => Some(tokio::time::Instant::now()),
                }
            })
            .min()
    }

    /// 正常停止仍是成功。另行告知驱动器是否有系统或阶段因停止而跳过。
    pub(crate) async fn execute_frame(&mut self, ctx: &SystemContext) -> Result<bool, SystemError> {
        #[cfg(feature = "persist")]
        let ctx = &{
            let mut scoped = ctx.clone();
            scoped.extend_effect_barriers(
                self.stages
                    .iter()
                    .flat_map(Stage::systems)
                    .filter_map(|spec| spec.system.effect_barrier()),
            );
            scoped
        };
        let started = self.timing.map(|_| std::time::Instant::now());
        let mut timing = FrameTiming::default();
        let frame = ctx.frame_number();
        if ctx.woken.is_some() {
            self.event_frame = self.event_frame.wrapping_add(1);
        }
        let event = ctx.woken.as_deref().map(|ids| (self.event_frame, ids));
        tracing::debug!(frame, stages = self.stages.len(), "executing schedule");
        let mut newly_failed: Vec<String> = Vec::new();
        let mut deferred = Vec::new();
        let mut boundary = Arc::<Boundary>::default();
        let mut completed = true;
        let stage_count = self.stages.len();
        for (index, stage) in self.stages.iter_mut().enumerate() {
            let selection = started.map(|_| std::time::Instant::now());
            let flags = cadence(
                &self.last_run,
                &self.failed,
                stage.systems_mut(),
                frame,
                event,
                |member| deferred.push((index, member)),
            );
            if let Some(start) = selection {
                timing.selection += start.elapsed();
                timing.due += flags.iter().filter(|due| **due).count();
            }
            match stage {
                Stage::Sequential(specs) => {
                    if index > 0
                        && self.flush == Flush::Frame
                        && specs
                            .iter()
                            .zip(&flags)
                            .any(|(spec, due)| *due && ctx.commands.required_by(&spec.access))
                    {
                        Boundary::commit(&mut boundary, ctx).await?;
                    }
                    let mut pending = specs.iter_mut().zip(flags);
                    while let Some((spec, is_due)) = pending.next() {
                        if !is_due {
                            continue;
                        }
                        let mut scoped = ctx.for_system(&spec.access);
                        if self.flush == Flush::Frame && !self.isolate {
                            if boundary.required_by(&spec.access) {
                                Boundary::commit(&mut boundary, ctx).await?;
                            }
                            scoped.boundary = Arc::downgrade(&boundary);
                        }
                        mark_started(&mut self.last_run, spec);
                        if let Err(error) = run_guarded(&spec.label, spec.system.run(scoped)).await
                        {
                            if self.isolate {
                                tracing::warn!(system = %spec.label, %error, "system failed; isolated");
                                newly_failed.push(spec.label.to_string());
                                release_work(ctx, spec.system.name()).await;
                            } else {
                                return Err(error);
                            }
                        }
                        if ctx.is_stopping() {
                            completed = !pending.any(|(_, due)| due);
                            break;
                        }
                    }
                }
                Stage::Parallel { systems, .. } => {
                    let count = systems.len();
                    let mut due: Vec<_> = systems
                        .iter_mut()
                        .zip(flags)
                        .filter_map(|(spec, flag)| flag.then_some(spec))
                        .collect();
                    let subset;
                    let batch = if due.len() == count {
                        &self.batch_access[&index]
                    } else {
                        let union = due
                            .iter()
                            .fold(Access::empty(), |union, spec| union.merged(&spec.access));
                        subset = BatchAccess::new(union, due.iter().map(|s| &s.access));
                        &subset
                    };
                    let access = &batch.union;
                    if self.flush == Flush::Frame
                        && (boundary.required_by(access)
                            || index > 0 && ctx.commands.required_by(access))
                    {
                        Boundary::commit(&mut boundary, ctx).await?;
                    }
                    for spec in &due {
                        mark_started(&mut self.last_run, spec);
                    }
                    let results = compute::run_parallel(&mut due, ctx, batch, self.isolate).await;
                    for (spec, result) in due.into_iter().zip(results) {
                        let label = &spec.label;
                        let owner = spec.system.name();
                        if let Err(error) = result {
                            if self.isolate {
                                tracing::warn!(system = %label, %error, "system failed; isolated");
                                newly_failed.push(label.to_string());
                                release_work(ctx, owner).await;
                            } else {
                                return Err(error);
                            }
                        }
                    }
                }
            }
            if self.flush == Flush::Stage {
                ctx.apply_commands().await;
            }
            if ctx.is_stopping() {
                completed &= index + 1 == stage_count;
                break;
            }
        }
        if self.flush == Flush::Frame {
            Boundary::commit(&mut boundary, ctx).await?;
        }
        // 失败、中断和取消的批次由驱动器整体放回，不能在处理器中再留一份。
        if completed {
            for (stage, member) in deferred {
                let spec = &mut self.stages[stage].systems_mut()[member];
                if let Some(pending) = spec.system.deferred_wakes() {
                    pending.extend(ctx.woken());
                }
            }
        }
        self.failed.extend(newly_failed);
        if let Some(start) = started {
            timing.elapsed = start.elapsed();
            self.timing = Some(timing);
        }
        Ok(completed)
    }
}

/// 释放刚被隔离的系统所认领的工作。被隔离的系统在本次运行的剩余部分
/// 被跳过，因此它再也无法落定自己的标签；若继续认领，它们会让驱动器
/// 保持唤醒直到帧预算耗尽。所有者是系统的 `name()`，即生产者声明的
/// 那个名字，它可能与注册标签不同。
async fn release_work(ctx: &SystemContext, owner: &str) {
    ctx.world
        .with_resource_or_default::<Work, _>(|work| work.release_owner(owner))
        .await;
}

/// 预检只记录需要延后投递的处理器，真正分派才更新时间戳。
fn cadence(
    last_run: &HashMap<Cow<'static, str>, tokio::time::Instant>,
    failed: &HashSet<String>,
    specs: &mut [SystemSpec],
    frame: u64,
    event: Option<(u64, &[crate::Entity])>,
    mut defer: impl FnMut(usize),
) -> Vec<bool> {
    specs
        .iter_mut()
        .enumerate()
        .map(|(member, spec)| {
            if failed.contains(spec.label.as_ref()) {
                return false;
            }
            let Some(period) = spec.period else {
                return true;
            };
            let due = |frame: u64| match period {
                Period::Frames(every) => every <= 1 || frame.is_multiple_of(every),
                Period::Time(duration) => last_run
                    .get(&spec.label)
                    .is_none_or(|previous| previous.elapsed() >= duration),
            };
            let Some(pending) = spec.system.deferred_wakes() else {
                return due(frame)
                    || (event.is_some()
                        && matches!(period, Period::Time(_))
                        && spec.system.run_on_event());
            };
            let Some((event_frame, ids)) = event else {
                return false;
            };
            if !due(event_frame) {
                if !ids.is_empty() {
                    defer(member);
                }
                return false;
            }
            !ids.is_empty() || !pending.is_empty()
        })
        .collect()
}

fn mark_started(
    last_run: &mut HashMap<Cow<'static, str>, tokio::time::Instant>,
    spec: &SystemSpec,
) {
    if matches!(spec.period, Some(Period::Time(_))) {
        last_run.insert(spec.label.clone(), tokio::time::Instant::now());
    }
}

/// 将一组固定系统运行一次的调度器，便于用于测试与一次性流水线。
pub fn one_shot<I: IntoIterator<Item = SystemSpec>>(specs: I) -> Schedule {
    let mut schedule = Schedule::new();
    schedule.add_all(specs);
    schedule
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ecs_schedule::context::WorldHandle;
    use crate::ecs_schedule::system::system;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct A;
    struct B;

    fn counting(name: &'static str, counter: Arc<AtomicU64>, access: Access) -> SystemSpec {
        SystemSpec::new(
            name,
            system(name, move |_ctx: SystemContext| {
                let counter = counter.clone();
                async move {
                    counter.fetch_add(1, Ordering::Relaxed);
                    Ok(())
                }
            })
            .with_access(access),
        )
    }

    #[tokio::test]
    async fn sequential_stages_keep_declaration_order() {
        let order = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut schedule = Schedule::new();
        for name in ["first", "second", "third"] {
            let order = order.clone();
            schedule.add(SystemSpec::new(
                name,
                system(name, move |_ctx: SystemContext| {
                    let order = order.clone();
                    async move {
                        order.lock().unwrap().push(name);
                        Ok(())
                    }
                }),
            ));
        }
        let ctx = SystemContext::new(WorldHandle::empty());
        schedule.execute(&ctx).await.unwrap();
        assert_eq!(*order.lock().unwrap(), vec!["first", "second", "third"]);
    }

    #[tokio::test]
    async fn parallel_members_wait_for_each_other() {
        // 只有当两个系统被并发轮询时，2 的屏障才会解除。
        let gate = Arc::new(tokio::sync::Barrier::new(2));
        let mut schedule = Schedule::new();
        let specs = ["left", "right"].map(|name| {
            let gate = gate.clone();
            SystemSpec::new(
                name,
                system(name, move |_ctx: SystemContext| {
                    let gate = gate.clone();
                    async move {
                        gate.wait().await;
                        Ok(())
                    }
                })
                .reads::<A>(),
            )
        });
        schedule.parallel("readers", specs).unwrap();
        let ctx = SystemContext::new(WorldHandle::empty());
        let result = tokio::time::timeout(Duration::from_secs(2), schedule.execute(&ctx)).await;
        result.expect("read-only systems run concurrently").unwrap();

        // 同一对系统，声明为独占，必须在一开始就被拒绝
        let mut strict = Schedule::new();
        let error = strict
            .parallel(
                "writers",
                ["x", "y"].map(|name| {
                    SystemSpec::new(name, system(name, |_c: SystemContext| async { Ok(()) }))
                }),
            )
            .unwrap_err();
        assert!(matches!(error, ScheduleError::Conflict { .. }));
    }

    #[tokio::test]
    async fn parallel_rejects_conflicting_access() {
        let counter = Arc::new(AtomicU64::new(0));
        let mut schedule = Schedule::new();
        let error = schedule
            .parallel(
                "bad",
                [
                    counting("writer", counter.clone(), Access::write::<A>()),
                    counting("reader", counter.clone(), Access::read::<A>()),
                ],
            )
            .unwrap_err();
        assert!(matches!(error, ScheduleError::Conflict { .. }));
        assert!(schedule.is_empty());
    }

    #[tokio::test]
    async fn frame_and_time_cadence() {
        let counter = Arc::new(AtomicU64::new(0));
        let mut schedule = Schedule::new();
        schedule.add(counting("half", counter.clone(), Access::empty()).every_frames(2));
        schedule.add(counting("slow", counter.clone(), Access::empty()).every_millis(40));

        let ctx = SystemContext::new(WorldHandle::empty());
        // 帧 0：两者都到期
        schedule.execute(&ctx).await.unwrap();
        assert_eq!(counter.load(Ordering::Relaxed), 2);
        // 帧 1：只有 2 帧节奏被跳过，计时器尚未到期
        ctx.advance_frame();
        counter.store(0, Ordering::Relaxed);
        schedule.execute(&ctx).await.unwrap();
        assert_eq!(counter.load(Ordering::Relaxed), 0);
        // 时间窗口过后两者再次到期：帧 2 匹配 2 帧节奏，
        // 且 60ms 超过 40ms 周期
        tokio::time::sleep(Duration::from_millis(60)).await;
        ctx.advance_frame();
        schedule.execute(&ctx).await.unwrap();
        assert_eq!(counter.load(Ordering::Relaxed), 2);
        // 帧 3 跳过 2 帧系统，计时器尚未到期
        counter.store(0, Ordering::Relaxed);
        ctx.advance_frame();
        schedule.execute(&ctx).await.unwrap();
        assert_eq!(counter.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn errors_stop_the_schedule() {
        let seen = Arc::new(AtomicU64::new(0));
        let mut schedule = Schedule::new();
        schedule.add(SystemSpec::new(
            "boom",
            system("boom", |_ctx: SystemContext| async move {
                Err(SystemError::new("boom", "no api key"))
            }),
        ));
        let seen_late = seen.clone();
        schedule.add(SystemSpec::new(
            "late",
            system("late", move |_ctx: SystemContext| {
                let seen_late = seen_late.clone();
                async move {
                    seen_late.fetch_add(1, Ordering::Relaxed);
                    Ok(())
                }
            }),
        ));
        let ctx = SystemContext::new(WorldHandle::empty());
        let error = schedule.execute(&ctx).await.unwrap_err();
        assert_eq!(error.reason, "no api key");
        assert_eq!(seen.load(Ordering::Relaxed), 0, "later systems are skipped");
    }

    #[tokio::test]
    async fn isolation_contains_a_failing_parallel_member() {
        let healthy = Arc::new(AtomicU64::new(0));
        let mut schedule = Schedule::new();
        schedule
            .parallel(
                "workers",
                [
                    SystemSpec::new(
                        "boom",
                        system("boom", |_ctx: SystemContext| async { panic!("exploded") }),
                    )
                    .with_access(Access::read::<A>()),
                    counting("healthy", healthy.clone(), Access::read::<A>()),
                ],
            )
            .unwrap();
        schedule.isolate_system_errors();
        let ctx = SystemContext::new(WorldHandle::empty());

        schedule
            .execute(&ctx)
            .await
            .expect("a bad member must not abort the group");
        assert_eq!(
            healthy.load(Ordering::Relaxed),
            1,
            "the healthy member still ran"
        );
        assert_eq!(schedule.failed_labels(), vec!["boom".to_string()]);

        // 失败的成员在后续帧被跳过，健康的成员继续运行。
        ctx.advance_frame();
        schedule.execute(&ctx).await.unwrap();
        assert_eq!(healthy.load(Ordering::Relaxed), 2);
        assert_eq!(schedule.failed_labels(), vec!["boom".to_string()]);
    }

    #[tokio::test]
    async fn a_failing_parallel_member_still_aborts_by_default() {
        let healthy = Arc::new(AtomicU64::new(0));
        let mut schedule = Schedule::new();
        schedule
            .parallel(
                "workers",
                [
                    SystemSpec::new(
                        "boom",
                        system("boom", |_ctx: SystemContext| async { panic!("exploded") }),
                    )
                    .with_access(Access::read::<A>()),
                    counting("healthy", healthy.clone(), Access::read::<A>()),
                ],
            )
            .unwrap();
        let ctx = SystemContext::new(WorldHandle::empty());
        assert!(
            schedule.execute(&ctx).await.is_err(),
            "fail-fast remains the default"
        );
        assert!(schedule.failed_labels().is_empty());
    }

    #[tokio::test]
    async fn isolation_releases_work_under_the_system_name_not_the_label() {
        let mut schedule = Schedule::new();
        schedule.add(SystemSpec::new(
            "route",
            system("route-task", |ctx: SystemContext| async move {
                ctx.with_world_mut(|world| {
                    Work::ensure(world).set_owned("agents", true, "route-task")
                })
                .await;
                Err(SystemError::new("route-task", "no api key"))
            }),
        ));
        schedule.isolate_system_errors();
        let ctx = SystemContext::new(WorldHandle::empty());
        schedule.execute(&ctx).await.unwrap();
        assert_eq!(schedule.failed_labels(), vec!["route".to_string()]);
        let busy = ctx
            .with_world(|world| {
                world
                    .resource::<Work>()
                    .map(|work| work.is_busy())
                    .unwrap_or(false)
            })
            .await;
        assert!(
            !busy,
            "work is released under the system name, not the registration label"
        );
    }

    #[tokio::test]
    async fn isolation_releases_a_parallel_members_work_under_its_name() {
        let mut schedule = Schedule::new();
        schedule
            .parallel(
                "workers",
                [
                    SystemSpec::new(
                        "route",
                        system("route-task", |ctx: SystemContext| async move {
                            ctx.with_world_mut(|world| {
                                Work::ensure(world).set_owned("agents", true, "route-task")
                            })
                            .await;
                            Err(SystemError::new("route-task", "boom"))
                        }),
                    )
                    .with_access(Access::read::<A>()),
                    counting("healthy", Arc::new(AtomicU64::new(0)), Access::read::<A>()),
                ],
            )
            .unwrap();
        schedule.isolate_system_errors();
        let ctx = SystemContext::new(WorldHandle::empty());
        schedule.execute(&ctx).await.unwrap();
        let busy = ctx
            .with_world(|world| {
                world
                    .resource::<Work>()
                    .map(|work| work.is_busy())
                    .unwrap_or(false)
            })
            .await;
        assert!(!busy, "the failing parallel member's work is released");
    }

    #[tokio::test]
    async fn commands_flush_between_stages() {
        let mut schedule = Schedule::new();
        schedule.add(SystemSpec::new(
            "spawn",
            system("spawn", |ctx: SystemContext| async move {
                ctx.enqueue(|world| {
                    world.spawn();
                });
                Ok(())
            })
            .read_only(),
        ));
        let ctx = SystemContext::new(WorldHandle::empty());
        schedule.execute(&ctx).await.unwrap();
        assert_eq!(
            ctx.with_world(|world| world.len()).await,
            1,
            "queued command was applied at the boundary"
        );
    }

    #[test]
    fn ordering_helpers_and_validation() {
        let counter = Arc::new(AtomicU64::new(0));
        let mut schedule = Schedule::new();
        schedule.add(counting("a", counter.clone(), Access::empty()));
        schedule.add(counting("b", counter.clone(), Access::empty()));
        schedule
            .insert_after("a", counting("a1", counter.clone(), Access::empty()))
            .unwrap();
        schedule
            .insert_before("b", counting("b0", counter.clone(), Access::empty()))
            .unwrap();
        assert_eq!(
            schedule.labels(),
            ["a", "a1", "b0", "b"]
                .iter()
                .map(|name| (*name).to_string().into())
                .collect::<Vec<Cow<'static, str>>>()
        );
        schedule.validate().unwrap();

        let duplicate = SystemSpec::new(
            "a",
            crate::ecs_schedule::system::system("a", |_c: SystemContext| async { Ok(()) }),
        );
        schedule.add(duplicate);
        assert!(matches!(
            schedule.validate(),
            Err(ScheduleError::DuplicateLabel { .. })
        ));
        assert!(matches!(
            schedule.insert_before("missing", counting("x", counter.clone(), Access::empty())),
            Err(ScheduleError::UnknownLabel { .. })
        ));
    }

    #[tokio::test]
    async fn one_shot_runs_each_system_once() {
        let counter = Arc::new(AtomicU64::new(0));
        let mut schedule = one_shot([
            counting("a", counter.clone(), Access::read::<A>()),
            counting("b", counter.clone(), Access::write::<B>()),
        ]);
        let ctx = SystemContext::new(WorldHandle::empty());
        schedule.execute(&ctx).await.unwrap();
        assert_eq!(counter.load(Ordering::Relaxed), 2);
    }
}
