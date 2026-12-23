# wf-agent 通过 ACP 集成外部 AI Agent 的设计分析

> 分析对象
> - **wf-agent**：`github.com/kkkqkx123/wf-agent`（Rust 模块化 Agent 框架，main 分支，depth=1，位于 `/tmp/wf-agent`）
> - **rust-sdk**：`github.com/agentclientprotocol/rust-sdk`（ACP 官方 Rust SDK，main 分支，depth=1，位于 `/tmp/rust-sdk`）
>
> 规范依据：两仓库 `AGENTS.md`（wf-agent 禁止中文进入代码；禁止 `mod.rs`；禁 `unwrap`（测试用 `expect`）；最小化 `dyn`；严格分层 DAG；内部 crate 不带 `wf-` 前缀，仅 facade 带；文档用中文。rust-sdk 用 Conventional Commits、`just test`）。
>
> 结论先行：**wf-agent 目前没有任何 ACP 相关代码**（`grep agent-client-protocol|AcpAgent|acp_client` 为空）。要以 ACP 形式集成外部 AI agent，wf-agent 应新增一个 infra 层的 **ACP 客户端接入层**（封装 rust-sdk），把外部 ACP agent 作为「工具 / 执行后端 / 工作流节点」三种姿势之一接入到现有执行、审批、检查点、事件体系。**rust-sdk 完全能提供 ACP Client 端所需能力**——它本身就是「构建与 ACP agent 通信的客户端（如自建 Claude Code 界面）」而设计的官方 SDK。

---

## 一、先厘清「以 ACP 集成」的两个角色方向

ACP（Agent Client Protocol）是「客户端（IDE/CLI/应用）↔ 智能体（agent）」之间的协议。要让 wf-agent「集成其他 AI agent 应用」，核心是让 **wf-agent 扮演 ACP Client**，去连接并驱动外部 ACP agent（Claude Code、Gemini CLI、各类 codex/cursor ACP 适配器等）。同时存在反向能力（让 wf-agent 自身扮演 ACP Agent 对外），二者可由同一 SDK 的 role 系统覆盖，但优先级如下：

| 方向 | wf-agent 的角色 | 用途 | 优先级 |
|---|---|---|---|
| **A. 作为 ACP Client** | Client | 驱动外部 ACP agent，把它们的推理+工具能力纳入 wf 的工作流/agent loop | ★ 主方向（用户诉求） |
| B. 作为 ACP Agent | Agent | 把 wf 自己的 agent loop 暴露给 IDE（VS Code 已用自带扩展）等 ACP 客户端 | 次要/可选 |
| C. 作为 Proxy/Conductor | Proxy/Conductor | 在 client 与 agent 之间插桩、串联多 agent、注入工具 | 进阶 |

> rust-sdk 的 `Client` / `Agent` / `Proxy` / `Conductor` 四角色 + 版本化连接，一套 SDK 即可支撑 A、B、C 三个方向，无需求助多套协议实现。

---

## 二、wf-agent 现有架构与「天然接入点」

wf-agent 是「图工作流（`wf-workflow`）+ 自主 agent loop（`wf-agent`）」双引擎框架，严格分层 DAG：`foundation → infra → engine → app/cli/tui`。与「接入外部 agent」最相关的现有构件：

