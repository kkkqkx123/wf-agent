# 组件资源级联后续改进设计

> 状态：**设计稿，待评审，未实施**。
> 前置方案：`docs/plan/component-resource-cascade-governance.md`、`docs/plan/component-resource-cascade-closure.md`（其 D1–D20 继续有效，本方案在其基础上处理四项遗留问题）。
> 范围：反向依赖索引化、Web/TUI 能力补齐、OpenAPI 强类型化、草稿列表校验聚合。

## 1. 现状与问题证据

### 1.1 反向依赖仍是每次写请求全库扫描

- `crates/app/wf-api/src/infra/dependency.rs` 的 `find_dependents` 每次都执行 `ctx.storage.workflow.list(None)` 拉取全部工作流并逐节点、逐候选 id 匹配；同时遍历内存中的 agent 模板注册表、以及 `storage.trigger_template.list(None)` 的触发器目标引用。
- 所有定义写路径（工作流/Agent/触发器/节点模板的保存、草稿提升、导入、克隆、回滚、模板库写入口）都会经 `apply_write_impact` 调用 `check_update_impact`，而后者先调用 `find_dependents`，再做模板展开后的正式校验；删除保护路径（节点模板、Agent 模板、工作流删除）也直接调用 `find_dependents`。
- 查询与审计（`GET /dependencies/dependents`、`/dependencies/impact`、`/dependencies/audit`）复用同一全库扫描。写入量随定义规模线性放大，即使没有任何下游引用，也要完整扫描并反序列化所有流程。
- 前置方案 D7 只做了“同一工作流命中点复用一次加载与一次校验”，并因持久化 schema 与一致性维护成本暂缓持久化索引；这一开放项目前仍然是写路径上的主要固定成本。

### 1.2 Web 与 TUI 能力差距

- Web 端有 17 个路由页面文件（`apps/web-app/src/routes`，含模板编辑器详情页），覆盖聊天、执行、检查点、洞察、Git、IDE、终端、事件、模板库/模板编辑器、资源库、目录策略、RAG、设置、开始页；TUI 有 15 个屏幕（`tui-core::screen_data::ScreenKind`），覆盖 Dashboard、Workflow、Executions、Insights、Interactive、Checkpoints、Settings、Catalog、Git、FileWorkspace、FileTimeline、FileSync、EditSessions、FileApprovals、Conflicts。
- TUI 在定义管理域基本只读：
  - Workflow 屏只有列表/详情与删除，没有创建、编辑、草稿、版本、回滚、发布/取消发布、生命周期、依赖影响查看。
  - Catalog 屏将 `/templates/library`、`/tools`、`/scripts`、`/skills`、`/skills/enabled`、`/events` 六路数据合并成只读行列表，没有草稿/锁/版本/校验/提升/导入导出/发布，也没有按模板与资源拆分的操作入口。
  - 触发器定义仅作为模板库条目出现，没有独立管理界面与触发器执行视图。
- Git 域差距最大：Web 的 `services/git.ts` 使用约 28 个 `/api/v1/git/*` 端点（状态、差异、提交历史、分支、标签、Stash、远端、Worktree、Blame、Reflog 等），TUI 只调用 `/api/v1/git/files` 一个端点。
- Settings 域：TUI 仅有 LLM Profile 列表与默认切换、主题、本地开关、插件设置与认证面板；Web 还覆盖 Profile/Provider/Backend 管理、Retention、集成、备份导入导出。目录策略、RAG、IDE/LSP、PTY 终端在 TUI 无入口；事件在 TUI 仅以 Catalog 合并列表的 200 条截断形式展示，无筛选、搜索、时间线视图。
- 反向看，TUI 的 FileWorkspace/FileSync/Conflicts/EditSessions/FileApprovals 能力在 Web 端分散在检查点页签中；因此能力补齐不是简单单向复制，而是需要明确每个域在 Web、TUI、Headless CLI 三端的归属。
- 前置方案 D11 的“TUI 仅做事件失效、不新增写入口”已经无法覆盖当前需求；同时 TUI 大量拉取仍使用 `get_json::<serde_json::Value>` 与多候选字段名猜测（如 `name/title/display_name`），在契约变化时静默退化，补齐新能力前必须先解决类型化底座。

### 1.3 OpenAPI 契约大面积退化为 `Value`

- `crates/app/wf-client/openapi.json` 当前有 701 条路径、806 个操作、506 个组件 schema。其中 **469 个成功响应**使用 `ApiEnvelope_Value`、`ApiEnvelope_PageView_Value`、`ApiEnvelope_CursorPageView_Value` 或 `CappedView_Value` 泛型；**47 个请求体**是 `{}` 空 schema；仅 3 个组件 schema 内出现 `Value`。
- `crates/app/wf-server/src/openapi.rs` 的模块注释明确写着“`data` 保持通用 JSON（`serde_json::Value`），除 wf-server 本地视图类型外领域类型无需 `ToSchema`”，这是当前大量 `Value` 注解的制度性来源。
- 注解与实际返回已经存在漂移风险：`api/system/dependencies.rs` 的 `handle_impact` 实际返回 `UpdateImpactReport`，但 OpenAPI 注解为 `ApiEnvelope<serde_json::Value>`，而同一文件已有 `PromoteReportDoc`/`DependentImpactDoc` 可用却未复用；四类草稿端点均由手写处理器重复实现，注解口径也不一致（工作流草稿的保存注解为 `Value`，Agent/节点/触发器草稿列表/详情/校验为 `Value`，部分保存响应又标注 `String`）。
- 两个代码生成消费者同时受阻：
  - `tools/openapi-codegen` 用 `openapi-typescript` 从快照生成 `apps/web-app/src/lib/api/schema.d.ts`（约 7.6 万行），`ApiEnvelope_Value` 在 TS 侧退化为宽泛未知类型，导致 `apps/web-app/src/lib/services` 378 处 API 调用中有 196 处写成 `call<unknown>`，`resources.ts` 甚至留下注释“schema 大多是 unknown，所以本地手写 DTO 镜像后端字段”，`definitions.ts` 手写 `toDraft/toLock/toPromotion/toDependent` 等解析。
  - `crates/app/wf-client/build.rs` 用 `progenitor` 从同一快照生成 Rust 客户端，`Value` 端点只能生成通用 JSON 类型；TUI fetch 与 action 代码中约 40 处用 `get_json` 拉取 `Value`/裸 JSON 并手工读字段。
