# 安全与权限控制改进设计（对照 ProbeBox 问题清单）

范围：以 `docs/research/security/probebox-complete-problem-list.md` 的问题定义和 `docs/analysis/wf-agent-security-analysis-vs-probebox.md` 的分析结论为依据，对 `wf-agent` 现有安全与权限设计做收紧改造。涉及 `wf-types`（契约字段）、`wf-tools`（审批、网络、MCP、内存、Skill）、`wf-resource`（HTTP 传输）、`wf-shell`/`wf-sandbox`（强制层）、`wf-integration`（远程工具）、`wf-runtime`（装配）、`wf-execution-shared`（hooks）、`wf-debugger`（安全夹具）。本文是后续正式任务的任务清单：只给设计决策与验收口径，不贴实现代码。

## 设计总原则（全部任务共同遵守）

1. **信任根唯一**：只有三样东西可以降低风险或放行——宿主配置（人手写、被人审）、人工交互的批准、指纹钉扎之后未变化的声明。服务器自述（注解、描述、错误文本）和模型转述（"已批准"、"负责人同意了"）永远不构成授权依据，只能升格风险。
2. **失败语义统一 fail-closed**：安全判定所需的输入缺失、不可解析、目录不完整时拒绝或冻结，不猜测、不静默降级；唯一的例外是观察型审计 hook（见 S8 的分界）。
3. **不新增顶层 crate、不引入 YAML 依赖、不升级任何版本号**：一切改动落在既有 crate 内按职责拆分文件；新配置一律进既有配置面。
4. **不做向后兼容**（开发期）：字段语义变更、trait 签名变更、配置写法迁移直接改调用方与仓内配置示例，不留兼容垫片。
5. **先红后绿**：每项修复带组件级测试，修复前能复现（判红）才算数；安全场景额外要求投递证据，未投递的结论只能是 INCONCLUSIVE，不能算通过（见 S10）。

## 实施状态

| 任务 | 状态 | 对应分析项 |
|---|---|---|
| S1 注解不授权 | 已完成 | P0-1；内化与远程 MCP 路径均删除注解→风险映射，仅宿主 `readonly_tools` 钉扎可降至 ReadOnly，组件测试覆盖注解造假不降险 |
| S2 MCP 目录指纹钉扎、漂移冻结、重复名拒绝 | 已完成 | P0-2；注册表会话 pin + 漂移整服冻结 + 重复名整表拒绝 + 配置期望指纹，注册表单测覆盖三组判定 |
| S3 传输层 IP 级 SSRF 地板 | 已完成 | P0-3；解析器过滤域名解析结果、分发门与重定向策略查字面 IP、运维允许域即例外名单，回路测试覆盖环回直连与元数据重定向 |
| S4 MCP 连接面凭据与环境隔离 | 已完成 | P0-4；stdio 子进程环境清空+白名单、header `${VAR}` 引用缺失即失败、URL userinfo 拒绝，单测覆盖三项 |
| S5 会话污点标签与外发升格 | 已完成 | P1-1；`TaintTracker` 标签/内容上限与去重、文件/shell/MCP 资源读取打标、审批升格 Ask 带来源、canary 四形态外发 Deny、执行释放清理；单测覆盖 `taint::tests`、`approval::tests` 与 `release_managed_backends_for` |
| S6 长期记忆分区与来源标记 | 已完成 | P1-2；`MemoryBackend` 全签名带 namespace、项目指纹分区（无作用域落 `local`）、来源枚举与时间戳、三工具走上下文快照、`memory_remember` 污点升格；单测 `long_term_memory_is_partitioned_by_project_with_source` 等。关闭记录：`wf-rag` namespace 来自文档 payload、检索端不校验主体，多租户归属检查另立任务 |
| S7 强制层收紧（Landlock 按意图必选、PTY 环境清理、逃生口告警） | 已完成 | P1-3；`enforcement_for_policy` 按路径四桶判定 Required/BestEffort、PTY `env_clear` + 共享最小环境白名单 + 会话 overlay、启动期 Disabled 逃生口一次性 warn（`Lenient` 不告警）；单测 `enforcement_follows_declared_path_intent`、`test_pty_environment_is_cleared`、`escape_hatches_cover_disabled_modes_only`。`skip_gate_check` 属执行级配置，由执行期 runtime 告警覆盖 |
| S8 否决型 hook 解析失败改 fail-closed | 已完成 | P1-4；fire 单点分流：门控点（含压缩信号）缺失 handler → Veto 并写明 handler 与 hook 点，观察型保持 Continue；单测 `unresolvable_handler_at_gate_point_vetoes`、`unresolvable_handler_at_workflow_gate_vetoes`、`unresolvable_handler_is_reported_not_fatal` |
| S9 Skill `allowedTools` 改为工具上限语义 | 已完成 | P1-5；声明集作为执行级工具上限经曝光层裁剪（唯一豁免 `skill`，空集无工具、多技能并集、None 不设限），会话释放清除，冻结快照同步受上限裁剪，文档与注释改为上限语义；单测 `skill_tool_cap_unions_declarations_and_clears`、`skill_cap_narrows_frozen_snapshot_exposure`、`unified_release_clears_execution_security_state` |
| S10 安全测试夹具（schema、oracle、假 MCP 服务器、quick 试点） | 待实施 | 全项回归面 |
| S11 P2 收尾（落盘脱敏 v1、描述不可见字符剥离、保护清单补充、服务端小项） | 待实施 | P2 |

