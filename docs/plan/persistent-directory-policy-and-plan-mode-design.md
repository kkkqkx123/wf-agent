# 持久化目录策略与 plan 模式文件化设计

> 状态：**设计稿（未实现）**。
> 关联模块：`wf-types`（策略与绑定契约）、`wf-config`（配置校验）、`wf-api`（注册表、会话绑定解析、执行前装配、文件 API 权限）、`wf-workflow`（`USER_INTERACTION` 与节点/执行时间限制语义、`AGENT_LOOP` 输入模板）、`wf-tools`（文件工具作用域与写前冲突）、`wf-checkpoint`（检查点忽略/捕获/冲突）、`wf-script`/`wf-sandbox`（脚本节点作用域）、`wf-plugin-sdk`/`wf-plugin`/`wf-runtime`（插件声明与桥接）、`wf-resource` 示例模板（`@standard/plan`、`@standard/planner`）。
> 前置阅读：`docs/plan/dev-workflow-design-execute-accept.md`；行为约束参考 `docs/spec/plugin-forms.md`、`docs/infra/checkpoint/checkpoint-file.md`、`docs/plan/shared-workspace-multi-session-collaboration.md`。

---

## 1. 背景与目标

### 1.1 现状的三个问题

1. **计划产物离不开执行环境**。`@standard/plan` 每轮的交付只是 `attempt_completion.result` 与 `plan-chat` 内部消息上下文；工作流终态输出是审批回复文本；没有任何可打开、可手动编辑、可带走的文件。
2. **文件编辑没有独立归属目录，也没有可扩展的目录治理**。若让 planner 直接写文件，写到哪里、谁能写、是否进入检查点、跨会话怎么避免互相覆盖，都没有统一答案；后续插件想支持别的"文件持久化任务"（报告、规格、笔记）也缺少稳定扩展点。
3. **时间限制贯穿全链路且互相打架**。模板里审批门 `timeout: 1800000`（30 分钟）；`USER_INTERACTION` 处理器缺省还有 30 秒；工作流节点超时缺省 30 秒（运行时 `execution_defaults.node_timeout_ms` 默认 30000 会连 `AGENT_LOOP`/`USER_INTERACTION` 一起包住）；`wf-api` 执行入口默认 300 秒墙钟超时。任何一层先到点，步骤就会被时间杀掉，而不是走完或等人明确回应。

### 1.2 目标

- **G1 文件化交付**：plan 模式的方案文档落在工作区内一份稳定文件里，每轮覆盖同一文件，可手动编辑，可离开执行环境（下载、提交、被其它工具读取）。
- **G2 独立目录**：文件编辑集中在工作区顶层的持久产物区 `./.wf/plan`，与业务代码目录分离；每个会话按会话名产生自己的文档，并有一套确定的冲突处理规则。
- **G3 可扩展的目录治理**：把"某个目录的权限、检查点逻辑、命名与冲突策略"做成声明式、宿主强制执行的**持久化目录策略**（下文简称目录策略）；插件可以通过清单声明新策略，也可用既有同步钩子对特定目录做动态收紧。
- **G4 无超时**：plan 模式全链路不设任何任务级时间限制——等待审批不超时、节点不超时、入口不超时、agent 循环不设墙钟上限；只有显式取消/停止能打断等待。流程推进靠"明确回应 + 结构性上限"（迭代次数、回访次数），而不是时间。
- **G5 修订可回传**：进入修订路径时，用户手动编辑产生的 diff 与审查意见一起进入 planner 的修订提示词。

### 1.3 非目标

- 不改 `dev-workflow` 既有的 `docs/plan/<slug>.md` 约定（它随仓库走、是验收对照基准）；本设计的 `.wf/plan` 面向 plan 模式与未来的文件持久化任务。若未来统一，是把 `dev-workflow` 的 design 挂到某个目录策略上，不在本次范围。
- 不取消结构性上限（`max_iterations`、`cycle_max_revisits_per_node`、`max_steps`），它们不是超时，是失控循环的终止条件。
- 不改压缩、LLM 单次请求、脚本进程自身等**传输层/依赖层**的超时兜底；它们不是任务时间限制。
- 插件只能收紧、不能放宽宿主上限；放宽只能由运维配置显式授权。

---

## 2. 总体方案概览

```
 插件清单声明 ──┐
 (workspace-    │  注册/校验（acl 白名单、根路径合法、重名拒绝、重叠拒绝）
  directory)    ▼
          目录策略注册表 ◀── 内置策略（plan → .wf/plan）与运维配置（允许根、放宽项）
               ▲
               │ 执行前解析
 工作流定义配置（目录绑定：策略 id + 会话键来源） ──▶ 绑定解析器（wf-api）
 请求目录 + 输入 input.session_key                    │
                                                      ├─▶ 会话文档路径解析 + 原子认领（冲突处理）
                                                      ├─▶ 注入输入/变量（plan_path 等）
                                                      ├─▶ 收窄执行 file_scope（读/写/检查点前缀）
                                                      └─▶ 生成策略覆盖（检查点模式、冲突模式、脚本作用域）
                                                              │
                                                              ▼
   wf-tools 文件工具 / wf-script 沙箱 / wf-checkpoint / wf-api 文件 API（按各自强制点执行）
```

