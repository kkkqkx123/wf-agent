# 组件资源级联更新治理方案

> 状态：**全部任务已实施并通过编译、单测与前端规范校验**。
> 适用范围：前端定义/模板编辑、TUI 缓存失效、服务端定义写路径与反向依赖影响链。

## 1. 背景与目标

项目中的“组件资源”包含两层：运行时由 `wf-resource` 管理的资源注册表（fragment、template、node/agent/trigger template 等），以及由 `wf-api` 管理的可编辑定义（Workflow / Agent / Node / Trigger）与其版本、草稿、租约。工作流与节点模板通过 `BaseStaticNode.references` 的 typed 引用组装，执行/解析期按 pinned 版本或 live 定义展开，编辑期不回写下游文档。

现状分析发现：这套“引用 + 解析期展开”的模型本身成立，但**写后处理没有收敛**——节点模板保存/替换/删除不检查影响，提升报告被部分端点丢弃，影响报告几乎不被客户端消费，定义变更没有事件推送，影响检查在写路径上重复全库扫描与逐条重校验，stale 标记混在只读审计接口里。目标是让“任意组件定义被创建、更新、提升或删除”都走同一条写后链路：影响检查、stale 标记、事件发布、客户端可见。

## 2. 决策总表

以下为本次所有决策点的最终决策，不再保留未决分支。

| 编号 | 决策点 | 备选 | 最终决策 | 理由 |
|---|---|---|---|---|
| D1 | 写后处理收敛位置 | 各写函数各自拼装影响检查 / 服务端路由层统一收口 / `wf-api` 统一钩子 | **在 `wf-api::infra::dependency` 新增统一写后钩子 `apply_write_impact`（及其共享资源泛化 `apply_resource_impact`），按 `DefinitionKind` 映射到 `DependencyKind`，一次完成影响检查、stale 标记与事件发布** | `wf-api` 是所有写接口的唯一入口，钩子同时覆盖 HTTP、草稿提升、导入、克隆、版本回滚与 LLM profile 更新，避免路由层遗漏 |
| D2 | 只读影响检查是否产生副作用 | 保持 `check_update_impact` 顺带 `mark_stale` / 拆分为纯只读检查与写后钩子 | **拆分为纯只读 `check_update_impact`；`mark_stale` 与事件发布仅由 `apply_write_impact` 执行** | `GET /api/v1/dependencies/impact` 是只读审计入口，不应修改运行期 stale 集合 |
| D3 | 节点模板删除策略 | 允许删除并让下游执行时报错 / 删除前检查引用并拒绝 / 级联改写下游文档 | **删除前用 `find_dependents(Node)` 检查引用，存在依赖时返回 `Conflict` 并附依赖明细；删除后发布 `DefinitionChanged(deleted)` 事件** | 与 `unregister_fragment_checked` 的所有权保护一致，杜绝悬空 typed 引用；不回写下游文档，保持“解析期展开”单一语义 |
| D4 | 节点模板写接口响应 | 维持只返回 id，客户端靠事件推断 / 返回影响报告 | **保存与替换返回 `PromoteReportDoc` 影响报告；前端 `saveTemplate` 解析报告、展示影响提示后仍返回 id** | 既让用户在修改模板默认配置时立刻看到哪些工作流受影响，又不改变模板库调用方的返回类型 |
| D5 | 四类草稿提升的响应格式 | 各端点保留历史格式 / 统一为 `PromotionDoc`（warnings + impact） | **统一为 `PromotionDoc { warnings, impact }`；四个 promote 端点与前端 `promoteDefinitionDraft` 全部对齐** | 消除 Agent/Node/Trigger 提升报告被丢弃的问题，客户端对所有 kind 使用同一解析逻辑 |
| D6 | 定义变更事件 | 不新增事件，客户端靠 TTL 轮询 / 新增单一 `DefinitionChanged` 事件 | **在 `EventType` 新增 `DefinitionChanged`，metadata 携带 `kind`（workflow/agent/node/trigger/profile）、`definition_id`、`action`（saved/deleted）；由 `apply_write_impact`、共享资源写钩子与删除路径经 `events::dispatch` 发布，总线失败不阻断写请求** | 使已打开页面与 TUI 能定向失效缓存，不再依赖手动刷新或 30/60 秒 TTL |
| D7 | 影响检查性能与异步重校验 | 引入持久化反向依赖索引 / 保持全库扫描但按定义去重并启用异步重校验 | **保持全库扫描；`check_update_impact` 按 `workflow_id` 缓存单次 load + 单次正式校验，复用给该工作流的全部命中点；批量删除节点模板改用 `request_async_revalidation` 后台重校验** | 消除同一工作流多处引用导致的重复校验，异步重校验首次真正接入写路径；持久化反向索引需要额外 schema 与写入一致性维护，当前规模下收益不足 |
| D8 | stale 状态生命周期 | 持久化到数据库 / 保持进程内内存态 | **保持 `ApiContext.stale_workflows` 进程内 DashSet，不做 schema 变更；标记入口统一收口到 `apply_write_impact`** | stale 是“运行期建议重校验”的提示而非业务事实，执行路径本就会重跑引用闭包校验，重启丢失无正确性风险 |
| D9 | `replace_workflow` 保留已存 layout | 改为全量替换 / 保留布局保护 | **保留 `workflow.layout = stored.layout`，并在注释与文档中明确布局只能经布局端点变更** | 布局保存不刷新工作流 `updated_at`，全量替换会覆盖并发布局编辑；此保护是有意设计 |
| D10 | 前端双保存路径与编译门禁临时草稿 | 合并 `saveTemplate` 与 `TemplateEditController.runSave` / 保持两条路径但统一服务端写入口 | **保持两条路径，本次仅在 `saveTemplate` 的 node 分支消费影响报告；编译门禁临时草稿继续由前端 `finally` 清理，服务端 TTL 列为开放项** | 两条路径分别服务模板库与编辑器会话，强行合并会扩大回归面；不改变既有清理语义 |
| D11 | TUI 写能力 | 补齐创建/更新工作流入口 / 仅补齐事件失效映射 | **本次仅补齐 `DefinitionChanged` 的屏幕失效映射，不新增 TUI 写入口** | 本次主题为级联更新一致性，TUI 编辑能力属于独立功能范围 |

