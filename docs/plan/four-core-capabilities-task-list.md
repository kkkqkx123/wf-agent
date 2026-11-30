# 四大核心能力任务清单与修改方案

> 对象：Chat Session、Conversation Tree、Agent、Workflow 四大能力及横切插件扩展体系。
> 基准：当前仓库 commit `1617b93`（递归拉取，含子模块 `llm-suite` / `simvec`）。
> 性质：分析结论 + 任务清单 + 修改方案 + 实施状态。所有现状判断均附 `file:line`，以当前代码为准。
> 约定（遵循 `AGENTS.md`）：只改原模块、不新建并行模块、不保留历史兼容分支；注释只描述代码意图，不引用本文件章节编号。

---

## 0. 结论摘要

| 类别 | 数量 | 处理 |
|------|------|------|
| 真实缺陷（编译失败） | 1 | **已修复**：`wf-api` 无 feature 时 `rag.rs` 调用被门控函数导致 E0425 |
| 测试健壮性缺陷（flaky） | 1 组（6 个测试） | **已修复**：环境变量测试缺 `ENV_LOCK` 导致并行竞争 |
| 功能缺口（配置字段未消费） | 1 | **已实现**：workflow 引擎级 `retry_policy` 节点重试（T9） |
| 文档失真（宣称超前于实现） | 2 处（中英文 README） | **已修正**：先降级对齐，随 T9 实现后恢复为准确表述 |
| 设计边界（非缺陷，刻意取舍） | 8 项（其中 3 项已复核修订） | **保留并说明理由**，见第 3 节；修订见第 6 节 |
| 待产品 / 架构决策 | 5 项 | **已决策并落地**：结果信号收敛、死注册入口删除、多效果统一、前端增量消费、新建 `wf-chat` 引擎包与宿主视图（T10–T16） |
| 复核新发现（冗余 / 语义重复建模） | 3 类 | **已处置**，见第 6 节与新增任务 T10–T12 |

**一句话**：四大能力的主流程均真实实现、无空壳。阻塞性缺陷（RAG feature 门控编译错误）已修复并通过双 feature 组合验证；此前"配置存在但未消费"的 workflow 引擎级重试已真正接通（复用 agent 引擎同款 `FailurePolicyManager`），并补齐 4 个单元测试。第二轮复核留下的五项决策已按最小职责原则收敛：结果只走变量槽、删除无调用点的裸回调注册入口、多效果统一到运行时限额、前端增量消费 `turn.tool`、chat/tree 作为独立引擎包 `wf-chat` 与 agent/workflow 平级；`ApiContext` 保留组合根职责，通过宿主视图统一三个能力的装配入口。

---

## 1. 任务清单与实施状态

### T1 — 修复 `wf-api` 无 feature 编译失败 【P0 · 已修复】

- **现象**：`cargo check -p wf-api --lib`（`default = []`）报 4 个 E0425：
  - `rag.rs` 调用 `open_tantivy_ram_keyword_with`、`open_tantivy_dir_keyword_format`（被 `keyword-contracts/tantivy` 门控）
  - `rag.rs` 调用 `open_elastic_keyword`、`probe_elastic_keyword`（被 `keyword-contracts/elastic`、`wf-rag/elastic` 门控）
- **根因**：`wf-api/Cargo.toml` 的 `keyword-tantivy` / `keyword-elastic` feature 默认不启用，但 `rag.rs` 的 Tantivy / Elastic 分支无条件调用这些函数。仓库已有的 `rag-vector` 分支采用了 `#[cfg]` + fail-closed 的正确范式，唯独 keyword 分支遗漏。
- **方案**：对四个调用点补齐 `#[cfg(feature = ...)]` 门控，并提供 `#[cfg(not(feature = ...))]` 分支返回明确的"backend is not compiled"错误（`ApiError::execution` / `RagError::keyword`）。对仅在门控内使用的 `elastic_config_with` 加 `#[cfg]` 消除 dead_code 警告。
- **验证**：
  - `cargo check -p wf-api --lib`（无 feature）—— Finished
  - `cargo check -p wf-api --lib --features keyword-tantivy,keyword-elastic,rag-vector` —— Finished
  - 仓库已有 `tantivy_location_open_reports_feature_status`、`elastic_location_open_fails_fast_without_url_or_feature` 两个测试以 `match` / `is_err()` 兼容两种 feature 状态，修复后其 fail-closed 分支才真正可达。
- **文件**：`crates/app/wf-api/src/rag.rs`

### T8 — 修复 RAG 关键词测试的 flaky 环境变量竞争 【P1 · 已修复】

- **现象**：无 feature 下运行 `rag::tests` 时 `explicit_path_wins_over_derived_placement` 失败，断言期望 `custom-keyword.db` 却得到另一测试设置的 `env-keyword.db` 路径。
- **根因**：测试模块定义了 `ENV_LOCK` 互斥锁，但 7 个读写进程环境变量（`KEYWORD_DB_PATH_ENV` / `KEYWORD_ENABLED_ENV` / `KEYWORD_BACKEND_ENV` / `KEYWORD_ES_*` / `KEYWORD_TOKENIZER_ENV` 等）的测试中仅 3 个获取了锁；并行执行时未加锁的测试互相污染环境变量。这是既有测试缺陷，与 T1 编译修复无因果关系，但在验证 T1 时暴露。
- **方案**：给所有读写环境变量的测试统一加 `let _guard = ENV_LOCK.lock().expect("env lock");` 使环境变量操作串行化。共修复 6 个测试：`explicit_path_wins_over_derived_placement`、`env_flag_off_disables_index`、`tantivy_backend_resolves_to_directory_for_file_storage`、`elastic_backend_resolves_to_server_location`、`elastic_location_carries_batch_timeout_and_exact_count`、`tokenizer_selection_defaults_to_english_and_env_wins`。
- **验证**：无 feature 与全 feature 两种组合下 `rag::tests` 均 26 passed / 0 failed。
- **文件**：`crates/app/wf-api/src/rag.rs`