三条主线：

1. **目录策略**（§3–§5）：声明 → 注册 → 执行前解析 → 各层强制；插件可声明新策略、可用已有钩子收紧。
2. **会话命名与冲突**（§6）：`session_key` → 文件名 slug → 原子认领 → 冲突时的确定性决策。
3. **plan 工作流改造与无超时**（§7）：`.wf/plan/<session>.md` 落在同一文件、快照与 diff、修订提示词合并回传；全链路去掉时间限制。

---

## 3. 持久化目录模型

### 3.1 目录与布局

- 根目录固定为工作区本地目录 `./.wf/plan`（工作区根由执行请求的 `directory` 确定）。`.wf/` 已是项目级本地目录约定（`config.toml`、`mcp.json`、`meta`、`tmp`、`code-context`、`tui-plugins` 等都在其下），plan 产物区沿用同一层次，不混入业务代码目录。
- 布局：

| 路径 | 内容 | 是否面向人 | 说明 |
|---|---|---|---|
| `.wf/plan/<会话文档>.md` | 计划正文（每轮覆盖） | 是 | **唯一事实来源**；可手动编辑；可提交或导出 |
| `.wf/plan/.state/sessions/<文档名>/claims.json` | 归属记录（会话键哈希、活跃执行 id、路径映射） | 否 | 冲突判定依据；不等待、不按时间过期 |
| `.wf/plan/.state/sessions/<文档名>/baseline.md` | 本轮 planner 亲笔版本 | 否 | 进入审批门前冻结，供 diff 对照 |
| `.wf/plan/.state/sessions/<文档名>/review.diff` | 最近一次"planner 版本 → 当前文件"的统一 diff | 否 | 即用户手动修改的内容 |
| `.wf/plan/.gitignore` | 忽略 `.state/` | — | 只在需要时按需创建；外层 `.gitignore` 不触碰 |

- `.state/` 在 `.wf/plan` 内部通过自带的 `.gitignore` 排除出 git 与检查点扫描（沿用 `.wf/meta`、`.wf/tmp`、`.wf/code-context` 的"内部 `.gitignore`、不碰外层"惯例）。
- **按需创建**：目录与 `.state` 在第一次成功解析目录绑定时创建，不在 bootstrap 预创建空目录（未使用 plan 的仓库不出现 `.wf/plan`）。
- 文档根与 `.state` 都必须在工作区根内，禁止绝对路径、`..`、符号链接逃逸；根不能是工作区根本身，也不能命中 `.git`、`.wf-checkpoint-git`、`.wf/meta`、`.wf/tmp` 等保留目录。

### 3.2 目录策略契约（Directory Policy）

一条目录策略是一份**纯数据声明**，描述"某个工作区目录用来做持久产物"时宿主如何对待它：

| 字段 | 取值 | 含义 |
|---|---|---|
| `id` | 唯一标识（如 `plan`） | 内置 `plan` 为保留 id，插件不可覆盖 |
| `root` | 工作区相对路径（如 `.wf/plan`） | 该策略管辖区根；规范化后必须合法且不与其它策略根重叠（互为祖先/子孙即冲突，拒绝注册） |
| `agent` | `none` / `read` / `read_write` | 文件类工具（读、搜索、列出 vs 写、编辑、补丁）在该区的权限 |
| `script` | `none` / `read` / `read_write` | 脚本节点/沙箱在该区的权限（映射到沙箱读写允许路径与节点级文件作用域） |
| `human_editable` | 布尔 | 文件 API / 编辑器是否允许人写该区（只读展示永远允许） |
| `checkpoint.mode` | `tracked` / `ignored` | `tracked`：该区文件进入检查点历史（工具精确事件、脚本捕获、外部人改 watcher、冲突来源查询、恢复/撤销）；`ignored`：从扫描、watcher、捕获中排除（等同 `.wf/meta` 的处理方式） |
| `checkpoint.ignore` | 区根相对的模式列表（如 `.state/**`） | 即使在 `tracked` 区内也排除的子路径；`ignored` 模式下为全量排除 |
| `conflict_mode` | `inherit` / `off` / `notify` / `require_ack` | 该区写前冲突检查档位；策略只能比工作区默认更严或显式关闭，**放宽（比工作区配置更松）须运维配置显式允许** |
| `naming`（可选） | `file_template`（如 `<session>.md`）、`session_key_input`（默认 `session_key`）、冲突策略 | 会话文档命名与冲突规则（§6）；不带 `naming` 的策略只是普通目录区，文档路径由工作流自行处理 |
| 来源（审计） | `builtin` / `plugin:<id>` | 只用于审计与展示，不参与权限判定 |

说明：

- 权限按**访问通道**分（agent 工具、脚本、人），不按用户身份分；身份/审批仍走既有工具审批与文件作用域。
- 策略是"上限声明"：具体一次执行的可用范围还要再与请求目录允许集、工作流绑定求交集，只能更窄。
- 策略字段按需演进，新增字段只加不改语义；未知字段拒绝，保持 fail-closed。

