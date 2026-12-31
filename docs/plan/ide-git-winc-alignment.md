# IDE Git 面板对齐 winc 的细化方案

前置：`docs/plan/ide-git-backend-queries.md`、`docs/plan/ide-git-commit-view.md`、`docs/plan/ide-git-log-panel.md`、`docs/plan/ide-git-diff-editor.md`、`docs/plan/ide-git-leftover-closure.md`。
对照参考：winc（`DEEIX-AI/winc`，commit `bb813bb`）的提交侧栏、日志面板、差异标签与编辑器内 Git 集成。
范围：`apps/web-app` 的 IDE 页面 Git 面板（`IdeGitPanel.svelte`、`IdeLogPanel.svelte`、`FileDiffTab.svelte`、`MonacoDiffEditor.svelte`、`MonacoEditor.svelte`）与 `lib/git/*`。`/git` 页继续作为完整工作台，不改变其语义。

## 现状与目标

当前 IDE 面板与 winc 的主干已同构：勾选式/暂存区双模式、冲突横幅、推送预览、AI 提交信息、日志面板（提交图、筛选、文件历史、多选批量、改写动作）均已落地。差距集中在五处：面板无键盘操作、diff 标签缺少丢弃与取回、勾选式提交只支持整文件、最近提交区过于单薄、分支与工作树操作缺细节。

本轮目标是把上述五处补齐到与 winc 一致的交互闭环，全部复用现有动作注册表与后端能力，不新增服务端接口。

## 最终决策点

| 编号 | 决策点 | 最终决策 |
|---|---|---|
| D1 | 本轮范围 | 实施阶段一 T1–T8；阶段二（T9–T12）与阶段三（T13–T17）只固化方案与决策，本轮不实施 |
| D2 | IDE 面板键盘模型 | 事件绑定在面板根节点（焦点在面板内才生效），不注册全局监听，不与编辑器、终端、文件树抢键；`j/k` 与方向键移动行焦点，`Space` 切换勾选/暂存，`Enter` 打开差异，`d` 放弃改动（走确认），`r` 刷新，`Esc` 清除行焦点；输入框、文本域、下拉与对话框打开时不处理 |
| D3 | 勾选式与暂存区在面板内的 Space 语义 | 勾选式下 Space 切换该文件的提交勾选；暂存区下 Space 对非冲突文件执行暂存切换；目录行 Space 折叠/展开目录，与 `Enter` 一致 |
| D4 | diff 丢弃所选 | 仅 `unstaged` 基准可用；整段覆盖时调用 `discard.hunk`，部分行调用 `discard.lines`；必须经确认对话框（服务端 `needs_confirm`，确认值由通道按 `path` 自动派生）；从高 hunk 序号向低执行，成功后清空选择并重新加载 |
| D5 | diff 取回左侧改动 | 仅 `unstaged` 基准且未缺失原始版本可用；纯客户端文本替换，等价一次普通编辑，可撤销，不自动保存；按 hunk 头解析新文件侧行号，从高到低替换，避免行号漂移；暂存区、提交与范围 diff 只读，不提供入口 |
| D6 | 局部提交选择模型 | diff 中的选择同步到按（连接，路径）隔离的共享存储；勾选式提交时，某文件存在局部选择则只提交所选 hunk/行（`commit.direct` 的 `selection` 参数），无局部选择则按整文件提交；未勾选但存在局部选择的文件视为已选；暂存区模式不使用局部选择；提交成功后清除对应路径的局部选择，快照刷新时按路径存在性裁剪 |
| D7 | 最近提交区升级 | 展示迷你提交图（复用 `assignGraphLanes`）、提交引用徽章与悬停详情卡（作者、时间、完整说明、改动文件列表，按提交号缓存并懒加载）；不伪造"未推送"逐条标记，领先/落后只在面板头部按上游计数展示；单击仍打开日志并定位该提交 |
| D8 | 分支选择器增强 | 收藏与固定 trunk 按仓库根路径存本地存储（`wf.ide.v1.git.branchPrefs`），选择器新增收藏分组与 trunk 标记；分支菜单新增收藏/取消收藏、固定/取消固定 trunk、重命名、复制分支名；重命名走输入对话框调用 `branch.rename`；点击分支签出时若工作区有改动，先弹询问框，二选一：携带改动切换（直接签出）或储藏后切换（`stash.push` 含未跟踪后再签出） |
| D9 | 工作树移除 | 非当前工作树行提供移除按钮，走确认对话框调用 `worktree.remove`（确认值由通道按 `path` 派生）；当前工作树不提供入口；不做清理失效工作树（后端无对应动作，本轮不新增） |
| D10 | 提交信息历史翻阅 | 提交信息框内 `↑`/`↓` 在光标位于首行起始或内容为空且无选区时翻阅最近提交信息；翻阅前保存当前草稿，`Esc` 或翻回起点恢复草稿；手动编辑后重置翻阅位置 |
| D11 | i18n | 新增文案同时写入 `messages/fragments/domain.{en,zh}.json` 与 `messages/fragments/pages.{en,zh}.json`，中英文键一一对应，不保留未引用键 |
| D12 | 验证口径 | 纯逻辑放 `lib/git/*.ts` 并补 vitest 单测；前端跑 `npm test`、`npm run check`、`npm run lint:ui`、`npm run lint:i18n`；后端无改动 |
| D13 | 不做事项（本轮） | 不新增服务端接口与动作；不实现合并差异标签、整列 blame/改动卡片/三栏合并、日志比较与交互式变基、提交前格式化、changelists、多仓合并视图、信任门禁、askpass、命令输出面板、stash 文件预览（需要新查询与 schema 重新生成，留待阶段二/三） |