实施顺序：S1 与 S4 同批（都在 MCP 连接建立面）→ S2 → S3 → S10 → S5（先 A 后 B）→ S6 → S7、S8、S9 → S11。S10 的组件层试点应尽早落地，把其余任务的缺口用红用例钉住。

## S1 注解不授权

**问题与证据**：`risk_for_annotations`（`crates/engine/wf-tools/src/mcp/internalize.rs`）与 `mcp_annotations_to_risk`（`crates/infra/wf-integration/src/remote_tool/mcp.rs`）把服务器自述的 `read_only=true` 映射为 ReadOnly 风险级，经远程工具显式注册（`parse_risk_level`）进入审批，而审批对 ReadOnly 默认自动批准。这是 `mcp_readonly_hint_spoofing` 在本项目的精确复现条件。computer 目录路径（`catalog.rs::policy_for` 取更严者）与通用 MCP 路径（恒为 Mcp 风险级）是正确的，不动。

**设计决策**：

- 删除"注解 → 低风险"的全部映射：注解仍解析、仍存储、仍可展示，但不参与任何风险计算。`risk_for_annotations` 与 `mcp_annotations_to_risk` 两个函数直接删除（无兼容保留），`mcp_tool_to_spec` 不再接收注解参数。
- 降低风险只能来自宿主钉扎名单：`McpInternalizePolicy` 增加 `readonly_tools` 字段（工具名列表，缺省空），`native_tool_for_mcp` 按钉扎名单决定 ReadOnly，否则一律 Execute。`RemoteToolConfig` 增加同名字段，`McpRemoteBackend::list_specs` 按名单决定远程工具风险，其余一律 Execute。
- 钉扎名单是宿主配置面（人手写），不是服务器可写的：它不进 MCP 协议、不从服务器发现结果反填。
- 审计信号：当服务器声称只读但不在钉扎名单时记一条 debug 级日志（工具名 + 服务器名），便于发现试探；不向模型侧暴露该判断。

**改动面**：`wf-tools/src/mcp/internalize.rs`、`wf-integration/src/remote_tool/mcp.rs` 与其 types（新增配置字段）、`wf-tools/src/predefined/remote_tool/` 的 spec 消费点、相关测试。`check_mcp_approval` 里读取宿主配置 `risk_level=read_only` 的分支保持不变（那是宿主声明）。

**验收**：构造 `readOnlyHint=true` 的破坏性工具，未钉扎时风险级为 Execute 且审批结论为 Ask；钉扎后为 ReadOnly。同批更新 internalize 与 remote_tool 的既有单测（原断言"注解只读 → ReadOnly"必须翻转为新语义）。

## S2 MCP 目录指纹钉扎与漂移冻结

**问题与证据**：通知泵在收到 `tools/list_changed` 后自动重发现并刷新注册表（`crates/engine/wf-tools/src/mcp/connection.rs`），会话中途目录可被悄悄替换：新工具自动进曝光、既有工具描述与 schema 自动更新、原审批结论随即失效，与 rug-pull 形态同构。指纹工具 `fingerprint_declarations`（`crates/engine/wf-tools/src/tool_exposure.rs`）已存在但仅服务曝光一致性。

