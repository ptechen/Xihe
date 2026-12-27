# xihe-evolution

检查本地模型及权重，通过受控的 Python 子进程执行离线训练、推理和回滚。仅在用户为本地连接启用训练后启动。

先调用 `LocalEvolution::check_local`，再用 `TrainingTarget` 检查并绑定权重。宿主管理每个模型的 `Worker` 生命周期，只通过 `WorkerCommand` 传递已获准的数据。

```rust
use xihe_evolution::{LocalEvolution, TrainingTarget};
use xihe_protocol::Model;

fn verify(model: &Model, directory: &str) -> Result<(), String> {
    model.check_local()?;
    let config = model.bind_weights(directory, false)?;
    Ok(())
}
```

在仓库根目录执行 `cargo test --locked -p xihe-evolution`，同时验证单元测试与上述示例。
