# 触发器前端语义对齐任务清单

背景：`trigger-frontend-semantics-design.md` 已定方向。本文件为任务清单与修改方案。只改前端，不新增后端接口，不刷新 OpenAPI 类型，不做兼容层。

## T1 数据契约对齐

现状：前端读取 `workflow_name / status / fired_at / payload`，后端实际为 `workflow_id / outcome / triggered_at`，且无 `payload`。

修改：

* `types/models.ts`：`TriggerRecord` 改为 `id / triggerName / triggerType / event / executionId / workflowId / outcome / actionType / executionTimeMs / error / result / triggeredAt`。
* `services/triggers.ts`：DTO 与映射对齐后端字段；`triggered_at` 按毫秒时间戳转 ISO；`result` 统一转字符串。
* `fixtures/triggers.ts`：触发记录改为新字段，状态取 completed / failed / abandoned。
* `api/mock/routes/triggers.ts`：列表返回新字段；补 stats 与 by-execution 路由。

验证：字段名与 `schema.d.ts` 中 `TriggerExecutionStorageMetadata` 一致；预览返回的键与真实后端一致。

## T2 服务层接口补齐

现状：聚合与执行维度接口未接。

修改：

* 新增 `getTriggerExecutionStats`，读取 `/api/v1/trigger-executions/stats`，返回 `Record<string, number>`。
* 新增 `listExecutionTriggers`，读取 `/api/v1/trigger-executions/by-execution/{executionId}`。
* 删除未使用的 `listTriggerHistory`。

验证：仅 `triggers` 服务内部暴露；返回类型为 `PageResult<TriggerRecord>` 或聚合对象。

## T3 执行详情触发来源

现状：`Execution.trigger` 恒为 null，概览无触发信息。

修改：新增 `components/domain/ExecutionTriggerOrigin.svelte`，按执行 ID 读取触发记录，渲染“触发来源”卡片；无记录时不渲染。在 `ExecutionInspector.svelte` 概览页签引入该卡片。

验证：执行有触发记录时展示触发器名、类型、事件、结果、耗时、错误；无记录时不出现空卡片。

## T4 顶层记录页

现状：列使用不存在的 workflowName / status / firedAt，真实环境为空。

修改：列改为触发器、类型、事件、工作流、执行、结果、耗时、触发时间；结果用状态徽标；空值显示占位符；有执行 ID 的行跳转执行详情。过滤保持触发器名、结果、执行 ID、工作流 ID 并下推服务端。

验证：每列都取真实字段；结果过滤仍按 outcome 生效；加载更多按偏移追加。

## T5 聚合并入仪表盘

现状：无触发聚合，若单开会与仪表盘、洞察重复。

修改：`services/dashboard.ts` 读取触发聚合，追加“触发执行”和“触发失败”两项指标，失败为 failed 与 abandoned 之和。不新增独立统计页。

验证：仪表盘指标区出现两项触发指标；失败数在无失败时为 0。

## T6 文案与生成

修改：在 `messages/fragments/pages.{en,zh}.json` 与 `domain.{en,zh}.json` 补齐或删除相关文案；运行 `node scripts/merge-fragments.mjs` 生成 `messages/en.json`、`messages/zh.json`。

验证：`node scripts/check-i18n.mjs` 与 `node scripts/check-i18n-coverage.mjs` 通过；无硬编码用户可见文案。

## 非目标

后端接口、OpenAPI 快照、触发器定义的增删改查迁移、独立触发器统计页、执行列表交互重构。

## 实施顺序

T1 → T2 → T3 → T4 → T5 → T6。全部完成后生成 `git diff` 补丁。
