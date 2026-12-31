# IDE 前端语法高亮与 LSP 能力补全实施计划

| 项目 | 内容 |
| --- | --- |
| 背景 | 前端 IDE 已有自研 LSP WebSocket 客户端、21 类 Monaco provider、推送/拉取诊断与多服务器会话骨架；但语法高亮语言映射不完整、语义高亮实际未渲染、部分 LSP 能力与 Monaco 交互未接通，且存在若干正确性隐患 |
| 参考实现 | `winc`（`/tmp/winc`）：`crates/winc-syntax`（130+ 语言定义、无 LSP 的轻量定义/引用）、`crates/winc-lsp`（协议能力）、`crates/winc-app/src/app/lsp`（多服务器合并策略、格式化与保存、诊断/刷新） |
| 原则 | 保持现有“浏览器终止协议 + 后端透传桥”架构，不引入 `monaco-languageclient`；无服务器时静默降级；所有改动只影响前端 IDE（`apps/web-app`），后端协议与接口不变 |
| 范围 | 本文逐项给出最终决策与实施任务，按正确性、能力面、交互、健壮性顺序落地；标注“不做”的项同样为最终决策，不进入本轮实现 |

## 一、决策总表（最终决策）

| 编号 | 决策点 | 最终决策 | 理由 |
| --- | --- | --- | --- |
| D1 | 语言识别表 | 重写 `languageForPath`：扩展名表 + 文件名表（`Dockerfile`、`Makefile`、`CMakeLists.txt` 等），`.tsx→typescriptreact`、`.jsx→javascriptreact`、`.vue→vue`、`.svelte→svelte`、`.toml→toml`，并补全常见扩展名；与 Monaco 语言 id 对齐 | 修复 React/Vue 语言 id 不可达与大量文件退化为纯文本 |
| D2 | Shebang 识别 | 不做 | `languageForPath` 只接收路径，无文件内容；为识别 shebang 引入内容读取会破坏纯函数调用面 |
| D3 | Monaco 缺失语法 | 新增 `monaco-languages.ts`，为 `toml`、`svelte`、`vue`、`makefile`、`cmake` 注册最小 Monarch 语法与语言配置（括号/注释/自动闭合）；另为 `typescriptreact`、`javascriptreact` 复用 Monaco 内建 TS/JS 语法注册（直接导入其语言定义）；其余语言仅靠 Monaco 内建语法 | Monaco 0.52.2 的 `basic-languages` 不含这些 id（含 TSX/JSX 协议 id 与 Makefile/CMake）；只补应用实际会映射到的 id，React id 复用内建语法以保持与 `.ts/.js` 一致的着色 |
| D4 | 语义高亮渲染 | 在编辑器选项显式设置 `semanticHighlighting: { enabled: true }`；主题补充语义 token 规则；实现 `semanticTokens/full/delta`（声明 `fullDelta: true`），失败或服务器不支持时回退全文 | Monaco 0.52.2 standalone 主题的 `semanticHighlighting` 恒为 false，不显式开启则语义 token 不渲染；delta 降低大文件往返 |
| D5 | 主题 token 覆盖 | 扩充 `monaco-theme.ts` 规则：常见 TextMate token（字符串引号、JSON key、内建类型、预定义变量、标签/属性等）与语义 token（variable/parameter/property/class/enumMember/namespace 等）统一映射到设计 token | 未覆盖 token 会回落到 `vs/vs-dark` 硬编码色，不跟随主题 |
| D6 | 跨文件跳转落地 | 注册 `monaco.editor.registerEditorOpener`，把 `file:///ide/...` 资源交给 `ide.openFile` 打开并定位；非 IDE 资源返回 false 交回默认行为 | Monaco standalone 默认 opener 不会打开其他文件模型，跨文件定义/引用/链接需要此桥 |
| D7 | 多服务器交互策略 | 导航类（定义/声明/实现/类型定义/引用）、签名、文档符号：按首选顺序尝试，结果非空即返回，空或报错问下一个；悬停：合并各服务器内容；补全、代码动作、内联提示：合并全部服务器结果（补全按 `label+kind` 去重）；格式化/语义/折叠/选区/联动/高亮/链接/颜色：取首个支持且结果非空的服务器 | 对齐 winc `features.rs` 语义，兼顾多服务器（如 linter 叠加） |
| D8 | 补全细节 | 支持 `textEdit`（含 `InsertReplaceEdit` 范围）、`additionalTextEdits`（在 resolve 时落回）、`commitCharacters`、`tags`（deprecated）、`labelDetails`（映射到 `label.detail/description`，若 Monaco 类型支持）；触发字符采用常用并集 `['.', ':', '/', '"', "'", '`', '@', '#']` | 提升补全准确性；Monaco provider 触发字符为注册期静态值，无法按服务器动态变更 |
| D9 | 签名/输入格式化触发字符 | 签名帮助触发字符 `['(', ',', '[']`；输入时格式化触发字符 `['\n', ';', '}']`，请求前按服务器能力字段做门控（声明了触发字符且不含当前字符时返回 null） | 同样受 Monaco 静态注册限制，采用常用并集并在请求期门控 |
| D10 | 新增 provider | 实现 `documentHighlight`、`documentLink`、`codeLens`（含 resolve）、`documentColor` + `colorPresentation`；并补齐对应 initialize 能力声明 | Monaco 0.52 均有公开 API；winc 已支持这些交互 |
| D11 | 调用层级 / 类型层级 | 不做 | Monaco 0.52 无调用/类型层级 provider 与 UI API，需要自建面板；本轮不声明、不实现，避免声明悬空 |
| D12 | 服务器主动请求 | 实现 `window/showDocument`（IDE 文件交给 `ide.openFile`，外部 URL 用 `window.open`）、`window/showMessage`（toast 提示）、`window/showMessageRequest`（toast 展示并返回 null）、`window/logMessage`（`console.debug`）；`$/progress` 不做 UI 呈现 | 让服务器提示与跳转可达；进度 UI 需新状态面，收益低于成本，保留 `workDoneProgress/create` 应答 |
| D13 | `workspace/applyEdit` 文件操作 | 维持整单拒绝（返回 `applied: false`），不实现文件创建/重命名/删除 | 前端没有原子事务与未打开文件写入通道，半应用风险高于收益；与既有 `collectWorkspaceEdits` 语义一致 |
| D14 | 拉取诊断 | 记录每模型每来源的 `resultId` 并发送 `previousResultId`；`kind: 'unchanged'` 保留现有诊断不覆盖；保存时若服务器声明 `interFileDependencies` 则重拉该客户端下所有打开模型；`relatedDocuments` 忽略 | 修复 unchanged 清空诊断的 bug 并减少全量拉取；跨文档关联展示超出本轮 |
| D15 | 工作区诊断（未打开文件） | 不做 | 需要 `workspace/diagnostic` 全量拉取与跨文件诊断存储/清理策略，成本高；Problems 仍以打开文件与推送为主 |
| D16 | 诊断信息与面板 | `ProblemEntry` 增加 `code`、`tags`；标记映射 LSP tags 到 Monaco `MarkerTag`；Problems 面板增加严重度筛选、文本搜索、按文件分组与“快速修复”入口（打开文件并触发 `editor.action.quickFix`） | 提升诊断可读性与修复效率 |
| D17 | 保存链 | `didSave` 在服务器 `textDocumentSync.save.includeText` 为真时附带文本；新增偏好 `editorFormatOnSave`（默认关）与 `editorCodeActionsOnSave`（默认关）；编辑器内 Ctrl+S 保存前依次执行格式化与 `source.fixAll`/`source.organizeImports` 代码动作（命令仍受 `executeCommandProvider` 白名单门控）；工具栏/快捷键保存不自动格式化 | 覆盖编辑器内主流保存路径；避免对非编辑器保存引入隐式修改 |
| D18 | 外部格式化器兜底 | 不做 | 需服务端任意进程执行与信任模型，超出前端范围；LSP 格式化作为唯一路径 |
| D19 | 无 LSP 轻量定义兜底 | 实现同文件定义兜底：无已初始化客户端时，按常见声明正则（`fn/def/function/class/interface/type/struct/enum/trait/const/let/var/namespace/module` + 标识符）查找同文件声明并返回位置；找不到返回 null | 对齐 winc 轻量跳转体验，范围限定同文件避免误跳 |
| D20 | TS 内建 worker 与外部服务器并存 | 维持现状：外部 TS/JS 服务器就绪时只抑制内建诊断，内建补全/hover 保留为无服务器兜底 | Monaco 无法移除内建 provider；重复候选影响可控，记录为已知限制 |
| D21 | 位置编码 | 维持 `general.positionEncodings: ['utf-16']` | Monaco 与浏览器原生 UTF-16；后端 UTF-8 翻译路径保留给其他消费者，本轮不改变协商面 |
| D22 | 语言服务器管理 UI | 不做 | 后端配置合并与状态栏探针/信任/重启已覆盖运维路径；项目级服务器选择与自定义服务器管理另行立项 |
| D23 | 命令入口 | 新增 `editor-actions.ts` 活跃编辑器桥；`>` 命令面板新增格式化文档/格式化选区/重命名符号/转到定义/查找引用/快速修复/文件符号/跳转行；不新增全局快捷键，继续使用 Monaco 默认键位 | 避免全局 hotkey 抢占 Monaco 默认键位；让 LSP 操作可从命令面板发现 |
| D24 | 代码动作归属与工作区编辑健壮性 | `resolveCodeAction` 在创建动作时记录模型/位置/所属客户端（弱引用表），不再遍历模型反查；`workspaceEditToMonaco` 过滤 `documentChanges` 中的文件操作项，仅应用文本编辑 | 修复多会话解析错位与文件操作导致的异常 |

