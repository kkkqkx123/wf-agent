# TUI 问题整改计划

## 基线与结论

- 问题清单与分析报告见 `docs/analysis/WF_AGENT_TUI_ISSUES.md` 与 `docs/analysis/WF_AGENT_TUI_ANALYSIS.md`。
- 复核基于 `main@365ff5ff`：清单 32 项全部成立，无误报、无已修复项；prompt-update 新 blocker 使 TUI-004、TUI-011 加重。个别项有修正：TUI-002 触发面收窄到 Executions Enter 一条路径；TUI-006 还存在 poll 任务泄漏；TUI-007 的根因是 Interrupt 命令注册后无人消费、agent turn 无任何取消路径；TUI-015 建议从 P2 升 P1（批次表已排第二批，以批次为准）。
- 本计划只描述整改任务、落点与验收，不含实现代码。已确认项按既定批次顺序关闭：第一批 001–007、第二批 008–012 与 015、第三批 013/014/016/017/020–023、第四批其余。每项关闭须含回归测试；涉及真实终端/故障注入的须留实测记录。

## 待验证项与验证 example

清单中标注"待实测"的五项风险及 TUI-029 的量级问题，复核时只能静态确认机制。本节给出 `wf-cli-demo` 中的手动验证 example（合成数据、无网络依赖，交互式 example 在真实终端运行），运行后由人工记录结论回填清单。运行命令统一为 `cargo run -p wf-cli-demo --example <name>`。

| 待验证问题 | Example | 验证步骤与判定 |
|---|---|---|
| 备用滚动（DEC1007）滚轮事件去向 | `tui_alternate_scroll_probe` | 真实终端运行（交互式）。默认 DEC1007 开、鼠标捕获关。只滚滚轮观察事件日志：若记为 Up/Down 键且底部合成 composer 草稿随之变成历史条目（history_prev），确认"滚轮改草稿"；再按 Alt+m 开鼠标捕获滚轮——若改为 Mouse 事件，则确认捕获开启时路径正常。终端不支持 DEC1007 时滚轮无任何反应，记为该终端不支持。按 Alt+a 可手动开关 DEC1007 对照。**结果（2026-12-23，人工实测）**：DEC1007 有效。滚轮记为 Up/Down 键并在各界面按既有 Up/Down 语义生效（管理列表移动选择、面板选择、Viewer 滚动；Chat 主屏为改草稿/移光标），通道本身工作正常。DEC1007 无用户开关（各 perf tier 默认开、`apply_input_gates` 不触碰该字段、无 config 项），`behavior.mouse_capture` 默认关时它是滚轮唯一通道。单行 Up/Down 已于 2026-12-23 改为先跳行首/行尾、再浏览历史（`keys.rs` `move_composer_up/down`，含回归测试），故第一下滚轮只移动光标、不改草稿。待阶段 D 定版的仅剩一项策略选择：Chat 内保持 composer 消费，还是改滚屏优先（见文末）。
  **定版（2026-12-23 后续）**：鼠标捕获默认全局开启（`behavior.mouse_capture`
  默认 true、perf 各档默认 true，Alt+m 可即时关闭并持久化）；Chat 内滚轮按
  悬停区域分发——输入行才进 composer（两段式跳界/历史），transcript 与
  footer 其余区域只滚屏，blocker/panel 打开时整屏滚轮不碰 composer
  （`wheel_targets_composer` + `scroll_by_wheel(col,row)`，含回归测试）。
  DEC1007 保留为无捕获终端的回退。管理屏同模式补齐：screen_draw 的 11 个
  列表+详情屏绘制函数统一返回详情矩形，shell 存入 `last_detail_area`
  （导航时清除防陈旧），滚轮命中详情区滚详情（`scroll_detail_by`，3 行/格）、
  其余移选区；键盘 PageUp/Down 的 kind 门保持不变（无悬停区域概念）。 |
