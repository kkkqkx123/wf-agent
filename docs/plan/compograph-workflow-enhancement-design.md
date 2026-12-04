# compograph 工作流图增强设计

> 文档定位：面向 compograph 本体的改造参考，供后续直接修改 `crates/compograph` 使用。
> 上层桌面端如何接入见 `docs/plan/desktop-gpui-migration-design.md`。
> 基线：`kkkqkx123/gpui-kit` 中的 `crates/compograph`（浅克隆，含源码与 demo）。

## 0. 目标与边界

### 0.1 目标

当前 compograph 已具备完整的图存储、布局、绘制、交互和导出内核，但它是按“通用图可视化”设计的，直接用于 Agent 工作流编辑与执行态展示时存在明显缺口。本设计要补齐：

1. 可变尺寸的富节点（标题、图标、状态、指标、徽标、端口）。
2. 端口模型与可编辑连线（端口命中、连线预览、校验、自动平移）。
3. 统一的高层交互事件与意图模型，替代 demo 里手写鼠标逻辑。
4. 语义缩放、文本按宽度换行、布局按真实尺寸计算。
5. 键盘导航、焦点、无障碍语义树、迷你地图、视图定位。
6. 可持久化的图文档（尺寸、端口、连线元数据、视图状态、schema 版本）。
7. 保持 compograph 的 host 无关性、纯绘制计划、PNG 导出与现有布局/动画能力。

### 0.2 非目标

- 不把 GPUI 的 `Element` 塞进 `cg-*` 内核；内核继续只产出框架无关的几何与绘制计划。
- 不追求 Cytoscape 全量 API 兼容。
- 不引入 GPU 实例化后端（路线 C 仍按需评估）。
- 不在内核里实现产品级的工作流校验规则（DAG、端口方向、最大连接数等由上层注入）。
- 不在本次改造中重写所有布局算法；只让它们接受可变尺寸与端口信息。

## 1. 现状基线

### 1.1 已有能力

| 层 | 已有能力 | 关键位置 |
|---|---|---|
| 数据 | `GraphStore`、`NodeData { label }`、`EdgeData { weight }`、属性表、类表、复合节点、批量快照撤销/重做 | `crates/cg-graph/src/store.rs`、`attrs.rs`、`classes.rs`、`compound.rs`、`batch.rs` |
| 文档 | `GraphDocument` JSON 导入导出，含 label、weight、position、attrs、classes、parent、collapsed | `crates/cg-graph/src/io/document.rs`、`io/json.rs` |
| 布局 | preset/random/force/grid/circle/breadth-first/concentric/radial/hierarchical，增量放置、动画插值、复合后处理 | `crates/cg-layout/src/*` |
| 绘制 | `ResolvedPlans`（容器/节点/边/箭头/标签/橡皮筋）、`PaintCommand`、LOD 三档、PNG 导出、空间索引 | `crates/cg-render/src/view/plans.rs`、`commands.rs`、`lod.rs`、`raster.rs`、`png.rs`、`spatial.rs` |
| 节点外观 | 形状、填充/渐变、描边、透明度、缩放、背景图、标签样式、bypass 覆盖 | `appearance.rs`、`shapes.rs`、`image.rs`、`label_style.rs` |
| 文本 | 显式换行 + 固定 24 字符硬换行；PNG 导出用 5x7 位图字体（非 ASCII 为占位块） | `label_wrap.rs`、`glyph.rs`、`label_envelope.rs` |
| 交互 | 相机平移/缩放、节点拖拽、点选、框选、悬停（demo 层）、双击折叠（demo 层） | `crates/cg-interact/src/*`、`examples/compograph_demo/src/view_canvas.rs` |
| 编辑原语 | `EditTool`（Select/Pan/AddNode/Connect）、`EditAction`、`ConnectDraft` | `crates/cg-interact/src/edit.rs` |
| 宿主 | `graph_view`、`GraphHub`、`LayoutDriver`、主题映射、后台布局 | `crates/host-gpui/src/*` |

### 1.2 关键事实

