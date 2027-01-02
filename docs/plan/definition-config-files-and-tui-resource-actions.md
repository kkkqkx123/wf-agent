# 定义资源配置文件与 TUI 资源操作细化方案

> 状态：待实施。
> 适用范围：四类数据库定义的配置文件导入导出、TUI 资源操作与本地配置打开、Web 编辑租约与实时刷新、TUI 数据缓存与事件失效。
> 关系：本方案修订 `docs/plan/component-resource-cascade-closure.md` 中「TUI 不新增写能力」的决策；该方案其余关于影响链、草稿、版本与写路径收敛的结论继续有效。

## 1. 目标与非目标

### 目标

1. 为数据库定义的四类组件资源（workflow、agent、node、trigger）提供稳定的配置文件导出、预览和导入能力，配置文件的写入全程经过原有 API 与服务端校验。
2. 明确 TUI 的资源操作边界：不做完整表单式 CRUD，提供只读快照、配置导出导入、受保护的删除和本地配置打开。
3. 修复 Web 编辑租约身份、所有权、生命周期与服务端写保护问题，使单写语义在多标签页下真正成立。
4. 修复 TUI 屏幕缓存请求身份、实时事件白名单与 Catalog 部分失败可见性问题。

### 明确不做

- 不在 TUI 中实现 workflow、agent、node、trigger 的完整表单、画布或版本管理界面。
- 不实现多实例共享的分布式编辑租约；本方案明确仅支持单个 API 实例承接编辑与写操作。
- 不允许 TUI 直接打开或修改服务端文件系统上的 Skill、MCP、server 配置；服务端资源统一走 API。
- 不在第一版支持跨资源依赖包、manifest 拓扑导入和 ID 重映射。
- 不支持 TOML 作为全资源统一配置文件格式；JSON 是唯一可回导格式。
- 不清理仓库中全部历史 `call<unknown>`；只要求本方案新增或改动的接口使用强类型。

## 2. 现状事实

- workflow、agent、node、trigger 的定义、草稿、版本都由 `wf-storage` 实体存储保存，不存在一一对应的本地配置文件。
- Web 已有模板导出、导入按钮和四类服务端导出、导入路由，但导入语义不统一：agent 导入只创建、同 ID 报冲突；workflow 在 `new_id` 等于原 ID 时可覆盖；node、trigger 导入会直接保存同 ID 定义。三者都没有统一经过租约和 revision 检查。
- Web 编辑租约的 owner 保存在 `localStorage`，同一浏览器多个标签页共享身份；详情页的编辑器控制器和下方 `DefinitionCapabilities` 各自创建一个 `EditLockStore`；保存、晋升、回滚、删除接口不校验租约。
- TUI 已有 `$EDITOR` 挂起与恢复实现，但只用于聊天输入框草稿；Settings 已显示 `tui.toml` 路径，却没有打开配置文件动作。
- TUI 屏幕缓存只按 `ScreenKind` 判断 TTL，不比对 `ScreenRequestKey`；事件白名单与 `impact_for_event` 不闭合，存在永远收不到的事件分支。
- TUI Catalog 十路请求一次 `join!`，只有全部来源失败才报错，部分来源失败没有用户可见提示；工具、脚本在 Web 与 TUI 都有固定每页 200 的截断。

## 3. 决策总表

以下均为最终决策，不留待定分支。

