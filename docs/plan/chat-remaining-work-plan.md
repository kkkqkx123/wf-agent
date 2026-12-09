# 对话能力剩余任务实施方案

> 定位：把三份设计方向（上下文压缩、chat 与 tree 的依赖边界、流式与恢复）落成可执行的工程计划。每项给出当前证据、改动边界、实施步骤、验证方式与风险，不重复论证设计取舍。
>
> 本文在远程 `fc5d276` 上重新核对过代码，因此第一节先修正三份方向文档里已经不成立的判断，避免按过期结论安排工作。

## 一、校准：已经完成或已被推翻的判断

写那三份方向文档时，代码处于更早的状态。逐项回查后，以下判断需要修正：

| 方向文档中的判断 | 当前代码事实 | 依据 |
| --- | --- | --- |
| 提交队列缺失，进行中只能追加纯文本 | 队列已完整实现，支持排队、移动、编辑、删除与自动派发 | `apps/web-app/src/lib/components/chat/Composer.svelte` 的 `queue` 状态与 `ComposerQueue.svelte` |
| 三套订阅机制各自重连、策略不一 | 事件流已统一到单一原语，含票据握手、时间戳续传、指数退避、状态回调 | `apps/web-app/src/lib/api/sse.ts` 的 `openEventStream` |
| tree 被当成第四种执行类型 | 执行类型已是 `agent \| chat \| workflow`，树由会话形状派生视图种类 | `apps/web-app/src/lib/types/models.ts` 的 `SessionExecutorType`，`apps/web-app/src/lib/chat/view-kind.ts` |
| 忙碌是单个布尔，状态文案不准 | 已升级为阶段枚举，含“等待交互”，对话区按阶段出文案 | `apps/web-app/src/lib/stores/stream-run.svelte.ts` 的 `RunPhase` |
| 压缩状态对用户不可见 | 前端组件与字段已就绪，缺的是后端从不产出这些字段 | `CompactionNotice.svelte`、`CompactionMeta` |

也就是说，前端侧的方向五（运行阶段）与方向二（提交队列）已经收口，方向三只差“把树会话的订阅实现迁到统一原语”这一项重构。剩下的实质缺口只有三处，本文按缺口组织。

## 二、缺口 A：chat 的有界上下文从未接线

### 证据链

`wf-chat` 提供了完整的有界能力：`ChatSession::configure_budgets` 设定窗口与预算，`ensure_within_budget` 在请求组装时把读投影收窄到能装进预算的尾部，并返回被隐藏的消息条数。

但 `configure_budgets` 的全部调用点都在 `crates/engine/wf-chat/src/chat.rs` 的 `#[cfg(test)]` 测试里。生产链路 `crates/app/wf-api/src/chat.rs` 的 `stream` 只做 `ChatSession::new` 与 `restore`，从不配置预算；`CompactionLimits` 这个配置类型在 `wf-api` 中没有出现过一次。

后果有三层，逐层加重：

1. `ensure_within_budget` 因预算为零直接返回，front-end 的压缩提示永远拿不到 `hiddenMessageCount`，组件等于死代码。
2. 长会话的请求长度无上限增长，每轮都把全部历史发给模型，token 成本随轮次线性上升。
3. 历史一旦超过模型上下文窗口，请求会被 provider 拒绝，会话在某个轮次后**无法继续**——这是可用性缺陷，不只是成本问题。

### 目标

让 chat 会话在接近模型窗口时按预算收敛，并把“隐藏了多少条、占了多少预算”如实报给前端。默认行为必须保守：未配置预算时保持今天的无界行为，避免升级即改变既有会话的上下文。

### 改动边界

