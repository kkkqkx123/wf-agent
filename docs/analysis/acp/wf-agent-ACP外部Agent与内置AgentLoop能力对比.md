# wf-agent：ACP 外部 Agent 与内置 Agent Loop 的能力对比

> 承接文档：`wf-agent-通过ACP集成外部Agent设计分析.md`（该文给出「如何接入」的设计；本篇回答「接入后到底能做/不能做哪些」）。
>
> 分析对象
> - **wf-agent**：`github.com/kkkqkx123/wf-agent`（main，depth=1，位于 `/tmp/wf-agent`）——其 **内置 agent loop** 即 `crates/engine/wf-agent`（`AgentLoopExecutor`）驱动、由 `wf-llm` 调模型 + `wf-tools` 执行工具的自研循环。
> - **ACP 外部 agent**：以 **wf 作为 ACP Client** 连接的外部智能体（Claude Code / Gemini CLI / 各 ACP 适配器等），通过 `session/prompt` 驱动、经 `session/update` 观察。
> - **参照 t3code**（主项目 `atomgit.com/2301_79774860/t3code`）：一个「纯外部 agent 托管」路线的成熟实现，用于说明「外部 agent 托管能做到的上限」与补偿手段。
>
> 规范：分析结论以 wf-agent `AGENTS.md` 的分层 DAG、passive 安全边界、policy-first/fail-closed 哲学为背景。

---

## 0. 结论速览

- **内置 agent loop = 白盒全控**：wf 拥有「调哪个模型 → 组什么请求 → 给哪些工具 → 工具怎么执行 → 每步审批/钩子/预算 → 压缩/检查点/中断/变量/状态 → 错误分析」的**每一步**。
- **ACP 外部 agent = 黑盒委托**：wf 只拥有**协议边界**——发 prompt、收 session/update、应答权限/文件/终端反向请求、取消、建/载/分叉会话、能力协商。
- **因此**：
  - **能实现**（需 wf 额外写桥接）：结果流式可观测、副作用**当且仅当 agent 遵守 ACP 回传**时可拦截/审批/沙箱化/检查点化、可取消、可装载/分叉、可注入 MCP、可外层限流超时。
  - **无法实现 / 严重受限**：**进入 agent 内部的控制**——换底层 LLM/provider/codec、增删改其工具集与 schema、控制其实迭代/决策协议、逐步 hook/veto、精确 token 预算、上下文压缩控制、**强制沙箱（若 agent 自跑工具不回传）**、完整检查点、执行状态快照/变量注入、确定性复现、内部根因分析、系统提示注入等。

一句话：**内置 loop 是「你能改引擎」；ACP 外部 agent 是「你只能改围栏」。围栏能做什么取决于 agent 是否愿意待在围栏里。**

---

## 1. 根本差异：控制边界在哪

```
┌─────────────────────── 内置 Agent Loop（白盒，wf 全控）───────────────────────┐
│  wf 决定：LLM provider/model ─► 请求组装/上下文 ─► 工具集装配 ─► 工具执行(沙箱) │
│            ▲ 每步 hook/veto · 每步审批 · 迭代上限 · 超时 · 令牌预算 · 压缩      │
│            ▲ 检查点 · 变量作用域 · 状态快照 · 错误分析 · 结构化决策             │
└───────────────────────────────────────────────────────────────────────────────┘
      wf 拥有 → 每一步都在引擎内部，可读可写可控可审计可复现

┌───────────── ACP 外部 Agent（黑盒，wf 只在边界）─────────────┐
│        ┌──────────────────────────────────────────────┐        │
│ wf ──► │  外部 agent 进程（自有 LLM / 工具 / 循环 / 上下文）│ ──► 结果
│ Client │  · 自己调模型   · 自己选工具   · 自己跑循环    │        │
│        └──────────────────────────────────────────────┘        │
│   wf 仅能：session/prompt 输入 · session/update 观察            │
│           · 应答 request_permission / fs/* / terminal/*         │
│           · session/cancel · session/new|load|fork · 能力协商   │
└─────────────────────────────────────────────────────────────────┘
      wf 只拥有 → 协议的「输入/输出/反向请求」三处；引擎内部不可见不可控
```

