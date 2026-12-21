# wf-agent 前端设计借鉴与改造设计文档

| 项目 | 内容 |
| --- | --- |
| 分析对象 | `kkkqkx123/wf-agent`，提交 `3691d9f`（2026-12-21），前端位于 `apps/web-app` |
| 文档日期 | 2026-12-21 |
| 参考项目副本 | 均浅克隆在 `reference/` 下：`open-webui`、`ai-elements`、`shadcn-svelte`、`n8n`、`dify`、`langfuse`、`openhands` |
| 遵循规范 | 仓库根 `AGENTS.md`、`docs/design-tokens.md`、`docs/dev/web-app目录结构与测试布局规范.md`、`apps/web-app/scripts/check-ui-conventions.mjs` |
| 关联既有文档 | `docs/analysis/wf-agent前端UI-UX改进方案.md`（已部分落地）、`docs/plan/frontend-remaining-limits.md` |

> 路径约定：文中 `open-webui/...`、`n8n/...` 等路径均相对于 `reference/`；`apps/web-app/...` 相对于 `wf-agent` 仓库根。设计文档只描述方案，不包含实现代码。

---

## 0. 结论摘要

1. **wf-agent 前端的基础设施已经成熟，问题不在"缺设计系统"，而在"工作上下文被切碎"。** 三层令牌、39 个通用原子、PageShell/PageState/SplitView、流式聊天恢复、画布编辑、执行分析等都已具备；真正的短板是 14 个侧栏入口各自为政，会话、工作流、运行、知识、代码工作区之间缺少连续的上下文。
2. **主线借鉴对象是 Open WebUI、OpenHands、n8n、Dify：从"功能齐全的管理后台"转向"上下文不切页的工作台"。** 具体形态是：精简一级导航 + 页内二级标签 + 右侧可切换的上下文抽屉 + 列表→预览→全页三级导航 + 可保存视图。
3. **聊天体验向 AI Elements / shadcn-svelte / Open WebUI / OpenHands 对齐。** 重点补齐：工具调用六态状态机、活跃工具组实时摘要、推理自动展开/收起并显示耗时、Composer 上下文水位与压缩入口、队列的"立即发送/转向"语义、多步人类在环表单、会话文件夹与子会话、后台任务指示条、会话工作区抽屉（文件改动/终端/任务/用量）。
4. **工作流编辑器从"编辑/预览/执行三处切换"升级为 Studio。** 借鉴 n8n 的 Agents 设计语言、NDV 运行数据面板、同步画布版本对比，以及 Dify 的发布检查清单、调试与预览面板、版本历史、节点级搜索与评论。
5. **观测与知识库是改造收益最大的两块。** 执行列表/详情借鉴 Langfuse 的 Peek 非模态预览、保存视图、时间线瀑布与可配置仪表盘；知识库从"原始参数表单"重做为"集合 → 文档摄取向导 → 分块浏览 → 召回测试场"。
6. **不重写、不换皮、不复制参考项目源码。** 所有改造都应落在现有令牌、通用原子和 `lint:ui` / `lint:i18n` 约束内；新增共享组件而非页面私有堆叠。参考项目仅作为交互范式与实现质量基准，其中 n8n、Dify、Open WebUI 许可证均带使用限制，只借鉴设计，不搬运代码。

---

## 1. 分析范围、规范约束与方法

### 1.1 项目规范给出的硬约束

阅读 `AGENTS.md` 与前端文档后，本方案遵守以下边界：

- **技术栈**：Svelte 5（runes）+ SvelteKit 3 + TypeScript + Tailwind CSS 4；编辑器 Monaco、画布 Cytoscape、终端 xterm、Markdown 渲染 markstream-svelte；不使用 React 组件库或运行时跨框架嵌入。
- **令牌优先**：颜色、圆角、阴影、字号、层级、间距必须使用 `apps/web-app/src/lib/ui/styles/tokens.css` 的语义令牌；禁止页面级 `text-xs`、`rounded-lg`、`z-10` 等原始工具类（由 `lint:ui` 强制）。
- **共享原子优先**：Dialog、Sheet、DataTable、Select、Combobox、Checkbox、Slider、Textarea、Kbd、IconButton、Icon 等必须使用 `apps/web-app/src/lib/ui/components/` 下已有实现；页面上不允许手写原生同类元素。
- **测试与目录**：单测与源码共置（`*.test.ts`），集成测试放 `apps/web-app/tests/`；`src/routes/` 下禁止放测试。新增组件需配套单测或集成测试。
- **国际化与文案**：英文 key、中英文双语；`lint:i18n` 检查；代码标识符与注释用英文，设计文档用中文。
- **不改交付形态**：本次交付是 Markdown 设计文档；后续实施单独排期，实施前需用 `dev:preview` 预览模式验证视觉。

### 1.2 参考项目拉取方式

按任务要求，所有参考项目均在 `reference/` 下用 `git clone --depth=1` 拉取，克隆脚本显式设置 `http.version=HTTP/1.1`、较长超时、失败最多重试三次；大型仓库额外采用 `--filter=blob:none --sparse` 仅检出前端相关目录，降低体积。各仓库提交、技术栈、许可证与重点目录见附录 A。

### 1.3 分析方法与局限

- 通读 wf-agent 的 `AGENTS.md`、设计令牌、导航配置、布局组件、全部 17 个页面及聊天/执行/画布核心组件，核对已落地状态而非只依赖旧文档。
- 对 7 个参考项目逐一阅读其设计说明、目录结构与关键组件源码，记录可借鉴的具体文件，见附录 B。
- 本方案基于静态代码与设计文档分析，未启动各项目逐一截图对比；涉及后端接口的能力已单列"依赖与风险"（5.8）。

---

## 2. 参考项目：借鉴什么、不借鉴什么

### 2.1 Open WebUI（同栈首选：SvelteKit + Svelte 5 + Tailwind 4）

**为什么选它**：与 wf-agent 技术栈几乎一致，是"实现可落地性"最高的参照；它把聊天、文件、Git、终端、浏览器、评论、来源等全部收进同一套可递归分屏的标签页系统，代表当前开源 AI 工作台最完整的 Svelte 形态。

**可借鉴的设计**

- **应用内多标签与递归二分屏**：`open-webui/src/lib/components/chat/Tabs/tabs.ts` 定义 `TabKind`（chat / page / files / git / file / terminal / browser / desktop / preview / source / voice / comments / overview）与递归 `TabLayout`（group | split，含方向与比例）；每个会话持久化 `ChatViewState` 并带 `schemaVersion`，可恢复上次布局（`chatViewStates.ts`）。
- **终端停靠 Dock**：`open-webui/src/lib/components/chat/TerminalDock.svelte` 支持多过程标签、运行态数量角标、折叠为一条可展开的停靠条；终端不再是独立页面，而是会话的一部分。
- **上下文水位与队列状态**：`open-webui/src/lib/components/chat/StatusDetails.svelte` 把当前上下文 token 用量/百分比/剩余空间做成弹出面板，提供紧凑入口（Compact）与用量明细；同一行还聚合排队消息数量与待办（To-dos）。
- **后台工作可见**：`BackgroundWork.svelte` 在对话流中给出子代理、运行中命令、定时器的汇总行；`ProcessResultRow.svelte`、`SubagentResultRow.svelte` 把过程与子代理结果做成可展开行，不打断主回答。
- **侧栏组织**：`open-webui/src/lib/components/layout/Sidebar.svelte` 汇集置顶、文件夹、模型、频道、聊天分区；文件夹/图钉、悬停操作是会话规模变大后的必需品。
- **聊天视图的宽屏/阅读宽度切换、消息引用与来源标签页**：`ResponseMessage.svelte` 提供来源点击，`TabKind.source` 让引用在侧边标签中打开。

**不照搬**：Open WebUI 的 `Chat.svelte` 超过 7,000 行，状态集中度很高；只借鉴交互模型与数据模型（如 `TabLayout`、`ChatViewState`），实现时拆成小 store 与纯函数，避免复制巨型组件。许可证为 Open WebUI License，不复制源码。

### 2.2 Vercel AI Elements（AI 对话组件语义的行业基线）

**为什么选它**：它为 AI 对话定义了一套清晰的组件分类与状态词汇，适合作为 wf-agent 聊天组件"补全状态"的检查表；shadcn-svelte 已提供 Svelte 5 移植版，落地路径明确。

**可借鉴的设计（`ai-elements/packages/elements/src/`）**

- **Conversation**：基于 stick-to-bottom 的滚动容器，`role="log"`，仅在用户离开底部时显示"回到底部"按钮；滚动锚定优先于内容跳动。
- **Tool 状态机**：六种状态——`input-streaming`（Pending）、`input-available`（Running）、`output-available`（Completed）、`output-error`（Error）、`approval-requested`（Awaiting Approval）、`approval-responded`（Responded），另含 `output-denied`；每种状态有固定图标与颜色，并在卡片内提供审批操作区。
- **Reasoning**：流式时自动展开，结束后自动收起并显示"思考时长"；支持手动展开覆盖自动行为（`isStreaming`、`duration`、`defaultOpen ?? isStreaming`）。
- **Queue**：排队消息分组（QueueSection 可折叠）、条目状态指示（pending / completed）、附件/图片预览与条目级操作。
- **Task / Plan**：任务清单与计划卡片，步骤带状态；`ChainOfThought` 用步骤状态（complete / active / pending）与搜索计数徽标表达推理链。
- **Checkpoint / Confirmation / Context / Sources / InlineCitation**：会话内检查点与分支恢复；确认框三态配色（requested / accepted / rejected）；上下文 token 预算与用量弹层；来源列表与内联引用悬停卡片；`PromptInput` 的附件、模型选择、提交状态、工具选择与语音输入。

**不照搬**：它是 React 实现且依赖 Radix/Shadcn 生态，不引入其运行时；只借状态词汇与交互契约，Svelte 落地以 shadcn-svelte 的 Svelte 5 版本为参照。

### 2.3 shadcn-svelte（Svelte 5 的 AI 组件与可访问原语实现范本）

**为什么选它**：它已经提供一套 Svelte 5 版 AI 组件（`message`、`message-scroller`、`bubble`、`attachment`、`trace`、`questionnaire`、`marker`、`code-block`、`spinner`）以及基于 bits-ui 的无障碍原语包装，是 wf-agent 手写原子升级时最省力的"实现参考"。

**可借鉴的设计（`shadcn-svelte/docs/src/lib/registry/ui/`、`packages/primitives/src/lib/`）**

- **MessageScroller 原语**：`packages/primitives/src/lib/message-scroller/message-scroller.svelte.ts` 用 ResizeObserver + 自动滚动状态机实现 stick-to-bottom；配套 `message-scroller-provider/viewport/button` 以及滚动按钮的位移/透明度过渡。可与 wf-agent 现有 `TranscriptScroller` 对照，补强"自动滚动中隐藏滚动条、待滚动时不可见"等细节。
- **Trace 组件**：面向思维链/工具步骤的纵向连接线与可折叠条目（`trace/trace.svelte` 及 `trace-collapsible-*`、`trace-line.svelte`），适合做执行步骤与推理步骤的统一视觉语法。
- **Questionnaire**：多问题分步表单（进度、上一题/下一题/跳过/提交、choice/input、错误提示），可直接映射 wf-agent 的 `InteractionPrompt` 与 `WorkflowInputForm` 复杂表单。
- **Attachment / Message / Bubble**：附件组（媒体、标题、描述、动作）、消息分组与气泡反应，为文件卡片与消息操作区提供命名与结构。
- **原语采用 bits-ui**：Dialog、Sheet、Drawer、Combobox、ContextMenu、Tooltip、Sidebar 等由 headless 原语包装，天然处理嵌套浮层、滚动锁定、焦点归还、aria 关联与键盘导航；wf-agent 目前是自研 `trapFocus` + `floating.ts` + 手写 Dialog/Sheet，可只替换"壳体"而不改视觉。

**不照搬**：不整站迁移到 shadcn-svelte 默认视觉；它的组件样式是示例性的，wf-agent 仍使用自己的令牌与原子 API。它只作为结构、状态与无障碍行为的实现参照，必要时可评估在 `ui/components` 内部引入 bits-ui 作为实现依赖。

### 2.4 n8n（节点编辑器、运行数据与 Agents 设计语言）

**为什么选它**：n8n 是"工作流 + AI Agent"编辑器交互最成熟的开源产品之一，尤其 `agents-design-language.md` 把对话式构建、测试、就绪检查、停止语义、弹窗契约、设置文案规则写成了可执行的界面规范，可直接转译为 wf-agent Studio 的设计条款。

**可借鉴的设计（`n8n/packages/frontend/editor-ui/src/features/`）**

- **Agents 设计语言**（`agents/agents-design-language.md`）：
  - 构建优先的 65/35 分栏：聊天与工作区并排，各自保留最小宽度，比例可拖拽并记忆；窄屏折叠为单栏切换而非强制双栏。
  - Composer 上方提供 Build / Test 选择器；Build 对话只改工作流并在结束时刷新右侧，Test 对话进入测试与预览并展示历史运行（含 token 用量、时长、成本）。
  - 会话 trace 动作菜单包含 "Open trace / Open preview / Stop building" 等对象级动作。
  - 发布就绪以 "Add: / Fix:" 列出下一步动作，而不是只显示红点。
  - 停止会话语义明确：停止后仍到达的排队输入会被丢弃，因此有排队内容时必须先确认。
  - 弹窗布局契约：标题 + 一段说明 + 主操作/次操作固定顺序。
  - 设置文案规则：标签是动词短语，开关描述的是"打开后的状态"，辅助文字写范围与后果。
- **NDV 运行数据**（`ndv/runData/components/RunData.vue`、`RunInfo.vue`、`RunDataDisplayModeSelect.vue`）：输入/输出左右并排；输出支持 Schema / Table / JSON / Binary / Rendered 多种展示模式；提供输出内搜索、条数与分页、运行选择器、Pin（固定）数据、编辑输出作为 mock、错误视图与提示；`RunInfo` 展示执行时间、开始时间、token 统计（prompt/completion/total）与成本。
- **版本对比**（`workflows/workflowDiff/`）：`SyncedWorkflowCanvas` 左右同步画布、`WorkflowDiffAside` 节点差异列表、`NodeDiff` 节点级差异；版本历史（`workflows/workflowHistory/`）按时间线列出已发布版本与状态。
- **执行列表过滤器**（`execution/executions/components/ExecutionsFilter.vue`）：抽屉式筛选（状态、工作流、标签、版本、日期范围等），带已激活筛选数量徽标与重置；日期输入做防抖。
- **模板与就绪**：`workflows/readyToRun/` 提供"运行前缺什么"的就绪检查组件与提示。
- **画布**：节点式自动布局、从节点连接点拖出连线、缩略图、执行状态着色等（wf-agent 自研 Cytoscape 已有较多同类能力，仅借交互补充）。

**不照搬**：n8n 是 Vue 技术栈，许可为 Sustainable Use License（非 OSI 开源），不复制源码、不移植其组件实现；只吸收交互规范与信息结构。

### 2.5 Dify（Workflow Studio、发布检查、知识库）

**为什么选它**：Dify 在"一个人从建知识库到编排工作流、调试、发布、看日志"的完整闭环上体验成熟；它的工作流编辑器结构、发布检查清单、知识库创建向导与召回测试，正好对应 wf-agent 的模板编辑与 RAG 页面。

**可借鉴的设计（`dify/web/app/components/` 与 `dify/web/features/`）**

