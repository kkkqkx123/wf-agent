# CUA 电脑操作集成设计

> 背景：需要为 agent 提供桌面操作能力。`trycua/cua` 的 `cua-driver` 是一个说 MCP 的本地桌面驱动：观察（桌面/窗口/无障碍大纲/截图）、输入（点击、拖动、滚动、键入、按键、剪贴板）、应用与窗口生命周期、状态校验、批处理、录制回放，全部通过同一套工具暴露。仓库已有外部集成层 `wf-integration`、MCP 连接管理 `wf-tools::mcp` 与工具审批、风险、曝光体系，具备直接内化的条件。
> 范围：`wf-integration`（配置、组件解析、连接构造）、`wf-tools`（内化工具、风险、曝光、会话、结果语义）、`wf-config`（`[computer]` 段）、`wf-runtime`（装配与状态）。
> 方式：只描述设计与改造方向，不贴完整代码；外部二进制不进仓、不链接；本轮不做真隔离。
> 事实基准：`cua-driver` 0.74.2（`cua-driver-contract` 的 contract manifest 与 `cua-driver-core` 的授权/风险表）。

## 1. 结论速览

1. CUA 在本项目里的正确形态是**一个说 MCP 的第一方外部能力**，不是一套需要单独编排的沙箱系统。接入点只有两种传输：**stdio 子进程**（`cua-driver mcp`）与 **streamable HTTP**（`/mcp` 端点）。除传输外的一切——工具 id、风险、曝光、审批、会话、失败码、内容块——都复用仓库已有机制。
2. `wf-integration::computer` 只做传输、配置、组件解析、凭据注入与错误分类；工具语义、风险、审批、会话编排在 `wf-tools::predefined::computer`；装配在 `wf-runtime`。这与 `remote_tool` 的 MCP 内化路径同构，不破 crate DAG。
3. **不重塑 driver 的参数 schema**。工具面在装配期由 `tools/list` 发现，框架只加 id 前缀、描述、风险、曝光、审批、会话注入与结果语义。driver 的输入带跨字段约束（`click` 的 `target` 与 `x/y`/`element_token` 二选一、`deny_unknown_fields`），手写 domain schema 必然漂移。
4. 走**内化**路径（`computer_*` 稳定 id），不走通用 `mcp_{server}__{tool}` 曝光：后者无法表达审批分级、会话策略与风险分级，且会与内化路径双重注册。
5. 内容链路已就绪：MCP `image` 块会被转成富内容块并以 data URL 投递，`text/plain` 只截文本块。截图不需要额外改造就能进模型；`[computer].text_only` 只控制 driver 侧是否产出图（以及 OpenAI Chat 编码器如何承载），而不是无条件给 driver 加 `--text-only`。图片能否进模型取决于**编码器形态**（Chat 协议的 `tool` 消息不能内联图片，需旁挂到后续 `user` 消息；Anthropic / Responses / Gemini 可内联），由 codec 决定，装配期没有逐请求的模型能力过滤链路。
6. 桌面形态的审批是**建议性 + 可审计**的边界，不是安全边界；真隔离（每 run 一容器/VM、独立 OS 用户）明确不在本轮范围，见 §9。

## 2. 接入面

| 接入面 | 形态 | 适用场景 | 主要约束 |
|---|---|---|---|
| `cua-driver mcp` | MCP over stdio | 与图形会话同机的宿主 | 需要桌面会话与系统授权；macOS 默认代理到 Spaces 守护进程，`--direct` 才自持 runtime |
| `/mcp`（`cua-spacesd` 或任意 MCP 前端） | streamable HTTP | 远端桌面、容器、已部署的桌面服务 | 需要 Bearer token；`tools/list` 与 `tools/call` 语义与 stdio 完全一致 |
| `cua-driver call` / `list-tools` | 短进程 CLI + JSON | 冒烟验证、契约快照 | 每次起进程，不适合交互 |
| gRPC / Cua SDK / `cua` CLI | 宿主服务 | 媒体流、viewer、快照、多运行时 | 需要独立服务层，不进 `wf-integration`，本轮不做 |

