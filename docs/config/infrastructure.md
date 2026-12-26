# 基础设施配置（infrastructure/）

基础设施配置位于 `{layer}/infrastructure/`，共十一个固定文件名。由 `ConfigOrchestrator` 按优先级链加载并合并，随后应用 `WF_*` 环境覆盖与程序化覆盖。

| 文件 | 配置类型 | 作用 |
|---|---|---|
| `storage.toml` | `StorageConfig` | 工作流 / 检查点 / 任务持久化后端 |
| `metrics.toml` | `MetricsConfig` | 指标采集器、保留窗口、异常阈值、导出地址 |
| `sandbox.toml` | `SandboxGlobalConfig` | 脚本沙箱 profile 与路由规则 |
| `file-checkpoint.toml` | `FileCheckpointConfig` | 工作区文件快照与恢复 |
| `tool-approval.toml` | `ToolApprovalConfig` | 工具级审批策略 |
| `prompt-update.toml` | `PromptUpdateConfig` | 任务边界系统提示词采纳策略 |
| `presets.toml` | `PresetsConfig` | 预定义工具 / 提示词启用 |
| `tools.toml` | `ToolConfigs` | 文件工具与 shell / code-context 覆盖 |
| `limits.toml` | `LimitsConfig` | agent / workflow / 执行 / 压缩限制 |
| `retention.toml` | `RetentionConfig` | 执行历史 / 任务 / 检查点的按时间保留策略 |
| `resources.toml` | `ResourcesConfig` | 外部资源定义文件来源（`ResourceConfig.custom_source`） |

## storage.toml

- `type`: `sqlite` | `postgres` | `memory`
- `app_name`: 默认数据库路径派生使用的应用名
- `[sqlite]`: `db_path`、`enable_wal`、`enable_logging`、`readonly`、`file_must_exist`、`timeout`（ms）、`auto_vacuum`（`NONE`/`FULL`/`INCREMENTAL`）、`journal_size_limit`、`page_size`、`maintenance_interval_ms`
- `[postgres]`: `host`、`port`（默认 5432）、`username`、`password`（支持 `${DB_PASSWORD}`）、`database`、`ssl`、`pool_size`、`min_connections`、`idle_timeout`、`connection_timeout`、`max_uses`
- 环境覆盖：`WF_STORAGE_TYPE`、`WF_STORAGE_SQLITE_DB_PATH`

## metrics.toml

- 全局：`enabled`、`enable_periodic_reporting`、`reporting_interval`、`retention_ms`（默认 3600000）、`http_addr`（可选导出服务）
- `[anomaly_thresholds]`：`max_error_count`、`min_success_rate`、`max_tool_error_rate`、`max_checkpoint_failures`
- 每个采集器段（如 `[workflow_metrics]`）：`buffer_size`、`flush_interval`、`enabled`、`retention_ms`、`strict_labels`、`allowed_label_keys`
- 采集器包括：workflow、node、agent、event、tool、token、config、error、resource、agent_loop、subgraph、template、retry_budget、timeout、checkpoint、compaction、http
- 环境覆盖：`WF_METRICS_ENABLED`

## sandbox.toml

全局沙箱配置，fail-fast 校验。

- `mode`：`Disabled` | `Lenient` | `Strict`
- `audit_logging`：是否记录审计事件
- `default_profile`：无规则匹配时使用的 profile
- `[[profiles]]`：命名 profile，含 `name`、`description`、`mode`、各语言策略链（`shell_strategy` 等）与 `[profiles.policy.*]`
- `[profiles.policy.shell]`：`denied_commands`、`dangerous_patterns`、`read_commands`、`write_commands`
- `[profiles.policy.python]` / `javascript` / `lua`：模块允许/拒绝列表、Lua 能力开关
- `[profiles.policy.filesystem]`：允许读写删执行路径、`copy_on_write`、`max_file_size`
- `[profiles.policy.process]`：子进程、fork/exec、syscall allowlist
- `[profiles.policy.network]`：`access`、域名/端口、DNS
- `[profiles.policy.resource]`：CPU / 内存 / 磁盘 / 超时限制
- `[[rules]]`：`match_field`（`language` 或 `script_name`）、`match_pattern`（glob）、`profile`
- 环境覆盖：`WF_SANDBOX_MODE`

