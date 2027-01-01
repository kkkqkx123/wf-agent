# 组件资源级联更新闭环修正方案

> 状态：**已实施并通过编译、相关单测与前端规范校验**。
> 适用范围：服务端反向依赖影响链、前端定义/模板列表失效与写路径反馈、TUI 事件流失效映射。
> 前置方案：`docs/plan/component-resource-cascade-governance.md`（其 D1–D11 决策继续有效，本方案在此基础上补齐未闭环部分）。

## 1. 背景与问题定位

前置治理方案已建立「typed 引用 + 解析期展开 + 写后统一钩子 `apply_write_impact`」的框架，但对照实际代码，级联链条仍存在以下断点：

1. TUI 的 `EXECUTION_FEED_TYPES` 白名单未包含 `DEFINITION_CHANGED`，服务端按该白名单严格过滤，导致 `impact_for_event` 中的 `DefinitionChanged` 分支与单测永远不会被真实事件触发；`is_live_screen` 也未包含 `Catalog`，模板库缓存与候选列表不会失效。
2. 前端 `list-invalidation.ts` 虽将 `DEFINITION_CHANGED` 列为脏事件，但唯一调用方是执行列表且只显示提示；`/templates` 列表与详情页仍只在 `onMount`/手动刷新时重载，治理文档承诺的列表自动去抖刷新未落地。
3. `check_update_impact` 直接调用 `validate_workflow_for_publish`，后者不执行 `apply_templates_to_definition`，影响报告不包含节点模板 `default_config` 展开后的配置，模板默认配置改坏时下游可能全 Pass 且不被标记 stale。
4. `check_update_impact` 不区分 pinned 与 live 引用；pinned 到历史版本快照的工作流也被报告为受影响。agent-template 命中丢弃了 `validate_agent_definition` 的具体错误与告警文案。
5. 写端点报告契约不统一：只有节点模板保存/替换与四类草稿提升返回影响报告；trigger 模板、agent 定义、工作流定义的 POST/PUT 仍只返回 id，且 `trigger::template::save`、`template_library::persist_definition` 未接入 `apply_write_impact`。前端 `saveTemplate` 仅 node 分支展示影响。`DefinitionKind::Agent` 映射为 `SubWorkflow` 只覆盖 typed `SubWorkflow` 引用，遗漏 typed `TriggeredWorkflow`。
6. `request_async_revalidation` 只做只读检查并打日志，返回的 `JoinHandle` 被丢弃，不标记 stale 也不发事件；删除保护已保证成功删除的节点模板无依赖，该调用属于空转。

## 2. 决策总表

继承前置方案 D1–D11 的全部最终决策（写后钩子收敛、只读审计无副作用、删除保护、单一 `DefinitionChanged` 事件、进程内 stale、保留布局保护、TUI 不新增写能力、暂不做持久化反向索引）。本方案新增决策如下，均为最终决策，不再保留未决分支。

