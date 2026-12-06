# wf-agent 页面布局与 UI/UX 改进方案

> 状态：已实施并通过验证（svelte-check 0/0、eslint 通过、prettier 通过、i18n 2220 keys 对齐、556 单元测试通过）
> 依据：以 Open WebUI（open-webui/open-webui）为参照的对比分析，聚焦于 Chat 页面与管理/设置界面。
> 约束来源：仓库根 `AGENTS.md`（代码与注释用英文、文档用中文、前端统一在 `apps/web-app`、SvelteKit + Tailwind v4）。

---

## 1. 背景与目标

wf-agent 与 Open WebUI 同为 SvelteKit + Tailwind 技术栈，但定位不同：wf-agent 是「Agent 执行工作台」，Open WebUI 是「通用聊天助手」。本方案在不牺牲 wf-agent 工程化优势（多栏工作台、执行可视化、语义色 token、无障碍）的前提下，补齐两块短板：

1. **新会话首屏的对话式引导**：当前空会话是一张冷冰冰的 `EmptyState` 卡片，缺少问候语与场景化入口。
2. **视觉柔和度**：消息气泡与管理卡片的观感偏「表格化、紧凑」，可适度柔化。

目标是提升第一印象与引导性，而非照搬 Open WebUI 的功能堆砌。

---

## 2. 完整任务清单

| 编号 | 任务 | 优先级 | 涉及文件 | 状态 |
|---|---|---|---|---|
| T1 | 新增对话式欢迎首页组件 `ChatWelcome.svelte`：品牌图标 + 问候语 + 场景化 starter 卡片网格，点击卡片直接发送 | P0 | `chat/ChatWelcome.svelte`（新增） | 已完成 |
| T2 | 空会话（无选中会话）时以欢迎首页替换 `EmptyState`，保留加载/错误态 | P0 | `chat/ChatTranscript.svelte` | 已完成 |
| T3 | 欢迎首页 i18n 文案（en/zh 双语片段） | P0 | `messages/fragments/chat.{en,zh}.json` | 已完成 |
| T4 | 消息气泡柔化：助手消息改为无边框 prose 风格、增大圆角；用户消息保留气泡但更圆润 | P1 | `domain/MessageBubble.svelte` | 已完成 |
| T5 | 消息操作按钮 hover-reveal，降低视觉噪声（保留键盘可达性） | P2 | `domain/MessageBubble.svelte` | 已完成 |
| T6 | 新增「暖色（warm）」主题预设，提供更温和的表面色调 | P1 | `ui/styles/tokens.css`、`stores/preferences.svelte.ts`、`routes/settings/+page.svelte`、`messages/fragments/pages.{en,zh}.json` | 已完成 |
| T7 | 增大留白评估：全局 `--card-pad` 调整 | — | `ui/styles/tokens.css` | **评估结论：不实施全局增大**（见 §4） |
| T8 | 将本方案与任务清单落入 `docs/plan/` | — | 本文件 | 已完成 |

> 未纳入本轮：会话文件夹/标签（需后端 API）、跨会话全局搜索（需后端聚合）、一键专注模式（需跨组件状态提升）。这些属于 P2 后续项，在本方案 §6 说明。

---

## 3. 修改方案

### T1/T2/T3 — 对话式欢迎首页

- 新增 `ChatWelcome.svelte`，仅在 `selectedId === null`（新会话且无历史）时渲染。
- 结构：居中对齐的品牌徽标（`sparkles`）、问候标题、引导副标题、场景化 starter 卡片网格（复用 `services/starters` 的 `listStarters`，带 locale 回退；后端不可用时回退到现有 i18n 建议）。
- 点击 starter 卡片调用 `controller.sendPrompt(content)` 直接发起一次可追踪的 agent 循环，并计入 starter 使用量（`recordStarterUsage`）。
- `ChatTranscript.svelte` 的空态分支：`selectedId === null` 时渲染 `ChatWelcome`；加载/错误态与「已有会话但无消息」的 `EmptyState` 保持原样。
- 全部文案通过 `t()` 读取 i18n，代码与注释保持英文，符合 `AGENTS.md`。

### T4/T5 — 消息呈现柔化与操作降噪