## file-checkpoint.toml

- `enabled`：是否启用工作区文件快照
- `workspace_root`：覆盖工作区根目录
- `custom_ignore_patterns`：追加忽略模式
- `[storage]`：`type`（仅 `sqlite`）、`db_path`
- `failure_behavior`：`warn` | `error` | `ignore`
- `approval_policy`：`none` | `auto` | `llm` | `manual`
- `conflict_behavior`：`marker` | `fail` | `approval`
- `manual_watch`、`manual_poll_ms`：手动 watcher
- `gc_interval_secs`、`gc_retention.keep_recent_heads`：物理 GC
- `default_scope`：无显式 scope 时的默认执行文件范围（`enabled`、`read_prefixes`、`write_prefixes`、`checkpoint_prefixes`、`untracked_write_prefixes`、`workdir`；缺失继承，显式空列表拒绝全部；`untracked_write_prefixes` 由路径授权预设注入，可写但不受检查点追踪，也不受工作区根约束）
- `store_in_workspace`：对象库存放在工作区 `.wf-checkpoint-git`
- `max_file_size`：单文件内容上限（字节）
- `scope_serialization`：shell 采样窗口串行化（`enabled`、`lock_timeout_ms`）
- `baseline`：基线选择（`mode`、`branch`、`commit_prefix`、`behind`、`tag`、`failure_behavior`）
- `sync`：Git 同步（`auto_commit`、`auto_import`）
- `collaboration`：多会话共用工作区协作（`enabled`、`file_conflict_mode` 取 `off` / `notify` / `require_ack`、`presence_ttl_ms`、`lock_default_timeout_ms`、`auto_lock_commands`、`command_lock_rules` 数组（`resource`、`executables`、可选 `args_prefix`）、`worktree_root`）；零预算或非法资源名在启动期失败；协作目录优先 `.wf/coordination`，不可写时回退到按规范工作区路径派生的用户数据目录，命令锁使用操作系统文件锁保证跨进程互斥
- 环境覆盖：`WF_FILE_CHECKPOINT_*`（enabled、workspace_root、manual_watch、manual_poll_ms、gc_interval_secs）

## tool-approval.toml

- `enabled`：是否启用宿主默认工具级审批
- `[options]`：可选策略覆盖；未设置字段继承 balanced 基线
- 覆盖字段包括：`security_preset`、`categories`（`always_allow_read_only/write/execute/mcp/network/interaction`）、`auto_approve_patterns`、`file_permissions`、`path_grants`、`command`、`mcp`、`network`、`allow_write_protected`
- `active_presets`：会话启动时批量生效的路径授权预设名；`scratch` 为内建预设，根目录取进程临时目录
- `[presets.<name>]`：`paths`、`operation`（`read`/`write`/`read_write`）、`checkpointed`、`ttl_secs`、`disclosure`（`paths`/`category`/`none`）；工作区外路径必须设 `checkpointed = false`，路径支持 `~/` 与 `{{TEMP_DIR}}` 展开
- 路径授权只放宽审批判定；落盘仍由执行作用域与检查点门裁决；密钥、凭据与证书不受授权影响
- 空 `[options]` 仍解析为基线，不会退化为全部询问

## prompt-update.toml

- `policy`：`auto`（默认，边界处直接应用新提示词）| `snapshot`（保持既有提示词）| `ask`（阻塞边界等待用户确认）。非法策略值在启动期即报错退出，不静默回落
- `ask_timeout_ms`：`ask` 的应答等待上限（毫秒）；未设置或 `0` 表示不限时等待，无应答时按延后处理并保留记录
- `compress_before_adopt`：采纳新提示词前是否先把旧提示词下产生的历史压缩为摘要 + 最近尾部；默认关闭（仅落边界说明）
- `compress_min_history_messages`：触发压缩的最小历史条数，默认 `20`，低于阈值不压缩
- `deferred_candidate_ttl_ms`：同一会话延后过的候选在多少毫秒内不再重复询问；未设置表示进程生命周期内不再询问
- 程序化显式值（`SdkOptions` / `ConfigOverrides`）优先于本文件；`config.toml` 点文件层（`[prompt_update]`）只作默认值
- 策略仅作用于任务边界：同一 agent run 的迭代内、同一 workflow 执行的节点间永不采纳