| 编号 | 决策点 | 备选 | 最终决策 | 理由 |
|---|---|---|---|---|
| D12 | TUI 事件白名单与失效屏幕 | 新建第三条 SSE 订阅 / 扩展现有执行流白名单 | **在 `EXECUTION_FEED_TYPES` 追加 `DEFINITION_CHANGED`；`impact_for_event` 将其映射到 `Workflow`、`EditSessions`、`Catalog`；`is_live_screen` 增加 `Catalog`** | 复用既有服务端过滤订阅，避免连接数膨胀；`Catalog`（60s TTL）与 `Workflow`（30s TTL）缓存都能及时失效；不触发 sidebar 刷新 |
| D13 | 前端定义变更驱动的列表刷新 | 所有页面订阅 `watchListInvalidation` / 新增专用定义失效订阅 | **在 `list-invalidation.ts` 新增 `watchDefinitionInvalidation`：仅订阅 `global` 维度、仅响应 `DEFINITION_CHANGED`、400ms 去抖、页面不可见时跳过后调用 `onDirty`；`/templates` 列表页 `onMount` 订阅并后台刷新** | 避免执行类事件导致模板页无谓刷新；详情页不自动重载编辑中文档，防止覆盖未保存编辑，仅由 `DefinitionCapabilities` 按需刷新影响 |
| D14 | 影响检查与执行期展开的一致性 | 在 `validate_workflow_for_publish` 内展开 / 新增独立的展开后校验供影响链复用 | **新增 `validate_workflow_with_templates`：先 clone 定义并调用 `apply_templates_to_definition`，再调用 `validate_workflow_for_publish`；`check_update_impact` 与 `audit_all_workflows` 统一改用它；发布校验本身保持不展开** | 影响报告与执行期配置完全一致；不改变发布校验对残留引用键的拒绝语义，避免回归 |
| D15 | pinned 版本引用的影响判定 | 与 live 引用一视同仁 / 按引用版本区分 | **`check_update_impact` 对 pinned 的 `NodeTemplate` 命中直接判为 `Pass` 并附「pinned to vX」说明，不计入 stale；删除保护仍覆盖所有引用** | pinned 引用从不可变版本快照解析，live 模板编辑不会改变其行为；删除模板会级联删除快照，故删除保护必须保持全量 |
| D16 | agent-template 命中报告粒度 | 维持固定文案 / 透传具体校验结果 | **`check_update_impact` 的 agent-template 分支透传 `validate_agent_definition` 的具体 errors/warnings 文案，按实际数量判定 Pass/Warning/Error** | 与工作流命中保持同等信息量，用户能直接看到失败原因 |
| D17 | 定义写端点的报告契约 | 仅节点模板返回报告，其余兼容旧 id / 所有定义写端点统一返回 `PromoteReportDoc` | **所有定义写端点（node/trigger/agent/workflow 的 POST/PUT）统一返回 `PromoteReportDoc`；`trigger::template::save` 与 `template_library::persist_definition` 接入 `apply_write_impact`；`save_workflow_with_impact` 与新增 `replace_workflow_with_impact` 分别服务工作流 POST/PUT** | `PromoteReportDoc.resource_id` 即写入 id，天然替代原字符串/id 响应；统一契约后前端所有写路径使用同一解析与提示逻辑 |
| D18 | `DefinitionKind::Agent` 的反向依赖覆盖 | 仅 typed `SubWorkflow` / 同时覆盖 typed `TriggeredWorkflow` | **`find_dependents` 的 `DependencyKind::SubWorkflow` 分支同时匹配 `SubWorkflow` 与 `TriggeredWorkflow` 引用** | 两类引用都指向工作流/agent 定义 id，遗漏第二类会导致 agent 定义更新漏报下游 |
| D19 | 前端写路径影响反馈 | 各服务自行 toast / 新增共用 `showImpactToast` 并统一消费报告 | **在 `dependencies.ts` 导出 `showImpactToast(report)`；`saveTemplate` 所有分支、`createWorkflow`、`replaceWorkflow` 统一解析 `PromoteReportDoc` 并调用它；`TemplateEditController.runSave` 因委托这些服务而无需重复提示** | 消除同一保存动作在不同页面反馈不一致；不改变返回类型（仍返回 id / Workflow） |
| D20 | `request_async_revalidation` 空转 | 改造为真正 mark_stale + 发事件 / 删除 | **删除 `request_async_revalidation` 及其在批量删除节点模板中的调用；逐项 `delete_node_template` 已负责发布 `DefinitionChanged(deleted)`** | 删除保护使成功删除的模板必然无依赖，后台重校验没有实际工作量；保留空转函数会误导后续维护 |

## 3. 实施任务

### 任务一：打通 TUI 事件白名单与屏幕失效

