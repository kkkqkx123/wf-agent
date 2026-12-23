# wf-agent LSP 功能设计方案（后端与引擎层集成优先）

| 项目 | 内容 |
| --- | --- |
| 分析对象 | wf-agent 后端：`crates/app/wf-server`、`crates/app/wf-api`、`crates/app/wf-runtime`、`crates/infra/*`（wf-acp、wf-shell、wf-integration、wf-syntax、wf-config、wf-sandbox），提交 `7e6e2e7` 之后工作树（已浅克隆至 `/tmp/wf-agent`） |
| 设计主题 | 在 Rust 后端引入 LSP（Language Server Protocol）能力，优先沉淀在引擎/基础设施层，再向应用 facade、HTTP/WS 传输层、运行时装配贯通 |
| 文档日期 | 2026-12-23 |
| 遵循规范 | 仓库根 `AGENTS.md`（分层 DAG、禁 `mod.rs`、英文代码、`Duration` 优先、禁 unwrap、最小 `dyn`） |
| 配套文档 | `docs/analysis/wf-agent-IDE前端功能缺口分析.md`（前端现状与缺口，另见） |
| 结论定位 | LSP 是**全新能力域**：全仓检索 `lsp`/`language server` 无既有实现；应复用现有"外部长驻子进程 + 事件推送"骨架，自写 LSP 特有的分帧/文档同步/位置编码语义 |

> 说明：本文为设计方案，只描述结构与取舍，不含实现代码。行号引用统一为相对仓库根的路径，如 `crates/infra/wf-acp/src/process.rs`。

---

## 0. 结论摘要

1. **LSP 不是从零造轮子，而是"复用进程骨架 + 新写协议语义"。** `wf-acp`（外部 agent 的 JSON-RPC over stdio 客户端）与 `wf-integration` 的 sidecar 托管（`start_sidecar`/`RunningSidecar`）已经提供了进程启动、环境白名单、进程组终止、`kill_on_drop`、崩溃自重启、独占目录锁等全部工程细节；`wf-shell` 提供了大消息的环形缓冲、UTF-8 跨块解码、事件分级背压。可直接复用。
2. **必须新写的只有 LSP 协议层四件事：`Content-Length` 分帧、`initialize` 握手/能力协商、文档同步（`didOpen/didChange/...`）、位置编码（UTF-8↔UTF-16 换算）；以及 `publishDiagnostics` 的版本管理与 `$/cancelRequest`。** 这是 `wf-acp` 完全缺失的部分（它把分帧与 id 关联都藏在 `agent-client-protocol` SDK 内）。
3. **新增 `crates/infra/wf-lsp`（引擎/基础设施层，无 UI 依赖）作为语言服务器客户端核心。** 它在 `wf-api` 之上被组装成"按项目池化"的管理器，在 `wf-server` 之上暴露 REST 动作 + WebSocket 双向通道（复用 PTY 的 ticket + 帧协议范式），在 `wf-runtime` 的 bootstrap 中装配与关停。
4. **多语言/多项目：以 `DirectoryScope.project_id` 为键池化 `DashMap<project_id, ProjectLsp>`，每个项目独立 `rootUri`、独立语言服务器子进程与数据目录。** 这解决了 wf-agent 客户端"多连接/多工作区"与"LSP 进程通常以单一 workspace 为根"的结构冲突。
5. **LSP 进程归属必须与"服务该工作区的 wf-server 进程"同机。** 本地工作区由本地 wf-server 拉起语言服务器；远端/容器工作区由部署在目标主机的 wf-server 拉起（前端经 SSH 隧道到远端 `server_port` 访问 `/api/v1/lsp/*`），不能把语言服务器单独转发——因此语言服务器二进制与工具链必须在目标主机就绪。
6. **默认不套 `wf-sandbox`（与 ACP/MCP/sidecar 一致，仅 `env_clear` 白名单 + `process_group(0)` + `kill_on_drop`）。** 若需沙箱化，应新建专用 profile：默认策略禁网与大量 syscall 会破坏语言服务器的"遍历工作区 + inotify 监听"，需专门放行。
7. **`wf-syntax`（tree-sitter 高亮）与 LSP 是互补而非替代：** 无 LSP 时用 tree-sitter 兜底着色；有 LSP 时以 `semanticTokens` 增强，二者在前端按"能力是否可用"降级切换。
8. **建议分三阶段：** P0 打通单语言最小闭环（分帧/JSON-RPC/进程/initialize/文档同步/诊断 + WS 通道）；P1 多语言表 + hover/补全/跳转/引用/格式化 + 多项目池化；P2 codeAction/rename/semanticTokens/inlayHints + 远端部署 + 沙箱 profile +（可选）DAP 调试。

