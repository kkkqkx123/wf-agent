# 压缩经济估算剩余任务：细化修改方案与落地记录

> 承接：`docs/plan/compaction-economics-rework.md`（下称"前序文档"）中标注为"部分落地""尚未""后续独立项"的条目。
> 范围：经济引擎（`compaction.engine = "economic"`）及其估计器、观测接线与评测；默认 `builtin` 引擎、冻结快照与既有结构门禁零行为变更。
> 对照参考：上游 `penro-loop` 的 `context-policy.ts`、`policy-estimators.ts`、`presets.ts`。

## 一、剩余任务清单

从前序文档逐条抽取尚未完成或仅部分落地的条目：

| 编号 | 来源 | 剩余内容 | 现状 |
|---|---|---|---|
| R1 | 第七章 | 固定比例物理阀替换为 braking-margin 物理阀、urgent 分级、`lastUrgentHeadroom` 去抖 | 估计器已有步长统计与 `braking_margin`，但经济引擎仍只按固定比例阈值决策，`urgent` 与去抖未实现；前序文档明确要求"先确定其只作用于经济引擎还是同时调整 builtin 基线" |
| R2 | 第八章 | 冷启先验用 wf 夹具分位数重新拟合替换（`INIT_REUSE_TAU`、`INIT_OFFLOAD_*`、`summary_ratio`、`compact_out`） | 常量仍沿用上游实测值；需要可复现的校准方法、脚本与守护测试 |
| R3 | 第八章 | 评测矩阵扩宽 | 真实夹具多尺度矩阵仅四组配置（两卡），pi 两条夹具未纳入；窗口仅 128K/240K/512K |
| R4 | 第二章第 5 节、第五章 | 生产写回回填真实重复压缩比率（`observe_fold`） | 估计器已有 `observe_fold` 与 `fold_ratio`，但生产写回、引擎 trait 与 shadow 均未接线 |
| R5 | 第五章 | handoff 索引中的归档重读计入归档缺失观测 | 生产扫描只覆盖活跃压缩块摘要 metadata 中的归档引用；handoff 索引与破坏式替换记录的归档引用未计入 |
| R6 | 第五章 | rent 以净回收计租，未接入本地延迟/显存等价成本回调 | 只能按净回收 1:1 计租，无法表达本地延迟/显存成本 |

明确保留为边界的近似（本次不做代码改动，只在文档中固化理由）：

- **多 item 固定成本**：摘要链每次调用都读取完整 hot 上下文，按"每次调用一次输入项"计价的保守近似与生产调用形态一致，不调整。
- **builtin 基线**：R1 只作用于经济引擎，不修改 `decide_compaction`、`build_plan` 的默认行为与 `BuiltinEngine`，避免冻结快照漂移。
- **ingest 卸载先验**：`ingest_preprocess` 与压缩共用 `offload_q` 配置键，但 ingest 的默认先验与重读语义独立，本次仅重标定压缩估计器的冷启 archive 概率。

## 二、细化修改方案

### R1 制动余量物理阀、urgent 分级与去抖（仅经济引擎）

**语义映射**：本仓的硬线 `t_hard = 0.85 × window` 就是可用上下文预算，对应上游 `usableWindow`。制动余量应落在硬线之下：当热区距离硬线的余量进入制动余量带，经济引擎不再等待收益回本，而是提前触发一次"紧急压缩"，用近期尾部保护优先的分级计划抵御下一次突发大 step。

**估计器输入**：复用现有 `step_p90`、`step_max` 与 `braking_margin(window_tokens)`；不新增采样口径。

**紧急判定与去抖**：

- 仅在固定比例决策给出"非激进压缩带"（`t_compact ≤ hot < t_hard`）时评估，保持"硬线以上始终激进压缩、压缩线以下只走 cliff 提前路径"的既有结构。
- 余量 `headroom = t_hard − hot`；制动余量 `margin = braking_margin(window_tokens)`；仅当 `headroom ≤ margin` 时进入紧急候选。
- 去抖参考上游 `lastUrgentHeadroom`：维护上次触发时的余量。首次进入即触发；此后仅当余量较上次继续收窄至少 `max(400, round(step_p90))`，或余量已不大于 `step_max + 400`（突发大 step 兜底）时才再次触发。热区离开制动带或发生一次压缩后清空记录，避免状态锁死；同一热区重复结算不会连续产出重复计划。
- 触发即绕过经济门控与压缩后冷却（物理安全优先于经济性与去抖冷却）。

