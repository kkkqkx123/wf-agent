# 压缩经济估算：完整问题清单与改造方案

> 范围：`crates/engine/wf-execution-shared/src/compaction/`（`economic.rs`、`estimator.rs`、`plan.rs`、`engine.rs`、`shadow.rs`）与 `tests/compaction_eval.rs`，以及生产观测接线 `crates/engine/wf-agent/src/coordinator/iteration/compression.rs`。
> 对照参考：上游 `penro-loop` 的 `context-policy.ts`、`policy-estimators.ts`、`presets.ts`。
> 约束：`compaction.engine = "builtin"` 仍为默认引擎，冻结快照与既有结构门禁不变；本次改造只影响可选的经济引擎。
> 基线：改造前 `compaction::` 单测 57 项、`compaction_eval` 评测 13 项全部通过；改造后分别为 70 项与 18 项，全仓 `wf-execution-shared` 测试通过。

## 一、完整问题清单

### 高优先级

1. **在线估计器没有闭环（生产与回放均未喂观测）**
   - 证据：`observe_reuse` / `observe_offload` 仅有 trait 默认空实现、`ShadowEngine` 转发与单测调用；生产压缩决策路径无调用。回放主循环 `run_with` 只把 `reuseDists` / `archiveRead` 计数进报告，没有调用估计器，导致 A/B 全程使用冷启先验。
   - 影响：`tau` 恒等于 `reuse_tau_steps`，上一提交改为由 `tau` 派生重写概率的改动在真实运行中等于常量。

2. **`tau` 的作用方向与上游相反**
   - 证据：旧公式中 `payback_calls = max(20, round(3 * tau))` 随 `tau` 线性增大，而上一条提交引入的 `1 - exp(-1 / tau)` 又随 `tau` 增大而减小；两者同向使"长复用视界"同时放大收益并压低重写风险，标准卡在 `hot=200K` 的盈亏平衡回收比例从 `tau=4` 的 57.7% 降到 `tau=40` 的 16.0%。
   - 对照：上游逐节点 `q = exp(-stepsAgo / tau)` 随 `tau` 增大而增大，长视界与归档缺失只会让模型更保守；且 done 池使用不随 archive miss 上浮的基线视界 `baseTau`。

3. **_active 重写成本近似严重偏低且与 plan 规模/块年龄无关**
   - 证据：旧实现用同一个 `1 - exp(-1 / tau)` 乘一次固定 1K 切片往返，且 `rework_cost` 第一项直接取整个 `hot`。对 10 个 10K 块、年龄 1..10 的场景，上游节点级累加约 1.32M cache-token 等价，旧实现约 22K，量级差约 60 倍。
   - 影响：重写项在总成本中只占 0.3%–0.9%，看似无关紧要，但它恰好是区分"刚做的工作"和"已完成工作"的唯一信号，缺失后只能靠整包 `hysteresis` 粗略保护。

4. **单池整包计价与"最大块优先"的规划粒度错配**
   - 证据：旧 `gate_inputs` 把整个 plan 当成一个回收包，`hysteresis` 只按全池 `active_fraction` 线性缩放；`build_plan` 按块大小倒序选择 Raw 块，不保护近期尾部轮次，也不区分 done / active。手构多块散落删除时标准卡门槛升到 75.1%、deepseek 卡 100%，而生产 `sync_blocks` 把历史并成单个尾部 Raw 块时一次释放整块、门槛恒通过。
   - 影响：经济估算在真实轨迹上几乎不产生否决，定价粒度与规划粒度不匹配。

5. **缺少"当期租金 ≥ 成本"门槛与压缩后冷却**
   - 证据：旧实现只有前瞻摊销 `benefit >= cost`，没有跨轮 rent 累计器，也没有压缩后的 `justCompacted` 抑制。
   - 影响：小碎片回收在当期明显不划算时仍可能通过；同一次压缩状态重复调用会重复产出计划。

6. **archive miss 反馈缺失，`offload_q` 信号链断裂**
   - 证据：上一提交后 `offload_q` 不进入压缩定价，`observe_offload` 学到的值只出现在 `estimate_snapshot` 中，没有消费者；`ReuseEstimator` 没有归档重读分支，done 池的归档缺失率恒为 0。

### 中优先级

