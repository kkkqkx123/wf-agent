# wf-agent 前端改进方案：借鉴 PI-Desktop 的布局、UI 与 UX 设计

## 1. 背景与目标

- 分析对象：`wf-agent/apps/web-app`（SvelteKit + Svelte 5 runes + Tailwind CSS 4，纯客户端 SPA，17 个页面）。
- 参考对象：`PI-Desktop/apps/desktop`（React 19 + Electron + Tailwind CSS 4 + Zustand，以 AI 编程会话为中心的桌面工作台，视觉基线参考 Codex 桌面端）。
- 目标：识别 wf-agent 在页面布局、UI 设计、UX 交互上可借鉴 PI-Desktop 的具体设计，给出可落地的改进方案。
- 约束（遵循 `wf-agent/AGENTS.md`）：
  - Tokens first：颜色、圆角、阴影、字阶、层级、图标尺寸一律走语义 token 或共享工具类，新 token 必须同时定义明暗两值并登记到 `docs/design-tokens.md`。
  - 重复 class 组合沉淀为共享 atom 或 `variants.ts` 的 class builder，并视情况为 `scripts/check-ui-conventions.mjs` 增补规则。
  - 方案不含完整代码片段，仅描述意图与落点；实现阶段代码与注释使用英文。
  - 每项改动需通过 `npm run lint:ui`、`npm run lint:i18n`、`npm run check`。
  - 项目处于开发期，无需考虑向后兼容，允许直接重构不合理结构。

## 2. 现状评估摘要

wf-agent 前端基础已较成熟，改进应建立在现有体系之上，而非推倒重来：

**已有优势（保持）**

- 统一 `AppShell` / `PageShell` / `PageState` / `SplitView` 页面骨架；设计 token 覆盖面完整，且 Cytoscape、Monaco 均有主题桥接。
- 流式输出有分帧合并、断线续传；Transcript 有虚拟滚动、跟随/脱离跟随、消息深链。
- 图编辑有撤销/重做、编辑锁、大图折叠策略；快捷键有声明式目录。

**主要短板（本方案重点）**

1. 布局：三列宽度是"固定偏好 + 简单断点"，缺少空间不足时的让位策略；移动端聊天失去会话切换入口；Sheet 宽度未按视口收敛。
2. 真实性：多个用户可见设置未接线（固定检查器、减少动态效果、跟随流、快捷键覆盖需刷新），若干按钮仅弹 toast 的假交互。
3. 可访问性：命令面板、InstancePicker、Mention 等缺少统一 combobox 语义与键盘模型；浮层实现不统一。
4. 主题覆盖缺口：xterm 仅识别明暗；`MessageBubble` 使用固定 Tailwind 色；存在未定义的 `text-error`；warm preset 首屏恢复遗漏。
5. 体验细节：会话切换重建整页导致闪白；Composer 增高遮挡内容；设置项无法从全局搜索直达。

## 3. 可借鉴设计总览

| # | 借鉴点 | PI-Desktop 实现位置 | wf-agent 落点 |
|---|--------|--------------------|----------------|
| 1 | 三列宽度预算算法（主内容优先、右侧先让位、再折叠左侧） | `apps/desktop/src/lib/work-panel-resize.ts:128-214` | `lib/components/layout/AppShell.svelte`、`SplitView.svelte` |
| 2 | 聊天正文/空状态/Composer 共享同一阅读宽度轴 | `packages/shared/src/chat-content-width.ts`、`styles/chat-shell.css:42-60` | `lib/components/chat/` 各容器 |
| 3 | Composer 真实高度发布为 CSS 变量，管理底部留白与渐隐 | `components/Composer.tsx:582-604`、`styles/chat-shell.css:216-300` | `ChatComposerBar`、`TranscriptScroller` |
| 4 | 有界 LRU 保留最近会话视图（暖切换、不闪白） | `lib/session-panes.ts`、`components/SessionPane.tsx:70-103` | `routes/chat/+page.svelte` |
| 5 | 统一搜索/命令面板：会话、页面、设置、命令聚合，设置可深链到行 | `components/SearchDialog.tsx:114-535` | `lib/components/layout/CommandPalette.svelte` |
| 6 | 设置行级深链 + 滚动定位 + 短暂高亮 | `features/settings/SettingsPage.tsx:238-354` | `routes/settings/+page.svelte` |
| 7 | 流式阅读位置管理：状态条固定高度、嵌套滚动区独立跟随 | `features/chat/transcript/hooks/useTranscriptScroll.ts:407-525` | `TranscriptScroller`、`LinearStreamTail` |
| 8 | 工具/文件改动卡"摘要先行、详情按需展开"（design-demos 十方案） | `design-demos/edit-tool-node-10/`、`components/ReviewChangeCard.tsx:142-269` | `ToolCallCard`、IDE diff 列表 |
| 9 | Toast 计时暂停、去重、限量、分角色 ARIA、锚定主内容区 | `components/Toast.tsx:33-230` | `lib/stores` toast 模块与 `Toaster` |
| 10 | 会话 minimap：按用户回合导航 | `components/ConversationMinimap.tsx` | `Transcript` 侧缘 |
| 11 | 版本化 onboarding，要求真实动作完成教学 | `features/startup/app-overlay-model.ts:21-56` | `routes/start/+page.svelte` |
| 12 | 空状态首页直接承载第一步任务（工作区切换 + 完整 Composer） | `components/ChatSurface.tsx:169-223` | `ChatWelcome`、`/start` |
| 13 | 应用壳不可选、文档区可选；滚动条按需显现 | `styles/base.css:1-36,126-160` | `app.css` |
| 14 | 工具条拥挤用 container query 逐级降级 | `styles/responsive.css:17-87` | `ComposerToolbar`、`TopBar` |
| 15 | 少边框、靠表面色阶分层的视觉语言 | `styles/tokens.css:119-131` | `tokens.css` 表面体系 |
| 16 | 统一动效时长（150/200/300ms）与 reduced-motion 卸载语义 | `styles/tokens.css:267-279`、`styles/responsive.css:89-177` | `tokens.css` 动效区、`app.css` |