**工具面不写死在文档里。** 以 `tools/list` 为准，当前 driver 分六组：

- 会话：`start_session`、`get_session`、`list_sessions`、`end_session`。
- 观察：`list_apps`、`list_windows`、`get_window_state`、`get_desktop_state`、`get_screen_size`、`get_cursor_position`。
- 输入：`click`（含 `button`/`count`）、`drag`、`scroll`、`move_cursor`、`type_text`、`press_key`、`hotkey`、`clipboard_read`、`clipboard_write`。
- 应用与窗口：`launch_app`、`kill_app`、`set_window_frame`、`invoke_menu`。
- 校验与批处理：`verify_state`、`run_steps`、`run_script`。
- 光标、录制回放、视觉扩展：`get_agent_cursor_state`、`set_agent_cursor_*`、`start_recording`、`stop_recording`、`replay_trajectory`、`parse_visual_regions`、`install_*`。

`launch_app`、`kill_app`、`run_steps`、`get_config`/`set_config`、录制与视觉扩展由平台侧注册；`verify_state` 与 `check_permissions` 则在 28 个可移植工具清单内（`read_only: true`）。无论归属如何，**清单必须来自运行时发现**：driver 在不同平台注册不同的工具集，运行时 `tools/list` 才是唯一权威，可移植清单只能用于文档说明。

许可：`cua-driver`、`cua` SDK/CLI、Lume 为 MIT；`cua-spacesd`、relay、Spaces 全家桶为 **FSL-1.1-MIT**（源可用、非竞争、两年后转 MIT）；`cua-perception`（含 OmniParser）为 AGPL-3.0，默认不集成。**接容器即引入 FSL 组件，接独立 driver 二进制是纯 MIT。**

## 3. 与现有架构的对接点

- `wf-integration` 已有 `transport`（外部地址与托管进程）、`component`（二进制存储与安装）、`remote_tool`（外部工具适配）。新增 `computer` 模块复用同样的三段式：配置模型 → 组件解析 → `McpServerConfig` 构造。
- `wf-tools::mcp::connection::McpConnectionManager` 同时支持 stdio 子进程与 streamable HTTP，握手走 rmcp 的生命周期协商。电脑工具不新建连接栈，只登记一个逻辑 server。
- `wf-tools::mcp::internalize` 定义了"第一方 MCP 内化"规则：保留风险、稳定 id、允许表。电脑工具走这条路。
- 通用 `.wf/mcp.json` 只适合验证：无法表达审批分级、会话策略与组件校验，且会重复曝光。
- 工具结果必须能携带图片与结构化内容——该能力已落地，见 §1 第 5 条。

## 4. 两种传输，一套语义

| | 桌面 | 远端 / 容器 |
|---|---|---|
| 传输 | stdio 子进程 `cua-driver mcp` | streamable HTTP `http://<host>:<port>/mcp` |
| 目标解析 | 组件存储 → 绝对路径 → PATH | 不需要二进制，URL + token |
| 认证 | OS 授权（TCC / AT-SPI / UIAccess） | `Authorization: Bearer <token>`，只经环境变量或文件注入 |
| driver 会话 | `session` 参数（适配器注入） | 同左（不使用 per-run header，理由见 §9） |
| 许可 | MIT | 视 MCP 前端而定（spacesd 为 FSL） |
| 定位 | 人机同机协作，策略为建议性边界 | 部署形态差异，隔离强度取决于外部宿主 |

**统一的地方：** 同一套工具 id、风险、审批、会话与失败码。切换形态只改 `[computer].backend` 与 `url`。容器形态不引入 gRPC、不要求定制镜像、不需要 `docker exec` 桥接——`/mcp` 就是同一个工具注册表的 HTTP 前端。

### 4.1 桌面形态的启动参数与环境

