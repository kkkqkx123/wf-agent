# T3 Code 各 AI Agent 集成方法详解

> 分析对象：`atomgit.com/2301_79774860/t3code`（main 分支）
> 说明：本文档聚焦「每个 agent 各自是怎么被接进 T3 Code 的」。源码仓库在运行时被移到 `/tmp/t3code`，文中路径均相对仓库根。配套的总体架构文档见同目录 `t3code-架构设计与AI-Agent集成分析.md`。

---

## 一、总览：三种集成形态 + 一套共同骨架

T3 Code 用统一的 `ProviderAdapter` 抽象承载所有 agent，但**接入手段**按 agent 的能力差异分为三大类：

| 形态 | 适用 agent | 本质 | 代表包 / 文件 |
|---|---|---|---|
| **A. 官方 SDK 集成** | Claude、Cursor(Grok Build)、OpenCode、Muse | 在子进程/worker 里跑厂商官方 SDK，消费其事件模型 | `provider-cursor`(`@cursor/sdk`)、`provider-opencode`(`@opencode-ai/sdk`)、`provider-muse`(`@muse-code/sdk`)、Claude(`@anthropic-ai/claude-agent-sdk`) |
| **B. 自研/封装协议** | Codex、Pi | 直接对接厂商自有的 JSON-RPC / App Server 协议 | `effect-codex-app-server`、`apps/server/.../CodexAdapter.ts`、`provider-pi/src/server/rpc.ts` |
| **C. ACP 协议集成** | Antigravity、Kiro、fx、以及任意 ACP agent | 走标准 Agent Client Protocol，复用共享 ACP 适配器 | `effect-acp` + `provider-acp` + `provider-acp-registry`、`provider-kiro`、`provider-fx` |

> 无论哪种形态，最终都收敛到同样的产物：一个 `ProviderDriver`，其 `create()` 返回一个 `ProviderInstance`，对外暴露 `orchestrationAdapter`（即 `ProviderAdapter`）。编排层与客户端**不关心底层是 SDK、私有协议还是 ACP**。

---

## 二、共同装配骨架（所有 driver 一致的 6 步）

每个 provider 包（或 `apps/server/src/provider/Drivers` 下的内置 driver）都按同一套「乐高」拼装，这是理解任何单个 agent 的钥匙：

1. **定义 `ProviderDriver`**（实现 `packages/provider-core/src/server/driver.ts` 的接口）：
   - `driverKind`（如 `"pi"`）、`metadata`（`displayName`、`supportsMultipleInstances`）
   - `configSchema` / `defaultConfig`（配置 schema）
   - `create(input) => ProviderInstance`
   - 可选的 `usage`（额度读取器）

2. **`create()` 里装配 `ProviderInstance` 五件套**：
   - `snapshot`：用 `makeManagedServerProvider(...)` 托管安装/健康/模型探测快照（**健康检查必须被动**，不启动会话、不跑 hook）。
   - `orchestrationAdapter`：用 `makeLazyProviderAdapter({ loadModule, create })` **懒加载**真正的 adapter（重活延迟到首次用）。
   - `textGeneration`：用 `makeLazyProviderTextGeneration`（标题生成、prompt 建议等）。
   - `auth?: ProviderAuthController`：登录/登出。
   - `continuationIdentity`：由 `defaultProviderContinuationIdentity` 生成，用于跨 agent 交接/延续。

3. **宿主能力通过 `ProviderHost` 注入**（路径、缓存目录、兼容性），provider 包**不直接依赖 `apps/server`**，保证可独立测试。

4. **注册到 `BUILT_IN_DRIVERS`**（`apps/server/src/provider/builtInDrivers.ts`）。

5. **`ProviderInstanceRegistry` 按配置/密钥 `create` 出多实例**（同一 driver 多账号隔离）。

6. **一致性保障**：`@t3tools/provider-testing/adapterContract` 强制每个 adapter 通过共享生命周期/故障测试；用**真实 provider 录制的 replay fixtures** 回放验证。

