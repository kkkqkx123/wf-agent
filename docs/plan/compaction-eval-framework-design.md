# 上下文压缩经济引擎 —— 评测框架设计文档

> 状态：**已实现（M0–M3）**。本框架借鉴 penro-loop 的评测方法论（离线回放、精确计费、多价位矩阵、冻结基线），落点是 `wf-execution-shared` 的回放集成测试。M3 完成了门控计价修正、cliff 提前触发、shadow 双跑与 ingest 独立评测；实测发现见 §7。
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
4. **门控按计划实测计价**（M3 修正）：引擎先建计划再计价——净释放 = 覆盖与 drops 之和减去按条目预估的 replacement summaries（append 用校准 ratio 钳 [300,1800]、再压缩用 0.35 钳 [400,4500]）；重写后缀 = 首个被删消息之后保留内容之和。旧口径用 planner 的毛 `freed_tokens` 且 suffix 取 `hot - freed`，单块溢出时系统性低估重写成本。cliff 配置存在时，compact 线之下还可提前评估（hot 进入 cliff 守卫带且计划落地于 cliff 之下、盈利性成立才触发），sliver 回收仍被盈利性挡住。
4. **计费**：每步按 hot 全量输入计费，缓存部分取 `min(prevPrefix, hot)`；压缩轮额外计一次调用，输出为合成 summaries 总量 + 200。压缩后 `prevPrefix` 回退到首个被删消息之前的保留前缀（后缀下轮按未缓存重写）。pricing cliff 存在时整单翻倍，cache-write 倍率只作用于未缓存部分；两者在计费侧（cliff 倍率）与策略侧（`pricing_cliff_tokens` 触发线）是不同概念，不可混用。
5. **宿主安全网**：引擎返回空而 hot 超窗时，记硬墙违规并执行 native 兜底（保留末 4 条消息 + 2000 token summary、重置块表、前缀回退到 base）——生产中对应的 handoff/drop-oldest 在引擎之外，属已知的未建模部分。

与生产路径的已知偏差：harness 用 Full 视图（生产是 Compacted 分段视图）；多 item 同块时聚合成一个 summary（生产链按 item 产出多个 outcome）。这些偏差对两引擎一致，A/B 对比口径不变，但绝对数值不可直接外推为线上账单。

## 6. 指标与不变式

报告字段：calls、compactions（及 aggressive 分解）、veto_holds、native、first_trigger_hot、peak/avg input、total_usd、cliff_triggered、reuse_observations，及三类违规计数。

硬门禁（扫掠与回放共用）：

- **硬墙**：hot 超窗而仍有可回收块时引擎必须产出 plan；plan 后仍超窗且有可回收块同样违规；
- **空计划**：返回的 View 不能 items 与 drops 全空；
- **界内性**：items 不越出 snapshot、块必须存在且活跃；
- **veto-only 语义**（cliff 例外）：未配置 cliff 时 economic 压缩次数 ≤ builtin、首次触发 hot ≥ builtin；compact 线之下的唯一提前触发是 cliff 路径，集成测试 `cliff_early_trigger_recovers_below_cliff` 对其方向与节省额单独设门禁；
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

原因（可由回放复现）：生产分组下历史同步成单个尾部 Raw 块，计划在 compact 线一次释放整块，净回收相对固定成本过大，盈利结论本身成立——否决路径在真实轨迹上不可达（手构多块状态下可达，相应测试已锁定）。M3 已修正门控计价（§5.4：净释放、实测重写后缀）并新增 cliff 提前路径，五条夹具的结果不变（夹具回放未配置 cliff、且释放量足够大）；但在 cliff 远低于 compact 线的配置下（512K 窗口、200K cliff），economic 首次触发从 builtin 的 360,450 提前到 202,050，USD 从 71.98 降至 35.53。结论：**economic 相对 builtin 的“省钱”增量只出现在 cliff 提前恢复这一构型上，任何全局节省比例门禁（如 5%）都会误报**；A/B 门禁继续只设结构性质与 veto-only 语义（cliff 例外除外），成本数字只报告，cliff 构型单独设方向门禁。

## 8. 参数矩阵

- **价位卡**：`standard [10,1,50]`、`discount [2,0.1,10]`、`deepseek [0.15,0.003,0.6]`、`anthropic [3,0.3,15] cw=1.25`、`flat [1,1,1]`（`tenXCheaper` 的角色由层 A 均匀缩放不变性单测覆盖）。注意：起作用的是价位**比值**，不是水平高低——cached 相对越便宜，固定成本（以 cached-eq 计）越高、门控越保守。
- **窗口**：64K / 112K / 128K / 240K / 256K（小窗口是硬墙类缺陷的栖息地，不可只测大窗口）。
- **轨迹**：§4 的五条真实夹具 + 五种生成模式。
- 每行须带路径行使守卫（§2.6）。

## 9. shadow 与校准（双跑已实现，校准通道部分具备）

