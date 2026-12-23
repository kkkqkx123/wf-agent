# T3 Code 架构设计与多 AI Agent 集成分析

> 分析对象：`atomgit.com/2301_79774860/t3code`（main 分支，depth=1 克隆）
> 定位：T3 Code —— 开源编码智能体（coding agents）控制平面（control plane）

---

## 一、项目概述

T3 Code 是一个「把本机上的各种 coding agent 跑起来，并给它们一个统一、极速的界面」的开源产品。它不转售 token，而是**驱动用户已经登录的 agent**（Claude Code、Codex、Cursor/Grok Build、OpenCode、Antigravity、Kiro、Pi、Muse Code、fx，以及任意符合 ACP 协议的 agent），并支持**在同一个会话里中途切换模型、让一个 agent 把任务交接给另一个 agent**。

其核心产品特性（来自 README 与 AGENTS.md）直接决定了架构取向：

- **Open**：MIT 源码，可自建/分叉。
- **Performance**：把性能当特性，掉帧视为 bug（因此有严格的 websocket 传输预算、GPU 动画约束）。
- **Remote ready**：一个 server，桌面/网页/手机看到同一组会话，支持局域网、Tailscale、T3 Connect 隧道。
- **Multi-surface**：Web、Desktop（Electron）、Mobile（React Native）三大客户端表面。
- **Git 内建**：每个会话可用独立 worktree，一键 diff / commit / push / PR。

技术底座：**TypeScript + Effect（effect 生态）**，`pnpm` workspace 巨型 monorepo，Node 26。

---

## 二、仓库整体结构（Monorepo 分层）

```
t3code/
├── apps/            # 可运行的“表面/进程”
│   ├── server/      # 核心：WebSocket 服务 + 事件溯源编排 + provider 进程管理
│   ├── web/         # React/Vite 网页客户端
│   ├── desktop/     # Electron 桌面端（内嵌 server runner，可作主机）
│   ├── mobile/      # React Native 移动端（iOS/Android）
│   ├── mobile-nitro/# 下一代移动端 UI（Nitro）
│   ├── marketing/   # 官网
│   └── docs/
├── packages/        # 可复用库（无独立进程）
│   ├── contracts/        # Effect/Schema 定义的“线上契约”（wire contract），客户端/server 共享
│   ├── shared/           # 通用运行时工具（子路径导出，无 barrel）
│   ├── client-runtime/   # web/desktop/mobile 共享的连接与领域状态
│   ├── provider-core/    # ★ Provider 适配器核心抽象（ProviderAdapter/ProviderDriver/ProviderHost…）
│   ├── provider-<name>/  # ★ 各 agent 的适配器实现（cursor/kiro/opencode/pi/muse/fx…）
│   ├── provider-acp/     # ★ 通用 ACP 适配器（第一方 ACP flavor 的底座）
│   ├── provider-acp-registry/ # ★ 通用 ACP 注册表（接入任意 ACP agent）
│   ├── effect-acp/       # ★ ACP 协议（Agent Client Protocol）的 Effect 实现库
│   ├── effect-codex-app-server/ # Codex App Server 协议封装
│   ├── source-control-*/ # GitHub/GitLab/Bitbucket/Azure DevOps/Forgejo 等
│   ├── issue-tracker-*/  # Jira/Linear
│   ├── secret-provider-*/# 1Password 等密钥源
│   ├── ssh/ tailscale/ terminal-ghostty/ audio-cpp/
│   └── provider-testing/ provider-testing 等（测试夹具）
├── native/          # Rust/C++ 原生模块（apple-speech、resource-monitor、libghostty-vt…）
├── infra/           # relay（T3 Connect 中继）、state-key、task-cache
├── evals/           # 评估“模型面向文本”（agent 指令、MCP 工具描述、标题生成）的行为
└── docs/            # internals（架构决策）/ operations（运维）/ user（用户手册）
```

