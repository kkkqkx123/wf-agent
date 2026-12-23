# wf-agent TUI 问题清单

## 使用说明

- 基线：`wf-agent main@836bbd81312268a7947a6188712f448f9231e951`（分析基线）；
  复核基线 `main@365ff5ff` 确认 32 项全部成立。
- 整改状态：**全部已修复（2026-12-23）**，按 `docs/plan/tui-remediation-plan.md`
  阶段 A–D 实施（身份/代际/终态、blocker 队列与退出语义、布局事实源、
  重绘与输入所有权）。逐项状态见各条目；DESIGN/待实测风险的验证结论
  已回填计划文档的验证表。
- 关联分析：`WF_AGENT_TUI_ANALYSIS.md`。
- 除特别标注外，状态均为 **静态确认**，表示可由当前源码直接推出，不代表已在真实终端复现。
- 当前环境缺少 `cargo`，TUI 测试未执行；
  性能量级和真实终端表现需后续实测。
- 优先级：P0 = 安全/数据身份错误，发布阻断；
  P1 = 核心流程或内容不可用；
  P2 = 明显一致性与可用性问题；
  P3 = 功能边界/文档治理。

## 一、P0：发布阻断

### TUI-001 跨会话审批与问题未按执行隔离

- [x] **状态：已修复（2026-12-23）｜类别：交互安全**
- **现象**：多个标签/turn 的 watcher 都读取全局 pending 列表，controller 未校验 interaction 与当前 execution 的归属；
  一个标签可能展示并回答另一个会话的审批。
- **影响**：错误批准或拒绝工具调用；
  remembered approval 还可能自动回答其他执行。
- **证据**：`wf-agent/crates/app/cli/wf-cli-shared/src/run_interaction.rs:90-113`、
  `run_interaction.rs:165-173`；
  
  `wf-agent/crates/app/cli/wf-tui/src/interactive/turn/queue.rs:145-149`、
  `queue.rs:228-270`。
- **改进**：pending 查询按 execution 过滤；
  展示和回复前双重校验；
  事件携带 execution/turn 身份；
  增加双标签并发回归测试。

### TUI-002 运行中 replay 会重定向同一 controller，旧流与新会话混合

- [x] **状态：已修复（2026-12-23）｜类别：会话数据完整性**
- **现象**：活动 turn 未停止时，`load_replay` 原地修改 execution id 和历史；
  旧 `TurnEvent` 不带代际，仍可继续落地。
- **影响**：A 的流式内容、pending row、完成事件可能写入 B；
  后续提交目标和会话身份可能错误。
- **证据**：`wf-agent/crates/app/cli/wf-tui/src/tui/tabs.rs:572-590`；
  
  `wf-agent/crates/app/cli/wf-tui/src/interactive/replay.rs:15-37`；
  
  `wf-agent/crates/app/cli/wf-tui/src/interactive.rs:147-174`。
- **改进**：运行中 replay 默认新建 controller；
  或先完整 detach/settle 旧 turn。所有 turn 事件增加 generation，旧流一律拒绝。

## 二、P1：核心交互与布局

### TUI-003 Replay 响应缺少 session/ticket，旧响应可覆盖新会话

- [x] **状态：已修复（2026-12-23）｜类别：异步一致性**
- **现象**：`ReplayLoaded` 和 `ReplayEarlier` 没有 session id 或请求代际，响应无条件替换/prepend 当前历史。
- **影响**：A→B 快速切换且 A 晚返回时，B 的历史、conversation 和输入历史被污染。
- **证据**：`wf-agent/crates/app/cli/wf-tui/src/interactive.rs:205-226`；
  
  `wf-agent/crates/app/cli/wf-tui/src/interactive/replay.rs:39-73`、
  `replay.rs:79-118`；
  
  `wf-agent/crates/app/cli/wf-tui/src/interactive/turn/queue.rs:364-458`。