- **工作流头部与运行菜单**：`workflow/header/index.tsx`、`run-and-history.tsx`、`test-run-menu.tsx`、`run-mode.tsx` 把运行、历史、环境变量、全局变量、标题编辑组织在同一头部；在线协作用户（`online-users.tsx`）与版本历史入口常驻。
- **发布检查清单**：`workflow/header/checklist/` 汇总错误、缺失连接、深度/性能风险、插件与节点分组问题，逐项可点击定位到节点；发布前集中处理。
- **调试与预览面板**：`workflow/panel/debug-and-preview/` 是画布右侧的可调整面板，可在单步运行与对话运行之间切换，并包含变量检查面板（`workflow/variable-inspect/`）、输入面板（`inputs-panel.tsx`）、环境变量与全局变量面板。
- **版本历史与恢复**：`workflow/panel/version-history-panel/` 含版本列表项、操作菜单、当前/已发布/草稿标识与恢复入口；头部有 `version-history-button`、`view-history` 恢复态。
- **节点查找与添加**：`workflow/goto-anything-search.ts`、`block-selector/`、`operator/add-block.tsx` 提供画布内"跳转到任意节点/变量"的搜索与候选节点添加。
- **评论与协作**：`workflow/panel/comments-panel/`、`workflow/comment-manager.tsx`、`workflow/collaboration/` 把评论锚定在节点上并支持线程，配合在线用户光标。
- **人类输入表单**：`panel/human-input-form-list.tsx`、`human-input-filled-form-list.tsx` 把人工补录/审批作为工作流运行中的正式步骤展示。
- **知识库**：`datasets/create/` 是分步向导（`stepper/`、`step-one` 数据源、`step-two` 分段与索引、`step-three` 处理、`embedding-process`、`file-uploader`、`website`、`notion-page-preview` 等）；`datasets/hit-testing/` 是召回测试场，支持查询输入、`top_k`、`score_threshold` 开关与阈值、外部检索修改弹窗（`modify-retrieval-modal.tsx`、`modify-external-retrieval-modal.tsx`），以及带来源与分数段落的命中结果。
- **日志**：`features/logs/` 集中筛选与查看运行日志，与工作流/应用维度交叉。

**不照搬**：Dify 为 Next.js/React，许可为带附加条件的修改版 Apache 2.0；只借产品结构与交互，不复制组件代码。它的视觉密度与字体体系与 wf-agent 不同，落到 wf-agent 需用现有令牌重绘。

### 2.6 Langfuse（可观测性：Trace 详情、Peek、表格、仪表盘）

**为什么选它**：Langfuse 是 LLM 应用可观测性事实标准之一，在"大量运行记录里快速浏览、对比、下钻"的交互上非常成熟，对应 wf-agent 的 `/executions`、`/executions/[id]`、`/insights`、`/dashboard`。

**可借鉴的设计（`langfuse/web/src/`）**

- **Trace 详情多视图**：`features/traces/components/TraceDetailView/TraceDetailView.tsx` 与 `fns/getDetailTabs.ts` 把一次 trace 拆成 Preview、Log、Messages、Scores、Graph 等多标签，按需加载；顶部标题、时间、耗时、成本与操作区固定。
- **时间线瀑布**：`TraceTimeline/TraceTimeline.tsx` 以可缩放时间轴呈现各 span 起止、耗时与层级，适用于并行/串行节点与工具调用的性能定位。
- **输入输出查看**：`IOPreview`、`AdvancedJsonViewer`、`JSONTableView` 支持格式化/原始 JSON、树/表切换、长文本折叠与复制，适合做运行数据查看器。
- **Session 内 Peek**：`SessionTracePeek/SessionTracePeek.tsx` 和 `components/table/peek/README.md` 描述了一套成熟的非模态预览契约：桌面端停靠右侧且不阻塞表格交互；点击另一行直接切换预览；J/K 键盘在上一条/下一条间移动并保留表格滚动位置与内部展开状态；`peek` 与"展开为全页"写入 URL；点击外部仅在允许时关闭；移动端退化为底部抽屉并支持下滑关闭。
- **表格体系**：`components/table/` 提供列可见性、行高/密度切换、筛选开关与已激活筛选展示、保存视图（table-view-presets）、列固定与行多选；适合 Execution/Resources/Knowledge 列表统一采用。
- **可配置仪表盘**：`features/dashboard/`、`dashboard-blocks/` 提供网格化 Widget、添加 Widget 弹窗、Widget 类型（图表、指标、列表、Markdown）、多查询图表、首页预设与配方（recipes），且可保存布局。

**不照搬**：Langfuse 是 Next.js + tRPC + ClickHouse 生态；只借鉴信息架构、交互契约与可视化组织。其 `ee/` 目录为独立商业许可，不参考也不复制；其余为 MIT。

### 2.7 OpenHands Agent Canvas（对话式 Agent 工作台）

**为什么选它**：OpenHands 的最新版把"一个 Agent 会话"扩展为完整的工作台：对话旁按标签查看文件、提交、计划、任务列表、终端、浏览器、用量与项目，并用事件分组压缩冗长的工具调用，这正是 wf-agent `/chat` 右边栏与 `/ide`、`/git`、`/terminal` 的整合方向。

**可借鉴的设计（`openhands/src/components/`）**

- **会话右侧抽屉标签**：`features/conversation/conversation-tabs/conversation-tab-ids.ts` 定义内置标签 files、commits、planner、tasklist、terminal、browser、usage、project，并支持注册应用自定义标签（`app:` 前缀）；`conversation-tab-nav.tsx` 与 `conversation-tab-content/` 管理 aria-controls、懒加载、切换动效；移动端有独立的 `/panel` 页面。
- **事件分组**：`conversation-events/chat/event-message-components/event-group.tsx`、`event-group-summary.ts` 将连续的动作/观察事件折叠为一张摘要卡：运行中显示"正在执行某一步/思考中"的实时标题，结束后显示"运行了 3 条命令、读取 1 个文件"这类按类型计数的摘要；展开后单工具直接展示，多工具保留各自折叠；展开状态可由父列表保持（虚拟化重挂不丢）；虚拟列表切换时用 `scroll-anchoring.ts` 播种行高，避免滚动跳动。
- **上下文用量**：`features/conversation/usage-panel/context-meter.tsx` 定义 70% warning、90% danger 阈值与进度条语义，窗口未知时只显示原始 token 不伪造百分比；配套 `compact-context-button.tsx` 与 `usage-panel.tsx`（模型拆分、成本、余额）。
- **会话列表**：`conversation-panel/` 支持置顶、文件夹分组、子会话组（sub-conversation group）、标签、状态点、预算进度、归档/删除确认，以及骨架屏、空状态、旧会话折叠。
- **人类决策卡**：`decision-card.tsx` 把 `ask_user` 变成对话内卡片，回答后转为只读收件状态并保留回执反应；`secret-request-card.tsx` 处理密钥请求。
- **用量与指标弹窗**：`metrics-modal/`（成本、用量分段）、`transcript-export-modal.tsx` 导出会话记录。

**不照搬**：OpenHands 是 React + Vite + TanStack Query；只借布局、分组算法与状态命名，不复制其 ACP 协议相关业务逻辑。许可证 MIT。

### 2.8 借鉴主题速查矩阵

| 设计主题 | 可借鉴做法 | 主要来源 | 落点 |
| --- | --- | --- | --- |
| 应用内多标签与递归分屏 | TabKind + 可分割布局 + 带版本号的视图持久化 | Open WebUI `Tabs/tabs.ts`、`chatViewStates.ts` | 会话工作区抽屉、可拆分视图（远期） |
| 列表→预览→全页 | 非模态右侧 Peek、行间切换、J/K、URL 记录 | Langfuse `SessionTracePeek`、`table/peek/README.md` | 执行列表、会话列表、知识文档、模板列表 |
| 对话即构建台 | 65/35 分栏、Build/Test 选择器、停止语义、就绪清单 | n8n `agents-design-language.md` | 工作流 Studio |
| 工具调用状态机与分组 | 六态徽标、实时分组摘要、展开状态保持 | AI Elements `tool.tsx`、OpenHands `event-group.tsx` | Transcript / ToolCallCard / ToolCallGroup |
| 推理过程折叠 | 流式自动展开、结束自动收起并显示耗时 | AI Elements `reasoning.tsx` | ReasoningBlock |
| 上下文水位与压缩 | 分段用量、70/90 阈值、压缩入口与压缩说明 | Open WebUI `StatusDetails`、OpenHands `context-meter.tsx`、AI Elements `context.tsx` | Composer 状态栏 |
| 队列与中断 | 分组队列、条目状态、立即发送/转向、停止确认 | AI Elements `queue.tsx`、n8n 设计语言、Open WebUI 队列 | ComposerQueue + 停止按钮 |
| 人类在环 | 多步问卷、确认三态、回答后只读回执 | shadcn-svelte `questionnaire`、AI Elements `confirmation.tsx`、OpenHands `decision-card.tsx` | InteractionPrompt / WorkflowInputForm |
| 后台任务与子代理 | 汇总条、过程/子代理结果展开行、终端 Dock | Open WebUI `BackgroundWork`、`ProcessResultRow`、`TerminalDock` | 会话区、全局终端 Dock |
| 会话组织 | 文件夹、置顶、悬停预览、子会话嵌套 | Open WebUI Sidebar、OpenHands conversation-panel | ChatSessionRail |
| 节点测试与运行数据 | 多模式查看、Pin/编辑输出、运行选择器、搜索 | n8n `RunData.vue`、`RunInfo.vue`；Dify `debug-and-preview` | Studio 调试面板 + 执行详情复用 |
| 发布就绪检查 | 分组清单、逐项定位节点、Add/Fix 文案 | Dify `workflow/header/checklist`、n8n `readyToRun` | Studio 顶部与抽屉 |
| 版本对比 | 同步双画布 + 差异列表 + 节点级 diff | n8n `workflowDiff/`、Dify `version-history-panel` | Studio 版本历史 |
| 节点评论协作 | 节点锚定评论线程 | Dify `panel/comments-panel/` | Studio 画布（Presence 已有） |
| 检索测试与摄取向导 | 数据源分步向导、分段预览、top_k/阈值/命中分数 | Dify `datasets/create/`、`hit-testing/` | /knowledge |
| 可配置仪表盘 | Widget 网格、添加弹窗、配方、Markdown/列表卡 | Langfuse `dashboard-blocks/` | 仪表盘 / 洞察 |
| 表格视图控制 | 保存视图、筛选胶囊、列可见性、行高切换、多选 | Langfuse `components/table/`、n8n `ExecutionsFilter.vue` | 执行 / 资源列表 |
| 可访问原语 | headless 浮层、嵌套层栈、滚动锁定、手势抽屉 | shadcn-svelte + bits-ui | `ui/components` 壳体替换 |
| 文案与设置约定 | 动词开头标签、开关描述打开态、范围与后果说明 | n8n `agents-design-language.md` | 设置页、空状态、错误提示 |

---

## 3. 当前前端现状盘点

### 3.1 技术与代码规模

| 维度 | 现状 |
| --- | --- |
| 框架 | Svelte 5.56 + SvelteKit 3.1 + TypeScript + Tailwind 4.1 + Vite |
| 关键依赖 | Cytoscape 3.34（画布）、Monaco 0.52（IDE）、xterm 6（终端）、Shiki 4.5 + markstream-svelte 2.0（Markdown/代码）、Vitest 5 |
| 页面 | `src/routes/` 17 个页面；14 个侧栏入口分 4 组（运行 / 构建 / 开发 / 观测）+ 设置页脚；`/start` 为根入门页，不在侧栏 |
| 组件 | 223 个 `.svelte` 文件；通用原子 39 个（`lib/ui/components`）；设计令牌 517 行 |
| 最大文件 | `chat-session.svelte.ts` 1,522 行、`ExecutionInspector.svelte` 1,493 行、`ide.svelte.ts` 1,554 行、`workbench.svelte.ts` 1,771 行、`GraphCanvas.svelte` 1,307 行、`FileTree.svelte` 1,110 行、`GraphExplorer.svelte` 993 行、`PtyPanel.svelte` 992 行 |
| 工程护栏 | `lint:ui`（令牌/原子选择规则）、`lint:i18n`、`check`、`typecheck`、`test`、`dev:preview` / `build:preview` 预览模式 |

### 3.2 页面地图

| 路由 | 页面职责 | 当前结构 | 判断 |
| --- | --- | --- | --- |
| `/start` | 入门与快速开始 | 连接/外观/工作区检查 + 三步入门卡 + 快捷入口 | 可用，但更像"首次配置页"，承担不了"首页/继续上次工作" |
| `/chat` | 核心对话 | ChatSessionRail + Transcript（线性）/ TreeCanvas（树形）+ Composer + SessionInspector | 全站最强页面；下一步是把右侧检查器从"分析面板"扩展为"工作区抽屉" |
| `/executions` | 运行记录 | MetricGrid + FilterBar + DataTable + SplitView 详情 | 信息完整；缺保存视图、已激活筛选胶囊、行密度、Peek 上下条导航 |
| `/executions/[id]` | 运行详情 | ExecutionInspector：概览/图回放（0.5–4×）/轨迹/时间线/工具审计/分析/消息/数组/变量/检查点/层级/历史 | 能力非常全；标签平铺导致入口过载，缺时间线瀑布与更清晰的分组 |
| `/templates` | 模板库 | 类型 Segmented + 搜索 + 卡片网格（名称、分类、标签、克隆/详情） | 缺少使用场景筛选、卡片元信息层次、预览后再使用 |
| `/templates/[kind]/[id]` | 模板详情/编辑 | 预览 / 画布 / 编辑 三视图 Segmented；校验、保存、发布/下架、克隆、导出、删除；下方接能力与版本 | 编辑器功能强（撤销重做、折叠、分组、热力/决策/失败叠加、Presence、小地图、快捷键）；但编辑/测试/版本彼此分离 |
| `/templates/...` 新建 | 新建模板 | TemplateCreatePanel：元信息 + 编辑区 | 可保留，后续并入创建向导 |
| `/rag` | 知识库/RAG | 范围（collection/namespace）→ 统计 → 新增来源（sourceId/kind/sourceUri/converter/options 原始输入）→ 来源表 → 预览/诊断（query、topK、excerptChars） | 明显是"后端接口调试页"形态，离知识库产品体验最远，改造收益最大 |
| `/resources` | 模型/工具/技能/脚本 | 5 个标签：模型（AuthProviders + Models）、探测台、工具、脚本、技能；对话框查看/运行 | 能力齐全；标签内信息架构与列表体验可统一为"能力中心" |
| `/triggers` | 触发器 | 类型标签 + FilterBar + DataTable | 列表形态成熟，后续补"最近触发/下次触发/测试触发"和运行联动 |
| `/dashboard` | 仪表盘 | 指标与状态摘要卡 | 静态；缺少可配置 Widget 与时间范围 |
| `/ide` | 代码编辑 | 全出血工作台：文件树/搜索/大纲侧栏 + Monaco 标签页 + 历史 + 终端面板 + Diff | 完成度高；与聊天/任务上下文断开，文件树等组件过大 |
| `/git` | Git 工作台 | 看板 + 主视图 + 提交信息 + 状态栏 + 命令日志 + 底部终端面板；可跳 IDE | 完成度高；与 IDE/终端的终端实现各自独立，可统一 Dock |
| `/terminal` | 独立终端 | PtyPanel 全页 | 页面本身可用，但"终端"作为一级入口价值偏低，更适合常驻 Dock |
| `/checkpoints` | 检查点 | 全局列表与恢复 | 适合并入观测中心，并与会话/执行双向链接 |
| `/insights` | 洞察分析 | 指标 + 分析视图（页面内仅见单个条形可视化） | 分析能力有，但可视化表达弱，难以形成一眼洞察 |
| `/events` | 事件流 | 事件/诊断列表 + 运行时操作卡（多个按钮因无接口而禁用并用包裹 span 解释） | 信息可用；禁用操作占据主卡片位置，属于反面示例 |
| `/settings` | 设置 | 左侧分组 + 搜索 + `?tab=` 深链；外观/快捷键/远程/迁移/服务端执行与通知 | 基础成熟；缺行级深链、搜索跳转高亮、统一保存反馈与文案规范 |

### 3.3 布局与视觉体系

- **壳层**：`AppShell.svelte` 为 `h-dvh` 全屏应用壳；左侧主侧栏（展开与折叠两态，可拖拽宽度）、TopBar（48px 高，可合并进 PageHeader）、底部 StatusBar（24px，展示连接与版本信息）。
- **页面骨架**：`PageShell` 统一标题、meta、actions、tabs、toolbar 与内容边距；`PageHeader` 提供合并头部与 bar 密度；`PageState` 统一 loading（骨架屏 variants）/ error / empty，含重试。
- **分栏**：`SplitView` 以纯函数列宽预算决定 "分栏 / 抽屉覆盖 / 单栏"，被聊天页、执行页、TopBar 使用；画布与 Git 使用局部容器查询与 `ResizeHandle`。
- **令牌**：三层结构（原始值 → 语义 → 组件），提供浅色/深色、主题预设 default/paper/slate/warm/custom、强调色 orange/blue/violet/green、字号缩放（small/default/large）与密度缩放（compact/default/comfortable），首帧前在 `app.html` 内联恢复，避免主题闪烁。
- **层级与动效**：语义化 z 层级（overlay、tooltip、workbench 等），统一 overlay/panel 进入动画，已提供 `prefers-reduced-motion` 降级。