## 二、实施任务

### T1 语言识别与自定义语法
- 文件：`src/lib/services/fs.ts`、新增 `src/lib/ide/monaco-languages.ts`、`src/lib/components/domain/ide/MonacoEditor.svelte`、`src/lib/ide/editor-models.ts`（按需）
- 内容：按 D1 重写 `languageForPath`（扩展名表 + 文件名表 + 大小写处理）；按 D3 注册 `toml`/`svelte`/`vue`/`makefile`/`cmake` 的最小 Monarch 语法与语言配置，并为 `typescriptreact`/`javascriptreact` 复用内建 TS/JS 语法；在 Monaco 运行时加载后调用一次（`ensureCustomLanguages(monaco)`，编辑器与 diff 编辑器均调用）。
- 验收：`.tsx/.jsx/.vue/.svelte/.toml` 与常见扩展名/文件名返回正确语言 id；`toml/svelte/vue` 在编辑器中具备基础着色。

### T2 语义高亮与主题
- 文件：`src/lib/components/domain/ide/MonacoEditor.svelte`、`src/lib/monaco-theme.ts`（实际路径 `src/lib/ide/monaco-theme.ts`）、`src/lib/ide/lsp-providers.ts`、`src/lib/ide/lsp-client.ts`
- 内容：按 D4 设置 `semanticHighlighting.enabled: true`，补充主题规则（D5），声明 `fullDelta` 并实现语义 token 增量缓存与回退。
- 验收：语义 token 能改变编辑器着色；服务器支持 delta 时后续请求走 `full/delta` 并正确应用 `edits`。

