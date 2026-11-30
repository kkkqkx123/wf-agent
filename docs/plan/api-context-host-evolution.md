# ApiContext 宿主视图演进方案

> 对象：`wf-api` 的 `ApiContext` 与 agent / workflow / chat 三个能力的执行装配。
> 性质：设计方案 + 本轮实施范围。遵循 `AGENTS.md`：只改原模块，不新建并行模块，不保留历史兼容分支。

---

## 1. 现状与问题

`ApiContext` 是 `wf-runtime` 在启动时一次性装配的**应用组合根**：存储、注册中心、事件总线、LLM 网关、工具注册表、插件贡献源、持久化、RAG 句柄、retention、user_git 等都由它持有。这个定位是必要的——管理面 API 需要统一取依赖，拆掉它会把几十个句柄散传到每个函数签名。

问题不在“是否有 `ApiContext`”，而在**装配动作分散**：

- `wf-api/src/agent/agent_execution.rs::coordinator()` 手工把 `ApiContext` 的 event bus、hook registry、metrics、checkpoint store、state manager 等映射成 `AgentLoopCoordinator`。
- `wf-api/src/workflow/workflow_execution/lifecycle.rs` 的两个执行入口各自把 `ApiContext` 映射成 `ExecutorContext`；其中一处接了 hook registry，另一处漏接。
- chat / conversation 路径自行取 `middleware_chain()`、hook registry 与 event bus 发钩子。

这类重复映射容易漂移：新增共享句柄时，有的路径接、有的路径漏。T9 的嵌套 retry 继承问题也来自“每个执行上下文各自装配”。

## 2. 设计结论

**不统一上下文类型，只统一装配入口。**

- 保留 `ApiContext` 作为 app 组合根，不把它搬进 engine，也不与 `ExecutorContext` / `AgentLoopCoordinator` 合并。它们的生命周期与职责不同：应用级、单次执行级、单 loop 级。
- 公共能力继续收敛在 `wf-execution-shared`：事件总线、hook registry、middleware chain、工具注册表、资源注册中心、内部信号总线、checkpoint scope、state manager。
- 在 `wf-api` 内引入三个**宿主视图**（host view）：`AgentHost` / `WorkflowHost` / `ChatHost`。视图借用 `ApiContext`，不持有第二份状态，因此 builder 方法替换句柄后视图立即反映最新装配。
- 每个视图只暴露该能力真正用到的句柄与装配方法；不复制 `ApiContext` 的全部字段。

## 3. 宿主视图边界

### `AgentHost`

- 句柄：LLM 网关、工具注册表、checkpoint store、事件总线、agent loop registry、state manager、metrics、hook registry、file checkpoint manager。
- 装配方法：`coordinator()`，集中构造 `AgentLoopCoordinator`。
- 调用方：`agent_execution.rs` 的 `coordinator()` 改为委托。

### `WorkflowHost`

- 句柄：事件总线、工具注册表、资源注册中心、metrics、hook registry、state manager、handlers、plugin handlers。
- 装配方法：`wire(ExecutorContext) -> ExecutorContext`，统一注入资源注册中心、metrics（含执行启动记录）与 hook registry。
- 调用方：`workflow_execution/lifecycle.rs` 的两个入口先构造单次执行上下文，再交给 `wire`；per-run 字段（retry policy、hierarchy、variables、tool approval、checkpoint）仍由调用方设置。

### `ChatHost`

- 句柄：hook registry、事件总线、middleware chain、校验入口。
- 装配方法：`fire_hook(...)`、`middleware_chain()`、`validate_input(...)`。
- 调用方：`chat.rs`、`conversation/turn.rs`、`title.rs`、`recap.rs`。
- `ChatHost` 是后续把会话编排迁往 `wf-chat` 时的端口雏形；该视图已先于文档变为引擎间端口（类型位于 `wf-chat`，由 `ApiContext::chat_host()` 装配）；会话编排仍留在 `wf-api`，这是有意为之的分层，见第 7 节。

## 4. 本轮实施范围

已实现：

1. 新增 `wf-api/src/infra/hosts.rs`，定义三个借用视图与装配方法；`ApiContext` 提供 `agent_host()` / `workflow_host()` / `chat_host()`。
2. agent 的 coordinator 构造逻辑迁移到 `AgentHost`，原入口改为单行委托。
3. workflow 的两个执行入口统一经 `WorkflowHost::wire`，补齐此前一处漏接的 hook registry。
4. chat 钩子发射与输入校验统一经 `ChatHost`；chat 执行链、tree 编排与原语仍按既有边界留在 `wf-api` / `wf-chat`。