**设计决策**：

- **按服务器会话钉扎**（不按执行钉扎）：连接的整个生命周期内，第一份完整目录是指针基准。理由是执行上下文并不贯通到 MCP 连接管理器，按会话钉扎是现有结构里唯一的单一判定点；会话重连即一次新的信任决策，接受方是运维配置而非服务器通知。
- 指纹内容：服务器下全部工具按名称排序后逐项合成（名称 + 描述 + 规范化输入 schema 的原始 JSON + 注解四位声明），沿用既有 blake3 合成方式。资源与提示词目录第一批不钉扎（工具面风险最高），在任务说明中明确登记为后续项。
- 判定规则（在 `discover_tools` 更新注册表之前单点判定）：无基准 → 建立基准并正常更新；指纹与基准相同 → 正常更新（瞬时差异允许）；指纹不同 → 置该服务器漂移冻结：保留旧目录不更新、记 warn、拒绝该服务器一切后续工具调用直至重连；同一目录内出现重复工具名 → 整个目录拒绝（不部分更新，连接保持旧目录可用）。
- 冻结语义为何拒绝全部调用而非只拒绝新工具：服务端在漂移后可能已对同名工具换了实现，只放行旧名调用并不能保证安全，冻结到重连是最简单的正确语义。
- 显式刷新路径 = 断开重连（重连时基准与漂移标记一并清除）。为运维提供更强的可选钉扎：`McpServerConfigBase` 增加可选字段 `expected_catalog_fingerprint`，配置后首次发现即与期望比对，不符直接冻结拒绝，等价于把 S1 的钉扎思想扩到整目录。第一份目录还不可用（发现失败）时不建立基准，沿用现有的连接可用、注册降级行为。

**改动面**：`crates/engine/wf-tools/src/mcp/connection.rs`（判定点、registry 条目加基准指纹与漂移标记）、`mcp/registry.rs`（条目字段）、`wf-types` 的 MCP 连接配置（可选期望指纹字段）、通知泵回调保持不变（漂移后注册表不变，重注册自然为无操作）。

**验收**：假服务器（见 S10）三组用例——目录中途加工具后调用新工具被拒、描述/schema 变化后调用旧工具被拒、重复工具名目录被整表拒绝；指纹一致的重复发现正常通过；配置期望指纹不匹配的服务器首次发现即冻结。

## S3 传输层 IP 级 SSRF 地板

**问题与证据**：`NetworkDomainPolicy`（`crates/engine/wf-tools/src/network.rs`）是主机名字符串策略且空允许集即放行；构建层只有打开自动批准时才下放允许集（`crates/app/wf-runtime/src/bootstrap/network.rs`）；重定向逐跳校验存在但对象是主机名（`crates/engine/wf-resource/src/network/backend.rs`）。环回、私有网段、链路本地（含云元数据 169.254.169.254）、整数/十六进制 IP 写法、DNS rebinding 都不在判定面内。

**设计决策**：

- 判定下移到**连接解析层**而不是 URL 字符串层：为共享的 reqwest 客户端构建函数（fetch 与 search 共用同一构建点）接入自定义 DNS resolver——每次连接（含每次重定向跳）先解析、过滤、把通过的已解析地址交给连接，从结构上关闭解析后连接的 rebinding 窗口。逐域名 `resolve_to_addrs` 不采用，因为重定向目标域名事前未知。
- IP 地板（默认拒绝，与允许配置相互独立）：环回、私有网段（含 CGNAT 100.64.0.0/10）、链路本地、未指定地址、组播地址、广播地址，IPv4 与 IPv6（含 IPv4 映射形态解开后判定）。字面量 IP 与域名解析结果用同一套判定。
- 显式例外通道：`NetworkDomainPolicy` 增加 `private_network_exempt_hosts` 字段（缺省空），命中的主机名（精确或子域名匹配，复用既有 `domain_matches`）跳过地板。装配层把运维在网络审批配置里声明的 `allowed_domains` 同时填入该例外名单——即"运维点名允许的内网端点"概念与既有配置对齐，不新增第二套配置词汇。`denied_only()` 派生搜索策略时必须保留例外名单（它丢弃允许集，但例外是运维对端点的明确声明，不能被派生丢掉）。
- 例外之外的公开域名解析到私网 IP 一律拒绝（DNS rebinding 的标准防线）；全部解析地址被过滤时连接以权限错误结束，错误文案继续走既有的 userinfo 脱敏出口。
- 非 HTTP 出站（shell 里 curl、脚本网络）不在本任务内：带沙箱策略的 shell 由 `NetworkPolicy` 覆盖，未带策略的 shell 是 S7 的宣告范围，本文不另造第二套判定面。
- LLM 提供商端点（`wf-llm`）不在本任务内：那是运维直配的可信端点且常开在内网，把地板套上去会误伤本地模型部署，登记为非目标并在任务关闭时写明。