- 预览 mock 已出现契约漂移却无人发现：`apps/web-app/src/lib/api/mock/routes/definitions.ts` 中 Agent 草稿提升返回 `[]`，真实端点返回 `PromotionDoc`，因为类型是 `unknown`，编译与预览都不会报错。
- `wf-types` 已有可选 `utoipa` feature（`cli.rs`、`message/anchors.rs`、`version.rs` 已使用），`wf-server` 已有 71 个文件、431 处 `ToSchema`；基础设施具备，缺的是覆盖口径、DTO 归属规则与门禁约束。
- `tools/openapi-codegen/package.json` 的 `gen:check` 只检查 `schema.d.ts` 文本是否包含快照路径字符串，不校验生成物是否最新、不校验是否又新增了未类型化端点，也不校验 mock 与契约一致。

### 1.4 草稿列表校验是前端 N+1，且会丢失非法草稿

- 四类草稿列表端点（`/workflows/drafts`、`/agents/drafts`、`/templates/node/drafts`、`/templates/trigger/drafts`）目前只返回草稿文档数组，且 OpenAPI 注解为 `ApiEnvelope<serde_json::Value>`。
- Web `apps/web-app/src/lib/services/definitions.ts` 的 `listDefinitionDrafts` 先请求列表，再对每个草稿调用 `validateDefinitionDraft`，用 `Promise.allSettled` 并行，但随后 **过滤掉 rejected 项**。
- 服务端 `validate_draft_complete` 对不可提升的草稿返回 `ApiError::Validation`（`complete_dry_run` 与工作流/Agent 校验都会这样返回），HTTP 层转成错误响应；因此**非法草稿在列表服务里被当作请求失败过滤掉，用户看到的是草稿凭空消失**，而不是带着校验原因出现。`getDefinitionDraft` 同样是“详情 + 校验”两次请求；`DefinitionCapabilities` 的“重新校验”按钮也把非法草稿当作校验请求失败弹错误 toast。
- 校验本身会重新 `get_draft` 读一次草稿；工作流校验还会展开节点模板并做完整正式校验。列表没有分页，列表项很重，N 个草稿带来 N+1 次网络往返和 N 次重复加载。
- 只有工作流草稿提供 `promote-all`，且返回手写的 `serde_json::json!` 数组，没有类型契约；四类草稿处理器各自重复实现，长期会继续漂移。

## 2. 目标与边界

目标：

1. 把反向依赖查询从“每次写请求全库扫描”改为“一次构建、写时增量维护的物化反向索引”，并保持影响报告、删除保护、审计与事件语义完全不变。
2. 明确 Web/TUI/Headless 能力矩阵与分层，补齐 TUI 在定义管理、依赖影响、事件、Git、设置、资源、RAG、目录策略上的关键能力，写入类能力采用受控、可撤销、带锁与影响反馈的交互模型。
3. 以领域切片方式把 OpenAPI 成功响应与请求体强类型化，使 TypeScript 与 Rust 两个生成客户端都能提供可用类型，并建立防回退门禁。
4. 把草稿校验聚合到列表/详情响应中：一次请求返回每个草稿的结构化校验结果，非法草稿保留在列表中并展示阻塞错误；校验端点对非法草稿返回 200 结构化结果。

边界：

- 不引入持久化反向索引表（见 D21），不新建独立索引服务。
- 不在 TUI 重做完整表单、画布图编辑、IDE/LSP、PTY 终端页面；这些明确归 Web 或 Headless。
- 不改变草稿提升本身“校验不通过即拒绝”的语义，只改变列表/预览/校验结果的表达方式。
- 按项目“开发期不做向后兼容”约定，响应结构变更同步更新调用方、生成物与 mock；不保留旧格式兼容分支。

## 3. 决策总表

以下 D21–D32 为本方案最终决策。