## 3. 实施任务

### 任务一：统一写后钩子与事件基础

- 影响文件：`crates/foundation/wf-types/src/events/base.rs`、`crates/app/wf-api/src/infra/dependency.rs`、`crates/app/wf-api/src/lib.rs`。
- `EventType` 新增 `DefinitionChanged` 及 `as_str` 映射 `DEFINITION_CHANGED`。
- `check_update_impact` 改为按 `workflow_id` 缓存校验结果：同一工作流被多引用点命中时只 load 与正式校验一次，将结果分配到所有命中点；agent-template 命中维持独立校验；移除其中的 `mark_stale`。
- 新增 `apply_resource_impact(ctx, dependency_kind, resource_id, event_kind, action)`：执行 `check_update_impact`、对 Error 级工作流依赖调用 `mark_stale`，并发布 `DefinitionChanged` 事件；定义侧薄封装 `apply_write_impact` 将 `DefinitionKind` 映射为 `DependencyKind`（Workflow/Agent → SubWorkflow，Node → Node，Trigger → Trigger）。
- 新增 `publish_resource_changed(ctx, kind, id, action)` 供删除路径直接发布事件；事件经 `wf_api::infra::events::dispatch` 持久化并广播，总线故障仅记录告警。

### 任务二：节点模板写路径接入级联与删除保护

- 影响文件：`crates/app/wf-api/src/template/node_template.rs`、`crates/app/wf-server/src/api/template/templates.rs`、`apps/web-app/src/lib/api/schema.d.ts`、`apps/web-app/src/lib/services/template-library.ts`。
- `save_node_template` 返回 `UpdateImpactReport`，落库并 upsert 注册表后调用 `apply_write_impact(Node, id, "saved")`；`replace_node_template` 透传该报告。导入、克隆、版本快照恢复等内部路径因此自动获得一致的影响链。
- `delete_node_template` 删除前调用 `find_dependents(Node, id)`，存在依赖时以 `ApiError::Conflict` 拒绝并返回依赖明细；删除成功后仅发布 `DefinitionChanged(deleted)`，不做同步重校验。
- 服务端 `handle_save_node_template` 与 `handle_update_node_template` 的 200 响应改为 `PromoteReportDoc`；同步更新 OpenAPI 注解与前端 schema 类型。
- 批量删除节点模板端点在删除循环后对每个成功删除的 id 调用 `request_async_revalidation`，后台刷新 stale 集合。

### 任务三：四类提升端点与影响报告统一

- 影响文件：`crates/app/wf-api/src/definition/draft.rs`、`crates/app/wf-api/src/workflow/definition.rs`、`crates/app/wf-api/src/llm/llm_profile.rs`、`crates/app/wf-server/src/api/{workflow,agent,template}/...`、`apps/web-app/src/lib/api/schema.d.ts`。
- `promote_draft` 四个分支全部通过 `apply_write_impact` 产出报告：Workflow 分支使用 `save_workflow_with_impact` 的报告（保存事件 action 统一为 `saved`），Node 分支直接使用 `save_node_template` 的报告，Agent/Trigger 分支由 `check_update_impact` 替换为 `apply_write_impact`。
- 在 `crates/app/wf-server/src/api/workflow/drafts.rs` 定义 `PromotionDoc { warnings, impact }`，四个 promote 处理器统一返回该结构；`handle_update_profile` 同样返回 `PromoteReportDoc` 以便客户端消费 LLM profile 的影响报告，其 API 侧调用 `apply_write_impact`。
- 同步更新 `schema.d.ts` 中对应端点的响应类型。