- 助手消息：`border-border bg-card` 改为 `border-transparent bg-transparent`，配合 prose 排版，更接近 Open WebUI 的「裸文本」观感，减少气泡堆叠感。
- 用户消息保留气泡但圆角由 `rounded-lg` 提升至 `rounded-xl`，更圆润。
- 工具消息（`role=tool`）维持等宽底色，不影响执行输出可读性。
- 消息操作按钮组默认 `opacity-0`，通过 `group-hover` 与 `group-focus-within` 显示；在触屏断点下始终可见，保证可达性。

### T6 — 暖色主题预设

- 在 `tokens.css` 新增 `:root[data-preset='warm']` 与 `.dark[data-preset='warm']` 的表面色 token（偏暖米白/深棕），复用既有 `data-preset` 机制，无需新增运行时逻辑。
- `ThemePreset` 联合类型与校验列表加入 `warm`；设置页预设下拉加入该选项；补齐 en/zh 文案。

---

## 4. 关于「增大留白」的评估与结论（重点）

> 用户要求：增大留白需考虑对功能呈现的影响，并确认是否合适。

### 现状

wf-agent 的留白由 token 体系集中控制：`--page-pad`、`--card-pad`、`--space-scale`、`--nav-row-h` 等（`tokens.css`），并已提供三档密度偏好 `compact(0.92) / default(1) / comfortable(1.08)`（`preferences.svelte.ts` 的 `DENSITY_SCALE`）。用户可通过设置页的密度选项自行调节整体留白。

### 若全局增大留白的影响面

| 影响对象 | 具体影响 | 是否可接受 |
|---|---|---|
| Chat 四栏布局 | 会话轨、检查器、主对话区同时变宽留白，主对话可见内容减少 | 否，削弱工作台信息密度 |
| 设置页表单 | 大量 Switch/Select/输入行（约 1400 行页面）行高与间距被拉大，同屏可配置项减少 | 否，降低配置效率 |
| 数据表/会话列表 | `DataTable`、`NavList` 行高由 `--nav-row-h` 控制，增大后单屏条目减少 | 否，影响扫描效率 |
| 消息气泡 | 每条消息的内边距增大，长对话中可见轮次减少 | 否，影响阅读连贯性 |

### 结论

**不实施全局留白增大。** 理由：

1. wf-agent 是开发者工作台，信息密度是其功能特性而非缺陷；Open WebUI 的宽松感来自「单栏 + 消费级产品」定位，直接套用会损害工作台效率。
2. 项目已内置 `density` / `--space-scale` 机制，用户可以按偏好选择 `comfortable` 获得更大留白——这是比硬编码全局放大更合适的设计。
3. 改进应聚焦「低密度引导区」：仅在新增的欢迎首页使用宽松留白（`py-10`、卡片 `gap-3`、`max-w-3xl` 居中），既改善第一印象，又不影响任何功能区的呈现密度。

即：**局部增大（欢迎首页）= 合适；全局增大 = 不合适，不实施。**

---

## 5. 验证与风险

- 验证：`npm run check`（svelte-check）、`npm run typecheck`、`npm run lint`、`npm run test`（在 `apps/web-app` 下）。i18n 需 `npm run gen:i18n` 使新增 key 进入 `#paraglide` 类型。
- 风险点：
  - Svelte 5 runes 语法须与现有组件一致（`$state`/`$derived`/`$props`）。
  - 新增 i18n key 必须 en/zh 对齐，否则 `merge-fragments.mjs` 校验失败。
  - `warm` 预设须同步类型联合、校验列表、下拉选项与文案，避免类型错误。
- 回滚：所有改动以单个 git patch 交付，可 `git apply -R` 撤销。

---

## 6. 后续项（本轮不实施）

| 项 | 原因 | 建议 |
|---|---|---|
| 会话文件夹/标签 | 需后端 API 与数据模型支持，超出纯前端改动范围 | 单列后端 + 前端联动任务 |
| 跨会话全局搜索 | 需后端聚合接口 | 接入现有 `CommandPalette` 的数据源 |
| 一键专注模式 | 需跨组件状态提升与快捷键注册 | 基于 `preferences` 新增 `focusMode` 字段统一控制 |