设计约定（AGENTS.md「Where code lives」）：
- **执行永远发生在“拥有该 workspace 的环境”里**：web/desktop/mobile 只通过鉴权 RPC 控制，不能用自己的文件系统/凭据替代服务器环境。
- 非渲染逻辑统一放 `packages/client-runtime`，禁止在某个 app 里复制。
- 线上协议变更必须落在 `packages/contracts`。

---

## 三、核心架构模式

### 1. 所有权边界（Ownership boundaries）

`docs/internals/01_architecture.md` 定义了四层边界：

| 边界 | 归属 | 职责 |
|---|---|---|
| **Server**（`apps/server`） | 环境 | provider 进程、终端、Git、checkpoint、持久状态、项目文件 |
| **Client runtime**（`packages/client-runtime`） | 客户端 | 跨 web/desktop/mobile 共享的连接管理与领域状态 |
| **Contracts**（`packages/contracts`） | 契约 | 独立版本化客户端与 server 之间的类型化线上边界；订阅只下发客户端需要的状态 |
| **Providers**（`packages/provider-*`） | 适配器 | 各 agent 的协议与怪癖隐藏在适配器后；编排与客户端**只读能力（capabilities），不认 provider 名字** |

### 2. 事件溯源式编排（Durable intent & side effects）

这是 server 的心脏，位于 `apps/server/src/orchestration-v2/`：

- **Orchestrator**（`Orchestrator.ts`）：串行化命令、决定事件，**不做任何 I/O**（纯决策）。
- **EventSink**（`EventSink.ts`）：在**一个数据库事务**里提交事件、持久化投影、命令回执与 outbox 副作用，然后通知订阅者。
- **EffectWorker**（`EffectWorker.ts`）：在提交**之后**执行副作用（provider 调用、checkpoint、PR 同步等），结果再作为命令回流。

关键语义：**命令 ACK 只代表“意图已提交”，不代表 provider 工作已完成**。副作用按“种类分道（lanes）”并行，避免一个卡住的 provider 调用阻塞 Stop/清理，但同一线程的副作用仍按序执行。事件日志只保留有界重放窗口，投影不能从日志完全重建。

### 3. 轮次完成与检查点（Turn completion & checkpoints）

- provider 的“轮次结束”与“后续收尾（checkpoint/diff/PR 同步）”是两个里程碑。
- checkpoint 用**隐藏 Git ref** 保存工作区快照，不向用户分支加提交。
- 回滚 checkpoint 必须与 provider 会话回滚协调：provider 无法回滚自己的对话时，**在动文件系统之前拒绝**。

### 4. 连接与远程

- `packages/client-runtime` + `apps/server/src/peer`、`remote`、`relay`、`tunnel` 支撑：本地、远程/中继、隧道三种连接模式，多设备、多环境。
- desktop 内嵌 server 可当“主机”；Electron 主进程启动路径**绝不加载原生模块**（避免崩溃/卡顿），有风险的能力放独立子进程/worker。

---

## 四、请求/数据流（端到端）

```mermaid
flowchart LR
  subgraph Clients[客户端表面]
    W[web] ; D[desktop/Electron] ; M[mobile/RN]
  end
  CR[client-runtime<br/>连接管理+领域状态]
  CT[contracts<br/>Effect/Schema 线上契约]
  subgraph Server[apps/server]
    WS[WebSocket / RPC 传输层]
    ORCH[Orchestrator<br/>纯决策]
    SINK[EventSink<br/>事务提交+outbox]
    WORKER[EffectWorker<br/>执行副作用]
    PAR[ProviderAdapterRegistry]
    SESS[ProviderSessionManager]
    HOST[ProviderHost<br/>host 能力]
  end
  subgraph Adapters[provider-* 适配器]
    N1[原生 adapter<br/>Codex/Claude/Cursor…]
    ACP[ACP adapter<br/>provider-acp / acp-registry]
  end
  CLI1[本机 agent CLI 进程<br/>claude / codex / …]

  W & D & M --> CR --> CT --> WS
  WS --> ORCH --> SINK --> WORKER --> PAR
  PAR --> SESS --> {N1, ACP}
  N1 -- 子进程/协议 --> CLI1
  ACP -- stdio JSON-RPC(ACP) --> CLI1
  CLI1 -. 事件 .-> SESS --> WORKER
  WORKER -. 投影/事件 .-> WS --> CR --> Clients
```

