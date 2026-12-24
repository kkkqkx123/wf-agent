# wf-agent IDE 前端功能缺口分析

| 项目 | 内容 |
| --- | --- |
| 分析对象 | wf-agent 前端 IDE 页面：`apps/web-app/src/routes/ide/+page.svelte`、`src/lib/ide/*`、`src/lib/stores/ide.svelte.ts`、`src/lib/components/domain/ide/*`、`src/lib/services/{fs,git,pty}.ts`（提交 `7e6e2e7` 之后工作树，浅克隆至 `/tmp/wf-agent`） |
| 文档主题 | 以"现有实现 → 功能缺口 → 用户影响 → 改进方向 → 优先级"为主线，盘点 IDE 前端相对成熟桌面/Web IDE 的能力差距 |
| 文档日期 | 2026-12-23 |
| 遵循规范 | 仓库根 `AGENTS.md`、`docs/design-tokens.md`、`lint:ui`、`lint:i18n` |
| 关联文档 | `docs/analysis/wf-agent-LSP后端引擎集成设计方案.md`（后端与引擎层 LSP 设计，本文件第 4/6 节与之衔接） |
| 总体判断 | 文件/目录、Git 工作流、多连接、分屏、预览、搜索替换、WebSocket 终端均已相当完整；**最大结构性缺口是语言智能（无 LSP、无 provider、无 Problems 面板、无符号/引用/格式化）**，其次是编辑器交互细节、跨组标签拖拽与 IDE 专属设置 |

> 说明：本文只做前端现状与缺口分析，不含实现代码。实现方式标注：**[Monaco内建]** 指 Monaco 自带能力、**[REST]** 指调用后端 HTTP、**[WS]** 指 WebSocket。行号为相对 `apps/web-app` 的路径。

---

## 0. 结论摘要

> **实施状态（2026-12-24 修订）**：已按评审结论落地 P0 与纯前端快赢中的 Problems 面板。关键更新：不引入 `monaco-languageclient`/`vscode-*` 依赖——自研窄 JSON-RPC WebSocket 客户端（`#lib/ide/lsp-client.ts`）+ 手写 Monaco providers（`#lib/ide/lsp-providers.ts`），协议由浏览器终止、后端只做透传桥；语言智能先行语言为 Rust（rust-analyzer），避开 TS 内建 worker 冲突；Problems 已从计数升级为条目并上线面板。§4/§5 已同步修订，未实现项标注延后阶段。


1. **IDE 前端已具备"能用的工作台"骨架：** 多连接文件树、1–4 组 Monaco 分屏编辑器、三种 diff、文件名/内容搜索与批量替换、Git 历史与暂存、图片/Markdown 预览、WebSocket 终端、状态栏、可定制快捷键——均已落地（约 8800 行）。
2. **P0 三块缺口同源，应围绕同一份 LSP 客户端能力一次性补齐：** 语言智能（补全/悬停/跳转/引用/格式化）、Problems 诊断面板、符号导航（大纲/转到符号）——它们都依赖后端 LSP（见关联后端文档），前端侧需引入语言客户端 + provider 注册 + 诊断渲染。
3. **P1 集中在"编辑器手感与协作细节"：** 编辑器命令（goto line/格式化/自动保存/format-on-save/面包屑、缩进/行尾设置）、统一命令面板、hunk 级暂存与 inline blame、搜索的 exclude/结果虚拟化/替换预览、终端多 tab/分屏、跨 pane 拖拽标签。
4. **P2 是增强项：** 预览格式扩展（HTML/PDF/CSV）、设置面板细化、标签固定/最大化、图片旋转等。
5. **纯前端可先行的"快赢"：** 命令面板统一注册表、编辑器命令与 preferences（缩进/行尾/自动保存）、跨 pane 拖拽、搜索 exclude/替换预览——不依赖后端 LSP，可立即排期。

---

## 1. 布局与组件结构

### 1.1 整体布局（`src/routes/ide/+page.svelte`）

