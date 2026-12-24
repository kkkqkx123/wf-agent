# 上下文压缩经济引擎 —— 评测框架设计文档

> 状态：**设计方案（不实现）**。仅描述如何借鉴 penro-loop 的评测基础设施，为 wf-agent 的上下文压缩（`builtin` / `economic` 引擎）与工具输出经济化卸载建立可复现、可门禁的评测基线。
> 关联：本仓已有 P0（期望价值压缩 + KV-cache 成本核算）/ P0-3（经济化工具输出卸载）/ P1（pricing-cliff、自校准估计器、hysteresis）实现，均通过 `compaction.engine = "economic"` 门控，默认 `builtin` 行为不变。评测只作用于该可选功能。

---

## 1. 背景与目标

penro-loop 的评测基础设施由三件套构成，值得整体借鉴其**方法论**而非代码：

- **离线 fixtures 回放**（`scripts/fixtures/*.json`：token 级步进轨迹）；
- **精确计费 + 多价位矩阵**（`RATE_CARDS`、`stepBillUsd` 含 pricing-cliff 2×）；
- **冻结不变式 + AB 对比脚本**（`verify_paper_v1_invariants.ts` / `verify_latest_vs_paper.ts`：逐字段快照断言 + 跨 preset 对比）。

目标：为 wf-agent 建立等价能力，使「压缩是否省钱、是否伤质量、行为是否可解释」可用数据回答，并在 CI 里形成回归门禁。

**非目标**：不做单元测试的替代品（P0/P1 单测已覆盖数学正确性），不引入付费在线调用（全部离线/回放）。

---

## 2. 设计原则

1. **离线可复现**：全部基于固定 fixtures 回放，无真实 LLM 付费调用；同一输入输出确定。
2. **公平 AB**：`builtin` 与 `economic` 使用**完全相同的 `CompactionCall` 序列**，只切换引擎实例。
3. **冻结基线**：指标快照入库（`insta`，本仓已有先例 `wf-tui/tests/tui_snapshot.rs`），变化即 diff，需 review。
4. **多轴矩阵**：价位 × 窗口 × 轨迹，验证自适应而非过拟合单点。
5. **门禁分级**：初期「只报告不阻断」，稳定后转「强阈值阻断」。
6. **可解释**：每条决策可导出 `EconomicAssessment` 关键量（`fixed_cost / expected_rework / benefit / cliff_triggered / summary_ratio_used / hysteresis_used`），便于归因。

---

## 3. 评测金字塔（L0–L4）

| 层 | 评测内容 | 载体（贴合 AGENTS.md 约定） | 频率 |
|---|---|---|---|
| L0 编译基线 | `cargo clippy --all-targets`（x86_64 + aarch64 双 target） | CI 命令/矩阵 | 每次提交 |
| L1 单元不变式 | 成本函数单调性、assess 触发/不触发、cliff/headroom、hysteresis 分数、ingest should_offload | 同文件 `#[cfg(test)]`（已有） | 每次提交 |
| L2 集成/golden | `CompactionEngine` 决策对 `CompactionCall` 的 golden 输出；ingest 蒸馏决策 | `tests/` + `insta` 快照 | 每次提交 |
| L3 离线回放 AB | 成本/质量/行为指标，builtin vs economic | `tests/` + `fixtures/` 回放 | 合并前/每日 |
| L4 运行时/系统 | 真实会话 shadow 观测；aarch64 运行时冒烟 | 原生 runner / QEMU | 夜间/发布前 |

---

## 4. 数据模型：token 级轨迹 fixtures

借鉴 penro 的极简 schema（体积小、可精确计费、与模型无关）：

```jsonc
{
  "baseTokens": 2500,               // 系统提示 + 工具 schema 的固定基线
  "rates": [3.0, 0.3, 15.0],        // [uncached_in, cached_in, out] / 1M（可选，矩阵覆盖）
  "window": 128000,                  // 可用窗口
  "steps": [
    {
      "kind": "user" | "work",
      "tokens": 631,                 // 该步新增上下文 token（进入 hot view）
      "outputTokens": 27,            // 该步模型输出 token（计费）
      "reuseDists": [1, 5],          // 可选：该块在后续第 N 步被重读（估 q / tau）
      "archiveRead": false           // 可选：是否发生归档回读
    }
  ]
}
```

- 由 harness 依 `steps` 逐步合成 `CompactionState.blocks`（`Raw`/`Compressed`），维护 hot 视图大小与累计计费，替代真实 messages。
- 真实会话子集（脱敏）只用于**质量回归**，非主指标来源。

---

## 5. ReplayHarness 架构

```
fixtures/*.json ──► StepSynthesizer ──► CompactionState/blocks + hot_tokens 序列
                                         │
                      对每个 step 组织 CompactionCall（借用现有类型）:
                      messages/history/seqs/view/state/limits/hot_tokens/window/context_limit/version/estimator
                                         │
              ┌──────────────────────────┴───────────────────────────┐
        engine = builtin                                       engine = economic
   (build_compaction_engine)                              (EconomicPolicy::from_config)
              └──────────────► 同一 call 序列执行 ◄─────────────────┘
                                         │
                              每步：决策结果 + 计费
                                         │
                                 EvalReport（JSON/快照）
```

