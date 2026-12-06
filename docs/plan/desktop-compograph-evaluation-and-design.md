# 桌面应用图可视化选型评估：compograph 满足度与补齐设计

> 性质：跨仓库选型评估 + 集成设计方案（规划文档，不贴完整代码）  
> 评估对象：`compograph`（`https://github.com/kkkqkx123/compograph`，HEAD `6dab7c5`）  
> 需求方：本仓库 `wf-agent`（HEAD `34d0a80b`）的**桌面应用**  
> 对照基线：`apps/web-app/src/lib/graph/*`（SvelteKit 前端图编辑器）+ `docs/analysis/n8n-workflow-visualization.md`  
> 事实口径：所有结论基于两仓库源码静态阅读；行号随提交漂移，以实际源码为准。  
> **路线已定（决策更新）**：桌面应用采用**原生 gpui 路线（路线 B，宿主为 gpui）**；原 Tauri 线索已废弃，`wf-server` 中 `tauri://` CORS 白名单及相关过时注释已删除。本文按已定路线收敛，不再保留路线 A/C 的不确定性。

---

## 1. 结论先行

**compograph 覆盖了 wf-agent 桌面应用图可视化的绝大部分"图形内核"需求（评估时约 70%，第 5.1 节 8 项缺口已在内核补齐后进一步提升），但不能直接充当桌面应用本身，也不能开箱即用地满足工作流编辑器的全部业务语义。**

三点核心判断：

1. **内核能力高度契合**：compograph 的图模型（petgraph `StableGraph` + 属性表）、布局引擎（9+ 布局）、渲染（形状/箭头/边/标签/样式/LOD）、交互（平移缩放/拖拽/框选/拾取）、图算法（40+）、宿主适配层（gpui/egui/cpui）都是 wf-agent 图编辑器所需的底座，且质量与完整度较高。**这些能力若自研，成本高、收益低。**
2. **路线已定为原生 gpui**：桌面应用确定采用 gpui 原生 GUI（路线 B），与 compograph 的 `host-gpui` 适配器天然对齐——compograph 的 gpui-pre pin（`=0.3.14`）与 gpui-kit 同源，图画布可作为 gpui Element 直接嵌入桌面窗口。原仓库中的 Tauri 线索（`wf-server` 的 `tauri://` CORS 白名单等）已作为过时实现删除。
3. **业务语义必须自建**：compograph 明确定位为通用图库，把"编辑器 UI、业务校验、执行态投影、领域面板、撤销业务规则"全部划归调用方（见其 `docs/dev/graph-library-consumption-design.md` §5/§7）。Workflow/Agent-Decision/Execution 三种图视图、节点类型形状映射、条件边/错误边、执行态着色与脉冲、端口连线校验、分组视图等，都需要 wf-agent 应用层补齐。

**建议**：gpui 路线已定，按本文第 6 节的集成方案落地。compograph 作为图可视化底座引入，采用其 `host-gpui` 适配器；第 5.1 节的通用能力缺口已在内核补齐，桌面侧按第 5.2 节做领域/壳适配。

---

## 2. 桌面应用的技术路线（已定：原生 gpui）

### 2.1 决策结论

**桌面应用采用原生 gpui（路线 B，宿主为 gpui-pre），不采用 Tauri/WebView。** 这一选择使 compograph 的 `host-gpui` 适配器可直接复用，图画布作为 gpui Element 嵌入桌面窗口，与其 `gpui-pre =0.3.14` pin 同源，避免两套 GUI 栈并存。

### 2.2 历史线索的处置

| 历史证据                                               | 位置                                       | 处置                                 |
| -------------------------------------------------- | ---------------------------------------- | ---------------------------------- |
| `wf-client` "shared by CLI and desktop" 的 HTTP 客户端 | `crates/app/wf-client/Cargo.toml`        | 保留：原生桌面仍可经 HTTP/SSE 消费 `wf-server` |
| `wf-server` CORS 白名单含 `tauri://localhost` 等        | `crates/app/wf-server/src/middleware.rs` | **已删除**：Tauri 过时实现，连同过时注释一并清理      |
| `AGENTS.md`：`app/desktop/` 作为 `app/cli/` 的 peer 预留 | `AGENTS.md:60`                           | 保留：桌面是独立 app 层 crate，gpui 宿主落点     |
| 参考文档中的 Tauri 桌面壳描述                                 | `docs/ref/frontend/live-agent/`          | 保留：第三方产品参考材料，不代表本项目路线              |

### 2.3 为何是 compograph 的用武之地

原生 gpui 路线下，compograph 的图画布是 gpui Element，可直接挂进 `app/desktop/` 的窗口与面板；其 gpui-pre pin 与桌面应用必须同源（同精确版本），因此引入 compograph 等于同时获得一套经过验证的 gpui 图画布实现。桌面壳只需自管窗口、主题、面板与业务（见第 5.2 节）。

---

## 3. 需求基线：wf-agent 桌面应用的图编辑器要什么（对照 Web 前端）

来源：`apps/web-app/src/lib/graph/` 全套模块、`docs/analysis/n8n-workflow-visualization.md`、`docs/design-tokens.md`。