`cua-driver mcp` 的开关中，只有 `--text-only` 进了框架配置（`[computer].text_only = "always"`）。`--direct` 在 macOS 上是 TCC 归属选择（自持 runtime 而非代理到 Spaces 守护进程），跨平台默认行为不同，不由框架统一注入；`--socket`、`--grant` 同理属于部署侧决定，不是本轮配置项。

策略与权限走环境变量，由 `wf-integration` 校验后注入：

| 变量 | 用途 | 默认 |
|---|---|---|
| `CUA_DRIVER_POLICY_FILE` | 策略文件路径 | 配置为空则不注入；配置了但文件不存在视为配置错误 |
| `CUA_DRIVER_PERMISSION_MODE` | `standard` / `bounded` | `standard` |
| `CUA_DRIVER_DISABLE_UNRESTRICTED` | 禁止升级到 `unrestricted` | **恒注入 `1`**，除非显式 `allowUnrestricted` |
| `DO_NOT_TRACK` | 跨工具遥测 opt-out | **恒注入 `1`**，除非显式 `telemetry = true`（driver 默认外发产品遥测，桌面 agent 必须默认关掉） |

`--text-only` 只随 `[computer].text_only = "always"` 传入，不做无条件开关：同一进程里同时服务视觉模型与文本模型时，全局关图会把视觉模型也阉割。`text_only = "auto"` 等价于放行截图；图片是否最终进模型由** codec 的承载能力**决定（OpenAI Chat 把工具结果里的图旁挂到紧随其后的 `user` 消息，Anthropic / Responses / Gemini 内联在工具结果里；只支持文本的端点可用 `compat.tool_result_images = "text_only"` 拒收）。仓库里不存在逐请求按模型能力裁剪图片的链路，因此这里不再声称"由已有能力链路决定"。

## 5. 会话模型

- **一个执行一个 driver 会话。** 会话名由 `execution_id` 派生，适配器在每次调用时注入 `session` 参数；模型永远看不到会话 id，也不管理它。
- **不使用 per-run 的 `X-Cua-Agent-Session` 头与 `DELETE /mcp`。** 那套要求"一个 run 一条 MCP 连接"，与"一个进程一条连接"的连接管理模型冲突，属于真隔离范畴（§9）。`session` 参数在两种传输上等价可用，因此统一用它。
- **空闲 TTL 是 5 分钟。** 长时间思考或等待审批后，会话可能已被回收。适配器在接近 TTL 时先 `get_session` 探活；探活失败则重建会话并**只对幂等调用重放一次**（观察类与 `idempotentHint=true` 的输入类），非幂等调用直接把"会话已过期"作为可重试失败返回。
- **输入必须串行。** 0.74.2 的 driver **自带**输入车道：`Lane::Desktop` 会等待拿锁，`Lane::Pid` 在忙时立刻返回 `input_busy`。适配器这把锁（粒度为"后端实例"而非"会话"：观察类不持锁，声明写入或静态表列为输入类的工具持锁）因此是**冗余的第二道串行**，拦不住 pid 车道冲突，也不该被当成唯一保障。`input_busy` 已映射为可重试的 `timeout`；"driver 没有全局输入锁"的旧前提不成立。未列入静态表的工具按 `readOnlyHint != true` 决定是否持锁，避免每版 driver 加工具都要改名单。
- **收尾。** 会话本身有 5 分钟空闲 TTL 兜底，`computer_end_session` 作为模型可见的可选优化保留；"执行结束即结束会话"的确定性钩子留待与执行生命周期改造一起做（§9），本轮不假装已经有了它。

## 6. 风险、曝光与审批

### 6.1 风险取并集

框架的 `ToolRiskLevel` 关心副作用与可逆性，driver 的 `risk.class`（R0–R4）关心信息暴露 + 副作用，两者不能互相替代：

```
最终风险 = max_by_strictness(框架静态表[工具名], driver 风险映射, annotations 映射)
```

