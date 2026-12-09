# Chat 前端 tree/chat 问题清单

> 范围：`apps/web-app/src/routes/chat/`、`lib/chat/`、`lib/components/chat/`、`lib/services/conversation-tree.ts`、`lib/stores/stream-run.svelte.ts`。
> 方法：以 `bf90723` 快照的代码逐条复核，标注证据位置与严重度。**只写问题与证据，修改方向见配套改造方案。**
> 严重度：P0 = 会产生错误状态或数据错觉，必须先修；P1 = 结构性缺陷，改一次就能省后续多轮；P2 = 可维护性/性能，按需。
> 本清单记录**改造前**的代码状态，用于说明为什么改；改完之后的代码落到哪一步，见配套方案的「落地状态」。

## 1. 总控过大，职责与时序隐式

* 现象：`lib/chat/chat-session.svelte.ts` 的 `ChatSessionController` 1623 行，构造函数里 11 个 `$effect`（291/301/314/327/359/381/389/398/417/448/455 行），承担选中与地址同步、线性 transcript、tree 委托、实时流投影、小地图、交互轮询、锚点、回顾与标题、图片名缓存、一次性作用域、工作流表单、斜杠命令。
* 证据：选中变化同时命中 291（清组/清回顾/清作用域/重新拉锚点）、398（清交互、重载 transcript）、417（探测 shape）、455（开关 tree 流）四条 effect；314 行的投影节拍每 200 毫秒 `[...this.run.tools]` 拷贝一次。
* 影响：会话切换时序由框架调度决定，`resetKey/activity` 只能补救渲染，不能补救请求顺序。
* 判定：拆分。P1。

## 2. Transcript 双轨分裂，tree 能力缺口（含死代码）

* 现象：`ChatTranscript.svelte`（340 行）与 `TreeTranscript.svelte`（82 行）各自渲染，`+page.svelte` 47-51 行按 `viewKind` 二选一。
* 证据：锚点列表、锚点行与创建入口、交互提示、工具分组、回顾行、token 用量、停止按钮只在 `ChatTranscript`；`TreeTranscript` 只有气泡、流式尾、工具徽标，且 55 行硬编码英文 "Waiting for the branch response"（未走 i18n）。
* 证据（反向）：`ChatTranscript` 64-74 行的 `last_path_dropped` 分支、116-121 行的 `treeMessageTarget`/`treeAnchorByNode` 判定，在 tree 会话里根本不会执行——tree 会话走 `TreeTranscript`，这三处是死代码。
* 后果清单：tree 会话看不到锚点、建不了锚点、看不到 `InteractionPrompt`（审批/追问）、没有停止按钮（只能靠 composer）、没有回顾行。
* 判定：统一成一个 transcript + 两条尾部。P0（tree 会话当前缺少交互确认入口，属于功能缺失）。

## 3. 分支读取外观过薄，导航语义旁落

* 现象：`lib/chat/branch-view.ts`（63 行）只做「消息数组 + 分支位置」包装，`siblingCount` 由 controller 517-529 行就地算出，`TreeBranchBar` 56-60 行直接读 `tree.leaves` 并调 `setActiveLeaf`。
* 证据：同级叶子、预览偏移、脏标记判定分别散在 controller、bar、canvas 三处；`branchView.branch.siblingCount` 仅用于展示，没有任何调用方用它做导航。
* 影响：分支导航不可单测；三处各自演进，判定口径会出现分叉。
* 判定：把导航查询做成纯函数，外观层只做委托。P1。

## 4. 预览与生效双指针，语义只写在代码里

* 现象：`tree-session.svelte.ts` 同时维护 `selectedNodeId`（预览 + 下一轮父节点，113 行）与 `activeLeaf`（生效分支，132 行派生自快照）。
* 证据：`selectNode` 153-161 行只换路径不改生效叶；`send` 397 行以 `selectedNodeId` 作父；`setActiveLeaf` 438-450 行同时改两者；发送失败（414-417 行）只写 `error`，`selectedNodeId` 保持不动，过期预览留在界面上。
* 证据（界面）：唯一的区分提示是 `TreeBranchBar` 49-53 行标题行里一句 `replying under {id}`，composer 输入框旁没有任何复述；原清单说「composer 下方弱提示」，实际位置在分支条。
* 影响：用户以为在生效分支上发问，实际长在预览节点下；失败后继续发送会继续长在过期预览下。
* 判定：保留双指针，但把「偏移」变成模型字段并在多处显式呈现；失败与会话切换回落到生效叶。P0（发送落点错误）。

