# xihe-p2p

独立的 Rust 设备互联库。网络驱动和存储均可在 Tokio 中单独运行，无需 Tauri、Leptos、模型服务或推送网关。

| 功能 | 入口 |
| --- | --- |
| 桌面、移动端和 WebAssembly 共用的数据类型 | [device](src/device.rs) |
| 连接地址分组与协议选择 | [endpoints](src/endpoints.rs) |
| 地址分类与端口状态 | [address](src/address.rs) |
| 桌面公网 IPv4、IPv6 与 UDP 映射检测 | [probe](src/runtime/network/probe/mod.rs) |
| 节点状态、配对控制、权限和配置 | [Node 与 PairDevices](src/runtime/mod.rs) |
| Ed25519 设备身份、SQLite 收发队列、去重与恢复 | [ledger](src/runtime/ledger.rs) |
| QUIC 与 TCP 同端口监听、旧端口迁移和冲突重试 | [listeners](src/runtime/network/listeners.rs) |
| 传输和后台维护 | [network](src/runtime/network/mod.rs) |
| 短时配对凭证、电脑确认、已配对设备查询公网地址 | [bootstrap](src/runtime/network/bootstrap.rs) |
| 桌面端口映射、Relay 预约和流量限制 | [hosting](src/runtime/network/hosting.rs) |
| mDNS 发现、QUIC 和 TCP 回退、连接升级 | [routes](src/runtime/network/routes.rs) |

原生程序使用默认特性。WebAssembly 界面依赖此包时指定 `default-features = false`，只编译共享类型和 Serde。桌面能力按编译目标选择。macOS、Linux、Windows 可提供 Bootstrap 和可选中继，Android、iOS 仅使用客户端。

## 宿主接入

宿主用 `Node::open` 打开已有的私有目录，在 Tokio 中用 `Network::start(node.db()?)` 启动监听。循环等待 `next_event().await` 时释放应用锁，处理事件时调用 `process(&mut node, event)`。遇到 `Update::Tick` 时，宿主可调度已批准的业务任务、发送可选唤醒通知。网络层不会调用模型或工具。停止时丢弃驱动并调用 `Node::reset` 清除临时连接和配对凭证。

电脑调用 `PairDevices::invite`，手机调用 `join`，电脑核对手机身份后调用 `answer`。只允许在本机界面执行这些操作。网络上仅有受限的配对、地址查询和消息协议。不要把整个本地 `Action` 暴露给远端。不要记录包含配对码的完整快照或复制设备密钥。

## 监听与回退

`Network::start` 同时绑定相同端口号的 UDP/QUIC 与 TCP，并将号码保存在 `listen_port`。若旧实例的端口尚未释放，网络驱动会在维护周期内重试，3 秒宽限期后重新选取号码。界面以实际发布的地址为准。

`Routes` 选择局域网、远端直连或中继。若同一主机提供两种可用的直连地址，`DialOpts` 将两条地址交给启用 `with_smart_dial()` 的 Swarm。回退由 libp2p 错时拨号完成，状态取自实际建立的连接。TCP 生效后，羲和会定期尝试恢复 QUIC。不会从单条 QUIC 地址猜测目标设备是否提供 TCP 监听。

## 公网检测

桌面宿主在互联页面轮询时调用 `Node::refresh_diagnostics(false)`，默认 10 分钟内合并重复请求。通过 `set_discovery(false)` 关闭自动查询并取消当前任务，`refresh_diagnostics(true)` 只进行一次主动检测。后台服务和移动端不会主动查询第三方公网地址服务。检测由 Tokio 异步执行，网络驱动在维护时更新快照，宿主无需持锁等待网络响应。

`diagnostics.candidates` 只使用监听端口，不复用 STUN 的临时端口。界面用 `Devices::endpoints()` 合并同一 IP、端口和目标的监听与候选地址，在每个分组中保留两种协议的独立状态。选择和复制使用 `Endpoint::primary()`。配对码对每条路径分别检查资格，仅包含已验证的公网协议、局域网和可用中继。回环地址仅供本机测试。仅 `verified` 中的完整地址通过了 AutoNAT 回连。手工映射和 UPnP 映射不代表回连已通过。UDP 映射观测无法判定防火墙入站策略。

## 验证

在仓库根目录执行以下命令。

```bash
cargo test --locked -p xihe-p2p
cargo clippy --locked -p xihe-p2p --all-targets --all-features -- -D warnings
cargo check --locked -p xihe-p2p --no-default-features --target wasm32-unknown-unknown
```

默认网络测试在本机创建隔离节点，验证真实的 Relay v2 预约、扫码请求、确认和传输回退。跨运营商网络互通仍需按[羲和设备互联指南](../../xihe-app/README.md#设备互联)配置公网入口并在相应网络中验证。

如需使用当前主机接口、[外部 STUN 和 HTTPS 服务](../../xihe-app/README.md#不同-wi-fi-或手机使用-5g)进行实测，执行 `cargo test --locked -p xihe-p2p live_exit_diagnostics -- --ignored --nocapture`。测试只打印检测状态，不打印公网 IP。
