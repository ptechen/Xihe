# xihe-studio

无界面的工作台，统一处理请求、会话、审批、调度、消息和设备同步。宿主负责系统凭据、目录选择、进程管理与界面。

每个目录只允许一个工作台实例。用 `Workspace::open` 打开目录，需要持久保存凭据时使用 `Workspace::with_vault`。在 Tokio 运行时内启动一次 `background`，之后复用同一个实例。

```no_run
use std::{path::PathBuf, sync::Arc};
use xihe_protocol::Request;
use xihe_studio::Workspace;

async fn start(root: PathBuf) -> Result<Arc<Workspace>, String> {
    let studio = Arc::new(Workspace::open(root)?);
    studio.background();
    let snapshot = studio.dispatch(Request::Load).await?;
    // Send the snapshot to the client and retain the workspace for later requests.
    Ok(studio)
}
```

运行任务看板的可执行程序需要在启动 Tokio 前调用 `run_task_worker_if_requested`。备份与恢复前先停止访问目标目录的工作台实例，再调用 `maintain`。

在仓库根目录执行 `cargo test --locked -p xihe-studio` 验证工作台与接入示例。只使用单项能力时可直接依赖对应的库。
