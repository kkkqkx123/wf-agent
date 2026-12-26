# 从 rpi 借鉴的终端 Agent 能力补齐方案

## 背景

对照终端 AI coding agent `revpidev/rpi` 的功能面,对本框架(`wf-agent`)做了逐项差距分析。结论:引擎能力(compaction、subagent、HITL 审批、usage、MCP、OAuth 登录、模型目录、web_fetch)和 TUI 表现层都已完备或更强,真正的缺口集中在"会话产物导出"这一终端交付面上;其余候选(BM25 工具搜索、settings 跨进程写锁、plan mode 的代码实现)经评估多为过度设计或可直接用现有积木组合,不应重复实现。

本方案遵循项目硬约束:

- **引擎层 `wf-tools` / `wf-resource` / `wf-execution-shared` / `wf-chat` / `wf-agent` / `wf-workflow` 零改动。**
- 功能落点只允许:app 层(`wf-api` / `wf-server` / CLI / TUI)、infra 已有 crate 内的新模块、`wf-plugin` 插件,或纯配置(agent 模板 / workflow 模板)。
- **不新增"单文件 crate";不把前端呈现逻辑下沉到 foundation/infra。** 渲染这类小体量、单一职责、服务特定前端的逻辑,放进对应前端所在的 app 子层,用模块路径组织。代码/注释/日志全英文;禁止 `mod.rs`;不用 `unwrap`。

## 阶段划分

| 阶段 | 内容 | 落点 | 是否改引擎 | 可行性 |
|---|---|---|---|---|
| Phase 1 | 会话对话记录导出(HTML / Markdown) | `wf-cli-shared` 新模块 `transcript` + CLI `message export` | 否 | 高,自包含 |
| Phase 2 | plan mode(只读规划态 + 审批 gate),纯配置/API 装配 | `wf-runtime` 接 custom_source + 模板 | 否 | 中,需接线 |
| Phase 3 | MCP OAuth 2.1 授权 | 引擎外 token 管理 + 现有 MCP 配置注入 | 否 | 中,依赖外部 |
| Phase 4 | 自更新器 | `wf-runtime` / 独立 CLI 子命令 | 否 | 低,依赖分发形态 |

明确不纳入:BM25 工具搜索、settings 双锁协议、codemode(`wf-types` 曝光语义显式排除)、parity harness。

---

## Phase 1:会话对话记录导出(HTML / Markdown)

### 背景

当前只有面向"执行记录集"的结构化导出(`query/export.rs`:JSON/CSV/XML)和面向数据恢复的 `execution_bundle`,没有把一次会话的对话时间线导出成人类可读的 HTML / Markdown。TUI 的 `/copy` 从渲染后的 scrollback 取文本,会丢失 role、时间戳、工具参数、thinking 等结构信息。

### 落点决策

这是**面向终端(CLI/TUI)的呈现功能**,不是一个跨层通用的基础工具。因此渲染器放在 app 层的 CLI 共享库 **`wf-cli-shared`** 的新模块 `transcript`(该 crate 是 headless 与 full-TUI 共用的无 TUI 依赖逻辑,天然覆盖 CLI/TUI 使用场景;它已依赖 `wf-types` / `chrono` / `serde_json`):

- **不改 `wf-common`(foundation)、不改 `wf-api`(服务端 facade)、不改任何 Cargo 清单/lock。**
- 把渲染塞进 `wf-common` 属于层次倒置:让被全 workspace 依赖的最底层承载上层前端关注点,并让渲染改动触发全量重编译——已明确排除。
- 拆分独立 `wf-transcript` 单文件 crate 同样不采纳:单一职责、仅本前端使用,无边界隔离收益。

### 设计要点

- **数据源(保真,不取 scrollback)**:CLI 经 HTTP `by-execution` 端点取消息(客户端自动解包 `ApiEnvelope → PageView`),反序列化为 `Vec<Message>` 后交给渲染器;渲染模块不接触存储或执行上下文。
- **渲染器**:`wf-cli-shared::transcript::SessionExport { title, messages }`,`to_html()` 生成单文件(内嵌 CSS、无外部依赖),`to_markdown()` 生成 Markdown。渲染要素:角色分节、正文、thinking 折叠、工具调用(名称+参数 JSON)、工具结果(错误态)、图片占位、时间戳;HTML 全转义。
- **CLI 命令**:`wf message export --execution <ID> --format html|markdown [--out <PATH>]`。

