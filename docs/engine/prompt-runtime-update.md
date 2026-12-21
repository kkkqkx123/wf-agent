# 运行时修改系统提示词的处理说明

> 范围：`crates/engine/wf-execution-shared/src/agent_prompt/prompt_update.rs` 与 `stable_header.rs` 的检测/采纳逻辑、`crates/app/wf-api/src/agent/composition/prompt_update.rs` 的直连边界、`crates/engine/wf-workflow/src/handler/agent_loop/prompt_adoption.rs` 的 workflow 节点边界、`crates/foundation/wf-types/src/config/prompt_update.rs` 的策略类型。
> 定位：说明文档，梳理运行时修改系统提示词（模板注册表变更、agent 定义变更、项目指令文件变更等）从进入系统到被模型接受的完整处理逻辑。
> 基准：仓库当前工作区状态（含未提交的提示词运行时治理改动；基线提交 `9ddd8db6`）。关联文档：[动态上下文处理逻辑说明](dynamic-context.md)、[提示词运行时变更治理计划](../plan/prompt-runtime-governance.md)。

## 0. 核心结论

| 问题 | 结论 |
|---|---|
| 运行时改提示词何时生效 | 只在任务边界（执行已停、控制权回到外部）才可能采纳；迭代内与同一执行内节点间永不采纳 |
| 比较的是模板还是内容 | 比**渲染后的最终文本**（字节相等为门槛）。模板 id、模板正文、变量均不直接参与比较，只在渲染后文本中体现 |
| 谁决定采纳 | 三态策略 Auto / Ask / Snapshot，缺省 Ask；节点未声明时回退宿主已解析策略，显式 Auto 才静默采纳 |
| 渲染失败怎么办 | 保留活动头部，不产生残缺候选；模板缺失与渲染失败严格区分 |
| 审计留什么 | 每次采纳在新头部上记录出处链（前任 hash + 本次出处），Ask 路径另有持久化 interaction 记录保存新旧全文 |

## 1. 修改来源与基础提示词解析

运行时修改通过可变注册表与文件系统进入系统：模板注册表可替换/注销（`register_or_replace` / `unregister`）、agent 模板定义可替换、项目指令文件可被外部编辑（包括被 agent 自身工具写入）。每次组装都从注册表与磁盘现读，因此修改在下一个组装点可见——但"可见"不等于"生效"，生效由第 3 节的边界与策略决定。

基础提示词解析（`stable_header.rs: resolve_system_prompt_with_source`）优先级不变：

1. inline `system_prompt` 文本存在时直接使用（从不渲染，占位符形态原样到达模型，仅告警）；
2. 否则以 `system_prompt_template_id` + `system_prompt_template_variables` 经注册表严格渲染（残差占位符拒绝、必填变量缺失失败；未注册模板存在内置 fallback 文本时渲染 fallback 并告警）；
3. 两者皆无时基础提示词为空。

解析结果以来源状态表达（`PromptCandidateSource`，`prompt_update.rs:240`），后续所有判定以此为准：

| 状态 | 含义 | 对候选的影响 |
|---|---|---|
| `Present` | inline 或模板成功渲染（含动态段单独成型） | 正常参与比较 |
| `MissingTemplate` | 配置了模板 id、注册表查无此模板且无内置 fallback | 无候选；生成删除提案 |
| `RenderFailed` | 模板存在但渲染失败、无注册表可渲染 | 无候选；不生成任何提案，保留活动头部 |
| `NotConfigured` | 无 agent 配置或配置无提示词意图 | 无候选；不扰动活动头部 |
| `ConfiguredEmpty` | 有 agent 配置但提示词被清空（无 inline/模板/动态段） | 无候选；生成删除提案 |

渲染失败的候选整体无效：指令性动态段不单独成型为候选（防止"只剩一段规则"的残缺头部被采纳）。

## 2. 比较口径：内容为准

### 2.1 门槛与分类

边界检测（`detect_prompt_update_detailed`，`prompt_update.rs:332`）分两步：

1. **字节门槛**：活动头部文本与候选文本逐字节相等则无提案。模板 id 更换、模板正文改版、变量调整——只要渲染输出不变，一律不触发；反之模板未动但变量变化导致输出变化，照常触发。
2. **分段分类**：文本不同时，以段落指纹（`base`、`project_instructions`、`custom:{key}`，均为各段渲染内容的 blake3）列出变更段落名，并做外观分类（第 2.2 节）。

提案同时携带双方 hash、字符数、行级增删统计（`similar` 行 diff）、变更段落清单，以及候选出处记录（来源类型、模板 id、是否 builtin fallback、项目文件清单）——出处只用于展示与审计（见第 5 节），不参与判定。

