# Trigger 与 Hook 语义收敛：接线补齐与单点词表

范围：`wf-types` 的 hook/trigger 词表与模型、`wf-config` 配置校验、`wf-execution-shared` 的 hook fire 管线、`wf-workflow` 的 trigger listener 核心、`wf-runtime` 的 trigger 装配与各 runner、`wf-server` 的 webhook 网关、`wf-storage` 的 trigger 存储面、前端词汇镜像与 debugger 探针。

基线：`docs/trigger-hook-semantics.md`（术语权威）。本计划处理语义复核确认的全部残余问题：核心语义模型（五概念切分、同步门控与异步副作用边界、pin 身份、双上下文 action 矩阵、冷启动四元组）保持不变，不重新设计；只做四类处置——把已声明但未接线的配置接上、把多处手写镜像的分类收敛为单点定义、删除死字段与过期表述、把按入口分叉的严格性统一为按来源分工。开发期不做向后兼容，不迁移存量数据，格式版本常量保持现值。

## 一、问题清单与决策索引

| 问题 | 决策 | 处置 |
|---|---|---|
| 运行时限制（burst cap、多 scope 策略、并发上限）有类型与校验但生产路径从未接线，配置被静默忽略 | 接线：`LimitsConfig` 新增 trigger 段，装配时注入 listener | 模型接线 |
| listener 订阅类型在构造时快照，运行期新建模板的新事件类型永远漏订阅；typed channel lagged 丢事件只记日志 | fan-in 改为只增式动态订阅；lag 丢弃计数进日志，响应语义澄清 | 行为修正 |
| scheduler 游标只有内存实现，重启丢游标且 misfire 策略静默降级 | 新增持久游标存储，bootstrap 注入；无存储时显式降级并告警 | 补齐实现 |
| hook 点的多维分类（门控、trigger 开放、效果类别、插件权限、checkpoint 时机）散落在五处硬编码，前端与 debugger 又各自镜像，已出现权限表与探针漂移 | 分类收敛为 `wf-types` 单张点描述符表；前端镜像改为单一描述符数组；debugger 复用引擎匹配管线 | 收敛单点 |
| 审计发布文案与行为矛盾（文案称"只写审计事件"，实际 trigger-closed 且无 handler 时不发布），且该警告在两处校验层重复实现 | 行为保持，文案改准；判定与分类收敛到 `wf-types` 纯函数 | 文案与收敛 |
| 模板级 checkpoint 字段与模板级 metadata 从不被消费、存储路径直接丢弃；`ExecutionScoped` 文档引用不存在的 timer-binding 表；`CanonicalHookSpec` 注释引用已不存在的形态 extra；webhook 网关文件仍名 hooks | 死字段删除，过期表述改写，网关文件改名 webhooks（路由与线级形状不变） | 删除与改名 |
| 同一非法值在不同入口严格性不一（有的拒绝、有的钳制、有的静默窄化），无 condition/空 event_type 的死模板校验放行 | 结构性非法一律在加载边界拒绝；仅模型输出来源保留显式净化入口并与转换层解耦 | 严格性统一 |
| hook handler 超时/ panic 在门控点 fail-open，与未注册 handler 的 fail-closed 不对称；未声明超时等于无上限阻塞引擎 | 门控点一切"无法形成决策"的结果统一 fail-closed veto；管线引入框架默认超时 | 语义修正 |
| 竞争 scope 对 metadata 互斥的订阅误判竞争；scope 内 fan-out 观察无表达面 | 只扩展可证明不相交的判定（同键字面量异值）；不引入 FanOut 语义 | 小步扩展 |
| 内置压缩存在直连、routed 副本、总线路由三条路径，功能路径归属含糊 | 直连确立为唯一功能路径，routed 副本与总线路由定性为审计与回退，不做结构重构 | 定性确认 |

## 二、逐项决策与修改方案

### 问题一：运行时限制未接线