内置 `plan` 策略的取值建议：

| 字段 | 取值 | 理由 |
|---|---|---|
| `root` | `.wf/plan` | 用户指定；与业务代码目录分离 |
| `agent` | `read_write` | planner 自己写方案文件（§7.1） |
| `script` | `read_write` | 快照/diff 脚本读写本区及 `.state`（节点级作用域收口） |
| `human_editable` | `true` | 审批门挂起期间用户可直接编辑 |
| `checkpoint.mode` | `tracked` | 方案文档每轮变更留历史、可撤销、可被冲突来源查询 |
| `checkpoint.ignore` | `.state/**` | 机器状态不进历史、不污染来源与冲突视图 |
| `conflict_mode` | `require_ack` | 防止 planner 静默覆盖用户手动修改；重读当前文件后才放行（或显式确认覆盖） |
| `naming` | `<session>.md`，会话键输入 `session_key`，冲突策略见 §6.2 | 每会话一份文档 |

---

## 4. 解析、绑定与各层强制点

### 4.1 何时解析

- **声明在工作流定义**：`WorkflowConfig` 新增 `directories` 绑定列表，每项包含：`policy`（策略 id）、`session_key_from`（输入里取会话键的字段名，缺省 `session_key`）、输出变量名（如 `plan_path`）。可声明多条（例如同时要一个报告区），同策略不可重复绑定。
- **解析在执行前**（`wf-api` 的 `execute`/`stream` 选项准备阶段，早于执行实体创建与任何节点运行）：输入已完成默认值回填后，结合执行请求目录与 `input` 中的会话键解析绑定：
  1. 查注册表取策略（缺失 → 拒绝启动，失败关闭）；
  2. 校验请求目录与策略根都在宿主允许范围内；
  3. 若有 `naming`：执行会话文档命名与认领（§6），失败则拒绝启动；
  4. 产出绑定结果：具体文档相对路径、状态目录、注入的输入/变量（写入 `input` 并登记为工作流变量，如 `plan_path`、`plan_session_dir`）、对 `file_scope` 的收窄与补充、策略覆盖（检查点模式/忽略、冲突模式）。
- 解析结果随执行选项一起持久化，断点恢复读到同一绑定，不重复认领。
- **失败关闭**：策略不存在、根越界/非法、会话文档认领失败、工作流声明了不存在的策略 id——都不启动执行，直接给出结构化错误；绝不退化为"随便写到某处"。

### 4.2 各层强制点（尽量复用既有原语）

| 层 | 职责 | 既有原语 | 本设计新增/改动 |
|---|---|---|---|
| `wf-api` 绑定解析器（新模块 `workflow/directory_policy.rs`） | 策略注册表、内置策略、绑定解析、命名认领、生成作用域与覆盖 | `file_scope` 合成（`execution_options`） | 新增模块；`execute`/`stream` 接入；`WorkflowConfig.directories` 校验 |
| `wf-tools` 文件系统 | 读写作用域与写前冲突 | `ensure_in_scope`、`finish_write_gate`（写必须同时落在写前缀与检查点前缀交集）、`preflight_write` + `file_conflict_mode` | 执行级 `file_scope` 收窄后现有检查自然生效；按路径查策略 `conflict_mode` 覆盖工作区默认（`ResolvedExecutionScope` 携带覆盖表） |
| `wf-script` / 沙箱 | 快照/diff 脚本只能写状态目录 | 节点级 `file_scope`/`sandbox.allowed_write_paths`、`validate_script_working_directory` | 快照/diff 节点用节点级作用域声明写 `.state` 与文档；执行级写前缀不含 `.state`，避免 agent 工具误写 |
| `wf-checkpoint` | `tracked`/`ignored` 与忽略模式 | `ScanConfig.custom_ignore_patterns`、`collector_for(prefixes)`（脚本捕获按检查点前缀）、`ManualChangeService` 忽略、`ConflictBehavior` | 绑定结果映射为忽略模式与捕获前缀；`tracked` 区无视工作区 `.gitignore` 对该区的排除（宿主授权覆盖），`ignored` 区始终排除 |
| `wf-api` 文件 API / 前端编辑器 | 人读写权限 | `wf-api/src/fs.rs` 文件读写接口 | 按策略 `human_editable` 拒绝对只读区的写请求；读不受限 |
| `wf-workflow` | 变量注入与上下文传递 | 节点上下文携带 `file_scope`/变量 | 无新原语；执行级变量 `plan_path` 等由绑定解析注入并随检查点保存 |
| watcher / LSP | 减少噪音 | LSP watcher 已忽略 `.wf`；检查点 watcher 按忽略模式 | `.state` 永远不触发人改提交 |
| 插件桥接（`wf-runtime`） | 把插件声明的目录策略同步进注册表 | 既有声明式资源同步与停用对称移除 | 新增声明段同步（§5） |

要点：**没有一条新的"绕过路径"**——所有写入仍然经过"执行级 `file_scope` + 工具/沙箱作用域"这一既有交汇点；目录策略只是让这个作用域按策略自动、可审计地生成。

---

## 5. 插件扩展

