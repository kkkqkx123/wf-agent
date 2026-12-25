# 上下文压缩经济引擎 —— 评测框架设计文档

> 状态：**已实现（M0–M2）**。本框架借鉴 penro-loop 的评测方法论（离线回放、精确计费、多价位矩阵、冻结基线），落点是 `wf-execution-shared` 的回放集成测试。第一轮实测的关键发现见 §7：economic 门控在真实轨迹上目前不触发否决，这是引擎语义问题而非评测问题，评测的作用正是把它测出来。
> 关联：`compaction.engine = "economic"` 为可选引擎，默认 `builtin` 不变；评测只作用于该可选功能。

---

## 1. 背景与目标

penro-loop 的评测基础设施由三件套构成，其价值排序与直觉相反：**合成场景不变式矩阵**（数千组窗口×基线×价位×模式扫掠，检查硬墙、拓扑、候选合法性等结构性质）才是主体，真实轨迹回放与精确计费其次，冻结快照只是把前两者的结论钉住。本框架按同样的优先级移植到 wf-agent：

- 让「压缩是否省钱、是否伤行为、决策是否可解释」可用数据回答；
- 在合并前形成回归门禁，漂移必须显式审查。

**非目标**：不替代单元测试；不做付费在线调用；LLM 输出质量不在本框架内度量（token 级回放没有内容，质量另行抽样）。

## 2. 设计原则

1. **离线可复现**：固定 fixtures + 确定性生成模式，全部离线；同一输入输出确定。真实 provider 的 `cache_read/write` 采样只属于计费对账，绝不进入回放（决策估计不得回流计费）。
2. **外生相同、内生分叉**：A/B 对比时两引擎吃**同一条外生轨迹**（steps、reuse 事件），但状态（blocks、hot、缓存前缀）各自演化——首次决策分歧后 `CompactionCall` 不再相同，这是预期行为而非对比失效。
3. **直接驱动生产 trait**：harness 只合成调用、应用返回的 plan、累计计费，不复制决策逻辑。builtin 与 economic 共用 `build_plan`，这是 wf 相对 penro adapter 子类化方案的现成优势。
4. **计费独立于决策**：本地 estimator 只决定分组与切分，计费按 provider 口径独立计算（§5）。
5. **冻结分级**：行为冻结的参照（builtin）用精确快照；演进中的策略（economic）只设结构门禁与方向性断言，精确数值只作报告。
6. **路径行使守卫**：矩阵的每一行必须断言目标路径真实发生过（如 cliff 触发数 > 0），否则整行可能在默认参数下静默空转。

## 3. 三层评测结构

| 层 | 内容 | 载体 |
|---|---|---|
| A 决策单测 | `assess*` 不变性：均匀价格缩放不变性、边际随可回收量单调、cliff 落点条件、相对价格比值驱动语义 | `compaction/economic.rs` 同文件 `#[cfg(test)]` |
| B 轨迹回放 | 真实轨迹上两引擎独立推进，产出成本/行为指标；builtin 精确快照冻结，economic 结构门禁 | `tests/compaction_eval.rs` + `tests/fixtures/compaction/*.json` + insta 快照 |
| C 不变式扫掠 | 生成模式 × 窗口 × 价位矩阵，逐条断言结构不变式（§6） | `compaction_eval.rs` 的 `invariant_sweep_generated_patterns` |

层 C 的模式（多轮对话、长单会话、工具风暴、突发编码、短任务）与层 B 的真实夹具（§4）互补：真实轨迹测成本与行为，生成模式测短任务零压缩、硬墙等真实数据里不必然出现的性质；另有手构状态用例，专门行使生产分组下不可达的否决/cliff 路径（§7）。

## 4. 夹具来源

统一 schema（与 penro 一致，token 级、与模型无关）：

```jsonc
{
  "baseTokens": 2500,            // 系统提示 + 工具 schema 的固定基线
  "steps": [
    { "kind": "user", "tokens": 631 },
    { "kind": "work", "tokens": 135, "outputTokens": 27,
      "reuseDists": [1, 5], "archiveRead": false }
  ]
}
```

- **penro 三条真实轨迹**（`conversation` / `coding` / `mixed`）：由真实日志提取的 token 计数，含稠密的 `reuseDists`。
- **pi 两条真实轨迹**（`pi-wfagent` / `pi-coding`）：用 `scripts/eval/extract_pi_fixtures.py` 从本机 pi 会话日志（`~/.pi/agent/sessions`）提取——只输出整数计数，不落任何消息内容、路径或会话标识。映射口径：每个模型调用一步（工具结果与本轮输出合并），`outputTokens` 取 pi 记录的 usage.output；`baseTokens` 由首次调用上报的 input 用量减去此前估算 token 数反推并钳制；轨迹在 pi 自身首次 compaction 条目处截断（之后已被 pi 的压缩塑形，不再是干净的外生轨迹）。重新运行脚本会随语料增长选到不同的会话，最终夹具以入库快照为准。
- **生成模式**：LCG 确定性生成的五种模式（§3 层 C），种子与模式名绑定，跨引擎同流。