### 3.4 已经做得好的部分（必须保持）

1. **视觉一致性高**：通用原子覆盖广，页面基本都走 PageShell/PageState/DataTable/Segmented，浅色深色与四种预设都成立。
2. **聊天流式健壮性**：断线续传、SSE 解析、队列、草稿恢复、消息深链、Mention 回执、消息重发/编辑等细节丰富，并有大量共置单测。
3. **会话双视图**：线性 Transcript 与树形 TreeCanvas + 决策图，是差异化能力，不应在改造中弱化。
4. **画布能力密度高**：撤销重做、框选、分组折叠、隐藏成员、热力/决策/关键路径/失败叠加、Presence 光标、小地图、布局保存、快捷键说明、节点新增 Drawer、上下文菜单。
5. **执行分析能力强**：图回放、时间线、工具审计、错误分析、效率指标、变量/数组/检查点/层级/历史等，是同类开源产品中少见的深度。
6. **IDE 与 Git 工作台完整**：Monaco、文件树、搜索、大纲、历史、Diff、Git 看板、提交、命令日志、内嵌终端都已具备。
7. **命令面板成熟**：分组结果（导航、文件、IDE、执行、工作流、Agent 循环、搜索、设置、命令模式），带 idle/loading/ready/error 状态、防抖与取消、设置分区深链。
8. **工程护栏有效**：`lint:ui` 把令牌与原子选择变成可执行规则；测试共置；预览模式让前端可脱离后端开发。

### 3.5 关键问题清单（按影响排序）

| # | 问题 | 代码证据 | 用户影响 |
| --- | --- | --- | --- |
| 1 | **一级导航碎片化、上下文断链**：14 个入口分组平铺，会话/工作流/运行/知识/开发之间没有共享对象上下文；共享一个工作目录却要在 5 个页面间来回跳 | `lib/config/navigation.ts` 4 组 14 项；`/chat`、`/ide`、`/git`、`/terminal`、`/rag` 各自独立 PageShell | 用户需要记住"功能在哪一页"；排查一次失败运行要在会话、执行、洞察、IDE 间多次切换，丢失选择状态 |
| 2 | **会话右侧栏是"分析面板"而非"工作区"**：已有概览/图/迭代/变量/检查点/工具/时间线/分析/消息，但缺少从对话中直接查看文件改动、运行终端、任务清单、Git 变更、引文来源的行动入口 | `SessionInspector.svelte` 标签集合；`ChatInspectorPanel.svelte`；`/ide`、`/git` 不共享会话上下文 | 看到工具改了文件，要离开聊天去 IDE/Git 找，回来后滚动位置与上下文丢失 |
| 3 | **上下文用量与压缩入口不靠近输入区**：token 用量只在右侧检查器概览卡的运行摘要里；压缩后才有 CompactionNotice；Composer 没有水位与"立即压缩" | `SessionInspector.svelte` overview 中 usage 卡片；`CompactionNotice.svelte`；`ChatComposerBar.svelte` 无 usage 状态 | 用户不知道离上下文上限还有多远，只能被动等待压缩或溢出 |
| 4 | **推理块默认常开、无耗时、不自动收起**：`open = $state(true)`，流式仅让图标脉冲；长推理会挤占主回答空间 | `chat/ReasoningBlock.svelte` | 回答被大段推理推得很远，阅读节奏差 |
| 5 | **工具调用分组缺少"活"的状态与语义摘要**：ToolCallGroup 标题来自静态 `describeToolGroup`，展开/收起无实时步骤、无按类型计数、无当前步骤标题；单个工具卡状态表达不完整 | `domain/ToolCallGroup.svelte`、`ToolCallCard.svelte`；对比 `openhands/.../event-group.tsx`、`ai-elements/tool.tsx` | 长任务看起来像一串静默卡片，用户不知道 Agent 正在做什么、做到哪一步 |
| 6 | **队列能力偏弱**：仅上移/下移/编辑/移除；没有"立即发送/转为转向/清空"，停止运行时有排队内容也没有明确确认 | `chat/ComposerQueue.svelte`、`ComposerToolbar.svelte` | 运行中改主意成本高，误丢排队内容风险 |
| 7 | **会话列表组织能力有限**：有星标、最近、搜索、分支标识；没有文件夹、置顶排序、悬停预览、子会话/子代理嵌套；切换会话仍重建消息树 | `chat/ChatSessionList.svelte`、`ChatSessionRail.svelte`；旧方案中"温切换"未落地 | 会话多后难找；父子会话关系只能靠标题猜 |
| 8 | **工作流编辑/测试/发布割裂**：编辑、预览、图是互斥标签；测试需去 `/executions` 或发起新运行；校验只是按钮输出，未形成"发布就绪清单"逐项定位；版本面板是列表，没有画布级对比 | `routes/templates/[kind]/[id]/+page.svelte`、`TemplateEditPanel.svelte`、`DefinitionCapabilities.svelte`、`GraphExplorer.svelte` | 改一个节点要切换视图验证；发布前不知道还差什么；版本回滚不敢做 |
| 9 | **运行列表与详情浏览效率不高**：列表无保存视图/筛选胶囊/行密度/列可见性；SplitView 详情没有上下条 Peek 导航；详情十余个标签平铺在一个 Segmented，主任务（看失败、看慢节点）被淹没；时间线无瀑布视图 | `routes/executions/+page.svelte`、`SplitView.svelte`、`ExecutionInspector.svelte`、`config/execution-tabs.ts` | 排查多个失败运行要反复开关详情；难以一眼看出并行耗时分布 |
| 10 | **洞察/仪表盘表达力弱**：Insights 以报表/分析为主，图形只有简单条形；Dashboard 是静态指标；无时间范围联动、Widget、下钻 | `routes/insights/+page.svelte`、`routes/dashboard/+page.svelte` | 无法回答"最近成功率是否下降、哪个节点/工具导致" |
| 11 | **知识库是接口调试页而非知识工作台**：集合/命名空间/来源类型/转换器/选项都是原始输入框；无集合卡片、上传向导、摄取进度、文档与分块浏览、召回测试的阈值/重排/保存测试用例 | `routes/rag/+page.svelte`；对比 `dify/web/app/components/datasets/create/`、`hit-testing/` | 非工程用户无法使用；工程用户做一次召回评估要手填多个参数并读原始 JSON |
| 12 | **事件页把不可用能力做成禁用按钮摆在前台**：Storage/System 诊断、Metrics 快照、清理过期四个按钮因无后端接口而禁用，靠外层 span title 解释 | `routes/events/+page.svelte` | 传递"产品不完整"的观感；占用了本该展示事件时间线的注意力 |
| 13 | **浮层与响应式细节靠自研补齐**：`trapFocus` 已处理 Tab 循环与焦点归还，但 Dialog/Sheet 条件渲染、无滚动锁定、无嵌套浮层栈、无手势关闭、背景未 inert；`app.html` viewport 未含 `viewport-fit=cover` / `interactive-widget`；无 375px 视口回归基线 | `ui/focus-trap.ts`、`Dialog.svelte`、`Sheet.svelte`、`src/app.html` | 嵌套弹窗/抽屉时 Escape 可能同时关闭多层、移动端滚动穿透、虚拟键盘遮挡 Composer 的风险 |
| 14 | **禁用态解释模式脆弱**：按钮基类 `disabled:pointer-events-none`，禁用按钮无法触发自身 tooltip，只能在调用处包 span | `ui/components/variants.ts`、`routes/events/+page.svelte` | 解释不一致，容易漏写；建议 Button 支持 `title`/tooltip 包裹或统一 DisabledHint 组件 |
| 15 | **超大组件带来修改风险**：聊天控制器、执行检查器、画布、Git/IDE store 均 1,000–1,800 行；直接叠加新功能会让回归面失控 | 3.1 文件规模表 | 改造前需先做针对性拆分与测试护栏 |

> 与既有方案的关系：`docs/analysis/wf-agent前端UI-UX改进方案.md` 以 PI-Desktop 为唯一参照，聚焦聊天细节（分栏预算、Composer Dock 高度、温切换、单行工具摘要等），其中多项已落地。本方案不重复其已完成项，也不否定其未完成项；本文以 7 个新参考项目为证据，重点解决信息架构、工作区整合、Studio、观测、知识库与设计系统底座，二者互补。

---

## 4. 目标蓝图

### 4.1 五条设计原则

1. **上下文不切页**：与当前对象（会话、工作流、运行、文档）相关的操作尽量在同屏抽屉/标签内完成；跨页跳转必须携带对象与返回路径。
2. **列表 → 预览 → 全页 三级导航**：列表用于扫读与筛选，预览用于快速比较且不丢列表状态，全页用于深度编辑/分析。不要把所有深度能力都塞进列表行，也不要把简单查看都做成整页跳转。
3. **对话是入口，画布是工作台，观测是闭环**：聊天负责表达意图；Studio 负责可视化与测试；运行/观测把结果、失败、成本回流到会话与模板。
4. **行动优先于诊断**：每个错误/提示都给出下一步（"Add: / Fix:" 或主按钮）；每个诊断视图都与"打开对象 / 重跑 / 定位节点 / 修复"相邻。
5. **克制的专业感**：延续现有中性表面 + 单一强调色 + 语义状态色的体系；状态同时用图标、文字、颜色三重编码；密度交给用户偏好，不靠大留白装高级。

### 4.2 信息架构：从 14 个入口到 6 个中心

| 新一级入口 | 吸收的旧入口 | 页内二级标签/形态 | 说明 |
| --- | --- | --- | --- |
| **首页**（`/home`） | `/start` + `/dashboard` + 入门清单 | 继续上次 / 快捷开始 / 运行概览 / 待处理 / 系统状态 | 根路径重定向到此；首次使用仍展示版本化入门清单，但不再是唯一内容 |
| **会话**（`/chat`） | `/chat` | 会话侧栏 + 对话 + 上下文抽屉（可扩展） | 保留现有线性/树形双视图与执行类型选择 |
| **工作流**（`/workflows`） | `/templates`、`/templates/[kind]/[id]`、`/triggers` | 顶部标签：模板库 / 我的工作流 / 触发器；详情即 Studio | 旧模板深链 308 重定向并保留参数 |
| **知识**（`/knowledge`） | `/rag` | 集合列表 → 集合详情（文档 / 分块 / 召回测试 / 设置） | 旧 `/rag` 重定向到默认集合或集合列表 |
| **观测**（`/observe`） | `/executions`、`/executions/[id]`、`/insights`、`/events`、`/checkpoints`、`/dashboard` | 顶部标签：运行记录 / 仪表盘 / 洞察 / 事件 / 检查点；详情 `/observe/runs/[id]` | 运行是观测中心的主对象；仪表盘与洞察共享时间范围与筛选上下文 |
| **开发**（`/develop`） | `/ide`、`/git`、`/terminal` | 顶部标签：编辑器 / Git / 终端；共享工作区头部与底部终端 Dock | 旧路径重定向；全局命令面板仍可直接进入任一视图 |
| 页脚：**资源** | `/resources` | 能力中心：模型 / 提供商 / 工具 / 技能 / 脚本 / 探测台 | 保持一级可达，但归入"能力与配置"，不参与日常主流程 |
| 页脚：**设置** | `/settings` | 保持分组；行级锚点深链 | 见 5.6 |

**为什么是 6 个而不是 4 个**：保留"开发/资源/设置"作为独立可达区域，避免强行隐藏高频能力造成用户找不到；但把日常主流程收敛为"首页 → 会话 → 工作流 → 知识 → 观测"的闭环，开发作为与代码工作区绑定的横向能力。

**关键路由与状态约定**

- 中心与页内标签路径化：`/observe/runs`、`/observe/dashboard`、`/workflows/library`、`/workflows/triggers`、`/knowledge/:collectionId/documents`。
- 可返回的临时层用查询参数而非路由段：`?panel=files`（抽屉标签）、`?peek=<id>`（列表预览）、`?tab=analyze`（详情页签）、`?view=failed`（保存视图）、`?mode=test`（Studio 模式）。刷新、分享、返回键都能复原。
- 旧路由保留 308 重定向或路由别名，至少覆盖收藏与文档引用；重定向前保留查询参数。
- 命令面板的分组改为按中心聚合，并新增对象级动作：打开面板标签、切换 Build/Test、压缩上下文、运行工作流等；`?` 显示当前页面快捷键表。

### 4.3 目标布局示意

**当前（页面各自为政）**

```text
┌ 主侧栏：4 组 14 项 ─┬ TopBar ────────────────────────────────┐
│ 运行                │ PageShell（每个 URL 一套独立结构）        │
│  会话/执行/触发器/仪表盘 │  chat: 会话栏 | 对话 | 分析检查器          │
│ 构建                │  templates: 预览 | 画布 | 编辑（互斥）     │
│  模板/知识库/资源     │  executions: 列表 | 详情 | 详情标签        │
│ 开发                │  ide / git / terminal：三套独立全页        │
│  编辑器/Git/终端      │  rag：原始参数表单                        │
│ 观测                │                                           │
│  检查点/洞察/事件     │                                           │
├─────────────────────┴ StatusBar ──────────────────────────────┤
└ 页脚：设置                                                     ┘
```

**目标（中心 + 页内标签 + 上下文抽屉）**

```text
┌ 主侧栏（可折叠，宽度可拖）─┬ TopBar：工作区 / 中心 / 对象 / 视图 ─┬ 右侧上下文抽屉（可切换、可全页）─┐
│ [工作区切换：目录/主机]      │                                      │ 标签：概览 | 文件改动 | 终端 | 任务 │
│ 首页                        │  主内容区（列表 / 画布 / 对话 / 编辑器）│       用量 | 分析（更多）           │
│ 会话                        │                                      │ ─────────────────────────────── │
│ 工作流                      │                                      │ 当前对象内容（非模态 / 可 Peek）     │
│ 知识                        │                                      │ [展开为全页] [上一条/下一条 J/K]    │
│ 观测                        │                                      │                                   │
│ 开发                        │                                      │                                   │
│ ────────────                │                                      │                                   │
│ 资源   设置                  │                                      │                                   │
├─────────────────────────────┴──────────────────────────────────────┴───────────────────────────────────┤
└ StatusBar：连接 · 版本 · 后台任务 · 上下文提示 ───────────────────────────────────────────────────────┘
```

**会话工作台（Chat）目标**

```text
┌ 会话侧栏(可收起) ──┬ 对话主区 ────────────────────────┬ 上下文抽屉（?panel=）──────┐
│ 新建会话            │ 标题：会话名 · 模型/代理/工作流      │ 概览（含使用用量）           │
│ 搜索                │ 消息流：推理块 / 工具组 / 计划卡 / 回答 │ 文件改动（来自工具与 Git）    │
│ 置顶                │ 后台工作汇总条                      │ 终端（多进程 Dock）          │
│ 文件夹 ▸ 子会话      │ ───────────────────────────────── │ 任务 / 待办                 │
│ 最近/星标/全部       │ Composer                           │ 时间线 / 工具 / 变量 / 图 ...  │
│                    │  ↑ 队列    ↑ 上下文水位 · Build/Test  │ （现有分析标签归入"更多分析"）  │
└────────────────────┴──────────────────────────────────┴────────────────────────────┘
```

**工作流 Studio 目标**

```text
┌ 工作流标题 · 草稿/已发布 · 未保存点 ─┬ [校验 2] [保存] [发布 ▾] [版本历史] ┐
├──────────────────────────────────────┴─────────────────────────────────────┤
│ 画布（可折叠/分组/缩略图/撤销重做）          │ 上下文抽屉：                     │
│                                           │  节点配置                        │
│                                           │  调试与预览（Build / Test）       │
│                                           │  运行数据（Schema/Table/JSON…）   │
│                                           │  检查清单（Add/Fix，点击定位）     │
│                                           │  历史版本 / 对比                 │
└───────────────────────────────────────────┴─────────────────────────────────┘
```

### 4.4 上下文抽屉（ContextDrawer）统一契约

将现有 `SplitView` 的"右侧详情"能力升级为全站共用的 ContextDrawer，替代各页面自建 aside / Sheet。

