# 通过 ACP 集成外部 AI Agent 设计方案

范围：让 wf-agent 作为 ACP Client 连接外部 ACP agent（Zed 的 External Agent 形态），并把外部 agent 以工具、工作流节点、直连会话三种姿态接入现有执行体系。只做 Client 方向；wf 自身对外扮演 ACP Agent、Proxy/Conductor 链不在本计划内。

依据：同仓 `docs/analysis/acp/` 四份分析文档；`ref/acp-rust/` 官方 Rust SDK（已核对为 5.10.0，schema 精确锁定 1.26.1）；经 ctx7 查询的 Zed 实现（`agent_servers` 设置、`crates/agent_servers/src/acp.rs` 的 v2 优先协商与 v1 回退）。本文只用自然语言描述方向，不贴完整代码。

## 结论先行

1. **使用官方 SDK，不自研 JSON-RPC**。`agent-client-protocol` 5.x 的 `Client.v1()` 加 `process` feature 的 `AcpAgent` 已覆盖连接、会话、双向 handler、进程组生命周期与取消语义。与 MCP 已切换官方 `rmcp` 是同一先例。
2. **新增单个 infra crate `wf-acp`**（`crates/infra/wf-acp/`），不拆 facade 加内部 crate 的子系统三件套：ACP 客户端面只有一个消费者族群，真正的分工在配置契约、连接管理、宿主端口、引擎姿态四层，各自落在既有 crate 中。拆分只在出现第二个独立消费面时再议。
3. **生产只用稳定 v1**。v2 仍在 `unstable_protocol_v2` 预览；照 Zed 做法把「v2 先行、仅在版本不支持或 initialize 响应无效时回退 v1」留作后续显式开关的协商策略，MVP 直接 v1，不启用 `unstable` 聚合 feature。
4. **三种接入姿态分阶段**：先做工具姿态（`call_external_agent` 内置工具，立刻获得 agent loop 与 workflow LLM 节点的工具面）；再做工作流 ACP 节点与直连会话；最后远程传输、MCP-over-ACP、前端设置面。
5. **安全边界靠宿主端口兑现，不靠协议假设**。ACP 的权限、文件、终端反向请求必须由 wf 的审批协调器、文件作用域、检查点会话、shell 策略应答；agent 自行落盘的副作用无法被拦阻，这一点在能力快照与界面中诚实标注，不伪造能力。

## Zed 的集成形态（参照系）

Zed 的做法给本计划四点直接借鉴：

- **声明式注册**：外部 agent 全部落在设置文件 `agent_servers` 映射中，按 agent id 键控。两种类型：`custom` 给出完整启动方式（command、args、env）；`registry` 为 ACP Registry 安装项，只允许 env 覆盖。两者都可给 `default_mode`、`default_config_options`、`favorite_config_option_values`。设置变更热生效，不必重启。
- **版本协商**：beta 开关下先试 v2 stdio 连接，仅在不支持版本或 initialize 响应无效两类协商失败时回退 v1，并保留协商错误参与分类；连接层最终收敛为统一的 AgentConnection 接口，线程 UI 不感知版本。
- **选项即界面**：agent 在会话中暴露的模型、模式、思考强度、快速模式等 config options 直接成为 composer 控件，收藏值与缺省值由设置提供。
- **认证归 agent**：登录、订阅、API key 都是 agent 自己的流程与配置，Zed 的 LLM provider 设置不接管；未认证时线程入口给登录动作。

wf 已有的对应面：MCP 设置合并（全局加项目层）、`tool_approval` 策略、能力诚实声明在 t3code 分析中的结论——与上面四点同向，本计划逐一对齐落点。

## SDK 核对结论（对既有分析的修正）

既有分析文档基于更早的 SDK 形态，以下三点以 `ref/acp-rust` 当前源码为准：