- **顶栏 actions**（`:593-625`）：侧栏开关、历史开关、终端开关、保存全部 4 个 `IconButton`；meta 区显示根目录与未保存计数（`:578-592`）。
- **主体**（`:636-748`）：
  - 左 **sidebar**（`:638-653`，宽 `ide.sidebarWidth` + `ResizeHandle`），`Segmented` 切换 files/search/outline（`:535-566`）。
  - 中 **编辑区**（`:654-714`）：`ide.panes` 循环渲染多编辑器组，组间 `ResizeHandle`，`flex-row/col` 由 `ide.splitAxis` 决定（`:674-713`）。
  - 右 **history 侧栏**（`:715-734`，可开合 + `ResizeHandle`）：`IdeHistoryPanel`。
  - **终端**（`:736-746`）：`IdeTerminalPanel`，隐藏时保持挂载以保活 socket（注释 `:736`）。
  - **状态栏**（`:747`）：`IdeStatusBar`。
- **移动端**：sidebar/history 复用 `Sheet` 抽屉（`:753-791`）；未保存关闭确认 `Dialog`（`:793-809`）、快速打开 `IdeQuickOpen`（`:811`）。

### 1.2 组件职责

| 组件 | 职责 | 关键位置 |
| --- | --- | --- |
| `FileTree.svelte` | 多连接堆叠文件树、懒加载、内联新建/重命名、右键菜单、拖拽移动/上传、多选、git/诊断徽标 | 加载 `:193-209`；菜单 `:463-516`；拖拽 `:684-750` |
| `FileEditor.svelte` | 标签栏（file+diff 混排、拖拽重排、溢出下拉、右键）、内容分发（Monaco/Diff/图片/Markdown/SVG） | 标签 `:295-401`；内容分发 `:455-657` |
| `MonacoEditor.svelte` | 单实例切 model、view state、gutter 装饰、marker 汇总、reveal | 创建 `:96-135`；markers `:313-335` |
| `MonacoDiffEditor.svelte` | Monaco 全文并排 diff | `:81-158`、`:195-214` |
| `FileDiffTab.svelte` | diff 标签：按 base 拉原文/修改/hunks，全文 diff 或 unified 降级 | `:50-117`、`:189-243` |
| `IdeSearchPanel.svelte` | 文件名搜索 + 内容搜索 + 批量替换 | `:41-82`、`:84-163`、`:219-262` |
| `IdeQuickOpen.svelte` | `Mod+P` 快速打开 + `>` 命令模式（硬编码命令） | 命令表 `:62-177` |
| `IdeOutlinePanel.svelte` | 正则提取符号并跳转 | `:27-154` |
| `IdeHistoryPanel.svelte` | Git 变更/提交/分支/暂存/重置/检出 | `:84-109`、`:179-297` |
| `IdeImagePreview.svelte` / `IdeMarkdownPreview.svelte` | 图片/SVG 预览；Markdown 复用聊天渲染器 | `:48-121`；`IdeMarkdownPreview.svelte:16-18` |
| `IdeTerminalPanel.svelte` | 嵌入 `PtyPanel`，高度/最大化 | `:49-95` |
| `IdeStatusBar.svelte` | 分支/变更/问题计数/光标/缩进/行尾/编码/语言 | 问题 `:22-30`；缩进 `:34-57` |

### 1.3 状态模型（`src/lib/stores/ide.svelte.ts`）

- 单例 `IdeStore`（Svelte 5 runes）：`dirs`、`tabs`、`diffs`、`panes`、`problems`、`gitBadges`（`:232-446`）。
- **连接复合键** `connKeyOf(conn,path)`（`:41-43`）隔离多工作区；多连接由 `readBackgroundConnections` 提供（`:507-513`）。
- 上限：`MAX_OPEN_TABS=20`、`MAX_DIFF_TABS=10`、`MAX_PANES=4`（`:175-177`）。
- 持久化：tabs/布局 `sessionStorage`、草稿 `localStorage`（`:99-165`、`:448-498`、`:977-1045`）。

---

## 2. 已实现能力清单（标注实现方式）

