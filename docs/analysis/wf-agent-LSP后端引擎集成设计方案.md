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

> **实施状态（2026-12-24 修订）**：本文已按评审结论修正后落地 P0，并已完成下文 §10 的全部剩余编码任务：统一事件、空闲回收、文件监视、UTF-8 可选协商与完整换算、配额限额、状态探针端点、可选沙箱配置档、前端多根键控、推送编辑落点、高级能力提供方与补全解析验证。关键修正：sidecar 托管不可直接复用（只复用 `wf-acp` 进程模式）；架构采用**通用 JSON-RPC 透传桥**（前端终止协议语义，后端负责进程/分帧/URI 重写/会话池化），`wf-lsp` 的通用 connection API 保留给后续 agent 工具消费；默认只协商 UTF-16，UTF-8 按服务器配置可选开启；首选语言服务器为 rust-analyzer；信任门控进入 P0；`wf-syntax` 协同删除。已实现模块见 §8 修订表。


1. **LSP 不是从零造轮子，而是"复用进程骨架 + 新写协议语义"。** `wf-acp`（外部 agent 的 JSON-RPC over stdio 客户端）与 `wf-acp` 的进程模式（`process.rs`）已经提供了环境白名单、进程组终止、`kill_on_drop`、stderr 有界 tail 等全部细节，应照此自写 `wf-lsp::process`。注意 `wf-integration` 的 `start_sidecar` **不可直接复用**：其 `SidecarSpec` 没有 stdinpeer，stdout 被 supervisor 按行消费只留 tail，模型是为 HTTP sidecar 设计的；且其自动重启对 LSP 不是透明的（重启后 initialize 状态与全部 didOpen 文档丢失，必须重放）。`wf-shell` 的环形缓冲/背压是 shell 事件专用类型，只借鉴模式不复用类型。
2. **必须新写的只有 LSP 协议层四件事：`Content-Length` 分帧、`initialize` 握手/能力协商、文档同步（`didOpen/didChange/...`）、位置编码（UTF-8↔UTF-16 换算）；以及 `publishDiagnostics` 的版本管理与 `$/cancelRequest`。** 这是 `wf-acp` 完全缺失的部分（它把分帧与 id 关联都藏在 `agent-client-protocol` SDK 内）。
3. **新增 `crates/infra/wf-lsp`（引擎/基础设施层，无 UI 依赖）作为语言服务器客户端核心。** 它在 `wf-api` 之上被组装成"按项目池化"的管理器，在 `wf-server` 之上暴露 REST 动作 + WebSocket 双向通道（复用 PTY 的 ticket + 帧协议范式），在 `wf-runtime` 的 bootstrap 中装配与关停。
4. **多语言/多项目：以三元组 `(project_id, server_id, rootUri)` 为键池化会话：同一 polyglot 仓库下 rust-analyzer（Cargo workspace 根）与 TypeScript 服务器（package 根）互不干扰，嵌套项目各自持有实例。** 这解决了 wf-agent 客户端"多连接/多工作区"与"LSP 进程通常以单一 workspace 为根"的结构冲突。
5. **LSP 进程归属必须与"服务该工作区的 wf-server 进程"同机。** 本地工作区由本地 wf-server 拉起语言服务器；远端/容器工作区由部署在目标主机的 wf-server 拉起（前端经 SSH 隧道到远端 `server_port` 访问 `/api/v1/lsp/*`），不能把语言服务器单独转发——因此语言服务器二进制与工具链必须在目标主机就绪。
6. **默认不套 `wf-sandbox`（与 ACP/MCP/sidecar 一致，仅 `env_clear` 白名单 + `process_group(0)` + `kill_on_drop`）。** 若需沙箱化，应新建专用 profile：默认策略禁网与大量 syscall 会破坏语言服务器的"遍历工作区 + inotify 监听"，需专门放行。
7. **`wf-syntax`（tree-sitter 高亮）与 LSP 是互补而非替代：** 无 LSP 时用 tree-sitter 兜底着色；有 LSP 时以 `semanticTokens` 增强，二者在前端按"能力是否可用"降级切换。
8. **建议分三阶段（修订后）：** P0 打通 rust-analyzer 最小闭环（自有进程托管 + 分帧/JSON-RPC/initialize（仅 UTF-16）/文档同步（含增量应用与崩溃重放）/诊断快照 + WS 透传通道 + 信任门控 + 假服务器集成测试）；P1 多语言表补齐 + 前端多根会话键控 + `didChangeWatchedFiles` 接入文件变更 + applyEdit 落点；P2 codeAction/semanticTokens/inlayHints + 二进制供应链与远端部署决策 + 沙箱 profile。DAP 是独立能力域，不塞进 `wf-lsp`。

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
| `wf-integration` sidecar（`start_sidecar`/`RunningSidecar`） | 仅借鉴监督模式：其 spec 无 stdin、stdout 被按行消费，无法承载双向分帧；自动重启会丢会话状态 |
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
│ wf-api  lsp 域（应用 facade）：LspManager（project_id×server×root 池化）│
│   · 会话/透传转发   · URI 重写(wf://↔file://) · 诊断快照           │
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

### 3.2 进程托管（自写 `process.rs`，复用 `wf-acp` 模式）

- **不复用 `start_sidecar`**：核实其 `SidecarSpec` 无 stdin 句柄、stdout/stderr 被 supervisor 按行读成日志 tail、且围绕 `base_url` 就绪探针建模；LSP 需要 connection 独占的双向分帧 stdio，sidecar 的自动重启还会丢失 initialize 与文档状态（重启必须重放全部 `didOpen`）。照 `wf-acp/src/process.rs` 的模式自写 `wf-lsp::process`（见下条），崩溃恢复由 connection 层在重连时重放文档注册表完成。
- 若不便复用，则最小实现须对齐 `wf-acp` 的 `process.rs` 经验：`env_clear()` + 环境白名单（仅 PATH/HOME/USER/LANG/LC_*/TERM/TMPDIR/SystemRoot，防宿主密钥泄漏）、三路 `Stdio::piped()`、**Unix `process_group(0)`**（整组终止 `npx`/`uvx`/wrapper 的孙进程）、`kill_on_drop(true)`、**stderr 独立 drain + 有界 tail（~64KB）**（语言服务器大量向 stderr 打日志，必须持续排空否则管道写满阻塞）。
- **Windows 注意**：`process_group`/`killpg` 在 Windows 无效，wrapper 孙进程可能残留；生产需补 Job Object（当前 wf-agent 未做，LSP 要跨平台须补齐）。

### 3.3 传输分帧：`Content-Length`（LSP 特有，必须新写）

- **读端**：循环读取直至 `\r\n\r\n` 头部结束符；解析 `Content-Length`（**字节数**，非字符数），设 header 与 body 上限防 OOM；随后**精确读取 N 字节**再 `serde_json` 反序列化。
- **写端**：`serde_json::to_vec` 后按**字节长度**写 `Content-Length: N\r\n\r\n` + body。
- **不可复用**：`wf-acp` 的分帧在 `agent-client-protocol` SDK 内；`wf-shell` 按 `\n` 切文本（`line_dispatcher`），都不适用于 `\r\n\r\n` + 长度前缀。这是本设计最易出错点之一。

### 3.4 JSON-RPC 层

- **请求-响应关联**：自维护 `DashMap<RequestId, oneshot::Sender<Result<Value, RpcError>>>`；读循环收到带 `id` 的响应即路由回对应 oneshot。**必须支持多请求并发 in-flight**（不可照搬 wf-acp 的 `prompt_lock` 单 turn 串行）。WS 透传层另外维护两个 id 命名空间：浏览器 id 原样回显（服务端 id 由 connection 重新分配），服务端请求用 `server-{n}` 字符串 id 下发，互不碰撞。参数/结果保持泛型 `Value`，前端是类型化终止方；后续 agent 工具消费时再在 `wf-lsp` 之上叠加 `lsp-types` 适配。
- **通知**：无 `id`，按 `method` 分发（如 `textDocument/publishDiagnostics`、`$/progress`、`window/logMessage`）。
- **反向请求（server→client）**：`workspace/configuration`、`client/registerCapability`、`workspace/applyEdit`、`window/workDoneProgress/create`、`window/showMessageRequest` 等——handler **立即 `tokio::spawn` 子任务**处理并回包，**绝不能在读循环里同步 await 自己发出的请求**（`wf-acp` 代码注释明确指出这会与有序派发死锁，见 `crates/infra/wf-acp/src/connection.rs`）。
- **取消**：实现 `$/cancelRequest`（带被取消的 `id` 的通知），按 id 找到 pending 并回 `RequestCancelled`。
- **关停序**：`shutdown`（请求）→ `exit`（通知）；之后兜底 kill。区别于 wf-acp 的"drop stdin 触发 EOF"。
- **读写分离**：stdout 读循环与写端分属不同任务，避免双向阻塞；持有锁时不可跨 `await`（先 clone 出所需再 await，对齐 wf-acp 的 `lock(...).clone()` 模式）。

### 3.5 initialize 握手与能力协商

- 发送 `initialize`：`clientInfo`、`capabilities`（声明 `textDocument.synchronization`、`hover`、`completion`、`definition`、`references`、`documentSymbol`、`formatting`、`codeAction`、`rename`、`publishDiagnostics`、`semanticTokens`、`inlayHint`、`workspace.workspaceFolders`、`general.positionEncodings` 等）。
- **`positionEncodings` 协商**：P0 只声明 `utf-16`。依据是 Monaco 的列同样按 UTF-16 code unit 计数，透传时后端零换算、零错位面；协商 utf-8 会立刻要求 P0 就实现完整换算。utf-8 协商与换算的完整路径（3.7 的 `position.rs` 已实现单测，服务于文档注册表的增量应用）推迟到 P1 按服务器需要再开。
- 收到响应后记录 **server capabilities 快照**（`textDocumentSync`、`positionEncoding`、各 `*Provider`），据此决定哪些功能可用（对齐 wf-acp `capabilities.rs` 的快照思路，但字段完全不同）；随后发送 `initialized` 通知。

### 3.6 文档同步

- 维护 `uri → { version, text }` 状态。
- 打开：`textDocument/didOpen`（含 languageId、version、text）。
- 编辑：`textDocument/didChange`，优先增量（带 range 的 `contentChanges`），每次变更 `version+1`；**避免每次击键全量 setValue**（前端侧对应改造见配套文档）。
- 保存：`textDocument/didSave`；关闭：`textDocument/didClose`。
- **不变量**：wf-lsp 维护的文本/编码/分行规则必须与 wf-server 的文件读取一致（否则诊断/跳转行列错位），复用同一套解码约定。增量同步以服务器能力快照为准：声明 Incremental(2) 才发带 range 的变更，否则发全量。
- **外部变更**：`workspace/didChangeWatchedFiles` 由管理器提供透传入口（`notify_watched_files`）；P0 尚未接文件 watcher，agent 落盘编辑与 git 检出造成的未打开文件诊断陈旧是已知限制，P1 接 watcher。
- **注册表偏离**：增量变更应用失败（前端与注册表文本不一致）时仅告警并继续透传，文档重放保真度下降但编辑通道不中断；前端 Monaco 的变更事件是权威来源。

### 3.7 位置编码（LSP 特有，必须新写）

- LSP `Position.character` 默认以 **UTF-16 code unit** 计；Rust 内部为 UTF-8。需实现 **UTF-8 字节偏移 ↔ UTF-16 code unit** 双向换算，正确处理 BMP 外字符（emoji 等占 2 个 UTF-16 unit）。
- `wf-shell` 的 `Utf8ChunkDecoder` 只解决"流式读取不切坏字符"，**不能替代位置换算**。

### 3.8 诊断处理

- `textDocument/publishDiagnostics` 是 server→client 通知，按 `uri` + `version` 存储；**按版本丢弃过期结果**（乱序/旧版本不得覆盖新版本）；`didChange` 后清理对应文件的旧诊断。
- 诊断条目保留 line/severity(Error/Warning/Info/Hint)/message/source/range，供前端 Problems 面板聚合与跳转。

### 3.9 事件输出与背压

- diagnostics 与 `$/progress` 可能量大，必须以**非阻塞队列 + 分级上限 + 哨兵**方式推给上层（借鉴 `wf-shell` 的 `EventDispatcher` 分级背压思想——其类型是 shell 事件专用、不可直接复用；P0 用 tokio broadcast 通道 + 滞后重同步快照实现同等语义），慢消费者不得反压读循环。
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
- **`LspManager` 以 `(project_id, server_id, rootUri)` 为键池化**：每个会话持有其 `rootUri` 与单语言服务器实例。原因：wf-agent 是"多连接/多目录"客户端（提供 `DirectoryScope{directory,project,project_id,trusted}`），而一个 polyglot 仓库内不同语言的根各不相同（Cargo workspace ≠ package 根），且嵌套子项目需要各自的实例——单按项目池化会让第一个打开的语言决定所有服务器的根。前端 P0 仍按 (conn, language) 共享一个客户端（首文件根锚定），多根键控在 P1 补齐；服务端池化已是三元组，不返工。
- 与 `DirectoryContext::invalidate` 联动回收对应项目实例；空闲 TTL 回收；单项目内按语言精确复用，避免重复拉起同一语言服务器。
- **参照实现**：pty 的 `global_manager()` 单例 + `sweep`/`shutdown_all`（`crates/app/wf-api/src/pty/state.rs`）——P0 沿用全局单例形态，内部再按三元组池化；空闲回收保留 `sweep_idle` 入口但未周期驱动，P1 接reaper。

### 4.2 动作与会话 API

- 采用**会话透传**为主、REST 动作面收窄为会话管理（修订，取代初版的双通道设计）：
  - **会话/透传式**（主通道，仿 pty）：`ensure_session`（池化+拉起）、`initialize`（管理器持有握手并缓存参数供重启重放）、`call`/`notify`（泛型转发 + URI 重写 + 文档跟踪）、`restart`、`status`、诊断快照。hover/completion/definition 等请求不再逐个建模为 REST action——前端经 WS 直通，新增语言特性零后端改动。
  - **WorkspaceEdit 落点**：rename/format 由前端 provider 收到响应后应用（Monaco 原生）；服务端主动推送的 `workspace/applyEdit` 在 P0 回答 `applied:false`，其完整落盘语义随 P2 codeAction 一并设计。
- 对外主入口：`open_document`/`change_document`/`save_document`/`close_document`、`request(project, language, method, params)`、`restart`、`status`。

### 4.3 与 wf-syntax 协同

- 修订：删除 `wf-syntax` 协同。核实 `wf-syntax` 全仓仅被 TUI markdown 高亮消费，前端着色走 Monaco 内建语法，`wf-syntax` 与 LSP 之间不存在现成通道；把它写成复用是虚假范围。兜底着色就是 Monaco 语法高亮本身，semanticTokens 作为 P2 的纯增强单独立项（届时需要新建 token 通道时再设计）。

### 4.4 事件类型与订阅（P0 未实现，推迟）

初版拟在 `wf-types` 事件枚举新增 `LspServerStarted` 等并经统一事件总线分发。P0 改用 WS 直推 + REST 快照：诊断走会话 broadcast（含滞后重同步），状态走 status 查询。统一事件接入（服务器启停可被历史检索）保留为后续增强，不阻塞 P0。

## 5. 传输层：`wf-server` lsp api

### 5.1 路由与注册（复用现有单层 merge 模式）

- 新增 `crates/app/wf-server/src/api/lsp.rs`（或 `api/lsp/` 子模块）。按现有范式注册：
  - `api.rs` 加 `#[cfg(feature="lsp")] pub mod lsp;`
  - `router.rs` 在 `pty` 合并处附近：`#[cfg(feature="lsp")] { domain = domain.merge(api::lsp::routes()); }`
  - `Cargo.toml` 加 `lsp` feature，并**同时纳入 `default` 与 `remote-node`**（否则远端节点没有该域）。

### 5.2 REST 动作端点（会话管理面）

实现为会话资源式端点（修订，取代初版的单一 `/lsp/action` 枚举端点——透传后枚举请求面不再需要）：

- `POST /api/v1/lsp/sessions`：按 DirectoryScope（目录/项目/信任）与 `{language_id?, path?}` 确保池化会话并拉起服务器。未信任工作区直接拒绝（见 6.5）。
- `GET /api/v1/lsp/sessions/{id}`：会话状态（含 pid 与就绪态）。
- `GET /api/v1/lsp/sessions/{id}/diagnostics`：诊断快照（`wf://` URI），供 Problems 面板首帧与滞后重同步。
- `POST /api/v1/lsp/sessions/{id}/restart`：重启进程并重放 initialize 与全部已打开文档。

响应用 `envelope::ok`/`error_response`；`wf-lsp` 错误在 `wf-api` 映射为 `NotConfigured→ServiceUnavailable / Conflict / Validation（未信任）`。

### 5.3 WebSocket 双向通道（仿 PTY 范式）

LSP 是双向流，最佳载体是 WebSocket（复用 PTY 的实现范式，`crates/app/wf-server/src/api/pty.rs`）：

- `POST /api/v1/lsp/sessions/{id}/connect-token` 签发一次性 ticket（`TicketScope::Lsp{id}`，与 `TicketScope::Pty` 并列，ticket 中心豁免表同步新增 LSP connect 路径匹配）；`GET /api/v1/lsp/sessions/{id}/connect` 升级 WS。
- 帧即原始 JSON-RPC 文本帧（无自定义 `LspFrame` 枚举）：请求由服务端任务并发处理、通知按序应用、服务端请求经管理器转发给最近attach 的客户端。`initialize` 由管理器截获并持有握手（改写 rootUri/workspaceFolders 并强制 UTF-16），客户端的 `initialized` 通知被丢弃。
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

P0 沿用 PTY 的全局单例形态（修订，取代初版的 `Runtime` 字段方案）：

- `wf-runtime` 新增 `LspRuntimeConfig { settings_dir }`（从 infra settings_dir 继承），`bootstrap/lsp.rs` 的 `init_lsp` 在 bootstrap 中把 settings_dir 交给 `wf_api::lsp::global_manager().set_settings_dir(..)`；会话懒启动，不在 bootstrap 预热任何服务器。
- 关停：`Runtime::shutdown` 中在 ACP 关闭之后调用 `global_manager().shutdown_all()`；`wf-server` 自身的关停路径（PTY 之后）同样调用一遍兜底。两条路径都以进程组终止为最终保险。

### 6.2 配置接入（P0 只做路径 B）

- **路径 B（已实现）**：`{settings_dir}/lsp-settings.json`（全局）+ `{project_root}/.wf/lsp.json`（项目覆盖），每项声明 `id/language_ids/command/args/env/root_markers/connect_timeout_secs/enabled`。类型与加载/合并放在 `wf-lsp::settings`（镜像 `wf-config` 的 acp 合并语义：项目层按 id 覆盖全局、坏文件告警跳过），`wf-runtime` 只把 settings_dir 传给管理器。per-server `env` 同时是 6.5 环境白名单的显式放行口（`RUSTUP_HOME`/`CARGO_HOME`/`VIRTUAL_ENV` 等工具链变量已在进程层内置继承）。
- **路径 A（推迟到 P2）**：组件二进制自动安装涉及跨平台分发、版本与许可证，是独立供应链决策，与 6.7 合并立项；P0/P1 只支持「服务器二进制已在目标机 PATH 中」，缺失时 ensure 返回可诊断的未配置错误，前端降级为纯高亮。

### 6.3 工作区根

- 单实例场景：取 `config.mcp.project_root`（同 code_context 做法），`rootUri` 用 `file://` 绝对路径。
- 多目录场景：以 `DirectoryScope.project_id`（`crates/foundation/wf-common/src/workspace.rs` 的 `project_id_for`，基于规范化路径 FNV-1a，稳定）为键池化（见 4.1）。
- `discover_project_root` 以 `.git`/`.hg` 向上发现项目根；`root_markers` 用于语言服务器工作区根精化。

### 6.4 资源上限

- 每项目最大语言服务器数、每服务器最大并发请求、单条 `Content-Length` 上限、诊断条目上限、空闲 TTL、内存预算（参考 `wf-config` 的 `limits` 处理器统一放置）。

### 6.5 安全与沙箱

- **默认不套 `wf-sandbox`**：与 ACP/MCP/sidecar 一致（`wf-acp/src/process.rs`、`wf-integration` sidecar 都不套沙箱），仅 `env_clear` 白名单 + `process_group(0)` + `kill_on_drop`。
- **若需沙箱化**：在 spawn 处显式调用 `wf_sandbox::cmd::apply_tokio`（`crates/infra/wf-sandbox/src/cmd.rs`），并**新建专用 profile**——现有默认策略（`default_policy.rs`）禁网且 seccomp 禁大量 syscall，而语言服务器需遍历工作区、监听文件变更（inotify 允许但需放行相关 syscall）、可能联网下载索引；需按语言服务器需要收窄而非套 shell 的 Strict profile。
- **信任门控（P0 已实现，属验收项而非增强项）**：仅对 `DirectoryScope.trusted` 为真的工作区拉起语言服务器（语言服务器可能执行项目代码/构建脚本，如 rust-analyzer 触发生成、`tsserver` 插件），未信任时 `ensure_session` 直接返回拒绝错误，前端降级为纯高亮。用户显式确认路径（设置页信任切换）随设置面补齐。

### 6.6 生命周期与恢复

- 顶层关停：在 `bootstrap/shutdown.rs` 的 `Runtime::shutdown` 顺序中，于 `code_context_sidecar.shutdown()` 之后、`storage` 之前，遍历所有项目 `LspManager` 停止（停旧确保锁/端口释放）。
- 崩溃自愈：sidecar supervisor 自动重启意外退出的语言服务器（有限次数），并通过 `LspServerExited` 事件通知前端。
- 重配置/热重启：仿 `code_context.rs` 的 `reconfigure_code_context`——先停旧实例再起新，避免独占锁争用。
- **恢复语义**：进程崩溃不自动重启进程（无 supervisor 兜底），但会话与文档注册表保留在管理器中：前端下一次 attach/请求触发 `restart` 或 ensure 时重spawn → 用缓存的 initialize 参数重握手 → 重放全部 didOpen 文档。已落盘的会话状态不持久化；服务器进程自身的索引是可再生缓存（参考 `CODE_CONTEXT_DIR` 的"永不提交"约定）。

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

## 8. 分阶段落地（修订版）

| 阶段 | 目标 | 交付要点 | 状态 |
| --- | --- | --- | --- |
| P0 最小闭环 | rust-analyzer 单语言端到端跑通 | `wf-lsp` crate：自有进程托管（照 `wf-acp/process.rs` 模式）+ `framing`（Content-Length）+ `jsonrpc`（id 关联/通知/反向请求/cancel）+ `initialize`（仅 UTF-16）+ 文档注册表（增量应用/版本）+ 诊断版本管理 + 位置换算；`wf-api` `LspManager`（全局单例、三元组池化、信任门控、URI 重写 `wf://work/`、重启重放）；`wf-server` `api/lsp`（sessions REST + ticket WS 透传）；`wf-runtime` 装配与双路关停；内置服务器表（rust/go/python/typescript）与设置加载；前端最小接入（见前端文档） | 已实现 |
| P1 多语言与常用能力 | 多根会话 + 外部变更保真 | 前端按解析根键控会话（嵌套项目各自命中）；文件 watcher 接入 `didChangeWatchedFiles`；`workspace/applyEdit` 完整落点（服务端推送编辑的应用语义）；utf-8 协商开关与完整换算路径；completion resolve 已在前端实现、补服务端假服务器验证；空闲 reaper 周期驱动；统一事件接入（`Lsp*` 事件） | 已实现（§10.1–10.4、10.8–10.10） |
| P2 增强与生产化 | 高级能力 + 供应链 + 安全 | codeAction/semanticTokens/inlayHints（推送编辑随之定型）；**语言服务器二进制供应链**（分发/版本/许可/升级，与远端部署合并立项）；远端健康探针；专用 sandbox profile；限流/内存预算；DAP 作为独立能力域另行设计，不进入 `wf-lsp` | 编码项已实现（§10.5–10.7、10.10）；供应链与 DAP 为决策项，见 §10.11 |

P0 的取舍记录：不是类型化 facade——IDE 前端手写窄 JSON-RPC 客户端（无新依赖）终止协议语义，后端只做透传桥与会话治理；类型化消费（给 agent 工具）待 `wf-lsp` 通用 API 之上有真实消费者时再叠 `lsp-types` 层。语言服务器本体、二进制分发与 Windows Job Object 均不在 P0。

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

## 10. 剩余任务实施细化（修订后）

P0 已落地。以下按依赖顺序细化 P1/P2 剩余任务：先补引擎层可测原语与配置面，再补管理器治理（事件、回收、限额、监视、编码翻译），然后贯通传输与运行时，最后补前端多根与高级能力。二进制供应链与沙箱强制是决策项而非编码项，单列说明边界。

### 10.1 统一事件接入

- 现状缺口：语言服务器启停与诊断变化只在会话内可见，统一事件总线无对应类型，历史检索看不到服务器生命周期。
- 修改面：在类型层新增服务器启动、退出、诊断变化三类可观察事件；管理器持有可选的事件总线句柄（运行时装配时注入，未注入则静默），在进程成功拉起、进程退出通知抵达、诊断集被接受时发布，元数据只带会话与服务器标识、根目录、状态与计数，不带诊断正文。
- 验收：事件类型可按名称反查；假服务器集成路径下启动与诊断事件可见；未注入总线时现有行为不变。

### 10.2 空闲回收周期驱动

- 现状缺口：管理器已有按空闲时刻清扫的入口，但无人周期调用，会话只在进程关停时回收。
- 修改面：运行时装配时启动周期任务（默认每分钟一轮，空闲阈值可配，零值关闭），句柄随运行时关停在语言服务器总关停之前中止；同时修正清扫判定：客户端槽位锁被占用时视为有附着，不得误杀。
- 验收：空闲且无附着的会话被周期回收，有附着会话永不被清扫，关停顺序无悬挂任务。

### 10.3 文件变更监视接入

- 现状缺口：管理器已有间交通知入口，但无任何生产者，agent 落盘编辑与检出造成的未打开文件诊断陈旧。
- 修改面：在管理器内为每个会话根目录启停递归文件监视，事件经短窗合并去重后按创建/变更/删除映射为协议变更类型并批量下发；忽略版本库与构建产物目录，限制单批条数；监视失败只告警不阻断会话，重启与关停时同步停监视。
- 验收：根内文件新建/修改/删除在合并窗后到达服务器；被忽略目录不产生通知；重启不重复监视。

### 10.4 位置编码协商开关与完整换算

- 现状缺口：桥强制只协商 UTF-16；服务器若选 UTF-8，后端无换算路径，诊断与跳转会错位。
- 修改面：服务器条目新增可配置的编码偏好列表（默认仅 UTF-16；配置 UTF-8 时追加 UTF-16 兜底），握手后记录实际协商编码；仅当协商为 UTF-8 时在管理器边界启用翻译——出站按文档文本把 UTF-16 列换为 UTF-8 字节列（增量编辑用变更前文本），入站（含诊断存储、结果、服务器反向请求参数）反向换算；无文档文本可依的点位原样透传并告警。语义令牌等整数数组不参与换算。
- 验收：UTF-16 路径零行为变化；UTF-8 模式下 emoji 行的悬停点位、增量范围、诊断列、定义跳转与编辑落点换算正确（单测覆盖）。

### 10.5 配额与限额

- 现状缺口：会话数、单文件诊断数、文档注册表、并发在途请求均无上限，大仓库或异常服务器可无界占用内存与进程。
- 修改面：管理器设全局会话上限（运行时配置，未设时给保守默认，零为不限）；每服务器条目可设单文件诊断上限与空闲阈值；诊断存储、文档注册表与连接在途表各自设硬上限，超限拒绝或截断并告警，不静默丢弃编辑通道。
- 验收：超限时新建会话被明确拒绝而非拉起新进程；诊断与文档超限行为可测。

### 10.6 远端状态视图与二进制探针

- 现状缺口：缺失的服务器二进制只在首次打开文件时以未配置错误暴露，远端部署无健康视图。
- 修改面：引擎层提供命令可达性探针（绝对路径判存在与可执行，相对名查路径环境）；管理器汇总有效服务器表探针结果与现存会话；传输层新增状态端点与会话列表端点，沿用现有信封与鉴权。
- 验收：未安装工具链的服务器在状态视图中明确标记缺失，现存会话含进程与就绪态。

### 10.7 专用沙箱配置档（可选 opt-in）

- 现状缺口：进程层无沙箱挂点；现行默认策略禁网且系统调用面窄，直接套用会破坏遍历工作区与文件监听。
- 修改面：沙箱层新增语言服务器专用策略构造（宽松模式、拒绝名单语义、根目录与临时目录读写、允许子进程），进程层留通用挂点回调由上层注入是否启用；服务器条目以配置档名显式开启，默认不启用，挂点失败则拉起失败（不静默裸奔）。引擎层不直接依赖沙箱层。
- 验收：未配置配置档时行为与现状一致；启用后策略只允许根内读写；策略构造可单测。

### 10.8 前端多根会话键控

- 现状缺口：前端按连接加语言共享单个客户端，首个文件锚定的根决定全部会话，嵌套项目文件会落到错误根的服务器。
- 修改面：会话解析改为按文件路径先向后端申请池化会话，再按会话标识复用客户端；目录到客户端的解析结果缓存，同步查找只返回已解析绑定，未解析时提供方保持静默降级；资源释放仍按连接广播关闭以文档跟踪为准。
- 验收：同仓库两个根的同语言文件各自命中对应会话；同根多目录只开一个客户端连接。

### 10.9 服务端推送编辑完整落点

- 现状缺口：前端对推送编辑一律回答未应用，服务器主动编辑（重命名联动、代码动作附带编辑）不落地。
- 修改面：前端注册推送编辑处理器，将变更集与文档变更集解析为按目标文件分组的编辑序列，对已打开模型按版本校验后逆序应用，未打开目标或含创建/重命名/删除类变更时整体回答未应用；解析逻辑与模型无关的部分独立成纯函数单测。
- 验收：已打开文件的多处编辑一次应用且版本不匹配时拒绝；含不可落地变更时明确未应用。

### 10.10 高级能力补齐（代码动作、语义高亮、内在提示）与补全解析验证

- 现状缺口：能力声明与提供方均未接通这三类请求；补全解析前端已实现但无服务端验证。
- 修改面：初始化能力声明补齐三类；前端注册对应提供方——代码动作映射编辑与命令（命令经统一命令注册表转发执行请求并落回编辑），语义高亮以静态词表行使全量令牌，内在提示映射标签与种类；假服务器补齐补全与解析应答，连接级集成测试覆盖补全到解析的往返。
- 验收：三类能力在假服务器上往返可达；无服务器时全部静默降级不报错。

### 10.11 供应链与调试域的决策边界（不编码）

- 二进制供应链：分发渠道、签名、版本与许可证是部署决策，非本次代码范围；本次只交付探针与显式命令路径现状，决策前语言服务器须由目标机预置。
- 沙箱强制默认：专用配置档为可选开启，默认仍走环境白名单路径，避免未验证组合破坏主流服务器。
- 调试适配器（DAP）：独立能力域，另行设计，不进入语言服务器客户端。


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
