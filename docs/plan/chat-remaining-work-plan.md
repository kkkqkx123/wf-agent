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
| 对话链路 | `crates/app/wf-api/src/chat.rs` 的 `stream` | 若策略启用，在 `session.restore(history)` 之后调用 `configure_budgets`，再取 `ensure_within_budget()` 的返回值 |
| 观测接口 | `crates/app/wf-api/src/agent/agent_message.rs` 的 `conversation_history` 与 `wf-server` 的 `handle_conversation` | 会话查询额外返回预算占用与被隐藏条数，供前端渲染 |
| 前端 | `apps/web-app/src/lib/services/agent-loops.ts` | 解析新增字段，挂到首条仍在视图内的消息上 |

预算的默认来源建议按此顺序取值：显式 `budget_tokens`、模型 `context_window_size` 的固定比例、两者都缺则视为未启用。比例沿用 `limits.compaction` 的既有档位，不新造阈值表。

### 实施步骤

1. 先只做“配置贯通 + 在 `stream` 里调用 `configure_budgets`”，不动任何响应结构。此时行为改变可被配置开关整体关闭，验证方式是单元测试：构造超预算历史，断言 `ensure_within_budget` 返回值大于零且请求里的消息条数下降。
2. 再补 `conversation_history` 的观测字段。注意这一步要给 `MessageStorageMetadata` 之外的响应加字段，不要改分页结构，否则前端所有取列表的地方都要跟着改。
3. 最后接前端：`toMessage` 读取可选字段，仅当 `hiddenMessageCount > 0` 时渲染提示。字段缺失时保持今天的静默行为，兼容旧服务端。

### 验证

- 单元测试：`wf-chat` 已有 `bounded_session_truncates_to_fitting_tail_and_keeps_history`，在其基础上补一条“预算为零时不截断”的对照。
- 集成验证：起服务后构造一段超过窗口的会话，确认第 N 轮仍能成功返回，且响应里的 `hidden_message_count` 与 `fitting_tail_len` 的差值一致。
- 前端：`vitest` 里给 `toMessage` 的映射加一条“字段缺失不渲染”的用例。

### 风险

- 最大的风险不是代码而是**语义**：会话被截尾后，用户会看到模型“忘了”早期内容。因此提示必须明确显示“已压缩 N 条更早消息”，并且提供“查看完整历史”的入口，不能静默截断。
- 树会话不受此策略影响。若把同一策略套到树上，会与树“投影路径即边界”的既有规则冲突，需要单独设计。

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

让线性轮次在浏览器断开后继续生成，并允许客户端凭运行句柄重新接上，拿到已产生的全部增量与最终结果。

### 改动边界

| 层 | 文件 | 改动 |
| --- | --- | --- |
| 运行注册表 | 新增 `crates/app/wf-api/src/chat/run.rs` | 句柄到缓冲的映射：追加事件、按序号回放、终态标记、按 TTL 与条数上限淘汰 |
| 传输 | `crates/app/wf-api/src/chat.rs` 的 `stream` | 生成运行句柄；driver 不再被 `Drop` abort；每帧同时写入缓冲 |
| 协议 | `wf-server` 的 `handle_chat_stream` | 响应头带 `X-Chat-Run`；新增 `GET /api/v1/chat/runs/{run}/stream?since=` |
| 前端 | `apps/web-app/src/lib/api/stream.ts`、`lib/services/streaming.ts`、`lib/chat/chat-session.svelte.ts` | 读取句柄；异常断开时按 `since` 重连；重连失败才回退到“本轮已中断” |

运行注册表要挂到 `ApiContext`，与既有的 `execution_tasks` 同级，这样 `shutdown` 能一并清理。淘汰策略建议：终态后保留固定时长（例如五分钟），未终态按最后活跃时间淘汰，并设全局条数上限防止内存无界。

### 实施步骤

顺序不可颠倒：

1. 先改传输语义：`stream` 里改用不 abort 的驱动方式，并订阅 `ExecutionTaskRegistry` 以便进程退出时收敛。此步完成后，断线不再丢结果——即便前端还没接上，刷新后也能从消息存储看到完整的这一轮。
2. 再加缓冲与句柄：写入端旁路到注册表，新增回放端点。此步可独立用单元测试验证：追加 N 帧、按 `since=k` 回放、断言只返回 k 之后的帧且顺序一致。
3. 最后接前端：`stream-run.svelte.ts` 增加 `runHandle` 字段；`chat-session` 在 `onError` 里判断是否可重连，重连时复用同一个 store（不要重新 `start`，否则渲染状态会被清空）。

### 验证

- 单元测试：注册表的追加、回放、终态保留与淘汰。
- 手工验证：发起一轮长回答，中途强制刷新页面，确认服务端任务继续（日志无 abort）、消息存储里有完整答复；再开新页面用句柄回放，确认增量与最终答案一致。
- 回归：确认取消按钮仍然立即中断（用户主动取消与被动断线是两件事，不能一起放宽）。

### 风险

- keep 语义会让“关掉页面”不再停止生成，用户可能对后台仍在消耗 token 感到意外。因此取消必须仍然有效，且前端要能显示“有运行在进行”。
- 缓冲占用内存，必须有上限与淘汰，否则长时间运行会累积。
- 句柄是能力凭证，不能猜。建议用不可预测的随机 id，并在回放端点校验其存在性，缺失即 404。

## 四、缺口 C：fork 与分支读取的能力归属

### 已经落地的部分