| 模块 | 已实现 | 方式 |
| --- | --- | --- |
| 文件/目录 | 列/读/写（`expected_hash` 乐观锁）/建/删/移/复制/上传/下载/树 | REST（`services/fs.ts:33-227`） |
| 编辑器 | 单实例切 model + view state、minimap/字号/wrap、Ctrl+S、gutter diff、reveal | Monaco 内建（`MonacoEditor.svelte`、`editor-models.ts`） |
| 语言服务 | TS/JS/CSS/HTML/JSON 基础补全/hover/诊断（内建 worker） | Monaco 内建（`editor-models.ts:284-330`） |
| 多标签/分屏 | 1–4 组 split、比例拖动、同组重排、溢出下拉、reopen/close others/all | 本地（`ide.svelte.ts:290-321`） |
| Diff/Git | 三种 base diff、gutter 行级标记、暂存/提交/重置/检出、分支 | REST（`FileDiffTab.svelte`、`IdeHistoryPanel.svelte`、`git.ts`） |
| 搜索 | 文件名模糊、内容多条件（regex/case/wholeWord/include）、批量/单点替换 | REST（`IdeSearchPanel.svelte`、`fs.ts`） |
| QuickOpen/命令 | `Mod+P` 文件 + 最近 tab；`>` 命令（11 条硬编码） | 本地（`IdeQuickOpen.svelte`） |
| 终端 | 内嵌 xterm、ticket WS、cursor replay、断线重连、高度/最大化、保活 | WS（`services/pty.ts`、`IdeTerminalPanel.svelte`） |
| 预览 | 图片(png/jpg/gif/webp/svg)、SVG 源码切换、Markdown 源/预览/分屏 | 本地（`IdeImagePreview.svelte`、`FileEditor.svelte:535-636`） |
| 导航 | 正则大纲、reveal in tree、深链 `path:line:col` | 本地（`IdeOutlinePanel.svelte`、`utils/ide-url.ts`） |
| 状态/主题 | 分支/变更/问题计数/光标/缩进/编码/语言；token 化 Monaco 主题热同步 | 本地（`IdeStatusBar.svelte`、`monaco-theme.ts:78-156`） |

---

## 3. 功能缺口清单（按模块）

> 优先级：**P0** 阻断核心体验 / **P1** 明显弱于主流 IDE / **P2** 增强。

### 3.1 语言智能 / LSP 前端接入 —— P0

- **现状**：无任何 LSP 客户端；`package.json` 无 `monaco-languageclient`/`vscode-languageclient`/`vscode-ws-jsonrpc`（`:67-80`）；全局无 `register*Provider`；语言能力仅依赖 Monaco 内建 worker，未配置 tsconfig/extraLibs（`editor-models.ts:284-330`）。
- **缺口**：TS/JS 仅单文件本地推断，不能跨文件跳转/引用/项目级诊断；Rust/Python/Go/C++ 等只有语法高亮，零补全/悬停/跳转/诊断；无格式化、无重命名符号、无 Code Action。
- **用户影响**：多语言编辑退化为"彩色记事本"，无法替代桌面 IDE，深度编辑须切回本地。
- **改进方向**：引入 LSP 通道（见第 4 节），以 `conn` 为粒度建 language client；workers→LSP 迁移或并存。
- **优先级**：P0（决定 IDE 上限）。

### 3.2 诊断面板（Problems） —— P0

- **现状**：`problems` 仅存"每文件 error/warning 计数"（`ide.svelte.ts:1469-1479`），来自 Monaco markers 汇总（`MonacoEditor.svelte:313-335`），仅用于状态栏总数与树/tab 徽标（`IdeStatusBar.svelte:22-30`）。**无 Problems 面板**。
- **缺口**：不能列出具体诊断条目；无按文件/严重度/来源分组；无点击跳转；无筛选；未打开文件无诊断。
- **用户影响**：只能看到"总数"，无法定位问题——明显的功能空洞。
- **改进方向（已落地）**：`problems` 旁新增 `problemEntries` 条目表（line/severity/message/source），`MonacoEditor.publishMarkersFor` 改为写条目（计数由条目派生）；新增 `IdeProblemsPanel` 侧栏视图（按文件分组、点击跳转），与 LSP 解耦——内建 worker 诊断即可先行显示，LSP `publishDiagnostics` 接入后经同一条目模型填充未打开文件的诊断。
- **优先级**：P0（与 LSP 一并落地）。

