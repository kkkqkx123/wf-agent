# 系统提示词采纳：后续任务完整设计

## 前置与现状

基础设计见 `docs/plan/prompt-update-adoption.md`，已落地：三态策略（Snapshot/Ask/Auto）配置、候选检测与行级 diff 统计、带采纳决策的 apply（header 哈希元数据 + 边界说明 note）、workflow 执行内冻结（AGENT_LOOP 与 LLM 节点按来源键缓存渲染结果）、直连路径的持久化阻塞确认（`prompt_update` interaction 记录）、规则文件（AGENTS.md/CLAUDE.md）写保护。

本文件是剩余工作的完整设计，作为后续任务逐项实施。每项给出：现状缺口、目标设计、落点、验收标准。建议顺序：R1（应答形状兼容，顺带修一个已确认的 web 路径失效）→ R2（workflow 确认统一走持久化处理程序）→ R3（采纳前压缩）→ R4（AGENTS.md 加载）→ R5（配置文件域）→ R7（注册表原子更新，与主线独立）→ R6（测试贯穿全程，最后收口）。

---

## R1 前端承接与应答形状兼容

### 缺口

已核实三端解析口径不一致：

- TUI 通用问题弹窗（`QuestionView`）与 CLI stdin 提示读取顶层 `prompt`/`options`，picked label 作为裸字符串回帖——当前 request_data 已按此备形，**TUI/CLI 路径可直接工作**；
- web 端只解析 `request.questions[]` 数组：当前记录的顶层 `prompt`/`options` 会被解析为空问题，且 web 的应答形状是 `{answers: [{selectedValue, customInput}]}`，与引擎决策解析器（认 `{decision:"apply"}` 与裸字符串 `"apply"`）不匹配，web 上选择 apply 会 fail-closed 为 defer——这是已确认的功能失效，必须修。

### 设计

1. **引擎解析器加固（先修）**：`parse_prompt_update_decision` 扩展接受 web 应答形状：`answers` 数组首项的 `selectedValue == "apply"` 或 `customInput == "apply"` 视为批准；同时接受 `{approved: true}` 兼容审批口径。其余仍 fail-closed。补充单测覆盖各形状。
2. **web 专用分支**：`interactions.ts` 解析层为 `prompt_update` 类型单独投影出 `promptUpdate` 载荷（active/candidate 全文、增删行数、双哈希、字符量），`InteractionPrompt.svelte` 增加该分支：展示统计说明与"应用更新 / 本次不应用"双按钮，直接以 `{decision: "apply"|"defer"}` 回帖（不走 questions 通道）。解析层同时对无 `questions[]` 但有顶层 `prompt/options` 的未知类型记录合成一个问题兜底，避免空白卡片。
3. **diff 单独入口（web）**：分支内"查看变更"按钮打开弹窗，复用已有 `MonacoDiffEditor` 组件，以 request_data 的 `active_text`/`candidate_text` 为两端输入。弹窗为模态层，不嵌入对话流；样式走既有设计令牌与共享原子（遵守 UI 约定检查），不手搓表面。
4. **TUI 专用 overlay（二期）**：一期用通用问题弹窗（已验证可达）；二期在 `tui-components` 新增专用视图：统计行 + 应用/延后键位 + 全屏 diff 视图（diff 数据由 tui-core 渲染层消费 `similar` 的行级结果或服务端保存的双文本本地计算），键位走 keymap 注册与命令表，不绕过既有路由。
5. **CLI 无头模式**：`AnswerPolicy` 增加按 interaction 类型的分流——`prompt_update` 不被 `--assume-yes` 与工具前缀白名单自动批准；仅 `--interactive` 时呈现 stdin 提示，未指定时按 Snapshot 延后并保留 pending 记录（行为与基础设计"无人应答降级"一致）。

### 验收