未实施（触发条件见第 5 节）：

- 把 `ExecutionTaskRegistry`、`PersistenceLayer` 等 app 基础设施移入 host 自有字段并删除 `ApiContext` 的对应字段。
- 把 `conversation/*` 编排整体迁入 `wf-chat`，让 `ChatHost` 变成 crate 间端口。
- 为 `ApiContext` 增加 signal bus 并统一注入三个引擎（需先扩展 `wf-runtime::Runtime` 的装配字段）。

## 5. 后续触发条件

- 出现第二个宿主（CLI/desktop 直接嵌入 chat / workflow 编排）时，把相应 host 视图升级为 crate 间端口，并把编排迁入引擎。
- 再次出现“某个共享句柄只接了一半引擎”的事故时，把 host 视图从借用改为持有，并让 `ApiContext` 只保留 app 专属服务。
- host 视图若退化为对 `ApiContext` 字段的逐项镜像，说明拆分没有收益，应停止继续拆分。

## 6. 验证

- `cargo check --locked` 全工作区。
- `cargo test --locked -p wf-api -p wf-chat --lib`：wf-api 579 passed / wf-chat 35 passed，0 failed。
- `cargo check --locked` 全工作区：Finished，0 error；除既有 `simvec` / `wf-rag` 提示外无新增告警。
- 前端不受影响，沿用 `npm run check:preview`。

## 7. 架构视角增补计划

以下四项从减少装配漂移与误用角度判定为必要，不等待第 5 节的第二个宿主出现；只改原模块，不新增并行模块，不保留兼容分支。

### 7.1 Workflow 装配闭环

现状是三段式分散装配：两个入口先手写 `ExecutorContext::new`（事件总线、工具注册表），再调 `WorkflowHost::wire`（资源注册中心、metrics、hook registry），最后手写 `WorkflowCoordinator::new` 链（handlers、plugin handlers、state manager、entity、hooks），另加 `attach_host_tool_approval` 与输入输出 middleware 改写。新增共享句柄必然重演 hook registry 式漏接。

计划是把主机级句柄收敛到 `WorkflowHost`：新增按单次执行装配上下文与装配 coordinator 的方法，`lifecycle.rs` 两个入口只保留 per-run 部分（retry policy、hierarchy、variables、checkpoint 开关、hooks）。middleware 的输入输出改写也随之进入视图，调用方不再自选 phase 与 purpose。

### 7.2 Agent 审批回退收敛

现状是同一主机默认审批策略有两份实现：agent 侧 `coordinator_for` 的回退与 workflow 侧 `attach_host_tool_approval`。计划是把回退收敛到 `AgentHost` 的按次装配方法内，`agent_execution.rs` 只传 per-run 参数。

### 7.3 Chat 门面补齐

现状是 `ChatHost` 持有 middleware chain 但从未被读取，`chat.rs`、`conversation/turn.rs`、`llm.rs`、`lifecycle.rs` 各自直取 `ctx.middleware_chain()` 并自选手册 purpose（Chat、SingleShot、ReadonlyToolRound），选错 purpose 不会有编译期反馈。计划是 chat 侧统一经 `ChatHost` 取链或直接提供按目的封装的成形方法，workflow 侧经 `WorkflowHost` 封装输入输出改写；二选一地消除死字段：使用它或删除它，本计划要求使用它。

### 7.4 Signal bus 统一注入

现状是 `wf-runtime` 已持有进程级广播总线并用于 trigger 子系统与回调，而 `ApiContext` 直接发起的执行一律 `signal_bus=None`；同一 coordinator 出现两种控制语义，发往直接执行的目标信号会被静默丢弃。计划是给 `ApiContext` 增加可选信号总线（缺省 None，保持测试与嵌入行为不变），`wf-runtime` 启动时注入，`AgentHost` 与 `WorkflowHost` 按 metrics 与 hook registry 的既有模式统一注入。

### 明确不做

- 不把 `ExecutionTaskRegistry`、`PersistenceLayer` 移入 host：二者属应用生命周期（关闭时 abort、bridge 重启），非单次执行装配，移入会制造双重 owner。
- 不把 `conversation/*` 编排迁入 `wf-chat`：会迫使引擎依赖存储与会话形态，倒置应用到引擎的方向；保持原语与树规则在 `wf-chat`、编排在 `wf-api` 的现有分层，只补齐 `ChatHost` 门面。
- 不合并 `ApiContext` 与 `ExecutorContext` 与 `AgentLoopCoordinator` 类型：应用级、单次执行级、单 loop 级生命周期不同，合并只会扩大误用面。