ACP 的语义边界（`agentclientprotocol`）：Client 发 `session/prompt`，agent 用 `session/update` 流式回传文本/工具调用/计划/用量；agent 需要权限/文件/终端时以请求回发给 Client；Client 可 `session/cancel`、`session/load`/`fork`，initialize 时协商能力。**协议不规定 agent 内部用什么 LLM、什么工具、怎么循环、怎么做沙箱**——这正是「无法实现」部分的根因。

---

## 2. 内置 agent loop 具备的能力（wf 拥有，逐项标注真实模块）

| 能力域 | 具体能力 | wf 模块 |
|---|---|---|
| **模型/LLM** | 多 provider wire 协议（OpenAI Chat/Responses、Anthropic、Gemini）、CodecRegistry、图片/多模态、OAuth 驱动、token stream、死循环检测 | `wf-llm`（`lib.rs`、`codecs_plugin`、`images_plugin`、`auth_plugin`、`token_stream_adapter`、dead_loop_detector） |
| **请求/上下文** | 请求组装、system/developer/synthetic 上下文、版本化写回（Append/Replace 可逆）、压缩/compaction | `wf-execution-shared`（`context_store`、`agent_prompt`、`compaction`）、`wf-agent/conversation_compression` |
| **工具装配** | 白名单 + 暴露层（hidden/discoverable/direct）+ 发现状态、KV-cache 友好稳定前缀、执行期 block 拦截 | `wf-agent/tool_router`、`wf-tools/tool_exposure`、`tool_schema_formatter`、`tool_description_generator` |
| **工具执行** | 内置工具（filesystem/patch/shell/network/skill/general/MCP）、工具注册、执行器、失败保护、输出折叠 | `wf-tools`（`registry`、`executor`、`mcp`、`skill`、`failure_protection`、`tool_output`、`process_runner`） |
| **循环/决策** | 主循环、迭代上限、动作策略（Chat / Decision 显式工具选择）、配置校验 | `wf-agent`（`executor`、`coordinator`、`execution_loop`(shared)、`decision_policy`、`validation`、`constants`） |
| **审批/人机** | policy-first 工具审批（deny 终结、Ask→handler）、交互记录 | `wf-execution-shared/approval`、`interaction`、`wf-types::interaction` |
| **生命周期控制** | 总超时、暂停超时（审批等待不耗预算）、并发准入闸门、触发、中断/暂停/恢复 | `wf-agent/timeout`、`capacity`、`trigger`、`wf-execution-shared/interruption`、`wf-core::internal_signal` |
| **可观测** | 双轨 token 追踪（本地估算=决策真相 + provider 真实用量）、事件指标桥、hooks（可 veto）、审计、错误根因分析 | `wf-execution-shared/token_tracker`、`event_metrics_bridge`、`wf-agent/hook`、`error_analysis` |
| **状态/持久化** | 循环状态与快照、实体、持久化、检查点、分叉 | `wf-agent`（`state`、`entity`、`persistence`、`checkpoint`）、`wf-execution-shared/fork`、`wf-checkpoint` |
| **子代理/层级** | 子代理生命周期上报、执行层级、深度限制 | `wf-agent/subagent`、`wf-types::execution` |
| **安全** | 工具级沙箱（seccomp/VFS/风险分级）、作用域门、失败封闭 | `wf-sandbox`、`wf-tools/scope_gate`、`protect`、`failure_protection` |

> 结论：内置 loop 的能力是**「贯穿每一步、可读可写可控」**的深控制。

---

## 3. 逐能力对比矩阵（内置 loop 能力 → ACP 能否对齐 → 保真度 → wf 需自建）

> 保真度图例：**◉ 完全**（语义等价）/ **◑ 部分**（受 agent 能力/合规约束）/ **✖ 不可**（协议无法表达或黑盒）。

