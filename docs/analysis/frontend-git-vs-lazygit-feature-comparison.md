# 前端 Git 页面与 lazygit 功能清单及差异分析（基线）

> 分析对象一：`jesseduffield/lazygit`，经 `git clone --depth 1 https://github.com/jesseduffield/lazygit.git` 拉取至 `/tmp/lazygit`，基线提交 `9728995ae33f76fce59b026d4ffe4070fecdd459`。
> 分析对象二：当前项目 `apps/web-app` 的 `/git` 页面以及 `crates/app/wf-api/src/git` 动作域。
> 资料依据：lazygit 的 `README.md`、`docs/keybindings/Keybindings_en.md`、`docs/Undoing.md`、`docs/Fixup_Commits.md`、`docs/Range_Select.md`、`docs/Stacked_Branches.md`；本项目 `apps/web-app/src/routes/git/+page.svelte`、`src/lib/git/*`、`src/lib/components/domain/git/*`、`src/lib/services/git.ts`、`src/lib/stores/git.svelte.ts`、`crates/app/wf-api/src/git/registry.rs` 与 `actions/*.rs`。
> 说明：本文件为对齐实施前的基线盘点；对齐后的复评见 `docs/app/git-vs-lazygit-difference.md`，设计方案见 `docs/plan/git-lazygit-alignment-plan.md`。

## 1. 基线速览

| 维度 | lazygit | 本项目前端 Git 页面（基线） |
|---|---|---|
| 形态 | 终端 TUI（Go），单进程直接调用 `git` | 浏览器页面（SvelteKit + Svelte 5）+ Rust `wf-api` 动作域，服务端执行 `git` |
| 规模 | 23 个按键上下文，333 条键位行（含别名重复展示） | 80 条前端动作绑定；后端注册表 86 项动作（80 项可用、6 项显式不可用） |
| 侧栏面板 | status / files / worktrees / submodules / branches / remote branches / remotes / tags / commits / reflog / stash | status / files / conflicts / worktrees / submodules / branches / remotes / tags / commits / reflog / stash |
| 主视图 | 通用 diff、staging 双栏、合并冲突交互、提交信息弹窗、自定义 diff 渲染器 | diff、staging、blame、commitFiles |
| 键盘模型 | 全量键位 + 多别名 + YAML 自定义绑定 + 自定义命令 | 单字符别名 / 全名 / `g` 前缀直达；帮助弹窗搜索；设置页覆盖单键 |
| 安全模型 | 内置确认弹窗，效率导向 | 四档危险等级、参数对话框、破坏性/改写历史确认、改写历史键入目标、路径校验与写锁 |
| 撤销 | 基于 reflog 的 `z`/`Z`，覆盖提交与分支，不含工作区 | reflog + 本地 redo 栈，`Z`/`Y`，提示条撤销入口与命令日志按钮 |
| 扩展能力 | 自定义命令、自定义 diff 渲染器、补丁构建、bisect、GitHub PR、git-flow、堆叠分支、最近仓库、多键配置 | 内嵌 PTY 终端、命令日志、blame 视图、独立冲突面板与按块解决、动作注册表漂移检测、响应式布局、URL 深链、IDE 跳转、单键自定义 |

基线结论：项目已覆盖高频日常链路，主要差距集中在高级历史手术、比较/检索辅助视图、扩展配置体系、远程分支工作流、范围选择批量操作与托管平台集成。

## 2. lazygit 功能清单

### 2.1 全局能力