## presets.toml

- `[predefined_tools]`：`enabled`、可选 `tools` 列表
- `[predefined_prompts]`：`enabled`、可选 `prompts` 列表

## tools.toml

- `[read_file]`：`max_file_size`、`max_chars`、`max_lines`、`enable_ignore`、`enable_protect`、`model_id`
- `[glob]`：`workspace_dir`、`max_results`、`enable_ignore`
- `[list_files]`：`workspace_dir`、`max_results`、`enable_ignore`
- `[shell]`：`workspace_dir`、`max_timeout_ms`、`allowed_commands`、`denied_commands`、`read_commands`、`write_commands`
- `[code_context]`：代码上下文服务配置（文件折叠与检索工具）。主开关 `enabled`；传输 `transport_mode`（`external` 走 `base_url`，`managed` 拉起 `managed_binary` 并用 `managed_port`/`managed_startup_timeout_ms`/`managed_max_restarts`/`managed_log_level` 托管，最后一项只映射子进程 `RUST_LOG`）、`timeout_ms`、`auth_token_env`（承载 Bearer 令牌的环境变量名，声明不含密钥）；折叠 `fold_min_tokens`/`fold_max_tokens`/`fold_max_items`/`fold_max_retries`/`fold_total_budget_ms`；检索 `default_project_id`/`default_limit`/`max_results`；项目供给 `supply_mode`（`managed` 由运行时解析/创建 workspace 项目并触发首次索引，`external` 由部署方负责；未声明时按 `transport_mode` 派生）、`managed_watch`（托管供给下由服务侧 watch 维护增量索引）、`watch_timeout_ms`。
  - 组件解析：`component`（默认 `code-context`，空串关闭仓储）、`component_version`（钉住版本，缺省跟随仓储指针）、`require_component`（禁止裸名回退）、`auto_install`（缺失时由服务进程下载该版本）。`managed_binary` 从此只表示"显式绝对路径覆盖"，裸名仅在未开启 `require_component` 时作为最后回退并留 warn。
  - 托管模式的数据目录固定为 `{project_root}/.wf/code-context`，由监督任务持有的单实例锁 `runtime.lock` 保护：锁在监督任务启动时抢占、彻底停止时释放，重试期间保持独占。
  - 子进程 stdout/stderr 由监督器通过管道并发读取：每行原样转发到宿主 stderr，由服务管理器的 stderr 捕获承担长期留存与轮转；同时写入监督器持有的有界内存尾部，启动失败、就绪超时和意外退出的告警附带最近若干行。数据目录不再产生子进程日志文件，旧版本遗留的日志文件不再读取或迁移；删除数据目录等于重建索引缓存。
  - 项目与索引状态（未解析 / 解析中 / 索引中 / 已就绪 / 失败）、健康结论、断路器与子进程相位都可通过 `GET /api/v1/system/code-context` 只读查看；该端点不触发探测、不改变断路器状态。
  - 维护面（会真正访问服务、只由人触发）：`GET /api/v1/system/code-context/dead-letters` 列出被放弃的文件与模块，
    `POST .../dead-letters/retry`（可为空 `files` 表示全部）、`POST .../dead-letters/acknowledge`（可限定 `module`）
    执行重试与确认，`POST /api/v1/system/code-context/reindex` 重新跑当前 workspace 的全量索引——索引失败不会自动重试，
    这个动作是唯一的人工恢复入口（外部供给模式下被拒绝，重索引归属在部署方）。
