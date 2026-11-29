# 插件中间件与扩展点接线：分阶段实施方案

> 性质：实施计划（本阶段覆盖批次一至批次五），逐文件、逐项可勾选。
> 设计依据：`docs/plan/plugin-middleware-and-extension-wiring-design.md`（下称"设计文档"）。本文只写**改哪里、怎么改、怎么验**，不重复论证。
> 基线：`1617b93`（含 `llm-suite`、`simvec` 子模块），`cargo check -p wf-api -p wf-runtime -p wf-agent -p wf-workflow` 基线通过。
> 遵循 `AGENTS.md`：代码英文、文档中文、禁 `mod.rs`、严格 crate DAG、开发期不留兼容分支。

---

## 一、实施原则

1. **端口在共享层、实现在应用层、引擎不感知插件。** 引擎只调用 `wf-execution-shared` 的助手；插件类型不出现在 `wf-agent` / `wf-workflow` 的依赖里（沿用 `ToolApprovalHandler` 的既有做法）。
2. **单点唯一插入位置。** 每个注入点在代码里只有一个调用点；有并行路径（流式/非流式、批量/单发）时共用同一个函数，不各写一份。
3. **失败回退，不上抛。** 插件异常、超时、输出非法一律保留原值继续，`warn` 记录。这与"插件失败不得阻塞引擎"的既有策略一致，也修掉现状的 `?` 传播。
4. **每批独立提交、独立回滚。** 批次之间靠"未接线时端口返回原值"解耦；回滚等于把助手置空。
5. **不新增并行机制。** 不新造信封 DSL、不新造事件总线、不新增权限大类；能删的空壳直接删。

---

## 二、批次总览

| 批次 | 内容 | 主要 crate | 依赖 | 验收 |
|---|---|---|---|---|
| 一 | 端口与词表 | `wf-execution-shared`、`wf-types`、`wf-plugin`、`wf-api`、`wf-runtime` | — | 工作流首尾可改写且生效；插件报错时执行成功；旧阶段名加载失败 |
| 二 | LLM 点 | `wf-execution-shared`、`wf-agent`、`wf-workflow`、`wf-api` | 一 | 四种用途都过同一助手；流式与非流式一致；非法改写被拒并回退 |
| 三 | 工具点 | `wf-agent`、`wf-workflow` | 一、二 | 改写后参数出现在审批请求里；schema 不合格被拒；失败状态不可被改成成功 |
| 四 | 节点点 | `wf-workflow` | 一 | 节点配置改写生效；`AGENT_LOOP` 内部 LLM 点用途标记正确 |
| 五 | CLI 点（改为删除） | `wf-types`、`wf-plugin` | 一 | 四个 CLI 阶段注册失败且说明原因 |

---

## 三、批次一：端口与词表

### 3.1 契约与端口

**新增** `crates/engine/wf-execution-shared/src/middleware.rs`（与 `approval.rs` 平级）：

| 项 | 内容 |
|---|---|
| `MiddlewarePurpose` | `chat` / `agent_iteration` / `workflow_node` / `title` / `recap` / `readonly_tool_round` / `single_shot` / `cli`；进信封，供插件按用途分流 |
| `MiddlewareEnvelope` | `point` + `purpose` + `attempt` + `body`；`to_payload()` 生成 `{point, purpose, attempt, body}`，即插件看到的 JSON |
| `MiddlewarePort` | 唯一方法 `apply(&envelope) -> Result<Value, MiddlewareError>`，返回改写后的 `body` |
| `MiddlewareChain` | `Option<Arc<dyn MiddlewarePort>>` 的轻包装：`is_empty()` 快速跳过、超时/异常/非法统一回退、`applied` 标志供审计 |

关键点：**链编排留在插件层**（`ContributionManager::run_middleware` 的洋葱链不动），宿主只消费最终 `body`。因此宿主不需要理解多插件优先级，新增插件不改引擎代码。

`MiddlewareChain::run` 的契约：

