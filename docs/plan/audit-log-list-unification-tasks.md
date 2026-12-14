# 审计与执行日志列表统一任务清单

背景：`audit-log-list-unification-design.md` 已定方向。本文件为任务清单与修改方案。只改前端，不新增后端接口，不刷新 OpenAPI 类型，不做兼容层。

## T1 分页列表原语

现状：事件、触发器、检查点各自维护 `items/loading/hasMore`，重复且容易漏掉 `loadingMore` 与请求竞态。

修改：新增 `src/lib/stores/paged-list.svelte.ts`，提供 `CursorPagedList` 与 `OffsetPagedList`。两者维护 `items/hasMore/nextCursor/loading/refreshing/loadingMore/error`，`reload()` 重置并取第一页，`loadMore()` 追加并去重；用请求序号丢弃过期响应。

验证：只被页面按需实例化；`reload()` 失败写入 `error`，`loadMore()` 失败写入 `error` 并抛出。

## T2 地址栏筛选键与 FilterBar 查询事件

现状：`LIST_KEYS` 预留了 `q/status/page`，但没有 `engine/shape/range/trigger/outcome/entity/type`；`FilterBar` 只有状态变化回调。

修改：扩展 `src/lib/utils/route.ts` 的 `LIST_KEYS`；`FilterBar` 新增可选 `onquerychange`，查询框通过 `change` 事件触发。现有调用点行为不变。

验证：执行、事件、触发器、检查点页面可用同一套键读写筛选；其他页面只写 `tab` 不受影响。

## T3 服务层参数补齐

现状：后端支持的分页/过滤参数多数没有暴露到服务层。

修改：
* `services/executions.ts`：`listUnifiedExecutions` 增加 `sessionShape/startedFrom/startedTo`；新增 `countUnifiedExecutions`；`getExecutionToolCalls` 增加 `limit/offset` 并返回 `PageResult`。
* `services/events.ts`：`listEvents` 增加 `executionId/workflowId/agentLoopId`。
* `services/triggers.ts`：`listTriggerExecutions` 增加 `triggerName/executionId/workflowId/outcome`；删除无用的 `listHooks`。
* `services/checkpoints.ts`：`listCheckpoints` 增加 `entityId/entityType`。
* `services/dashboard.ts`：执行数改用真实计数。

验证：所有请求参数名与 `schema.d.ts` 中的 query 字段一致；类型检查无新增错误。

## T4 执行工作台

现状：时间、shape 在客户端过滤，筛选状态不写地址栏。

修改：时间范围换算 `started_from` 下推；shape 同时传 `execution_type=chat` 与 `session_shape`；`filtered` 移除时间条件；初始化读回 `q/status/engine/shape/range/version`，并统一写回地址栏；查询占位与摘要注明“已加载结果内搜索”。

验证：切换时间/shape 会触发服务端重新取第一页；刷新后筛选保持；自由文本仍只过滤已加载行。

## T5 事件流

现状：固定 `limit: 200`，忽略 `next_cursor`。

修改：用 `CursorPagedList` 管理事件流，底部 `CursorPager` 继续加载；增加“执行 ID”服务端过滤输入；清空按钮文案改为全量语义。

验证：事件超过一页时可继续加载且无重复；执行 ID 过滤会重新取第一页；文本搜索只作用于已加载事件。

## T6 触发器

现状：固定 `limit: 200`，无过滤、无偏移分页；Hook 列表硬编码为空。

修改：用 `OffsetPagedList`；记录页签增加触发器名称、结果、执行 ID、工作流 ID 过滤；底部继续加载；记录行可跳转执行详情；Hooks 页签移除空列表与相关状态，只保留手动分发。

验证：结果/名称过滤下推服务端；加载更多按 `offset` 追加；点击记录行进入对应执行；无执行 ID 的行不可点击。

## T7 检查点

现状：固定 `limit: 200`，无实体过滤。

修改：`listCheckpoints` 传 `entity_id/entity_type`；链页签用 `OffsetPagedList`，增加实体 ID、实体类型输入与继续加载。

验证：过滤变更重新取第一页；加载更多按偏移追加；审批页签不受影响。

## T8 执行详情工具调用

现状：只取默认首页，无加载更多。

修改：工具页签首屏取一页，底部 `CursorPager` 加载更多；保留现有文本过滤与图选择联动；显示已加载数量。

验证：超过一页时可追加且无重复；切换执行会重置游标；错误状态可重试。

## T9 仪表盘与洞察页

现状：仪表盘把首屏长度当总数；洞察页审计/错误分析以空表呈现。

修改：仪表盘执行数用 `/unified-executions/count`；其余计数文案改为“最近加载”；洞察页审计/错误页签显示“后端未提供全局聚合”的明确提示；临时查询说明改为按表达式查询、当前仅执行默认范围。

验证：仪表盘执行数与后端计数一致；洞察页不再表现为“零数据”。

## T10 文案与收尾

修改：在 `messages/fragments/pages.{en,zh}.json` 补齐新增文案；运行 `node scripts/merge-fragments.mjs` 生成 `messages/en.json`、`messages/zh.json`；确认无硬编码用户可见文案。

验证：`node scripts/check-i18n.mjs` 通过；`git diff --check` 无空白错误。

## 非目标

后端 `q` 搜索、事件类型服务端过滤、通用表格排序/列配置、导出框架、执行工作台实时插入与对比逻辑重构。

## 实施顺序

T1 → T2 → T3 → T4 → T5 → T6 → T7 → T8 → T9 → T10。全部完成后生成 `git diff` 补丁。
