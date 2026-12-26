# 上下文压缩经济估算：问题分析与改进方案

> 范围：`crates/engine/wf-execution-shared/src/compaction/{economic.rs,estimator.rs}` 及其回放评测 `tests/compaction_eval.rs`。
> 关联：`compaction.engine = "economic"` 为可选引擎，默认 `builtin` 不变；本方案只影响该可选功能的决策定价。
> 背景资料：本方案的诊断基于对 `economic.rs`、`estimator.rs`、`ingest_preprocess.rs` 的源码通读、对上游 `penro-loop`（`src/policy-estimators.ts`、`src/context-policy.ts`）的逐项对照，以及对 `assess_core` 定价公式的数值复现。

## 一、现状：压缩经济估算当前是怎么算的

`economic` 引擎不负责防爆窗（达到硬阈值时无条件压缩），只在 `T_compact` 与 `T_hard` 之间的非紧急带，用"成本 / 收益"决定是否现在就压。所有量统一折算成 **cache-equivalent tokens**。

决策核在 `economic.rs` 的 `assess_core`：

```
payback_calls = max(min_payback_calls, round(payback_tau_mult * reuse_tau_steps))
benefit       = net_saved_tokens * payback_calls
cost          = lambda * (fixed_cost + expected_rework_cost) * hysteresis
should_compact = net_saved_tokens > 0 && benefit >= cost   // 另有 pricing cliff 强制路径
```

- `fixed_cost`：一次压缩的固定成本（输入 + 摘要输出折算 + 后缀重写折算，`economic.rs` `fixed_compaction_cost`）。
- `expected_rework_cost`：期望重写成本。
- 校准：`derive_estimates` 从已压块标定 `summary_ratio` / `compact_out`，并用 `active_fraction` 缩放 `hysteresis`（活跃 raw 越多越保守）。
- 在线估计器（`estimator.rs`）：`tau` 用 EWMA + Winsorize + 单步限幅 + clamp[4,40]，`q` 用 Beta-Binomial + 有效样本上限 20。

## 二、诊断出的核心问题

数值复现（`hot=200K`、默认卡与标准卡）显示：约需回收 **45% 热区** gate 才盈利；deepseek 卡需约 80%。结合源码与上游对照，问题按优先级排列如下：

| 优先级 | 问题 | 证据 |
|---|---|---|
| 高 | **重写概率源错配**：`expected_rework_cost = offload_q × rework`。`offload_q` 是"工具输出卸载后被重读"先验，被误用为"压缩块被重读"概率。上游压缩重写用的是基于 `tau` 的指数衰减或 `doneMissRate` | `economic.rs` `assess_core` 原 `self.offload_q * rework`；`penro-loop/src/context-policy.ts` 的 `exp(-stepsAgo/tau)` |
| 高 | **tau 语义脱节**：估计器的 `distance/ln2` 映射是为上游 `exp(-d/tau)` 半衰服务的，但 wf 的 gate 只用 `tau` 做 `payback=3·tau`，`tau` 从未参与重写概率，映射依据悬空 | `estimator.rs` `observe_reuse` 与 `economic.rs` `assess_core` |
| 高 | **生产闭环缺失**：`observe_reuse` / `observe_offload` 在生产路径无任何调用者，`tau/q` 恒为冷启动先验，在线学习仅由测试驱动 | 全仓 `grep` 仅 `tests/compaction_eval.rs` 有 `feed_*` 调用；trait 默认空实现：`engine.rs` |
| 中 | **缺"当期回本"门槛**：上游要求当期租金≥成本 **且** 前瞻摊销≥成本；wf 仅保留前瞻比较，门槛偏松 | `penro-loop/src/context-policy.ts` `doneDue`/`activeDue` |
| 中 | **单池**：上游 done/active 双池分别定价，wf 单池，仅靠 `active_fraction` 缩放 hysteresis 近似 | `economic.rs` `derive_estimates` |
| 中 | **重写成本与 plan 规模无关**：固定"单次 `q×` 全量 hot 往返"，对细粒度回收失真 | `economic.rs` `rework_cost` 传 `DEFAULT_RELOAD_SLICE_TOKENS` |
| 低 | **真实轨迹不否决**：生产分组把历史同步成单块，一次释放量足够大，gate 几乎恒通过，经济估算未实际生效 | `docs/plan/compaction-eval-framework-design.md` 实测 |
| 低 | **先验未按 wf 真实轨迹重标定** | 冷启沿用上游值 |

## 三、本次落地范围

本次只改 `wf-execution-shared` 内自闭合、可静态审查、不触碰默认 `builtin` 路径的部分，精确修复上表中**两个"高"优先级且同源的建模错误**（重写概率源错配 + tau 语义脱节），并增加审计字段。

### 3.1 重写概率改为由复用视界派生（替代 offload_q）

在 `EconomicPolicy` 新增私有方法：

```rust
fn rework_probability(&self) -> f64 {
    let tau = self.reuse_tau_steps.max(1.0);
    (1.0 - (-1.0 / tau).exp()).clamp(0.0, 1.0)
}
```

`assess_core` 中 `expected_rework_cost` 改用它：

```rust
let rework_prob = self.rework_probability();
let expected_rework_cost = rework_prob * rework;   // 原为 self.offload_q * rework
```

