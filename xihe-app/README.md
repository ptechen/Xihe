# Xihe Agent

独立的 Tauri 2 + Leptos 桌面工作台。对话和工具调用使用仓库中的 `xihe-ecs-agent`，无需先启动旧版工作台或 OpenClaw Gateway。当前验收平台为 Apple Silicon macOS。

## 工作台

- 首次启动使用石墨黑与熔金配色，点右上角太阳或月亮图标切换到另一套配色。主题选择保存在本机，浅色主题使用雾银白与朱红。开启系统的「减弱动态效果」后，日轮轨道停止动画。
- 点左上角标志旁的按钮折叠或展开导航。用侧栏放大镜按标题筛选会话。按 `⌘ N` 新建对话，按 `⌘ K` 打开扩展市场并聚焦搜索框。
- 在顶部选择当前智能体。输入区的模型菜单会修改该智能体的默认模型。点「技能」或在空白输入框键入 `/` 选择已启用的技能。按 `Enter` 发送，`Shift + Enter` 换行。

## 第一次使用

1. 打开「模型服务 → 添加模型」。OpenAI 兼容服务默认指向本机 `http://127.0.0.1:8000/v1`，Anthropic Messages 默认指向 `https://api.anthropic.com/v1`。填写服务对应的模型 ID 和凭据。
2. 在「智能体」里设置默认模型、名称和角色指令。第一条模型连接会绑定给已有的智能体。各会话可并行运行。默认只发送同一会话同一模型的成功历史。可在「工作中心」另外启用跨会话检索。被截断、过滤或中止的回复保留已收到的文本并显示失败，不执行这次响应中的工具调用，也不会触发结果推送。
3. 在顶部选择智能体，打开「扩展市场」。默认展示内置扩展、本机资源和已安装的扩展。在「全部」「技能」「插件」中向下滚动会分批显示更多条目。本机列表显示完后会自动接着加载 ClawHub 公开目录，也可以直接点「浏览 ClawHub」。输入关键词时只筛选本机内容，按回车、点放大镜或「搜索 ClawHub」才会发送关键词。安装后进入「已安装」，按智能体单独启用。
4. 例如，启用「世界时钟」后询问东京时间，或启用「方案评审」并输入 `/review` 和待评审文本。使用工具的模型须支持非流式工具调用。未挂载工具时可在模型设置中选择流式输出。

## 自我学习

每个智能体默认独立学习，重启后仍会保留经验。同一智能体切换会话或模型后可以沿用回答偏好、纠错提示和已验证的工具流程。默认学习通过调整发送给模型的提示生效。训练权重需另行开启「本地模型进化」并授权样本。升级前的旧对话不会自动参与学习。

- 在回答下方点「有帮助」「没帮助」或「纠正与偏好」。每条成功完成的回答只能反馈一次。选择「简洁回答」或「解释步骤」只调整风格，不给工具流程计分。工具报错、被拒或最近一次任务收到负面反馈时，后续请求可以获得相应的纠错提示。
- 同一套工具按顺序无错执行并获得两次好评后，默认进入候选。之后需在新任务中再次独立执行并获得好评，才会在所有步骤都可用时向模型推荐。候选不写入提示。推荐只包含工具名，不会自动执行或改变工具权限。验收门槛会按每 16 次有效反馈的结果调整。
- 打开「智能体 → 自我学习」或回答下方的「学习记录」，可以暂停或恢复学习、回滚生效流程、清除该智能体的学习记录。暂停期间新发起的任务不使用或积累经验。清除保留聊天记录，旧回答无法再反馈。删除会话不会清除已学到的经验，删除智能体会一并移除它的学习数据。
- 本机 `library.json` 中的学习数据包括最近 64 次任务的摘要、反馈、流程统计和策略版本。风格偏好取自该窗口内最新的偏好反馈。面板从现存会话读取问题摘要，学习组件不另存问答原文、工具参数或返回值。当前模型服务只会收到适用的学习提示，默认聊天历史仍按会话和模型隔离。

## 工作中心

