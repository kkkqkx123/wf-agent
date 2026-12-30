# 前端 Trigger 与 Hook 语义：现状、方案与实施

范围：`apps/web-app` 前端与 `wf-server` 的 events 列表接口。
基线：`docs/trigger-hook-semantics.md`（术语权威），后端代码中的 trigger/hook 类型定义。

## 一、语义基线

五个概念共用两个词，时间线是一条单向链：引擎步骤触发 HookPoint，同步 handler 先行（门控点可 veto），handler 屏障完成后发布 `HOOK_TRIGGERED` 审计事件，TriggerTemplate 的匹配、竞争、配额与动作全程异步执行并写账本；schedule 与 webhook 是事件进入总线的两个 Producer，以模板名发布 `NODE_CUSTOM_EVENT`，与普通事件订阅共用竞争 scope。

关键约束：

- hook 的 `priority` 只定同步通知顺序、全员运行；trigger 的 `priority` 只在 BestWin 竞争中定胜负、最高者唯一胜出。两种 priority 语义相反，不得混用。
- veto 只来自同步 handler 且只在门控点生效（`BEFORE_EXECUTE`、`BEFORE_TOOL_CALL`、三个 chat BEFORE 点、内部压缩信号）；trigger 动作永不阻塞引擎，所以 `BEFORE_*` 点与内部压缩信号对 trigger 关闭：经 `HOOK_TRIGGERED` 加 `metadata.hook_type` 订阅会被加载期拒绝。hook 点名不是事件类型，直接写成 `event_type` 同样被拒绝。
- hook 点词表分三族加一个内部信号：agent 11 点、workflow 5 点、chat 4 点、内部压缩信号 1 点（只供持久化审计，功能副本归内置压缩路由）。
- trigger 本体是订阅五元组：condition、action、enabled 与 max_triggers、priority 与 dispatch_mode；冻结引用按 pin 锚定，同名在不同执行可以是不同 trigger。
- 冷启动是四元组合：Producer 规格乘以 Create 目标乘以创建类 action 乘以无 execution_id 的事件；目标与 action 必须配对，ExecutionScoped 的 schedule 被显式拒绝。agent 冷启动的账本 completed 只代表已提交，workflow 冷启动代表终局。
- 同一 action 集在 event listener 全量可用，在 message node 中冷启动、嵌套 agent、内置压缩三类需要事件锚点的动作被显式拒绝。

## 二、前端现状断面

概念归位已完成：没有 triggers 顶级页面，定义管理归 templates 的 trigger 标签，单次账本归执行详情的 Inspector 触发来源卡，全局清理归 settings 的 retention；存储形状（producer 与 spec 的 tagged 结构、condition、action_config）与后端一致，fixtures 的账本行（producer stamp、冷启动子执行链、HOOK_TRIGGERED 行、abandoned 行）符合后端语义；分类由 producer 与 condition 形态派生，与后端 `classification()` 一致；引擎 hook 没有虚构注册表与分发界面，handler 由插件动态注册、后端无列表 API，这部分保持不变。

剩余缺口按影响排序：

1. trigger 核心语义只能裸 JSON 编辑：表单只含 name、description、category、tags，producer、condition、action_config 全在 JSON 页签，新建是空对象骨架。本地校验只查 name 与 producer/condition 二选一；hook 点当事件类型、订阅 BEFORE 点、NODE_CUSTOM_EVENT 缺 event_name、target 与 action 不配对这类有稳定词汇的错误要到服务端才以单条泛化消息暴露。producer 存在时后端按模板名重算 condition 并覆盖存储值，JSON 里的 condition 只是派生缓存、可编辑的呈现是误导。
2. 全局审计出口不存在：events 页只有 execution 过滤，后端列表接口也没有类型过滤参数，HOOK_TRIGGERED 与 trigger fire 流无法按类型审计；前端事件模型把 payload 压成字符串，hook_type、outcome、veto 原因不可见。
3. webhook 无投递入口：模板详情没有 fire 按钮，运维须手写带 token 的请求；按基线要求，投递只能出现在 webhook 模板详情且正名。
4. 账本卡信息残缺：模型已携带 fire、子执行、工作流、result 等字段，卡片只渲染子集，不区分发出与创建的方向，子执行不可跳转，agent 冷启动的已提交语义不区分；加载失败被吞成空列表，与从未触发不可区分；同一执行的新 fire 在 Inspector 打开期间不刷新。
5. hooks 在定义内不可编辑、不可见：workflow 定义的 hooks 与 agent 定义 config 下的 hooks 只能裸 JSON 编辑，表单与摘要都不呈现；BEFORE 点无 handler 只写无人消费的审计事件这一状态前端不提示；事件流里 veto 只能翻 JSON 字符串。
6. 类型层字符串化：账本的 producer 来源、outcome、action 类型和事件名全是裸 string，与后端封闭枚举脱节；`DefinitionKind` 与 `TemplateKind` 两份同值联合类型并存。

## 三、修改方案

### 阶段一：词汇与类型层

