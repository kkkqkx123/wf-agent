# 触发器前端语义对齐设计

> 背景：`/triggers` 页面把“执行实例的触发来源记录”当成独立顶层实体来展示，且前端数据模型与后端字段不一致；真实环境下工作流、状态、触发时间三列基本为空。预览模式用 fixture 反向迁就了错误的 DTO，掩盖了契约问题。
> 范围：仅改 `apps/web-app` 前端，不改 Rust、不刷新 OpenAPI 快照。后端已提供执行维度与聚合维度的接口，本轮把前端未接的部分接上，并修正字段契约。
> 目标：触发记录以执行实例为基准呈现；触发聚合并入运行总览；触发定义仍留在模板域；顶层记录页只作为跨执行的触发台账与运维入口。

## 1. 现状结论

* `TriggerRecord` 前端字段为 `workflowName / status / firedAt / payload`，而后端 `TriggerExecutionStorageMetadata` 实际序列化为 `workflow_id / outcome / triggered_at`，且没有 `payload` 字段（对应 `event`、`result`、`error`）。
* 预览 fixture 使用 `workflowName / status / firedAt / payload`，经 mock 的 camelCase 转 snake_case 后与前端 DTO 自洽，却与真实后端不自洽，因此预览看不出问题。
* 后端已提供 `/trigger-executions/stats`（按 outcome 聚合）、`/trigger-executions/by-execution/{executionId}`、`/executions/{id}/triggers`，前端均未使用。
* 前端 `listTriggerHistory` 定义了但从未调用，且要求必填 `execution_id`，说明“按执行查触发历史”的能力早已存在，只是没有接上。
* `Execution` 模型有 `trigger` 字段，但列表与详情映射里恒为 `null`，执行详情顶部的 “Trigger” 槽位永远显示占位符。
* 触发器定义（schedule / webhook）由模板域管理：`schedule_spec` / `webhook_spec` 存于模板 metadata，`ScheduleTarget` 区分“绑定已有执行”和“冷启动创建 workflow/agent 执行”。

## 2. 语义判断

后端有两类东西，不能混为一谈：

* 触发器定义：生产者配置，有 `enabled`、cron/webhook、目标（绑定执行或创建执行），属于模板域。
* 触发记录（trigger execution）：一次触发动作的台账，通过 `execution_id` / `workflow_id` 指向一次执行，`outcome` 区分 completed / failed / abandoned。它天然是执行实例的附属记录，不是独立业务实体。

因此：

* 触发记录应以执行实例为基准呈现，放在执行详情最自然；顶层记录页只承担跨执行浏览与运维动作。
* 触发器不应有独立统计页。`outcome` 分布只是执行结果的一个切面，独立统计会与仪表盘、洞察、系统任务计数重复，应并入运行总览。

## 3. 设计原则

* 契约先行：前端 DTO 与后端序列化字段一一对应，fixture 与 mock 跟随真实 schema，而不是相反。
* 以执行实例为基准：单次执行的触发来源、触发类型、事件、结果、耗时、错误都挂在执行详情里；执行详情没有触发记录时，视为手动或其他来源，不渲染空卡片。
* 聚合不单开页面：触发次数与失败数并入仪表盘的指标区，与执行、工作流、检查点等聚合并列。
* 台账保持诚实：顶层记录页明确是“已加载”的跨执行台账，字段缺失时显示占位符，不再用不存在的字段冒充数据。
* 定义与记录分离：触发器定义继续由模板域管理，本轮不在记录页复制定义管理入口。

## 4. 具体改动

### 4.1 数据契约

`TriggerRecord` 对齐后端：`id / triggerName / triggerType / event / executionId / workflowId / outcome / actionType / executionTimeMs / error / result / triggeredAt`。移除不存在的 `workflowName`、`status`、`firedAt`、`payload`。`result` 在前端统一转成字符串展示，保留原始 JSON。

服务层：

* `listTriggerExecutions` 保持偏移分页与服务端过滤。
* 新增 `getTriggerExecutionStats`，读取 outcome 聚合。
* 新增 `listExecutionTriggers`，按执行 ID 读取该执行的触发记录。
* 删除未被调用的 `listTriggerHistory`，避免与执行维度接口重复。

预览 fixture 与 mock 路由同步更新为新字段，并补上 stats 与 by-execution 两个路由，使预览与真实后端一致。

### 4.2 执行详情

在概览页签新增“触发来源”卡片，按执行 ID 读取触发记录，展示触发器名、类型、事件、结果、耗时与错误。没有记录时不渲染。执行详情顶部的 `Trigger` 槽位保持现有占位，单次执行的来源以下方卡片为准。

### 4.3 顶层记录页

记录页签的列改为：触发器、类型、事件、工作流、执行、结果、耗时、触发时间。结果用状态徽标，未知值保留原文。工作流与执行 ID 为空时显示占位符；有执行 ID 的行可跳转执行详情。过滤条件保持触发器名、结果、执行 ID、工作流 ID，全部下推服务端。清理与 Hook 测试分发保留，作为运维入口。

### 4.4 聚合

仪表盘在既有指标区追加“触发执行”和“触发失败”两项，数据来自 outcome 聚合；失败包含 failed 与 abandoned。不新增独立的触发器统计页或统计页签。

## 5. 不做的事

* 不改后端接口、不改 Rust、不刷新 OpenAPI 快照。
* 不在记录页复制触发器定义的增删改查；定义继续由模板域承担。
* 不把触发记录再拆一个独立统计页；聚合只并入仪表盘。
* 不改执行列表的实时插入、对比、键盘导航逻辑。

## 6. 验证

* `node scripts/merge-fragments.mjs` 重新生成 `messages/en.json`、`messages/zh.json`。
* `node scripts/check-i18n.mjs` 与 `node scripts/check-i18n-coverage.mjs` 通过。
* 当前环境无 `node_modules`，无法运行 `svelte-check`；以类型一致性审阅与 i18n 脚本为主。
* 手工核对：执行详情能看到触发来源；记录页各列为真实字段；仪表盘出现触发聚合；预览模式字段与后端一致。
* 最后用 `git diff` 生成补丁文件。