- **改进**：复用 recap/title 的 ticket 范式，绑定 session + generation + page cursor。

### TUI-004 多 blocker 相互覆盖，回复失败后无法可靠恢复

- [x] **状态：已修复（2026-12-23）｜类别：审批/问题状态机**
- **现象**：后到的 approval/question 覆盖先到请求；
  回 Prompt 会清空两类 blocker；
  POST 前先取走请求，失败只 notice；
  watcher 的 `seen` 阻止重投。
- **影响**：请求从 UI 消失、无法回答或重试；
  自动审批失败可能没有可见 blocker。
- **证据**：`wf-agent/crates/app/cli/wf-tui/src/interactive/turn/queue.rs:228-270`、
  `queue.rs:467-499`；
  
  `wf-agent/crates/app/tui/tui-components/src/footer.rs:211-220`；
  
  `wf-agent/crates/app/cli/wf-tui/src/interactive/keys.rs:483-500`、
  `keys.rs:544-586`；
  
  `wf-agent/crates/app/cli/wf-cli-shared/src/run_interaction.rs:195-208`。
- **改进**：FIFO blocker queue；
  Pending/Submitting/Failed/Answered 状态；
  失败保留原请求并可重试。

### TUI-005 自由文本问题只能提交空字符串

- [x] **状态：已修复（2026-12-23）｜类别：问题输入**
- **现象**：`allowCustom=true` 时没有文本 buffer 或字符输入路径；
  无选项时 Enter 固定生成 `Custom(String::new())`。
- **影响**：用户输入被忽略，服务端收到空答案，Agent/Workflow 可能基于错误输入继续。
- **证据**：`wf-agent/crates/app/tui/tui-components/src/question_overlay.rs:39-50`、
  `question_overlay.rs:151-187`；
  
  `wf-agent/crates/app/cli/wf-tui/src/interactive/keys.rs:517-541`。
- **改进**：增加 custom 编辑模式和草稿；
  测试真实键路径提交非空字符串，空答案需明确处理。

### TUI-006 Agent SSE 干净 EOF 且无终态事件时永久 Streaming

- [x] **状态：已修复（2026-12-23）｜类别：turn 生命周期**
- **现象**：流正常结束时循环直接退出，不发送 Failed；
  `turn_task` 仍保留已结束 handle，phase 不回 Idle。
- **影响**：持续 processing/spinner；
  后续输入被错误 append 或排队，无法正常开始下一轮。
- **证据**：`wf-agent/crates/app/cli/wf-tui/src/interactive/turn/queue.rs:47-58`、
  `queue.rs:104-145`；
  
  `wf-agent/crates/app/cli/wf-tui/src/interactive/turn.rs:85-119`。
- **改进**：无 terminal event 的 EOF 必须转成显式失败/中断；
  复用 tree 路径的 EOF 兜底并统一终态清理。

### TUI-007 根 Chat 的退出与中断语义断链

- [x] **状态：已修复（2026-12-23）｜类别：退出/取消**
- **现象**：Ctrl+C 实际进入双击关闭标签，不是注册的 Interrupt；
  最后标签关闭后根屏幕无法 back，下一轮又自动创建标签。Ctrl+Q 的 Chat 路径也未形成统一 Quit。
- **影响**：欢迎语所称“Ctrl-C twice exits”不成立；
  关闭本地标签与服务端中断含混。
- **证据**：`wf-agent/crates/app/cli/wf-tui/src/interactive/keys.rs:25-35`、
  `keys.rs:235-249`；
  
  `wf-agent/crates/app/cli/wf-tui/src/tui/tabs.rs:22-29`、
  `tabs.rs:135-144`、
  `tabs.rs:558-570`；
  
  `wf-agent/crates/app/cli/wf-tui/src/screens.rs:48-77`；
  
  `wf-agent/crates/app/cli/wf-tui/src/interactive/render.rs:621-627`。
