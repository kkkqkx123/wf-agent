# Token 集成兼容问题与修改方案

## 背景

`wf-agent` 的 `crates/infra/llm-suite` 子模块已更新到 `c3672e9`，包含 token 估算、分词器、
usage 归一化、用量历史、计价与模型元数据等调整。除运行时 LiteLLM 目录方案（见
`docs/analysis/litellm-runtime-catalog.md`）外，wf-agent 侧还有若干独立的编译兼容、计量审计和
分词器映射问题需要收口。本文只记录这些问题，不重复描述 LiteLLM 目录裁剪、刷新 API 和模型
列表兜底设计。

## 问题总览

| 问题 | 影响 | 处理时机 |
|---|---|---|
| `ModelMetadata.cost` 已被 llm-suite 删除，wf-agent 仍在构造和断言 | 编译失败 | 立即修复 |
| `TokenUsageHistory` 新增字段，wf-agent 的手工构造未补齐 | 编译失败，且历史缺少审计来源信息 | 立即修复 |
| wf-agent 的模型默认分词器映射与 llm-suite `Auto` 重复且规则冲突 | 行为不一致、重复维护、前缀误匹配 | 本次方案统一 |
| 旧文档仍描述已删除字段、旧内嵌表和旧分词器来源 | 文档与代码不一致 | 随代码同步 |
| 子模块指针与 `Cargo.lock` 未随 pull 更新 | 锁定构建失败或依赖不一致 | 立即处理 |

## 问题一：`ModelMetadata.cost` 删除导致的编译错误

### 现状

llm-suite 已把费用字段从 `ModelMetadata` 中移除，计价只保留在 `TokenUsageStats` 和
`PricingResolver` / `compute_cost` 路径。wf-agent 的 `wf-pricing/src/metadata.rs` 在构造
`ModelMetadata` 时仍写入 `cost: None`，单测中仍有 `meta.cost.is_none()` 断言。

相关文档仍写着“模型元数据中的费用字段恒为 `None`”，并把 `cost` 列为 `ModelMetadata` 的
结构字段。

### 分析与决策

费用与模型能力描述属于两个不同的生命周期和数据来源：费用由运行时价格源按调用上下文解析，
模型元数据只描述窗口、模态、reasoning 和思考等级等稳定属性。llm-suite 移除该字段是正确的
收敛方向，wf-agent 不应再保留兼容字段或继续在元数据中讨论费用。

### 修改方案

- 删除 `wf-pricing/src/metadata.rs` 构造中的 `cost: None`。
- 删除对应的 `meta.cost.is_none()` 测试断言；保留其他元数据字段断言。
- 清理注释中“Cost stays on the pricing path”等只服务于旧字段的说明，改为说明元数据不承载费用。
- 同步修改 `docs/infra/plugin/custom-provider.md`、`docs/app/api/07-llm-template-builder.md`
  和 `docs/infra/llm/token.md` 中涉及 `ModelMetadata.cost` 的描述；运行 LiteLLM 目录和价格
  链路的描述按 `litellm-runtime-catalog.md` 的最终方案更新。
- 增加一个编译级验证：`cargo check -p wf-pricing -p wf-llm-catalog --all-targets`。

## 问题二：`TokenUsageHistory` 新字段与用量历史集成

### 现状

llm-suite 的 `TokenUsageHistory` 新增了三个可选审计字段：

- `format`：调用使用的线格式，用于解释 provider 原始计数的缓存/推理口径；
- `input_source`：输入计数的来源层（provider、本地分词器、启发式）；
- `tokenizer_id`：本地分词器命中时的标识。

这些字段在 serde 反序列化侧带有默认值，旧检查点仍能读取；但 wf-agent 在
`crates/engine/wf-execution-shared/src/token_tracker.rs` 中通过结构体字面量手工构造历史条目，
字段增加后直接编译失败。目前 wf-agent 的 `RequestUsage` 只保存计数和费用，不保存格式、来源层和
分词器标识，执行路径拿到的 `TokenUsageStats`、流式 usage 事件也不包含这些信息。

另外，llm-suite 的 `LlmUsageReport::to_history` 对估算回退条目会把计数清零并标记
`estimated = Some(true)`；wf-agent 的 `TokenUsageTracker` 现有语义是估算回退时仍把估算
token 数写入历史，同时用 `estimated = Some(true)` 标记，现有测试明确断言该行为。

### 分析与决策

- 必须立即补齐新字段以恢复编译；旧检查点的反序列化兼容性由 llm-suite 的 serde 默认值保证，
  但需要补 wf-agent 侧的 roundtrip 测试。