| 层 | 文件 | 改动 |
| --- | --- | --- |
| 配置 | `crates/infra/wf-config/src/processor/` 下的对话配置节 | 新增 `chat_context` 段：`enabled`（默认 false）、`budget_tokens`（默认 0，表示按模型窗口推导）、复用既有 `limits.compaction` |
| 运行时装配 | `crates/app/wf-runtime/src/bootstrap/config.rs` | 把该段解析进运行配置，随 bootstrap 注入 `ApiContext` |
| API 上下文 | `crates/app/wf-api/src/infra/context.rs` | `ApiContext` 增加一个只读的 `chat_context: ChatContextPolicy` 字段 |
| 对话链路 | `crates/app/wf-api/src/chat.rs` 的 `stream` | 若策略启用，在 `session.restore(history)` 之后调用 `configure_budgets`，再取 `ensure_within_budget()` 的返回值；本缺口只做截尾，不接 `summarize_to_fit` |
| 观测接口 | 会话级查询（`stats/summary` 或独立预算字段，另定） | 会话查询额外返回预算占用与被隐藏条数，供前端渲染；不改消息分页结构 |
| 前端 | `apps/web-app/src/lib/services/agent-loops.ts` | `toMessage` 读可选 `compaction` 字段，仅当 `hiddenMessageCount > 0` 时渲染提示；字段缺失保持静默 |

预算的默认来源按此顺序取值：显式 `budget_tokens`、按 `profile_id` 解析到的模型 `context_window_size` 的固定比例、两者都缺或解析不到则视为未启用。比例沿用 `limits.compaction` 的既有档位，不新造阈值表。chat 为无工具链路，截尾不影响工具调用，这是它比 agent 更适合先做截尾的原因。

### 实施步骤

1. 先只做“配置贯通 + 在 `stream` 里调用 `configure_budgets`”，不动任何响应结构。此时行为改变可被配置开关整体关闭，验证方式是单元测试：构造超预算历史，断言 `ensure_within_budget` 返回值大于零且请求里的消息条数下降。
2. 再补会话级观测字段。注意这一步只加会话级字段，不要改消息分页结构，否则前端所有取列表的地方都要跟着改；两个 P0 子项同一次评审一起过，避免字段返工。
3. 最后接前端：`toMessage` 读取可选字段，仅当 `hiddenMessageCount > 0` 时渲染提示。字段缺失时保持今天的静默行为，兼容旧服务端。

### 验证

- 单元测试：`wf-chat` 已有 `bounded_session_truncates_to_fitting_tail_and_keeps_history`，在其基础上补一条“预算为零时不截断”的对照。
- 集成验证：起服务后构造一段超过窗口的会话，确认第 N 轮仍能成功返回，且响应里的 `hidden_message_count` 与 `fitting_tail_len` 的差值一致。
- 前端：`vitest` 里给 `toMessage` 的映射加一条“字段缺失不渲染”的用例。

### 风险

- 最大的风险不是代码而是**语义**：会话被截尾后，用户会看到模型“忘了”早期内容。因此提示必须明确显示“已压缩 N 条更早消息”，并且提供“查看完整历史”的入口，不能静默截断。
- 树会话不受此策略影响。若把同一策略套到树上，会与树“投影路径即边界”的既有规则冲突，需要单独设计。
- 本缺口不引入 `summarize_to_fit` 的同步网关调用，避免在请求路径上增加延迟与成本；摘要归 P3。

## 三、缺口 B：线性轮次不可恢复

### 证据链

线性对话走 `POST /api/v1/chat/stream`，返回一个由 `mpsc::channel(256)` 支撑的 `ExecutionEventStream`，driver 任务通过 `with_task` 挂在流上。`ExecutionEventStream` 的 `Drop` 会 `abort` 这个任务（`crates/app/wf-api/src/infra/stream.rs`）。

这带来一个直接后果：**消费者一断线，生成立刻被取消**。刷新页面、切走标签页、网络闪断都会让这一轮的输出永久丢失，且服务端不会留下部分结果。

树会话则完全不同：`GET /chat/sessions/{id}/stream` 支持 `since` 参数做回放，replay 先补历史、subscribe 再接实时（`crates/app/wf-api/src/conversation/stream.rs`），断线重连能拿到错过的全部事件。

两者对比，差距有两层，必须按顺序解决：

1. 传输层必须允许运行在观察者离开后继续（keep 语义）。
2. 事件必须在运行期间被缓冲，才能被后来者回放。

只做第二层没有意义：任务已被 abort，缓冲里不会再有新事件。

### 目标

让线性轮次在浏览器断开后继续生成，刷新后至少能看到完整结果；有条件时再允许凭运行句柄重连拿回放增量。取消语义保持不变。