- **改进**：拆分 CloseTab/CancelTurn/QuitApp；
  根 Chat 最后标签关闭时真正退出或进入明确空状态；
  帮助与命令注册保持一致。

### TUI-008 Tree turn 的排队消息会走普通 Agent endpoint

- [x] **状态：已修复（2026-12-23）｜类别：会话模式**
- **现象**：活动 tree turn 时新消息先进入本地 queue；
  完成后通用 `drain_prompt_queue` 无条件调用 `start_turn`。
- **影响**：后续消息离开 conversation-tree 路径，可能失败或破坏 tree head/leaf 语义。
- **证据**：`wf-agent/crates/app/cli/wf-tui/src/interactive/turn.rs:85-127`；
  
  `wf-agent/crates/app/cli/wf-tui/src/interactive/turn/queue.rs:18-35`；
  
  `wf-agent/crates/app/cli/wf-tui/src/interactive/turn/stream.rs:312-322`。
- **改进**：drain 重新进入统一 submit 调度并保留 tree 模式；
  增加 tree queue 集成测试。

### TUI-009 Tree cancel 成功后仍保持 Streaming

- [x] **状态：已修复（2026-12-23）｜类别：取消状态**
- **现象**：cancel 先清 turn id、abort follow task，再 POST 和切 Prompt，但不调用 `finish_turn`、不重置 phase，也不 drain queue；
  失败时原 turn id 已丢失。
- **影响**：spinner/processing 可能永久保留，且无法从原路径重试取消。
- **证据**：`wf-agent/crates/app/cli/wf-tui/src/interactive/turn/tree.rs:179-205`；
  正常终态对照 `tree.rs:210-255`。
- **改进**：取消请求期间保留 turn id；
  成功/失败走统一 settle；
  终态恢复 Idle 并处理队列。

### TUI-010 Screen 和 Sidebar 的旧异步结果可落到新上下文

- [x] **状态：已修复（2026-12-23）｜类别：异步缓存**
- **现象**：`DataResult::Screen` 只有 ScreenKind，没有 filter/session/path；
  Sidebar 结果也没有 execution id。inflight 会阻止新请求，旧响应仍写入当前缓存。
- **影响**：筛选标签与实际列表不一致；
  A 的 files/git/mcp 可显示在 B 的 sidebar，后续操作可能针对错误行。
- **证据**：`wf-agent/crates/app/cli/wf-tui/src/tui/data_cache.rs:42-92`、
  `data_cache.rs:96-165`、
  `data_cache.rs:319-337`、
  `data_cache.rs:454-458`。
- **改进**：请求 key 包含完整查询上下文；
  落地前比对当前 key；
  上下文改变允许新请求取代旧 inflight。

### TUI-011 Question 和异步 panel candidate 不保证触发 Full redraw

- [x] **状态：已修复（2026-12-23）｜类别：重绘正确性**
- **现象**：事件只更新 footer question/panel 数据；
  redraw snapshot 没有 FooterView、question revision 或 panel revision，force_full 只覆盖 approval。
- **影响**：问题可能继续显示旧 composer；
  候选可能一直为空/旧值，直到下一次按键或流事件。
- **证据**：`wf-agent/crates/app/cli/wf-tui/src/interactive/turn/queue.rs:257-270`、
  `queue.rs:347-349`；
  
  `wf-agent/crates/app/cli/wf-tui/src/interactive/view_state.rs:27-57`。
- **改进**：可见状态全部进入 redraw key，或事件处理显式返回 redraw scope；
  测试“无需额外按键即显示”。

### TUI-012 Composer 高度、绘制和上下键使用不同宽度

- [x] **状态：已修复（2026-12-23）｜类别：输入布局**
- **现象**：高度按全宽计算，绘制扣除两列提示符，上下键使用历史区宽度。
- **影响**：边界长度输入被少算一行；
  首段文本隐藏；
  Up/Down 误触历史或光标移动错误。