### T2 — 修正 README 重试语义失真 【P1 · 已修正】

- **现象**：中英文 README 宣称工作流运行时提供"带可配置退避的重试策略""失败策略（`retry`、`continue`、`fail`）"，但源码事实是：
  - `WorkflowConfig.retry_policy` 字段存在（`wf-types/src/workflow/config.rs:20`），但从 `WorkflowDefinition` 到 `WorkflowExecutionParams`（`coordinator/lifecycle/params.rs:13`）没有传递路径，协调器不消费它。
  - 引擎协调器每个节点只执行一次（`coordinator/workflow.rs:420`），注释明确"瞬时重试在 handler 内消化，协调器绝不重跑"（`error_analysis.rs:75-87`）。
  - 退避重试真实存在于 SCRIPT handler（`handler/script.rs:737-752`：`retries` / `retry_delay_ms` / `exponential_backoff`）。
  - 失败路由真实语义是通过 ERROR 边的 `Interrupt` / `Continue` / `Suspended`（`error_branch.rs:21-30`），没有 `retry`。
- **方案（阶段性）**：最初判断引擎级重试需跨多层加字段、会与 handler 内重试叠加，故先如实降级文档：脚本节点内置重试 + ERROR 边失败路由。
- **后续**：T9 找到低风险接通路径后，README 已恢复为准确表述（引擎级 `retry_policy` + SCRIPT 内置重试 + ERROR 边失败路由）。
- **文件**：`README.md`、`README_zh.md`

### T9 — 接通 workflow 引擎级 `retry_policy` 节点重试 【P1 · 已实现】

- **问题**：`WorkflowConfig.retry_policy`（`wf-types/src/workflow/config.rs:20`）字段真实存在且被配置加载器校验（`wf-config/src/processor/workflow.rs:216`），但从 definition 到执行层没有传递路径，协调器从不消费它——是"配置承诺未兑现"的真实功能缺口。
- **关键发现**：
  - `wf-core/src/failure_policy.rs` 已有完整实现 `FailurePolicyManager`（`should_retry` 按 `ErrorKind` + 次数判定、`next_delay` 带指数退避/封顶/抖动），agent 引擎早已使用（`wf-agent/src/coordinator/execution.rs`），但 workflow 引擎从未接入。
  - `wf-workflow/error_analysis.rs::analyze_workflow_error` 已能把 `WorkflowError` 映射为 `ErrorKind`，可直接喂给 `should_retry`。
  - 依赖 DAG 允许：`wf-workflow` 已依赖 `wf-core` / `wf-types` / `wf-execution-shared`，无需新增依赖。
- **方案**（复用现成组件，不造新模块、不加依赖）：
  1. `ExecutorContext`（`wf-execution-shared/src/context.rs`）新增 `retry_policy: Option<RetryPolicy>` 字段 + `with_retry_policy` builder；`None` 保持历史单次执行语义。
  2. `node_exec.rs` 新增 `execute_node_with_retry`：每轮重建 `NodeExecutionContext`，经 `execute_node_once` 执行（保留节点超时/异常隔离），失败时用 `analyze_workflow_error(&err).kind` + `policy.should_retry(kind, attempt_no)` 判定；退避 `tokio::select!` 同时监听 abort 信号以响应取消。
  3. 协调器节点循环（`coordinator/workflow.rs`）改调用 `execute_node_with_retry`。
  4. wf-api 三条执行入口从 `definition.config.retry_policy` 注入：`execute` / `stream`（`run_workflow` 新增参数）与 `resume`（直接 builder 注入）。
  5. **嵌套执行继承**（第二轮补充）：按既有 `parent_*` 预算继承模式，让 retry_policy 传播到子图/触发子工作流——`NodeExecutionContext` / `TriggerContext` 新增 `parent_retry_policy` 字段，`build_node_context` 从 `ExecutorContext` 注入，`message_node` 转交给 `TriggerContext`，`subgraph` / `trigger/subworkflow` 的子 `ExecutorContext` 用 `.with_retry_policy(ctx.parent_retry_policy.clone())`。父执行启用重试时，其内部嵌套执行策略一致，避免"顶层重试、子图不重试"的行为割裂。