### 5.1 形态选择

按 `docs/spec/plugin-forms.md` 的原则"能用数据表达的不用代码，能用清单内联的不用程序化注册"：

- **目录策略是声明式贡献**：插件清单新增内联段 `workspace_directories`（贡献标识 `workspace-directory`），每项即一条 §3.2 的策略数据；不需要 Lua/Wasm/Native 执行代码，激活期同步进目录策略注册表，停用期对称移除。
- **权限门控**：沿用既有 `filesystem` 权限（不新增权限大类），无该权限的插件声明该段在准入期被拒。
- **冲突策略**：注册表按 `id` 单值、默认拒绝重复——与内置或已注册策略重名一律注册失败并指名冲突方，不静默覆盖；规范根重叠（互为祖先/子孙）同样拒绝。插件能新增自己的目录区（例如 `.wf/reports`），不能顶替或覆盖内置 `plan`。

### 5.2 准入与安全边界（宿主上限）

1. 根路径必须工作区相对、规范化和去符号链接后仍在工作区内；禁止绝对路径、`..`、保留目录。
2. **默认允许根 = `.wf/` 子树**；要声明其它位置（如 `artifacts/`）必须由运维在配置里把该前缀加入允许根白名单。插件声明的根永远不能是工作区根。
3. 插件只能在其声明区内配置权限/检查点/冲突档位，不能引用或修改别的策略的根；冲突档位只能收紧，放宽某一档需运维配置显式打开（例如把 `require_ack` 降到 `notify`）。
4. 宿主执行层仍是唯一强制点；插件声明只是准入与作用域生成输入，不直接改工具或沙箱策略。
5. 策略失效的失败姿态：执行前绑定解析找不到策略 → 拒绝新执行；已在运行的执行持解析时快照继续（不中途换作用域）；插件停用后新执行立即失败关闭。

### 5.3 动态定制：用既有钩子，不新增钩子族

- 需要对特定目录做**动态收紧/观察**（按路径、按会话、按时间窗口外条件等）的插件，走既有同步钩子 `hook-handler` 的两个门控点：`BEFORE_TOOL_CALL`（文件工具调用前）与 `BEFORE_EXECUTE`（工作流节点执行前）。钩子三态（观察/否决/替换）里用否决拒绝访问即可；钩子没有授予权限的能力，只能拒绝——权限放宽仍然只能走运维配置。
- 不新增 `WORKFLOW_BEFORE` 之类的"执行前策略钩子"来改作用域：工作流级钩子当前是纯事件通道（不能否决也不能改执行配置），把它改成可改作用域会破坏其事件语义；目录策略解析放在 `wf-api` 执行前装配，是正确层次。
- 后续若出现"自定义冲突解决算法/自定义检查点保留策略"的需求，再考虑原生专属的策略提供者贡献（因为要执行不可信度较高的判定逻辑）；v1 保持纯数据。

---

## 6. 会话命名与冲突处理

### 6.1 会话标识与文档命名

- **会话键**：工作流输入 `session_key`（可选）。调用方（对话会话传其 `session_id`；无会话的 CLI/接口调用传自己的稳定标识或可读短名）给出；缺省时用执行 id（保证仍能产出文档，但每次执行各一份）。
- **slug 规则**（确定性、可重放）：
  1. 转小写；仅保留 ASCII 字母、数字、`.`、`_`、`-`；其余字符折叠成单个 `-`；
  2. 合并连续 `-`，去掉首尾 `.` 与 `-`；长度截断到 48 字符；空或命中保留名（`.`、`..`、`con`、`nul` 等）统一加 `s-` 前缀或退化为 `session`；
  3. 规范 slug 冲突（不同会话键规范化后得到同一 slug）由原始会话键的短哈希消歧，见下。
- **文档名**：`<会话键 slug>.md`（如 `.wf/plan/fix-login-timeout.md`）；状态目录按文档名组织：`.wf/plan/.state/sessions/<文档名>/`。
- 绑定解析把解析结果写入输入与变量：`plan_path=.wf/plan/<文档名>.md`、`plan_session_dir=.wf/plan/.state/sessions/<文档名>`（供脚本节点模板引用）。

### 6.2 冲突处理

把"冲突"分两类，分别有确定规则，**任何冲突都不靠等待或超时解决**。

**A. 归属与命名冲突（谁的文档、放哪一份）**

依据是 `.state/sessions/<slug>/claims.json`（归属记录：原始会话键哈希、活跃执行 id、绑定文档名）。认领用原子创建（目标不存在才创建成功，等价 `create_new`），抢输的一方重新按规则选下一个候选名。候选决策顺序：