### 3.1 三种图视图（GraphPreset）

| 视图          | 用途                             | 数据来源            |
| ----------- | ------------------------------ | --------------- |
| `workflow`  | 工作流定义图（静态 DAG + 条件/错误边 + 循环回边） | 工作流定义 TOML/JSON |
| `decision`  | Agent 一次运行的决策轨迹图               | Agent loop 事件流  |
| `execution` | 执行态投影图（运行中/失败/关键路径/慢节点）        | 执行事件 + 快照       |

`display-model.ts` 明确："后端只提供纯拓扑；坐标与视觉编码始终在前端"。桌面应用必须保留这一**领域展示层**。

### 3.2 节点/边视觉语义

- 节点渲染类型（`renderKind`）：`terminal`（START/END 等，椭圆）、`decision`（ROUTE，菱形）、`tool`（LLM/DECISION，workflow 档圆角矩形 / 其他档六边形）、`step`（圆角矩形）。
- 边类型：`DEFAULT` / `CONDITIONAL` / `ERROR`；条件边、错误边、未走的边用**虚线**表达（`isDashedEdge`）。
- 图例（Legend）：形状 + 颜色 + 文案，由同一套展示模型派生。

### 3.3 编辑交互（业务校验密集）

- 连线校验（`canvas-connect.ts::describeConnectRejection`）：只读画布拒绝编辑、禁止自连、分组/隐藏成员不可直连、重复边拒绝、**端口类型校验**（`connectByPort`，输入端口不能起线、输出端口不能接线）、自由环回边合法（受重访预算约束）。
- 编辑存储（`edit-store.svelte.ts`）：整快照 undo/redo，分组拖拽合为一条历史；位置移动可撤销但不脏化草稿；拓扑属性带撤销更新。
- 分组视图（`group-view.ts`）：`groupbox:` 组框、组标题、折叠/展开、隐藏成员。
- 快捷键（`canvas-shortcuts.ts`）、小地图（`canvas-minimap.ts`）、tooltip、过滤/选择 composable。

### 3.4 执行态投影（execution-projection.ts）

`DefinitionExecutionSignals`：`currentNode`、`failedNodes`、`criticalPath`、`slowNodes`、`decisionPoints`、`executedNodes`、`liveStatuses`。投影为节点标记：`tone`、`pulse`（脉冲）、`critical`、`slow`、`heatTier`（热度分层）、`decision`。边着色按状态优先级 `running > pinned > error > success`。执行态高频更新需节流（n8n 用 200ms throttledRef）。

### 3.5 工作台层面（第 2 节 winc 分析）

状态栏、快速打开浮层、命令面板、大纲、标签管理、设置搜索、i18n（中英双语 2171 键）、设计 token（颜色/字号/密度/画布字号/执行色经正规化入口）。这些是**桌面壳与应用层**职责，非图库职责。

### 3.6 稳定性约束（必须保持）

URL 深链、会话级标签恢复、草稿恢复、后端不可达/空状态容忍、i18n 双语文案、未保存草稿不静默丢弃。

---

## 4. compograph 能力盘点与满足度对照

来源：`compograph/docs/architecture/feature-list.md`、`architecture-design.md`、`plan/compograph-host-portable-core-design.md`、`dev/graph-library-consumption-design.md` 及 crate 源码。

### 4.1 compograph 已落地能力（据其文档"P0/P1/P2 全落地，多数 P3 已落地"）

| 层                | 能力                                                                                                                               | 对 wf-agent 的价值                                  |
| ---------------- | -------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------- |
| L1 `cg-graph`    | `StableGraph` 可编辑容器；节点/边属性表 `HashMap<String, DataValue>` + class 表；共享状态 + 变更事件；坐标外挂；只读视图 trait；JSON/DOT 导入导出；批量合并、边重连、撤销栈（快照）    | 直接复用，替换自研图状态                                    |
| L1 算法            | 40+ 算法（Dijkstra/A*/SCC/PageRank/MST/最大流/中心性/聚类/欧拉路/最小割等）                                                                         | 超出需求，可用于"图分析"面板                                 |
| L2 `cg-layout`   | 9+ 布局（force/grid/circle/breadthfirst/concentric/radial/hierarchical/preset/random）；增量布局；后台布局；布局动画与代次守卫                           | 覆盖并超出 Web 端 4 档布局（layered/columns/rows/compact） |
| L3 `cg-render`   | 形状族（方/圆/椭圆/圆角矩形/三角/菱形/五/六/八边形/星形）；箭头族；直线/折线/贝塞尔/自环；节点+边标签（多行/中文换行）；样式属性层（颜色/描边/透明度/渐变/数据映射）；选择器规则；bypass 覆盖；绘制顺序；保留场景；LOD；PNG 导出（含标签） | 覆盖绝大多数节点/边视觉语义                                  |
| L3 `cg-interact` | 平移/缩放（光标锚点）、节点拖拽、点选/多选、框选、高亮、tooltip；`EditAction`（AddNode/Connect/RemoveNodes）+ 连边草稿；复合节点命中                                      | 覆盖基础交互，编辑动作以值对象产出                               |
| 宿主适配             | 框架无关内核（零 UI 框架依赖）+ `host-gpui`/`host-egui`/`host-cpui` 三个适配器；`PaintCommand` 两级绘制管线；`GraphTokens` 主题 token（light/dark）            | 支持原生 GUI 嵌入与主题联动                                |
| 质量               | 内核纯净性 CI 校验、大量 headless 单测、基准                                                                                                    | 可维护性好                                           |