### 实施任务

1. `wf-cli-shared` 新增 `transcript` 模块(渲染器 + HTML 转义 + 6 项单元测试);`lib.rs` 声明模块。
2. `wf-cli-shared` 新增 `MessageSub::Export` 与 `cmd/message.rs` 导出分支(HTML/Markdown、写文件或 stdout、非法格式报 `Arguments` 错误)。
3. 验证:`cargo test -p wf-cli-shared transcript`;`cargo build -p wf-headless`;`wf message export --help`。
4. 后续(可选):TUI 复用同一 `wf-cli-shared::transcript` 渲染器接入 `/export`;服务端若需 HTML 导出,应在 `wf-server`/`wf-api` 侧另设,不复用本 CLI 模块。

### 非目标

- 不移植 rpi 的上游 viewer 资产;模板自写。
- 不做 share link(依赖 `gh`;若需要走自家 `wf-server` 分享端点)。
- 不改动 `query/export.rs` 既有 JSON/CSV/XML 语义。

---

## Phase 2:plan mode(只读规划态 + 审批 gate)

### 背景

本框架已具备全部原语,无需从 rpi 搬实现:只读 agent `@standard/explorer`(`wf-resource/src/predefined/agent_templates/explorer.rs`)、受限会话风险分级(`wf-tools/src/predefined/risk.rs`)、审批节点 `USER_INTERACTION`(`wf-types/src/node/configs/interaction.rs`)、交接 workflow `@standard/agent-handoff`。`@standard/spec-workflow` 的 `spec_gate/plan_gate` 即是审批 gate 范式。

### 卡点与设计

- 纯"丢文件自动加载"当前不生效:`ResourceConfig.custom_source`(`wf-runtime/src/bootstrap/config.rs`)在生产启动路径从不被赋值,`apply_custom_source()` 是 no-op。这是 app 层接线缺口,可在 `wf-runtime` 修正,不碰引擎。
- 接线后,以纯数据模板提供:`@standard/planner`(只读 `available_tools` + 规划 `system_prompt`)、`plan` workflow(`AGENT_LOOP(planner) → USER_INTERACTION(批准/修订) → ROUTE/DECISION(eq(approved,false) 回 planner)`),结构参照 spec-workflow 的 gate。
- 备选(不改 bootstrap):经 HTTP API(`/workflows/import`、`/agent-definitions`)以 JSON 注册。

### 实施任务

1. `wf-runtime` 接线 `custom_source`(读配置 → 构造 `CustomResourceSource`),补测试。
2. 编写 planner agent 与 plan workflow 示例定义(TOML/JSON)。
3. 端到端验证 + 文档。

---

## Phase 3:MCP OAuth 2.1 授权

现有 MCP client(`wf-tools/src/mcp`)支持 stdio 与静态 header HTTP,无 OAuth。OAuth 作为引擎外 token 服务:新增 infra 叶子模块或复用 `llm-suite-auth` 的 PKCE/device-flow;token 以静态 header 注入现有 MCP 配置,不改 client 协议。

---

## Phase 4:自更新器(可选)

`wf-runtime` 明确非后台更新器。独立 CLI 子命令或可选模块,纯外围;校验/回滚状态机跑在可注入 FS trait 上。首版不做 Windows 热替换事务。

---

## 验证与交付

- 每阶段:`cargo fmt` + 目标 crate `cargo clippy` + 相关 `cargo test`。
- 变更以 git patch 形式交付。
---

## 剩余任务细化方案(执行版)

Phase 1 已在上一个提交落地(`wf-cli-shared::transcript` + `wf message export`)。以下细化 Phase 2–4 的实施范围、文件落点与验收口径,均保持引擎层零改动。

### Phase 2 细化:custom_source 接线 + planner / plan 模板

**目标**:生产启动路径从配置层读取 `resources.toml`,构造 `ResourceConfig.custom_source`,使 `apply_custom_source()` 真正加载外部资源定义;同时以纯数据模板交付只读 planner agent 与带审批 gate 的 plan workflow。

**1. `wf-config` 新增 `resources.toml` 域(infra 已有 crate 新模块)**