- `PaintedNode` 以 `side: f32` 表示正方形节点；`NODE_SIDE`、`NODE_HALF_EXTENT` 在多处被当作固定尺寸使用。
- 节点背景图的裁剪矩形固定为正方形节点体；改为可变尺寸后需要同步修改。
- `NodeData` 只有 `label`，`EdgeData` 只有 `weight`；业务数据通过 `attrs`/`classes` 旁路存放。
- `GraphDocument` 不包含尺寸、端口、连线元数据、相机与折叠视图状态，也没有 schema 版本。
- `apply_input` 中 `PointerMove` 为空操作；悬停、拖拽跟随、双击、右键菜单都由 demo 自己接线。
- `EditTool` / `ConnectDraft` 只是纯类型，尚未被输入状态机驱动。
- 交互状态里的选框只覆盖节点；边的框选在 demo 层用 `edges_in_rect` 自行实现，核心没有边点选与边命中。
- `GraphChangeEvent` 已能表达增删改、端点变化、父子/折叠变化与批量提交；新的编辑能力应复用它。
- 撤销/重做基于批量快照，应用编辑时必须走批量事务，避免破坏现有历史链。
- 没有任何 AccessKit / 无障碍语义输出。

## 2. 不足清单与优先级

优先级定义：必做 = 工作流编辑与执行图的核心阻塞项；应做 = 体验与工程质量；后续 = 有余力再补。

| 编号 | 不足 | 现状 | 影响 | 优先级 |
|---|---|---|---|---|
| G1 | 节点固定为正方形 | `PaintedNode.side`、`NODE_SIDE`、`NODE_HALF_EXTENT` | 无法表达工作流卡片、标题栏、指标区 | 必做 |
| G2 | 节点内容只有单段文本 | `PaintedLabel` 单 text、单字号 | 无图标、徽标、状态、指标、富文本 | 必做 |
| G3 | 没有端口模型 | 无 Port 类型、无锚点 | 无法做端口连线、方向校验、端口级边 | 必做 |
| G4 | 连线只有 weight | `EdgeData { weight }`、无端口端点 | 无法表达条件分支、错误边、边标签 | 必做 |
| G5 | 核心交互事件缺失 | `apply_input` 只处理按下/释放/滚轮/平移/取消 | host 必须重复写悬停、拖拽、双击、右键逻辑 | 必做 |
| G6 | 连线创建未接线 | `EditTool`/`ConnectDraft` 未被状态机使用 | 无法在画布上拖拽连线 | 必做 |
| G7 | 边不可点选 | 核心只有节点选择；边框选在 demo | 无法点击边查看/编辑 | 必做 |
| G8 | 文本按固定 24 字符换行 | `MAX_LABEL_CHARS_PER_LINE` | 卡片标题/指标换行不自然，CJK/英文混排差 | 应做 |
| G9 | 无语义缩放 | LOD 只降级箭头/曲线/标签/图片 | 缩小时仍然无法显示“概览卡片” | 应做 |
| G10 | 布局按固定尺寸 | 多数引擎按 half extent / 常量间距 | 可变尺寸节点会重叠或留白 | 必做 |
| G11 | 文档不完整 | 无 size/ports/edge meta/view state/schema 版本 | 保存后丢失编辑信息，无法演进 | 必做 |
| G12 | 无校验模型 | 无环、自环、多重边、端口规则 | 非法图只能上层事后检查 | 必做 |
| G13 | 无键盘导航与焦点 | 画布不可聚焦 | 无法键盘操作，也无法做无障碍 | 应做 |
| G14 | 无无障碍语义 | 无 AccessKit | 屏幕阅读器只能看到空白画布 | 应做 |
| G15 | 无迷你地图/定位 | 有 `fit_to_bounds`，无 minimap/搜索定位 | 大图导航差 | 后续 |
| G16 | 编辑辅助缺失 | 无复制粘贴、对齐分布、分组、调色板拖入、节点缩放 | 工作流编辑效率低 | 后续 |
| G17 | PNG 导出文本受限 | 5x7 ASCII 位图字体，CJK 占位块 | 导出的卡片文本不可用 | 后续 |
| G18 | 无文本测量/缓存 | 宽度按字符数估算 | 富节点排版不精确，重复测量 | 应做 |
| G19 | 无右键菜单请求模型 | demo 无右键 | 无法做节点/边/画布菜单 | 应做 |
| G20 | 宿主层是“一次性视图” | `graph_view` 无状态组件 | 每个页面都要重复接线 | 应做 |

## 3. 设计原则

