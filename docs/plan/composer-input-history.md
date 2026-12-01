# 输入框历史：现状评估与前端补齐方案

> 状态：已实施完成。任务一至任务三全部落地并验证通过，详见第六节。Rust 侧（`wf-tui` / `wf-mini`）已覆盖 `ref/pi` 能力，本次无改动；改动只在前端。

## 一、结论摘要

`ref/pi` 的输入历史是编辑器内存态：提交时入库、方向键浏览、草稿暂存、多行守卫，进程结束即丢。当前 `wf-tui` 与 `wf-mini` 已是其超集（持久化文件、条数上限、去重、联想后缀、反向搜索或前缀过滤、会话恢复播种），行为对齐且更强。前端是唯一缺口：只有按会话保存的未发送草稿，没有已发送历史，方向键被联想弹窗独占。因此补齐范围限定在 `apps/web-app`，不新增后端接口，不改 Rust。

## 二、现状核对

- `ref/pi`：`tui/src/components/editor.ts` 持有 `history/historyIndex/historyDraft`，`addToHistory` 做去空、去连续重复、上限 100；`navigateHistory` 在首次进入浏览时快照草稿，越过最新恢复草稿；多行时仅首/尾可视行触发历史，其余走光标移动；调用方在普通提交、`!` 命令、steer/followUp、压缩排队、回放播种等全路径入库；无文件、无搜索、无联想。
- `wf-tui`：`tui-components/src/composer.rs` 的 `Composer` 为 oldest-first 双端队列，上限 200，去空与末条去重；`submit` 入库并同步追写 `~/.local/state/wf/tui_history`，启动读尾，回放用户行经 `seed_older` 前插；浏览用 `browse/stash`，光标首尾放置与 `pi` 同构；另有最新前缀幽灵后缀与 `Ctrl+R` 大小写不敏感反向搜索。
- `wf-mini`：`input/history.rs` 的 `History` 为 oldest-first 内存加纯文本文件（`mini_history`，标志与环境可改路径、上限与禁用），上限 200 可配；`editor/core.rs` 做前缀过滤浏览与幽灵建议，另有 `Alt-.` 尾词插入与 `/history`、`/rerun` 显式命令；失败提交经 `keep_failed_input` 入库以便重试。
- 前端：`Composer.svelte` 只持有未发送 `draft`，经 `sessions.setDraft` 按会话键落 `localStorage`；发送后清空丢弃；`ArrowUp/Down` 只服务联想弹窗；无历史存取、无浏览、无持久化。

## 三、目标与非目标

- 目标：前端获得与 `pi` 基线对齐的输入历史——发送入库、方向键召回、草稿暂存、多行守卫、跨会话持久化；与现有草稿、联想、队列、斜杠命令互不干扰。
- 非目标：不做幽灵补全、不做 `Ctrl+R` 搜索、不做 `/history` 命令；不碰 Rust 与后端；历史仅存纯文本，不存附件与图片。

## 四、任务分解

- 任务一：新增前端历史存取模块。位置为 `lib/chat` 下的新文件，职责为上限、清洗、持久化键与纯浏览状态机； oldest-first 数组，`trim` 为空跳过，与末条连续重复跳过，上限 200 淘汰最旧；`localStorage` 读写 best-effort，键独立于草稿键；提供首行/尾行判定与上下导航的纯函数以便单测。
- 任务二：`Composer.svelte` 接入。普通发送、排队发送与斜杠命令统一在清空前入库一次；联想可见时方向键仍归联想；无联想时折叠选区且光标在首行响应 `Up`、在尾行响应 `Down`，否则放行给原生光标移动；首次进入浏览暂存草稿，越过最新恢复草稿并回到行尾；任何输入、切换会话草稿、清空编辑器即退出浏览。
- 任务三：集中验证。新增单测覆盖入库清洗、上限淘汰、浏览往返与草稿恢复、首尾行判定；运行前端定向单测与类型检查各一次，输出重定向到文件后读取。

## 五、实施结果

- 新增 `apps/web-app/src/lib/chat/composer-history.ts`：oldest-first 数组、上限 200、`trim` 去空、末条连续去重、超限淘汰最旧；`localStorage` 独立键持久化，读写 best-effort；浏览索引沿用 `ref/pi` 方向（-1 草稿、0 最新）；首尾行判定与导航均为纯函数。
- 新增 `apps/web-app/src/lib/chat/composer-history.test.ts`：覆盖清洗去重、上限淘汰、新旧映射、不回绕往返、首尾行判定。
- 接入 `apps/web-app/src/lib/components/chat/Composer.svelte`：普通发送、排队发送、斜杠命令统一在清空前入库一次，排队出队不再重复入库，发送被拒不入库；无联想且选区折叠时首行 `Up`、尾行 `Down` 召回，其余放行原生光标；首次进入浏览暂存草稿，越过最新与 `Esc` 恢复草稿；输入、切换会话、清空编辑器退出浏览；召回后光标置尾并聚焦。

## 六、验证标准

- 空与纯空白不入库，连续重复不产生新条，超限时最旧淘汰且顺序保持 oldest-first。
- `Up` 从最新往最旧单步，止于最旧不回绕；`Down` 越过最新恢复进入浏览前的草稿。
- 联想弹窗打开时方向键不触历史；多行中间行方向键只移动光标；发送斜杠命令同样可被召回。
- 定向单测通过，类型检查通过。

本次验证：定向单测 5 项通过；`npm run check` 零错误零警告；`prettier --check` 通过。