要点：
- **直接复用 `CompactionEngine` trait**（`compact_if_needed`）驱动：harness 只负责构造 `CompactionCall` 与累计计费，不复制决策逻辑，保证与生产一致。
- 计费独立实现（`stepBillUsd` 等价）：`cost = (uncached·r_in·cw + cached·r_cached + out·r_out)/1e6`，**含 pricing-cliff 跨档 2×**；缓存命中比例由「上一步已见前缀 vs 新增」近似，必要时接入 `token_tracker` 的真实 cache_read/write 采样。
- 每次决策后追加 `EconomicAssessment` 审计字段，写入报告。
- 可选：`ingest` 卸载评判复用 `IngestEconomics::should_offload`，对超大 `work` step 计入「卸载/保留」差异。

---

## 6. 指标定义

| 类别 | 指标 | 含义 |
|---|---|---|
| 成本 | `total_cost_usd` | 精确计费总额（核心目标，economic 应 ≤ builtin） |
| 成本 | `peak_input` / `avg_input` | 峰值/平均输入规模 |
| 行为 | `compactions`（local/native/forced） | 压缩次数分解 |
| 行为 | `holds`（economic 主动放弃次数） | 经济门控拦截次数 |
| 缓存 | `cache_hit_rate` | cached / total input |
| 质量代理 | `protected_tail_intact` | 受保护最近工作是否被保留（true/false） |
| 质量代理 | `blocked_early_compactions` | 被经济门控避免的过早压缩数 |
| 质量（真实轨迹子集） | `task_success_proxy` | 工具成功率 / 测试通过 / golden 片段匹配 |

---

## 7. 冻结基线与门禁

- **基线两类**：`builtin` 基线、`economic`（默认参数）基线，各存 `insta` 快照（含 `model/pricing/date` metadata）。
- **快照内容**：上述指标的确定性序列（每 step 的 `hot_tokens/decision/cost`）摘要。
- **AB 断言（建议阈值，可配置）**：
  - `economic.total_cost <= builtin.total_cost * (1 - min_saving)`（如 `min_saving = 0.05`）；
  - `task_success_proxy >= baseline - ε`；
  - `forced_compactions` 不增加（爆窗兜底不应被经济门控影响）；
  - 无 panic / 无非预期 `Replace`（`capabilities.destructive_replace = false`）。
- **更新流程**：`INSTA_UPDATE=always` 生成；基线变更须在 PR 说明「为何变」（价格/模型/算法），禁止静默漂移。

---

## 8. 参数矩阵

- **价位**（`RATE_CARDS`）：`standard / discount / deepseek / anthropic(cw=1.25) / flat`；
- **窗口**：128K / 272K / 1M；
- **轨迹**：`conversation / coding / mixed / long-single / tool-storm`。

断言 economic 的**方向性自适应**：高价或跨 cliff 时更积极压缩、`flat` 价或重读概率高时更保守；不追求单点最优。

---

## 9. shadow 采集与校准

生产灰度先用 `economic` 的 **shadow 模式**（实际仍执行 `builtin`，只记录 economic 决策与估算收益），采集「决策差异 / 预期降幅 / 误判样本」，用于标定 `tau / summary_ratio / offload_q / lambda / hysteresis` 先验，之后再切换真实引擎。

---

## 10. 目录与命令（遵 AGENTS.md）

```
crates/engine/wf-execution-shared/
  tests/compaction_eval.rs             # ReplayHarness + AB 集成测试
  tests/fixtures/compaction/*.json     # token 级轨迹
  tests/snapshots/*.snap               # insta 冻结基线
  benches/compaction_decision.rs       # criterion: assess/decide 吞吐（防 settlement 回退）
scripts/eval/
  run_baseline.sh                      # 跑回放并生成报告
  update_baseline.sh                   # INSTA_UPDATE=always
  compare.sh                           # builtin vs economic 差异对比
```

- 运行：`cargo test -p wf-execution-shared --test compaction_eval`；
- 更新：`UPDATE_BASELINE=1 cargo test ...`（或 `INSTA_UPDATE=always`）；
- 基准：`cargo bench -p wf-execution-shared compaction_decision`；
- `insta`、`criterion` 均为现有/已用依赖，dev-dependencies 增补即可。

---

## 11. CI 集成

矩阵 `{x86_64, aarch64}`：`fmt` → `clippy --all-targets` → 单元 → `insta --check`（golden）→ `compaction_eval`（AB 基线）→ `cargo bench` 冒烟。
- aarch64 编译在纯编译矩阵完成；运行时冒烟走原生 ARM runner（QEMU 仅用于可执行的纯逻辑测试）。
- 本仓当前无 CI workflow，可先用 `scripts/eval/*.sh` 本地/任意 CI 跑通，再接入。

---

## 12. 质量指标的现实约束

LLM 输出质量难以完全自动化：主指标以**成本/行为代理**为主，质量用「任务完成代理 + 关键片段保留 + 人工抽样 rubric」三者结合；真实轨迹只作抽样回归，避免把评测绑死到特定模型供应商。

---

## 13. 落地阶段（建议）

- **M0**：ReplayHarness 骨架 + 1 个 fixture + 指标计算 + 报告 JSON。
- **M1**：`insta` 冻结 builtin/economic 基线 + AB 断言（先报告后门禁）。
- **M2**：价位 × 窗口 × 轨迹矩阵 + 方向性自适应断言。
- **M3**：shadow 采集校准 + CI 门禁 + criterion 防回退。

---

## 14. 风险

- fixtures 需脱敏、控体积、许可合规；
- 计费的缓存命中近似与真实 `cache_read/write` 存在偏差，需用采样校准；
- 质量代理不等价于真实质量，需抽样兜底；
- 价格/模型变更要与基线 metadata 绑定，避免基线失真；
- economic 为可选功能、默认关闭，评测失败不应影响 builtin 主路径。