- 无端口或无注册处理器 → 原值返回，`applied = false`，零开销；
- 端口返回 `Err` → `warn!` + 原值返回，`applied = false`；
- 端口返回 `Ok(body)` 且与原值不同 → `applied = true`；
- 返回值必须是 JSON 对象且含 `body` 键，否则按回退处理。

### 3.2 词表收敛

**修改** `crates/foundation/wf-types/src/enums.rs`：删除 7 个变体及字符串映射。

| 删除 | 替代 |
|---|---|
| `BeforeRetrieval` / `AfterRetrieval` / `BeforeFusion` / `AfterRerank` | 检索九件套（路由选择、后处理、检索建议） |
| `OnError` | 工作流错误分支 + `ON_ERROR` 钩子 |
| `OnCheckpoint` / `OnResume` | 检查点策略 + 钩子的检查点触发 + `apply_on_resume_variable_injections` |

保留 8 个：工作流首尾 2 + 节点 2 + LLM 2 + 工具 2。

清单里写旧阶段名 → 注册失败，错误信息给出替代项。实现方式：`From<&str>` 仍把未知名字保留为 `Other`（便于诊断与回显），但 `MiddlewarePhase::validate_registration()` 在注册期拒绝一切非分发点：旧名字走 `removed_phase_hint` 给替代机制，纯未知名字给 8 个可注册点清单。

### 3.3 权限门控

**修改** `crates/infra/wf-plugin/src/contributions/validation.rs`：新增能力表 `required_permission_for_phase(phase) -> Option<PluginPermission>`。

| 阶段 | 要求 |
|---|---|
| `before/after-llm-invocation` | `llm` |
| `before/after-tool-execution` | `tool` |
| `before/after-node-execution`、`before/after-workflow-execution` | 无（与"贡献工作流"同级：这类插件本来就能定义含节点的图） |

**修改** `crates/infra/wf-plugin/src/contributions/manager/registry.rs`：`start_registration_with_permissions(plugin_id, permissions)`，把声明权限记进注册会话；`start_registration` 保留为"零权限"入口（测试与内置注册用）。

**修改** `crates/infra/wf-plugin/src/contributions/manager/registrar.rs`：`register_middleware` 在注册期按能力表校验，缺权限 → `PluginError::InvalidContribution`，错误信息说明"缺哪个权限、哪个阶段"。

**修改** `crates/infra/wf-plugin/src/engine/lifecycle.rs`、`engine/plugin_config.rs`：注册会话改传清单权限（生产路径唯一入口）。这样 Lua / Native / Wasm 三后端共用一处门控，修掉"沙箱可改写但零校验"。

### 3.4 接线

| 文件 | 改动 |
|---|---|
| `wf-api/src/infra/handler_chain.rs` | 删 `PluginMiddlewareBridge`；`PluginHandlerSource` 增 `middleware_port() -> Option<Arc<dyn MiddlewarePort>>`（默认 `None`） |
| `wf-api/src/infra/context.rs` | `run_middleware` 改为 `middleware_chain()`，去掉 `?` 传播 |
| `wf-runtime/src/plugin_bridge/handler_source.rs` | 实现 `middleware_port()`：包一层 `ContributionManager`，把信封转 JSON 交给洋葱链，取回 `body` |
| `wf-api/src/workflow/workflow_execution/lifecycle.rs` | 首尾两点改为消费返回值：`before` 改写工作流输入（写回 `options.input`），`after` 改写最终输出 |

顺序约束（写进代码注释，只描述意图）：预处理 → **中间件改输入** → `WORKFLOW_BEFORE` 钩子 → 执行 → `WORKFLOW_AFTER` 钩子 → **中间件改输出**。

### 3.5 验收

- 插件在 `before-workflow-execution` 改写 `input.title` → 首节点读到改写后的值；
- 插件在任意点返回错误 → 执行成功、日志有回退、返回值等于原值；
- 清单写 `on-checkpoint` → 加载失败且错误信息指向替代机制；
- 无 `llm` 权限的插件注册 `before-llm-invocation` → 注册失败。

---

## 四、批次二：LLM 点

**新增** `wf-execution-shared/src/middleware/llm.rs`（`middleware` 目录下，禁 `mod.rs` → 用 `#[path]` 声明，与仓库既有做法一致）：