### 改动边界

复用既有 detached 会计层，不新建 `chat/run.rs` 注册表。`wf-server/src/detached.rs` 已有按 principal 配额、订阅者感知的闲置回收、`persistent` 豁免与活跃 gauge，chat 直接复用该注册表与回收器。

| 层 | 文件 | 改动 |
| --- | --- | --- |
| 取消先行 | `wf-api/src/chat.rs`、`wf-server/src/api/chat.rs` | 先给出 chat 轮次的服务端取消句柄与取消入口，再做 keep，否则 keep 会制造停不掉的后台消耗 |
| 传输 | `crates/app/wf-api/src/chat.rs` 的 `stream` | driver 任务脱离 `ExecutionEventStream` 的 `Drop abort`，挂到 `execution_tasks` 并纳入 detached 注册表做配额与回收；流只负责转发帧 |
| 缓冲与回放 | `conversation/stream.rs` 侧复用优先 | P1a 只靠消息存储收敛（`persist_messages/finish_turn` 已写全轮结果）；P1b 如需帧级重连，让 chat 增量进 `event_bus` 后复用树侧 `since` 回放语义，不另起一套序号协议；是否新增 `X-Chat-Run` 头与回放端点视 P1a 后的体验决定 |
| 前端 | `apps/web-app/src/lib/api/stream.ts`、`lib/services/streaming.ts`、`lib/chat/chat-session.svelte.ts` | 读取句柄；异常断开时按 `since` 重连；重连失败才回退到“本轮已中断”；重连实现建在按会话键隔离后的注册表接口上 |

淘汰与配额沿用 detached 的既有策略，不另定 TTL 与条数上限。句柄是能力凭证：用不可预测的随机 id，绑定会话与 principal，回放端点缺失即 404。

### 实施步骤

顺序不可颠倒：

1. 先做服务端取消：给出可独立验证的取消路径，回归用例先行。
2. 再改传输语义：driver 脱离 `Drop abort`，纳入 `execution_tasks` 与 detached 注册表。此步完成后，断线不再丢结果——即便前端还没接上，刷新后也能从消息存储看到完整的这一轮。
3. 再评估是否需要帧级回放：若消息存储收敛已满足体验，P1b 延期；否则让 chat 进 bus 并复用 `since` 回放。此步可独立用单元测试验证：追加 N 帧、按 `since=k` 回放、断言只返回 k 之后的帧且顺序一致。
4. 最后接前端：`stream-run.svelte.ts` 增加 `runHandle` 字段；`chat-session` 在 `onError` 里判断是否可重连，重连时复用同一个 store（不要重新 `start`，否则渲染状态会被清空）。前端重连依赖第五节的按会话键隔离完成。

### 验证

- 单元测试：detached 配额、回收、终态保留；如做帧回放则加追加与回放用例。
- 手工验证：发起一轮长回答，中途强制刷新页面，确认服务端任务继续（日志无 abort）、消息存储里有完整答复；如有回放端点，再开新页面用句柄回放，确认增量与最终答案一致。
- 回归：确认取消按钮仍然立即中断（用户主动取消与被动断线是两件事，不能一起放宽）。

### 风险

- keep 语义会让“关掉页面”不再停止生成，用户可能对后台仍在消耗 token 感到意外。因此取消必须先行有效，且前端要能显示“有运行在进行”。
- 缓冲占用内存，必须复用既有配额与回收，否则长时间运行会累积。
- chat 目前不向 `event_bus` 发布事件，帧级回放的前提是补上发布；补发布时注意事件量与订阅过滤，避免污染树侧订阅。

## 四、缺口 C：fork 与分支读取的能力归属

### 已经落地的部分

线性会话的 fork 已按“fork 属于 chat 通用能力”的裁决实现：

- `crates/app/wf-api/src/chat.rs` 的 `fork_session`：校验源是 chat 会话且形状为线性，读出消息序列，写入新会话记录并把形状钉为线性，逐条重新分配消息 id 与连续时间戳。源会话不被修改。
- `crates/app/wf-server/src/api/chat.rs` 的 `POST /api/v1/chat/sessions/{id}/fork`：返回新会话 id 与源会话 id。
- `apps/web-app/src/lib/services/chat-sessions.ts`：前端调用封装。
- 预览 mock 返回 409，明确“预览无法 fork”，而不是返回一个看起来成功、实际为空的会话。