在侧栏打开「工作中心」。顶部显示当前智能体和模型。切换其中任意一项会切换记忆库、任务计划和工具授权。删除智能体或模型连接会清理对应的记忆、技能、计划与工具授权。任务看板按模型共享，单独保留作业记录。工作中心的反馈复盘、工具和消息渠道默认关闭，无需开启本地模型训练。

### 记忆与技能

- 选「新记忆」保存长期事实，例如项目的发布约定。选「新技能」保存可复用步骤，例如「交付检查」。在对话中输入 `/交付检查`，也可以按标题或内容相关性自动引用。每轮最多引用 5 条，聊天中显示引用名称。技能仅提供文本指引，不会获得额外权限。
- 启用「反馈复盘」后，对无工具错误或拒绝记录的成功回答点「有帮助」，当前模型会再分析一次本轮问答、工具名和已引用的技能。对引用过技能的回答点「没帮助」或纠错，可生成同名修订草稿。模型服务可能在远端，复盘会增加调用和费用。未启用时仍可手动管理条目。
- 在回答下方点「审核草稿」或在工作中心确认、编辑或舍弃建议。确认前，原版本仍然生效。对同一版技能的纠正达到两次且超过认可次数，系统自动停用该版。可手动启用或恢复上一版，最多保留 8 版历史。每组智能体和模型最多 256 条记忆与技能。
- 暂停智能体学习也会暂停工作中心的引用和复盘。清除学习记录保留工作中心的条目。如需删除记忆，在对应条目点「删除」。已保存的对话不会随条目删除。
- 打开「配置检索」可启用其他会话的问答片段。只从同一智能体、同一模型且保有学习记录的成功问答中选取，最多考虑 64 条，每条截取前 800 个字符，和记忆、技能合计最多引用 5 条。被引用的内容会发往当前模型。
- 默认用 BM25 和字符三元组进行本机匹配。配置 `8000/bge-m3` 之类的端口与模型后，会将问题和候选片段交给 `http://127.0.0.1:8000/v1/embeddings` 计算向量并加入排序。请只选择可信的本机服务。普通请求遇到超时或不可用时退回默认匹配。
- 「学习记录」中的使用与未使用经验的反馈比例受问题难度和用户选择影响。可打开「对照评测」，每行提供一条独立测试题，如 `{"question":"交付清单有几项？","answer":"3"}`，一次 1～8 条。每题用同一模型和角色分别请求两次，交替先后顺序，对照组只收到原角色和问题，另一组加上学习提示和召回内容。按去掉首尾空白后的精确匹配统计，并列出退步题。标准答案仅用于本地判分，不执行工具、不写会话或训练集。评测会增加模型费用，已配置的向量服务失效时会中止。

### 后台运行与任务看板

1. 打开「工作中心 → 任务看板」。桌面端会自动启动或连接本机后台服务。默认退出所有桌面实例后约 6 秒停止服务。点「开启后台」可在退出界面后继续调度、收取已连接渠道的消息和处理作业。开关保存在工作空间，未添加登录启动项。关闭后台后还需退出桌面端，服务才会停止。服务停止后需重新输入凭据、连接渠道。
2. 选「新建作业」，指定使用当前模型的智能体，填写目标并粘贴文本资料。目标与角色指令合计最多 8 KiB，资料最多 64 KiB。资料会复制为 `source.txt`，输出为 `result.md`。仅在作业副本中读、搜索和写入，写入和运行命令前要逐次批准。可选一项固定命令，读取 UTC 时间、系统架构、对资料排序去重或统计换行数。模型无法指定程序、参数或本机路径。
3. 需要交接时，给新作业指定一个前置作业。前置结果通过人工验收后会追加到后续资料，合计超过上限或前置作业失败、取消、退回时，后续作业标为受阻。依赖关系在创建后固定。退回后可以重新填写并提交新作业。
4. 每个模型最多 8 个并发作业，单次工作进程上限 10 分钟（含等待人工操作）、32 轮、64 次工具调用、128,000 token。看板优先显示未结束的作业，最多显示 50 条。重启后核对「待恢复」作业再手动恢复，旧批准失效。不要用普通定时任务替代需要恢复的作业。
5. 看板按模型保存到 `studio/boards/<模型 UUID>.sqlite` 和相邻的 `.workers` 目录，包括作业目标、输入、结果和执行记录。同模型的智能体共享看板。存在未结束的作业时禁止删除模型。移除模型后看板文件仍保留在本机，新建同名模型会分配新 ID。

