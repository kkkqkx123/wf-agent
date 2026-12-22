# Token 估算、计数、定价与用量

本篇覆盖 `wf-llm` 暴露的 token 能力：文本/消息估算、provider 形状计数、定价解析、
用量归一化与记账。token 模块是纯计算与数据模型，定价解析器的组合实现位于
`wf-pricing`（见 `docs/infra/pricing/README.md`）。

## count（估算）

- `estimate_message_tokens(message)` / `estimate_messages(messages)`：消息级估算（默认估算器）；`_with` 变体接受显式估算器。
- `estimate_request_tokens(request)`：请求级估算（含工具声明），按请求的 `token_estimation` 选择估算器。
- `estimate_tool_declarations(tools)`：工具声明 token 估算。
- `estimate_image_tokens`：图像 token 估算。
- `TokenCountResult`：一次请求计数的数值与来源。`source` 三层各一值（`provider` / `local_tokenizer` / `local_heuristic`），命中本地分词器时同时带 `tokenizer_id`；`raw` 只是 provider 响应载荷，不再兼任来源判据。来源在 llm-suite-client 的回退判定处一次定死：有计数端点走接口且失败向上抛错，无端点才本地回退并如实标记（mock 客户端同理标记本地层）。预检精化（`refine_request_estimate`）是全仓唯一允许在决策路径调用 provider 计数的点：只喂警告事件、永不阻塞请求，失败保留本地值并标记本地来源。

## estimation

- `TokenEstimator`：估算器；配置了本地分词器时文本走分词器，否则走系数启发式。无进程级默认入口：纯文本用 `TokenEstimator::default().estimate_text(text)`，请求相关计数用 `estimator_for_request(request)` 派生的同一估算器，保证 prompt 与 completion 同尺。
- `find_split_point(text, max_tokens)`：在 token 预算内切分文本；分词器能给出 token ends 时按真实 token 边界切分，否则走系数行走。当前无主线调用方。准入规则：只有以 token 为预算单位对文本切分的需求才可接入，且必须用会话冻结的估算器调用；字节、行、字符与 UI 呈现截断不在改造范围。
- `estimate_request_tokens_detailed`：返回 token 数与实际使用的分词器 id，供诊断与展示。

## tokenizer

- `Tokenizer`：同步文本分词器契约（`encode_len` / `encode_token_ends` / `id`）；ends 默认不可用，tiktoken 与 HF 后端可给出每 token 的结束字节偏移，HF 编码失败回退系数估算而不返回零。
- `TokenizerSpec` / `TokenizerKind` / `TiktokenEncoding`：profile/request 上的声明式配置。
- `resolve_tokenizer`：热路径解析，失败时告警并回退系数。
- `resolve_tokenizer_checked`：诊断与启动校验使用，返回具体错误。
- `backend_available`：当前构建是否编译了指定后端。
- 后端由 feature 控制：`tokenizer-tiktoken`（OpenAI BPE）、`tokenizer-hf`（本地 `tokenizer.json`）。
- 解析结果按规范化 spec 进程内缓存；HF 缓存键包含路径、文件大小与修改时间。
- 模型默认映射由 llm-suite 分词器层单一提供（`auto_encoding_for_model`，分隔符边界匹配）；`wf-llm` 门面的 `default_tokenizer_for_model` / `resolve_token_estimation` 只做委托合成，profile 显式配置（`tiktoken`/`hf`/`heuristic`）原样保留，未命中保持原请求形状。已停服的旧模型家族（GPT-3/Codex 补全系列及其别名）不做模型名映射。
- 启动校验（wf-runtime）：显式规格在启动组装期 checked 解析，后端未编译或文件不可加载直接终止启动并指明 profile；自动映射的失败保持 best-effort，告警后回退启发式。config 层只验文件存在、普通文件与大小，加载责任归启动校验。

## pricing（成本计算）