这里刻意没有复用树手术里的 detach + attach：那组操作会改动原会话（摘出子树、留下 graft 记录），而 fork 的语义是**原会话保持不变**。两者语义不同，共用实现会把 fork 变成破坏性操作。

### 剩余部分

**树会话的 fork。** 线性 fork 只复制消息序列；树会话的形状存在树文档里，复制它要连同节点、边、活跃叶子、回复状态一起复制，并把所有消息 id 重新映射。建议直接复用 `ConversationTree` 的序列化结构做深拷贝加 id 重映射，而不是逐个节点重建，避免漏字段。深拷贝必须处理双写一致：先建旧消息 id 到新消息 id 的映射表，再重写全部节点 `MessageRef` 并重算消息 hash，最后拷贝消息行与树文档（含 `active_leaf`、回复状态、版本号）； graft 池拷不拷贝、默认从 `active_leaf` 还是指定源节点 fork，需在实现前定死，默认从活跃叶子 fork 并支持可选源节点参数。

fork 的一致性要求是与 fork 前状态完全一致：消息、树结构、折叠产物与摘要、分层状态都要继承，新会话打开即与源会话同屏，而不是只继承部分历史后重算。临时视图与预算按新会话重算的部分除外，但渲染结果必须一致。

**统一的分支读取外观。** 目前前端读分支有两条路径：线性会话读消息列表，树会话读路径投影。两者返回结构不同，导致对话区到处按视图种类分流。建议在 `apps/web-app/src/lib/chat/` 下引入一个会话外观层，对外暴露“当前要渲染的消息序列 + 当前分支的位置信息（含叶子 id、深度、同级信息）”，线性实现直接映射消息列表，树实现映射路径投影。实现前先确认两条后端返回的 `MessageDto` 是否同形，不等则外观层先做归一化。这一步是纯前端重构，改动集中在 controller，先覆盖只读渲染（`ChatTranscript`），再扩大迁移范围，避免长期双轨。

**前端接线。** `forkChatSession` 还没有 UI 入口。接入点建议在会话列表的会话操作菜单，成功后切到新会话。注意 fork 之后必须刷新会话列表，否则新会话不在列表里；预览 409 要有明确错误提示，不可静默失败。

## 五、前端遗留：流实例没有真正隔离

`chatStream` 是模块级单例，注释已改为“单个实例服务前台轮次，消费方必须用 `belongsTo` 门控”。这消除了误渲染，但没有消除**相互覆盖**：会话 A 正在生成时，用户在会话 B 发送消息会调用 `start`，而 `start` 会先 `stop` 掉当前运行，A 的输出随即丢失。

真正隔离需要按会话键取实例。阻碍在于引用面：`apps/web-app/src/lib/chat/chat-session.svelte.ts` 内约四十处、组件侧五个文件、`sessions.svelte.ts` 一处，共约七十个引用点。

建议做法：

1. 先在 store 层提供 `streamFor(sessionKey)` 的注册表，保留现有单例作为“前台实例”的别名，让未迁移的调用点行为不变。
2. controller 内部改为持有 `this.run`，一次性替换四十处内部引用。这一步是机械替换，风险可控，且不改变任何外部行为。
3. 组件改为从 controller 拿运行状态（多数已经在读 controller 的投影字段），逐步去掉对单例的直接依赖。
4. 最后移除单例别名。

不要试图一步到位：七十处引用一次改完，出问题时无法定位是隔离逻辑错还是迁移漏改。

与 P1 的关系：隔离先于前端重连完成，重连建在注册表接口上而非单例上。注册表允许多会话并行各持一路 SSE，`Composer` 队列仍保留给同会话的排队语义，两者分工不同：队列管同会话顺序，注册表管跨会话隔离。

## 六、实施顺序与依赖