| 现有构件 | 位置 | 与 ACP 集成的关系 |
|---|---|---|
| **`AgentLoopExecutor`** | `crates/engine/wf-agent/src/executor.rs` | agent loop 入口，持有 `LlmGateway`、`ToolRegistry`、`AgentLoopRegistry`、`EventBus`、`InternalSignalBus`、hooks。外部 agent 可作为工具/子代理被其调度。 |
| **`ToolRegistry` + 工具执行/审批** | `crates/engine/wf-tools/`（`approval/`、`executor/`、`registry.rs`、`process_runner.rs`） | 外部 ACP agent 最轻量接入方式是注册为一个「工具」；审批走 `ToolApprovalHandler`。 |
| **`ToolApprovalHandler` / policy-first** | `crates/engine/wf-execution-shared/src/approval.rs` | ACP 的 `session/request_permission` 天然映射到这里（Ask → handler，deny 终结）。 |
| **MCP 客户端范例 `rmcp_client.rs`** | `crates/engine/wf-tools/src/mcp/rmcp_client.rs` | **现成的「用官方 SDK 驱动外部子进程协议」工程范式**：建 transport（stdio 子进程 / streamable-http）、握手、能力调用、通知转发。ACP client 可照此实现。 |
| **事件/流** | `crates/foundation/wf-types/src/events/`（`ExecutionStreamEvent`） | ACP `session/update` 通知 → 映射为 wf 执行流事件，经 `EventBus`→`wf-server`（SSE/WS）直达前端。 |
| **中断/信号** | `wf_core::internal_signal::InternalSignalBus`、`wf-execution-shared/interruption` | wf 的 stop/pause/resume → ACP `session/cancel`/`$/cancel_request`。 |
| **共享执行设施** | `crates/engine/wf-execution-shared/`（`conversation_session`、`interaction`、`fork`、`compaction`、`single_shot`、`token_tracker`） | ACP 会话 ↔ wf conversation session；fork/load/compaction 映射。 |
| **沙箱/VFS/PTY** | `wf-sandbox`（overlay VFS、seccomp）、`wf-shell`（portable-pty） | 响应 ACP client 侧的 `fs/*` 与 `terminal/*` 请求，把外部 agent 的文件/命令纳入 wf 沙箱与审计。 |
| **检查点/Layertwine** | `wf-checkpoint`（`checkpoint-file` 文件历史、Git 对象） | 外部 agent 的编辑经 wf VFS 写入被追踪，纳入可回滚历史。 |
| **应用装配** | `crates/app/wf-api`（`ApiContext`）、`wf-runtime`（bootstrap）、`wf-server`（axum HTTP/SSE/WS） | 新 ACP 层的实例注册、连接管理、配置、对外暴露。 |

> 关键判断：wf-agent 已有完整的「工具/审批/事件/沙箱/检查点/MCP 客户端」基础设施，**ACP 集成不需要重造这些**，只需新增「ACP 客户端 + 协议↔框架类型映射」这一薄层，然后复用上述设施。

---

## 三、总体设计方案

### 3.1 新增 crate（遵循分层与命名规范）

按 wf-agent 的 facade 命名习惯（内部 crate 无 `wf-` 前缀，仅 facade 带，见 `infra/rag/`、`infra/checkpoint/`）：

```
crates/infra/wf-acp/            # facade（带 wf- 前缀），对上层暴露稳定 API
crates/infra/wf-acp/
  ├── acp-protocol/             # 内部：rust-sdk 封装 + schema↔wf-types 映射（无 wf- 前缀）
  └── acp-session/              # 内部：连接/会话/进程生命周期管理
```

- **层级**：`infra`（与 `wf-llm`、`wf-plugin` 同级）。只依赖 foundation + infra + `agent-client-protocol*` 系列 crate，**不依赖 engine**，从而保持严格 DAG。
- **engine 层集成**：`wf-tools` 增加一个内置工具类型（`acp_agent` 工具）或在 `wf-agent` 增加一个 `AcpAgentExecutor`，通过 `wf-acp` facade 使用（engine → infra 合法）。
- **app 层装配**：`wf-api` 在 `ApiContext` 注册 ACP 连接管理器/实例注册表；`wf-runtime` bootstrap 读配置、拉起连接；`wf-server` 复用既有 SSE/WS 推送事件。

> 依赖引入（rust-sdk 建议）：`agent-client-protocol`（核心，需启用 `process` + `stdio` feature）、按需 `agent-client-protocol-http`（远程 agent）、`agent-client-protocol-rmcp`（注入 MCP）。版本线：稳定用协议 **v1**（`Client.v1()`），v2 仍 Preview，生产不建议依赖 `unstable_*`。

### 3.2 三种融合姿势（由轻到重，可分阶段落地）

**姿势 1：把外部 ACP agent 注册为一个 Tool（最快落地）**