1. **绘制计划是单一事实来源**：绘制、PNG 导出、命中测试、无障碍语义都从同一份 resolved plan 派生，避免四套几何。
2. **内核不依赖 GPUI**：`cg-*` 只处理几何、文本布局输入、绘制命令与交互状态；GPUI 类型只出现在 `host-gpui`。
3. **交互只产生意图**：`cg-interact` 不直接改 `GraphStore`；输出 `GraphEvent`（给宿主）与 `GraphIntent`（给应用/存储）。
4. **编辑走事务**：所有结构变更通过批量事务应用到 store，复用现有 undo/redo；交互层不持有可变图。
5. **增量兼容**：优先通过附加表/附加字段扩展，保留 `NodeData`/`EdgeData` 的既有语义；必须破坏的几何字段集中处理并同步所有宿主。
6. **尺寸与端口贯穿全链路**：布局、绘制、命中、连线锚点、文本换行、文档序列化使用同一套尺寸与端口定义。
7. **产品语义留在上层**：DAG、端口方向、最大连接数、节点类型模板由 `desktop-graph` 注入，内核只提供规则钩子。

## 4. 数据模型改造

### 4.1 `cg-types`：尺寸、端口、几何

新增基础类型（放在 `geometry.rs` 或新文件）：

| 类型 | 语义 |
|---|---|
| `Size2 { width, height }` | 节点/容器的世界尺寸；提供 half、area、max、min |
| `Insets { top, right, bottom, left }` | 卡片内边距、容器 padding |
| `PortId` | 端口稳定标识；建议 newtype `u32`，在节点内唯一 |
| `PortSide` | Top / Right / Bottom / Left |
| `PortKind` | Input / Output / Bidirectional |
| `PortSpec` | `{ id, side, offset: f32, kind, max_connections: Option<u32>, label: Option<String> }` |
| `PortRef` | `{ node: NodeIndex, port: PortId }` |
| `PortAnchor` | 世界坐标 + 法线方向 + 半径 |
| `NodeExtent` | `{ size: Size2, ports: Vec<PortSpec> }`，供布局/渲染/命中共享 |

约束：

- `offset` 取值 `0.0..=1.0`，表示沿所在边的比例位置；端口位置 = 节点矩形边上的插值点。
- `PortId` 在节点内稳定，删除端口时上层负责清理相关边；内核提供 `validate_ports` 检查悬空引用。
- 尺寸缺省为 `NODE_SIDE x NODE_SIDE`，保证旧图兼容。

### 4.2 `cg-graph`：附加表而非破坏 `Copy` 语义

`NodeData`/`EdgeData` 被大量算法与测试按 `Copy` 使用。建议**不改这两个结构**，新增 `NodeExtras`/`EdgeExtras` 表：

- `NodeExtras { size: Option<Size2>, ports: Vec<PortSpec> }`，`SecondaryMap<NodeIndex, NodeExtras>`。
- `EdgeExtras { source_port: Option<PortId>, target_port: Option<PortId>, label: Option<String>, kind: EdgeKind }`，`SecondaryMap<EdgeIndex, EdgeExtras>`。
- `EdgeKind` 由上层定义语义（如 Default / Condition / Error / Retry），内核只做样式与校验钩子。
- 业务载荷继续放 `attrs`，提供类型化读写辅助；不要在工作流层之外引入魔法字符串。

理由：

- 保持 `NodeData`/`EdgeData` 的 `Copy` 与算法签名稳定，减少改动面。
- 端口/尺寸是“结构附加信息”，与图的拓扑算法解耦。
- 序列化时再展平到文档条目，读旧文档时自动填默认值。

新增 store API（概念）：

- `set_node_size`、`node_size`、`set_ports`、`ports`、`add_port`、`remove_port`。
- `set_edge_ports`、`edge_ports`、`set_edge_meta`、`edge_meta`。
- 所有写操作走批量事务，产生对应的 `GraphChangeEvent`（新增 `NodeExtrasChanged`、`EdgeExtrasChanged` 或复用 `NodeAttrChanged` + 明确事件）。
- `validate(&GraphRules) -> Vec<GraphIssue>`：返回节点/边/端口定位、严重级别、错误码，供上层展示。

`GraphRules` 建议字段：

- `allow_cycles`、`allow_self_loops`、`allow_multi_edges`。
- `port_direction_must_match`、`max_connections_per_port`。
- `port_requires_kind`、`allow_orphan_ports`。
- 校验在应用编辑意图时调用，失败返回可展示的原因，不写入 store。

### 4.3 编辑意图与事务

现有 `EditAction` 只有 AddNode / Connect / RemoveNodes，且不带尺寸、端口、边元数据。建议扩展为 `GraphIntent`：