**urgent 分级**：

1. 先生成受保护尾部保留的常规计划（非激进），以计划实测净回收（扣除替换摘要后的净释放）对比所需缓解量 `needed_relief = max(round(step_p90), hot + margin + 400 − t_hard)`；净回收足够则采用该计划，近期工作记忆保持可见。
2. 净回收不足或常规计划为空时，再生成放宽近期尾部保护与最小块门槛的激进计划作为应急档；激进计划也为空时回退到已得到的常规计划。
3. 仍然无计划可出时保持 hold，由宿主既有 handoff/安全网接管。

**审计字段**：`EconomicAssessment` 新增 `urgent_triggered`、`urgent_relaxed_tail`、`braking_margin_used`；紧急路径同样写入一槽位评估记录，便于回放与线上归因。`EstimatorSnapshot` 已含 `braking_margin`、`step_mean`，不扩展。

**配置开关**：策略新增 `braking_valve`（默认开启，可由 `engine_config` 显式关闭以便 A/B 对照）；关闭时行为退回前序提交的纯经济门控。

**涉及文件**：`compaction/economic.rs`（运行时状态、紧急判定、分级与审计）、`compaction.rs`（如需导出辅助类型）。

**验收**：手构状态下行进到硬线下方制动带时：首次结算触发、同一热区下一次结算被去抖抑制、热区继续上涨超过步长阈值后再次触发；常规计划净回收不足时切入放宽尾部保护的激进档；关闭开关后回到纯经济门控；既有租金、冷却、cliff、归档缺失测试与五条夹具 A/B 结构门禁保持通过。

### R2 冷启先验按 wf 夹具分位数重标定

**统计口径**（只读取仓内 token 级夹具，不引入外部数据）：

- 复用视界：合并 `coding / conversation / mixed` 三条含 `reuseDists` 夹具的全部复用距离，取 p50；按 `tau = p50 / ln 2`（半衰期映射）换算并保留一位小数。`pi-coding / pi-wfagent` 无复用字段，只参与步长与输出统计。
- 归档重读概率：合并五条夹具的 work step，取 `archiveRead = true` 的步数占比。实测约 2.9%，低于估计器在有效样本上限 20 下的不确定性下限 `1 / (20 + 2) ≈ 4.5%`，因此冷启取强度 20、向下限之上的最小可表示档位 `q0 = 0.05`（`α = 1.0`，`β = 19.0`）。
- 摘要输出先验：合并五条夹具 work step 的 `outputTokens`，取 p75（较长的结构化摘要落在输出分布上四分位），钳入 [300, 4500] 后取整到十位。
- 摘要保留率先验：按 work step 计算 `outputTokens / tokens` 的逐样本比值，取 p10（摘要相对覆盖内容的低保留尾部），保留两位小数并钳入 [0.03, 0.35]。
- 步长先验：合并相邻 work step 的正向 token 增量，取 p50，取整到十位；同时作为制动余量在无样本时的冷启步长。

**实现**：新增 `scripts/eval/calibrate_priors.py` 输出当前夹具下的上述分位数与建议常量；估计器与策略默认值改用这些常量（`INIT_REUSE_TAU`、`INIT_OFFLOAD_ALPHA/BETA`、`INIT_STEP_TOKENS`、`INIT_COMPACT_OUT_TOKENS`、`INIT_SUMMARY_RATIO`），并让 `EconomicPolicy::default()` 引用同一组常量，避免两处漂移。`EconomicPolicy::from_config` 的 offload 缺省回退同步用新常量。

**守护测试**：在 `tests/compaction_eval.rs` 增加"先验常量与夹具分位数一致"的测试：现场加载五条夹具重新计算上述统计量，与估计器/策略暴露的常量在约定舍入误差内比对；夹具或常量漂移时测试失败并打印双方数值，提示重新校准。

