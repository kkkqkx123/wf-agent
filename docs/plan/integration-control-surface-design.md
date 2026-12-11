# 外部集成控制面与可观测性设计

> 背景：`wf-integration` 以 fail-closed 方式管理四类外部集成（code context、computer、browser、remote tool）与两类基础设施（transport、component）。后端已具备较完整的状态计算与维护能力，但控制入口严重不对称：开关只在 TOML 配置里，前端只有 code-context 一行只读诊断且未被页面消费，命令行与 TUI 完全没有集成状态或维护入口。本设计补齐统一状态视图、维护入口与启用语义的可视化，不改变既有 fail-closed 默认值与安全基线。

## 结论速览

1. 集成在「启用」维度全部可选（各有 `enabled` 主开关、默认关闭）；在「失败」维度并不都可降级——computer 与 browser 的 `required` 默认为真，启用后不可用会阻断启动。控制面必须把这一差别如实呈现。
2. 后端状态数据分散在 `code_context` 诊断、`computer`/`browser` readiness、code-context 维护端点三处；缺少一个统一入口，导致三端各自拼装、口径不一。
3. 本轮新增一个只读聚合端点作为单一数据源，前端、命令行、TUI 全部消费它；维护动作复用现有 code-context 端点，只补消费侧。
4. remote tool 当前没有运行时状态句柄，聚合视图如实标记为「未装配可观测句柄」，不为其新增句柄（避免为猜测的形状提前膨胀跨层装配）。

## 设计原则

- **单一数据源**：状态口径只在 `wf-api` 诊断层计算一次，三端消费同一端点，禁止各自拼 `/health` 与 `/system/code-context`。
- **只读不触网**：聚合视图完全来自缓存的活状态与最近健康结论，不探测、不改写断路器、不回显凭据或路径。沿用 code-context 诊断约定。
- **如实呈现启用语义**：`enabled=false`、`enabled=true && ready`、`enabled=true && !ready` 三种状态必须可区分；对 `required=true` 的后端，未就绪要表达「阻断启动」而非普通降级。
- **消费侧优先**：维护 API 与 code-context 诊断服务函数已存在，本轮主要补消费侧，后端只加聚合与启用语义字段。
- **不破坏 DAG**：聚合落在 `wf-api`（已依赖 `wf-integration`），`wf-server` 只做传输，`wf-integration` 不反向依赖上层。
- 遵循 `AGENTS.md`：代码与注释用英文、文档用中文；代码注释不引用文档结构标识；不用 `mod.rs`；不用 `unwrap`（测试用 `expect`）。

## 任务一：后端统一集成状态聚合端点与启用语义

### 一之一：启用语义进入就绪状态

在 `wf-integration` 的 `ComputerReadiness` 与 `BrowserReadiness` 增加只读字段 `required`，由运行时装配时写入配置中的 `required` 值。字段带 serde 默认值，未装配时保持 `false`，兼容既有 `/health` 消费者。构造函数 `disabled`/`ready`/`failed` 默认 `required=false`，另提供链式设置入口供 bootstrap 写入。这样 `required=true` 的后端即使降级，诊断也能说明「这是硬依赖失败」。

### 一之二：聚合诊断类型

在 `wf-api` 诊断模块新增可序列化的聚合视图：

- 单项 `IntegrationStatus`：`id`（稳定标识）、`name`（展示名）、`enabled`、`ready`、`degraded`、`blocking`（启用且必选但未就绪）、`summary`（单行结论）、`detail`（可选，失败类别或原因）。
- 聚合 `IntegrationStatusReport`：`items`（固定顺序的四类集成）、`summary`（全局一句话结论，按阻断严重程度取第一项）。

计算规则：

- code context：复用现有诊断的 `enabled`/`usable`/`summary`；未装配服务视为 `enabled=false`。
- computer / browser：读共享 readiness 快照；`enabled` 与 `ready` 直接取值；`degraded` = 启用且未就绪；`blocking` = 启用、必选且未就绪；`detail` 取 `reason`。未装配句柄（`None`）按「未配置」处理，而非失败。
- remote tool：无运行时句柄，`enabled=false`、`degraded=false`，`summary` 说明「未装配可观测句柄」，避免伪造状态。
- 全局 `summary`：任一 `blocking` 为真时优先报告该项为阻断；否则有 `degraded` 报告降级；否则全部就绪或禁用。

### 一之三：端点与注册

在 `wf-server` 系统域新增只读路由 `GET /api/v1/system/integrations`，返回统一封装的成功信封。按现有模式完成三处接线：路由模块声明、`router.rs` 的 `system` 域合并、`openapi.rs` 的 handler 列表注册。新增的 utoipa 路径与 schema 会由代码生成流程同步到前端类型文件。