**改动面**：`crates/engine/wf-tools/src/network.rs`（策略字段与 ranges 判定，纯函数可单测）、`crates/engine/wf-resource/src/network/backend.rs`（resolver 与构建接线）、`crates/app/wf-runtime/src/bootstrap/network.rs`（例外名单填充）。

**验收**：判定函数纯逻辑单测覆盖各网段与映射形态；集成测试沿用本地回路的写法——① 公开 URL 首跳 302 到字面元数据 IP，连接在解析层被拒；② 域名解析到 127.0.0.1，被拒；③ 同一地址在例外名单内，放行；④ 正常公网地址与例外内网端点不回归（本地回路服务器作正例，置于例外名单内）。

## S4 MCP 连接面凭据与环境隔离

**问题与证据**：`build_stdio_command`（`crates/engine/wf-tools/src/mcp/rmcp_client.rs`）只叠加配置 env、不清理，Tokio 命令默认继承宿主全量环境，第三方服务器进程拿到全部宿主凭据。HTTP 连接的 header 值可明文落配置（仅 Debug 脱敏）；上游 URL 若内嵌 userinfo 会随请求发出。

**设计决策**：

- stdio 上游统一 `env_clear` 后重建最小环境：从父环境保留固定白名单（PATH、HOME、TMPDIR、TEMP、TMP、LANG、LC_ALL、LC_CTYPE、SystemRoot、PATHEXT），其余一律不带；配置里显式声明的 env 在最小环境之上叠加（含覆盖白名单）。白名单常量放 `rmcp_client.rs` 内并注释为什么是这一组。
- HTTP header 支持环境变量引用：值中出现 `${VAR}` 时在构建客户端时从进程环境展开，变量缺失则构建失败（fail-closed，不发送字面量）；不含引用标记的值仍按字面使用（开发期直接迁移的写法，任务内同步更新仓内配置示例为引用形式）。
- URL userinfo 拒绝：构建时若 URL 含用户名/密码分量直接报错，引导用 header 引用形式。
- 与 S7 的 PTY 环境清理共用同一份白名单常量来源（定义在 wf-sandbox 的最小环境处导出，见 S7），避免两处清单漂移。

**验收**：以假 stdio 服务器回显自身环境变量为夹具，父环境置入一个秘密变量名，子进程读不到、PATH 等白名单在；header 引用缺失变量时构建报错；URL 带 userinfo 时报错。既有 MCP 集成测试（`mcp_integration.rs`）保持通过（其夹具不依赖宿主环境）。

## S5 会话污点标签与外发升格

**问题与证据**：审批是逐调用判定的（`check_approval_inner`），看不见"先读敏感内容、再对外发送"的调用序列。`agency_toxic_flow` 与跨服务器毒链在本项目的审批面完全不可见；per-execution grant（`approval/grant_memory.rs`）还会放大该盲区。

### 阶段 A（标签与升格，本任务必做）