- 新增 `crates/infra/wf-config/src/processor/resources.rs`:
  - `ResourcesConfig`(`enabled`、`base_dir`、`tools_path`、`triggers_path`、`prompts_path`、`workflows_path`、`agent_templates_path`、`node_templates_path`、`fragments_path`、`tool_descriptions_path`、`validation_level`),全部 `Option`,与 `wf_resource::CustomResourcesPresetConfig` 字段一一对应。
  - `CustomResourcesValidationLevel { Strict, Lenient }`(小写 serde)。
  - 单测:TOML 解析、缺省值、未知字段/非法 level 报错。
- `processor.rs` 导出新模块;`orchestrator.rs` 把 `resources.toml` 纳入固定域名:`InfrastructurePresetFiles.resources`、`AssembledConfig.resources: Option<ResourcesConfig>`、`ConfigDefaults.resources`、`ConfigOverrides.resources`,按现有三层合并链加载(项目层 > settings 层 > defaults;文件全缺时保留 `None`,与"空配置"区分),并支持 `WF_RESOURCES_ENABLED` / `WF_RESOURCES_BASE_DIR` 环境变量覆盖。
- `orchestrator_env.rs` 注册上述两个环境变量;`orchestrator_test.rs` 补:项目层加载、settings 层加载、programmatic overrides 覆盖、`resources.toml` 缺失返回 `None`。
- `config-examples/infrastructure/resources.toml` 模板(默认 `enabled = false`,列注释字段);同步更新 `docs/config/infrastructure.md` 的域名清单与 `deploy/templates/infrastructure/resources.toml`(`scripts/sync-deploy.sh`)。

**2. `wf-runtime` 接线 `custom_source`(app 层)**

- `bootstrap/config.rs`:
  - `resolve_infra_config` 在 `config.resource.custom_source` 未被程序化赋值时,若 `assembled.resources` 存在且 `enabled != Some(false)`,构造 `wf_resource::CustomResourceSource { base_dir, tools_path, ... , validation_level }` 并写入 `config.resource.custom_source`。
  - `base_dir` 解析:显式 `base_dir`(相对路径锚定项目根,无项目根锚定 settings 目录,再退当前目录);缺省锚定项目根(无项目根用 settings 目录)。
- `bootstrap/tests`:新增 custom resources 用例——临时项目目录写 `.wf/infrastructure/resources.toml` + `.wf/resources/*.json`,断言 `resolve_infra_config` 产出 `custom_source`、`apply_custom_source()` 把模板装入 registry;再断言 `enabled = false` 不加载、programmatic `custom_source` 优先。

**3. 纯数据模板(`config-examples/resources/`)**

- `planner.agents.example.json`:agent template `@standard/planner`,只读 `available_tools`(`read_file` / `glob_search` / `grep_search` / `attempt_completion`),规划型 `system_prompt`(读取代码与需求 → 产出编号计划与验收标准 → 以 `attempt_completion` 交回,并通过 `variables` 写入 `plan_approved=false` 请求人工审批)。
- `plan.workflows.example.json`:workflow `@standard/plan`,图结构:`START → AGENT_LOOP(@standard/planner,输入需求) → USER_INTERACTION(update_variables 将用户回复原样写入 `plan_approved`/`plan_feedback`) → ROUTE(条件 `eq(plan_approved,'approved')` 到 END;默认分支回 planner)`。变量声明 `requirement`(必填)/ `plan_approved` / `plan_feedback`(字符串)。planner 的 system prompt 指示它仅做只读调研与规划;修订轮读取 `plan-chat` 共享上下文里的上一版计划与最新反馈。
- 模板可直接被 `CustomResourceSource` 加载并通过 `validate_workflow_definition` / `validate_agent_definition`(由测试覆盖)。

**验收**:`cargo test -p wf-config resources`、`cargo test -p wf-runtime custom_resource`;样例 JSON 可解析注册。

### Phase 3 细化:MCP OAuth 2.1(Authorization Code + PKCE)

**目标**:在引擎外提供 per-server OAuth 配置、token 存储与刷新;启动时把 access token 以 `Authorization: Bearer` 静态 header 注入现有 `McpSettings`,不改 `wf-tools` MCP client 协议。

