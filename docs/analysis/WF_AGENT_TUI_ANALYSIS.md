# wf-agent TUI 交互与布局分析报告

## 1. 分析基线

| 项目 | 内容 |
| --- | --- |
| 分析日期 | 2026-12-18 |
| TUI 目标仓库 | `https://github.com/kkkqkx123/wf-agent` |
| wf-agent 版本 | `main@836bbd81312268a7947a6188712f448f9231e951`（分析基线）；复核基线 `main@365ff5ff` |
| 整改状态 | 已按 `docs/plan/tui-remediation-plan.md` 阶段 A–D 全部修复（2026-12-23）；逐项状态见问题清单的回填 |
| 主项目 | `https://atomgit.com/2301_79774860/codebase-translator.git` |
| 主项目版本 | `main@670e47995b5ffcf556196961a466ed0610049596` |
| 分析方式 | 源码控制流审查、布局计算审查、现有测试覆盖审查 |
| 源码修改 | 无 |

### 1.1 范围说明

`codebase-translator` 是普通 `clap` CLI，未发现 `ratatui`、交互终端、TUI 页面或相关设计。
锁文件中的 `crossterm` 来自 `comfy-table`，不能视为 TUI 证据。
两个仓库之间也未发现直接依赖、子模块或代码引用。
因此本报告中的“当前项目 TUI”特指 **wf-agent 的 `wf-tui` 与 `crates/app/tui/*`**。

主项目证据：

- CLI 定位：`codebase-translator/README.md:1-3`
- 命令入口：`codebase-translator/src/main.rs:13-18`、`codebase-translator/src/main.rs:40-65`
- 直接依赖：`codebase-translator/Cargo.toml:15-78`

### 1.2 结论可信度与限制

- 本报告标记为“静态确认”的问题，均可由当前源码的分支、状态写入或布局计算直接推出。
- 未连接真实服务端，未做真实终端、鼠标、SSH/tmux、Windows Terminal 或性能实测。
- 尝试执行 TUI 测试，但环境返回 `cargo: command not found`，且未发现 `/root/.cargo/bin`。
  **本次没有测试通过结论，也没有视觉实测结论。**
- “问题”表示实现缺陷或明确的可用性缺口；架构演进导致的文档漂移单独列出，不直接当作代码错误。

---

## 2. 总体判断

### 2.1 是否合理

**基础架构和正常尺寸下的信息布局基本合理，但多会话交互安全性、异步状态一致性和边界尺寸可用性不合理。当前版本不宜在修复高优先级问题前作为稳定 TUI 发布。**

具体判断：

1. **合理部分**：应用壳、状态归约、组件、渲染、终端控制分层清楚；键盘路由有明确优先级；
   后台标签持续推进；流式输出有节奏控制、终态冲刷和增量布局缓存；
   宽屏主会话的“历史—状态—输入”结构符合终端 Agent 的使用习惯。
2. **不合理部分**：交互请求没有可靠绑定到执行；replay、turn、审批和问题之间缺少统一生命周期；
   部分异步结果没有请求代际；若干界面虽然“画出来了”，但内容不可达或状态不刷新。
3. **布局部分**：80×24 普通会话可用性方向正确，但布局尺寸在多个函数中重复推导，
   已经出现输入区高度、上下键、鼠标命中使用不同宽度的问题。
   小高度、长行、Unicode 表格和 Viewer 滚动存在确定缺陷。
4. **性能部分**：有增量缓存意识，但静态 History overlay 仍持续全量重排，
   streaming Markdown 同帧重复布局，超大历史缓存还会整表克隆且没有读回路径。
   性能量级需要基准测试确认。

### 2.2 发布建议

优先阻断以下风险：

- **跨会话审批**：可能在一个标签回答另一个执行的审批，属于安全边界问题。
- **运行中 replay 串流**：旧 turn 与新会话共用 controller，可能混合历史、执行身份和后续提交目标。
- **阻塞交互状态机不完整**：多个审批/问题互相覆盖，回复失败后不能可靠恢复。
- **自由文本问题不可用**：声明支持 `allowCustom`，实际只能提交空字符串。