现状：`TriggerRuntimeLimits`（并发门、dispatch burst cap、multi-scope 策略）在 `wf-types` 有完整类型与校验，`wf-config` 有校验入口，但没有任何生产调用方调用 listener 的 `with_runtime_limits`；装配处只硬编码并发门 32。用户在配置中写 burst/multi-scope 会被校验通过然后被忽略。

决策：**接线保留，不删除。** burst cap 与 multi-scope 策略已有完整语义与测试，缺的只是装配；删除会丢掉已验证的撞车治理能力。

修改方案：

- `LimitsConfig` 新增 trigger 段，类型直接复用既有 `TriggerRuntimeLimits`；缺省（段缺失）语义与当前生产行为一致：并发门 32、burst 不启用、multi-scope DropAll。
- `validate_limits_config` 对该段调用既有 `validate_trigger_runtime_limits`。
- `ListenerDeps` 增加运行时限制字段，`spawn_listener` 构造 listener 时先应用显式限制：配置了并发上限时由限制建门，未配置时补当前默认 32 门。`wf-workflow` 侧增加"无门时才补默认门"的装配方法，listener 本体缺省仍为无界（单元测试语义不变）。
- bootstrap 的 trigger 装配把合并后的 limits 传入 deps。

验收：配置 burst cap=1 与 KeepFirst 时，构造性用例在真实 listener 上生效（不再只在 arbiter 单测里生效）；缺省配置行为与改造前一致；并发上限配置改变门大小可由装配测试断言。

### 问题二：listener 订阅快照与 lag 丢弃不可见

现状：`subscribed_types` 只在 listener 构造时由当时注册表算一次。运行期新建模板（模板 API、builder 注册、自定义资源）若带来此前不存在的事件类型，注册与校验都成功，但 typed fan-in 没有该类型 channel，该模板永远不触发。无任何模板时走 general channel 兜底，反而全量可见——是否漏订阅取决于启动时模板构成，行为不可预测。channel lagged 时事件被丢弃，仅有一行日志（且不带丢弃条数），账本无痕迹。

决策：**订阅集只增式动态生长**。删除模板不回收 channel：该类型 channel 继续把事件送进 listener，matcher 按活注册表求值自然不命中任何已删模板，只是多一次空匹配，由此规避"退订该退不该退"的判断。lag 丢弃维持 at-most-once，但必须可观测。

修改方案：

- `EventFanIn` 增加按类型增补订阅的能力：为新类型新建 forwarder 并入同一 fan-out channel，既有订阅不动。
- listener 主循环增加周期性 resync：按固定间隔（5 秒，定义为模块常量）重算注册表声明类型集，与已订阅集做差，差集逐个增补。事件到来不阻塞于 resync；resync 直接查询注册表（与 matcher 同一来源），不另设版本号耦合。
- forwarder 收到 lagged 时按类型累计丢弃条数并以汇总日志输出（类型与累计数），不再逐条 debug。
- webhook 网关的响应字段 `fired` 语义确立为"已发布到事件总线"，不是"已匹配或已执行"：OpenAPI 描述与前端英文文案改准（中文"已投递"文案已符合语义，不改）。

验收：listener 启动后注册一个新类型模板，短时间内（resync 间隔内）该类型事件可被匹配；lagged 时日志含类型与累计丢弃数；文档中明示 trigger 投递为 at-most-once 且匹配在异步执行前完成，网关 200 只代表发布成功。

### 问题三：scheduler 游标无持久化

现状：`ScheduleStateStore` 端口存在，但唯一实现是内存版，生产装配的 listener 入口全部传空回落到它。重启后游标丢失，首次见到该 schedule 时游标直接置为当前时刻：停机期间的 tick 按 misfire 策略本应补发或丢弃的区分消失，无条件不补。trait 注释声称的"多副本防双发"在现接线下不成立。

决策：**补齐持久实现**，端口保留。游标是 scheduler 正确性的状态，不应依赖内存生命周期。

修改方案：