| 能力 | 内置 loop | ACP 外部 agent 对应机制 | 保真度 | wf 需自建 |
|---|---|---|---|---|
| 发送用户输入 | 直接调 LLM | `session/prompt` | ◉ | `wf-acp` 会话 |
| 流式文本输出 | token stream | `session/update`→`ExecutionStreamEvent` | ◉ | 事件映射 |
| 工具调用可见 | 执行器事件 | `ToolCall`/`ToolCallUpdate`→tool items | ◉（只读观察） | tool item 映射 |
| 工具审批 | `ToolApprovalHandler` policy-first | `session/request_permission`→审批 | ◑（**仅当 agent 发请求**） | 选项映射 |
| 文件读写纳入沙箱/历史 | 所有工具经 `wf-sandbox`/checkpoint | `fs/read_text_file`、`fs/write_text_file`→VFS+checkpoint | ◑（**仅当 agent 走 ACP fs**） | fs handler |
| 终端命令纳入沙箱 | shell 工具经 sandbox | `terminal/*`→pty+sandbox | ◑（仅当走 ACP terminal） | terminal handler |
| 取消/中断 | `InternalSignalBus` | `session/cancel`、`$/cancel_request` | ◉ | 信号映射 |
| 会话装载/分叉 | 持久化/fork | `session/load`、`session/fork` | ◑（能力协商） | 会话映射 |
| 用量显示 | 双轨精确追踪 | `UsageUpdate`（若上报） | ◑/✖（取决于 agent 是否上报、精度） | usage 归一 |
| 注入工具 | 自带全工具 | MCP-over-ACP 注入 | ◑（只能**加**，不能**减/换**） | MCP 挂载 |
| 能力协商/降级 | 编译期确定 | `initialize` capabilities | ◉ | 能力快照 |
| 并发/超时兜底 | capacity/timeout | 外层进程并发+看门狗 | ◑（仅外层） | 进程管理 |

---

## 4. ACP「能实现」的功能（wf 需额外实现）

这些是 wf 侧为「让外部 agent 像本地 agent 一样被托管」必须补的实现（承接设计文档）：

1. **ACP 客户端层（`wf-acp`）**：连接、会话、stdio/http 传输、进程生命周期（复用 `process_runner`）、多实例、凭据、健康检查、重连。
2. **schema↔wf_types 映射**：`session/update`→`ExecutionStreamEvent`；`ToolCall(Update)`→tool item；`Plan`→计划；`UsageUpdate`→用量；`PermissionOption`→审批结果。
3. **反向请求兑现（安全边界落点）**：
   - `session/request_permission`→`ToolApprovalHandler`（policy-first，deny 终结）。
   - `fs/*`→`wf-sandbox` overlay VFS + `wf-checkpoint` 文件历史。
   - `terminal/*`→`wf-shell`/pty + sandbox 策略。
4. **中断**：`InternalSignalBus` ↔ `session/cancel`。
5. **会话持久化/装载/分叉**：`session/load`/`fork` → wf 会话树。
6. **能力协商与降级**：解析 `agentCapabilities`，缺失能力 fail-closed 或标记不可用。
7. **MCP-over-ACP 注入**：把 wf 的沙箱工具「加」给外部 agent（缩小安全缺口，但**仍无法移除其自带工具**）。
8. **用量/指标/审计/错误归一**、**配置 schema/UI**、**外层超时看门狗**。

---

## 5. ACP「无法实现 / 严重受限」的功能（核心）

> 判断依据：ACP 协议只定义边界消息，**不进入 agent 内部**；凡是「改变 agent 内部行为」的能力，客户端都做不到。

**✖ 完全无法实现（黑盒内部）**

1. **替换/指定底层 LLM provider、wire 协议、codec、OAuth**：内置 loop 可用 `wf-llm` 在 OpenAI/Anthropic/Gemini 间任意切换、换 codec、图片处理、自定义 OAuth。ACP 下**模型/协议由外部 agent 决定**，wf 无法指定其背后用哪家 API、哪种 wire 格式。（注：若 agent 在 ACP `session` 里**暴露 config option**（如 model/effort/mode），wf 可选择其**已暴露**的选项，但**底层不可控**——这仍属「受限」而非「可控」）。
2. **控制 agent 内部的迭代/循环/终止**：内置 loop 有 `max_iterations`、`decision_policy`、`validation`、死循环检测、工具失败保护。ACP 下循环全在 agent 内，wf **无法设迭代上限、无法强制某种决策协议、无法阻止其内部死循环**（只能外层超时/取消）。
3. **逐步 hook / middleware / veto**：内置 loop 在 iteration/llm-call/tool-call 边界可 fired hooks 并 veto、可 `middleware`/`ingest_preprocess`。ACP 只能**观察** `session/update`，**无法在 agent 内部每一步挂钩子或否决**（审批只覆盖 agent 主动请求的 permission 点）。
4. **上下文压缩/改写控制**：内置 loop 有 `conversation_compression`、`compaction`、`context_store` 可逆写回。ACP 下上下文由 agent 管理，wf **无法触发其压缩、无法改写其历史、无法保证压缩可审计可逆**。
5. **执行状态快照 / 变量作用域 / 中途注入变量**：内置 loop 有 `AgentLoopState` 快照、`execution_state`、变量历史、`persistence`、可暂停恢复。ACP 的 agent 内部状态**不可见不可快照**，wf 无法做执行期状态恢复与变量注入（只能靠 `session/load` 让 agent 自己恢复）。
6. **结构化决策 / 工具调用协议控制**：内置 loop 可选 native/text tool-call 协议、`decision_policy` 显式工具选择请求。ACP 下工具调用协议由 agent 定。
7. **系统提示词 / persona 注入（标准化）**：内置 loop 完全掌控 system/developer/synthetic context。ACP 仅 `initialize`/`session` 提供有限上下文（cwd、MCP servers 等），**没有标准的 system prompt 注入通道**（个别 agent 有非标 `_meta`，不通用）。