`reuseDists`/`archiveRead` 字段目前只解析并计数：现引擎是静态先验、无 reuse 事件入口，报告中保留 `reuse_observations` 让该缺口可见，而不是悄悄丢弃。

## 5. ReplayHarness 实现

harness（`tests/compaction_eval.rs`）维护每引擎一条独立轨迹，逐步执行：

1. **合成消息**：每步一条消息，文本为 `'a' × 4·tokens`，harness 用消息级开销为 0 的 estimator，使 estimator 计量与 fixture token 真值同尺（有单测锁定该等式）；`sync_blocks` 按生产路径把消息合成为 Raw blocks（尾部块合并、已压缩块跳过 summary），调用方 `hot_tokens = baseTokens + 视图 token 总和`。
2. **驱动引擎**：构造借用现有类型的 `CompactionCall`（Full 视图、真实 limits、窗口常量），调用 `compact_if_needed`。economic 的单步审计量经 `take_last_assessment()` 读取（引擎新增的一槽位出口，不拓宽 trait）。
3. **离线宿主写回**：items 按 block 分组，块原地转 Compressed（depth>0 累加 repress、达上限转 Sealed，与生产 apply 路径一致）；合并的 extra blocks 与 drops 离开块表；每个被覆盖块合成一个 summary 替代其消息，大小按确定比率（append 0.08 钳 [300,1800]，再压缩 0.35 钳 [400,4500]）。
4. **计费**：每步按 hot 全量输入计费，缓存部分取 `min(prevPrefix, hot)`；压缩轮额外计一次调用，输出为合成 summaries 总量 + 200。压缩后 `prevPrefix` 回退到首个被删消息之前的保留前缀（后缀下轮按未缓存重写）。pricing cliff 存在时整单翻倍，cache-write 倍率只作用于未缓存部分；两者在计费侧（cliff 倍率）与策略侧（`pricing_cliff_tokens` 触发线）是不同概念，不可混用。
5. **宿主安全网**：引擎返回空而 hot 超窗时，记硬墙违规并执行 native 兜底（保留末 4 条消息 + 2000 token summary、重置块表、前缀回退到 base）——生产中对应的 handoff/drop-oldest 在引擎之外，属已知的未建模部分。

与生产路径的已知偏差：harness 用 Full 视图（生产是 Compacted 分段视图）；多 item 同块时聚合成一个 summary（生产链按 item 产出多个 outcome）。这些偏差对两引擎一致，A/B 对比口径不变，但绝对数值不可直接外推为线上账单。

## 6. 指标与不变式

报告字段：calls、compactions（及 aggressive 分解）、veto_holds、native、first_trigger_hot、peak/avg input、total_usd、cliff_triggered、reuse_observations，及三类违规计数。

硬门禁（扫掠与回放共用）：

- **硬墙**：hot 超窗而仍有可回收块时引擎必须产出 plan；plan 后仍超窗且有可回收块同样违规；
- **空计划**：返回的 View 不能 items 与 drops 全空；
- **界内性**：items 不越出 snapshot、块必须存在且活跃；
- **veto-only 语义**：economic 压缩次数 ≤ builtin、首次触发 hot ≥ builtin（economic 在现实现中只能否决、不能提前触发）；
- **短任务零压缩**：短模式两引擎皆不得触发。

`protected_recent_covers`（计划覆盖最近受保护尾部的次数）只报告不设门禁：生产中受保护尾部在投影层定义，plan 层无对应字段，须先统一定义再升级。

## 7. 第一轮实测与关键发现

在 devs 服务器上运行（§9），五条真实轨迹（standard 卡，mixed 为 discount）的结果：economic 与 builtin **完全一致**（compactions、峰值、USD 全等，veto_holds = 0），deepseek 卡下同样为 0 次否决：

| 轨迹 | 窗口 | calls | builtin 压缩 | USD | peak |
|---|---|---|---|---|---|
| conversation | 112K | 213 | 6 | 22.40 | 83,480 |
| coding | 240K | 636 | 11 | 98.57 | 182,746 |
| mixed | 240K | 151 | 4 | 4.26 | 176,753 |
| pi-wfagent | 240K | 219 | 1 | 25.35 | 168,295 |
| pi-coding | 240K | 412 | 2 | 55.83 | 168,605 |

原因（可由回放复现）：生产分组下历史同步成单个尾部 Raw 块，计划一次释放整块，门控看到的 suffix 仅剩 base，`benefit ≥ cost` 几乎必然成立——否决与 cliff 触发路径在真实轨迹上不可达（手构多块状态下可达，相应测试已锁定）。这意味着：**economic 相对 builtin 的“省钱”主张在当前引擎语义下无增量，任何全局节省比例门禁（如 5%）都将误报**。门控若要生效，须先在引擎侧解决释放量口径（按计划实际净释放而非整块毛大小、summary 输出进收益项等），那是独立的引擎改进任务；评测框架在改进前后都应保持同一把尺。在此之前，A/B 门禁只设结构性质与 veto-only 语义，成本数字只报告。