**风险与边界**：先验变化会改变经济引擎的冷启定价与回放报告，但不触及 builtin 冻结快照；`derive_estimates` 的在线 EWMA 标定仍以 `min_calibration_samples` 为门槛，先验只影响冷启与前两次压缩。

### R3 评测矩阵扩宽

- 真实夹具多尺度矩阵扩展到：`conversation@64K/128K/240K`、`coding@128K/512K`、`mixed@128K/240K`、`pi-wfagent@240K`、`pi-coding@240K`，每行跑 `standard` 与 `deepseek` 双卡（pi 两条无复用信号，补充冷启先验下的稳健性覆盖）。
- 断言维持结构安全、无 native 兜底、经济引擎压缩次数不超过 builtin、首次触发不早于 builtin；另外断言每行 `reuse_observations` 与夹具字段一致（路径行使守卫），并在报告中打印各行的压缩次数、否决次数与美元成本便于对照。
- 生成模式不变式扫掠维持现有窗口与卡组，不扩大组合爆炸。

**涉及文件**：`crates/engine/wf-execution-shared/tests/compaction_eval.rs`。

### R4 生产写回回填重复压缩比率（`observe_fold`）

**接口**：`CompactionEngine` trait 新增带默认空实现的 `observe_fold(ratio)`；`ShadowEngine` 转发给 primary 与 shadow；`EconomicEngine` 实现为调用现有 `feed_fold_ratio`（内部走 `ReuseEstimator::observe_fold` 的 EWMA 与 [0.15, 0.70] 钳制）。

**产生位置**：`ConversationSession::apply_compaction_result` 在把块从旧摘要切换为新摘要时，对 `depth > 0` 且旧 `size_tokens > 0` 的块计算 `新摘要 token / 旧摘要 token` 并随返回值带出；`apply_compression` 将该比率列表返回给事件消费者（`None` 表示版本过期丢弃）。

**接线**：压缩完成事件消费者在写回成功后，通过 `AgentLoopEntity` 暴露的已绑定引擎句柄把每个比率喂给 `observe_fold`；检查点关闭时同样生效。消费者新增可选实体句柄参数（测试可传 `None`），不影响无引擎绑定的既有集成测试。

**验收**：会话层单测验证再压缩返回正确比率、首压不产生 fold 样本；消费者/引擎单测验证一次再压缩写回后 `EstimatorSnapshot.fold_ratio` 偏离冷启或 `feed_fold_ratio` 等价的回放测试继续通过；`EconomicPolicy.repress_ratio` 在 gate 中使用在线学习值。

### R5 handoff 索引与破坏式替换的归档重读观测

**现状**：`observe_archive_reads` 只扫描活跃块摘要 metadata 的 `archive_ref`，handoff 阶段块表已清空、索引在 `HandoffArtifact.index` 中，破坏式替换的引用在 `replacement_archives` 中，二者重读都不会进入估计器。

**方案**：把观测扫描下沉为 `wf-execution-shared` 中的纯函数（新模块 `compaction/observation.rs`），统一收集三类归档引用到"锚点序号"映射：

- 活跃压缩块摘要 metadata 中的字符串或数组引用，锚点取块跨度末序号；
- handoff 索引条目的归档引用，锚点取 handoff 文档消息的序号；
- 破坏式替换记录的归档引用，锚点取被替换区间末序号。

之后按既有口径仅扫描同步水位之后的 `read_archive` 工具调用，从参数取 `archive_ref` 命中映射后，以"最新消息序号 − 锚点序号（至少 1）"作为复用距离返回。`wf-agent` 侧改为调用该纯函数并继续同时喂 `observe_reuse` 与 `observe_archive_miss`。

**验收**：在 `observation.rs` 内用构造的消息/状态做单测：活跃块命中、handoff 索引命中、替换记录命中、水位之前忽略、非 `read_archive` 或未知引用忽略、数组 metadata 命中。

### R6 rent 等价成本回调

**现状**：租金额等于池净回收，无法把本地延迟、显存占用等按步折算的等价成本计入当期租金。