如需脱离桌面端单独运行，使用 `xihe-app --xihe-runtime /绝对路径/studio`。手动启动的服务持续运行，需自行终止。不要在同一目录重复启动服务。

### 任务与协作

选择「新建任务」，可立即执行，或按分钟设置首次延迟和重复间隔。间隔为 0 时仅执行一次。每组最多保存 32 个计划。后台服务运行期间每 10 秒检查一次，同一计划不会重叠运行，重启后错过的时间只补一次。已启动后中断的那次任务不会自动重试。主助手切换模型后，原计划等待切回。缺少凭据、协作者变更或渠道不匹配时，计划暂停并显示原因。

最多勾选 4 位其他智能体。主助手分配任务，协作者并行回答，主助手汇总。协作者的模型会收到该角色指令、原任务和分工。工作中心不会向协作者附带主助手的记忆、聊天历史或工具。手动运行时可选择授权协作者独立调用各自已启用的插件、MCP 和受限网页工具。工具结果可能被转交主助手。协作者不能递归分派，也不继承桌面和设备节点权限。展开回答中的「查看协作意见」可核对每位协作者的分工和建议。任务会创建独立会话，定时任务可使用主助手的知识和授权工具，桌面操作除外。暂停或删除计划只影响以后的调度，正在运行的任务可从会话中停止。

### 工具连接

保存授权后模型可以直接调用勾选的工具。请使用支持工具调用的模型。工具配置和网页地址写入本机工作空间，请勿填写密钥、登录令牌或私密查询参数。