## 任务清单

### 阶段一（本轮实施）

| 编号 | 任务 | 涉及文件 |
|---|---|---|
| T1 | IDE 面板键盘化 | `lib/git/ide-keys.ts`、`lib/git/ide-keys.test.ts`、`IdeGitPanel.svelte` |
| T2 | diff 标签丢弃所选 | `FileDiffTab.svelte`、`lib/git/selection.ts` |
| T3 | diff 标签取回左侧改动 | `lib/git/diff-revert.ts`、`lib/git/diff-revert.test.ts`、`FileDiffTab.svelte` |
| T4 | 勾选式局部提交 | `lib/git/partial-selection.svelte.ts`、`lib/git/selection.ts`、`lib/git/selection.test.ts`、`FileDiffTab.svelte`、`IdeGitPanel.svelte` |
| T5 | 最近提交区升级 | `IdeGitPanel.svelte`（复用 `lib/git/graph.ts`、`getCommitFiles`） |
| T6 | 分支选择器增强 | `lib/git/branch-prefs.ts`、`lib/git/branch-prefs.test.ts`、`IdeGitPanel.svelte` |
| T7 | 工作树移除入口 | `IdeGitPanel.svelte` |
| T8 | 提交信息历史翻阅 | `IdeGitPanel.svelte` |

### 阶段二（后续实施，本轮只固化决策）

| 编号 | 任务 | 关键决策 |
|---|---|---|
| T9 | 合并差异标签（全部未提交更改 / 提交全部改动） | 新建多段 diff 标签，复用 `FileDiffTab` 的单文件模型；段间跳转、折叠、查找、逐段暂存/丢弃与 blame 共用同一套纯函数；先在 IDE 内提供入口，`/git` 页保持现状 |
| T10 | 编辑器内 Git 深化 | 行号栏改动卡片（上一处/下一处/回滚/打开差异）复用 `git-diff-lines.ts`；整列 blame 复用后端 `blame --contents` 通道；三栏合并以中间可编辑、两侧只读随动实现，不改冲突解析格式 |
| T11 | 日志面板高级能力 | 比较两提交/分支复用 `diff/range`；交互式变基对话框复用 `/git` 的 todo 编辑器与 `rebase.interactive`；多选合并 diff 复用多选文件合并逻辑；列配置、引用弹窗、作者头像为纯展示增强 |
| T12 | 提交前辅助 | TODO 检查在前端基于待提交 diff 扫描新增行并提示不拦截；格式化前移作为服务端动作另行评估；模板在信息为空时自动填入且未改动不提交 |