| 编号 | 决策点 | 最终决策 | 理由与拒绝方案 |
|---|---|---|---|
| D1 | TUI 资源管理范围 | 采用「只读治理 + 配置文件操作」：保留 Catalog 与详情；增加导出、导入预览、只读快照、受保护删除；不新增任何表单式创建/编辑页面 | 完整表单成本高且与 Web 重复；替代旧方案中「TUI 完全不写」的决策，写操作只通过受控 API |
| D2 | 资源来源分类 | 统一区分三类来源：`client_file`（TUI 本地配置）、`api_definition`（数据库定义）、`server_file`（服务端 Skill、MCP、server 配置）；来源决定可用动作 | 避免把数据库定义伪装成本地文件，也避免远端 TUI 误以为能访问服务端路径 |
| D3 | TUI 本地配置文件打开 | 直接支持打开 `tui.toml`、项目 `.wf/keymap-settings.toml`；文件不存在时先由当前配置或空合法 TOML 创建；编辑器返回后解析校验，失败保留旧内存配置并显示错误；可热加载字段立即生效，启动字段提示需重启 | 成本低、直接满足终端用户习惯；不把本地配置和服务端配置混为一条路径 |
| D4 | 数据库定义的编辑器查看 | `V` 打开只读临时 JSON 快照，退出后不写回；`E` 导出到用户指定路径；导出后可再从命令面板选择「打开最近导出文件」 | 查看和写回必须分离；禁止临时文件退出后自动保存 |
| D5 | 服务端文件资源 | TUI 不直接打开或编辑任何服务端路径；Skill、MCP、server 配置只通过既有 API 展示或下载只读快照 | TUI 是纯 HTTP 客户端，可能连接远端服务；直接改服务端文件会绕过注册表缓存与 reload |
| D6 | 可回导配置文件格式 | 统一使用 `wf.resource/v1` JSON 信封：`apiVersion`、`kind`、`id`、`source`、`baseRevision`、`draftRevision`（仅草稿导出携带）、`spec`；`spec` 只含可移植业务定义 | 单一格式使 Web、TUI、CLI 共用；拒绝直接以数据库行或运行态对象做配置文件 |
| D7 | 导出文件排除字段 | `spec` 不包含 `revision`、`created_at`、`updated_at`、`layout`、`published`、`usage`、`downloads`、`featured`、`derived_from` 等运行态或环境态字段；草稿导出额外带 `draftRevision` | 避免 Git 噪声和跨环境污染；workflow 布局由服务端在创建时生成，更新或导入草稿时保留当前布局，不通过配置文件覆盖 |
| D8 | 导出数据源 | `source=formal` 导出正式定义，`source=draft` 导出草稿；版本快照导出不在本方案内 | 覆盖「改草稿继续用文件编辑」的闭环；版本仍由现有版本界面处理 |
| D9 | 导入模式 | 仅提供 `mode=create` 与 `mode=draft`；不提供 import-replace；正式替换仍走带保护的 PUT 更新接口，TUI 第一版不暴露直接替换 | 导入永远不覆盖正式定义；修改已有定义走「导入为草稿 → 校验 → 晋升」，保留快照、版本和影响链 |
| D10 | `create` 语义 | 默认生成新 ID；允许调用方显式传 `target_id`，仅当该 ID 不存在时成功，已存在返回 409；永不覆盖 | 默认安全，避免同 ID 推断覆盖；显式目标 ID 只用于确定性创建 |
| D11 | `draft` 语义 | 目标定义必须已存在且 ID 与信封一致，正式 revision 必须等于 `baseRevision`。目标已有草稿时，文件必须是草稿导出且 `draftRevision` 等于当前草稿 revision，否则 409；目标没有草稿时，只接受正式导出文件并在租约下创建首份草稿，草稿导出文件因目标草稿已不存在而返回 409。新建草稿的 revision 从 1 开始，预览中明确提示将创建草稿 | 防止覆盖别人更新的正式定义或草稿；允许首次用正式配置文件创建草稿，同时禁止把过期草稿文件当正式文件导入 |
| D12 | 导入预览 | 预览与正式导入共用同一解析、校验与影响计算服务；预览不写库、不取租约、不发事件，返回 kind、sourceId、targetId、名称、是否存在、校验错误/告警、影响摘要、revision 冲突信息；TUI 必须在预览确认后才发起导入 | 用户在写之前看到冲突与影响；预览与导入同一套服务避免两套规则漂移 |
| D13 | 通用配置 API | 新增统一入口：`GET /api/v1/definitions/{kind}/{id}/export`、`POST /api/v1/definitions/import/preview`、`POST /api/v1/definitions/import`；删除四类旧的 POST import 路由，Web、TUI、CLI 统一迁移；旧 GET 原始导出保留但不用于配置回导 | 消除四类导入语义不一致；统一入口才能保证契约、错误码与测试只维护一份 |
| D14 | 依赖处理 | 第一版只导出、导入单个资源；信封不自动携带依赖；预览返回依赖缺失/受影响告警；不自动创建依赖、不做 ID 重映射 | 跨资源包涉及拓扑、版本约束和环境差异，第一版不扩大范围；先让缺失依赖可见 |
| D15 | 密钥与敏感值 | 导出规范化器强制剥离密钥、token、认证信息；服务端返回前校验黑名单字段；TUI 临时快照同样不保存敏感值 | 配置文件可能被提交 Git 或留存临时目录，不能依赖调用方自觉 |
| D16 | 编辑实例身份 | 每个编辑实例使用随机 `client_id`：Web 用 `sessionStorage` 按标签页隔离；TUI 每进程生成一个；显示名由类型与短标识组成，如 `Web tab 3f2a`、`TUI 9c1d` | 解决同一浏览器多标签共享 owner 的问题；不再使用 `localStorage` 保存编辑身份 |
| D17 | 租约获取与令牌 | 服务端 `acquire` 严格独占：只要有未过期持有者就返回 409（即使 `client_id` 相同）；成功返回服务端生成的 `lease_id` 与 `expires_at`；心跳、释放必须携带 `lease_id`，不匹配返回 409/410 | 同 owner 自动放行会破坏多标签隔离；`lease_id` 作为操作租约的凭证，避免旧请求误释放新租约 |
| D18 | 写接口强制保护 | 所有定义写接口统一要求 `X-WF-Edit-Lease`；更新、替换、晋升、回滚、删除还要求 `If-Match: "<revision>"`；创建和导入为新资源不需要租约；导入为草稿要求有效租约 | 通过统一请求头而不是散落请求体字段，保证所有资源类型同一规则；无租约或 revision 不匹配一律 409 |
| D19 | 删除保护 | Web 与 TUI 的删除动作都先获取临时租约并展示依赖/影响摘要，再调用删除 API；有下游依赖时服务端拒绝，不提供强制删除；Web 删除复用页面唯一的锁 store，编辑态禁用删除入口；TUI 仅保留 workflow 删除 | 修复 TUI 无确认影响、Web/TUI 删除绕过编辑租约的问题；不扩大 TUI 删除资源范围 |
| D20 | 租约部署边界 | 租约后端抽象成端口，第一版实现仍为进程内存储；明确仅支持单 API 实例承接编辑写流量，不宣称跨实例一致；文档与部署说明写明约束 | 实施共享存储租约需要存储级原子操作与迁移，超出本方案；保留端口避免以后重写业务层 |
| D21 | Web 锁所有权 | 详情页只保留编辑器控制器持有的一个锁 store；`DefinitionCapabilities` 不再创建锁、不再提供获取/释放按钮；编辑退出、保存成功、取消、路由切换、组件卸载都执行 `releaseAndDispose`；释放失败保留错误并重试，不能本地假报未锁 | 能力面板与编辑器共享 owner 会造成误释放；单一所有者是修复生命周期泄漏的前提 |
| D22 | Web 编辑器租约生命周期 | Web 使用 `pagehide` 时通过 `fetch(..., keepalive: true)` 尝试释放并清理本地状态，服务端 90s TTL 继续作为兜底；保存/回滚/删除写请求显式传入 `{ leaseId, revision }`，不用隐式全局变量 | 降低关标签后锁残留；显式传参便于类型检查与单测 |
| D23 | Web 详情刷新 | 详情页统一订阅定义与锁事件：非编辑态且无未保存改动时重载详情与能力区；编辑态收到远端变更时显示「远端已更新」阻塞提示，不覆盖正文，由保存时的 revision 409 兜底 | 解决预览页一半新一半旧；编辑中文档不允许静默重载 |
| D24 | Web 控制面实时流 | `live` 改为显式控制面事件集：`GIT_PROGRESS`、`GIT_ASKPASS`、`GIT_CHANGED`、`DEFINITION_CHANGED`、`DEFINITION_LOCK_CHANGED`；`watchDefinitionInvalidation` 与编辑锁监听 `live`，不再额外开专用 SSE；执行、聊天、checkpoint 专用流保持独立 | 模板详情页只需一条控制面 SSE；不再用无过滤全局流接收高频事件，连接数和流量同时收窄 |
| D25 | TUI 缓存身份 | 缓存条目保存完整 `ScreenRequestKey + ScreenData + Instant`；`is_fresh` 必须比对完整 key；失效时清除缓存与 inflight，并递增该屏幕的 `invalidation_epoch`；结果回填时校验 epoch 与 key，过期结果直接丢弃 | 修复切会话后 FileWorkspace 串数据；仅比较 kind 无法表达执行会话、筛选和文件路径 |
| D26 | TUI 事件表闭合 | checkpoint 服务端过滤补入 `CHECKPOINT_RESTORE_STARTED`、`CHECKPOINT_RESTORE_COMPLETED`；执行流白名单补入 `AGENT_STEERING_INJECTED`、`AGENT_FOLLOWUP_QUEUED`、`WORKSPACE_FILE_CONFLICT`、`WORKSPACE_LOCK_CHANGED`；移除 TUI 不处理的 `DEFINITION_LOCK_CHANGED` 订阅与分支；新增枚举遍历测试，保证每个 `impact_for_event` 已处理类型至少属于一条 feed | 修复永远收不到事件的死分支；用测试锁定“映射表与订阅白名单同源”约束 |
| D27 | TUI Catalog 呈现 | Catalog 保持只读库存定位，每源 200 上限与截断提示保留；新增来源级结果状态，部分来源失败显示「N 个来源加载失败」并可在详情看到来源与错误；不做无限滚动 | 拆分渐进加载与无限滚动扩大交互范围；先把部分失败从静默改为可见，保持现有库存用途 |
| D28 | TUI 操作入口与按键 | 命令面板是唯一完整入口：`resource.viewSnapshot`、`resource.export`、`resource.import`、`config.open`、`config.openKeymap`；列表/详情增加快捷键 `V`（只读快照）、`E`（导出）、`I`（导入）；Settings 不新增单字母键，`tui.toml` 从命令面板打开 | 避免与 Settings 现有 `e/o/c/l/t` 等切换键冲突；命令面板保证可发现性 |
| D29 | TUI 导出与导入路径 | 导出是客户端本地写文件：路径弹窗默认 `<cwd>/<kind>-<id>.json`，草稿加 `-draft` 后缀；批量导出先不做。导入读取本地文件并只把 JSON 内容发给服务端，不发送本地路径；远端服务同样可用 | 导出文件属于 TUI 所在机器；不假设客户端与服务端共享文件系统 |
| D30 | 外部编辑器调用 | 抽通用编辑器桥：优先 `VISUAL`，其次 `EDITOR`，用 `shlex` 拆分参数以支持 `code --wait`，默认 `vi`；挂起 TUI 后在 `finally` 语义下恢复终端；临时文件权限仅用户可读并在退出后删除 | 现有实现把整个环境变量当可执行文件，带参数编辑器会失败；统一桥接可同时服务草稿和配置快照 |
| D31 | Web 资源分页 | `/resources` 的工具与脚本改为增量加载：每页 200，保留已加载项，显示「还有更多」和加载更多；不再只取第一页后静默截断 | 后端已有 `limit/offset/has_more`，前端补续页即可；搜索能力不在本方案内 |
| D32 | 类型与契约更新 | 本方案新增或修改的所有 API 服务与 TUI 客户端模型使用 OpenAPI 生成类型，不新增 `call<unknown>` 或在新增路径使用 `serde_json::Value` 解析业务字段；同步 OpenAPI 快照并重新生成前端 schema | 防止配置文件契约继续依赖运行时猜测；不要求一次性清理存量全部弱类型 |
| D33 | 迁移与兼容策略 | 按开发期不保证向后兼容：删除旧 per-kind POST import 路由与前端旧调用，更新 CLI 受影响的 `workflow import` 到通用导入接口；现有数据库行无需迁移；旧 per-kind GET 原始导出保留给调试与既有非回导用途 | 避免保留两套导入入口和静默覆盖后门；数据库结构不新增表，部署风险集中在 HTTP 契约 |
| D34 | 实施顺序 | 先完成服务端租约、revision 与配置导入导出服务；再改 Web 锁、实时流与导入导出；再改 TUI 缓存、事件与编辑器桥；最后接入 TUI 导入导出与删除保护并补端到端验收 | 服务端强约束是 Web/TUI 写路径的前提，反序会出现客户端先依赖未存在的保护 |