- web 上 Ask 全流程可达：弹窗出现 → 查看 diff → 应用/延后均生效（延后保持旧 header，应用后 header 为候选且带边界 note）；
- TUI 通用弹窗可答复并生效；CLI `--interactive` 可答复；
- 解析器各应答形状单测通过；web 解析层对 prompt_update 的投影有单测。

## R2 workflow 路径确认统一为持久化处理程序

### 缺口

workflow 内 Ask 当前走"事件发布 + InteractionRegistry 等待"：事件类型是 `NodeCustomEvent`，不在 PendingWatcher 的唤醒类型集合（仅工具审批与追问）内，且没有持久化记录——前端轮询不到、断线后无法恢复决策、web 完全不可见。直连路径已是"先落盘记录、再注册等待"的完整形态，两条路径实现不一致。

### 设计

把确认逻辑做成可注入的处理程序接口，engine 与宿主各一份，接口对齐既有工具审批处理程序槽位模式：

1. **接口**（`wf-execution-shared::agent_prompt::prompt_update`）：`PromptUpdateHandler` 异步 trait，入参为 proposal 与双文本，返回 `HeaderAdoption`。语义：实现负责向用户呈现并阻塞；未实现时 engine 降级 Snapshot。
2. **上下文槽位**：`NodeExecutionContext` 与 `ExecutorContext` 增加 `prompt_update_handler` 字段（对齐 `tool_approval_handler` 的注入与路由拷贝方式），`WorkflowExecutionParams` 增加可选字段透传。注册表等待作为无处理程序时的兜底保留。
3. **宿主实现**（wf-api）：复用直连路径的 `request_prompt_update_decision` 持久化流程作为唯一实现；workflow 启动路径（execution_callback 的 lifecycle 构建处）安装该处理程序。两条路径的记录形状、事件、超时处理从此完全统一。
4. **事件类型归一**：发布类型改用 `FollowupQuestionRequested` 并以 `event_name = "prompt_update_requested"` + metadata `kind: prompt_update` 区分（不新增 EventType 变体，避免全仓穷举匹配扩散；此选择与 USER_INTERACTION 节点的既有惯例一致）。同步把该组合加入服务端通知类型集合与 CLI watcher 的唤醒判定（后者按类型已命中，无需改动）。
5. **超时语义统一**：处理程序内部按 `PromptUpdateConfig.ask_timeout_ms` 执行；workflow 节点级 `prompt_update_ask_timeout_ms` 配置保留并优先，缺省回落全局配置。

### 验收

- workflow 内携带旧 header 的 AGENT_LOOP 节点在 Ask 策略下：web/TUI/CLI 均可收到带统计的确认并应答；批准后该 execution 后续节点仍用同一新 header（冻结不变）；
- 断开重连后 pending 记录仍可应答（持久化）；
- 无处理程序注入的纯 engine 测试路径行为不变（Snapshot 降级）。

## R3 采纳前压缩旧历史

### 缺口

基础设计已定：任务边界采纳新 header 时，旧历史在旧指令下产生，直接拼接会产生指令不一致。本次仅落了边界 note，未触发压缩。

### 设计

1. **共享辅助函数**（`wf-execution-shared`）：`compress_history_before_adopt`，入参为网关、profile、会话消息、保留尾部条数。策略：保留 header 与最近 K 条原文（K 复用现有 compaction 配置的 recent_raw_turns 默认值），其余历史（去掉 header 与 marked 消息）经 `summarize_once` 单次摘要合并为一条 user 角色摘要消息置于 header 之后；摘要失败时原样返回并告警（永不阻断采纳）。
2. **触发点**：
   - 直连路径：服务端门控批准采纳、或 Auto 策略采纳时，在 `adopt_stable_header` 之前对 `params.input.conversation` 执行；
   - workflow 路径：AGENT_LOOP 节点在采纳决策为 Adopt 且携带既有 header 时，对 `initial_conversation` 在 apply 之前执行（gateway 与 model 已在 handler 上下文内）。