- 在 `wf-tools` 增加 `acp_agent` 工具：参数为 `{ agent: <配置id>, prompt, cwd, ... }`，执行时通过 `wf-acp` 连接对应 ACP agent，跑一轮 `session/prompt`，把流式 `session/update` 折叠为工具输出文本 + 结构化事件。
- 优点：**零侵入**现有 agent loop / workflow——外部 agent 立刻成为 wf 的一个「能力」，可被 LLM 在自主 loop 中调用，也可被 workflow 的 LLM/CUSTOM 节点调用。
- 适合：把「Claude Code 式外部 agent」当作「超级工具」使用。

**姿势 2：作为独立执行后端 / 子代理（`AcpAgentExecutor`）**

- 与 `LlmGateway` 平级的「执行原语」：一个 ACP agent 跑一个完整会话循环，作为 wf 的 **subagent**。复用 `wg-agent/src/subagent.rs` 的 `ParentLink` 生命周期上报（start/finish 事件归属到派发的工具调用），支持并发/后台（`spawn_agent_loop` 风格）。
- 适合：多 agent 协作、把重活委托给外部 agent 并行执行。

**姿势 3：作为 Workflow 节点/后端（在 DAG 里嵌入黑盒 agent）**

- workflow 的 `CUSTOM`/`LLM` 节点增加 `backend` 选择：`llm`（现状）或 `acp(agent=claude-code)`。确定性 DAG 负责可审计编排，外部 agent 负责开放式推理。
- 适合：把「确定性流程 + 外部智能体」编排成可复现的管道。

**进阶（Proxy/Conductor）**：用 rust-sdk 的 `Conductor`/`Proxy` 让 wf 位于 client 与多个 agent 之间——实现「agent 链式交接」；或用 MCP-over-ACP 把 wf 自己的沙箱工具注入外部 agent（见 5.3）。

---

## 四、核心桥接设计（外部 ACP agent ↔ wf 框架）

一次完整交互的数据流：

```
wf 侧调度（Tool / Executor / Workflow Node）
        │  (1) 发起
        ▼
   wf-acp::AcpClient  ── rust-sdk Client.v1() ──►  initialize（能力协商）
        │                                          session/new  → sessionId
        │                                          session/prompt（用户输入）
        │   (2) 反向请求（wf 作为 Client 必须应答）
        │◄── session/request_permission ──► 映射到 wf ToolApprovalHandler（policy-first）
        │◄── fs/read_text_file, fs/write_text_file ──► 走 wf-sandbox overlay VFS + 检查点
        │◄── terminal/create|output|wait|kill ──► 走 wf-shell/pty + 沙箱策略
        │
        │   (3) 通知流（agent → wf）
        │◄── session/update: AgentMessageChunk / ToolCall(Update) / Plan / UsageUpdate
        │        │  映射为 wf_types::events::ExecutionStreamEvent
        │        ▼  EventBus → wf-server(SSE/WS) → 前端（SvelteKit/VS Code）
        │
        ▼   (4) 终止：session/prompt 返回 stopReason；或 wf 发起 session/cancel
```

### 4.1 连接与传输

- **进程型 agent（最常见）**：`AcpAgent::from_args([cmd, ...])` + `Stdio` 适配器（rust-sdk `process` + `stdio` feature）。子进程生命周期用 wf 的 `process_runner`/tokio `Command` 管理（杀进程组、超时、回收），与 `rmcp_client.rs` 对 MCP 子进程的处理方式一致。
- **远程 agent**：`agent-client-protocol-http`（HTTP/SSE、WebSocket）。
- **进程内/嵌入**：rust-sdk 的 `Channel`/`Lines`/`ByteStreams`（同进程、非同 OS 进程的嵌入）。

### 4.2 会话与生命周期映射

| ACP | wf 对应 |
|---|---|
| `session/new` → `sessionId` | 新的 `conversation_session` |
| `session/prompt`（一次用户回合） | 一次执行单元（tool call / loop iteration） |
| `session/update`（增量通知流） | `ExecutionStreamEvent` 增量事件 |
| `session/load` | 恢复历史会话（wf 持久化 + agent 侧 session 恢复） |
| `session/cancel`、`$/cancel_request` | `InternalSignalBus` 的 stop/interrupt |
| `session/fork`（v2/unstable） | wf `execution-shared/fork`、conversation 树分叉 |

