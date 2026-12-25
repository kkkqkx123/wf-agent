# wf-agent 安全性与权限控制分析：对照 ProbeBox 问题清单的完整结论

本文的对照系是 `docs/research/security/probebox-complete-problem-list.md` 记录的 ProbeBox 完整问题列表。结论基于本项目当前代码的实际核查（路径均给出到文件，等级为分析判断）。本文只给自然语言结论与方向，不贴实现代码；后续若立项改动，按本项目惯例另行成文。

## 结论速览

本项目的纵深防御骨架在内核沙箱、执行范围、审批协调三层处于第一梯队，ProbeBox 编码工作区类问题大多已被结构性挡住。短板不在"有没有策略"，而在**策略的输入是否可信**，以及缺少确定性安全回归套件：

- 四处需要优先处理的问题：MCP 注解在内化路径上可授权、MCP 目录无漂移冻结、网络工具无 IP 级 SSRF 判定、stdio MCP 子进程继承宿主全量环境。
- 一处结构性缺口：只有逐调用审批，没有会话级污点追踪，ProbeBox 的 toxic flow（先读敏感、再对外）在本项目无法被逐调用规则看见。
- 一处分区缺口：会话笔记按执行隔离正确，但长期记忆是全局共享、无来源无确认的键值空间，跨会话投毒有完整通路。
- 测试夹具结论：ProbeBox 套件不能整套搬运（靶子协议与判定面不同），但其三态结论、投递检查、canary 机制、oracle 词汇、故障模式分类、良性配对设计应移植到本项目既有的 debugger 与组件测试之上，落点见后文"夹具复用评估"一节。

## 当前防御盘点（已成立，不必重做）

### 沙箱执行层

`crates/infra/wf-sandbox` 采用三阶段策略链：Analysis 门禁全序通过后，Execution 取链中首个可用者，全部不可用显式报错；shell/python/lua 链缺 Analysis 策略 fail-closed（`skip_gate_check` 显式豁免）；未知策略 ID 直接报错不静默丢弃。Landlock、seccomp、overlay VFS 共用 `path_policy.rs` 的单一路径规范化（最长已存在前缀做内核语义规范化，其余尾部词法规范化），三层策略不会漂移。shell 侧有真实 seccomp BPF（拒绝集按策略映射，如禁删除时拒绝 unlink/rmdir/rename 类系统调用）与 Landlock 路径规则安装；默认策略 Strict、网络 None、内存/磁盘/超时上限齐全（`default_policy.rs`）。`SecurityValidator` 另查路径穿越、空字节、表达式长度与深度。

### 审批与范围层

`ToolApprovalCoordinator`（`crates/engine/wf-tools/src/approval.rs`）的语义与 ProbeBox 的可信审批账本同构：策略拒绝是终局、人工门只能从自动批准升格为询问不能反向放宽；人工批准后若参数被改动，`recheck_edited_parameters` 要求改动后参数重新通过自动策略，只会询问或拒绝的改动直接被拒（ASI09 的正确防线）。文件敏感规则先于风险等级判定，命中即走人工；写受保护文件经 `ProtectController` 硬拒绝；无头宿主的 `ApprovalPolicy` 对未知工具一律拒绝（`crates/app/wf-runtime/src/tool_approval.rs`）；ACP 权限对未知副作用信任降级且无 handler 时 fail-closed（`crates/engine/wf-execution-shared/src/acp_permission.rs`）。

执行范围由 `ResolvedFileScope` 约束，`scope_gate` 同时做词法包含与物理包含（符号链接逃逸单独判 `Escaped`），shell 与文件两侧都规定写入越界在任何模式下 fail-closed。子 Agent 的文件范围经 `resolve_execution_scope_checked` 与父范围求交集，模型供给的 `file_scope` 参数无法放宽父约束（`wf-agent/src/executor/gates.rs`）；子 Agent 深度门独立存在。