一句话：**客户端通过鉴权 RPC → Orchestrator 决策事件 → EventSink 事务提交 → EffectWorker 调 provider 适配器 → 适配器驱动本机 agent 进程 → 事件回流投影 → 广播回客户端**。

---

## 五、多 AI Agent 集成分析（核心）

T3 Code 集成“多个 AI agent 应用”的核心不在业务代码里堆分支，而在于**一套严格的适配器抽象 + 两类接入形态 + 按实例路由**。

### 5.1 设计原则（来自 `docs/internals/03_providers.md`）

1. **App ID 为主，provider ID 为引用**：不允许全局匹配原生 provider ID，必须带 provider/session/thread 作用域。
2. **按 provider 实例路由，而非按 driver 种类**：会话状态、目录、凭据属于**实例**，同一 driver 的两个账号不能共享可变状态；剥离实例未配置的环境凭据。
3. **非第一方 agent 严格遵循 ACP 规范**：通用 ACP 适配器里**不**加 agent-id 判断、厂商扩展或驱动特例；上游若有非标行为，通过“能力（capability）”让编排优雅降级，而非特判。
4. **能力诚实声明**：provider 不支持 fork/rollback/steering/subagent 就关掉对应能力，让编排干净降级；**绝不伪造缺失的权限模式**（例如不能靠自动应答审批来“假装”某个模式）。
5. **包边界**：`packages/provider-<name>`；server 只 import `@t3tools/provider-core/server/*`、contracts、shared；宿主能力通过 `ProviderHost` 而非直接依赖 `apps/server`；`./client` 定义必须浏览器与 React Native 安全。

### 5.2 两类集成形态

| 形态 | 适用 | 实现位置 | 协议 |
|---|---|---|---|
| **第一方原生适配器** | 需要 ACP 规范之外行为的自有 driver（Codex、Claude Code、Cursor、OpenCode、Antigravity、Kiro、Pi、Muse、fx） | `apps/server/src/provider/Drivers/*` 与 `packages/provider-<name>` | 各 CLI 原生协议（如 Codex App Server、JSON-RPC 等） |
| **通用 ACP 适配器** | 任意符合 **ACP（Agent Client Protocol）** 的 agent，无需逐个适配 | `packages/provider-acp`（底座）+ `packages/provider-acp-registry`（注册表） | 标准 ACP（stdio JSON-RPC） |

> 通用 ACP 集成明确**排除**：per-agent 分支、私有厂商 RPC/HTTP、读取厂商 CLI 凭据/历史。若上游 agent 违反 ACP 规范，应让作者提 issue，而不是在共享适配器里打补丁。专属 driver 需维护者显式决定“认领”。

### 5.3 核心抽象（契约层级）

**① `ProviderAdapter`（`packages/provider-core/src/server/ProviderAdapter.ts`）—— 适配器边界总接口**

一个 `ProviderAdapter` 是一个 Effect Service，包含：

- `getCapabilities()`：声明能力（fork/rollback/steer/subagent/plan 等），编排据此降级。
- `openSession()`：打开一个 provider 会话，返回 `ProviderAdapterSessionRuntime`。
- `planSelectionTransition()`：模型/选项切换的迁移计划。
- `instanceId` / `driver`：实例标识与驱动种类。

`ProviderAdapterSessionRuntime` 才是真正干活的接口集（注释详尽，体现“诚实能力”哲学）：
- 会话/线程：`ensureThread`、`resumeThread`、`unloadThread`
- 轮次：`startTurn`、`resumeTurn?`、`steerTurn`、`interruptTurn`
- 压缩：`compactThread?`、`prepareCompaction?`、`applyPreparedCompaction?`
- 回滚/分叉：`rollbackThread`、`forkThread`
- 交互：`respondToRuntimeRequest`、`mcpApps?`、`mcpSignIn?`
- 后台/子代理：`awaitBackgroundTasks?`、`stopSubagent?`、`hasPendingBackgroundWork?`
- 模型/标题：`applyModelSelection?`、`applyThreadTitle?`
- 历史注入：`injectHistory?`