**方案**：在 `EconomicEngine` 上提供程序化构造接口 `with_rent_cost`，回调参数为只读样本（池名、当前热区 token、池净回收 token、窗口 token），返回该池本步的等价租金；默认未安装回调时仍按净回收 1:1 计租。回调返回值非有限或为负时回退净回收，避免异常值污染累计器。回调随引擎克隆共享，调试输出不暴露闭包内容。纯配置路径不引入闭包，保持 `EconomicPolicy` 可比较、可序列化。

**验收**：单测验证安装按半价折算的回调后，同一手构状态达到触发所需的会话版本数增加且触发时记录的池租与回调结果一致；回调返回非法值时回退净回收。

## 三、涉及文件汇总

| 文件 | 改动 |
|---|---|
| `crates/engine/wf-execution-shared/src/compaction/estimator.rs` | 冷启常量改用夹具分位数，补充常量注释与单测断言同步 |
| `crates/engine/wf-execution-shared/src/compaction/economic.rs` | 制动余量紧急阀、urgent 分级与去抖、审计字段、`braking_valve` 配置、rent 回调、默认先验引用常量 |
| `crates/engine/wf-execution-shared/src/compaction/engine.rs` | trait 新增 `observe_fold` 默认空实现 |
| `crates/engine/wf-execution-shared/src/compaction/shadow.rs` | 转发 `observe_fold` |
| `crates/engine/wf-execution-shared/src/compaction/observation.rs` | 新增归档重读观测纯函数与单测 |
| `crates/engine/wf-execution-shared/src/compaction.rs` | 导出观测函数与 rent 样本类型 |
| `crates/engine/wf-execution-shared/src/conversation_session/compression.rs` | 写回返回 fold 比率 |
| `crates/engine/wf-agent/src/conversation_compression.rs` | 消费者接收可选实体并回填 fold 比率；适配 `apply_compression` 返回值 |
| `crates/engine/wf-agent/src/coordinator/lifecycle/run.rs` | 启动消费者时传入实体句柄 |
| `crates/engine/wf-agent/src/entity.rs` | 暴露已绑定引擎句柄只读获取方法 |
| `crates/engine/wf-agent/src/coordinator/iteration/compression.rs` | 改为调用共享归档观测纯函数 |
| `crates/engine/wf-execution-shared/tests/compaction_eval.rs` | 先验校准守护测试、紧急阀与 rent 回调回放测试、扩展多尺度矩阵 |
| `scripts/eval/calibrate_priors.py` | 新增先验校准脚本 |

## 四、实施记录

### 4.1 已落地改动

1. **制动余量物理阀、urgent 分级与去抖（仅经济引擎）**
   - `EconomicPolicy` 新增 `braking_valve`（默认开启，`engine_config` 可置 `false` 关闭）；默认 builtin 引擎、`decide_compaction`、`build_plan` 未改，冻结快照保持逐字节一致。
   - 在 `t_compact ≤ hot < t_hard` 的固定比例非激进带内，先评估制动阀：`headroom = t_hard − hot`，`margin = estimator.braking_margin(window)`（冷启为 4000，有步长样本后按 `max(2*p90, max)+400` 钳入 4000–8000）；`headroom ≤ margin` 才进入候选。
   - 去抖维护 `last_urgent_headroom`：首次进入即触发；此后须余量较上次收窄至少 `max(400, round(step_p90))`，或余量已不大于 `step_max + 400` 才再次触发；热区离开制动带时清空。压缩后**不**清空记录，保证写回落盘前同一热区的重复结算被抑制。
   - 触发后绕过经济门控与压缩后冷却，先以常规计划实测净回收对比 `needed_relief = max(round(step_p90), hot + margin + 400 − t_hard)`；净回收不足或常规计划为空时切换激进计划放宽近期尾部保护；激进计划也为空则回退常规计划，常规计划仍为空才 hold。
   - `EconomicAssessment` 新增 `urgent_triggered`、`urgent_relaxed_tail`、`braking_margin_used`；紧急路径同样调用 `assess_plan` 落一槽位审计记录。