## 4. 配置文件与接口契约

### 4.1 信封结构

配置文件是 UTF-8 JSON，结构固定为：

- `apiVersion`：固定为 `wf.resource/v1`。
- `kind`：`workflow | agent | node | trigger`。
- `id`：资源原始 ID；`create` 模式只作为来源记录，不强制成为目标 ID。
- `source`：`formal | draft`，表示导出的是正式定义还是草稿。
- `baseRevision`：导出时正式定义的 revision；草稿导出同样记录当前正式 revision。
- `draftRevision`：仅 `source=draft` 时存在，表示导出时草稿 revision。草稿 revision 是服务端在草稿文档内维护的递增整数，不新增数据库表或列；旧草稿缺少该字段时按 0 处理并在下次草稿写入时递增。
- `spec`：按资源类型规范化后的可移植定义，不包含 D7 列出的运行态和环境态字段。

导出与导入共用同一组规范化器和解析器。规范化器按类型实现，新增字段默认必须显式归类为 `spec` 或排除项，防止数据库新增内部字段后意外泄漏到配置文件。每类资源提供 golden 文件测试，验证字段集合稳定。

### 4.2 通用接口

- `GET /api/v1/definitions/{kind}/{id}/export?source=formal|draft`
  返回配置文件信封；`draft` 不存在返回 404；`kind/id` 不匹配返回 404。