### 3.3 导航 / 符号 —— P0

- **现状**：`IdeOutlinePanel` 正则解析（`IdeOutlinePanel.svelte:27-154`）+ reveal + 深链。
- **缺口**：符号来自正则而非语言服务，误报/漏报；无 Go to Definition（Ctrl+Click）、Find References、Go to Symbol（`@`/`#`）、breadcrumbs、call hierarchy、peek。
- **用户影响**：跨文件导航几乎只能靠文件树/搜索，效率低。
- **改进方向**：以 LSP `documentSymbol`/`definition`/`references` 替换正则大纲并注册 provider（`registerDocumentSymbolProvider` 等）。
- **优先级**：P0（与 LSP 同批）。

### 3.4 编辑器交互 —— P1

- **现状**：单实例、view state 保留、minimap/字号/wrap、Ctrl+S、外部变更 focus 检测 reload（`+page.svelte:475-496`）、冲突强制覆盖、草稿持久化。
- **缺口**：无 Go to Line（Ctrl+G）；编辑器内 `addCommand` 仅保存（`MonacoEditor.svelte:123`、`MonacoDiffEditor.svelte:106`）；无 tabSize/insertSpaces/行尾符切换；无自动保存/format-on-save；无面包屑；无 sticky scroll/折叠选项暴露；脏检测仅 `content!==original` 全量比较。
- **用户影响**：键盘流用户常用操作缺失；缩进/换行不统一污染 diff。
- **改进方向**：注册 gotoLine/format/save 等 action；暴露 tabSize/insertSpaces/EOL 到 preferences；加自动保存与 format-on-save；启用 breadcrumbs/sticky scroll。
- **优先级**：P1（缩进/EOL/gotoLine 可 P0 快赢）。

### 3.5 命令面板 —— P1

- **现状**：`IdeQuickOpen` 的 `>` 模式仅 11 条硬编码命令（`IdeQuickOpen.svelte:62-177`）；`Mod+K` 属全局 `app.commandPalette`（`shortcuts/actions.ts:27-31`），非编辑器命令。
- **缺口**：命令无参数化、无键位展示、无法调用 Monaco action（格式化/符号/重命名/goto line）；无命令历史；命令与快捷键注册表（`shortcuts/actions.ts`）未打通，新增命令需改两处。
- **用户影响**：无法以命令面板为"唯一入口"驱动编辑器，可发现性差。
- **改进方向**：建立统一命令注册表，同时供给 QuickOpen+快捷键+帮助；桥接 Monaco `getAction`；支持 `>` 命令、`@` 文件符号、`#` 工作区符号、`:` 跳行。
- **优先级**：P1（纯前端可先行）。

### 3.6 Diff / Git 粒度 —— P1

- **现状**：单文件三 base diff + 暂存/提交/重置/检出（`FileDiffTab.svelte`、`IdeHistoryPanel.svelte`）；gutter 行级标记（`git-diff-lines.ts`）。
- **缺口**：无 hunk/行级 stage（`git add -p`）；无 inline blame（`getBlame` 已存在但组件未引用）；无 commit range 对比 UI（`getDiffRange` 仅单 commit 文件）；未展示 remotes/tags/worktrees/submodules/reflog（服务层齐全 `git.ts:364-431` 但 IDE 未消费）；diff 超 200 标记或 400 行即截断（`git-diff-lines.ts:15`、`types/diff.ts:24`）。
- **用户影响**：细粒度提交/审阅体验弱；大文件 diff 信息丢失。
- **改进方向**：Monaco diff 上做行/hunk stage、inline blame、commit-range 对比页、大 diff 虚拟化。
- **优先级**：P1（hunk stage / blame），其余 P2。

