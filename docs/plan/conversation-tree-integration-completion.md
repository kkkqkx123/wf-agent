# 对话树集成补全：任务清单与修改方案

> 对象：最近一次提交 `add tree integration` 后的集成状态。
> 范围：对话分支树（会话树）在 server / OpenAPI / web-app / preview / TUI 的接线完整性。
> 结论先行：后端与契约基本完整；Web 端最小闭环可用；TUI 只读装配未接线；preview 完全没有对话树接口与事件流。

## 一、现状核对

| 区域 | 状态 | 事实 |
| --- | --- | --- |
| server 路由 | 完整 | 24 个树会话端点已注册，OpenAPI 与 `schema.d.ts` 路径一致 |
| server 文档 | 有缺口 | `docs/app/server/11-chat.md` 漏 `/undo`，操作数写 38，实际 39 |
| 会话列表契约 | 弱类型 | `session_shape` 在运行时返回，但 summaries 的 OpenAPI 响应仍是泛型 `Value`，生成类型里没有该字段 |
| web-app 服务层 | 完整 | 24 个端点全部有封装，事件帧解码齐全 |
| web-app UI | 最小可用 | 快照、路径、脏标、单步/顺序重算、部分手术有入口；`insert-before`/`reparent`/回复改写等无控件 |
| TUI | 未接线 | `assemble_conversation_tree` 无调用；`request_session_tree` 仍只装配线性历史 |
| preview | 未覆盖 | 无 chat/tree mock 路由与 fixture；`loopSummary` 不含 `session_shape`；fetch 事件流未 mock；覆盖率守卫看不到动态路径 |

## 二、任务清单

### T1 文档补齐（低风险）

- `docs/app/server/11-chat.md` 增加 `/api/v1/chat/sessions/{id}/undo` 行，操作数改为 39。
- 本文件作为本轮补全的任务与验收记录。

验收：文档端点数量与 `openapi.json` 的 chat tag 操作数一致。

### T2 preview 对话树数据与路由（核心）

新增：

- `apps/web-app/src/lib/fixtures/conversationTree.ts`
  - 一条完整的树会话快照：节点（含分支、脏节点、标签）、graft 池、脏清单、活跃叶。
  - 活跃叶的路径投影（user / reply 消息），供 transcript 渲染。
- `apps/web-app/src/lib/api/mock/conversation-tree-state.ts`
  - 会话内可变状态：快照、路径、在飞轮次、步进作业。
  - 纯函数式读写：创建/删除会话、追加轮次、完成/取消轮次、设置叶子、删除节点、insert/splice/reparent/content/edit/reply/discard/restore/acknowledge/undo、detach/attach。
- `apps/web-app/src/lib/api/mock/routes/conversation-tree.ts`
  - 注册 24 个 `/api/v1/chat/sessions...` 路由，返回与真实后端一致的 snake_case 形状。
  - 写操作推进 `version`，让前端 `if_version` 与刷新逻辑可演示。

修改：

- `apps/web-app/src/lib/api/mock/registry.ts`：注册 conversation-tree 路由。
- `apps/web-app/src/lib/api/mock/routes/agent-loops.ts`：`loopSummary` 输出 `session_shape`。
- `apps/web-app/src/lib/fixtures/agentLoops.ts`：给 chat 会话补 `shape: 'tree'`（或新增一条树会话 fixture），让预览能进入树视图。

验收：preview 打开 chat 页选择一个树会话，树画布、路径 transcript、脏标、graft 池可渲染；创建新树会话、发送、单步、手术均不 404。

### T3 preview 事件流（核心）

新增：

- `apps/web-app/src/lib/api/mock/stream.ts`
  - 在 preview 启动时接管受控的 `window.fetch`：
    - `GET /api/v1/chat/sessions/{id}/stream`：先发 `session.snapshot`，有在飞轮次时发 `turn.started`、分段 `turn.delta`、`turn.usage`、`turn.completed` 与 `tree.changed`。
    - `POST /api/v1/chat/stream`、`/agent-loops/{id}/stream`、`/workflows/{id}/execute/stream`：发一段可预期的 `llm_delta` + `usage` + `completed`，让 linear chat / agent / workflow 发送在 preview 中可见。
    - `GET /api/v1/executions/{id}/error-analysis/stream` 与 `/agent-loops/{id}/attach`：正常空流，避免落到 SPA fallback。
  - 非流式请求继续走真实 fetch（preview 下不会发生）。

修改：

- `apps/web-app/src/lib/api/client.preview.ts`：在安装 PTY mock 后调用 `installMockStreamFetch()`。

验收：树会话发送后能看到流式增量并收敛；linear chat 发送不再“无反应”。

### T4 preview 回归测试（核心）

新增：

- `apps/web-app/src/lib/api/mock/conversationTree.test.ts`
  - 用 preview client 依次调用 24 个树服务函数，断言形状正确、无抛错。