详细问题见根目录 `WF_AGENT_TUI_ISSUES.md`。

---

## 3. 当前交互逻辑

### 3.1 启动与模块边界

```text
wf 二进制
  └─ Cli 解析
     └─ wf_tui::run
        ├─ 管理命令 / headless → wf-cli-shared
        └─ 完整 TUI
           └─ TuiApp
              ├─ AppState：屏幕栈、缓存、通知、焦点
              ├─ SessionTabs：每个标签一个 InteractiveController
              ├─ ModalStack / OverlayMode
              └─ TerminalGuard + FrameRequester
```

关键入口：

- 二进制入口：`wf-agent/crates/app/cli/wf-tui/src/main.rs:7-14`
- 模式分派：`wf-agent/crates/app/cli/wf-tui/src/lib.rs:60-89`
- TUI 初始化：`wf-agent/crates/app/cli/wf-tui/src/lib.rs:92-120`
- 主事件循环：`wf-agent/crates/app/cli/wf-tui/src/tui/event_loop.rs:22-431`
- 终端恢复：`wf-agent/crates/app/tui/tui-terminal/src/terminal/guard.rs:43-77`

低层 crate 分工符合依赖 DAG：`tui-core` 管状态与重绘，`tui-components` 管组件，
`tui-render` 管绘制，`tui-terminal` 管终端资源，`wf-tui` 保留应用壳。
这一划分合理，后续修复应沿用，不应重新堆回单一大文件。

### 3.2 键盘、鼠标与粘贴路由

顶层键盘优先级为：

```text
Ctrl-Z
→ 非 Chat 的 Ctrl-C
→ ModalStack
→ OverlayMode
→ Leader 序列
→ 全局 palette / history / search / sidebar
→ Chat 标签命令
→ InteractiveController
→ 普通管理屏
```

证据：`wf-agent/crates/app/cli/wf-tui/src/tui/key_routes.rs:16-255`。

Chat 内再按 `FooterView` 分派：

- `Prompt`：composer 或 panel。
- `Permission`：审批。
- `Question`：问题。

证据：`wf-agent/crates/app/cli/wf-tui/src/interactive/keys.rs:228-232`。

这一模型的优点是输入所有权集中，缺点是路由分叉较多，已经出现局部遗漏：

- palette 的鼠标专用分支被前置 suppressed 判断阻断：
  `wf-agent/crates/app/cli/wf-tui/src/tui/mouse/press.rs:13-39`。
- SessionList/SessionTree 的粘贴未路由到可见筛选框，而可能落到底层 composer：
  `wf-agent/crates/app/cli/wf-tui/src/tui/clipboard.rs:64-106`。
- 未识别键统一映射成 `?`：
  `wf-agent/crates/app/cli/wf-tui/src/tui/input_classify.rs:402-423`。

**改进原则**：所有输入类型共享同一“焦点/输入所有者”解析结果，
不要分别为键盘、滚轮、鼠标按下和粘贴维护不同的覆盖层判断。

### 3.3 消息提交与流式状态

```text
Enter
  └─ 展开折叠粘贴
     └─ composer.submit()
        ├─ slash / copy → 本地命令
        └─ 普通 prompt
           ├─ 无活动 turn → start_turn / start_tree_turn
           ├─ 有 loop id → append_agent_loop
           ├─ nested target → append nested loop
           └─ loop 未就绪或 append 失败 → 本地 PromptQueue

agent SSE task
  └─ InteractiveEvent::TurnEvent
     └─ handle_events
        ├─ reducer → FooterState
        ├─ LlmDelta → turn_text + SegmentedPacer
        ├─ ToolStart/End → transcript tool block
        └─ Completed/Failed/Interrupted
           └─ flush pacer → abort task → Prompt → drain queue
```

证据：