### 3.7 搜索 —— P1

- **现状**：文件名模糊 + 内容多条件 + 批量/单点替换 + 多连接合并（`IdeSearchPanel.svelte`）。
- **缺口**：内容结果单页限 100 且需手动"加载更多"（`:32`、`:522-532`）；无搜索历史/保存搜索；无多行/跨行正则；无"在选区搜索"；无 exclude glob UI（仅 include）；替换无捕获组预览/撤销；文件搜索阈值 ≥2 字符（`:43`）。
- **用户影响**：大型仓库检索/替换效率不足，易误替换。
- **改进方向**：结果虚拟滚动 + 全量计数；捕获组/diff 预览替换；include/exclude glob；搜索历史。
- **优先级**：P1（替换预览），其余 P2。

### 3.8 终端 —— P1

- **现状**：内嵌 PtyPanel、ticket WS + cursor replay、断线重连、高度/最大化、保活、从树右键开终端（`IdeTerminalPanel.svelte`、`FileTree.svelte:533-548`）。
- **缺口**：IDE 层仅"开关单面板"，多终端 tab/分屏在 IDE 层无入口（依赖 PtyPanel 内部）；无"运行当前文件/任务"、无构建任务集成；终端快捷键与编辑器命令隔离较粗（`.xterm` 直接跳过 IDE 快捷键，`ide-shortcuts.ts:64-66`）。
- **用户影响**：重度终端用户需频繁切换，缺一键运行。
- **改进方向**：多终端 tab/分屏暴露到 IDE；运行/任务按钮；终端内链接跳转 IDE。
- **优先级**：P1（多终端）/P2（任务集成）。

### 3.9 分屏 / 标签 —— P1

- **现状**：1–4 组 split、比例拖动、同组拖拽重排、溢出下拉、reopen/close others/all（`ide.svelte.ts:290-321,954-975`）。
- **缺口**：标签**不能跨组拖拽**（`onTabDrop` 只调 `moveTab` 同组，`FileEditor.svelte:263-279`）；无组内最大化/最小化；无 tab 固定（pin）语义（preview 仅样式+双击固定 `:328-330`）；无 tab 分组、无多行标签栏。
- **用户影响**：多任务对照编辑受限。
- **改进方向**：跨 pane 拖拽、pin 持久化、组最大化、多行 tab 栏。
- **优先级**：P1（跨 pane 拖拽）/P2（其余）。

### 3.10 预览 —— P2

- **现状**：图片(png/jpg/gif/webp/svg)+SVG 源码切换+Markdown(源/预览/分屏)（`IdeImagePreview.svelte`、`FileEditor.svelte:535-636`）。
- **缺口**：无 HTML 实时预览（iframe）、无 PDF/音视频、无 CSV/表格、无 Jupyter；Markdown split 无滚动同步；无图片旋转/像素级查看。
- **用户影响**：前端/文档工作者预览能力有限。
- **改进方向**：HTML/PDF/CSV 预览器；Markdown 滚动同步。
- **优先级**：P2。

### 3.11 设置 / 主题 —— P1/P2

- **现状**：全局 `preferences`（字号/wrap/minimap/主题/预设/accent/自定义），Monaco 主题 token 化热同步（`monaco-theme.ts:78-156`）。
- **缺口**：**无 IDE 专属设置页**（只能跳 `/settings` 全局页，`IdeQuickOpen.svelte:167-176`）；无 tabSize/EOL/编码/字体族/连字；无每语言覆盖；无 Monaco 内建快捷键自定义（`shortcuts/actions.ts` 只覆盖应用级 hotkey）；无 IDE 配置导入导出。
- **用户影响**：编辑器个性化不足，团队规范难统一。
- **改进方向**：IDE settings 面板聚合编辑器选项；keybinding 编辑器接入 Monaco；按语言 workspace 配置。
- **优先级**：P1（tabSize/EOL）/P2（其余）。

---

## 4. 前端接入 LSP 所需的客户端能力（与后端设计配套）

当前**零 LSP 基础设施**（无依赖、无 provider、无 JSON-RPC 传输）。需补齐：