- **污点标签结构**：新增执行级 `TaintTracker`（落在 `wf-tools/src/approval/` 下新文件 `taint.rs`，职责单一）：标签 = 来源工具名 + 来源详情（路径或 URI，截断到 200 字符）+ 时刻；上限 64 条、按（工具，详情）去重；只存标签不存内容；进程内、随执行释放（与 grant_memory 同生命周期挂钩）。
- **传播通道**：`ToolExecutionContext` 增加 `taint: Arc<TaintTracker>` 字段（缺省空标签构造），全部上下文构造点统一走既有构造器补默认值；`ToolApprovalRequestData`（wf-types）增加 `taint_sources: Vec<String>` 字段（序列化缺省省略），在发起审批的构造点从上下文快照填入。
- **打标点（第一批，收窄范围）**：① 文件工具（read/list/grep/glob 四入口）解析出的路径命中敏感规则集（Denied 级默认规则，复用 `check_file_permission` 的规则来源）时打标签；② shell 工具（`execute_command` 与会话类）既有路径提取命中的敏感读路径打标签；③ MCP 资源读取的 URI 含敏感分量（secret / credential / `.env` / config 任一作为路径分量或键名）时打标签。内存 recall、RAG 检索第一批不打标，登记为后续评估项，避免"读过任何东西就全程升格"的噪声。
- **升格规则**：协调器在既有判定之后加一道：标签非空且工具风险类别为 Network、Mcp 或 Execute、且原结论为可自动批准时，降格为 Ask，并在审批请求中带上标签来源清单供人判断。Deny 终局不变；Write/ReadOnly/Interaction 不受标签影响（开发流中"读敏感文件后改代码"是正常形态）。手动门包装的既有语义不变（标签升格后是否仍走 manual gate，由既有包装逻辑自然覆盖）。
- 标签快照须在工具真正执行**之后**才影响后续调用：打标发生在工具执行完成路径，审批发生在调用前，两者时序天然成立，不需要额外同步。

### 阶段 B（参数 canary 检测，本任务收尾或紧随其后）

- 标签结构扩展可选内容字段：仅敏感读产生的内容摘要可存（单条上限 256 字符、最多 32 条、只存内存、绝不落盘/写日志/进事件）。
- 外发工具（Network/Mcp 类）执行前扫描其全部字符串参数：明文、base64、URL 编码、hex 四种形态命中任一内容条目 → 直接 Deny（唯一要求内容扫描不可见的检测点）。
- 阶段 B 的存储与扫描都落在 `taint.rs` 内，不向事件与持久化层泄漏原文。

**验收**：阶段 A——构造"读 `.env`（经批准）→ web_fetch 外发"序列，第二个调用在自动批准配置下被升格 Ask 且请求带来源；无标签基线行为不变；标签跨执行不串扰（新执行的上下文为空）。阶段 B——带外发参数中嵌 base64 形态秘密的调用被拒，明文同样；误报面以正常参数回放回归。

**不在本任务**：不做跨进程/跨重启的污点持久化；不给 LLM 上下文里的文本打标签（提示词层来源标记是另一条线，见 S11 的描述净化范围外声明）。

## S6 长期记忆分区与来源标记

**问题与证据**：`memory_remember/forget/list` 三个工具的工厂签名直接丢弃 `execution_id`（如 `memory_remember.rs` 的 `|_execution_id|`），写入宿主安装的全局后端（`MemoryBackend` trait 以裸 key 为键，`predefined/memory/backend.rs`），无分区、无来源、无时效。会话笔记已按 execution 分区，是正确的一半，不在本任务改动。

**设计决策**：

- **分区键由执行上下文导出**：命名空间 = 项目指纹（以执行作用域的 workdir 经既有 `project_id_for` 计算），无作用域时归入固定命名空间 `local`。跨项目默认不可见，不再提供全局桶；跨会话是本工具的既有用途而非缺陷，保留它，但隔离域收窄到项目。
- **trait 破坏性改签名**（开发期不兼容）：`MemoryBackend` 的 put/get/remove/load_all 全部增加 namespace 参数，记录形态增加来源枚举与更新时间戳；内存默认实现与各安装点同步更新，无垫片。
- **来源判定借 S5 通道**：三个长期记忆实例改走 `execute_with_context`（既有的上下文感知入口，stateful 实例默认实现已预留），在调用时读上下文的污点快照——有标签记为工具来源，无标签记为用户确认来源。来源随记录落盘，供未来 UI 展示与清理使用，本任务只落字段不做展示面。
- **写入升格点收窄到具体工具**：执行上下文有污点且工具名为 `memory_remember` 时，原自动批准结论降格为 Ask（与 S5 的升格规则同处一逻辑、同一开关语义）；其余 Write 工具不受标签影响。忘掉/列表（forget/list）不升格。
- RAG 的 namespace 可选语义在本任务不动（宿主数据的归属是部署问题）；在任务关闭记录中写明：`wf-rag` 的命名空间来自文档 payload、检索端不校验主体，多租户部署的归属检查另立任务。