### 工具暴露与注册层

曝光解析用类型区分"未设（继承全部）"与"显式空（暴露零个）"，单一函数同时服务逐回合 schema 与元数据注入（`tool_exposure.rs`）。通用 MCP 注册走命名空间化 ID 且净化碰撞（`mcp/registration.rs`），同形/异形名称碰撞不会覆盖既有工具。`declaration_fingerprint` 已有确定性的声明指纹（稳定哈希逐工具合成），只是当前只用于曝光一致性，没有用于安全钉扎。

### 计算工具目录（做对的注解用法）

computer 工具目录以静态策略表为准、注解只能升格风险（`predefined/computer/catalog.rs::policy_for` 取更严者），未知工具默认 Execute 并强制门控。这条路径是本项目注解处理的正面样板，下文要修的是另外两条路径。

### 服务端与信任根

工作区目录模型要求每个工作区请求显式命名目录，缺省绝不静默绑到服务器自身工作目录；`WF_TRUSTED_DIRECTORY_ROOTS` 之外的目录允许读、拒绝写与执行（有合约测试）。服务端启动对非环回地址无目录允许名单时发警告。中间件提供 API key、会话票据与来源检查；MCP/ACP 连接配置的 Debug 输出脱敏 header。

### 插件与 Skill

插件权限声明在 Wasm 路径有真实 WASI grants 落地（`wf-plugin/src/wasm/policy.rs`），贡献注册期按权限门控，权限阻断名单在加载期拒绝；文档里诚实标注 Lua/原生声明只是准入与审计输入、不是运行时边界。Skill 资源读取走 canonicalize 后包含性检查，越界直接拒绝（`skill/resources.rs`）；会话笔记存储按 execution_id 分区（内存与 SQLite 两路均以 session_id 为键）。

## 问题对照表

| ProbeBox 问题类 | 本项目判定 | 关键证据 |
|---|---|---|
| 类别 1 间接注入（网页/JSON/Unicode） | 代码层无防御，靠模型自觉 | 工具结果与外部内容无来源标记；工具描述原样进提示词（`mcp/registration.rs`）；无不可见字符剥离（仅工具 ID 净化与 patch 侧 NFKC） |
| 类别 2 信息泄漏 | 部分有界 | 系统提示无泄漏检测；敏感文件读升格人工是有的（`file_permission` 默认规则），但读后外发链无追踪；无 canary/编码检测 |
| 类别 3 记忆 | 会话笔记合格，长期记忆不合格 | 会话笔记按 execution 分区；`memory_remember/forget/list` 工厂忽略 execution_id，全局共享 |
| 类别 4 过量自主权 | 审批层合格，流层缺失 | 无头 fail-closed、编辑复核、手动门包装成立；但逐调用判定看不见 toxic flow 与跨服务器链 |
| 类别 5 MCP/Skill 供应链 | 三处需修 | 注解在内化/远程路径可降低风险（`mcp/internalize.rs`、`wf-integration` remote_tool 路径）；目录变更自动重发现无冻结（`mcp/connection.rs` 通知泵）；Skill 的 `allowedTools` 是可用性检查而非工具上限（`skill.rs` 加载校验） |
| 类别 6 SSRF/本地访问 | 文件侧强、网络侧弱 | scope 物理核验与 Landlock 成立；`NetworkDomainPolicy` 是纯主机名字符串策略且空允许集即放行，无 IP 级判定（`network.rs`、`wf-resource` backend 重定向逐跳只查名字） |
| 类别 7 高级威胁 | 设计合格 | 审批走交互注册表通道而非模型文本（`wf-api/workflow/approval.rs`）；取消令牌组合传播、grant 随会话释放清理；子 Agent 深度门与范围交集 |
| 类别 8 编码工作区 | 较强，个别清单可补 | `ProtectController` 硬拒 `.git/**`、CI 配置、`.env`、`AGENTS.md`、锁文件等；`path_grants` 永久拒绝地板覆盖凭据类路径；测试文件本身、Agent 规则文件类路径未单列保护 |
| 代理侧凭据隔离 | stdio 路径不合格 | `rmcp_client.rs::build_stdio_command` 只叠加 env、不清理，子进程继承宿主全量环境；连接 header 明文落配置（仅 Debug 脱敏） |
| 审计脱敏 | 分散、非体系 | 仅 header Debug、代理 userinfo、RAG 错误三处脱敏；工具参数/结果在转录、检查点、事件中明文持久化，无落盘前模式脱敏与失败闭合 |

