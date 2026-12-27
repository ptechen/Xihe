# xihe-files

在宿主选定的根目录中执行有界文件操作。宿主必须先核对调用者、授权目录及具体操作。

工作目录使用 `Files::workspace`。外部目录先通过 `validate_grants` 校验，执行时用当前授权列表和槽位重新打开 `Files::external`。宿主负责处理智能体注册和配置变更。

```rust
use xihe_files::{Change, FileOperations, Files};

fn main() -> Result<(), std::io::Error> {
    let root = tempfile::tempdir()?;
    let files = Files::workspace(root.path())?;
    files.save("note.txt", Change::Create("hello".into()))?;
    assert_eq!(files.read("note.txt")?["content"], "hello");
    assert!(files.read("../note.txt").is_err());
    Ok(())
}
```

在仓库根目录执行 `cargo test --locked -p xihe-files`，同时验证单元测试与上述示例。