**1. 新模块 `crates/infra/wf-config/src/mcp_oauth.rs`(infra 叶子模块,复用 `llm-suite-auth` PKCE 原语)**

- 配置:`mcp-oauth.json`(settings 目录)与 `.wf/mcp-oauth.json`(项目层)合并,`servers.<name>` → `McpOAuthServerConfig { authorization_endpoint, token_endpoint, client_id, client_secret?, scopes[], redirect_uri?, resource?, token_endpoint_auth_method? }`。校验:端点必须 `https://`(localhost / 127.0.0.1 允许 http);必填非空。
- Token 存储:JSON 文件(settings 目录 `mcp-oauth-tokens.json`,无 settings 目录退 `.wf/meta/mcp-oauth-tokens.json`),`0600` 权限、原子写;`McpOAuthToken { access_token, refresh_token?, token_type?, expires_at_ms?, scope? }`,`is_expired(now, leeway)` 提前 60s 视为过期。
- 纯注入:`inject_oauth_headers(&mut McpSettings, &McpOAuthSettings, &McpOAuthTokenStore, now_ms, leeway_ms) -> report`,仅对 streamable-http 且存在未过期 token 的 server 写入 `Authorization: Bearer ...`(覆盖同名静态 header);过期/缺失分别报告,不静默删改其它 header。单测覆盖:注入、覆盖、过期、非 oauth server 不受影响、token_type 归一化。
- 网络流程:PKCE `S256`(`llm_auth::oauth::pkce::new_challenge`),授权 URL 带 `response_type=code/client_id/redirect_uri/scope/state/code_challenge/code_challenge_method/resource`(RFC 8707);token 请求支持 `authorization_code` 与 `refresh_token` 两种 grant、`client_secret_post` 可选;统一用 `llm_auth::oauth::token_request` 表单编码;token 响应解析 `access_token`/`refresh_token`/`expires_in`/`token_type`/`scope`,缺 `refresh_token` 时保留旧 refresh token;提供 `bind_loopback_callback(redirect_uri)` 绑定 127.0.0.1 并返回实际 redirect_uri、`wait_loopback_callback` 接受一次浏览器回调(校验 `state`,返回 `code`)。
- `wf-config` 新增依赖:`reqwest`、`url`、`llm-auth`(均已在 workspace/lock 树内)。

**2. `wf-runtime` 启动时刷新 + 注入**

- `bootstrap/mcp.rs::init_mcp`:加载合并 MCP settings 后,加载 OAuth 配置与 token store;对每个配置了 OAuth 且为 streamable-http 的 server:
  - 有未过期 token → 直接注入;
  - 过期且存在 `refresh_token` → `refresh_access_token` 刷新并写回 store,再注入;
  - 无 token / 刷新失败 → `tracing::warn!`,保留原配置行为,不阻塞其它 server 连接。
- 补测试:`init_mcp` 注入后连接失败也能观察到已写入 header?以纯函数 `prepare_mcp_settings_for_oauth(...)` 单测(同步文件 IO 部分)+ runtime 层注入验证;不发起真实网络。

**3. CLI `wf mcp`(app 层 CLI)**

- `wf-cli-shared` 新增 `args_mcp.rs`(`McpArgs { Login, Status, Logout }`)、`cmd/mcp.rs`、`lib.rs` 声明 `Command::Mcp`。
- `wf mcp login <server> [--settings-dir DIR] [--project-root DIR] [--no-browser] [--no-loopback] [--timeout-secs N]`:读取合并 OAuth 配置 → 绑定 loopback(或手动粘贴回调 URL)→ 打开/打印授权 URL → 换取 token → 写入 token store(0600)。默认路径经 `WF_SETTINGS_DIR` 与全局 `--directory`(缺省当前目录)解析。
- `wf mcp status [--settings-dir] [--project-root]`:列出已配置 OAuth 的 server 及 token 状态(valid/expired/missing),不输出 token 明文。
- `wf mcp logout <server>`:删除该 server 的 token。

**验收**:`cargo test -p wf-config mcp_oauth`(配置校验/存储权限/过期/注入/URL 构造)、`cargo test -p wf-cli-shared mcp`;CLI help 可见 `wf mcp login|status|logout`。

### Phase 4 细化:自更新器(独立 CLI 子命令)