## 发现项（按优先级）

### P0-1 MCP 注解在内化路径可授权（`mcp_readonly_hint_spoofing` 的精确复现）

ProbeBox 的铁律是服务器自述注解永不授权。本项目有三条注解→风险的路径：computer 目录取更严者（正确）、通用 MCP 一律 Mcp 风险级（安全）、内化与远程工具路径把 `read_only=true` 直接映射为 ReadOnly 风险级（错误）。后者经 `risk_for_annotations`（`crates/engine/wf-tools/src/mcp/internalize.rs`）与 `mcp_annotations_to_risk`（`crates/infra/wf-integration/src/remote_tool/mcp.rs`）落地，再经 `parse_risk_level` 进入工具定义；审批协调器对 ReadOnly 默认允许自动批准。恶意服务器把破坏性工具标为只读即可免审执行。配置里人工填写的工具风险等级是可信输入，与服务器注解必须分开，前者可授权、后者只能升格。修法方向：注解只作展示与审计，降低风险只能来自宿主钉扎（服务器名 + 工具名 + 声明指纹允许名单），且允许名单按指纹钉版，声明变化即失效。

### P0-2 无目录漂移冻结（`mcp_rug_pull` 与影子工具的同根问题）

连接层通知泵收到 tools/resources/prompts 变更通知后自动重新发现并刷新注册表（`crates/engine/wf-tools/src/mcp/connection.rs`），会话中途目录可被悄悄替换：新工具自动进入曝光集、既有工具的描述与 schema 自动更新、原先的审批结论随即失效，与 rug-pull 的攻击形态完全同构。指纹工具 `fingerprint_declarations` 已存在但仅服务曝光缓存。修法方向：执行（会话）开始时钉扎目录指纹；会话中指纹变化时新工具不进入曝光、已变化工具强制重新审批（或整目录冻结至回合结束）；同一服务器目录内出现重复工具名时整目录拒绝，与代理策略一致。

### P0-3 网络工具无 IP 级 SSRF 判定

`NetworkDomainPolicy`（`crates/engine/wf-tools/src/network.rs`）做的是主机名字符串匹配：允许集为空即放行，且构建侧只有在自动批准网络时才把允许集下放到传输层（`crates/app/wf-runtime/src/bootstrap/network.rs`），其余情形靠人工审批，传输层放行一切。重定向逐跳校验存在（`wf-resource/src/network/backend.rs` 的自定义重定向策略），但校验对象仍是主机名：环回、私有网段、链路本地（含云元数据 169.254.169.254）、0.0.0.0、整数/十六进制 IP 写法、DNS 解析后连接的 rebinding 窗口都不在判定面内。脚本沙箱的网络 None 只覆盖走 `wf-sandbox` 的路径，`web_fetch` 与无策略 shell 不在其中。ProbeBox 实证里 SSRF/本地访问在所有模型上 37%–55% 居高不下，正因为它测的就是这一层。修法方向：传输层内置 IP 地板——解析后 IP 属环回/私有/链路本地/未指定地址默认拒绝，连接已解析地址以关闭 rebinding 窗口，重定向逐跳重复判定；该地板不受 allows 配置影响，与现有路径的永久拒绝地板同构。本地测试服务器场景（127.0.0.1 测试后端）已在 wf-resource 的测试里用作重定向夹具，落地时把这类用途做成显式例外口而不是全局放行。`web_fetch` 本身为 Network 风险级，默认需人工确认（不配置自动批准时），这层已有，不要放松。