| 维度 | 桌面宽屏（≥1280） | 中屏（768–1279） | 手机（<768） |
| --- | --- | --- | --- |
| 形态 | 停靠右侧、非模态，主区保持可交互 | 右侧覆盖 Sheet（模态），宽度约 40vw 且不小于 24rem | 底部抽屉，约 88dvh，带拖拽手柄 |
| 关闭 | Esc、关闭按钮、点击空白（可配置） | Esc、关闭按钮、点遮罩 | 下滑、点遮罩、关闭按钮 |
| 切换对象 | 列表中点击另一行直接切换，不关闭抽屉；保留表格滚动与展开状态 | 同左；支持上一条/下一条与 J/K | 上一条/下一条按钮 |
| 全页 | "展开为全页"跳到规范路由；全页可返回 Peek | 同左 | 直接进入全页 |
| URL | `?peek=<id>&panel=<tab>`；`panel` 变化不丢失对象 | 同左 | 同左 |
| 记忆 | 抽屉宽度、最后标签按"表面 + 工作区"记忆；标签懒挂载，已访问的保持存活；切换会话按 LRU 保留最近若干会话视图 | 同左 | 不记忆宽度 |
| 无障碍 | 非模态区域不加 `aria-modal`；可聚焦且不抢主区焦点；表格与抽屉之间焦点顺序自然 | 模态焦点陷阱、归还焦点 | 同中屏；背景 inert |

**抽屉标签的排序原则**：先行动/产物（文件改动、终端、任务、配置），后分析（工具、时间线、图、变量、历史）。现有 `/executions/[id]` 与 `SessionInspector` 的深度标签不删除，收进"更多分析"下拉或标签溢出菜单，保留全部能力但降低首屏认知负担。

### 4.5 响应式断点与密度

| 断点 | 主侧栏 | 主内容 | 抽屉/辅助区 | 备注 |
| --- | --- | --- | --- | --- |
| ≥1440 | 展开，可拖宽度并记忆 | 可三栏（如 Studio：画布 + 抽屉；Chat：会话栏 + 对话 + 抽屉） | 停靠 | 读取 `column budgets`，保证主区最小宽度 |
| 1024–1439 | 展开或图标轨 | 主区优先，抽屉可停靠但主区低于最小宽度时自动转覆盖 | 停靠/覆盖自适应 | 复用并扩展现有 `columns-budget.ts` 纯函数与测试 |
| 768–1023 | 图标轨 | 单主区 + 抽屉覆盖 | 右侧 Sheet | 页内二级标签可横向滚动并带渐隐提示 |
| <768 | 抽屉式导航（Svelte Sheet） | 单列 | 底部抽屉 | 触控目标 ≥44px；Composer 使用 `dvh` 与虚拟键盘适配 |

- `app.html` 的 viewport 建议补 `viewport-fit=cover, interactive-widget=resizes-content`，并在壳层加 `env(safe-area-inset-*)` 内边距。
- 密度：保留全局紧凑/默认/舒适；新增**局部密度**：数据表行高（紧凑 32 / 默认 40 / 舒适 48，参考 Langfuse 行高切换）；会话阅读宽度（标准约 48rem / 宽屏铺满并启用避头尾与代码横向滚动，参考 Open WebUI 宽屏切换）。局部密度不改变全局字号与间距缩放。

---

## 5. 分领域改造设计

### 5.1 会话与 Agent 交互（`/chat`）

#### 5.1.1 消息轨迹：让长任务"可读"

| 模块 | 现状 | 目标设计 | 借鉴依据 |
| --- | --- | --- | --- |
| 推理块 | 默认展开、流式仅脉冲、无耗时 | 流式开始自动展开；结束后默认收起为一行"已思考 N 秒"，右侧保留复制/展开；用户手动展开或收起后本会话内尊重用户选择；耗时由推理起止事件计算，缺失时不显示伪数字 | AI Elements `reasoning.tsx`（`defaultOpen ?? isStreaming`、`duration`） |
| 单个工具卡 | 名称/状态/参数/结果的基础卡片 | 统一六态：等待输入、运行中、已完成、出错、等待审批、已响应/已拒绝；头部一行摘要=动作动词 + 目标（文件/命令/URL）+ 状态图标 + 耗时，状态同时用图标、文字、语义色；展开后参数与结果分标签，结果提供"复制/展开/在 IDE 打开/定位到运行图" | AI Elements `tool.tsx` 状态表与审批区 |
| 工具组 | 静态标题 + 展开成员列表 | 连续同类工具自动分组；**运行中**：标题显示当前步骤（"正在运行 1 条命令、读取 2 个文件"）并带旋转指示；**结束后**：按类型首次出现顺序计数（"运行了 3 条命令、读取 1 个文件"）；单成员展开直接显示详情，多成员保留各自折叠；展开状态由消息列表持有，虚拟化重挂后不丢 | OpenHands `event-group.tsx`、`event-group-summary.ts`、`scroll-anchoring.ts` |
| 计划/任务卡 | 无独立任务卡（检查器中有迭代/工具） | 当 Agent 产生计划或待办时，在消息流中显示可折叠任务卡：步骤状态（待办/进行中/已完成/失败），运行中显示"第 2/5 步"，结束后自动收起为"N 项完成"；与抽屉"任务"标签同源 | AI Elements `task.tsx`、`plan.tsx`；OpenHands `task-tracking/` |
| 来源与引用 | 代码块/图片已有；知识检索与网页来源未形成统一来源块 | 回答尾部显示可折叠"来源（N）"；正文引用为上标序号或内联 chip，悬停显示标题/域名/片段，点击在抽屉 `panel=source` 打开原文与命中分数；来源与执行图的检索节点互相定位 | AI Elements `sources.tsx`、`inline-citation.tsx`；Open WebUI `TabKind.source` |
| 检查点与分支 | 检查点能力存在但偏检查器 | 在流中需要恢复的位置显示内联 Checkpoint 行（可恢复、可从此分支、查看差异摘要）；与 `/observe/checkpoints` 双向链接 | AI Elements `checkpoint.tsx`；OpenHands 会话检查点 |

**验收要点**：长任务折叠后首屏只看到摘要行；展开/收起不触发整段重渲染或滚动跳动；每个工具状态对屏幕阅读器可读（状态文本进入可访问名称）。

#### 5.1.2 Composer：上下文水位、Build/Test 与队列

**A. 上下文水位（Context Meter）**

- 位置：Composer 工具栏右侧、发送按钮附近的一个紧凑状态按钮（显示环形/条形水位 + 百分比），点击弹出明细面板。不在输入框上方常驻大卡片。
- 内容：已用/上限、剩余百分比（上限未知时只显示原始 token，不显示误导性的"x/0"）；分类明细建议按"系统与工具定义 / 会话历史 / 文件与附件 / 摘要"拆解；成本估算可选。
- 阈值：>70% 进入 warning，>90% 进入 danger（参考 OpenHands `context-meter.tsx` 的常量）；颜色只做提示，文字说明"建议压缩"或"即将达到上限"。
- 动作：面板内主操作"立即压缩上下文"（已有压缩接口时直接调用；需确认后端是否暴露手动压缩端点），次操作"查看压缩说明"跳到最近 CompactionNotice；压缩后在时间线保留 CompactionNotice（现有能力），并在按钮上显示"已压缩"瞬时反馈。
- 与后台状态一致：无活动会话或上下文信息未返回时显示不可用态，不显示假数据；达到 danger 时发送按钮旁出现明确提示，但不阻塞发送。

**B. Composer 模式与选择器**

- 当目标为工作流/Agent 执行时，在输入区上方提供 **Build / Test** 分段切换（n8n 设计语言）：Build 对话用于生成/修改定义并刷新右侧工作区；Test 对话进入测试，右侧切到"调试与预览"并展示历史测试运行（时长、token、状态）。非工作流执行类型不显示该切换。
- 模型/代理/工作流选择器保持现有；把"当前工作流版本（草稿/已发布）"作为只读上下文徽标展示，避免在错误版本上测试。
- 全屏编辑、拖拽调高、附件/图片粘贴、Mention 保持；全屏时右侧抽屉让位或隐藏，Esc 退出。

**C. 队列与停止语义**

| 能力 | 目标行为 | 借鉴依据 |
| --- | --- | --- |
| 队列呈现 | 队列区可折叠为分组"待发送（N）"；条目显示序号、摘要、附件数/图片数、状态指示（待发送/已转为转向/发送中）；超过 3 条时默认折叠 | AI Elements `queue.tsx`（QueueSection/QueueItemIndicator） |
| 条目动作 | 保留上移/下移/编辑/移除；新增"立即发送"（运行中则按后端能力转为转向消息或提示不可用）与"清空队列" | Open WebUI 队列与 n8n 设计语言的停止语义 |
| 停止运行 | 主按钮"停止"；若队列非空，弹出确认：明确说明"队列中还有 N 条消息，停止后将被丢弃/保留为草稿"并给出两个明确选项（参考 n8n 的语义：停止会丢弃后续排队输入，因此必须确认） | n8n `agents-design-language.md` |
| 转向（Steering） | 若当前执行类型支持转向（执行详情已有 steering/followup 模式枚举），队列条目出现"转为转向"操作，发送后队列条目标记"已转为转向"并保留到下一轮；不支持时不显示该操作 | work 现有模式字段 + AI Elements 队列状态 |

#### 5.1.3 人类在环（HITL）：问卷、确认与决定卡

- **多步问卷**：将 `InteractionPrompt` 与 `WorkflowInputForm` 中的复杂表单统一到共享 `InteractionQuestionnaire`：支持步骤进度（第 k/n 步）、上一题/下一题/跳过/提交、单选卡片与自由输入、每题说明与错误文本、提交中/失败重试。视觉继续使用 wf-agent 的 Input/Textarea/Button，只借结构与状态（shadcn-svelte `questionnaire/`）。
- **审批确认**：工具审批/危险操作确认使用统一三态卡片：等待审批（warning 色调 + 明确将执行的动作与影响范围）、已批准、已拒绝；按钮文案是动作而非"确定/取消"（如"允许执行此命令"/"拒绝"）。参考 AI Elements `confirmation.tsx` 的 requested/accepted/rejected 状态配色。
- **回答后收敛**：用户提交后，卡片转为只读回执：显示所选答案、提交时间、发起者，保留"修改/重新回答"若后端允许；若回答已进入对话，不再重复渲染一条独立用户消息（参考 OpenHands `decision-card.tsx` 的 closure 结构）。
- **工作流人工输入节点**：执行详情与 Studio 调试中对 human-input 步骤用同款表单组件渲染，支持"待我处理"筛选；这是 Dify `human-input-form-list.tsx` 的产品化方向。

#### 5.1.4 会话侧栏：文件夹、置顶、子会话与温切换

| 能力 | 目标设计 | 借鉴依据 |
| --- | --- | --- |
| 分区 | 顶部：新建 + 搜索；其下：置顶（可拖拽排序）、文件夹树、最近、星标、全部；移动端进入底部 Sheet 或全屏抽屉 | Open WebUI Sidebar（pinned / folders / chats 分区） |
| 文件夹 | 新建/重命名/移动会话/删除（删除只解除归类不删会话，需明确文案）；文件夹可折叠并记忆状态；会话右键菜单支持"移到文件夹/置顶/重命名/删除" | Open WebUI `Sidebar/Folders.svelte`、OpenHands conversation-panel folders |
| 条目信息 | 标题、最近时间（相对+悬停绝对）、状态点（运行中/待处理/失败）、执行类型徽标、分支标识、未读/星标；悬停 300ms 显示预览卡（最近一条消息摘要 + 时间 + 运行状态） | OpenHands `conversation-panel/conversation-card/*` |
| 子会话 | 子代理/恢复分支作为父会话的缩进子项或分组，可展开；在对话中点击子代理卡片可跳到对应子会话 | Open WebUI `parentChatId`；OpenHands `conversation-sub-conversation-group.tsx` |
| 温切换 | 切换会话保留最近 N 个会话的滚动位置、展开状态与未发送草稿；LRU 上限可配（内存约束），超出后释放最旧视图；标星/置顶可优先保留 | Open WebUI `chatViewStates` + LRU；既有方案遗留项 |
| 空状态 | 无会话时给出 3 个可一键开始的示例（按当前可用模型/工作流生成），而非空白 | Open WebUI ChatPlaceholder；wf-agent StarterRow 可复用 |

#### 5.1.5 后台工作、终端 Dock 与上下文抽屉

**后台工作汇总条（BackgroundWork）**

- 位置：对话流末端的下一个内容块之前或 Composer 上方；仅在存在运行中的子代理、命令、定时器时出现；可折叠。
- 内容：分段汇总，例如"2 个子代理运行中 · 1 条命令 · 定时 04:32"；点击某段打开对应抽屉标签（任务/终端）；运行结束变为一行可展开结果。
- 展开后：每个后台项一行（名称、动作、耗时、状态、折叠结果）；子代理结果行显示摘要与"查看完整对话"，长结果默认折叠前若干行。参考 Open WebUI `BackgroundWork.svelte`、`ProcessResultRow.svelte`、`SubagentResultRow.svelte`。

**终端 Dock（TerminalDock）**

- 抽离现有 `PtyPanel` 为可停靠视图：支持多进程标签（按工作目录/命令命名）、运行中数量角标、折叠为底部细条（显示最后一行输出与状态）、展开高度可拖并记忆、关闭确认（运行中的进程）。
- 出现位置：会话抽屉"终端"标签、开发中心编辑器内、Git 视图底部、全局命令面板"打开终端"。同一工作区共享 PTY 会话列表，不重复创建。
- 参考 Open WebUI `TerminalDock.svelte` 的多机器/多进程头与折叠逻辑。

**会话上下文抽屉标签（升级 `SessionInspector`）**

| 顺序 | 标签 | 内容 | 数据来源 |
| --- | --- | --- | --- |
| 1 | 概览 | 会话信息、当前执行类型与版本、运行阶段、最近一次用量摘要、快捷动作（打开工作流/复制 ID/导出会话） | 现有 SessionInspector overview |
| 2 | 文件改动 | 本次会话工具产生的改动文件列表 + 增删行数 + 点击打开 Diff（复用现有 DiffView / IDE）；支持"在 IDE 中打开全部" | 现有工具调用结果、Git 状态/检查点相关服务 |
| 3 | 终端 | 共享 TerminalDock，默认挂载会话工作目录 | 现有 PTY store |
| 4 | 任务 | 计划/待办步骤、子代理与后台命令状态、待处理人工输入 | 流事件投影 + streaming store |
| 5 | 检查点 | 会话检查点时间线，支持恢复/对比/从此分支 | 现有 checkpoints 服务 |
| 6 | 更多分析 ▾ | 现有 图、迭代、变量、工具、时间线、分析、消息 标签完整保留 | 现有 SessionInspector |

- 标签顺序表达"先看产物与行动，再看分析"；用户上次停留的标签被记忆，但新会话默认"概览"。
- 抽屉头部显示对象标题 + 状态 + 关闭/展开全页；`?panel=` 同步；移动端切换标签使用可横向滚动的下划线标签。

### 5.2 工作流构建台（Studio，`/workflows`）

#### 5.2.1 结构：三栏、模式与头部

- **列表页 `/workflows`**：顶部标签"模板库 / 我的工作流 / 触发器"；模板库保留搜索、类型筛选、标签，并增加使用场景（客服、数据处理、研发辅助、内容生成等）与"最近使用"；卡片补充版本、更新时间、来源（内置/导入/自建）、节点数、最近运行状态；卡片主操作"使用模板"（创建副本并进入 Studio），次操作"预览"（右侧抽屉显示只读画布 + 说明，不离开列表）。
- **Studio 顶部**：标题（可内联重命名）+ 草稿/已发布状态 + 未保存指示 + 最近保存时间；右侧依次：就绪检查徽标（如有问题显示数量）、保存（含快捷键提示）、发布（或发布更新，含下拉"下架"）、版本历史、更多菜单。发布按钮在存在阻断级错误时不禁用点击，而是打开检查清单并标出阻断项；无阻断但存在警告时正常发布并在确认中列出警告（与 Dify/n8n 行为一致）。
- **画布主区**：保留现有 GraphExplorer 全部能力；右侧抽屉默认展开且标签可切换；宽度可拖并记忆；画布低于最小宽度时抽屉自动转覆盖，不挤压画布。
- **Build / Test 模式**：Studio 头部右侧或抽屉内提供模式切换；选中 Test 时右侧抽屉切到"调试与预览"，显示输入表单、运行按钮、历史测试运行（最近 N 条，含耗时、token、成本、状态与"查看完整运行"）；当从会话以"工作流"为目标进入时，可按 n8n 的 65/35 布局把对话区与画布并排（画布最小宽度 480px，比例可拖、可折叠为单栏），窄屏改为顶部切换。
- 参考：n8n `agents-design-language.md`（65/35、Build/Test、停止语义）、Dify `workflow/header/index.tsx`、`panel/debug-and-preview/`。