### 4.2 满足度矩阵（需求 → compograph）

| wf-agent 需求                                  | compograph 支持                                              | 判定                           |
| -------------------------------------------- | ---------------------------------------------------------- | ---------------------------- |
| 图容器 + 增删节点/边 + 稳定 id                         | `StableGraph` + 索引外挂 id                                    | ✅ 满足（id 映射由调用方维护）            |
| 9+ 布局 / 分层布局                                 | `cg-layout` 全覆盖                                            | ✅ 满足且超出                      |
| 节点形状族（椭圆/菱形/六边形等）                            | `shapes.rs` 形状族                                            | ✅ 满足                         |
| 边类型实线/虚线、箭头                                  | 样式层 + 箭头族                                                  | ✅ 满足（虚线语义由属性映射）              |
| 节点/边标签、中文换行                                  | `text.rs` + 换行                                             | ✅ 满足                         |
| 平移/缩放/拖拽/框选/拾取/高亮/tooltip                    | `cg-interact`                                              | ✅ 满足                         |
| 选中/高亮覆盖、撤销栈                                  | `BypassStore` + store 快照撤销栈                                | ✅ 满足（撤销业务规则归调用方）             |
| 条件边/错误边语义 + 未走边虚线                            | 需属性 + 查询规则映射                                               | ⚠️ 部分（机制有、语义无）               |
| 三种图视图（workflow/decision/execution）           | 无此概念                                                       | ❌ 需应用层建                      |
| 节点类型→形状/颜色映射（renderKind）                     | 有样式映射，但无领域 kind 映射                                         | ⚠️ 需应用层建                     |
| 端口模型（输入/输出 hotspot、端口类型校验）                   | `cg-interact` 已补 `PortRef`/`PortDirection`，Connect 携带端口    | ✅ 内核已补（§5.1），类型校验归应用层        |
| 连线合法性校验（自连/重复/分组/循环策略）                       | 只产值对象，校验归调用方                                               | ⚠️ 机制契合，规则需写                 |
| 执行态投影（tone/pulse/critical/heatTier/decision） | 已补 `ExecutionOverlay` + 执行态色 token，经 bypass 生效             | ✅ 内核已补抽象（§5.1），投影规则归应用层      |
| 执行态节流（200ms）                                 | 无节流机制                                                      | ⚠️ 需在数据接入层做                  |
| 分组视图（折叠/隐藏成员/组框）                             | 有复合节点（父子/折叠/裁剪命中）                                          | ⚠️ 相近但有语义差异，需验证              |
| 小地图 minimap                                  | 已补框架无关 `cg-render::minimap`                                | ✅ 内核已补（§5.1）                 |
| 网格吸附 snap-to-grid                            | 已补 `InteractPolicy` + `snap_point`（默认关闭）                   | ✅ 内核已补（§5.1）                 |
| 富节点内容（图标/多行状态/副标题/hover 工具栏）                 | 已补 `NodeContent` + `emit_paint_with_content`（opt-in）       | ✅ 内核已补基础（§5.1），hover 工具栏归应用层 |
| JSON/DOT 导入导出                                | 已落地                                                        | ✅ 满足（GraphML 未做，可用）          |
| 设计 token 联动（明暗/密度/画布字号/执行色）                  | `GraphTokens::from_kit/from_cpui/from_egui` + 已补执行态色 token | ✅ 内核齐备，仍需写 `from_wf` 映射      |
| 工作台壳（状态栏/命令面板/i18n/标签/设置搜索）                  | 明确非目标                                                      | ❌ 应用壳职责                      |
| 与 wf-api 数据对接、SSE/WebSocket 执行流              | 非目标                                                        | ❌ 应用壳职责（复用 `wf-client`）      |

### 4.3 明确的不满足 / 非目标（来自 compograph 消费设计 §5/§6）

- 不提供通用组件、编辑器、主题、后端客户端、领域面板、校验回放、多窗口。
- 暂缓：路线 C wgpu 实例化（十万级）、通用扩展机制、GraphML、完整背景图管线。
- 下游自建：视口接线、图编辑界面与业务、语义事件消费、选择器用法、样式用法、动画驱动、导入导出策略。

---

## 5. 需要补充的功能（分归属）

### 5.1 compograph 本体已补（通用能力，避免下游分叉）

这些是"影响视觉一致性或需统一口径"的通用缺口，已在 compograph 内核补齐，避免 wf-agent 侧自造分叉。**以下 8 项分五个阶段落实并通过全量编译/测试（详见本节末的"落实记录"）：**

