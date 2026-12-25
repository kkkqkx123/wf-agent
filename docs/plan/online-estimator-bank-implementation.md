# 压缩经济引擎「在线估计器 + 动态卸载成本」细化实施方案

> 范围：`crates/engine/wf-execution-shared`（`compaction/{estimator,economic,engine,shadow}.rs`、`ingest_preprocess.rs`）与其回放评测 `tests/compaction_eval.rs`。
> 目标：补齐 penro-loop 借鉴评估中遗留的 P1-2（在线自适应估计器银行）与 B2（动态 carry factor），并把 `compaction_eval` 已解析但未消费的 `reuseDists`/`archiveRead` 轨迹真正接入决策闭环。

## 一、背景与现状缺口

penro-loop 的期望价值引擎之所以能跨会话尺度自适应，关键在 `SessionEstimators`：复用视界 `tau` 用 EWMA+Winsorize+单步限幅在线学习，卸载复用率 `q` 用 Beta-Binomial+有效样本上限在线学习。wf-agent 早先的 `economic` 引擎只移植了「静态先验 + 从已压缩块标定 `summary_ratio`/`compact_out`」的部分，存在两处缺口：

1. **`tau` 与 `offload_q` 是静态配置**（`EconomicPolicy.reuse_tau_steps` / `offload_q`），不随真实复用/卸载事件演化。
2. **经济化卸载的 `carry_factor` 是常数 3.0**（`ingest_preprocess.rs`），未按 token 价格动态推导。
3. **回放评测的 `reuseDists`/`archiveRead` 字段被解析和计数，但没有消费者**（源码注释自述「no consumer yet」）。

本方案只增补决策层，不动机制层（append-only 历史、`MessageView` 投影、`CompactionEngine` trait、装订写回），与现有 `builtin` 阈值引擎并存，`economic` 仍为可选引擎。

## 二、总体设计

- **新增独立估计器银行 `ReuseEstimator`**（纯逻辑、无 IO）：对齐 penro 的 `SessionEstimators` 自适应子集，含严格 `[min,max]` 夹紧与防震荡。
- **`EconomicEngine` 内嵌估计器**（`Arc<Mutex<ReuseEstimator>>`），冷启动从 `EconomicPolicy` 先验注入；决策时用学习值替换静态 `tau`/`q`。
- **`CompactionEngine` trait 增加默认观察接口**（`observe_reuse`/`observe_offload`/`reuse_prior`），默认空实现，向后兼容所有既有实现（`builtin`、插件、测试桩）；`EconomicEngine` 覆盖，`ShadowEngine` 转发。
- **`IngestEconomics` 增加按价格动态计算 carry factor** 的构造，静态值退为兜底。
- **评测框架消费轨迹**：新增测试把 `reuseDists`/`archiveRead` 喂入估计器，验证学习生效且决策按其定价。

## 三、逐文件改动

### 1. 新增 `src/compaction/estimator.rs`
`ReuseEstimator`，先验常量集中（对齐 penro `POLICY_PRIORS`）：

| 常量 | 值 | 含义 |
|---|---|---|
| `INIT_REUSE_TAU` / `TAU_MIN` / `TAU_MAX` | 10 / 4 / 40 | 复用视界初值/下界/上界 |
| `TAU_MAX_STEP_DELTA` | 8 | 单步最大变化，防震荡 |
| `EWMA_TAU_ALPHA` | 0.25 | tau 的 EWMA 更新率 |
| `INIT_OFFLOAD_ALPHA/BETA` | 1 / 9 | q0 = 0.10 的 Beta-Binomial 伪计数 |
| `OFFLOAD_MAX_EFFECTIVE_N` | 20 | 有效样本上限 |
| `OFFLOAD_Q_MAX` | 0.85 | q 上界 |

方法：
- `from_prior(tau, q)`：从 policy 先验播种，越界回退默认。
- `tau()` / `offload_q()`：当前估计；`offload_q` 带不确定性下限 `1/(min(N,20)+2)`。
- `observe_reuse(distance)`：Winsorize 到 `TAU_MAX` → `distance/ln2` 映射 → EWMA → 单步限幅 → `[TAU_MIN,TAU_MAX]` 夹紧。
- `observe_offload(reread)`：达到有效样本上限时按比例缩放 α/β 再加一。