1. **同一会话的串行重跑**：文档已存在且归属哈希一致、没有其它活跃执行占用 → **复用同一文档**（继续在原有文件上修订），不新开文件。
2. **同一会话的并发执行**：已有活跃执行占用该文档 → 后来者使用带执行标识后缀的独立文档 `<slug>-<执行id前8位>.md`，避免两个执行互相覆盖；执行进入终态后，后续同会话执行回到规则 1 的主文档。
3. **不同会话 slug 撞车**：归属哈希不一致 → 使用带会话哈希后缀的确定性文档 `<slug>-<会话键哈希前8位>.md`；同一会话键永远映射到同一后缀。
4. **磁盘上已有未被认领的同名文件**（外部创建、历史遗留、上一套流程留下的）：视为他人文件，**绝不覆盖**；从 `<slug>-<会话哈希前8位>.md`、`-2`、`-3`… 依次寻找第一个"磁盘不存在且未被认领"的名字并认领。
5. **遗留认领**：认领绑定的执行已终态或已不存在于执行记录 → 可回收重算；状态未知（例如另一进程的遗留、无法确认是否仍活跃）→ 按 fail-safe 视作占用，走向规则 4 的递增后缀，不复用、不覆盖。

认领成功后创建/更新归属记录；执行结束不删除文档与归属记录（文档是持久产物），只清除活跃执行占位。整个过程无租约超时概念：回收依据是执行终态/存在性查询，不是时间。

**B. 内容冲突（用户手动改 vs planner 重写）**

- 归属是本会话的文档允许编辑；planner 每轮整文件重写前，规则上必须先用 `read_file` 读当前文档（拿到用户手改内容），并保留未被审查意见否定的修改（提示词约束）。
- 执行层由 `file_conflict_mode`（`plan` 策略建议 `require_ack`）兜底：写前预检发现文件被外部编辑器/其它会话改过且未被本执行读入基线时，拒绝写入并返回冲突提示，要求重读或显式确认覆盖；不会静默覆盖。
- 修订路径上的差异由快照 + diff 显式给出（§7），不依赖检查点查询，即使检查点关闭也能工作。

---

## 7. plan 工作流改造与无超时设计

### 7.1 目标图

```
START ─▶ planner ─▶ snapshot ─▶ approval_gate ─▶ route_decision ─ approved ─▶ finalize ─▶ END
           ▲                                          │
           └────────────── collect_revision ◀── 默认 ─┘
```

| 节点 | 类型 | 关键变化 |
|---|---|---|
| `planner` | `AGENT_LOOP`（`@standard/planner`） | 工具白名单新增 `write_file`、`edit_file`（仍无 `execute_command`）；不做命令执行；不设任何时间限制；配 `input_template`（见下） |
| `snapshot` | `SCRIPT` | 校验文档存在且非空（`test -s`，失败即节点失败）；把当前文档拷到本会话 `baseline.md`；节点级作用域只写状态目录 |
| `approval_gate` | `USER_INTERACTION` | **去掉 `timeout`**，无限等待；仍写 `plan_approved`、`plan_feedback`（回复原文）；`prompt` 用 `${plan_path}` 告诉用户可直接编辑该文件后再回复：输入 `approved` 通过，其它任何内容作为修订意见 |
| `route_decision` | `ROUTE` | 保持 `eq(plan_approved,'approved') → finalize`，默认 → `collect_revision` |
| `collect_revision` | `SCRIPT` | `diff -u baseline 当前文档`（退出码 1 不算失败；无差异输出为空）；stdout 写入变量 `plan_diff`，并落 `review.diff`；节点级作用域读文档、写状态目录 |
| `finalize` | `SCRIPT` | 发布输出契约：打印结构化 JSON（`plan_path`、`approved:true`）作为工作流最终输出，替代现在"最终输出=审批回复"的形态 |

**planner 的修订输入**（`input_template`，新增的 `AGENT_LOOP` 能力）：

- 现状：`AGENT_LOOP` 本轮用户消息只来自上游节点输出 `ctx.input`，不支持变量模板；`USER_INTERACTION.prompt` 却支持 `${...}`。为了让"审查意见 + diff"同时进入一条提示词，给 `AGENT_LOOP` 增加可选的 `input_template` 字段：对本节点配置做**严格** `${路径}` 变量解析（复用既有变量解析器，同 `USER_INTERACTION.prompt` 语义），任一占位符解析不到即配置错误失败关闭，不静默保留原文；未配置时保持现有 `ctx.input` 行为。
- 修订轮的 `input_template` 组合：审查意见（`${plan_feedback}`）+ 手动修改的统一 diff（`${plan_diff}`，可为空）+ 文档路径与操作要求（`${plan_path}`：先 `read_file` 当前文件，在保留用户手动修改中未被意见否定的内容的前提下产出修订版并覆盖同一文件，不写其它文件）。
- 备选（零引擎改动）：保持审查意见作为 `ctx.input`，diff 由 planner 自行对比当前文件与历史——多一次读取、且无显式 diff，不采用为主方案。**不要**用 `SCRIPT` 模板拼用户回复文本：脚本模板两层插值都是原文替换、无 shell 转义，用户回复里一个引号或反引号就会破坏脚本。

**planner 提示词与变量**：