### 4.3 反向请求（wf 作为 Client 的职责——这是「集成质量」的关键）

> ACP 是**双向**协议。外部 agent 会把「要权限、要读写文件、要开终端」这些请求发回给 Client。wf-agent 必须实现这些 handler，且**用 wf 自己的安全设施来兑现**，否则外部 agent 会绕开 wf 的沙箱与检查点。

1. **权限/审批 `session/request_permission`** → `wf-execution-shared/src/approval.rs` 的 `ToolApprovalHandler`：
   - 先经 `ToolApprovalOptions`（policy-first）判定；`Ask` 才进入人机交互（`wf-types::interaction::tool_approval`），`deny` 终结且不回退。
   - 把 ACP 的 `PermissionOption`（allow_once / allow_always / reject_once / reject_always）映射为 wf 审批结果。
2. **文件读写 `fs/read_text_file`、`fs/write_text_file`** → `wf-sandbox` 的 overlay VFS + 路径策略；**写操作挂到 `wf-checkpoint` 的 Layertwine 文件历史**，实现对外部 agent 编辑的追踪、审计与可回滚。
3. **终端 `terminal/*`** → `wf-shell`/`portable-pty` 执行，套 sandbox 策略（seccomp BPF、rlimits）并产出审计事件。
4. **认证/配置**若 agent 需要，走 wf-config + secret 管理。

### 4.4 事件与 UI

- `session/update` 的各 variant 映射到 `ExecutionStreamEvent`：助手文本增量、工具调用开始/更新/完成、计划更新、用量。统一经 `EventBus`，由 `wf-server` 的 SSE/WebSocket 推送，前端（`apps/web-app`）与 VS Code 扩展即可像看本地 agent 一样看外部 agent。

### 4.5 MCP 与 ACP 的协同

- 外部 agent 若需要 MCP 工具：用 rust-sdk 的 `mcp_server` 模块 + `agent-client-protocol-rmcp`（`McpServer::builder()` / `McpServer::from_rmcp()`）把 MCP server 挂到会话；`unstable_mcp_over_acp` 提供原生 MCP-over-ACP。对只支持 HTTP MCP 的 agent，用 `agent-client-protocol-polyfill` 做兼容。
- 反向增强：把 **wf 自己的沙箱工具**通过 MCP-over-ACP 注入外部 agent（`with_mcp_server`），让外部 agent 也跑在 wf 的可控工具集上。

---

## 五、rust-sdk 能力评估：能提供什么 / 还需自建什么

### 5.1 直接可用（rust-sdk 已提供）

| 需求 | rust-sdk 提供 | 所在 crate |
|---|---|---|
| ACP **Client 角色** + 版本化连接 | `Client.v1()` / `Client.v2()`、`ConnectionTo`、`Builder`、`Responder` | `agent-client-protocol` |
| 会话与多轮对话 | `v1::SessionBuilder` / `ActiveSession`、`send_request`、会话更新流 | `agent-client-protocol`（`session`/`v1`） |
| 接收反向请求/通知 | `on_receive_request` / `on_receive_notification` / `on_receive_dispatch` | `agent-client-protocol`（`concepts/callbacks`） |
| **子进程 + stdio 传输** | `AcpAgent`（进程启动）、`Stdio` 适配器 | `agent-client-protocol`（`process`/`stdio` feature） |
| HTTP/SSE、WebSocket 传输 | 客户端与服务端 | `agent-client-protocol-http` |
| 内存内传输 | `Channel` / `Lines` / `ByteStreams` | `agent-client-protocol` |
| 协议类型与 schema | 稳定 v1 + 预览 v2 的完整消息类型、derive 宏 | `agent-client-protocol`(+`-derive`)、`agent-client-protocol-schema` |
| MCP 挂载/桥接 | `mcp_server`、`McpServer::builder/from_rmcp`、MCP-over-ACP | `agent-client-protocol`、`agent-client-protocol-rmcp`、`-polyfill` |
| 代理链/多 agent 串联 | Conductor/Proxy 编排 | `agent-client-protocol-conductor` |
| 取消/排序/错误语义 | `$/cancel_request`、dispatch loop 顺序保证、`Error` 映射 | `agent-client-protocol`（`concepts`） |
| 调试与验证 | 交互式序列图查看器、测试夹具、示例 client（yopo）、cookbook | `-trace-viewer`、`-test`、`yopo`、`-cookbook` |
| 可移植性 | 核心可编译到 wasm（无原生 I/O 依赖） | 各 crate feature 控制 |