driver 侧映射：`r0 → ReadOnly`、`r1（输入类）→ Execute`、`r2（含内容的读）→ ReadOnly + 人审`、`r3 及以上 → System`、`unclassified → System`（失败关闭）。
`annotations` 映射：`readOnlyHint=true → ReadOnly`、`destructiveHint=true → System`、`readOnlyHint=false → Execute`；两者都没给时不作主张，静态表自行决定。

静态表必须存在：`rmcp` 的 `Tool` 类型在反序列化时会丢掉 driver 放在 `tools/list` 结果项**顶层**的 `risk` 与 `capabilities` 对象，动态值拿不全。静态表兜住"改不改都安全"，发现期若两侧不一致则取严：注解比静态表更严时用 `warn!` 记录（表已过时），静态表比注解更严时用 `debug!`（有意覆盖，例如截图对 driver 是只读、这里按最大信息暴露处理）。输入串行不靠表内名单：`readOnlyHint != true` 的工具一律持锁，避免每版 driver 加工具都要改名单。

反向要点：**观察类不是无害读**。driver 把 `get_window_state`、`get_desktop_state`、`kill_app` 列为 R3，把 `list_apps`、`list_windows`、`clipboard_read` 列为 R2——屏幕内容与已装应用本身就是敏感信息。因此观察类与输入类都要人审。

### 6.2 曝光用现有四档

`wf_types::tool::ToolExposure` 已有 `Direct` / `DirectModelOnly` / `Discoverable` / `Hidden`，`wf-tools::tool_exposure` 已实现四桶与 `general` 注入。

| 档位 | 工具 | 风险 | 理由 |
|---|---|---|---|
| `Direct` | `get_screen_size`、`get_cursor_position`、`get_session`、`list_sessions`、`start_session`、`end_session`、`get_config` | `ReadOnly` | R0：无用户内容、无副作用 |
| `Direct` + 人审 | `list_apps`、`list_windows`、`clipboard_read`、`verify_state`、`check_permissions` | `ReadOnly` | R2：读操作，但会暴露已装应用与剪贴板 |
| `Direct` + 人审 | `get_window_state`、`get_desktop_state` | `System` | R3：整屏/整窗内容，信息暴露面最大 |
| `Direct` + 人审 | `click`、`drag`、`scroll`、`move_cursor`、`type_text`、`press_key`、`hotkey`、`clipboard_write`、`invoke_menu`、`set_window_frame`、`launch_app` | `Execute` | R1：有副作用，逐次可批，且需串行 |
| `Discoverable` | `run_steps`、`get_agent_cursor_state`、`set_agent_cursor_*`、`parse_visual_regions` | `Execute` | 低频、占 schema、可经 `general` 调用 |
| `Hidden`（需显式 allow） | `run_script`、`kill_app`、`set_config`、`install_extension`、`install_ffmpeg`、`replay_trajectory`、`start_recording`、`stop_recording` | `System` | 破坏性 / 不可逆 / 改驱动自身配置 / 持续录屏 |
| `Discoverable` + 人审（兜底） | 未在表中的新工具 | `Execute` | 未知不等于危险，只是一次执行；仍 Discovery-only + 人审 + 持锁（`readOnlyHint != true` 时） |

人审通过现有 `requires_manual_gate` 标记实现，不新增编排概念；`Hidden` + 显式 allow 就是允许表（配置键现为 `reveal_tools`，`allow_tools` 作为旧名兼容），不是白名单，不需要第二套开关。

**成本漂移**：上表是按 0.74.2 可移植契约估算的约 25 个 `Direct`；真机 `tools/list` 实测是 **27 个 `Direct`，schema + description 约 19k tokens/轮**（全量 66 个约 43k），且把工具改成 `Discoverable` 并不免费（单工具元数据行约 261 tokens）。因此"工具太多"的解法不是换曝光桶，而是按 agent 场景裁剪可用池，见 `docs/plan/tool-preset-design.md`。

## 7. 结果语义

driver 的 `structuredContent` 是 `{effect, route, delivery, evidence, summary}`：

