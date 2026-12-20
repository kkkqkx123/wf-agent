# 前端剩余限制设计方案

本文承接前端 UI/UX 一轮改进（提交 `update frontend uiux`）之后的剩余任务清单，给出各项的设计方案与实施状态。

## 1. 树会话 `turn.tool` 事件增补（本轮实施）

### 问题

树会话（read-only tool round）的工具行此前只展示工具名与成功标志：Rust 侧 `turn.tool` 事件仅含 `turn_id` / `node_id` / `tool_name` / `call_id` / `success` 五个字段，前端无法展开输入、输出与耗时。

### 方案

数据链路是：`wf-chat` 的只读工具轮（`readonly_tool_round`）→ `wf-api` 事件发布（`conversation/events.rs::turn_tool`）→ SSE 帧传输 → 前端 `decodeTreeTurnTool` 解码 → `TreeStreamTail` 渲染。

- 执行内核 `wf-execution-shared::single_shot::SingleShotToolExecution` 本就携带 `parameters`（模型参数）与 `ToolExecutionResult`（内联结果、错误文本、执行耗时毫秒、溢出截断标记），因此增补只是"透传"而非新采集。
- `ReadonlyToolExecution` 增补 `parameters` 字段；`turn_tool` 事件在原有五字段之外新增 `input`、`output`、`error`、`duration_ms`（毫秒）、`truncated`（仅在结果被溢出策略截断时出现）。服务端本地的 `output_path` 溢出指针绝不进入事件载荷（与 `OverflowSpill::strip_server_pointer` 的边界约束一致）。
- 前端 `TreeTurnTool` 增补同名可选字段（旧服务端帧缺省时字段缺席，解码保持宽容）；`TreeStreamTail` 将工具行升级为完整的 `ToolCallCard`，构造 `ToolCallEntry` 即可复用卡片的预览、展开、复制与耗时展示逻辑。

### 兼容性

老服务端不发新字段，老前端忽略新字段，两端均可独立升级。

## 2. 流断线 `Retry-After` 消费（本轮实施）

### 问题

速率限制握手失败（HTTP 429）时，服务端通过 `Retry-After` 头给出等待提示；`stream.ts` 的握手失败已把它解析为 `retryAfterMs`，但树会话流把它折进 `session.error` 通用错误后丢弃，重连节奏退回纯指数退避。

### 方案

- `decodeTreeEvent` 的 `session.error` 分支保留 `retryAfterMs`（可选字段，宽容解码）。
- `reconnectDelay` 增加可选的 `serverHintMs` 参数：服务端提示优先于退避曲线，但仍受 `RECONNECT_MAX_MS` 封顶（防恶意提示冻结重连），并以基线延迟为下限。
- 树会话控制器在收到 `error` 事件时暂存提示，下一次重连把它交给 `reconnectDelay`。

### 后续可选

后端如需在 `turn.failed` 帧内携带结构化重试提示（例如 LLM 上游 429 的等待时间），可在 `turn_failed` 事件元数据加 `retry_after_ms` 字段，前端在 `decodeTreeEvent` 一处扩展接入。

## 3. Insights audit 全局聚合端点（设计方案，本轮未实施）

### 现状

后端只有按执行粒度的审计端点（`GET /api/v1/executions/{id}/audit/*`），没有全局聚合；前端 `listInsightAuditReports` 诚实降级为空列表。

### 方案

- 服务层（`wf-api::audit`）：新增 `list_recent_audit_summaries(ctx, limit)`，复用执行列表服务取最近 N 个执行（含分页与目录域过滤），对每个执行调用现有 `audit_summary`，返回 `Vec<AuditSummary>`。聚合只依赖摘要（状态、来源、计数），不展开 iterations/node_executions，避免 N 次全量报告放大成本。
- 传输层（`wf-server`）：新增 `GET /api/v1/insights/audit-reports?limit=`（默认 20，上限 100），走既有 envelope 与 openapi 文档注册，随后跑 openapi-codegen 重新生成前端类型。
- 前端：`listInsightAuditReports` 改为调用该端点并映射为 `AuditReport`；空态降级保留在请求失败分支。
- 渐进式替代：若执行规模大，后续可引入专用聚合存储（审计事件直写汇总表），服务层改为读汇总表，端点形状不变。

## 4. Transcript / ComposerBar dock 化布局（设计方案，后续独立任务）

### 现状

`Transcript` 与 `ChatComposerBar` 是 flex 兄弟布局；"回到底部"按钮的 padding 预留与滚动渐隐 mask 已落地，但按钮尚未消费 composer 高度变量。

### 方案

- 容器改为 grid 单列两行：`grid-template-rows: 1fr auto`，Transcript 与 Composer 各占一行，滚动容器的 bottom padding 由"猜测高度"变为可测量的兄弟行高。
- Composer 高度状态（`composerHeight`，含拖拽调整与全屏分支）提升为共享 store 或由父组件持有，Transcript 通过 CSS 变量 `--composer-h` 消费；"回到底部"按钮 `bottom: calc(var(--composer-h) + <safe inset>)` 定位，取消 padding 预留的双源维护。
- 拖拽调高与全屏模式切换在同一变量上收敛，dock 化后 mask 渐隐逻辑不变。
- 风险：`grid` 下 `overflow` 容器需 `min-height: 0`，移动端虚拟键盘（visualViewport）对 `auto` 行高的影响需要回归验证。

## 5. 快捷键键帽统一 `formatShortcut`（本轮实施）

### 现状

`ShortcutsSettings` 设置列表与 `HelpModal` 的 Canvas / IDE 区键帽直接渲染原始绑定字符串（如 `Mod+K`），而全局区已用 `formatShortcut` 做平台化渲染（macOS 符号键帽 / 其他平台文本键帽）。

### 方案

两处展示统一改走 `formatShortcut`（仅展示层；比较 override 与默认绑定的逻辑继续用原始字符串）。Canvas / IDE 帮助条目来自共享 shortcut catalog 的 `resolvedShortcutRows`，键帽在其上做平台格式化即可。

## 6. P1 / P2 待办（本轮未实施，要点备忘）

- **会话暖切换（LRU 保留）**：会话切换目前整树重建；改为按 sessionId 保留最近若干个已加载的树会话 store 实例（LRU，容量 3–5），切换命中时跳过 snapshot 拉取仅做增量 reconcile。需要评估内存上限与流订阅生命周期（保留快照、断开流）。
- **会话 minimap**：树画布大图之上的导航缩略图；建议复用 `tree-layout` 的布局结果按比例缩小渲染，节点色沿用活跃/过期 token，不做独立布局计算。
- **版本化 onboarding**：onboarding 状态由"是否看过"升级为"看过的版本号"，版本递增时对新增能力做增量提示；存储进 preferences。
- **工具卡"摘要先行"重构**：向 design-demos 方向收敛——卡片默认只渲染一行摘要（预览 + 耗时 + 状态），正文（输入 JSON / 完整输出）全部折叠为按需展开，减少长输出的 DOM 成本。