## 4. 分领域改进方案

### 4.0 前置：清理自身真实性问题（不依赖借鉴，优先执行）

借鉴新设计之前，先消除"看起来能用、实际没接线"的交互，否则新设计会把缺陷一并放大：

1. **接线或移除未生效偏好**：
   - `preferences.inspectorPinned` 已定义（`lib/stores/preferences.svelte.ts:113-117`）但 `SplitView.svelte:63-68` 不读取；将其纳入停靠判断，且无检查器的页面隐藏 TopBar 检查器按钮。
   - `behavior.reduceMotion`（`lib/stores/behavior.svelte.ts:10-14`）目前无消费者；合成"系统偏好 + 用户覆盖"的响应式 motion preference，统一喂给 CSS、Transcript 滚动、GraphCanvas 的 `zoomTo/panTo`（当前固定 250/200ms，`GraphCanvas.svelte:712-746`）及 Monaco。
   - `behavior.streamFollow` 接入 `TranscriptScroller` 的跟随判定。
2. **快捷键覆盖响应式生效**：`lib/shortcuts/settings.ts:12-41` 目前仅在注册时读取一次（`AppShell.svelte:74-117`）；改为响应式 override store 并统一重注册，TopBar/HelpModal 的键帽文案改为读取当前平台与覆盖值，消除硬编码 `⌘K`。
3. **Composer 队列按会话隔离**：队列目前是单一字段（`composer-draft.svelte.ts:55-60`），且空闲即自动发送（`Composer.svelte:205-208`），切会话后存在误发风险；队列应并入 per-session 草稿状态。此项优先级高于一切视觉改进。
4. **清理假交互**：Events Operations 四个按钮（`routes/events/+page.svelte:351-385`）、Insights SQL 不参与查询（`routes/insights/+page.svelte:192-197`）、"Open Report" 无目标、消息点赞仅 toast（`chat-session.svelte.ts:834-837`）。建立"能力可用性"约定：未实现功能禁用并说明、隐藏或明确标注，不制造已生效的错觉。
5. **图编辑器两处高危交互**：E 键被 read-only guard 拦截无法进入编辑（`canvas-shortcuts.ts:115-121` 与 `GraphExplorer.svelte:623-654` 逻辑矛盾）；编辑模式单击边即删除（`GraphCanvas.svelte:873-877`）应改为先选中、Delete/菜单删除。

### 4.1 页面布局

**A. 引入"宽度预算"布局算法（借鉴 #1）**

- 将 AppShell 三列（Sidebar / 主内容 / Inspector）的宽度决策抽成纯函数：输入容器宽度、侧栏偏好宽度、检查器偏好宽度，输出三列实际宽度与折叠状态。
- 让位顺序：先压缩检查器 → 检查器转 Sheet → 折叠 Sidebar 为图标 Rail；主内容区设硬下限，任何情况下不被挤没。
- 区分"用户偏好宽度"与"当前被压缩宽度"，拖拽持久化只写偏好值；该纯函数可直接单测，与 `vitest.config.ts` 现有测试体系契合。
- 同步修复 `SplitView.svelte:165-174` 把桌面像素宽度直接传给 Sheet 的问题：Sheet 宽度取偏好值与视口宽度的较小者，窄屏直接全屏。