---

## 1. 背景与现状

### 1.1 现状：只有语法高亮，没有语义语言服务

- `crates/infra/wf-syntax` 是基于 tree-sitter 的**语法高亮核心**：提供中性的 `CodeSpan` 模型与 `HighlightCache` 有界缓存，不含渲染依赖（`crates/infra/wf-syntax/src/lib.rs`），覆盖 bash/c/cpp/csharp/css/dart/go/html/java/js/lua/php/python/ruby/rust/scala/ts 等 17 种语言。它只做词法/语法着色，**不提供补全、诊断、跳转、悬停、格式化等语义**。
- 前端 Monaco 仅启用内建 worker（ts/css/html/json），其余语言只有基础着色；没有 LSP 客户端（详见配套前端文档）。
- 全仓不存在 LSP 代码（对 `lsp`/`language server` 检索为空）。

### 1.2 目标与范围

- **目标**：让前端 IDE 对多语言获得"语义级"能力——自动补全、悬停签名、诊断（错误/警告）、转到定义/引用、文档符号/工作区符号、格式化、重命名、Code Action、语义高亮、Inlay Hints。
- **范围**：本方案聚焦后端与引擎层（crate 划分、进程/协议、应用 facade、传输、装配、配置、安全、生命周期）。前端接入（Monaco language client、provider 注册、Problems 面板）在配套前端文档中展开。
- **非目标**：不实现语言服务器本身（直接复用 rust-analyzer/pyright/gopls/tsserver/clangd 等外部进程）；不重造 tree-sitter 高亮。

### 1.3 与既有基础设施的关系

| 现有设施 | 与 LSP 的关系 |
| --- | --- |
| `wf-acp`（外部 agent JSON-RPC over stdio 客户端） | **进程监督 + 连接生命周期 + 反向请求路由** 的直接蓝本；分帧/编解码在 SDK 内不可复用 |
| `wf-integration` sidecar（`start_sidecar`/`RunningSidecar`） | **长驻子进程托管首选复用**：SIGTERM→grace→SIGKILL、`kill_on_drop`、supervisor 重启、独占锁、临时目录清理 |
| `wf-shell`（进程/PTY 执行引擎） | 环形缓冲、UTF-8 跨块解码、`EventDispatcher` 分级背压、process_group 终止、僵尸回收——大消息/事件推送可借鉴 |
| `wf-syntax`（tree-sitter 高亮） | LSP 缺失时的**兜底着色**；有 LSP 时被语义高亮增强 |
| `wf-server`（HTTP/WS/SSE 传输） | 提供 REST envelope、WebSocket（PTY 范式）、SSE、ticket 鉴权、directory middleware——LSP 通道复用 |
| `wf-config` / `wf-runtime` / `wf-sandbox` | 分别负责配置、装配与生命周期、子进程安全策略 |

---

## 2. 总体架构

### 2.1 分层

```
┌──────────────────────────────────────────────────────────────┐
│ 前端 Monaco（language client，薄客户端）  ← 见前端文档         │
└───────────────▲──────────────────────────────────────────────┘
                │ WebSocket(JSON-RPC) / REST 动作 / SSE
┌───────────────┴──────────────────────────────────────────────┐
│ wf-server  api/lsp（传输层）：路由 / envelope / ticket / 目录边界 │
└───────────────▲──────────────────────────────────────────────┘
                │
┌───────────────┴──────────────────────────────────────────────┐
│ wf-api  lsp 域（应用 facade）：LspManager（按 project_id 池化） │
│   · 会话/文档 API   · 诊断/进度事件   · 与 wf-syntax 协同        │
└───────────────▲──────────────────────────────────────────────┘
                │
┌───────────────┴──────────────────────────────────────────────┐
│ wf-lsp crate（infra 层，无 UI）：                               │
│   进程托管 · Content-Length 分帧 · JSON-RPC · initialize 握手   │
│   文档同步 · 位置编码 · 诊断版本 · 能力快照 · 语言服务器表        │
└───────────────▲──────────────────────────────────────────────┘
                │ stdio（Content-Length 分帧 JSON-RPC）
┌───────────────┴──────────────────────────────────────────────┐
│ 外部语言服务器进程（rust-analyzer / pyright / gopls / tsserver …）│
└──────────────────────────────────────────────────────────────┘
装配/生命周期：wf-runtime bootstrap（init_lsp / shutdown）
配置：wf-config（[lsp] 段 或 lsp-settings.json）
安全：wf-sandbox（默认不套；可选专用 profile）
```