shadow 以包装器形式实现（`compaction/shadow.rs`）：`ShadowEngine` 执行 primary 并在同一 `CompactionCall` 上跑 shadow 引擎，只通过 recorder 报告分歧（outcome 种类、freed 对比、divergent 标志），返回 primary 结果不变；manual/region 入口直通不双跑。注册表接线：`engine_config` 含 `shadow: "<name>"` 时自动包装（shadow 配置为去掉 `shadow` 键的同一配置；自指或不可解析时回退裸 primary），默认 recorder 写入 tracing。用它测分歧率与分歧样本；反事实节省额不可读（候选策略上线后轨迹会分叉）。

校准通道仍只有一半：审计出口已齐（`take_last_assessment()` + shadow 分歧记录），但 tau/offload_q 仍是静态先验、无在线更新。是否移植 penro 式有状态估计器是独立决策；在那之前校准范围限于 `derive_estimates` 已能吸收的量（summary ratio、compact_out、hysteresis 比例），shadow 指标在生产侧的聚合出口（metrics 而非 tracing）也属后续。

## 10. ingest 评测（独立，已落地）

工具输出卸载不混进 compaction 回放，已由 `tests/ingest_eval.rs` 独立覆盖：默认阈值表征（2000-token 尺寸下限即绑定约束）、去掉下限后的精确阈值（684）、对 reread 概率/preview/carry_factor 的单调性、文本蒸馏接线，以及显式成本模型下的确定性模拟（600 个输出、按先验概率重读、horizon = carry_factor）。实测排序：never (8.94M) >> policy (1.79M) > always (1.22M)——policy 在 650–2000 区间保留全文而该区间卸载已更便宜，尺寸下限是主要保守来源；门禁按该实测排序与量级钉住，而非假装逐尺寸最优。penro 的精确阈值公式与 Beta-Binomial 自适应是后续改进参考，现实现仍只有静态阈值。`offload_q` 与 compaction 共用配置键，矩阵中继续隔离。

## 11. 目录、命令与 CI

```text
crates/engine/wf-execution-shared/
  src/compaction/shadow.rs                 # shadow 双跑包装器
  tests/compaction_eval.rs                 # 三层中的 B/C 与手构状态用例
  tests/ingest_eval.rs                     # ingest 阈值表征 + 成本模拟
  tests/fixtures/compaction/*.json         # penro 3 + pi 2 条真实轨迹
  tests/snapshots/compaction_eval__*.snap  # builtin 冻结基线（每夹具一条）
  benches/compaction_decision.rs           # build_plan 结算吞吐防回退
scripts/eval/
  run_baseline.sh                          # 全量回放评测
  update_baseline.sh                       # INSTA_UPDATE=always 重建冻结基线（须在 PR 说明漂移原因）
  compare.sh                               # builtin vs economic 对照表（--nocapture）
  extract_pi_fixtures.py                   # 从 pi 会话日志提取 token 级夹具
```

编译与测试在 devs 服务器执行（`docs/dev/devs同步与远程编译指南.md`）：同步后远端运行 `cargo test -p wf-execution-shared --test compaction_eval --test ingest_eval -j4` 与 `--lib compaction`、`cargo bench --no-run`。注意整包同步保留文件旧 mtime 时，共享 `CARGO_TARGET_DIR` 的缓存可能不失效，出现莫名其妙的旧产物错误时先 `touch` 相关源文件或清理该包缓存。本仓尚无 CI workflow，先以 `scripts/eval/*.sh` 在任意 CI/服务器上跑通，再谈接入门禁。

## 12. 落地进度与后续

- **M0（已完成）**：ReplayHarness 骨架、离线宿主写回、计费模型、报告 JSON。
- **M1（已完成）**：builtin 五夹具冻结基线、A/B 结构门禁、层 A 不变性单测、路径行使守卫。
- **M2（已完成）**：生成模式不变式扫掠、cliff/anthropic/deepseek 卡用例、criterion 防回退。
- **M3（已完成）**：门控按计划实测计价（净释放 + 实测重写后缀）、cliff 提前触发路径及 512K 窗口方向门禁、shadow 双跑包装器与注册表接线、ingest 独立评测。
- **后续**：门控在真实轨迹上仍不否决（§7：释放量足够大时盈利结论成立，这不是口径问题而是计划粒度问题——要产生否决样本须先让计划能选择子集，如 penro 的 done 池）；tau/q 在线估计器是否移植、shadow 指标的生产聚合出口、ingest 自适应阈值，均按 §9/§10 的前置条件独立立项。

## 13. 风险

- 夹具只含计数、由脚本提取，隐私风险低；但 pi 轨迹的宿主（pi）与 wf 的系统提示/工具面不同，只能作外生工作负载，不能作行为真值；
- harness 的离线宿主模型与生产写回有已知偏差（§5），绝对 USD 不可外推线上账单，A/B 相对结论更可靠；
- insta 基线对价格卡与 limits 变更敏感，漂移须按 §11 流程显式审查，禁止静默 `INSTA_UPDATE`；
- economic 为可选功能、默认关闭，评测失败不应影响 builtin 主路径（builtin 基线单独冻结正是为此）；
- 生成模式的分布是建模假设（步长、reuse 频率），层 C 结论只对结构性质成立，不对真实工作负载的成本负责。