- `[remote_tool]`：远端工具后端（ssh-wrapper CLI）配置。`enabled`、`binary`（绝对路径为显式覆盖，裸名仅作回退）、`component`（默认 `ssh-wrapper`）、`component_version`、`require_component`、`auto_install` 的语义与 `[code_context]` 一致；此外还有 `default_connection`、`allowed_connections`（连接白名单）、`timeout_ms`、`config_path`、`max_output_bytes`、`no_cache`、`proxy_enabled`（同名代理）、`proxy_remote_root`、`proxy_except`、`refresh_interval_secs`。组件解析失败或版本探测不符时不注册远端工具，本地工具保持可用。
- `[computer]`：桌面操作后端（`cua-driver` 一类说 MCP 的桌面驱动）。`enabled` 未开启时不注册任何电脑工具；`required`（默认 `true`）决定启用后未就绪是启动失败还是告警停用——这是与 `[remote_tool]` 有意的差异，电脑工具一旦被模型看见就会被反复尝试，静默缺失比报错更贵。
  - 传输：`backend` 取 `desktop`（stdio 子进程 `cua-driver mcp`）或 `container`（连接已存在的 `/mcp` 端点）。`binary`/`component`/`component_version`/`require_component` 的解析语义与 `[code_context]` 一致（默认组件 `cua-driver`）；`container` 形态用 `url` + `token_env`/`token_file`，令牌只经环境或文件读取，不进入模型上下文、日志与状态快照。`container` 形态另支持 `proxy`/`no_proxy`（路由代理，缺省跟随环境，不带凭据）；框架只连接外部已存在的端点，不做供给、镜像、资源限额与清理，实时观看用远端侧已有观看地址外挂。
  - driver 侧策略：`policy_file`（注入 `CUA_DRIVER_POLICY_FILE`；`desktop` 形态在配置校验期就检查文件存在且可读，文件不存在视为配置错误；`container` 形态只校验非空白，策略文件在远端生效）、`permission_mode`（`standard`/`bounded`，注入 `CUA_DRIVER_PERMISSION_MODE`）、`allow_unrestricted`（默认 `false`，此时恒注入 `CUA_DRIVER_DISABLE_UNRESTRICTED=1`）。`text_only`（`auto`/`always`/`never`）为 `always` 时既传 `--text-only` 也把截图替换为占位说明。
  - 遥测：`telemetry` 默认 `false`，框架恒注入 `DO_NOT_TRACK=1`（driver 认这个跨工具 opt-out）；只有显式设 `telemetry = true` 才允许 driver 上报。桌面 agent 已持有屏幕内容，默认外发遥测必须由框架关掉。
  - 工具面：清单在装配期由 `tools/list` 发现，框架只加 `computer_` 前缀与策略；`reveal_tools`（旧名 `allow_tools` 兼容一个版本）是唯一能放行默认隐藏工具（`run_script`、`kill_app`、`set_config`、录制回放、驱动自配置）的入口，**不是白名单**——未列出的工具照常按曝光表暴露，`deny_tools` 优先级更高；只想开 `click` 请用其他手段收窄可用池。
  - 会话与并发：一个执行一个 driver 会话，会话名由 `execution_id` 派生并由适配器注入 `session` 参数（该参数不暴露给模型）；`session_idle_renewal_ms`（默认 `240000`，必须小于 driver 的 5 分钟空闲 TTL）决定复用前先探活的时点；输入类调用经同一把锁串行，观察类不持锁。`call_timeout_ms`/`startup_timeout_ms` 分别界定单次调用与握手，装配日志同时打印两项与成本估算。执行结束有尽力释放（正常结束、取消、失败都触发，失败只记日志，空闲 TTL 兜底），`/health` 的 `computer` 字段只读展示会话数、最近收尾与成本口径。
  - 审批与语义：观察类（屏幕、窗口、剪贴板、已装应用）与输入类默认逐次人审；`grant_scope`（`per_call` 默认 / `per_target` / `per_execution`）是 opt-in 的授权颗粒度，宽档在工具元数据里留下 `approval_scope` 供审批层记忆一次授权，20 步桌面任务不必逐次弹窗（`per_call` 时行为完全不变）。目标提取失败、终态拒绝、改参重审失败都退化为逐次询问，执行结束清空该执行的记忆。`cost_budget_tokens` 可选，超出只告警不阻断；装配日志与 `/health` 同口径展示直连数、可发现数、排除数与估算值。每次结果带 `effect`（`confirmed`/`partial`/`unverifiable`/`suspected_noop`/`refused`），`unverifiable` 与 `suspected_noop` 是“成功但未验证”，不是失败。桌面形态的审批是建议性、可审计的边界，不是隔离边界。
