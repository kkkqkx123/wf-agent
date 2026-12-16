# 会话级模型与思考强度设置

## 背景

当前项目在会话过程中切换模型的方式是：客户端（仅 full TUI 有入口）把下一个 profile 的 id 存在内存字段中，每轮请求逐轮携带；思考强度（thinking level）没有任何运行期入口，只能预先写死在 profile 的 generation 配置里，改强度需要克隆 profile。与此同时，LLM 协议层已经具备完整的思考配置模型、分级合并顺序和各 provider 的编码发射，会话层只是没有把这条通路接通。

本方案在不改动协议层编码逻辑的前提下，补齐会话层：统一 profile 身份语义、打通逐轮 generation 覆盖、把会话设置持久化、按模型能力钳制思考等级，并让 mini 与 headless 与 TUI 共用同一套设置面。

## 设计要点

### 身份语义统一

- agent loop 请求中的 model 字段实际承载的是 profile id，服务端、recap/title、tree 会话、web 前端都已按 profile id 使用；只有 TUI 提交路径把 profile id 转成了模型名再发送，这与服务端注册表查找冲突（id 与模型名不一致时下一轮直接失败）。
- 改为端到端统一为 profile id：TUI 内存字段本就存 id，提交时直接发送 id，不再做 id 到模型名的转换。客户端内部字段与参数名改为 profile_id 语义，wire 字段名保留 model（生成客户端与快照的稳定面），并在服务端注释中写明该字段承载 profile id。

### 逐轮 generation 覆盖

- 覆盖的粒度是整个 generation 参数对象，而非只加思考字段：温度等采样参数与思考强度走同一条合并通路，UI 只暴露思考等级，但数据面不预先收窄。
- 打通路径：客户端 TurnParams → agent loop 请求体 → 服务端解析为类型化 generation → AgentLoopConfig 字段 → loop 实体在入口冻结 → 请求组装单点注入 LlmRequest。合并顺序已有现成实现（请求级覆盖 profile 级），编解码层不需要新逻辑。
- 服务端在参数组装边界把 wire 的 JSON 值解析为类型化对象，解析失败是硬错误；不做静默降级。最终的 provider 组合校验仍由既有编解码校验在调用前完成。
- tree 与线性 chat 路径同步打通：TurnRequest 与 ChatTurnParams 增加 generation，请求构造点注入模板。tree 会话把当前 effective 的 profile 与 generation 作为会话设置存入树文档，请求指纹按 effective 参数生成（profile 级参数与逐轮覆盖合并后编码），快照同时暴露当前会话设置，step 重演使用会话存储的设置生成，保证漂移检测两端同源。
- agent 路径的每轮调用记录补上思考等级审计字段，与既有 profile_id 并列。

### 会话设置与持久化

- 会话设置 = 当前 profile id + 可选思考等级覆盖。TUI 持久化路径复用已有 tab 快照：SavedTab 增加 generation 字段，保存时从每个 tab 的 controller 现场读取设置（解决此前 SessionTab.model 无人同步、实际从未写回的问题），恢复时写回 controller 并同步 footer 显示。
- 服务端 AgentLoopConfig 本身随 checkpoint 持久化（effective config 快照），resume 时逐轮覆盖随配置一并恢复，无需额外通道。
- tree 路径的写入规则：请求显式携带 profile 或 generation 时更新树的会话设置（此前只有写入一次，后续切换不更新快照）；未携带时沿用会话设置；generation 指纹、step 重演、快照展示都读同一份设置。
- 排队提示在入队时快照当时的会话设置，drain 时使用快照（此前按 drain 时刻的设置执行，与用户入队预期不符）。steer/append 到运行中 loop 的输入不换模型（loop 实体模型入口冻结，属于既定语义），但 panel 切换与思考设置成功后明确提示“下一轮生效”。

### 思考等级能力模型

- 支持等级由 profile 推导：规范等级序列剔除 profile 的 value_map 中显式置 null 的等级；Gemini 的 xhigh 与 max 在编解码层本就拒绝（无对应枚举成员），除非 value_map 给出非空覆盖值，否则不列为支持。
- 显式设置不被支持的等级时拒绝并提示可选列表（不静默改值）；切换模型后若已有覆盖不被新模型支持，按规范序列就近钳制（向上找首个支持等级，无则向下），并在提示中写明钳制结果。
- bare 的思考命令循环切换到下一支持等级；show 子命令展示当前与支持列表；clear 子命令清除覆盖回落到 profile 自带等级。等级名接受 off 作为 none 的别名。
- 模型面板行内展示 profile 自带的思考等级；footer 状态行新增 thinking 显示项，与既有 model 显示并列（footer 的 model 字段继续承载 profile id，供 recap/title 的 fallback 使用，语义从此一致）。
- 模型元数据中恒为空的 thinking_levels 字段删除：能力不再以一份无人填充的静态列表存在，而是每次设置时按当前 profile 现场推导。

### 前端一致性

- mini 新增模型与思考命令，与 TUI 共用同一套推导与钳制辅助函数，放在 cli-shared 的 turn 模块；设置模型时先拉取 profile 列表做存在性校验与钳制，失败不改变当前模型。
- headless 新增 thinking 启动参数，解析为等级覆盖进入 TurnParams；与 workflow 组合时硬错误（workflow 路径不消费该字段）。
- TUI 新增思考等级命令（注册进命令表，含 effort 别名），与模型命令同属会话命令组。
- web 前端本轮不新增强度 UI：服务端已接受逐轮 generation，web 的发送路径可后续接入同一字段。

## 实施任务（按序）

1. 身份统一：删除 TUI 提交路径的 id→模型名转换，参数与字段改名 profile_id 语义，相关测试断言同步（选中的 profile id 直接进入请求体）。
2. generation 通路：AgentLoopConfig、实体、请求组装、agent loop 请求体（含 OpenAPI 快照刷新与生成客户端重建）、linear chat 与 tree 的参数结构逐级打通；指纹与调用记录纳入 effective 等级。
3. 会话设置持久化与时机：tab 快照读写设置、tree 会话设置写入规则、排队快照、footer 思考显示、切换提示文案。
4. 能力与钳制：推导/钳制辅助函数与测试、TUI 思考命令、模型切换时钳制、面板行内等级展示、删除死的 thinking_levels 字段。
5. 前端补齐：mini 模型/思考命令、headless 启动参数。
6. 收尾验证：格式化、全量 clippy、相关单元测试与 OpenAPI 快照一致性测试集中执行；逐项修复编译暴露的构造点遗漏（AgentLoopConfig、TurnParams、ChatTurnParams、ConversationTree、SavedTab、FooterState 等结构的新增字段需补齐全部字面构造点）。

## 非目标

- 不实现运行中 loop 的模型热切换：effective 设置在 loop 入口冻结，切换只影响下一轮新请求。
- 不做 per-model 全局默认设置面（按模型记住偏好的设置页）：本轮只做会话级覆盖；profile 自带等级即其默认。
- 不改动编解码层的 provider 发射与校验逻辑。
- 不保留旧 wire 语义的兼容层：开发阶段直接统一。