| 编号 | 决策点 | 备选 | 最终决策 | 理由 |
|---|---|---|---|---|
| D21 | 反向索引形态 | 继续保持全库扫描 / 进程内物化索引 / 新增持久化边表 | **进程内物化反向索引**：首次需要时一次性全量构建，之后由定义写路径增量维护；全量扫描保留为降级与重建路径 | 服务端单进程、单存储上下文，重启一次全量构建的成本与当前单次写请求扫描相当；持久化边表需要新存储表、schema 版本、崩溃窗口对账与跨进程失效机制，当前规模收益不足，触发条件见 4.1.5 |
| D22 | 索引语义与数据模型 | 索引内保存匹配后的候选 id / 保存原始引用并由查询时解析候选 | **索引保存“依赖方文档的出边集合”**（依赖方 kind/id、节点 id、字段、资源 kind、原始引用 id），查询时沿用现有 `resolve_candidates` 展开工具/脚本/触发器别名；抽取逻辑收敛为唯一纯函数，全量扫描、构建、增量刷新、删除保护共用同一抽取器 | 避免 id/name 别名与注册表解析把索引构建变成 N 次存储查询；单一抽取器保证索引结果与扫描结果逐项一致，语义范围与现状一致，不借本次新增依赖种类 |
| D23 | 索引维护时机与失败策略 | 每次写都重建整个索引 / 仅在影响检查内顺带刷新 / 独立刷新钩子 | **定义写入口持久化成功后刷新该文档出边；删除入口移除该文档节点；`apply_write_impact` 先刷新再查询受影响方**。布局保存、发布标记切换等不改变引用的写不刷新。索引刷新失败只记日志并把索引置为未就绪，下一次查询回退全量扫描并触发重建；不把已提交的写请求变成失败 | 与现有写后钩子同生命周期；刷新只处理单个文档，成本 O(该文档节点数)；索引是可丢弃的派生缓存，失败不应影响业务写入与事件发布 |
| D24 | Web/TUI 能力分层 | 两端逐页面对齐 / TUI 继续只做事件失效 / 按终端适配度分层 | **三级分层**：T0 终端原生对齐（读取与受控写入），T1 经 `$EDITOR`/共享命令适配器补齐，T2 明确 Web-only 并提供复制网页链接交接；D11 的“TUI 不新增写能力”由受控写能力取代 | 终端不适合复杂表单、画布与富可视化，但定义查看、校验、提升、回滚、影响查看、Git 核心操作、事件查看适合终端键盘流；分层避免为对齐而复制全部 Web UI |
| D25 | TUI 定义写交互 | 在 TUI 内重做完整表单 / 调用外部 `$EDITOR` 编辑 JSON 文档 | **采用“获取编辑锁 → `$EDITOR`（经 `with_restored`）编辑 JSON 文档 → 保存草稿 → 展示聚合校验结果 → 确认后提升/回滚/删除 → 展示影响报告摘要”**；锁冲突展示持有者，取消与异常退出释放锁 | 复用已有编辑器交接与锁/草稿/提升 API，避免在 TUI 中维护第二套表单校验；关键危险操作都有确认模态框与影响反馈，且与 Web 共用同一后端契约 |
| D26 | TUI 屏幕组织 | 把所有能力继续塞进 Catalog 合并列表 / 新增域屏幕与子视图 | **Catalog 保留为跨资源浏览与搜索定位；新增 Definitions（按工作流/节点/触发器/Agent 模板过滤，详情含草稿/版本/影响子视图）、Events 屏幕；Git 与 Settings 扩为多子视图；RAG 与目录策略新增只读屏幕（编辑走编辑器或 Web）**；新屏幕通过侧边栏/命令面板进入，不占用有限数字直达位 | 当前 Catalog 把六类数据混在一张行列表里，既难操作也无法承载详情与动作；按域拆屏符合现有 `ScreenData` 按屏建模方式，数字直达位只保留给高频屏幕 |
| D27 | OpenAPI DTO 归属 | 直接给所有 wf-types 领域类型加 `ToSchema` / 全部在 wf-server 手写 DTO / 混合 | **以传输 DTO（`*Doc`/`*View`）为主**，放在 wf-server 路由模块或共享 doc 模块，处理器直接构造并返回 DTO；仅对 serde 形状本身就是稳定契约且 schema 友好的 wf-types 类型通过现有可选 `utoipa` feature 复用 | 领域聚合类型与持久化形状耦合（含 `Value`、内部字段、布局等），直接曝光会让每次领域改动都变成 API 契约改动；传输 DTO 可控制字段与枚举形状，并让注解类型与实际返回类型一致，杜绝漂移 |
| D28 | 强类型口径与门禁 | 一次性全量替换 / 无限期允许 `Value` / 分域推进加棘轮门禁 | **禁止新增成功响应或请求体使用 `serde_json::Value` 泛型**；存量动态端点进入 allowlist（每个附原因，如动态聚合、观测检索、插件自定义载荷），门禁只减不增；`gen:check` 升级为“临时重新生成并比对 + 路径覆盖 + 未类型化计数校验”，并增加 `cargo check -p wf-client`（progenitor 生成）与 `svelte-check` 作为提交门禁 | 一次性改完 806 个操作回归面过大；按域切片并锁住回退能持续收敛。两个生成器对 3.1/3.0 归一化能力有限（当前只处理 nullable 与 SSE 剔除），门禁必须同时验证两个消费者能生成并通过编译 |
| D29 | 草稿列表/详情/校验契约 | 保留列表仅返回文档，由客户端逐个校验 / 列表内嵌聚合校验并拆分摘要与详情 | **列表返回精简摘要 + 聚合校验（不含整份文档）**：`id`、`name`、`updated_at` 与 `validation { status, errors, warnings }`，`status` 为 `valid/invalid/unavailable`；**详情返回类型化文档 + 校验结果**；**校验端点对存在的非法草稿返回 200 结构化结果**，仅缺失或存储故障返回错误；`promote-all` 返回类型化条目（id、ok、report、error） | 列表不再传输多份大文档，四类端点共享同一摘要结构；非法草稿不再被 HTTP 错误吞掉；详情一次请求拿全；校验结果中阻塞错误与告警分开，UI 可直接区分展示 |
| D30 | 校验聚合执行策略 | 串行逐条 / 无限制并行 / 复用列表文档 + 有界并发 + 单条隔离 | **基于列表已加载的草稿文档直接校验，不再二次读取**；有界并发（初始上限 4）；保持列表顺序；单条校验/反序列化失败只标记该条 `unavailable` 并附消息，不影响其他条目；列表支持 `definition_id` 与可选 `limit/offset`，只对返回页计算校验。首期不做跨请求缓存，压测显示需要时再加“内容哈希 + 依赖版本纪元”的进程内 LRU | 列表典型规模很小，首期引入缓存会带来上游定义变更后的失效复杂度；复用文档与有界并发已消除 N+1 与重复读取，单条隔离保证列表可用性 |
| D31 | 多端客户端消费 | 继续在服务里手写 unknown 解析 / 直接用生成类型贯穿 UI / 生成类型止于服务边界 | **服务层直接消费生成的 schema 类型（Web `components['schemas']`、Rust `wf_client::models`/generated 方法）**，在服务边界映射为现有 camelCase 领域模型；迁移域内删除 `call<unknown>`、`get_json::<Value>` 与候选字段名猜测；预览 mock 与真实契约同型并纳入覆盖测试 | 生成类型只有进入服务层才真正减少漂移；保留领域模型映射边界可避免把 snake_case 契约泄漏到页面与组件状态 |
| D32 | 切片交付与生成物同步 | 先改后端注解后续再补客户端 / 每域一次对齐 | **按领域切片一次完成**：DTO/注解变更、`openapi.json` 快照刷新、`schema.d.ts` 重新生成、Rust 客户端重新编译、Web/TUI 调用点与 mock 更新必须在同一切片内完成，不保留半迁移状态 | 快照是唯一契约源，两个生成器与两套客户端都从它派生；半迁移会让 `unknown` 继续掩盖错误，也违反项目无向后兼容约定 |

