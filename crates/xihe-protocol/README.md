# xihe-protocol

前端、原生宿主和存档共用的请求与数据类型。只需要设备协议时，保持 `xihe-p2p` 的默认功能关闭。

`Request` 以 `op` 标识操作，`Snapshot` 返回工作台状态。新增字段时需要兼容旧存档。含凭据的请求不应写入日志。

```rust
use xihe_protocol::Request;

fn main() -> Result<(), serde_json::Error> {
    let request: Request = serde_json::from_str(r#"{"op":"load"}"#)?;
    assert!(matches!(request, Request::Load));
    Ok(())
}
```

在仓库根目录执行 `cargo test --locked -p xihe-protocol`，同时验证单元测试与上述示例。