- **版本线**：核心 crate 5.10.0、schema 精确 pin 1.26.1、edition 2024、rust-version 1.88。本仓工具链为 stable 频道（本地 1.100），满足下限；edition 2021 的本仓 crate 依赖 edition 2024 crate 无障碍。直接依赖 schema crate 会撞精确 pin，应只用 SDK 的 `v1::schema` 再导出类型。
- **feature 模型**：核心 crate 无默认 feature。Client 拉起子进程只需 `process`；`stdio` 只在 wf 自己扮演 Agent 时需要，MVP 不开。`schemars` 只在生成 schema 与类型化 MCP 工具时需要。每个 `unstable_*` 独立，且原生 MCP-over-ACP、session fork、quota、session cursors 等仍属不稳定面，MVP 全部回避。
- **已稳定而非 unstable 的面**：schema 1.16 起 client system prompt、1.20 起子代理更新与 plan 操作、1.23 起 auth/status 与 speed 选项类别、1.24 起会话标题、1.26 起 session options 与初始 configOptions，都在稳定 v1 内可用。设计时按稳定面使用，不再把它们列为进阶项。

传输面现状：stdio 子进程为 MVP 主路径；HTTP/SSE 与 WebSocket 在 `-http` crate 的 `client` feature 中，后续阶段开；进程内 `Channel`/`Lines` 传输用于测试夹具与嵌入场景。`AcpAgent` 自带进程组监督（关 stdin 后宽限、SIGTERM、SIGKILL 升级、stderr 有界尾部捕获），wf 不再自研进程树终止逻辑。

## 当前缺口（已核对代码）

- 全仓无 ACP 代码与依赖：连接、会话、反向请求、事件映射均为新增面。
- MCP 侧已有可镜像的完整范式：配置类型在 `wf-types` 的 mcp_connection 模块、加载合并在 `wf-config::mcp`、客户端在 `wf-tools::mcp`、连接管理（lazy/eager/keep-alive 生命周期、按服连接锁、idle 断开、健康检查）在 `wf-tools::mcp::connection`、装配在 `wf-runtime::bootstrap::mcp`。ACP 照此分层，但客户端落 infra 而非 wf-tools，原因见下。
- 工具入口齐备：`ToolExecutionContext` 已携带文件作用域、检查点会话、父执行链接与取消令牌；内置工具走 `BuiltinToolHandler` 注册表，`call_agent` 即此形态。审批有两层——`wf-tools` 的 `ToolApprovalCoordinator`（policy-first 判定请求数据）与 `wf-execution-shared` 的 `ToolApprovalHandler`（Ask 时的人机通道）；`wf-types` 已有 `ToolApprovalOptions` 与交互请求/应答契约。
- 事件面齐备但有缺口：`ExecutionStreamEvent` 覆盖文本增量、推理增量、工具起止、用量、子代理三态、中断与终态。ACP 的 plan 更新、可用命令、当前模式、标题、通知类更新没有对应变体，MVP 阶段经引擎自定义事件通道透传，后续再决定是否扩枚举（扩枚举牵连生成客户端与前端，按届时需求定）。
- 工作流节点面：`StaticNodeType` 为闭合枚举加 `Custom(String)` 后门，AGENT_LOOP 节点已是长时节点先例；ACP 节点应新增内置变体而非塞进 LLM 节点配置。
- 装配面：`ApiContext` 已持有 sandbox、tool_registry、checkpoint_store、signal_bus、tool_approval 等槽位；ACP 连接管理器应成为同级槽位，bootstrap 新增 acp 装配步骤与 mcp 并列。

## 目标架构

```text
app      wf-api（直连会话入口、能力查询）  wf-runtime（装配连接管理器）  wf-server（设置面端点）
            │ 使用                      │ 注入槽位
engine     wf-tools（call_external_agent 工具 + 宿主端口的规范适配器）
           wf-workflow（ACP 节点）  wf-agent / wf-chat（工具面与会话面消费者）
            │ 依赖 facade 接口
infra      wf-acp（连接管理、会话驱动、事件映射、宿主端口定义、能力快照）
           wf-config（acp 设置加载合并）        官方 SDK（agent-client-protocol 等）
foundation wf-types（acp 配置契约、能力快照契约、事件契约）
```

分层要点：