## 4. 分主题设计

### 4.1 反向依赖索引化

#### 4.1.1 索引模型

- 索引保存两类视图：
  - **正向出边**：以“依赖方文档”为键（workflow、agent_template、trigger_target 三类，与当前 `DependentEntry.dependent_kind` 一致），保存该文档抽取出的全部引用边。每条边记录资源种类、原始引用 id、节点 id、字段路径；文档名称、依赖方 id 在查询投影时补齐。
  - **反向映射**：以 `(DependencyKind, 原始引用 id)` 为键，值为依赖位置列表；值为 `DependentEntry` 的集合，排序与去重键保持当前 `find_dependents` 的 `(workflow_id, node_id, field)` 规则。
- 候选 id 解析保持在查询侧：工具/脚本/触发器仍通过 `resolve_candidates` 展开 id/name 别名后逐个键查询反向映射，因此与现有匹配语义一致。
- 引用抽取实现为唯一纯函数，覆盖当前 `node_matches`、`workflow_level_tool_hits`、`agent_matches` 以及触发器 producer target 的全部规则（含 typed `NodeReference` 的 `SubWorkflow`/`TriggeredWorkflow`/`TriggerTemplate`/`NodeTemplate`、配置中的 profile/tool/script 字段、内联 Agent 定义字段、工作流级 `available_tools`）。抽取器产出原始引用边，不访问存储。
- 增量刷新以文档为单位：保存定义后重新抽取该文档出边，与旧出边集合比较；有变化则原子替换正向与反向映射，无变化（例如仅布局或无关元数据变化）跳过写入。

#### 4.1.2 构建、查询与维护流程

- **构建**：首次依赖查询或首个定义写钩子触发一次性全量构建（单飞，避免并发重复构建）。构建输入与当前扫描来源一致：`workflow.list(None)`、Agent 模板注册表、`trigger_template.list(None)`；构建期间加异步互斥，其他请求等待或走降级扫描。
- **查询**：`find_dependents` 先解析候选 id，再从反向映射一次取出合并、排序、去重；输出结构与现有完全一致，调用方（影响检查、删除保护、HTTP 查询）无需变化。索引未就绪或不可用时，调用现有扫描实现作为降级。
- **刷新**：在 `apply_write_impact` 进入影响检查之前刷新被写定义的出边（此时该定义已持久化且注册表已更新）；节点模板的写不产生“文档出边”语义（当前抽取范围不含节点模板作为依赖方），不触发刷新。删除路径在删除成功、发布 `DefinitionChanged(deleted)` 前移除该依赖方文档节点。
- **删除保护**：删除前的 `find_dependents` 走索引查询；工作流删除结果中过滤自身的逻辑保持不变。
- **失败处理**：刷新或构建失败仅打印告警并把索引标记为未就绪/失效，下一次查询回退全量扫描并重新尝试构建；不改变写请求成功语义，也不跳过事件发布。
- **不刷新的写**：`save_workflow_layout`、`reset_workflow_layout`、`set_published`/`publish`/`unpublish` 等不改变引用关系的写路径不刷新索引，避免无谓计算。

#### 4.1.3 写路径接入清单

需要保证以下写入口在持久化成功后刷新或移除索引节点（部分已调用 `apply_write_impact`，可直接在其内部统一完成；删除类需显式调用移除）：

- 工作流：`save_workflow_with_impact`、`clone_workflow`、`derive_workflow_from_template`、`rollback_workflow`、模板库 `register_workflow_template`/`update_workflow_template`、草稿提升中的工作流分支、导入/替换类入口、`delete_workflow`。
- Agent 模板：`template_library/agent_templates.rs` 的登记/替换/更新/导入/回滚/版本快照恢复，以及 `promote_draft` 的 Agent 分支；删除 Agent 模板时移除节点。
- 触发器模板：`trigger::template` 的保存/替换/导入，以及 `promote_draft` 的 Trigger 分支；删除时移除节点。
- 节点模板：只影响其作为被引用资源的删除保护与影响检查，不写索引出边；删除时无需移除出边，但需确保其入边在删除前为空（现有删除保护已保证）。

#### 4.1.4 一致性与测试

- 不变量：任意时刻反向映射等于“对所有当前依赖方文档运行抽取器”的全量结果。单元测试需在覆盖全部引用类型的固定夹具上断言索引查询与全量扫描结果逐项相等（含排序、去重、别名、pinned 版本节点、触发器目标、Agent 模板）。
- 写后测试：新增定义、修改引用、删除定义、删除被引用资源保护、提升草稿后，后续依赖查询均不包含过期位置。
- 故障测试：索引刷新失败后查询仍返回正确结果（走扫描降级）且索引重建后恢复高效路径；索引构建失败不阻塞写请求。
- 性能口径：单次定义写的影响检查不再触发 `workflow.list(None)` 全量读取（除首次构建或降级），构建成本只在进程生命周期内发生一次；影响检查剩余成本仅与真实依赖方数量及校验成本相关。

#### 4.1.5 暂不持久化的理由与后续触发条件

- 当前部署形态是单进程 `wf-server` 持有单一 `StorageContext`，定义写全部经过 wf-api 写入口，进程内索引与业务数据一致；崩溃重启后重新构建即可恢复，不存在持久化边表与定义行之间的崩溃不一致窗口。
- 若未来出现以下任一情况，再评估“持久化边表 + 启动校验/重建命令 + 定义修订号水位”方案：多实例共享同一 Postgres 数据库并都能写定义；单次冷启动全量抽取超过约定预算；定义规模增长导致索引常驻内存超预算。持久化方案应把边行视为可重建缓存，并在读取侧提供显式重建与按修订号校验的修复路径。

