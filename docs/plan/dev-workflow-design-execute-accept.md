# 设计—执行—验收工作流设计文档

> 状态：**设计方案（不实现）**。描述如何在当前项目中实现一条「设计方案 → 执行修改 → 验收代码」的自动化开发工作流，覆盖任务完成情况与方向审查、编译检查、lint 检查等验收手段。
> 关联模块：`wf-workflow`（图编排）、`wf-agent`（agent 循环）、`wf-execution-shared`（单次 LLM 调用、交互会话）、`wf-tools`（工具执行）、`wf-api`/`wf-server`（对外暴露）、`apps/web-app`（前端页面）。

---

## 1. 背景与目标

仓库中已经具备两条正交的执行骨架：

- **wf-workflow**：基于有向图的任务编排，节点（Script / Agent 等）按边驱动，带检查点、错误分支、暂停恢复、执行预算等基础设施；
- **wf-agent**：自主 agent 循环（请求构建 → 工具路由 → 压缩 → 决策策略 → 子代理），适合开放式修改任务。

目标：把两者组合为一条「开发工作流」——用户给一个改动需求，系统先产出**设计方案**（写入 `docs/plan/`），再由 agent 循环**执行修改**，最后进入**验收阶段**：既做机械门禁（编译、lint），也用独立的审查循环做任务完成情况与方向审查；验收不过则带结论回到执行阶段，形成有界迭代。

**非目标**：不做通用 CI 替代品；不改动现有压缩、检查点等子系统的行为；不追求一次运行即完成大型重构。

---

## 2. 总体结构

工作流图为三个主节点加一个验收汇聚点，错误分支显式建模：

```
[Design] ──▶ [用户确认(可选门)] ──▶ [Execute] ──▶ [Accept]
     ▲                                                        │
     └──────── 方向偏差(重定设计) ───────────────────────────┤
                              ▲                               │
                    验收未通过(带审查结论回执行，有界重试)      │
                                                              ▼
                                                        [Done/Report]
```

- **Design 节点**：单 agent 循环。输入为用户需求 + 相关代码检索结果，产出设计方案文档，写入 `docs/plan/<slug>.md`。方案遵循仓库既有 plan 文档惯例：状态标注「设计方案」、背景/目标、总体结构、验收标准清单（可勾选）、非目标；只写自然语言，不嵌完整代码。
- **Execute 节点**：标准 agent 循环，工具面限定为文件读写、补丁、进程执行。输入包含设计方案全文与当前验收反馈（重试时）。
- **Accept 节点**：两个子阶段，见 §4。
- **错误分支/暂停**：复用 `wf-workflow` 现有 `error_branch` / `policy_pause` / `input_gate` 能力——设计方案默认可选地停在「用户确认门」，由前端交互确认后继续。

---

## 3. 状态与产物约定

工作流运行期间产生三类持久产物，全部落盘、进入检查点：

1. **设计方案**：`docs/plan/<slug>.md`，是验收的**对照基准**。文档内含「验收标准」小节，逐条编号（AC-1、AC-2…），后续审查按条核对。
2. **验收报告**：每次验收运行输出结构化报告（JSON + 渲染视图），字段包括：各门禁结果（pass/fail + 输出摘要）、方向审查逐条结论（对齐 / 偏差 / 未覆盖）、是否建议返工、返工指令。
3. **迭代状态**：重试计数、当前反馈内容，随工作流状态持久化，恢复后不丢失迭代上下文。

重试预算：验收 → 执行的回环默认上限 3 次，超限后暂停并请求用户介入（复用执行预算机制），避免无限循环烧 token。

---

## 4. 验收阶段设计

验收分两个子阶段，顺序执行，先机械后语义：

### 4.1 机械门禁（确定性命令）

按仓库 `AGENTS.md` 约定选取，全部通过受沙箱管控的进程执行工具运行，超时与输出截断由工作流节点配置：