- `AddNode { at, size, ports, payload }`
- `RemoveNodes { nodes }`
- `MoveNodes { nodes, delta }`
- `ResizeNode { node, size }`
- `Connect { source: PortRef, target: PortRef, kind }`
- `Disconnect { edge }`
- `SetEdgeMeta { edge, label, kind }`
- `Collapse { node, collapsed }`
- `Group { nodes, parent }` / `Ungroup { parent }`
- `Paste { nodes, edges, at }`

应用顺序：

1. 交互层产出意图（不校验）。
2. 应用层用 `GraphRules` 校验并映射为事务。
3. store 批量应用，记录 undo 快照，发出变更事件。
4. 布局驱动根据事件做增量布局/补位。
5. 渲染层重建 plan，host 更新 AccessKit 与菜单状态。

### 4.4 文档 schema v2

`GraphDocument` 增加可选字段并引入 `schema_version`：

- NodeEntry：`size: Option<[f32; 2]>`、`ports: Vec<PortSpec>`。
- EdgeEntry：`source_port`、`target_port`、`kind`、`label`。
- 顶层：`schema_version`、`camera: Option<{ center, zoom }>`、`collapsed` 已存在、`view: Option<...>`（可选）。
- 导入 v1 时：尺寸回退默认、端口为空、边端口为空、kind 默认。
- 导出始终写 v2；保留 v1 读取测试。

## 5. 渲染改造（`cg-render`）

### 5.1 节点几何：从 `side` 到 `Rect`

- `PaintedNode.side` 替换为 `bounds: Rect`；保留 `side()` 辅助方法返回短边或默认值，便于迁移。
- 所有消费者同步：
  - `NODE_SIDE`/`NODE_HALF_EXTENT` 退化为默认值。
  - 背景图裁剪矩形改为 `bounds`（`image.rs` 中 `node_bounds`、`fit_rect`、`clip_*`）。
  - 命中测试、空间索引、边端点、箭头缩进、复合容器 padding 全部按 `bounds` 计算。
  - PNG 导出与 golden 测试更新。
- 这是本次改造的主要破坏性变更，建议一次性完成并提供迁移说明。

### 5.2 富节点内容计划

不要直接引入 GPUI 元素。新增 `NodeContent` 绘制计划，由 `emit_paint` 翻译为 `PaintCommand`：

| 内容块 | 字段 | 说明 |
|---|---|---|
| `header` | 图标、标题、副标题、状态点、折叠按钮占位 | 固定高度，标题超宽省略 |
| `body` | 指标列表、键值行、进度条、描述 | 按行布局，可裁剪 |
| `footer` | 标签、徽标、端口提示 | 可隐藏 |
| `ports` | 端口圆点、标签、方向箭头 | 独立绘制层，命中优先 |

`NodeContent` 支持三种档位：

- `Full`：完整卡片。
- `Compact`：图标 + 标题 + 状态。
- `Minimal`：形状 + 状态色。

由语义缩放选择档位；导出时按指定档位输出。

### 5.3 `PaintCommand` 扩展

现有 `PaintCommand` 已覆盖矩形、描边、曲线、三角、多边形、图片、文本。建议最小扩展：

- `TextRun`：一段文本带独立样式（字号、颜色、粗细、字体角色），用于标题/副标题/指标混排；或允许 `Text` 携带 `Vec<TextSpan>`。
- `Clip`：矩形裁剪作用域，用于卡片内容裁剪、背景图裁剪、端口标签裁剪。
- `Badge` 可以由 `Quad + Text` 组合，不必新增命令；`Icon` 优先复用 `Image`（图标资源）或 `Polygon/Outline`（矢量路径）。
- 所有新增命令必须同时实现 GPUI 渲染与 PNG 光栅化，保持导出可用。

### 5.4 端口绘制

`PaintedPort`：

- `node`、`port`、`anchor`、`radius`、`kind`、`state`、`label`、`visible`。
- 端口绘制在节点之后、边箭头之前或之后需明确层级：建议“边 → 节点 → 端口 → 标签/箭头”；端口始终在节点上层，保证可点。
- 端口标签在缩放低于阈值时隐藏，避免拥挤。
- 端口命中半径 = `max(radius, min_hit_radius / zoom)`，保证缩小后仍可点。

### 5.5 边端点与边标签

- `PaintedEdge` 增加 `source_port`、`target_port`（可选），端点由端口锚点解析；无端口时沿用节点边界交点。
- 边标签不再从 weight 推导：`PaintedEdgeLabel` 接受 `label: Option<String>`，支持条件/错误/重试等多行标签。
- 边状态：`Default / Running / Success / Error / Disabled`，映射到颜色、虚线、动画相位；聚合边保持现有降级策略。
- 自环、聚合、路由（直线/折线/贝塞尔/taxi）继续复用现有 `routing`/`waypoints`。

