# 按模型自定义 Token 估算系数设计

## 背景

本地 token 估算器（`llm-suite-token`）目前使用一组全局常量：CJK 1.0、拉丁 0.25、符号 1.0、空白 0.2、消息开销 4、图片 750 像素/token 等。不同厂商、不同代际模型的分词器差异明显：

- 同一段英文在 GPT 与 Claude 上可能相差 10%~30%；
- 代码、JSON、工具声明中的符号密度高，固定 1.0 的符号系数容易高估或低估；
- 中文、日文、韩文的分词粒度不同；
- 图片计价方式（按像素、按块、固定值）差异更大。

估算值用于上下文预算、压缩触发、provider `count_tokens` 回退和 metrics，偏差会直接影响压缩时机与请求是否超限。因此需要允许用户针对每个模型实测后给出合适系数。

## 方案比较

| 方案 | 说明 | 优点 | 缺点 |
| --- | --- | --- | --- |
| A. 保持全局常量 | 所有模型共用一套系数 | 实现最简单 | 无法适配不同分词器，误差不可调 |
| B. 全局可配置 | 进程级一份 `token_estimation` | 配置集中 | 多模型并发时互相污染，无法按模型区分 |
| C. 按模型注册表 | 以 model id 为键维护系数表 | 可区分模型 | 与 provider/profile 体系重复，模型名不稳定，跨 provider 冲突 |
| D. Profile 级 + 请求级覆盖 | 系数挂在 `LlmProfile`，请求可覆盖 | 与现有 profile 体系一致；并发安全；便于校准 | 需要把字段接入请求构造链路 |

采用 **方案 D**：

- `LlmProfile.token_estimation` 是该模型服务的默认校准值；
- `LlmRequest.token_estimation` 是单次请求覆盖，便于用户用实测数据临时验证；
- 解析顺序为 **请求级 > profile > 内置默认值**；
- 配置只在本地参与估算，不序列化到 provider 请求。

## 配置结构

新增 `TokenEstimationConfig`，全部字段可选，未设置时沿用内置默认值：

| 字段 | 类型 | 默认值 | 含义 |
| --- | --- | --- | --- |
| `cjk_factor` | f32 | 1.0 | 每个 CJK 字符折算 token |
| `latin_factor` | f32 | 0.25 | 每个非符号拉丁字符折算 token |
| `symbol_factor` | f32 | 1.0 | 每个 ASCII 标点折算 token |
| `whitespace_factor` | f32 | 0.2 | 每个空白字符折算 token |
| `other_unicode_factor` | f32 | 1.0 | 非 ASCII 非 CJK 字符折算 token |
| `message_overhead` | u32 | 4 | 每条消息固定开销 |
| `tool_overhead` | u32 | 0 | 每个工具声明固定开销 |
| `image_pixels_per_token` | f32 | 750.0 | 每 token 对应像素数，必须大于 0 |
| `image_base_tokens` | u32 | 200 | 每个内联图片固定开销 |
| `remote_image_tokens` | u32 | 170 | 远程图片固定估算 |
| `attachment_overhead` | u32 | 200 | 音频/文件附件固定开销 |

校验规则：

- 所有 f32 系数必须有限且非负；
- `image_pixels_per_token` 必须有限且大于 0；
- 校验发生在 profile 加载阶段，错误信息以 `token_estimation:` 前缀返回。

## 代码落点

- `llm-suite-types`：新增 `token_estimation` 模块与 `TokenEstimationConfig`；`LlmProfile`、`LlmRequest` 增加字段，请求侧标记 `skip_serializing`。
- `llm-suite-token`：
  - `TokenEstimator` 扩展为 11 个公开字段，`Default` 保持历史默认值，`new(cjk, latin)` 保持兼容；
  - 新增 `TokenEstimator::from_config`，只覆盖配置中出现的字段；
  - `estimate_*_with` 系列接受显式估算器；`estimate_request_tokens` 自动读取请求级配置；
  - 工具、图片、附件、消息开销全部改为读取估算器字段。
- `wf-types`：`new_llm_request` 初始化新增字段；新增 `with_token_estimation` 帮助函数。
- `wf-config`：`validate_llm_profile` 调用 `TokenEstimationConfig::validate`。
- `wf-agent`：`AgentLoopEntity` 保存 profile 校准值，构造请求时注入。
- `wf-workflow`：LLM 节点按 `profile_id` 注入。
- `wf-chat` / `wf-api`：`ChatTemplate` 携带校准值，会话与树形对话请求继承。
- 文档与样例：`docs/config/llm.md`、`claude-sonnet-4-5.profile.example.toml`。

## 校准方法

1. 选取代表性请求：英文长文、中文长文、代码/JSON、含工具声明、含图片。
2. 记录本地 `estimated_tokens` 与 provider 返回的 `prompt_tokens`（含缓存读写）。
3. 每次只调整一个维度，优先修正误差最大的类别：
   - 纯英文偏差 → `latin_factor`；
   - 中文偏差 → `cjk_factor`；
   - 代码/JSON 偏差 → `symbol_factor`、`whitespace_factor`；
   - 图片偏差 → 像素密度与固定开销。
4. 多轮采样取平均误差，避免针对单条请求过拟合。

估算只用于预算与压缩决策，不用于最终计费；provider 提供精确 `count_tokens` 时应优先使用。

## 测试

- 默认配置与历史行为一致（现有估算测试保持不变）。
- 自定义 `latin_factor`、`message_overhead` 改变消息估算。
- 请求级覆盖优先于默认值。
- 自定义图片像素密度、基础开销、远程图片与附件开销生效。
- 非法系数在 profile 校验阶段失败。
- 解析与序列化：请求级 `token_estimation` 不会出现在 provider 请求体中。

## 风险

- 用户配置过激系数会让预算与压缩阈值失真；校验只拦截非法值，合理范围仍需实测。
- 消息级账本（如按消息累计的 token ledger）仍使用默认估算器，未全链路强制传参；这是当前边界，后续如需逐条精确可再扩展。
- 不同 provider 的 `prompt_tokens` 统计口径不同（是否包含缓存），校准时需使用同一口径。