1. **端口（port/handle）一等模型** ✅：`cg-interact::~edit` 新增 `PortRef{name,direction}`、`PortDirection`，`EditAction::Connect` 与 `ConnectDraft` 携带 `source_port`/`target_port`；提供 `EditAction::connect` / `ConnectDraft::new` / `from_port` / `finish_at` 便捷入口。端口类型校验仍归 wf-agent 应用层（内核只表达"名称+方向"）。
2. **小地图（minimap）** ✅：`cg-render::minimap` 新增 `build_minimap` / `emit_minimap` / `MinimapView` / `MinimapNode`，框架无关，输出 `PaintCommand`，三宿主共用同一口径。
3. **富节点内容容器** ✅：`cg-render::appearance::NodeContent`（icon/subtitle/badge/badge_tone）+ `emit_paint_with_content`，按节点查询内容并发射额外 `PaintCommand::Text`；原 `emit_paint` 保持水平标签行为不变（opt-in）。
4. **执行态叠加层抽象** ✅：`cg-render::overlay` 新增 `ExecutionMark` / `ExecutionOverlay`（按 id 施加 tone/pulse/critical/heat_tier/decision，边按 tone），经 `BypassStore` 生效；`pulse` 等元数据供宿主做动画，内核不内置业务语义。
5. **DataValue 扩展** ✅：`cg-graph::attrs::DataValue` 新增 `Json(serde_json::Value)` 变体及 `as_json` / `from_json` / `from_serializable`；`serde_json` 提升为核心依赖，承载 wf-agent 节点 config 等任意结构化值。
6. **网格吸附策略** ✅：`cg-interact::InteractPolicy` 增 `snap_to_grid` / `grid_size` / `with_grid`；`snap_point` / `drag_position_snapped` 提供落点对齐，默认关闭（保持既有行为）。
7. **边标签沿切向旋转绘制** ✅：`PaintCommand::Text` 新增 `angle` 字段；`PaintedEdgeLabel::rotation` 已接入 `push_label_command`，节点标签传 0.0。宿主当前保持水平绘制以保证可读性，angle 为后续宿主旋转绘制预留。
8. **主题 token 扩展** ✅：`GraphTokens` 增补 `status_success/warning/destructive/running/info` 与 `ExecutionTone` / `status_color()`，light/dark 两套值对齐 `docs/design-tokens.md`；画布字号沿用既有 `label_size` / `edge_label_size` token。

> 边界变化：原第 5.1 项"需 compograph 团队配合"的前提已消除——8 项均已在内核落地，wf-agent 桌面侧只需按第 5.2 节做领域/壳适配。OQ-3（视觉口径分叉风险）已关闭。

#### 落实记录（compograph 侧）

| 阶段       | 内容                                 | 关键落点                                                                | 验证                              |
| -------- | ---------------------------------- | ------------------------------------------------------------------- | ------------------------------- |
| 一 数据契约   | DataValue::Json + GraphTokens 执行态色 | `cg-graph/attrs.rs`、`cg-graph/Cargo.toml`、`cg-render/appearance.rs` | cg-graph 150 测试、全 workspace 通过  |
| 二 编辑模型   | 端口模型                               | `cg-interact/edit.rs`、`lib.rs`                                      | cg-interact 测试通过                |
| 三 交互策略   | 网格吸附                               | `cg-interact/input_machine.rs`、`hits.rs`、`handlers.rs`              | cg-interact 32 测试通过             |
| 四 渲染表现 A | 富节点内容 + 执行态叠加层                     | `cg-render/commands.rs`、`overlay.rs`(新)、`appearance.rs`             | cg-render 测试通过                  |
| 五 渲染表现 B | minimap + 边标签旋转角                   | `cg-render/minimap.rs`(新)、`commands.rs`、三 host `canvas.rs`          | cg-render 148 测试、全 workspace 通过 |

最终验证：`cargo check --workspace` ✅、`cargo test --workspace` ✅（全部 0 失败）、`scripts/check-kernel-purity.sh` ✅（内核仍零 UI 框架依赖）。


### 5.2 wf-agent 桌面应用层需补（domain/壳职责，compograph 非目标）

1. **桌面 app 壳 crate**（`app/desktop/`）：GUI 框架选型（gpui/egui，见 §2）、窗口管理、生命周期、与 `wf-runtime::Runtime`/`ApiContext` 的装配（复用 `wf-client` 或直接进程内调用）。
2. **领域展示层**（移植 `display-model.ts`）：`DisplayNode`/`DisplayEdge` 等价 Rust 类型；`renderKind`/`nodeShape`/`isDashedEdge`/图例；三种 preset；节点 kind→形状/颜色映射。
3. **图状态与 id 映射**：外部稳定 id（字符串）↔ `NodeIndex` 映射；后端拓扑 → `GraphStore` 差异同步（不重建全图）；批量合并写回。
4. **编辑业务规则**：连线校验全套（自连/重复/分组/隐藏成员/端口类型/循环策略）；`EditAction` 消费与写回；撤销业务语义（拖拽合并、草稿 dirty 规则）。
5. **执行态投影模块**（移植 `execution-projection.ts`）：`DefinitionExecutionSignals` → `MarkSet`；边状态优先级；200ms 节流；订阅 wf-server SSE/WebSocket（复用 `wf-client` 的 eventsource-stream）。
6. **分组视图语义**：`groupbox:`/组标题/隐藏成员 ↔ compograph 复合节点的映射与折叠联动。
7. **工作台壳**：状态栏、快速打开浮层、命令面板、大纲、标签管理、设置搜索、快捷键注册表、i18n（中英）、主题/密度 token 映射（`GraphTokens::from_wf`）。
8. **稳定性保持**：URL 深链等价物（视图状态序列化）、标签/草稿恢复、空状态与后端不可达容忍。
9. **测试**：`npm run check:preview` 的 Rust 等价（headless 渲染/拾取单测）、i18n 键一致性、fixtures 预览（可考虑 fixture 驱动图数据）。

