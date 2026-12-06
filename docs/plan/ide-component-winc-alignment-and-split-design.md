# IDE 组件视觉对齐 winc 与分屏实现方案

> 目标：以 winc（Rust + GPUI 自绘编辑器）的成熟设计为对齐对象，逐组件收敛当前 Web IDE 的视觉与交互差距；修复文件树 hover 布局抖动；完成编辑器分屏（editor group / pane）的设计与代码实现。
>
> 本文遵循 `AGENTS.md`：文档用中文；代码、注释、日志用英文；注释不引用文档编号；禁用 `unwrap` 语义的不可恢复路径；依赖保持 DAG。
>
> 与既有文档的关系：`web-frontend-winc-alignment-analysis-and-plan.md` 的阶段一至三（状态栏、快速打开浮层、标签右键、大纲、设置搜索）已落地；`ide-winc-visual-and-interaction-tasks.md` 已落地 Monaco 主题打通、浮岛分层、动画/焦点态令牌。本文聚焦**仍未解决且本轮已完成**的两块：逐组件视觉细化（含文件树抖动）与分屏。

## 一、对齐原则

winc 的优势分两类，需区别对待：

- **形态红利**（原生窗口、CPU 自绘阴影、系统动画）：Web 端无法 1:1 照搬，只借鉴其设计语言。
- **设计纪律**（浮岛分层、稳定布局、分段控件、对比度约束、动画节奏、焦点态区分、窗格模型）：可完整迁移，是本轮对齐重点。

一条贯穿全局的规则：**交互态切换不得改变布局几何**。凡是 hover / focus 时出现的元素，都必须预留位置或用绝对定位浮层承载，只切换 `opacity`/颜色，不切换 `display`、不新增占据文档流的高度。

## 二、逐组件差距与对齐实现

| 组件 | 当前问题 | winc 做法 | 本轮处理 |
|---|---|---|---|
| 文件树行 | hover 出现重命名/删除按钮时，把行从约 22px 撑到 36px，上下条目跳动；文件名因按钮占位被挤压，截断位置变化 | 树行固定高度，操作按钮是覆盖在行右侧的浮层，不参与排版 | **已修复**：行固定 `h-[var(--ide-tree-row-height)]`（28px），操作按钮绝对定位 `absolute right-1 top-1/2 -translate-y-1/2`，用 `opacity` + `group-hover` 切换；文件/文件夹按钮预留 `pr-14`，文字截断不再抖动 |
| 文件树缩进 | 层级靠 `border-l` + `ml`，与浮岛风格基本一致 | 同样用缩进引导线 | 保持，属已对齐项 |
| 标签栏 | 标签为独立药丸；hover 时按钮占位会改变宽度 | 标签紧凑、关闭按钮浮层化 | 分屏阶段标签栏已改为按 pane 渲染；关闭按钮维持紧凑 `IconButton` |
| 分段控件 | 文字标签、无图标与快捷键提示 | 图标 + 快捷键提示、可折叠 | 保持文字标签（信息更明确），动画时长已统一为令牌 |
| 快速打开 / 搜索 | 居中模态 | 右上角悬浮卡片 | 既有阶段已落地，保持 |
| 终端 | 仅底部停靠 | 底部/右侧、可最大化 | 保持（重项，独立排期） |
| 状态栏 | 与 winc 信息项接近，紧凑单行 | 对等 | 已对齐，保持 |
| 编辑器 | 语法色曾与 UI 主题割裂 | UI 与语法色统一在一张表 | 上一轮已打通 Monaco 主题与令牌，保持 |
| 分屏 | 仅单编辑器视图 | 多窗格（pane）：拆分、合并、拖动、焦点切换 | **本轮实现**：见第四节 |

### 文件树抖动：根因与修复细节

- 根因文件：`FileTree.svelte` 行渲染。
- 原实现：操作按钮容器为 `hidden … group-hover:flex`。`IconButton compact` 的高度取 `--control-h-sm`（28px），远大于行内图标（14px）。hover 时按钮进入文档流，把行内容高度从约 22px 撑到 36px（含 `py-1`），下方所有行整体下移；同时 `flex-1 truncate` 的文件名被按钮挤压，截断位置变化，形成"上下条目变动"的观感。
- 附带问题：`--ide-tree-row-height`（28px）此前虽定义却从未用于固定行高。
- 修复：
  1. 行容器加 `relative` 与固定高度 `h-[var(--ide-tree-row-height)]`，去掉纵向 `py-1`。
  2. 操作按钮容器改为 `absolute top-1/2 right-1 -translate-y-1/2`，默认 `opacity-0 pointer-events-none`，hover / `group-focus-within` 时切换为可见与可交互，加 `transition-opacity duration-150`。
  3. 文件/文件夹主按钮加 `pr-14`，为浮层预留稳定空间，文字截断不再随 hover 变化。
  4. 浮层加 `bg-[hsl(var(--card))]`，避免下方文字透出。

## 三、分屏设计

### 3.1 模型：文档池 + 视图窗格

沿用 winc 的核心抽象——**文档全局唯一，窗格只是视图**：