| 函数 | 职责 |
|---|---|
| `apply_llm_request(chain, purpose, attempt, &LlmRequest) -> (LlmRequest, bool)` | 序列化请求 → 过点 → 校验 → 反序列化；校验失败即回退原值 |
| `apply_llm_response(chain, purpose, attempt, &Message, &LlmResultMeta) -> Message` | 只允许改正文文本；工具调用列表只读 |
| `validate_request_body(&Value) -> Result<(), String>` | 消息非空、工具调用与结果配对、system 段在首位、工具名在声明集合内 |

插入点（每处一行，共用同一助手）：

| 路径 | 文件 |
|---|---|
| agent 非流式 | `wf-agent/src/coordinator/iteration/llm_call.rs`（`blocking_llm_call`） |
| agent 流式 | `wf-agent/src/coordinator/iteration/streaming.rs`（`stream_llm_call`） |
| 工作流 LLM 节点 | `wf-workflow/src/handler/llm.rs` 及其 `llm/` 子模块（节点内工具循环每轮都过） |
| 会话直通 | `wf-api/src/chat.rs`；标题/纪要/单次调用走 `wf-api/src/llm.rs` 的漏斗 |

所有权处理：`request` 入参是 `&LlmRequest`，链非空时克隆一次（空链不克隆）；改写后持有所有权再发，审计落库用改写后的请求。

流式与非流式共用 `apply_llm_request`，禁止各自实现——否则流式绕过中间件。

**验收**：同一插件在 chat / agent_iteration / workflow_node / title 四种用途下被调用且 `purpose` 正确；移除 `tool_calls` 但保留结果 → 请求被拒、回退原值、告警一条。

---

## 五、批次三：工具点

**新增** `wf-execution-shared/src/middleware/tool.rs`：

| 函数 | 职责 |
|---|---|
| `apply_tool_arguments(chain, tool_name, tool_call_id, &str) -> (String, bool)` | 参数 JSON 字符串整形；返回非对象或非法 JSON 即回退 |
| `apply_tool_result(chain, tool_name, ok: bool, &str) -> String` | 只改结果正文；`ok` 变化被忽略（失败不能改成成功） |

顺序（写死，注释只描述意图）：解析参数 → **中间件改写参数** → 审批（展示改写后的参数）→ 审批编辑参数复检 → `BEFORE_TOOL_CALL` 钩子门控 → 执行 → **中间件改结果** → `AFTER_TOOL_CALL` 钩子 → 落库。

| 路径 | 文件 | 说明 |
|---|---|---|
| agent 批量（顺序/并行） | `wf-agent/src/coordinator/tool.rs`（`execute_sequential` / `execute_parallel` 的公共前置） | 改写只实现一份，插入在审批之前 |
| agent 流式单发 | 同文件 `execute_single_tool_for_stream` | 复用同一函数 |
| 工作流 LLM 节点工具循环 | `wf-workflow/src/handler/llm/tool_exec.rs` | 工作流有自己的循环，不能只改 agent |

**验收**：插件把 `path` 改成白名单外路径 → 审批请求里展示的是改写后的路径；改写结果不是合法 JSON → 回退并告警；插件试图把 `ok: false` 改成 `true` → 无效。

---

## 六、批次四：节点点

**修改** `crates/engine/wf-workflow/src/coordinator/node.rs`（`execute_node`，单节点调度唯一漏斗）：

| 位置 | 允许改写 | 硬约束 |
|---|---|---|
| `BEFORE_EXECUTE` 钩子之前 | `node_config` 的运行时可变部分（模型档案、提示变量、超时）、注入变量 | 不改 `node_id` / `node_type` / 拓扑 |
| `AFTER_EXECUTE` 钩子之后 | 输出变量的映射视图 | 不改节点状态、耗时、错误分类 |

注入变量写入 `ctx.variables` 时只允许新增/覆盖已声明变量，`readonly_variables` 里的名字跳过（与 `VARIABLE` 节点同一条规则）。