**B. 统一聊天阅读宽度轴（借鉴 #2）**

- Transcript、ChatWelcome、ChatComposerBar 共享同一组内容宽度 token，消除"正文限宽、输入框另一宽度"的割裂；宽度值进入 `tokens.css` 并登记文档。
- 宽屏下可提供拖宽手柄，键盘可调、双击恢复默认（参考 `ConversationWidthHandles.tsx:123-237` 的交互清单，不复制实现）。

**C. Composer 高度感知布局（借鉴 #3）**

- 用 ResizeObserver 把 Composer 实际高度发布为 CSS 变量；Transcript 底部 padding、"回到底部"按钮位置、浮动操作区均消费该变量。
- 内容进入 Composer 区域时用 mask 渐隐而非实色遮挡带；多行输入、附件、排队消息增高时不再盖住最后一条回复。

**D. 会话暖切换（借鉴 #4）**

- 聊天页保留最近 2–3 个会话的组件实例，非活动实例 `inert` + 隐藏并暂停其流式自动滚动与昂贵观察任务；切换时保留 DOM、滚动位置与行窗口，消除重建闪白。
- 必须设上限并处理工作区切换（`+layout.svelte` 的 `scopeRev` 重建语义保持不变）。

**E. 移动端核心流程补齐**

- 聊天页在 `lg` 以下提供会话 Rail 的 Sheet 入口（当前 `ChatSessionRail.svelte:102-121` 直接隐藏，移动端无法搜索/切换会话）。
- TopBar 操作区在窄屏收纳为"更多"菜单（`TopBar.svelte:70-101`），借鉴 #14 的逐级降级：先省文字、再合并按钮，命中区域不缩小。
- AppShell 的 `h-screen` 改为动态视口高度策略（dvh 加回退），消除移动浏览器地址栏伸缩导致的跳动。
- 快捷键设置行（`ShortcutsSettings.svelte:107-137`）允许窄屏换行。

### 4.2 UI 设计

**A. 视觉语言：色阶分层、克制边框（借鉴 #15）**

- wf-agent 已有完整表面 token，可借鉴 PI-Desktop"交互 chrome 单色、语义信息才着色"的原则做一轮审视：普通流内卡片优先用表面色阶区分，边框保留给浮层与真正需要分隔的区域；状态色继续由 `StatusBadge` 等共享组件双编码（图标 + 文本）。
- 此项为渐进式视觉收敛，逐页面进行，不做一次性全局换皮。

**B. 动效体系统一（借鉴 #16）**

- 现有 `motion-pop/panel/toast` 基础上补齐统一时长档（fast/normal/slow）与进入 ease-out、退出 ease-in 的约定，写入 token 文档。
- 借鉴其 reduced-motion 处理细节：依赖 `animationend`/transition 结束回调卸载的元素，在减弱动效时使用极短时长而非直接 `none`，避免退出逻辑失效；与 4.0 的用户级 motion preference 合并落地。

**C. 主题覆盖缺口修复**

- xterm：将 `TerminalInstance.svelte:382-395` 的四组硬编码颜色改为读取 ANSI/表面语义 token，与 Monaco、Cytoscape 一样跟随 preset/accent/自定义主题。
- `MessageBubble.svelte:276-284` 的 `text-emerald-500/text-amber-500` 改走 success/warning token；三处未定义的 `text-error`（`TreeBranchBar.svelte:89-96`、`TreeSessionInspector.svelte:372`、`ConversationSessionDetail.svelte:93`）改用 destructive。
- 首屏脚本 `app.html:21-27` 补上 warm preset；`QuickSettings.svelte:29-39` 与完整 Appearance 的 preset 列表对齐，并去除 Appearance 中 Select 与按钮组的重复控制（`AppearanceSettings.svelte:121-143`）。
- 为 `check-ui-conventions.mjs` 增补规则：拦截固定 Tailwind 状态色、未定义色类、手写 `shadow-lg`（如 `routes/ide/+page.svelte:761,777`）。

**D. 文本选择与滚动条（借鉴 #13）**

- 工作台 chrome（侧栏、顶栏、按钮区）禁止误选，聊天正文、代码、输入区恢复选择；滚动条在 hover/focus/滚动时显现。仅应用于应用工作台区域。

### 4.3 UX 交互

