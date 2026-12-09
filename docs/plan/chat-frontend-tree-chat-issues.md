# Chat 前端 tree/chat 问题清单

> 范围：`apps/web-app/src/routes/chat/`、`lib/chat/`、`lib/components/chat/`、`lib/services/conversation-tree.ts`、`lib/stores/stream-run.svelte.ts`。
> 方法：以当前代码为准逐项核对，不沿用过期结论。只记录问题与证据，修改方向另见配套改造方案。

## 1. 总控过大，职责与时序隐式

* 现象：`lib/chat/chat-session.svelte.ts` 的 `ChatSessionController` 约 1600 行，集中承担选中与地址同步、线性 transcript、tree 委托、实时流投影、小地图、交互轮询、锚点、回顾与标题、图片名缓存、一次性作用域、工作流表单、斜杠命令十二类职责，文件内有十二个 `$effect`。
* 证据：选中变化同时触发清 transcript、重载循环图、开关 tree 流、重读交互四条 `effect`，执行顺序依赖框架调度；投影节拍每 200 毫秒拷贝一次实时工具列表供小地图消费。
* 影响：改动任一职责都可能扰动会话切换时序；竞态只能靠 `resetKey/activity` 等渲染层补救掩盖，问题定位困难。
* 判定：必须拆分。

## 2. Transcript 双轨分裂，tree 功能缺口

* 现象：`ChatTranscript.svelte`（约 340 行，全功能）与 `TreeTranscript.svelte`（约 80 行，极简）各自渲染，`+page.svelte` 按视图种类二选一。
* 证据：锚点创建与展示、追问交互提示、工具分组、回顾行只在 `ChatTranscript` 存在；`TreeTranscript` 只有气泡加流式尾加工具徽标。反过来 `ChatTranscript` 内仍残留对 `tree.snapshot.last_path_dropped` 的分支，说明抽象没有收敛。
* 影响：同一概念（消息、锚点、交互、实时尾）在两种视图下行为不一致；tree 会话的锚点与交互体验缺失；后续任何 transcript 能力都要做两遍。
* 判定：必须统一。

## 3. 分支读取外观过薄，导航语义旁落

* 现象：`lib/chat/branch-view.ts` 仅包装消息列表加分支位置（叶子、深度、同级数），无导航行为。
* 证据：真正的分支切换在 `TreeBranchBar` 直接读 `tree.leaves` 并调用 `setActiveLeaf`，`branchView.siblingCount` 只用于展示；预览与生效是两套指针，切换逻辑散在组件与 store。
* 影响：分支导航不可测、不可复用；同级切换、叶子激活、预览三者关系只存在于组件实现中。
* 判定：必须增强。

## 4. 预览与生效双指针心智负担重

* 现象：`TreeSessionStore` 同时维护 `selectedNodeId`（预览与下轮父节点）与 `activeLeaf`（生效分支），`TreeCanvas` 点击只改预览，`TreeBranchBar` 点击改生效。
* 证据：`selectNode` 只加载路径不改生效叶；`send` 默认以预览节点为父；composer 下方用弱提示“正在某节点下回复”区分两者。
* 影响：用户容易在预览分支上发送，却以为发送在生效分支上；切会话与发送失败时的回退语义不明确。
* 判定：必须收敛交互语义，保留双指针但让视图明确表达两者差异。

## 5. Tree 画布布局原始，大树不可读

* 现象：`TreeCanvas.svelte` 按深度分列、按序号堆叠，固定步长排布，无避让与边路由。
* 证据：横坐标为深度乘固定宽度，纵坐标为同列序号乘固定高度；预览小图与全屏大图两套图形重复实现；深度、路径、布局全写在组件内联派生中。
* 影响：节点稍多即重叠飞线；布局逻辑无法单测；后续加缩放、折叠、搜索都要改组件。
* 判定：按需改进，先抽纯函数，再换布局算法。

## 6. tree 全量刷新频繁，大树昂贵

* 现象：`TreeSessionStore` 在轮次完成、树变更、脏标记变更时都走全量 `refresh`（重读快照加选中路径）。
* 证据：`scheduleRefresh` 只是微任务合并，不能减少单次刷新内的两次网络往返；`subscribeTreeSession` 断线后固定两秒重连，无退避与状态回调。
* 影响：大树下每次编辑都拉全量快照与路径；弱网下重连风暴与旧会话事件串台风险仍在（目前靠 `sessionId` 比对与 `token` 丢弃，正确但脆弱）。
* 判定：必须优化，先加增量语义与退避，后做虚拟化。

## 7. 执行器与视图双轨，校验散落

* 现象：草稿用 `executionType`（含 `tree` 入口），已打开会话用 `viewKind` 强制覆盖；`lockExecutionType` 由是否有选中决定。
* 证据：`sendText` 与 `runWorkflow` 各做一次图片与附件互斥校验；`fencedScope` 只对 agent 生效但清零逻辑散在发送路径；工作流变量加载失败时静默清空声明，下次发送重新拉取。
* 影响：同一规则两处实现易分叉；切换会话时选择器可见闪变；表单校验失败的反馈路径不统一。
* 判定：建议收敛，优先级低于前四项。

## 8. 已被推翻的旧判断

* 流实例单例覆盖问题已解决：`stream-run.svelte.ts` 已是按会话键隔离的 `streamFor` 注册表加 `allStreamRuns` 聚合，controller 持有 `this.run`，不存在跨会话 `start` 踢掉前台运行的情况。
* 视图种类建模正确：`tree` 是 `chat` 执行器加 `tree` 形状，不是第四执行器；`view-kind.ts` 的未知形状回落线性是刻意的保守行为，不是缺陷。
* 线性 `fork`、树 `fork`、锚点、上下文预算提示均已按剩余工作计划落地，不在本文问题范围内。