1. **依赖与传输层（修订：零新依赖）**：不引入 `monaco-languageclient`/`vscode-languageclient`/`vscode-ws-jsonrpc`——三者会拖入 vscode API shim 且与 Monaco 0.52 的版本匹配需要单独 spike，而本仓已有手写 model/provider 的惯例。实现为自研窄客户端 `#lib/ide/lsp-client.ts`（WS JSON-RPC：请求关联、通知分发、服务端请求应答、超时与单次自动重连）+ `#lib/services/lsp.ts`（会话 REST 与 ticket）。WS 通道复用 PTY 的 ticket 范式；按 `IdeConn`（连接目录）+语言各建一个 client（多连接隔离），`rootUri` 经后端重写为会话根，前端发送 `wf://work/` 占位。
2. **URI 与模型映射**：现有 `uriForPath` 用 `file:///ide/<path>?conn=` 非标准（`editor-models.ts:70-82`），需能反解真实 `file://` 绝对路径并携带 conn（后端做路径映射）；统一 languageId 与 LSP 对齐（`fs.ts:362-413`）。
3. **文档同步（已落地）**：模型 attach 时经 `ensureLspForModel` 发 `didOpen`，`releaseFileModel` 新增发布钩子驱动 `didClose`；`onDidChangeModelContent` 改为把 Monaco 的 `event.changes`（UTF-16 range）转增量 `didChange` 并携带全量文本作重放底本；Ctrl+S 后发 `didSave`（乐观发送，未等落盘确认——保存走既有 `saveFile` 链，失败时下一次编辑的增量仍以乐观文本为准，此为 P0 已知近似）；外部变更 reload 触发的 `setValue` 会产生全范围变更事件并自然同步为增量。增量能力以服务器 `textDocumentSync` 声明为准入：未声明 incremental(2) 的服务器收到增量可能拒绝——P0 首选 rust-analyzer 支持增量，多语言放开时需按能力快照降级全量（P1）。
4. **诊断渲染**：`publishDiagnostics` → `monaco.editor.setModelMarkers`（severity 映射）；现有 `publishMarkersFor` 需从"计数"扩为"条目列表"以支撑 Problems 面板（`MonacoEditor.svelte:313-335`、`ide.svelte.ts:1469-1479`）。
5. **语言 provider 注册**（当前全无）：`registerHoverProvider`、`registerCompletionItemProvider`（triggerCharacters/resolve）、`registerSignatureHelpProvider`、`registerDefinitionProvider`、`registerReferenceProvider`、`registerDocumentSymbolProvider`、`registerRenameProvider`、`registerCodeActionProvider`、`registerDocumentFormattingEditProvider`、`registerFoldingRangeProvider`、`registerSemanticTokensProvider`，全部把 Monaco 请求转成 LSP 请求；跳转结果回写 `ide.openFile(path,line,col,conn)`（`ide.svelte.ts:785-838`）。
6. **内建 worker 与 LSP 冲突治理（延后）**：P0 首选 rust-analyzer 绕开了该问题，TS/JS 未启用。已知正确开关不是关诊断选项（摘不掉已注册 provider），而是 `MonacoEnvironment.getWorker` 按语言分发 Lsp 时返回空 worker；另注意 LSP 诊断经 `setModelMarkers`（owner `wf-lsp`）与 worker 标记并存时，Problems 条目以聚合为准、可能出现同源重复行，P1 引入 worker 分发治理时一并处理。
7. **服务状态与降级**：语言服务状态（connecting/ready/error/restarting）、日志面板、重启按钮；能力缺失时优雅降级到内建 worker 与 `wf-syntax` 高亮。
8. **UI 落点对接**：Outline 用 `documentSymbol` 重写（替换 `IdeOutlinePanel.svelte:27-154` 正则）；QuickOpen 的 `@`/`#` 接 `documentSymbol`/`workspaceSymbol`；状态栏语言指示与 Problems 面板接诊断流（`IdeStatusBar.svelte:22-30`）。

---

## 5. 缺口优先级汇总

