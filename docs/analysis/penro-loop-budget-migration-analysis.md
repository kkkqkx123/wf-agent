# Penro Loop 预算控制分析 & 向 wf-agent 迁移评估

> 分析对象：`/workspace/penro-loop`（参考项目，TypeScript/Node）→ `/workspace/wf-agent`（目标项目，Rust 模块化 Agent 框架）
> 结论导向：先讲「能否迁移」，再讲「迁移什么、怎么落、值多少」。

---

## 一、结论速览（TL;DR）

1. **能迁移，而且迁移点非常聚焦。** Penro Loop 的价值不在它的宿主适配层（Pi/DSH/SPI 那套 TS 胶水），而在它的**「压缩经济学决策层」**——用「期望收益 vs 预计重写成本」的净收益最优化来决定「何时压缩、压哪些、何时卸载工具输出、卸多少」，而不是达到固定阈值就压缩。
2. **wf-agent 的「机制层」已经非常完整，恰好缺「决策层」。** wf-agent 已具备：token 计量、pricing 解析、三轨 usage 跟踪（含 `cache_read/cache_write`）、append-only 历史 + `MessageView` 投影重写、工具输出截断/spill/蒸馏/去重、prompt caching 字段、压缩引擎 trait + 阈值阶梯 + handoff。它**唯一缺的**就是 Penro 那套「按价格和 KV-cache 经济学算账再决定」的策略。
3. **当前 wf-agent 的预算控制是纯阈值驱动**（窗口窗口的 85% 为预算，0.30/0.55/0.70/0.85 四档线），完全不看 token 单价、缓存命中价差、pricing cliff。这正是 Penro 能补上的最大空洞。
4. **不建议移植**：宿主适配层、JS/TS 运行时、js-tiktoken、以及 Penro 的「被动通知模型让 LLM 自己调压缩工具」的交互范式（wf-agent 是引擎自动压缩）。**硬编码先验值必须在 wf-agent 真实轨迹上重新标定**，不能照搬。
5. **迁移价值排序**：P0 = 期望价值压缩触发 / KV-cache 感知的重写成本核算 / 经济化卸载阈值；P1 = pricing-cliff 避让 / 在线自适应估计器 / 活跃工作迟滞保护；P2 = 三档 preset 与离线不变式评测方法论 / 归档恢复体验 / 指标面板。

---

## 二、两个项目的定位对比

| 维度 | Penro Loop (penro-loop) | wf-agent |
|---|---|---|
| 形态 | 可插拔「上下文自我管理」库（宿主提供消息列表和模型调用） | 完整模块化 Agent 框架（含 LLM 传输、工具、工作流、服务端、前端） |
| 语言 | TypeScript / Node ≥22.18 | Rust（多层 crate DAG） |
| 职责边界 | **只管「上下文窗口经济性」**：估算、卸载、压缩决策、归档恢复 | **管全部**：请求组装、工具执行、压缩、持久化、工作流编排 |
| 历史模型 | `nodes + base + edits`，append-only，投影层 `view()` 应用替换，原始消息永久保留，支持时间点/分支 | `ConversationSession.messages` append-only + `seqs` + `MessageView` 投影，`replace_range_with_view` 只改投影不删历史，支持分支/checkpoint |
| 压缩触发 | **期望价值最优化（经济学）** | **固定阈值阶梯（0.30/0.55/0.70/0.85）+ handoff** |
| token 计量 | js-tiktoken o200k_base | `llm-suite-token`（子模块）+ `freeze_estimator` 会话冻结 |
| 价格/usage | `MODEL_CATALOG` 内置价 + usage 回传 | `wf-pricing` 解析器 + LiteLLM 目录 + 三轨 `TokenUsageTracker` |
| 工具输出控制 | 经济阈值判定后写 `tool-out/` 预览替换 | 固定 50KB/2000 行截断 + spill + 蒸馏 + 归档去重 |