### 2.2 数据流

- **打开/编辑/保存**：前端 `didOpen`/`didChange`/`didSave` → WS → wf-server → wf-api → wf-lsp → 语言服务器。
- **请求类**（hover/补全/定义/引用/格式化）：前端请求 → 转发到语言服务器 → 响应 → 前端渲染。
- **通知类**（诊断/进度）：语言服务器 `publishDiagnostics`/`$/progress` → wf-lsp → wf-api 存状态并发事件 → wf-server 经 WS 推送（或 SSE）→ 前端 `setModelMarkers`/进度条。
- **服务崩溃**：sidecar supervisor 检测退出 → wf-lsp 发 `LspServerExited` 事件 → 前端提示/重启。

### 2.3 进程归属与部署位置

- **本地工作区**：语言服务器由本地 `wf-server` 进程旁挂拉起（同机）。
- **远端/容器工作区**：wf-agent 的远端模型是"把完整 `wf-server` 部署到目标主机 + SSH 本地端口转发到远端 loopback `server_port`（默认 3000）"（`crates/app/wf-server/src/backends/tunnel.rs`）。因此语言服务器必须运行在**远端 wf-server 所在主机**；前端访问 `远端 server /api/v1/lsp/*`。**语言服务器可执行文件、语言运行时、依赖工具链必须在目标机就绪**（由部署流程或镜像提供）。

---

## 3. 引擎/基础设施层：`wf-lsp` crate 设计

### 3.1 定位与依赖

- 新增 `crates/infra/wf-lsp`，位于 infra 层、**无 UI 依赖**（与 wf-syntax、wf-shell 同层风格）。它只负责"一个语言服务器进程的完整客户端"，不感知 HTTP/前端。
- 依赖：`tokio`（进程/IO）、`serde`/`serde_json`（协议）、`wf-common`（错误/workspace 工具）、可选复用 `wf-integration` 的 sidecar 托管与 `wf-shell` 的 `Utf8ChunkDecoder`。不得反向依赖 `wf-api`/`wf-server`（保持 DAG）。
- 内部模块（均可对应到 `wf-acp`/`wf-shell` 的既有分层，但需按 AGENTS 用 `<module>.rs` 而非 `mod.rs`）：
  - `process.rs`（进程托管）
  - `framing.rs`（Content-Length 分帧，新写）
  - `jsonrpc.rs`（请求/响应/通知/反向请求、id 关联）
  - `connection.rs`（连接生命周期、驱动读写任务）
  - `initialize.rs`（握手与能力快照）
  - `document.rs`（文档同步状态）
  - `position.rs`（UTF-8↔UTF-16 换算，新写）
  - `diagnostics.rs`（诊断版本管理）
  - `servers.rs`（语言→服务器表、root markers）
  - `error.rs`

### 3.2 进程托管（复用 sidecar，不重造）

- **首选直接复用 `wf-integration` 的 `start_sidecar`/`RunningSidecar`**（`crates/infra/wf-integration/src/transport/sidecar.rs`）：以规格（program/args/env/cwd/startup_timeout/max_restarts/shutdown_grace/temp_files/exclusive_lock）声明语言服务器；获得 SIGTERM→grace→SIGKILL、`kill_on_drop(true)`、supervisor 意外退出重启、独占数据目录锁、临时文件清理。
- 若不便复用，则最小实现须对齐 `wf-acp` 的 `process.rs` 经验：`env_clear()` + 环境白名单（仅 PATH/HOME/USER/LANG/LC_*/TERM/TMPDIR/SystemRoot，防宿主密钥泄漏）、三路 `Stdio::piped()`、**Unix `process_group(0)`**（整组终止 `npx`/`uvx`/wrapper 的孙进程）、`kill_on_drop(true)`、**stderr 独立 drain + 有界 tail（~64KB）**（语言服务器大量向 stderr 打日志，必须持续排空否则管道写满阻塞）。
- **Windows 注意**：`process_group`/`killpg` 在 Windows 无效，wrapper 孙进程可能残留；生产需补 Job Object（当前 wf-agent 未做，LSP 要跨平台须补齐）。

### 3.3 传输分帧：`Content-Length`（LSP 特有，必须新写）