- **证据**：`wf-agent/crates/app/cli/wf-tui/src/interactive/render.rs:45-54`、
  `render.rs:495-515`；
  
  `wf-agent/crates/app/cli/wf-tui/src/interactive/keys.rs:780-834`。
- **改进**：唯一 `FrameLayout` 提供 composer inner width，所有路径共享；
  覆盖 78/79/80/81 字符边界。

### TUI-013 FileViewer/DiffViewer 固定 20 行滚动，尾部可能不可达

- [x] **状态：已修复（2026-12-23）｜类别：Viewer 滚动**
- **现象**：键盘滚动按 `area_rows(20)`，实际绘制按真实 Rect 高度。
- **影响**：视口小于 20 时 End/Down 的 offset 上限错误，尾部内容无法通过键盘到达。
- **证据**：`wf-agent/crates/app/tui/tui-components/src/file_viewer.rs:205-208`、
  `file_viewer.rs:354-357`；
  
  `wf-agent/crates/app/tui/tui-components/src/modal.rs:247-293`、
  `modal.rs:321-337`。
- **改进**：保存最近 content.height，键盘、鼠标、滚动条共用真实 viewport。

### TUI-014 长行在详情和 Viewer 中没有完整可视访问路径

- [x] **状态：已修复（2026-12-23）｜类别：内容可达性**
- **现象**：FileViewer/DiffViewer 一源行一显示行，无 wrap 或水平滚动；
  管理详情也无 Wrap。
- **影响**：长代码、diff、路径只能看到左端；
  复制成为唯一全文访问方式。
- **证据**：`wf-agent/crates/app/tui/tui-components/src/file_viewer.rs:100-126`、
  `file_viewer.rs:305-310`；
  
  `wf-agent/crates/app/tui/tui-components/src/modal.rs:299-367`；
  
  `wf-agent/crates/app/tui/tui-render/src/screen_draw.rs:153-179`。
- **改进**：普通文本 wrap；
  代码/diff 提供 wrap 或水平滚动；
  保留 gutter 与选区几何一致性。

### TUI-015 实际审批 footer 绕过 risk/context/diff 渲染器

- [x] **状态：已修复（2026-12-23）｜类别：审批信息**
- **现象**：Footer 只显示标题、JSON 参数摘要和 hints，没有调用已有完整 `ApprovalView::render`。
- **影响**：文件编辑审批缺少 diff；
  risk、description、batch 等决策上下文不可见。
- **证据**：`wf-agent/crates/app/tui/tui-components/src/footer.rs:347-368`；
  完整实现 `wf-agent/crates/app/tui/tui-components/src/approval_overlay.rs:204-290`、
  `approval_overlay.rs:349-405`。
- **改进**：生产 footer 直接复用完整 renderer，避免两套审批视图继续漂移。

### TUI-016 主屏历史消息的 Role 颜色丢失

- [x] **状态：已修复（2026-12-23）｜类别：语义样式**
- **现象**：主屏 display/prep 只保留原 span style，未应用 HistoryLine.role；
  History overlay 则明确 patch role style。
- **影响**：工具成功/失败、warning/error、inline diff 等语义色在主屏不可见，两个历史视图不一致。
- **证据**：`wf-agent/crates/app/tui/tui-components/src/transcript.rs:306-346`、
  `transcript.rs:509-521`；
  对照 `wf-agent/crates/app/tui/tui-render/src/screen_draw.rs:1571-1583`。
- **改进**：缓存只存几何，绘制可见窗口时统一应用 Role→Theme；
  快照断言颜色而不只断言文本。

### TUI-017 Streaming spinner 在换行后插入，首行可超宽裁切

- [x] **状态：已修复（2026-12-23）｜类别：流式布局**
- **现象**：先按完整 width 换行，再向首行插入两列 spinner，未重新换行。
- **影响**：满宽首行末尾暂时被裁掉；
  spinner 消失后字符又出现，形成文字跳动。