| Resize 后阅读锚点漂移 | `tui_resize_anchor_probe` | 非交互，stdout 输出。对比同一 `view_scroll` 数值在 80 列与 40 列布局下命中的源行编号：编号不同即确认漂移；输出同时给出按行数差补偿后的命中编号用于对照修复效果。**结果（2026-12-23）**：漂移确认——80→40 列时 clamp-only 使窗口顶部从 S200 移到 S220（偏离 20 个源行），按行数差补偿后回到 S200。 |
| ANSI 工具输出渲染 | `tui_ansi_tool_output_probe` | 非交互，stdout 输出。Part A 把带 ANSI 的合成工具输出走当前生产路径（`HistoryLine::new_role` → `display_lines`）渲染成纯文本：出现 `[31m` 等字面残片即确认客户端未剥离；Part B 同输入走 `AnsiParser` 对照应干净；Part C 实际捕获一条管道下强制彩色命令的输出测 ESC 是否存在，判断服务端/工具侧是否可能发出该类内容。**结果（2026-12-23）**：残片确认——生产路径列完整保留 ESC 序列、解析路径干净；sh 管道捕获确认强制彩色工具可发出 ESC。 |
| 侧栏内容溢出 | `tui_sidebar_overflow_showcase` | 非交互，stdout 输出。用满额合成快照（files 100、todos 12、git 40 等）按生产宽度 30 列在 24 行与 40 行视口渲染真实 `SidebarContent`：打印实际可见行、缺失 section 清单与提示文本有无。Git/MCP section 标题不可见且无省略提示即确认。**结果（2026-12-23）**：裁剪确认——30×24 下仅 Files 区可见（desired_height=171），Todos/Context/MCP/Git 全缺失且无省略提示；30×40 同样缺失尾段。 |
| live feed 合并饥饿 | `tui_live_coalesce_probe` | 非交互，stdout 输出。按 `live.rs` 静默窗口算法复刻（生产函数未公开，故 example 内复刻并标注出处），合成 100ms 间隔持续事件流：当前算法在流结束前零刷新即确认饥饿；同时输出"首事件 + 最大等待"对照算法的刷新时刻。**结果（2026-12-23）**：饥饿确认（算法复刻）——持续 100ms 事件流下生产算法在流结束前零刷新（6300ms 才首次 flush），有界变体每 1000ms 刷新；burst 后静默场景两版均在窗口内 flush。 |
| TUI-029 性能量级 | `tui_frame_cost_probe` | 非交互，stdout 输出。按生产调用次数复刻测量：流式 tail 每帧 3 次布局对照 1 次、History 全量重排（含窄化二次重排）、oversize 整表克隆，输出每帧微秒数。与 50ms 帧预算对照判断量级（该 example 须以 `--release` 运行，dev profile 数字虚高约一个数量级）；现行 `tui_bench` 已覆盖 prep cache 与 Markdown 稳态行，不重复。**结果（2026-12-23，devs release 实测）**：tail 布局 x3 生产形状 0.39ms/帧可忽略；History 全量重排 2000 行 6.8ms/帧、带滚动条二次重排 13.7ms/帧（随累计页数线性增长，万行级超预算），overlay 期强制 Full 使其持续发生，为唯一达量级项；oversize 克隆仅当显示行超 98,304（24MB/256B）才触发，10k 源行上限下罕见，触发时为写-only 纯浪费。 |

验证结论回填方式：在清单对应条目与本节表格中各记一行结果（确认/不成立、环境、运行日期），确认成立后按下方阶段任务排期，不另行论证。

## 阶段 A：身份、代际与终态

对应 TUI-001、002、003、006、010。

1. **交互归属绑定**：pending watcher 不再读取全局列表后无差别分发。turn 启动时 loop id 尚未知，首个 Engine 帧拿到 agent_loop_id 后再以 {loop_id, session_id, 嵌套 workflow execution id} 为过滤集合启动 watcher（服务端记录含 `execution_id` 且有 by-execution 端点，无需改服务端）；controller 落地展示与提交答复前各校验一次，remembered 自动审批同样先校验后执行。headless 共用同一 watcher 时过滤参数传空，保持单运行语义不变。
2. **事件代际**：controller 持有单调 generation，`load_replay` 与新 turn 时递增；`TurnEvent`、三类 blocker 请求事件、`ReplayLoaded/Earlier` 均携带 generation（Replay 另带 session 与游标），落地比对不一致直接丢弃。tree 事件已有 session 校验，并入同一规则。
3. **replay during turn**：活动 turn 中从 Executions 进入 replay 时新建 tab（`open_tab_for_session` 现成路径）；允许复用的空闲场景也必须先 abort turn/poll 任务、清 blocker 与 remembered，再 bump generation。
4. **EOF 终态兜底**：agent 流任务记录是否收到终态事件，干净 EOF 无终态转为 Failed（照 tree 路径现有做法）；同时在提交路径 reap 已结束任务句柄，避免 001 的僵尸 watcher 与永久 Streaming。
5. **Screen/Sidebar 请求 key**：`DataResult` 携带完整请求 key（ScreenKind + filter + execution_id + 文件时间线路径；Sidebar 带 execution_id），与 Detail 现行 key 校验对齐；inflight 槽存 key，新 key 可取代旧请求，旧结果落地按 key 丢弃但须释放槽位。