- 影响文件：`crates/app/cli/wf-tui/src/live.rs`。
- 在 `EXECUTION_FEED_TYPES` 追加 `DEFINITION_CHANGED`；`impact_for_event` 的 `DefinitionChanged` 分支增加 `ScreenKind::Catalog`；`is_live_screen` 增加 `ScreenKind::Catalog`。
- 更新单测：断言 `DefinitionChanged` 映射到三个屏幕且不刷新 sidebar，断言 `Catalog` 为 live screen；新增白名单常量包含 `DEFINITION_CHANGED` 的断言，防止回归。

### 任务二：让影响检查与执行期展开一致，并细化命中报告

- 影响文件：`crates/app/wf-api/src/workflow/validation.rs`、`crates/app/wf-api/src/infra/dependency.rs`。
- 新增 `validate_workflow_with_templates(ctx, workflow)`：克隆定义、调用 `apply_templates_to_definition`、再调用 `validate_workflow_for_publish`。
- `check_update_impact` 与 `audit_all_workflows` 改用该函数。
- `check_update_impact` 对 `DependencyKind::Node` 命中检查对应节点的 `NodeTemplate` 引用：带 `version` 的判为 Pass 并附说明字符串；同时把 agent-template 分支的固定文案替换为 `validate_agent_definition` 的实际 errors/warnings。
- `find_dependents` 的 `DependencyKind::SubWorkflow` 分支补齐 `TriggeredWorkflow` 引用匹配。
- 补充单测：模板默认配置破坏下游校验时报告 Error 并触发 `apply_resource_impact` 的 stale 标记；pinned 命中不受 live 保存影响；`TriggeredWorkflow` 引用被识别为依赖。

### 任务三：统一服务端写路径的影响链与报告契约

- 影响文件：`crates/app/wf-api/src/trigger/template.rs`、`crates/app/wf-api/src/template/template_library/agent_templates.rs`、`crates/app/wf-api/src/workflow/definition.rs`、`crates/app/wf-api/src/lib.rs`、`crates/app/wf-server/src/api/{workflow/workflows,template/templates,agent/definitions}.rs`。
- `trigger::template::save` 落库并 upsert 注册表后调用 `apply_write_impact(DefinitionKind::Trigger, id, "saved")` 返回 `UpdateImpactReport`；`replace` 透传。
- `template_library::persist_definition` 落库并刷新注册表后调用 `apply_write_impact(DefinitionKind::Agent, id, "saved")`；登记、替换、更新、导入、回滚等所有 agent 写入口因此自动获得一致影响链。
- `workflow::replace_workflow_with_impact` 复用 `replace_workflow` 的 revision 检查与布局保护逻辑并返回 `UpdateImpactReport`；`replace_workflow` 保留原签名委托它。
- `handle_create_workflow`、`handle_update_workflow`、`handle_save_trigger_template`、`handle_update_trigger_template`、`handle_register_agent_template`、`handle_update_agent_template` 统一返回 `PromoteReportDoc` 并同步 OpenAPI 响应注解。
- 删除 `request_async_revalidation` 及其批量删除调用点。

### 任务四：前端定义失效订阅与统一影响反馈

- 影响文件：`apps/web-app/src/lib/services/list-invalidation.ts`、`dependencies.ts`、`template-library.ts`、`workflows.ts`、`apps/web-app/src/routes/templates/+page.svelte`、`apps/web-app/src/lib/api/schema.d.ts`。
- 新增 `watchDefinitionInvalidation`，精确判定 `DEFINITION_CHANGED`、400ms 去抖，仅订阅 `global` 维度并在 `document.visibilityState === 'visible'` 时触发 `onDirty`。
- `/templates` 列表页 `onMount` 订阅并在 `DEFINITION_CHANGED` 时调用 `reload()`（后台刷新，不清空卡片）。
- 新增 `showImpactToast(report)`：当 `dependents.length > 0` 时沿用 `domain.definition.impactSummary` 消息键，按 `errorCount` 决定 warning 或 success toast。
- `saveTemplate` 全部分支、`createWorkflow`、`replaceWorkflow` 统一解析 `PromoteReportDoc`，调用 `showImpactToast` 并从 `resource_id` 取回 id；同步刷新 OpenAPI 快照 `crates/app/wf-client/openapi.json` 并重新生成 `apps/web-app/src/lib/api/schema.d.ts`。