### 5.6 语义缩放

当前 `DetailLevel` 只有 Full / Simplified / Minimal，且由缩放与元素数选择。建议扩展为“细节级别 + 内容档位”：

- 细节级别继续控制箭头/曲线/标签/图片。
- 内容档位由节点屏幕尺寸决定：`screen_w >= 180` 用 Full，`>= 80` 用 Compact，否则 Minimal。
- 档位切换带滞回，避免拖动缩放时抖动。
- 命中测试始终使用 Full 几何与端口，不受档位影响。

### 5.7 文本测量、换行与缓存

固定 24 字符换行无法满足卡片排版。建议：

- 引入 `TextMeasurer` 注入：内核定义 trait/闭包，host 提供真实字体度量；无 host 时用确定性估算（CJK 全宽、ASCII 半宽）。
- 换行按可用宽度而不是字符数；支持 `ellipsis`、最大行数、换行策略（按词/按字符）。
- 标题、副标题、指标分别缓存布局结果，key 为 `(text, style, max_width)`，LRU 上限可配置。
- 导出使用同一换行结果；位图字体只影响字形，不影响排版。

### 5.8 迷你地图与语义计划

- `MinimapPlan`：节点缩略矩形、边缩略线、当前视口矩形；由 host 绘制为小窗。
- `GraphSemantics`：节点 `{ id, role, name, description, bounds, selected, state, ports }`、边 `{ source, target, label, kind }`、阅读顺序；由 host 转成 AccessKit 节点。
- 语义计划与绘制计划同源，避免无障碍信息与画面不一致。

## 6. 交互改造（`cg-interact`）

### 6.1 状态机

将现有 `apply_input` 升级为可复用状态机，保留旧函数作为适配器：

- 状态：Idle、Pressed、DraggingNode、DraggingSelection、Marquee、Connecting、Panning、ContextPending。
- 指针捕获：按下后捕获，释放/取消统一清理。
- 拖拽阈值：超过阈值才进入拖动，避免点击误触。
- 双击检测：时间 + 位移阈值，输出双击事件。
- 修饰键：Shift 追加、Ctrl/Cmd 切换选择、Alt 复制拖拽。
- 自动平移：框选/连线靠近视口边缘时按帧平移。

### 6.2 高层事件（给宿主）

`GraphEvent` 建议集合：

- `NodeClicked`、`NodeDoubleClicked`、`NodeContextMenuRequested`。
- `EdgeClicked`、`EdgeDoubleClicked`、`EdgeContextMenuRequested`。
- `CanvasClicked`、`CanvasContextMenuRequested`。
- `HoverChanged { node/edge/port }`。
- `SelectionChanged { nodes, edges }`。
- `NodeDragStarted`、`NodeDragMoved`、`NodeDragEnded`。
- `ConnectStarted { source }`、`ConnectUpdated { hover_target }`、`ConnectRejected { reason }`、`ConnectFinished`。
- `ViewChanged { center, zoom }`。
- `FocusChanged { node/edge }`。

宿主只消费事件；右键菜单内容由宿主构建（gpui-kit `menu`），菜单项映射为意图。

### 6.3 命中测试

优先级：端口 > 节点 > 边 > 容器 > 画布。

- 节点：可变 `Rect` + 形状（矩形/圆/菱形等）判定；容器按 z-order 与折叠状态。
- 端口：圆形命中 + 屏幕像素最小半径；端口在节点边缘外也保留命中区。
- 边：折线/贝塞尔/自环按采样距离判定，容差随缩放补偿；聚合边命中代表边并返回成员。
- 框选：节点与边分别返回；容器选中是否带子节点由策略决定。

### 6.4 连线手势

完整流程：

1. 在端口按下（或节点 Connect 工具按下）→ 创建 `ConnectDraft`（source 端口）。
2. 指针移动 → 输出预览折线/曲线；命中候选端口高亮。
3. 释放：
   - 命中合法目标 → 产出 `Connect` 意图。
   - 命中非法目标 → 输出 `ConnectRejected`，保留草稿或取消（策略可配）。
   - 空白 → 可配置为取消或弹出“创建节点并连接”。
4. Esc / 右键 → 取消。
5. 靠近边缘自动平移；连线穿过折叠容器时按可见祖先解析。