**A. 命令面板升级为统一搜索表面（借鉴 #5，P0）**

- 聚合导航、会话、文件、执行、设置项、命令；结果分组，会话可按时间分桶；设置命中直达 `/settings?section=x&row=y`。
- 状态模型区分加载中 / 加载失败（可重试）/ 真空结果，当前三者混淆（`CommandPalette.svelte:56-141`）。
- 键盘与鼠标共享 active 项，方向键移动后 `scrollIntoView`，查询变化重置 active。
- 可访问性按 combobox 模式补齐：输入 `role=combobox` + `aria-controls` + `aria-activedescendant`，结果 `listbox/option`。

**B. 建设统一 Combobox 原语（P0，支撑多处）**

- 将命令面板、InstancePicker（`InstancePicker.svelte:155-297` 无方向键模型）、Mention（`ComposerMentionPicker.svelte:36-90` 缺 option role）、Slash 命令、IDE Quick Open、Add Node 的选择交互统一到同一原语，键盘、ARIA、滚动跟随只实现一次。
- 顺带修复 `ComposerEditor.svelte:68-71` 用全局 `document.querySelector('[aria-current="true"]')` 可能选中 Sidebar 链接的问题，改为组件内作用域查询。

**C. 设置系统增强（借鉴 #6）**

- 设置项支持 URL 行级深链，进入时滚动定位并短暂高亮；与命令面板的设置命中联动。
- 长说明收进 HelpIcon，实时值才永久显示，降低视觉噪音。
- 统一保存作用域：Retention 目前独立于 `behavior.dirty`（`ServerSettings.svelte:38-95` 对比 `routes/settings/+page.svelte:44-48`），导致未保存拦截与顶部保存按钮都覆盖不到它，需合并 dirty/save 模型。
- Notifications 分区补充真实通知偏好或更名，名实相符。
- 导入导出补齐遗漏字段（themePreset、accent、customTheme、editor 配置等，`PortabilitySettings.svelte:30-53` 对比 `preferences.svelte.ts:52-77`），或明确标注导出范围。

**D. 流式阅读体验对齐（借鉴 #7）**

- 运行状态条预留固定高度，避免 starting/streaming/tool-running 等状态切换推走正在阅读的内容。
- 工具输出嵌套滚动区独立遵循"接近底部才跟随"。
- 展开/折叠工具卡与 reasoning 时保持标题阅读位置。
- Tree 会话流尾对齐线性流能力：`TreeStreamTail.svelte:33-46` 目前只有工具名 chip，应复用 ToolCallCard 的展开输入输出、失败详情、耗时与终态呈现，消除执行器之间的体验断层。

**E. 工具/改动卡信息层级（借鉴 #8）**

- 采用 design-demos 方向 01（行内摘要行）作为默认：状态戳 + 可点击路径 + 增删计数 + 运行态在一行内，路径点击与展开点击是两个独立目标；展开后再加载完整 diff。
- 批量改动场景参考方向 04（折叠改动组）或 09（文件台账）；减少上下文切换场景参考方向 10（内联 Peek，Esc 收起）。
- 状态沿用字母 + 颜色双编码，不只靠红绿。

**F. Toast 体系升级（借鉴 #9）**

- hover/键盘 focus 暂停计时；同消息去重；限制堆叠数量；错误保留更久；按 info/success/warning/error 分 ARIA role；body 级 portal 保证高于 Dialog；复杂布局中锚定主内容区而非整个视口。

**G. 导航与引导（借鉴 #10、#11、#12，P1/P2）**

- 会话 minimap：以用户回合为锚点的短 dash 导航，内容溢出时出现，hover 预览、点击跳转，尊重 reduced-motion；Dock 式放大为可选增强。
- onboarding 版本化：新用户先完成必要配置，老用户只看新增能力；快捷键教学检测真实按键；与 `/start` 页现有引导整合。
- 聊天空状态直接承载第一步任务：保留工作区切换与完整 Composer；统一 Starter 加载入口，消除 `ChatWelcome.svelte:36-57` 与 `ChatComposerBar.svelte:70-118` 的重复请求与规则不一致。

### 4.4 可访问性与浮层原语（横向地基，随上述改动同步落地）