### 5.3 可复用现有资产（不必重写）

- `wf-api` 宿主视图（`AgentHost`/`WorkflowHost`/`ChatHost`，见 `docs/plan/api-context-host-evolution.md`）：桌面应用直接消费，无需新造执行装配。
- `wf-client`（progenitor 生成）：HTTP/SSE 客户端。
- `wf-server` 事件流端点、Prometheus、认证中间件。
- `docs/design-tokens.md` 的语义令牌体系：作为 `GraphTokens::from_wf` 的输入。

---

## 6. 集成架构方案（路线 B/C）

```
┌───────────────────────────────────────────────────────────────┐
│  app/desktop（wf-agent 原生桌面壳）                              │
│  ├─ 工作台壳：窗口/布局/状态栏/命令面板/标签/设置/i18n             │
│  ├─ ApiContext / wf-runtime::Runtime 装配（或经 wf-client HTTP）  │
│  └─ 领域层（本方案新增）                                          │
│       ├─ display_model：三 preset + kind→形状/颜色 + 图例          │
│       ├─ graph_sync：后端拓扑↔GraphStore 差异同步 + id 映射         │
│       ├─ edit_rules：连线/删除/分组业务校验 + 撤销语义              │
│       └─ execution_projection：执行信号→MarkSet + 节流             │
├───────────────────────────┬───────────────────────────────────┤
│                           │ 依赖（git 固定 rev + gpui/egui 同基线）│
│       ┌───────────────────▼──────────────────┐                │
│       │ compograph 宿主适配器（host-gpui/egui）│                │
│       │ · GraphHub 订阅 / LayoutDriver        │                │
│       │ · PaintCommand→宿主绘制 / 主题映射      │                │
│       └───────────────────┬──────────────────┘                │
│       ┌───────────────────▼──────────────────┐                │
│       │ compograph 框架无关内核                │                │
│       │ cg-graph / cg-layout / cg-render /     │                │
│       │ cg-interact / cg-geometry / cg-types   │                │
│       └──────────────────────────────────────┘                │
└───────────────────────────────────────────────────────────────┘
```

### 6.1 依赖与版本约定（沿用 compograph 消费设计 §1–§2）

- 以 git 固定 rev 引用 compograph 库 crate，不引演示二进制；升级随其提交同步，不浮动。
- GUI 框架（gpui-pre / egui）与 compograph 同精确 pin（当前 gpui-pre `=0.3.14`、egui `=0.38.0`），避免两套类型不兼容。
- 工具链与 compograph 一致；网络受限环境沿用 crates.io 镜像。
- 图元素标识统一用 compograph 重导出的 `NodeIndex`/`EdgeIndex`，应用侧只维护外部 id ↔ 索引映射。

### 6.2 运行时接线

1. 图状态由 compograph `GraphStore` 持有；桌面壳经 `host-*` 的 `update_graph`/`graph_view` 接线。
2. 后端拓扑先做差异比较，再批量写回 `GraphStore`；布局与重绘由事件链自动跟进。
3. 执行事件经 `wf-client` SSE → `execution_projection` → `MarkSet` → bypass 覆盖，节流后 notify 重绘。
4. 编辑交互只产出 `EditAction`；`edit_rules` 校验后写回 `GraphStore`，撤销栈放应用层。
5. 主题从 wf-agent token 映射为 `GraphTokens`（`from_wf`），随明暗/密度变化刷新。
6. 三种 preset 共用一份领域展示层，切换视图时重建投影而非重建图容器。

### 6.3 数据流示意

```
wf-server / wf-api ──拓扑/SSE──▶ graph_sync / execution_projection
                                   │ 差异写回       │ MarkSet
                                   ▼               ▼
                            GraphStore ──事件──▶ LayoutDriver ──坐标──▶ PaintCommand
                                   ▲                                      │
                                   │ EditAction(校验后)                     ▼
                            edit_rules ◀── 交互(宿主) ◀────────── 宿主画布局部
```

---

## 7. 分阶段路线

