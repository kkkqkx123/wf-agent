# ego-browser 浏览器集成设计

> 背景：在 WSL 环境中使用 Windows 宿主上已安装并运行的 ego-lite（ego-browser），为 agent 提供浏览器操作能力。与 cua-driver 的桌面驱动不同，ego-browser 不说 MCP、不提供 daemon/服务端点，唯一可编程入口是 `ego-browser nodejs`（内嵌 Node 运行时）。本设计复用 cua 集成的分层与失败策略，但执行层走 CLI 短进程而非 MCP 连接。
> 范围：`wf-integration`（配置、组件解析、目标构造、探针）、`wf-tools`（脚本执行器、会话、截图回传、审批授权）、`wf-config`（`[browser]` 段）、`wf-runtime`（装配与状态）、可观测（`/health`）。
> 方式：只描述设计与改造方向，不贴完整代码；外部二进制不进仓、不链接；本轮不做真隔离。
> 事实基准：ego-lite 0.6.4.33（`ego-browser 0.6.4.33 / chromium 158 / node v26.13.0`），Skill 指南 v2.2.1（`ego-browser skill` 输出，367 行）。

## 1. 结论速览

1. ego 在本项目里的正确形态是**受管脚本执行器**，不是第二套 MCP 内化。工具面不是"装配期发现的固定清单"，而是图灵完备的 JS 脚本，因此不设静态风险/曝光表——整个执行器按最高档处理（风险按执行计、人审默认逐次）。
2. 只注册两个原生工具：`browser_run`（执行脚本，串行、默认人审）与 `browser_finish`（显式收尾，不人审）。固定 Page API 封装不做：Skill 指南版本化且语义丰富，手写封装必然漂移，这与 cua 设计"不重塑参数 schema"是同一原则。
3. 会话模型比 cua 更简单：TaskSpace/Page 在 browser service 侧持久化，跨进程按数字 id 复用；`--session`（Node 变量保持）在当前版本输出捕获失效，不用。适配器只维护"执行→空间 id"映射，状态不在进程里。
4. WSL 桥接已验证可行：直接 spawn `/mnt/c/.../ego-browser.exe`（WSL interop），`C:\...` 拼写复用 cua 已有的 `/mnt` 翻译；脚本投递走 stdin 管道而非 argv，避免引号剥离；不经过 `pwsh.exe`。
5. 与 `[computer]` 正交共存：OS 桌面走 MCP，浏览器走 CLI；工具 id 前缀、授权记忆、readiness 状态各自独立，同一执行可同时使用两者而不互相抑制授权。

## 2. 接入面

| 接入面 | 形态 | 用途 | 约束 |
|---|---|---|---|
| `ego-browser nodejs`（stdin 脚本） | CLI 短进程，每次新 Node 进程 | 唯一的脚本执行通道 | stdin 管道投递；脚本不继承调用方环境变量；只用绝对路径 |
| `ego-browser skill` | 版本化 usage 指南输出 | 启动探针 + 模型侧 API 参考 | 以 `[ego-browser:skill] end of guide` 结尾为完整性标记 |
| `ego-browser --version` | 版本自报 | 组件版本校验 | 首行 `ego-browser x.y.z` |
| `--ego-server-name=<name>` | 命名 browser service | 多 profile/多租户隔离 | 可选配置，原样透传 |

**明确不用的面**：`--session`（本版本无输出，不可用）；`import`（profile 导入是部署期人工动作）；`upgrade`（升级需用户确认，agent 不自动执行）；`nodejs -e` 长脚本（引号经 Windows 命令行转义不可靠，只用于单行探针）。

## 3. 与现有架构的对接点

- `wf-integration` 新增 `browser` 模块，复用 `component` 的三段式（配置 → 组件解析 → 可执行目标），但不构造 `McpServerConfig`：产物是"可执行路径 + 服务名"的简单目标，连接栈（`McpConnectionManager`）复用不上。
- `wf-tools::predefined` 新增 `browser` 模块：`browser_run`/`browser_finish` 两个原生工具，Stateless handler + 私有执行器。与 `computer` 一样走动态注册（不进 `all_definitions`），避免与通用 MCP 注册器双重曝光。
- 审批层复用手动门标记与授权记忆机制，但授权记忆与 computer 分表（目标命名空间不同：桌面是窗口/进程，浏览器是整个 service，混表会互相抑制对方的弹窗）。
- 结果内容块复用 MCP 内容块形态（`text`/`image`），截图经 `/mnt` 翻译读回后以同形态投递，codec 侧无需改造。

## 4. 执行语义

一次 `browser_run` 调用按固定顺序执行：取本执行的空间（无则以执行派生的唯一名创建并记录数字 id）→ 组装包装脚本（空间绑定头 + 模型脚本）→ stdin 投递子进程 → 超时/取消竞速等待 → stdout 即结果文本 → 从输出中 harvest 截图路径并回读 → 组装内容块返回。

- 包装头只做三件事：复用数字 id 取回空间、注入约定常量（截图目录等）、声明保留前缀避免命名冲突。模型脚本原样透传，不改写、不校验，失败由 service 报错原文返回。
- 超时杀进程不可靠时（Windows exe 经 interop 的信号语义）按"放弃等待"处理：状态在 service 侧，下一次调用复用同一空间继续，不存在进程内残留。
- 输出截断：stdout 超过上限截断并注明；截图按数量上限回传，超限或超大只留占位说明。
- 并发：同一 service 的脚本调用串行（默认单 service 全局一把锁；命名 service 按名分锁）。

## 5. 会话模型