**关键判断**：两者在「历史 append-only + 投影重写」这一**最难的架构前提上高度同构**。也就是说，Penro 的算法所需要的「能重写历史 messages、能读 per-response usage、能拿到 cache_read/cache_write」三大前提，wf-agent **全都已具备**。这是迁移可行性成立的根本原因。

---

## 三、Penro Loop 预算控制深度剖析

### 3.1 三层低耦合架构（`src/context-policy.ts`）

- **Layer 1 —— 纯客观清单 `inventoryContext`**：把消息按拓扑分成 `completed`（已完成工作）/ `active`（当前活跃工作）/ `summary`（摘要）/ `receipt`（回执）四类，并给出各类 token 汇总。**零阈值、零估计器**，只做客观分类。
- **Layer 2 —— 期望价值决策核心 `PolicyController.decide`**：纯经济学 + 物理安全阀，所有在线自适应和 `[min,max]` 边界委托给 `SessionEstimators`。
- **Layer 3 —— 纯顺从视图 + 多段连续校验**：`renderDecisionNotice` 只负责生成通知文本；`validateDeletionBoundary` 只校验被删区间是「连续工作段 / 连续摘要段 / 合法 piggyback 组合」。

这种「客观分类 / 经济决策 / 视图守卫」三层分离，非常值得 wf-agent 的 `compaction` 子模块借鉴（与它现有的 `decide_compaction` + `engine trait` + `validate_replacement` 的拆分思路天然契合）。

### 3.2 核心经济学模型（这是精华）

Penro 把「要不要压缩」形式化为**净收益最优化**，而非「超阈值就压」：

1. **缓存等价成本核算（`computeFixedCompactionCost` / `computeReworkCost`）**：把一次压缩的固定成本换算成「缓存等价 token」——包含
   - 压缩后的新输入规模 `inputAfter`；
   - 压缩输出 `compactOutputTokens × (输出单价/缓存单价)`；
   - **改写早期消息会导致其后整段 KV 缓存前缀失效**，需要按 `cacheWriteMultiplier` 重写，计入 `suffixRewriteTokens × (未缓存单价×写乘子 − 缓存单价)/缓存单价`。
   这最后一项是精髓：Penro 明确把「越早压缩 → 失效的缓存后缀越长 → 重写成本越高」纳入决策。

2. **复用成本核算 `computeReworkCost`**：一次「重新读取被压缩内容」的往返成本 = 当前输入 + 输出往返开销 + 未缓存读的写放大 + 加载条目本身。

3. **期望价值触发**：对活跃工作节点，用复用视界 `tau` 计算每个候选切分点 `k` 的期望净收益
   `val = tau × (累计可删净token) − 期望重读成本`，取 `k* = argmax(val)` 作为「可删前缀 / 需保护尾部」的分界。只有 `净收益 × 回收周期 ≥ 总成本` 时才真正触发 `done/active/fold`。

4. **三大触发条件（`doneDue / activeDue / foldDue`）**：都要求「累计节省 rent ≥ 成本 × 迟滞系数」且「节省 × 回收次数 ≥ 成本」，即**必须回本**才压缩。

### 3.3 双阀值保护：物理阀 + 价格断崖阀

- **物理硬窗口阀（`hardUrgent`）**：当 `窗口 − 当前输入 ≤ 刹车余量` 时强制压缩，按「能不能凑够所需缓解量」分多级降级（先压 done → 再压 active → 再 piggyback fold → 最后才放松工作记忆保护）。
- **价格断崖阀（`cliffEligible`）**：当模型存在分层定价断崖（如 Gemini 2.5 Pro 超 200K 单价翻倍），主动把上下文压到断崖以下，避免跨断崖后的单价跳变。**这是 wf-agent 完全没有的能力。**

### 3.4 在线自适应估计器银行（`src/policy-estimators.ts`）