- `POST /api/v1/definitions/import/preview`
  请求体包含配置文件信封、`mode`、`target_id`（仅 `create` 模式使用，为空时由服务端生成）；返回导入预览报告，不产生任何写入、租约或事件。
- `POST /api/v1/definitions/import`
  请求体同预览；`mode=create` 不需要租约；`mode=draft` 必须携带 `X-WF-Edit-Lease`；成功返回写入报告，草稿模式返回草稿状态、草稿 revision、校验结果与影响报告。
- 失败状态：格式或业务校验失败复用现有校验错误结构；ID 已存在、租约冲突、revision 冲突统一返回 409，并在 `details` 中给出当前 revision、当前持有者信息或冲突类型。

现有四类 POST import 路由删除；Web 模板导入、TUI 导入、CLI `workflow import` 统一迁移到上述接口。现有 per-kind GET 原始导出不删除，但 Web/TUI 的「导出配置文件」只能调用通用导出接口。

### 4.3 租约与写入保护

- `acquire` 请求携带 `client_id`、`client_label`；成功返回 `lease_id`、`expires_at`、当前 revision；已有人持有返回 409 与持有者信息。
- `heartbeat/release` 必须携带 `lease_id`；租约已过期或令牌不匹配时返回 409/410，客户端按失锁处理。
- 所有定义写接口：创建不需要租约；更新、替换、晋升、回滚、删除要求有效租约与 `If-Match`；导入为草稿要求有效租约；导入为新资源不需要租约。
- 服务端先校验租约与 revision，再执行校验、快照与影响链；校验失败不得改变租约或已存数据。
- 删除先返回或复用依赖影响查询，由客户端展示；实际删除仍由服务端依赖保护最终裁决。