7. **cliff 提前路径判据自相矛盾且缺少独立定价**
   - 证据：`cliff_early_outcome` 额外要求 `benefit >= cost`，而 `assess_core` 中 cliff 分支无条件置 `should_compact = true`；同时没有 `cliffMultiplier`、没有按步长摊销的增量收益，cliff 只是"落点越过线就强制"。

8. **比例标定、clamp 边界与多 item 成本不一致**
   - 证据：`derive_estimates` 使用聚合 `Σsize / Σsource` 与均值，过了样本门槛直接硬切，单次异常样本可整体拉偏；`gate_inputs` 的 append 摘要 clamp 为 300–1800、repress 为 400–4500，而 `derive_estimates` 的摘要输出 clamp 为 300–4500；`depth > 0` 没有学习；多 item summary 链的固定成本只乘一次 `input_after` 与一次输出，却按 item 逐个累计摘要，系统性低估多次调用的输入开销。

9. **物理阀仍为固定比例，缺少步长统计与制动余量**
   - 证据：`decide_compaction` 只用固定比例阈值，无步长分位数、无 braking margin、无 urgent 分级。上游用步长 `gMean/gP90/gMax` 推导制动余量以抵御突发大 step。

### 低优先级

10. **模型到价格卡/λ/cliff 的默认解析与配置校验缺失**
    - 证据：默认卡 `[3, 0.3, 15]`、`lambda = 1`、cliff 仅显式配置；`from_config` 未校验 `r_in >= r_cached`；没有模型目录解析，评测里的 STANDARD / DEEPSEEK 等卡只存在于测试。

11. **先验未按 wf 真实轨迹重标定，评测矩阵过窄**
    - 证据：冷启常量全部沿用上游实测值，wf 自己的 `coding / conversation / mixed / pi-wfagent / pi-coding` 夹具虽有 `reuseDists` / `archiveRead`，此前只用于计数与一条手工测试；`FIXTURE_CASES` 仅 112K / 240K 两档窗口。

## 二、修改方案与落地内容

### 1. 在线估计器闭环（高优先级 1、6）

- 回放：`run_with` 在每个 step 的 gate 评估前把 `reuseDists` 喂给 `feed_reuse`，把 `archiveRead` 喂给 `feed_offload` 与 `feed_archive_miss`，并通过新增的 `observe_step` 喂入步长；报告序列化字段保持不变，builtin 冻结快照不受影响。
- 生产：`AgentIterationCoordinator` 新增归档读取观测扫描。只扫描同步水位之后的消息，识别 `read_archive` 工具调用参数中的 `archive_ref`，与活跃压缩块摘要消息 metadata 中的归档引用匹配；命中后用"当前最大序号减块覆盖末序号"估算复用距离并同时调用 `observe_reuse` 与 `observe_archive_miss`。`record_usage_and_compression` 把本轮 completion 估计作为步长调用 `observe_step`。
- 估计器：`ReuseEstimator` 新增 `base_tau`、`archive_misses`、`done_compactions`、`fold_ratio` 与有界步长样本窗口（20 个样本）；`observe_archive_miss` 在普通复用更新之外把 `tau` 上调 1.35 倍（上限 `TAU_MAX`），并累计归档缺失；`done_miss_rate` 以 `min(4, done_compactions)` 为分母、上限 1，冷启为 0；`observe_done_compaction` 在引擎产出压缩计划时计数。`observe_offload` / `offload_q` 保留为 ingest 侧先验，不参与压缩池计价。
- 引擎暴露 `EstimatorSnapshot`（`tau`、`base_tau`、`offload_q`、`miss_rate`、`fold_ratio`、`step_mean`、`braking_margin`）供审计。

### 2. done / active 分池、逐块年龄重写与规划对齐（高优先级 3、4）