3. **配置**：`PromptUpdateConfig` 新增 `compress_before_adopt: Option<bool>` 与最小历史条数阈值（默认条数阈值 20，低于阈值不压缩，避免短会话无谓摘要）。None 按 false（保持第一期行为）。
4. **审计**：压缩是 append-only 历史的视图收敛而非删除——完整历史仍在 checkpoint 归档中；会话内呈现为摘要 + 尾部。token 统计走既有 tracker 事件。

### 验收

- 长会话采纳后首个请求含摘要与保留尾部，header 为新版本；
- 摘要失败时采纳仍成功（note 兜底），运行不中断；
- 短会话不触发摘要；开关关闭时行为与第一期一致。

## R4 AGENTS.md 加载与注入

### 缺口

engine 无 AGENTS.md 概念（基础设计已声明不在范围内）。这一步补齐产品能力：让项目规则文件成为候选 header 的来源之一，并天然受任务边界采纳策略治理。

### 设计

1. **加载位置**：新增 loader 放在 `wf-execution-shared::agent_prompt::project_instructions`（engine 层纯文件读取模块，两条路径共用；宿主只负责给工作目录）：
   - 发现：从执行工作目录向上到仓库根（以 `.git` 为界，找不到则到根目录为止），收集沿途 `AGENTS.md`；另加全局文件（用户配置目录下的 `AGENTS.md`，路径解析复用 wf-config 的 user_config_dir 口径）。
   - 合并：全局在前、祖先目录在后、越靠近工作目录越后；每段标注来源路径标题后拼接（命中链语义，不做覆盖合并）；按规范化绝对路径去重（符号链接同文件只留最靠近的一段）。
   - 护栏：单文件与总量字符上限复用 mention 通道的既有上限常量，截断时留显式截断标记（不静默吞内容）。
2. **配置开关**：`DynamicContextConfig` 新增 `include_project_instructions: Option<bool>`。开启后组装时以单个 `project_instructions` 自定义段落进入 stable header 动态区。第一期用单段拼接避免动 `custom_sections` 的 HashMap 形状（其迭代序不稳定，严禁依赖）；是否改为有序 Vec 作为显式破坏性变更另行评估。
3. **工作目录来源**：直连路径取 `RunAgentLoopParams.directory` / file_scope.workdir（composition 层在 `attach_prompt_assembly` 前把工作目录传入组装）；workflow 路径取节点执行上下文的 file_scope.workdir。无工作目录时跳过（不回落进程 cwd，避免服务端误读宿主目录，与既有 working_directory 语义对齐）。
4. **时机**：每个任务边界组装时重新读取文件并渲染候选——与模板候选同批比较，命中 Snapshot/Ask/Auto 同一治理，无需 watcher。

### 验收

- 嵌套目录样例下合并顺序与全局文件位置符合设计；重复路径去重；超限截断标记可见；
- 修改 AGENTS.md 后：迭代内不变；下一 task 边界按策略 snapshot/ask/auto 生效；
- 未开启开关的模板行为与第一期完全一致（回归）。

## R5 配置文件域与设置入口

### 缺口

当前策略仅能经程序化 `RuntimeConfig.prompt_update` / `ApiContext.with_prompt_update` 注入，基础设施配置文件（tool-approval.toml 同级的域文件）尚不存在，终端用户无法通过配置切换。

### 设计

1. **wf-config 编排域**：照 `tool_approval` 域逐项镜像：固定文件名 `prompt-update.toml` 的文件层加载、`ConfigDefaults`/`ConfigOverrides` 字段、合并时程序化值优先、加载期校验（策略枚举合法性、超时非负）。校验函数放 `wf-types::config::prompt_update`（与 tool approval 的 validate 对齐）。
2. **运行时装配**：`resolve_infra_config` 把文件层结果作为默认值填入 `RuntimeConfig.prompt_update`（仅当程序化未设置时），其余透传链路已存在（RuntimeInner → ApiContext）。
3. **设置界面**：web 设置页若已有按域编辑入口则挂接同一域；若无统一入口，本项只做后端域 + 文档说明，界面列为可选增量。CLI 侧可通过环境变量注入初始值的方式不在本项范围。