#### 5.2.2 运行数据查看器（RunDataViewer）

抽成共享组件，同时服务 Studio 节点测试与 `/observe/runs/[id]` 详情，避免两套 JSON 查看体验。

| 展示模式 | 内容与交互 | 借鉴依据 |
| --- | --- | --- |
| Schema | 字段树：字段名、类型、必填/可选、来源；展开/折叠；长文本预览；复制路径 | n8n `RunDataDisplayModeSelect.vue` 的 Schema 模式 |
| Table | 记录表格：列宽可拖、行数/分页、单元格展开、复制行；适合数组型节点输出 | n8n Table 模式 |
| JSON | 树形与原始文本切换、折叠层级、字符内搜索、复制全部、下载；大对象虚拟化 | Langfuse `AdvancedJsonViewer`；n8n JSON |
| Rendered | Markdown/HTML/AI 输出按渲染结果展示，可切回原始；错误信息友好化 | n8n Rendered/AI 模式；Langfuse IOPreview |
| Binary | 图片/音频/文件预览与下载，其他类型显示元信息 | n8n Binary |
| 错误 | 结构化错误：消息、节点、堆栈/详情（可复制、可折叠）、原始响应 | n8n 错误视图 |

附加约定：

- **输入/输出并排**：宽屏两列，窄屏上下切换；每侧独立滚动、独立搜索。
- **运行选择器**：节点可有多条运行记录时显示下拉与前后导航（第 2/5 次运行），标注时间、状态、耗时；切换不丢失当前展示模式。
- **Pin 与编辑**：输出侧提供"固定数据"（Pin）开关，把当前输出作为下游节点的固定输入；已 Pin 的节点在画布上有明显角标并可一键取消。提供"编辑输出"进入可编辑 JSON/文本，保存后仅影响测试 mock，不污染真实运行记录。需要工作流引擎与存储支持；列为后端依赖。
- **搜索与提示**：输出内搜索高亮匹配数；空输出、被截断输出（显示截断原因与原始大小）、二进制大文件分别有提示；运行信息条显示耗时、开始时间、token（prompt/completion/total）与成本（数据存在时）。
- **从异常到修复**：错误视图中提供"重跑此节点""查看上游输入""在检查清单中查看"。

#### 5.2.3 发布就绪检查清单（Readiness Checklist）

- **数据来源**：图校验问题（已有 validate）、必需输入未连接、凭据/认证缺失、测试连接失败（Dify `test-connections`）、节点配置不完整、深度/规模等性能警告、未保存/未发布变更。
- **呈现**：Studio 头部徽标（错误数红色 / 警告数黄色 / 已就绪绿色）；点击打开抽屉"检查清单"或下拉；按严重级别分组，每条包含"Add: 缺少 X"或"Fix: 节点 Y 的输入未连接"式动作句、所属节点、一键"定位"（选中节点、画布居中并高亮脉冲，参考 Dify ScrollToSelectedNode）；阻断项与建议项分开。
- **发布流程**：点击发布 → 无阻断时弹出确认（列出警告与将影响的触发器/版本说明）→ 成功后状态更新、记录版本；有阻断时打开清单并聚焦第一项。清单实时更新，修复一项即消失并给轻量反馈。
- **文案**：统一使用"添加/修复"动作句，禁用不解释的红点；参考 n8n 的 "Add:/Fix:" 与 Dify checklist。

#### 5.2.4 版本历史与对比

- **历史列表**：右侧抽屉"版本历史"（或在主区打开宽版）：按时间倒序列出保存/发布事件，区分"当前草稿""已发布""历史版本"；每项显示版本名/备注、作者、时间、状态、关联运行数（如有）；操作：查看、恢复到此版本（确认并说明当前未保存改动将如何处理）、命名版本、复制版本 ID。
- **版本对比**：选择任一历史版本与当前/另一版本对比 → 只读对比视图：左右同步缩放的画布（新增/删除/修改节点与连线着色）+ 侧边差异列表（仅显示变化的节点，点击定位）+ 节点级差异（参数、输入映射、连接的增删改）；顶部提供"切换基准版本"下拉与退出对比。参考 n8n `workflowDiff/SyncedWorkflowCanvas.vue`、`WorkflowDiffAside.vue`、`NodeDiff.vue`；Dify `version-history-panel`。
- **与运行联动**：执行详情展示本次运行所用的工作流版本，并可跳转到该版本对比/查看。

#### 5.2.5 画布交互补强

| 交互 | 目标设计 | 借鉴依据 |
| --- | --- | --- |
| 添加节点 | 保留双击空白打开 AddNodeDrawer；新增：从节点连接点拖出连线到空白处松开，打开按连接类型过滤的节点选择器（搜索优先、键盘上下选择）；从节点面板拖入画布仍可用 | Dify `block-selector/`、`operator/add-block.tsx`；n8n 连线交互 |
| 全局跳转 | 画布聚焦时 `Ctrl/Cmd+K`（或 `/`）打开"跳转到任意节点/变量/分组"的 Studio 内搜索，回车居中并选中；与全局命令面板共享命中源但上下文限定当前工作流 | Dify `goto-anything-search.ts`；n8n 快捷搜索 |
| 定位与聚焦 | 检查清单、搜索结果、版本差异列表、执行详情"在图中查看"都调用同一"定位节点"动作：居中 + 选中 + 短暂脉冲；提供"回到选中节点"浮动按钮 | Dify `scroll-to-selected-node-button.tsx` |
| 节点评论 | 节点右上角评论气泡显示数量；打开右侧线程列表（按节点分组），支持 @ 提及、解决/重开；与现有 Presence 协作并置；无后端期间以本地只读占位不伪装可用 | Dify `panel/comments-panel/`、`comment-manager.tsx` |
| 多选操作 | 框选后出现浮动工具栏（对齐、成组、折叠、删除、复制）；保留现有右键菜单与快捷键 | 现有能力补齐；n8n/Dify 画布惯例 |
| 小地图与缩放 | 已有；补充"适合内容/适合选中/100%"菜单与缩放比例显示 | n8n 画布控件 |
| 保存状态 | 顶栏显示"已保存 / 未保存 / 保存中 / 保存失败（重试）"；离开未保存提示保留 | 现有 `UnsavedChangesDialog` 延续 |

#### 5.2.6 模板库与触发器

- **模板库**：除 5.2.1 所述卡片信息外，增加"空白新建 / 从模板创建 / 从会话生成草稿"入口（如有对应能力）；导入向导保留并显示校验结果（错误行号、可修复提示）；模板预览抽屉显示说明、输入输出、所需能力（模型/工具/凭据）与最近版本。
- **我的工作流**：表格/卡片混合视图（视图切换记忆），列：名称、类型、状态、最近修改、最近运行、状态徽标；支持搜索、标签、状态筛选、排序；点击进入 Studio，行内快捷"运行/复制/删除"。
- **触发器**：作为 `/workflows/triggers`；保留现有类型标签与筛选表格；每条显示调度/事件源、启用开关、上次触发与结果、下次触发时间；展开/抽屉显示最近触发历史（链接到过滤后的运行记录）与"发送测试事件"（如后端支持）；创建触发器采用分步表单（类型 → 连接/参数 → 测试 → 启用），与知识摄取向导共享 Stepper 组件。

### 5.3 执行与观测（`/observe`）

#### 5.3.1 运行记录列表（`/observe/runs`）

| 能力 | 目标设计 | 借鉴依据 |
| --- | --- | --- |
| 筛选与视图 | 顶部保留搜索；筛选入口带已激活数量徽标，展开为筛选面板/胶囊；保存视图（个人 + 可分享，如后端支持）：如"今天失败""长耗时""我触发的""含工具错误"；视图切换写入 `?view=` | n8n `ExecutionsFilter.vue`；Langfuse `table-view-presets`、`FilterToggleButton` |
| 已激活筛选 | 列表上方显示可移除的筛选 chip 与"清除全部"；与 URL 同步，刷新/分享可复现 | Langfuse 筛选展示 |
| 列与密度 | 列可见性菜单、行高切换（紧凑/默认/舒适）、首列固定；默认列：状态、名称/工作流、触发来源、开始时间、耗时、token/成本、版本；窄屏自动隐藏次要列 | Langfuse `components/table/` |
| 批量操作 | 选中行后出现批量栏：取消（运行中）、重跑、加入对比（如已支持）、导出；显示选中数量与清除 | Langfuse 多选 + n8n 执行批量 |
| 预览（Peek） | 点击行在右侧 Peek（桌面非模态，`?peek=`）；上下条导航（按钮 + J/K）；预览含状态头部、关键指标、错误摘要、前若干步骤/节点耗时、快捷动作（全页、重跑、在图上看）；"展开为全页"到 `/observe/runs/[id]` | Langfuse `SessionTracePeek`、`table/peek/README.md` |
| 实时性 | 运行中的行有状态动效与自动刷新（遵守"自动刷新可暂停"），Peek 打开时局部更新不整表闪烁 | 现有轮询/订阅机制评估 |
| 指标条 | 现有 MetricGrid 保留在顶部，可折叠；数值随当前筛选/时间范围变化，点击卡片等价于应用对应筛选 | Langfuse 指标条与筛选联动 |

#### 5.3.2 运行详情（`/observe/runs/[id]`）

**头部**：面包屑"观测 / 运行记录 / 名称"；标题=工作流/会话名 + 状态徽标；meta：开始时间、耗时、触发来源、版本、父/子运行与重跑关系（现有重跑链保留）、token/成本；操作：重跑、取消、复制 ID、在图上看、关联会话/模板、前后条切换。

**标签重排**（保留全部现有能力，只做分组与主次）：

| 层级 | 标签 | 内容 |
| --- | --- | --- |
| 主标签 | 概览 | 状态、关键指标、输入输出摘要、错误摘要、时间线瀑布、最近事件、快捷跳转 |
| 主标签 | 轨迹 / Trace | 现有 trace（span 树/步骤），与瀑布联动：悬停/点击步骤高亮对应时间条与图节点 |
| 主标签 | 图 | 现有图回放（0.5–4×）、失败/关键/决策/慢节点筛选、迷你图、节点检查器（节点配置 + 运行数据用 RunDataViewer 呈现） |
| 主标签 | 日志 | 运行日志与工具审计（可合并现有 tools 与 timeline 文本）；按级别/节点/工具筛选与搜索 |
| 主标签 | 分析 | 现有错误分析、效率、慢节点、关键路径、决策点 |
| "更多" ▾ | 消息、数组、变量、检查点、层级、历史 | 现有深度标签原样保留，URL `?tab=` 可直达 |

- **时间线瀑布**：在概览与轨迹中嵌入带缩放（适合/放大/缩小）的横向时间轴，展示节点/工具/模型调用的起止、耗时与并行关系；颜色按状态；悬停显示名称、起止、耗时；点击定位到轨迹或图。参考 Langfuse `TraceTimeline.tsx`。移动端可横向滚动，不压缩到不可读。
- **输入输出**：统一用 RunDataViewer，节点检查器不再自造 JSON 视图。
- **对比**：若已有两次运行对比能力，入口放在头部"对比"菜单并从列表多选进入；对比视图复用量化指标条 + 差异列表（节点输出差异），不做代码级同步画布。
- **重新排布而非删除**：现有 12 个标签的信息都保留；首屏默认"概览"，主标签控制在 5 个以内。

#### 5.3.3 仪表盘与洞察

- **统一观测模型**：`/observe/dashboard`（概览）与 `/observe/insights`（深度）共享顶部时间范围与全局筛选（工作流、触发来源、状态、版本）；切换时间范围不清空分析结果的选择。
- **仪表盘：可配置 Widget 网格**（借鉴 Langfuse `dashboard-blocks/`）：
  - Widget 类型：指标卡（单值 + 环比/同比趋势）、时间序列图（折线/面积/堆叠柱）、分布图（柱/环，如错误类别、工具失败分布）、列表卡（最近失败运行、最慢节点 TopN、待处理触发器）、Markdown 卡（说明/链接/值班备注）。
  - 内置配方（开箱即用，不用先配置）：运行量与成功率、耗时 P50/P95、token 与成本趋势、失败原因分布、节点耗时 TopN、工具失败 TopN、人工输入待处理数。
  - 添加 Widget：弹窗内选择类型 → 选择指标/维度/分组 → 预览 → 添加到网格；Widget 可拖拽排序、调整大小、编辑、复制、删除；布局按用户保存（本地优先，服务端可选）。
  - 时间范围与筛选作用到所有 Widget；点击图表数据点/列表项下钻到过滤后的运行列表或洞察。
- **洞察**：现有分析视图保留为"分析报告"区；新增"节点性能"与"工具可靠性"两张核心视图：表格 + 迷你趋势条，支持排序、搜索、点击节点跳到运行详情/Studio 节点；现有自定义 SQL 放入"高级分析"折叠区并提供只读结果表格与图表切换，避免作为默认首屏。
- **事件**：改为事件流（按时间倒序的时间线/列表，支持类型、级别、时间范围筛选、关键字搜索、自动刷新开关）；每条显示类型图标、级别、摘要、时间、关联运行/节点，点击在 Peek 或抽屉查看详情与原始数据。诊断摘要保留在侧栏卡片。**移除主卡片上的禁用操作按钮**，改为折叠的"系统维护（当前不可用）"信息区，列明缺少的能力与说明，待后端就绪再逐个开放。
- **检查点**：按时间线的列表/卡片（按会话或运行分组），显示名称/触发原因、时间、关联会话、文件改动摘要（若有）；操作"查看差异、在会话中打开、从此恢复/分支"；恢复前确认并说明不可撤销范围。

### 5.4 知识库（`/knowledge`）

**目标：让知识库从"RAG 调试台"变成"可管理的知识工作台"，同时不丢失现有高级参数能力。**

#### 5.4.1 集合列表与详情

- **集合列表**：卡片/表格切换；每项显示名称、集合 ID（可复制）、文档数、分块数、嵌入模型/维度、最近更新、索引状态（就绪/处理中/有失败）；主操作"进入"，次操作"新建集合/召回测试"。顶部统计（集合数、文档总数、存储占用若有）。空状态给出"新建集合"与"了解知识库如何工作"。
- **集合详情**：头部=集合名 + 状态 + 操作（新增数据源、打开召回测试、设置）；二级标签：**文档 / 分块 / 召回测试 / 设置**。集合与命名空间切换由页面内的集合选择器承担，不再用原始 Input。
- **设置**：分段策略、嵌入模型、检索方式（向量/全文/混合）、默认 top_k 与阈值、元数据字段、访问/API（若有）；修改后影响范围提示（是否需重建索引）。

#### 5.4.2 新增数据源向导（三步）

| 步骤 | 内容 | 现有能力映射 |
| --- | --- | --- |
| 1 选择数据源 | 卡片式选择：上传文件（拖拽多文件）、目录/本地路径、网址/站点抓取、其他连接器（若后端支持）；每种给出支持格式与大小限制；高级用户可切到"原始来源配置"（现有 sourceId/kind/sourceUri 等字段保留在此） | 现有新增来源接口；Dify `step-one`、`file-uploader`、`website` |
| 2 分段与索引 | 选择或新建分段策略：按标题/按长度/自定义分隔符、分段长度、重叠、元数据；右侧实时预览 2–3 个示例分段效果；显示将产生的分块数估算与处理提示；选择转换器（保持现有转换器选项作为下拉而非自由文本） | Dify `step-two`、`file-preview`；现有 converter/options 参数 |
| 3 处理与结果 | 提交后显示逐文件进度（等待/解析/分段/嵌入/完成/失败），失败项可展开错误、重试、移除；完成后汇总"已导入 N 个文档、M 个分块、耗时"并提供"去召回测试"主按钮；可选择继续添加 | Dify `step-three`、`embedding-process`、`document-status-with-action` |

- 向导使用共享 Stepper（同时服务触发器创建）；允许关闭后后台继续并在集合头部显示处理进度；失败不阻塞其他文件。

#### 5.4.3 文档与分块

