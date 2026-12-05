# 分模型 Token 估算系数设计

## 一、背景

当前 `llm-suite-token` 的估算器使用一组全局固定系数：

| 维度 | 默认值 |
|---|---:|
| CJK 字符 | 1.0 token/字符 |
| 拉丁字符 | 0.25 token/字符 |
| ASCII 标点 | 1.0 token/字符 |
| ASCII 空白 | 0.2 token/字符 |
| 其他 Unicode | 1.0 token/字符 |
| 每条消息开销 | 4 token |
| 图片 base64 | `ceil(pixels / 750) + 200` |
| 远程图片 | 170 token |
| 音频/文件附件 | 200 token |

这些值对混合文本是一个合理的保守估计，但不同模型的分词器倾向差异很大：

- Claude 系列对英文大约 3.5 字符/token，对中文接近 1 字符/token。
- GPT-4o / o 系列对英文接近 4 字符/token，对代码符号和 JSON 的分段方式不同。
- Gemini 对多语言、长数字、URL、Base64 的分段与 OpenAI/Anthropic 不一致。
- 某些兼容端点（本地 vLLM、DeepSeek、Qwen）使用自己的 tokenizer，空白、标点、CJK 的单位成本可能明显偏离默认值。

固定系数会导致：

1. 上下文预算判断偏保守或偏激进，压缩触发过早或过晚。
2. `estimated_tokens` 与 provider 返回的 `prompt_tokens` 长期偏离，用户无法判断预算是否可信。
3. 图片、附件、工具声明的估算无法按模型校正。

因此需要支持用户按模型配置估算系数，并允许用户用真实 provider 用量校准。

## 二、方案比较

### 方案 A：继续使用全局固定系数

优点是零配置、行为稳定；缺点是无法适配不同 tokenizer，预算误差只能靠调大安全边际掩盖。**不推荐**。

### 方案 B：建立全局“模型 → 系数”注册表

优点是一次配置可被同一模型的所有 profile 复用；缺点是：

- 当前项目没有独立的模型配置文件族，`ModelMetadata` 主要来自 LiteLLM 静态表，不适合承载用户校准值。
- 需要新增注册表、加载顺序、热更新和并发一致性。
- 服务端多模型并发时，任何“当前模型”的全局可变状态都会串扰。

**不推荐作为第一阶段方案。**

### 方案 C：Profile 级配置 + 请求级覆盖（推荐）

`LlmProfile` 已经绑定 provider、model、context window 和 tokenizer 相关行为，是用户校准的自然落点：

- 同一模型可以建多个 profile，分别适配不同端点或不同 tokenizer 版本。
- 配置随 profile 的现有加载、合并、校验、导入导出链路自动生效，不需要新配置族。
- `LlmRequest` 可携带一次性覆盖，便于测试、压测和特殊调用，不污染 profile。

**推荐采用 C。**

### 方案 D：自动学习/自动校准

需要采集大量真实请求的 provider usage，并处理流式、重试、缓存 token、不同 provider 口径；误差反馈还会影响压缩策略，形成闭环风险。当前阶段**不实现**，只提供手动校准方法。

## 三、配置模型

在 profile 中新增可选表：

```toml
[token_estimation]
# 文本分类系数
cjk_factor = 1.0
latin_factor = 0.25
symbol_factor = 1.0
whitespace_factor = 0.2
other_unicode_factor = 1.0

# 结构开销
message_overhead = 4
tool_overhead = 0

# 图片
image_pixels_per_token = 750.0
image_base_tokens = 200
remote_image_tokens = 170

# 音频/文件附件
attachment_overhead = 200
```

字段语义：

| 字段 | 默认值 | 说明 |
|---|---:|---|
| `cjk_factor` | 1.0 | CJK 字符每字符 token 数 |
| `latin_factor` | 0.25 | ASCII 字母/数字每字符 token 数 |
| `symbol_factor` | 1.0 | ASCII 标点每字符 token 数 |
| `whitespace_factor` | 0.2 | ASCII 空白每字符 token 数 |
| `other_unicode_factor` | 1.0 | 非 CJK、非 ASCII 字符每字符 token 数 |
| `message_overhead` | 4 | 每条消息的角色/分隔符等固定开销 |
| `tool_overhead` | 0 | 每个工具声明除文本外的固定开销 |
| `image_pixels_per_token` | 750.0 | base64 图片每多少像素折算 1 token，必须大于 0 |
| `image_base_tokens` | 200 | 每张 base64 图片的固定开销 |
| `remote_image_tokens` | 170 | 每张远程图片的固定估算 |
| `attachment_overhead` | 200 | 每个音频/文件附件的固定开销 |