`SessionEstimators` 把**所有经验先验、在线平滑、Winsorize、`[min,max]` 防震荡夹紧**集中隔离，与决策逻辑解耦。核心状态：

| 估计量 | 冷启动先验 | 在线更新 | 防震荡 |
|---|---|---|---|
| 复用视界 `tau` | 10 步（p50≈6-7） | EWMA α=0.25 + 归档命中 boost | `[4,40]` + 单步 Δ≤8 |
| 步长分位 `deltas` | [480,915,1584,2024] | 滑动窗口 20，winsorize | 用于刹车余量 |
| 卸载复用率 `q` | Beta(1,9)→0.10 | Beta-Binomial | 有效样本上限 20 |
| 压缩输出 `compactOut` | 1000 | EWMA α=0.3 | `[300,4500]` |
| 摘要保留比 `summaryRatio` | 0.08 | EWMA | `[0.03,0.35]` |
| 折叠保留比 `foldRatio` | 0.4 | EWMA | `[0.15,0.7]` |
| 刹车余量 `brakingMargin` | — | p90/gMax 分位 | `[readHardCap, min(2×, 0.35×W)]` |

**设计要点**：`POLICY_PRIORS` 是一张集中常量表（「表外无魔法数字」），任何硬编码阈值都必须有实测数据或物理上界支撑，并在 128K–1M 多尺度矩阵上验证（这与其 AGENTS.md 的工程契约一致）。

### 3.5 经济化工具输出卸载（`src/offload.ts` + `shouldOffloadMeasuredIngress`）

- 触发条件不是固定大小，而是：`(总token − 预览token) × 携带因子 > q × 重读成本`。
- 「携带因子」= `未缓存单价×写乘子/缓存单价 + 已携带调用次数`；`q` = 在线学习的「被重新读取概率」先验。
- 即：**只有当「不卸载导致每轮多携带的成本」超过「未来可能重读的期望成本」时才卸载**，且保留预览（`DEFAULT_PREVIEW_TOKENS 650`）便于判断是否需要重读。

### 3.6 三档 preset 与离线不变式验证

- `paper-v1`（论文冻结基线）/ `latest`（默认改进）/ `experimental`（实验特性，如摘要尾部追加修正、衰减归档反馈、卸载间隔携带）。
- 验证方法论：`verify:paper`（冻结不变式）+ `verify:latest`（真实轨迹回放 + 压力场景）+ `security_audit.py`，全部**离线无付费调用**，且 prompt/tool schema 有 token 预算守卫。**这套「可复现、可回放、可对比」的评测范式，比它的具体算法更值得 wf-agent 借鉴。**

---

## 四、wf-agent 现状对照：有什么、缺什么

### 4.1 已具备（迁移的「地基」，均已成熟）

| 能力 | 落点（文件） | 说明 |
|---|---|---|
| token 计量 | `crates/infra/wf-llm/src/lib.rs`、`llm-suite-token`（子模块） | `estimate_messages/request_tokens`、`resolve_estimator`、会话 `freeze_estimator` |
| 价格解析 | `crates/infra/wf-pricing/*`、`wf-llm-catalog` | `PricingResolver`、LiteLLM 目录（含 cache read/write、tiered、窗口） |
| usage 三轨跟踪 | `crates/engine/wf-execution-shared/src/token_tracker.rs` | decision/cost/bill 三轨，含 `cache_read/cache_write/5m/1h`、`calibration_bias`(EWMA) |
| append-only 历史 + 投影 | `conversation_session.rs`、`history.rs` | `view_messages`、`truncate_view_to_tail`、`narrow_view_to_budget`、`replace_range_with_view` |
| 压缩引擎抽象 | `compaction/engine.rs` | `CompactionEngine` trait、`CompactionOutcome::{View,Replace}`、`ShrinkProof` 独立复算 |
| 压缩决策 | `compaction/decision.rs` + `budget.rs` | **固定阈值阶梯 + handoff**（0.30/0.55/0.70/0.85、85% 预算） |
| 工具输出控制 | `wf-tools/src/tool_output.rs`、`wf-agent/.../ingest.rs`、`ingest_preprocess.rs` | **固定 50KB/2000 行**截断 + spill + 蒸馏 + 归档去重 |
| 请求组装 / 缓存友好 | `wf-agent/src/agent_request.rs` | 系统提示字节稳定（KV-cache friendly），`view_messages` 投影 |
| prompt caching | `wf-types/.../request_builder.rs` | `prompt_caching{enabled/ttl/key}`，profile 默认、one-shot 显式关闭 |