校验钩子由上层注入：方向、最大连接数、环、重复边、端口类型。

### 6.5 键盘与焦点

- 画布可聚焦；Tab/Shift+Tab 在节点与端口间移动。
- 方向键按空间关系移动焦点；Enter 打开/选中；Delete 删除选中；Esc 取消当前手势。
- Space 临时平移；`+/-` 缩放；`0` 适应视图；`F` 缩放到选中。
- 焦点环与选中态分离；屏幕阅读器焦点与视觉焦点同步。

### 6.6 编辑辅助

放在 `cg-interact` 或应用层，取决于通用性：

- 复制/粘贴/重复/删除、按网格对齐、水平/垂直分布。
- 从节点面板拖入创建节点（drop 位置换算为世界坐标）。
- 节点缩放手柄（可选；首期可只允许属性面板改尺寸）。
- 分组/取消分组（复用复合节点父子关系）。
- 边重连（拖拽端点改接端口）。

## 7. 布局改造（`cg-layout`）

### 7.1 尺寸提供者

- 所有引擎通过 `NodeExtentProvider` 获取节点 `Size2`；缺省回退 `NODE_SIDE`。
- 间距、行列间隔、斥力半径、`compound` 容器 padding 都按真实尺寸计算。
- 复合容器的尺寸 = 子节点包围盒 + padding；折叠时用代理节点尺寸。

### 7.2 层次布局与端口

- hierarchical 支持方向（上/下/左/右）、按端口顺序排序子节点、减少交叉。
- 端口参与边排序：同一源节点多个输出端口时，按端口 offset 排序目标，降低连线交叉。
- 支持节点尺寸差异下的 rank separation 与对齐。

### 7.3 增量布局

- 新增 `relayout_after(edit)`：
  - 新增节点：围绕选中节点/相邻节点放置，避免全图重排。
  - 删除节点：保留其余节点位置，必要时补齐空位。
  - 尺寸变化：只重排受影响子图。
  - 连线变化：按需局部重排。
- 固定节点（pinned）在增量布局中保持位置；用户手动拖拽后自动 pin。
- 视口锚点保持：布局前后尽量保持当前中心/选中节点在屏幕上的位置。
- 与动画的关系：拖拽期间不插值；释放后或全量布局时插值；编辑导致目标变化时取消旧过渡并重基准。

## 8. 宿主改造（`host-gpui`）

### 8.1 状态化组件

新增 `GraphViewState`（GPUI Entity）：

- 持有 `GraphStore`、`GraphHub` 订阅、`LayoutDriver`、`Camera`、`InteractState`、`SelectionState`、主题、内容渲染器。
- 提供 `handle_event`、`commands`、`render`、`focus`、`save/restore`。
- 页面不再重复写鼠标映射；`view_canvas` 的 demo 逻辑收敛进组件。

### 8.2 富内容渲染

- 默认路径：`NodeContent` → `PaintCommand` → GPUI canvas，保证跨宿主与导出一致。
- 可选扩展：`NodeContentRenderer` 允许宿主在节点 `bounds` 内叠加 GPUI 元素（按钮、下拉、进度动画）；叠加层不参与导出，必须在文档中标注。
- 提供 `world_to_viewport` / `viewport_to_world` 与节点屏幕矩形查询，供叠加层与菜单定位。

### 8.3 无障碍

- 从 `GraphSemantics` 构建 AccessKit 节点树：
  - 节点 role：`ListItem` 或 `Button`（可选）；名称 = 标题 + 状态；描述 = 副标题/指标。
  - 边 role：`Link` 或自定义；名称 = 源→目标 + 标签。
  - 端口 role：`Button`；名称 = 端口标签 + 方向。
- 选择变化、连线成功/失败、布局切换发出 announcement。
- 画布获得键盘焦点时，确保 AccessKit 焦点与内部焦点一致。

### 8.4 命令与迷你地图

- 命令：适应视图、放大/缩小、缩放到选中、居中节点、切换布局、导出 PNG/SVG、删除、分组。
- 迷你地图：右下角浮层，点击/拖拽移动相机；可在设置中关闭。
- 搜索定位：应用层搜索结果 → `fit_to_bounds` 或 `center_on_node`。

### 8.5 主题

- 端口颜色、状态色、边状态、卡片表面、徽标、选中/悬停/焦点环全部来自 `GraphTokens`。
- 工作流状态色与桌面端设计 token 对齐，不在 compograph 内写死颜色。