## 5. 分模块实施任务

### 5.1 服务端：配置文件服务与统一导入导出

影响范围：`crates/app/wf-api`、`crates/app/wf-server`、`crates/app/wf-client/openapi.json`。

1. 新增定义配置文件模块，提供四类资源的信封构建、规范化、解析、预览与导入服务；复用现有定义加载、草稿保存、校验、影响计算能力，不复制规则。
2. 规范化器剥离 D7 字段和敏感字段，`spec` 输出使用稳定字段顺序；草稿导出通过现有草稿存储读取。
3. 新增通用导出、预览、导入 HTTP 路由与 OpenAPI 定义；删除四类 POST import 路由；`create` 模式忽略信封中的冲突 ID，按 `target_id` 或服务端生成新 ID。
4. `draft` 模式按 D11 校验正式与草稿 revision，在有效租约下写入草稿；不修改正式定义、不生成正式快照、不发正式定义的完成事件，只触发草稿相关事件与依赖预览。
5. 校验失败、冲突、租约失效分别返回稳定错误结构，详情包含冲突所需信息。
6. 更新依赖影响只读入口，供删除确认与导入预览复用。

### 5.2 服务端：租约与 revision 强保护

影响范围：`crates/app/wf-api`、`crates/app/wf-server` 的四类定义写路由与锁路由。

1. 租约模型增加 `lease_id`、`client_id`、`client_label`、`expires_at`；获取严格独占；心跳与释放校验 `lease_id`；过期租约清理。
2. 抽象租约后端端口，第一版实现仍为进程内；删除或兼容旧的按 `owner_id` 自动续约路径。
3. 定义写接口统一接入写入保护：从 `X-WF-Edit-Lease` 解析并验证租约，从 `If-Match` 解析 revision 并比较；所有写路径覆盖创建以外的 POST/PUT、晋升、回滚、删除。
4. 工作流已有 revision 逻辑扩展到 agent、node、trigger 与草稿；冲突返回 409，响应带当前 revision。
5. 删除 workflow、agent、node、trigger 接入租约与当前依赖检查；依赖存在时保持现有拒绝语义。
6. 更新锁路由的 OpenAPI 与单测，覆盖令牌不匹配、同 client 重复获取、过期、释放后再获取、写接口缺头与 revision 冲突。