### 5.2 结论：**可以**

rust-sdk 是**官方**维护、专为「构建 ACP client / agent / proxy」设计的 SDK，`Client.v1()` + `AcpAgent` + `Stdio` + `on_receive_request` 的组合，**足以支撑 wf-agent 作为 ACP Client 连接任何标准 ACP agent**，并覆盖权限、文件、终端、会话、取消、MCP 的全生命周期。质量与维护性优于自研 JSON-RPC（正如 wf 已把 MCP 从手写切换为官方 `rmcp` crate 一样，ACP 也应复用官方 SDK 而非自研）。

### 5.3 需 wf 侧自建的薄层（SDK 只给「接口」，业务落地在 wf）

1. **schema ↔ wf_types 映射层**：把 ACP 的 `session/update`、`ToolCall`、`Plan`、`Usage`、`PermissionOption` 映射为 `wf_types` 的事件/交互类型。
2. **反向请求的兑现实现**：`fs/*` 接 wf-sandbox/VFS、`terminal/*` 接 wf-shell/pty、`request_permission` 接 wf approval 策略——这是 wf 安全边界的落点。
3. **进程/多实例/凭据管理**：复用 `process_runner` + `wf-config`，实现 agent 定义、实例注册、健康检查、重连。
4. **检查点集成**：把外部 agent 的写操作纳入 Layertwine 文件历史与可回滚。
5. **能力快照与降级**：解析 ACP `agentCapabilities`（loadSession、promptCapabilities、mcpCapabilities、sessionCapabilities…），缺失能力优雅降级（对齐 wf policy-first / fail-closed 风格）。
6. **配置 schema、UI、审计、指标**：`configs/` 增加 ACP agent 定义；`wf-metrics` 记录连接/回合/工具/审批指标。

### 5.4 版本与风险提示

- **协议版本**：生产用稳定 **v1**；`v2` 仍在 `unstable_protocol_v2` 预览，勿在生产依赖。
- **API 稳定性**：rust-sdk 稳定 API 走 semver；`unstable_*` feature 可能小版本变动。锁定 `agent-client-protocol` 与 `agent-client-protocol-schema` 的精确版本（后者是 `=` 精确 pin）。
- **edition/工具链**：rust-sdk 用 edition 2024、rust ≥ 1.88；需核对 wf-agent `rust-toolchain.toml` 的版本（若低于则需升级工具链）。

---

## 六、分层落位与 DAG 合规检查

```
          ┌───────────────────────────────────────────┐
  app     │ wf-api / wf-runtime / wf-server             │  装配 & 对外(SSE/WS)
          └───────────────▲───────────────────────────┘
                          │ 使用 facade
  engine  ┌───────────────┴───────────────┐
          │ wf-tools(acp_agent 工具)       │
          │ wf-agent(AcpAgentExecutor/子代理)│
          │ wf-workflow(acp backend 节点)   │
          └───────────────▲───────────────┘
                          │ 依赖 facade
  infra   ┌───────────────┴───────────────┐      ┌──────────────┐
          │ wf-acp (facade: 连接/会话/映射)│─────►│ rust-sdk 系列 │
          │  ├─ acp-protocol (内部)        │      │ acp / http   │
          │  └─ acp-session  (内部)        │      │ rmcp / ...   │
          └───────────────▲───────────────┘      └──────────────┘
                          │
  foundation  wf-types / wf-common / wf-core (事件、类型、交互契约)
```