**◑ 严重受限（取决于 agent 是否「守规矩」）**

8. **强制 wf 沙箱/安全边界**：内置 loop 所有工具执行都经 `wf-sandbox`（seccomp/VFS/风险分级）。ACP 下**若外部 agent 在自己进程里直接读写文件、直接跑命令（不通过 ACP `fs/*`/`terminal/*` 回传），wf 完全拦不住**——这是**最大安全缺口**。只有当 agent 遵守「所有副作用都发 ACP 请求给 client」时，wf 才能用 sandbox 兑现。现实中的 coding agent 未必全部走 ACP（可能直接操盘本地）。
9. **完整检查点/文件历史（Layertwine）**：内置 loop 的 checkpoint 覆盖执行状态 + 文件历史。ACP 只能捕获经 `fs/*` 写请求的编辑；agent 自行落盘的改动**不在检查点内**。
10. **精确 token 预算/成本**：内置 loop 双轨追踪、本地估算为决策真相。ACP 只能读 agent 上报的 `UsageUpdate`（可能缺失、粒度粗、不可信），**无法本地精确估算其内部每次请求的 token**。
11. **增删改工具集与 schema**：内置 loop 用 `tool_router` 精确控制可见工具、暴露层、schema、KV-cache 稳定前缀。ACP 只能通过 MCP-over-ACP **新增**工具，**无法移除/替换 agent 自带工具、无法控制其 schema 与暴露顺序**。
12. **多模态能力**：内置 loop 经 `images_plugin` 稳定支持图片。ACP 支持 content block（text/image/audio/resource），但**能否吃图取决于 agent 能力协商**。
13. **错误根因分析**：内置 loop 有 `error_analysis`（LLM/工具错误、根因、恢复建议）。ACP 只能拿 `stopReason`/错误文本，隔着一层黑盒。
14. **确定性 / 可复现 / 逐步审计**：内置 loop 每步请求/响应/工具/审批可审计可复现。ACP 外部 agent 内部请求不可见，**无法保证逐步可复现**（只能记录边界层的 prompt 与 update）。

---

## 6. 参照 t3code：纯外部 agent 托管路线能补偿到什么程度

t3code（主项目）**没有内置 loop**，它百分之百是「外部 agent 托管」——正好回答「外部 agent 能实现的上限」。它通过**协议 + 强围栏 + 能力诚实声明**，把外部 agent 托到了相当完整：

| t3code 的补偿手段 | 对应弥合了本文的哪条「不可/受限」 |
|---|---|
| **MCP 工具注入**（线程级鉴权 MCP server，`mcpOverAcpBridge`/`mcpInjection`） | 部分补 #11（只能加工具） |
| **能力诚实声明 + 优雅降级**（`capabilities` 每项显式，不支持就关） | 补 #2/#6 的「不可控」→ 转为「显式不可用」 |
| **checkpoint 用隐藏 Git ref**（不与用户分支混），要求 adapter 声明 providerCanRollback | 部分补 #9（依赖 provider 配合） |
| **统一审批模型**（`ProviderApprovalOption`）+ 会话回滚前拒绝 | 补 #4 的审批点 |
| **用量/额度统一聚合**（`ProviderUsageLimitsIngestion`） | 部分补 #10 |
| **fork / rollback / compact 作为能力**（不支持则关闭） | 部分补 #5/#9 |
| **会话/线程/工具项统一投影** | 补可观测 |
| **严格 ACP 合规，不特判厂商** | 用「合规 agent」换取可托管性 |