- **证据**：`wf-agent/crates/app/cli/wf-tui/src/interactive/render.rs:167-193`、
  `render.rs:292-303`；
  未接入的预留常量 `wf-agent/crates/app/tui/tui-components/src/footer.rs:75-78`。
- **改进**：在加入前缀前按实际剩余宽度布局，或把 spinner 放到独立 gutter。

## 三、P2：一致性与边界可用性

### TUI-018 Footer notice 不按 TTL 自动消失

- [x] **状态：已修复（2026-12-23）｜类别：状态栏**
- **证据**：`wf-agent/crates/app/tui/tui-components/src/footer.rs:291-305`、
  `footer.rs:399-404`；
  
  `expire_notice` 有实现但生产 draw/merge 路径未调用。
- **影响**：旧 notice 持续占行并屏蔽宽屏 execution/usage。
- **改进**：事件循环统一 expire 并请求局部重绘，增加 fake clock 测试。

### TUI-019 管理详情 `+N more` 提示总是被裁掉

- [x] **状态：已修复（2026-12-23）｜类别：详情分页**
- **证据**：`wf-agent/crates/app/tui/tui-render/src/screen_draw.rs:141-179`。
- **原因**：先取满 capacity，再追加提示，仍在 capacity 高度绘制。
- **改进**：为提示预留一行或把提示放进独立状态栏。

### TUI-020 小高度管理屏 header 与 body 使用同一 Rect

- [x] **状态：已修复（2026-12-23）｜类别：小尺寸布局**
- **证据**：`wf-agent/crates/app/tui/tui-render/src/layout.rs:138-153`。
- **影响**：局部高度不超过 header 时发生覆盖；
  略高时也无可用降级。
- **改进**：返回空 body 或单区 fallback；
  定义紧凑/极小模式。

### TUI-021 PageUp/PageDown 固定 10 行，小视口会跳内容

- [x] **状态：已修复（2026-12-23）｜类别：历史滚屏**
- **证据**：`wf-agent/crates/app/cli/wf-tui/src/interactive/keys.rs:332-354`；
  
  `wf-agent/crates/app/cli/wf-tui/src/history_overlay.rs:20-21`、
  `history_overlay.rs:104-112`。
- **影响**：视口小于 10 时相邻页之间有永不显示的行；
  大视口又不是真正一页。
- **改进**：使用真实 viewport 或 viewport-1，复用已有 `transcript_page_rows()`。

### TUI-022 Unicode 表格宽度计算错误

- [x] **状态：已修复（2026-12-23）｜类别：Unicode 布局**
- **证据**：普通表使用字节数 `wf-agent/crates/app/tui/tui-components/src/data_table.rs:6-30`；
  Markdown 表用 grapheme 数近似显示列 `wf-agent/crates/app/tui/tui-markdown/src/markdown/document.rs:287-370`。
- **影响**：CJK/非 ASCII 内容错位、超宽或边框被硬切。
- **改进**：统一 grapheme + display column；
  窄表格降级为少列或逐记录布局。

### TUI-023 极小高度下 Composer 被压成 0 行且无提示

- [x] **状态：已修复（2026-12-23）｜类别：小尺寸输入**
- **证据**：`wf-agent/crates/app/cli/wf-tui/src/interactive/render.rs:45-64`。
- **影响**：草稿仍在但完全不可见，用户不知道为何无法看到输入。
- **改进**：至少保留一行输入/状态；
  空间不足时显示明确 terminal-too-small。

### TUI-024 空输入显示双提示符

- [x] **状态：已修复（2026-12-23）｜类别：输入视觉**
- **证据**：placeholder 含 `"> "`：`wf-agent/crates/app/tui/tui-components/src/composer.rs:41-42`；
  外层又画 `"> "`：`wf-agent/crates/app/cli/wf-tui/src/interactive/render.rs:501-515`。