- 来源信息不要为了历史记录去扩展 llm-suite 的响应和流式事件结构：metrics sink 侧已经通过
  `LlmUsageReport` 获得 `LlmCallContext`、`input_source`、`tokenizer_id` 和 `estimated`，
  并写入 `TokenUsageRecord`；wf-agent 的执行层 token tracker 是会话/检查点内的双轨记账模型，
  职责不同。
- 保持 `TokenUsageTracker` 现有的“估算回退仍保留估算数量并标记”语义，不改为清零。原因是
  wf-agent 的任务预算、显示和既有测试都依赖历史中的估算 token 数；同时 tracker 的决策轨和
  计费轨分离本身已保证估算不冒充 provider 用量。该差异应在文档中说明，避免与
  `LlmUsageReport::to_history` 的单一调用审计语义混淆。
- 如果后续需要在历史条目中展示格式/来源，可以在 `RequestUsage` 上增加可选的
  `format`、`input_source`、`tokenizer_id` 字段（带默认值和跳过序列化空值），由调用方在已有
  信息处注入；本期不改变执行层通信协议，历史中这三个字段保持缺失，来源审计以 metrics 记录为准。

### 修改方案

- 在 `token_tracker.rs` 的历史条目构造处显式填入三个新增字段为空值。
- 在 `token_tracker` 测试中增加检查点序列化/反序列化 roundtrip 测试，覆盖新增字段缺失的旧状态
  和带新字段的状态，确认估算历史数量与标记保持不变。
- 更新 `TokenUsageTracker` 模块注释，明确其估算回退历史与 llm-suite 审计型历史的差异。
- 检查 `wf-llm/src/token_stream_adapter.rs` 的映射无需改动：它已经转发 estimated、cost 和
  normalized 字段；补充一条估算报告映射测试，确认 estimated 报告不再带价格且字段完整。
- 若未来要统一到 llm-suite 的 `LlmUsageReport::to_history`，单独评估清零估算计数对 UI 和
  预算展示的影响，不在本次直接切换。

## 问题三：模型默认分词器映射重复与规则冲突

### 现状

wf-agent 的 `wf-llm-catalog/src/tokenizer.rs` 自己维护了 `O200K_PREFIXES`、`CL100K_PREFIXES`、
`R50K_PREFIXES`，并通过 `default_tokenizer_for_model` 和 `resolve_token_estimation` 在
`wf-llm` 请求组装前把 `auto` 或缺失配置展开成显式 `tiktoken` 规格。llm-suite 现在已提供
公开的 `llm_suite_token::tokenizer::auto_encoding_for_model`，并在 `Auto` 解析时按相同思路
处理 OpenAI 家族。

两边规则已经不一致：

- wf-agent 把 `text-davinci-003` 映射到 `r50k_base`，llm-suite 映射到 `p50k_base`；
- wf-agent 额外覆盖 `gpt-35`、`codex-mini`、`davinci-002`、`babbage-002`、`text-curie`
  等旧别名/家族，llm-suite 不覆盖；这些别名当前会因 wf-agent 预处理而走不同路径；
- wf-agent 使用简单 `starts_with` 前缀匹配，llm-suite 使用分隔符边界匹配，前者可能把
  `o1`、`o3` 等前缀误匹配到非预期模型名；
- `resolve_profile_token_estimation` 在 wf-agent 层提前展开 `Auto`，导致 llm-suite 自身的
  `Auto` 逻辑在常见请求中实际上被绕过；启动校验也基于这份重复映射。

### 分析与决策

模型名到 OpenAI encoding 的映射属于 llm-suite 分词器层的单一职责，wf-agent 只应处理
profile 显式配置以及调用统一的解析入口，不应维护第二份模型前缀表。建议保留
`resolve_profile_token_estimation` 这个门面函数，但把映射来源统一改为 llm-suite 的
`auto_encoding_for_model`，并移除 wf-agent 内的前缀常量。

具体解析规则：

- profile 显式配置了 `tiktoken`、`hf` 或 `heuristic` 时原样保留，不做模型名推断；
- profile 配置了 `auto`，或未配置 `token_estimation` 时，调用 llm-suite 的
  `auto_encoding_for_model(model)`：
  - 命中时生成显式 `tiktoken` 配置，保持历史上“未配置也自动使用 OpenAI 分词器”的行为；
  - 未命中时保持 profile 原配置；原本没有配置则返回空，避免改变未知模型的请求形状；
  - 微调模型和带 provider 命名空间的模型沿用 llm-suite 的规范化规则。
- `text-davinci-003` 切换到 llm-suite 的 `p50k_base` 结果；旧别名
  （`gpt-35`、`codex-mini`、`davinci-002` 等）若不再需要识别则回退启发式或要求 profile
  显式配置；若业务确实依赖，应补进 llm-suite 的单一口径并增加测试，而不是留在 wf-agent。

### 修改方案

