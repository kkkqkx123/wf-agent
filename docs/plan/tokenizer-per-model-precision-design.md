# 分模型实际分词器（Tokenizer）接入设计

## 一、结论

需要引入 tokenizer 库，但不能用它替代全部估算路径。采用分层策略：

```text
provider count_tokens API（异步、整请求精确）
        > 本地真实 tokenizer（同步、文本精确）
        > 分模型校准系数（启发式回退）
```

理由：

1. OpenAI 系列（GPT-4o / GPT-4.1 / o 系列 / GPT-5）有公开稳定的 BPE 词表，本地 tokenizer 可以做到接近精确。
2. 自托管或开源模型（DeepSeek、Qwen、Kimi、Mistral、Llama 等）通常随模型发布 `tokenizer.json`，用户提供文件后可以做到文本级精确。
3. Anthropic Claude 与 Google Gemini 未公开发布分词器，本地无法精确；它们真正精确的来源是 provider 的 `count_tokens` 接口。
4. 只调整系数无法解决代码、JSON、URL、Base64 等分段差异。

因此：引入 `tiktoken-rs` 作为 OpenAI 系列本地后端，引入 HuggingFace `tokenizers` 作为自托管模型本地后端；两者都做成可选依赖，按 profile 配置启用。对于未公开分词器的 provider，继续使用“provider 精确计数 + 校准系数”的组合。

## 二、现状

- 估算实现位于 `llm-suite` 子模块的 `llm-suite-token`：`count`、`estimation`、`usage`、`pricing`。
- `TokenEstimator` 原先只包含全局系数：CJK、拉丁、符号、空白、其他 Unicode、消息开销、工具开销、图片与附件公式。
- 请求级配置通过 `LlmRequest.token_estimation` 进入估算器；profile 级配置通过 `LlmProfile.token_estimation` 下发。
- 装配点：agent 生命周期与请求、workflow LLM 节点、chat 模板与 API 对话路径。
- `estimate_request_tokens` 是同步热路径；provider 精确计数由 `LlmGateway::count_tokens` 在接近预算阈值时触发。
- `ModelMetadata` 来自内嵌 LiteLLM 表，不包含 tokenizer 信息。
- `LlmRequest` 只带 `profile_id`，不带 model，因此“按模型自动选择 tokenizer”必须在 profile → request 装配时完成。

## 三、是否需要引入 tokenizer 库

| 模型族 | 是否公开分词器 | 本地能否精确 | 推荐精确来源 |
|---|---|---|---|
| OpenAI GPT-4o / GPT-4.1 / o 系列 / GPT-5 | 是，o200k_base | 接近精确 | 本地 tiktoken，其次 provider count |
| OpenAI GPT-4 / GPT-3.5 / embedding | 是，cl100k_base | 接近精确 | 本地 tiktoken |
| Anthropic Claude | 否 | 不可以 | provider `messages/count_tokens` |
| Google Gemini / Vertex | 否 | 不可以 | provider `countTokens` |
| DeepSeek / Qwen / Kimi / Mistral / Llama | 多数发布 `tokenizer.json` | 提供同版本文件时可以 | 本地 HF tokenizer |
| 本地 vLLM / 自定义端点 | 取决于模型 | 提供文件时可以 | 本地 HF tokenizer |
| 未知模型 | 否 | 不可以 | 校准系数 |

结论：

- 应该引入，但只在能拿到真实词表的模型上启用。
- 不承诺所有模型都精确：Claude 与 Gemini 的本地 tokenizer 不可能与线上完全一致。
- tokenizer 只提升文本分段精度；消息封装、工具声明外壳、图片与附件仍需要系数或 provider 整请求计数。

## 四、方案比较

- 继续只调系数：零依赖，但无法解决结构化文本的分段差异。
- 所有模型内置本地 tokenizer：需要分发词表，体积、许可、版本同步成本高；Claude / Gemini 没有可用词表。不可行。
- 分层计数（采用）：provider 精确计数优先，本地真实 tokenizer 次之，校准系数兜底。
- 只引入 tiktoken：实现简单，但自托管模型仍需 HF tokenizer。可作为第一阶段最小落地。

## 五、配置模型

配置落在 profile 的 `[token_estimation]` 下：

```toml
[token_estimation]
# 现有系数继续保留，作为 tokenizer 不可用时的回退

[token_estimation.tokenizer]
# auto | heuristic | tiktoken | hf
kind = "auto"
# tiktoken 专用，显式指定时必填
# encoding = "o200k_base"
# hf 专用，必须是本地普通文件
# path = "/opt/tokenizers/qwen2.5/tokenizer.json"
# add_special_tokens = false
```

| 字段 | 默认值 | 说明 |
|---|---|---|
| `kind` | `auto` | `auto` 按模型映射；`heuristic` 强制系数；`tiktoken` 指定 BPE；`hf` 加载本地 `tokenizer.json` |
| `encoding` | 由模型推断 | `o200k_base`、`cl100k_base`、`p50k_base`、`p50k_edit`、`r50k_base` |
| `path` | 无 | HF 分词器文件路径；禁止 URL 与运行时下载 |
| `add_special_tokens` | `false` | 默认不把 special tokens 计入文本，避免与消息开销重复 |

语义：

- `auto`：按模型名匹配 OpenAI 系列；其他模型回退启发式。
- 显式 `tiktoken` / `hf`：启用对应后端；未编译、文件不可读或解析失败时告警并回退。
- 文本类系数在真实 tokenizer 可用时不再参与文本计数，只作为回退。
- 消息开销、工具开销、图片、远程图片、附件开销始终保留。
- 解析优先级：请求级 > profile > 模型自动映射 > 系数默认值。

## 六、运行时解析与缓存

