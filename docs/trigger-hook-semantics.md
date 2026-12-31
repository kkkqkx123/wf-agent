# Trigger 与 Hook 语义设计

## 结论：五个概念，两个词在扛

| 对象 | 归属 | 同步性 | 身份锚 |
|---|---|---|---|
| HookPoint + Handler | workflow/agent 定义、插件动态注册 | 同步等待，可 veto 门控点 | 定义 + 点名 + handler |
| HOOK_TRIGGERED 审计事件 | hook fire 管线在 handler 屏障后发布 | 发布副本 | hook_type + 执行上下文 |
| TriggerTemplate | 注册表（存储模板、自定义资源、代码内置三条注册路径） | 全程异步，永不阻塞引擎 | source_id 与 version、pin、竞争 scope |
| Producer + Target | 模板上的类型化规格（schedule/webhook）与投递目标 | 事件进入总线的一侧 | 模板名、fire_id、target |
| TriggerExecution 账本行 | trigger listener 的持久台账 | 事后记录 | 模板@版本、发出执行、子执行、action、outcome |

## Hook 的正确语义

- 点词表分三族加一个内部信号：agent 点（iteration/LLM/tool/agent 前后、subagent 起止、user-prompt 边界）、workflow 点（per-node execute 前后、ON_ERROR、整执行前后）、chat 点（turn 与标题回顾生成前后，静态定义为空、只有插件动态 handler），内部信号为上下文压缩请求，其审计副本只供持久化，功能副本是适配器独占的 routed handoff；
- 四种配置形态收敛为一个 CanonicalHookSpec（workflow、agent、static、tool 回调四形态字段规则一致）。没有 handler 的可观察点依然合法，只是无人被通知；trigger 关闭的点若无同步 handler 则不发布审计事件、无任何消费者，校验器单独告警；trigger 开放点无 handler 时审计事件仍发布，供 trigger 订阅消费；
- fire 管线：condition 过滤、payload 模板求值、静态与动态 handler 全局统一排序后依次同步通知（priority 只定顺序、永不定去留），聚合 veto/replace/continue（有 veto 则丢弃 replace）；handler 屏障完成后才发布审计事件，trigger 的动作在屏障之后启动且不被等待，效果必须与引擎下一步对换；
- veto 只在门控点生效：两个节点工具门控点、三个 chat BEFORE 点、压缩信号；其余点 veto 只记录。门控点 handler 未注册为 fail-closed veto；非门控点记录缺口后放行；
- replace 只在压缩信号被消费，其余点记录后忽略；
- trigger 订阅 hook 的唯一通道是审计事件的 hook_type 元数据，且只允许非 BEFORE、非内部信号点，加载期拒绝、运行时 matcher 再次丢弃；内置压缩路由是唯一例外（保留动作、代码构造、只匹配 routed 副本）；
- 因此引擎 hook 没有全局注册表，也没有分发端点。网页侧的「Hook 测试分发」实际调用的是 webhook 网关，与引擎管线无关，标签应正名为 webhook 投递。

## Trigger 的正确语义