- `wf-types` 存储面新增游标实体（键为模板名，值含最后 fire 的 unix 秒与更新时间），`wf-storage` 按既有适配器模式新增游标适配器（保存/读取各一），`StorageContext` 增加对应字段。
- `wf-runtime` 的 scheduler 增加基于该适配器的 `ScheduleStateStore` 实现，装配方式参照 trigger 账本 recorder 的既有 blanket 适配 pattern，以动态 trait 对象注入。
- bootstrap 在存储可用时注入持久实现；存储不可用时回落内存实现并在启动时以一条 warn 明示降级（重启不补发、可能双发），不再静默。
- 跨实例双发仍可能存在（读—发—写非原子），但同一 tick 的 `fire_id` 由模板名与 tick 时刻构成，重复发布共享 governor 预算键与账本幂等键，重复 tick 在执行层被去重；该边界写入 scheduler 模块注释。

验收：同存储重启后游标不丢失，misfire 的 Skip/FireOnce/FireAll 在停机跨重启场景按声明策略行事；无存储装配路径有降级告警；内存实现仅降级路径与测试使用。

### 问题四：hook 分类多点硬编码与镜像漂移

现状：一个 hook 点名的分类被五个地方各判一半——`is_gate_hook` 清单、`hook_effect` match、`hook_allows_trigger` 的 `BEFORE_` 前缀规则、`hook_checkpoint_timing` 的显式 match、插件桥的权限表。权限表已经漂移：它只覆盖旧门控清单，三个 chat 门控点（`BEFORE_CHAT_TURN`、`BEFORE_TITLE_GENERATION`、`BEFORE_RECAP_GENERATION`）注册插件 handler 无需任何权限。前端 `hook-vocabulary.ts` 是第二份手写镜像，debugger 探针是第三份近似实现（用 `event_name` 判别 BEFORE 点，与真实审计事件的 `metadata.hook_type` 判别不一致；scope/governor/metadata 条件全缺，permits 输出为硬编码 granted）。

决策：**分类在 `wf-types` 收敛为单张点描述符表**，其余一切镜像从它派生或复用它。未知点名维持现行程序内缺省（Observable、trigger 开放、Manual 时机、非门控）——配置层拒绝未知点，缺省只服务程序内构造，不收紧。

修改方案：

- `wf-types` 的 hook 模块新增点描述符：点名、族归属（agent/workflow/chat/内部信号）、是否门控、效果类别、是否对 trigger 开放、checkpoint 时机、门控权限档。除点名与族外，其余字段构成"点的分类事实"，21 个点逐个显式登记，禁止用前缀推导替代登记（`BEFORE_` 前缀与门控的对应关系只在登记时人工保证，运行时只读登记）。
- `is_gate_hook`、`hook_effect`、`hook_allows_trigger`、`hook_requires_handler`、`hook_checkpoint_timing` 全部改为查表；未知点名走上行缺省。既有按族常量数组保持导出名不变，但加覆盖测试：每族常量数组与描述符表按族过滤结果逐项相等。
- 门控权限档在 `wf-types` 定义为与插件权限解耦的枚举（无门控要求、工具域、压缩域、会话域四档），插件桥把档位映射到插件清单权限：工具域映射工具 permission、压缩域映射 compaction permission、会话域新增 `ChatGate` permission 变体（线级名 `chat_gate`，与既有 compaction 变体的细分先例同形）。三个 chat 门控点登记为会话域档位，修复无权限注册的缺口；内置插件清单与测试夹具同步补声明。
- 前端词汇模块改为单一描述符数组镜像（点名、族、门控、效果类别、trigger 开放），现有按族导出常量与门控集合由它派生，外部 API 不变；加一致性测试（门控点必属 trigger-closed、request/mutated 点必属需同步 handler 集合、族归属与后端常量逐项对应）。
- debugger 探针停止自建语义模型：`wf-workflow` 的候选筛选与仲裁函数公开为纯函数入口供探针复用；探针的模板视图补齐 condition 的 metadata 与 execution_prefix 投影（或直接以真实模板线级形状为输入）；删除硬编码的 permits 输出与 `event_name` 判别，输出改为 winners、每胜者的 dispatch key 与竞争 scope 标识，并明示 governor 预算状态不在快照评估范围内。