### T3 跨文件打开与编辑器动作桥
- 文件：新增 `src/lib/ide/editor-actions.ts`、`MonacoEditor.svelte`、`src/lib/ide/lsp-providers.ts`、`src/lib/components/domain/ide/IdeQuickOpen.svelte`
- 内容：按 D6 注册 `registerEditorOpener`；按 D23 建立活跃编辑器桥并在命令面板新增 LSP 命令；补 i18n 文案。
- 验收：跨文件定义/引用跳转能打开目标文件并定位；命令面板可触发格式化/重命名/引用/定义/快速修复等动作。

### T4 多服务器聚合与交互能力增强
- 文件：`src/lib/ide/lsp-providers.ts`、`src/lib/ide/lsp-client.ts`
- 内容：按 D7 改造各 provider 为多客户端聚合/回退；按 D8/D9 增强补全与触发字符；按 D24 修复 `resolveCodeAction` 与 `workspaceEditToMonaco`；按 D10 新增 documentHighlight/documentLink/codeLens/documentColor 及其 initialize 声明。
- 验收：双客户端场景下补全/代码动作/悬停/内联提示合并，导航类在首个服务器为空时回退；新增 provider 在假服务器下请求可达；文件操作型 WorkspaceEdit 不再抛错。

### T5 服务器请求、诊断与保存链
- 文件：`src/lib/ide/lsp-client.ts`、`src/lib/ide/lsp-providers.ts`、`src/lib/ide/file-decorations.ts`、`src/lib/components/domain/ide/IdeProblemsPanel.svelte`、`src/lib/stores/preferences.svelte.ts`、`src/lib/components/domain/settings/AppearanceSettings.svelte`、`src/lib/components/domain/ide/MonacoEditor.svelte`、`src/lib/components/domain/settings/PortabilitySettings.svelte`（按需）
- 内容：按 D12 处理 showDocument/showMessage/showMessageRequest/logMessage；按 D14 实现 pull resultId/unchanged/跨文件失效；按 D16 扩展 ProblemEntry 与 Problems 面板筛选/搜索/快速修复；按 D17 实现 didSave includeText 与 formatOnSave/codeActionsOnSave 偏好及保存链。
- 验收：`unchanged` 报告不再清空诊断；Problems 面板可筛选搜索并触发快速修复；开启 formatOnSave 后 Ctrl+S 先格式化再落盘；偏好持久化并可重置。

### T6 兜底与细节修正
- 文件：`src/lib/ide/lsp-providers.ts`、`src/lib/ide/lsp-client.ts`
- 内容：按 D19 增加同文件定义兜底；折叠 kind 字符串映射修正；`onTypeFormatting` 能力门控；i18n 文案补齐；相关单测（`languageForPath`、`folding`、`apply-edit` 等新增/更新）。
- 验收：`npm run test`、`npm run typecheck`（或 `npm run check`）通过；`npm run lint:i18n` 通过。

## 三、明确不做项（汇总）

- D2 Shebang 识别
- D11 调用层级 / 类型层级
- D13 `workspace/applyEdit` 文件创建/重命名/删除
- D15 `workspace/diagnostic` 全量工作区诊断
- D18 外部格式化器兜底
- D20 抑制 Monaco 内建 TS 补全/hover
- D21 位置编码改为 UTF-8
- D22 语言服务器配置管理 UI
- D12 中的 `$/progress` 可视化

## 四、验证计划

- 前端：`npm run test`（新增语言映射/折叠/编辑解析单测）、`npm run typecheck`、`npm run lint:i18n`、`npm run lint:ui`（若新增 UI 组件）。
- 行为：无 LSP 时所有新 provider 静默且语法高亮正常；假服务器/真实服务器下验证语义高亮、跨文件跳转、多服务器合并、诊断 unchanged、保存格式化与代码动作。
- 交付：全部变更生成一个 git patch 文件，供本地仓库应用。