- `wf-acp` 属 infra，仅依赖 foundation + rust-sdk，**不反向依赖 engine**：DAG 无环。
- 内部 crate（`acp-protocol`/`acp-session`）不带 `wf-` 前缀，仅 facade `wf-acp` 带 —— 对齐 AGENTS.md 与 `rag/`、`checkpoint/` 先例。
- engine 层经 facade 使用，app 层装配；不引入 `mod.rs`、不自研 JSON-RPC（用 rust-sdk）、代码内全英文（注释/日志/错误），不复用文档结构标识符。

---

## 七、分阶段落地路线

1. **阶段一（最小可用，验证价值）**
   - 建 `wf-acp` crate；`Client.v1()` + `AcpAgent`(stdio) 连接外部 agent；
   - `initialize` → `session/new` → `session/prompt` → `session/update` 映射为 `ExecutionStreamEvent`；
   - 实现 `session/request_permission`→`ToolApprovalHandler`、`fs/*`→sandbox/VFS、`terminal/*`→pty；
   - 暴露 `acp_agent` 工具（姿势 1），用 `rmcp_client.rs` 作为工程范式。
2. **阶段二（深度融合）**
   - 能力协商与降级、usage/plan 映射、`session/load`/`session/fork`、多实例与凭据、检查点/Layertwine 集成、`AcpAgentExecutor` 子代理（姿势 2）、workflow 节点 backend（姿势 3）。
3. **阶段三（生态与编排）**
   - HTTP/WS 远程 agent、MCP-over-ACP 注入 wf 工具、Conductor 多 agent 串联、把 wf 自身作为 ACP Agent 对外（方向 B）、接入 trace-viewer 调试。

---

## 八、关键文件索引

**wf-agent（接入点）**
- agent loop 执行器：`crates/engine/wf-agent/src/executor.rs`
- 子代理生命周期：`crates/engine/wf-agent/src/subagent.rs`
- 工具注册/执行：`crates/engine/wf-tools/src/{registry.rs, executor/, process_runner.rs}`
- MCP 客户端范式（重点参考）：`crates/engine/wf-tools/src/mcp/rmcp_client.rs`
- 审批契约：`crates/engine/wf-execution-shared/src/approval.rs`
- 共享执行/会话/交互：`crates/engine/wf-execution-shared/src/{conversation_session, interaction.rs, interruption, fork.rs}`
- 事件类型：`crates/foundation/wf-types/src/events/`
- 应用装配：`crates/app/wf-api/src/{lib.rs, infra/context.rs, agent.rs}`、`crates/app/wf-runtime/`
- HTTP/SSE/WS：`crates/app/wf-server/`

**rust-sdk（能力来源）**
- 核心角色/连接/会话/传输：`src/agent-client-protocol/`（`lib.rs`、`v1.rs`、`session/`、`stdio.rs`、`acp_agent.rs`、`concepts/`）
- HTTP/WS 传输：`src/agent-client-protocol-http/`
- MCP 集成：`src/agent-client-protocol-rmcp/`、`src/agent-client-protocol-polyfill/`
- 代理链编排：`src/agent-client-protocol-conductor/`
- 设计文档：`md/design.md`、`md/transport-architecture.md`、`md/protocol.md`、`md/mcp-over-acp.md`
- 示例/测试：`src/yopo/`、`src/agent-client-protocol-cookbook/`、`src/agent-client-protocol-test/`

---

## 九、一句话总结

wf-agent 以 ACP 集成外部 AI agent 的正确姿势是「**wf-agent 作为 ACP Client，新增 infra 层 `wf-acp` 薄封装 rust-sdk，把外部 agent 以 工具/执行后端/工作流节点 三姿势接入，复用 wf 既有的工具-审批-沙箱-检查点-事件设施**」；而 **rust-sdk 作为官方 SDK，提供了 Client 角色、版本化连接、stdio/http 传输、会话、双向请求回调、取消、MCP、代理链等全套能力，完全够用**——wf 侧只需自建「schema↔wf_types 映射」与「用 wf 沙箱/VFS/PTY/审批兑现反向请求」这两层业务逻辑，即可干净落地并保持分层 DAG 与安全边界。