- `[browser]`：浏览器操作后端（ego-lite 的 `ego-browser` CLI）。`enabled` 未开启时不注册任何浏览器工具；`required`（默认 `true`）语义与 `[computer]` 相同，启用且必需的后端未就绪时启动失败，否则降级并记录原因。
  - 传输：无 MCP、无守护进程。每次调用起一个短-lived `ego-browser nodejs` 子进程（脚本走 stdin 投递，不走 argv，避免引号剥离；不经过 `pwsh`），状态（task space、页面）由 browser service 侧持有。`binary`/`component`/`component_version`/`require_component` 的解析语义与 `[computer]` 一致（默认组件 `ego-browser`，`C:\...` 拼写自动翻译为 `/mnt/...`）；`server_name` 可选，透传为 `--ego-server-name` 以使用命名 browser service。
  - 工具面：只注册 `browser_run`（执行脚本）与 `browser_finish`（提前释放空间）两个原生工具，不封装固定页面 API（Skill 指南版本化演进，封装即漂移）。一个执行绑定一个 task space（名由 `execution_id` 派生，`taskSpace(name)` 语义复用或创建），调用经同一把锁串行；脚本错误以失败载荷返回供模型修复，传输失败（起进程失败、超时、取消）为类型化错误。截图由脚本保存到 Windows 绝对路径并打印出来，适配器按路径回读为 image 块（有数量与单张上限，超限留占位说明）。
  - 审批与语义：`browser_run` 为执行级风险且默认逐次人审（脚本图灵完备，无静态只读判定），`browser_finish` 为交互级且不人审；`grant_scope` 只支持 `per_call`（默认）与 `per_execution`（一次授权管整个执行，目标即整个 service），`per_target` 对自由脚本无稳定目标身份、退化为逐次询问。浏览器授权记忆与桌面授权分表：同一执行同时用两者时互不抑制对方弹窗，执行结束各自清空（`browser_finish`/执行结束钩子并行释放空间与记忆）。`/health` 的 `browser` 字段与 `computer` 字段同口径。
- `[network]`：network 工具组的搜索后端与抓取传输配置，见下文；未声明时使用内置 DuckDuckGo 搜索后端和默认抓取参数
- 未知段：启动失败；`tools.toml` 只接受 `read_file`、`glob`、`list_files`、`shell`、`code_context`、`remote_tool`、`computer`、`browser`、`network` 九个段，段名拼写错误不会被静默忽略

### network 搜索后端

`tools.toml [network.web_search]` 包含 `mode`（`all` 并发调用配置的所有后端并汇总结果，或 `priority_first_success` 按优先级取第一个非空结果）、`timeout_ms`（整次聚合的硬上限）、`max_results`（缺省结果数，硬上限 50）、`max_retries` 与 `retry_delay_ms`（单后端失败重试）、`cache_ttl_ms`（结果缓存，0 关闭）、`min_interval_ms`（单后端调用间隔下限）、`default_backends`（允许使用的后端 id 列表，同时也限制显式 `backend` 参数，缺省为全部启用后端）以及 `backends` 数组。优先级默认来自后端注册顺序；声明 `default_backends` 时以该列表顺序为准。