- 输入变量：`requirement`（必填）、`session_key`（可选）、`plan_path`（绑定解析注入）、`plan_approved`、`plan_feedback`、`plan_diff`、`plan_session_dir`。
- 首轮：把完整计划写入 `plan_path`（同一文件，整文件覆盖），计划分节沿用仓库惯例并补"逐条编号验收标准 AC-1、AC-2…"（与 dev-workflow 对齐，便于后续被其它流程消费）；`attempt_completion.result` 给简短摘要即可（正文以文件为准），`attempt_completion.variables` 回写 `plan_path` 以强化契约。
- 修订轮：先读当前文档；保留未被否定的手改；按审查意见和 diff 更新并覆盖同一文件；不得写其它路径。
- 手动编辑窗：审批门挂起期间（无时间上限）用户可在编辑器里直接改 `.wf/plan/<文档>.md`，改完回复意见或 `approved`。

**交付产物形态对照**：

| 产物 | 形式 | 归属 |
|---|---|---|
| 计划正文 | 工作区文件 `.wf/plan/<会话>.md` | 持久、可编辑、可导出/提交 |
| 每轮摘要 | `attempt_completion.result`（节点输出） | 执行记录 |
| 多轮对话 | `plan-chat` 共享上下文 | 执行状态（内部变量），不再承担交付职责 |
| 手动修改 diff | `.state/.../review.diff` + `plan_diff` 变量 | 修订输入 |
| 终态输出 | `finalize` 输出的 `{plan_path, approved:true}` | 执行结果接口 |

### 7.2 无超时设计

**原则**：任务执行与等待人员回应不设墙钟时间限制；流程靠明确回应推进，靠结构性上限（迭代/回访/步骤数）终止失控循环；传输层与外部依赖的超时保留作为可靠性兜底，但它不是任务时间限制；显式取消/停止是唯一能打断无限等待的手段。

各时间限制位点的目标语义：

| 位点 | 现状 | 目标设计 |
|---|---|---|
| `USER_INTERACTION.timeout` | 毫秒整数；缺省 30000；`0` 会立刻超时；模板里写 1800000 | 改为可选 `timeout_ms`：**未声明 = 不设超时**，无限等待直到收到回应或执行被取消/停止；显式正数才限时；`0` 视为配置错误（拒绝启动，避免"0=立刻超时/无限"二义）。模板删除 `timeout` 字段 |
| 节点超时（节点 `timeout_seconds`、`options.node_timeout`、引擎兜底 30000） | 长耗时节点只豁免"引擎兜底"；运行时 `execution_defaults.node_timeout_ms` 默认 30000 会注入 `options.node_timeout`，连 `AGENT_LOOP`/`USER_INTERACTION` 一起被 30 秒包住；`timeout_seconds: 0` 会变成立刻超时 | 统一 **`0 = 不设限`** 语义：`timeout_seconds: 0`、`options.node_timeout = 0` 解析为"不包超时"，并覆盖引擎兜底；`WorkflowConfig` 增加 `node_timeout_ms` 声明字段（0 = 不设限），定义值优先于运行时 `execution_defaults` 注入，让模板自身声明"本图不限时"，不依赖调用方记得传参 |
| 工作流入口墙钟超时 | `wf-api` 的 `execute`/`stream` 用 `with_timeout(entry_timeout_ms)` 包住整次运行；`options.timeout` 缺省时回落到 `DEFAULT_EXECUTION_TIMEOUT_MS=300000`；`timeout=0` 会立刻超时 | `entry_timeout` 改为可选包装：解析结果为 `0`（调用方显式传 0 或定义 `config.timeout=0`）→ 不包 `tokio::time::timeout`；未声明时保持既有默认（普通工作流行为不变）；plan 模板在 `WorkflowConfig.timeout` 声明 0 |
| `max_execution_time` | 已是 `0`/未设 = 禁用；运行时默认 0 | 保持；plan 模板不设正值，显式 `0` 防止被其它默认值注入覆盖；审批等待时间已由引擎的"审批等待不计入预算"账户排除 |
| `max_pause_duration` | 仅显式设置时对 `pause()` 生效的定时停止；默认不设 | plan 不设；不引入任何形式的暂停过期 |
| `AGENT_LOOP` | `max_iterations`（模板 15）；`max_execution_time`/`execution_timeout` 可选 | 不设 `max_execution_time`/`execution_timeout`；`max_iterations` 是结构性步骤上限，保留 |
| 结构性上限 | `cycle_max_revisits_per_node` 缺省回落 5；`max_steps` 可选 | 保留；建议模板/调用方显式约定回环值（如 3~4），超限响亮失败（不是超时） |
| 传输层/依赖层 | LLM 单次请求超时、脚本进程/沙箱守卫、压缩结算超时 | 保留为可靠性兜底，不算任务时间限制；快照/diff 脚本节点不额外声明时间限制字段 |
| 取消通道 | 取消/停止当前即可中止执行 | 保持并加强测试：无限等待中的审批门被取消时立即终止并落终态 |

结果：审批门可以等人任意久；planner 可以跑任意久；整次执行不会被任何默认值（30 秒节点、300 秒入口、30 分钟门）截断；只有人回复、显式取消、或结构性上限（迭代/回访）能让流程离开某个环节。

---

## 8. 模块划分与改动清单

分层遵循既有 DAG：约定在 `wf-types`/`wf-config`，强制在引擎各层与 `wf-api`，插件声明在 `wf-plugin-sdk`/`wf-plugin`，桥接在 `wf-runtime`。