### 4.2 Web/TUI 能力补齐

#### 4.2.1 能力矩阵与分级

| 域 | Web 现状 | TUI 现状 | 分层与目标 |
|---|---|---|---|
| 工作流/节点/触发器/Agent 模板管理 | 模板库、模板编辑页、草稿/锁/版本/校验/提升/回滚/导入导出/发布、画布 | 仅 Workflow 列表详情+删除；Catalog 只读列出模板库条目 | **T0**：Definitions 屏支持按 kind 列表/详情、草稿聚合校验、版本列表与回滚、生命周期、发布切换、依赖影响/dependents 查看；编辑通过 `$EDITOR` JSON 保存草稿并提升 |
| 依赖影响与 stale | `DefinitionCapabilities` 展示 dependents/impact，支持按需刷新 | 无入口 | **T0**：详情子视图展示影响报告与 stale 标记，写完展示影响摘要；索引与草稿聚合接口直接复用 |
| 事件 | `/events` 时间线、搜索、筛选、SSE | Catalog 合并列表最多 200 条 | **T0**：独立 Events 屏，支持类型/时间筛选、搜索、详情与实时刷新；复用现有事件 SSE 失效映射 |
| Git | 约 28 个端点，完整 Git 页面 | 仅 `/git/files` 列表 | **T0**：状态、差异、提交历史、分支列表只读子视图；**T1**：暂存/提交/切分支/Stash/推送经确认模态框调用类型化客户端 |
| 设置/Profile/Provider/Backend/Retention/Portability | 完整设置、资源、认证、后端、保留策略、备份恢复 | Profile 列表/默认切换、主题、本地开关、插件设置、认证面板 | **T0**：只读分节展示 Profile/Provider/Backend/Retention；**T1**：Profile/Provider 的增改经编辑器或共享命令适配器；备份导入导出、认证登录保留 Web/CLI 为主，TUI 仅提供链接交接 |
| 资源库（工具/脚本/技能） | `/resources` 增删改、校验、执行、启用切换 | Catalog 只读列出工具/技能/脚本状态 | **T0**：只读详情与可用状态；**T1**：校验、执行、启用/停用经 TUI 动作；创建/编辑经 `$EDITOR` + 类型化接口 |
| RAG | `/rag` 集合/检索/写入 | 无 | **T1**：只读集合浏览与查询（Headless CLI 已有 `rag` 命令）；写入与抓取配置归 Web/CLI |
| 目录策略 | `/directory-policies` 页面 | 无 | **T1**：只读列表 + 经 `$EDITOR` 编辑策略文档并确认保存 |
| IDE/LSP、PTY 终端、画布图编辑、备份恢复 UI、新手引导、富可视化分析 | 有 / 部分有 | 无 | **T2 Web-only**：TUI 不实现；通过现有 `/web` 链接复制、命令提示或 Headless 对应命令交接，并在帮助中说明 |
| 检查点/文件审批/编辑会话/文件同步/冲突 | 检查点页签内 | 独立屏幕，较完整 | 保持并纳入回归：新增能力不得破坏现有文件检查点与冲突动作 |

#### 4.2.2 TUI 侧共性架构约定

- **类型化客户端**：新增/改造的 fetch 与 action 必须使用 `wf-client` 的 generated 模型或类型化 helper，不再出现新的 `get_json::<serde_json::Value>` 与多字段名猜测；`client.rs` 的 JSON escape hatch 仅保留文档已列的动态观测、导出、实体载荷、流式传输等类别，并随 OpenAPI 切片同步缩减。
- **数据与绘制分层**：`tui-core` 只定义纯展示行模型（`ScreenData` 各行结构保持无领域类型）；领域类型只在 `wf-tui/src/fetch/<domain>.rs` 的映射层出现；`tui/actions/<domain>.rs` 负责写动作与反馈。新增屏幕遵循该划分。
- **定义写动作流程**：详情页触发编辑 → 调锁接口获取租约（已有 Workflow 锁 helper，其余 kind 走类型化锁端点，冲突时展示持有者与到期时间）→ 经 `with_restored` 打开 `$EDITOR` 编辑 JSON 文档 → 保存草稿 → 用聚合后的详情校验结果展示 blocking errors 与 warnings → 用户确认后提升/回滚/删除/发布 → 展示影响报告摘要并刷新相关屏幕；取消、保存失败或退出编辑器未保存时释放锁，锁过期需重新获取。
- **失效联动**：`live.rs` 的 `impact_for_event` 为新增屏幕补充 `DefinitionChanged` 等事件映射；`is_live_screen` 纳入新屏幕；保持“不是所有事件都刷新 sidebar”的既有约束。列表屏沿用 `r` 刷新、`/` 过滤与按请求 key 丢弃过期结果机制。
- **降级与安全**：多数据源的详情页（如 Definitions 同时拉草稿、版本、影响）各源独立降级，失败区保留错误提示而非让整屏失败；认证凭据、API Key、Token 不进入任何屏幕行与详情；远程 Git 推送、提升、回滚、删除、批量清理必须走确认模态框。
- **屏幕与导航**：扩展 `ScreenKind` 增加 Definitions、Events、Rag、DirectoryPolicies，Git 与 Settings 增加子视图枚举；无数字直达位的新屏幕经侧边栏、Dashboard 入口与命令面板可达；更新 `docs/app/cli/04-wf-tui.md` 的操作清单与键位表。

#### 4.2.3 实施阶段