### 5.3 Web：租约、刷新与实时流

影响范围：`apps/web-app/src/lib/stores/edit-lock.svelte.ts`、`lib/templates/template-edit-session.svelte.ts`、`lib/components/domain/DefinitionCapabilities.svelte`、`routes/templates/**`、`routes/resources/+page.svelte`、`lib/api/realtime.ts`、`lib/api/sse.ts`、`lib/stores/live.svelte.ts`、`lib/services/list-invalidation.ts`、`lib/services/definitions.ts`、`lib/services/template-library.ts`。

1. 重写编辑租约 store 身份：`sessionStorage` 生成每标签页 `client_id`，显示名带短标识；服务端返回的 `lease_id` 保存在 store 内存中；所有写请求显式传入 `leaseId + revision` 并通过请求头发送。
2. 详情页只创建编辑器控制器持有的锁 store；`DefinitionCapabilities` 删除锁创建、轮询、获锁与释放按钮，只展示由页面传入的只读锁状态。
3. 修复生命周期：`enterEdit` 前确保旧 store 已销毁；`exitEdit`、保存成功、取消、路由 key 变更、组件卸载统一 `releaseAndDispose`；释放失败记录并重试/提示，不清空未确认的本地状态；`pagehide` 使用 keepalive 释放。
4. 模板详情页成为唯一事件订阅者：订阅 `live` 中的定义与锁事件；非编辑态刷新详情与能力区；编辑态收到远端变更显示阻塞提示；保存冲突展示当前 revision 与重新加载/另存草稿入口。
5. `live` 改为 D24 的显式控制面事件集；`watchDefinitionInvalidation` 与编辑锁改为消费 `live`；保留执行、聊天、checkpoint 的独立连接；删除模板页重复的专用定义 SSE。
6. 模板导入、导出改用通用配置文件接口：导出走通用导出；导入先预览，预览对话框展示 kind、ID、名称、是否存在、校验错误/告警、影响摘要，并提供「导入为新资源」「保存为草稿」两个确认动作；不提供覆盖按钮。
7. 模板删除流程复用页面唯一的锁 store：非编辑态获取临时租约，查询并展示依赖影响，再带租约与 revision 调用删除接口，结束或失败后释放租约；编辑态禁用删除入口；有依赖时保持原定义不变并显示阻塞项。
8. `/resources` 工具与脚本改为增量加载：保留已加载列表，页尾根据 `has_more` 显示加载更多与已加载数量；切换 tab 时重置分页但保留各自已有缓存。
9. 所有本方案触及的 service 调用使用生成类型，更新 `schema.d.ts`；移除这些调用中的 `call<unknown>`。

### 5.4 TUI：缓存、事件与 Catalog

影响范围：`crates/app/cli/wf-tui/src/state.rs`、`src/tui/data_cache.rs`、`src/live.rs`、`src/fetch/catalog.rs`、`src/tui/normal_keys.rs`、`src/tui/key_routes.rs`、`crates/app/wf-api/src/infra/subscription.rs`。

1. 缓存条目改为携带完整 `ScreenRequestKey`；`is_fresh` 接收当前 key 并比对所有字段；`request_data` 先构造 key 再判断新鲜度；回填结果时校验 key。
2. 增加每屏 `invalidation_epoch` 与 inflight 清除：失效、手动刷新、会话切换需要时递增 epoch；在途任务携带 epoch，回填时 epoch 不一致直接丢弃；缓存只保留一个当前 key 的条目。
3. 扩展服务端 checkpoint 过滤与 TUI 执行流白名单，删除无用的锁事件订阅；把 `impact_for_event` 分成纯映射函数并增加全事件遍历测试，保证每个返回非空的类型至少被一条 feed 接收。
4. Catalog 获取结果增加每来源状态（成功、失败、是否截断）；全部失败才保留当前错误页，部分失败在列表页显示失败来源数量，并在 Catalog 详情/页脚显示来源名与错误摘要；200 上限与截断提示保留。
5. 会话切换时 `FileWorkspace` 依靠完整 key 自动判定缓存失效；切回旧会话在 TTL 内可复用同一 key 缓存，不额外做会话级缓存清理表。