验收：新增一个 hook 点时只需登记一处且测试期能发现漏登记（覆盖测试对族常量与描述符表双向校验）；chat 门控点无权限插件注册被拒绝且报错指明所需 permission；debugger dry-run 对 BEFORE 点守卫、scope 竞争、metadata 条件的输出与引擎 listener 在相同输入下一致。

### 问题五：审计文案与行为矛盾、缺 handler 警告重复实现

现状：行为是正确的——trigger-closed 点无 handler 时 `HOOK_TRIGGERED` 根本不发布（连带 payloads 非空也跳过）。但五处文案写这点"只写只审计事件"（`wf-config` 一处、`wf-agent` 验证一处、`wf-types` 注释两处、审计发布函数注释一处）。`wf-agent` 的验证层还独立复制了一份与 `wf-config` 逻辑同形的判定。

决策：**行为不变，文案改准，判定收敛为一处纯函数。**

修改方案：

- `wf-types` 提供"无 handler 缺口"的纯判定：输入点名与是否有 handler，输出缺口类别（需同步 handler 的 request/mutated 点缺口、trigger-closed 点无消费者缺口、无缺口），审计事件是否发布、是否可能被 trigger 消费、是否可能被同步 handler 消费的事实语义写进该判定所在的模块注释。
- `wf-config` 与 `wf-agent` 两处校验改为引用该判定，只保留各自的 issue 产出格式；文案统一为"无同步 handler 且 trigger 已关闭：该点不发布审计事件、无任何消费者"。
- 审计事件的 outcome 取值集合在发布函数注释中写全（含 replace 只出现在单 handler 明细、不进聚合 outcome 的事实），不改线级字段。

验收：后端两处校验文案与前端表单已有的"无消费者"表述口径一致；全仓不再出现"只写审计事件"表述。

### 问题六：死字段与过期表述清理、网关文件改名

现状：`TriggerTemplate` 的模板级 checkpoint 两字段与模板级 metadata 只在类型、builder 与各处构造点出现，无任何运行时消费点；其中模板级 checkpoint 还只被校验器验非空。存储面根本没有这三个字段，因此经模板 API 注册的模板在重启后与内存中不是同一个模板（字段静默丢失）。另有四处过期表述：`TriggerTarget::ExecutionScoped` 文档称经 timer-binding 表解析（该表无实现、无调用方）、`CanonicalHookSpec` 注释称四形态各自保留 extra 字段（实际不存在）、hook 模块头部关于工具回调形态的描述、以及 `wf-server` 的 webhook 网关模块仍命名为 hooks 文件。

决策：**删除死字段，不补接线。** 模板级 checkpoint 的替代机制已存在且语义更对：hook 定义的同步 checkpoint opt-in（快照时机与触发动作同点同步发生）；异步 trigger 触发后再快照的时机不可定义（发出执行可能已推进任意步数），接线它是制造假承诺。模板级 metadata 无消费点，删除。过期表述逐处改写为当前事实。网关文件改名以消除最高频的检索误导。

修改方案：

- 删除模板的 checkpoint 两字段与 metadata 字段；builder 的对应构造方法删除；自定义资源注册路径不再透传 metadata——输入侧的 metadata 字段保留仅用于检出非空值并以明确错误拒绝注册，指引并入 condition 的 metadata（避免静默丢弃语义，符合问题七的统一原则）。
- 删除后集中修复全部结构体字面量构造点与相关测试；模板 API 与前端类型中对这三个字段名的引用一并核查清理。
- 各处手写门控点清单的注释（handler trait 文档、outcome 文档等）改写为引用描述符表，不再各自枚举点名。
- `ExecutionScoped` 变体文档改写为现状事实：schedule 形态在注册期被拒绝（无绑定面），webhook 形态靠请求 body 的 execution_id 路由，删除 timer-binding 表引用。
- `CanonicalHookSpec` 的形态 extra 描述改写为字段规则现状（四形态字段即模型字段，无形态私留字段进入模型）。
- webhook 网关文件与模块改名为 webhooks：路由、`handle_webhook_fire` 处理函数名与线级形状不变，仅模块路径随文件走；OpenAPI 快照刷新（模块路径出现在注解的类型引用中）。