- `apps/web-app/src/lib/api/mock/stream.test.ts`
  - 直接测试 `streamFrames`：树会话快照/轮次帧、chat 帧、未知路径返回 `null`。

修改：

- `apps/web-app/src/lib/api/mock/coverage.test.ts`
  - 保留字面量扫描；补注释说明 `request()` 与流式路径由 domain 测试负责，避免“100% 覆盖”的假象。

验收：上述测试可在 `npm test` 下通过；新增树接口不再依赖人工走查。

### T5 TUI 树会话只读装配（核心）

修改：

- `crates/app/cli/wf-tui/src/session_tree.rs`
  - 新增 `conversation_tree_from_snapshot`：把 `GET /chat/sessions/{id}` 的节点视图还原为 `wf_types::ConversationTree`（虚拟根、父边、序号、删除标记、活跃叶）。
  - 新增 `messages_from_path`：把 `/path` 投影中的 `message` 反序列化为 `Message`，按 id 建索引。
  - `assemble_conversation_tree` 增加脏节点集合：`*` 标记活跃叶，`~` 标记脏节点。
- `crates/app/cli/wf-tui/src/tui/tab_branch.rs`
  - `request_session_tree` 先尝试树会话读取：snapshot + path + dirty，成功则调用 `assemble_conversation_tree` 并返回；失败（线性会话返回 409）再回落到现有线性装配。
- `crates/app/cli/wf-tui/src/session_tree/test.rs`：补快照还原与脏标记的纯函数用例。

验收：打开树会话的树浏览器显示真实分支与活跃叶；线性会话行为不变。

### T6 Web 树面板补齐手术入口（中风险）

修改：

- `apps/web-app/src/lib/components/chat/TreeSessionInspector.svelte`
  - 增加 `Insert before`（复用文本域）、`Reparent`（父节点下拉）、`Write reply`、`Discard reply`、`Restore reply`、`Delete session`。
  - 保留现有按钮与禁用条件，写操作统一走 `TreeSessionStore`。

验收：服务层的全部树写操作至少有一个 UI 入口；现有最小操作不受影响。

### T7 契约类型补强（可选，后续）

- 为 `/agent-loops/summaries` 与 `/agent-loops/{id}/summary` 定义具体响应 schema，使 `session_shape` 进入 `schema.d.ts`，移除前端手写 DTO 的隐式契约。
- 本轮不改，避免为泛型响应引入重复 DTO。

## 三、实施顺序

1. T1 文档。
2. T2 fixtures / state / routes，注册路由。
3. T3 流式 fetch mock。
4. T4 测试。
5. T5 TUI 装配。
6. T6 Web 面板。
7. 静态检查与结果记录。

## 四、边界与不做

- 不新增后端端点，不改变 tree 的持久化与语义。
- preview 的流是演示流，不模拟真实模型与工具执行。
- 不补齐拖拽式手术；TUI 仍为只读。
- 不修改 summaries 的 OpenAPI 泛型响应（T7 留作后续）。

## 五、验证口径

- `apps/web-app`：`npm test` 覆盖新增的树域与流式测试；`npm run check:preview` 无新增类型错误。
- `crates/app/cli/wf-tui`：`cargo check -p wf-tui --all-targets`，并运行 `session_tree` 单测。
- 文档：chat 端点表与 `openapi.json` 操作数一致。

## 六、执行记录

- T1 完成：`docs/app/server/11-chat.md` 补 `/undo`，操作数 38 → 39。
- T2 完成：新增树 fixture、可变状态、24 条 mock 路由并注册；`loopSummary` 补 `session_shape`；chat fixture 标记为 `tree`。
- T3 完成：preview 启动时安装窄范围 fetch 拦截，支持树会话快照/轮次/步进流，以及 chat、agent-loop、workflow、error-analysis、attach 的演示流。
- T4 完成：新增 `conversationTree.test.ts`（24 个服务调用）与 `stream.test.ts`（树/chat 帧），`coverage.test.ts` 记录动态路径的覆盖边界。
- T5 完成：`wf-tui` 新增快照还原、路径消息索引、脏节点集合，树构建优先读取树会话，线性会话保持原逻辑，并补单测。
- T6 完成：树面板新增 Insert before、Reparent、Write reply、Discard/Restore reply、Delete session。
- T7 未做：summaries 的 OpenAPI 泛型响应保持现状，`session_shape` 仍由前端手写 DTO 读取。

### 验证结果

- `npx vitest run`：62 个测试文件、565 个用例全部通过。
- `npm run check` 与 `npm run check:preview`：0 errors / 0 warnings。
- 变更文件 `eslint` 与 `prettier --check`：通过。
- Rust 文件已用 `rustfmt --edition 2024` 格式化。
- `cargo check` 未能执行：本快照中 `crates/infra/simvec` 为空目录，workspace 元数据加载失败；需补齐该 crate 后再跑 TUI 编译与单测。