- 提交：`wf-agent/crates/app/cli/wf-tui/src/interactive/turn.rs:79-137`
- SSE：`wf-agent/crates/app/cli/wf-tui/src/interactive/turn/queue.rs:40-150`
- 事件落地：`wf-agent/crates/app/cli/wf-tui/src/interactive/turn/queue.rs:224-465`
- 终态：`wf-agent/crates/app/cli/wf-tui/src/interactive/turn/stream.rs:273-375`

这里存在两条并行状态路径：reducer 更新 footer，另一套 `match` 更新 transcript。
该分工可以保留，但必须统一事件去重、turn 身份和终态处理，
否则 footer 与 transcript 会产生不同结论。

### 3.4 审批与问题

每个 turn 启动一个 `PendingWatcher`，读取全局 pending 列表：

- watcher 启动：`wf-agent/crates/app/cli/wf-tui/src/interactive/turn/queue.rs:145-149`
- 全局 pending 请求：`wf-agent/crates/app/cli/wf-cli-shared/src/run_interaction.rs:165-173`
- 每 watcher 独立 `seen`：`wf-agent/crates/app/cli/wf-cli-shared/src/run_interaction.rs:90-113`
- controller 直接展示：`wf-agent/crates/app/cli/wf-tui/src/interactive/turn/queue.rs:228-270`

当前没有在该路径校验 interaction 是否属于当前 execution/agent loop。
多标签同时运行时，这不是单纯显示瑕疵，而是审批归属错误。

此外：

- 新 approval/question 直接覆盖旧值：`queue.rs:228-270`。
- 回到 Prompt 会同时清空 approval 与 question：
  `wf-agent/crates/app/tui/tui-components/src/footer.rs:211-220`。
- 用户按键后先取走 blocker，再异步 POST：
  `wf-agent/crates/app/cli/wf-tui/src/interactive/keys.rs:483-500`、`keys.rs:544-586`。
- POST 失败只显示 notice：`queue.rs:467-499`。
- watcher 已将 id 放进 `seen`，不会在同一生命周期自动重投：`run_interaction.rs:195-208`。

**改进原则**：审批/问题应是带执行归属、排队、提交中、成功、失败可重试的可靠状态机，
而不是两个可互相清空的 `Option`。

### 3.5 会话、标签与 replay

合理点：

- 每标签独立 controller：`wf-agent/crates/app/cli/wf-tui/src/session_tabs.rs:83-464`。
- 主循环推进所有标签，而非只推进活动标签：
  `wf-agent/crates/app/cli/wf-tui/src/tui/event_loop.rs:39-68`。

风险点：

- replay 原地复用活动 controller：`wf-agent/crates/app/cli/wf-tui/src/tui/tabs.rs:572-590`。
- `load_replay` 改 execution id 和历史，但不停止旧 turn：
  `wf-agent/crates/app/cli/wf-tui/src/interactive/replay.rs:15-37`。
- `TurnEvent` 不携带 turn/session 代际：`wf-agent/crates/app/cli/wf-tui/src/interactive.rs:147-174`。
- `ReplayLoaded`/`ReplayEarlier` 不携带 session id 或 ticket：`interactive.rs:205-226`。
- 响应无条件替换或合并当前历史：
  `wf-agent/crates/app/cli/wf-tui/src/interactive/turn/queue.rs:364-458`。

项目已有正确范式：recap/title 使用 ticket，clipboard 还比较 composer 快照，
见 `queue.rs:313-345` 和 `keys.rs:444-480`。
应将同一模式推广到 replay、panel、screen 和 sidebar。

---

## 4. 当前布局评估

### 4.1 总体 Shell

绘制顺序：

```text
可选 diagram 分栏
→ 可选会话 tab 行
→ Interactive 或管理屏主体
→ 可选右侧上下文侧栏
→ History/Search/Command/SessionList/SessionTree overlay
→ 全局 notice
→ ModalStack
→ 主题与 emoji 后处理
```