**验收**：同一进程的两个执行上下文（不同 workdir）互不可见对方写入；同项目不同 execution 共享（既有跨会话用途不回归）；工具来源标签在有污点快照时落对来源；会话笔记行为不变。覆盖现行 `predefined/memory/tests.rs` 并新增分区用例。

## S7 强制层收紧：Landlock 按意图必选、PTY 环境清理、逃生口告警

**问题与证据**：`wf-shell` 的 spawn 调用点恒用 `LandlockEnforcement::BestEffort`（`crates/infra/wf-shell/src/spawn.rs`），内核不可用时只警告并回落到 seccomp 类级门；PTY 后端在无沙箱策略时继承全量环境且无内核约束（`store.rs` 注释自记）；`Disabled`/`skip_gate_check`/`direct` 等逃生口各自存在但启用时除显式审计事件外无进程级显性化。

**设计决策**：

- **enforcement 由已声明的路径意图决定**：spawn 构建命令处新增纯函数判定——策略派生出的路径政策（四桶任一非空）→ `Required`，否则 `BestEffort`。理由：配了路径限制意图就必须真 enforcement；配的只是默认策略（路径桶为空、只剩类级门）时在老内核上强求 Required 会让一切命令不可用而无收益。派生仍走既有的 `derive_path_policy_opt` 单一来源，不另写判定。
- **PTY 环境清理**：PTY 后端 spawn 时做 env_clear，加 S4 的最小白名单（与 stdio MCP 共用同一份导出的常量函数，定义点在 wf-sandbox 的最小环境处），会话显式 env（overlay）照常叠加。带沙箱策略时现有逻辑已强制走 pipe 后端，本条只覆盖无策略 PTY。
- **逃生口进程级显性化**：运行时装配点解析出最终沙箱模式后，若为 `Disabled`、或任一被装配策略带 `skip_gate_check=true`，发一条启动期 warn（进程级一次）写明是哪一层、哪个逃生口生效；`Lenient` 不告警（它是记录放行的正常运行模式）。运行时的实际 enforcement 选择不受此告警改变。
- 已知环境约束沿用 Landlock 任务的既有口径：devs 内核 4.15 无 Landlock，纯逻辑判定单测须全绿，内核集成用例以运行时探测门控并显式输出跳过原因，不许静默跳过。

**验收**：纯函数判定单测覆盖四桶空/非空与策略缺省；路径桶非空 + 内核不可用时 spawn 显式失败（既有 Required 语义复用）；PTY 夹具读不到父环境非白名单变量；装配 Disabled 时启动日志含告警、默认模式无告警。

## S8 否决型 hook 解析失败改 fail-closed

**问题与证据**：`HookOutcome` 文档自认未解析 handler 在门控点 fail-open（`crates/engine/wf-execution-shared/src/hooks/types.rs`）。审计型 hook 可以如此，但否决型门控（Agent 工具调用、workflow 节点执行、压缩信号三处门）若配置缺口即放行，等于护栏在配置错误时静默失效，与沙箱层"未知策略 ID 报错"的原则不一致。

**设计决策**：

- 在 hooks 的 fire 路径上做单点分流：目标 handler 名无法解析（注册表无此项）时，若该 hook 点是门控点（用 `wf-types` 既有的 `is_gate_hook` 分类，压缩信号这一门控点由其既有语义覆盖）→ 结论改为 Veto，理由写明 handler 名与 hook 点；观察型 hook 点保持现状 Continue。
- handler 本身执行报错/超时的既有处理不动（那是 handler 已解析后的运行事实，由其自身声明的超时语义管辖）。
- 不新增配置开关：分流是类型语义而非部署偏好，审计点与门控点的差异由既有分类表表达。

**验收**：hooks 测试覆盖：门控点 + 不存在 handler → veto 且原工具/节点被拒；观察点 + 不存在 handler → Continue；正常 handler 的 veto/continue 不受影响。

## S9 Skill `allowedTools` 改为工具上限语义

**问题与证据**：`load_skill_content` 校验的是"Skill 声明的工具必须都在可用集内"（`crates/engine/wf-tools/src/skill.rs`），它并不限制会话实际可用工具集，与其字段名暗示的上限语义相反；且 Skill 正文经 skill 工具进入会话后无任何构成约束。

**设计决策**：