- `gate_inputs` 按块覆盖序号与最新序号的距离把计划覆盖块分入 active / done 两池：距离不超过"近期轮次折算消息数"的块为 active，其余为 done；同时产出逐块年龄与重写 tokens（按 `READ_HARD_CAP` 截断）供重写定价。
- active 重写使用逐块 `q = exp(-stepsAgo / tau)` 累加：饱和底项 `min(1, Σq) × 基础往返成本` 加 `(k_in_reload + tau) × Σ(q × reloadTok)`，其中基础往返成本使用压缩后的 hot（`hot − 总净回收`），不再使用压缩前整个 `hot`；无逐块明细的旧纯公式路径退回单切片 `exp(-1 / tau)`，但方向已改为"长视界提高期望重写成本"。
- done 重写采用 `done_miss_rate × 单切片往返成本`，冷启为零；归档缺失后成本随缺失率上升。
- 固定成本按摘要调用次数拆分：每次 summary 调用各计一次输入项，摘要输出总量与后缀重写各计一次；done / active 按净回收占比分摊固定成本，迟滞只乘 active 池成本，done 池迟滞恒为 1。
- payback 视界：active 用 `tau`，done 用 `base_tau`；`payback_calls` 上限由新增 `max_payback_calls`（默认 60）钳制，避免长视界无限放大。
- 规划：Raw 块改为按跨度起点升序（老块优先）选择；非 aggressive 模式跳过完全落在近期尾部窗口内的 Raw 块，跨尾部的合并块保持可选以免破坏块覆盖契约。

### 3. 双门槛 rent 与压缩后冷却（高优先级 5）

- 引擎运行时状态新增 done / active 两个 rent 累计器，按会话版本去重，每个版本把当前计划的池净回收计入对应 rent；新增 `rentCost` 语义的审计字段（当前仅以回收净节省计租，未接入延迟/显存折算回调）。
- 判定改为池级"当期租金 ≥ 池成本"且"前瞻收益 ≥ 成本"同时成立；纯公式 `assess*` 接口把租金视为无穷大，保持单元测试与离线评估的直接定价语义。
- 任何返回计划的生产/提前及 aggressive 路径都清零双池 rent、置压缩后冷却标志并记录一次 done 压缩；下一次 gate 评估被冷却抑制一次，防止写回前重复产出计划。

### 4. cliff 独立定价（中优先级 7）

- 新增 `pricing_cliff_multiplier`（默认 2）。cliff 触发后计算 `sub_cliff_saved = min(总净回收, cliff − 压缩后 hot)`，以 `sub_cliff_saved / 步长均值` 估算重新越过 cliff 前的持续步数，再乘以 `hot × (multiplier − 1)` 得到增量收益；只有增量收益覆盖成本才救援，且不再额外要求普通前瞻 `benefit >= cost`。
- 提前路径与 `assess_core` 共用同一判定，只检查 `cliff_triggered && should_compact`；纯公式路径的小额 cliff 回收不再无条件通过。

### 5. 标定、clamp 与多 item 成本（中优先级 8）

- `derive_estimates` 对压缩块样本采用 α=0.3 的 EWMA，仍以 `min_calibration_samples` 作为启用门槛，单次异常样本最多按 α 比例拉动；摘要输出 clamp 统一为 300–4500，append 与 repeat（`repress_ratio`，默认 0.40，范围 0.15–0.70）在 `gate_inputs` 使用同一 clamp。
- `repress_ratio` 可由估计器 `fold_ratio` 调节（`observe_fold` 已实现 EWMA 与 clamp），当前生产写回尚未回填真实重复压缩比率，先使用策略默认与在线 EWMA 接口。
- `EconomicAssessment` 增加 `done_net_saved`、`active_net_saved`、`done_cost`、`active_cost`、`rent_done`、`rent_active`、`miss_rate_used`、`cliff_benefit`、`call_count` 审计字段。
- 多 item 固定成本随 `call_count` 增长，并记录在 `call_count` 审计字段。

### 6. 模型目录与价格校验（低优先级 10）

- `from_config` 支持可选 `model` 字段，先按模型目录解析默认卡、λ 与 cliff，再由显式字段覆盖；覆盖常见 deepseek（flash 默认 λ=2）、gemini 2.5 pro（cliff 200K）、claude/anthropic 与 gpt 系列。未知模型保持默认卡。
- 价格校验收紧为 `r_in >= r_cached > 0` 且 `r_out >= 0`，非法价格回落默认；`active_work_hysteresis` 要求不小于 1，`pricing_cliff_multiplier` 要求不小于 1。

### 7. 步长统计与制动余量（中优先级 9，部分落地）