| 优先级 | 缺口 | 是否依赖后端 LSP | 备注 |
| --- | --- | --- | --- |
| P0 | 语言智能（补全/悬停/跳转/引用/格式化/重命名/签名帮助） | 是 | **已实现（rust-analyzer 先行）**：手写 JSON-RPC 客户端 + providers；多语言放开与 worker 治理在 P1 |
| P0 | Problems 诊断面板 | 否（内建诊断已可先行） | **已实现**：条目模型 + 面板上线，LSP 诊断同路汇入 |
| P0 | 符号导航（定义/引用/文档符号） | 是 | **已实现**：`documentSymbol`/`definition`/`references` provider 已注册；大纲面板切换为 LSP 符号源留 P1（正则大纲继续兜底未配置语言） |
| P1 | 编辑器命令与 preferences（gotoLine/格式化/自动保存/面包屑/缩进/行尾） | 部分（格式化需后端） | 多为纯前端快赢 |
| P1 | 统一命令面板（Action 注册表） | 否 | 纯前端可先行 |
| P1 | hunk/行级暂存 + inline blame | 是（需后端内容级 stage） | 前端叠加 hunk 按钮 |
| P1 | 搜索 exclude/虚拟化/替换预览 | 否（exclude 可后端） | 替换预览纯前端 |
| P1 | 终端多 tab/分屏 | 是（需后端多会话 PTY） | IDE 层暴露入口 |
| P1 | 跨 pane 拖拽标签 | 否 | 纯前端 |
| P1/P2 | 设置面板细化（tabSize/EOL/语言覆盖） | 否 | 纯前端 |
| P2 | 预览扩展（HTML/PDF/CSV）、标签 pin/最大化、图片旋转 | 否/部分 | 增强 |

---

## 6. 与后端设计的关系

- 本文件第 3.1/3.2/3.3/3.6 与第 4 节依赖 `docs/analysis/wf-agent-LSP后端引擎集成设计方案.md`：后端通过 `wf-lsp` + `wf-api` + `wf-server` 提供语言服务器客户端、会话/动作 API 与 WebSocket 双向通道；前端需相应建立 language client、provider 注册、诊断渲染与 Problems 面板。
- **纯前端可先行项**（命令面板、编辑器命令/preferences、跨 pane 拖拽、搜索替换预览）不阻塞于后端 LSP，建议优先排期以快速提升手感。

---

## 附录：关键文件速查

- 页面骨架：`apps/web-app/src/routes/ide/+page.svelte`
- 状态：`apps/web-app/src/lib/stores/ide.svelte.ts`
- 编辑器模型/Worker：`apps/web-app/src/lib/ide/editor-models.ts`
- Monaco 封装：`apps/web-app/src/lib/components/domain/ide/MonacoEditor.svelte`、`MonacoDiffEditor.svelte`
- 标签/内容分发：`apps/web-app/src/lib/components/domain/ide/FileEditor.svelte`
- 文件树：`apps/web-app/src/lib/components/domain/ide/FileTree.svelte`
- 搜索/快速打开/大纲：`IdeSearchPanel.svelte`、`IdeQuickOpen.svelte`、`IdeOutlinePanel.svelte`
- 历史/diff：`IdeHistoryPanel.svelte`、`FileDiffTab.svelte`、`apps/web-app/src/lib/ide/git-diff-lines.ts`、`diff-tabs.ts`
- 预览：`IdeImagePreview.svelte`、`IdeMarkdownPreview.svelte`
- 终端：`IdeTerminalPanel.svelte`、`apps/web-app/src/lib/services/pty.ts`
- 状态栏：`IdeStatusBar.svelte`
- 快捷键：`apps/web-app/src/lib/ide/ide-shortcuts.ts`、`apps/web-app/src/lib/shortcuts/actions.ts`
- 后端接口：`apps/web-app/src/lib/services/fs.ts`、`git.ts`、`apps/web-app/src/lib/api/workspace.ts`
- 主题生成：`apps/web-app/src/lib/ide/monaco-theme.ts`