- **阶段一（只读补齐，T0 读）**：Definitions 屏（模板/工作流/Agent/触发器定义，详情含草稿摘要+校验、版本、生命周期、依赖影响/dependents）；Events 屏；Git 状态/差异/历史/分支只读；Settings 分节只读；RAG 与目录策略只读。依赖 OpenAPI 定义域与依赖报告即已强类型化。
- **阶段二（受控写入，T0/T1 写）**：草稿保存/锁/校验/提升/回滚/删除/发布；资源校验/执行/启停；Git 暂存/提交/分支/Stash/推送；Profile/Provider 经编辑器或共享命令适配器；目录策略编辑；RAG 查询参数与结果详情完善。
- **阶段三（收尾与非目标登记）**：按矩阵把剩余 Web 域标为 T2 并记录交接方式；补齐 TUI 测试快照与文档；评估是否需要新增命令面板命令别名。画布、IDE/LSP、PTY、备份 UI 不进入 TUI 实现范围。

### 4.3 OpenAPI 强类型化

#### 4.3.1 契约建模约定

- **响应与请求体不再使用 `Value` 泛型**：`ApiEnvelope<T>`、`PageView<T>`、`CursorPageView<T>`、`CappedView<T>` 的 `T` 必须是命名的 `ToSchema` 类型；`request_body` 必须引用命名请求类型。只有进入 allowlist 的动态载荷（例如动态观测聚合、检索结果自由字段、插件自定义配置、文件内容/文本下载的非 JSON 传输）可以继续使用 `Value` 或通用对象，并在注解与 allowlist 中注明原因。
- **DTO 归属**：优先以 wf-server 领域路由模块内的 `*Doc`/`*View` 作为传输类型（沿用现有 `PromoteReportDoc`、`DependentImpactDoc`、`ValidationIssueDoc`、`PromotionDoc`、`LockView` 等做法）；跨路由复用的 DTO 收敛到共享模块（如 `api/definition/drafts.rs`）。仅当 wf-types 类型本身已经是稳定 wire 形状且 schema 简单（标量、字符串枚举、纯结构体、无 `Value` 字段）时，才通过 `wf-types` 的 `utoipa` feature 直接复用，不为大型领域聚合类型直接派生 `ToSchema`。
- **处理器返回 DTO 本身**：例如 `handle_impact` 改为将 `UpdateImpactReport` 转换为已有 `PromoteReportDoc`（或共享的 `DependentImpactReportDoc`）后返回，注解与函数返回类型一致；禁止继续“函数返回领域对象、注解却写 `Value`”的漂移形式。
- **Schema 友好约束**：新 DTO 使用具名结构体、普通 `Option<T>`、带 `#[serde(rename_all = ...)]` 的字符串枚举；避免未测试的 untagged 枚举、复杂 `oneOf`/`anyOf` 并集、非字符串键映射与深层嵌套 `Value`。原因是 `wf-client` 的 `normalize.rs` 目前只做 3.1→3.0 版本号、nullable 折叠与 SSE 操作剔除，progenitor 与 `openapi-typescript` 对复杂并集生成质量不一致。
- **字段与错误类型**：错误响应继续使用 `ErrorResponse`/`ApiErrorBody`；分页响应统一 `PageView<ItemDoc>`/`CursorPageView<ItemDoc>`/`CappedView<ItemDoc>`；枚举字段在 DTO 中使用字符串枚举或明确的字符串编码，不再让前端用 `String(row.level)` 猜测。

#### 4.3.2 领域切片与优先级

当前快照中与定义、模板、草稿、依赖、Agent/Workflow 管理相关的路径约有 163 个操作，其中 87 个成功响应未类型化、21 个请求体为空 schema；这是首个切片。

| 切片 | 范围 | 具体内容 | 完成标准 |
|---|---|---|---|
| C1 定义/草稿/模板/依赖 | `/workflows`、`/agents`、`/agent-definitions`、`/templates`、`/dependencies` 等 | 草稿摘要/详情/校验/提升/提升全部、锁、版本、生命周期、依赖 dependents/impact/audit、模板库条目与节点/触发器模板响应、定义写端点影响报告统一类型；`handle_impact`/`handle_audit`/`handle_dependents` 改用已有报告 DTO | 该范围内成功响应与请求体零 `Value` 泛型（allowlist 仅明确动态项）；快照与 schema.d.ts 同步刷新；Web `definitions.ts` 不再有 `call<unknown>` 与本地 DTO 猜测；TUI Definitions 屏可直接使用 generated 模型 |
| C2 执行与事件 | `/executions`、`/agent-executions`、`/agent-loops`、`/events`、消息/变量/检查点列表 | 列表项、详情、分页、事件与时间线条目、变量/消息查询 DTO；大块动态对比/聚合分析可标记 allowlist 并说明原因 | 执行列表/详情、事件流查询强类型化；TUI Executions/Events fetch 能删除大部分 `Value` 读取 |
| C3 外围域 | `/git`、`/llm`、`/system`、`/fs`、`/pty`、`/rag`、`/directory-policies`、`/search` 等 | Git 状态/差异/历史/分支等 DTO；Profile/Provider/Backend/Retention/Portability；RAG 集合与查询结果；目录策略；搜索条命中 DTO | 常用读写端点强类型化；TS 服务与 TUI fetch 对应调用点迁移；动态列表/导出类进入 allowlist |
| C4 允许保留的动态端点 | 观测聚合、动态查询、指标导出、插件/脚本自定义载荷等 | 每个条目登记在 allowlist（路径 + 方法 + 原因 + 责任域），门禁锁定数量只减不增 | 非 allowlist 端点无 `Value` 泛型；allowlist 有定期清理项 |

#### 4.3.3 生成链路与门禁

- 快照刷新流程沿用 `tools/openapi-codegen/README.md`：先 `WF_REFRESH_OPENAPI=1 cargo test -p wf-server --all-features --lib openapi::tests::committed_snapshot_matches_document`，再在 `tools/openapi-codegen` 执行 `npm run gen`；每次切片提交同时刷新 `crates/app/wf-client/openapi.json` 与 `apps/web-app/src/lib/api/schema.d.ts`。
- 扩展 `tools/openapi-codegen` 的校验：
  - `gen:check` 改为临时输出生成结果并与已提交 `schema.d.ts` 比对（差异即失败），保留路径覆盖检查；
  - 新增契约质量检查脚本：解析快照，统计 `ApiEnvelope_Value`/`PageView_Value`/`CursorPageView_Value`/`CappedView_Value` 以及空 schema 请求体，和 allowlist 比较；新增未登记条目失败，已消失条目提示从 allowlist 删除；
  - 在 `tools/ci/check.sh` 或等价 CI 入口加入 `cargo check -p wf-client`（验证 progenitor 能接受归一化后的快照并生成可通过编译的客户端）与前端 `npm run check`（`svelte-check` 校验新生成类型与调用点）。