### 4.2 缺口（正是 Penro 能补的）

1. **压缩决策不看钱**：`decide_compaction` 纯按 `hot_tokens` 与阈值比例，**完全不使用**已知的 token 单价、`cache_read vs uncached` 价差、`cache_write` 写乘子、`total_cost`。→ 会「该省时不省、不该压时乱压、压完后缓存重写亏本」。
2. **无 KV-cache 前缀失效成本概念**：wf-agent 强调「系统提示稳定」是对的，但**压缩改写历史会使其后缓存后缀失效**这一成本，未被任何触发条件量化。
3. **无 pricing-cliff 感知**：分层定价断崖完全没纳入。
4. **卸载是固定阈值而非经济阈值**：50KB/2000 行是物理上限，不是「划不划算」的判断。
5. **无「复用视界 tau / 复用率 q / 摘要比」的在线学习器**：只有一个 `calibration_bias` EWMA，远不够支撑经济决策。
6. **无「活跃工作记忆保护迟滞」概念**：`activeWorkHysteresis`（×2.0）保护近期活跃上下文不被误压，wf-agent 无对应物。

---

## 五、可迁移性判断（能否迁移）

**可以迁移的是「决策算法层」，不能也不该迁移的是「宿主/运行时层」。** 具体地：

- ✅ **可迁移（算法/方法论）**：期望价值触发、`computeFixedCompactionCost`/`computeReworkCost` 的缓存等价核算、pricing-cliff 阀、Beta-Binomial/EWMA 在线估计器、经济化卸载阈值、`activeWorkHysteresis`、三层拆分、preset/不变式评测方法论。
- ❌ **不迁移（宿主/语言相关）**：`integrations/pi.ts`、`integrations/dsh.ts`、`cordis.patch.yml`、DSH 客户端 UI、`js-tiktoken`、SPI 的 JS 类型、以及「提示 LLM 调用 `penro_context` 自行压缩」的被动式交互。
- ⚠️ **需重新标定（不可照搬）**：`POLICY_PRIORS` 里的所有数值先验（tau=10、ratio=0.08、q0=0.10、brakingMargin 分位系数等）都是基于其自身轨迹在 128K–1M 上实测的。wf-agent 的真实工作负载不同，**必须在 wf-agent 自己的轨迹上重跑标定**——这也是 Penro AGENTS.md「Scrutinize hardcoded numbers / 多尺度矩阵验证」的硬要求。

**范式差异需注意**：Penro 是「宿主保持有序消息列表、控制器生成通知让 LLM 自己决定压缩」的**半被动**范式；wf-agent 是「引擎在 settlement 点**自动**决策并投影」的**全自动**范式。因此迁移的是「**决策函数**」，而不是「交互流程」。这反而更简单——wf-agent 只需把 `decide_compaction` 的触发判断从阈值换成经济判断，下游的 `CompactionEngine`/摘要工作流/write-back 全部复用。

---

## 六、迁移价值分级清单（哪些值得做）

> 记法：价值=对成本/质量的预期改善；落点=wf-agent 的接入文件；风险=移植难度与回归风险。

### P0 — 高价值 · 低风险 · 应优先

