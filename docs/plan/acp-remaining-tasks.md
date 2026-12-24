# ACP 外部 Agent 剩余任务清单

范围：`acp-external-agent-integration.md` 实施记录之后确认的遗留项。按安全收益与依赖顺序排列，逐项完成；编译与测试在 devs 服务器执行（见 `docs/dev/devs同步与远程编译指南.md`）。

## 实施状态（本轮）

| 任务 | 状态 | 说明 |
|---|---|---|
| R1 | 完成 | 远程条目不宣告 fs/terminal；条目 env 过滤加载器变量；连接错误附 stderr 尾部；删未用的 SDK `process` feature（锁文件仅移除 async 子树 11 包）；`ResourceLink` 纳入门控 |
| R2 | 完成 | `AcpUsageInfo` 只留上下文占用与费用，删除从未赋值的六个 token 字段 |
| R3 | 完成 | 管理器后台 idle 巡检（5 秒tick）、shutdown 停巡检；KeepAlive 豁免 idle |
| R4 | 完成 | `AcpPromptRequest::text_turn` 与 `wf_tools::acp::{workdir_for_context, host_for_context}` 单实现，工具/工作流/直连三姿态收敛 |
| R5 | 完成 | 后台回合注册表（256 上限修剪）+ `external_agent_result` 工具；`wait=false` 允许新建会话，回传 `background_id` |
| R6 | 完成（降级） | 快照新增 `auth_state`/`auth_accounts`，`auth/status` 查询与 `auth/status_update` 通知合并进快照，认证端点 + 前端按钮；elicitation 显式 decline（到 followup 的完整映射仍未做） |
| R7 | 完成（定位） | wf 侧直连会话注册表 + 建/回合/读/删端点，历史折叠记录，删会话取消在途回合；旧一次性 prompt 端点删除。注意：仍不是 conversation 树后端，事件流重放集成属后续 |
| R8 | 完成 | 设置条目 PUT/DELETE + `<redacted>` 回填既有密钥 + 热注册/注销；空配置也建管理器；前端编辑/新建/删除表单。OpenAPI 快照已刷新（`WF_REFRESH_OPENAPI`），前端类型经 codegen 更新；服务层仍用手写类型走原始请求助手 |
| R9 | 完成 | `wf acp` 子命令：list/probe/authenticate/session-create/turn/get/delete（wf-cli-shared） |
| R10 | 完成 | 设置页展示会话标题与 plan/notice/compaction 摘要；回合历史记录 notices 数组 |
| R11 | 完成 | `mapping.rs` 中立 `WireUpdate` 枚举，v1 转换单点，折叠层版本无关 |
| R12–R15 | 设计完成、实施延后 | 触发条件与步骤见各节；v2 未激活、原生 MCP-over-ACP 未挂载、Registry 未实现、TUI 未接入，均保持显式拒绝/诚实降级 |

验证（devs）：`check.sh` 全仓 `cargo check --locked` 通过；定向测试 `wf-acp`（含 live_session）、`wf-api`、`wf-tools`（592）、`wf-cli-shared`（196）、`wf-runtime`（222）、`wf-types`/`wf-config`、`wf-server` lib+集成（436 passed，1 个既有 flaky 中间件测试在全量并行下偶发 503、单独运行通过，本轮跳过该单测执行其余全部）均通过。前端本地 `npm run check`（0 错误）、`lint:ui`、`lint:i18n`、node-kind/display-model vitest（80 项）通过。

附带修复（与 ACP 无关的既有失败）：`http_auth_stream` 集成测试未同步中间件 `allow_query_param` 默认关闭的变更，测试配置已补显式开启。

## R1 能力宣告与环境加固

- 客户端能力按条目来源计算：远程条目不宣告 fs/terminal（远程 agent 不得默认驱动本地文件与终端），stdio 条目沿用管理器配置；代替当前管理器级全量宣告。
- 子进程条目 env 覆盖过滤加载器变量（`LD_*`/`DYLD_*`），与终端侧 `agent_env_allowed` 同口径。
- 连接失败/超时错误附带子进程 stderr 有界尾部（`stderr_tail` 已采集但从未 surfaces）。
- 根依赖去掉未使用的 SDK `process` feature（连接由手写 spawn 落实 env allowlist，feature 无消费者）。
- prompt 内容门控补齐 `ResourceLink` 的 `embedded_context` 检查。

## R2 用量契约清理

- `AcpUsageInfo` 删除从未被赋值的 token 字段（prompt/completion/total/reasoning/cache），只留稳定面真实可得的上下文占用与费用；明确不发 `ExecutionStreamEvent::Usage`（稳定 v1 `usage_update` 无逐回合 token 数，不伪造）。

## R3 生命周期补齐