- **兼容性**：未配置 policy 时 `should_retry` 恒为 `false`，节点仍只执行一次，行为完全不变；SCRIPT handler 内置重试保留，二者作用于不同层级（引擎级在节点边界，SCRIPT 在节点内部）。嵌套继承仅在父已启用重试时生效。
- **验证**：新增 5 个单元测试（`retry_recovers_after_transient_failures`、`retry_stops_at_max_retries`、`disabled_retry_runs_node_once`、`absent_retry_policy_runs_node_once`、`node_context_inherits_parent_retry_policy_for_nested_executions`），`cargo test -p wf-workflow --lib retry` 7 passed / 0 failed。
- **未覆盖路径**：`trigger_listener/workflow_runner.rs`（事件触发的顶层执行）与 fork 分支的 `BranchContext` 未继承 retry_policy——前者在 `TriggeredSubworkflowConfig` 中没有 retry 配置字段，后者使用独立上下文结构；二者需产品语义/独立设计，属边界保留。
- **文件**：`wf-execution-shared/src/context.rs`、`wf-workflow/src/coordinator/workflow/node_exec.rs`、`wf-workflow/src/coordinator/workflow.rs`、`wf-workflow/src/coordinator/workflow/routing.rs`、`wf-workflow/src/handler/subgraph.rs`、`wf-workflow/src/handler/trigger/subworkflow.rs`、`wf-workflow/src/handler/trigger/context.rs`、`wf-workflow/src/handler/message_node.rs`、`wf-api/src/workflow/workflow_execution/lifecycle.rs`

### T10 — 收敛触发结果信号空通道 【P2 · 已实现】

- **问题**：子工作流 / 脚本 / agent 的结果同时写保留变量槽与 `InternalSignalBus`，但三个结果变体在 agent 协调器只有 debug 分支、在 workflow 协调器只有通配忽略分支，发布—投递—打日志三步没有消费方；agent 结果发布函数甚至没有任何调用点。
- **决策**：结果只走变量槽（`__trigger_*_result` 或配置的 `result_variable`），信号总线只承载 stop/pause/resume/skip 控制命令，避免同一份结果两套真相。
- **方案**：从 `InternalSignal` 删除三个结果变体及其 `target_execution_id` / `variant_name` 分支；删除三个 `publish_*_result` 辅助函数与两处生产端调用；删除 agent 的 debug 分支和 workflow 的通配忽略分支，使两个消费者的 `match` 恢复穷尽。保留结果变量常量与从变量槽读取的测试。
- **验证**：`cargo test -p wf-core --lib internal_signal`、`cargo test -p wf-workflow --lib trigger`、`cargo test -p wf-agent --lib coordinator::execution`。
- **文件**：`wf-core/src/internal_signal.rs`、`wf-workflow/src/trigger/internal.rs`、`wf-workflow/src/handler/trigger/script_exec.rs`、`wf-workflow/src/handler/trigger/subworkflow.rs`、`wf-workflow/src/coordinator/workflow/error_branch_flow.rs`、`wf-agent/src/coordinator/execution.rs`。

### T11 — 删除无调用点的回调注册入口 【P2 · 已实现】

- **问题**：`wf-agent/src/callback.rs` 的 `register_builtin_tools` 构造裸 `AgentLoopExecutor`（不带共享 registry、事件总线、限额与 hook）并注册全局槽，全仓零调用点；全局槽 last-wins，误调会把 `wf-runtime` 组装的 agent/workflow 组合回调降级为 agent-only，使 workflow 工具全部返回 unsupported。
- **决策**：只保留生产路径的唯一注册入口；执行器自身的 trait 实现与 `CompositeExecutionCallback` 转发层不动。
- **方案**：删除该模块与 `lib.rs` 的模块声明 / 重导出；把 agent 入口文档的第 6 节改为描述 `bootstrap/inner.rs` 中带完整依赖的组合回调注册（全局槽与工具注册表内建回调位同时注册）。
- **验证**：`cargo check -p wf-agent -p wf-runtime --lib`。
- **文件**：`wf-agent/src/callback.rs`（删除）、`wf-agent/src/lib.rs`、`docs/engine/agent/06-entrances.md`。

### T12 — 多效果语义统一到运行时限额 【P2 · 已实现】

- **问题**：模板级 `allow_multi_effect` / `effect_order` 从来只用于 load-time 拒绝，运行时跨 scope 多赢家执行已由 `multi_scope_policy = KeepFirst` 与 `dispatch_burst_limit` 实现，同一概念两套建模且 `effect_order` 元素语义从未定义。
- **决策**：运行时限额是唯一入口；不新增第三态 `dispatch_mode`，因为域内多播缺少可验证的顺序契约，保持 fail-closed 比新增未坐实的语义更安全。
- **方案**：从 `TriggerTemplate`、自定义资源触发器规格、API builder、配置校验器与全部测试夹具中删除两个字段和 builder 方法；删除 `validate_multi_effect` 及监听器里的绕过告警；文档中明确 `multi_scope_policy` + `dispatch_burst_limit` 为唯一多效果开关。
- **验证**：`cargo test -p wf-config --lib processor::trigger`、`cargo test -p wf-workflow --lib trigger::arbiter`、`cargo check -p wf-api -p wf-resource --lib`。
- **文件**：`wf-types/src/trigger/template.rs`、`wf-config/src/processor/trigger/{template,tests,tests_b}.rs`、`wf-api/src/trigger/{builder,active,template}.rs`、`wf-api/src/workflow/validation.rs`、`wf-resource/src/custom/{types.rs,register/triggers.rs}`、`wf-resource/src/resource_assembler.rs`、`wf-workflow/src/trigger/{listener.rs,test_fixtures.rs,reference_closure.rs}`、`wf-runtime/src/trigger_listener/**`、`docs/app/api/06-checkpoint-and-trigger-domain.md`、`docs/engine/workflow/05-triggers.md`。