- 新增 hook 词汇模块：三族点名加内部信号的完整清单、门控点集合、trigger-open 判定（非 BEFORE 且非内部信号）、族归属查询。清单与后端 `wf-types` 的常量逐项对应，由测试冻结。
- 新增 trigger 词汇模块：15 种 action 名全集、冷启动 action 集合、message node 拒绝集合、producer 种类。
- `TriggerRecord` 的 producer 来源、outcome、action 类型改封闭联合（空串表示线级缺省）；`EventRecord` 增加结构化 hook 摘要字段，由事件服务从 metadata 中纯函数解析（hook_type 数组、outcome、blocked、event_category、duration_ms、veto 原因），解析逻辑可单测。
- 服务端 events 列表查询增加 `event_types` 参数（逗号分隔、复用流式端点已有的解析函数），错误类型名按既有参数错误语义返回；刷新 OpenAPI 快照并重新生成前端 schema。

### 阶段二：Trigger 结构化表单

- 新增 trigger 定义服务：把 definition 解析为 producer、condition、action 三个视图模型，并提供不可变写回函数。写回保留各节未知键；producer 存在时删除手写 condition（展示为派生只读说明）；webhook token 鉴权、schedule 的 cron 与 misfire、target 与 action 的配对都按后端 serde 形状生成。
- 表单页签在元数据字段之外渲染 trigger 专用区块：Producer 区按种类切换 schedule 与 webhook 的规格字段（schedule 的 target 固定为 Create，并说明原因）；Condition 区在 producer 存在时只读展示派生条件，无 producer 时编辑 event_type、event_name、execution_prefix 与条件表达式，event_type 为 HOOK_TRIGGERED 时 hook_type 下拉只给 trigger-open 点；Action 区按 action 类型给出目标标识字段（workflow、agent、脚本、变量名等），其余可选字段仍归 JSON 页签并在区块内注明。
- 本地校验补语义提示：producer 规格（execution-scoped schedule、Create 目标双填或缺填、token 鉴权空 token、cron 缺失）、无 producer 时 condition 必填、hook 点当事件类型、订阅 trigger-closed 点、NODE_CUSTOM_EVENT 缺 event_name、action_config 缺失。服务端 compile gate 保持最终校验。

### 阶段三：Hooks 定义内编辑与校验

- 新增 hooks 定义服务：按 kind 解析 workflow 定义顶层 hooks 或 agent 定义 config 下的 hooks，提供条目增删改的不可变写回，未知键保留，空数组删除字段。
- 表单页签在 workflow 与 agent 定义下渲染 hooks 区块：每条含 hook_type 下拉（只给对应族的点，含当前值不在族内时保留原值防丢失）、handler 自由文本（注明插件注册、无下拉的事实）、priority、enabled、condition、create_checkpoint；trigger-closed 点没有 handler 时显示只写审计事件的提示。payload 等其余字段仍归 JSON 页签。
- 本地校验覆盖 hooks 条目：未知点名、负 priority、空 handler 名、BEFORE 点无 handler。

### 阶段四：账本卡、事件审计与 webhook 投递

- 触发来源卡按行派生方向（发出方或创建方），渲染方向标签；发出方渲染子执行跳转，模板存在时渲染模板跳转；agent 冷启动 completed 显示已提交语义；加载失败显示错误行加重试，不再静默清空。
- events 页增加类型过滤下拉（全部、HOOK_TRIGGERED、NODE_CUSTOM_EVENT 与执行生命周期类型），经新参数传后端，过滤状态写入 URL 参数；HOOK_TRIGGERED 行渲染 hook_type、outcome 与 blocked 标识，展开区保留完整 payload。前端事件解析同时读 metadata（后端线级形状），不再只认 payload 字段。
- webhook 模板详情增加测试投递按钮：仅当定义含 webhook producer 时出现，以模板名调用网关，鉴权 token 取自定义中的规格（与详情里可见的 JSON 同源），结果以 toast 反馈 fire 标识或错误。preview mock 同步注册 webhooks 投递与 events 列表路由，fixtures 按真实线级形状提供。

### 阶段五：文档与验证

- 更新 `docs/trigger-hook-semantics.md` 前端章节的实施状态（表单按规格、hook_type 下拉、webhook 投递正名、events 类型过滤）。
- 验证：前端单元测试覆盖词汇清单与后端常量一致性、定义服务的形状生成与未知键保留、本地校验规则、hook 摘要解析；全量 `npm run check`、`lint:ui`、`lint:i18n` 通过；后端在编译服务器一次性完成 OpenAPI 快照刷新与 `cargo check`，前端 schema 由快照重新生成。

## 四、明确不做

- 不建全局 trigger 账本页与统计页：账本按执行域查询是既定语义，全局审计由 events 类型过滤承担，清理归 retention。
- 不做 hook 分发与 handler 注册表界面：引擎 hook 无此后端面，验证靠定义内配置加执行与 debugger probe。
- 不在前端复制整套服务端校验（竞争 scope、cron 解析、auth 校验）：本地只做有稳定词汇的即时提示，最终判定仍归服务端 compile gate 与保存校验。
- 不改 trigger/hook 的后端模型与匹配管线：本方案只补 events 列表的一个查询参数，其余为前端呈现层。

## 五、验收标准

- 新建 trigger 可在表单内完成 producer、condition、action 三段配置并通过服务端校验保存，JSON 页签看到的形状与后端期望一致；producer 切换时 condition 的派生只读状态无歧义。
- 在 workflow 与 agent 定义表单内可增删改 hooks 条目，BEFORE 点无 handler 时有本地提示，保存后运行时行为不变。
- 执行详情能区分 trigger 的发出与创建方向并跳转子执行；agent 冷启动显示已提交。
- events 页可按 HOOK_TRIGGERED 过滤并读出 hook_type 与 veto 结局。
- webhook 模板详情可一键投递并看到 fire 结果。