- **读端**：循环读取直至 `\r\n\r\n` 头部结束符；解析 `Content-Length`（**字节数**，非字符数），设 header 与 body 上限防 OOM；随后**精确读取 N 字节**再 `serde_json` 反序列化。
- **写端**：`serde_json::to_vec` 后按**字节长度**写 `Content-Length: N\r\n\r\n` + body。
- **不可复用**：`wf-acp` 的分帧在 `agent-client-protocol` SDK 内；`wf-shell` 按 `\n` 切文本（`line_dispatcher`），都不适用于 `\r\n\r\n` + 长度前缀。这是本设计最易出错点之一。

### 3.4 JSON-RPC 层

- **请求-响应关联**：自维护 `DashMap<RequestId, oneshot::Sender<Result<Value, RpcError>>>`；读循环收到带 `id` 的响应即路由回对应 oneshot。**必须支持多请求并发 in-flight**（不可照搬 wf-acp 的 `prompt_lock` 单 turn 串行）。
- **通知**：无 `id`，按 `method` 分发（如 `textDocument/publishDiagnostics`、`$/progress`、`window/logMessage`）。
- **反向请求（server→client）**：`workspace/configuration`、`client/registerCapability`、`workspace/applyEdit`、`window/workDoneProgress/create`、`window/showMessageRequest` 等——handler **立即 `tokio::spawn` 子任务**处理并回包，**绝不能在读循环里同步 await 自己发出的请求**（`wf-acp` 代码注释明确指出这会与有序派发死锁，见 `crates/infra/wf-acp/src/connection.rs`）。
- **取消**：实现 `$/cancelRequest`（带被取消的 `id` 的通知），按 id 找到 pending 并回 `RequestCancelled`。
- **关停序**：`shutdown`（请求）→ `exit`（通知）；之后兜底 kill。区别于 wf-acp 的"drop stdin 触发 EOF"。
- **读写分离**：stdout 读循环与写端分属不同任务，避免双向阻塞；持有锁时不可跨 `await`（先 clone 出所需再 await，对齐 wf-acp 的 `lock(...).clone()` 模式）。

### 3.5 initialize 握手与能力协商

- 发送 `initialize`：`clientInfo`、`capabilities`（声明 `textDocument.synchronization`、`hover`、`completion`、`definition`、`references`、`documentSymbol`、`formatting`、`codeAction`、`rename`、`publishDiagnostics`、`semanticTokens`、`inlayHint`、`workspace.workspaceFolders`、`general.positionEncodings` 等）。
- **`positionEncodings` 协商**：优先声明支持 `utf-8`/`utf-16`，采纳服务器选择结果；仅支持 `utf-16` 时内部必须做换算（见 3.7）。
- 收到响应后记录 **server capabilities 快照**（`textDocumentSync`、`positionEncoding`、各 `*Provider`），据此决定哪些功能可用（对齐 wf-acp `capabilities.rs` 的快照思路，但字段完全不同）；随后发送 `initialized` 通知。

### 3.6 文档同步

- 维护 `uri → { version, text }` 状态。
- 打开：`textDocument/didOpen`（含 languageId、version、text）。
- 编辑：`textDocument/didChange`，优先增量（带 range 的 `contentChanges`），每次变更 `version+1`；**避免每次击键全量 setValue**（前端侧对应改造见配套文档）。
- 保存：`textDocument/didSave`；关闭：`textDocument/didClose`。
- **不变量**：wf-lsp 维护的文本/编码/分行规则必须与 wf-server 的文件读取一致（否则诊断/跳转行列错位），复用同一套解码约定。

### 3.7 位置编码（LSP 特有，必须新写）

- LSP `Position.character` 默认以 **UTF-16 code unit** 计；Rust 内部为 UTF-8。需实现 **UTF-8 字节偏移 ↔ UTF-16 code unit** 双向换算，正确处理 BMP 外字符（emoji 等占 2 个 UTF-16 unit）。
- `wf-shell` 的 `Utf8ChunkDecoder` 只解决"流式读取不切坏字符"，**不能替代位置换算**。

### 3.8 诊断处理

- `textDocument/publishDiagnostics` 是 server→client 通知，按 `uri` + `version` 存储；**按版本丢弃过期结果**（乱序/旧版本不得覆盖新版本）；`didChange` 后清理对应文件的旧诊断。
- 诊断条目保留 line/severity(Error/Warning/Info/Hint)/message/source/range，供前端 Problems 面板聚合与跳转。

### 3.9 事件输出与背压

- diagnostics 与 `$/progress` 可能量大，必须以**非阻塞队列 + 分级上限 + 哨兵**方式推给上层（复用 `wf-shell` 的 `EventDispatcher` 分级背压与 `Flush` barrier 思想，`crates/infra/wf-shell/src/event_sink.rs`），慢消费者不得反压读循环。
- 状态事件：`server_started`/`server_exited`/`diagnostics_changed`/`progress` 等，交由 wf-api 转成统一事件（见 4.4）。