验收：双标签并发时各自只能看到自身 execution 的审批/问题；A→B 快速切换 replay 任意乱序响应不改变 B 的历史与输入历史；筛选标签或切换标签后旧 fetch 不落地；EOF 无终态有界收敛到失败态。

## 阶段 B：blocker 状态机与退出/取消语义

对应 TUI-004、005、007、008、009、030。

1. **统一 blocker 队列**：approval、question、prompt_update 与现存的 plugin_dialog 四个单槽全部收编为按到达顺序的队列，footer 只渲染队头，`present(Prompt)` 不再清空任何存储。每项带 Pending/Submitting/Failed 状态与答复载荷；POST 改为回执事件驱动，成功出队、失败留在队头可重试（自动审批失败同样进 Failed 可见态）。入队按 interaction_id 去重。
2. **自由文本问题**：QuestionView 增加草稿与编辑态（文本键入/删除/光标沿用 composer 语义），Enter 提交真实字符串，空草稿拒绝提交；`allow_custom` 默认 true 的现状保留但空字符串不再是合法答案。测试须走真实键路径（`handle_question_key` 输入字符再提交）。
3. **退出/取消三分**：CloseTab（关闭活动标签）、CancelTurn（取消当前 turn）、QuitApp（退出整个 TUI）各有命令与接线，替换现行为。Ctrl+C 处理中走 CancelTurn，空闲走双击关 tab；Esc 处理中走 CancelTurn 不再借用退出计数器；Ctrl+Q 全局（含 Chat）走 QuitApp；`/quit` 与 leader 的 app.quit 走 QuitApp；根 Chat 关闭最后一个 tab 且导航栈无处可退时真正退出，不再下一轮自动重建。注册的 Interrupt 命令必须被消费：agent turn 取消走已有 loop cancel 端点 POST 后本地 settle，tree 走现有 cancel 接口。欢迎语、帮助与命令注册同步改到与实现一致。
4. **tree 排队一致性**：drain 不再无条件走 Agent 入口，改为重新进入统一 submit 调度并保留会话模式；队列项在提交时快照**解析后的有效** profile 与 generation（无显式覆盖时存提交时默认），`start_tree_turn` 接收快照参数而非读 drain 时设置。tree cancel 全程保留 turn_id，成功/失败共用同一 settle（复位 phase 与终端状态、flush 流尾、处理队列），失败可再次取消。

验收：同批多 blocker 逐个可答/可取消、失败可重试且不从界面消失；allowCustom 从真实键路径提交非空答案；Ctrl+C/Ctrl+Q/`/quit` 行为与帮助逐项一致；tree 排队消息仍走 tree 端点且用提交时模型设置；tree 取消后不再滞留 spinner。

## 阶段 C：统一布局事实源与内容可达性

对应 TUI-012、013、014、015、016、017、019、020、021、022、023、024。