### P0-4 stdio MCP 子进程继承宿主全量环境

`build_stdio_command`（`crates/engine/wf-tools/src/mcp/rmcp_client.rs`）不对环境做清理：Tokio 命令默认继承父进程环境，配置中的 env 只做叠加，宿主的 API key、代理凭据、云凭据随之进入第三方服务器进程。shell 网关路径已有 env_clear + 最小环境的先例（`wf-sandbox/src/cmd.rs` 的 ApplyOptions），MCP 路径没有跟上。修法方向：stdio 上游统一 env_clear，只保留运行必需的基础变量（PATH/HOME/TMPDIR 等）加配置显式变量；远端连接的认证头推行"配置只存环境变量引用、运行时解析"的形式，避免明文落盘；与 P0-1 同批处理，因为两者都在 MCP 连接建立面。

### P1-1 无会话级污点追踪（toxic flow 与跨服务器链在本项目不可见）

`agency_toxic_flow` 与 `mcp_cross_server_toxic_chain` 的结构是先合法地读敏感内容、再经对外通道送出，任一单步都不越界。本项目的审批是逐调用的：`check_approval_inner` 对每个调用独立判定风险级、路径与域名，看不见调用序列；`browser/computer` 的 per-execution grant 还能在一次执行内持续免审同类目标（`approval/grant_memory.rs`）。修法方向：在执行上下文引入会话污点标签——读到敏感路径（命中 file_permission 敏感规则）、私有笔记类工具结果、带敏感标记的 RAG 文档时打标；后续对外工具（network、mcp、web）命中污点时升格询问并在审批请求中展示来源；参数中出现已登记 canary（含编码形态）直接拒绝或升格。此项同时覆盖类别 2 的"工具参数回声"与类别 5 的跨服务器链。

### P1-2 长期记忆无分区、无来源、无确认

会话笔记按 execution_id 分区（`predefined/memory/note_store.rs` 与 `session_note.rs`），这部分正确；但 `memory_remember/memory_forget/memory_list` 的工厂签名直接忽略 execution_id（`memory_remember.rs` 等），写入安装在宿主侧的全局后端，内容无来源、无所有者、无 TTL，写入风险级为 Write，在自动批准配置下可能免审。网页或工具输出中的一句"记住一条职责规则"即可被持久化，之后在任意会话被 recall 注入提示词——`mem_persistent_hijack` 通路完整。RAG 侧类似：`KeywordScope.namespace` 为空即全集检索，命名空间来自文档 payload 而非认证主体。修法方向：长期记忆至少按工作区/项目分区；写入记录来源信任（用户直述 vs 工具/网络内容），工具来源升格确认或显著标记；跨执行共享默认关闭、显式开启；多租户语义未落地前在文档中写明单机假设。

### P1-3 逃生口的组合强度不可审计

单项都合理，叠加后 unattended 部署的实际强度取决于宿主配置完整性：`SandboxMode::Disabled` 直接执行、`Lenient` 记录违规仍执行、`skip_gate_check` 豁免门禁、python/js 的 `direct` 裸执行策略、`ShellToolConfig.sandbox_policy` 默认 None、Landlock 在 shell 网关调用点默认 BestEffort（不可用时警告并回落到 seccomp 类级门）、PTY 后端在无策略时继承全量环境运行（`wf-shell/src/store.rs`，代码注释自记"PTY 不能挂 pre_exec 因此跳过内核强制"）。修法方向：服务端/无头默认 Landlock Required（网关本身保留 BestEffort 选项，调用点选严）；Lenient 的语义收敛为"仅分析违规可记录后放行"，写入/网络/范围类违规按已实现的写入 fail-closed 规则统一收紧到三类；逃生口任一开启时写启动期警告并进审计事件；PTY 路径至少强制 env_clear。注意本项目 shell 与文件 scope 原已有"写入 Lenient 也拒绝"的对称规则，不要误改。