2. **冷启先验重标定**（`scripts/eval/calibrate_priors.py` 可复现）

   | 常量 | 旧值 | 新值 | 夹具统计口径 |
   |---|---|---|---|
   | `INIT_REUSE_TAU` | 10.0 | 18.8 | 合并复用距离 2029 个样本，p50 = 13，`13 / ln 2` |
   | `INIT_OFFLOAD_ALPHA / BETA` | 1.0 / 9.0 | 1.0 / 19.0（q0 = 0.05） | 47 次归档重读 / 1631 个 work step = 2.88%，低于强度 20 下不确定性下限 `1/22 ≈ 4.55%`，取下限之上最小档位 0.05 |
   | `INIT_COMPACT_OUT_TOKENS` | 1000.0 | 670.0 | work step `outputTokens` 合并 p75 = 669，取整到十位 |
   | `INIT_SUMMARY_RATIO` | 0.08 | 0.06 | work step `outputTokens / tokens` 合并 p10 = 0.063，保留两位 |
   | `INIT_STEP_TOKENS` | 2000.0 | 930.0 | 相邻 work step 正向 token 增量 p50 = 928，取整到十位 |

   `EconomicPolicy::default()` 直接引用上述常量；`INIT_FOLD_RATIO` 因夹具不含重复压缩对，保持 0.40，由生产 `observe_fold` 在线学习。`compaction_eval.rs` 新增 `cold_start_priors_match_fixture_calibration` 现场重算并守护。

3. **评测矩阵扩宽**：真实夹具多尺度矩阵覆盖 11 组（conversation 64K/112K/128K/240K、coding 128K/240K/512K、mixed 128K/240K、pi-wfagent 240K、pi-coding 240K）× standard/deepseek 两卡；每行新增 `reuse_observations` 与夹具字段总数的精确比对，并打印压缩次数、否决次数与成本。
4. **生产 fold 回填**：`CompactionEngine::observe_fold` 默认空实现，`ShadowEngine` 双写转发，`EconomicEngine` 接到 `feed_fold_ratio`；`apply_compaction_result` 返回每个 `depth > 0` 且旧摘要大小非零块的 `新摘要 token / 旧摘要 token`，`apply_compression` 改为返回 `Option<Vec<f64>>`，消费者在写回成功后通过 `AgentLoopEntity::compaction_engine_handle` 喂给已绑定引擎（检查点关闭时同样生效）。
5. **handoff / 替换归档重读观测**：新增 `compaction/observation.rs` 纯函数 `archive_read_observations`，统一覆盖活跃块摘要 metadata（字符串/数组）、handoff 索引（锚点取 handoff 文档消息序号）、破坏式替换记录（锚点取被替换区间末序号），仍只扫描同步水位之后的 `read_archive` 调用；生产 `observe_archive_reads` 改调该函数。
6. **rent 回调**：`EconomicEngine::with_rent_cost` 接受 `RentSample { pool, hot_tokens, saved_tokens, window_tokens } → f64` 回调；未安装时保持净回收 1:1 计租，非有限或负值回退净回收。

### 4.2 验证结果

- `python3 scripts/eval/calibrate_priors.py` 输出与常量表一致。
- `cargo test -p wf-execution-shared --lib compaction::`：74 passed。
- `cargo test -p wf-execution-shared --lib conversation_session::`：32 passed（含新增 fold 比率写回单测）。
- `cargo test -p wf-execution-shared --test compaction_eval`：23 passed（含 builtin 冻结快照、A/B 方向门禁、扩展矩阵、先验校准守护、制动阀触发/去抖/尾部放宽、rent 回调与 fold 学习测试）。
- `cargo test -p wf-agent --lib conversation_compression`：9 passed。
- `cargo test -p wf-workflow --test agent_compression_e2e --no-run`：编译通过（exit 0）。

### 4.3 保留边界

- 多 item 固定成本仍按每次摘要调用读取全量 hot 的保守近似计价，未改。
- builtin 引擎与冻结快照零行为变更；`braking_valve` 只作用于经济引擎。
- ingest 的 `offload_q` 默认先验与重读语义独立，未纳入本次重标定。
- handoff 索引条目不携带各自序号，统一以 handoff 文档消息序号为锚点，属可接受的保守近似。