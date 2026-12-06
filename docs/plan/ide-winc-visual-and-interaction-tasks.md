# IDE 页面视觉与交互对齐 winc：任务清单与修改方案

本文给出当前 `apps/web-app` 的 IDE 页面（含子组件）相对 `DEEIX-AI/winc` 的差异结论、完整任务清单与本次落地的修改方案。

分析对象：

- 当前项目：`apps/web-app`（SvelteKit 5 + Tailwind 4 + Monaco），IDE 入口 `src/routes/ide/+page.svelte`。
- 对比项目：`DEEIX-AI/winc`（分析时 `main` 分支），Rust + 自研 CPUI 的原生桌面编辑器，描述文件 `README.zh-CN.md`。

两者形态不同：winc 是单窗口、编辑器优先的原生桌面工作台；当前项目是 Agent 编排优先的浏览器控制台，IDE 只是其中一个路由。因此本方案只吸收 winc 的**视觉语言与交互纪律**，不复制桌面端专属能力（窗口红绿灯、系统级自绘、原生触摸手势），也不削弱当前项目在 Agent、执行、资源与可观测性上的优势。

已有一份同类文档 `docs/plan/web-frontend-winc-alignment-analysis-and-plan.md`，其阶段一至三已落地（IDE 状态栏、紧凑工具条、快速打开浮层、标签右键/溢出/重开、缩略图偏好、大纲视图、命令面板 `>` 模式、设置搜索、浮层动效）。本文与其是增量关系：**不重复建设已落地项**，聚焦其未覆盖且仍存在的差距。

## 一、结论与差距定位

### 1.1 winc 值得吸收的三类优势

| 类别 | winc 做法 | 当前项目现状 |
| --- | --- | --- |
| 视觉层次 | 浮岛式布局：画布之上悬浮侧栏卡片与编辑区卡片，`ISLAND_MARGIN/GAP=6`，`RADIUS_CARD=12`，统一描边与投影 | IDE 各面板是紧贴的整块，靠 1px 边框切分，缺少卡片浮起的层次 |
| 主题纪律 | 16 套 Palette；UI 与语法色同源、按对比度约束取色（正文 ≥7:1、次要 ≥4.5:1、语法色同明度同彩度仅拉开色相） | UI 由 `tokens.css` 的 HSL 语义令牌驱动，但 Monaco 写死 `vs`/`vs-dark`，语法色与 UI 主题割裂 |
| 动效节奏 | 成套动画常量（侧栏 200ms、树 160ms、标签 150ms、差异脉冲 600ms、弹窗 150/110ms）与统一三次缓出；失焦选中态用 `selection_inactive` | 仅少量关键帧（140ms/250ms/300ms）散落定义，选中态无激活/非激活之分 |

### 1.2 当前项目应保持的自身优势

IDE 状态栏、紧凑工具条、快速打开浮层、标签右键/溢出/重开、diff 行级标记、右侧历史面板、终端多会话、内容搜索、可编辑快捷键、大纲视图、完整国际化、移动端抽屉。**这些已在既有阶段落地，本次不改。**

## 二、完整任务清单

状态标记：`已落地（既有阶段）` / `本次落地` / `后续增强（本次不做）`。

### 2.1 工作台外壳

| 项 | 状态 | 说明 |
| --- | --- | --- |
| IDE 状态栏（分支/同步/变更/问题/光标/语言/缩进/行尾/编码/终端） | 已落地（既有阶段） | `IdeStatusBar.svelte` |
| 紧凑工具条（去大标题、图标按钮收敛） | 已落地（既有阶段） | `src/routes/ide/+page.svelte` |
| 快速打开浮层（`Mod+P`，文件模糊匹配、`:行:列`、`>` 命令） | 已落地（既有阶段） | `IdeQuickOpen.svelte` |
| 标签右键菜单、溢出切换、重开已关闭标签 | 已落地（既有阶段） | `FileEditor.svelte` |
| 缩略图偏好接入 Monaco | 已落地（既有阶段） | `MonacoEditor.svelte` |
| IDE 侧栏大纲视图 | 已落地（既有阶段） | `IdeOutlinePanel.svelte` |
| **IDE 面板浮岛化与视觉分层** | **本次落地** | 见 3.2 |
| 终端底部/右侧停靠与分屏 | 后续增强（本次不做） | 涉及面板停靠模型重构 |
| 编辑器分组与分屏标签组 | 后续增强（本次不做） | 需把单活动文件 store 扩展为 editor group |