后端通过 `kind` 区分：`duckduckgo_html` 是声明式 HTML 搜索的简写预设（接受 `endpoint`、`user_agent`、超时、代理与 `max_redirects`，内部翻译成一条 `http` 后端配置）；`http` 接受 `request`（`method`、`url`、`headers`、`query`、`json_body`）与 `response`（`format`、`items_path`、`map`、`url_prefix`）。所有后端都在构建时设置各自的逐跳重定向上限 `max_redirects`（默认 10，与抓取共用同一 client 构造与域名策略）。请求模板支持 `$query`、`$max_results`、`$language`、`$region`、`$freshness`、`$page` 与 `$offset`（等于 `(page-1) * max_results`，即 DuckDuckGo 的分页偏移）占位符；模型侧对应的可选参数会随请求传给后端，DuckDuckGo 预设把它们映射到 `kl`、`df` 与 `s`。请求头中的密钥用环境变量占位符注入，配置校验拒绝未知占位符。

每个后端可独立设置 `proxy.url` 与 `proxy.no_proxy`。代理 URL 只允许路由，不能内嵌 userinfo；凭据按路由从 credential store 读取并仅在构建该后端的 HTTP client 时临时组合，传输错误中的 userinfo 也会被脱敏。响应体在流式读取阶段就受统一上限约束，超限直接失败。插件贡献的搜索后端使用 `tool` + `tool-type` 声明，并为工具标记 `search-backend:web`；联网插件限定 native 后端且需要 `network` 权限，插件停用时会同步注销其后端。插件必须恰好贡献一个 tool-type executor，权限不满足、executor 数量不符或后端 id 冲突会让插件激活失败，而不是静默跳过。

### network 抓取传输

`tools.toml [network.web_fetch]` 配置 `timeout_ms`、`max_content_bytes`（流式下载硬上限）、`user_agent`、`max_redirects`、`backend`（内置 `http` 或 native 插件后端 id）、`allowed_backends`（每次调用可选择的后端白名单）和 `proxy`。另可配置 `respect_robots_txt`（默认关闭，开启后按 robots.txt 的 Allow/Disallow 最长匹配规则拒绝路径并读取 Crawl-delay）、`cache_ttl_ms`（默认 60 秒，0 关闭条件请求缓存）、`cache_capacity`（默认 256）、`min_interval_ms`（同一主机的最小请求间隔，默认 0），以及失败重试参数 `max_retries`、`retry_base_ms`、`retry_jitter_ms`（仅对网络错误、429 和 5xx 生效，并尊重 `Retry-After`）。

`web_fetch` 的 `format` 为 `markdown`（默认）、`text`、`clean_html` 与 `html`：前两者用 HTML5 DOM 解析页面并渲染结构化内容，其中 `markdown` 保留标题、列表、表格、代码块和绝对化链接，`text` 去掉标记但保留行结构；`clean_html` 输出清理后的 HTML（保留结构属性、移除脚本与隐藏节点），`html` 返回原始响应体。工具还支持 `selector`、`exclude_selector`、`focus`、`min_words`、`link_mode`、`refresh`、`backend`、`max_chars`、`render` 与 `wait_for_ms`。`focus`/`min_words` 会按文本密度、链接密度和标签权重筛掉低价值块；`link_mode=citations` 生成编号引用。内置 HTTP 后端不支持 `render` 与 `wait_for_ms`，会显式报错，浏览器渲染由插件后端提供；`format = "html"` 与正文筛选参数组合会报错。响应按 HTTP charset、HTML meta charset、BOM、UTF-8 的顺序解码；`<base href>` 优先于最终 URL 解析相对链接。响应体超限在接收过程中立即失败（压缩响应按解压后字节计数），超长文本再走统一落盘。结果包络附带 `backend`、`cache_status`、`elapsed_ms`、`response_headers` 和结构化 `tables` 摘要。

抓取后端注册表与搜索后端一样按插件 owner 管理生命周期；插件用 `fetch-backend:web` 标记贡献抓取能力，搜索后端仍使用 `search-backend:web`，两者都要求 native 实现、`network` 权限和唯一 executor。`web_fetch_backends` 列出已注册后端及能力；每次调用可用 `backend` 选择后端，且必须落在 `allowed_backends` 内。当前选中的抓取后端 id 由注册表持有，路由器在每次调用时读取，因此运行时可切换；当被移除的插件后端正是当前选中项时，自动回退到内置 `http` 后端。调用选项会透传给插件工具；插件必须通过 `options_applied`（布尔或逐项对象）声明实际处理了哪些选项，否则请求会显式失败，避免渲染或筛选参数被静默忽略。页面渲染与输出后处理是宿主可注入的扩展点，未注入时使用默认 HTML5 DOM 渲染规则。

