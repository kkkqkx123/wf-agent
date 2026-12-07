# i18n 残留硬编码消除与检查脚本加固

## 背景

`lint:i18n`（fragment 合并 → en/zh parity → 硬编码扫描 → 死键报告）全绿，2324 key 无漂移。但复核发现扫描脚本只覆盖 `src/routes` + `src/lib/components` 下的 `.svelte` 文件（164/194），且仅有三条正则：文本节点、部分属性、部分 prop 形式。以下三类用户可见字符串游离在保障之外：通用 primitives 的英文默认值、`.svelte.ts`/`.ts` 中的 toast 首参字面量、表达式内的零散字面量。另脚本未接入任何自动门，全靠人工记得跑。

## 目标与非目标

目标：消除已核实的残留硬编码，把最集中的 toast 通道纳入静态检查，保持 `lint:i18n` 全绿（含 `--strict`），`typecheck` 通过。

非目标：Rust 侧（TUI/CLI/server）保持英文 only，本期只在文档中明确作用域，不做 Rust i18n 基建；后端/校验器透传的动态文案（如 `e.message`、validator problems）不入 key；表达式内零散字面量（如三元分支里的短词）本次手工修复，不为其加通用正则（误报率高，见下文取舍）。

## 方案

### key 归属

沿用既有 fragment 划分：路由面进 `pages.*`，执行器与通用概念进 `domain.*`，chat 相关进 `chat.*`，动作词优先复用 `common.*`。新增命名空间只有一个：`chat.session.*`，收拢会话发送守卫类 toast（选模型、选工作流、轮次忙等）。按钮动作词（Retry、Save、Discard）全部复用 `common.*` 现有 key，不重复造。

### 通用 primitives 默认值改用翻译

`src/lib/ui` 组件已普遍直接调 `t()`（Dialog、DiffView、Select 均有先例），本次把英文默认值替换为同语义 key：ErrorState 的 Retry 用 `common.retry`，UnsavedChangesDialog 的三处默认值、JsonViewer 的 Collapse/Expand/截断/空态、JsonEditor 与 DropdownMenu 的 label 默认值各补 `common.*` 新 key。调用方已传翻译 prop 的（如 TemplateImportDialog）不受影响；没传的（如设置页对话框、模板详情页对话框）自动获得翻译，无需改调用点。prop 默认值在组件初始化时求值一次，而 locale 切换走 `setLocale` 默认整页 reload，因此与模板内 `t()` 的行为一致，不存在新旧 locale 混杂问题。

### toast 通道逐文件认领

chat 会话、模板编辑会话、git 工作台、Composer、ChainSection、嵌套循环卡片、任务创建面板七处，把首参字面量替换为新 key，动态部分（文件名、数量、holder、后端错误）收敛为 `{name}`/`{count}`/`{reason}` 占位符，第二参的后端透传保持原样。模板编辑会话文件新增 `t` 导入，其余文件已有。

### 检查脚本加固

`check-i18n-coverage.mjs` 做三处扩展：扫描面从“两目录 `.svelte`”扩大为全 `src` 的 `.svelte`/`.svelte.ts`/`.ts`（排除 paraglide 生成目录、fixtures/mock、测试文件）；规则在现有三条上加两条——prop 默认值形式（`title = '…'` 这类等号写法）与 `toasts.*()` 首参字面量；白名单保留品牌词、JSON 布尔值、语言内名，并新增后端透传口（动态第二参不判）。死键检查已覆盖 `.ts` 引用，保持不动。

不通用化的部分如实记录：表达式内三元短词、动态拼接文案仍靠人工复核，脚本注释中写明这条边界，避免后人误以为脚本是完备的。

### 门禁

死键保持默认 warn、`--strict` 只在发版前手动跑（key 先行、调用后补是正常中间态，不适合卡 PR）。本次不动 CI 接线，只把脚本能力补齐；是否把 `lint:i18n` 接入工作流由仓库统一决策。

## 实施顺序

先补 fragment key（en/zh 同批），再改调用点（primitives 默认值 → toast 七处文件），最后加固脚本并全量验证。primitives 改动影响所有调用方，排在最前。

## 验证

依次跑通：`lint:i18n`（含 `--strict`）、`typecheck`、改动文件的 `prettier --check`。输出重定向到文件后读，避免多次编译。

## 实施结果

加固后的脚本在全 `src` 下又照出约 150 处残留，全部消除：通用 primitives 默认值与正文（ErrorState、UnsavedChangesDialog、JsonViewer、JsonEditor、DropdownMenu、DiffView 共 20 余处）、toast 首参字面量（chat 会话、模板编辑会话、git 工作台、Composer、ChainSection、嵌套循环卡、任务创建面板、文件卡、执行详情）、`.ts` 数据字典标签（状态字典、快捷键目录、git 面板与操作、图例、仪表盘与执行统计、节点筛选、模板表单、模板类型与视图选项）。新增 key 约 230 个，终态 2556 key 双语 parity，`lint:i18n`（含 `--strict`）、`typecheck`、`svelte-check`、相关单测、`prettier --check` 全部通过。刻意保留未翻译的：品牌词与语言内名（白名单）、后端与校验器透传的动态文案、未知状态码的回退原文、mock 与 fixture 样例数据。
