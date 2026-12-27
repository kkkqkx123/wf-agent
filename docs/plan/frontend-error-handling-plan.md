# 前端错误处理：问题清单与分阶段修改方案

范围：`apps/web-app`（SvelteKit + Svelte 5 runes + Tailwind CSS 4）。
目标：在保持主链路骨架（传输层抛出 → store 统一捕获 → PageState/toast 呈现）的前提下，修正正确性缺陷、收敛重复实现、补齐实时通道与 UI 原语，并为传输层补测试。

> 说明：项目处于开发期、不追求向后兼容（见 AGENTS.md）。本方案按“先正确性、后一致性、再体验与测试”的顺序分阶段落地，每个阶段可独立编译通过。

---

## 一、问题清单

按严重程度分级。P0 = 正确性缺陷（会产生错误结果或误导用户）；P1 = 架构性不一致（增加维护成本、埋雷）；P2 = 体验/工程规范。

### P0 正确性缺陷

1. **envelope 解包漏判 `success:false`**（`src/lib/api/envelope.ts:60`）。`call()` 只检查 openapi-fetch 的 `res.error`，不检查 2xx 响应体里 `success:false`；与类注释（第 5 行）自相矛盾。成功载荷用 `as T` 强转，运行时可能是 `undefined` 而类型声称必有值，是否报错取决于各 service 是否自觉调用 `requireData()`。
2. **流式帧解析吞掉回调异常并重复分发**（`src/lib/api/stream.ts:53-57`）。`try` 同时包住 `JSON.parse` 和业务 `onFrame`；`onFrame` 自身抛错会落入 `catch` 再用原始文本调一次 `onFrame`，导致重复分发，第二次异常继续外抛。
3. **流式 EOF 丢弃尾帧**（`src/lib/api/stream.ts:77-88`）。`reader.read()` 返回 `done` 后直接 `break`，缓冲区里最后一个不以 `\n\n` 结尾的帧被丢弃。
4. **分页 store 的 rejection 语义不一致**（`src/lib/stores/paged-list.svelte.ts:91,174`）。`reload()` 吞异常写 `error`，`loadMore()` 写完 `error` 又 `throw`；而同仓库的 `Collection.loadMore()`（`collection.svelte.ts:96`）不抛。调用方被迫对 reload/loadMore 采用两种写法。
5. **WebSocket 丢弃服务端 error 帧**（`src/lib/api/ws.ts:205`）。`if (wire.type === 'error') return;` 使服务端主动上报的错误对上层完全不可见。
6. **PTY 把传输故障误判为进程退出**（`src/lib/components/pty/TerminalInstance.svelte:163`）。`sessionAlive()` 对任意异常（含 401/500/断网）返回 `false`，随后被 `markExited()` 当作“进程已退出”。
7. **模板校验把传输错误当成校验失败**（`src/lib/services/template-validation.ts:100-169`）。断网/401/500 均被包装成 `source:'server'` 的 `TemplateIssue`，用户无法区分“定义无效”与“根本无法校验”。

### P1 架构性不一致

8. **结构化错误在进入 UI 前被系统性压扁为字符串**。`ApiHttpError` 保留的 `status/code/category` 在 store 层即丢失；`ERROR_CODES` 与 `isSessionBusy/isTicketInvalid/...`（`envelope.ts:136-162`）定义了却无人调用，`template-library.ts` 的 `isHttpError` 同样只有定义，RAG 页面还手写 `'SERVICE_UNAVAILABLE'` 字符串。
9. **错误归一化逻辑重复散落**。`errorMessage(e)` 在 `collection`、`paged-list`、`session-remote`、`tree-session`、`behavior`、`retention` 等多处重复，且非 Error 的 fallback 有 `String(e)` / `undefined` / 硬编码英文三种写法。
10. **`load`/`save` rejection 语义不一致**。`behavior.load()` 捕获不抛、`retention.load()` 直接 reject；`behavior.save()` 捕获不抛、`retention.save()` 捕获不抛。调用方需逐套记忆。
11. **实时通道退避策略分裂**。`sse.ts:108,153` 与 `ws.ts:236` 用 `min(1000*2**attempt,10000)` 且无 jitter；`chat/stream-backoff.ts` 有 jitter、Retry-After 优先、15s 封顶。同类问题两套实现。
12. **实时通道错误不可见**。SSE/WS 只暴露 `connecting/open/reconnecting/closed` 连接状态，ticket 失败、认证失败、协议错误全部表现为 “reconnecting”，原因不可见。
13. **raw `request()` / `downloadFile()` 与 typed client 错误模型不一致**（`client.ts:195,225`）。前者非 2xx 返回 `{error,status}` 不抛，后者抛普通 `Error` 只保留状态码；网络错误都未经归一化直接外泄。
14. **`fetchServerDirectories` 注释与实现不符**（`client.ts:121-129`）。注释称请求失败返回 `undefined`，实际网络 rejection 未被 catch，调用方以 `void load()` 启动可能产生未处理 rejection。