- **配置契约在 foundation**：`wf-types` 新增 acp 连接配置模块，镜像 mcp_connection 的形态——设置映射（agent id 到配置）、stdio 与远程两种传输配置、生命周期与超时等基类字段、状态枚举。字段带时间单位的必须用 `_ms`/`_secs` 后缀或单位注释，与本仓既有约定一致。
- **加载在 `wf-config`**：新增 acp 设置模块，全局层 `{settings_dir}/acp-settings.json` 与项目层 `{project_root}/.wf/acp.json` 合并，项目层同 id 覆盖全局层；缺失静默为空、不可解析告警跳过，与 mcp 加载语义一致。layout 常量集中登记，不散写路径。
- **客户端在 infra 的 `wf-acp`**：只依赖 foundation 与官方 SDK，不依赖 engine。连接管理借鉴 MCP 的连接管理器语义（生命周期三态、按实例连接锁、idle 断开、断线重连），但连接本身是常驻驱动任务：每个配置实例一个连接驱动任务，会话按 sessionId 路由到各自的宿主端与事件汇。
- **宿主端口由 wf-acp 定义、engine 实现**：infra 不能反向依赖 engine，而反向请求的兑现（审批、文件、终端）需要 engine 的上下文（作用域、检查点会话、审批 handler、取消令牌）。因此 wf-acp 只定义端口契约——权限判定、文件读写、终端操作、认证提示——参数与返回值用 foundation 类型表达；规范适配器落在 `wf-tools`（它同时握有文件系统与 shell 工具实现、审批协调器、检查点会话），工作流节点与直连会话作为调用方从各自上下文组装端口实例复用同一适配器逻辑。
- **动态分发最小化**：端口 trait 用 `Arc<dyn ...>` 注入的少数位置除外（与既有 `ToolApprovalHandler`、`ExecutionCallback` 的先例一致），其余用具体类型。

## 配置模型（对齐 Zed `agent_servers`，落 wf 既有分层）

每个外部 agent 条目包含：传输方式（stdio 启动命令与参数、远程地址，二选一）、实例环境覆盖、生命周期模式、连接与回合超时、idle 断开时长、缺省模式、缺省 config options、收藏的 config option 值。另加一项 Zed 没有、wf 的安全模型需要的字段：**副作用信任声明**，取值区分「副作用预期经 ACP 回传宿主」（走 fs/terminal 反向请求）与「未知」。未知声明不改变协议行为，但决定两件事：能力快照里相应降级标注、权限缺省策略更严（不自动批准任何 allow 类选项）。

注册来源分两档：MVP 只接受手工配置条目（等同 Zed 的 custom）；ACP Registry 安装项（等同 registry）放后续阶段——它等于从远端目录取启动命令执行，必须先有来源校验与用户确认设计，不与手工条目混为一谈。

实例隔离按 Zed 与 t3code 的共同结论执行：同一 agent 定义可有多份配置实例，各自独立凭据目录、环境与连接状态。子进程环境不整份继承宿主环境：只透传运行所需的 allowlist（PATH、HOME、语言与区域设置等）加本条目显式 env，并剥离本仓的 provider 密钥类变量；未在本条目配置的凭据不注入。env 为字面值，与现有 MCP env 同一形态。

## 会话与回合语义

| ACP 面 | wf 落点 |
|---|---|
| `initialize` 协商 | 建连时一次完成，产出能力快照（agent 信息、协议版本、auth 方法、prompt 能力、会话能力、模式与 config options） |
| `session/new` | 新建一个 wf 侧会话句柄，cwd 取执行文件作用域的工作目录 |
| `session/load` | 按已存 ACP session id 恢复；重放的更新折叠为会话历史，只在 agent 声明支持时可用 |
| `session/prompt` | 一次回合；同一会话串行，不同会话可并行（受 agent 能力限制） |
| `session/cancel` | 执行取消时发出；同时按协议要求把所有悬挂权限请求以取消结果应答，不等 `$/cancel_request` |
| 模式与 config options 切换 | 会话建立与切换时经会话请求下发，取值来自配置缺省、调用参数与界面选择三层 |
| client system prompt | agent 声明支持时才发送，只用 append 模式，除非 agent 明确声明 override |