- `tabs` / `diffs` 仍是全局唯一的文档池，负责内容、dirty、hash、保存与 Monaco model 生命周期。
- 新增 `IdePane`：一个视图窗格，持有 `tabPaths`、`diffKeys`、`activePath`、`activeDiffKey`（均为对文档池的引用）与布局权重 `size`。
- Monaco model 按 path 唯一，因此同一文件在多个 pane 中打开时共享同一份内容与撤销栈，编辑实时同步——与 winc 的文档/窗格分离一致。

关键兼容手段：把 `activePath` / `activeDiffKey` 从普通 `$state` 字段改为**读写焦点 pane 的 getter/setter**。这样状态栏、大纲、快捷键、外部变更探测、gutter 等所有既有消费者无需改动，自动跟随焦点 pane。

### 3.2 生命周期同步（不变量）

文档池变动时，所有 pane 的引用必须同步，避免出现悬空指针：

| 文档操作 | pane 同步 |
|---|---|
| 打开文件 / 切换标签 | `setPaneActive` 把 path 加入目标 pane 的 `tabPaths` 并设为活动 |
| 预览标签被替换 | `dropPathsFromPanes` 移除旧 path |
| 淘汰超限标签 | `dropPathsFromPanes` |
| 关闭标签（含强制） | `dropPathsFromPanes` |
| 删除工作区文件 | `closePaths` 中 `dropPathsFromPanes` |
| 重命名 | `retargetPanes` 改写所有 pane 的 `tabPaths` / `activePath` |
| 打开 / 关闭 diff | `setPaneActiveDiff` / `dropDiffsFromPanes` |
| 重命名导致 diff key 变化 | `retargetDiffPanes` 改写 `diffKeys` / `activeDiffKey` |

每个 pane 的 `activePath` / `activeDiffKey` 在被移除后自动回退到该 pane 的第一个剩余标签。

### 3.3 交互

- **拆分**：标签栏右侧提供"向右拆分""向下拆分"按钮；快捷键 `Mod+\`、`Mod+Alt+\`。新 pane 复制当前活动文件（与 winc `split_editor` 一致），成为焦点 pane；与原 pane 平分布局权重。
- **焦点**：点击 pane 内标签或编辑器（`onfocusin`）即聚焦该 pane；全局文件级操作随之作用于它。
- **调尺寸**：pane 之间为可拖动 `ResizeHandle`（键盘可操作、双击复位），调整相邻两 pane 的权重比。
- **合并**：标签栏"关闭编辑器组"按钮、快捷键 `Shift+Mod+w`。仅移除 pane 视图，不强制关闭其文档（文档留在池中，可重新打开）；最后一个 pane 不可关闭。
- **上限**：最多 4 个 pane。

### 3.4 已知简化

- 多 pane 打开同一文件时共享 view state（光标/滚动），未做 per-pane 视图状态隔离；内容共享是正确的，视图状态隔离留作后续增强。
- `diffOverflow` 与 gutter 标记只对焦点 pane 生效（非焦点 pane 传空），避免串扰。
- 尚未实现"拖动标签到窗格边缘拆分""标签跨 pane 拖移"，属 winc 的完整 pane 交互，独立排期。

## 四、本轮代码改动清单

| 文件 | 改动 |
|---|---|
| `stores/ide.svelte.ts` | 新增 `IdePane` / `IdeSplitAxis`；`activePath`/`activeDiffKey` 改为焦点 pane 代理；`panes`/`focusedPaneId`/`splitAxis`；`focusPane`/`splitPane`/`closePane`/`closePaneTabs`/`resizePane`/`resetPaneSizes`/`setPaneActive`/`setPaneActiveDiff`；`dropPathsFromPanes`/`dropDiffsFromPanes`/`retargetPanes`/`retargetDiffPanes`；在 tab/diff 全生命周期同步 pane；`moveTab` 同步 pane 内顺序 |
| `FileEditor.svelte` | 新增 `paneId` prop；标签栏、活动文件、diff 改为按 pane 读取；标签点击/右键先聚焦 pane；标签栏新增拆分/合并按钮；cursor 上报限定焦点 pane |
| `routes/ide/+page.svelte` | 编辑器区遍历 `ide.panes` 渲染多个 `FileEditor`，pane 间插入 `ResizeHandle`；gutter/diffOverflow 仅焦点 pane；注册分屏快捷键 |
| `ide/ide-shortcuts.ts`、`shortcuts/actions.ts` | 新增三个分屏快捷键动作与处理器 |
| `ui/icons/paths.ts` | 新增 `split-right`/`split-down`/`unsplit` 图标 |
| `FileTree.svelte` | 修复 hover 布局抖动（见第二节） |
| `messages/fragments/pages.{en,zh}.json` | 新增三个分屏文案键 |
| （上一轮已改）`monaco-theme.ts`、`MonacoEditor.svelte`、`MonacoDiffEditor.svelte`、`tokens.css`、`app.css`、`custom-theme.ts`、`design-tokens.md` | 主题打通、浮岛分层、动画/焦点态令牌 |

## 五、验证

- `npm run check`：0 error / 0 warning
- `npm run lint:i18n`：2 locale 各 2223 键一致
- ESLint（变更代码文件）：通过（pane 重映射改用 `Object.create(null)` 查找表以符合 Svelte 响应式规范）
- Prettier：通过
- `npm run build:preview`：构建成功
- 代码文件中文检查：无中文混入