### 2.2 外观分类

文本不同但规范化后相等者归为纯外观变化（`is_cosmetic_difference`，`prompt_update.rs:419`）：规范化只做逐行去行尾空白、去末尾空行、项目指令标题路径归一到文件名。外观变化在任意策略下自动同步新字节，不确认、不触发采纳前压缩——真实字符增删永远不进此类。模板变量的稳定性由配置契约保证（变量应任务期稳定，时间戳类值走易变尾巴），引擎不做猜测式归一。

## 3. 三层边界：何时允许采纳

执行有三层嵌套，采纳规则按层区分，策略只在最外层生效：

| 层级 | 规则 | 实现 |
|---|---|---|
| 同一 agent loop 的多轮迭代 | 永不采纳；头部在 loop 入口冻结 | 请求组装只读冻结头部；项目指令文件在 run 内变化只产生漂移提示（见动态上下文文档第 6 节） |
| 同一 workflow 执行内节点间 | 永不采纳新渲染；同提示词来源只认第一份冻结结果 | execution 变量冻结（见 3.1） |
| 任务边界（run 结束后的新指令、显式 resume、新 execution 携带既有会话） | 唯一允许采纳点，按策略决策 | 直连：`resolve_run_params_at_task_boundary`；workflow：节点入口的 `resolve_header_adoption` |

### 3.1 workflow 执行内冻结

- **冻结键**：`canonical_source_fingerprint`（`prompt_adoption.rs`）取提示词相关子集的规范化序列化（inline 文本、模板 id、模板变量、动态上下文配置）加工作目录与工具池构成；无关字段（迭代上限、token 预算等）变化不更换冻结键。对象键递归排序，HashMap 构建顺序不影响键值。
- **前置命中**：节点入口先算键查冻结，命中则跳过稳定头部渲染与项目文件读盘（运行态声明与易变快照仍正常组装），直接回放冻结文本、冻结分段指纹与冻结出处。模板正文与冻结出处的指纹不一致时留调试级漂移记录。
- **冻结内容**：首次决策的结果整体冻结——采纳的候选、保留的活动头部、渲染失败时冻结的活动头部、删除标记（内部变量 `Null`）四种形态都会被后继同键节点原样回放，保证同一执行内头部不翻转。不同提示词来源（不同模板/变量组合）在同一执行内各自冻结、互不干扰。

### 3.2 轻量 LLM 节点

workflow 的 LLM 节点使用轻量解析路径（inline 优先 + 模板渲染，无动态段/技能富化），同样按来源键（模板 id 或 inline 文本加规范化变量）在执行内冻结首次渲染结果，仅成功渲染被冻结；工作目录不影响该路径输出，故不入键。跨 execution 重新渲染。

## 4. 策略与决策

### 4.1 三态策略

| 策略 | 行为 |
|---|---|
| `Auto` | 边界直接采纳（替换头部、附说明 note）。只在显式配置时成立 |
| `Ask` | 阻塞边界等待用户决策（应用/保持）；超时、无人应答、畸形响应一律按保持处理并记忆延后 |
| `Snapshot` | 保持活动头部；候选只被检测与记录，不被应用 |

解析来源单一化，消除历史上三处缺省彼此独立的问题：

- 库缺省为 `Ask`（策略类型缺省、组装环境缺省同此）；
- workflow 节点未声明 `prompt_update_policy` 时回退宿主已解析策略，节点声明未知值时告警并回落 `Snapshot`（拼写错误 fail-closed 到保留）；
- 直连路径以宿主配置（`PromptUpdateConfig`，程序化注入优先于配置文件域）为准。

### 4.2 Ask 的三条通道

1. **直连持久化通道**：先落盘 pending interaction 记录（含新旧全文、统计与出处），再注册进程内等待通道并发布事件，阻塞到应答或超时；应答解析只接受明确的肯定形态（`apply`/`adopt` 标签、`{decision:"apply"}`、`{approved:true}`、`{answers:[...]}` 首答），其余形态全部按保持。
2. **workflow 宿主处理程序通道**：注入 `PromptUpdateHandler` 时与直连共用同一持久化流程（同一记录形状、同一超时规则）；节点可声明自身超时覆盖。
3. **事件总线兜底通道**：无处理程序时发布事件并经 interaction registry 等待；无事件总线时立即按保持。

等待上界解析顺序（workflow 兜底通道）：节点声明 > 宿主配置 > 有限缺省 300 秒（`DEFAULT_ASK_TIMEOUT_MS`，`config/prompt_update.rs:72`）；宿主配置显式 `0` 表示无界等待。直连通道同理，无配置时取有限缺省。无人应答场景因此有限收敛为"保持并记忆"，不会永久挂起。