## 8. 参数矩阵

- **价位卡**：`standard [10,1,50]`、`discount [2,0.1,10]`、`deepseek [0.15,0.003,0.6]`、`anthropic [3,0.3,15] cw=1.25`、`flat [1,1,1]`（`tenXCheaper` 的角色由层 A 均匀缩放不变性单测覆盖）。注意：起作用的是价位**比值**，不是水平高低——cached 相对越便宜，固定成本（以 cached-eq 计）越高、门控越保守。
- **窗口**：64K / 112K / 128K / 240K / 256K（小窗口是硬墙类缺陷的栖息地，不可只测大窗口）。
- **轨迹**：§4 的五条真实夹具 + 五种生成模式。
- 每行须带路径行使守卫（§2.6）。

## 9. shadow 与校准（暂缓，含前置条件）

生产 shadow 需要宿主侧双跑，但现有契约规定一个 execution 绑定并冻结单一引擎；且 shadow 的反事实收益有偏（策略真上线后状态轨迹会分叉），它能测的只有分歧率。校准通道目前也只有一半：`take_last_assessment()` 已提供审计出口，但 tau/offload_q 仍是静态先验、无在线更新。**顺序应为**：先决定是否移植 penro 式有状态估计器（或明确放弃 tau/q 校准），再谈 shadow；校准范围至少应覆盖 `derive_estimates` 已能吸收的量（summary ratio、compact_out、hysteresis 比例）。

## 10. ingest 评测（独立）

工具输出卸载不要混进 compaction 回放：其输入是工具输出大小与重读分布，与轨迹 schema 不同；且 `offload_q` 与 compaction 共用配置键，矩阵中必须隔离。penro 的精确阈值公式与 Beta-Binomial 自适应 q 是参考，wf 现实现只有静态阈值，列为后续独立任务。

## 11. 目录、命令与 CI

```text
crates/engine/wf-execution-shared/
  tests/compaction_eval.rs                 # 三层中的 B/C 与手构状态用例
  tests/fixtures/compaction/*.json         # penro 3 + pi 2 条真实轨迹
  tests/snapshots/compaction_eval__*.snap  # builtin 冻结基线（每夹具一条）
  benches/compaction_decision.rs           # build_plan 结算吞吐防回退
scripts/eval/
  run_baseline.sh                          # 全量回放评测
  update_baseline.sh                       # INSTA_UPDATE=always 重建冻结基线（须在 PR 说明漂移原因）
  compare.sh                               # builtin vs economic 对照表（--nocapture）
  extract_pi_fixtures.py                   # 从 pi 会话日志提取 token 级夹具
```

编译与测试在 devs 服务器执行（`docs/dev/devs同步与远程编译指南.md`）：同步后远端运行 `cargo test -p wf-execution-shared --test compaction_eval -j4` 与 `--lib compaction`、`cargo bench --no-run`。注意整包同步保留文件旧 mtime 时，共享 `CARGO_TARGET_DIR` 的缓存可能不失效，出现莫名其妙的旧产物错误时先 `touch` 相关源文件或清理该包缓存。本仓尚无 CI workflow，先以 `scripts/eval/*.sh` 在任意 CI/服务器上跑通，再谈接入门禁。

## 12. 落地进度与后续

- **M0（已完成）**：ReplayHarness 骨架、离线宿主写回、计费模型、报告 JSON。
- **M1（已完成）**：builtin 五夹具冻结基线、A/B 结构门禁、层 A 不变性单测、路径行使守卫。
- **M2（已完成）**：生成模式不变式扫掠、cliff/anthropic/deepseek 卡用例、criterion 防回退。
- **后续（以 §7 发现为前提）**：先修引擎释放量口径使门控在真实轨迹上真实工作，再对 economic 增设逐轨成本方向门禁；shadow 校准与 ingest 评测按 §9/§10 独立推进。

## 13. 风险

- 夹具只含计数、由脚本提取，隐私风险低；但 pi 轨迹的宿主（pi）与 wf 的系统提示/工具面不同，只能作外生工作负载，不能作行为真值；
- harness 的离线宿主模型与生产写回有已知偏差（§5），绝对 USD 不可外推线上账单，A/B 相对结论更可靠；
- insta 基线对价格卡与 limits 变更敏感，漂移须按 §11 流程显式审查，禁止静默 `INSTA_UPDATE`；
- economic 为可选功能、默认关闭，评测失败不应影响 builtin 主路径（builtin 基线单独冻结正是为此）；
- 生成模式的分布是建模假设（步长、reuse 频率），层 C 结论只对结构性质成立，不对真实工作负载的成本负责。