### 2. `src/compaction/economic.rs`
- `EconomicEngine` 新增字段 `estimator: Arc<Mutex<ReuseEstimator>>`；`new()` 用 `ReuseEstimator::from_prior(policy.reuse_tau_steps, policy.offload_q)` 初始化。
- 新增 `current_estimates() -> (tau, q)`、`feed_reuse()`、`feed_offload()`、`estimate_snapshot()`。
- `gate_assessment()` 改为用当前学习值克隆一份调优 `EconomicPolicy`（`reuse_tau_steps=tau, offload_q=q`）再调用既有 `assess_net_with_state`，**不修改评估核心函数签名**，最小侵入且审计可见（`estimate_snapshot`）。
- `impl CompactionEngine` 覆盖 `observe_reuse`/`observe_offload`/`reuse_prior`。

### 3. `src/compaction/engine.rs`
`CompactionEngine` trait 增加三个**默认方法**（非 async）：`observe_reuse(f64)`、`observe_offload(bool)`、`reuse_prior() -> Option<(f64,f64)>`，默认空/`None`。保证向后兼容。

### 4. `src/compaction/shadow.rs`
`ShadowEngine` 覆盖上述三个方法：`observe_*` 同时转发给 primary 与 shadow（影子也学习真实事件），`reuse_prior` 取 primary。

### 5. `src/compaction.rs`
新增 `pub mod estimator;` 与 `pub use estimator::ReuseEstimator;`。

### 6. `src/ingest_preprocess.rs`
- 新增自由函数 `dynamic_carry_factor(price_rates, cache_write_multiplier, carry_calls)`：`rIn*cw/rC + carryCalls`，下限 1.0（对齐 penro `carryFactor`）。
- 新增 `IngestEconomics::from_price_rates(...)`：用动态 carry factor + 共享 `offload_q` 构造；静态 `carry_factor` 保留为物理兜底。

### 7. `tests/compaction_eval.rs`
- 头部注释更新：`reuseDists`/`archiveRead` 现由估计器消费。
- 新增 `economic_engine_consumes_reuse_trace`：加载 `coding` fixture（含 460 条 `reuseDists`、23 条 `archiveRead=true`），喂入估计器，断言 `tau`/`q` 偏离冷启动；再用「多回流 vs 多 miss」两台引擎对同一 plan 评估，断言 `expected_rework_cost` 显著更高，证明 gate 确实按学习到的 q 定价。

## 四、验证与验收

- 单测：`estimator.rs` 覆盖默认先验、播种越界回退、tau 上下界与单步限幅、q 单调与有界；`ingest_preprocess.rs` 覆盖动态 carry 公式与 `from_price_rates`；`compaction_eval.rs` 覆盖轨迹消费。
- 全量：`cargo fmt --all -- --check`、`cargo clippy -p wf-execution-shared --all-targets`、`cargo test -p wf-execution-shared`（含既有 `builtin` 快照与 `economic` A/B 断言应保持通过，因为默认未改变 `builtin` 行为，`economic` 静态路径仍为默认先验；仅新测试驱动学习）。
- 不破坏既有 `insta` 快照：未给 `EvalReport` 增加序列化字段。

## 五、风险与回滚

- **风险**：在线学习引入抖动 —— 已用 clamp/Winsorize/单步限幅/有效样本上限兜底；`tau`/`q` 仅影响非紧急带的经济判定，物理硬窗阀不受影响（不爆窗）。
- **回滚**：删除 `estimator.rs`、回退 `economic.rs` 的估计器字段与 `gate_assessment` 调优克隆、移除 trait 三个默认方法即可恢复静态行为；`builtin` 引擎与对外契约完全不受影响。
- **先验数值**：默认先验沿用 penro 实测值，仅作冷启动；生产应按 wf-agent 真实轨迹重标定（本方案未改默认常量，只提供学习机制）。