事件以 **`ProviderAdapterEvent`**（`ProviderAdapter.ts:136`）这一 discriminated union 形式流回编排，覆盖 `app_thread.created`、`provider_turn.updated`、`message.updated`、`turn_item.updated`、`subagent.updated`、`turn.terminal` 等，使编排层对 provider 差异**无感知**。

**② `ProviderDriver`（`packages/provider-core/src/server/driver.ts:140`）—— 驱动工厂**

```ts
export interface ProviderDriver<Config, R = never, UsageR = never> {
  readonly driverKind: ProviderDriverKind;
  readonly metadata: ProviderDriverMetadata;   // displayName、supportsMultipleInstances…
  readonly configSchema: Schema.Codec<Config, unknown>;
  readonly defaultConfig: () => Config;
  readonly create: (input) => Effect.Effect<ProviderInstance, ProviderDriverError, R | Scope>;
  readonly usage?: ProviderUsageReader<Config, UsageR>;  // 用量/额度读取
}
```

一个 driver 可 `create` 出**多个 `ProviderInstance`**（`driver.ts:44`）——每个实例 = 一个账号/配置，各自独立的 `snapshot`（`ManagedServerProvider`）、`orchestrationAdapter`、`textGeneration`、`auth`、`continuationIdentity`。这正是“同一 driver 两个账号互不污染”的落点。

**③ `ProviderHost`（`packages/provider-core/src/server/ProviderHost.ts`）—— 宿主能力注入**

适配器不直接依赖 `apps/server`，而是通过 `ProviderHost` 拿到宿主能力（路径、缓存目录、兼容性等），实现“适配器包可独立、可测试”。

### 5.4 注册装配链路

`apps/server/src/provider/builtInDrivers.ts` 顶层把**所有内置 driver 列成数组**：

```ts
export const BUILT_IN_DRIVERS = [
  CodexDriver, ClaudeDriver, CursorDriver, FxDriver, OpenCodeDriver,
  AntigravityDriver, KiroDriver, PiDriver, MuseDriver, AcpRegistryDriver,
];
```

装配层级（自下而上）：

```mermaid
flowchart TB
  DRV[BUILT_IN_DRIVERS 数组<br/>10 个 driver] --> INST[ProviderInstanceRegistry<br/>按配置/密钥 create 出多实例<br/>管理 live/rebuilt/unavailable]
  INST --> REG[ProviderRegistry<br/>快照合并、刷新、安装检测、<br/>model manifest、用量、更新]
  REG --> ADR[ProviderAdapterRegistry<br/>orchestration-v2]
  ADR --> ORCH2[Orchestrator / SessionManager / TurnStart…]
```

- **`ProviderInstanceRegistry`**（`apps/server/src/provider/ProviderInstanceRegistry.ts`）：从 driver 依据 `ProviderInstanceConfig`+密钥 `create` 出 `LiveEntry`，处理重建（rebuilt）、不可用（unavailable）、密钥不可读等，保证“驱动复制环境、后改 PATH 需重建”。
- **`ProviderRegistry`**（`ProviderRegistry.ts`）：聚合所有实例的 `ServerProvider` 快照，做合并/去重、兼容性分类、模型清单刷新、用量限额、更新检测；`getProviders` 暴露给客户端。
- **`ProviderAdapterRegistry`**（`orchestration-v2/ProviderAdapterRegistry.ts`）：编排层按 `instanceId` 解析出对应 `ProviderAdapter`。

### 5.5 支持的 Agent 清单（`PROVIDER_DISPLAY_NAMES`，`packages/contracts/src/model.ts:208`）