### 2.2 视觉语言与主题

| 项 | 状态 | 说明 |
| --- | --- | --- |
| 亮/暗/跟随系统、密度、字号、surface 预设、accent 预设 | 已落地（既有） | `tokens.css` + `theme.svelte.ts` |
| 工作台轻量浮层动效与减少动效降级 | 已落地（既有阶段） | `app.css` |
| **Monaco 语法色/背景/选区与 UI 语义令牌联动** | **本次落地** | 见 3.1，解决主题割裂这一最大视觉断裂点 |
| **统一动画时长令牌** | **本次落地** | 见 3.3 |
| **选中态区分激活/非激活** | **本次落地** | 见 3.3 |
| 新增浮岛阴影令牌（明暗两套） | **本次落地** | 见 3.2 |
| 语法色按 OKLCH 同明度同彩度仅拉色相重排 | 后续增强（本次不做） | 需替换现有 `code-*` 色板，涉及全端一致性评估 |

### 2.3 交互纪律

| 项 | 状态 | 说明 |
| --- | --- | --- |
| 侧栏三视图（文件/搜索/大纲） | 已落地（既有阶段） | `+page.svelte` |
| 文件树：过滤、内联新建/重命名、拖拽上传、Git 装饰、右键菜单 | 已落地（既有） | `FileTree.svelte` |
| 标签拖拽排序、预览态、diff 标签 | 已落地（既有） | `FileEditor.svelte` |
| 外部文件变更探测（focus 时比对 hash） | 已落地（既有） | `+page.svelte` |
| 词级 diff、并排 diff | 后续增强（本次不做） | Monaco diff 自带行级，词级需 `\n` 内渲染策略 |
| LSP 跳转/引用、Vim 模式 | 后续增强（本次不做） | 需语言服务与模式引擎 |
| 搜索替换、排除/忽略规则、结果停靠 | 后续增强（本次不做） | `IdeSearchPanel.svelte` 现为只读搜索 |
| 单键文件树导航、键位预设导入 | 后续增强（本次不做） | 现有快捷键目录可编辑 |

## 三、本次修改方案

### 3.1 Monaco 主题与 UI 令牌打通

**问题**：`MonacoEditor.svelte:97,181` 与 `MonacoDiffEditor.svelte:86,169` 写死 `vs`/`vs-dark`。UI 随 preset/accent/密度/字号切换，编辑器语法色与背景却不跟随，形成明显断裂；自定义主题对 Monaco 完全无效。

**方案**：

1. 新增 `src/lib/ide/monaco-theme.ts`：
   - `readChannels()` 读取根元素的 HSL 通道令牌（`--code-*`、`--card`、`--card-foreground`、`--muted-foreground`、`--border`、`--state-selected`、`--state-hover`、`--popover`、`--brand` 等），按 `CUSTOM_THEME_TOKENS` 的 `N S% L%` 格式解析。
   - `hslToHex()` 将 HSL 转为 Monaco 需要的 `RRGGBB`（不含 `#`）。
   - `syncIdeTheme(monaco, theme)` 用 `monaco.editor.defineTheme()` 定义 `wf-ide-light` / `wf-ide-dark`：base 沿用 `vs`/`vs-dark` 并 `inherit: true`；`rules` 映射语法令牌（keyword/string/comment/number/type/function/delimiter 等）到 `--code-*`；`colors` 映射编辑器背景、前景、行号、光标、选区、行高亮、缩进参考线、折叠区、小地图、滚动条、括号匹配到对应语义令牌，选区与行高亮用带 alpha 的 `RRGGBBAA`。
   - 主题切换前调用 `applyTheme(theme)`，确保自定义主题与 preset 已写入根元素后再读取计算样式。