- 本体是订阅五元组：condition（event_type 谓词、event_name 第二判别符、metadata 约定匹配、metadata_exists、表达式、execution_prefix）、action、enabled 与 max_triggers、priority 与 dispatch_mode（Unique 默认、BestWin opt-in）；无 condition 或无 action 的模板永不参选；
- 匹配管线五步：fan-in 按活注册表声明类型集只增式动态订阅（启动快照加周期 resync 补齐，删除模板不回收 channel）；matcher 做资格与守卫过滤；arbiter 按 scope 竞争（event_type + event_name，审计事件再按精确 hook_type 字符串切分，execution_prefix 按重叠传递合并；Unique 同 scope 至多一订阅者，BestWin 需显式且 priority 互异，超限 warn-and-drop 不排队）；governor 按键管在飞与次数预算（执行内事件用 execution_id 加模板，无执行事件用 fire_id）；router 按 action 分发到上下文、子工作流、嵌套 agent、压缩管线、冷启动创建五个 runner；
- 身份是 pin 锚定的不是名字锚定的：workflow 图解析把版本化 trigger 引用冻结为执行 pin，运行时以快照实例替换活模板（缺快照 fail-closed 跳过该模板而非回退活版本），未版本化引用跟随活模板；无执行事件永远看活注册表。所以同名不同执行可以是两个不同的 trigger，注册表进程全局不等于含义全局；
- 同一 action 集有两个执行上下文：event listener 全量可用且异步；message node 在 workflow 内同步执行，但冷启动、嵌套 agent、内置压缩三类需要事件锚点的动作被显式拒绝；
- action 五类语义各异：上下文内效果、触发子工作流（消息快照加版本校验写回）、触发嵌套 agent（锚点快照异步注入、父循环不等待）、内置压缩（保留动作仅代码构造）、冷启动创建。账本 outcome 对 agent 冷启动只代表已提交、对 workflow 冷启动代表已跑完终局，展示层必须区分。

## 冷启动生产者的正确语义

冷启动不是一种 trigger 类型，而是一个四元组合：producer 规格（schedule 或 webhook）乘以 Create 目标（workflow 与 agent 二选一）乘以创建类 action 乘以无 execution_id 的 NODE_CUSTOM_EVENT。硬约束是目标与 action 配对：Create 目标只配创建类 action 且事件不带执行 id（matcher 与 router 双重守卫），ExecutionScoped 目标只配上下文动作且事件必须带执行 id。

各属性归属：cron、时区（仅固定偏移与 UTC，IANA 名显式拒绝）、misfire 策略与游标归 scheduler（拥有时间）；鉴权、body 折叠、创建类才写 trigger_input 归 webhook 网关（拥有 HTTP 入口）；事件 metadata 的 source、fire_id、trigger_input 是接缝。创建输入优先级：action 自带 input、次之事件的 trigger_input、最后 Null。webhook 的 fire_id 可由调用方提供以便重试共享幂等键；scheduler 的 fire_id 由模板名加 tick 时刻构成。

现行缺口：

1. 规格以 JSON 暗道塞进模板 metadata，而存储模型无对应字段，`to_typed()` 置空 metadata——经模板 API 保存的模板在 upsert 与重启后丢失规格，冷启动实际只能经自定义资源注册生效；
2. ExecutionScoped 的 schedule 无绑定面：timer-binding 表无引擎调用方，该类 tick 恒被跳过；同一枚举里 webhook scoped（body 自带 execution_id）已闭环可用；
3. 账本丢信息：recorder 硬编码 trigger_type 为 event 无视事件已有的 source 与 fire_id；所有 runner 的 child_execution_id 恒空（子工作流端口只返回输出值，子 agent id 在 manager 内部生成不回传），冷启动行连不到所创建的执行；账本亦无 agent_loop_id 与 fire_id；
4. WebhookSpec 的 path 只校验唯一却不参与路由，实际挂载永远是按模板名的 webhooks 端点，属假承诺；
5. 分类三方漂移：存储 trigger_type 由客户端任意填写，builder 派生为无 condition 即 schedule 桶，custom 注册路径全翻译为 event condition；
6. 次要：scheduler 游标与 listener 订阅的接线缺口已收口——游标走持久存储（无存储时内存回落并在启动告警，重启不补发），listener 订阅类型为只增式动态生长（周期 resync 补齐新类型，删除模板不回收 channel），typed channel lagged 丢弃按类型累计计数并汇总告警，投递维持 at-most-once。

## 同名异义清单

| 词 | 混在一起的含义 |
|---|---|
| hook | 引擎同步回调点、审计事件、webhook 入口路由、前端虚构注册表 |
| trigger | 订阅规则、持久化定义、注册输入、账本行、action 变体、message node 输入、checkpoint timing、前端死字段 |
| trigger_type | 客户端自由文本、派生桶、账本各写各的值、前端虚构分类 |
| schedule | 存储桶名、cron 生产者、被 webhook 共用的 target 枚举名 |