t3code 的经验说明：**外部 agent 托管的天花板 = 协议能表达的能力 + agent 愿意配合的程度**。它能做到流式、审批、MCP 注入、能力降级、部分检查点/用量/fork，但**始终做不到**「换其底层模型协议、控其循环、逐步 hook、强制沙箱（若其自跑工具）」——与本文 #5 的结论一致。

---

## 7. 混合策略建议（扬长避短）

1. **按任务分层选择执行模型**：
   - **内置 loop**：需要**强审计/强沙箱/精确成本/确定性复现/敏感文件操作/需要注入 persona 与变量**的任务。
   - **ACP 外部 agent**：需要**最新最强模型、厂商专有能力、快速跟进新 agent**的开放式推理任务，且能接受其工具/成本/沙箱「不可完全管控」。
2. **同一 workflow 混编**：用内置 loop 节点做确定性编排与安全边界（文件落盘、命令执行、审批、检查点），把「开放式重推理」外包给 ACP 节点；输出回灌内置上下文。
3. **收窄 ACP 的安全缺口**：优先选**严格走 ACP `fs/*`/`terminal/*` 回传**的 agent；对外部 agent 采取只读挂载、外层超时、强制审批点、进程级资源限额等**外层围栏**补偿。
4. **MCP-over-ACP 注入 wf 沙箱工具**：让外部 agent 尽量使用 wf 受控工具，减少「自跑工具」的不可控面。
5. **诚实能力模型**：照 t3code 做法，为每个外部 agent 建**能力快照**（是否上报 usage、是否走 ACP fs、是否支持 fork/load、是否支持 config option），不可用能力在 UI 明确标注，而非假装可用。

---

## 8. 能力对比总表（一屏速览）

| 维度 | 内置 Agent Loop（wf 全控） | ACP 外部 Agent（wf 仅边界） |
|---|---|---|
| 底层 LLM / provider / codec | ◉ 任意切换（wf-llm） | ✖ 由 agent 定（仅其暴露的 config option 可选） |
| 工具集 / schema / 暴露顺序 | ◉ tool_router 精控 | ✖ 自带，仅能 MCP 追加 |
| 循环 / 迭代上限 / 决策协议 | ◉ 精控 | ✖ 黑盒（仅能外层取消/超时） |
| 逐步 hook / veto / middleware | ◉ 可 | ✖（仅 permission 点） |
| 审批 | ◉ policy-first | ◑ 仅 agent 请求时 |
| 文件/命令沙箱 | ◉ 强制沙箱 | ◑ 仅 agent 走 ACP fs/terminal 时 |
| 检查点 / 文件历史 | ◉ 完整（Layertwine） | ◑ 仅 ACP fs 写入部分 |
| 上下文压缩 / 写回 | ◉ 可逆可控 | ✖ 由 agent 管 |
| 执行状态快照 / 变量注入 | ◉ 可 | ✖ 不可见 |
| token 预算 / 成本 | ◉ 双轨精确 | ◑ 仅上报 usage |
| 流式输出 / 工具调用可见 | ◉ | ◉（session/update 映射） |
| 取消 / 中断 | ◉ | ◉（session/cancel） |
| 会话装载 / 分叉 | ◉ | ◑ 能力协商 |
| 确定性 / 逐步可复现 | ◉ | ✖ |
| 错误根因分析 | ◉ | ✖（仅 stopReason） |
| 系统提示 / persona 注入 | ◉ | ✖（无标准通道） |
| 并发 / 超时 | ◉ 内建 capacity/timeout | ◑ 仅外层 |

---

## 9. 一句话总结

**内置 agent loop 让 wf「拥有引擎」，ACP 外部 agent 让 wf「拥有围栏」**：凡是要改写 agent 内部（换模型协议、管工具、控循环、逐步钩子、压缩上下文、强制沙箱、快照状态、保确定性）的，ACP **无法实现**；凡是在协议边界上（输入、输出、权限/文件/终端反向请求、取消、会话、能力协商、MCP 注入、外层限流）的，ACP **能实现但需 wf 自建桥接**。t3code 作为纯托管路线已验证「围栏能补到什么程度」——但它同样补不到「引擎内部」。因此 wf-agent 最稳妥的路线是**双引擎并存、按任务混编**：内置 loop 守安全与确定性，ACP 外部 agent 拿前沿能力，并对后者用能力声明 + 外层围栏把风险显式化。
