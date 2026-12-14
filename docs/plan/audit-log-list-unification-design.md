# 审计与执行日志列表统一设计

> 背景：审计、事件、触发器、检查点、执行详情等页面各自手写加载逻辑，多数只取 `limit=200` 并在已加载数据上做客户端过滤。真实数据超过一页后会出现搜不到旧记录、翻不到下一页、总数失真、明细被静默截断。
> 范围：仅统一 `apps/web-app` 的列表状态、分页与过滤交互；不改后端接口、不重新生成 OpenAPI 类型。后端已提供所需的分页与过滤参数，本轮把前端未接的部分补齐。
> 方式：新增一个轻量的前端分页列表原语，三个台账页面改用它；执行工作台与执行详情按现有结构补齐服务端参数和翻页入口；所有筛选状态尽量写入地址栏。

## 1. 现状结论

* 已有 `DataTable`、`FilterBar`、`CursorPager`、`Collection` 等基础件，但只有执行工作台接了半套分页，其余页面各自维护 `seenXxx`、`limit=200` 和客户端 `filtered`。
* 事件、触发器、检查点都忽略后端返回的 `has_more`/`next_cursor`，导致硬上限。
* 执行工作台的搜索、版本、时间、血缘只在已加载页内过滤；其中时间与 `session_shape` 后端已支持，前端未传。
* 执行详情工具调用接口支持 `limit`/`offset`，前端只取默认首页（后端默认 50），且没有“加载更多”。
* 触发器页的 Hook 列表服务端没有注册表接口，前端 `listHooks()` 硬编码返回空数组，页面长期处于“手动输入”状态。
* 仪表盘把首屏列表长度当全局总数，执行数应改用 `/api/v1/unified-executions/count`。

## 2. 设计原则

* 服务端分页优先：台账型数据必须能继续加载，不再以固定 `limit` 作为最终上限。
* 过滤分两层：后端有对应字段的过滤一律下推；后端没有的字段（自由文本、版本、血缘）明确只在已加载页内生效，并在界面上给出提示。
* 分页策略按数据形态：事件与执行是追加型数据，使用游标分页；触发器与检查点是台账，使用偏移分页；执行详情工具调用使用偏移分页。
* 统一状态机：加载中、后台刷新、加载更多、错误、是否还有更多，由同一组原语维护，页面只负责拼装请求和渲染。
* 地址栏可回放：关键筛选项写入 `?q=&status=&engine=&shape=&range=&version=&trigger=&outcome=&entity=&type=`，刷新与分享后保持一致。
* 诚实展示：加载数量、是否还有更多、过滤是否仅覆盖已加载页，都在界面上可见，不用空表或首屏长度冒充全量。

## 3. 共享原语

新增 `src/lib/stores/paged-list.svelte.ts`，提供两个类：

* `CursorPagedList`：构造参数为页大小、取页函数、行主键函数；维护 `items/hasMore/nextCursor/loading/refreshing/loadingMore/error`；`reload()` 从游标空值重新取第一页，`loadMore()` 带上 `nextCursor` 并去重追加。
* `OffsetPagedList`：同上，但用 `offset = items.length` 追加，适配 `has_more` 式分页。

两者都用请求序号防止重叠请求回写旧结果；`reload()` 不抛错，只写入 `error` 供页面状态组件展示；`loadMore()` 失败时写入 `error` 并抛出，页面决定是否 toast。

`FilterBar` 增加可选的 `onquerychange`，与现有 `onstatuschange` 对齐；查询框使用 `change` 事件而非每次输入触发，避免逐字符请求。额外筛选项继续放在 `trailing` 插槽。

分页页脚复用 `CursorPager`，其语义是“已加载 N 条 / 是否还有更多 / 再加载一页”，与游标或偏移无关，不新增组件。

## 4. 页面改造

### 4.1 执行工作台

