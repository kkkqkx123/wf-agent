# 后端 API 清单与 Preview Mock 补齐方案

本文整理当前后端 API 面、前端 services 的引用范围，以及 preview 模式 fixture mock 的覆盖缺口，并给出按批次补齐的实施计划与验收方式。目标不是让 preview 模拟真实执行语义，而是让每个前端可达接口都能返回与后端契约一致的结构，避免 preview 页面因 404 进入错误态。

## 一、后端 API 盘点

后端路由由 `crates/app/wf-server/src/router.rs` 统一合并：业务域挂在 `/api/v1`，`/health`、`/system/*`、`/metrics` 保持根路径。契约快照为 `crates/app/wf-server/openapi.json`，前端类型为 `apps/web-app/src/lib/api/schema.d.ts`。

按 OpenAPI tag 统计（操作数 = GET/POST/PUT/PATCH/DELETE）：

| 领域 | 主要路径 | 操作数 |
|---|---|---:|
| workflow | workflows / executions / approvals / interactions | 139 |
| agent | agent-loops / agent-definitions / agent-executions / agents / agent-checkpoints | 124 |
| system | system / events / server / storage / dependencies / info / health | 86 |
| template | templates/node、trigger、library | 58 |
| llm | llm / scripts / tools / tool-registry | 57 |
| observation | analysis / artifacts / logs / query / search / mentions / unified-executions | 56 |
| checkpoint | checkpoints / file-checkpoint / execution checkpoints | 56 |
| entity | messages / tasks / variables / skills / interactions | 45 |
| chat | chat | 39 |
| git | git | 19 |
| web | preferences / favorites / batch | 13 |
| fs | fs | 12 |
| trigger | triggers / trigger-executions / hooks | 11 |
| retention | system/retention + execution favorite/archive/lifecycle | 9 |
| rag / pty | rag / pty | 7 / 7 |
| cli | cli | 1 |

合计 641 条路径、739 个操作。

## 二、Preview Mock 机制

- `vite.config.ts` 在 `--mode preview` 下把 `#lib/api/client` 别名到 `client.preview.ts`，页面完全不访问后端。
- 路由内核为 `apps/web-app/src/lib/api/mock/router.ts`：按注册顺序匹配路径模板；未命中返回 404，services 层会抛出 `ApiHttpError`。
- 域路由由 `apps/web-app/src/lib/api/mock/registry.ts` 统一注册；静态数据位于 `apps/web-app/src/lib/fixtures/`。
- 当前没有“service 引用了但 mock 未注册”的守卫测试。

## 三、覆盖现状

以 services 中的字面量 `/api/v1/...` 调用为口径（动态拼接与辅助函数调用未计入，因此是下界）：

| 指标 | 数值 |
|---|---:|
| 前端引用接口 | 332 |
| 已注册 mock 模式 | 244 |
| 前端引用且已覆盖 | 225（约 68%） |
| 未覆盖 | 107 |
| 与后端契约不一致的 mock | 2 |

逐域覆盖率：

| 领域 | 前端引用 | 已 Mock | 缺口 | 覆盖率 |
|---|---:|---:|---:|---:|
| template | 43 | 8 | 35 | 19% |
| workflow | 63 | 32 | 31 | 51% |
| retention | 9 | 0 | 9 | 0% |
| system | 20 | 11 | 9 | 55% |
| llm | 17 | 8 | 9 | 47% |
| checkpoint | 51 | 45 | 6 | 88% |
| agent | 52 | 47 | 5 | 90% |
| observation | 13 | 11 | 2 | 85% |
| entity | 4 | 3 | 1 | 75% |
| chat / git / web / fs / trigger / rag / pty | — | — | 0 | 100% |

### 缺口分组

1. template（35）：node/trigger 模板 CRUD、草稿、版本、编辑锁、dry-run 校验、rollback、library usage。
2. workflow（31）：执行详情图/节点追踪/分析/生命周期；workflow CRUD/校验/导入/执行；图分析与布局。
3. retention（9）：保留策略读写与扫描、执行收藏/归档/保留包恢复/生命周期。
4. system（9）：远端 backends 列表与部署计划/探测/任务、事件清空。
5. llm（9）：LLM 登录认证流程、工具详情/执行/参数校验。
6. checkpoint（6）：file-checkpoint sync 配置/提示/对账/导出/导入/rebase。
7. agent（5）：agent-definitions CRUD、agent-loops dispatch、agents validate。
8. observation（2）：全局搜索、提及搜索。
9. entity（1）：skill 内容读取。

### 失配路由

- mock 注册了 `GET /api/v1/checkpoints/stats`，后端实际为 `/api/v1/agent-checkpoints/stats`（后者已存在）。
- mock 注册了 `GET /api/v1/file-checkpoint/diff/staged/{id}`，后端只有 `diff/actors/{a}/{b}` 与 `diff/main/{id}`，服务层也未调用该路径。

## 四、页面影响