所有系数必须为有限非负数；`image_pixels_per_token` 必须为有限正数。未设置的字段沿用默认值。

解析顺序：

```
LlmRequest.token_estimation（一次性覆盖）
  > LlmProfile.token_estimation（模型/profile 校准）
  > TokenEstimator::default()（全局默认）
```

## 四、代码落点

### 1. `llm-suite-types`

- 新增 `TokenEstimationConfig`，所有字段 `Option<T>`，支持 TOML 反序列化和 `validate()`。
- `LlmProfile.token_estimation: Option<TokenEstimationConfig>`。
- `LlmRequest.token_estimation: Option<TokenEstimationConfig>`，仅用于本地估算，不参与 provider 序列化。

### 2. `llm-suite-token`

- `TokenEstimator` 从 2 个系数扩展为完整系数集。
- `TokenEstimator::from_config(&TokenEstimationConfig)` 负责合并默认值。
- `estimate_tokens` 保持默认行为。
- `estimate_message_tokens_with`、`estimate_messages_with`、`estimate_tool_declarations_with`、`estimate_request_tokens_with` 接受显式估算器。
- 现有 `estimate_message_tokens` / `estimate_request_tokens` 保持兼容；`estimate_request_tokens` 自动读取 `request.token_estimation`。
- 图片、附件、工具声明、消息开销全部改为读取估算器字段。

### 3. 主仓库

- `wf-config` 在 profile 加载/校验时检查 `token_estimation`。
- `wf-types::new_llm_request` 新字段默认 `None`。
- `wf-agent` 在装配 loop 时从 profile 复制配置到 entity，并在每次请求装配时写入 `LlmRequest`。
- `wf-workflow` 的 LLM 节点在拿到 profile 后写入 `LlmRequest`。
- `wf-chat` 的 `ChatTemplate` 支持携带配置，`wf-api` tree 路径从 profile 填充。
- provider 的 `count_tokens` 回退估算和 gateway metrics 自动使用请求上的配置，无需额外改动。

## 五、用户校准方法

1. 选择一个 profile，先使用默认值跑 10–20 条代表性请求（纯英文、中文、代码、JSON、长工具声明、图片）。
2. 对比记录中的 `estimated_tokens` 与 provider 返回的 `prompt_tokens`（或 `usage.prompt_tokens`）。
3. 按内容类型调整：
   - 纯英文持续高估：调低 `latin_factor`。
   - 中文持续低估：调高 `cjk_factor`。
   - 代码/JSON 持续低估：调高 `symbol_factor`。
   - 空白敏感模型：调高 `whitespace_factor`。
   - 图片偏差大：调整 `image_pixels_per_token` 或 `image_base_tokens`。
4. 每次只改一个维度，重新跑同一组样本，直到误差落在可接受区间。
5. 把最终值写入该模型 profile 的 `[token_estimation]`，不要写入全局默认。

建议先用 provider 的精确 `count_tokens` API；估算只用于预算和压缩决策，不用于最终计费。

## 六、测试

- 默认系数下所有既有估算测试保持不变。
- 自定义系数能改变文本、消息开销、工具声明、图片和附件估算。
- `request.token_estimation` 优先于默认值；未设置时行为与旧版一致。
- 配置校验拒绝负数、NaN、Infinity 和零 `image_pixels_per_token`。
- Agent / workflow / chat 请求装配后携带 profile 配置。

## 七、风险与边界

- 估算是启发式，不保证与 provider 完全一致；不应作为账单依据。
- 过高的系数会提前触发压缩，过低会推迟压缩并增加超窗风险；建议保留安全边际。
- 某些消息级账本（例如纯历史块大小统计）没有 profile 上下文，仍使用默认估算器；请求级预算、provider 回退计数和 metrics 已使用配置。后续如需全链路一致，可为这些调用点显式传入 `_with` 估算器。
- 不在本阶段引入自动校准或全局模型注册表。
