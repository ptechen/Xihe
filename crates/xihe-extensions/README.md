# xihe-extensions

发现扩展、预览技能、暂存安装包并连接 MCP 服务。宿主负责确认来源、审批操作以及将安装记录绑定到智能体。

用 `Packages::search` 查询目录。`Packages::install` 返回暂存的 `Installation`，宿主成功保存元数据后才调用 `keep`。构建工具箱前用 `McpConnections` 检查服务配置。

```rust
use xihe_extensions::McpConnections;
use xihe_protocol::Connections;

fn main() -> Result<(), String> {
    Connections::default().validate_mcp()?;
    Ok(())
}
```

在仓库根目录执行 `cargo test --locked -p xihe-extensions`，同时验证单元测试与上述示例。