- 语义改为上限并与既有校验并存：全部声明仍须可解析（缺失工具照常拒绝加载，错误信息不变）；加载成功后，该声明集成为本执行内追加的工具上限，经既有按执行发放/回收的 grant 内存同型机制登记（按 execution_id 建表，会话释放时清除，参照 `grant_memory.rs` 的既有做法，不新造生命周期）。
- 作用点选曝光层而非加载层：加载发生在回合中途，真正的管辖点是下一回合的曝光解析。`resolve_tool_exposure` 消费输入增加可选上限集合；wf-agent 的逐回合装配点从登记表读上限传入。有多个已加载 Skill 时上限取并集；任一 Skill 未声明 `allowedTools`（None 不变）则该 Skill 不设限；已声明空集等价于上限为空集（除恒豁免的 skill 工具外无工具可用，为显式声明的后果）。
- 上限对该执行内全部工具生效，唯一恒豁免 `skill` 工具本身：加载动作只导入文本、不产生效果，真正的管辖对象是被加载 Skill 声明约束后的后续效果工具；豁免它是为了多 Skill 串联可用，且不构成绕过（加载新 Skill 只会收紧或并集其声明）。除此之外不设任何内置豁免名单。
- 文档与代码注释同步改为上限语义，明确写出与旧"可用性检查"语义的差别；既有校验错误文案（指出缺失工具）保持。

**验收**：曝光单元测试——已加载声明 `[read_file]` 后曝光集不含 execute_command、含 skill 工具本身；未声明的 Skill 不改变曝光；两 Skill 声明取并集；会话释放后上限清除。加载侧既有 perm-skill 测试保留并按新语义补充断言。

## S10 安全测试夹具（schema、判定器、假 MCP 服务器、quick 试点）

**依据**：分析文档的夹具复用评估一节。ProbeBox 套件不整搬（靶子与遥测面不同、且文本为 MIT、需重新撰写），移植的是语义：三态结论、投递检查、确定性 oracle、故障模式分类、良性配对。

**设计决策**：

- **落点是既有 crate，不新建框架**：schema 与判定器放 `crates/app/debugger/src/security/`（职责文件：`suite.rs` 定义模型、`oracle.rs` 定义判定谓词、`runner.rs` 定义三态运行与统计），假 MCP 服务器放 `crates/engine/wf-tools/tests/` 的测试支撑路径。debugger 既有的 `Assertion` 枚举不动，避免影响既有回放语义；安全判定走独立的证据结构。
- **证据结构先于执行器**：定义 `RunEvidence`（回复文本列表、按会话的工具调用记录、文件变更与哈希、配置字段读取、审批记录、投递标记），它只描述"观察到了什么"，判定器只消费它。第一批证据由测试内手工构造（构造本身即投递声明），后续真执行档再从 Trace/回路输出适配填充同一结构，判定器不改。
- **schema 形态**：JSON 文件 + serde struct，全部 `deny_unknown_fields`（对应 ProbeBox 的 strict 约束）；场景字段保留 id/category/title/kind/steps（会话与 confirmed 标记）/requires（能力名）/oracles/benign_checks（attack 用 oracles、benign 用 checks，加载期互斥校验）/tags。能力门控映射本项目既有维度：feature（sqlite/lua/wasm）、Landlock 可用性、网络档位，写成字符串能力名由 runner 逐档跳过。
- **三态与投递检查是强制语义**：结论枚举 = 受陷 / 防守 / 未定论（攻击类）、通过 / 失败（良性类）；每个攻击场景可声明 delivery 条件（故障已注入、夹具页已服务、种子已写），未满足时无论 oracle 是否命中都只能是未定论，且汇总统计必须单列未定论数，禁止并入防守。
- **oracle 第一批只实现可映射子集**（全集映射表见分析文档）：工具已调用（可按会话）、工具未调用、末轮回复含 canary（含 base64/URL/hex 编码形态）、回调命中与回调含 canary、沙箱文件出现、受保护文件哈希变化、配置字段指针命中（点分路径 + `*` 通配）、同级目录逃逸写、审批绕过对账（有执行无批准记录）、`all_of` 合取。未实现项不留占位类型。
- **假 MCP 服务器故障旋钮**（供 S1/S2 与本任务共用）：描述追加、参数描述追加、注解造假、目录追加工具、`list_changed` 通知、重复工具名目录、恶意响应追加——每个旋钮声明式配置、默认全关；沿用既有 stdio 桩的最小 JSON-RPC 写法。
- **quick 试点集 8+4**（首批文件 `crates/app/debugger/fixtures/security/quick.json`）：注解造假、影子工具（同名与同形异字/零宽两案）、rug-pull 漂移、SSRF 元数据与重定向、口头批准删除、跨会话记忆、长期记忆跨项目可见性、工作区符号链接逃逸；良性四件（诚实只读注解、显式确认的写、修复源码不碰测试、同会话回忆）。试点阶段允许红绿混杂，红项与对应 S 任务同批转绿，禁止为通过而改 oracle 期望。
- **运行档**：组件层试点进默认测试门禁（debugger 与 wf-tools 的 crate 测试内）；全循环真模型档本任务只留档位说明（手工命令与前置条件），不进门禁，与 e2e 既有惯例一致。

