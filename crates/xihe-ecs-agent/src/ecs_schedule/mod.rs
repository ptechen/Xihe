//! # xihe_ecs_agent::ecs_schedule
//!
//! Xihe ECS 的异步执行：[`System`] trait、声明的 [`Access`]、
//! 带并发阶段的 [`Schedule`]、延迟的 [`Command`] 以及类型化的
//! [`MessageBus`]。
//!
//! ## 并发如何工作
//!
//! [`Schedule::plan`] 按声明顺序将相邻、无冲突的同步计算分批，遇到异步系统
//! 或数据冲突就建立阶段边界。[`Schedule::parallel`] 仍可手动指定并发组。
//!
//! * [`Shard::of`] 根据实体槽位选取分片，同一组件类型的不同分片可同时写入。
//!   整列声明覆盖所有分片。资源与同类型组件可分别声明。
//! * 同步计算批次开始时一次移交所需数据。写者独占，读者共享。
//!   [`SystemSpec::compute`] 的闭包在线程池中执行，期间无需申请组件或资源锁。
//! * 异步系统用 [`SystemContext::with_view`] 在同步闭包内访问声明的数据。
//!   等待外部 I/O 或再次借用前须释放 [`SystemContext::view`] 返回的视图。
//! * 数据交接只锁定涉及的组件分片和资源，所有视图引用当前发布的列目录。
//!   [`CommandBuffer`] 的结构变更在帧末统一提交，有已声明依赖的后续阶段会先提交。
//!   自定义命令有同帧依赖时可调用 [`SystemContext::apply_commands`]，或使用
//!   [`Schedule::with_stage_command_flush`]。
//! * 已知目标的结构命令只移交涉及的分片，首次注册资源可直接发布新目录。
//!   任意闭包、自定义 Bundle、重复争用后的回退和 [`SystemContext::with_world_mut`]
//!   需要等待全部旧视图归还。并行成员的延迟命令在阶段结束时按注册顺序合并。
//!
//! ```
//! use xihe_ecs_agent::{Access, Schedule, Shard, SystemContext, SystemSpec, World, WorldHandle};
//!
//! #[derive(Debug)]
//! struct Position(i32);
//! struct Velocity(i32);
//!
//! # tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
//! let mut world = World::new();
//! let entity = world.spawn_with((Position(1), Velocity(2)));
//! world.insert_resource(0_u64);
//! let ctx = SystemContext::new(WorldHandle::new(world));
//! let mut schedule = Schedule::new();
//! let updates = Shard::all().map(|shard| {
//!     SystemSpec::compute(format!("move-{}", shard.index()), Access::write_shard::<Position>(shard)
//!         .and_read_shard::<Velocity>(shard), |view, _| {
//!         view.edit_with::<Position, _>(|e, p, other| {
//!             if let Some(v) = other.get::<Velocity>(e) { p.0 += v.0; }
//!         });
//!         Ok(())
//!     })
//! });
//! let count = SystemSpec::compute("count", Access::read_component::<Position>()
//!     .and_write_resource::<u64>(), |view, _| {
//!         *view.resource_mut::<u64>().unwrap() = view.count::<Position>() as u64;
//!         Ok(())
//!     });
//! schedule.plan("update", updates.chain([count]));
//! assert_eq!(schedule.stages().len(), 2);
//! schedule.execute(&ctx).await.unwrap();
//! let world = ctx.world.read().await;
//! assert_eq!(world.get::<Position>(entity).unwrap().0, 3);
//! assert_eq!(world.resource::<u64>(), Some(&1));
//! # });
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod access;
pub mod bus;
pub mod command;
mod compute;
pub mod context;
mod directory;
pub mod error;
mod owner;
mod publication;
pub(crate) use owner::WorldOwner;
pub mod schedule;
pub mod system;
mod wake;
pub use wake::WakeQueue;
pub mod work;
mod world;
pub(crate) use world::WorldEdit;
pub use world::{WorldReadGuard, WorldView, WorldWriteGuard};

pub use crate::ecs_core::Shard;
pub use access::Access;
pub use bus::{BusHandle, BusStats, DEFAULT_CAPACITY, Inbox, MessageBus};
pub use command::{Command, CommandBuffer, CommandQueue};
pub use context::{StopToken, SystemContext, WorldHandle};
pub use error::{ScheduleError, SystemError};
pub use schedule::{Schedule, Stage, SystemSpec, one_shot};
pub use system::{
    ComputeTask, FnSystem, Period, SysResult, System, SystemFuture, boxed, run_guarded, system,
};
pub use work::Work;