* `listUnifiedExecutions` 增加 `sessionShape`、`startedFrom`、`startedTo` 参数，分别映射 `session_shape`、`started_from`、`started_to`。
* 时间范围改为服务端过滤，按当前时间计算 `started_from`；`shape` 非“全部”时同时传 `execution_type=chat` 与 `session_shape`。
* 自由文本、版本、血缘仍为已加载页内过滤；查询框占位与筛选摘要注明“已加载结果内搜索”。
* 选择态已有 `?id=`，补写 `q/status/engine/shape/range/version` 到地址栏，并在初始化时读回。
* 新增 `countUnifiedExecutions`，与列表共用状态、引擎、时间、shape 过滤条件。

### 4.2 事件流

* 使用 `CursorPagedList` 替换固定 `limit=200`：首屏取一页，底部 `CursorPager` 继续加载；`next_cursor` 参与翻页。
* `listEvents` 增加 `executionId`、`workflowId`、`agentLoopId` 参数，页面提供“执行 ID”输入并下推服务端。
* 类型/来源/载荷文本搜索保留为已加载页内过滤，并在计数旁注明范围。
* 清空动作保持“清空全部事件”，按钮与确认文案改为明确的全量语义，避免“删除筛选结果”的误导。

### 4.3 触发器

* `listTriggerExecutions` 增加 `triggerName`、`executionId`、`workflowId`、`outcome`、`offset`，页面用 `OffsetPagedList` 分页。
* 记录页签增加过滤栏：触发器名称（服务端）、结果（服务端）、执行 ID/工作流 ID（服务端），底部继续加载。
* 记录行可点击跳转执行详情（当 `executionId` 非空），键盘操作与 `DataTable` 既有能力一致。
* Hooks 页签删除硬编码的空列表：不再调用不存在的注册表接口，只保留手动 Hook 名称 + 载荷分发；删除无用的 `listHooks` 服务与相关加载状态。

### 4.4 检查点

* `listCheckpoints` 增加 `entityId`、`entityType` 参数。
* 链页签使用 `OffsetPagedList`，提供实体 ID、实体类型过滤与“加载更多”。
* 审批与文件页签保持现状；文件分区仍在客户端分页展示。

### 4.5 执行详情工具调用

* `getExecutionToolCalls` 改为返回 `PageResult`，接受 `limit`/`offset`。
* 工具页签首屏取一页，列表底部提供“加载更多”；已加载数量与是否还有更多可见。
* 现有按图选择、文本过滤继续作用于已加载的工具调用。

### 4.6 仪表盘

* 执行数改用 `countUnifiedExecutions()` 的真实计数；工作流数与检查点数保持首屏长度，但文案改为“最近加载”，避免冒充全量。
* 最近执行仍取首屏前 8 条。

### 4.7 洞察页

* 审计报表与错误分析目前没有全局聚合接口。页面改为明确的“后端未提供全局聚合”提示，不再用空表呈现为“零数据”。
* 临时查询输入框保留，但把说明改为“后端按表达式查询，当前仅执行默认范围”，避免 SQL 文本被误认为已下发。

## 5. 不做的事

* 不新增后端接口、不改 Rust 代码、不刷新 OpenAPI 快照；自由文本服务端搜索、事件类型服务端过滤作为后续独立任务。
* 不引入通用表格排序、列配置、导出框架；导出仅在已有入口保留。
* 不重构执行工作台的实时插入、对比、键盘导航逻辑，只在现有结构上补参数与地址栏同步。
* 不统一“页码式”翻页：事件与执行是追加型数据，页码会漂移。

## 6. 验证

* `node apps/web-app/scripts/merge-fragments.mjs` 重新生成 `messages/en.json`、`messages/zh.json`，并跑 `scripts/check-i18n.mjs`。
* 有依赖环境时跑 `npm run check`（svelte-check）与 `npm run test`；当前环境无 `node_modules`，以静态检查和差异审阅为主。
* 手工核对：事件可翻到第二页；触发器可按结果/名称过滤并翻页；检查点可按实体过滤并翻页；执行详情工具调用可加载更多；刷新地址栏后筛选保持。
* 最后用 `git diff` 生成补丁文件，便于应用到本地仓库。