**共同约定**：`./client` 导出必须浏览器 / React Native 安全；错误统一为 `ProviderAdapterError` 系列 TaggedError；能力（capabilities）**诚实声明**，不支持的 fork/rollback/steer 就关掉，让编排优雅降级。

---

## 三、形态 A：官方 SDK 集成

### A1. Claude（显示名 Claude，driverKind `claudeAgent`）

- **底层**：Anthropic 官方 `@anthropic-ai/claude-agent-sdk`（`apps/server/package.json:37`，版本固定 0.3.326）。
- **桥接**：`apps/server/src/orchestration-v2/Adapters/ClaudeStdio.ts` 提供 `connectStdio` / `makeStdioRoute`，把 SDK 的 MCP stdio 路由与本机进程打通；`ClaudeAgentSdkQueryRunner` 负责把 SDK 的 query 事件流转成 adapter 事件。
- **Driver**：`apps/server/src/provider/Drivers/ClaudeDriver.ts` + `ClaudeProvider.ts`（状态探测、模型目录、能力探测）。
- **Adapter**：`apps/server/src/orchestration-v2/Adapters/ClaudeAdapter.ts`，另有 `claudeWorkflowProgress.ts`、`claudeAutoMemoryRollback.ts`、`ClaudeTaskOutputTail.ts` 等专门处理 Claude 的 workflow、auto-memory、子任务输出。
- **鉴权**：`ClaudeAuth.ts`（用户 `claude auth login`，用已有订阅，不转售 token）。
- **能力要点**（`ClaudeProviderCapabilities`）：支持 fork（含 source running 时 fork）、rollback、steer、native resume；**无 native turn id**；`acceptsSystemContext=false`。
- **特色**：模型路由 `ClaudeCodeModelRoutes.ts`、模型清单 `ClaudeModelCatalog.ts`、用量 `claudeUsage.ts`/`claudeResetCredits.ts`。

### A2. Cursor / Grok Build（driverKind `cursor`）

- **底层**：Cursor 官方 `@cursor/sdk`（`packages/provider-cursor`，版本 1.5.5）。
- **桥接**：`CursorAgentSdk.ts` + `CursorAgentSdkWorker.ts` + `CursorAgentSdkProcessRunner.ts` —— SDK 跑在**独立 worker 进程**里，通过进程协议与主进程通信，隔离崩溃风险。
- **Adapter**：`packages/provider-cursor/src/server/adapter.ts`，消费 SDK 的 `AgentMessage` / `InteractionUpdate` / `RunResult` / `ToolCall` 等。
- **鉴权**：`credentialStore.ts` + `apiKey.ts` + `auth.ts`（Cursor 凭据存储）。
- **能力要点**（`CursorProviderCapabilities`）：支持 rollback、active steering、queued messages、subagents；**不可 fork**（`canForkThread=false`），审批类能力弱（`supportsCommandApproval=false`）。
- **特色**：`CursorSdkCatalog.ts` 模型目录、`accountUsage.ts`/`usageLimits.ts` 用量、`workspaceMcpServers.ts` 工作区 MCP。

### A3. OpenCode（driverKind `opencode`）

- **底层**：`@opencode-ai/sdk` + `@opencode/client|protocol|schema`（`packages/provider-opencode`）。
- **桥接**：`OpenCodeRuntime.ts` 管理**本地 opencode server 进程**（HTTP，目录绑定），`OpenCodeServerOwner.ts` / `OpenCodeServerLedger.ts` 负责所有权与生命周期（谁起、谁持有）。
- **Adapter**：`packages/provider-opencode/src/server/adapter.ts`，消费 OpenCode 的 `Event` / `Message` / `Part` / `PermissionRequest` / `QuestionRequest` / `Todo`；`toolItems.ts` 做工具项归一化。
- **能力要点**：有两套能力：
  - `OpenCodeProviderCapabilities`（v1）：可 fork（含 from turn / subagent）、rollback、审批齐全、结构化问题；**无 native turn id**（靠发起用户消息 + session idle 关联）。
  - `OpenCode2ProviderCapabilities`（v2，较新协议）：`supportsMultipleProviderThreadsPerSession=true`、`supportsRuntimeModeSwitchInSession=true`，但 `streamsToolOutput=false`、`supportsMcpTools=false`。
