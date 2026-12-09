# Chat 前端 tree/chat 改造方案

> 配套问题清单见 `chat-frontend-tree-chat-issues.md`（已按代码复核更新）。本文写目标、边界、模块、步骤、验证与顺序，不贴完整实现。
> 总原则：先让**错误状态**不再产生，再让**同一概念只有一份实现**，最后才谈性能。每步独立可回滚，每步都能用 `npm test` + `npm run check` 验证。

## 一、对上一版方案的评审结论

上一版方向（先纯函数、再统一语义、最后性能）成立，但有四处需要修正，否则会按错误前提施工：

1. **「统一事件流原语含票据握手」不可行。** 服务端票据只豁免 `/api/v1/events/stream` 与 `/api/v1/pty/{id}/connect`（`crates/app/wf-server/src/api/ticket.rs` 的 `is_stream_ticket_request`），chat 会话流不在豁免表内；而本方案声明不改后端。改为：会话流继续用现有鉴权，前端抽出**重连退避 + 状态回调 + 快照对账**三件事；票据握手留作后端扩展后的可选升级。
2. **「时间戳续传」不是 tree 会话的正确性来源。** `handle_stream` 每次连接都先推 `session.snapshot`（`api/conversation.rs`），快照才是权威。改为：断线重连后以首帧快照对账，并重载选中路径；`since` 只在需要减少快照体积时再引入。
3. **证据需修正。** `TreeCanvas` 的预览与全屏共享同一个 `layout`（重复的是 SVG 标记）；`tree.changed` 已有版本比对；`leaves` 已是派生。改造点相应收敛为「抽纯函数 + 合并标记」。
4. **优先级错配。** 上一版把「校验收敛」排最后，但 `runWorkflow` 在 `run.start` 之后才校验，失败会让该会话 `run.active` 永久为真、再也发不出消息（P0）。校验单入口必须前置到第一步。

## 二、目标与边界

* 目标：错误落点与卡死状态归零；transcript 单实现；分支导航可单测；树会话刷新成本与弱网行为可控；总控按职责分层。
* 范围：仅前端 `routes/chat`、`lib/chat`、`components/chat`、`services/conversation-tree`、`stores/stream-run`。
* 不做：后端接口与消息/树文档结构、执行器语义、布局算法替换（只抽函数）、transcript 虚拟化、工作流表单重构。

## 三、模块划分（新增，全部纯函数优先）

| 模块 | 职责 | 可测点 |
| --- | --- | --- |
| `lib/chat/branch-nav.ts` | 同级节点、预览偏移、脏同级、叶判定 | 同级计算、偏移判定、脏标记传递 |
| `lib/chat/tree-layout.ts` | 深度表、路径集、列式布局、画布尺寸 | 环状父链、孤儿节点、列高 |
| `lib/chat/transcript-view.ts` | 统一 transcript 模型：消息、分支位置、加载/错误/空、上下文隐藏、锚点标记（展示位 + 创建目标） | 线性映射、树映射、锚点归属、空态 |
| `lib/chat/send-guard.ts` | 单入口互斥判定（空文本、模型、工作流、图片、附件、运行中） | 四执行器各一条互斥，返回首个阻断原因 |
| `lib/chat/stream-backoff.ts` | 重连延迟（指数 + 抖动 + 上限） | 单调性、上限、抖动边界 |
| `lib/chat/composer-images.ts` | 图片名缓存与 wire payload 映射 | data URL 解析、回退命名 |
| `lib/chat/session-anchors.svelte.ts` | 锚点状态与增删刷新 | 目标解析失败提示 |
| `lib/chat/session-recap.svelte.ts` | 回顾与自动标题的票据/取消/门槛（后续） | 票据失效丢弃 |

组件侧：`Transcript.svelte`（统一骨架：上下文提示、锚点列表、滚动体、锚点行与创建、尾部插槽）+ `LinearStreamTail.svelte` + `TreeStreamTail.svelte`。`ChatTranscript.svelte` / `TreeTranscript.svelte` 删除。

## 四、交互语义（写进界面，不只是写进代码）