- `Tokenizer` 抽象：同步 `encode_len(text)` 与稳定诊断 id。
- 后端：`HeuristicTokenizer` 行为由现有系数实现；`TiktokenTokenizer` 封装 OpenAI BPE；`HfTokenizer` 封装本地 `tokenizer.json`。
- `TokenizerRegistry` 按规范化 `TokenizerSpec` 进程内缓存 `Arc<dyn Tokenizer>`；HF 缓存键包含路径、文件大小与修改时间。
- 首次使用时懒加载；加载失败不缓存失败结果，告警限频。
- 估算 API 保持返回数值，不向调用方抛错；诊断使用 checked 解析接口。
- 不在估算器内部访问网络；provider 计数仍由网关异步 `count_tokens` 负责。
- feature：`tokenizer-tiktoken`、`tokenizer-hf`；`wf-llm` 透传；应用侧默认启用。

## 七、估算语义

- 消息文本、思考文本、工具调用参数、工具结果文本交给当前 tokenizer。
- 工具调用参数与工具声明按实际 JSON 形态序列化后计数。
- `message_overhead` 表示角色、分隔符与 chat template 开销；`tool_overhead` 表示工具声明外壳开销。
- 真实 tokenizer 的 special tokens 默认关闭，避免重复计数。
- 图片、远程图片、附件保持现有公式，真实 tokenizer 不参与多模态 token 计算。
- provider `count_tokens` 是整请求口径，优先级最高；本地 tokenizer 用于离线、低延迟的文本级估算。
- 估算用于预算、压缩与展示，不作为账单依据。

## 八、模型自动映射

- 在 `wf-llm-catalog` 维护“模型 → 本地 tokenizer”映射。
- 只覆盖有公开稳定词表的 OpenAI 系列；按模型家族前缀映射到 `o200k_base`、`cl100k_base` 或 `r50k_base`。
- 剥离 `openai/` 等命名空间前缀；`ft:` 微调与自定义别名不自动映射。
- 未命中返回 `None`，保持启发式。
- 自动映射在 profile → request 装配时完成，由统一的 `resolve_profile_token_estimation` 辅助函数处理。

## 九、代码落点

`llm-suite` 子模块：

- `llm-suite-types`：新增 `TokenizerKind`、`TiktokenEncoding`、`TokenizerSpec`；`TokenEstimationConfig` 增加 `tokenizer` 字段与校验。
- `llm-suite-token`：新增 `tokenizer` 模块；`TokenEstimator` 持有可选 tokenizer；`count` 支持详细估算结果。
- feature 与依赖：`tiktoken-rs`、`tokenizers`。

当前仓库：

- `wf-llm-catalog`：模型默认 tokenizer 映射与 profile 配置合并。
- `wf-llm`：feature 透传、tokenizer 类型与解析接口 re-export、profile 估算配置解析辅助函数。
- `wf-config`：tokenizer 字段形状、HF 文件存在性、普通文件与大小上限校验。
- `wf-agent` / `wf-workflow` / `wf-api`：装配点改用统一辅助函数。
- `wf-runtime`：启用 tokenizer feature，并在启动时校验显式后端是否可用。

## 十、依赖与体积

- `tiktoken-rs`：纯 Rust，内嵌 BPE 词表，覆盖 OpenAI 系列；增加数 MB 二进制体积。
- HuggingFace `tokenizers`：读取 `tokenizer.json`，编译时间与二进制增量更大；关闭 onig、http、progressbar 等可选路径，只保留纯 Rust 反序列化与编码。
- 两者均为可选 feature；应用侧默认启用，插件与 wasm 运行时不需要启用。
- HF 词表由用户提供，不随仓库分发。

## 十一、安全与运维

- 禁止运行时下载词表，只接受本地路径；URL 配置直接校验失败。
- 只接受普通文件，拒绝目录、设备文件与超大文件。
- HF 缓存键包含文件大小与修改时间；替换词表后可重新加载。
- 建议固定词表版本，避免线上服务与本地词表版本漂移。
- 估算不作为账单依据，计费继续使用 provider usage。

## 十二、测试与验收

- 类型校验：非法 kind、非法 encoding、URL 路径、字段组合冲突被拒绝。
- tokenizer 解析：auto/heuristic 返回空；tiktoken 已知文本计数与缓存复用；HF 缺失文件报错。
- 配置校验：HF 路径不存在被拒绝；tiktoken 显式 encoding 通过。
- 模型映射：OpenAI 家族命中，Claude / Gemini / 非 OpenAI 模型不命中，微调模型不命中。
- 回退：后端未启用或加载失败时不 panic、不阻断请求。
- 编译与测试覆盖默认、只 tiktoken、只 HF、两者全开四种 feature 组合。

## 十三、分阶段实施

阶段一：OpenAI 本地精确

- 类型、配置、校验与 tiktoken 后端。
- 模型自动映射与统一装配辅助函数。

阶段二：自托管模型词表

- HF 后端、文件缓存与安全限制。
- feature 组合测试与文档。

阶段三：诊断闭环

- `estimate_request_tokens_detailed` 返回 token 数与实际 tokenizer id。
- `backend_available` 支持启动校验与诊断；按线格式的封装策略与估算偏差 metrics 留作后续可选项。

## 十四、风险与边界

- Claude 与 Gemini 无法本地精确，必须保留 provider 计数路径。
- `tokenizer.json` 版本与线上服务不一致会产生系统性偏差。
- chat template、special tokens 与工具声明封装仍由系数近似。
- tokenizer 库增加二进制体积、编译时间与常驻内存。
- 配置错误后静默回退可能让用户误以为已精确；需要启动校验与限频告警。
- 不实现自动下载、自动校准或全局模型 tokenizer 注册表。