- **特色**：`versionProbe.ts` 探测 opencode 版本、`openCode2Catalog.ts` 目录模型、`usage.ts`/`usageLimits.ts`（含 Go 版本额度）。

### A4. Muse Code（driverKind `muse`）

- **底层**：`@muse-code/sdk`（`packages/provider-muse`，版本 1.4.6）+ 自研 `protocol.ts`（`MuseItem` 等 schema）/`sdk.ts`。
- **Adapter**：`packages/provider-muse/src/server/adapter.ts`，消费 `MspError` / `SendUserTurnOptions` / `ProcessExit` 等 SDK 事件；`itemPresentation.ts` 做展示映射。
- **能力要点**（`MuseProviderCapabilities`）：native id 很强（thread/turn/item/request 都强）、支持 steer/subagents；**不可 rollback、不可 fork**（`providerCanRollbackConversation=false`）。
- **特色**：`makeMuseEnvironment` 会剥离 `META_API_KEY` 并设 `MUSE_NO_AUTO_UPDATE=1`；`MuseUsageHome.ts`/`usage.ts` 用量。

---

## 四、形态 B：自研 / 封装协议

### B1. Codex（driverKind `codex`）

- **底层**：**Codex App Server** 协议（stdio JSON-RPC），由 `packages/effect-codex-app-server` 封装为 Effect 客户端。
- **Driver**：`apps/server/src/provider/Drivers/CodexDriver.ts` + `CodexProvider.ts`（`withCodexAppServerClient`、启停、token broker、managed home）。
- **Adapter**：`apps/server/src/orchestration-v2/Adapters/CodexAdapter.ts` + `CodexAdapterSupport.ts`、`CodexSteerReceipts.ts`、`CodexThreadRevert.ts`。
- **鉴权**：`CodexChatGptAuth.ts`（ChatGPT OAuth）、`CodexCliAuth.ts`、`CodexManagedTokenBroker.ts`。
- **能力要点**（`CodexProviderCapabilities`）：**能力最完整**——多线程会话、运行时模式切换、fork（含 source running）、rollback、native resume、compaction 期间也能 steer。
- **特色**：token 用量统计 `CodexTurnTokenUsage.ts`、错误分类 `CodexManagedErrors.ts`、工具展示 `CodexToolPresentation.ts`、音频 `CodexAudio.ts`。强制内嵌 T3 MCP 工具。

### B2. Pi（driverKind `pi`，官方推荐的**参考实现**）

- **底层**：Pi 自有协议，`packages/provider-pi/src/server/rpc.ts` 实现 LF 分隔的 JSON 帧 RPC（子进程 stdout/stdin），刻意规避 `readline` 对 U+2028/U+2029 的破坏。
- **Driver**：`packages/provider-pi/src/server/driver.ts`（AGENTS.md 指定作为新 provider 的范本）。
- **Adapter**：`packages/provider-pi/src/server/adapter.ts` + `rpc.ts`、`mcpExtension*.ts`（MCP 注入）、`rollback.ts`。
- **能力要点**（`PiProviderCapabilities`）：可 fork（from turn）、rollback、steer；**无 native resume**（`supportsNativeResume=false`）；`runtimePolicy.enforcement="client-boundary"`。
- **特色**：`~/.pi/agent` 用户级状态 → 用默认实例分组；`status.ts` 探测、`usage.ts` 额度。

---

## 五、形态 C：ACP 协议集成

ACP（Agent Client Protocol）是 T3 Code 接入“生态里任意 agent”的通用通道。它分三层：

### 5.1 协议底座 `effect-acp`（`packages/effect-acp`）