| 模块 | 改动 |
|---|---|
| `wf-types` | 新增目录策略与绑定契约类型（`config` 下新文件，如 `workspace_directories.rs`）；`WorkflowConfig` 增加 `directories` 绑定列表与 `node_timeout_ms`、`timeout` 的 `0 = 不设限` 语义说明；`ResolvedExecutionScope` 携带按策略的冲突模式覆盖（数据，不含逻辑） |
| `wf-config` | 工作流定义配置校验：`directories` 条目形状、策略 id 非空、输出变量名合法、`timeout/node_timeout_ms` 允许 0；运维配置增加"插件目录允许根白名单 / 放宽项"（放现有文件类配置域，不新开固定基础设施文件） |
| `wf-api` | 新模块 `workflow/directory_policy.rs`：策略注册表（内置 `plan` + 插件同步项）、绑定解析、会话命名与原子认领、作用域/覆盖合成；`workflow/workflow_execution/lifecycle.rs` 在 `execute`/`stream` 选项准备接入绑定解析与可选 `entry_timeout`；`workflow/composition.rs` 合并 `node_timeout_ms` 定义默认；`fs.rs` 按 `human_editable` 判定写权限；`workflow/directory_policy.rs` 同时给 `AGENT_LOOP` 输入模板解析提供统一的严格变量解析入口（或放 `wf-workflow`） |
| `wf-workflow` | `USER_INTERACTION`：`timeout_ms` 可选、无默认、未设无限等待、0 报配置错；`AGENT_LOOP`：新增 `input_template` 严格变量解析；`resolve_node_timeout`：0 = 不限并支持定义级声明；不改路由、检查点结构 |
| `wf-tools` | 写前冲突预检按执行作用域内的策略覆盖取 `conflict_mode`（其余复用现有 `ensure_in_scope`/`finish_write_gate`/观察账本）；不新增工具 |
| `wf-checkpoint` | 消费绑定结果：忽略模式、捕获前缀映射；确保 `tracked` 策略根可覆盖工作区 `.gitignore` 的排除（按策略授权）而 `ignored` 始终排除；其余复用 |
| `wf-script`/`wf-sandbox` | 无代码改动；快照/diff 节点通过节点级 `file_scope`/沙箱允许路径声明写状态目录 |
| `wf-plugin-sdk` | 清单新增内联段 `workspace_directories` 与其数据类型；贡献标识 `workspace-directory`；权限归入既有 `filesystem` |
| `wf-plugin` | 贡献类型枚举新增声明式 `WorkspaceDirectory`；分发与校验复用声明式资源通道 |
| `wf-runtime` | 插件桥接新增该声明段同步（激活注册、停用对称移除、重名/重叠失败关闭）；内置策略由 `wf-api` 注册表初始化统一注册，不在桥接里重复 |
| 示例模板（`config-examples/resources/`） | `plan.workflows.example.json`：图改为 §7.1，删除 `timeout`，`config` 声明 `timeout: 0`、`node_timeout_ms: 0`、`directories` 绑定 `plan` 策略；`planner.agents.example.json`：白名单补 `write_file`/`edit_file`，提示词补写同一文件与保留手改规则 |
| `apps/web-app`（后续） | 审批门展示改为无倒计时形态；展示 `plan_path` 并可打开编辑；目录策略只读视图 |

---

## 9. 验收标准（本设计自身）

- AC-1：目录策略可作为纯数据声明注册（内置 `plan` 与插件 `workspace-directory`），支持权限、检查点、冲突档位、命名字段；非法根、越界、与内置/其它策略重名或根重叠的声明一律拒绝并指名冲突方；插件停用后策略对称移除。
- AC-2：工作流声明目录绑定后，执行前完成解析：策略缺失/根不合法/认领失败时不启动执行（失败关闭）；解析结果注入 `plan_path` 等变量并写入执行选项，断点恢复沿用同一绑定。
- AC-3：plan 模式每轮把完整计划写入 `.wf/plan/<会话文档>.md` 同一文件；审批门挂起期间手动编辑可保存；修订轮提示词同时携带审查意见与手动修改 diff（无修改时 diff 为空且不阻塞）；终态输出给出 `plan_path`。
- AC-4：权限强制——planner 只能写绑定的文档路径（不能写 `.state`、不能写其它代码文件、无命令执行）；快照/diff 脚本只能写状态目录；`human_editable=false` 的区拒绝文件 API 写入。
- AC-5：检查点逻辑按策略生效——`plan` 文档 `tracked`（有历史、可被来源查询）、`.state/**` 不进入检查点、`ignored` 区不产生扫描/watcher/捕获记录；`require_ack` 下 planner 覆盖用户手改会被拒直到重读或显式确认。
- AC-6：命名与冲突——同会话串行重跑复用同一文档；同会话并发使用带执行后缀的独立文档；不同会话 slug 撞车使用确定性哈希后缀；磁盘上未认领的同名文件绝不被覆盖；认领原子且不含任何超时/租约过期。
- AC-7：无超时——审批门在超过原 30 秒、30 分钟边界后仍保持等待且不失败；节点/入口/执行/agent 在 plan 模式下不受任何默认时间上限截断；显式取消能在等待中及时终止并落终态；普通工作流未声明 0 时保持既有默认超时不变。
- AC-8：结构性上限保留——planner 迭代次数与回环回访上限仍生效，超限时响亮失败，不静默通过。
- AC-9：插件可声明新的目录策略并在工作流绑定中使用；动态收紧可经既有 `BEFORE_TOOL_CALL`/`BEFORE_EXECUTE` 钩子否决访问；任何插件路径都不能放宽宿主权限上限。