| 阶段 | 任务 | 前置 | 可验证性 |
| --- | --- | --- | --- |
| P0 | 线性 fork（已完成） | 无 | 编译通过、单元可测 |
| P0 | chat 有界上下文：配置贯通 + 在 stream 里接入 | 无 | 单元测试可断言截尾 |
| P0 | chat 有界上下文：观测字段贯通 | 上一项（同一次评审一起过） | 接口测试 |
| P1 | chat 轮次服务端取消 | 无 | 回归可验证 |
| P1 | 线性轮次 keep 语义（断线不取消） | 服务端取消 | 手工可验证 |
| P1 | 运行缓冲与回放评估（可延期） | keep 语义 | 单元测试 |
| P2 | 流实例按会话键隔离 | 无（须先于前端重连） | 类型检查 + 单测 |
| P1 | 前端断线重连 | 回放评估 + 流隔离 | 手工可验证 |
| P2 | 树会话 fork（含折叠产物继承） | 线性 fork | 单元测试 |
| P2 | 统一分支读取外观 | 无（先只读渲染） | 类型检查 |
| P3 | 手动锚点加分段摘要（三端统一） | 有界上下文 | 已落地（含 agent/工作流创建 UI 与数组浏览器） |

P0 两项同一次评审一起过，避免字段返工。P1 必须按取消→keep→回放→重连串行，顺序颠倒会做出无用功或引入停不掉的后台任务。新增端点与配置需同步更新 openapi 与预览 mock。

## 七、本轮已落地（含第二轮补齐）

5. chat 有界上下文贯通：`ChatContextPolicy`（`enabled` 默认关闭）进 `LimitsConfig`，`wf-config` 合并校验，直连 `stream`（显式预算或模型窗口推导，未知窗口保持无界），会话级 `context-status` 端点，前端状态拉取与对话区提示；单测覆盖默认关闭、显式预算截尾上报。
6. 线性轮次 keep 与取消：driver 脱离 `Drop abort` 常驻 `execution_tasks`（同会话单飞行、跨会话隔离），服务端 `cancel` 端点，前端停止即通知服务端；帧缓冲注册表（单会话一槽、2048 帧上限、代际 guards、闲置清扫）加 `GET turn-stream?since=` 回放加直播尾巴，前端断线一次重连回同一 store（计数游标，409/404 回退刷新）。
7. 树 fork 完整继承：深拷贝树文档与 graft 池、消息 id 重映射与 hash 重算、`ops` 清空、默认活跃叶子加可选源节点；`fork_any_session` 按形状分发，`POST /fork` 增 `source_node`。
8. 树预算观测补齐：`prepare_request` 截尾计数进运行时槽，`snapshot.last_path_dropped` 输出，前端树会话同提示渲染（结构性折叠的分层摘要仍需摘要链与长会话验证，见不做事项）。
9. 前端隔离收尾：`streamFor` 注册表加 `allStreamRuns`，controller 持 `this.run`，`Transcript/Inspector/DecisionMap/BackgroundTasksBar` 改读归属实例，移除 `chatStream` 单例导出；`branch-view.ts` 外观落地并接入只读渲染；i18n 与 `schema.d.ts`、`openapi.json`、预览 mock 同步。
10. 单测补齐：`ChatTurnRegistry` 回放与代际隔离、`fork_tree` 双写一致、`cancel`、`chat_context` 合并校验、前端 `branch-view` 与注册表隔离；远端 `cargo test` 与 `cargo check` 通过。

11. 手动锚点加分段摘要三端落地：`Anchor/AnchorPosition/SeqHead` 进 `wf-types::message`，线格式统一 snake_case（与全 API 一致，kind 保持显式小驼峰）；agent 会话 `anchors/auto_head` 进 `ConversationState` 并贯通 checkpoint 快照，`replace_range_with_view` 改走统一重建（自动头加锚点摘要加 raw 尾，孤儿摘要切除不泄漏）；workflow 数组 `__msg_anchor__` 加投影重建；tree 文档 `anchors` 字段随 fork 继承（节点 id 跨 fork 稳定）；线性 chat 新开 `chat_anchor` 存储表。投影语义三端一致：历史 append-only，锚点段换摘要、空隙回退原文、丢摘要不丢历史。服务端新增 chat/agent-loop/execution 三组 anchors 端点并注册 `openapi`，`context-status` 增 `anchor_count/anchored_messages`，线性 fork 重映射锚点。前端 chat 完整 UI（transcript 徽标加 inline 创建、anchors 折叠列表、controller 状态），agent/工作流只到服务层加预览 mock。远端单测（会话 26、数组 1、线性 3、树 4）与 `cargo check` 通过；前端 588 单测与 `svelte-check` 通过。