- 用 **Effect** 实现的 ACP 协议库，基于 `effect/rpc` 做 JSON-RPC over stdio。
- 提供 **client**（T3 作为 ACP 客户端去驱动 agent）与 **agent** 两端的类型与实现（`src/client.ts`、`src/agent.ts`、`src/protocol.ts`）。
- `src/_generated/schema-v1.gen.ts` + `compat.ts` 做 ACP schema 的**版本兼容**（收到未识别通知要能隔离处理：`groupV2SessionUpdateVariants`、`isolateNotificationHandler`）。

### 5.2 ACP 适配器底座 `provider-acp`（`packages/provider-acp`）

把上面的 ACP 客户端封装成 T3 的 `ProviderAdapter`：

- `src/server/adapter.ts` 暴露 **`makeAcpAdapter`** 工厂与 **`AcpAdapterFlavor`**（第一方专属钩子，用于在“严格遵循 ACP”之上叠加某家 agent 的少量特有行为）。
- 配套：`AcpSessionRuntime.ts`（会话运行时）、`runtimeModel.ts`（把 ACP 的 session/update 映射为 T3 模型）、`capabilities.ts`（`AcpProviderCapabilities` 基线）、`clientTerminals.ts`（终端）、`mcpOverAcpBridge.ts`（MCP over ACP 桥）、`elicitationForm.ts`、`nativeLogging.ts`。
- **设计红线**（`docs/internals/03_providers.md`）：通用 ACP 路径**不加** agent-id 判断、厂商扩展或驱动特例；上游若不达标，让编排通过能力降级，而非在这里特判。专属 flavor 只给“自有 driver 需要 ACP 规范之外行为”的第一方使用。

### 5.3 具体 ACP agent

**① Antigravity（driverKind `antigravity`）** —— ACP flavor
- Adapter：`apps/server/src/orchestration-v2/Adapters/AntigravityAdapter.ts`（用 `makeAcpAdapter` + `effect-acp`），配套 `apps/server/src/provider/acp/Antigravity*.ts`（协议、会话文件、配置、权限、turn 结果等）。
- Driver：`apps/server/src/provider/Drivers/AntigravityDriver.ts`（`ServerProvider` 探测、安装、Node 运行时解析）。
- 能力（`AntigravityProviderCapabilities`）：在 `AcpProviderCapabilities` 基础上开启 model switch、**runtime mode switch**、MCP、subagents、background wait。

**② Kiro（driverKind `kiro`）** —— ACP flavor
- 包：`packages/provider-kiro`（`adapter.ts` 用 `makeAcpAdapter`，`acpSupport.ts` 定义 Kiro 特有 config：model / effort / autopilot）。
- 能力（`KiroProviderCapabilities` = `AcpProviderCapabilities` + 覆盖）：2.27+ 支持 fork from turn（`_meta.kiro.messageId`）；`_session/steer` 支持 active steering 但**不吃附件**（带图消息会重启 turn）。
- 维护：`kiro-cli update` 只报告、后台自更新，故 T3 不提供一键升级。

**③ fx（driverKind `fx`）** —— ACP flavor
- 包：`packages/provider-fx`（`adapter.ts` 用 `makeAcpAdapter`，`acpSupport.ts` 定义 fx 的 model/mode/session-meta，`maintenance.ts` 拉取 fx 最新版本）。

**④ ACP Registry（driverKind `acpRegistry`）—— 通用接入器**
- 包：`packages/provider-acp-registry`。它是「万能适配」：只要 agent 说 ACP，就能被动态发现/注册/接管。
- Adapter：`src/server/adapter.ts` 复用 `provider-acp` 的 `makeAcpAdapter`，并对**各家 ACP 实现**做归一化处理（`claudeAcp.ts` / `copilotAcp.ts` / `devinAcp.ts` / `droidAcp.ts` / `kimiAcp.ts` / `ompAcp.ts` / `opencodeAcp.ts`），覆盖：subagent 更新提取、elicitation 表单、permission options、session/update 归一化、`prefersHttpMcpTransport` 选择 MCP 传输方式。
- 运行期：`AcpRegistryRuntimeCoordinator.ts`、`AcpRegistrySupport.ts`、`authenticationState.ts`、`sessionPages.ts`、`learnedModelOptions.ts`、`probe.ts`。
- 这是 README 里“任何装好的 agent，T3 Code 都能控制”的落地机制。