- **影响**：空输入显示 `> > Type a message…`。
- **改进**：提示符只由外层或 composer 一处负责。

### TUI-025 Palette 鼠标分支不可达，滚轮操作底层会话

- [x] **状态：已修复（2026-12-23）｜类别：鼠标路由**
- **证据**：suppressed 包含 palette：`wf-agent/crates/app/cli/wf-tui/src/tui/mouse.rs:169-191`；
  press 先 return，专用分支在后：`wf-agent/crates/app/cli/wf-tui/src/tui/mouse/press.rs:13-39`；
  wheel 在 suppressed 前路由：`mouse.rs:114-131`。
- **影响**：palette 行点击无效；
  滚轮滚动被遮住 transcript。
- **改进**：覆盖层输入所有权先于底层 suppressed/wheel 路由。

### TUI-026 SessionList/SessionTree 粘贴泄漏到底层 Composer

- [x] **状态：已修复（2026-12-23）｜类别：粘贴路由**
- **证据**：`wf-agent/crates/app/cli/wf-tui/src/tui/clipboard.rs:64-106`；
  overlay 搜索输入位于 `wf-agent/crates/app/cli/wf-tui/src/tui/overlay_keys.rs:313-320`、
  `overlay_keys.rs:678-684`。
- **影响**：可见焦点与实际输入所有者不一致，关闭 overlay 后才发现 composer 被改动。
- **改进**：粘贴路由覆盖所有可输入 overlay，并复用统一 focus resolver。

### TUI-027 未识别键被映射成 `?`

- [x] **状态：已修复（2026-12-23）｜类别：键盘兼容**
- **证据**：`wf-agent/crates/app/cli/wf-tui/src/tui/input_classify.rs:402-423`。
- **影响**：F 键、Insert 等可能在 Chat 插入 `?` 或在普通屏误开 Help。
- **改进**：增加 Unknown/Unsupported 并默认忽略；
  BackTab 也应保留独立语义或明确映射。

### TUI-028 帮助与长模态输入内容不可完整访问

- [x] **状态：已修复（2026-12-23）｜类别：Modal 可达性**
- **证据**：Help 无滚动 `wf-agent/crates/app/tui/tui-components/src/help_modal.rs:46-93`；
  Prompt 单行无尾部跟随 `wf-agent/crates/app/tui/tui-components/src/prompt_modal.rs:68-85`。
- **影响**：帮助超出 70% 高度后不可见；
  长 branch/commit/secret 只能看前缀。
- **改进**：统一可滚动 modal 外壳；
  单行输入水平跟随 cursor；
  固定 action footer。

### TUI-029 重绘与缓存存在重复工作，性能量级待测

- [x] **状态：已修复（2026-12-23）｜类别：性能；
  实现路径静态确认，耗时待实测**
- **证据**：overlay/modal 总是 Full `wf-agent/crates/app/cli/wf-tui/src/tui/frame.rs:24-40`；
  History 全量 reflow/可能两次 `wf-agent/crates/app/tui/tui-render/src/screen_draw.rs:1571-1600`；
  streaming 多次布局 `wf-agent/crates/app/cli/wf-tui/src/interactive/render.rs:138-180`、
  `render.rs:224-250`。
- **影响**：长历史、长 Markdown、静态 overlay 下可能产生高 CPU 和帧延迟。
- **改进**：静态内容按 revision 缓存；
  streaming 每帧一次布局；
  oversize cache 必须有读回路径；
  建立真实基准。

### TUI-030 默认配置下 queued prompt 未完整冻结提交时模型设置

- [x] **状态：已修复（2026-12-23）｜类别：队列语义**
- **证据**：`wf-agent/crates/app/cli/wf-tui/src/interactive/turn.rs:130-145`、
  `turn.rs:224-247`；
  
  `wf-agent/crates/app/cli/wf-tui/src/interactive/turn/queue.rs:18-34`。