会话句柄的归属随姿态不同：工具姿态下会话 id 进入工具结果供显式续接；直连姿态下 ACP session id 与 agent id 存入会话元数据；工作流节点姿态下会话 id 进入节点输出变量。续接失败（load 不支持或 agent 已遗忘会话）必须显式报错，不静默新建会话冒充续接。

## 反向请求映射（安全边界落点）

这是集成质量的关键。ACP 是双向协议，外部 agent 的权限、文件、终端请求回到 wf 时必须用 wf 自己的设施兑现；未注册 handler 的请求由 SDK 按 Method not found 应答，permission 请求则必须显式处理。

**权限 `session/request_permission`**：把 ACP 工具调用翻译成既有审批请求数据（工具名带 agent 命名空间，风险等级按调用内容推断——diff 为写入、终端为执行、读取类为只读、未知从严按系统级），送 `ToolApprovalCoordinator` 做 policy-first 判定：Deny 终结，Ask 走执行已配置的 `ToolApprovalHandler` 人机通道，Approve 才回选允许项。回选规则严格化：允许时优先选 allow_once 而非 allow_always；allow_always 只在用户本次交互明确选择了该选项时才回选，策略自动批准永不选 always（SDK 的 yolo 示例是反面教材，不学）。拒绝时优先选最接近本次的拒绝项；agent 未提供匹配决策的选项时回取消结果。用户在交互中编辑参数的应答在 ACP 无对应表达，该能力在此通道不可用，如实丢弃并记录。

**文件 `fs/read_text_file`、`fs/write_text_file`**：路径先规范化再对作用域做包含判定，读限 read_prefixes、写限 write_prefixes；写超出检查点前缀但在 untracked 前缀内的允许直写但不进检查点并在结果中标注。符号链接逃逸按既有作用域校验口径处理：对已存在路径解析真实位置，创建新文件时解析父目录。读写本身复用 wf-tools 文件系统工具的实现路径并挂检查点会话记录，保证文件历史与可回滚性同内置工具一致。作用域缺失（无文件作用域的执行）回退到会话 cwd 的包含判定，不放行任意绝对路径。

**终端 `terminal/*`**：create/output/wait_for_exit/kill/release 五件套映射到 wf-shell 的终端会话与既有命令策略；输出截断沿用 ACP 的 truncated 语义与本仓输出折叠约定。命令执行面的策略判定与 shell 工具同源，不另设宽松通道。

**认证与 elicitation**：`authenticate` 在 agent 报告需要认证时触发，方法集合取协商结果；auth/status 稳定面使状态可进能力快照。elicitation 表单在第二阶段映射到既有 followup 交互；MVP 不提供 handler，按未实现方法应答。所有反向请求必须应答，悬挂的权限请求在取消时统一按取消结果回收。

**客户端能力宣告**：连接级宣告 fs 与 terminal 支持——但宣告以端口可用为前提，管理器无宿主工厂时不宣告对应能力；per-session 宿主以作用域硬拒收兜底，宣告不等于放行。

## 事件与输出映射

| ACP 更新面 | wf 映射 |
|---|---|
| agent 文本块 | `LlmDelta` |
| thought 块 | `ReasoningDelta` |
| 工具调用开始/更新/完成 | 按 tool_call_id 聚合后发 `ToolStart`/`ToolEnd`，diff 与原始输入进结果结构化载荷 |
| token 用量与 usage 更新 | `Usage`（agent 不上报时不伪造数值） |
| 子代理更新 | `SubAgentStarted/Progress/Ended`，关联到宿主工具卡 |
| plan、可用命令、当前模式、标题、notice、compaction、用户消息重放 | MVP 经引擎自定义事件透传并保留原始更新进终态结果；是否提升为正式事件变体在前端接入阶段定 |
| 悬挂的 prompt suggestions | 仅渲染提示，不自动发送 |

工具姿态的终态结果为结构化值：折叠后的文本结论、stop 原因、用量、ACP session id、能力缺口标注（哪些面因 agent 不支持而缺失）。stop 原因映射为执行终态：正常结束归完成、取消归中断、其余归失败，原始原因字符串保留进结果。

## 能力快照与诚实降级