### T13 — 前端增量消费 `turn.tool` 【P2 · 已实现】

- **问题**：后端为只读工具轮发布 `turn.tool` SSE 帧，但 `ChatTreeRail.svelte` 的 `onFrame` 只处理终态帧并整树刷新，帧无人消费；主执行流的 `tool_start` / `tool_end` 是另一套协议。
- **决策**：保留该帧并在树面板局部消费，不把它塞进 `handleExecutionFrame`（那是执行流协议，语义不同）。
- **方案**：在 `services/streaming.ts` 增加严格解码器（五个元数据字段类型不符即丢弃）；`ChatTreeRail` 订阅 `turn.tool` 后写入按 `callId + turnId` 键控、上限 50 条的本地只读工具列表，仅渲染工具名 / 成败 / 节点尾号，不触发 `fetchChatTree`；切换会话时清空列表。
- **验证**：前端类型检查与预览构建（`npm run check:preview` / `npm run build:preview`），本地预览模式确认只读工具轮帧可见。
- **文件**：`apps/web-app/src/lib/services/streaming.ts`、`apps/web-app/src/lib/components/chat/ChatTreeRail.svelte`。

### T14 — 新建 `wf-chat` 引擎包，chat / tree 与 agent / workflow 平级 【P2 · 已实现】

- **问题**：chat 专属原语（`ChatSession`、`TurnAccumulator`、只读工具轮）散落在 `wf-execution-shared`，对话树规则只能退而求其次放在 `wf-api`；两者都没有一等公民的引擎边界。此前"抽 `wf-chat` 会成环"的判断建立在"后端 chat 分派 workflow"的错误前提上，实际分派发生在前端。
- **决策**：在 engine 层新建 `wf-chat`，与 `wf-agent` 平级；`wf-workflow` 不依赖它，`wf-api` 同时依赖三者。真正共享的 `conversation_session` / `middleware` 留在 `wf-execution-shared`。
- **方案**：把对话树规则（模块根 + 八子模块）、`chat.rs`、`turn_accumulator.rs`、`readonly_tool_round.rs` 迁入 `wf-chat`；模块内跨 crate 引用改为 `wf_execution_shared::*`；`wf-execution-shared` 移除这些模块与重导出；`wf-api` 把会话编排与 HTTP/SSE 适配留在门面，领域类型改从 `wf_chat` 引入并继续对外 re-export。`wf-chat` 依赖 `blake3` / `wf-common`，`wf-api` 不再需要它们。
- **验证**：`cargo test -p wf-chat --lib`、`cargo test -p wf-api --lib conversation`、`cargo check --locked` 全工作区。
- **文件**：新增 `engine/wf-chat/{Cargo.toml,src/lib.rs}`；移动 `wf-execution-shared/src/{chat,turn_accumulator,readonly_tool_round}.rs` 与 `wf-api/src/conversation/tree*` 到 `wf-chat/src/`；更新 `wf-execution-shared/src/lib.rs`、`wf-api/src/{lib.rs,chat.rs,conversation.rs}` 与 `conversation/**` 导入、根 `Cargo.toml` 与 `AGENTS.md` DAG。

### T15 — chat 到 workflow 的依赖决策 【P2 · 已核实】

- **结论**：chat 执行链对 workflow 源码零引用；分派 `runChat / runAgent / runWorkflow` 是前端按 `executionType` 选择 HTTP 端点，不是后端依赖。新建 `wf-chat` 后该事实不变，app 门面继续同时汇聚三个引擎，不做按共享性的薄壳拆分。
- **验证**：源码检索确认 `wf-chat/src/**`、`wf-api/src/chat.rs`、`wf-api/src/conversation/**` 无 `wf_workflow` 引用；新 crate 的依赖只指向 foundation / infra / wf-execution-shared / wf-tools。

### T16 — `ApiContext` 宿主视图演进 【P2 · 已实现阶段一】

- **问题**：`ApiContext` 是 `wf-api` 的组合根，位置正确；但 agent coordinator、workflow 执行上下文和 chat 钩子分别手工映射它的句柄，新增共享句柄时容易漏接（T9 的嵌套继承问题也源于各自装配）。
- **决策**：不统一上下文类型，只统一装配入口；保留 `ApiContext` 作为 app 组合根，公共能力继续收敛在 `wf-execution-shared`。方案见 `docs/plan/api-context-host-evolution.md`。
- **方案**：新增 `wf-api/src/infra/hosts.rs` 的借用视图 `AgentHost` / `WorkflowHost`，集中 coordinator 与 `ExecutorContext` 的共享装配；在 `wf-chat` 定义 `ChatHost` 端口（hook registry、event bus、middleware chain）与 chat 输入校验、钩子裁决领域函数；`ApiContext` 提供三个宿主视图入口，chat/title/recap/turn 的钩子与校验改走该端口。
- **效果**：workflow 的两处入口统一经 `WorkflowHost::wire`，补齐此前一处漏接的 hook registry；agent 的 coordinator 构造收敛为单行委托；未引入第二份状态，也不增加 engine 对 app 的依赖。
- **验证**：`cargo check --locked` 全工作区通过；`cargo test --locked -p wf-api -p wf-chat --lib` —— 579 / 35 passed / 0 failed。
- **未实施**：把编排整体迁入 `wf-chat` 让 `ChatHost` 升级为 crate 间端口、host 从借用改为持有、signal bus 统一注入三个引擎；触发条件见演进方案文档。

