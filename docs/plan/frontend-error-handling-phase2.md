# 前端错误处理·剩余任务：设计方案与实施记录

本文件承接 `frontend-error-handling-plan.md` 的“后续”清单，记录第二轮针对剩余任务的方案与落地情况。

## 一、任务范围与设计

### R1 · PTY 区分“暂时不可达”与“进程已退出”（P0-6）

- 问题：`TerminalInstance.sessionAlive()` 对任意异常都返回 `false`，随后被 `markExited()` 当成进程退出；网络抖动/认证/服务端 5xx 都会被误判为终端结束。
- 设计：只有 `SESSION_NOT_FOUND`（`isSessionNotFound`）才判定为已退出；其它异常视为瞬时故障，返回“仍存活”，继续按既有 250ms 指数退避重连，直到 `MAX_RECONNECT_TRIES` 后由 `onConnectFailed` 兜底。
- 文件：`components/pty/TerminalInstance.svelte`。

### R2 · 模板校验区分“定义无效”与“无法校验”（P0-7）

- 问题：`validateTemplateDefinition()` 用宽泛 catch 把断网、401、500 全部包装成 `source:'server'` 的校验问题，用户无法区分“定义有问题”和“根本没校验成功”。
- 设计：新增 `toValidationIssue()`：
  - HTTP 400/422 → 真实规则拒绝，返回普通 `server` issue（展示后端 message）。
  - 网络错误（status 0）、401/403、5xx、超时等 → 返回带 `unavailable: true` 的 issue，message 使用真实错误（默认 “Validation service unavailable”）。
  - `TemplateIssue` 增加可选 `unavailable?: boolean`，供上层将来把“无法校验”与“验证不通过”区分展示（保持 `source` 联合不变，避免影响现有渲染）。
- 文件：`services/template-validation.ts`。

### R3 · 传输层统一网络错误归一化 / 超时 / 下载错误（P1-13、P1-14）

- 问题：raw `request()` 网络失败直接 reject 原生异常；`downloadFile()` 非 2xx 只抛“HTTP 状态码”普通 Error，丢失后端 `code/message`；`fetchServerDirectories` 注释称失败返回 `undefined` 但网络 rejection 未兜底。
- 设计：
  - `request()` 增加可选 `signal` 与 `timeoutMs`（`AbortController` 实现），并捕获所有 fetch 异常，归一化为 `{ error: { error: { code: 'NETWORK_ERROR', message } }, status: 0 }`，调用方沿用 `if (res.error)` 单一契约。
  - `downloadFile()` 非 2xx 读取后端 error 信封并抛 `ApiHttpError(status, code, message)`；网络错误抛 `ApiHttpError(0, 'NETWORK_ERROR', ...)`；同样支持 `signal/timeoutMs`。
  - `fetchServerDirectories()` 用 try/catch 兜底，任何失败返回 `undefined`，与注释一致。
- 文件：`api/client.ts`。

### R4 · store 保留结构化错误 + 复用错误码常量（P1-8）

- 问题：`ApiHttpError` 的 `code/status` 进入 store 即被压扁成字符串；`ERROR_CODES` 常量与谓词基本无人使用。
- 设计：
  - `Collection`、`Resource`、`CursorPagedList`、`OffsetPagedList` 新增 `errorCode` 状态，捕获时经 `errorCode(e)` 保存后端错误码，成功/重置时清空（向后兼容的纯新增字段），使结构化信息不再丢失，UI 可据此分支。
  - RAG 页面把手写的 `'SERVICE_UNAVAILABLE'` 字面量改用 `ERROR_CODES.serviceUnavailable`。
- 文件：`stores/collection.svelte.ts`、`stores/paged-list.svelte.ts`、`routes/rag/+page.svelte`。

### R5 · SSE 暴露失败原因（P1-12）

- 问题：EventSource 失败只体现为 `reconnecting` 状态，原因不可见。
- 设计：`EventStreamOptions` 增加可选 `onError?: (message: string) => void`，连接断开时回调，向上层透出原因（可选、向后兼容）。
- 文件：`api/sse.ts`。

### R6 · 通用 ErrorBanner 组件（P2-16）

- 问题：各组件手写 destructive 横幅，样式重复。
- 设计：新增 `ui/components/ErrorBanner.svelte`（`role="alert"`，复用既有 destructive token 类），并将 `AuthLoginDialog` 的手写横幅替换为该组件，作为首个接入点。
- 文件：`ui/components/ErrorBanner.svelte`（新增）、`components/domain/resources/AuthLoginDialog.svelte`。

### R7 · chat 流 EOF 语义兜底（chat/agent 流一致性）

- 问题：chat 路径的 Promise 只在收到 terminal 帧或 `onError` 时 resolve；若服务端未发 terminal 直接正常关闭，Promise 不 resolve，尾部会一直等待。
- 设计：给 `streamChat(...)` 补 `.then` 兜底——正常收到 terminal（`done` 已置真）时无副作用；未收到 terminal 的正常 EOF 且非用户取消时，以 `onError({ message: 'Stream ended before completion', status: null })` 上报中断并 resolve，避免挂起，也不再被静默当作完成。
- 文件：`chat/chat-session.svelte.ts`。

## 二、有意保留（本轮不做，需产品/协议确认）

- **backend code → i18n key 全量映射（P2-15 完整版）**：需与后端错误码目录对齐并新增大量消息 key、跑通 i18n 覆盖率校验，属独立的文案治理工作；本轮先通过统一的 `errorMessage/errorCode` 归一化入口与 `ERROR_CODES` 复用打好基础，完整映射另行推进。
- **全局 401 处理（跳转登录/清凭证）**：项目 AUTH 可选、无固定登录页，需产品决策；本轮已把 401 归一化为可识别的 `ApiHttpError`，为后续统一拦截留好接口。

## 三、验证

- `npm run check`：svelte-check 全量类型检查。
- `npm test`：vitest 全量。
- `npx eslint`、`npx prettier --check`、`node scripts/check-ui-conventions.mjs`。

## 四、环境说明

- 依赖与构建缓存每次重启会被清空；`vitest`/`svelte-kit` 依赖的 `rolldown` 需在 aarch64 上补装 `@rolldown/binding-linux-arm64-gnu@1.2.14`（`--no-save`，不进入补丁）。
- 本轮所有修改在同一会话内一次性完成并出补丁，避免缓存清空丢失。