验收：全仓构造点编译通过且无残留字段引用；自定义定义带 metadata 的用例以明确错误被拒；OpenAPI 与前端 schema 再生后 webhook 端点形状不变。

### 问题七：严格性按入口分叉

现状：同一非法值在不同路径待遇不同。workflow 形态的 condition 是自由 JSON 值，`CanonicalHookSpec::from_workflow` 把非字符串静默窄化为无条件，防线只剩校验器一处；工具回调形态（其输入源头是模型输出，属于不可信输入）在 `HookDefinition` 转换时钳制负 priority、清空空 handler 名、放行未知点名只 warn，与定义配置的拒绝口径不一致且钳制藏在转换层；trigger 模板无 condition 只 warn、空 event_type（无表达式时）直接放行成死模板，与改进方案中"conditionless 拒绝保存"的既定方向不符。

决策：**按输入来源分工，而不是按入口分叉。** 结构性非法（字段类型不对、结构不完整）在边界一律拒绝；不可信来源（模型输出）的 hook 定义在进入系统前走一个显式命名的净化步骤，净化与转换解耦；转换层只做无语义的字段搬运，不修正、不丢弃。

修改方案：

- workflow 形态的 condition 字段类型由自由 JSON 值改为可选字符串，非法类型在反序列化层即被拒绝，"窄化为无条件"的路径连同其测试一并删除；`wf-config` 中对应的手工类型检查随之删除。
- 模板校验对 condition 的完整性收紧：启用态模板（缺省即启用）必须带可解析的事件类型；condition 缺失仅在显式停用态允许（停用记录仍可分类为 conditionless 展示）；condition 存在时 event_type 为空一律拒绝（与表达式无关）。停用态的占位模板保留（草稿另有 draft 存储面，正式面占位只允许停用态）。
- 工具回调形态的钳制逻辑从 `HookDefinition` 的转换实现中移出，改为独立的、名称即职责的净化函数，仅在该形态的输入边界调用；转换本身变为纯映射。净化行为（钳 priority、空 handler 丢弃、未知点名丢弃并记录）保持现状不变。

验收：非字符串 condition 的 workflow 定义在解析期被拒绝；启用模板缺 condition 或空 event_type 在保存期被拒绝（停用态放行）；模型输出形态的非法条目仍被净化且净化点可从调用栈定位。

### 问题八：门控点执行失败的 fail-open 不对称与无界阻塞

现状：fire 管线内，已解析 handler 的 panic、超时、执行取消一律聚合为 Continue 后放行；只有未注册 handler 在门控点 fail-closed。handler 未声明 `timeout_ms` 时管线不设任何上限，一个迟缓的 handler 可以无限期阻塞引擎步骤（仅靠执行取消解救）。插件桥内部的执行错误（后端失败、任务 panic、不合规的 replace 内容）同样一律转 Continue——一个合规拦截 handler 的后端故障等于放行被守卫的步骤。

决策：**门控点上"无法形成决策"与"决策为拒绝"同等对待，一律拒绝被守卫步骤。** 未注册已是此口径，超时、panic、插件执行错误属于同一类（守卫配置了但没能产出决策），统一为 fail-closed。非门控点维持观察语义不变（失败记入审计、引擎放行）。取消是执行整体将死，结果无意义，保持 Continue。

修改方案：