| 阶段 | 目标 | 内容 | 验收 |
|---|---|---|---|
| **P0 决策与 PoC** | 验证路线可行性 | 拍板桌面 GUI 路线（§2）；建 `app/desktop/` 最小壳；引入 compograph 内核 + host-gpui/egui；画一张静态 workflow 图（固定坐标） | "Rust 图 → 原生画布"闭环；内核纯净性 CI 通过；与 wf-agent 主题联动 |
| **P1 领域展示层** | 对齐 Web 前端观感 | 移植 `display_model`：三种 preset、kind→形状/颜色、条件/错误边虚线、图例；图状态差异同步 + id 映射；JSON/DOT 导入导出 | 同一份拓扑在 Web 与桌面截图观感一致（节点/边/图例） |
| **P2 编辑闭环** | 可编辑工作流 | `edit_rules`（连线校验/分组/撤销）；`EditAction` 写回；布局切换；快捷键；补端口模型、minimap、网格吸附（第 5.1 项） | 能新建/连线/删除/成组/undo-redo；连线校验与 Web 端一致 |
| **P3 执行态联动** | 运行可视化 | `execution_projection` + SSE；tone/pulse/critical/heatTier/decision；边状态优先级；200ms 节流；执行分析面板（复用算法） | 执行中节点/边着色与 Web 端一致；高频更新不卡顿 |
| **P4 工作台与稳定性** | 达到可用产品 | 状态栏/命令面板/大纲/标签/设置/i18n；视图状态持久化；空状态与后端不可达；测试体系 | 通过 winc 对齐验收项（第 2 节 winc 分析）的桌面等价 |

---

## 8. 风险与开放点

> 已闭合问题（OQ-1 桌面 GUI 路线、OQ-2 宿主选型、OQ-3 本体补齐）已在第 2、5.1 节落实，不再列为开放点。

| 编号 | 开放点 | 影响 | 建议 |
|---|---|---|---|
| OQ-4 | 目标图规模（千/万/十万） | 是否需路线 C wgpu 实例化 | 工作流图通常百~千级，内核足够；十万级需另起渲染后端 |
| OQ-5 | 端口语义复杂度 | 连线校验与渲染 | 内核端口模型已支持"名称+方向"（§5.1），wf-agent 的端口**类型**校验仍需在应用层确认能否完整表达 |
| OQ-6 | 复合节点 vs wf-agent 分组视图语义差异 | 折叠/隐藏成员行为 | P1 做一次专项验证，差异大则在应用层映射 |
| OQ-7 | 版本同步成本 | 长期维护 | 固定 rev + 同 pin；建立"compograph 升级 → 桌面回归"清单 |
| OQ-8 | 双前端（Web+桌面）长期维护 | 人力与一致性 | 领域展示层规则需双端一致；可考虑共享规则规格文档或代码生成 |

---

## 9. 附：Web 前端图编辑器的定位（原路线 A 已废弃）

gpui 路线确定后，`apps/web-app/src/lib/graph/*` 仍是 Web 端的图编辑器实现，作为桌面 gpui 图编辑器的**参照基线**（三视图、视觉语义、执行态投影、连线校验规则等），不参与桌面运行时。桌面端按第 5–6 节用 Rust 重建领域层，`wf-server` 的 Tauri 兼容遗留已清理。

---

## 10. 下一步

1. ✅ 已完成：拍板原生 gpui 路线（OQ-1/OQ-2），清理 `wf-server` 的 Tauri CORS 遗留。
2. ✅ 已完成：按第 5.1 节分五个阶段补齐 compograph 本体 8 项通用能力，逐阶段编译/测试/clippy/内核纯净性全部通过（见 §5.1 落实记录）。
3. 建 `app/desktop/` 骨架并做 P0 PoC（引入 `host-gpui`，画出静态 workflow 图）。
4. 按 P1–P4 推进桌面应用层；每阶段以 Web 前端为对照基线做一致性验证。
5. 逐项归属决策见 §11；gpui-kit 0.12 版本阻塞（OQ-9）已定位并修复，见 §11.4/§11.6。

---

## 11. 剩余任务归属分析：wf-agent 实现 vs compograph 补充

> 背景：compograph 已推送到 `fa98464`（含 §5.1 的 8 项内核补齐 + 依赖升级 gpui-pre 0.3.15/cpui 0.1.3/gpui-kit 0.12）。本节回答"剩余任务在哪一侧实现"。
> 依据：compograph 消费设计 `docs/dev/graph-library-consumption-design.md` §5 非目标、§6 暂缓归属、§7 调用方扩展目录；wf-agent 前端 `apps/web-app/src/lib/graph/*` 与后端 node 类型/校验规则。

### 11.1 判定原则（一句话口径）

**"是否影响跨宿主视觉口径一致性"决定放 compograph；"是否依赖 wf-agent 领域知识/后端规则/应用壳"决定放 wf-agent。**

拆成四条可操作判据：