后续已落地：agent loop 与 workflow 执行的锚点创建 UI。设计要点是 UI 全程不见 seq——创建时传消息 id（服务端在 live 会话/数组内解析为 seq），列表返回 `AnchorView`（服务端把 seq 回解为消息 id），两端共用同一套投影校验。
- 后端：`ConversationSession::message_seq_range/message_id_of_seq` 与 `message_context::{message_seq_range, message_id_of_seq}` 纯解析加单测；`anchor_loop_messages/list_loop_anchor_views` 与 `anchor_execution_messages/list_execution_anchor_views` 面；`arrays.rs` 读面（数组清单加全历史，live 优先、归档回退）；`LoopAnchorBody/ExecutionAnchorBody` 双形态（seq 或消息 id，二选一）；新增 `GET /executions/{id}/arrays` 与 `GET .../arrays/{context_id}/messages`；`openapi` 重刷。
- 前端：可注入 IO 的 `LoopAnchorStore` 加 `LoopAnchorStrip/LoopMessageAnchor` 共享组件，接入 LoopMessagesPanel、SessionInspector messages、ConversationSessionDetail messages 三个 loop 消息面；ExecutionInspector 新增 workflow 专属 `arrays` Tab（`ExecutionArraysPanel`：数组选择加消息加同一套锚点组件）；服务、mock、i18n、`schema.d.ts` 同步。
- 验证：远端会话 27、数组 21、compaction 面 1，加快照刷新与 `cargo check`；本地 `svelte-check` 0 错误，vitest 588 通过（含新增端点的 mock 覆盖）。


1. 线性会话 fork：后端 `fork_session` 与 `POST /chat/sessions/{id}/fork`、前端 `forkChatSession`、预览 mock 的明确拒绝。
2. 预览 mock 层支持纯文本端点：`rawTextBody` 标记让 `client.preview` 区分“JSON 信封里的字符串”与“真正的 text/plain 响应”，修掉工具调用 spill 端点无 mock 的缺口。
3. i18n 死键清零：压缩提示的展开/收起文案接到按钮提示上，不再悬空。
4. 前端格式与类型基线：`CompactionNotice`、`stream-run.test.ts`、`executions.ts` 通过 Prettier；全量 581 个测试通过。

## 八、不做的事及理由

- **不复用 detach + attach 实现 fork**：会改动原会话，与 fork 语义相反。
- **不把 `tree` 从新建入口里删掉**：它承担“新建树会话”的入口职责；执行类型已经收敛，删掉入口只会丢功能而不改善依赖方向。
- **不在本轮改默认的上下文预算**：改变既有会话的上下文会直接影响模型行为，必须由配置显式开启。
- **不在 Gap-A 引入同步摘要调用**：摘要归 P3，Gap-A 只做截尾。
- **不为 chat 另起一套 detached 注册表与回放协议**：复用既有配额回收与 `since` 语义，消息存储收敛优先。（本轮按此原则落地了会话级帧缓冲：复用执行任务注册表做单飞行与取消，以序号游标复用回放语义，未引入 detached 注册表。）
- **不做自动选点与自动写摘要入库，只做手动锚点加分段摘要**：自动链的决策输入只有 token 压力（阈值与块状态），无法判断哪段矛盾是用户真正在意的，自动分段退化为快照加整体替换（`single-summary` 已覆盖），徒增机械复杂度。锚点由用户指定，摘要由用户撰写（模型最多起草、不自动入库），三端复用同一投影语义（`MessageView::Compacted` 的摘要段加原文区间，历史保持 append-only）：chat-tree 以节点为锚、agent loop 与 workflow 以 seq 区间为锚（workflow 按 `message_context` 数组的 `context_id`），fork 继承锚点，阈值触发的自动链仅保留为保底安全阀。