### P2 体验与工程规范

15. **缺少 backend code → i18n key 的映射**。中文 UI 中大量出现后端/浏览器/硬编码英文详情（`'Preference request failed'`、`'Invalid JSON'`、`Download failed (HTTP ...)` 等）。
16. **UI 错误原语不统一**。无通用 `ErrorBanner`，各组件手写 destructive 横幅；`Input`（`Input.svelte`）无 `error/aria-invalid/aria-describedby`；`ErrorState` 无 `role="alert"`（toast 却有）；全项目仅一处 `<svelte:boundary>`。
17. **核心传输层零测试**。`client.ts`、`envelope.ts`、`stream.ts`、`ws.ts`、`paged-list.svelte.ts` 均无直接测试；现有测试集中在解析器、退避数学函数与 preview mock。

---

## 二、分阶段修改方案

### 阶段一：传输层与解包正确性（对应 P0-1~5）

- **envelope.ts**：`call()` 检查 2xx 响应体的 `success === false`，据此抛 `ApiHttpError`；随后返回 `envelope.data`（保持既有“返回内层 data”的语义）。补充对畸形 envelope 的防护。
- **stream.ts**：
  - 把 `dispatchFrame` 的 `try` 收窄到只包裹 `JSON.parse`，`onFrame` 的异常不再被吞并重复下发。
  - `pump()` 在读到 `done` 后，把缓冲区剩余内容作为最后一帧解析分发，避免丢尾帧。
- **paged-list.svelte.ts**：`CursorPagedList.loadMore()` 与 `OffsetPagedList.loadMore()` 移除尾部 `throw e`，与 `reload()`/`Collection.loadMore()` 统一为“写 `error` 不抛”；同步更新调用方（`routes/events`、`routes/triggers`、`routes/checkpoints`）改为 `await` 后读取 `list.error` 提示。
- **ws.ts**：不再丢弃 `error` 帧，新增可选 `onError?: (message: string) => void` 回调，把服务端错误透传给上层（向后兼容）。

### 阶段二：统一错误归一化（对应 P1-8、P1-9）

- 新增 `src/lib/utils/error.ts`，提供 `errorMessage(e, fallback?)`、`errorCode(e)`（读取 `ApiHttpError.code`）、`isApiHttpError(e)`。
- 用新工具替换 `collection`、`paged-list`、`session-remote`、`behavior`、`retention` 内部的重复 `errorMessage` 定义；消除 `String(e)`/硬编码英文 fallback 的分叉。
- （后续项，单独 PR）让 store 保留结构化错误对象而非字符串，使 `ERROR_CODES` predicate 真正生效；接入 RAG 页面的手写 code。

### 阶段三：实时通道退避与可观测性（对应 P1-11、P1-12）

- `sse.ts`、`ws.ts` 的重连延迟改用 `chat/stream-backoff.ts` 的 `reconnectDelay()`（指数 + 20% jitter + 15s 封顶 + Retry-After 优先），消除两套实现。
- WS 通过新增 `onError` 暴露服务端/握手错误；（后续项）SSE 增加可选的错误原因回调。

### 阶段四：UI 错误原语（对应 P2-16）

- `EmptyState.svelte` 增加可选 `role`；`ErrorState.svelte` 以 `role="alert"` + `aria-live="assertive"` 包裹，使内联错误与 toast 一样可被读屏播报。
- `Input.svelte` 新增可选 `error?: string`，渲染 `aria-invalid`、`aria-describedby`，并在下方显示错误文本（向后兼容）。

### 阶段五：测试补充（对应 P2-17）

- 新增 `envelope.test.ts`：覆盖 `success:false`、`{error}`、正常返回、`requireData` 抛错、`errorCode`。
- 新增 `paged-list` 测试：覆盖 reload/loadMore 失败写 `error` 且 **不抛出**、竞态旧响应不覆盖新响应。
- 新增 `utils/error.test.ts`：`errorMessage` 对 Error/非 Error/ApiHttpError 的归一化。

### 后续（记录，不在本次实施，避免大范围 UI 回归）

- 传输层统一超时 / AbortSignal / 401 处理 / 重试归类（P1-13、P1-14）。
- store 保留结构化错误 + `ERROR_CODES` 全量接入（P1-8）。
- backend code → i18n 映射与通用 `ErrorBanner` 组件（P2-15、P2-16）。
- chat/agent 流的 EOF 语义统一（无 terminal 帧的 EOF 不应被标记完成）。

---

## 三、验证方式

- `npm run check`（`svelte-check` 全量类型检查）
- `npm test`（`vitest run`）
- `npm run lint`（`eslint`）
- 说明：`npm run check` 需先 `npm install`（workspace 在 `apps/`）。

## 四、约束

- 代码、注释、日志、错误信息一律英文；文档中文（AGENTS.md）。
- 注释不引用文档结构标识符。
- 不引入新依赖。