**验收**：插件改写 LLM 节点的 `model_profile` → 该节点用新档案；插件在 `after-node` 返回非对象 → 回退；`AGENT_LOOP` 节点内部的 LLM 点 `purpose` 为 `agent_iteration` 而非 `workflow_node`。

---

## 七、批次五：CLI 点（实施结论：删除）

**结论先行**：四个 CLI 阶段删除，不接线。这是设计文档 4.4 预留的备选路径，实施时确认它是唯一正确的一条。

依据（都在代码里）：

| 事实 | 证据 |
|---|---|
| CLI shell 是纯客户端，不带运行时 | `wf-mini` / `wf-tui` / `wf-headless` 的 `Cargo.toml` 不依赖 `wf-api` / `wf-runtime`，只依赖 `wf-client` |
| 本地插件只允许声明式贡献，从不执行插件代码 | `local_plugins.rs` 模块文档："Nothing here executes plugin code: the manifest entry point is never consulted, no script runtime starts" |
| 因此 CLI 中间件只能回服务器跑 | 每个输入批都要一次往返；这是新接口（server route + client 方法 + shell 管线），不是"接线" |

留四个声明点而无人分发，正是本轮要消灭的空壳。所以：

- 删除 `MiddlewarePhase` 的 `BeforeCliDispatch` / `BeforeSlashExpand` / `AfterSlashExpand` / `OnCompletionRequest` 及字符串映射；
- `removed_phase_hint` 给出这四个名字的删除原因（"CLI 输入整形需要逐输入批回服务器，shell 插件按设计只声明式"），注册时即可读；
- `CliInputOutcome` / `parse_cli_input_outcome` / `apply_cli_input_chain` 保留：它们是无宿主依赖的协议辅助函数，将来有输入批接口时直接复用。

**将来接入的前置条件**（不在本阶段）：一个"输入批"接口（一次请求携带一批输入事件，避免逐键往返）＋ `cli_ui` 权限门控＋接管语义的服务端校验。

**验收**：清单写任一个 CLI 阶段名 → 注册失败，错误信息说明删除原因。

---

## 八、回归与验证

| 维度 | 用例 |
|---|---|
| 空链一致性 | 中间件全空时，chat / 树 / agent / 工作流四形态行为与改前逐字节一致（快照比对） |
| 单点语义 | 每点三条：正常改写、短路、失败回退 |
| 顺序 | 工具点改写值出现在审批请求里；审批编辑后再过复检；钩子否决时改写不执行 |
| 协议 | 移除工具调用留结果、system 不在首位、工具名未注册 → 均被拒并回退 |
| 权限 | 无 `llm` 注册 LLM 点被拒；无 `tool` 注册工具点被拒；CLI 点要 `cli_ui` |
| 兼容 | 旧阶段名（`on-checkpoint`、`before-cli-dispatch` 等 11 个）注册失败且信息可操作 |

验证命令：`cargo check --workspace` 后按 crate 跑 `cargo test -p wf-execution-shared -p wf-plugin -p wf-agent -p wf-workflow -p wf-api -p wf-runtime -p wf-cli-shared`。

---

## 九、本阶段不做的事

- 批次六（悬空权限位、双轨互斥、会话轮次门控、记忆后端、压缩顾问、REST 工具显式化）：方案已在设计文档第七节，等本阶段收口后另起。
- CLI 输入整形的端到端接入：需要先有"输入批"接口，见第七节。
- `PLUGIN_MIDDLEWARE_APPLIED` 审计事件与 `middleware_fallback_total` 指标：需要新增事件类型与指标收集器，单独成批，避免与本阶段的行为改动混在一起。本阶段以 `applied` 标志 + `warn` 日志替代，接口已按"可审计"预留。
- 中间件缓存断点指标（KV-cache）：同上，归入可观测批次。

---

## 十、实施记录（本轮已完成 批次一 ~ 五）

### 10.1 落地清单