- **文档表**：名称/来源、类型、大小、状态（处理中/已就绪/失败/已禁用）、分块数、更新时间、操作（查看分块、重新索引、启用/禁用、删除）。状态列支持按状态筛选；处理中的文档行内显示进度。
- **文档抽屉**：基础信息、来源 URI/路径、转换器与分段配置、错误日志（失败时）、预览前若干分块。
- **分块浏览**：文档行展开或抽屉内查看分块列表：序号、token 数、前 120 字预览、所属标题/页码（若解析得出）、启用状态；点击展开完整文本，可复制；可编辑单块并重新嵌入（若后端支持）；按关键字搜索分块。表格使用共享 DataTable + 密度设置。

#### 5.4.4 召回测试场（Retrieval Playground）

- **布局**：宽屏左右两栏——左：查询与参数；右：命中结果。窄屏上下堆叠。
- **参数区**：查询文本域（支持多行与示例查询胶囊）、集合范围（当前集合/多选集合）、检索方式、top_k（数字输入或滑块，显示范围）、分数阈值（开关 + 滑块，0–1，步进 0.01）、重排开关/模型（若后端支持）、元数据过滤（key/value 可增删）；"运行测试"主按钮，`Ctrl/Cmd+Enter`。修改参数后可一键"重新运行"。
- **结果区**：顶部摘要（命中 N 条、耗时、使用配置）；每条命中：序号、分数（数字 + 条）、来源文档与分块序号、正文高亮匹配词（可展开全文）、元数据、操作"复制引用/在文档中定位/在分块中打开"；低于阈值不返回时显示阈值与建议。空结果给出"降低阈值/增加 top_k/换检索方式"的快捷动作（改参数并重跑）。
- **保存与对比**：保存当前查询+参数为测试用例（名称、标签）；历史测试记录可打开回放；选择两次结果并排对比（集合/参数变化与命中差异）。前端先本地保存，后端支持后同步。
- **与执行联动**：运行详情中检索节点显示"在召回测试场中打开"（带入 query 与配置）；回答引用点击可回到对应分块。

#### 5.4.5 与现有接口的衔接

- 现有 `preview` / `diagnose` 能力直接作为召回测试场与诊断面板的底座；诊断输出（未命中原因等）以可读卡片展示，不直接抛 JSON。
- 现有 `addSource` 字段保留在向导步骤 1 的"高级/原始来源配置"中，保证能力不丢。
- 依赖缺口：文档上传接口、逐文件处理状态、分块列表/详情、单块重嵌入、集合 CRUD 等若后端未全部提供，需按 5.8 的依赖表分阶段开放；无接口的入口在预览模式下用 fixtures 演示，不在正式界面摆禁用按钮。

### 5.5 开发工作台（`/develop`）

- **统一壳层**：`/develop` 下三个标签：编辑器（原 `/ide`）、Git（原 `/git`）、终端（原 `/terminal`）。共享工作区头部：当前仓库/目录选择、分支与 ahead/behind、未保存文件数、后台终端数、全局"在编辑器打开"搜索框。旧路由重定向并保留查询参数（如文件路径、行号）。
- **终端 Dock 统一**：把 IDE 内嵌终端、Git 底部终端面板、独立终端页收敛到同一 `TerminalDock`（5.1.5）；独立终端页本质上是 Dock 的展开态；切换标签时 Dock 状态保留。
- **从会话无缝进入**：会话中文件引用、工具改动、Diff 摘要、检查点都可"在编辑器中打开"（携带文件与行号）；从 IDE/Git 可"回到相关会话"；开发头部显示当前关联会话（若有）。
- **快速打开**：`Ctrl/Cmd+P` 快速打开文件（复用命令面板的文件数据源与 fs 索引），`Ctrl/Cmd+Shift+F` 进入搜索面板，`Ctrl/Cmd+\`` 切换终端 Dock；命令面板在 `/develop` 下优先显示文件与 Git 操作。
- **Git 视图**：保留看板 + 主视图 + 提交信息 + 状态栏 + 命令日志；更改列表增加按"本次会话产生的改动"筛选（若可关联）；Diff 头部显示文件统计与"在编辑器中打开"；提交前检查（未保存文件、冲突/进行中的 merge/rebase 警告）沿用现有徽标。
- **工程治理**：在功能叠加前对 `FileTree.svelte`、`PtyPanel.svelte`、`GitMainView.svelte`、`workbench.svelte.ts`、`ide.svelte.ts` 做拆分（子组件 + 纯函数 helpers），先补行为测试再改交互；拆分不改变对外 store API。

### 5.6 资源与设置

**资源中心（`/resources`）**

- 定位为"能力中心"：模型、提供商与认证、工具、技能、脚本、探测台六个标签保持；统一列表/卡片 + 右侧详情抽屉模式（查看详情不离开列表，编辑用 Sheet）。
- 每个能力卡片展示：名称、来源（内置/自定义）、启用开关与状态、最近使用/最近错误（若有）、简短描述；支持搜索、来源筛选、启用状态筛选。
- 探测台（Probe）作为"模型能力试验场"保留，输出结构化结果与耗时，支持复制/导出。
- 工具/技能详情：描述、参数 schema（用 RunDataViewer 的 Schema 模式呈现而非原始 JSON）、示例、启用范围；工具运行对话框保留并统一到共享 Dialog/Sheet 壳体。

**设置（`/settings`）**

- 行级深链：设置项支持 `?tab=appearance&row=theme` 或锚点，打开页面后滚动到该项并短暂高亮；命令面板/Settings 搜索跳转时直接定位到行而非仅分区。
- 搜索：保留现有分区搜索结果，补齐设置项级别的匹配与"为什么匹配"的上下文片段；无结果时提供"搜索命令面板"入口。
- 保存反馈：分区自动保存保持；对即时生效项明确"已应用"轻提示，对需要重启/重新加载的项明确说明；失败时本地回滚并显示可重试错误。
- 文案规范（借鉴 n8n 设计语言并本地化）：设置标签使用动词短语（"启用…""在启动时…"）；开关下方描述打开后的状态与影响范围（而不是重复标签）；辅助文字写清作用对象、范围、是否可撤销；危险操作确认中写出对象名称与数量（如"删除会话「…」及其 N 条消息"）。
- 外观区：主题/预设/强调色/字体大小/密度保持；新增的局部密度（表格行高、会话宽度）放在外观或对应页面菜单中，避免两处重复设置。

**首页与入门**

- 首页结构：顶部"继续上次会话/运行"主卡片（无历史时为例行引导）；快捷开始（新建会话、新建工作流、使用模板、打开终端）；入门清单（接入工作区、选择模型、发起第一次会话、完成一次工作流运行）；系统状态（后端/模型提供商/触发器异常时提示）；近期活动摘要（最近运行、待处理人工输入）。
- 入门清单从 `/start` 迁移为首页组件并在侧栏首页项上显示进度；版本化状态（key 含 schema 版本，新增步骤对老用户只显示新增项）；可"稍后再说"但保留在首页折叠区；不自动弹窗打扰。（OpenHands `sidebar-onboarding-checklist*` 的进度与版本思路）

### 5.7 UI 设计语言与设计系统

#### 5.7.1 视觉延续与增量

- **延续**：中性表面、单一强调色、细边框、低阴影、8px 基准圆角、语义层级；不引入玻璃拟态、霓虹发光、渐变背景等与现有气质冲突的风格。
- **增量令牌**（须先在 `tokens.css` 检索避免重复，成对提供浅/深色并写入 `docs/design-tokens.md`）：
  - 布局：`--context-drawer-width`、`--context-drawer-width-min`、`--hub-tabs-height`、`--session-rail-width-min/max`、`--table-row-h-compact/default/comfortable`。
  - 状态：统一"选中/悬停/按下"的 `--state-selected`、`--state-pressed`；工具/步骤状态复用现有 `--success/--warning/--destructive/--info/--running`，不新增同义色。
  - 密度控制：用 data 属性或类作用于容器，不污染全局 token；表中行高用变量参与 `DataTable` 计算。
- **表面层级**：继续用 surface / surface-island / surface-float 的岛式分区；减少"卡片套卡片"，列表型抽屉（工具、分块、文件）用细分隔线 + 悬停态，不再每行一张 Card。
- **图标**：统一 `Icon` 尺寸档位；新增的状态/动作图标（如工具六态、步骤状态、上下文压缩）先补 `ui/icons/paths.ts` 再使用，不在页面内联 SVG。

#### 5.7.2 状态、空态与加载

- **状态三重编码**：颜色 + 图标形状 + 文字；不单独依赖颜色区分成功/失败/运行中。徽标与按钮保持对比度阈值。
- **骨架屏匹配布局**：列表用行骨架，卡片用块骨架，画布/编辑器加载用已有页面级骨架；不在大内容区显示单一旋转图标。
- **空状态**：三段式——说明为什么为空 + 主操作（如"新建集合""导入模板"）+ 1–2 个次级入口/示例；不可用能力不显示禁用按钮，改为说明或隐藏（Events 页是反例）。
- **错误状态**：就地错误（表单字段下方）→ 区域错误（PageState error + 重试 + 技术详情折叠）→ 全局 toast（仅瞬时操作失败）；错误文案包含下一步动作。
- **加载与忙碌**：按钮提交中保留宽度并显示内联 spinner，禁用防重复；长任务用进度/阶段文案（如摄取、运行），而非无限旋转。

#### 5.7.3 动效

- 沿用 150–200ms 的进入/退出与颜色过渡；抽屉滑入、折叠高度过渡只在必要时使用；列表筛选/排序不逐行动画；尊重 `prefers-reduced-motion`，在降级下移除位移动画只保留透明度。
- 工具/运行中的动效只用于表达"仍在进行"（脉冲点、旋转指示），结束后立即静止；避免同时多个呼吸/闪烁元素。

#### 5.7.4 浮层与无障碍：把壳体换成可验证的原语

- **问题聚焦**：现有 `Dialog.svelte`、`Sheet.svelte` 使用自研 `trapFocus` + 条件渲染 + window keydown。`trapFocus` 已处理 Tab 循环、初始聚焦第一个可聚焦元素、关闭时归还焦点，这是好的基础；但缺少：背景滚动锁定、背景 inert、嵌套浮层栈（多层同时打开时 Esc 只关闭最上层）、初始焦点可配置（如表单首个输入框）、`aria-describedby` 关联、非模态抽屉（Peek）支持、移动端下滑关闭与拖拽手柄、退出动画。
- **方案**：在 `lib/ui/components/` 内部以 bits-ui（shadcn-svelte 使用的同一套 Svelte 无头原语）重写 Dialog、Sheet、Drawer、Combobox、Tooltip、ContextMenu、DropdownMenu 的行为层，对外 Props、样式类与视觉保持不变；页面零改动或仅改事件名。shadcn-svelte 对应包装可作逐组件参照：`docs/src/lib/registry/ui/dialog`、`sheet`、`drawer`、`command`、`combobox`、`tooltip`。
- **ContextDrawer 非模态模式**：不使用 `aria-modal`，不锁背景滚动（或仅在覆盖模式锁），焦点可从主区自然进入抽屉；键盘路径：打开 → 焦点到抽屉标题/关闭按钮；Esc 关闭并回到触发行。
- **禁用态解释**：扩展 `Button`/`IconButton` 支持 `description`（或统一 `DisabledHint` 包裹组件），在禁用时仍能通过 `aria-describedby` 与悬停/聚焦提示解释原因，不依赖 `pointer-events-none` 的外层 span 技巧（修掉 `variants.ts` 基类带来的系统性问题）。
- **其他可访问要求**：
  - 对话流 `role="log"`、流式状态用礼貌 `aria-live`，但不逐 token 播报；运行状态变化（开始/结束/失败/审批）作为原子消息播报。
  - 所有 icon-only 按钮必须有可访问名称；装饰图标 `aria-hidden`。
  - 焦点可见环保持现有 `focus-visible:outline`；自定义卡片按钮（如 ToolCallGroup 头）确保 Enter/Space 激活与 `aria-expanded`。
  - 触控目标移动端 ≥44×44px；表格/画布在触屏上提供足够大的行高与手柄。
  - 200% 缩放与窄视口不出现水平溢出（表格内部滚动除外）；长标题截断并提供 title/可展开。
- **响应式基线**：加入 375×667、768×1024、1440×900 三档视觉回归（预览模式 fixtures），浅色 + 深色；至少覆盖会话、Studio、运行列表/详情、知识召回、设置五个表面。

#### 5.7.5 文案与国际化

- **术语统一**：会话（Chat session）/ 运行（Run，含工作流运行与 Agent 会话运行）/ 工作流（Workflow）/ 模板（Template）/ 知识集合（Knowledge collection）/ 文档（Document）/ 分块（Chunk）/ 召回测试（Retrieval test）/ 上下文（Context）。中英文词表由 i18n 统一维护，避免同页混用"执行/运行""知识库/RAG"。
- **文案规则**：标题句首大写（英文）与简洁动词；按钮描述动作结果而非泛化的"确定"；破坏性确认写出对象与数量；空状态与错误给出下一步；避免把后端字段名（collection、namespace、converter、topK 的原始 key 形式）直接暴露给普通页面，技术字段放在"高级"并配解释。
- **日期与数字**：相对时间 + 悬停绝对时间；耗时按毫秒/秒/分自动切换；token 与成本千分位；中英文单复数由 i18n 处理。
- **设置与表单**：遵循 5.6 的 n8n 风格约定；开关只描述打开态；辅助说明最多两行，超出放入"了解更多"。

### 5.8 组件、状态与接口落点

#### 5.8.1 新增/重构共享组件（放 `lib/components`，不放进路由）

| 组件（建议名） | 职责 | 借鉴来源 | 备注 |
| --- | --- | --- | --- |
| `ContextDrawer` | 统一右侧/底部上下文抽屉，含标签栏、非模态 Peek、宽度记忆、移动端手势 | OpenHands conversation-tabs；Langfuse SessionTracePeek；shadcn-svelte drawer | 可由 `SplitView` 内部升级或将详情区迁入，保留列预算纯函数 |
| `HubTabs` | 中心内二级标签（下划线式，可滚动、溢出菜单） | Dify 顶部标签；OpenHands tab nav | 与 `Segmented` 区分：Segmented 用于局部互斥切换，HubTabs 用于页面级导航并可 URL 化 |
| `PeekNavigator` | 上一条/下一条、J/K、计数、展开全页 | Langfuse peek | 被运行列表、会话列表、知识文档、模板列表复用 |
| `SavedViewsMenu` + `FilterChips` | 保存视图、筛选胶囊、清除全部 | Langfuse table-view-presets/FilterToggleButton；n8n ExecutionsFilter | 先本地/URL 优先 |
| `ToolTraceGroup` / `ToolStateBadge` | 工具分组实时摘要、六态徽标、展开状态保持 | AI Elements tool；OpenHands event-group | 替换/增强 `ToolCallGroup`，`ToolCallCard` 保持兼容 |
| `ReasoningSection` | 推理自动展开/收起、耗时、复制 | AI Elements reasoning | 增强 `ReasoningBlock` |
| `ContextUsageMeter` | 上下文水位按钮 + 明细弹层 + 压缩动作 | Open WebUI StatusDetails；OpenHands context-meter；AI Elements context | 依赖上下文用量数据 |
| `QueuePanel` | 分组队列、状态、立即发送/转向/清空 | AI Elements queue | 增强 `ComposerQueue` |
| `PlanTaskCard` | 计划/任务进度卡，与抽屉任务标签同源 | AI Elements task/plan；OpenHands task-tracking | 依赖流事件中的计划数据 |
| `SourcesBlock` / `CitationChip` | 来源折叠块、内联引用悬停卡 | AI Elements sources/inline-citation；Open WebUI | 消息渲染扩展 |
| `BackgroundWorkStrip` | 后台子代理/命令/定时器汇总与展开 | Open WebUI BackgroundWork/ProcessResultRow/SubagentResultRow | 流事件投影 |
| `TerminalDock` | 多进程终端停靠视图，替代/包装 `PtyPanel` 的外壳 | Open WebUI TerminalDock | 共用 pty store，不复制终端逻辑 |
| `InteractionQuestionnaire` | 多步问卷与只读回执 | shadcn-svelte questionnaire；OpenHands decision-card | 服务 InteractionPrompt、WorkflowInputForm、执行人工输入 |
| `ReadinessChecklist` | 发布前检查分组、定位节点、Add/Fix 文案 | Dify checklist；n8n readyToRun | Studio 头部 + 抽屉 |
| `RunDataViewer` | Schema/Table/JSON/Rendered/Binary/Error 切换，搜索、复制、运行选择器 | n8n RunData/RunInfo；Langfuse IOPreview/AdvancedJsonViewer | Studio 与执行详情共用 |
| `VersionDiffView` | 同步画布对比 + 差异列表 + 节点级差异 | n8n workflowDiff；Dify version-history | 需要画布只读渲染支持 |
| `TraceWaterfall` | 可缩放时间线瀑布，与步骤列表联动 | Langfuse TraceTimeline | 运行详情概览/轨迹 |
| `DashboardGrid` / `WidgetCard` / `AddWidgetDialog` | Widget 网格、拖拽布局、添加/编辑、配方 | Langfuse dashboard-blocks | 本地布局优先 |
| `Stepper` | 分步向导容器（知识摄取、触发器创建） | Dify datasets/create stepper | 专注步骤、校验与返回 |
| `RetrievalPlayground` | 查询、参数、结果、保存用例与对比 | Dify hit-testing | 见 5.4.4 |
| `DisabledHint` | 统一禁用态解释与 aria 关联 | 现有 events 外层 span 的反例 | 可并入 Button/IconButton |
| `EmptyState` 增强 | 图标/插图槽、主次操作、示例入口 | Open WebUI 空状态；OpenHands tab empty state | 扩展现有 `EmptyState` 的 slots，不重造 |