### T3 — Chat Session 能力核对 【核对完成 · 无需改动】

- 无工具多轮问答原语（`chat.rs:20/28/122`）、双写落库（`wf-api/src/chat.rs:317-408`）、`ExecutionType::Chat`（`hierarchy.rs:5-12`）、动态上下文注入、全序时间戳均已实现且自洽。
- 无插件扩展点属类型层设计（`ChatTemplate` 无 tools 字段），非缺陷。

### T4 — Conversation Tree 能力核对 【核对完成 · 无需改动】

- 两轮改造已全部落地并核实：24 个 HTTP 端点、`undo`（`wf-server/api/conversation.rs:88/741`）、`allowed_tools` 全链路（`turn.rs:19/40/153-156/205`）、`readonly_tool_round.rs`、`ConversationTurnTool` 事件（`events/base.rs:228/389`）、schema v2 快照（`tree.rs:312-317`）。
- `design-review.md:6.1` 列出的 H1–H3 / M1–M3 技术债均已在 commit `4c21ec3` 修复。
- 剩余为前端 `turn.tool` 渲染、产品白名单下发、架构归属决策，均非引擎缺陷。

### T5 — Agent 引擎能力核对 【核对完成 · 无需改动】

- 迭代循环、超时预算、重试分级、流式/阻塞、工具集合与审批、11 个钩子、子 agent、检查点节奏、TemporaryMode、上下文压缩均有真实实现，全 crate 无 `TODO` / `unimplemented!`。
- 扩展靠 trait / DI（`IterationExecutor`、`ToolVisibilityStore`、`CompactionEngine`、`HookHandlerRegistry`），插件钩子桥在上层 `wf-runtime/plugin_bridge/hooks.rs`。

### T6 — Workflow 引擎能力核对 【核对完成 · 引擎级 retry 见 T9】

- 17 项图校验、23 种节点类型、超时分层、ERROR 边失败路由、检查点、路由/变量、暂停恢复、插件节点注册链路均完整，全 crate 无 `TODO` / `unimplemented!`。
- 引擎级 retry 已在 T9 接通并经单元测试验证，不再是缺口。

### T7 — 插件扩展体系能力核对 【核对完成 · 无需改动】

- 4 种形态（清单内联 / Lua / Wasm / Native）、27 种贡献类型（`ContributionType`）、16 种权限位、供应链与外层守卫均实现。
- 压缩/RAG/钩子仅原生后端可用是规范显式边界（`docs/spec/plugin-forms.md`），非缺陷。

---

## 2. 修改方案详情

### 2.1 `rag.rs` feature 门控修复

对 `open_keyword_index_with` 的 Tantivy 分支、`open_elastic_handle`、`open_keyword_index_async_with` 的 Elastic 分支，统一采用如下范式（与同文件 `open_vector_store` 一致）：

```rust
#[cfg(feature = "keyword-xxx")]
{
    /* 原有真实实现 */
}
#[cfg(not(feature = "keyword-xxx"))]
{
    let _ = (/* 借用参数以避免未使用警告 */);
    Err(/* 明确的“backend is not compiled”错误 */)
}
```

- 同步路径错误类型：`ApiError::execution("... enable wf-api/keyword-xxx")`
- 句柄构造错误类型：`wf_rag::RagError::keyword("...")`
- 仅在门控内使用的 `elastic_config_with` 加 `#[cfg(feature = "keyword-elastic")]`。

### 2.2 README 语义对齐

| 原表述（中/英） | 修正后 |
|----------------|--------|
| 带可配置退避的重试策略 / Retry policies with configurable backoff | 脚本节点内置的重试（可配置次数、延迟与指数退避）/ Built-in retries in script nodes |
| 失败策略（`retry`、`continue`、`fail`）/ Failure policies (`retry`, `continue`, `fail`) | 失败路由策略：通过 ERROR 边声明继续、挂起或中断（引擎协调器不做节点级重跑）/ Failure routing via ERROR edges (continue, suspend, or interrupt; the coordinator does not re-run nodes) |

---

## 3. 设计边界清单（核实为非缺陷，保留不改）