协商结果归一化为一份能力快照（foundation 契约，服务端与前端共读）：agent 身份与版本、协议版本、是否支持 load、模式列表、config options 及其分类（模型、模式、推理强度、速度等）、prompt 内容能力（图片、音频、嵌入资源）、标题与 system prompt 支持、子代理与 plan 支持、认证状态、信任声明。快照缺失的每一面在宿主侧都有明确关停路径：不支持 load 则续接入口报错；不支持图片则图片输入在发送前拒绝而非悄悄转文本；不支持模式切换则界面不渲染该控件；用量不上报则成本面显示未知。快照随连接建立产生、断开失效，不跨连接缓存冒充实时状态。

健康探测被动化：列出 agent 只读配置与最近快照，绝不为探测启动会话或触发登录；显式探测动作才起短命连接仅做 initialize。

## 三种接入姿态

**工具姿态（MVP）**。`wf-tools` 新增内置工具 handler，工具名取 `call_external_agent`，参数为 agent 配置 id、prompt、可选的续接 session id、可选模式与 config options、可选等待标志。handler 从 `BuiltinHandlerResources` 的新槽位解析连接管理器，从 `ToolExecutionContext` 取作用域、检查点会话、取消令牌与父链接，组装宿主端口后跑一轮回合。风险等级取系统级，超时以毫秒字段显式声明并与工具默认超时同口径。完成后会话留在连接上，session id 回传供续接。这条姿态同时服务 agent loop、workflow 的 LLM 节点工具面与 chat 的只读工具轮。

**工作流节点姿态**。`StaticNodeType` 新增 ACP agent 变体并登记为长时节点，handler 落在 `wf-workflow` 的 handler 目录与 agent_loop handler 并列，注册进共享 handler 表。节点配置声明 agent id、模式与 config options、续接策略；输入取节点消息上下文与输入变量构成 prompt 与引用资源；输出变量含结论文本、stop 原因、用量、session id 与能力缺口。节点超时与取消沿用长时节点既有预算口径，不被引擎兜底超时误杀。确定性编排继续归 DAG，开放式推理外包给该节点。

**直连会话姿态**。`wf-api` 提供以外部 agent 为后端的会话入口：首轮新建或按存档 id load，回合经同一连接管理器驱动，事件进既有会话流与重放通道，模式与 config options 经会话级请求切换。conversation tree 规则不变；fork 在 agent 支持前关闭（fork 仍属 unstable 面）。该姿态的宿主端口由 ApiContext 组装：文件作用域取会话工作区、检查点取文件检查点管理器、审批取宿主 tool_approval 配置与交互 handler。

后两条姿态复用同一连接管理器与宿主端口适配器，不各写一份客户端。

## black-box 边界（必须在界面与文档中明示）

以下能力 ACP 结构上给不了，设计上只做外层补偿，不假装解决：底层模型与 provider 只能从 agent 已暴露的 config options 中选；agent 内部循环、迭代上限、上下文压缩不可控，只能外层超时与取消；逐 iteration 的 hook 与 veto 不存在，只有 permission 点拦截；token 精确预算不可得，只有 agent 上报用量；agent 自行在进程内读写文件、跑命令时，沙箱与检查点都拦不住——信任声明为「未知」时以此警告用户。任务选择按既有对比分析的结论：强审计、强沙箱、确定性任务用内置 loop，开放推理与前沿模型能力用 ACP 节点混编。

## 任务总览

| 编号 | 任务 | 阶段 |
|---|---|---|
| ACP1 | 配置契约与设置加载 | MVP |
| ACP2 | wf-acp 连接管理器与进程生命周期 | MVP |
| ACP3 | 会话驱动与回合语义 | MVP |
| ACP4 | 事件与终态映射 | MVP |
| ACP5 | 宿主端口与反向请求兑现 | MVP |
| ACP6 | 工具姿态 `call_external_agent` | MVP |
| ACP7 | 工作流 ACP 节点 | 第二阶段 |
| ACP8 | 直连会话姿态 | 第二阶段 |
| ACP9 | 能力快照、认证与 config options 界面契约 | 第二阶段 |
| ACP10 | 远程传输与 MCP-over-ACP 注入 | 第三阶段 |
| ACP11 | 服务端与前端设置面 | 第三阶段 |
| ACP12 | 版本协商演进（v2 可选先行） | 演进项 |