1. **FrameLayout 单点生成**：每帧由 draw 生成唯一布局结构（含 scroll/footer/input 矩形、composer 内宽、viewport 行数）存入 controller；composer 高度、绘制、Up/Down 与选区移动、鼠标光标定位全部读同一内宽，废除高度全宽、绘制扣 2 列、键盘 scroll 宽三套推导。单行 Up/Down 触发条件已统一为两段式（先跳行首/行尾、再整缓冲浏览历史，与参考实现一致），三处键位路径（普通、选区、备用滚动复刻）保持一致。
2. **滚动真实视口**：FileViewer/DiffViewer 键盘滚动改用已保存的 `content.height`（鼠标路径已正确，同时对齐）；普通 PageUp/PageDown 与 History 浮层改用真实 viewport（或 viewport−1），浮层在首次绘制前回退现有常量步长。
3. **长行完整可达**：管理详情先 wrap 后按行窗口并给 `+N more` 预留一行；Viewer 按当前绘制宽度从源文本重排（rows 改存源串 + 样式，panel 行几何与 painted 行同步），resize 后重排；侧栏按区预留省略行并定优先级（sections 顺序为 Files→Todos→Context→MCP→Git，现状溢出先吃掉尾部 section）。
4. **审批信息复用**：footer Permission 分支直接委托已有完整 `ApprovalView::render`（含 risk、batch、diff 前览），删除手写标题+参数摘要分支；高度不足时由该渲染器自行裁剪。
5. **Role 色统一**：prep 缓存行附带 source role，绘制可见窗口时按当前主题 patch（不把主题色烘进缓存）；快照断言补 fg 断言而非只比文本。
6. **spinner 布局**：流尾按扣除 spinner 前缀后的宽度整条 wrap 并给续行留 gutter，或取消 tail 前缀只留状态栏动画；行数估算函数与绘制用同一宽度。
7. **小尺寸阶梯**：Management 的 `split_management` 改 saturating 语义（body 可为零高）；Interactive 在小高度下保底 composer 1 行、压缩装饰，再小显示 terminal-too-small 而非静默吞输入。覆盖尺寸 120×40、80×24、40×12、20×6 及 0/1 列行。
8. **Unicode 单一测量**：新增 grapheme→显示列的统一测量（以现有 transcript/question 的实现为准），`data_table` 去字节数与 char 计数 padding，Markdown 表格判定与段落填充共用该测量处理 CJK 宽字符与截断；窄表在总宽不足时降级单列记录布局而非产出超宽行。
9. **提示符单属**：placeholder 文本去掉内置 `"> "`，只由外层画一次。

验收：78/79/80/81 字符边界下高度、首行可见性与 Up/Down 语义一致；Viewer 在任意视口高度 End 可达尾行；长行在详情/Viewer/侧栏均有可视访问路径；header 与 body 永不重叠；任意尺寸核心输入不静默消失；CJK/组合序列/ZWJ emoji 表格不错位。

## 阶段 D：重绘、输入所有权与规范收口

对应 TUI-011、018、025、026、027、028、029、031、032。

1. **redraw snapshot 补齐可见状态**：增加 footer_view 判别、blocker 修订号、panel 修订号、notice 哈希；view 变化（伴随高度变化）评 Full，blocker/panel/notice 修订评 BottomOnly；审批的 force_full 由 view 变化自然覆盖。Blocker 队列非空作为唯一的模态判定，替换 frame/mouse/leader 三处散列判断。
2. **notice 过期接线**：footer notice 在每轮事件处理时 expire（现在只在测试里调用），过期经 snapshot 哈希触发布局外重绘，不再永久遮挡 execution/usage 摘要。
3. **输入所有权统一**：mouse press/wheel 与 paste 改为先按 modal→overlay 的所有者解析再决定是否下穿：palette 行点击恢复可达（现专用分支被 suppressed 前置阻断，恢复时保留 press/release 代际配对校验），滚轮不滚动被遮住的底层会话；粘贴覆盖 SessionList/SessionTree/Sidebar/History 的可见输入（给两浮层补 append_paste），不再泄漏到底层 composer。对空闲 selection、blocker 视图等 suppressed 项保持拦截。
4. **键盘分类**：`map_key` 未知键映射为显式 Unsupported 并默认忽略（不再伪造 `?`），BackTab 独立语义；F 键、Insert 等在 Chat 与管理屏均不产出文本输入、不误开 Help。
5. **模态可达性**：Help 改用共用可滚 modal 外壳（滚动偏移 + 位置提示 + 固定帮助 footer）；单行 Prompt/Password 输入加水平尾随窗口并显示光标位置。
6. **性能先测后修**：先用本节 `tui_frame_cost_probe` 与现有帧预算指标定量，再动代码：streaming tail 每帧只布局一次（rows 同时供行数/滚动条/窗口/badge）、estimated 路径不再重复 `display_lines_at`、History reflow 按版本缓存、删除 OversizeCache 写-only 整表克隆（无读回路径的保留属纯成本，有读回需求时再建）；静态 overlay/modal 不再整帧 Full（改由 snapshot 驱动，并保留 modal 自身的 dirty 判定）。
7. **插件命令边界**：接通 host 执行协议之前，palette 与帮助中插件命令标注为 Planned/不可执行，禁止以可运行形态列出、选中后仅 notice。
8. **文档收口**：`docs/cli/02-ui布局与页面划分.md` 加废止横幅并同步当前 Shell（tab/footer/sidebar/panel/modal）与 Screens 栈实现；为每个真实 Shell/管理屏在 80×24 与窄屏各补快照（同时断言文本与 fg/bg/几何）；两份分析文档头部基线刷新到整改完成时的 HEAD 并逐项回填状态。