证据：`wf-agent/crates/app/cli/wf-tui/src/tui/shell_draw.rs:49-179`、`shell_draw.rs:181-374`。

右侧栏固定 30 列，内容区至少 64 列才启用：`shell_draw.rs:105-143`。
该门槛避免宽屏侧栏过度挤压聊天区，方向合理；但侧栏内容缺少滚动和优先级裁剪，
内容多时后段可能不可见，需要实测补充。

全局 notice 的 1 行在无通知时也保留，因为先分区再判断文本：
`shell_draw.rs:61-82`、`shell_draw.rs:351-356`。
这能减少布局跳动，但在小屏浪费一行；建议正常模式保留、紧凑模式释放。

### 4.2 Interactive 主屏

```text
┌ 可选会话 tab：1 行
├ 可选 diagram / 右侧 sidebar
│ scrollback：尽量至少 3 行
├ footer 上装饰线：1 行
│ footer 主区：普通 0；panel 16；approval 12；question 14
├ footer 状态行：1 行
├ footer 下装饰线：1 行
├ composer：0 或 1..=8 行
└ 全局 notice：固定 1 行
```

证据：

- 主屏切分：`wf-agent/crates/app/cli/wf-tui/src/interactive/render.rs:41-76`
- 高度常量：`wf-agent/crates/app/tui/tui-components/src/footer.rs:46-61`
- 路由高度：`footer.rs:247-270`

无 tab/diagram/sidebar 的 80×24 终端中，Shell 先留 1 行 notice，剩余 23 行；
普通状态为 19 行历史、3 行 footer、1 行 composer。这个默认预算合理。

但固定 footer 与 panel 高度偏高：80×24 打开 16 行 panel 后，历史区明显收缩；
更小终端可能让 composer 高度变成 0，见 `render.rs:45-64`。
建议引入正常、紧凑、极小三种布局策略，而不是只压缩 Rect。

### 4.3 历史、工具与 diff

合理点：

- `HistoryLine` 保存源文本，按当前宽度重排，而不是缓存死宽度：
  `wf-agent/crates/app/tui/tui-components/src/transcript.rs:295-420`。
- 主历史使用宽度键控准备缓存：
  `wf-agent/crates/app/tui/tui-render/src/prep_cache/scrollback.rs:423-475`。
- 绘制只克隆可见窗口：`wf-agent/crates/app/cli/wf-tui/src/interactive/render.rs:263-305`。
- 工具输出支持摘要、折叠预览、展开和 32 KiB 默认摘录：
  `wf-agent/crates/app/tui/tui-core/src/tool_output.rs:48-78`。
- 主历史保留 10,000 源行：`wf-agent/crates/app/cli/wf-tui/src/interactive/turn/stream.rs:345-371`。

问题：

- 主屏 Role 样式未应用，History overlay 却应用了 `role_style.patch`，两个视图不一致。
  对照 `transcript.rs:306-346`、`transcript.rs:509-521` 与
  `wf-agent/crates/app/tui/tui-render/src/screen_draw.rs:1571-1583`。
- FileViewer/DiffViewer 长行不换行也无水平滚动：
  `wf-agent/crates/app/tui/tui-components/src/file_viewer.rs:100-126`、
  `file_viewer.rs:305-310`、`wf-agent/crates/app/tui/tui-components/src/modal.rs:299-367`。
- 审批 footer 只画 JSON 参数摘要，绕过已有的 risk/context/diff 渲染器：
  `wf-agent/crates/app/tui/tui-components/src/footer.rs:347-368`；
  完整实现位于 `wf-agent/crates/app/tui/tui-components/src/approval_overlay.rs:349-405`。

### 4.4 Composer 与状态栏

Composer 是 grapheme 感知的多行编辑器，但实际可用宽度要扣除左侧 `"> "` 两列：
`wf-agent/crates/app/cli/wf-tui/src/interactive/render.rs:495-515`。