## 改进方案

### 后端

1. 生产者规格升为类型化一等字段，进入运行时模板与其存储模型；三条注册路径共用同一规格到 condition 的翻译；校验统一挂入既有注册校验入口（含规格合法性与 target/action 配对）；scheduler 与网关改读类型化字段，删除约定键；
2. 删除存储自由文本 trigger_type，分类在读取侧由生产者种类与 condition 形态派生；无 condition 行改名 conditionless 并拒绝保存，消除叫 schedule 却永不触发的误导；
3. 账本删除 trigger_type，补 producer_source（自事件 metadata 派生，含 engine 内部来源）、fire_id、agent_loop_id、与发出执行严格分开的 child_execution_id；子工作流端口与嵌套 agent 管理器回传子执行 id；按执行查询的语义定为发出执行或子执行命中，使父执行看反应、子执行看来源两边都可查；
4. ExecutionScoped 的 schedule 短期在注册期显式拒绝，中期若需作用域定时器再补定义里的 schedule 引用面并随执行启停自动绑定、与 trigger pin 同期冻结；删除无写方的 timer-binding 表；
5. 命名归位：target 枚举改名 TriggerTarget 与 schedule 解耦；webhook 端点改名 webhooks 路径；删除 WebhookSpec.path 字段以模板名即挂载点（或真按 path 挂载，二选一，不保留假承诺）；scheduler 游标默认实现接存储适配器；
6. 修订 trigger 模块文档中过时的门控点表述，以 hook 模块的 is_gate_hook 为准。

### 前端

1. 删除 triggers 顶级页面：定义管理归 templates 的 trigger 标签与详情，单次来源与结果归执行详情（含 agent 侧 Inspector），全局 fire 审计归 events 的类型过滤，清理归设置页 retention 策略；
2. 引擎 hook 不设分发界面（定义内配置，靠跑执行与 debugger probe 验证）；webhook 测试投递仅在 webhook 模板详情出现且名字取自定义；
3. 标签正名：类型列改为生产者来源与动作类型两列；触发器列显示模板名@版本；订阅审计事件时 hook_type 下拉只给 trigger-open 点；模板表单按生产者规格呈现而非自由文本分类；删除执行模型死字段 trigger 与 Inspector 对应行。

实施状态：上述前端三条与后端模型、账本补齐已落地（`docs/plan/frontend-trigger-hook-semantics.md` 记录结构化表单、events 类型过滤、webhook 投递与账本卡的收尾实施），模板详情的最近触发区仍属后续接线。后续收口（`docs/plan/trigger-hook-semantics-closure.md`）已落地：运行时限制（burst cap、多 scope 策略、并发门）经 LimitsConfig 接入生产装配；hook 点分类收敛为 wf-types 单张点描述符表，权限表、前端词汇镜像与 debugger 探针均从该表或引擎管线派生（debugger 不再输出伪造的 permits，governor 预算状态明示为不在快照评估内）；门控点 handler 超时/panic/插件执行错误统一 fail-closed veto 且全部 handler 路径有框架默认超时；校验严格性按来源分工（结构性非法在边界拒绝，启用模板必须带 condition 且 event_type 非空，模型输出来源走显式净化）；模板级 checkpoint 与 metadata 死字段已删除；webhook 网关模块已改名 webhooks，其响应 fired 表示已发布到事件总线而非已匹配执行；竞争 scope 判定已扩展到同键字面量异值的可证明不相交。

### 文档

本文件即术语权威：词到模块、端点、界面落点的映射以此为准，后续新界面文案照此取词。

## 实施顺序

先模型与账本（规格持久化、分类派生、子执行链回传），再命名与端点（含前端删页归位与 mock 按真实值重写），最后接线：scoped schedule 维持注册期拒绝，游标持久化与动态订阅已落地，模板详情最近触发区仍属后续接线。