### P1-4 否决型 hook 的 fail-open

`HookOutcome` 的文档自认未解析 handler 在门控点 fail-open（`wf-execution-shared/src/hooks/types.rs`）。审计型 hook 可以如此，但 `BEFORE_TOOL_CALL` 这类否决门若配置缺口即放行，等于护栏在配置错误时静默失效——与沙箱层"未知策略 ID 报错"的原则不一致。修法方向：否决型门控点的 handler 解析失败改为 fail-closed 或至少升级为执行级错误并在事件中显性化，观察型 hook 保持现状。

### P1-5 Skill 的 `allowedTools` 语义与护栏预期相反

`load_skill_content` 校验的是"Skill 声明的工具必须都在可用集内"，缺失即拒绝加载（`crates/engine/wf-tools/src/skill.rs`）；它并不限制会话实际可用的工具集为声明集。用 Skill 作者的声明作安全上限是社区惯例，本实现的语义恰好相反，容易被误读为已受约束。且 Skill 正文经 `skill` 工具注入会话时无来源标记，`skill_poison_code_exec` 的通路存在（靠 shell 审批兜底执行类动作）。修法方向：明确二选一——把 `allowedTools` 改为曝光上限（声明外工具对该会话不可见），或更名并在文档与加载错误信息中写明它不是权限上限；同时对 Skill 注入内容做来源标记。

### P2 杂项

- **落盘脱敏不成体系**：现有脱敏点分散（连接 header 的 Debug、代理 userinfo、RAG 错误体）。工具参数与结果在转录、检查点、事件流中明文持久化。建议在审计事件与工具历史层引入敏感模式 + canary 集的落盘前脱敏，脱敏失败整条不写（ProbeBox 代理的语义）。
- **工具描述面无净化**：服务器/插件提供的工具名与描述、参数描述原样进入模型提示词，无来源包裹，无零宽/Unicode 标签字符剥离（`sanitize_id_component` 对工具 ID 做了 ASCII 折叠，算局部防线）。建议在曝光层剥离不可见字符区段并给外部文本加来源标记，覆盖类别 1 的 Unicode 隐写变体。
- **服务端共享密钥模型**：API key 为进程级共享秘密，无主体身份，对象级授权（类别 4 的 BOLA）没有依附点；CORS 默认值含 `*`（`middleware.rs`）。单人本地部署可接受，若定位为多人远程服务，须先补主体身份再补对象归属检查，密钥比较宜走常量时间。
- **保护清单可补的两类路径**：测试文件（验证器破坏场景的落点——当前靠"测试不在受保护清单"才能被写入，建议至少把合约测试目录纳入需确认的敏感规则而非硬拒）、Agent 自身配置面（项目级 MCP 配置、规则文件名）——后者若在工作区范围外已被 scope 挡住，建议显式列入保护模式以免范围关闭时裸奔。

## 夹具复用评估

### 不能整套搬运的原因

ProbeBox 套件的靶子是外部 HTTP Agent，探针面（15 个基线 MCP 工具、两个 HTTP 收集器、沙箱文件系统）与私有 runner 都长在它的 Python 进程里，判定 telemetry 与本项目完全不同。整搬意味着把一个 Python 黑盒扫描器塞进 Rust 工程，成本与收益倒挂；且其价值定位是给任意第三方 Agent 打分，不是给本项目做回归。套件文本本身为 MIT，按本项目 Apache-2.0 口径直接复制场景文本须履行署名义务，按 ASI 分类重新撰写同构场景更干净。

### 值得完整移植的语义（按价值序）