- 管理器后台 idle 巡检任务周期调用 `disconnect_idle`（当前只在回合开始时顺带调用，无请求时连接永不主动释放）。
- `KeepAlive` 条目豁免 idle 断开；`Eager` 只影响注册时连接，与 `KeepAlive` 区分（当前两者等同）。

## R4 共享组装层

- `AcpPromptRequest::text_turn` 构造器统一三姿态的必填字段默认值，三处调用方只填差异字段。
- `wf-tools` 暴露 `workdir_for_context` 与 host 构造帮助函数，工具/工作流/直连三处的工作目录推导与 host 组装收敛到单实现。

## R5 后台回合闭环

- 连接管理器后台回合注册表：`run_prompt_background` 立即返回回合 id，结果（outcome 或错误）存注册表供查询，记录数有界修剪。
- `wait=false` 允许新建会话（不再要求既有 session_id）；新增 `external_agent_result` 内置工具按回合 id 取状态与结果。
- 原 `wait=false` 的"结果只进日志"语义废止。

## R6 认证与 elicitation

- 能力快照新增认证状态与账号列表字段；驱动注册 `auth/status_update` 通知处理，新增 `auth/status` 查询方法并合并进快照。
- `authenticate` 方法已有实现但无调用方：新增 `wf-api` 与服务端端点，前端设置页提供认证动作按钮。
- elicitation 注册显式 decline 处理器（当前走 Method not found 的隐式路径）；到 followup 的完整映射仍排后续，decline 是诚实降级而非伪造交互。

## R7 直连会话后端

- `ApiContext` 持有直连会话注册表（wf 侧会话 id → agent、ACP session id、工作目录、回合历史、取消令牌）。
- 端点：建会话、回合、读会话（含历史折叠记录）、删会话（删即取消在途回合）；回合的取消令牌注册在会话上，DELETE 可跨请求取消。
- 旧的一次性 `POST /acp/agents/{id}/prompt` 端点删除（开发阶段不保留兼容面），前端设置页改为经会话端点连续发送，会话 id 持久化到本地存储。

## R8 设置面条目编辑与热重载

- 管理器新增 `unregister`；bootstrap 在配置了 settings 路径时即使条目为空也创建管理器（使空状态下可经界面新建）。
- `wf-api` 条目 upsert/delete：写全局设置文件（无全局路径时写项目 `.wf/acp.json`），env/headers 中 `<redacted>` 占位回填既有真值后落盘；写后触发管理器注册/注销热生效。
- 服务端 PUT/DELETE 端点；前端设置页增条目编辑表单（传输、命令、env JSON、信任、生命周期）与删除动作。

## R9 headless CLI 接面

- `wf-cli-shared` 新增 `acp` 子命令族（列表、探测、认证、会话建/回合/读/删），经既有 HTTP 客户端范式调用服务端会话面。

## R10 事件消费者

- 设置页展示会话标题与 plan/notice 类更新摘要（outcome 已携带结构化字段）；直连回合结果中保留原始更新供界面归纳，不再让自定义事件无消费者。

## R11 wire 中立化（v2 前置）

- `mapping.rs` 引入中立更新枚举，v1 `SessionUpdate` 的转换收敛到单点函数，`TurnFold` 只消费中立类型；为后续 v2 转换留同位接入点。

## R12 v2 协商激活（延后，触发条件明确）

- 现状：`V2First` 配置字段存在，连接时显式拒绝并给出原因分类。R11 完成后线缆层已中立化。
- 激活条件：出现 v2-only 的实际 agent，或 SDK v2 面稳定。届时步骤：启用 `unstable_protocol_v2` → 会话驱动按协商版本双栈 → 协商失败仅版本不支持与 initialize 无效两类回退 v1 并保留错误分类。在此之前不预写双栈代码。

## R13 MCP-over-ACP 原生桥（延后，设计先行）

- 现状：声明式 stdio/http MCP 已通（仅新建/load 会话），`mcp_acp` 恒 false，polyfill 未启用——诚实降级。
- 设计要点（实施前必须先定）：桥上工具调用必须经回合宿主的审批/作用域/检查点策略（复用 `ToolAcpHost` 同源路径），不得让外部 agent 经桥绕过宿主策略直达工具注册表；按条目能力宣告协商，不宣告不挂载。
- 触发条件：SDK `unstable_mcp_over_acp` 面稳定，或出现只吃原生 MCP-over-ACP 的目标 agent。

## R14 ACP Registry 来源（延后，安全评审前不实施）

- Registry 条目等于从远端目录取启动命令执行。实施前必须先有来源校验、签名/完整性验证与用户确认设计；设置面只编辑本地条目不与 Registry 混为一谈。

## R15 TUI 接面（延后）

- headless（R9）覆盖脚本面，web 设置页覆盖管理面；TUI 面板待直连会话后端（R7）的会话面稳定后，经共享层列表/选择接入，避免在会话契约未定时双栈维护。