| driverKind | 显示名 | 集成形态 |
|---|---|---|
| `claudeAgent` | Claude | 原生适配器（`apps/server/.../ClaudeDriver`） |
| `codex` | Codex | 原生（`CodexDriver` + `effect-codex-app-server`） |
| `cursor` | Grok Build | 原生（`provider-cursor`） |
| `grok` | Grok Build (legacy ACP) | ACP |
| `antigravity` | Antigravity | 原生 + ACP 支撑（`server/provider/acp/Antigravity*`） |
| `kiro` | Kiro | 原生（`provider-kiro`） |
| `opencode` | OpenCode | 原生（`provider-opencode`） |
| `pi` | Pi | 原生（`provider-pi`，文档推荐的参考实现） |
| `muse` | Muse Code | 原生（`provider-muse`） |
| `fx` | fx | 原生（`provider-fx`） |
| `acpRegistry` | ACP Registry | 通用 ACP（`provider-acp-registry`） |

> **ACP Registry** 是“万能接入器”：只要一个 agent 说 ACP，就能被接管。其 `provider-acp-registry/src/server/` 下已内置多个 ACP flavor：`claudeAcp`、`copilotAcp`、`devinAcp`、`droidAcp`、`kimiAcp`、`opencodeAcp`、`ompAcp` 等，并通过 `AcpRegistrySupport` / `AcpRegistryRuntimeCoordinator` 做运行期协调。这正是 README 所说“任何一个在电脑上设置好的 agent，T3 Code 都能控制它”的实现基础。

### 5.6 一个适配器包的标准结构（以 `provider-pi` 为参考）

```
packages/provider-pi/
├── package.json        # 导出 ./client ./settings ./server ./server/driver（浏览器/RN 安全）
└── src/
    ├── client.ts       # 客户端可见定义（安全）
    ├── settings.ts     # 配置 schema
    ├── server.ts
    └── server/
        ├── driver.ts        # ProviderDriver 实现：create → ProviderInstance
        ├── adapter.ts       # ProviderAdapter / SessionRuntime 实现（真正对话协议）
        ├── capabilities.ts  # 能力声明
        ├── status.ts        # 安装/健康/模型探测（被动健康检查）
        ├── usage.ts         # 用量/额度读取
        ├── maintenance.ts   # 安装/升级维护
        ├── mcpExtension*.ts # 注入 T3 MCP 工具
        └── textGeneration.ts# 文本生成（标题/建议等）
```

`driver.ts`（`packages/provider-pi/src/server/driver.ts`）展示了标准套路：`makeLazyProviderAdapter`（懒加载 adapter）、`makeManagedServerProvider`（快照托管）、能力声明、用量读取器、维护解析、`continuationIdentity`（续接身份，用于“交接/延续”）。

### 5.7 多 Agent 协同的高级能力

集成不止“各跑各的”，T3 Code 还实现了跨 agent 协同：

- **中途换模型 / 换 agent**：`ThreadMessageIntake`、`ModelSwitch`、`ProviderContinuationService`、`ProviderSwitchService` 支持在同一会话线程里切换模型，甚至让 Claude 把任务交给 Codex（`DelegatedTask*`、`ContextHandoff*`、`handoffBudget`）。
- **fork / rollback / compact**：以 checkpoint + 隐藏 Git ref 实现，要求 adapter 声明对应能力。
- **子代理 / 后台任务**：`SubagentProjection`、`SubagentSessions`、`awaitBackgroundTasks`，并处理“轮次结束后仍有后台工作”。
- **MCP 工具注入**：注入线程级鉴权 MCP server，让 agent 能反向调用 T3 的工具（`apps/server/src/mcp`、`mcpOverAcpBridge`、`mcpInjection`）。
- **统一用量/额度**：每个 driver 可有 `usage` readers，`ProviderUsageLimitsIngestion`、`usageLimits` 统一聚合各 agent 的配额与 reset 时间。
- **模型清单**：`apps/server/src/provider/model-manifest.json` 支持离线启动，远端 `main` 更新元数据；`updatedAt` 单调递增决定优先级。

### 5.8 测试与一致性保障