## 9. 工作流适配层（项目侧，不在 compograph）

以下内容放在 `desktop-graph`，通过 compograph 的扩展点实现：

- 工作流定义 ↔ 图数据映射：节点类型、标题、图标、指标、端口定义、边类型。
- 节点卡片模板：不同节点类型的内容块组合。
- 校验规则：DAG、端口方向、最大连接数、必填端口、重复边。
- 编辑命令与撤销：意图 → `GraphIntent` → store 事务。
- 执行态叠加：运行中、成功、失败、跳过、重试、耗时、错误摘要。
- 属性面板：选中节点/边的表单绑定。
- 布局策略：编辑态 hierarchical，执行态 hierarchical/force，模板预览用 grid。
- 持久化：工作流文档与 compograph 文档字段互转。

## 10. 兼容与实施顺序

### 10.1 破坏性变更清单

| 变更 | 影响 | 处理 |
|---|---|---|
| `PaintedNode.side` → `bounds` | host、raster、golden 测试 | 一次性替换；提供 `side()` 辅助 |
| 节点背景图裁剪改矩形 | `image.rs`、导出 | 同步修改并补测试 |
| `GraphDocument` v2 | 导入导出 | 保留 v1 读取；导出写 v2 |
| 文本测量注入 | 所有标签布局 | 默认估算保持无 host 可用 |
| 事件模型替换 | demo、宿主 | 保留 `apply_input` 适配器，逐步迁移 |

### 10.2 实施顺序

1. `cg-types`：Size2、Insets、Port*、NodeExtent。
2. `cg-graph`：NodeExtras/EdgeExtras 表、校验、文档 v2、编辑意图。
3. `cg-layout`：尺寸提供者、层次端口排序、增量布局。
4. `cg-render`：Rect 几何、富内容计划、PaintCommand 扩展、端口、文本测量、语义缩放、语义计划、迷你地图。
5. `cg-interact`：状态机、高层事件、端口命中、连线手势、边点选、键盘焦点、右键请求。
6. `host-gpui`：状态化组件、内容渲染器、AccessKit、迷你地图、命令。
7. demo 与测试更新；PNG 导出回归。
8. 上层 `desktop-graph` 接入工作流语义。

每一步保持可编译、可测试；第 1～4 步可独立于交互层先落地。

## 11. 测试与验收

### 11.1 单元与集成测试

- 几何：尺寸/端口锚点、边端点、容器 padding、缩放换算。
- 命中：端口 > 节点 > 边优先级；可变尺寸；边容差；框选节点/边。
- 交互：点击/双击/右键、拖拽阈值、连线的合法/非法/取消、自动平移、键盘导航。
- 数据：NodeExtras/EdgeExtras 增删改、校验错误码、文档 v1→v2 往返、undo/redo。
- 渲染：富内容 paint 流 golden、LOD 档位切换、文本换行/省略、PNG 导出。
- 布局：可变尺寸、端口排序、增量布局、复合容器、动画取消。
- 无障碍：语义树节点/顺序/名称、焦点同步、announcement。

### 11.2 性能预算

- 200 节点工作流：拖拽/缩放/连线预览保持目标帧率，无明显卡顿。
- 2,000 节点：平移/缩放可用，LOD 生效；端口标签按阈值隐藏。
- 10,000 节点：只读浏览可用，编辑能力可降级。
- 文本缓存命中率与内存上限有指标；布局后台分块不阻塞 UI。

### 11.3 验收标准

- 可变尺寸节点可正确布局、绘制、命中、导出。
- 节点卡片支持图标、标题、副标题、指标、徽标、状态色。
- 端口可显示、可命中、可连线；非法连线有拒绝反馈。
- 边可点选、可带标签与类型，端口端点正确。
- 键盘可完成选择、连线、删除、适应视图。
- 屏幕阅读器可读出节点/边/端口语义。
- 旧图可导入，新图可导出并恢复尺寸/端口/边元数据。
- 迷你地图可定位；大图导航可用。

## 12. 风险与开放问题