| 门禁 | 命令 | 说明 |
|---|---|---|
| 编译检查 | `cargo clippy --all-targets --all-features` | 全仓编译 + clippy，失败即阻断 |
| 格式检查 | `cargo fmt --check` | 只报告不自动改 |
| 前端约定 | `npm run lint:ui` | 涉及 `apps/web-app` 改动时执行 |
| i18n 覆盖 | `npm run lint:i18n` | 同上 |
| 部署模板漂移 | `bash scripts/sync-deploy.sh --check` | 改动配置模板时执行 |

门禁集合按**改动面动态裁剪**：Execute 阶段结束后从 diff 路径推断需要哪些门禁（例如未触碰 `apps/web-app` 则跳过前端两项）。每个门禁的判定标准只有一条：退出码为 0。输出原文（含错误行）直接进入语义审查的上下文，供其判断失败与本次改动是否相关。

### 4.2 语义审查（独立 agent 循环）

使用**独立的审查循环**（子代理，`wf-agent` 的 subagent 能力），与执行循环上下文隔离，避免自评偏置。审查输入：设计方案文档 + 实际 diff（`git diff` 采集）+ 机械门禁结果。审查任务分三问：

1. **完成情况**：验收标准逐条核对——每条 AC 标注「已实现 / 部分实现 / 未实现 / 偏离方案」，并引用 diff 中的具体位置作为证据；
2. **方向审查**：改动是否偏离设计方案的范围与非目标约定，是否引入方案未要求的额外重构或能力削减；
3. **质量问题**：对照仓库编码标准（禁 unwrap、最小化 dyn、时间单位后缀、注释语言约定等）抽查显见违规。

审查输出为结构化结论：`{verdict: pass | rework | redesign, findings: [...], rework_instructions: ...}`。

- `pass`：进入 Done；
- `rework`：带着 `rework_instructions` 回到 Execute 节点；
- `redesign`：发现方向性错误，回到 Design 节点并重置方案（消耗一次重试预算）。

---

## 5. 模块划分

参照现存内置工作流（prebuilt）的成熟分层：引擎层只产出**图结构**（`wf-workflow/src/prebuilt.rs` 用 `START` / `AGENT_LOOP` / `USER_INTERACTION` / `END` 等现有节点类型拼装，不新增引擎原语），应用层负责**装配与语义**（`wf-api/src/workflow/assembly.rs` 以 `AssemblyFlavor` 选择预置图、经 builder/validation 落成可执行定义）。本工作流沿用同一条路径，只在两侧各加一个薄模块。

### 5.1 wf-workflow：图模板（结构层）

归入**既有 prebuilt 体系**而非另起平行模块——本工作流与 `prebuilt_agent_graph` / `prebuilt_agent_with_review_graph` 同类（用现有节点类型拼装、不新增引擎原语），应随 prebuilt 统一导出（`lib.rs` 的 `pub use prebuilt::{…}` 加一行），保持「所有预置图在一处可发现」的惯例。落点两选一：

- 初期函数体不大：直接在 `prebuilt.rs` 内新增 `prebuilt_dev_workflow_graph() -> WorkflowGraphStructure`；
- 函数体增长后（dev 图节点多、回环条件复杂）：下沉为 prebuilt 的子模块，`prebuilt.rs` 声明 `mod dev_workflow;`，文件放 `prebuilt/dev_workflow.rs`（遵循无 `mod.rs` 约定），`lib.rs` 导出面不变。

图内容：

- 节点全部复用现有类型：`AGENT_LOOP`（design、execute 各一个，不同 `agent_loop_id`）、`USER_INTERACTION`（设计方案确认门，与 `prebuilt_agent_with_review_graph` 的 review 节点同构）、`SCRIPT`（机械门禁与 diff 采集）、`START`/`END`。
- 回环（rework / redesign）用 `EdgeType::Conditional` 边 + condition 表达，错误分支用 `error_route`，不引入新边类型。
- 模块内 `#[cfg(test)]` 断言图通过 `GraphValidator::validate` 且节点类型符合预期——与现有 prebuilt 测试同款。