## ACP1 配置契约与设置加载

新增 `wf-types` 的 acp 配置模块：设置映射、stdio 与远程传输配置、生命周期三态与基类字段、连接状态；状态与配置均可序列化供服务端与前端共读。`wf-config` 新增加载合并与 layout 常量，装配步骤进 `wf-runtime` bootstrap（与 mcp 步骤并列，空配置时整个管理器不创建）。根 `Cargo.toml` 的 workspace 依赖区登记 SDK 依赖（核心 crate 开 `process`，其余按阶段再开），`config-examples/` 增一份示例配置。期望结果：只改配置文件即可新增、停用、改 timeout 与生命周期，重启后生效语义与 MCP 一致。

## ACP2 wf-acp 连接管理器与进程生命周期

`crates/infra/wf-acp/` 建 crate：按实例的连接注册表、按实例连接锁、期望状态与实际状态分离、断线后按需重连。建连走 `AcpAgent` 加 `Client.v1()`，`initialize` 完成后写能力快照；进程组终止、stderr 有界捕获与非零退出报错沿用 SDK 行为。连接驱动任务常驻，连接关闭事件使对应快照失效并唤醒等待者。子进程环境按 allowlist 组装加条目 env 覆盖。期望结果：同 id 多实例互不污染；一个实例挂死不阻塞其他实例的建连与回合；管理器关停时全部子进程在有界时间内退出。

## ACP3 会话驱动与回合语义

会话句柄管理：新建、load、prompt（文本块与引用资源、图片按能力门控）、cancel、模式与 config options 下发、system prompt 按宣告发送。回合结果归一为 stop 原因加折叠文本加用量加 session id。执行方取消令牌触发 session/cancel 并回收悬挂权限请求。期望结果：同一会话回合串行、跨会话并行；续接失败显式报错；取消后无悬挂的权限应答遗留。

## ACP4 事件与终态映射

`session/update` 全变体分发表：文本与 thought 进增量事件、工具调用按 id 聚合（更新补丁叠加、完成才发终态）、用量进 Usage、子代理进三态事件；plan、命令、模式、标题、notice、compaction 与未知变体保留原始更新进自定义通道与终态结果，不丢弃。与 SDK 的未知变体保持隔离，新变体出现不崩溃。期望结果：前端与 CLI 在工具姿态下看到与内置 agent 同形态的流；未知更新有迹可查。

## ACP5 宿主端口与反向请求兑现

wf-acp 定义 permission、fs、terminal、认证提示四端口；`wf-tools` 落规范适配器：权限映射 ApprovalCoordinator 与人机 handler，文件映射作用域校验加文件工具实现加检查点记录，终端映射 shell 终端会话。适配器以 primitive 参数包构造，供工具姿态、workflow 节点、直连会话三处复用。期望结果：agent 的每次写文件可回滚、每次命令受策略、每次权限有审计；作用域外路径硬拒；allow_always 不被自动选中。

## ACP6 工具姿态

内置工具定义与 handler 注册，resources 增连接管理器槽位。参数 schema 与 handler 解析同 `call_agent` 口径（未知字段拒绝）。wait 为假时经父链接派发后台执行并回句柄，与 call_agent 的后台语义对齐。期望结果：任一已配置外部 agent 立即可被 agent loop 与 LLM 节点以工具调用使用，取消宿主执行同步取消外部回合。

## ACP7 工作流 ACP 节点

新增节点类型变体、handler 与共享注册表装配；节点配置与输出变量契约定版后在前端节点面板登记。期望结果：外部 agent 作为黑盒节点进 DAG，输出可被下游变量消费，节点失败不污染上游产物。

## ACP8 直连会话姿态

`wf-api` 会话创建与回合入口支持选择外部 agent 后端，会话元数据存 agent id 与 ACP session id，load 重放折叠进会话历史，模式与 config options 可在会话中切换。期望结果：用户在 web/TUI/headless 任一表面以外部 agent 继续多轮会话，切换 agent 时按 continuation 语义显式提示而非静默替换。