### 任务五：编译、单测与契约验证

- Rust：`cargo check -p wf-types -p wf-api -p wf-server -p wf-tui --all-targets`，并运行相关单测。
- 前端：在 `apps/web-app` 运行 `npm run check`、`npm run lint:i18n`、`npm run lint:ui` 与相关 vitest 用例。
- 基于 git 变更生成完整 patch 文件，包含本方案文档。

## 4. 验证结果

- Rust 编译：`cargo check -p wf-types -p wf-api -p wf-server -p wf-tui --all-targets` 通过（仅存仓库既有的 `wf-tui` 测试与 `directory_policies.rs` 两处告警）。
- Rust 单测：`infra::dependency` 7 项（含新增模板展开、pinned 版本区分与 `TriggeredWorkflow` 依赖识别）、`template::composition` 5 项、`wf-tui::live` 9 项（含新增白名单与 `Catalog` 映射）、`wf-server::openapi::tests::committed_snapshot_matches_document` 1 项全部通过。
- OpenAPI 契约：经 golden-file 测试刷新 `crates/app/wf-client/openapi.json`，除本次 6 个写端点外同步补齐上一提交遗漏的草稿提升与 profile 响应类型；由 `openapi-typescript` 重新生成 `schema.d.ts`，`gen:check` 覆盖 701 条路径。
- 前端：`npm run check`（`svelte-check` 0 error，2 个既有 `CombinedDiffTab.svelte` a11y 告警）、`npm run lint:i18n`、`npm run lint:ui` 通过；`npm test` 1010/1012 通过，剩余 `coverage.test.ts` 为 HEAD 既有缺口（`dependencies.ts` 两个 GET 与 `lsp.ts` 的 `POST /api/v1/lsp/trust` 未注册 preview mock 路由），与本次改动无关。
- 工作区依赖：为本地验证按同一 HTTP/1.1 + 重试策略初始化了 `crates/infra/llm-suite` 子模块；该子模块及 `Cargo.lock` 的 1 行自动补全不纳入补丁。

## 5. 验证口径

- TUI 订阅流实际收到 `DEFINITION_CHANGED` 时，`Workflow`、`EditSessions`、`Catalog` 三个屏幕收到 `Feedback::Refresh`，sidebar 不刷新。
- 修改节点模板 `default_config` 使下游配置非法时，影响报告出现 Error 且受影响工作流进入 stale；pinned 到历史版本的工作流不受影响。
- 节点模板、触发器模板、agent 定义、工作流定义的 POST/PUT 全部返回 `PromoteReportDoc`，前端保存时展示同一格式的影响摘要。
- 前端 `/templates` 列表页在收到 `DEFINITION_CHANGED` 后 400ms 内后台刷新，详情页编辑中的文档不被覆盖。
- agent 定义更新能识别 typed `SubWorkflow` 与 `TriggeredWorkflow` 两类下游引用。

## 6. 风险与开放项

- **响应契约变更**：trigger/agent/workflow 写端点由返回 id 改为 `PromoteReportDoc`，按开发期无向后兼容约定执行；内部 HTTP 调用方需使用 `resource_id`。
- **影响检查成本**：展开模板后再做正式校验仍沿用 D7 的全库扫描与按 `workflow_id` 去重；持久化反向索引继续列为开放项。
- **事件持久化量**：`DefinitionChanged` 随写端点覆盖扩大而增多，高频自动保存场景需关注事件表增长，可按保留策略单独清理。
- **TUI 写能力**：D11 继续有效，TUI 仅做事件失效，不新增创建/更新入口。