### 3.10 语言服务器表与 root markers

- 维护 `语言 → 候选服务器命令 → root_markers` 静态表（可参考 winc 的 server 表设计，但自研配置）：如 rust→rust-analyzer（`Cargo.toml`）、python→pyright（`pyproject.toml`/`setup.py`）、go→gopls（`go.mod`）、ts→tsserver、clangd（`compile_commands.json`）、volar 等。
- **root 选择**：以打开文件向上匹配"最长 root_markers"确定工作区根，作为进程 `current_dir` 与 `rootUri`；无匹配回退项目根（`discover_project_root`）。
- **项目级选择**：允许用户在配置里指定某语言使用哪个服务器/环境内的服务器（如 `.venv`/`node_modules/.bin`），未识别回退默认并告警。

### 3.11 错误模型

- 统一错误枚举：`NotConfigured`/`Disabled`/`Timeout`/`Cancelled`/`CapabilityUnavailable`/`Protocol`/`Connection`/`Process`，并映射到 wf-server 的 `envelope` 错误类别（见 5.2）。

---

## 4. 应用层：`wf-api` lsp 域

### 4.1 管理器与多项目池化（关键结构决策）

- 新增 `crates/app/wf-api/src/lsp/`（门面 `lsp.rs`，紧邻 `pty`，`lib.rs` 加 `pub mod lsp;`）。
- **`LspManager` 以 `DirectoryScope.project_id` 为键池化**：`DashMap<project_id, ProjectLsp>`，每个项目持有其 `rootUri`、按语言的 `wf-lsp` 实例集合、数据目录。原因：wf-agent 是"多连接/多目录"客户端（提供 `DirectoryScope{directory,project,project_id,trusted}`，`crates/app/wf-server/src/directory.rs`），而 LSP 通常以单一 workspace 为根——用 `project_id` 隔离即可并存。
- 与 `DirectoryContext::invalidate` 联动回收对应项目实例；空闲 TTL 回收；单项目内按语言精确复用，避免重复拉起同一语言服务器。
- **参照实现**：pty 的 `global_manager()` 单例 + `sweep`/`shutdown_all`（`crates/app/wf-api/src/pty/state.rs`）——但 LSP 需从"单例"升级为"按 project_id 池化"。

### 4.2 动作与会话 API

- 融合两种既有范式：
  - **声明式动作**（仿 git `registry.rs`/`actions.rs`）：`LspActionSpec{id,danger,params,available,needs_confirm}` + `ACTION_SPECS`，覆盖 `hover/completion/definition/references/documentSymbol/workspaceSymbol/format/rename/codeAction/diagnostics` 等需枚举与校验的请求。
  - **会话/资源式**（仿 pty）：文档打开集合、进程状态查询、重启、日志。
- 对外主入口：`open_document`/`change_document`/`save_document`/`close_document`、`request(project, language, method, params)`、`restart`、`status`。

### 4.3 与 wf-syntax 协同

- 能力可用时（server 声明 semanticTokens）→ 语义高亮优先；否则回退 tree-sitter `wf-syntax` 着色。二者在前端按"能力是否可用"降级（前端据此选择高亮来源）。

### 4.4 事件类型与订阅

- 在 `wf-types` 的事件枚举（`crates/foundation/wf-types/src/events/base.rs`，现有 `PtyExited`/`GitChanged` 等）新增：`LspServerStarted`、`LspServerExited`、`LspDiagnosticsChanged`、`LspProgress`，并补 `as_str`/`FromStr`。
- 诊断/进度经 `infra::events::dispatch`（持久化 + 广播）；前端用 `EventSubscriptionOptions{ event_types: Some([...]) }` 订阅（`crates/app/wf-api/src/infra/subscription.rs`）。这样 LSP 事件既实时推送又可被 `/events` 历史检索。

---

## 5. 传输层：`wf-server` lsp api

### 5.1 路由与注册（复用现有单层 merge 模式）

- 新增 `crates/app/wf-server/src/api/lsp.rs`（或 `api/lsp/` 子模块）。按现有范式注册：
  - `api.rs` 加 `#[cfg(feature="lsp")] pub mod lsp;`
  - `router.rs` 在 `pty` 合并处附近：`#[cfg(feature="lsp")] { domain = domain.merge(api::lsp::routes()); }`
  - `Cargo.toml` 加 `lsp` feature，并**同时纳入 `default` 与 `remote-node`**（否则远端节点没有该域）。