线性会话的 fork 已按“fork 属于 chat 通用能力”的裁决实现：

- `crates/app/wf-api/src/chat.rs` 的 `fork_session`：校验源是 chat 会话且形状为线性，读出消息序列，写入新会话记录并把形状钉为线性，逐条重新分配消息 id 与连续时间戳。源会话不被修改。
- `crates/app/wf-server/src/api/chat.rs` 的 `POST /api/v1/chat/sessions/{id}/fork`：返回新会话 id 与源会话 id。
- `apps/web-app/src/lib/services/chat-sessions.ts`：前端调用封装。
- 预览 mock 返回 409，明确“预览无法 fork”，而不是返回一个看起来成功、实际为空的会话。

这里刻意没有复用树手术里的 detach + attach：那组操作会改动原会话（摘出子树、留下 graft 记录），而 fork 的语义是**原会话保持不变**。两者语义不同，共用实现会把 fork 变成破坏性操作。

### 剩余部分

**树会话的 fork。** 线性 fork 只复制消息序列；树会话的形状存在树文档里，复制它要连同节点、边、活跃叶子、回复状态一起复制，并把所有消息 id 重新映射。建议直接复用 `ConversationTree` 的序列化结构做深拷贝加 id 重映射，而不是逐个节点重建，避免漏字段。

**统一的分支读取外观。** 目前前端读分支有两条路径：线性会话读消息列表，树会话读路径投影。两者返回结构不同，导致对话区到处按视图种类分流。建议在 `apps/web-app/src/lib/chat/` 下引入一个会话外观层，对外只暴露“当前要渲染的消息序列 + 当前分支的位置信息”，线性实现直接映射消息列表，树实现映射路径投影。这一步是纯前端重构，改动集中在 controller，可先只让新增代码走新外观，逐步迁移旧调用。

**前端接线。** `forkChatSession` 还没有 UI 入口。接入点建议在会话列表的会话操作菜单，成功后切到新会话。注意 fork 之后必须刷新会话列表，否则新会话不在列表里。

## 五、前端遗留：流实例没有真正隔离

`chatStream` 是模块级单例，注释已改为“单个实例服务前台轮次，消费方必须用 `belongsTo` 门控”。这消除了误渲染，但没有消除**相互覆盖**：会话 A 正在生成时，用户在会话 B 发送消息会调用 `start`，而 `start` 会先 `stop` 掉当前运行，A 的输出随即丢失。

真正隔离需要按会话键取实例。阻碍在于引用面：`apps/web-app/src/lib/chat/chat-session.svelte.ts` 内约四十处、组件侧五个文件、`sessions.svelte.ts` 一处，共约七十个引用点。

建议做法：

1. 先在 store 层提供 `streamFor(sessionKey)` 的注册表，保留现有单例作为“前台实例”的别名，让未迁移的调用点行为不变。
2. controller 内部改为持有 `this.run`，一次性替换四十处内部引用。这一步是机械替换，风险可控，且不改变任何外部行为。
3. 组件改为从 controller 拿运行状态（多数已经在读 controller 的投影字段），逐步去掉对单例的直接依赖。
4. 最后移除单例别名。

不要试图一步到位：七十处引用一次改完，出问题时无法定位是隔离逻辑错还是迁移漏改。

## 六、实施顺序与依赖

| 阶段 | 任务 | 前置 | 可验证性 |
| --- | --- | --- | --- |
| P0 | 线性 fork（已完成） | 无 | 编译通过、单元可测 |
| P0 | chat 有界上下文：配置贯通 + 在 stream 里接入 | 无 | 单元测试可断言截尾 |
| P0 | chat 有界上下文：观测字段贯通 | 上一项 | 接口测试 |
| P1 | 线性轮次 keep 语义（断线不取消） | 无 | 手工可验证 |
| P1 | 运行缓冲与回放端点 | keep 语义 | 单元测试 |
| P1 | 前端断线重连 | 回放端点 | 手工可验证 |
| P2 | 流实例按会话键隔离 | 无 | 类型检查 + 单测 |
| P2 | 树会话 fork | 线性 fork | 单元测试 |
| P2 | 统一分支读取外观 | 无 | 类型检查 |
| P3 | 树的结构性折叠、分层摘要 | 有界上下文 | 需真实长会话 |

P0 两项互不依赖，可并行。P1 三步必须串行，顺序颠倒会做出无用功。

## 七、本轮已落地

1. 线性会话 fork：后端 `fork_session` 与 `POST /chat/sessions/{id}/fork`、前端 `forkChatSession`、预览 mock 的明确拒绝。
2. 预览 mock 层支持纯文本端点：`rawTextBody` 标记让 `client.preview` 区分“JSON 信封里的字符串”与“真正的 text/plain 响应”，修掉工具调用 spill 端点无 mock 的缺口。
3. i18n 死键清零：压缩提示的展开/收起文案接到按钮提示上，不再悬空。
4. 前端格式与类型基线：`CompactionNotice`、`stream-run.test.ts`、`executions.ts` 通过 Prettier；全量 581 个测试通过。

## 八、不做的事及理由

- **不复用 detach + attach 实现 fork**：会改动原会话，与 fork 语义相反。
- **不把 `tree` 从新建入口里删掉**：它承担“新建树会话”的入口职责；执行类型已经收敛，删掉入口只会丢功能而不改善依赖方向。
- **不在本轮改默认的上下文预算**：改变既有会话的上下文会直接影响模型行为，必须由配置显式开启。