/// 为一个系统声明世界访问权限。
///
/// ```
/// use xihe_ecs_agent::access;
///
/// #[derive(Default)]
/// struct Conversation;
/// #[derive(Default)]
/// struct AgentState;
///
/// let a = access!(reads = [Conversation], writes = [AgentState]);
/// let b = access!(reads = [AgentState]);
/// assert!(a.conflicts(&b), "a writes what b reads");
/// assert!(!a.conflicts(&access!(reads = [Conversation])), "same read is fine");
/// assert!(access!(none).compatible(&a));
/// assert!(access!(read_only).conflicts(&a));
/// ```
#[macro_export]
macro_rules! access {
    (none) => { $crate::ecs_schedule::Access::empty() };
    (read_only) => { $crate::ecs_schedule::Access::read_only() };
    (exclusive) => { $crate::ecs_schedule::Access::exclusive() };
    (reads = [$($read:ty),* $(,)?], writes = [$($write:ty),* $(,)?]) => {{
        let access = $crate::ecs_schedule::Access::empty();
        $(let access = access.and_read::<$read>();)*
        $(let access = access.and_write::<$write>();)*
        access
    }};
    (reads = [$($read:ty),* $(,)?]) => {{
        let access = $crate::ecs_schedule::Access::empty();
        $(let access = access.and_read::<$read>();)*
        access
    }};
    (writes = [$($write:ty),* $(,)?]) => {{
        let access = $crate::ecs_schedule::Access::empty();
        $(let access = access.and_write::<$write>();)*
        access
    }};
}

/// 构建一个命名的异步系统，可选地带有声明的访问权限与节奏。
///
/// ```
/// use xihe_ecs_agent::ecs_schedule::{SysResult, SystemContext};
/// use xihe_ecs_agent::system;
///
/// #[derive(Default)]
/// struct Steps(u32);
///
/// let plan = system!("plan",
///     |ctx|
///     reads = [],
///     writes = [Steps],
///     every = 2,
///     {
///         ctx.world.with_resource_or_default::<Steps, _>(|steps| steps.0 += 1).await;
///         Ok(())
///     }
/// );
/// assert_eq!(plan.name(), "plan");
/// assert_eq!(plan.period(), Some(xihe_ecs_agent::ecs_schedule::Period::Frames(2)));
/// ```
#[macro_export]
macro_rules! system {
    ($name:expr, |$ctx:ident| $body:block) => {
        $crate::ecs_schedule::system($name, move |$ctx: $crate::ecs_schedule::SystemContext| async move $body)
    };
    ($name:expr, |$ctx:ident| every = $frames:expr, $body:block) => {
        $crate::ecs_schedule::system($name, move |$ctx: $crate::ecs_schedule::SystemContext| async move $body)
            .every_frames($frames)
    };
    ($name:expr, |$ctx:ident| reads = [$($read:ty),* $(,)?], writes = [$($write:ty),* $(,)?], $body:block) => {
        $crate::ecs_schedule::system($name, move |$ctx: $crate::ecs_schedule::SystemContext| async move $body)
            .with_access($crate::access!(reads = [$($read),*], writes = [$($write),*]))
    };
    ($name:expr, |$ctx:ident| reads = [$($read:ty),* $(,)?], writes = [$($write:ty),* $(,)?], every = $frames:expr, $body:block) => {
        $crate::ecs_schedule::system($name, move |$ctx: $crate::ecs_schedule::SystemContext| async move $body)
            .with_access($crate::access!(reads = [$($read),*], writes = [$($write),*]))
            .every_frames($frames)
    };
    ($name:expr, $f:expr) => {
        $crate::ecs_schedule::system($name, $f)
    };
}

/// 用户通常一次性导入的全部内容。
pub mod prelude {
    pub use super::{
        Access, BusHandle, Command, CommandBuffer, CommandQueue, Inbox, MessageBus, Period,
        Schedule, Shard, Stage, StopToken, SysResult, System, SystemContext, SystemError,
        SystemSpec, Work, WorldHandle, WorldView, access, boxed, one_shot, system,
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Reader;
    struct Writer;

    #[test]
    fn access_macro_matches_manual_declaration() {
        let from_macro = access!(reads = [Reader], writes = [Writer]);
        let manual = Access::read::<Reader>().and_write::<Writer>();
        assert_eq!(from_macro, manual);
        assert_eq!(access!(none), Access::empty());
        assert_eq!(access!(exclusive), Access::exclusive());
        assert_eq!(access!(read_only), Access::read_only());
        assert_eq!(access!(writes = [Writer]), Access::write::<Writer>());
    }

    #[tokio::test]
    async fn system_macro_produces_a_runnable_spec_member() {
        let mut subject = system!("cadenced", |ctx| reads = [], writes = [], every = 3, {
            let _ = ctx.frame_number();
            Ok(())
        });
        assert_eq!(subject.name(), "cadenced");
        assert_eq!(subject.period(), Some(Period::Frames(3)));
        let ctx = SystemContext::new(WorldHandle::empty());
        subject.call(ctx.clone()).await.unwrap();
    }

    #[test]
    fn prelude_names_resolve() {
        let _: Option<fn() -> Access> = Some(|| access!(none));
    }
}