- **原因**：未显式选择模型时快照为 None，drain 时回退到当时的当前设置，与“queued prompts keep submit-time settings”承诺不完全一致。
- **影响**：排队后切模型，默认配置下的 queued prompt 可能使用新模型。
- **改进**：快照解析后的有效 profile/generation，而不是只保存显式 override；
  区分“未覆盖”和“使用提交时默认”。

## 四、P3：功能边界与文档治理

### TUI-031 插件命令可见但不可执行

- [x] **状态：已修复（2026-12-23）｜类别：功能完整性/明确边界**
- **证据**：`wf-agent/crates/app/cli/wf-tui/src/tui/overlay_keys.rs:464-473`；
  
  `wf-agent/crates/app/cli/wf-tui/src/interactive/panels/plugin.rs:9-25`。
- **影响**：palette/help 暴露可选择动作，但只提示 registered but not executable。
- **改进**：若当前版本不支持，禁用并标注 Planned；
  若承诺支持，接通 server/host 调用并补测试。

### TUI-032 TUI 文档规范与实现明显漂移

- [x] **状态：已修复（2026-12-23）｜类别：文档/验收标准**
- **证据**：旧规范称每屏只有一行状态、无 header/面板 `wf-agent/docs/cli/02-ui布局与页面划分.md:49-55`；
  当前实现有 tab、footer、panel、sidebar、modal，见 `wf-agent/crates/app/cli/wf-tui/src/tui/shell_draw.rs:49-179`。
- **影响**：无法区分有意架构演进与实现缺陷，快照和布局验收没有唯一标准。
- **改进**：指定唯一有效规范；
  旧文档标记 superseded；
  补齐真实 Shell 的全尺寸快照矩阵。

## 五、待实测风险（不计入已确认缺陷）

1. **Alternate Scroll**：默认开启时滚轮可能经 Up/Down 进入 composer 历史，而非 transcript 滚屏。
   相关代码：`wf-agent/crates/app/tui/tui-core/src/perf.rs:116-190`、
  `wf-agent/crates/app/cli/wf-tui/src/interactive/keys.rs:696-700`。需在支持 DEC 1007 的真实终端确认。
2. **Resize 阅读锚点**：detached `view_scroll` 以 display-row 计数，宽度改变后仅 clamp，可能跳到另一段内容。
   相关代码：`wf-agent/crates/app/cli/wf-tui/src/interactive/render.rs:224-275`。需验证是否保持同一逻辑消息。
3. **ANSI 工具输出**：生产工具块直接接收原始结果，未找到 ANSI parser 的主路径接线。
   相关代码：`wf-agent/crates/app/cli/wf-tui/src/interactive/tool_blocks.rs:197-215`。需先确认服务端是否已清理转义序列。
4. **侧栏内容溢出**：所有 section 一次性绘制，缺少滚动和优先级裁剪。
   相关代码：`wf-agent/crates/app/tui/tui-components/src/context_sidebar.rs:364-402`。需用大量文件/Todos/MCP 数据实测。
5. **持续事件下 live feed 刷新延迟**：quiet-period debounce 没有最大等待上限，持续小于 300ms 的事件可能不断推迟 invalidation。
   相关代码：`wf-agent/crates/app/cli/wf-tui/src/live.rs:123-141`。需 soak test。

## 六、建议关闭顺序

1. **第一批**：TUI-001、002、003、004、005、006、007。
2. **第二批**：TUI-008、009、010、011、012、015。
3. **第三批**：TUI-013、014、016、017、020、021、022、023。
4. **第四批**：TUI-018、019、024、025、026、027、028、029、030、031、032。

每个问题关闭时至少包含：回归测试、对应真实终端/故障注入验证（如适用）、文档更新。P0/P1 不能只以单元测试或编译通过作为关闭依据。