| 项 | 源码事实 | 为何不改 |
|----|----------|----------|
| 插件节点返回空 `next_node_ids` / metadata | `PluginNodeResult` 只有 `outputs`（`contributions.rs:23-25`）；路由由图边决定 | 契约如此，强行让插件覆盖路由会绕开图的校验与可达性 |
| Agent 收到子工作流/脚本/agent 结果信号仅记录 | `execution.rs:434-442` 仅 `tracing::debug!`；**修订**：结果真正走变量槽（`__trigger_*_result`），信号的 `result` payload 无读取方，三个 `publish_*_result` 与该 debug 分支构成空通道 | 功能上冗余但无害；是否删除或坐实为真实消费需产品决策，见第 6.1 节 |
| `WorkflowExecutionCallback::execute_agent_loop` 返回 unsupported | 该回调只承载 workflow；agent loop 由 `wf-runtime` 的 `CompositeExecutionCallback` 执行（`execution_callback.rs:80-110`）。**修订**：组合回调这层转发不冗余，但 `wf-agent/src/callback.rs` 的 `register_builtin_tools` 全仓无调用点、与 bootstrap 注册路径重复且会 last-wins 覆盖 | 路由是刻意职责边界；真正的冗余是死注册路径，建议删除，见第 6.2 节 |
| Trigger 多效果执行未实现 | load-time 校验主动拒绝 `allow_multi_effect`（`processor/trigger/template.rs:10-22`）。**修订**：`multi_scope_policy` / `dispatch_burst_limit`（`arbiter.rs:68-109`）已实现跨 scope 多赢家执行，与模板级 opt-in 语义重叠 | opt-in 未启用、绕过时 fail-safe 单赢家；两套"多效果"建模需统一，见第 6.3 节 |
| LLM 节点动态上下文注入 / 压缩策略未实现 | `handler/llm/messages.rs:181` 注释；已有基本 `transform_context.messages` 注入 | 压缩走独立管线（`docs/engine/context-compression.md`），不是节点内策略 |
| 压缩建议通道仅原生后端 | `docs/spec/plugin-forms.md:50` 贡献矩阵 | 沙箱承载 JSON 无网络，规范显式禁止；属能力不对称而非缺陷 |
| RAG 从点重建 source 列表未实现 | `wf-api/src/rag.rs:7` 文档说明；source 列表从持久化状态读 | 设计选择，迁移前的旧点保持不可见 |
| 对话树复杂度（8+9 模块） | `design-review.md` M4 | 产品取舍，非 bug；拆解会制造依赖环 |

---

## 4. 产品 / 架构决策（已决策并实现）

1. **对话树源码归属**：决定新建 engine 层 `wf-chat`，与 `wf-agent` 平级（T14）。此前"会成环"的判断源于把前端分派误当后端依赖；实际 `wf-chat` 只依赖 foundation / infra / wf-execution-shared / wf-tools，`wf-workflow` 与它无依赖边。
2. **前端 `turn.tool` 事件渲染**：决定保留帧并在树面板局部消费（T13）。它是只读工具轮的审计帧，与执行流 `tool_start` / `tool_end` 协议不同，不并入 `handleExecutionFrame`；若未来树 UI 下线，再连同该帧一起删。
3. **结果信号去留**：决定收敛（T10）。结果只写保留变量槽；删除三个发布器、三个信号变体及两端空消费分支，避免双写冲突。
4. **多效果语义统一**：决定统一到运行时限额层（T12）。模板级布尔与顺序声明整体删除；跨 scope 多赢家由 `multi_scope_policy` + `dispatch_burst_limit` 表达；域内多播因缺少顺序契约暂不引入。
5. **chat → workflow 依赖处置**：决定保留 `wf-api` 门面聚合，同时把 chat 领域能力放进 `wf-chat`（T15）。chat 执行链源码对 workflow 零引用，没有可去除的依赖；门面聚合与独立引擎包并不冲突。

> 原第 2 项 "workflow 引擎级 retry" 已在 T9 以复用 `FailurePolicyManager` 的低风险路径实现，不再属于待决策项。

---

## 5. 验证记录

- `cargo check -p wf-api --lib`（无 feature）：**Finished**，0 error（修复前 4 error）
- `cargo check -p wf-api --lib --features keyword-tantivy,keyword-elastic,rag-vector`：**Finished**
- `cargo check -p wf-workflow -p wf-api --lib`：**Finished**（T9 引擎级 retry 改动）
- 编译告警：修复过程中产生的 `elastic_config_with` dead_code 已通过加 `#[cfg]` 消除
- 测试：`rag::tests` 两种 feature 组合均 26 passed / 0 failed（T1/T8）
- 测试：`cargo test -p wf-workflow --lib retry` —— 7 passed / 0 failed（含 T9 新增 5 个重试/继承测试）
- 本轮（devs 编译服务器）：`cargo fetch --locked` + `cargo check --locked` 全工作区 **Finished**，0 error；新增告警只来自既有 `simvec` 弃用提示。
- 本轮（devs 编译服务器）：`cargo test --locked -p wf-core -p wf-workflow -p wf-agent -p wf-config -p wf-api --lib` —— 217 / 600 / 399 / 107 / 403 passed，合计 **1726 passed / 0 failed**（覆盖 T10、T11、T12 与首次归属调整）。
- 建立 `wf-chat` 后（devs 编译服务器）：`cargo fetch --locked` + 全工作区 `cargo check --locked` 再次 **Finished**，0 error；`cargo test --locked -p wf-chat -p wf-api -p wf-execution-shared --lib` —— wf-api 579 / wf-execution-shared 276 / wf-chat 35 passed，合计 **890 passed / 0 failed**。
- 宿主视图后（T16，devs 编译服务器）：全工作区 `cargo check --locked` **Finished**，0 error；`cargo test --locked -p wf-api -p wf-chat --lib` —— wf-api 579 / wf-chat 35 passed / 0 failed；修复了校验模块的一处未用导入告警。
- 本轮前端：`npm run check:preview` —— svelte-check **0 error / 0 warning**；前端按同步指南不在 devs 构建。

> 说明：早期编译环境 Rust `stable 1.100.1`（`rust-toolchain.toml` 写 `stable`），依赖下载使用本地 crates 镜像源以规避间歇性 502；本轮 devs 按指南执行 `cargo fetch --locked`。`wf-chat` 直接依赖 `blake3` / `wf-common`（树规则与手术操作），`wf-api` 不再需要 `blake3`；锁文件同步了新包与传递依赖元数据，无版本变更。

