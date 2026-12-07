# 前端 i18n 覆盖缺口分析与补充方案

本文记录两次事项：预生成产物过期导致裸 `tsc` 报错的诊断与解决，以及全仓 i18n 覆盖率的缺口盘点和补充打法。流水线本身（`merge-fragments` 双语 parity、`paraglide compile`、`check-i18n`）健康，问题集中在新 UI 加字符串时漏加 key。

## 预生成问题：诊断与解决

现象：裸 `npx tsc -p tsconfig.json --noEmit` 报 3 个错，`navigation.ts` 中 `/start` 不在 `AppPath` 联合内、`config.navigation.start` 等不在消息键联合内。

根因：两个生成步骤被跳过。`src/lib/paraglide` 与 `.svelte-kit` 均为 gitignored 的本地生成物，`messages/en.json` 里已有新 key，但编译后的 paraglide 输出与 SvelteKit 路由类型仍停留在旧状态。`AppPath` 即 SvelteKit 生成的 `ResolvedPathname`，`/start` 路由存在，只是生成类型过期。

解决：按仓库既定顺序重跑预生成，已验证通过。

- `npm run gen:i18n`（merge 6 个 fragment → paraglide compile），exit 0。
- `npx svelte-kit sync`，exit 0。
- 之后裸 `tsc --noEmit` exit 0；仓库正统入口 `npm run typecheck`（gen:i18n + sync + 双 tsconfig）全链 exit 0。
- `npm run lint:i18n` 通过：2 locales × 2230 keys，en/zh 无漂移。

结论：流水线无损坏，无需改代码。以后所有类型/检查入口必须走 `typecheck`/`check` 脚本，裸 `tsc`/`svelte-check` 不被支持。生成物不入库，换机或清理后首件事就是重跑预生成。

## 覆盖率现状量化

消息库规模 2230 key，静态引用命中 2099 个。

- 真正零引用的死键 107 个（排除 `label: 'page.settings.x'` 这类 `MessageKey` 间接引用，设置页确实用 `t(topic.label)` 消费）。
- 硬编码英文残留下限：纯文本节点约 67 处（22 个文件）、`title`/`aria-label`/`placeholder` 字面量 46 处、`label:`/`header:` 字面量 40 处。
- `common.*` 共享动作词 50 个中有 46 个在用（88 处调用），说明 bulk 翻译时建的共享词是被遵守的，残留的是零散漏网。
- CJK 扫描干净：5 个命中文件全部是有意为之（语言内名 `中文`、mock 中文 fixture、设置页双语搜索关键词），UI chrome 无中文硬编码。

## 缺口分类

### 表格列头与单元格

`executions/+page.svelte` 的 8 列中有 5 列已翻译，`Failed`、`Version`、`Lineage` 三列头硬编码，且 lineage 单元格的 `child`/`rerun`/`root` 也是字面量。其他表格（rag 源表头等）已翻译，这是全仓唯一剩下列头硬编码的表格。

### 筛选器与选项标签

executions 页时间范围（All time、Today、Last 7 days、Last 30 days）、会话形态（All chat、Linear chat、Tree chat）、运行范围（All runs、Root runs、Child runs）三组选项、`CreateTaskPanel` 的 Workflow/Agent/Latest/Checkpoints 三档、`resources` 与 `insights`、`templates` 页的页签（Models/Tools/Scripts/Skills、Query/Audit/Errors/Performance、All/Node/Trigger/Agent/Workflow/Starter）全部硬编码。页签部分与 `config.navigation.*` 存在重复概念，可复用导航 key 或新建 `page.*Tabs`。

### 执行类型名

`ExecutionTypePicker` 中 agent/workflow/chat 三项走 `chat.executionTypePicker.label*`/`detail*`，唯独 tree 项硬编码 `Tree` 与英文说明。key 命名空间已就绪，只差补 `labelTree`/`detailTree` 两个 key 并替换两处字面量。这是用户点名的缺口中最小最明确的一个。

### title 与 aria-label 提示

46 处，集中在三块：chat 树系列组件（TreeCanvas、TreeSessionInspector、TreeBranchBar、TreeTranscript、Composer）、git 看板（GitBoard 的 Status/Files/Conflicts/Worktrees/Submodules/Branches/Remotes/Tags/Commits/Reflog/Stash 等十余个 `TuiPanel title`）、执行检查器与卡片（Live error stream、Nodes、Locate on graph、Annotation、Mark helpful/unhelpful、Pinned workflow version 等）。a11y 文本缺翻译与可视文本缺翻译同等重要，英文 locale 下不可见，中文 locale 下直接暴露。