刷新 `R`；推送/拉取 `P`/`p`（无上游提示、堆叠分支联动）；撤销/重做 `z`/`Z`；命令日志选项 `@`；合并/变基选项 `m`；执行 shell 命令 `:`；自定义补丁选项 `<ctrl+p>`；屏幕模式 `+`/`_`；diff 渲染器 `|`/`\`；空白处理 `<ctrl+w>`；diff 上下文/重命名阈值 `{}`/`()`；diff 两个引用 `W`/`<ctrl+e>`；过滤选项 `<ctrl+s>`；主视图文件跳转 `<ctrl+g>`；帮助 `?`；退出 `q`/`<ctrl+c>`；挂起 `<ctrl+z>`；最近仓库 `<ctrl+r>`；配置编辑 `<alt+shift+c>`；检查更新；分支日志模式 `a`/`A`；列表翻页/首尾/范围选择/搜索/横向滚动（`,` `.` `<` `>` `v` `shift+上下` `/` `H` `L` `]` `[`）。

### 2.2 面板与对象动作

| 面板 | 主要能力 |
|---|---|
| Files | `space` 暂存切换、`a` 全部暂存、`c`/`w`/`C` 提交（常规/免钩子/编辑器）、`A` amend、`d` 丢弃菜单、`D` 重置菜单（含 nuke）、`g` 上游重置、`s`/`S` 储藏、`i` 忽略或排除、`r` 刷新、`<ctrl+f>` 查找 fixup 提交、`e`/`o` 外部编辑器/默认应用、`` ` ``/`-`/`=` 文件树、`<ctrl+o>` 复制路径、`<ctrl+t>` 外部 diff、`M` 合并冲突菜单、`f` fetch、行来源跳转与前进后退 |
| Main panel | `a` 整 hunk/逐行切换、`v` 行范围选择、`space` 暂存/取消暂存、`d` 丢弃、`E` 编辑 hunk、`h`/`l` hunk 导航、`n`/`N` 文件导航、`<enter>` 展示行来源、`<ctrl+g>` 文件跳转、`G` 打开 PR 行链接、`e`/`o` 外部打开、`<tab>` 切 diff 侧栏、`c`/`w`/`C`/`<ctrl+f>` 提交与 fixup 基准、`u` 提交信息浮层、合并冲突 `<space>`/`b`/`z`/`M` |
| Commits / Reflog | `s` squash、`f` fixup、`F` 创建 `fixup!`、`S` 应用 autosquash、`r`/`R` reword、`d` drop、`e` 编辑、`i` 开始交互式变基、`p` 变基中 pick、`<ctrl+j/k>` 移动提交、`C`/`V` 复制粘贴 cherry-pick、`A` 修正旧提交、`a` 提交属性、`t` revert、`B` 变基基准、`n` 新建分支、`T` 新建标签、`N` 移动提交到新分支、`w` 新建 worktree、`<space>` 检出、`g` 重置菜单、`m` 变基选项、`y` 复制提交属性、`o` 浏览器打开、`u` 提交信息、`*` 选中当前分支提交、`<ctrl+l>` 日志选项、`<ctrl+t>` difftool、`<enter>` 提交文件 |
| Commit files | `c` 检出文件、`d` 丢弃该提交对文件改动、`o`/`e`/`<ctrl+t>` 外部打开、`<space>`/`a` 自定义补丁选择、`<enter>` 聚焦 diff、`u` 提交信息、文件树、复制路径/内容 |
| Branches / Remote branches | 检出、按名称检出、上一分支、强制检出、新建、移提交到新分支、删除本地/远程、变基、合并菜单、快进、重置、改名、上游菜单、新标签、新 worktree、排序、查看提交、bisect、git-flow、PR 能力、复制分支名；远程分支具对应能力 |
| Remotes / Tags / Stash / Worktrees / Submodules / Status | Remotes 查看分支、新增/移除/编辑/fetch/fork remote；Tags 检出/新建/删除（本地/远程）/推送/重置/worktree/bisect；Stash 应用/弹出/删除/转分支/worktree/重命名/查看文件；Worktrees 新建/切换/编辑器打开/移除；Submodules 进入/移除/更新/新增/改 URL/初始化/批量选项；Status 最近仓库、编辑配置、检查更新、全部分支日志 |

### 2.3 重点专题

行/块级暂存；交互式变基；cherry-pick 复制粘贴；bisect；nuke 工作区；修正旧提交；过滤；自定义命令；worktrees 上下文创建；Rebase magic 自定义补丁；变基基准 `--onto`；reflog 撤销重做；提交图；比较两个提交；fixup 工作流；堆叠分支；GitHub PR；git-flow；自定义 diff 渲染器；范围选择。

## 3. 本项目前端 Git 页面基线功能

### 3.1 结构

- 顶栏：分支、上游 ahead/behind、进行中操作徽章、终端与 IDE 按钮。
- 左侧板区 11 面板：status；files/conflicts/worktrees/submodules；branches/remotes/tags；commits/reflog；stash。每组同时显示一个面板。
- 主视图：diff、staging（未暂存/已暂存上下两块，逐 hunk/逐行勾选）、blame、commitFiles。
- 底部：键位输入、状态栏、命令日志（最近 8 条 + 撤销/重做）、内嵌 PTY 终端、过滤框；响应式两档布局；URL 面板/标签深链。
- 导航：`j/k`/方向键、`[`/`]`、`g`+键直达、`1`/`2`、二次回车进入详情、`Esc` 逐级回退、`?` 帮助、`/` 过滤、`Ctrl+/` 键输入。

### 3.2 基线动作能力

- 文件与暂存：单文件/路径/全部暂存、取消全部、丢弃、hunk 与行级暂存/取消/丢弃、忽略、提交、直接提交、amend、储藏、文件树与目录暂存、blame。
- 冲突：整文件 ours/theirs、按块解决、diff3 基线、IDE 定位；进行中 continue/abort/skip。
- 提交与历史：revert、cherry-pick、reword、squash、fixup、drop、交互式变基计划（近十个提交、单个 reword 信息）、在提交处建分支/标签、reset soft/mixed/hard。
- 分支：检出、新建、删除、改名、合并、快进、变基、设置/取消上游。
- 远端与同步：push、push force-with-lease（经失败提示）、pull（`--ff-only`）、fetch（远端面板）、remote 增删改 URL。
- 标签：删除、推送、检出。储藏：全量 push、pop/apply/drop、转分支、隐藏重命名。
- 工作树：增删、切换、打开（回显 `cd`）。子模块：初始化/更新/新增/删除/改 URL/进入。
- 明确不可用：外部 difftool、托管平台集成、自定义补丁、bisect、worktree/submodule 批量写。
- 安全与反馈：四档危险等级、参数推断与预填、确认/键入确认、失败提示动作、命令日志、网络进度流、WebSocket + 指纹刷新、单键自定义与冲突检测、注册表漂移检测。

## 4. 基线差异要点

| 类别 | 基线缺口 |
|---|---|
| 高级历史手术 | 修正任意旧提交、创建 `fixup!`、批量 autosquash、变基基准 `--onto`、交互式变基重排与任意起点、变基中 pick、移动提交、提交属性、堆叠分支 |
| 远程分支 | 无独立远程分支面板与远程分支动作 |
| 范围选择与批量 | 列表无范围选择，无批量 cherry-pick/revert |
| 提交文件级操作 | commitFiles 仅只读浏览，无检出文件版本/丢弃该提交对文件改动/自定义补丁 |
| 其他 | 比较两个提交、提交信息浮层、提交日志选项、结构化过滤、主视图搜索、冲突逐 hunk 交互与撤销解决、外部编辑器/difftool、自定义命令/渲染器、最近仓库、git-flow、GitHub PR、bisect |

同时，本项目基线相对 lazygit 的优势：Web 安全加固、可发现性、独立冲突面板与逐块解决、实时推送与进度、响应式与深链、内嵌终端与 IDE 联动、blame 视图。
