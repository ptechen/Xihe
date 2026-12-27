# xihe-channels

管理消息渠道的连接、接收和发送。宿主保管密钥，仅将 `Channel::info` 写入快照。

用 `ChannelReceiver::listen` 启动接收，为 `InboxHost` 实现持久化入队、授权和游标推进。只有成功接收整批消息后才能推进游标。发送前应核对路由是否仍有效。断开连接对所有克隆生效。

```rust
use xihe_channels::Channel;

fn main() -> Result<(), String> {
    let channel = Channel::new("main".into(), "local".into(), "telegram".into(),
        "123:example_token_for_local_test".into(), "42".into())?;
    let route = channel.clone();
    channel.disconnect();
    assert!(route.is_disconnected());
    Ok(())
}
```

在仓库根目录执行 `cargo test --locked -p xihe-channels`，同时验证单元测试与上述示例。