---

## 6. 第二轮复核：冗余辨析、前端消费与依赖归属

> 本节记录的是复核当时的源码事实（含当时的 `file:line`），处置结果已在 T10–T15 落地；行号以复核时刻为准。

### 6.1 agent 结果信号 debug 分支：功能上冗余，语义未闭环

- **事实链**：`handler/trigger/script_exec.rs:144-152` 与 `subworkflow.rs:344-346` 把结果**同时**写入变量槽 `__trigger_script_result` / `__trigger_subworkflow_result` 并 `publish_*_result`；`agent_runner.rs:248-250` 把 `__trigger_agent_result` 作为子执行默认 `result_variable`。真正消费结果的是**变量槽**（测试 `handler/trigger/tests.rs:148/435` 也从变量槽读取）。
- 信号的 `result` payload **无任何读取方**：agent 侧 `execution.rs:434-442` 只 `tracing::debug!`，workflow 侧 `error_branch_flow.rs:233-237` 显式忽略。即"发布 → 投递 → 打日志"三步构成空通道。
- **判断**：debug 本身开销可忽略，但把它描述为"结果经事件总线消费的观察位"与实际不符——它其实是"结果信号没有被消费"的占位符。第 3 节该行已据此修订。
- **处置（已实现：T10）**：采用收敛方案——删除三个发布器、三个信号变体及两端空消费分支，明确"结果只走变量槽"；未采用坐实方案，避免与变量槽形成双写边界。

### 6.2 CompositeExecutionCallback 路由：转发不冗余，死注册路径才冗余

- **层次事实**：`ExecutionCallback` trait（`wf-tools/src/callback.rs:160-260`）含 agent + workflow 两族方法；全局槽 `CALLBACK` 只放一个 `Arc<dyn ExecutionCallback>` 且 last-wins（`:267-276`）。`AgentLoopExecutor` 实现该 trait（`executor/callback_adapter.rs:29-103`，workflow 方法返回 unsupported），`WorkflowExecutionCallback` 反之（`execution_callback.rs:493-503`）。`CompositeExecutionCallback`（`wf-runtime/src/execution_callback.rs:79-198`）把每族方法转发给对应引擎，并在 query/cancel 上做 agent 优先、workflow 兜底。
- **判断**：组合回调这层转发**必要**——全局只能注册一个回调，两引擎各实现一半。第 3 节该行保留"职责边界"结论。
- **真实冗余**：`wf-agent/src/callback.rs:7-18` 的 `register_builtin_tools` 新建裸 `AgentLoopExecutor`（无共享 registry / signal bus / limits）并注册全局，但全仓**零调用点**（仅 `lib.rs:35` re-export 与文档 `docs/engine/agent/06-entrances.md:50` 提及）；真实生产路径是 `bootstrap/inner.rs:562-655` 手工构造完整 executor 并包进组合回调。两路径并存且 last-wins，若按文档误调 `register_builtin_tools` 会把组合回调降级为 agent-only，导致所有 workflow 工具退回 unsupported。
- **处置（已实现：T11）**：已删除 `register_builtin_tools` 与 `wf-agent/src/callback.rs` 模块，修正 `06-entrances.md` 为组合回调注册路径；executor 的 trait impl 与组合回调保留。

### 6.3 allow_multi_effect 职责与多效果语义统一

- **当前职责**：不是功能开关，而是"预留拒绝"守卫。定义于 `wf-types/src/trigger/template.rs:173-182`；load-time `validate_multi_effect`（`wf-config/processor/trigger/template.rs:10-22`）拒绝 `Some(true)` 和非空 `effect_order`；运行期 `listener.rs:230-236` 若校验被绕过则 warn 后仍执行单一赢家。API 由 `trigger/builder.rs:102-110` 暴露，经 `custom/register/triggers.rs:196-197` 复制。
- **相关配置分层**：模板级 `allow_multi_effect` / `effect_order`（均被拒）、`dispatch_mode`(Unique/BestWin) + `priority`（域内选唯一赢家）、`max_triggers`（触发预算）；运行时 `TriggerRuntimeLimits` 的 `dispatch_burst_limit`、`multi_scope_policy`(DropAll/KeepFirst)、`max_concurrent_actions`（`template.rs:38-64`）。
- **重复建模**：`MultiScopePolicy::KeepFirst` + `dispatch_burst_limit > 1`（`arbiter.rs:68-109` 与 `template.rs:79-99`）**已实现**跨 scope 多赢家执行（确定性排序 + warn-drop + 并发上限）。即"一个事件多效果"在运行时层已有真实机制，模板级 opt-in 是对同一概念的第二套建模，且 `effect_order: Vec<String>` 的元素语义（模板名 / `action_name()`）从未定义、无消费方。
- **处置（已实现：T12）**：已把"多效果"统一到运行时限额层——模板级 `allow_multi_effect` / `effect_order` 连同校验器与 builder 一并删除，`multi_scope_policy` + `dispatch_burst_limit` 是唯一入口；未引入 `FanOut` 第三态，域内多播需要独立顺序契约后再设计。

### 6.4 前端如何消费 `turn.tool`：当前实际无人消费