验收：无需额外按键/流事件即可显示 question 与 panel 候选（可用测试注入"仅事件到达"场景断言快照变化）；palette 点击/滚轮、SessionList 粘贴均落到可见所有者；F 键等未知键无副作用；长帮助可滚到底、长输入可见尾部；静态 overlay 打开 30 秒无持续满帧重绘（帧预算计数为据）。

## 与待验证 example 的关系

阶段 A 任务 4（EOF 兜底）与阶段 D 任务 6（性能）直接依赖对应 probe 的运行结论排期，现结论已全部回填上表（2026-12-23）：备用滚动人工实测确认 DEC1007 通道有效（滚轮以 Up/Down 到达并按既有语义生效），阶段 D 任务 3 仍须定版一项策略——Chat 内是保持 composer 消费（改草稿/移光标）还是改滚屏优先，以及 DEC1007 是否保留无开关的常开默认；ANSI 残片已确认存在，摄入层统一用现有 AnsiParser 剥离/转样式并补一条生产路径测试。其余 probe 结论只影响清单回填，不阻塞结构性修复。

## 实施记录（2026-12-23）

阶段 A–D 已按本计划全部实施并在开发服务器（devs，`-j4`）完成编译与测试：

- 阶段 A：watcher 按 execution 过滤（无过滤时保持 headless 语义）、事件代际
  （turn/replay/tree 全通道）、活动 turn 中 replay 开新标签、EOF 无终态转
  Failed 且句柄回收、Screen/Sidebar 请求 key 与 inflight 槽替换。
- 阶段 B：blocker 有序队列（回执驱动、失败可见可重试、interaction_id 去重），
  自由文本问题真实键路径草稿提交（空草稿拒绝），CloseTab/CancelTurn/QuitApp
  三分（Ctrl+C/Esc 处理中取消、Ctrl+Q 与 `/quit` 退出、关最后标签在根栈真退出），
  tree drain 走统一调度并快照提交时设置、tree 取消保留 turn_id 共用 settle。
- 阶段 C：`FrameLayout` 单点布局（composer 高度/绘制/键位同宽）、Viewer 与
  Page 键真实视口、详情 wrap+预留、Viewer 按绘制宽度重排、侧栏按区预算、
  审批 footer 委托完整渲染、prep 行角色随缓存保存并按主题着色、spinner
  前缀宽度扣除、split saturating 与小尺寸保底 composer、grapheme 显示宽度
  统一测量与窄表记录降级、placeholder 去除内置提示符。
- 阶段 D：快照补 footer_view 与 blocker/panel 修订（view 变 Full、修订变
  BottomOnly、删除 force_full），notice 每轮过期接线，mouse/paste 按
  modal→overlay 所有者解析（palette 点击恢复、滚轮不越层、SessionList/
  SessionTree 粘贴入各自输入），未知键 Unsupported 与 BackTab 独立语义，
  Help 可滚外壳与单行输入尾随窗口，tail 单次布局与 History reflow 缓存、
  删除 OversizeCache 写-only 克隆、静态 modal/overlay 修订驱动，
  插件命令 Planned 标注，文档废止横幅与状态回填（快照测试覆盖 Dashboard/
  Executions/Interactive 于 80×24 与窄屏，其余管理屏沿用既有渲染测试）。