---

## 10. 已明确的设计决策

| 决策点 | 结论 | 理由 |
|---|---|---|
| plan 产物目录 | 独立工作区目录 `.wf/plan`，不混入业务代码目录 | 用户指定；`.wf` 已是项目级本地目录约定；与 `docs/plan`（dev-workflow 验收基准）职责分离 |
| 辅助状态位置 | `.wf/plan/.state/**`，经区内 `.gitignore` 排除 | 与文档同区便于自包含；又保证不进 git、不进检查点、不触发人改事件 |
| plan 文档检查点 | `tracked`；状态目录忽略；冲突档位 `require_ack` | 文档变更留历史/可撤销/可溯源；手改不被静默覆盖 |
| 谁写文档 | planner 直接用 `write_file`/`edit_file` 写 | 工具参数结构化、无 shell 插值；后置脚本把模型自由文本拼进 shell 有注入风险；保持无命令执行 |
| diff 与意见合并回传 | 给 `AGENT_LOOP` 增加严格 `${...}` 的 `input_template`，合并 `${plan_feedback}` + `${plan_diff}` | 与 `USER_INTERACTION.prompt` 同语义、通用、无 shell；零改动版只能二选一，不采用 |
| 快照与 diff | `SCRIPT` 节点固定路径命令，`diff || true`；用单数 `output_mapping` 键 | 确定、无自由文本插值；现存 gates 用复数 `output_mappings` 与处理器不一致，应顺手修正 |
| 目录策略形态 | 清单内联声明（数据）+ 既有同步钩子做动态收紧 | 符合插件形态规范"能数据不代码"；不新增权限大类与钩子族 |
| 权限模型 | 按通道（agent/script/human）× 目录声明；宿主上限不可被插件放宽 | 与文件作用域/沙箱/审批既有边界一致 |
| 会话命名 | 输入 `session_key` → 规范 slug → `.wf/plan/<slug>.md` | 每会话一份、可读、确定性 |
| 冲突处理 | 同会话复用；并发加执行后缀；撞名加会话哈希；未认领文件不覆盖、递增找名；原子认领、无时间租约 | 不等待、不超时、不覆盖他人产物；回收依据执行终态而非时间 |
| 无超时 | 统一 `0 = 不设限` / 未声明即不设限（审批门），由工作流定义声明并优先于运行时默认；取消是唯一打断；传输层超时保留 | 满足"步骤走完"；不依赖调用方每次传参；区分任务时间与依赖超时 |
| 结构性上限 | 保留迭代/回访/步骤上限 | 不是超时，是失控循环终止条件 |
| 目录创建时机 | 首次绑定解析时按需创建 | 未用 plan 的工作区不被污染 |

---

## 11. 遗留问题与风险

1. **脚本沙箱面实测**：快照/diff 脚本需要在工作区 `.state` 写入、读文档，默认严格沙箱是否放行要连同 dev-workflow gates 一起实测；跑不通时按策略生成的沙箱允许路径应已够用，需验证。
2. **并发认领的跨进程边界**：原子认领基于本地文件系统 `create_new` 与执行记录查询；多进程/网络文件系统下原子性、遗留认领的活跃判断需要验证或限定为单运行时。
3. **`tracked` 覆盖工作区 `.gitignore`**：若仓库外层 `.gitignore` 忽略 `.wf/`，策略 `tracked` 需要按区覆盖忽略规则；若团队不希望 `.wf/plan` 进入检查点历史，可把内置策略改为 `ignored`（依赖自有 baseline/diff，代价是失去检查点级恢复与来源）。
4. **运行时默认 30 秒节点超时的既有影响**：本设计按要求给 plan 路径彻底去超时，也顺带暴露"默认 `node_timeout` 会包住长耗时节点"的问题；是否让所有长耗时节点默认豁免显式默认、只在节点级声明时才限时，需要单独确认并评估对普通工作流的影响。
5. **与 `dev-workflow` 的统一**：`dev-workflow` 的 design 仍写 `docs/plan/<slug>.md`（随仓库走）；未来若要让两条流程共用目录策略/会话文档，可把其 design 节点挂到同一策略或新增 `docs-plan` 策略，需另行设计。
6. **前端交互**：审批门无倒计时、无超时提示的交互形态；`plan_path` 的一键打开/编辑入口；目录策略管理只读视图。
7. **测试缺口**：`USER_INTERACTION` 无限等待的暂停/恢复与取消用例、`input_template` 未解析占位符失败关闭用例、命名认领的并发竞争用例、目录策略插件重名/越界声明拒绝对用例，需随实现一并补齐。