### 5.5 TUI：编辑器桥与资源操作

影响范围：`crates/app/cli/wf-tui/src/tui/frame.rs`、`src/interactive/staged_media.rs`、`src/tui/actions/**`、`src/command_palette.rs`、`src/screens.rs`、`src/fetch/**`、`src/tui/normal_keys.rs`。

1. 将聊天草稿的外部编辑器逻辑抽成通用编辑器桥：请求类型区分「编辑草稿并回填」「只读快照」「直接编辑本地配置文件」；统一用 `shlex` 拆分编辑器命令，保证终端恢复与临时文件清理。
2. 新增本地配置动作：`config.open` 打开 `tui.toml`，`config.openKeymap` 打开项目 `.wf/keymap-settings.toml`；缺失文件先按当前配置或空合法 TOML 创建；返回后校验并重载，错误时保留旧内存配置并显示路径与错误。
3. 新增只读快照动作：`V` 通过通用导出接口拉取当前选中定义并写临时文件，以只读模式打开；退出后删除临时文件，不发送任何写请求。
4. 新增配置导出动作：`E` 弹出目标路径输入，默认 `<cwd>/<kind>-<id>.json`（草稿加 `-draft`），调用通用导出接口写入本地文件；成功后提示路径，可通过命令面板打开最近导出文件；不自动启动编辑器。
5. 新增配置导入动作：`I` 弹出本地路径输入，读取文件并调用预览接口；若从 Catalog 顶层触发则先选择 kind；预览模态展示目标、冲突、校验与影响，确认后按可用动作调用 `create` 或 `draft`；草稿导入前自动获取租约，完成后立即释放；取消不写库。
6. 导入/导出/快照动作只出现在可识别的类型行或详情；数据库定义的空选中、草稿行缺源、服务端文件资源不显示不适用的动作。
7. TUI workflow 删除改为：获取租约 → 查询并展示依赖影响 → 确认 → 带租约与 revision 的 DELETE → 释放租约；任一步失败给出明确提示并清理租约；其余资源删除不在 TUI 提供。
8. 命令面板注册 D28 六个动作并显示快捷键；新增动作不占用 Settings 现有单字母切换键。

### 5.6 CLI 与文档

1. `wf workflow import` 迁移到通用导入接口，固定 `mode=create`，不再提供覆盖语义；`workflow export` 保留现有原始导出行为，不宣称可回导。
2. 更新资源治理、部署与 TUI 使用文档，写明单实例编辑约束、配置文件信封、导入模式、远端 TUI 不访问服务端文件、TUI 资源操作范围。
3. 更新 OpenAPI 快照与前端生成类型；不在代码注释中引用本方案文档编号。

## 6. 实施顺序与交付边界

| 阶段 | 内容 | 完成条件 |
|---|---|---|
| 一 | 服务端租约 `lease_id`、写接口头校验、revision 冲突、删除保护 | 无租约/错误令牌/过期/revision 不匹配的写请求全部 409；相关单测通过 |
| 二 | 配置文件信封、四类规范化器、通用导出/预览/导入服务与路由；删除旧 POST import | 四类资源 formal/draft 往返 golden 测试通过；导入创建与草稿不覆盖正式定义 |
| 三 | Web 锁身份与生命周期、页面级刷新、控制面实时流、导入导出预览、资源分页 | 双标签互斥；模板详情单控制面流；远端保存后预览收敛；前端检查通过 |
| 四 | TUI 缓存 key 与 epoch、事件闭合、Catalog 来源状态、编辑器桥、本地配置打开 | 切会话不串数据；全部已处理事件至少属于一条 feed；本地配置打开校验与回滚通过 |
| 五 | TUI 快照、导出、导入预览与确认、受保护删除 | 导出文件可被通用导入回导；取消/失败不写库；删除先展示影响并持租约 |
| 六 | CLI 迁移、OpenAPI、文档与验收 | 生成契约无漂移；验收清单全部通过 |

阶段一、二是后续所有客户端改动的前置；阶段三与阶段四可并行，阶段五依赖阶段二与阶段四。

## 7. 验收与测试

### 服务端