- 执行详情：分析页签依赖 slow-nodes/decision-points/failed-nodes/efficiency，节点追踪依赖 nodes/input-context/llm-reasoning-path，图交互依赖 graph/neighbors。这些缺失会让分析视图与节点面板直接报错。
- 模板详情：草稿、版本、编辑锁、rollback、dry-run 校验缺失，DefinitionCapabilities/Drafts/Versions 与 edit-lock store 不可用。
- 设置页：保留策略与远端 backends 面板不可用。
- 资源页：LLM 登录弹窗、工具运行弹窗、skill 内容弹窗不可用。
- 全局搜索与提及搜索不可用。

## 五、补齐设计

### 分层原则

1. **只读优先**：先补执行详情、模板详情、系统与认证的读接口，直接消除主要页面错误态。
2. **写操作走内存态**：用模块级 Map/计数器保存状态，初始化时从 fixture 深拷贝；与现有 RAG、PTY、preferences 的会话内状态保持一致。
3. **契约对齐**：返回体使用 services 实际消费的 snake_case 字段；列表统一 PageView/CursorPageView；错误使用现有 `MockRouteError` 标记。
4. **可派生的不新增字面量**：执行图、节点追踪、分析数据从 `fixtures/executions.ts` 的 executionGraphs/executions 派生；模板草稿/版本/锁新增独立 fixture。

### 新增与扩展模块

- `fixtures/definitions.ts`：node/trigger 模板、草稿、版本、锁初始状态。
- `fixtures/executionDetail.ts`：节点追踪、输入上下文、推理步骤、分析聚合、生命周期。
- `fixtures/system.ts`：远端 backends、部署计划/任务、保留策略、LLM 认证提供方。
- 扩展 `routes/executions.ts`：执行图/节点/分析/生命周期/控制。
- 扩展 `routes/definitions.ts`：kind 参数化的模板草稿/版本/锁/CRUD/校验；agent-definitions CRUD；agents validate。
- 扩展 `routes/workflows.ts`：workflow CRUD/校验/导入/执行、图分析、布局。
- 扩展 `routes/system.ts`：backends、retention、events 清空。
- 扩展 `routes/resources.ts`：工具详情/执行/参数校验、skill 内容、LLM 认证。
- 扩展 `routes/insights.ts`：search、mentions/search。
- 扩展 `routes/file-checkpoint.ts`：sync 六个接口。
- 扩展 `routes/agent-loops.ts`：dispatch。

### 守卫与测试

1. 给 mock router 增加 `has(method, template)` 查询。
2. 新增覆盖测试：扫描 services 中的 `/api/v1/...` 字面量，逐一断言 `has`；未覆盖即失败。这样缺口清单变成可执行回归。
3. 新增 smoke 测试：执行详情分析链路、模板详情草稿/版本/锁链路、设置页 retention/backends 链路各走一遍。
4. 校验命令：`npm test`、`npm run check:preview`、`npm run dev:preview` 人工走查。

## 六、实施顺序

1. 扩展 router 与修正失配路由。
2. 新增 fixtures（definitions / executionDetail / system）。
3. 执行详情只读接口与生命周期。
4. template/definition 读写接口。
5. workflow CRUD/校验/导入/执行/图分析/布局。
6. retention/system backends/llm auth/tools/skills/search/mentions/file-sync/agent 其余缺口。
7. 注册新路由、补充覆盖测试与 smoke 测试。
8. 运行 vitest 与 preview 类型检查并修复。

## 七、验收标准

- services 中所有字面量 `/api/v1/...` 调用都能在 mock router 命中，不再出现 `NOT_FOUND`。
- 执行详情分析页签、节点追踪面板、模板详情草稿/版本/锁、设置页保留策略与远端面板、资源页三个弹窗在 preview 下可正常渲染。
- 不再存在与后端契约不一致的 mock 路由。
- `npm test` 与 `npm run check:preview` 通过。

## 八、实施结果

已按第六节顺序完成：

1. mock router 增加按模板查询的 `has`，并让成功/失败 envelope 带上 `response` 字段，使 `deleteWorkflow`、`recap`、`title` 等读取 `response.ok` 的调用在 preview 下可用。
2. 移除失配路由 `GET /api/v1/checkpoints/stats` 与 `GET /api/v1/file-checkpoint/diff/staged/{id}`。
3. 新增 `fixtures/definitions.ts`、`fixtures/executionDetail.ts`、`fixtures/system.ts`。
4. 执行详情补齐 graph/nodes/analysis/lifecycle/favorite/archive/restore/control。
5. template/definition 补齐 node/trigger 的 CRUD、草稿、版本、编辑锁、校验、rollback、usage，以及 agent-definitions CRUD 与 agents validate。
6. workflow 补齐 CRUD、import、validate、execute、metadata、版本详情、图分析与布局。
7. retention、system backends、LLM auth、tools、skills、search、mentions、file sync、agent loop dispatch、events 清空全部补齐。
8. 新增 `coverage.test.ts`（service 引用与 mock 注册的守卫）与 `previewFlows.test.ts`（执行详情、模板编辑、设置、资源、搜索五条链路 smoke）。

验证结果：

- `npm test`：60 个测试文件、553 个用例全部通过。
- `npm run check:preview`：0 error、0 warning。
- `npm run typecheck`：通过。
- 变更文件的 ESLint 检查：通过。