## ACP9 能力快照、认证与选项

能力快照契约进 `wf-types`、经 `wf-api` 查询暴露；认证在 agent 要求时经端口触发，认证状态进快照；config options 的缺省与收藏值从配置条目读取。期望结果：界面只渲染快照声明的控件，缺失能力显式关停。

## ACP10 远程传输与 MCP-over-ACP

开 `-http` 的 client feature 走 HTTP/SSE 与 WebSocket 远程 agent，连接管理器按传输配置分发。把 wf 工具注入外部 agent 经 `agent-client-protocol-rmcp` 的 `rmcp_3` 线（本仓 rmcp 已在 3.4 同线）与原生 MCP-over-ACP；对只吃 HTTP MCP 的 agent 配 polyfill 桥。期望结果：远程 agent 与把 wf 沙箱工具加给外部 agent 都按能力宣告协商，不宣布即不挂载。

## ACP11 服务端与前端设置面

`wf-api` 增 acp 查询面（列条目、读快照、显式探测），`wf-server` 暴露端点并刷新 OpenAPI 快照与生成客户端；web 增外部 agent 设置页（条目增删改、信任声明、探测），composer 渲染模式与 config options 控件；headless/TUI 经共享层列表与选择。期望结果：无代码改动完成 agent 注册到选择的闭环，探测不启动会话。

## ACP12 版本协商演进

协议 v2 或出现足够多的 v2-only agent 时，按 Zed 形态引入：配置条目显式声明协商策略（默认 v1），开启先行时仅版本不支持与 initialize 无效两类失败回退并保留协商错误分类。期望结果：v2 切换是配置项而非代码事件。

## 验证策略

测试夹具用 SDK 的进程内传输造假 agent，另备 SDK 示例 agent 二进制做真实子进程冒烟；关键路径录制 wire 序列做回放断言（权限先行、取消回收、工具调用聚合、重放折叠）。覆盖面：协商快照各字段的关停、作用域硬拒与符号链接逃逸、检查点回滚含外部写入、权限四选项的回选规则、并发回合串行、连接挂死与重连、未知更新隔离。真实外部 agent 不进自动化测试，只作手工验收脚本。改动完成后集中编译验证一次，不逐任务全量编译。

## 明确不做

不自研 JSON-RPC；不默认开 `unstable` 聚合；不自动批准且不自动选 allow_always；不为健康探测启动会话；不从远端注册表自动下载并执行启动命令（ACP11 阶段的设置面只编辑本地条目）；MVP 不扩 `ExecutionStreamEvent` 枚举；wf 自身扮演 ACP Agent 与 Conductor 编排另行立项。

## 实施记录（修订）

状态以任务为单位核对，不再作整阶段打包表述：

| 任务 | 状态 | 说明 |
|---|---|---|
| ACP1 配置契约与加载 | 完成 | 全局加项目层合并，项目层同 id 覆盖；解析失败整文件告警跳过 |
| ACP2 连接管理与进程 | 完成 | 按实例 entry、连接锁、idle 与活跃回合守卫、进程组终止；子进程手写启动以落实 env allowlist，未用 SDK 的进程 feature |
| ACP3 会话与回合 | 完成（含本轮修正） | 同会话串行、跨会话并行、模式与配置去重下发、取消回收悬挂权限；排队等待可取消；超时与取消保留 session id |
| ACP4 事件映射 | 部分完成 | 文本、thought、工具聚合、子代理完成；用量不上报事件、只进回合结果；plan、命令、模式、标题等经自定义事件透传但无 UI 消费者，枚举扩展待定 |
| ACP5 宿主端口 | 完成（含本轮加固） | 作用域、符号链接、检查点、终端策略与沙箱、权限回选规则均已兑现；终端加 reaper 与宽限终止 |
| ACP6 工具姿态 | 完成（含本轮修正） | `wait=false` 收紧为只允许续接既有会话并回传 session id；原始线缆更新不再回传给 LLM 工具结果 |
| ACP7 工作流节点 | 部分完成 | 后端节点、长时登记、错误分类完成；前端节点类型已登记，专用配置面板未做 |
| ACP8 直连会话 | 部分完成（降级定位） | 当前是无会话存储的一次性直连 prompt 端点，不是 conversation 后端；审批 Ask 在该面 fail-closed，回合强制有界 |
| ACP9 快照、认证与选项 | 部分完成 | 快照契约、收藏值分层应用、会话 live 状态合并完成；认证状态与流程、完整 composer 控件未做 |
| ACP10 远程与 MCP 注入 | 部分完成 | HTTP 远程传输与声明式 stdio/http MCP（仅新建与 load 会话）完成；原生 MCP-over-ACP 桥与 polyfill 未启用，`mcp_acp` 恒 false |
| ACP11 设置面 | 部分完成 | 列表（已脱敏）、显式探测、直连回合、前端设置分区完成；条目增删改、热重载、类型化 OpenAPI 未做 |
| ACP12 v2 协商 | 未做 | 仅配置字段与显式拒绝；v2 类型未抽象，前置条件见剩余阶段 |