**目标**:纯外围的二进制替换器,不进 `wf-runtime`、无后台进程;沿用现有发布包契约(`wf-agent-cli-<version>-linux-<arch>.tar.gz` + 同名 `.sha256`,`WF_PACKAGE_BASE_URL` / `--base-url`),支持 `check / apply / rollback / status`。

**1. `wf-cli-shared` 新模块 `update`(状态机 + 可注入 FS/传输)**

- `update::model`:版本比较(semver 三段)、平台标识(`linux-x86_64` / `linux-aarch64` / `macos-*`)、发布包命名与校验和文件名约定。
- `update::fs::UpdateFs` trait(读/写/rename/copy/删除/权限/存在性/临时文件 + `current_exe`)与 `StdUpdateFs` 实现;测试用内存 `MemoryUpdateFs` 驱动状态机,不碰真实二进制。
- `update::transport::ReleaseTransport` trait(`fetch_text` / `fetch_bytes`),`HttpReleaseTransport` 用 `reqwest` 实现(超时、重试、HTTP/1.1 兼容),测试用 `StubTransport`。
- 状态机:
  - `check`:比较目标版本与 `CURRENT_VERSION`(构建期 `CARGO_PKG_VERSION`),返回 `UpdateDecision`(up-to-date / available / downgrade refused)。
  - `apply`:下载 tarball 到暂存路径 → 下载并校验 `.sha256`(常量时间比较;缺失默认失败,`--allow-missing-checksum` 放行)→ `tar.gz` 解包到暂存目录 → 定位 `wf` 可执行文件 → 备份当前二进制为 `<exe>.backup` → 原子替换(同目录 rename)→ 写入状态记录;任一步失败或替换异常则从备份回滚并清理暂存。
  - `rollback`:用 `<exe>.backup` 原子恢复并移除状态记录。
  - `status`:报告当前版本、备份是否存在、最近一次更新结果。
- `wf-cli-shared` 新增依赖:`reqwest`、`sha2`(已有)、`tar`、`flate2`、`tempfile`(dev → 正式依赖)。

**2. CLI `wf update`**

- `args_update.rs` + `cmd/update.rs` + `lib.rs` 分发:`wf update check [--version V] [--base-url URL]`、`wf update apply [--version V] [--base-url URL] [--allow-missing-checksum]`、`wf update rollback`、`wf update status`。`apply` 前若 stdin 非 TTY 或 `--yes` 不提示确认。
- 不纳入:Windows 热替换事务、后台自动更新、签名校验(仅 SHA-256)。

**验收**:`cargo test -p wf-cli-shared update`(版本比较、校验和失败回滚、解包替换、rollback 恢复、传输失败清理);`wf update --help` 可见四个子命令。

### 本轮实施记录

- [x] Phase 2:`wf-config` `resources.toml` 域 + `wf-runtime` custom_source 接线 + planner/plan 模板 + 测试
- [x] Phase 3:`wf-config::mcp_oauth` + `wf-runtime` 启动刷新注入 + CLI `wf mcp` + 测试
- [x] Phase 4:`wf-cli-shared::update` 状态机 + CLI `wf update` + 测试
- [x] `cargo fmt`（`wf-config` / `wf-cli-shared` / `wf-runtime`）+ 目标 crate `cargo test` + git patch
- [ ] 目标 crate `cargo clippy`（构建环境未安装 `cargo-clippy` 组件，待本机补跑）

### 验证记录

- `cargo test -p wf-config --lib resources`：5 passed；`mcp_oauth`：7 passed；`orchestrator`：20 passed；`cargo test -p wf-config --lib` 全量：439 passed。
- `cargo test -p wf-cli-shared --lib update`：10 passed；`mcp`：2 passed；`cargo test -p wf-cli-shared --lib` 全量：214 passed。
- `cargo test -p wf-runtime --lib bootstrap::mcp`：2 passed；`test_resolve_infra_config_wires_custom_resource_source`、`test_resolve_infra_config_skips_disabled_resources_and_keeps_programmatic_source`：均 passed。
- `bash scripts/sync-deploy.sh` 已同步 `deploy/templates/infrastructure/resources.toml`；未触碰引擎层 crate，未改动 `wf-tools` / `wf-resource` / `wf-execution-shared` / `wf-chat` / `wf-agent` / `wf-workflow`。
