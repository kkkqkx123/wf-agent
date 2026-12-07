# Tree 执行类型的实现与交互合理化

> 对象：engine 层 `tree`（`Chat + SessionShape::Tree`）在前端与 TUI 的交互。
> 结论先行：engine 分层合理；不一致集中在前端类型口径与 TUI 能力不对等。本轮收敛前端口径，TUI 写能力与后端筛选留作后续。

## 一、现状

* 后端只有三执行器：`ExecutionType::{Agent, Workflow, Chat}`（`wf-types/execution/hierarchy.rs`）。
  `tree` 是 `Chat` 下的 `SessionShape::Tree`（`wf-types/conversation/tree.rs`），与 `Linear` 写一次互斥
  （`wf-api/conversation/store.rs:pin_session_shape/require_tree_shape/require_linear_shape`）。
* 纯逻辑在 `wf-chat/tree/`（digest/dirty/projection/surgery/step/adopt/invariants），驱动在
  `wf-api/conversation/`（turn/step/surgery/query/events/stream），读侧只有快照、路径、脏标三视图。
* 前端以 `view-kind.ts:conversationViewKind()` 为唯一映射：`agent/workflow` 直通，`chat + shape` 决定 `chat/tree`。
  新建意图用 `ChatExecutionType`（四值），已打开实例用 `ConversationViewKind`（四值）。
* TUI 的会话树浏览器（`wf-tui/session_tree.rs + tui/tab_branch.rs`）已能读树快照并跳头，
  但不能发起树轮次、单步与手术。

## 二、问题清单

1. 默认执行偏好丢 `tree`：`ChatExecutionPreference` 只有三值，`ExecutionTypePicker` 却有四项。
   用户选一次 `tree` 后无法将其存为默认，下次新建回落到旧偏好。
2. 备份校验同病：`BackupChatExecution` 三值，含 `tree` 的备份被直接拒绝。
3. 设置页缺 `tree` 选项：`CHAT_EXECUTION_OPTIONS` 只有三项，与 composer 不一致。
4. 新建草稿的执行器回落错误：`ChatSessionController.sessionExecutor` 在无选中会话时把
   `chat/tree` 草稿回落为 `agent`，应回落为 `chat`（`tree` 本就是 `chat` 执行器）。
5. 选择器注释过时：`ExecutionTypePicker.svelte` 头注释只提 Agent/Chat/Workflow，未提 Tree。
6. TUI 写能力缺失（后续）：树会话在 TUI 内只读，无轮次、单步、手术发起与流式跟随。
7. 后端按形状筛选缺失（后续）：执行列表按 `execution_type` 过滤无法区分线性与树，需形状维度。

## 三、修改方案

本次只做 1-5，前端范围，不改后端语义与持久化，不改 TUI。

* F1：`ChatExecutionPreference` 与 `BackupChatExecution` 增加 `tree`，放行已存偏好与备份导入。
* F2：设置页增加 `tree` 选项，复用既有 `chat.executionTypePicker.labelTree` 文案，不新增 i18n 键。
* F3：`sessionExecutor` 回落改为 `workflow ? workflow : chat`，使新建 `chat/tree` 草稿的执行器正确。
* F4：选择器注释补 Tree 说明。
* 后续（不在本轮）：TUI 树写能力、执行列表形状筛选、graft/step 复杂度收敛评估。

## 四、验收

* 新建页选择 `tree` 后可存为默认，刷新后保持；旧三值偏好与备份不受影响。
* 含 `tree` 的备份可导入，不再报 `Invalid preferences.chatExecutionType`。
* 无选中会话且执行类型为 `chat/tree` 时，`sessionExecutor` 为 `chat`。
* 前端相关单测通过。

## 五、执行记录

* F1 完成：偏好与备份类型放行 `tree`。
* F2 完成：设置页默认执行类型增加树选项（复用 `chat.executionTypePicker.labelTree`，无新增 i18n 键）。
* F3 完成：草稿执行器回落修正为三向（workflow/agent/chat，tree 归 chat）。
* F4 完成：选择器注释补齐。

### 验证结果

* `npx vitest run src/lib/services/portability.test.ts`：1 文件、10 用例通过。
* 类型相容性按构造保证：偏好四值赋给 `ChatExecutionType` 四值；`sessionExecutor` 三向返回均为 `SessionExecutorType` 成员；旧三值调用方不受影响。