### 阶段三（依赖服务端能力，本轮只固化决策）

| 编号 | 任务 | 关键决策 |
|---|---|---|
| T13 | Git 仓库信任门禁 | 参照 LSP 信任模式，按配置/hooks 指纹在打开仓库时确认；未信任时禁用写动作并说明原因 |
| T14 | askpass 交互通道 | runner 捕获凭据请求，经事件推送到前端表单回填，支持登录、私钥口令与主机密钥确认；`/git` 与 IDE 共用 |
| T15 | 命令输出/钩子输出面板 | 记录写操作完整输出与 hooks 输出，IDE 内可查看，替代当前只有进度末行与错误摘要 |
| T16 | 仓库管理入口 | clone/init/远程仓库增删改/标签推送删除/子模块面板在 IDE 内可达，并补文件行网页链接 |
| T17 | 推送安全与工作树清理 | 上游被改写检测与二次确认；工作树清理失效项需新增服务端动作后再开放入口 |

## 阶段一各任务细化

### T1 IDE 面板键盘化

- 新增纯函数模块 `lib/git/ide-keys.ts`：输入按键、修饰键、目标是否可编辑与对话框是否打开，输出动作（上移、下移、切换、打开、放弃、刷新、清除）或空；单测覆盖输入框忽略、对话框忽略、修饰键忽略、`j/k` 与方向键等价、大小写不敏感。
- 面板按当前分组、折叠状态与平铺/树布局展开可见行列表（文件行与目录行），维护行焦点键；`j/k` 在可见行间移动并滚动到可视区域；`Space` 按 D3 执行；`Enter` 打开文件差异或折叠目录；`d` 对非冲突文件走现有放弃确认；`r` 触发面板刷新；`Esc` 清除行焦点。
- 行焦点用独立高亮样式表示，不改变勾选状态；点击行同步更新行焦点。根节点声明 `tabindex="-1"` 以接收焦点链进入面板后的键盘事件，并带键盘提示的 `title`。

### T2 diff 标签丢弃所选

- 选择工具条在 `unstaged` 基准下新增"丢弃所选"按钮，禁用条件为无选择或忙碌；点击弹确认对话框，确认后按选择条目从高 hunk 序号向低依次调用 `discard.hunk`（整段）或 `discard.lines`（部分行），失败以 toast 报错，成功后清空选择并重新加载。
- 选择条目的整段判定复用现有"覆盖全部可选行"逻辑，不新写判定。

### T3 diff 标签取回左侧改动

- 新增纯函数模块 `lib/git/diff-revert.ts`：根据差异行与选择集合计算取回后的工作区文本。解析 hunk 头的旧/新侧起始与行数，新侧范围为上下文行与新增行；选中的新增行被移除，选中的删除行被恢复，未选中行保持原样；整段选择等价于该 hunk 全部可选行；多个 hunk 从后往前替换。
- 单测覆盖：单 hunk 整段取回、单 hunk 部分行取回、多 hunk 行号漂移、新增文件与纯删除场景、无选择时原样返回。
- 工具条在 `unstaged` 且原始版本存在时新增"取回左侧改动"按钮，启用条件为有选择；执行后通过 `ide.updateContent` 写入编辑器内容并固定 diff，不自动保存，清空选择。

### T4 勾选式局部提交

- 新增共享状态模块 `lib/git/partial-selection.svelte.ts`：按（连接，路径）键保存局部选择条目（hunk 序号 + 行号列表，整段时行号为空），提供读取、写入、清除、按路径裁剪与路径集合派生。
- `FileDiffTab` 在 `unstaged` 基准下把选择同步到共享存储，并在加载时从共享存储恢复；暂存、丢弃、取回成功或选择清空时同步清除。
- `selection.ts` 的 `buildCommitRequest` 增加局部选择输入：有局部选择的路径输出 `selection` JSON（每项含 `path`、`hunkIndex`、整段省略 `lines`、部分行输出逗号分隔行号），无局部选择的路径保持 `paths` 整文件语义；两者同时存在时以 `selection` 表达全部选中项。`commitBlocker` 把局部选择路径视为已选。
- `IdeGitPanel` 计算"已选路径 + 局部选择路径"的合并集合用于提交与阻塞判断；文件行显示局部勾选标记与提示；提交成功后清除对应路径的局部选择；快照刷新时裁剪已不存在的路径。