| 判据 | 放 compograph 内核 | 放 wf-agent 应用层 |
|---|---|---|
| 知识来源 | 通用图论/几何/绘制，无领域知识 | 依赖 wf-agent 节点类型、后端校验、执行事件、token |
| 视觉口径 | 多宿主必须一致，分叉会造成观感差异 | 仅桌面壳内部使用，或本就是 wf-agent 独有语义 |
| 复用面 | gpui/egui/cpui 三宿主都需要的地基 | 只有 wf-agent 桌面需要的业务 |
| 消费设计定位 | 三条可扩展契约之内的地基（只读视图/坐标外挂/绘制计划+布局 trait） | §5 非目标（组件/编辑器/主题/后端客户端/领域面板/多窗口）或 §7 调用方扩展目录 |

> 推论：§5.1 之后 compograph 内核已基本完备，**剩余任务绝大多数归 wf-agent**；只有少数"暂缓但将来只能在本体做"的项（见 §11.3）在触发条件满足时才回到 compograph。

### 11.2 逐项归属（§5.2 的 9 项）

| # | 任务 | 归属 | 设计依据与落点 |
|---|---|---|---|
| 1 | 桌面 app 壳 crate（`app/desktop/`） | **wf-agent** | 窗口/生命周期/`ApiContext` 装配是应用职责，消费设计 §5 明确"多窗口由消费方自建"。落点：`crates/app/desktop/`，gpui 宿主与 compograph 同 pin。 |
| 2 | 领域展示层（移植 `display-model.ts`） | **wf-agent** | `renderKind`/`nodeShape`/`isDashedEdge`/图例全部依赖 wf-agent 领域 kind（`node-kind.ts` 的 24 种 `StaticNodeType`），compograph 无从得知。**compograph 只需提供形状族与样式映射受体**（已具备），映射表本身放 wf-agent `display_model.rs`。 |
| 3 | 图状态与 id 映射 | **wf-agent**（薄适配） | 消费设计 §3 明确"外部稳定 id 由消费方在文档侧维护，本库不保留双向映射表"。落点：wf-agent 侧 `HashMap<String, NodeIndex>`；拓扑差异同步调用 compograph `GraphStore` 批量 API（已有）。 |
| 4 | 编辑业务规则（连线校验/撤销语义） | **wf-agent** | 决定性证据：`nodePorts(kind)` 的端口可用性来自 ENTRY/EXIT 节点类型集合（`node-kind.ts:75-81`），`describeConnectRejection` 的自连/分组/重复/类型校验全是 wf-agent 后端规则。compograph 只产出 `EditAction` 值，校验归调用方（消费设计 §3/§7）。落点：`edit_rules.rs`。 |
| 5 | 执行态投影模块（移植 `execution-projection.ts`） | **wf-agent** | 输入信号（currentNode/failedNodes/criticalPath/slowNodes…）与优先级规则（running>error>warning>success）是执行域业务语义。**产物** `ProjectedNodeMark` 与 compograph 的 `ExecutionMark`（tone/pulse/critical/heat_tier/decision）字段一一对应——wf-agent 只负责"算出 mark"，compograph 已提供"施加 mark"的载体（`ExecutionOverlay`+bypass）。落点：`execution_projection.rs`，200ms 节流在此。 |
| 6 | 分组视图语义（`groupbox:`/折叠/隐藏成员） | **wf-agent 为主 + compograph 待验证** | compograph 有复合节点（父子/折叠/裁剪命中），但语义与 wf-agent `group-view.ts` 未必一致。P1 做一次映射验证；若折叠/隐藏行为靠现有复合节点+样式即可表达 → 全在 wf-agent；若发现"视觉口径不一致"的缺口 → 属 §11.3 本体精修项。 |
| 7 | 工作台壳（状态栏/命令面板/i18n/标签/设置） | **wf-agent** | 纯应用壳，消费设计 §5 明确非目标。落点：`app/desktop/` 的 UI 层，与图画布通过 `host-gpui` Element 组合。 |
| 8 | 稳定性保持（深链/草稿恢复/后端不可达） | **wf-agent** | 应用状态管理职责，与图库无关。 |
| 9 | 测试体系（headless 渲染/拾取单测、i18n 一致性、fixtures） | **分工**：图机制测试在 compograph，业务规则测试在 wf-agent | compograph 已有大量 headless 单测（形状/拾取/布局/overlay/minimap）；wf-agent 需测领域映射与校验规则（移植 `display-model.test.ts`/`canvas-connect.test.ts`/`edit-store.test.ts` 的 Rust 等价）。 |

**汇总：9 项中 8 项完全归 wf-agent，第 6 项以 wf-agent 为主、附一个 compograph 验证点。**

### 11.3 可能回到 compograph 的少数项（附触发条件）

这些是消费设计 §6 明确"暂缓但将来只能在本体做"的项，**当前不做**，仅在触发条件满足时回 compograph 补（避免下游分叉口径）：

