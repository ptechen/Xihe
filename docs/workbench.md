# Xihe 工作台

## macOS 桌面端

[桌面端](../xihe-app/README.md)使用 Tauri 2、Leptos 和 Rust。运行仓库根目录的 `scripts/build_macos.sh` 后，打开 `target/Xihe.app`。按 ⌘N 新建对话，按 ⌘K 进入扩展市场。在「智能体 → 工作空间」编辑角色文件，在「记忆与学习」编辑长期记忆和每日日志，按 ⌘S 保存当前文件。在「任务中心」安排协作、批准作业或查看执行记录。对话和模型设置通过 Tauri IPC 在应用内处理，不启动本机 Web 服务。桌面数据保存在 `~/Library/Application Support/com.app.xihe-app/studio`。旧版 SQLite 会话保留在原目录，不自动迁移。

## 独立 Web 工作台

以下说明适用于浏览器版。它在独立数据库中管理会话、角色、模型和指令，支持多个智能体并行回答同一条消息。在仓库根目录执行以下命令。

```sh
cargo run --locked -p xihe-ecs-agent --features workbench --bin xihe-workbench -- \
  --db target/chats.sqlite --discover 8000
```

打开终端输出的完整链接。它仅监听 127.0.0.1，默认使用随机端口。可传入 `--port 8787` 固定端口。链接中的随机令牌允许持有者读取消息和调用已接入的模型，勿分享。页面将令牌保存到当前标签页会话并清除地址栏片段。服务重启后需再次打开新链接。

## 接入 Anthropic Messages