| # | 功能 | 价值 | wf-agent 落点 | 迁移要点 |
|---|---|---|---|---|
| P0-1 | **期望价值压缩触发**（净收益最优化取代固定阈值） | 直接降低长会话成本、减少无谓压缩、提升任务质量（少丢上下文） | `compaction/decision.rs` 的 `decide_compaction`；`compaction/strategy.rs` 新增 `expected-value` 策略 | 用现有 `TokenUsageTracker` 的 cache/usage + `PricingResolver` 算账；保留 `builtin` 阈值策略为默认，新策略可切换 |
| P0-2 | **KV-cache 感知的压缩重写成本核算**（`computeFixedCompactionCost`/`computeReworkCost`） | 避免「压缩省了 token 却因缓存前缀失效而更贵」；越早压缩成本越高这一事实被量化 | `compaction/budget.rs` 新增成本函数；`decision.rs` 触发条件引用 | 价格取 `wf-pricing`（禁止硬编码）；`cacheWriteMultiplier`、output/缓存单价比从 catalog 动态取 |
| P0-3 | **经济化工具输出卸载阈值**（携带成本 vs 重读期望成本 × q） | 大工具输出不再「一刀切 50KB」，而是按是否划算决定卸载+预览 | `wf-tools/src/tool_output.rs` 与 `wf-agent/.../ingest.rs` 的卸载阈值判定 | 复用 `cache_read/uncached` 价差与在线 q 先验；固定 50KB 保留为物理上界兜底 |

### P1 — 中高价值 · 中等成本

| # | 功能 | 价值 | 落点 | 要点 |
|---|---|---|---|---|
| P1-1 | **Pricing-cliff 避让/利用阀** | 跨断崖前主动压到断崖下，避免单价翻倍（Gemini 等长上下文模型收益显著） | `budget.rs`（cliff 解析）+ `decision.rs`（`cliff` 分支） | catalog 已有 tiered pricing；缺「断崖 token」字段需补 |
| P1-2 | **在线自适应估计器银行**（tau / summaryRatio / compactOut / offload q / brakingMargin） | 让决策随会话自适应，避免冷启动拍脑袋；防震荡（clamp+winsorize+单步限幅） | 扩展 `token_tracker.rs` 已有的 `calibration_bias` EWMA 为一个独立 estimator 模块 | 先验须在 wf-agent 轨迹重标定；严格 `[min,max]` 夹紧 |
| P1-3 | **活跃工作记忆保护迟滞**（`activeWorkHysteresis` ×2 + protected tail） | 避免压缩误伤当前正在推进的工作上下文 | `decision.rs` 的 `active` 分支 + `MessageView` 保护尾段 | 与现有 `recent_raw_turns` 保护整合 |

### P2 — 中/低价值 · 可选或方法论借鉴

| # | 功能 | 价值 | 说明 |
|---|---|---|---|
| P2-1 | **三档 preset + 离线不变式回放评测** | 工程方法论价值高：可复现、可对比、防回归 | wf-agent 已有压缩引擎抽象，可加持 `paper/latest/experimental` 三档 + 回放套件（参考 `verify:paper`/`verify:latest` 思路，落地到 `cargo test` + fixtures） |
| P2-2 | **归档目录恢复体验**（`catalog/` 目录 + 按目录回读原文） | 提升「压缩后可恢复」的可用性 | wf-agent 已有 `archive_ref`+checkpoint 归档；可借鉴其「目录索引 + 精确回读」表现层，不必移植核心 |
| P2-3 | **透明指标面板**（peak/saved/cache%/compact/offload） | 可观测性 | wf-agent 已有 `wf-metrics`；可借鉴展示字段与语义 |

### 不建议迁移

- 宿主适配层（Pi/DSH/OpenCode SPI 翻译）、`cordis.patch.yml`、DSH 客户端 UI。
- `js-tiktoken` 与 TS 运行时（wf-agent 用 Rust + `llm-suite-token`）。
- 「被动通知 LLM 自行调 `penro_context`」的交互范式（与 wf-agent 自动压缩相反）。
- Penro 的**具体先验常量**直接照搬（必须重标定）。

