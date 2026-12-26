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