### 4.3 延后记忆

用户延后（或超时）后，同一候选在 TTL 内不再重复询问。记忆键为 `会话键 | 变化种类 | 活动方 hash | 候选方 hash`：会话键取会话首条非系统消息 id（头部替换/移除不漂移），活动方与种类入键使"一次删除的延后"不会吞掉后续无关删除确认。默认 TTL 一天（`deferred_candidate_ttl_ms` 可调），容量上限 4096 条淘汰最旧。采纳时清除对应记忆。

### 4.4 挂起可观测性

Snapshot 保留与渲染失败保留都在两个路径产生结构化记录（活动/候选 hash、变更段落、来源类型），直连路径不再于 Snapshot 时短路跳过检测——"当前为何还是旧头部"在每个任务边界都有唯一可查的原因。

## 5. 采纳动作与审计

采纳（或外观同步）落地时（`adopt_stable_header_full`，`prompt_update.rs:574`；`tail_ops.rs` 的组装落地）：

1. 新头部原地替换旧 system 消息（或插入到会话头），随即插入一条模型可见的内联说明（"系统提示词已在任务边界更新；此前消息产生于旧提示词，冲突时以当前为准。"）；
2. 元数据同步刷新：整段 `prompt_hash`（新）、分段指纹表（新）、渲染出处（新）、`prompt_previous_hash`（被替换头部的 hash）——形成可回溯的出处链。无历史头部而首次组装时只写新出处。Ask 的 interaction 记录另存新旧全文供 diff 入口按需计算（弹窗本身只显示统计与出处摘要）；
3. 删除（模板删除或配置清空经策略批准）：移除头部并在原位留删除说明 note。

采纳前压缩（默认开启，`compress_before_adopt_enabled` 未配置时为真）：历史消息数达到门槛（默认 20）时，把旧头部之下的早期历史摘要为一条 user 消息、保留最近若干条原文再落地新头部；摘要失败不阻断采纳（保留全文加 note）。外观同步与纯运营变化不触发压缩。压缩只改变模型视图，完整 transcript 仍在检查点归档中。

## 6. 配置参考

`PromptUpdateConfig`（`crates/foundation/wf-types/src/config/prompt_update.rs`）关键字段：

| 字段 | 缺省 | 说明 |
|---|---|---|
| `policy` | Ask | 边界策略；Auto/Snapshot 须显式配置 |
| `ask_timeout_ms` | 300000（有限） | Ask 等待上界；显式 0 为无界 |
| `compress_before_adopt` | 开（受门槛约束） | 采纳前压缩开关 |
| `compress_min_history_messages` | 20 | 触发压缩的最小历史数；0 在加载时拒绝 |
| `deferred_candidate_ttl_ms` | 86400000（1 天） | 延后记忆时长 |

workflow 节点侧另有同名节点级声明（`prompt_update_policy`、`prompt_update_ask_timeout_ms`），只覆盖当前节点，未声明时回退宿主策略（见 4.1）。

## 7. 关键代码索引

| 内容 | 位置 |
|---|---|
| 基础解析与来源状态 | `crates/engine/wf-execution-shared/src/agent_prompt/stable_header.rs`（`resolve_system_prompt_with_source`）、`prompt_update.rs`（`PromptCandidateSource`） |
| 检测（字节门槛 + 分段分类 + 外观分类） | `crates/engine/wf-execution-shared/src/agent_prompt/prompt_update.rs`（`detect_prompt_update_detailed`） |
| 采纳/删除/出处链 | `crates/engine/wf-execution-shared/src/agent_prompt/prompt_update.rs`（`adopt_stable_header_full`、`remove_stable_header`、`stamp_prompt_provenance`） |
| 采纳前压缩 | `crates/engine/wf-execution-shared/src/agent_prompt/prompt_update.rs`（`compress_history_before_adopt`） |
| 直连边界与持久化确认 | `crates/app/wf-api/src/agent/composition/prompt_update.rs` |
| workflow 冻结与节点策略 | `crates/engine/wf-workflow/src/handler/agent_loop/prompt_adoption.rs`、`handler/agent_loop.rs` |
| LLM 节点轻量冻结 | `crates/engine/wf-workflow/src/handler/llm/messages.rs`（`resolve_llm_system_prompt`） |
| 策略类型与缺省 | `crates/foundation/wf-types/src/config/prompt_update.rs` |
| 延后记忆 | `crates/app/wf-api/src/infra/context.rs`（`PromptUpdateDeferrals`） |