| effect | 语义 | 框架处理 |
|---|---|---|
| `confirmed` | 已确认生效 | 成功 |
| `partial` | 部分生效 | 失败，`partial_failure`（模型修，不进熔断） |
| `unverifiable` | 已发送但无法验证 | **成功 + 未验证标记**，保留 driver 原话 |
| `suspected_noop` | 已发送但大概率无效 | 同上 |
| `refused` | 被 driver 侧拒绝 | 失败，按错误码 |

`isError:false` 不等于做成了。把 `suspected_noop` 当成功而不标注，agent 会"点了一堆没生效的按钮然后汇报完成"——这是电脑操作最常见的失败模式，而连续失败计数拦不住它，因为它不是失败。

`route` 与 `delivery` 作为一行紧凑标记附在结果文本里（`accessibility` 与 `synthetic_events` 的可靠性差异很大；`background` 与 `foreground` 决定是否抢了用户焦点）。

driver 稳定错误码到框架失败码的映射：

| driver | 框架 | 可重试 |
|---|---|---|
| `user_busy` | `timeout` | 是（用户正在操作桌面） |
| `capture_expired` / `capture_stale` / `capture_generation_mismatch` | `tool_reported_failure` | 是（重新观察再操作） |
| 无障碍树版本冲突 | `tool_reported_failure` | 是（重新取快照） |
| `background_unavailable` | `tool_reported_failure` | 视是否允许前景升级 |
| `target_missing` / 窗口不存在 | `not_found` | 否 |
| 权限未授予（TCC / AT-SPI / UIAccess） | `scope_denied` | 否，附授权路径 |
| 策略拒绝 | `approval_denied` | 否 |
| token 缺失或无效 | `upstream_error` | 否 |
| 输出不可解析 | `internal` | 否 |

**不新增失败码。** `ToolFailureCode` 是 wire 词汇，新增会牵动前端映射与熔断语义；`unverifiable`/`suspected_noop` 不是失败，用结果标记表达。

## 8. 配置

新增 `[computer]`（与 `[shell]`、`[code_context]`、`[remote_tool]` 同级）：

| 字段 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `enabled` | bool | `false` | 未启用不注册任何工具 |
| `required` | bool | `true` | 启用但未就绪：启动失败还是告警停用 |
| `backend` | `desktop` \| `container` | `desktop` | 传输选择 |
| `binary` / `component` / `component_version` / `require_component` | string/bool | 空 | Config → Store → PATH 三跳，与 `remote_tool` 一致 |
| `url` | string | 空 | 容器形态的 `/mcp` 地址 |
| `token_env` / `token_file` | string | 空 | token 只经环境或文件；两者同时存在时 env 优先 |
| `server_name` | string | `computer` | 逻辑 server 名，与通用 MCP 命名空间隔离 |
| `policy_file` | string | 空 | 注入 `CUA_DRIVER_POLICY_FILE` |
| `permission_mode` | `standard` \| `bounded` | `standard` | 注入 `CUA_DRIVER_PERMISSION_MODE` |
| `allow_unrestricted` | bool | `false` | 默认注入 `CUA_DRIVER_DISABLE_UNRESTRICTED=1` |
| `text_only` | `auto` \| `always` \| `never` | `auto` | `always` 关图并传 `--text-only`；`auto` 放行截图、是否投递由 codec 承载决定（`compat.tool_result_images` 可让只支持文本的端点拒收）；`never` 强制带图 |
| `allow_tools` / `deny_tools` | list | 空 | 与曝光表求交 / 相减；`Hidden` 只能靠 `allow_tools` 放行 |
| `session_idle_renewal_ms` | u64 | `240000` | 超过则先探活 |
| `call_timeout_ms` / `startup_timeout_ms` | u64 | `60000` / `30000` | 单位后缀按仓库规范 |

所有默认值失败关闭：`enabled=false` 时一条都不注册；`allow_tools` 缺省不额外放宽。