- `TokenPricing` / `TokenPricingTier`：定价模型与阶梯。
- `TokenCost`：单次调用成本。
- `CacheTokenScope`：缓存 token 归属范围。
- `compute_cost` / `compute_baseline_cost` / `compute_cache_savings`：成本计算函数。

## pricing_resolver

- `PricingResolver` / `ResolvedPricing`：定价解析器 trait 与解析结果。
- 运行时两级解析：存储 `pricing_rule` 手动规则优先，运行时 LiteLLM 目录快照价格投影兜底。手动规则与 provider 命名空间翻译由 `wf-pricing` 提供（`StoragePricingResolver` + `ProviderMappedPricingResolver`）；目录投影由 `wf-llm-catalog` 的目录服务实现同一 trait，刷新后新用量立即使用新价格。无存储时仍可用目录价格；只有条目实际携带价格字段才有价格投影，缺失不冒充零价。

## usage（用量与记账）

- `NormalizedUsage`：归一化用量（input/output/total/reasoning/cache_read/cache_write）。
- `LlmCallContext`：调用上下文（model/profile/provider/format/execution_id）。
- `LlmUsageReport`：单次调用用量报告；其 `to_history` 审计条目带来源三字段（`format` 线格式、`input_source` 来源层、`tokenizer_id` 本地分词器标识），估算回退条目计数清零并标记 `estimated`。会话侧 `TokenUsageTracker`（`wf-execution-shared`）是检查点内的双轨记账：历史三字段保持缺失（来源审计以 metrics 记录为准），估算回退保留估算数量仅打标记——任务预算与展示依赖该数量，决策轨与计费轨分离保证估算不冒充 provider 用量。
- `normalize_usage`：provider 原始用量 → 归一化用量。
- `token_accounting` / `TokenAccounting`：用量记账累加器。
- `ReasoningTokenScope`：推理 token 归属范围。

## 语义约定

- **三层职责**：provider 计量（响应 usage 与计数接口）是事后实际用量与计费的权威，不进每轮决策热路径；本地分词器是与目标模型同源时文本计量的本地精确值与 token 边界依据，但不冒充请求总量精确（结构开销仍由系数计量）；启发式估算是任何时刻可用的同步兜底与结构开销的唯一定量来源，不用于计费。决策轨（准入、上下文预算、压缩触发、截断）只用本地计量；计费轨 provider usage 优先，估算回退必须带 estimated 标记端到端；校准偏置（实际减估算的 EWMA）是 provider 数进入决策轨的唯一通道。
- **同尺与会话冻结**：任何比较、减法与预算判断两边必须出自同一估算器。一个会话冻结一个估算器（agent 在 loop 入口按 profile 解析、workflow 在消息上下文窗口建立时按节点请求解析），冻结配置存入会话/数组的 compaction 状态随检查点持久化；模型在轮边界切换并重新冻结时，用存储消息同步重算热值与块尺寸，持久化尺寸不按新尺度重新解释。压缩账本（块尺寸、热估算、稳定投影、计划成本、写回计数与 shrink proof 两侧）全程走冻结估算器；`CompactionCall.hot_tokens` 是已校准的本地估算热值，不是 billed 累计。无模型上下文的纯闸门（directive 长度、文件/工具结果折叠门槛）列为默认轨豁免：只计数、不与模型窗口比较。
- **双计数视图**：同时保留 provider 原始计数（prompt/completion/reported_total）与
  归一化计数（input/output/total），reported_total 仅用于对账。
- **缓存 token 归属**：Anthropic 风格（缓存创建成本存在）时 prompt_tokens 不含缓存
  token（`SeparateFromPrompt`）；否则 `IncludedInPrompt`。
- **定价唯一路径**：计价走 pricing 路径（手动 `pricing_rule` → 运行时目录价格投影）；`ModelMetadata` 是结构元数据，不承载费用字段。
- **热路径**：存储定价解析器在构造时加载内存镜像，解析为同步 HashMap 查找，不阻塞存储后端。