| 批次 | 状态 | 关键落点 |
|---|---|---|
| 一、端口与词表 | 完成 | `wf-execution-shared/src/middleware.rs`（端口、信封、链、回退、进程级安装）；`wf-types/src/enums.rs` 词表 19 → 8 + `validate_registration` + `removed_phase_hint`；`wf-plugin` 注册期能力表与权限会话；`wf-api` 端口化 (`middleware_chain()`)；`wf-runtime` 端口实现 + `install_middleware_port` |
| 二、LLM 点 | 完成 | `middleware/llm.rs`（`apply_request` / `apply_response` / `validate_request_body` / `text_fingerprint`）；agent 阻塞与流式、工作流阻塞与流式、`wf-api` 直通调用、chat 与对话轮次的请求侧 |
| 三、工具点 | 完成 | `middleware/tool.rs`；agent 顺序/并行/流式单发三入口共用 `shape_tool_arguments` + `shape_tool_result`；工作流 `execute_tool_call` |
| 四、节点点 | 完成 | `NodeCoordinator::apply_node_input_middleware` / `apply_node_output_middleware`，插在 `BEFORE_EXECUTE` 之前、输出结算之后 |
| 五、CLI 点 | 改为删除 | 见第七节：四个阶段删除，`removed_phase_hint` 说明原因 |

### 10.2 与设计文档的差异（都是实施中确认的，不是妥协）

| 项 | 设计写法 | 实际做法与原因 |
|---|---|---|
| 链的注入方式 | 逐层构造函数传参 | **进程级安装**（`install_process_port`）。agent executor 在插件引擎之前构建、workflow coordinator 每次执行新建，逐层传参要改 6 个构造函数；仓库已有同类先例（`set_process_compaction_limits`）。`ExecutorContext` / `NodeExecutionContext` 仍保留 `middleware_chain` 字段，便于单次执行覆盖（测试用 `none()`） |
| 权限门控位置 | 未指定 | 放在 `wf-plugin` 注册期。Lua / Native / Wasm 三个后端共用 `RegistrarGuard::register_middleware`，一处门控覆盖全部，顺带修掉"沙箱可改写、零校验" |
| 会话响应整形 | 两端都做 | 只做请求侧。响应侧要同时重算 `MessageRef.hash`（否则树误判脏），属会话批次 |
| 审计事件 / 指标 | `PLUGIN_MIDDLEWARE_APPLIED` + `middleware_fallback_total` | 未做。需要新增事件类型与指标收集器，单列批次；本轮以 `MiddlewareRun::applied` + `warn` 日志替代，接口已按"可审计"预留 |
| CLI 四点 | 保留并接线 | 删除。理由见第七节 |

### 10.3 验证

| 项 | 结果 |
|---|---|
| `cargo check --workspace` | 0 error |
| `cargo test -p wf-types -p wf-execution-shared -p wf-plugin -p wf-agent -p wf-workflow --lib` | 1252 passed, 0 failed |
| `cargo test -p wf-api -p wf-runtime --lib` | 764 passed, 0 failed |
| 新增用例 | 词表（8 点往返、11 个旧名拒绝）、权限（缺权限拒绝 / 有声明的放行）、端口翻译（信封往返 / 未注册点 / 旧布尔协议 / 进程级安装端到端）、LLM 双点接线（网关收到改写后请求 + 回复落库为改写文本）、工具顺序（改写值进入审批提示）、工具结果（只改文案）、节点输入/输出与回退 |

新增加载点测试的位置：`wf-agent/src/coordinator/iteration/tests.rs::middleware_shapes_both_llm_points_of_an_iteration`、`wf-agent/src/coordinator/tool/test.rs::test_middleware_arguments_reach_the_approval_prompt`、`wf-workflow/src/coordinator/node.rs` 测试模块、`wf-runtime/src/plugin_bridge/handler_source.rs` 测试模块。

### 10.4 后续（批次六与观察项）

- 批次六六个扩展任务已按 `docs/plan/plugin-extension-batch-six-design.md` 完成（两处按代码事实改判：压缩顾问不新增通道，记忆后端先做 trait 与端口）。
- 审计事件与指标、KV-cache 断点指标：独立批次。
- 会话响应整形 + 哈希重算：随会话轮次门控一起做。
- CLI 输入批接口：需要服务端路由 + 客户端方法 + shell 管线，单独立项。