审批配置中的网络域名规则会下推到内置传输层：拒绝列表始终生效；允许列表仅在 `always_allow_network = true` 时约束抓取目标，否则由人工审批决定。搜索后端只接收拒绝规则，因为搜索引擎端点并不是被搜索的目标站点；对每次重定向目标都会重新校验域名。`web_search_backends` 工具列出当前可用后端及能力；`web_search` 工具定义携带已解析的后端端点域名，审批阶段可据此执行域名策略，不再因为缺少 URL 参数而直接转人工。

后端调用按 `backend` 标签记录次数、耗时与错误数，使用共享工具指标采集器，便于观察单个搜索后端的成功率与延迟。

## limits.toml

- `[agent]`：`max_iterations_cap`（默认 1000）、`default_max_iterations`（默认 10）、`max_concurrent`（0 = CPU 核心数）、`max_sub_agent_depth`（默认 8）、`max_pause_duration_ms`（0 = 无限制）
- `[workflow]`：`loop_max_iterations_cap`（默认 10000）、`loop_default_max_iterations`（默认 100）、`max_navigation_multiplier`（默认 5）、`max_concurrent`
- `[execution_defaults]`：`node_timeout_ms`（默认 30000）、`max_execution_time_ms`（0 = 无限制）
- `[compression]`：`max_retries`、`timeout_ms`、`settle_timeout_ms`、`tail_keep`
- `[compaction]`：`h_target_ratio`、`t_handoff_ratio`、`t_compact_ratio`、`t_hard_ratio`、`r_repress`、`r_min_range`、`k_repress`、`recent_raw_turns`、`tool_distill`、`file_dedup`、`plan_max_items`、`summary_call_budget_tokens`、`strategy`
- 环境覆盖：`WF_AGENT_*`、`WF_WORKFLOW_*`、`WF_EXEC_*`

## retention.toml

- 全局：`enabled`（默认 false）、`scan_interval_secs`（默认 3600）、`batch_size`（默认 200）、`dry_run`（默认 true）
- `[checkpoints]`：`max_age_days`（默认 30）、`max_checkpoints`（默认 50）、`protect_favorites`（默认 true）
- `[file_checkpoints]`：`history_max_age_days`（默认 30）、`keep_recent_heads`（默认 0）
- `[executions]`：`history_retention_days`（默认 180）、`keep_recent`（默认 20）、`protect_running`（默认 true）
- `[tasks]`：`retention_days`、`trigger_retention_days`（均默认 30）
- 初始值来自文件；设置页写入的类型化策略保存在服务端快照 `system:retention`，覆盖文件默认值。删除默认只在 `enabled = true && dry_run = false` 时执行。

## resources.toml

- `enabled`：总开关，缺省 `true`；`false` 时不构造 `custom_source`
- `base_dir`：各 `*_path` 的相对路径基准目录；相对值锚定项目根（无项目根时锚定 settings 目录），绝对路径原样使用；缺省锚定项目根
- `tools_path`、`triggers_path`、`prompts_path`、`workflows_path`、`agent_templates_path`、`node_templates_path`、`fragments_path`、`tool_descriptions_path`：各类外部资源定义 JSON 文件路径（对应 `wf_resource::CustomResourcesPresetConfig` 字段）
- `validation_level`：`strict` | `lenient`（缺省 `lenient`）
- 文件缺失时 `AssembledConfig.resources` 为 `None`，不会覆盖程序化的 `ResourceConfig.custom_source`；程序化 `custom_source` 显式设置时恒优先于文件
- 环境覆盖：`WF_RESOURCES_ENABLED`、`WF_RESOURCES_BASE_DIR`
- 示例资源模板见 `config-examples/resources/`（只读 planner agent `@standard/planner` 与带审批 gate 的 `@standard/plan` workflow）