---

## 六、各 Agent 能力对齐矩阵（节选自各 capabilities 文件）

| Agent | 多线程会话 | 会话内换模型 | Fork | Fork(运行中) | Rollback | Active Steer | Native Resume | 审批 | 子代理 | 运行时模式切换 |
|---|---|---|---|---|---|---|---|---|---|---|
| Codex | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | 强 | ✅ | ✅ |
| Claude | ❌ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | 强 | ❌(fork) | ❌ |
| Cursor(Grok Build) | ❌ | ✅ | ❌ | — | ✅ | ✅ | ✅ | 弱 | ✅ | ❌ |
| OpenCode(v1) | ❌ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | 强 | ✅ | ❌ |
| OpenCode2(v2) | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | 强 | ✅ | ✅ |
| Muse | ❌ | ✅ | ❌ | — | ❌ | ✅ | ❌ | 强 | ✅ | ❌ |
| Pi | ❌ | ✅ | ✅ | — | ✅ | ✅ | ❌ | 中 | ✅ | ❌ |
| Antigravity | ❌ | ✅ | (ACP基线) | — | (ACP基线) | (ACP基线) | (ACP基线) | (ACP基线) | ✅ | ✅ |
| Kiro | ❌ | ✅ | ✅ | ✅ | (ACP基线) | ✅(不吃附件) | (ACP基线) | (ACP基线) | (ACP基线) | ❌ |
| ACP Registry | 取决于 agent | — | — | — | — | — | — | — | 取决于 agent | — |

> 说明：ACP flavor 以 `AcpProviderCapabilities` 为基线，只覆盖差异项；具体值以实际 `capabilities.ts` / `constants.ts` 为准。表格仅为快速对照，非逐字段。

---

## 七、横切关注点（每个 agent 都会触及）

- **鉴权 / 凭据**：统一 `ProviderAuthController`。各家具体实现：Claude `claude auth login`；Codex ChatGPT OAuth（`CodexChatGptAuth`）；Cursor `credentialStore`；Antigravity Google 浏览器回调（`antigravityCallback`）；敏感值可来自 `secret-provider-*`（如 1Password）。运行时**剥离实例未配置的环境凭据**。
- **用量 / 额度**：每个 driver 可提供 `usage` reader（`claudeUsage`、`codexUsage`、`piUsageReader`、`openCodeUsageReader`、`museUsageReader`、`readCursorUsageLimits` 等），`ProviderUsageLimitsIngestion` 统一聚合配额与 reset 时间；配额错误归类为 `usage_limit`。
- **文本生成**：`textGeneration`（标题、prompt 建议等），按 provider 分别实现（`ClaudeTextGeneration`、`CodexTextGeneration`、`makePiTextGeneration` 等）。
- **MCP 注入**：向会话注入线程级鉴权 MCP server，让 agent 反向调用 T3 工具（`McpProviderSessions`、`mcpInjection`、`mcpOverAcpBridge`）；桥不可达时 turn 仍需可用。
- **模型清单**：`apps/server/src/provider/model-manifest.json` 支持离线启动，远端 `main` 更新元数据，`updatedAt` 决定优先级（每次编辑必须 bump）。
- **健康检查被动化**：状态/模型探测绝不启动会话、不跑 hook、不触发登录流程。

---

## 八、新增一个 Agent 的最小路径（实操）

**优先选 ACP**（若目标 agent 支持 ACP）：
1. 无需新代码，直接在 T3 的 ACP Registry 中配置该 agent 的启动命令即可被接管。
2. 若需要少量对齐（如某家人的 subagent/elicitation 特殊帧），在 `provider-acp-registry/src/server/<name>Acp.ts` 增加归一化函数，而不是改通用 ACP 核心。