### 任务四：客户端消费影响报告与定向失效

- 影响文件：`apps/web-app/src/lib/services/dependencies.ts`（新增）、`definitions.ts`、`template-library.ts`、`list-invalidation.ts`、`components/domain/DefinitionCapabilities.svelte`、`messages/fragments/domain.{en,zh}.json`、`messages/{en,zh}.json`。
- 新增依赖服务封装 `getDependents(kind, id)` 与 `getDependencyImpact(kind, id)`，把定义 kind 映射到服务端 `DependencyKind` 查询参数。
- `promoteDefinitionDraft` 统一解析 `PromotionDoc`，所有 kind 都返回 dependents 与计数；`DefinitionCapabilities` 新增依赖影响明细卡片，展示受影响定义、节点、字段、级别与错误/告警，并支持按需刷新当前定义的影响。
- `saveTemplate` 的 node 分支解析影响报告，以 toast 提示影响计数并在有 Error 时给出告警，随后返回模板 id。
- `list-invalidation.ts` 将 `DEFINITION_CHANGED` 纳入脏事件集合，使列表页在定义保存/删除后自动去抖刷新；新增消息片段键并通过 `npm run check` 重新合并输出。

### 任务五：TUI 事件失效映射

- 影响文件：`crates/app/cli/wf-tui/src/live.rs`。
- `impact_for_event` 将 `DefinitionChanged` 映射到 `ScreenKind::Workflow` 与 `ScreenKind::EditSessions`（不触发 sidebar 刷新），并补充单测。

### 任务六：编译与契约验证

- Rust：`cargo check -p wf-types -p wf-api -p wf-server -p wf-tui --all-targets`，并运行相关单测。
- 前端：在 `apps/web-app` 运行 `npm run check`、`npm run lint:i18n`、`npm run lint:ui`。
- 基于 git 变更生成完整 patch 文件，包含新增方案文档与新增服务文件。

## 4. 验证结果

- `cargo check -p wf-types -p wf-api -p wf-server -p wf-tui --all-targets` 通过（仅存仓库既有的 `wf-tui` 测试与 `directory_policies.rs` 告警）。
- 单测通过：`infra::dependency` 4 项（含新增只读影响检查与写钩子 stale 分工）、`template::node_template` 7 项（含新增依赖报告与删除保护）、`wf-tui::live` 8 项（含新增 `DefinitionChanged` 映射）、`wf-server::api::system::dependencies` 1 项。
- 前端 `npm run check`、`npm run lint:i18n`、`npm run lint:ui` 通过（`svelte-check` 0 error；2 个既有 `CombinedDiffTab.svelte` a11y 告警与本次改动无关）。
- 工作区依赖初始化：为本地验证按同一 HTTP/1.1 + 重试策略初始化了 `crates/infra/llm-suite` 子模块；该子模块不纳入补丁。

## 5. 验证口径

- 节点模板保存/替换返回影响报告，未 pin 引用该模板的工作流出现在 `dependents` 中；有依赖的节点模板被拒绝删除并返回依赖明细。
- 四类草稿提升均返回统一的 `warnings + impact`；`GET /api/v1/dependencies/impact` 只读不产生 stale 副作用。
- `DefinitionChanged` 事件在正式保存与删除时发布；前端列表与 TUI 对应屏幕收到失效信号。
- 同一工作流被多处引用时仅执行一次正式校验；批量删除节点模板时异步重校验在后台执行。

## 6. 风险与开放项

- **响应契约变更**：节点模板保存/替换与四类 promote 端点的响应结构变化，按开发期约定不做向后兼容；前端 schema 与调用点已同步。
- **事件持久化量**：`DefinitionChanged` 走 `dispatch` 持久化到事件历史，高频自动保存场景需关注事件表增长；后续可按需要对定义类事件单独设定保留策略。
- **持久化反向索引**：D7 明确暂不引入；若定义规模上升、全库扫描成为瓶颈，可基于 `DefinitionChanged` 事件增量维护反向索引，替代扫描。
- **编译门禁临时草稿 TTL**：D10 保留前端 `finally` 清理；异常退出仍可能残留 `template-check-*` 草稿，后续可在服务端增加临时草稿过期清理。
- **TUI 写能力**：D11 明确本次仅做事件失效，不新增创建/更新工作流入口。