本轮修正分三个阶段完成：

- 阶段一（终态与安全面）：`Timeout`/`Cancelled` 携带 session id，工具与工作流失败信息回带可续接句柄；agent 列表端点脱敏 env 与 headers；直连面取消无人应答的交互审批挂起并给出默认回合上限。
- 阶段二（会话与宿主加固）：回合排队等待响应取消；模式、配置选项、标题的 agent 侧更新合并进会话状态并进回合结果；终端 reaper 记录退出、deadline 后台强制、SIGTERM 宽限后 SIGKILL、退出后不再按 pid 信号、agent 环境覆盖过滤加载器变量与 PATH；shell 与沙箱改由统一接线构造，缺失时拒绝终端而非默认放行；MCP 声明解析抽为工具层单实现，未知命名与既有会话跳过进能力缺口；收藏值在默认层之上、显式选择之下生效。
- 阶段三（前端补齐）：`ACP_AGENT` 登记进前端节点类型；设置面直连改为同会话连续发送并可在首回合后切换模式与配置选项（仅设置面验证闭环，不等于完整 composer）。

剩余阶段（按前置条件排序，未启动）：

1. 真正的直连会话后端：接入 conversation 事件流、取消通道、会话元数据与重放折叠，替换降级端点定位；TUI 与 headless 接面同属此阶段。
2. 认证与控件：认证状态进快照、认证端点与界面动作、elicitation 到 followup 的映射；完整 composer 的模式与选项控件。
3. 后台回合的状态查询与结果回取工具，补齐 `wait=false` 闭环。
4. 原生 MCP-over-ACP 桥（含桥上工具的审批、作用域、检查点策略设计）与 polyfill；远程传输按本地或远程来源收紧能力宣告。
5. 设置面条目编辑与热重载、类型化响应 DTO 与生成客户端；前端当前手写类型经原始请求助手调用。
6. v2 协商：先把线缆更新与协商类型中立化，再开 v2 先行与两类失败回退。
7. 自定义事件的真实消费者落地后，再决定是否扩正式事件枚举。
8. 单发工具路径的执行上下文改为必传，替换裸上下文加 fail-closed 兜底。

验证（本轮实际执行）：前端本地执行 `npm run check`（svelte-check 0 错误）、`lint:ui` 与 `lint:i18n`（均通过）、`node-kind` 与 `display-model` 定向 vitest（80 项通过）。Rust 按 devs 同步与远程编译指南同步到服务器执行：`check.sh` 全仓 `cargo check --locked` 通过（仅 1 个与本次无关的既有 tui-render dead_code 警告）；远程 `cargo test` 覆盖 wf-acp、wf-tools、wf-server 的 acp 相关测试（含新增的超时保留 session、既有会话 MCP 缺口、排队取消、终端 reaper 与环境过滤、列表脱敏）全部通过，wf-acp 全量单元测试 9 项通过。

后续进展：上列剩余阶段 1–8 已整理为任务清单 `docs/plan/acp-remaining-tasks.md` 并按安全收益顺序实施（R1–R11 完成，R12–R15 设计完成按触发条件延后），状态与验证记录见该清单文首。