当前高度计算却使用整个 area 宽度：`render.rs:45-54`；
上下键又使用历史区的 `last_layout_width`：
`wf-agent/crates/app/cli/wf-tui/src/interactive/keys.rs:780-834`。
例如 80 列输入 79 个 ASCII 字符：

- 高度计算认为一行足够；
- 实际编辑宽度为 78，需要两行；
- 首行可能被 cursor-following window 隐藏；
- Up 还可能被误判为历史召回。

这是典型的“同一布局被多处独立猜测”。应让唯一 `FrameLayout`
同时服务高度、绘制、键盘、鼠标和光标定位。

状态栏仅在至少 120 列时显示 execution/usage：
`wf-agent/crates/app/tui/tui-components/src/footer.rs:380-430`，宽屏策略合理；
但 notice 的 `expire_notice` 没有生产调用，旧 notice 会持续遮挡摘要，
见 `footer.rs:291-305`、`footer.rs:399-404`。

### 4.5 管理屏、Viewer 与 overlay

- 管理屏 list/detail 为上下 50/50：
  `wf-agent/crates/app/tui/tui-render/src/screen_draw.rs:181-188`。
  在宽而矮的终端中不如可切换左右布局，但目前首先是小高度降级问题。
- `split_management` 在高度不足时让 header 和 body 使用同一个 Rect，造成覆盖：
  `wf-agent/crates/app/tui/tui-render/src/layout.rs:138-153`。
- 详情先填满行再追加 `+N more`，提示必在视口外：
  `wf-agent/crates/app/tui/tui-render/src/screen_draw.rs:153-179`。
- Viewer 键盘滚动固定按 20 行计算，而真实绘制使用当前 Rect：
  `wf-agent/crates/app/tui/tui-components/src/file_viewer.rs:205-208`、
  `file_viewer.rs:354-357` 与 `modal.rs:321-337`。小视口中尾部可能无法通过键盘到达。
- HelpModal 拼接所有命令但没有滚动状态，超出部分不可达：
  `wf-agent/crates/app/tui/tui-components/src/help_modal.rs:46-93`。
- PromptModal/PasswordModal 是单行输入，无水平滚动或尾部跟随：
  `wf-agent/crates/app/tui/tui-components/src/prompt_modal.rs:68-85`。

### 4.6 Unicode、流式与重绘性能

Unicode 基础方向正确：transcript 使用 grapheme 和显示宽度，
见 `wf-agent/crates/app/tui/tui-components/src/transcript.rs:524-553`。但仍有两套错误算法：

- 普通数据表用 UTF-8 字节数 `String::len`：
  `wf-agent/crates/app/tui/tui-components/src/data_table.rs:6-30`。
- Markdown 表格用 grapheme 数判断列宽，CJK 会被低估；最小列宽 4 还可能让窄表超宽：
  `wf-agent/crates/app/tui/tui-markdown/src/markdown/document.rs:287-370`。

流式 spinner 在完整宽度换行后才插入两列前缀，可能裁掉首行尾部：
`wf-agent/crates/app/cli/wf-tui/src/interactive/render.rs:167-193`。
预留宽度常量存在但未接入该路径：`wf-agent/crates/app/tui/tui-components/src/footer.rs:75-78`。

重绘风险：

- Question 和 panel candidate 更新不进入完整 redraw key：
  `wf-agent/crates/app/cli/wf-tui/src/interactive/view_state.rs:27-57`；
  事件更新位于 `wf-agent/crates/app/cli/wf-tui/src/interactive/turn/queue.rs:257-270`、
  `queue.rs:347-349`。
- overlay/modal 存在时每帧强制 Full：`wf-agent/crates/app/cli/wf-tui/src/tui/frame.rs:24-40`。
- History 每帧全量 reflow，出现滚动条时可能重排两次：
  `wf-agent/crates/app/tui/tui-render/src/screen_draw.rs:1571-1600`。
- streaming tail 为滚动条估算和正式绘制重复布局，Markdown 会重复 parse：
  `wf-agent/crates/app/cli/wf-tui/src/interactive/render.rs:138-180`、`render.rs:224-250`。