- Web 侧迁移：`services` 中每个域按 C1→C3 替换 `call<unknown>` 为生成类型；领域模型仍由显式映射函数从 `components['schemas']` 类型转换为现有 camelCase 模型，删除手写 DTO 镜像与多名称兜底；预览 mock 路由必须按生成类型构造返回值并纳入 `coverage.test.ts` 覆盖，修复现有 Agent 草稿 promote mock 返回 `[]` 的漂移。
- TUI 侧迁移：新能力一律使用 generated 客户端与 `models::*`；已有但可替换的 `get_json::<Value>` 调用随切片迁移；`client.rs` 中 JSON escape hatch 的保留原因清单与实际调用点同步缩减，便于评审。
- 风险控制：监控 `openapi.json` 与 `schema.d.ts` 体积增长；若某类 DTO 生成导致 progenitor 失败，优先调整 DTO 为简单结构或把该类型声明为明确的传输类型，而不是把端点退回 `Value`。

### 4.4 草稿列表校验聚合

#### 4.4.1 统一传输契约

- 四类草稿端点共享同一组传输 DTO（定义在 `api/definition/drafts.rs` 共享模块，处理器复用公共逻辑，按 kind 提供文档类型转换）：
  - **列表项** `DraftListItemDoc`：`id`、`name`、`updated_at`、`validation`。不包含整份文档。
  - **校验结果** `DraftValidationDoc`：`status`（`valid` / `invalid` / `unavailable`）、`errors: ValidationIssueDoc[]`、`warnings: ValidationIssueDoc[]`；`unavailable` 仅用于校验执行异常或草稿无法解析，附 `message` 可选字段。
  - **详情** `DraftDetailDoc`：列表项摘要 + 校验结果 + 该 kind 的类型化文档（工作流为 `WorkflowDefinition`，Agent 为 `AgentDefinition`，节点/触发器为对应存储元数据）。各 kind 路由注解为其具体实例化或专用结构。
  - **提升结果**：单个提升继续返回现有 `PromotionDoc`；工作流的 `promote-all` 返回 `PromoteAllItemDoc[]`，包含 `id`、`ok`、`report`（或 `PromotionDoc`）与 `error`，不再返回手写 JSON 对象。
- 端点行为：
  - `GET .../drafts`：查询参数保留 `definition_id`，新增可选 `limit`/`offset`（仅对返回页做校验聚合）。返回按稳定顺序（更新时间和 id）排列的 `DraftListItemDoc[]`；四类端点一致。
  - `GET .../drafts/{id}`：一次返回类型化文档与校验结果，缺失草稿 404。
  - `GET .../drafts/{id}/validate`：草稿存在时总是 200 返回 `DraftValidationDoc`；非法草稿在 `errors` 中给出阻塞原因，`warnings` 给出非阻塞告警；缺失 404；存储故障返回 500。提升（`promote`）仍按原有语义在阻塞错误时拒绝提升。
  - `POST .../promote`：成功返回 `PromotionDoc`，保持不变。

#### 4.4.2 服务端聚合流程

- 在 `wf-api` 的 `definition::draft` 拆分两个概念：
  - `DraftValidation` 纯结果（`valid/errors/warnings`）与 `validate_draft_outcome(kind, id_or_document)`：对已有草稿文档做校验，非法不算 API 错误，校验执行/解析异常作为 `unavailable`；
  - `validate_draft_complete` 保留为提升门禁的包装：合法返回 warnings，非法映射为 `ApiError::Validation`，只服务提升/发布等需要拒绝的场景。
- 列表服务一次加载草稿文档列表（按 kind 的 `list_drafts`/`list_drafts_of`，带分页时先截取页），然后直接对这些文档执行 `validate_draft_outcome_from_doc`，避免原先校验函数内部再次 `get_draft`。
- 有界并发与隔离：以并发上限 4（可后续按配置调整）调度校验任务；结果写回保持输入顺序；单条异常转换为该条的 `unavailable` 并记录告警日志，绝不丢弃条目；整体列表请求只有在草稿列表本身读取失败时才失败。
- 校验语义必须与提升预览一致：工作流继续使用 `validate_workflow_for_publish`（不额外展开模板，保持与提升校验一致），Agent 使用 `validate_agent_definition`，节点/触发器使用现有 dry-run 校验；把它们统一包进 `DraftValidation` 结果结构，避免列表与提升使用两套判定。
- 首期不加跨请求缓存；若压测显示大列表校验延迟超标，再引入以 `(kind, draft_id, 文档内容哈希, 依赖版本纪元)` 为键的进程内 LRU，其中依赖版本纪元在定义变更事件/草稿写入时递增。

#### 4.4.3 客户端消费

- Web `definitions.ts`：
  - `listDefinitionDrafts` 改为单次 `GET .../drafts`，直接把返回的 `DraftListItemDoc` 映射为 `DefinitionDraft`；不再发起逐条 `validate`，不再使用 `Promise.allSettled` 丢弃失败项；非法草稿保留在列表并展示 `errors` 与 `warnings`。
  - `getDefinitionDraft` 改为单次详情请求；`validateDefinitionDraft` 改为返回结构化 `DraftValidationDoc`，非法草稿不抛错；`DefinitionCapabilities` 的校验按钮据此更新条目并区分成功、仅告警、阻塞错误三种提示。
  - `DefinitionDraftsPanel` 的“查看定义”改为按需请求详情（懒加载整份文档）；草稿行仍展示 `valid` 徽标与问题列表（阻塞错误与告警用不同层级展示）。
  - 预览 mock 路由同步返回新结构并补测 “列表包含非法草稿、只发一次列表请求、详情含文档与校验、校验返回 200 非法结果”。