- 将模型默认分词器解析移出 `wf-llm-catalog`（或将 `wf-llm-catalog/src/tokenizer.rs` 改成
  只做委托的薄层），由 `wf-llm` 门面基于 `wf_llm::tokenizer::auto_encoding_for_model`
  合成显式 `TokenizerSpec`，避免 `wf-llm-catalog` 反向依赖 token crate。
- 删除 wf-agent 内的三组前缀常量和重复匹配逻辑；保留并调整
  `resolve_token_estimation` / `resolve_profile_token_estimation` 的兼容函数与测试。
- 更新 `wf-llm/src/lib.rs` 与 `wf-llm-catalog/src/lib.rs` 的导出，移除
  `default_tokenizer_for_model` 或改为明确的委托实现；同步修改
  `wf-llm-catalog/src/tokenizer.rs` 的测试，改为断言与 llm-suite 规则一致（含
  `text-davinci-003`、边界前缀、provider 前缀、微调模型）。
- 检查 `wf-runtime/src/bootstrap/llm.rs` 的启动校验：只需通过门面解析结果做 checked 校验，
  不保留独立映射假设；补充 `auto`、显式 `tiktoken`、`hf`、未配置四种用例测试。
- 更新 `docs/config/llm.md`、`docs/infra/llm/token.md`、`docs/infra/llm/catalog-builtins.md`
  中“模型默认映射由 wf-llm-catalog 提供”和旧别名覆盖的描述。
- 接受并记录可见行为变化：`text-davinci-003` 编码变化，以及旧别名不再自动命中；若需要维持
  旧别名兼容，在 llm-suite 侧统一扩展并单独补测试，不在 wf-agent 保留旁路。

## 问题四：旧文档与注释清理

与本次子模块升级直接相关、但独立于运行时 LiteLLM 目录方案的文档修改：

- `docs/infra/llm/token.md`：删除 `ModelMetadata` 费用字段描述；更新分词器默认映射来源；
  `pricing_resolver` 的“公共表/存储表/组合/provider 映射”描述按运行时目录方案改写后保持一致。
- `docs/config/llm.md`：把 `auto` 的映射来源更新为 llm-suite 单一实现，说明旧别名的处理变化；
  保留 profile 覆盖和启动校验语义。
- `docs/infra/llm/catalog-builtins.md`：删除 wf-agent 本地维护分词器前缀表的段落，元数据与
  运行时目录部分按 `litellm-runtime-catalog.md` 更新。
- `docs/infra/plugin/custom-provider.md`、`docs/app/api/07-llm-template-builder.md`：删除
  `ModelMetadata.cost` 字段和“内嵌 LiteLLM 表”的旧描述；目录来源统一指向运行时快照。
- `docs/infra/llm/README.md` 的模块导出表：同步更新分词器/元数据导出的归属。
- 代码注释中涉及“embedded LiteLLM table”“cost stays empty”以及 wf-agent 自行映射模型前缀的
  说明一并清理。

## 问题五：子模块指针与依赖锁文件

`crates/infra/llm-suite` 已从 `7359fc2` 更新到 `c3672e9`。`cargo check` 会产生 `Cargo.lock`
变化（例如 `llm-suite-token` 新增依赖），但当前工作区为了保持仅有子模块指针变化已还原锁文件。

修改方案：

- 完成上述代码修复后重新运行 `cargo check`，提交更新后的 `Cargo.lock` 与
  `crates/infra/llm-suite` 子模块指针，确保 `--locked` 构建可用。
- 提交前运行 `git -C crates/infra/llm-suite status` 确认子模块自身干净且位于预期提交。
- 按 wf-agent 规范执行 `cargo fmt` 检查、`cargo clippy --all-targets --all-features` 和相关
  crate 单测；全量 workspace 检查受本次 pull 前已有问题影响的部分单独记录，不在本方案中混入
  无关修复。

## 实施顺序与验收

1. 修复 `ModelMetadata.cost` 和 `TokenUsageHistory` 字面量，恢复 `cargo check`。
2. 抽离并统一 tokenizer 默认映射，更新相关导出、启动校验和测试。
3. 更新文档和注释，清理旧字段、旧内嵌表、旧映射来源的表述。
4. 刷新 `Cargo.lock`，提交子模块指针，执行格式、clippy 和相关测试。

验收标准：

- `wf-pricing`、`wf-llm-catalog`、`wf-llm`、`wf-execution-shared`、`wf-runtime` 相关 target
  可编译；
- 新旧 `TokenTrackerState` 检查点可 roundtrip；
- 分词器自动映射测试与 llm-suite `auto_encoding_for_model` 的边界、冲突用例一致；
- 文档中不再出现 `ModelMetadata.cost`、wf-agent 自维护前缀表或“内嵌 LiteLLM 表”作为现行
  实现的描述。