## 9. 非目标：不做真隔离

桌面形态里，driver 的授权只能在"通过 MCP 协议发起的调用"这一层生效。driver 自己的授权设计文档写得很明确：同 OS 用户下能执行任意代码的 agent 可以绕过 daemon。本仓默认提供 `execute_command`，因此桌面形态的"driver 策略 + 框架审批"是**建议性 + 可审计**的双层提示，而不是强制边界。

本轮明确不做：

- **每 run 一容器 / 一桌面**的租约与生命周期编排；
- **per-run MCP 连接**（`X-Cua-Agent-Session` + `DELETE /mcp` 的确定性收尾）；
- 容器创建、镜像构建、资源限额、工作区挂载与产物清理；
- 独立 OS 用户、沙箱、VM 等级的隔离；
- gRPC 客户端、媒体流、HTML5 viewer、快照回滚、Cua SDK 多运行时；
- `cua-perception`（AGPL）。

容器形态在本轮只支持"**外部已存在的 `/mcp` 端点**"：给 URL 与 token 就连，不管它是谁起的。想要真隔离时，把这一段（容器生命周期 + per-run 连接 + 独立凭据）作为独立方案再设计。

## 10. 失败与降级

- 启用即承诺：`enabled=true` 且 `required=true` 时，二进制缺失、握手失败、token 缺失、`tools/list` 为空都让启动失败，并给出可操作的失败类。这与 `remote_tool`（"附加能力，失败可忽略"）是**有意的差异**，因为电脑工具一旦被模型看见就会被反复尝试，静默缺失比报错更贵。
- `required=false` 时降级为"工具不注册 + 告警"，并在状态里留下未就绪原因。
- 截图无法投递时按模型能力降级为文本观察，并在工具描述里说明能力降级；不把 base64 塞进文本，也不返回空结果。
- 输入被审批拒绝、目标窗口不存在、会话过期、桌面锁屏都是工具级失败，错误码稳定、可重试位明确（§7）。

## 11. 测试

- 单元：配置校验与默认值、组件解析、曝光与允许表求交、风险并集、`effect` 解析与错误码映射、会话命名与注入、输入串行锁。
- 契约：用桩 MCP 服务覆盖文本、图片、结构化内容、`isError`、`effect` 各档；验证内化后的 id、风险、曝光；`tools/list` 快照进基线，上游漂移时测试先响。
- 端到端（按环境变量启用，默认忽略）：桌面形态覆盖"列窗口 → `get_window_state` → 用 `element_token` 点一次 → `verify_state` → 截图进模型"；容器形态覆盖 URL + token 连通、一次观察、一次输入。
- 回归：启用但未授权时启动失败；与通用 `mcp_*` 路径不重复注册；结果不丢图片与结构化内容。

## 12. 分阶段交付

| 阶段 | 内容 | 出口标准 |
|---|---|---|
| C0 契约摸底 | 手工装 driver，`list-tools` 存快照；stdio 打通一次完整回路；实测 rmcp 协议版本协商、`tools/list` 元数据可见性、各平台可用性 | 快照进测试基线；`effect` 与错误码样本齐全 |
| C1 前置改造 | MCP 工具元数据补齐（`idempotent` / `openWorld` 进 `McpToolInfo`），让重试策略与"是否越出本机"可判定 | 独立可测，不依赖 CUA |
| C2 桌面形态 | `[computer]` 配置、`wf-integration::computer`、工具内化、曝光与审批、会话注入与串行、`effect` 映射、视觉/文本双模 | 启用未授权时启动失败；不重复曝光；截图能进模型 |
| C3 容器形态 | 同一套工具换 streamable HTTP + Bearer；只接外部已存在的 `/mcp` | token 不进上下文/日志/快照 |
| C4 真隔离与增强（按需） | 容器生命周期与 per-run 连接、执行结束的确定性会话收尾、gRPC 媒体流、Cua SDK 多运行时、`cua-perception` | 出现明确需求时单独设计 |