测试：覆盖未装配（全禁用）、必选后端失败（`blocking` 为真）、可选后端失败（`degraded` 为真、非阻断）、code context 未装配、全局摘要优先级。

## 任务二：前端集成状态展示与维护接线

### 二之一：服务层

在 `insights` 服务补齐三类入口：

- `listIntegrationStatus()`：读取聚合端点，映射为前端 `Diagnostic` 列表（状态由 `enabled`/`ready`/`blocking` 推导，阻断用降级色并写明原因）。
- code-context 维护动作：`reindexCodeContext()`、`listDeadLetters()`、`retryDeadLetters(files)`、`acknowledgeDeadLetter(file, module)`，封装既有端点。
- 把已写好但无人调用的 `getCodeContextDiagnostic()` 与 `listInsightDiagnostics()` 接入，消除死代码。

### 二之二：页面接线

在 insights 页新增「集成状态」分区或标签，聚合展示四类集成的状态、摘要与必选标记；为 code context 提供「重新索引」与死信列表/重试/确认的按钮入口。维护动作是显式 operator 操作，确认与结果通过现有提示机制反馈，失败按 API 分类提示「服务不可用请稍后」与「本地前置条件不满足」两类。预览模式沿用 fixture，保证 `check:preview` 通过。

测试：服务层映射单测（含阻断状态着色）、预览 fixture 覆盖新端点。

## 任务三：命令行集成状态与维护命令

在 `wf-cli-shared` 新增 `integration` 命令组，包含：

- `wf integration status`：请求聚合端点，按输出格式渲染状态表，标出阻断项。
- `wf integration reindex`：触发 code-context 重新索引。
- `wf integration dead-letters`：列出死信；子动作重试（可指定文件、空表示全部）与确认（可指定模块）。

沿用 `ClientHandle` + `OutputEnvelope` 的既有模式，不新增传输实现。扩展现有 `health`/`diagnostics` 的文档说明其仅覆盖存储，集成状态统一走新命令。

测试：命令参数校验、输出信封名称稳定。

## 任务四：TUI 集成状态面板

复用现有 Insights 屏幕，在其数据模型中增加集成状态区块，避免新增屏幕带来的导航键、栈、渲染分发的大面积改动。抓取阶段请求聚合端点并解析为展示行，渲染阶段在 Insights 屏幕追加一块只读列表，展示每类集成的状态与摘要，用文本标记必选阻断项。刷新沿用现有屏幕数据抓取节奏，失败时该区块降级为「不可用」，不影响屏幕其余部分。

测试：抓取解析单测、行数为零时的渲染不 panic。

## 任务五：文档与示例同步

- 更新 `docs/infra/integration/README.md`，补充控制面入口与新端点。
- 在配置示例注释中说明 computer/browser 启用后 `required=true` 的阻断语义，以及聚合端点如何查看。
- 更新 CLI 帮助文案，使新命令出现在子命令列表。

## 测试清单

- 后端：聚合诊断各状态分支、必选字段序列化默认、路由返回成功信封、OpenAPI 注册不遗漏。
- 前端：服务映射（含阻断）、维护动作请求形状、预览 fixture。
- 命令行：参数校验、信封名称、状态表渲染。
- TUI：抓取解析、空数据渲染。
- 全量：`cargo clippy --all-targets --all-features` 与部署模板漂移检查。

## 推迟项

- ~~remote tool 运行时状态句柄~~：已完成（后续轮次）——`wf-integration` 新增 `RemoteToolReadiness`（enabled/ready/transport/registered/reason，无 `required` 语义），bootstrap 在校验失败、组件缺失、版本不匹配、目录不可达与就绪五个决策点写入，经 `ApiContext` 进入聚合端点，remote_tool 行为真实状态。
- ~~插件集成后端快照消费~~：已完成（后续轮次）——快照类型下沉 `wf-integration`（`PluginBackendStatus` + `SharedPluginBackendStatuses`），监督器在激活/停用后整体替换共享快照，经 bootstrap 注入 `ApiContext`，聚合端点 `plugin_backends` 字段由前端、CLI、TUI 三端消费。
- 集成开关的运行期热切换：`apply_config` 支持端点/策略热重载，但哪些字段可热改、哪些需重启尚未定义，本轮不开放用户入口。
- 配置面的前端/命令行可视化编辑：仍以 TOML 为唯一开关入口。

## 非目标

- 不改变任何集成的默认开关与安全基线（fail-closed、组件校验、授权门）。
- 不新增探测：聚合视图是缓存读取，不触网、不改写断路器。
- 不为猜测的形状提前增加贡献类型或跨层装配。