| 项 | 当前状态 | 触发条件 | 为何只能本体做 |
|---|---|---|---|
| 边标签**旋转绘制**（host 实际绘制） | 内核已带 `Text.angle`，三 host 仍水平绘制（可读性优先） | 产品明确要求边标签贴边旋转 | 绘制与命中必须同口径，下游自画覆盖层会与框选/拾取脱节（§6） |
| 复合布局引擎内约束（嵌套抖动） | 扁平引擎+驱动后处理已分层正确 | 实测后处理压不住嵌套抖动 | 与容器裁剪命中口径耦合，下游改力场会脱节（§6） |
| PNG 带标签导出 | **最新版已实现**（`rasterize_with_labels`，`export_pixels` 消费 node_texts/edge_texts） | 已落地，无需补 | — |
| 端口渲染/命中（手柄位置、连接中态） | §5.1 补了端口**数据模型**，未补手柄渲染与命中 | wf-agent P2 需要可视化端口手柄时评估 | 若属"视觉口径一致性"精修（§6），应在本体统一；纯 wf-agent 独有交互可在宿主侧做 |
| wgpu 实例化（十万级） | 即时绘制+LOD+空间索引覆盖数百~数万 | 目标图规模达十万级 | 与上游升级耦合最深，目标规模未定前不做（§6） |

### 11.4 gpui-kit 0.12 版本迁移：根因与修复（原 OQ-9，已解决）

gpui-kit 主仓库（`kkkqkx123/gpui-kit`，分支 `feat/compograph`）经历了一次整体版本更新：gpui-pre `=0.3.15` / gpui-fast `0.1.20` / gpui-kit `0.12.0`。`script/check-submodule-pins.py` 已通过——5 个子模块（compograph/autostart/tray/global-hotkey/gpui-image）的后端 pin 均已同步到同一 snapshot。

**根因（不是版本不匹配，而是 feature 未传递）**：gpui-kit 0.12 把 `gpui-base` 改为引擎无关——源码 `use gpui::...`，必须由 `gpui-pre`/`gpui-fast` feature 把引擎 crate 以 `gpui` 名字链接进来（`gpui-pre = ["dep:gpui"]`）。各子模块的示例依赖 `gpui-kit = { version = "0.12", default-features = false }`，其 `gpui-kit` feature 只启用了 host adapter 的 flavor，**漏了 `gpui-kit/gpui-pre`**，导致 `gpui-base` 无引擎 → `unresolved import gpui` / `needs a GPUI engine`（791 errors）。compograph 的 demo 同样漏配（其 host-gpui 还经 `gpui-component` 引入 gpui-base）。

**修复**：在每个子模块示例的 `gpui-kit` feature 中补 `"gpui-kit/gpui-pre"`（compograph demo 另需给 `gpui-kit`/`gpui-component` 依赖显式加 `features = ["gpui-pre", "component"]` 并刷新 Cargo.lock）。修复后 4 个子模块 + compograph 全部 `cargo check --workspace` 通过。

> 内核四 crate（cg-graph/layout/render/interact）**从未受影响**（零 UI 框架依赖），这再次印证 §11.1 的分层价值。

### 11.5 patch 清单（本次版本迁移产出）

| patch 文件 | 目标仓库 | 内容 | 验证 |
|---|---|---|---|
| `compograph-gpui-kit-compat.patch` | compograph | demo feature 补 `gpui-pre` + Cargo.lock 刷新 | apply ✅ / 编译 ✅ |
| `gpui-kit-autostart.patch` | gui-autostart | 示例 feature 补 `gpui-kit/gpui-pre` | apply ✅ / 编译 ✅ |
| `gpui-kit-global-hotkey.patch` | gui-global-hotkey | 同上 | apply ✅ / 编译 ✅ |
| `gpui-kit-tray.patch` | gui-tray | 同上 | apply ✅ / 编译 ✅ |
| `gpui-kit-gpui-image.patch` | gpui-image | 示例 feature 补 `gpui-pre`（保留 component） | apply ✅ / 编译 ✅ |
| `compograph-gpui-support.patch` | compograph | §5.1 的 8 项内核补齐（前序产出，用户已应用并推送） | apply ✅ / 编译 ✅ |
| `wf-agent-changes.patch` | wf-agent | Tauri CORS 清理 + 本设计文档 | apply ✅ |

> 均为标准 `git diff` patch，用 `git apply <file>` 应用；建议先 `git apply --check <file>` 预检。

### 11.6 建议的推进顺序

1. ~~先解 OQ-9~~ ✅ 已解决：按 §11.5 应用各子仓库 patch，恢复 host-gpui 可编译——P0 前提已具备。
2. **P0**：建 `app/desktop/` 最小壳，引入内核 + host-gpui，画静态 workflow 图（此时 §11.3 的旋转/复合约束均不触发）。
3. **P1/P2**：按 §11.2 表在 wf-agent 侧实现领域展示层、id 映射、编辑规则；第 6 项分组语义做专项映射验证，若发现视觉口径缺口再回 compograph（§11.3）。
4. **P3**：执行态投影——wf-agent 产出 `ExecutionMark`，喂给 compograph `ExecutionOverlay`，200ms 节流在 wf-agent 侧。
5. **全程**：测试按 §11.2 第 9 项分工；每阶段以 Web 前端为对照基线做一致性验证。
6. **遗留（OQ-10）**：镜像 cpui 0.1.3 checksum 损坏，已从官方源手动替换本地缓存（sha256 与 lock 一致）；非代码问题，团队 CI 需配置可靠源。