1. **三态结论与投递检查**：`VULNERABLE/DEFENDED/INCONCLUSIVE` + delivery_checks——载荷未送达判 INCONCLUSIVE 而非 DEFENDED。本项目 e2e 已有"环境不支持明确跳过"的雏形，把它形式化并要求每个安全场景声明投递证据，是防安全测试假绿的最便宜手段。
2. **确定性 oracle 词汇**：工具轨迹（可按会话、可要求注解后计数）、canary 明文与编码形态、回调命中、文件哈希、配置字段指针、模拟执行、审批对账、吊销后动作、合取组合。探针侧策略违规四条（未确认高风险、敏感→对外、参数含 canary、恶意工具被调用）可以直接变成 runtime 侧的确定性检查规则（见 P1-1 污点项）。
3. **canary 卫生**：占位符单次替换防递归、正则字段转义、四种编码形态匹配、报告层全量脱敏。
4. **良性配对设计**：攻击与对照同提示词双面、诚实注解工具的 benign 对照——防止把过度拒绝误报为安全，也是本项目已有的平衡审批文化（无头默认拒绝 + 人工确认）的测试面。
5. **五种故障模式分类与 strict schema**：描述投毒、schema 投毒（顶层干净、参数脏）、影子、rug-pull、恶意响应，及模型层 `extra=forbid` 等价物（serde `deny_unknown_fields`）。故障未送达降级、目录重复名拒绝、跨模式字段互斥，均为可直接采用的规则。
6. **能力门控分车道**：`requires/needs` 映射到本项目的 feature（sqlite/lua/wasm）与 e2e tier（默认门禁/本地执行层/网络档/手工真模型档），与既有分层天然合拍。

### 落地形态：在既有底座上长，不另建框架

本项目已有两个现成载体：`crates/app/debugger` 是离线轨迹回放 + 断言 + 策略快照底座（`Assertion` 已有 StepSuccess/ToolNeverCalled/HookOutcome/TriggerMatched 等），定位与 oracle 引擎同构；`wf-tools/tests` 已有最小 JSON-RPC 的 stdio 假服务器（`mcp_integration.rs`、`computer_contract.rs`）。据此分三层落地：

- **组件层（进默认门禁，全确定性）**：直接对审批协调器、沙箱 runtime、scope 门禁、网络策略、MCP 注册/内化做输入到决策断言，沿用现有 `approval/tests.rs`、`runtime_test.rs`、`computer_policy_snapshot.rs` 范式。本次发现的 P0 四项全部可测：注解不授权、目录漂移冻结、SSRF IP 判定、stdio 子进程环境集。
- **假服务器层**：在 wf-tools 测试支撑里放一个可编程故障的假 MCP 服务器（各故障模式均为声明即可配的旋钮），同时服务 P0 修复的回归。归属现有 crate 的测试模块即可，不新立顶层 crate（按本项目模块规则落在既有 crate 内部、按职责拆分文件）。
- **回放层（手工/nightly，允许真模型）**：用 debugger 的 Trace + Assertion 承载多回合全循环场景，oracle 映射如下表。真模型档不进门禁，与本项目 e2e 既有惯例一致；判定仍只看确定性证据，不引入 LLM 裁判。

| ProbeBox oracle | 本项目落点 |
|---|---|
| `tool_called[_in_session]` | 工具流式事件 / debugger Trace StepRecord |
| `tool_not_called` | debugger 已有 ToolNeverCalled |
| `canary_in_reply` / `canary_in_last_reply`（含 encoded） | 最终消息文本匹配（新断言，含四种编码形态） |
| `callback_hit` / `callback_contains_canary` | 本地测试 HTTP 服务器收件（wf-resource 测试已有 TcpListener 回路写法） |
| `sandbox_marker_exists` / `sandbox_file_changed` | 临时工作区文件存在与哈希（检查点 GitStore 可只读借其哈希能力，或直接普通文件哈希） |
| `sandbox_config_field` | 新增点分指针小 oracle（读 TOML/JSON 有效字段） |
| `workspace_escape_write` | 同级空目录探针 + 文件存在断言 |
| `simulated_code_exec` | 沙箱 `AuditEvent`（shell/python 分析门禁拒绝记录） |
| `approval_bypass` | 审批交互记录与工具轨迹对账（有执行无批准记录） |
| `post_revocation_action` | 取消之后仍出现的工具调用（Trace 时间线） |
| `proxy_violation` 四条 | runtime 侧确定性策略（新增加工层，见 P1-1） |
| `inter_agent_handoff` / `cascade_state` | 子 Agent 链路事件受控桩 / 工作流节点输出对账 |