| 风险/问题 | 说明 | 建议 |
|---|---|---|
| 富内容与导出不一致 | GPUI 叠加层无法进入 PNG | 默认走 PaintCommand；叠加层仅用于交互控件并明确不导出 |
| 文本测量依赖宿主 | 内核无字体度量 | 注入 `TextMeasurer`，无宿主时用确定性估算 |
| 端口数据兼容 | 旧图无端口 | 全部可选字段 + 默认值；导入时补默认 |
| 边标签/端口标签重叠 | 密集图可读性差 | 端口标签按缩放隐藏；边标签避让/轮换；聚合边优先 |
| 交互状态机复杂 | 手势冲突（拖拽/框选/连线/平移） | 明确模式优先级与锁；写状态机测试 |
| 无障碍工作量大 | 画布语义与焦点同步 | 先节点/边/端口三层，再补 announce 与操作 |
| 上游接受度 | 修改幅度大 | 先以附加 API 落地；破坏性几何变更集中在一个版本 |
| 性能回退 | 富内容与端口增加绘制量 | LOD + 内容档位 + 文本缓存 + 空间索引；基准测试守门 |

开放问题：

1. 节点尺寸是否允许用户拖拽缩放手柄，还是只由属性面板/内容自适应决定。
2. 图标来源：图片资源、矢量路径，还是字体图标；导出如何保持一致。
3. 多边（同一对端口多条边）是否需要一等支持，还是由上层用边类型区分。
4. 端口标签与边标签的避让策略：简单阈值，还是布局级避让。
5. 富内容扩展是否允许宿主完全接管节点绘制；若允许，导出降级规则如何定义。
6. 迷你地图放在 compograph 还是仅由 host 提供；若内核提供计划，是否影响 LOD。
7. 无障碍的节点角色选择：列表项、按钮还是图形对象；不同平台屏幕阅读器行为需验证。

## 13. 修改文件索引

| 文件/目录 | 预期修改 |
|---|---|
| `crates/cg-types/src/geometry.rs` | Size2、Insets、Port*、NodeExtent、Rect 辅助 |
| `crates/cg-graph/src/store.rs` | NodeExtras/EdgeExtras 表与读写 API |
| `crates/cg-graph/src/batch.rs` | 新意图的事务与 undo 记录 |
| `crates/cg-graph/src/io/document.rs` | 文档 v2、尺寸/端口/边元数据/视图状态 |
| `crates/cg-graph/src/io/json.rs` | schema 版本与兼容读取 |
| `crates/cg-graph/src/validate.rs`（新增） | GraphRules、GraphIssue、校验实现 |
| `crates/cg-graph/src/compound.rs` | 容器尺寸与 padding 适配 |
| `crates/cg-layout/src/engine.rs` | NodeExtentProvider、间距参数 |
| `crates/cg-layout/src/hierarchical.rs` | 可变尺寸、端口排序、方向 |
| `crates/cg-layout/src/compound.rs` | 容器包围盒与 padding |
| `crates/cg-layout/src/reaction.rs` | 编辑后的增量布局策略 |
| `crates/cg-render/src/view/plans.rs` | PaintedNode.bounds、PaintedPort、PaintedNodeContent |
| `crates/cg-render/src/view/nodes.rs` | 节点几何与内容布局 |
| `crates/cg-render/src/view/edges.rs` | 端口端点、边标签、边状态 |
| `crates/cg-render/src/view/hits.rs` | 可变尺寸/端口/边的命中 |
| `crates/cg-render/src/commands.rs` | TextRun/Clip 等命令扩展 |
| `crates/cg-render/src/image.rs` | 非正方形裁剪与 fit |
| `crates/cg-render/src/label_wrap.rs` | 按宽度换行、省略、缓存 key |
| `crates/cg-render/src/lod.rs` | 内容档位与阈值 |
| `crates/cg-render/src/semantic.rs`（新增） | GraphSemantics |
| `crates/cg-render/src/minimap.rs`（新增） | MinimapPlan |
| `crates/cg-render/src/png.rs` | 富内容导出、CJK 限制说明 |
| `crates/cg-interact/src/input_machine.rs` | 状态机、事件、意图、自动平移 |
| `crates/cg-interact/src/hits.rs` | 端口/边/节点优先级 |
| `crates/cg-interact/src/edit.rs` | GraphIntent、端口连线、边元数据 |
| `crates/cg-interact/src/edge_select.rs` | 边点选与命中 |
| `crates/host-gpui/src/canvas.rs` | 状态化 GraphView、事件桥、菜单 |
| `crates/host-gpui/src/a11y.rs`（新增） | AccessKit 语义树 |
| `crates/host-gpui/src/minimap.rs`（新增） | 迷你地图组件 |
| `crates/host-gpui/src/theme.rs` | 端口/状态/卡片 token |
| `examples/compograph_demo/src/*` | 迁移到新事件模型与组件 |