### 按钮与小字残留

checkpoints 页 Cancel、executions 页 Refresh、WorkflowNestedAgentLoopsCard 的 Retry、SkillsPanel 的 View prompt、ToolsPanel 的 Validate / Run、SkillContentDialog 的 Copy/Close、ExecutionAnnotation 的 Clear/Save、Composer 的 Detail 五档 option、CreateTaskPanel 的 Input preview 等。几乎每个都有现成的 `common.*` 对应 key（cancel、refresh、retry、copy、close、save、clear），属于 bulk  pass 后的漏网，替换即可。

### 死键 107 个

`domain.*` 占 73 个。典型漂移案例：`domain.files.undoLastInput*` 13 个 key 已无人引用，而 `ChainSection` 里 `title="Undo last input"` 却在硬编码——功能重写时旧 key 没删、新实现没用 key，两边错开。`domain.git.mainViewTitle` 等数个 key 同理，对应位置正用着硬编码 `title="Main"`。另有 `app.title`、`common.back/error/items/jsonEditor` 等疑似早期遗留。死键本身不影响运行，但会误导后人以为已有翻译。

### 有意不翻（白名单）

品牌词 `wf-agent`、语言内名（English/中文）、mock 中文 fixture、设置页双语搜索关键词、纯数字与倍率选项（25/50/100、0.5×）、`+error.svelte` 的 stack（开发者向，可顺手收敛到 `page.error.*`）。补充方案与 lint 必须排除这几类，避免误报。

## 补充方案

加 key 遵循现有 fragment 归属：路由面进 `pages.*`（`page.executions.columnFailed` 这类与已有的 `columnWorkflow` 并排），执行器与通用概念进 `domain.*`，chat 树相关进 `chat.*`，动作词优先复用 `common.*`。`ExecutionTypePicker` 的 tree 项直接补 `chat.executionTypePicker.labelTree`/`detailTree`。git 看板优先认领已存在的 `domain.git.*` 死键（先确认 key 语义与当前位置一致，不一致则删旧建新，不要一词两义）。

顺序建议：先收敛有现成 key 的（按钮动作词、git 看板死键认领、tree 两项），再补筛选选项与列头，最后扫 title/aria。死键删除与硬编码替换同一批做，避免二次漂移。

流程补强：`merge-fragments` 与 `check-i18n` 只守 key  parity，不管 UI 是否用 key。建议新增一个轻量扫描脚本，规则为三条：svelte 文本节点出现纯英文首字母大写词、新增 `title=`/`aria-label=`/`placeholder=` 字面量、`label:`/`header:` 字面量（排除数字、内名、fixture 目录），在 `lint:i18n` 后串行执行；另加死键报告（比对 `messages/en.json` 与源码静态引用，未引用即警告，`MessageKey` 间接引用计入）。功能 PR 的完成标准加一条：可见字符串必须来自 key，新 key 必须同时进 en/zh fragment。

## 验证

- `npm run typecheck` exit 0（gen:i18n + sync + 双 tsconfig）。
- `npm run lint:i18n` 通过（fragment parity + 2230 keys parity）。
- 硬编码扫描以本报告的 22 文件清单为基线，补充工作完成后对应文件应清零（白名单除外）。

## 实施记录

按上文顺序已完成全部补充：现有 key 收敛（按钮动作词、`ExecutionTypePicker` tree 项、git 看板认领 `remotes`/`tags`/`mainViewTitle`、`ChainSection` 认领 `undoLastInputTitle`、`ModelsPanel` 认领 `defaultBadge`、`WorkflowInputForm` 旁的 `true`/`false` 按 JSON 布尔值白名单保留）、executions 列头与三组筛选选项、`CreateTaskPanel` 选项与预览文案、三页签（resources/insights 复用 `config.navigation`，templates 新增 `tab*`）、title/aria 全量 sweep（含树系列、git 看板、执行检查器与卡片、嵌套循环、会话详情、模板详情、错误页），删除死键 102 个（2230 − 102 + 新增约 196，最终止于 2324，双语 parity 保持），新增 `scripts/check-i18n-coverage.mjs` 并接入 `lint:i18n`（硬编码按白名单报错、死键默认警告、`--strict` 下失败）。白名单：品牌词、JSON、`true`/`false`、语言内名、设置页双语搜索关键词、mock 中文 fixture。

- `npm run typecheck` exit 0，`npm run lint:i18n` exit 0（2324 keys parity、无硬编码、无死键）。
- `vitest run src/lib/i18n/index.test.ts` 3 passed。
- 全部改动文件 `prettier --check` 通过（对照 HEAD 逐文件确认无无关重排）。