**不新增**：通用 Button/Input/Select/Badge/Card/Dialog 的视觉变体；通用 Toast 新体系；新的图标库；第二套主题令牌。能在现有组件上加 Props/Snippet 的，不新建平行组件。

#### 5.8.2 状态与 URL 设计

- **URL 是视图状态的第一来源**：中心、二级标签、保存视图、Peek 对象、详情标签、Studio 模式均写入 URL；页面加载从 URL 解析并校验合法值（非法值回退默认并修正地址，沿用现有 settings/chat 的做法）。
- **本地偏好**：抽屉宽度、最后标签、表格列可见性/行高、会话侧栏折叠与宽度、看板宽度、看板视图模式，放现有 `preferences` store，按"工作区 + 表面"命名空间保存；不要散落新 localStorage key。
- **会话视图 LRU**：在 `chat` store 增加按会话 ID 的视图缓存（滚动位置、展开状态、草稿），容量小（如 5–8 个），切换会话 O(1) 恢复；实现时配合虚拟列表的行高种子，避免恢复后跳动（参考 OpenHands `scroll-anchoring.ts`）。这是既有方案遗留项，改造中一并落地或明确继续保留在后续批次。
- **实时更新**：运行/会话/后台任务的状态更新只作用于对应对象切片，避免整页刷新；Peek 打开时行切换不重置流订阅（按对象 ID 复用）。
- **测试**：新增的纯逻辑（标签校验、列预算、Peek 导航索引、队列状态迁移、工具分组摘要、保存视图序列化）全部写成共置单测；涉及多模块装配（URL ↔ store ↔ 组件）放 `tests/flows/` 或 `tests/components/`。

#### 5.8.3 后端依赖与风险分级

| 能力 | 可纯前端/已有接口完成 | 需要后端配合 | 风险与建议 |
| --- | --- | --- | --- |
| ContextDrawer、HubTabs、导航重定向、URL 状态、密度/列可见性、空态、文案 | 是 | 否 | 先做；预览模式可完整演示 |
| 浮层原语升级（bits-ui） | 是（仅内部实现） | 否 | 先做；逐组件替换并跑现有单测/可访问性检查 |
| 推理自动收起 + 耗时、工具组实时摘要、六态 | 取决于流事件是否已含开始/结束/耗时；现有流已投影工具状态，预计大部分可做 | 如缺耗时/审批事件需补流字段 | 先盘点事件字段，缺失则后端补事件，不在前端伪造 |
| 上下文水位 + 手动压缩 | 展示若已有 usage 快照与上下文上限即可 | 上下文窗口大小、分类明细、手动压缩端点/事件 | 需确认接口；缺失时先只展示已有 token 总数并标注上限未知 |
| 队列"立即发送/转向/清空"、停止确认 | 清空/停止确认可先做 | 立即发送/转向依赖运行时队列与 steering 语义 | 转向按执行类型能力显示，不做假入口 |
| 会话文件夹、置顶排序、子会话嵌套 | 星标/搜索/最近已有；置顶排序可本地 | 文件夹 CRUD/归属、父子会话关系 | 文件夹若后端无接口，先做本地文件夹并在文档标明不跨设备 |
| 会话温切换与视图缓存 | 是 | 否 | 纯前端 |
| 文件改动标签、终端 Dock | 复用现有 Git/检查点/PTY 服务，预计可做 | 可能需要"会话 → 改动/检查点"关联查询 | 先盘点现有 checkpoints/tools 输出能否直接映射 |
| Studio 调试与预览、手动测试运行 | 运行输入表单与历史运行展示可复用现有运行接口 | 工作流级测试运行（不触发正式触发记录）、历史测试运行查询 | 若已有运行接口但会写入正式记录，需要后端区分 debug 运行（现有执行已有 debug 标记，可复用） |
| 节点单步测试、Pin 数据、编辑输出 | 否 | 单节点执行、固定数据存储、调试 mock 语义 | 后端工作量最大；可先交付"运行数据查看器 + 运行选择器"，单步测试后续批次 |
| 发布检查清单 | 图校验/缺连接可在前端或复用现有 validate 扩展 | 凭据/测试连接状态、完整校验接口 | 先做已有校验项的结构化展示与定位；凭据类检查待接口 |
| 版本对比 | 同步画布与差异渲染是前端 | 版本内容/差异数据接口（若版本接口已返回完整定义可前端 diff） | 确认现有 `DefinitionVersionsPanel` 的数据是否含定义内容；有则可前端计算差异 |
| 节点评论 | 否 | 评论 CRUD、锚点、实时同步 | 放最后批次；未就绪不显示可点击入口 |
| 运行列表保存视图、Peek、列设置 | 保存视图可本地/URL 优先；Peek/列设置纯前端 | 共享视图需后端 | 先本地；共享视图可选 |
| 时间线瀑布 | 若执行事件已有起止时间则可前端绘制 | 缺失 start/end 的 span 需补数据 | 先盘点执行轨迹数据的时间字段 |
| 仪表盘 Widget 与配方 | 聚合查询若已有指标/运行接口可前端计算 | 跨运行聚合接口、预聚合（大数据量） | 小数据前端聚合；数据量大时后端提供聚合端点 |
| 知识库集合/文档/分块/召回测试 | 召回测试可复用 preview/diagnose | 集合 CRUD、上传、摄取状态、分块列表、重嵌入 | 先做召回测试场与诊断卡片（依赖现有 preview/diagnose），管理类待接口 |
| 触发器测试事件、最近触发 | 界面可先做 | 测试触发、最近触发记录 | 无接口时只展示已有字段，不摆禁用按钮 |
| 开发中心壳层、终端 Dock 统一、快速打开 | 是 | 否 | 先做，注意拆分大组件 |

**原则**：任何依赖后端的能力都通过能力检测/特性开关控制显示；未就绪时隐藏或显示为说明信息，不出现"永远禁用"的主操作按钮（修复 Events 页现状）。

---

## 6. 实施路线

按"风险从低到高、先地基后业务、先复用后新增接口"排序。规模为粗估：S（≤3 人日）、M（4–8 人日）、L（>8 人日，需拆分）。

### 第一批：体验修正与地基（低风险，可在现有页面内完成）

| 项 | 范围 | 规模 | 说明 |
| --- | --- | --- | --- |
| 浮层原语升级 | Dialog/Sheet/Drawer/Combobox/Tooltip/ContextMenu 内部换 bits-ui 行为层；补 DisabledHint | M | 先写行为兼容测试；视觉不变；补滚动锁定、嵌套栈、手势关闭 |
| 聊天即时改进 | 推理自动收起 + 耗时；工具组实时摘要；工具六态（在事件字段允许范围）；上下文水位（已有数据部分）；停止确认与清空队列；立即发送/转向按能力开放 | M | 全部落在现有 `chat` 组件与 `chat-session.svelte.ts` 投影；先拆出纯函数并补单测 |
| 响应式与无障碍基线 | viewport 元信息、安全区、375×667 视觉回归、键盘走查清单、`role=log`/aria-live 状态 | S–M | 预览模式 fixtures 覆盖关键表面 |
| 文案与术语 | 统一词表；Events 页禁用操作改为"不可用说明"折叠区；设置文案按 n8n 约定审查 | S | 中英文同时更新 |
| 运行列表视图控制 | 列可见性、行高、已激活筛选胶囊、保存视图（本地）、清除全部 | M | URL 同步；为 Peek 打底 |
| 组件拆分准备 | 对将改动的 `SessionInspector`、`ExecutionInspector`、`ToolCallCard` 周边先抽子组件与投影纯函数 | M | 行为测试先行，不改外显交互 |

**退出标准**：`lint:ui`、`lint:i18n`、`check`、`typecheck`、`test` 全绿；375×667 下会话/运行/设置无横向溢出；键盘可完整操作 Dialog/Sheet/队列/抽屉标签；第一批新增纯函数均有共置单测。

### 第二批：统一壳层、信息架构与上下文抽屉

| 项 | 范围 | 规模 | 说明 |
| --- | --- | --- | --- |
| 新导航与路由 | 6 中心 + 页脚资源/设置；HubTabs；旧路由重定向保留查询参数 | M | 先建新壳与空/迁移页，再逐页迁入；命令面板分组同步 |
| ContextDrawer 与 Peek 契约 | 桌面非模态/中屏覆盖/手机底部；`?panel`、`?peek`、J/K、全页、宽度记忆 | L | 先接入运行列表 + 运行详情，再接入会话、知识、模板 |
| 首页 | 合并 `/start` 与 `/dashboard`；继续上次、快捷开始、入门清单、状态、近期活动 | M | 入门清单版本化（可放第四批细化） |
| 会话工作区抽屉 | 概览/文件改动/终端/任务/检查点/更多分析；接 TerminalDock 外壳 | L | 依赖第一批组件拆分；文件改动与终端先复用现有服务 |
| 观测中心合并 | `/observe` 五标签；运行详情主/次标签重排、时间线瀑布（有数据则做） | L | 保留全部旧标签与直达 URL；URL 迁移表随代码更新 |
| 开发中心壳层 | 编辑器/Git/终端标签；共享头部与终端 Dock；快速打开；旧路由重定向 | M | 拆分 FileTree/PtyPanel/GitMainView 后进行 |

**退出标准**：所有旧路由可重定向到对应新视图；列表→Peek→全页路径在运行与会话上可用且刷新可复现；命令面板能直达每个中心/标签/常用动作；从会话查看一次工具文件改动不超过 2 次点击。

### 第三批：核心业务工作台（Studio / 知识 / 仪表盘）

| 项 | 范围 | 规模 | 说明 |
| --- | --- | --- | --- |
| Studio 重构 | 头部（状态、保存、发布、检查徽标）；右侧抽屉（节点配置/调试与预览/运行数据/检查清单/版本）；Build/Test | L | 画布本身保留；拆分为多个子组件与 controller 纯函数 |
| RunDataViewer | 多模式查看、搜索、运行选择器、复制/下载；接入 Studio 与运行详情 | M–L | Schema/Table/JSON/Rendered/Error 先做；Pin/编辑/单步测试按后端进度 |
| ReadinessChecklist | 已有校验结构化 + 定位节点 + Add/Fix；发布确认 | M | 依赖校验接口字段盘点 |
| 版本对比 | 版本历史抽屉；同步画布 diff + 差异列表（若版本内容可取） | M–L | 无定义内容接口时先做字段级/节点列表级差异，不伪造画布同步 |
| 知识集合与召回测试场 | 集合列表/详情；文档与分块表（接口就绪部分）；召回测试（复用 preview/diagnose）；诊断卡片；保存本地用例 | L | 召回测试优先于管理类；向导步骤 1 的原始来源配置保留为高级折叠 |
| 摄取向导 | 上传/来源 → 分段预览 → 处理进度与重试 | L | 强依赖上传与摄取状态接口；可先支持已有 addSource 的高级路径 |
| 仪表盘与洞察 | Widget 网格、添加弹窗、内置配方、时间范围联动、下钻；洞察节点性能/工具可靠性视图 | L | 本地布局优先；聚合接口就绪后替换前端计算 |
| 触发器体验 | 最近触发/下次触发/测试事件/触发历史（就绪部分）；创建向导 | M | 与运行列表过滤联动 |

**退出标准**：Studio 内可完成"改节点 → 运行测试 → 看节点输入输出 → 检查清单 → 发布"闭环；知识库可完成"召回测试 → 调参对比 → 保存用例"闭环；仪表盘的每个 Widget 都能下钻到过滤后的运行列表。

### 第四批：协作、深入能力与既有遗留

| 项 | 范围 | 规模 | 说明 |
| --- | --- | --- | --- |
| 节点评论与协作 | 节点评论线程、@ 提及、解决/重开；Presence 增强（跟进/选中显示） | L | 依赖评论与实时接口；许可参考 Dify 仅借结构 |
| 会话文件夹与子会话 | 文件夹 CRUD（或本地优先）、置顶排序、子会话分组、悬停预览、温切换 LRU | M–L | 温切换可提前到第一批末尾；文件夹按接口决定范围 |
| Build/Test 对话式构建 65/35 | 会话目标为工作流时的并排布局、比例拖拽与记忆、单栏降级 | M | 依赖 Studio 与对话抽屉稳定后 |
| 单步测试 / Pin / 编辑输出 | 节点级执行、固定数据、mock 输出 | L（前后端） | 需要工作流引擎配合；设计已就绪 |
| 会话 HITL 全面升级 | 问卷式 InteractionPrompt/WorkflowInputForm、执行详情人工输入表单、待处理队列 | M | 与执行详情标签整合 |
| 首页入门清单版本化、设置行级深链 | 首页组件扩展；设置行锚点与搜索高亮 | S–M | 低风险收尾 |
| 仪表盘多查询与共享视图 | 多查询图表、视图共享、更多 Widget 配方 | M | 后端聚合/共享接口就绪后 |

### 明确不做（防止过度设计）

- 不把前端迁移到 React/Next，不引入 shadcn-svelte 的整体样式系统或 Tailwind 配置替换。
- 不直接复制 n8n、Dify、Open WebUI、Langfuse、OpenHands 的源码或 UI 文案（许可证与语言栈均不同；n8n 为 Sustainable Use License、Dify 为修改版 Apache、Open WebUI 为自有许可）。只基于公开交互模式重新实现，Svelte 实现范式可参考 MIT 的 shadcn-svelte 原语思路与自研代码。
- 不重做已有强项：聊天流式恢复、消息深链、树形会话/决策图、画布折叠/分组/Presence、执行图回放、IDE/Git 核心能力都保留；新增只做编排与增强。
- 不为了"统一"删除深度分析标签；不把独立终端页删掉，只是重定向到开发中心并让 Dock 常驻。
- 不在无后端接口时摆放禁用主按钮；不在无数据时展示伪造的百分比、成本或耗时。
- 不引入重动效、玻璃态、彩色渐变卡片；不改变默认密度与字体基线（只增加可选局部密度）。

---

## 7. 验收、测试与度量

### 7.1 工程门禁

每批合并前必须通过：`lint:ui`、`lint:i18n`、`check`、`typecheck`、`test`；改动涉及路由/页面壳时补 `dev:preview` 预览与 `check:preview`。新组件遵守原子规则与命名规范；新增令牌同步更新 `docs/design-tokens.md` 与 `check-ui-conventions.mjs`（如需要新规则）。测试放置遵守共置单测 + `tests/` 集成测试约定。

### 7.2 测试矩阵

