# 目录策略前端交互改进设计方案

> 状态：**已实施**。
> 前置文档：`docs/plan/persistent-directory-policy-hardening-plan.md`（T7 前端项）、`docs/plan/persistent-directory-policy-and-plan-mode-design.md`（总体设计）。
> 范围：plan 模式落地后的前端交互改进——审批门展示形态、`plan_path` 上下文与编辑入口、目录策略只读视图。

---

## 1. 现状结论

1. **审批门无倒计时已满足**：`InteractionPrompt.svelte`（`src/lib/components/chat/`）渲染审批/提问卡片时不渲染任何倒计时、过期时间或剩余时长；`PendingInteraction` DTO 也没有超时字段。后端 `USER_INTERACTION` 已改为"未声明 `timeout_ms` 即无限等待"。因此本设计不需要删除倒计时，只需要**固化"等待回复中"的展示形态**，并明确"永不添加过期倒计时"。
2. **`plan_path` 对用户不可见**：目录绑定解析把 `plan_path` / `plan_session_dir` 注入执行输入与变量（后端 `directory_policy.rs`），执行详情页的 State 标签可以通过 `getExecutionHistory(id, ['variables'])` 看到这些变量，但审批等待场景下用户看不到"正在编辑哪个文件"，更没有编辑入口。
3. **文件读写 API 已完备**：`src/lib/services/fs.ts` 已封装 `readFsFile` / `writeFsFile`（带乐观锁）等，目录策略视图与 plan 文件编辑可以直接复用，不需要新增文件通道。
4. **目录策略无任何前端可见性**：策略注册表只存在于后端内存（`DirectoryPolicyRegistry`），没有只读查询接口，用户与运维无法知道当前有哪些目录区、权限与检查点档位。

## 2. 改进设计

### 2.1 审批门 `plan_path` 上下文条（InteractionPrompt）

**目标**：审批等待时，用户一眼看到"方案文档在哪、可以直接编辑"。

- 数据来源：`InteractionPrompt` 已持有会话控制器（`controller`），控制器具备 `workflowExecutionId`（`chat-session.svelte.ts`）。挂载时若存在审批类 pending interaction，通过既有 `GET /api/v1/executions/{id}/history?include=variables` 拉一次执行变量，提取 `plan_path`。
- 展示：在审批卡上方渲染一条**文档上下文条**——文件名 + 相对路径芯片，附"在编辑器中打开"按钮；不渲染倒计时，仅展示"等待回复中"状态文案。
- 编辑入口：点击按钮跳转到 IDE 页并带上工作区相对路径（IDE 页已具备按路径打开文件的能力时直接带参；否则退化为跳转执行详情页的变量表）。不在 InteractionPrompt 内嵌编辑器——等待中的输入框与文件编辑器同屏会互相抢占焦点，保持审批卡片轻量。
- 失败静默：`plan_path` 不存在（普通工作流）或历史拉取失败时，上下文条整体不渲染，不影响审批流。

### 2.2 目录策略只读视图

**目标**：让用户与运维知道当前工作区有哪些持久产物区及其治理档位。

- 后端：`wf-api` 新增只读处理块，从 `DirectoryPolicyRegistry::load(ctx)` 输出策略投影（id、root、agent/script 权限、human_editable、checkpoint mode、checkpoint ignore、conflict_mode、naming 摘要、来源 builtin/plugin），注册为 `GET /api/v1/directory-policies`；`wf-server` 路由与 OpenAPI 快照同步登记。接口**只读**，不做任何管理操作——策略的变更路径仍然是插件声明与运维配置。
- 前端：新增 `routes/directory-policies/+page.svelte`（挂导航入口），用 `DataTable` 渲染策略列表：id、根路径、agent/script 权限徽章、human_editable、检查点档位（tracked/ignored + 忽略模式数）、冲突档位、来源。沿用 `PageShell` + `PageState` 三态外壳与 i18n fragments（pages 域）。
- fixture 预览：`src/lib/fixtures` 增加 2~3 条样例策略（内置 plan + 一条插件报告区），保证 `vite --mode preview` 无后端可看。

### 2.3 明确不做

- 不做策略的增删改 UI（策略是声明式贡献，管理走插件与配置）。
- 不做审批倒计时或"预计超时"提示（与无超时设计冲突）。
- 不在 InteractionPrompt 内嵌 Markdown 编辑器。

## 3. 任务清单

| 编号 | 任务 | 结果形态 |
|---|---|---|
| F1 | InteractionPrompt 文档上下文条（plan_path 提取 + 打开入口 + 等待中文案） | 组件改动 + chat 域 i18n key |
| F2 | 目录策略只读接口 `GET /api/v1/directory-policies`（wf-api handler + wf-server 路由 + OpenAPI 登记） | 后端只读端点 |
| F3 | 前端目录策略页（service + route + i18n + fixtures） | 新路由页 |
| F4 | 验证 | svelte-check、lint:i18n、lint:ui、测试 |

## 4. 验收标准

- AC-1：审批等待时，绑定 plan 策略的执行显示 `plan_path` 文档上下文条与打开入口；普通工作流不显示；全流程无倒计时元素。
- AC-2：`GET /api/v1/directory-policies` 返回注册表只读投影，内置 `plan` 策略在列；接口无副作用。
- AC-3：目录策略页列出全部已注册策略及其档位，preview 模式（fixture）可完整渲染。
- AC-4：`npm run check`、`npm run lint:i18n`、`npm run lint:ui` 通过。