2. `MonacoEditor.svelte`：创建与主题切换改用 `syncIdeTheme()` 返回的主题名；切主题 effect 显式读取 `themePreset`/`accent`/`customTheme` 以建立响应式依赖，使预设与自定义主题变化也能触发重绘。
3. `MonacoDiffEditor.svelte`：同步上述改动，diff 两侧主题一致。
4. 失败回退：读取不到令牌时由 `fallback` 参数退回原色值，保证编辑器永不因主题解析失败不可用。

**验收**：切换亮/暗、切换 accent/preset、应用自定义主题时，IDE 编辑器与 diff 的语法色、背景、选区、行号色同步变化；`npm run check` 通过。

### 3.2 IDE 面板浮岛化与视觉分层

**问题**：IDE 主体 `bg-card` 整块铺满，侧栏/编辑区/历史栏靠 `border-r`/`border-l` 切分，画布色与卡面色相同，缺少 winc 的浮岛层次。

**方案**：

1. `tokens.css` 新增明暗两套 `--shadow-island`（轻投影 + 1px 内高光，明显弱于 `--shadow-popover`），用于常驻面板而非浮层。
2. `src/routes/ide/+page.svelte`：
   - 主体底色从 `bg-card` 改为 `bg-background`（画布），让卡片与画布有可见差值。
   - 侧栏 `aside`、编辑区 `section`、历史 `aside` 改为 `surface` 语义：`bg-card` + `rounded-lg` + `border` + `shadow-island`，并保留 `ResizeHandle` 作为卡片间分隔。
   - 顶部工具条保持 `border-b` 与画布对齐，状态栏保持贴底，不套岛。
   - 移动端抽屉保持原样（`bg-card` + `shadow-lg`），`max-md:hidden` 与抽屉逻辑不变。
3. `app.css` 的 `@theme inline` 注册 `--shadow-island`，使 Tailwind 生成 `shadow-island` 工具类。

**验收**：亮/暗两套主题下，侧栏、编辑区、历史栏与画布有清晰但不喧宾夺主的层次；拖拽分隔条、移动端抽屉、快速打开浮层行为不变。

### 3.3 动画令牌与焦点态

**问题**：`app.css` 的 `ide-pop-in 140ms`、`panel-enter 250ms`、`toast-enter 300ms` 等时长散落；选中态只有 `--state-selected` 一套，无失焦区分。

**方案**：

1. `tokens.css` 新增 `--state-selected-inactive`（亮：低饱和暖灰；暗：低饱和暖深灰），并加入 `CUSTOM_THEME_TOKENS` 与自定义主题校验白名单，使用户主题可覆盖。
2. `app.css`  `@theme inline` 注册该令牌；Monaco 的 `editor.inactiveSelectionBackground` 用它，diff 行高亮在失焦场景可选用。
3. 将三处关键帧时长收敛为令牌：`--motion-pop: 140ms`、`--motion-panel: 250ms`、`--motion-toast: 300ms`，统一使用 `--ease-out-expo` / `--ease-standard`；保留 `prefers-reduced-motion` 降级。
4. 同步更新 `docs/design-tokens.md`，补充新令牌说明（文档用中文）。

**验收**：动效时长集中可查；自定义主题可覆盖非激活选中色；减少动效偏好仍然生效。

## 四、约束与风险

- 遵守 `AGENTS.md`：代码、注释、日志、错误信息只用英文；文档用中文；注释不引用任何文档编号；不用 `unwrap`；不使用 `mod.rs`；新增依赖保持 DAG。
- 不破坏 URL 深链、会话级标签恢复、草稿恢复、移动端抽屉、后端不可达/无仓库/无打开文件等空状态。
- 所有改动集中在 `apps/web-app`，不改 Rust 侧，不影响 OpenAPI 契约与 i18n 键数量。
- Monaco 主题解析为纯前端计算，无网络请求，失败时回退原主题，风险可控。

## 五、验证计划

- `npm run check`：svelte-check 0 error / 0 warning。
- `npm run lint:i18n`：中英键数量一致。
- 变更文件 ESLint 与 Prettier 检查通过。
- `npm run build:preview`：构建成功。
- 逐项核对 3.1/3.2/3.3 的验收点。