* 点击画布节点 = 预览，发送即长在预览节点下。
* 点击分支条 = 切换生效叶。
* 预览偏离生效叶时：分支条常驻提示「预览中：<节点>，发送将在此节点下继续」，composer 上方复述一次。
* 发送失败或会话切换：预览回落到生效叶，不保留过期预览。
* 树会话与线性会话共享同一套锚点、交互提示、停止按钮、回顾行，差异只在尾部与分支位置。

## 五、步骤

1. **纯函数与单入口**：新增上表前五个模块与单测；`send-guard` 接入 `sendText` 与 `runWorkflow`，并把 `run.start` 移到校验之后（修 P0 卡死）。
2. **树会话补齐**：`session-anchors` 抽出并让 tree 走到同一套锚点（展示 + 创建，按节点定位）；交互提示与停止按钮回到统一 transcript；预览回落。
3. **transcript 统一**：`transcript-view` 产出统一模型，`Transcript` + 两条尾部替换两个旧组件，删除死代码与硬编码文案。
4. **订阅与刷新**：退避重连、重连后快照对账并重载路径、快照与路径并行、`dirty.changed` 版本判定。
5. **总控瘦身**：`composer-images`、`session-anchors` 移出控制器，控制器只保留选中、视图种类、发送流水线与装配；`recap`/`title` 依赖正在跑的流与回顾门槛，暂留控制器，待发送流水线独立后再迁出。

## 六、验证

* `cd apps/web-app && npm test`：既有 588 条全绿 + 新增纯函数用例。
* `cd apps/web-app && npm run check`：svelte-check 0 error。
* `cd apps/web-app && npm run lint:i18n`：新增文案进 `messages/fragments`，无硬编码残留。
* 手工：树会话建锚点、审批提示可见、预览下发送落在预览节点、发送失败预览回落、弱网重连退避（网络面板观测量级递增）、工作流变量校验失败后仍可继续发送。

### 预览夹具（`npm run dev:preview`）

改造引入的几条路径原先在预览里跑不出来，夹具已补齐：

* `conversationTreeBranches`：每个叶子一条独立路径。此前所有叶子共用生效叶的路径，预览 `node-2b` 会看到 `node-3` 的消息——正是「预览指针」要解决的错觉，夹具自己先犯了。
* `dirty.changed` 帧携带服务端同款 `nodes` 全量 stale 列表（`total` / `other_branches` 齐备），`tree-session` 的本地重绘路径才有输入。
* 失败注入：消息以 `!fail` 开头 → `POST /turns` 直接 500（演练「发送失败 → 预览回落到生效叶」）；以 `!abort` 开头 → 流内 `turn.started` 后直接 `turn.failed`，无 delta。
* 锚点预置一条 `messageRange`（渲染在消息下）、一条 `treeNode`（只有树形态能定位），锚点表随 `resetConversationTreePreview` 重置。

## 七、落地状态

| 步骤 | 代码 | 状态 |
| --- | --- | --- |
| 纯函数与单入口 | `lib/chat/branch-nav.ts`、`tree-layout.ts`、`transcript-view.ts`、`send-guard.ts`、`stream-backoff.ts` + 同名 `.test.ts` | 完成 |
| 树会话补齐 | `session-anchors.svelte.ts`；`tree-session` 的预览回落；统一 transcript 承载交互提示与停止按钮 | 完成 |
| transcript 统一 | `components/chat/Transcript.svelte` + `LinearStreamTail.svelte` + `TreeStreamTail.svelte`；删除 `ChatTranscript.svelte`、`TreeTranscript.svelte`，`branch-view.ts` 薄外壳并入 `transcript-view.ts` | 完成 |
| 订阅与刷新 | `tree-session` 退避重连、首帧快照对账、快照与路径并行、`dirty.changed` 本地重绘 | 完成 |
| 总控瘦身 | `composer-images.ts`、`session-anchors.svelte.ts` 移出控制器 | 部分完成（`recap`/`title` 留待下一步） |

验证结果：`npm test` 641 通过（新增 53 条用例）、`npm run check` 0 error、`npm run lint:i18n` 通过、`npm run build:preview` 通过。