| 层级 | 范围 | 关键用例 |
| --- | --- | --- |
| 纯函数单测 | 列宽预算、HubTabs/URL 解析、Peek 索引与 J/K、队列状态迁移、工具分组摘要、保存视图序列化、版本差异计算、Widget 布局序列化 | 边界：空列表、越界索引、非法查询参数、未知状态值、长标题 |
| 组件测试（共置） | ReasoningSection 自动开合与用户覆盖、ToolTraceGroup 展开状态保持、ContextUsageMeter 阈值与未知上限、QueuePanel 操作可用性、Questionnaire 校验与返回、SavedViewsMenu | 键盘路径、aria 属性、loading/error/empty |
| 集成测试 `tests/` | 会话流 → 工具组 → 文件改动抽屉；运行列表 → Peek → 全页 → 返回保持筛选；Studio 校验 → 定位节点 → 发布；召回测试 → 改参数 → 结果刷新；重定向旧路径 | 使用 mock server/fixtures；验证 URL 同步与返回键 |
| 视觉回归（预览模式） | 375×667、768×1024、1440×900；浅色/深色；至少 default 与一个非默认预设 | 会话、Studio、运行详情、知识召回、设置、移动底部抽屉 |
| 可访问性人工走查 | 上述关键流程纯键盘；屏幕阅读器（VoiceOver/NVDA 任一）朗读状态/对话/表单；200% 缩放 | 焦点归还、嵌套 Esc 仅关最上层、非模态抽屉不抢焦点、禁用态解释可读 |
| 性能 | 首屏与路由切换、长会话（1,000+ 工具步骤）、大表（1,000+ 行）、大画布 | 虚拟化生效、抽屉标签懒挂载、Peek 切换无明显卡顿、切换会话 O(1) 恢复、无重复流订阅；新增依赖按需加载 |

### 7.3 体验验收指标（改造前后对比）

| 场景 | 现状 | 目标 |
| --- | --- | --- |
| 会话中查看某次工具调用的文件改动 | 离开会话 → 侧栏进入 IDE/Git → 找文件 | 会话抽屉"文件改动"1 次点击；或工具卡结果内"在编辑器打开"1 次点击 |
| 查看当前上下文余量并主动压缩 | 打开右侧检查器 → 概览 → 看用量；压缩需等自动 | Composer 水位按钮 1 次点击看明细并触发压缩 |
| 修改工作流后验证一次 | 编辑标签 → 切预览/图 → 另起运行 → 去执行页看结果 | Studio 内 Build/Test 切换，右侧直接看历史测试运行与节点输出 |
| 发布前确认还差什么 | 点击校验按钮读结果文本 | 头部徽标显示数量 → 清单分组 → 点条目定位节点 |
| 连续查看 5 条失败运行 | 打开一条 → 返回列表 → 打开下一条 | Peek 内 Next/J 连续浏览，列表滚动与筛选保持 |
| 排查一次慢运行 | 详情多标签来回切换，无瀑布 | 概览即见时间线瀑布，点击定位轨迹/图节点 |
| 评估一次知识召回配置 | 手填 topK/字符数点预览，读原始命中 | 召回测试场：调参、分数高亮、命中摘要、保存用例对比 |
| 判断最近运行健康度 | 进 Dashboard 看静态卡，再进 Insights 看表 | 仪表盘内置运行量/成功率/耗时/成本/错误分布 Widget，点击下钻 |

---

## 8. 与既有方案的关系及待决事项

### 8.1 关系

- 既有 `docs/analysis/wf-agent前端UI-UX改进方案.md` 来自 PI-Desktop 视角，核心贡献在聊天细节（分栏预算、Composer Dock 高度预算、上下文占用、温切换、工具卡单行摘要、动效降级、入门版本化等），多项已落地在代码中（如 `columns-budget.ts`、`composer-dock` 高度、`@container` 侧面板等）。
- 本方案把其中尚未落地的项（温切换、单行工具摘要/分组增强、入门版本化等）吸收进对应批次（见第 6 节），同时把改造范围扩展到信息架构、Studio、观测、知识与设计系统底座。两者不冲突；实施时以本文的批次与目标为准，旧文档可作为聊天细节的历史依据。

### 8.2 实施前需要确认的问题

1. **后端能力盘点**：上下文窗口与分类用量、手动压缩、会话文件夹、子会话关系、会话 → 文件改动/检查点关联、单节点测试/Pin 数据、评论、聚合指标、知识上传/摄取状态/分块接口分别是否已有或计划中。建议在第二批启动前产出一份接口对照清单（对应 5.8.3 逐项打勾）。
2. **新依赖政策**：是否允许在 `lib/ui/components` 内部引入 bits-ui 作为浮层行为层。若不引入，需要自研补齐滚动锁定、嵌套层栈、手势与非模态语义，成本更高且易出边界问题。
3. **路由迁移容忍度**：是否接受 `/templates → /workflows`、`/rag → /knowledge`、`/executions → /observe/runs` 等路径变化并提供重定向；若外部文档/书签很多，先保留旧路径作为别名渲染新页面也可行。
4. **本地优先策略**：保存视图、会话文件夹（若后端缺失）、仪表盘布局、召回测试用例是否接受先本地存储；若需要跨设备/团队共享，需尽早排后端。
5. **信息架构命名**：中心名称"工作流 / 知识 / 观测 / 开发"及英文对应（Workflows / Knowledge / Observe / Develop）需产品确认；本文用词可在实施前统一替换。

---

## 附录 A：参考项目清单（克隆于 `reference/`）

| 目录 | 仓库 | 提交 | 技术栈 | 许可证（查阅仓库） | 检出范围与重点 |
| --- | --- | --- | --- | --- | --- |
| `wf-agent` | `kkkqkx123/wf-agent` | `3691d9f`（2026-12-21） | SvelteKit 3 + Svelte 5 + Tailwind 4 | Apache-2.0 | 全仓库浅克隆；分析对象 |
| `open-webui` | `open-webui/open-webui` | `8f8ff29`（2026-12-18） | SvelteKit + Svelte 5 + Tailwind 4 | Open WebUI License（自有许可，仅借鉴） | 全仓库浅克隆；`src/lib/components/chat`、`layout`、`workspace` |
| `ai-elements` | `vercel/ai-elements` | `3f8282d`（2026-12-16） | React + TypeScript | Apache-2.0 | 全仓库浅克隆；`packages/elements/src` |
| `shadcn-svelte` | `huntabyte/shadcn-svelte` | `bca34ee`（2026-12-16） | Svelte 5 + bits-ui | MIT | 全仓库浅克隆；`docs/src/lib/registry/ui`、`packages/primitives/src/lib` |
| `n8n` | `n8n-io/n8n` | `216d787`（2026-12-21） | Vue 3 + TypeScript | Sustainable Use License（非 OSI，仅借鉴） | 部分克隆；`packages/frontend/editor-ui/src`、`packages/workflow/src` |
| `dify` | `langgenius/dify` | `16f6008`（2026-12-21） | Next.js + React + TypeScript | 修改版 Apache 2.0（附加条件，仅借鉴） | 部分克隆；`web/app/components`、`web/features` |
| `langfuse` | `langfuse/langfuse` | `171638d`（2026-12-21） | Next.js + React + TypeScript | MIT（`ee/` 等目录除外） | 部分克隆；`web/src` |
| `openhands` | `All-Hands-AI/OpenHands` | `d2a519e`（2026-12-21） | React + Vite + TypeScript | MIT | 部分克隆；`src/components`、`src/routes` |

> 参考项目用于设计研究；除明确许可且仅参考实现思路的 MIT/Apache 项目外，不复制任何源码。n8n 与 Dify 的界面/交互模式以公开文档与源码阅读为依据重新设计，不搬运代码或受限制资源。

## 附录 B：关键参考文件索引

| 项目 | 文件/目录 | 用途 |
| --- | --- | --- |
| open-webui | `src/lib/components/chat/Tabs/tabs.ts`、`Tabs.svelte` | 标签类型、递归二分屏、视图状态 schema |
| open-webui | `src/lib/stores/chatViewStates.ts` | 会话视图持久化与恢复 |
| open-webui | `src/lib/components/chat/TerminalDock.svelte` | 终端停靠与多进程 |
| open-webui | `src/lib/components/chat/StatusDetails.svelte` | 上下文水位、队列数、待办 |
| open-webui | `src/lib/components/chat/Messages/BackgroundWork.svelte`、`ProcessResultRow.svelte`、`SubagentResultRow.svelte` | 后台工作与过程/子代理结果 |
| open-webui | `src/lib/components/layout/Sidebar.svelte`、`Sidebar/Folders.svelte`、`PinnedList.svelte` | 侧栏分区、文件夹、置顶 |
| open-webui | `src/lib/components/chat/Messages/ResponseMessage.svelte` | 消息操作、引用 |
| ai-elements | `packages/elements/src/conversation.tsx`、`prompt-input.tsx` | 滚动容器、输入区与附件/模型选择 |
| ai-elements | `packages/elements/src/tool.tsx`、`reasoning.tsx`、`queue.tsx` | 工具六态、推理自动开合与耗时、队列 |
| ai-elements | `packages/elements/src/task.tsx`、`plan.tsx`、`checkpoint.tsx`、`confirmation.tsx`、`context.tsx`、`sources.tsx`、`inline-citation.tsx`、`chain-of-thought.tsx` | 任务/计划、检查点、确认、上下文、引用、思维链 |
| shadcn-svelte | `docs/src/lib/registry/ui/message-scroller/*`、`packages/primitives/src/lib/message-scroller/*` | Svelte 5 自动滚动实现 |
| shadcn-svelte | `docs/src/lib/registry/ui/trace/*`、`questionnaire/*`、`attachment/*`、`message/*` | Svelte 5 的轨迹、问卷、附件、消息结构 |
| shadcn-svelte | `docs/src/lib/registry/ui/` 下的 dialog、sheet、drawer、combobox、command、tooltip 目录 | 可访问浮层包装参照 |
| n8n | `packages/frontend/editor-ui/src/features/agents/agents-design-language.md` | 65/35、Build/Test、停止语义、弹窗与文案规范 |
| n8n | `.../features/ndv/runData/components/RunData.vue`、`RunInfo.vue`、`RunDataDisplayModeSelect.vue` | 运行数据多模式、Pin/编辑、运行信息 |
| n8n | `.../features/workflows/workflowDiff/*` | 同步画布版本对比与节点差异 |
| n8n | `.../features/workflows/workflowHistory/*` | 版本时间线与发布状态 |
| n8n | `.../features/execution/executions/components/ExecutionsFilter.vue` | 执行筛选抽屉与激活徽标 |
| n8n | `.../features/workflows/readyToRun/*` | 就绪检查提示 |
| dify | `web/app/components/workflow/header/checklist/*`、`header/index.tsx`、`header/test-run-menu.tsx` | 头部、发布检查、测试运行菜单 |
| dify | `web/app/components/workflow/panel/debug-and-preview/index.tsx`、`web/app/components/workflow/variable-inspect/` | 调试与预览面板、变量检查 |
| dify | `web/app/components/workflow/panel/version-history-panel/*` | 版本历史与操作 |
| dify | `web/app/components/workflow/goto-anything-search.ts`、`block-selector/`、`operator/add-block.tsx` | 节点搜索与添加 |
| dify | `web/app/components/workflow/panel/comments-panel/`、`web/app/components/workflow/comment-manager.tsx`、`web/app/components/workflow/collaboration/` | 节点评论与协作 |
| dify | `web/app/components/datasets/create/{stepper,step-one,step-two,step-three}/`、`hit-testing/index.tsx`、`modify-retrieval-modal.tsx` | 知识库摄取向导、召回测试与阈值配置 |
| langfuse | `web/src/features/traces/components/TraceDetailView/TraceDetailView.tsx`、`fns/getDetailTabs.ts` | Trace 多视图与标签 |
| langfuse | `web/src/features/traces/components/SessionTracePeek/SessionTracePeek.tsx`、`web/src/components/table/peek/README.md` | 非模态 Peek 契约与键盘导航 |
| langfuse | `web/src/features/traces/components/TraceTimeline/TraceTimeline.tsx` | 时间线瀑布 |
| langfuse | `web/src/components/table/*`（`table-view-presets`、`FilterToggleButton.tsx`、`data-table-toolbar.tsx`） | 保存视图、筛选、列/行高控制 |
| langfuse | `web/src/features/dashboard/*`、`dashboard-blocks/*` | 可配置仪表盘与 Widget 配方 |
| langfuse | `web/src/features/traces/components/IOPreview*`、`AdvancedJsonViewer*` | 输入输出查看器 |
| openhands | `src/components/features/conversation/conversation-tabs/conversation-tab-ids.ts`、`conversation-tab-nav.tsx`、`conversation-tab-content/*` | 会话右侧标签与懒加载 |
| openhands | `src/components/conversation-events/chat/event-message-components/event-group.tsx`、`event-group-summary.ts`、`scroll-anchoring.ts` | 事件分组摘要与滚动锚定 |
| openhands | `src/components/features/conversation/usage-panel/context-meter.tsx`、`compact-context-button.tsx`、`usage-panel.tsx` | 上下文水位、阈值、压缩入口、用量面板 |
| openhands | `src/components/features/conversation-panel/conversation-card/*`、`conversation-group-folder-list.tsx`、`conversation-sub-conversation-group.tsx` | 会话卡、文件夹、子会话分组 |
| openhands | `src/components/conversation-events/chat/event-message-components/decision-card.tsx`、`collapsible-thinking.tsx`、`task-tracking/*` | 决策卡、可折叠思考、任务跟踪 |
| openhands | `src/components/features/sidebar/sidebar-onboarding-checklist*.tsx` | 侧栏入门清单与版本 |

## 附录 C：wf-agent 现状证据索引

| 主题 | 文件 |
| --- | --- |
| 导航与中心 | `apps/web-app/src/lib/config/navigation.ts`、`lib/components/layout/AppShell.svelte`、`TopBar.svelte`、`StatusBar.svelte` |
| 页面壳与分栏 | `lib/components/layout/PageShell.svelte`、`PageHeader.svelte`、`PageState.svelte`、`SplitView.svelte`、`lib/layout/columns-budget.ts` |
| 设计令牌与变体 | `lib/ui/styles/tokens.css`、`lib/ui/components/variants.ts`、`docs/design-tokens.md` |
| 浮层原语 | `lib/ui/components/Dialog.svelte`、`Sheet.svelte`、`Tooltip.svelte`、`Combobox*.svelte`、`lib/ui/focus-trap.ts`、`lib/ui/floating.ts` |
| 聊天主链路 | `routes/chat/+page.svelte`、`lib/components/chat/ChatComposerBar.svelte`、`ComposerQueue.svelte`、`ComposerToolbar.svelte`、`ReasoningBlock.svelte`、`Transcript.svelte`、`TranscriptScroller.svelte`、`CompactionNotice.svelte`、`lib/chat/chat-session.svelte.ts` |
| 工具轨迹与检查器 | `lib/components/domain/ToolCallGroup.svelte`、`ToolCallCard.svelte`、`SessionInspector.svelte`、`lib/components/chat/ChatInspectorPanel.svelte`、`TreeSessionInspector.svelte` |
| 会话列表 | `lib/components/chat/ChatSessionRail.svelte`、`ChatSessionList.svelte`、`ChatSessionSheet.svelte`、`ChatSessionHeader.svelte` |
| 工作流画布与编辑 | `lib/components/domain/GraphExplorer.svelte`、`GraphCanvas.svelte`、`GraphExplorerToolbar.svelte`、`GraphExplorerSidePanel.svelte`、`AddNodeDrawer.svelte`、`TemplateEditPanel.svelte`、`templates/*`、`DefinitionCapabilities.svelte`、`lib/templates/template-edit-session.svelte.ts` |
| 执行与观测 | `routes/executions/+page.svelte`、`routes/executions/[id]/+page.svelte`、`lib/components/domain/ExecutionInspector.svelte`、`lib/config/execution-tabs.ts`、`routes/insights/+page.svelte`、`routes/dashboard/+page.svelte`、`routes/events/+page.svelte`、`routes/checkpoints/+page.svelte` |
| 知识库 | `routes/rag/+page.svelte` |
| 开发工作台 | `routes/ide/+page.svelte`、`routes/git/+page.svelte`、`routes/terminal/+page.svelte`、`lib/components/domain/ide/FileTree.svelte`、`lib/components/pty/PtyPanel.svelte`、`lib/stores/ide.svelte.ts`、`lib/git/workbench.svelte.ts` |
| 资源与设置 | `routes/resources/+page.svelte`、`routes/settings/+page.svelte`、`lib/settings/sections.ts`、`lib/components/layout/CommandPalette.svelte` |
| 工程护栏 | `apps/web-app/scripts/check-ui-conventions.mjs`、`scripts/check-i18n.mjs`、`package.json`、`docs/dev/web-app目录结构与测试布局规范.md` |
| 既有方案 | `docs/analysis/wf-agent前端UI-UX改进方案.md`、`docs/plan/frontend-remaining-limits.md`、`docs/plan/frontend-ui-consistency.md` |
> （注：部分内容由豆包 AI 生成）