- registry 的 notify 结果组装按点分类决定失败 outcome：超时与 panic 在门控点转为带明确原因的 veto（原因中区分超时/panic 与 handler 名，结构化错误字段保留），非门控点维持 Continue。
- 插件桥的错误分支感知当前点分类：门控点把执行错误（后端失败、任务 panic、传输失败）转 veto（原因含插件名与错误种类），非门控点维持现行 Continue。replace 内容不合规属 handler 选错通道而非守卫故障，维持"无 replace"处理并记录，不转 veto。
- 管线引入框架默认超时：handler 声明优先，未声明时使用 registry 持有的默认上限。trait 契约变更——`None` 不再表示无上限而是使用管线默认，确需更长由 handler 显式声明。默认值由 limits 配置的 hooks 段给出（字段 `default_timeout_ms`，零值拒绝、缺省取常量默认 30000 毫秒），bootstrap 在 registry 创建后注入；无装配的 fallback registry 使用同一常量默认，保证任何路径都有界。同步更新 trait 文档中关于 None 语义的表述。
- 相应更新 registry 与插件桥的既有测试期望（门控点 panic/超时用例从放行改为 veto；非门控用例不变）。

验收：门控点上迟缓/panic 的已注册 handler 使被守卫步骤以明确原因被拒，审计事件同时保留结构化错误；非门控点行为零变化；全部 handler 路径存在有效超时；未声明超时的 handler 不再能无限阻塞。

### 问题九：竞争 scope 的误判与 fan-out 边界

现状：scope 分组不看 metadata 条件，两个靠同一 metadata 键异值互斥的订阅（典型如状态 completed 与 failed）被保守判为同 scope 竞争，加载期拒绝，运行时即使校验被绕过 arbiter 也只会丢弃。同 scope 内多个订阅者观察同一事件（例如审计落库+发送通知）无表达面：BestWin 是单胜语义，不是 fan-out。

决策：**只扩展可判定的一类不相交，fan-out 明确不引入。** 可证明不相交的判据限于：两条件在同一 metadata 键上取值均为纯字面量（不含数值比较与前缀约定标记、非表达式条件）且字面量集合不交（含 hook_type 单值与数组集合的情形），在该键上的 AND 求值使两条件不可能同时命中。这是不相交证明的最小可判定子集，完备性问题（其余一切不相交不予证明、继续保守合并）以注释明示。FanOut 语义不引入：状态变更类 action 的并发效果与引擎步骤的对换性无法由框架保证，引入即把竞态决策权交给配置者；只读观察的 fan-out 以一条聚合 action（脚本/通知类 action 自行分发）满足，校验错误文案补充该出口。

修改方案：

- scope 模块的"可能同时命中"判定在 hook 维度与执行前缀之外增加上述 metadata 字面量不相交判定；函数结构由三个重叠判定合成为单一谓词并加注释说明完备性边界。
- 加载期违例文案补充出口：合并为单模板、以聚合 action 分发、或拆分到可证明不相交的 scope。

验收：completed/failed 互斥订阅可同 scope 共存且各自精确命中；含约定式字符串值（数值比较/前缀）的键不参与不相交证明（保守合并且有测试锁定）；单值与数组的 hook_type 订阅集合不交拆 scope、集合相交仍竞争。

### 问题十：内置压缩多副本路径的定性

现状：压缩信号在生产装配中功能上走直连（适配器在观察者 veto 之后直接驱动管线，pipeline claim 拒绝重复投递），同时仍发布 routed 副本供总线路由与审计，listener 侧为保留动作预留的路由在直连存在时只会输掉 claim 竞争。两条路径的注释各表一面，读者无法从代码回答"功能路径是哪条、哪条是回退"。

决策：**不做结构重构，确立直连为唯一功能路径，routed 副本与总线路由定性为审计与无直连装配时的回退。** 适配器的按名注册（不参与 fire 的 priority 队列、观察者恒在其前）维持现状并在点描述符与模块注释中写明（见问题四的权限档与分类登记）。

修改方案：

- 注册点与 pipeline 挂接点注释统一表述三条路径的定性与 claim 屏障的唯一性；点描述符登记中为压缩信号标注观察者先行、适配器后置的事实。
- routed 副本的发布与总线路由保留（审计连续性与既有 routed 系列测试依赖），但文档删除任何"功能经总线路由"的暗示表述。