### 验收

- 放置 `prompt-update.toml`（policy = "ask"）后启动的 server 在任务边界进入确认；
- 程序化显式值覆盖文件值；非法策略值在启动期即报错退出（不静默回落）。

## R6 测试收口与状态耐久性核查

### 覆盖范围

1. **端到端**：直连路径 Ask（批准采纳 / 延后保持 / 超时延后）、Auto 采纳带 note、Snapshot 跨多 turn 保持；workflow 路径 Ask/Mid-execution 模板变更不生效到 execution 结束。
2. **checkpoint 耐久**：workflow 执行中 checkpoint 后改模板再恢复，冻结 header 不变（验证内部变量进入快照的实际行为；若内部变量未入快照，在此项修复——快照变量集需包含 `__prompt_header__*`）；agent loop 从 checkpoint 恢复时 header 不被候选替换（已实现行为的回归锁定）。
3. **延后候选的重复询问**：当前 Ask 下用户延后后，下一个任务边界会再次询问同一候选。决策点：是否在宿主侧按 (会话键, candidate_hash) 记忆延后结果（内存表 + 可选 TTL），避免每个 turn 都被问。建议做进 R6：记忆表放 ApiContext，engine 层无状态；workflow 路径按 execution_id 维度天然只问一次，不在范围。

### 验收

上列用例全部以自动化测试进入仓内；checkpoint 往返用例在 CI 里可重复通过。

## R7 模板注册表原子更新与删除语义

### 缺口

两处第一期遗留的不一致：

1. prompt 模板没有受控原子 upsert（其余四类资源都有），替换需 unregister + register 两步，中间渲染窗口会回落 builtin 或 None；`install_bundle(skip_if_exists)` 对已存在 id 静默保留旧版，与"更新 bundle 即更新"的直觉相反；
2. 边界候选为 None（模板被删/渲染失败）时，apply 保留旧 header 静默不动，删除不构成一次可见的采纳决策。

### 设计

1. **原子 upsert**：`ResourceRegistries::upsert_prompt_template`，先完整校验（含 fragment 引用解析）再 `register_or_replace`；配套 remove 已存在。bundle 安装的 prompts 改为：`skip_if_exists=false` 时走 upsert（更新语义与 strict 模式对齐）、`true` 时保持跳过；文档写明两种模式差异。
2. **删除即变更**：`detect_prompt_update` 扩展候选为空的情形——既有 header 存在而候选为 None 时生成 Removal proposal；apply 在 Adopt 时显式移除 stable header（KeepActive 保持）。两个调用点的 note 文案区分"替换"与"移除"。
3. **渲染失败与删除的区别**：渲染失败（模板存在但变量缺失等）候选为 None 但不应被当删除采纳——检测层需要区分"模板不存在"与"渲染失败"两个信号，前者走 Removal，后者保持旧 header 并告警（沿用现状，不打扰用户）。

### 验收

- upsert 后同一边界即按新模板渲染，无中间窗口；strict 安装 bundle 能更新已有 prompt；
- 删除模板在 Auto 下移除旧 header、在 Ask 下进入确认、在 Snapshot 下保持；渲染失败保持旧 header 且有告警日志。

---

## 总体验收

- R1~R5 落地后，Ask 策略在 web/TUI/CLI/workflow 四个入口行为一致：阻塞于任务边界、弹窗给统计、diff 单独入口、批准才采纳、无人应答降级；
- R4 落地后，修改 AGENTS.md 的效果完全由 R1~R3 的机制治理（run 内不变、边界决策、可选压缩），不存在第二条静默生效路径；
- 全部新增行为有自动化测试；既有默认行为（Auto、未配置域）零回归。