- **后端发布**：`conversation/events.rs:123-144` 的 `turn_tool` 发布 `EventType::ConversationTurnTool`，metadata 含 `turn_id` / `node_id` / `tool_name` / `call_id` / `success`；由只读工具轮 `turn.rs:539-550`（`generate_readonly_answer`）逐工具调用；`wf-server/api/conversation.rs:932` 映射为 SSE 帧 `turn.tool`。即它只在**对话树节点 step 的只读工具轮**产生，不是 agent loop / chat 执行链的帧。
- **主执行流的工具帧是另一套**：前端 `streamLoopRun`（`streaming.ts:68-94`）与 `streamChat`（`:115-133`）走 `handleExecutionFrame`（`stream-parser.ts:341-437`），识别 protocol 事件 `tool_start` / `tool_end`（`:379-398`），由 `chat-session.svelte.ts:978-980` 驱动 `chatStream.toolStart/toolEnd`。这套与 `turn.tool` 无关。
- **树会话流的订阅者不处理该帧**：`ChatTreeRail.svelte:38-50` 订阅 `/chat/sessions/{id}/stream`，`onFrame` 只对 `tree.changed` / `dirty.changed` / `turn.completed|failed|cancelled` / `step.completed|stopped` 调用 `fetchChatTree` 全量刷新；**无 `turn.tool` 分支**。全前端 `handleExecutionFrame` 的 `KNOWN_PROTOCOL_TYPES`（`stream-parser.ts:140-154`）也不含它。
- **判断与处置（已实现：T13）**：采用补消费方案——`ChatTreeRail.svelte` 直接处理 `turn.tool`，按 `call_id` / `turn_id` 局部渲染只读工具条目，不触发全量 `fetchChatTree`，也不并入执行流 protocol。删除帧的方案未采用，因为只读工具轮审计信息对树会话有用。

### 6.5 对话树如何处理：纯逻辑归属与前端消费

- **结构**：文档类型 `wf_types::ConversationTree` 在 `wf-types/src/conversation/tree.rs`；纯逻辑（`digest`/`dirty`/`projection`/`surgery`/`step`/`adopt`/`invariants`，约 2370 行）在 `wf-execution-shared/src/conversation_tree/`，文件头明确"pure logic, no IO"；IO / 编排在 `wf-api/src/conversation/`（9 文件，约 3100 行）。
- **消费者核实**：`wf-execution-shared/conversation_tree` 的纯逻辑仅被 `wf-api/src/conversation/*` 使用；`wf-tui/src/session_tree.rs:483` 的 `assemble_conversation_tree` 只用 `wf_types::ConversationTree` 直接遍历，不调用 shared 纯逻辑（`design-review.md:81` 的"唯一服务 wf-api"成立）。`wf-storage` 引用的是文档类型，非纯逻辑。
- **前端消费路径**：`ChatTreeRail.svelte` 通过 `fetchChatTree`（`streaming.ts:182-188`，GET `/chat/sessions/{id}`）拉全量快照 + `subscribeChatSession` 监听增量帧触发刷新；有 `attach/detach/graft/undo/edit/content/reparent/splice` 等 24 个端点的 schema，但前端 rail 目前只用了 fetch / step / cancel 三个。
- **判断与处置（已实现：T14 / T13）**：源码归属改为 `wf-chat/src/tree`，`test_support` 随模块迁移；chat 专属原语同步迁入 `wf-chat`，与 agent/workflow 形成平级引擎。前端保留 `turn.tool` 增量消费，其余树操作仍走全量快照。

### 6.6 chat → workflow 依赖：源码零依赖，仅 crate 级聚合

- **源码事实**：`wf-api/src/chat.rs`、`wf-chat/src/chat.rs`、`wf-api/src/conversation/*` 对 `wf_workflow` / `Workflow` 的引用为 **0**；两个 `chat.rs` 均无 workflow import。`conversation_tree` 纯逻辑同样零 workflow 引用。chat 执行链只用 `wf_execution_shared::{ChatSession, TurnAccumulator}`、`wf_llm`、`wf_storage`、`wf_types`（`wf-api/src/chat.rs:16-25`）。
- **依赖的真实位置**：在 **crate 级**——`wf-api/Cargo.toml:39` 依赖 `wf-workflow`（因为 wf-api 是汇聚五大引擎的 app 门面，workflow API 也在其中）；`ApiContext`（`infra/context.rs`）持 `trigger_state_registry` / `HandlerRegistry` 等 workflow 句柄（`:20-22/93/145`），但这些字段只被 workflow 路径使用，chat 路径未触碰。`ExecutionEventStream`（`infra/stream.rs`）也不含 workflow 类型。
- **前端分派不等于后端依赖**：`docs/engine/chat/03` 与 `chat-session.svelte.ts:596-602` 的 `runChat / runAgent / runWorkflow` 是**前端控制器按 `executionType` 选择不同 HTTP 端点**，不是后端 chat 模块内部转调 workflow。`design-review.md:80` 以"执行链分派 runWorkflow"为由论证 `wf-chat` 需反向依赖 workflow，该论据在源码层不成立（分派发生在前端，且 workflow 走独立 `/workflows/{id}/execute/stream`）。
- **判断与处置（已决策：T15）**：保持 `wf-api` 门面聚合，同时新建 `wf-chat` 承载 chat 领域能力；`conversation_session` / `middleware` 仍按共享性留在 shared，共用代码抽取已在既有改造中落地，无需重复。