- 四类资源各自 formal、draft 导出再导入的往返测试；规范化字段集合 golden 测试；敏感字段不出现在导出结果。
- `create` 默认生成新 ID；显式已存在 `target_id` 返回 409 且原资源未变化；同一文件重复导入产生两个不同资源。
- `draft` 在正式 revision 前进或草稿 revision 不匹配时返回 409；匹配时只改变草稿，不改变正式定义、不生成正式快照；晋升后走既有快照与影响链。
- 预览接口对合法、冲突、校验失败、引用缺失输入均不产生数据库写入、租约或事件。
- 写接口缺少 `X-WF-Edit-Lease`、`lease_id` 错误、租约过期、`If-Match` 缺失或不匹配均返回 409/400 且不写入；同 `client_id` 的两个租约请求第二个失败。
- `layout` 在草稿导入和正式更新中保持不变；新建资源生成默认布局。

### Web

- 同一浏览器打开两个标签页编辑同一模板：标签 A 获取锁，标签 B 显示被他方占用，不能进入可写状态；关闭 A 后 B 可获取。
- 标签页退出、取消、保存、路由切换到另一模板、组件卸载均释放租约，无残留定时器/订阅；模拟释放失败显示错误并保留可重试状态。
- 预览页在另一客户端保存后自动刷新详情；编辑页收到远端变更显示冲突提示，保存时被服务端 revision 409 拦截。
- 模板详情页在仅使用模板相关能力时只建立一条控制面 SSE；执行/聊天专用流不受影响。
- 导入对话框执行预览后取消不调用导入；创建后刷新列表；草稿导入后能力区出现草稿并可晋升。
- 工具/脚本超过 200 项时可继续加载到后续页。

### TUI

- 在 30s TTL 内切换两个聊天会话，FileWorkspace 分别展示各自会话文件；旧请求迟到不会覆盖当前缓存。
- 服务端发送 `AGENT_STEERING_INJECTED`、`WORKSPACE_FILE_CONFLICT`、`CHECKPOINT_RESTORE_STARTED` 等事件时，对应屏幕按预期失效；事件映射与 feed 白名单测试遍历全部枚举值通过。
- Catalog 模拟一个或两个来源失败时，其余来源正常显示且失败数量/来源可见；全部来源失败时展示错误页。
- `config.open` 修改 `tui.toml` 成功后配置生效；写入非法 TOML 后显示解析错误并保持旧配置；`VISUAL="code --wait"` 类带参数编辑器可正常启动。
- 导出路径包含空格可用；导出后文件头与信封结构正确；`V` 退出后临时文件删除且无写请求。
- 导入先预览；取消不请求导入接口；确认创建得到新 ID；确认草稿后释放租约且草稿可被 Web 晋升。
- TUI workflow 删除在活动依赖存在时展示摘要并被服务端拒绝；无依赖时持租约删除成功并释放。

### 构建与契约

- Rust 格式、check/clippy 与相关单测通过；Web 执行 `npm run check`、`npm run lint:i18n`、`npm run lint:ui` 与相关 vitest；OpenAPI 快照与生成类型一致。
- 本方案新增或修改的路径无新增 `call<unknown>` 或 `serde_json::Value` 业务解析。

## 8. 迁移、风险与开放项

- **破坏性变更**：四类旧 POST import 路由删除；同名导入从“可能覆盖”改为“创建新资源或草稿”；所有定义写接口新增租约与 revision 头。按项目开发期约定不提供兼容层，Web、TUI、CLI 同步迁移。
- **单实例约束**：租约仍在 API 进程内存中，多实例部署下编辑保护不成立；本方案不实现分布式租约，部署文档必须明确限制。
- **规范化器漂移风险**：定义结构新增字段后，若规范化器未同步，可能丢字段或泄漏内部字段；通过字段归类测试与往返测试约束。
- **实时流变更**：`live` 收紧为控制面事件集后，新增依赖 `live` 的监听者必须同步把事件加入控制面常量，否则会静默收不到；用类型常量与消费点单测约束。
- **编辑器桥风险**：GUI 编辑器必须等待退出（如 `--wait`），否则 TUI 会提前恢复；文档与启动提示明确要求阻塞式编辑器，桥接层无法对任意编辑器自动补等待参数。
- **明确不在本方案的开放项**：共享存储租约、跨资源依赖包导入、版本快照配置文件、TOML 统一往返、TUI 完整表单编辑、Catalog 无限滚动、全量弱类型清理。