**需要深度控制则写原生 driver**（参照 `provider-pi`）：
1. 新建 `packages/provider-<name>/`，导出 `./client` `./settings` `./server` `./server/driver`。
2. 实现 `ProviderDriver`：`configSchema`、`create()` → `ProviderInstance`（`snapshot` + `orchestrationAdapter` + `textGeneration` + `usage`）。
3. 实现 `ProviderAdapter`（或复用 `makeAcpAdapter`）：把该 agent 的协议/事件映射成 `ProviderAdapterEvent`。
4. 声明 `capabilities.ts`（**诚实**：不支持的关掉）。
5. 注册到 `apps/server/src/provider/builtInDrivers.ts` 的 `BUILT_IN_DRIVERS`。
6. 用 `provider-testing/adapterContract` 跑一致性测试，并录制真实 replay fixture 验证。

---

## 九、关键文件索引

| Agent / 层 | Driver | Adapter | 能力 |
|---|---|---|---|
| Codex | `apps/server/src/provider/Drivers/CodexDriver.ts` | `apps/server/src/orchestration-v2/Adapters/CodexAdapter.ts` | `.../CodexAdapterSupport.ts` |
| Claude | `apps/server/src/provider/Drivers/ClaudeDriver.ts` | `apps/server/src/orchestration-v2/Adapters/ClaudeAdapter.ts`(＋`ClaudeStdio.ts`) | `.../ClaudeAdapterSupport.ts` |
| Cursor | `packages/provider-cursor/src/server/driver.ts` | `.../adapter.ts`(＋`CursorAgentSdk*.ts`) | `.../capabilities.ts` |
| OpenCode | `packages/provider-opencode/src/server/driver.ts` | `.../adapter.ts`(＋`OpenCodeRuntime.ts`) | `.../capabilities.ts` |
| Muse | `packages/provider-muse/src/server/driver.ts` | `.../adapter.ts`(＋`protocol.ts`/`sdk.ts`) | `.../capabilities.ts` |
| Pi | `packages/provider-pi/src/server/driver.ts` | `.../adapter.ts`(＋`rpc.ts`) | `.../capabilities.ts` |
| Antigravity | `apps/server/src/provider/Drivers/AntigravityDriver.ts` | `apps/server/src/orchestration-v2/Adapters/AntigravityAdapter.ts` | `apps/server/src/provider/acp/AntigravityConfig.ts` |
| Kiro | `packages/provider-kiro/src/server/driver.ts` | `.../adapter.ts`(＋`acpSupport.ts`) | `.../constants.ts` |
| fx | `packages/provider-fx/src/server/driver.ts` | `.../adapter.ts`(＋`acpSupport.ts`) | `.../constants.ts` |
| ACP Registry | `packages/provider-acp-registry/src/server/driver.ts` | `.../adapter.ts`(＋各`*Acp.ts`) | `provider-acp/src/server/capabilities.ts` |
| ACP 底座 | `packages/effect-acp`、`packages/provider-acp` | `provider-acp/src/server/adapter.ts`(`makeAcpAdapter`) | `provider-acp/src/server/capabilities.ts` |

---

## 十、一句话总结

- **Claude / Cursor / OpenCode / Muse**：跑**官方 SDK**（各自 worker/子进程），Adapter 消费 SDK 事件。
- **Codex / Pi**：对接**厂商自有协议**（Codex App Server / Pi RPC）。
- **Antigravity / Kiro / fx**：是**基于共享 ACP 适配器的专属 flavor**；**ACP Registry** 则是任意 ACP agent 的**通用接入器**。

它们全部被同一套 `ProviderDriver → ProviderInstance → ProviderAdapter` 骨架统一，能力由各自 `capabilities` 诚实声明，编排层因此对“底层是哪种协议”完全无感——这就是 T3 Code 能同时集成十余种 agent 的根本原因。