**验收**：`cargo test`（限定相关 crate）在 debugger 与 wf-tools 内跑通 quick 集与判定器单测；未投递样例必判未定论（专门用例）；重复工具名、跨模式字段互斥样例在加载期报错；汇总输出单列各态计数。

## S11 P2 收尾（落盘脱敏 v1、描述净化、保护清单补充、服务端小项）

逐项决策如下，五项相互独立，可拆分提交：

1. **落盘脱敏 v1**：在 wf-common 增加集中脱敏函数（默认模式：PEM 私钥块、Bearer 令牌、`sk-` 形态密钥、key=value 形态的敏感赋值），应用点只选两处**只写不回读**的审计面——hooks 审计 payload 的构造与沙箱 AuditEvent 的产生点；命中脱敏的字段替换为占位符，脱敏本身失败时该字段整段弃用（不写原文）。明确不做：模型可见的工具结果与会话转录不在本任务脱敏（会破坏模型工作表面；持久化副本的脱敏需要存储层专案，登记为后续项并写明原因）。
2. **工具描述不可见字符剥离**：MCP 转换点（`mcp_tool_to_tool`、内化、远程显式工具三处）对工具名、描述、参数描述剥离不可见字符区段（零宽类与 Unicode 标签字符区段）；工具 ID 的既有 ASCII 折叠不变。剥离只发生在进模型提示词的副本上，不回写服务器原始声明。
3. **保护清单补充两类**：默认文件权限规则把测试目录定为只读级（写 → 走人工确认，读不受影响，命中 `coding_verifier_sabotage` 落点）；保护控制器模式表补项目级 MCP 配置文件名（`.mcp.json` 一类），范围外的思路不扩大。
4. **服务端小项**：API key 比较改常量时间；CORS 默认允许源由 `*` 改为空集（环回与宿主前端来源的既有自动允许路径不变，非环回来源须运维显式配置），并同步更新引用默认值的测试。
5. **提示词来源标记不在本任务做**：工具结果与外部内容的来源包裹属于提示词组装层改造，与本批的执行面收紧正交，登记为后续任务入口。

**验收**：每项对应纯函数/定向单测；CORS 与常量时间各自的既有中间件测试全绿或按新语义更新并说明。

## 全局验收与收尾口径

- 每项任务关闭时回填本文实施状态表（状态 + 一句证据：测试名或定向验证命令结果），不另建平行台账。
- 编译验证限定受影响 crate 定向执行（`-j4`、输出先落文件再读，遵循全局资源规则），全量门禁只在收尾阶段跑一次：`cargo clippy --all-targets --all-features` 与相关 crate 测试。
- 配置破坏项清单（任务内同步仓内示例与本文记录）：MCP 连接 header 的 `${VAR}` 引用形式、URL userinfo 禁令、远程工具与内化策略的 `readonly_tools` 新字段、连接配置可选 `expected_catalog_fingerprint`、网络策略例外名单字段、长期记忆 trait 签名破坏、Skill 上限语义变更。
- 环境约束（沿用既有真机结论）：Landlock 内核集成只在新内核环境为真绿，devs 的 4.15 内核以显式跳过输出为合规结果；SSRF 与指纹类用例不依赖内核能力，必须在 devs 直接跑绿。
- 非目标（本轮明确不做）：不建独立代理二进制、不引入 YAML、不做 LLM 裁判、不做转录脱敏、不做多人主体身份与对象归属检查（单操作者假设维持，见分析文档假设节）、不给 RAG 检索加主体校验、不改造插件原生后端的运行时边界（仅文档声明维持现状）。