---

## 七、建议的落地方案（分阶段，尊重 wf-agent 规范）

> 全程遵守 wf-agent AGENTS.md：代码/注释/日志用英文，文档用中文；禁止 `mod.rs`（用 `foo.rs`）；`cargo fmt` + `cargo clippy --all-targets --all-features` 必过；单测放同文件 `#[cfg(test)]`；不引 circular dep；无 `unwrap`（测试用 `expect`）。

- **阶段 0 · 基线与埋点**：用 wf-agent 真实轨迹（含 `cache_read/cache_write/total_cost/pricing`）搭一套离线回放 fixture，先量化「当前阈值策略」的成本/质量基线。**没有基线不做决策改造**（对齐 Penro「先测后改」）。
- **阶段 1 · 经济学成本核算 + 期望价值触发（P0-1/2）**：在 `wf-execution-shared/compaction` 内新增 `expected-value` 策略与成本函数；`builtin` 保持默认，配置可切换；先在 shadow 模式（只记录「若走经济策略会怎样」）验证决策差异，不改行为。
- **阶段 2 · 经济化卸载（P0-3）**：把 `tool_output`/`ingest` 的卸载阈值从固定值升级为经济判定，固定 50KB 仅作物理兜底。
- **阶段 3 · 在线估计器 + 防震荡 + cliff（P1）**：引入独立 estimator 模块，先验基于阶段 0/1 数据标定；补齐 pricing-cliff 字段。
- **阶段 4 · preset/不变式评测（P2-1）+ 指标面板**：形成「三档 preset + 回放套件」的持续回归。

**每一步的验收**：`cargo clippy` 通过 + 新增单测覆盖决策分支 + 跨窗口（128K/272K/1M）回放对比「成本降幅 & 任务质量不下降」，且决策可逐条解释（避免黑箱调参）。

---

## 八、风险与注意事项

1. **定价数据准确性是命门**：经济决策依赖真实 `cache_read/cache_write` 与单价。部分 provider 不回传 cache 字段——需在 `recordUsage`/tracker 侧按 Penro 做法「缺失缓存读按 0 归一」，否则决策会系统性偏保守/激进。
2. **先验必须重标定**：任何从 Penro 拿来的数字（tau、ratio、q、braking 系数）都要在 wf-agent 轨迹上重测，严禁照搬；阈值要有物理上界或实测支撑（Penro 自身的工程契约如此要求）。
3. **复杂度与稳定性**：经济决策 + 在线学习会引入震荡风险，必须配套 clamp/winsorize/单步限幅（Penro 的 `TAU_MAX_STEP_DELTA`、边界夹紧就是为此设计）。
4. **与既有机制整合**：wf-agent 已有 `handoff`/`aggressive`/forced 强制压缩兜底，新经济策略要与之协同，避免「双重压缩 / 反复压缩」。物理硬阀（保证不爆窗）**必须保留**，经济阀只做「省钱」不能牺牲「不爆窗」。
5. **不越权改 `paper-v1`/SPI**：若未来把「paper 基线」概念引入 wf-agent，涉及冻结基线的改动应先对齐再动（借用 Penro「Ask first before changing frozen preset / public SPI」的纪律）。

---

## 九、一句话总结

Penro Loop 的预算控制本质是一套 **「把上下文压缩/卸载当成投资决策来算账」的期望价值引擎**——它在 wf-agent 里**唯一缺的那块拼图（用价格和 KV-cache 经济学决定何时压缩）正好可以严丝合缝地插进现成的 `compaction` 决策点**。最高性价比的迁移是 **P0 的三项（期望价值触发 + 缓存重写成本核算 + 经济化卸载）**，因为它们复用 wf-agent 已有的 pricing/usage/投影基础设施，改的是「触发判断」而非「执行机制」，风险最低、收益最直接。