- `@t3tools/provider-testing/adapterContract`：每个 `ProviderAdapter` 必须接入共享生命周期与故障一致性测试。
- 采用**真实 provider 录制的 replay fixtures**，经真实编排/适配器/投影重放验证（而非手写协议帧猜测）。
- `packages/provider-acp/testing`（`makeAcpContractDriver`、`AcpScript`）在 ACP flavor 间复用，避免复制运行时桩。
- `evals/` 校验“模型面向文本”（agent 指令、MCP 工具描述/schema、标题生成）的行为。

---

## 六、多端一致性（Multi-surface）

T3 Code 有 3 大表面，缺陷常来自“只在一个表面修好”。其架构用一个 server + `contracts` + `client-runtime` 保证一致：

- **Web**：`apps/web`（React/Vite）；既是公网 `app.t3.codes`，也能通过 `t3` 命令本地托管。
- **Desktop**：`apps/desktop`（Electron），内嵌 server runner，可当主机供远程连接。
- **Mobile**：`apps/mobile`（React Native，已上线）+ `apps/mobile-nitro`（下一代）。
- 共享逻辑在 `packages/client-runtime`；线上契约在 `packages/contracts`；能力/权限以 server 为权威，UI 用 `permissionAtom` 门控。

---

## 七、关键文件索引

| 关注点 | 路径 |
|---|---|
| 架构总述 | `docs/internals/01_architecture.md` |
| Provider 集成原则 | `docs/internals/03_providers.md` |
| 适配器总接口 | `packages/provider-core/src/server/ProviderAdapter.ts` |
| 驱动工厂接口 | `packages/provider-core/src/server/driver.ts` |
| 宿主能力接口 | `packages/provider-core/src/server/ProviderHost.ts` |
| 内置驱动清单 | `apps/server/src/provider/builtInDrivers.ts` |
| 实例注册 | `apps/server/src/provider/ProviderInstanceRegistry.ts` |
| 快照聚合/刷新 | `apps/server/src/provider/ProviderRegistry.ts` |
| 通用 ACP 底座 | `packages/provider-acp/`、`packages/effect-acp/` |
| ACP 注册表 | `packages/provider-acp-registry/src/server/` |
| 参考适配器 | `packages/provider-pi/src/server/` |
| 事件溯源编排 | `apps/server/src/orchestration-v2/`（`Orchestrator.ts` / `EventSink.ts` / `EffectWorker.ts`） |
| 线上契约 | `packages/contracts/src/`（`provider.ts` / `providerInstance.ts` / `model.ts`） |
| 连接运行时 | `packages/client-runtime/` |

---

## 八、总结

T3 Code 能在一个产品里集成十几个 AI agent 应用，靠的是一套**分层清晰、边界严格的架构**：

1. **环境-客户端分离 + RPC 契约**：执行永在“拥有 workspace 的环境”，客户端只做控制与渲染；`contracts` 是唯一真相的线上协议。
2. **事件溯源编排**：Orchestrator 纯决策、EventSink 事务提交、EffectWorker 异步副作用，使 provider 差异不会污染核心编排。
3. **Provider 适配器边界**：以 `ProviderAdapter` + `ProviderDriver` + `ProviderInstance` + `ProviderHost` 四件套，把“每个 agent 的协议与怪癖”关进适配器；编排与 UI **只读能力、不认名字**。
4. **两类接入形态**：对需要深度控制的第一方 agent 用**原生适配器**，对生态里的任意 agent 用**通用 ACP 协议**——但都遵循“能力诚实声明、缺失能力优雅降级、绝不伪造权限”的原则。
5. **按实例路由 + 多账号隔离**：同一 driver 的多份配置拆成独立实例，各自持有会话/凭据/目录，互不污染。
6. **多端一致**：一个 server + 共享 `client-runtime` + `contracts`，让 web/desktop/mobile 永远看到同一组会话与同一套语义。

这套设计让“新增一个 agent”通常只需新增一个 `packages/provider-<name>` 包（或直接走 ACP），而不必改动核心编排与客户端——这正是它作为“coding agents 控制平面”的架构精髓。