### T5 最近提交区升级

- 最近提交列表取前 8 条，用 `assignGraphLanes` 计算车道，按 `/git` 页提交行的车道样式渲染迷你提交图（竖线与圆点，仅展示层）。
- 每行在主题前展示最多两个引用徽章（当前分支、本地分支、标签，按优先级取），悬停提示完整引用。
- 悬停提交行时在行旁显示详情卡：主题、正文（截断展示）、作者与相对时间、短提交号、改动文件数与前若干文件及状态；文件列表通过 `getCommitFiles` 懒加载并按（连接，提交号）缓存，失败时只展示基础信息。
- 单击行为保持打开日志并定位该提交；不增加未推送逐条标记，避免与真实拓扑不一致。

### T6 分支选择器增强

- 新增 `lib/git/branch-prefs.ts`：按仓库根路径读写收藏列表与固定 trunk，存 `localStorage` 的 `wf.ide.v1.git.branchPrefs`；纯函数提供收藏切换、trunk 设置/取消与分组排序（收藏优先、其余保持后端顺序），单测覆盖切换、去重与损坏数据回退。
- 分支选择器新增"收藏"分组，本地分支行提供收藏切换按钮与 trunk 标记；分支菜单新增收藏/取消收藏、固定/取消固定 trunk、重命名、复制分支名；重命名弹输入对话框，提交调用 `branch.rename`（参数 `from`、`to`）。
- 签出分支前若存在工作区改动（变更列表非空），先弹询问对话框：携带改动切换直接调用签出；储藏后切换先 `stash.push`（包含未跟踪）再调用签出；取消则不做任何操作。远程分支签出复用同一流程。

### T7 工作树移除入口

- 工作树分组内非当前工作树行新增移除按钮，点击弹确认对话框（危险样式），确认后调用 `worktree.remove`（参数 `path`）；当前工作树不显示该按钮。

### T8 提交信息历史翻阅

- 提交信息文本域监听按键：无选区且光标位于首行起始（或内容为空）时 `↑` 翻阅更早的一条提交信息，`↓` 反向翻阅；首次翻阅前保存当前草稿，翻回起点或按 `Esc` 恢复草稿；直接编辑内容后重置翻阅位置；最多取最近 6 条，与现有历史菜单一致。

## 验证

- 纯逻辑：`lib/git/ide-keys.test.ts`、`lib/git/diff-revert.test.ts`、`lib/git/selection.test.ts`（补充局部提交与阻塞用例）、`lib/git/branch-prefs.test.ts`。
- 前端：`npm test`、`npm run check`、`npm run lint:ui`、`npm run lint:i18n`。
- 后端无改动，不触发 Rust 构建。

## 实施结果

- 阶段一 T1–T8 全部落地：新增 `ide-keys`、`diff-revert`、`partial-selection`、`branch-prefs` 四个前端模块及对应单测，扩展 `selection` 的局部提交与阻塞判定，改造 `FileDiffTab` 与 `IdeGitPanel`。
- 验证：`npx vitest run src/lib/git` 共 14 个测试文件、132 项全部通过；`npm run check` 为 0 错误 0 警告；`npm run lint:ui` 通过；`npm run lint:i18n` 通过（仅余既有的 `domain.triggerForm.hookTypePlaceholder` 死键提示）。
- 全量 `vitest run` 中 `src/lib/api/mock/coverage.test.ts` 的 `POST /api/v1/lsp/trust` 缺少 preview mock 属于既有失败，与本次改动无关。
- 阶段二与阶段三未实施，决策已固化在上文，后续按任务编号推进。