---

## 5. 值得保留的设计

1. **分层 DAG**：应用壳与低层 TUI 组件职责清楚，便于独立测试。
2. **集中键盘优先级**：Modal → Overlay → Leader → Global → Screen 的总体模型合理。
3. **后台标签持续推进**：避免切换标签后流式任务停滞。
4. **流式终态冲刷**：完成、失败、中断会 drain pacer，避免尾部文本滞留。
5. **可见窗口绘制与增量缓存**：主历史没有每帧克隆全部可见内容之外的行。
6. **分页补偿**：向上加载旧历史时补偿 display-row 偏移，保持阅读位置。
7. **部分异步响应已有 ticket**：recap/title/clipboard 是可直接复用的正确范式。
8. **终端 RAII 与 panic recovery**：终端恢复、软失效和硬清屏策略较完整。
9. **鼠标命中代际**：resize 后清 hit frame，降低旧几何误点击风险。
10. **审批 fingerprint 含风险与路径/命令上下文**：比简单全局工具开关更细，但必须先补执行归属。

---

## 6. 改进方向与实施顺序

### 阶段 A：先建立交互归属和生命周期

目标：消除跨会话审批、串流和旧响应落地。

1. 为所有交互事件补充 `tab_id`、`execution_id`、`turn_id` 和单调 `generation`；
   按事件类型选择必需字段。
2. pending 查询和事件订阅按 execution/agent-loop 过滤；
   服务端若不能过滤，客户端至少在展示和回复前双重校验归属。
3. replay 目标改变时递增 generation；
   旧 `ReplayLoaded`、`ReplayEarlier`、turn event、panel candidate 一律丢弃。
4. 活动 turn 中 replay 另一执行时，优先新建 controller；
   若坚持原地复用，必须先显式 settle/detach 旧 turn，并禁止旧流继续写入。
5. 增加统一终态兜底：SSE 正常 EOF 但没有 terminal event 时转为 Failed/Interrupted，
   不得永久 Streaming。

验收：两个并发标签只能看到各自 interaction；A→B replay 任意乱序响应都不会改变 B；
旧 turn 完成不能改写 B 的 execution id。

### 阶段 B：重做 blocker 与退出/取消语义

1. 用 FIFO blocker queue 替代 approval/question 的互相覆盖；
   明确 `Pending → Submitting → Answered / RetryableFailed`。
2. 回复失败保留原请求并提供重试；自动记忆审批失败也必须可见。
3. 自由文本问题增加独立编辑模式和草稿 buffer；Enter 提交真实文本，空答案需显式确认或禁止。
4. 分离“关闭标签”“取消当前 turn”“退出整个 TUI”三条命令和快捷键，不再共用含混的 Exit。
5. 根 Chat 的最后标签关闭时，应真正退出或进入明确空状态，不能下一轮自动重建。
6. tree 与普通 turn 共用同一提交/drain 调度器，drain 时保留原 session 模式；
   取消后统一进入终态清理。

验收：所有 blocker 都可回答或取消；网络失败可重试；
Ctrl+C、Ctrl+Q、`/quit` 的实际行为与帮助一致；tree 排队消息仍走 tree endpoint。

### 阶段 C：统一布局和可达性

1. 每帧只生成一个 `FrameLayout`，集中包含 tab、notice、chat、sidebar、scrollback、
   footer、input 的所有 Rect 和 inner width。
2. Composer 的实际 inner width 同时用于高度、绘制、Up/Down、selection、鼠标和 cursor。
3. 所有滚动使用最近一次真实 viewport height；PageUp/PageDown 使用一屏或一屏减一行。
4. 长文本采用 grapheme-safe wrap；代码/diff 提供 wrap 或水平滚动，全文必须可视访问。
5. 小尺寸显式降级：紧凑模式移除装饰与次要摘要；
   极小模式至少保留输入/状态，或显示“terminal too small”。