### 5.2 REST 动作端点

- 采用单一动作端点（仿 `POST /api/v1/git/action`，`crates/app/wf-server/src/api/git/actions.rs`）承载枚举式请求：`POST /api/v1/lsp/action`（body `{ action, language, project?, params }`）；读侧（状态/诊断快照）另设 `GET /api/v1/lsp/status`、`GET /api/v1/lsp/diagnostics`。
- 响应用 `envelope::ok`/`error_response`（`crates/app/wf-server/src/envelope.rs`），错误类别由 wf-lsp `error` 映射为 `NotFound/Validation/Timeout/Conflict/...`。

### 5.3 WebSocket 双向通道（仿 PTY 范式）

LSP 是双向流，最佳载体是 WebSocket（复用 PTY 的实现范式，`crates/app/wf-server/src/api/pty.rs`）：

- `POST /api/v1/lsp/{id}/connect-token` 签发一次性 ticket（`TicketScope::Lsp{id}` 类似 `TicketScope::Pty`）；`GET /api/v1/lsp/{id}/connect` 升级 WS。
- 握手鉴权走 ticket + Origin（避免 API key 进 URL）。
- 帧协议自定义 `LspFrame::{ Message(JsonRpc), Diagnostics, Exited, Overflow }`：文本帧承载 JSON-RPC；控制帧承载诊断增量/退出；`Overflow` 用于订阅缓冲溢出（对齐 pty `PtyFrame` 的溢出信号）。
- 心跳（30s Ping）、重连、replay（对齐 pty 的 cursor replay）——对 LSP 而言 replay 主要用于诊断快照补发。
- 流控：参考 pty 的 `credit`/订阅缓冲上限。

### 5.4 鉴权与目录边界

- 复用 `middleware` 的鉴权/CORS/限流/停机守卫（`crates/app/wf-server/src/middleware.rs`）；新增的 WS/流式端点需评估是否加入"新工作负载"清单。
- **workspace root 校验**：LSP 的 `rootUri`/文件操作必须落在请求作用域内——复用 `Extension<Option<DirectoryScope>>` + `scope_dir`/`ensure_path_owned`（`crates/app/wf-server/src/api/fs.rs`、`directory.rs`），禁止越界访问。

### 5.5 关停

- 在 `crates/app/wf-server/src/server.rs` 的关停路径（现有 `global_manager().shutdown_all()` 处）加入 `wf_api::lsp::global_manager().shutdown_all()`，确保所有语言服务器子进程被终止。

---

## 6. 运行时装配与配置

### 6.1 装配（`wf-runtime`）

- `Runtime` 增加字段 `lsp_manager: Option<Arc<LspManager>>`（`crates/app/wf-runtime/src/bootstrap/runtime.rs`）。
- 在 `bootstrap_inner` 的 Stage 4（执行件装配段，紧跟 `code_context` 之后、工具注册之前，`crates/app/wf-runtime/src/bootstrap/inner.rs`）调用 `init_lsp(config, ...)` 构造并按项目预置/懒初始化。
- 需要 API 暴露时在 `api_context.rs` 通过 `ctx.with_lsp(manager.clone())` 挂载；在 `bootstrap.rs`/`lib.rs` 导出访问器。
- 依赖注入沿用既有三种方式（构造注入 `Arc` clone / ctx builder / 访问器方法）。

### 6.2 配置接入（两条路径，按需选择）

- **路径 A（推荐用于"每工作区长驻服务/组件自动安装"）**：仿 `code_context` 放入 `tools.toml [lsp]`——增 `LspConfigInput`（含 `component/require_component/auto_install` 组件键）、`validate`/`transform` 填充默认值、在 `ToolConfigs` 加字段并在 `load_tool_configs` 加 match 分支（`crates/infra/wf-config/src/orchestrator.rs`、`processor/`）。
- **路径 B（推荐用于"语言→服务器集合"）**：仿 `mcp`/`acp`——`{settings_dir}/lsp-settings.json`（全局）+ `{project_root}/.wf/lsp.json`（项目覆盖全局），每项声明 `command/args/env/language/rootMarkers/lifecycle/connectTimeoutSecs/idleTimeoutSecs`（`crates/infra/wf-config/src/mcp.rs`、`acp.rs`；运行时来源 `bootstrap/config.rs` 的 `McpRuntimeConfig/AcpRuntimeConfig`）。
- 建议：**服务器实例/命令表用路径 B，组件二进制自动安装用路径 A**；两者可组合（B 声明语言服务器，A 管理二进制分发）。
- 分层与默认值沿用 wf-config 五层（代码默认 < dotfile < 域文件 < 环境变量 < 程序化 override）。