1. 打开“模型服务”，点击“添加模型”，在“接口协议”选择 **Anthropic · Messages**。默认地址为 `https://api.anthropic.com/v1`。自建网关可填回环 HTTP 或远程 HTTPS 根地址，例如 `http://127.0.0.1:8080`。服务端会补全 `/v1/messages`。若网关带有路径前缀，请保留前缀。
2. 官方 API 密钥选择 `x-api-key`，使用授权令牌的网关选择 Bearer。确认目标地址后填写凭据。点击“获取模型”将使用该凭据访问同一服务的 [GET /v1/models](https://platform.claude.com/docs/en/api/models/list)，列出返回的第一页。服务未实现列表接口时可以直接填写模型 ID。
3. “最大输出 tokens”默认 4096。支持[流式输出](https://platform.claude.com/docs/en/build-with-claude/streaming)，可以按模型关闭。按需开启[提示词缓存](https://platform.claude.com/docs/en/build-with-claude/prompt-caching)后，请求会包含顶层 `cache_control`，类型为 `ephemeral`。实际缓存命中和计费取决于服务与输入。缓存写入和读取计入输入总量，流式累计用量只结算一次。
4. 保存后在“智能体”中分配默认模型，或用“模型分配”让不同智能体在同一轮并行使用两种协议。原有配置按 OpenAI 兼容协议读取。更换协议、认证方式、地址或模型 ID 时请添加新条目，原条目的凭据和历史不会自动转移。

工作台支持原生 [Messages API](https://platform.claude.com/docs/en/api/messages/create) 文本对话。仅提供 `/v1/chat/completions` 的模型仍需选择 OpenAI。启动参数 `--discover` 只会自动登记本机的 OpenAI 兼容模型。工作台不会读取终端里的 Anthropic 密钥。

### Rust Agent

使用 `--features anthropic` 即可单独启用原生提供方。默认使用 [API 版本](https://platform.claude.com/docs/en/api/versioning) `2023-06-01`。也可在构建客户端前设置 `AnthropicConfig.version`。通过环境创建客户端时，设置 `ANTHROPIC_MODEL` 和可选的 `ANTHROPIC_BASE_URL`，从 `ANTHROPIC_API_KEY` 和 `ANTHROPIC_AUTH_TOKEN` 中选择一种凭据。

```rust
use xihe_ecs_agent::agent_llm::{AnthropicConfig, AnthropicProvider, LlmError};
use xihe_ecs_agent::agent::{LlmService, ReactAgent};

fn reviewer() -> Result<ReactAgent, LlmError> {
    let config = AnthropicConfig::from_env()?.with_prompt_cache(false);
    let provider = AnthropicProvider::new(config)?;
    Ok(ReactAgent::new("review", "检查输入中的矛盾")
        .with_service(LlmService::from_provider(provider)))
}
```

Rust ReAct 可把宿主注册的工具映射为 `input_schema`，读取 `tool_use`，并把同轮结果按 ID 合并为下一条用户消息中的 `tool_result`。流式调用只在收到有效的 `message_stop` 后交付工具请求。断流或参数 JSON 不完整时直接报错。工作台的普通对话不注册可执行工具。当前实现没有图像输入、服务端托管工具或扩展思考的签名回传。

## 用不同模型并行对话

1. 在“模型服务”添加两个模型。本机服务可填写 `http://127.0.0.1:8000/v1` 后选择“获取模型”。也可填写兼容 Chat Completions 的 HTTPS 服务地址和模型 ID。地址截止到服务的 API 根目录。对不支持 SSE 的模型关闭流式输出。
2. 在“智能体”编辑角色名称、指令和默认模型。例如为“羲和助手”选 Glimmer，为“代码伙伴”选 Qwen。第一个模型会自动分配给空白配置的角色。
3. 点击输入框右下角的“并行对话”，选择角色。用“模型分配”临时更改当前会话的模型。每次可选择 1 至 6 个角色，同一服务最多同时生成 16 条回复。
4. 发送一条消息。每个角色独立收到当前消息和自己此前用同一模型在当前会话成功完成的问答。历史从最近 24 轮选取，合计不超过 96,000 字节。切换模型不会带入其他模型的上下文。并行回答彼此独立，不进行自动投票或互相转发。
5. 在回复旁停止单个生成，或用输入框停止整轮。点右上角的详情按钮查看模型、耗时、用量并导出 Markdown。用量只累计模型报告的 token 数。

输入 `/` 可以查找指令，按上下键选择，回车插入文本，再按回车发送。自定义指令支持 UTF-8 纯文本和 Markdown，单条上限 8 KB。附件的文本会随消息发送给每个选中的模型，合并内容上限 64 KB。工作台不执行附件、脚本或终端命令。

## 本地数据

- Web 服务首次创建数据库时，`--discover 8000` 会尝试查询 `http://127.0.0.1:8000/v1/models`。可省略 `--discover`。查询只发现模型，不发送聊天内容。模型服务及其权重需要另外提供。
- 配置、指令和新会话明文保存在本机 SQLite 库。密钥只保存在运行中服务的内存，重启后需要在模型设置里重新输入。更换服务地址或模型 ID 必须添加新模型。不同服务进程不能同时打开同一库。
- 使用会话菜单可以置顶、改名或删除该会话。被截断、过滤或中止的回复显示失败并保留已收到的文本，后续请求不会回放这些内容。终止服务不会自动重放未完成的对话。选择重新生成会发起新的请求，使用原智能体和模型当前的配置。
- 独立的 [Rust 任务服务](agent-tasks.md) 面向宿主程序。桌面应用不打包独立任务服务。

## 构建与检查

```sh
cargo test --locked -p xihe-ecs-agent --no-default-features --features anthropic --lib agent_llm::anthropic
cargo test --locked -p xihe-ecs-agent --features workbench --bin xihe-workbench
cargo build --locked -p xihe-ecs-agent --features workbench --bin xihe-workbench
node scripts/test_desk_ui.cjs
```

浏览器测试要求本地 Node 能找到 Playwright。可用 `XIHE_CHROME` 指向已有的 Chrome 可执行文件。测试使用独立 Web 二进制和模拟回环端点，检查并发、凭据隔离、流式输出、取消、导出、指令导入和移动布局。桌面应用的构建、签名验证和 UI 测试见[桌面端开发和验收](../xihe-app/README.md#开发和验收)。