1. 折叠 Sidebar 链接补 `aria-label`（`Sidebar.svelte:129-143`，图标本身是 aria-hidden）。
2. Tooltip 生成 id 并与触发器 `aria-describedby` 关联（`Tooltip.svelte:90-103`）；禁用按钮不能用 `pointer-events-none` 使其原因不可达（`variants.ts:6-7` 与 `GraphExplorerSidePanel.svelte:227-240`），改为可聚焦的禁用态 + 说明。
3. `Segmented` 用 `$props.id()` 生成实例前缀，替换全局固定 id（`Segmented.svelte:49-70`），Inspector 面板 id 同理。
4. ContextMenu 方向键移动真实焦点、Enter 执行选中项、关闭恢复焦点（`ContextMenu.svelte:33-62`）。
5. 自制浮层（`ExecutionGraphFocus`、`TreeCanvas` 展开层、`ImageLightbox`、IDE 移动抽屉、`AddNodeDrawer` anchored 模式）统一收敛到共享 Dialog/Sheet 的 focus trap、初始焦点、焦点恢复、Escape 层级与动效；`ExecutionGraphFocus` 不再借用 `z-toast` 层级。
6. 画布键盘模型：GraphExplorer root 与 GraphCanvas 提供可聚焦入口，否则 bare-key 快捷键无可靠焦点；`role=application` 承诺过高，二选一——补齐完整键盘导航与读出模型，或降级并提供同步的节点列表视图。连接端口 12px 命中区扩大，关键手势提供触摸替代。

## 5. 不建议照搬的部分

1. **自定义 navStack 路由**：wf-agent 已有完善的 URL 参数体系（`lib/utils/route.ts:34-105`），只借鉴"后退/前进恢复会话"的体验，用真实 URL 与 SvelteKit 路由实现。
2. **Electron 特有机制**：窗口控制、托盘、全局快捷键、原生菜单、vibrancy、traffic lights 几何等无 Web 对应物；可保留"保存布局偏好、空间不足时核心内容不消失"的思想。
3. **React/Zustand 代码形态**：迁移的是 slice 边界、纯函数与状态转换思想；wf-agent 继续用 runes class store 与页级 controller，不引入第二个大 store。
4. **桌面固定最小宽度**：450px 主栏等桌面数值不搬到移动端，窄屏退化为单栏 + drawer。
5. **任意插件 CSS 注入**：Web 上仅考虑受信任、白名单化的 theme pack 或限定变量覆盖，不开放不可信样式注入。
6. **SSR 假设差异**：PI-Desktop 大量直接访问 window/document 的写法不可照搬，wf-agent 相关逻辑留在 onMount/action/browser 分支，主题首屏脚本维持 app.html 方案。

## 6. 分阶段实施路线

**P0（地基与真实性，优先）**

- 4.0 全部真实性问题（队列隔离、偏好接线、假交互清理、图编辑高危交互）。
- 4.1-A 宽度预算 + Sheet 宽度收敛；4.1-C Composer 高度感知。
- 4.3-A/B 统一 Combobox 原语 + 命令面板升级；4.4 浮层与 ARIA 地基。
- 4.2-C 主题缺口修复 + lint 规则增补。

**P1（核心体验差异化）**

- 4.1-D 会话暖切换；4.1-B 阅读宽度轴；4.1-E 移动端会话入口与 TopBar 收纳。
- 4.3-D 流式阅读位置细节 + Tree/线性流对齐；4.3-E 工具卡摘要先行；4.3-F Toast 升级。
- 4.3-C 设置深链、保存模型统一、导入导出补全。

**P2（质感与引导）**

- 4.2-A/B 视觉收敛与动效统一；4.2-D 文本选择与滚动条。
- 4.3-G minimap、版本化 onboarding、空状态首页整合。

**验收要求（每个阶段）**

- `npm run lint:ui`、`npm run lint:i18n`、`npm run check` 全绿；新纯函数（宽度预算等）配单元测试。
- 新 token 明暗双值并更新 `docs/design-tokens.md`；preview 模式（`vite --mode preview`，fixtures 驱动）逐页走查明暗两主题。
- 键盘-only 走查命令面板、设置、聊天、图编辑主流程；`prefers-reduced-motion` 与用户级减少动效分别验证。

## 7. 总结

PI-Desktop 最值得 wf-agent 借鉴的不是某个页面，而是四条设计思想：

1. **布局是可测试的预算算法**，主内容永远优先，而非固定网格加断点。
2. **阅读位置归用户所有**：不推走正在阅读的内容、不让 Composer 遮挡回复、不让会话切换闪白。
3. **搜索与设置是一个系统**：统一入口、行级深链、状态分明。
4. **原语承载可访问性**：键盘、焦点、portal、视口收敛只做一次，业务组件不各自补救。

配合 wf-agent 先清理自身"未接线偏好与假交互"的前置阶段，上述方案可在不破坏现有 token 体系与组件约定的前提下，分三个阶段落地。