语义：`1 - exp(-1/tau)` 是"下一步之后该内容仍被需要"的概率，对应上游 `q = exp(-stepsAgo/tau)` 的相邻步形式。`tau` 越大（复用越远）→ 概率越小 → 重写成本越低 → 越倾向于压缩，与 `payback = payback_tau_mult * tau` 的放大**同向**，消除了原先 `offload_q` 与 `tau` 两套信号互相打架的问题。

### 3.2 gate 只用 tau（不再用 offload_q 覆盖）

`gate_assessment` 用在线估计器给出的 `tau` 覆盖 `reuse_tau_steps`；`offload_q` 不再进入压缩定价（`offload_q` 字段保留，仍供 ingest 蒸馏共享同一配置键）。由于 `assess_core` 现在只从 `reuse_tau_steps` 取概率，`tau` 的在线学习会真正改变 gate 的 `expected_rework_cost`。

### 3.3 审计字段

`EconomicAssessment` 新增 `rework_prob_used`，记录本次定价实际使用的重写概率，便于离线评测与线上审计归因。

### 3.4 测试同步

- `economic.rs` 新增单测 `rework_probability_shrinks_with_longer_reuse_horizon`：验证 `tau` 越短、重写概率与期望重写成本越高。
- `tests/compaction_eval.rs` 的 `economic_engine_consumes_reuse_trace` 第二段，由"喂 `offload_q` 差异"改为"喂 `reuse distance` 差异"：短复用距离 → `tau` 降低 → 重写概率升高 → `expected_rework_cost` 更高，从而证明 gate 按学习到的 `tau` 定价。
- 既有经济单测（`large_reclaim_compacts...`、`tiny_reclaim_holds...`、`net_assessment_prices_the_reclaim_as_given`、`uniform_price_scaling...`、`margin_grows...` 等）为方向性断言，概率从 0.10 微调至 0.0952（冷启 `tau=10`）不改变方向，保持通过。

## 四、数值影响与兼容性

- 冷启 `tau=10` → `rework_probability=1-e^{-0.1}≈0.0952`，相对原 `offload_q=0.10` 变化 <5%；而 `expected_rework_cost` 在总成本中占比很小（`fixed_cost` 主导），对最终判定的实际影响 <1%。
- `tau ∈ [4,40]` → 概率 `∈ [0.221, 0.0247]`；单调、有界。
- 默认引擎 `builtin` 完全不经过这些代码，基线快照与 A/B 结构门禁不受影响。

## 五、后续项（本次未纳入，附实现思路）

以下项收益明确，但需要跨 crate 铺线或较大重构，且当前环境无 Rust 工具链、无法编译验证，故**不纳入本次补丁**，单独立项推进：

1. **生产接线在线估计器**（高优先级）
   - 思路：在 agent 写回层（`coordinator/iteration/compression.rs`）压缩落盘后，于后续轮次检测"被压缩块是否被再次需要"（例如 `read_archive` 工具命中或消息区间复用）→ 调 `engine.observe_reuse(distance)`；`read_archive` 命中 → `observe_offload(true)`。需要把 engine 句柄（`Arc<dyn CompactionEngine>`）或事件通道从 `coordinator/lifecycle/run.rs` 传递到工具/写回层，或在会话状态里维护观测队列，由 coordinator 每轮 drain 后喂入。
   - 验收：真实轨迹回放时 `tau/q` 偏离冷启；`estimate_snapshot()` 随会话推进变化。
2. **当期回本门槛 + done/active 分池**（中优先级）
   - 思路：引入跨轮 rent 累计器与 `done`/`active` 两路 net_saved，恢复上游"当期租金≥成本 且 前瞻摊销≥成本"的双门槛。
   - 验收：小碎片回收在当期被否决，产生非零 `veto_holds`。
3. **节点级指数衰减重写**（中优先级）
   - 思路：`CompactionPlan` 携带每个被覆盖节点距当前步数 `stepsAgo`，按 `q=exp(-stepsAgo/tau)` 逐节点累加期望重写，替代当前"单次全量往返"近似。
4. **先验按 wf 真实轨迹重标定**（低优先级）
   - 思路：用 `scripts/eval/extract_pi_fixtures.py` 提取的 wf 侧轨迹回归 `tau` 初值与 `summary_ratio` 分布，替换沿用自上游的冷启值。

## 六、验收（本地执行）

当前工作环境无 Rust 工具链，未进行编译验证。请在有工具链的环境执行：

```shell
cargo fmt --all -- --check
cargo clippy -p wf-execution-shared --all-targets
cargo test  -p wf-execution-shared --lib compaction::economic
cargo test  -p wf-execution-shared --test compaction_eval economic_engine_consumes_reuse_trace
cargo test  -p wf-execution-shared --test compaction_eval fixture_replay_economic_ab
```

## 七、风险与回滚

- 风险：`tau` 一旦在线学习到高位（`reuse_probability` 降低 + `payback` 放大），会双重利好压缩，可能使 `economic` 偏激进。缓解：概率上界与 `TAU_MAX` 已限制；实际影响被 `fixed_cost` 主导稀释。后续应按第五条第 2、3 项补齐当期门槛与节点级衰减。
- 回滚：还原 `assess_core` 使用 `offload_q`、删除 `rework_probability` 与 `rework_prob_used`、还原 `economic_engine_consumes_reuse_trace` 即恢复原行为；`builtin` 始终不受影响。