- **MCP** 支持 [stdio 协议](https://modelcontextprotocol.io/specification/2025-06-18/basic/transports) 的本机 Node.js 服务，协议版本为 `2025-06-18`。将入口和依赖放入专用目录，填写 .mjs、.cjs 或 .js 入口的绝对路径，点击「发现工具」并授权 1 至 20 个工具。每次会话请求重新核对工具定义，定义变化后需重新授权。只接收文本结果。清空入口并保存即可断开。需要联网、写文件或启动其他进程的服务无法在此沙箱中运行。
- **浏览器** 需要安装在「应用程序」中的 Google Chrome 和独立的 Playwright。可运行 `npm install --prefix "$HOME/.local/share/xihe/browser" --ignore-scripts playwright@1.65.2`。仅访问指定的 HTTPS 或本机 HTTP 地址，不沿用登录状态。拦截其他页面资源、重定向和非 GET 请求，依赖外部脚本的网页可能无法正常显示。留空步骤时读取正文。支持最多 12 步，至少一次 read，例如 `[{"op":"fill","selector":"#query"},{"op":"click","selector":"button"},{"op":"wait","selector":"#result"},{"op":"read","selector":"#result"}]`。fill 使用本轮模型提供的文本。
- **macOS 桌面** 仅在普通对话和手动任务中允许打开计算器、日历、访达、文本编辑，或在 `studio/drafts` 下新建并打开纯文本草稿。没有通用 Shell、全局键鼠或任意路径写入接口。

### 设备节点

在可信的 macOS、Linux 或 Android Termux 设备上准备 SSH 服务与 Python 3，把 [xihe-node.py](scripts/xihe-node.py) 复制为远端账户下的 `~/.xihe/xihe-node.py`，目录和脚本仅允许该账户写入。在桌面所在的 Mac 配置可非交互登录的 SSH 别名和已核验的主机密钥。可先在终端核对脚本返回的系统与架构。

```sh
printf '%s' '{"action":"status"}' | ssh -T -o BatchMode=yes -o StrictHostKeyChecking=yes office-mac 'python3 -I ~/.xihe/xihe-node.py'
```

在「工具连接 → 配置工具」中每行填写一个别名，最多 8 个。授权仅适用于普通对话和手动任务。可选在节点脚本旁放置 UTF-8 文件 `shared.txt`（最多 12,000 字节）供只读查询，或放置 `model.json`（例如 `{"port":8000,"model":"demo"}`）将提问交给远端设备本机的免密 OpenAI 兼容服务。工具仅开放状态、读便笺、问答。便笺和回复可能回传当前模型。SSH 别名和节点本身须可信。

### 消息渠道

每组智能体和模型同时使用一个渠道。核对接收方并主动连接后生效。凭据仅在后台服务内存中保留，服务重启或切换该智能体的模型后需要重新连接。新连接不会沿用旧计划的推送授权。恢复推送前请核对新接收方。

- [Telegram Bot](https://core.telegram.org/bots/api#getupdates) 使用专用机器人 Token 和一个允许私聊的数字用户 ID。长轮询只接受连接后该用户本人发来的私聊文本，自动回复。每条消息单独建立本地会话，使用当前角色指令和模型服务，不附加本机记忆、工具、历史或本地适配器。模型服务或远程网关自身拥有的能力仍由该服务控制。请避免与其他消费者或 Webhook 共用机器人。
- [微信 iLink](https://github.com/Tencent/openclaw-weixin/blob/main/docs/protocol.md) 使用专属机器人令牌和一个允许私聊的 `…@im.wechat` 用户 ID。连接后先由该用户发一条私聊文本，取得回复上下文后才能推送。不支持个人微信扫码登录。
- 飞书自建应用填写 `cli_…:AppSecret` 和 `oc_会话ID:ou_用户ID`，需启用机器人并获准[读取会话消息](https://open.feishu.cn/document/uAjLw4CM/ukTMukTMukTM/reference/im-v1/message/list)和[发送消息](https://open.feishu.cn/document/uAjLw4CM/ukTMukTMukTM/reference/im-v1/message/create?lang=en-US)。服务轮询会话并过滤发送者，自动回复到原会话。群内回复所有群成员可见。微信与飞书的入站文本和 Telegram 一样，不附加本机工具、学习记忆或会话历史。
- [飞书群机器人](https://open.feishu.cn/document/client-docs/bot-v3/add-custom-bot) 仅支持固定域名的自定义机器人 Webhook 文本推送，不处理入站消息，未实现加签。连接时只校验地址格式，实际送达状态在任务推送后显示。
- 普通聊天不会推送。手动和定时任务需单独勾选推送，结果可能包含引用的本地信息，发送前请评估接收范围。长回复仅推送前 1900 个字符和查看提示，完整结果保存在本机会话中。断开连接会停止后续推送。

## 本地模型进化

**默认关闭，按模型连接独立设置。** 关闭时沿用原有聊天和智能体学习，不启动训练进程、不采集模型训练样本、不使用适配器。远程地址、Anthropic 和 OpenClaw 网关没有此入口。此功能面向 Apple Silicon macOS。

1. 打开「模型服务 → 模型进化」，使用当前连接的模型做单模型微调。程序会查找本机 Hugging Face 缓存中的匹配目录，也可填写绝对路径。目录需包含 `config.json`、`tokenizer.json` 和完整的 safetensors 权重，模型需有支持的注意力投影层。对于普通模型，应用会核对目录名、仓库名或配置中声明的模型 ID。推理接口无法证明两个模型的权重逐字节相同，请核对实际版本并使用受信任的只读目录。
2. 点击「开启模型进化」会检查环境和配置。不会下载模型、扫描历史对话或自动启动训练。开关和目录会在重启后保留。只训练当前模型的 LoRA 适配器，保留原始权重。训练时需容纳所选模型和训练状态，试用期间可能还有上一版模型。默认 CPU，可选 Apple GPU（MPS）。
3. 有两种样本来源。对本次开启后的成功回答点「有帮助」，再点「加入训练集」并明确授权，只会提交当轮问答。此入口需要智能体学习已开启、记录仍在窗口内、工具没有出错或被拒。点赞本身不会加入训练集。也可在进化面板「导入样本」粘贴独立审核过的标准问答，每行一个 JSON 对象，如 `{"question":"查询订单状态的工具名","answer":"order_status"}`。单次最多 4 MB。按规范化问题去重，约 20% 的独立样本固定留作评测，实时回答不能充当独立评测。系统遮盖部分密钥、邮箱和手机号，无法识别所有隐私，请人工审核并脱敏。
4. 每轮至少新增 100 条训练样本，并有 20 条独立评测样本，才能点「开始训练」。后台训练并评测当前模型的适配器。评测按标准答案精确匹配，适合可验证的短回答。通过率至少 90%，且基础模型和上一版本答对的问题都不退步，才会按会话分配 5% 的灰度流量。面板显示当前版本、最新评测和灰度反馈。若训练中断，可再次手动启动。
5. 无工具对话可直接由适配器回答，保留系统提示与同模型历史，按轮返回并标记版本。挂载工具时仍走原模型服务。适配器已接管的请求如果失败，不再转发给原服务。有效评价每 20 条结算一次，18 条及以上认可可发布或保持生效，否则自动回滚。风格偏好不计分。未提交的模型评审凭据在进程退出后失效，智能体反馈仍可保存。
6. 「回滚模型」恢复上一版或原服务。「关闭进化」会中止训练，保留样本和版本。关闭后可「清除进化数据」并更换基础权重。样本以本地明文 SQLite 数据和训练文件存放在 `studio/evolution/<连接 UUID>/lora` 下，删除会话或清除智能体学习记录不会移除这些数据。清除进化数据或删除模型连接会删除独立训练目录，保留外部基础权重。

### 工具调用样本

在「模型服务 → 模型进化 → 导入样本」可导入已授权、脱敏的结构化示例。工具名应使用当前模型实际看到的名称。每行一个 JSON 对象。

```json
{"question":"东京现在几点","tools":["world_clock"],"tool_call":{"name":"world_clock","arguments":{"zone":"Asia/Tokyo"}}}
```

与问答样本共用训练、留出评测、灰度和回滚机制。普通对话授权加入训练集时不会抓取原始工具参数。另在「工作中心 → 记忆与技能 → 配置检索」勾选「启用本地 LoRA 工具建议」后，命中试用的带工具请求可接收建议。宿主检查建议的工具名在本轮授权列表中、参数为对象且长度合规。原模型决定是否调用，调用仍受原工具权限约束。未开启、未命中或建议无效时，原模型照常处理。

### 训练 Agent

在「模型服务 → 模型进化 → 开始训练」中，确认框默认勾选「由本机训练 Agent 生成训练指令」。只有确认训练且样本数量达标后才向当前连接的本机模型发起一次独立请求。取消勾选可沿用固定参数。在生成失败、超出限制或训练期间模型连接已关闭时，本次请求停止，不会自动改用另一套参数。

生成请求只带训练目标、模型结构、设备类型、可用投影层、秩上限、样本数量和已发布适配器的结构信息。生成会话没有工具和聊天历史，不包含训练问答、评测答案、权重路径或训练目录。模型服务仍使用该连接原有的认证方式。

[Rust 校验器](../crates/xihe-ecs-agent/src/model_evolution/program.rs)接受的代码是一组固定顺序的 JSON 指令。以下示例为两轮文本 LoRA 微调。

```json
[
  {"op":"lora","target":"qkvo","rank":4},
  {"op":"probe"},
  {"op":"fit","rate_ppm":300},
  {"op":"fit","rate_ppm":100},
  {"op":"evaluate"}
]
```

- `lora` 只能选择本机探测到的线性层组合。可选 `qv`、`qkvo` 或融合的 `qkv_proj` / `query_key_value`（`fused`）。秩只能取 2、4、8、16，并受实际投影维度限制。Glimmer 限文本层 QV，秩最高 8。继续训练已发布的适配器时，投影和秩必须与上一版一致。
- `probe` 用合成问答执行前向和反向检查，不更新权重。缺少梯度或出现非有限损失会终止本轮。
- 每个 `fit` 训练一轮，最多三轮。学习率以百万分之一为单位，取值 10 到 2000。示例两轮依次使用 0.0003 和 0.0001。
- `evaluate` 使用宿主保留的独立评测集。灰度、发布和回滚仍由原有规则控制，Agent 无权修改。

Rust 只把校验通过的数值和层类型传给固定的本机 PyTorch 训练函数。生成内容不能执行 Shell、导入依赖、改写文件路径、指定数据源或关闭验收。生成期间若样本数量或适配器发生变化，需要重新生成。面板显示训练指令摘要，完成的版本在 `report.json` 中保留参数和试跑结果。该功能目前覆盖受支持的 LoRA 训练，不能为任意新架构安装执行后端。

### Glimmer 1.5

`glimmer_1_5` 可直接使用同版本的 [Muse Glimmer 1.5 30B BF16 权重](https://huggingface.co/meta-models/Muse-Glimmer-1.5-30B/blob/main/GETTING_STARTED.md) 作为训练目标。Xihe 检查模型版本、分片和文本层形状。当前仅为文本层的注意力投影训练 LoRA，视觉层冻结。不要选择 ExecuTorch 的 `.pte`、`.ptn`、GGUF 或量化版目录。原有 `muse-inference` 推理服务可继续运行，纯文本灰度流量由独立的本机进程使用 BF16 权重和适配器处理。其他应用和原服务不会加载该适配器。

Glimmer 需要支持多模态模型的 Transformers 版本。以下命令创建独立的训练环境，不影响普通模型使用的环境。

```sh
uv venv --python 3.12 ~/.local/share/xihe/evolution-glimmer
uv pip install --python ~/.local/share/xihe/evolution-glimmer/bin/python3 torch==2.8.0 numpy==2.0.2 transformers==5.18.0 safetensors==0.8.0
```

如需准备权重，可在确认约 59.6 GB 的下载量和磁盘空间后自行运行 `~/.local/share/xihe/evolution-glimmer/bin/hf download meta-models/Muse-Glimmer-1.5-30B`。重新打开进化面板即可识别缓存。只提供推理包时仍可使用智能体的经验学习。升级前的双模型配置不会再启用。旧版样本和适配器在原目录保留，新流程独立存储。

### 本地训练环境

应用优先使用 `XIHE_EVOLUTION_PYTHON` 指定的可信 Python 解释器绝对路径，其次为 Glimmer 选择上面的专用环境，其他情况使用 `~/.local/share/xihe/evolution/bin/python3`。普通聊天无需 Python。新机器可在专用虚拟环境中安装测试使用的版本。

```sh
uv venv --python 3.12 ~/.local/share/xihe/evolution
uv pip install --python ~/.local/share/xihe/evolution/bin/python3 torch==2.8.0 numpy==2.0.2 transformers==4.57.6 safetensors==0.7.0
```

## Hermes 技能

「扩展市场」可发现 `~/.hermes/skills` 与 `~/.hermes/profiles/*/skills` 下分类目录中的 `SKILL.md`。导入时读取平台和所需环境变量声明，按智能体启用技能。兼容范围为技能说明与参考文本，不启动 Hermes 服务、脚本或生命周期钩子。

## OpenClaw 兼容边界

| 入口 | 支持内容 | 运行条件 |
| --- | --- | --- |
| [ClawHub 公开目录](https://github.com/openclaw/clawhub/blob/main/docs/http-api.md) | 技能和插件分别按游标翻页。关键词搜索每类最多请求 100 项，达到上限时会提示缩小搜索范围 | 浏览和搜索直接读取公开接口，无需 CLI 或个人凭据 |
| [ClawHub 技能](https://docs.openclaw.ai/cli/skills) | 安装、查看依赖、按智能体启停、卸载 | 安装需要本机 OpenClaw CLI |
| [ClawHub 插件](https://docs.openclaw.ai/cli/plugins/install) | 显式确认来源后交给官方安装器，保留安装策略检查，默认不启用 | CLI 需支持 ClawHub 和 `--no-enable` |
| [技能](https://docs.openclaw.ai/tools/skills) | YAML 头、正文、`metadata.openclaw` 和旧名、系统及依赖检查、显式调用、技能目录内文本资料 | 不运行技能中的任意 Shell、安装脚本和二进制程序。依赖其他工具的技能仍需配置对应工具 |
| [原生插件清单](https://docs.openclaw.ai/plugins/manifest) | `openclaw.plugin.json`、`package.json` 中的 `openclaw.runtimeExtensions` 或 `openclaw.extensions` 及清单声明的技能目录 | 本地导入复制扩展目录，跳过依赖目录、构建目录、.git 和 .env。请提供已构建且依赖可解析的入口 |
| [工具插件](https://docs.openclaw.ai/plugins/sdk-entrypoints/define-tool-plugin) | JS、可擦除类型的 TS、`registerTool`、同步工具工厂、`pluginConfig`、SDK 的 `defineToolPlugin` | Node.js 24+。SDK 适配已在 OpenClaw 2026.12.18、Node 26 验证。每次发现和调用都使用新进程 |
| [插件包](https://docs.openclaw.ai/plugins/bundles) | 根目录或 .claude-plugin、.cursor-plugin、.codex-plugin 中的 plugin.json 声明或附带的技能 | 不自动执行包中的 MCP、命令、钩子或服务 |
| [OpenClaw Gateway](https://docs.openclaw.ai/gateway/openai-http-api) | 使用网关端已配置的智能体和扩展。预设地址为 `http://127.0.0.1:18789/v1`，模型 ID 如 `openclaw:main` | 需要在现有网关开启 Chat Completions 端点，按网关要求输入令牌 |

本机发现会读取 `~/.agents/skills`、OpenClaw 默认工作区、用户技能和插件目录、托管 npm 项目及运行时的扩展清单。插件声明的技能也会单独列出，同一目录的符号链接会去重。其他路径可通过「本地导入」指定。标有「网关内置」的插件依赖 OpenClaw 运行时，可通过已配置的网关使用。

技能和插件卡片优先显示扩展随附的图标，支持清单指定的图片、`assets/icon.png` 等常用路径，以及技能的 `agents/openai.yaml` 和 `metadata.openclaw.emoji`。本机图片限扩展目录内的 PNG、JPEG、WebP 或 SVG，最大 512 KiB。在线图标只从 ClawHub 的图标目录读取，Lucide 图标名在本机解析。未提供图标或图片加载失败时使用默认图标。

Xihe 本地适配的是工具和技能接口，没有实现整个 Gateway 的通道、模型提供方、后台服务、生命周期钩子或所有 SDK 运行时接口。网关端配置与 Xihe 本机安装相互独立，Xihe 不会把插件推送到网关。SDK 解析优先使用 macOS OpenClaw 管理的运行时。

## 数据和权限

- 数据位于 Tauri 应用数据目录下的 `studio`，macOS 默认是 `~/Library/Application Support/co.app.xihe-app/studio`。对话、角色指令和连接元数据存放于 `library.json`。模型凭据与手填插件配置仅存于后台服务内存。对话内容本身会保存在磁盘。工作空间由一个服务持有写入和调度权限。桌面通过私有目录下的 Unix 套接字 `.ipc/rpc` 连接，仅校验同一系统用户，同账号的其他程序也可能访问服务。锁在进程退出时释放，无需删除锁文件。
- 每个安装包有独立的 `packages/<UUID>`。调用 OpenClaw CLI 时使用专用 HOME、状态和配置目录。卸载只移除 Xihe 中的副本。没有自动迁移旧工作台的会话、凭据或授权。
- 安装插件前请核对来源和声明的能力。启用会加载插件入口，之后模型可以自动调用工具。发现和执行 Node 工具插件及本机 MCP 时，使用 macOS `sandbox-exec` 限制文件读取、网络、写入和子进程，无法启动沙箱时拒绝执行。进程不继承模型密钥，可读取授权的包目录、所需系统库、Homebrew Cellar、可用的插件 SDK 和文件元数据。安装阶段调用的 OpenClaw CLI 不在此沙箱内。请勿导入含敏感文件的目录。
- 技能正文和工具返回的内容可能发往当前模型服务。单次会话请求最多 8 轮推理、12 次工具调用，单个插件进程超时 30 秒。配置语法检查仅验证 JSON 对象，具体字段由插件解释。

## 开发和验收

从仓库根目录执行以下命令打包 macOS 桌面端。需要 Rust 稳定版、Xcode 命令行工具、Trunk 和 Tauri CLI。

```sh
rustup target add wasm32-unknown-unknown
cargo install --locked trunk --version 0.22.2
cargo install --locked tauri-cli --version 2.13.0
scripts/build_macos.sh
```

脚本在 `xihe-app` 中构建 Tauri 应用，使用已有的图标资源。通过本地签名校验、隐藏窗口启动及压缩包校验后生成 `target/Xihe.app` 和 `target/Xihe-macOS.zip`。启动测试使用临时工作空间，等待 Leptos 首次通过 Tauri IPC 成功加载数据后退出。产物没有 Apple 公证。

以下开发命令从 `xihe-app` 目录运行。工具插件、本机 MCP 和浏览器操作需要 Node.js。从 ClawHub 安装需要本机能找到 `openclaw`，也会查找 `~/.openclaw/bin/openclaw`。

```sh
rustup target add wasm32-unknown-unknown
cargo tauri dev
cargo tauri build --bundles app
```

常规测试使用临时目录。工具调用测试需 Node.js，在线市场和本机 SDK 验收单独运行。UI 测试通过测试专用标准输入输出连接真实 Rust 后端。浏览器需可用的 Playwright 和 Chromium，可用 XIHE_CHROME 指定 Chrome 路径。

```sh
cargo fmt --all --check
cargo clippy --locked -p xihe-app --tests -- -D warnings
cargo clippy --locked --target wasm32-unknown-unknown -p xihe-app-ui -- -D warnings
cargo test --locked -p xihe-app --lib
cargo test --locked -p xihe-app --lib official_sdk_tool -- --ignored
cargo test --locked -p xihe-app --lib browser_recipe -- --ignored
cargo test --locked -p xihe-app --lib live_catalog_pages -- --ignored
cargo test --locked -p xihe-app --lib live_registry -- --ignored
# 使用临时目录，下载官方 Lobster 插件并执行固定的本地数字回显测试
cargo test --locked -p xihe-app --lib live_clawhub_tool -- --ignored
trunk build --release
cargo build --locked --release -p xihe-app
export XIHE_TEST_WORKER="$PWD/target/release/xihe-app"
python3 -B scripts/runtime.py "$XIHE_TEST_WORKER"
node scripts/ui.cjs
# 可选，用已配置的 PyTorch 环境验证工具样本训练、建议、灰度及回滚
XIHE_TOOL_TEST=1 XIHE_EVOLUTION_PYTHON="$HOME/.local/share/xihe/evolution/bin/python3" HF_HUB_OFFLINE=1 ~/.local/share/xihe/evolution/bin/python3 -B scripts/runtime.py "$XIHE_TEST_WORKER"
# 合成小模型的离线训练、验收、重启、推理、回滚和中断测试
~/.local/share/xihe/evolution/bin/python3 -B scripts/evolution.py
# 包含界面操作。可设置 XIHE_TEST_MPS=1 让 Rust 集成测试使用 Apple GPU
~/.local/share/xihe/evolution/bin/python3 -B scripts/evolution.py --ui
# 使用临时生成的两层 MuseGlimmer 模型，验证 BF16 训练、文本层隔离、重启推理和回滚
~/.local/share/xihe/evolution-glimmer/bin/python3 -B scripts/glimmer.py
XIHE_TEST_MPS=1 ~/.local/share/xihe/evolution-glimmer/bin/python3 -B scripts/glimmer.py
```