6. 统一 Unicode 测量，禁止字节数、字符数、grapheme 数和终端显示列混用。
7. 审批直接复用完整 `ApprovalView`，保留 risk、description、batch 和 diff 上下文。

验收尺寸至少覆盖：120×40、80×24、40×12、20×6，以及 0/1 列和行；
输入覆盖 78/79/80/81 字符、CJK、长粘贴和 mention hint。

### 阶段 D：重绘、性能和规范收口

1. 将 `FooterView`、question/panel revision 等所有可见状态纳入 redraw key，
   或让事件处理显式返回 redraw scope。
2. 静态 overlay 不应在整个生命周期持续 Full；History 复用准备缓存。
3. streaming tail 每帧最多布局一次，同一份 rows 同时供行数、滚动条、窗口和 badge 使用。
4. OversizeCache 必须有真实读回路径，否则删除整表克隆，避免只增加成本。
5. 快照同时断言 symbol、fg/bg/modifier 和几何，不能只比较纯文本。
6. 指定唯一有效的 TUI 布局规范。旧 `docs/cli` 的“零装饰/固定状态栏”
   与当前实现差异应明确标记为演进或废止，避免误修。

---

## 7. 建议测试矩阵

### 7.1 自动化集成

- 两 controller 并发，pending interaction 只能由所属 execution 接收。
- replay A→B 乱序响应、A 运行中切 B、旧 earlier page 晚到。
- SSE 正常 EOF、错误 EOF、重复事件、终态后延迟事件。
- 多 approval/question 同批到达；respond 失败、超时和重试。
- `allowCustom=true` 从真实键路径输入非空答案。
- tree turn 排队 drain 和取消后的 Phase。
- 根 Chat 的 Ctrl+C、Ctrl+Q、`/quit`。
- palette 鼠标 press/release/wheel；SessionList/Tree bracketed paste。
- Executions filter、active session 改变后旧 fetch 不得落地。

### 7.2 布局快照与属性测试

- 每个真实 Shell/管理屏在 80×24 和窄屏各至少一组快照。
- Role 全部颜色、工具成功/失败、inline diff、32 KiB 以上输出。
- Composer 边界宽度、CJK、组合音标、ZWJ emoji、长 mention。
- spinner 满宽首行、长 Markdown 表格、奇数列 CJK。
- Viewer 的 End/PageDown 必须到达最后内容。
- 任意尺寸下 header/body 不重叠，核心输入不可静默消失。

### 7.3 真实终端和性能

- 终端：主流 Linux 终端、macOS Terminal/iTerm、Windows Terminal、tmux/SSH。
- 交互：鼠标 capture 开关、alternate scroll、bracketed paste、resize 拖动、focus lost/gained。
- 性能：长历史、长 streaming Markdown、巨型粘贴、持续事件流、静态 History 打开 30 秒。
- 指标：帧耗时、每帧 Markdown parse 次数、layout 次数、内存、idle CPU；
  不能只以“测试通过”替代性能验收。

### 7.4 环境恢复后的命令

在 `wf-agent` 根目录执行：

```bash
cargo test -p tui-core -p tui-components -p tui-render -p tui-markdown -p wf-tui
cargo clippy --all-targets --all-features
```

当前环境缺少 `cargo`，以上命令需要在安装并匹配 `rust-toolchain.toml` 后执行。

---

## 8. 最终结论

wf-agent TUI 不是“整体布局方向错误”，而是**良好的基础架构上缺少统一的交互身份、
可靠状态机和布局事实源**。正常聊天路径已有较完整能力，简单推翻重写成本高且无必要。

建议保留现有 crate 分层、事件循环、流式 pacer 和准备缓存，
优先修复审批归属与 replay 代际，再收敛 blocker/turn 状态，最后统一布局和重绘。
完成这些工作后，TUI 才能从“功能丰富的演示/开发界面”提升为
“可安全处理多会话、可恢复异常、在常见终端尺寸下稳定可用”的交互产品。
