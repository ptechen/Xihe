# xihe-documents

从用户选择的文件副本提取文本。宿主先解码传输内容，然后在阻塞线程调用 `DocumentText::extract`。

`Import` 借用原始字节，文件名用于选择格式。单个输入最多 6 MiB。展示结果前检查 `Extracted::truncated`，以免把截断的内容当成全文。

```rust
use xihe_documents::{DocumentText, Import};

fn main() -> Result<(), String> {
    let draft = Import { name: "note.md", data: b"# Notes" }.extract()?;
    assert_eq!(draft.text, "# Notes");
    assert!(!draft.truncated);
    Ok(())
}
```

在仓库根目录执行 `cargo test --locked -p xihe-documents`，同时验证单元测试与上述示例。