- TUI（阶段二）使用同一聚合列表与详情 DTO，不在 TUI 侧再循环校验。
- 需要同步更新依赖草稿列表的 `workflows.ts` 详情聚合与 `previewFlows` 等测试夹具。

## 5. 实施顺序与依赖

| 阶段 | 内容 | 依赖 | 主要交付 |
|---|---|---|---|
| M1 契约基础与草稿聚合 | C1 的草稿/依赖/定义核心 DTO 与聚合契约；四类草稿端点统一 DTO 与处理器公共逻辑；刷新快照、重新生成 schema.d.ts；Web definitions 服务与 mock 更新；加入 OpenAPI allowlist 与生成比对门禁 | 无 | 草稿列表一次请求、非法草稿保留；定义/草稿/依赖端点强类型化；TS 类型与 mock 对齐 |
| M2 反向依赖索引 | 抽取器纯函数化；`ApiContext` 索引缓存与单飞构建；写钩子增量刷新与删除移除；降级扫描；测试与基准 | 可与 M1 并行，仅依赖当前写钩子 | 写请求不再全库扫描；删除保护与影响报告结果不变；索引降级可用 |
| M3 契约切片推进 | C2 执行/事件域、C3 外围域 DTO 化；Web 服务与 TUI fetch 逐域迁移；清理 JSON 读取点与本地 DTO 镜像；allowlist 收敛 | M1 建立的约定与门禁 | 常用域无 `Value` 泛型；客户端消费生成类型成为默认路径 |
| M4 TUI 只读补齐 | Definitions/Events/RAG/目录策略只读屏；Git 与 Settings 只读子视图；失效映射与文档更新 | M1（草稿/影响接口）、M3 部分类型化接口 | TUI 可查看定义、草稿校验、版本、生命周期与依赖影响；事件/Git/设置只读覆盖 |
| M5 TUI 受控写入 | 锁+`$EDITOR`+保存草稿+校验+提升/回滚/删除/发布；资源校验/执行/启停；Git 常用写操作；Profile/Provider 编辑 | M4 屏幕骨架、D25 交互约定、M2 索引后的影响报告 | TUI 定义管理与核心 Git 写路径可用，危险操作有确认与影响反馈 |

## 6. 验证口径

- **索引**：单元测试断言索引查询与全量扫描在全部依赖类型夹具上结果一致；新增/修改/删除/草稿提升后反向映射无过期项；索引故障时降级扫描返回正确结果且写请求不受影响；基准显示单次写请求不再执行全量工作流读取。
- **草稿聚合**：四类列表均能返回非法草稿的 blocking errors；列表请求数从 1+N 降为 1；详情请求数从 2 降为 1；单条校验异常只影响该条状态；列表顺序稳定；校验端点对非法草稿返回 200 结构化结果；`promote-all` 返回类型化条目。
- **OpenAPI 契约**：刷新快照后 `committed_snapshot_matches_document` 通过；`gen:check` 能同时发现 `schema.d.ts` 过期与新增未类型化端点；C1 范围成功响应/请求体无 `Value` 泛型；`cargo check -p wf-client` 通过（progenitor 生成成功）；前端 `npm run check`、`lint:i18n`、`lint:ui` 通过；预览 mock 与生成类型编译一致。
- **Web 客户端**：C1 迁移后 `definitions.ts`、`resources.ts` 等相关调用不再使用 `call<unknown>` 与本地 DTO 兜底字段猜测；非法草稿在列表与详情中可见；校验按钮对非法草稿展示结构化错误而非请求失败。
- **TUI**：新增屏幕的行映射与动作单测覆盖；`wf-tui` 现有 live 映射测试扩展新屏幕；新写动作覆盖锁冲突、取消释放、校验失败不可提升、确认取消等路径；`cargo clippy --all-targets --all-features` 与 `wf-tui` 相关测试通过；`docs/app/cli/04-wf-tui.md` 的操作清单与键位与新屏幕一致。

## 7. 风险与开放项

- **进程内索引的适用边界**：若后续支持多实例共享 Postgres 或外部直接改写存储，进程内索引会滞后；届时按 4.1.5 触发条件引入持久化边表与修订号校验，不在本方案内提前建设。
- **影响检查的校验成本**：索引只消除全库扫描，命中依赖方的模板展开与正式校验仍按真实依赖数发生；若单次写命中依赖方很多导致写延迟过高，再评估按内容哈希缓存校验结果或允许异步影响报告，当前保持同步返回契约。
- **DTO 维护成本**：按领域切片会产生一批 `*Doc` 传输类型与映射代码；通过“处理器直接返回 DTO”、共享模块复用与生成门禁控制漂移。不把 `ToSchema` 直接铺到大型领域聚类型上，避免契约被持久化形状绑死。
- **生成器兼容性**：`utoipa` 3.1 快照经 `wf-client/src/normalize.rs` 降级到 3.0 后交给 progenitor；复杂并集、未测试的 enum 表示或递归 schema 可能导致生成失败或生成类型不可用。每个切片必须以 `cargo check -p wf-client` 与 `svelte-check` 双门禁验证，出现不兼容优先简化 DTO。
- **Allowlist 变相膨胀**：动态端点 allowlist 必须有原因与责任域，门禁只减不增；评审时把“新加 Value 端点”视为契约回退。
- **TUI 范围蔓延**：按 D24 分层执行，画布、IDE/LSP、PTY、备份 UI 明确不做；新增屏幕必须复用现有 fetch/action 分层与降级策略，避免把 Web 复杂交互迁入终端导致可维护性下降。
- **响应结构变更影响面**：草稿列表/详情/校验与定义写端点返回结构变化按项目约定不做兼容，需在同一提交内同步更新 Web 服务、TUI、预览 mock 与相关单测。