### 6.3 工作区根

- 单实例场景：取 `config.mcp.project_root`（同 code_context 做法），`rootUri` 用 `file://` 绝对路径。
- 多目录场景：以 `DirectoryScope.project_id`（`crates/foundation/wf-common/src/workspace.rs` 的 `project_id_for`，基于规范化路径 FNV-1a，稳定）为键池化（见 4.1）。
- `discover_project_root` 以 `.git`/`.hg` 向上发现项目根；`root_markers` 用于语言服务器工作区根精化。

### 6.4 资源上限

- 每项目最大语言服务器数、每服务器最大并发请求、单条 `Content-Length` 上限、诊断条目上限、空闲 TTL、内存预算（参考 `wf-config` 的 `limits` 处理器统一放置）。

### 6.5 安全与沙箱

- **默认不套 `wf-sandbox`**：与 ACP/MCP/sidecar 一致（`wf-acp/src/process.rs`、`wf-integration` sidecar 都不套沙箱），仅 `env_clear` 白名单 + `process_group(0)` + `kill_on_drop`。
- **若需沙箱化**：在 spawn 处显式调用 `wf_sandbox::cmd::apply_tokio`（`crates/infra/wf-sandbox/src/cmd.rs`），并**新建专用 profile**——现有默认策略（`default_policy.rs`）禁网且 seccomp 禁大量 syscall，而语言服务器需遍历工作区、监听文件变更（inotify 允许但需放行相关 syscall）、可能联网下载索引；需按语言服务器需要收窄而非套 shell 的 Strict profile。
- **信任门控**：仅对 `DirectoryScope.trusted` 为真的工作区自动拉起语言服务器（语言服务器可能执行项目代码/构建脚本，如 rust-analyzer 触发生成），未信任需显式确认。

### 6.6 生命周期与恢复

- 顶层关停：在 `bootstrap/shutdown.rs` 的 `Runtime::shutdown` 顺序中，于 `code_context_sidecar.shutdown()` 之后、`storage` 之前，遍历所有项目 `LspManager` 停止（停旧确保锁/端口释放）。
- 崩溃自愈：sidecar supervisor 自动重启意外退出的语言服务器（有限次数），并通过 `LspServerExited` 事件通知前端。
- 重配置/热重启：仿 `code_context.rs` 的 `reconfigure_code_context`——先停旧实例再起新，避免独占锁争用。
- **恢复语义**：进程重启后 LSP 索引/会话不做持久恢复，而是冷启动重建；LSP 数据目录应设计为"可再生缓存"（参考 `CODE_CONTEXT_DIR` 的"永不提交"约定）。

### 6.7 远端与容器

- LSP 二进制/工具链须在目标主机就绪（随 wf-server 部署 artifact 或镜像一并提供）。
- 远端健康：现有 `probe` 只验证 `/health` 与 `/api/v1/info`，需为 LSP 另建状态视图（如 `/api/v1/lsp/status` 汇报已启动服务器与就绪态）。
- 升级：`DeployAction::Upgrade` 替换 wf-server 版本时，语言服务器二进制需随之更新。

---

## 7. 关键流程（时序描述）

1. **打开文件**：前端 `openFile` → `didOpen`（languageId/version/text）→ wf-lsp 建文档状态 → 转发语言服务器。
2. **编辑**：`didChange`（增量 range，version+1）→ 语言服务器；旧的该文件诊断在下次 `publishDiagnostics` 前按版本失效。
3. **请求 hover/补全/定义**：前端经 WS/REST → wf-api `request` → wf-lsp 分配 id 发请求 → 读循环按 id 路由响应 → 前端渲染。
4. **诊断推送**：语言服务器 `publishDiagnostics` → wf-lsp 按 uri+version 存储 → wf-api `dispatch(LspDiagnosticsChanged)` → wf-server WS/SSE 推前端 → `setModelMarkers` + Problems 面板。
5. **服务崩溃**：sidecar 检测退出 → `LspServerExited` 事件 → 前端提示/自动重启（supervisor）。
6. **关停**：wf-server shutdown → LspManager 逐项目 `shutdown`（`shutdown`→`exit` 请求/通知）→ 兜底 kill；进程组 + `kill_on_drop` 双保险。

---

## 8. 分阶段落地