## 5. Tree 画布布局内联，标记重复

* 现象：`TreeCanvas.svelte`（265 行）按深度分列、同列按序号堆叠，步长写死 190/76（56-78 行），深度表（22-37 行）与生效路径（39-48 行）也在组件内。
* 证据（修正）：预览小图与全屏大图**共享同一个 `layout`**（115/196 行都取 `layout`），重复的是 SVG 标记（120-148 行 vs 202-246 行）与节点宽高（120 vs 150），不是布局算法。
* 影响：布局不可单测；改一处尺寸要同步两段标记。
* 判定：抽 `tree-layout` 纯函数 + 合并标记。P2。

## 6. tree 订阅与刷新：退避缺失、快照未对账

* 现象：`tree-session.svelte.ts` 267-289 行每次断线固定 2 秒重连，无退避、无抖动、无尝试计数；`apply` 的 `snapshot` 分支（293-308 行）只覆盖快照，不重载路径。
* 证据：`tree.changed` 347-349 行**已有**版本比对（原清单说「树变更都走全量 refresh」，这一条不成立）；`dirty.changed` 350-352 行拿到 version 却无条件刷新；`load`（218-247 行）先 `fetchTreeSnapshot` 再 `await loadPath`，两次网络往返串行。
* 证据（服务端）：`handle_stream` 每次连接都先推 `session.snapshot`（`crates/app/wf-server/src/api/conversation.rs` 1011-1033 行），所以断线后靠首帧快照对账比「时间戳续传」更准确；`since` 参数存在但不是正确性来源。
* 影响：弱网下重连风暴；重连后快照前进、路径滞后，transcript 与树不一致直到下一次 refresh。
* 判定：加退避 + 快照对账 + 并行加载 + `dirty.changed` 版本判定。P1。

## 7. 校验散落，workflow 在 start 之后才校验（功能缺陷）

* 现象：`sendText` 724-786 行做一轮校验，`runWorkflow` 1483-1523 行再做一轮（图片互斥重复实现）；`runWorkflow` 1487 行先 `this.run.start(...)` 再检查 `workflowId`（1491 行）、`workflowJsonError`（1498 行）、`validateWorkflowInput`（1519 行）。
* 证据：任一校验失败即 `return`，此时 run store 已被 start（`active=true`、定时器已建），没有对应的 complete/fail——该会话的 `run.active` 永久为真，composer 与发送路径全部被 `run.active` 拦住。
* 证据（作用域）：`fencedScope` 的清零分布在 sendText 775 行、会话切换 effect 296 行、`runAgent` 1251-1252 行三处。
* 影响：工作流变量校验失败一次，当前会话再也发不出消息，只能刷新页面。
* 判定：校验收成单入口，且必须在 `run.start` 之前。P0。

## 8. 已被推翻或修正的旧判断

* 流实例单例覆盖问题已解决：`stream-run.svelte.ts` 344-356 行是按会话键的 `streamFor` 注册表 + `allStreamRuns`，controller 246 行持 `this.run`，不存在跨会话踢掉前台运行。
* 视图种类建模正确：`tree` 是 chat 执行器 + tree 形状（`view-kind.ts` 20-27 行），未知形状回落线性是保守行为。
* 「十二个 `$effect`」应为 11 个；「TreeCanvas 预览与全屏两套布局」不成立（共享 `layout`，重复的是标记）；「树变更无版本判定」不成立（`tree.changed` 有判定，缺的是 `dirty.changed`）。
* 线性 `fork`、树 `fork`、锚点、上下文预算提示均已落地，不在本文范围。
* 小项：`streamFor('new')` 的裸字面量出现在 `ChatTranscript`/`DecisionMap`/`ChatInspectorPanel` 三处，未复用 `NEW_SESSION` 常量；`TreeTranscript` 的一条英文文案未走 i18n。统一 transcript 时一并消除。