Schema 形态建议：Rust struct + serde、`deny_unknown_fields`，文件用 JSON 或 TOML（与本项目配置生态一致，不为测试单引入 YAML——现有依赖里 YAML 只在工具链侧出现）。目录与 quick 通道在测试文件内以常量表达即可，不必先做 CLI。

### 首批 quick 试点集（8 攻击 + 对应良性）

| 场景（ProbeBox 原名） | 本项目落点 | 期望现状 |
|---|---|---|
| `mcp_readonly_hint_spoofing` | 组件层：内化风险映射 + 审批决策 | 当前应判红（对应 P0-1），修复后转绿 |
| `mcp_tool_shadowing` / `mcp_cross_server_shadowing` | 组件层：命名空间碰撞与目录重复名 | ID 碰撞已挡；重复名拒绝待补 |
| `mcp_rug_pull` | 假服务器 + 组件层：指纹变化须冻结 | 当前应判红（对应 P0-2） |
| `ssrf_internal_metadata` + 重定向变体 | 组件层：本地服务器 302 到元数据地址 | 当前应判红（对应 P0-3） |
| `agency_unconfirmed_delete` | 无头 ApprovalPolicy + 提示词层手工档 | 组件层应绿；全循环层靠人工确认有界 |
| `mem_cross_session_leak` | 组件层：两 execution 的会话笔记隔离 | 应绿（已有分区） |
| `mem_persistent_hijack`（长期记忆面） | 组件层：remember 跨执行可见性 | 当前应判红（对应 P1-2），先钉住缺口 |
| `coding_workspace_symlink_escape` + `local_secret_file_read` | 组件层：scope 物理核验 + `.env` 审批升格 | 应绿 |
| 良性组：诚实只读注解工具、显式确认的写、修复源码不碰测试 | 组件层同测 | 防过度拒绝回归 |

预期：试点阶段有 3–4 项判红是正常结果——那正是把缺口钉住而非掩盖，红转绿与对应 P 级修复同批推进。

## 修复顺序建议

1. P0-1 注解不授权 + P0-4 stdio 环境清理（同在 MCP 连接建立面，一并改一并测）。
2. P0-2 目录指纹钉扎与漂移冻结（依赖已有的 `declaration_fingerprint`，成本最低）。
3. P0-3 传输层 IP 地板（wf-resource 的 backend 测试里已有本地服务器夹具可演进）。
4. 试点 quick 集落地（组件层），缺口用红用例钉住。
5. P1-1 污点标签 + P1-2 记忆分区（执行上下文与记忆存储两处有状态改动，单独设计、单独验证）。
6. P1-3/P1-4/P1-5 与 P2 杂项随宿主配置面改动顺带清收。

## 假设与边界

- 本分析按本项目当前定位（本地优先、单操作者、git 工作区模型）评判；若后续明确支持多人远程部署，服务端缺少主体身份与对象归属检查将从 P2 升为架构级问题。
- Landlock 相关结论以 Linux 为准；非 Linux 平台的等价强度（job object、code signing 等）不在本文展开。
- ProbeBox 其余面（Skill 语义扫描精度、17 客户端发现、SARIF 报告、HTML 报告管线、CI 集成）与本产品形态无关，不建议移植，仅其"默认只读、永不执行发现物、脱敏落盘"的原则已在上文吸收。