验收：新读者从注册点注释可直接回答功能路径与回退条件；routed 系列测试不变全绿。

## 三、明确不做

- ExecutionScoped 的 schedule 仍在注册期拒绝：补定义面绑定需要 schedule 所有权随执行启停的完整生命周期设计，不在本轮范围；按既定方向另行设计，本轮只修正引用了不存在机制的文档（问题六）。
- 不引入 FanOut 分发模式（理由见问题九）；只读观察的横向扩展走聚合 action。
- metadata 匹配的字符串约定（数值比较、前缀、数组任一命中）保持线级形状不变：牵连存储形状、前端表单与 fixtures，收益是类型洁癖而非行为正确性；字面值与约定冲突的逃逸问题记录为已知限制。
- hook 的未知点名前向缺省保留（问题四）：配置层已拒绝，缺省只服务程序内构造；不为此引入版本化词表。
- 不建全局 hook 注册表界面与分发端点：handler 是代码与插件贡献，name 解析在运行时发生；验证手段保留为定义内配置、观察执行与 debugger 探针。
- trigger 账本维持 best-effort：记录失败计数暴露、运行不因账本失败而中断；本轮不新增账本的失败行回放机制。
- 不新增"最近触发"模板详情区等展示面：归前端后续接线（权威文档已列为后续项）。

## 四、实施顺序与验证

实施顺序按依赖收敛（每步独立可验证，步间不留半截语义）：

1. 模型与词表：点描述符表与分类查表化、condition 类型收紧、模板校验收紧、死字段删除、过期注释改写。此步纯类型与校验层，不改变合法定义的运行时行为。
2. 管线语义：门控失败 fail-closed、框架默认超时与配置段、插件桥错误转 veto、审计缺口判定纯函数与两处校验收敛。
3. 接线：运行时限制进 `LimitsConfig` 并装配、listener 只增式订阅与 lag 汇总、scheduler 持久游标与存储面、插件权限会话档与 chat 门控权限生效、webhook 网关改名。
4. 镜像与探针：前端描述符镜像与文案改准、debugger 复用引擎匹配管线并删除伪造输出、scope 不相交扩展与文案出口。
5. 文档回写：`docs/trigger-hook-semantics.md` 的实施状态与现行缺口章节按本计划逐项销账或改写（避免修复前快照与现行问题混读）。

验证口径：

- 后端在编译服务器一次性完成：全仓 `cargo check` 与 `cargo clippy --all-targets --all-features`（`-j4`）、相关 crate 单元与集成测试（hook fire/registry、trigger listener 管线、scheduler、config 校验、存储游标、webhook 契约、debugger 探针）；OpenAPI 快照刷新后前端 schema 再生。
- 前端：词汇一致性测试、webhook 文案、相关单测与全量 check/lint/i18n。
- 每项验收以行为用例断言（构造性场景验证门控拒绝、动态订阅、持久游标重启行为、权限拒绝、scope 拆分），不以代码存在性断言代替。

## 五、验收总标准

- 配置里写下的每一项运行时限制都在生产装配路径生效；不存在"校验通过但从未接线"的配置字段（以全仓死代码检查复核：删除的字段无残留引用，保留的字段有消费点）。
- listener 启动后新增任意类型模板可在 resync 间隔内被匹配；lagged 丢弃可被日志汇总观测。
- schedule 游标跨重启不丢失，misfire 策略在停机跨重启场景行为与声明一致；无存储降级有启动告警。
- hook 点分类只有一个权威定义；插件权限表、前端词汇、debugger 输出与该定义一致；新增点名时遗漏登记会被测试拦截。
- 门控点上 handler 的超时、panic、插件执行错误一律以明确原因拒绝被守卫步骤；所有 handler 路径均有有效超时；非门控点行为与改造前相同。
- 校验严格性按来源统一：结构性非法在保存/解析边界被拒（含原条件收紧项），模型输出来源的净化点显式且唯一。
- 文案与代码行为一致：审计发布条件、webhook 响应语义、scope 违例出口指引在全部出现处口径统一。