该层**不知道**设计方案文档路径、验收命令等语义，只保证图拓扑合法。仅当未来出现多种非 agent 类预置编排、prebuilt 不再是唯一模板来源时，才值得拆出与 prebuilt 平行的模块。

### 5.2 wf-api：装配与验收语义（应用层）

在 `wf-api/src/workflow/` 下新增两个子模块：

- `dev_workflow_assembly.rs`：注册新的 `AssemblyFlavor::DevWorkflow`，把图模板与节点配置绑定——给 design/execute 的 AGENT_LOOP 注入各自的系统提示与工具面限制，给 SCRIPT 节点注入 §4.1 的门禁命令表（含按改动面裁剪逻辑），复用 `execution_builder` / `definition.rs` 既有流程落成执行定义。
- `acceptance.rs`：验收产物语义——验收报告的 serde schema（门禁结果、逐条 AC 结论、verdict）、`git diff` 采集、审查请求构建（审查是单轮任务，经 `wf-execution-shared` 的单次 LLM 调用实现，不升级为完整循环）、verdict 到回环边的映射（`pass` → END，`rework` → execute，`redesign` → design）。

复用而非改动：`approval.rs`（工具审批）、`iteration.rs`（重试预算落点）、`durable.rs` / `execution_state`（状态与恢复，满足 AC-5）、`summary.rs`（进度事件）。

### 5.3 其余层的接入点（只加胶水，不加逻辑）

- **wf-execution-shared**：仅暴露验收审查所需的单次调用入口与报告 schema 类型；无状态、无 IO。
- **wf-tools**：零改动。门禁命令走现有进程执行/沙箱通道，仅需在沙箱策略层确认 cargo/npm 的读写面（配置项，不是代码）。
- **wf-server / wf-runtime**：新增两条路由（启动开发工作流、查询验收报告），转发到 wf-api；验收报告作为工作流事件随现有流式通道推送。
- **apps/web-app**：进度页消费现有事件流与报告接口；三阶段状态条、方案/报告只读视图、确认门按钮均复用共享 UI 原子。

### 5.4 依赖方向与边界

```
web-app ─▶ wf-server ─▶ wf-api(workflow/{dev_workflow_assembly, acceptance})
                             │  装配
                             ▼
                        wf-workflow(prebuilt/dev_workflow)  ←─ 只依赖节点类型与图校验
                             ▼
                  wf-agent / wf-execution-shared / wf-tools（引擎侧零改动）
```

关键边界：`wf-workflow` 与 `wf-api` 之间只传 `WorkflowGraphStructure` + JSON 配置，验收语义（AC 条目、verdict、命令表）完全留在 wf-api 层——这样图模板可独立演进或被用户手改编排替代，与 prebuilt「可分解为普通图、独立演化」的既有承诺一致。

---

## 6. 验收标准（本设计自身的 AC）

- AC-1：工作流图可在不改动 `wf-workflow`/`wf-agent` 引擎内核的前提下，用现有节点类型组装完成。
- AC-2：设计方案落盘 `docs/plan/<slug>.md`，验收阶段以其为对照基准逐条核对。
- AC-3：机械门禁按改动面裁剪，判定仅依据退出码，输出全文进入审查上下文。
- AC-4：语义审查为独立上下文，输出结构化 verdict，rework/redesign 回环有预算上限并在超限时暂停。
- AC-5：全程状态进入检查点，进程重启后可从任一阶段恢复。

---

## 7. 风险与开放问题

- **审查质量**：单轮审查可能漏检；先以「报告 + 人工复核」形态灰度，稳定后再让 verdict 驱动自动回环。
- **沙箱面**：cargo 构建需要较大文件读写面，需与 `wf-sandbox` 现有策略对齐，必要时为本工作流定义专用 profile。
- **成本**：每个回环都含一次执行循环 + 一次审查调用；重试预算与门禁裁剪是首要的成本闸门。
- **命名冲突**：`wf-agent`/`wf-workflow` 内部已有 `error_analysis` 等同名概念，新增编排层的类型命名需加 `DevWorkflow`/`Acceptance` 前缀避免混淆。