- 估计器已维护 20 个样本的步长窗口，提供 `step_mean`、`step_p90`、`step_max` 与 `braking_margin(window)`（2×p90 与最大值取大再加 400，并按 `[min(read cap, 0.35W), min(2×read cap, 0.35W)]` 夹紧）；步长统计同时用于 cliff 持续步数与 `EstimatorSnapshot` 审计。
- 出于对默认 `builtin` 引擎与冻结快照零行为变更的要求，本次没有把固定比例阈值替换为 braking-margin 物理阀，也没有改造 urgent 分级与 `lastUrgentHeadroom` 去抖；该部分作为后续独立项，需先确定其只作用于经济引擎还是同时调整 builtin 基线。

### 8. 先验与评测矩阵（低优先级 11）

- 新增回放学习测试，验证 trace 会推动 `tau`、`offload_q`、miss rate 与步长统计偏离冷启；新增归档缺失提高 done 重写成本的 gate 测试。
- 新增多尺度矩阵测试：`conversation@128K`、`conversation@240K`、`coding@512K`、`mixed@240K` × `standard / deepseek` 双卡，验证结构安全、无 native fallback、经济引擎压缩次数不超过 builtin 且首次触发不早于 builtin。
- 先验常量本身（`INIT_REUSE_TAU`、`INIT_OFFLOAD_*`、`summary_ratio=0.08`、`compact_out=1000`）尚未用夹具分位数重新拟合替换，保留为后续标定任务。

## 三、改动文件

| 文件 | 改动 |
|---|---|
| `crates/engine/wf-execution-shared/src/compaction/estimator.rs` | 基线视界、归档缺失率、fold 比率、步长统计与制动余量 |
| `crates/engine/wf-execution-shared/src/compaction/economic.rs` | 分池定价、逐块年龄重写、租金额度与冷却、cliff 独立定价、EWMA 标定、多 item 成本、模型目录与校验、审计字段与单测 |
| `crates/engine/wf-execution-shared/src/compaction/plan.rs` | Raw 块老块优先、近期尾部保护 |
| `crates/engine/wf-execution-shared/src/compaction/engine.rs` | trait 新增 `observe_archive_miss`、`observe_step` 默认空实现 |
| `crates/engine/wf-execution-shared/src/compaction/shadow.rs` | 转发新增观测方法；一致性测试适配租金累计 |
| `crates/engine/wf-execution-shared/src/compaction.rs` | 导出模型目录解析与估计器快照类型 |
| `crates/engine/wf-execution-shared/tests/compaction_eval.rs` | 回放喂观测、方向修正、租金/冷却/归档缺失/学习/多尺度测试 |
| `crates/engine/wf-agent/src/coordinator/iteration/compression.rs` | 生产侧归档读取观测与步长观测接线 |

## 四、验证

在仓库根目录执行：

- `cargo test -p wf-execution-shared --lib compaction::`：70 项通过。
- `cargo test -p wf-execution-shared --test compaction_eval`：18 项通过，含 builtin 冻结快照不变。
- `cargo test -p wf-execution-shared`：全部测试通过。
- `cargo test -p wf-agent --lib compaction` 与 `cargo test -p wf-agent --lib compression`：2 + 9 项通过。
- `cargo clippy -p wf-execution-shared --all-targets --all-features`：本次改动文件无新增非测试告警（测试中默认值字段回填风格告警为既有惯例）。

## 五、风险、边界与回滚

- **默认引擎不变**：builtin 不经过经济定价，冻结快照与既有门禁保持通过。
- **门槛变严**：租金双门槛、active 池迟滞与长视界重写上调会让经济引擎更保守，表现为更多 `veto_holds`、更多情况下等待到接近硬线或 aggressive 路径；A/B 断言为"不多压、不提前压"，与现有预期一致。
- **生产接线近似**：归档复用距离用消息序号差近似步数；仅识别 `read_archive` 工具调用且仅覆盖带摘要归档 metadata 的压缩块，handoff 索引中的归档重读暂未计入；rent 以净回收计租，未接入本地延迟/显存的等价成本回调；多 item 固定成本按每次调用读取全量 hot 的保守近似计价。这些近似已在代码注释与审计字段中体现，后续可独立细化。
- **回滚**：本改造集中在可选经济引擎与其评测，还原上述文件即可回到上一提交行为，不影响 `compaction.engine = "builtin"` 的会话。