| 阶段 | 目标 | 交付要点 |
| --- | --- | --- |
| P0 最小闭环 | 单语言（建议 TypeScript 或 Python）端到端跑通 | `wf-lsp` crate：进程托管（复用 sidecar）+ `framing`（Content-Length）+ `jsonrpc`（id 关联/通知/反向请求/cancel）+ `initialize` + 文档同步 + 诊断；wf-api `LspManager`（单项目）；wf-server `api/lsp`（`connect-token` + WS + 动作端点）；wf-runtime `init_lsp` + shutdown；前端最小接入 |
| P1 多语言与常用能力 | 多语言表 + 常规语义能力 + 多项目 | `servers.rs` 语言→服务器表 + root markers + 项目级选择；hover/completion/definition/references/documentSymbol/workspaceSymbol/formatting；`position.rs` 完整换算；`DashMap<project_id,…>` 池化；`Lsp*` 事件 + Problems 面板数据；`wf-syntax` 兜底切换 |
| P2 增强与生产化 | 高级能力 + 远端 + 安全 | codeAction/rename/semanticTokens/inlayHints；远端/容器 LSP 部署与健康探针；专用 sandbox profile；限流/内存预算/空闲回收；审计与可观测；（可选）DAP 调试 |

---

## 9. 风险与取舍

- **正确性风险（最高）**：`Content-Length` 分帧按字节、`Position` 按 UTF-16 code unit 换算——两处任一错误会导致诊断/跳转错位甚至协议损坏。必须用单测覆盖多字节/emoji/CRLF 场景。
- **进程泄漏**：必须 `process_group(0)` + `killpg` + `kill_on_drop` + Drop 里 join driver；Windows 需补 Job Object（当前缺失）。
- **大消息/大仓库**：header/body 上限、诊断条目上限、结果虚拟化；读循环持续排空 stderr 防阻塞。
- **工具链可得性**：远端/容器主机需预置语言服务器与运行时；缺失时需优雅降级（回退 `wf-syntax` 高亮）并给出可诊断提示。
- **与 Monaco 内建 worker 冲突**：TS/JS 内建 worker 与外部 TS LSP 的补全/诊断会重复，前端需明确"服务端 LSP 优先、内建降级"（配套前端文档）。
- **沙箱兼容性**：默认不沙箱是务实选择；若要沙箱化需专门 profile，否则语言服务器会被默认禁网/禁 syscall 破坏。
- **许可证**：语言服务器各自许可证不同，仅通过进程调用、不链接其代码，通常无传染风险；分发二进制需遵守各自许可。
- **性能**：多项目 × 多语言 × 多会话的内存与并发；需空闲回收与预算控制。

---

## 附录：关键复用点速查

| 关注点 | 复用位置 |
| --- | --- |
| 外部进程 + JSON-RPC over stdio 生命周期 | `crates/infra/wf-acp/src/process.rs`、`connection.rs`、`session.rs`、`capabilities.rs` |
| 长驻子进程托管（SIGTERM→grace→SIGKILL、重启、独占锁） | `crates/infra/wf-integration/src/transport/sidecar.rs`（`start_sidecar`/`RunningSidecar`） |
| 事件分级背压 / UTF-8 跨块解码 / 环形缓冲 / 进程组终止 | `crates/infra/wf-shell/src/event_sink.rs`、`utf8.rs`、`output_buffer.rs`、`backend.rs` |
| 语法高亮兜底 | `crates/infra/wf-syntax/src/lib.rs` |
| HTTP 动作域范式（声明式 registry + 单端点） | `crates/app/wf-api/src/git/registry.rs`、`actions.rs`；`crates/app/wf-server/src/api/git/actions.rs` |
| 会话/资源 + WS 流范式（ticket + 帧 + replay） | `crates/app/wf-api/src/pty/{state,io,session}.rs`；`crates/app/wf-server/src/api/pty.rs` |
| 统一事件 WS / SSE | `crates/app/wf-server/src/ws.rs`、`sse.rs`；`crates/app/wf-api/src/infra/{events,subscription}.rs` |
| 路由/envelope/中间件/目录边界 | `crates/app/wf-server/src/{router,envelope,middleware,directory}.rs` |
| 运行时装配 / 关停 | `crates/app/wf-runtime/src/bootstrap/{inner,runtime,api_context,shutdown}.rs` |
| 配置分层与接入 | `crates/infra/wf-config/src/{orchestrator,layout}.rs`、`processor/`、`mcp.rs`/`acp.rs` |
| 子进程沙箱策略 | `crates/infra/wf-sandbox/src/{cmd,default_policy,profile,runtime}.rs` |
| 工作区根/项目 id | `crates/foundation/wf-common/src/workspace.rs` |