- **一个执行一个 TaskSpace**。空间名由 `execution_id` 派生（`taskSpace(name)` 语义是复用或创建，重试安全）；数字 id 由适配器记录，后续调用按 id 复用。
- **无 TTL，无探活**。TaskSpace 不像 driver 会话那样 5 分钟过期；空间一直可用直到显式 `finish`，因此不需要 cua 式的探活/重放逻辑。
- **收尾是显式的且必须的**。执行结束钩子对映射中的空间发 `finish({keep:[]})`（尽力，失败只记日志）；`browser_finish` 作为模型可见的提前收尾。空间不清会越积越多，这是比 cua 更需要确定性收尾的地方。
- 用户接管（`handOff`/`takeOver`）由模型按 Skill 指南自行处理，适配器不封装：那是人机协作流程，不是执行器状态。

## 6. 风险、审批与授权

- `browser_run` 定为执行级风险且默认逐次人审：脚本图灵完备，不存在"只读脚本"的静态判定；`browser_finish` 定为交互级且不人审（对标 `end_session`）。
- 审批展示全文脚本（参数即脚本原文，无需额外组装）。
- 授权颗粒度只支持两档：`per_call`（默认，每次都问）与 `per_execution`（一次授权管整个执行，目标即整个 service）。`per_target` 对自由脚本无稳定的目标身份，退化为 `per_call`（与 cua"目标不可解析则逐次询问"一致）。
- 浏览器授权记忆与 computer 分表：同一执行同时用桌面与浏览器时，一方的 `per_execution` 授权不得抑制另一方的弹窗；执行结束各自清空。
- 与 cua 相同：审批是建议性、可审计的边界，不是隔离边界；真隔离不在本轮范围。

## 7. 结果语义

- 成功载荷：模型打印的 stdout 全文（截断注明）+ 回读的截图（MCP image 块形态）。失败载荷：exit 非零/超时/取消的分类错误，附 stderr 尾部。两种都不猜测"生效与否"：浏览器脚本自带快照/截图验证循环，适配器只诚实传递。
- 截图 harvest 规则：只收模型输出中出现的 Windows 绝对路径图片（经 `/mnt` 翻译存在才读），不扫描目录、不猜路径；数量与单张大小设上限，超限留占位说明。
- 不设 `effect` 分级：effect 体系描述的是"驱动声称的动作效果"，脚本执行只有"进程成功/失败"二值，错误分类（超时/取消/执行失败）已足够模型决策。

## 8. 配置

`[browser]` 段（fail-closed：`enabled` 为 false 时注册零工具）：

- 开关与失败策略：`enabled`、`required`（语义与 `[computer]` 相同：启用且必需的后端未就绪则启动失败，否则降级并记录原因）。
- 二进制：`binary`（绝对路径 pin，`C:\...` 拼写自动翻译为 `/mnt/...`；裸名仅作回退）、`component`（默认 `ego-browser`，空字符串禁用 store）、`component_version`（`--version` 校验）、`require_component`。解析语义与 `[computer]` 一致。
- 服务：`server_name`（可选，透传 `--ego-server-name`）。
- 超时与容量：`call_timeout_ms`（单次脚本执行，默认比桌面更宽松）、`startup_timeout_ms`（`skill` 完整性 + `nodejs` 就绪探针共用）、`script_max_chars`、`stdout_max_chars`。
- 不设的项：token（无认证）、proxy（直连本地 exe）、遥测开关（无此能力）、`text_only`（截图正是浏览器任务的核心产出）。

## 9. 非目标

- 不封装固定 Page API 工具（`navigate`/`click`/`fill` 等）：Skill 指南版本化演进，封装即漂移；模型直接写脚本，`help()` 可自查 API。
- 不自动 `upgrade`、不做 `import`、不代替用户完成 onboarding（缺命令/版本过旧时按 Skill 指引把步骤还给用户）。
- 不做真隔离、不做录制回放转储、不做多 service 调度（单 service 全局串行起步，按名分锁留给命名 service）。
- 前端 fixture/命令面板的浏览器状态展示是后续项，本轮只保证 `/health` 的 `browser` 字段与现有 `computer` 字段同口径。

## 10. 失败与降级

失败类与 computer 同词汇：缺二进制/组件不可用（装材料可修）、握手失败（`skill` 不完整或 `nodejs` 就绪失败，附阶段与用时）、空间失败（创建/收尾异常，执行可继续，收尾只记日志）、配置错误。`required = false` 时一律降级为"无浏览器工具 + readiness 记录原因"，`/health` 可查。

## 11. 测试

- 单元（无外部依赖）：配置校验（路径 pin/`C:\` 翻译/超时下限）、脚本包装（头尾拼接、保留前缀、超限拒绝）、输出解析（空间 id 提取、截图路径 harvest、截断注记）、授权记忆分表（浏览器授权不影响 computer，反之亦然）。
- 集成（需 Windows 侧 ego-lite，仅 WSL 手动/条件运行）：`skill` 完整性探针、建空间→复用→收尾全链路、截图回读、超时放弃等待后复用同一空间继续。
- 模板漂移：`scripts/sync-deploy.sh --check`（browser.toml 与 computer.toml 同规则）。

## 12. 分阶段交付

1. `wf-integration::browser`（配置、目标、探针、readiness）；
2. `wf-tools::predefined::browser`（执行器、两工具、截图回传）+ 审批授权分表；
3. `wf-config [browser]` + `wf-runtime` 装配 + `/health`；
4. 模板与文档（`browser.toml` 双份同步、`infrastructure.md`、`tools.toml` 注释）；
5. 集成验证（WSL 真机）与前端展示后续项。
