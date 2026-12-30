# 前端 Trigger 与 Hook 编辑面语义修复

范围：`apps/web-app` 的 trigger / hook 词汇、定义编辑器、本地校验与事件审计展示。
基线：`docs/trigger-hook-semantics.md`（术语权威）、`docs/plan/frontend-trigger-hook-semantics.md`（上一阶段结构化表单已落地）。本计划只修编辑面与语义面的错位，不改后端模型与匹配管线。

## 一、问题清单

上一阶段已完成词汇镜像、trigger 结构化表单、hooks 定义内编辑、账本卡与事件审计。但对照后端约束复核后仍有以下错位：

1. 保留动作可选：`execute_context_compression` 是代码构建的 builtin 压缩模板的保留动作，用户配置被后端校验拒绝；前端 `TRIGGER_ACTION_TYPES` 把解码用的全集与编辑器可选集混为一谈，表单下拉直接提供该动作，选它必然保存失败。
2. 多 hook 订阅被压扁：后端允许 `condition.metadata.hook_type` 为字符串或字符串数组（数组任一元素命中即匹配），前端条件视图只建模单值，多元素数组解析为空，用户在条件区改任何字段都会静默删除整个 hook_type 订阅。
3. hook 条目按下标合并：写回时用条目位置承接未知键（event_payload、checkpoint_description），删除条目或解析丢弃畸形条目后下标错位，未知键会嫁接错误的 payload 或丢失。
4. producer target 重建丢键：编辑 producer 时 target 对象整体重建，`target.input` 等 JSON 页签字段被丢弃。
5. 本地校验镜像缺口：producer 目标与 action 的冷启动配对、保留动作、webhook input_mapping 与 metadata_exists 的空/重复键、agent 侧跨族 hook 点、hook payload 模板结构、启用模板无 action 等只靠稳定词汇即可判定的后端规则，前端本地检查没有镜像，用户要往返服务端才知道。
6. hook 效果语义不在编辑面：gate 点与非 gate 点的 veto 效力区别、mutated/request 点无 handler 时只能异步观察，这两类信息前端词汇已镜像但表单不呈现；关闭点无 handler 的提示文案与后端“跳过发布”的实际行为不符。
7. 已解析未展示：hook 审计摘要的 duration_ms、event_category 已解析但事件页展开区不显示。

## 二、修改方案

- **词汇分层**：trigger 词汇模块在全集之外提供用户可选子集（全集减保留压缩动作），保留动作单独导出供解码与校验引用；表单下拉改用可选子集，当前值不在可选集内时仍保留显示原值，防止导入的存量定义被静默改写。hook 词汇模块补效果分类镜像（observable/request/mutated 与是否需要同步 handler），与后端 `hook_effect` 同规则。
- **多 hook 订阅**：条件视图改为 hook 类型集合；解析兼容字符串与数组两种线级形状；写回时单元素写普通字符串（保持现有存储形状），多元素写数组，空集删除该键；表单在 `HOOK_TRIGGERED` 时以勾选组呈现全部 trigger-open 点，集合中已有的非开放点也保留为勾选项，避免编辑即丢失。
- **条目身份**：hook 条目视图携带其在存储数组中的原始下标（新增条目为无来源标记），写回按身份承接未知键而非按当前位置；删除中间条目不再串键，畸形条目丢弃后其余条目的不编辑字段保持归属。
- **target 保键**：producer 写回时 target 与既有 target 记录合并后再覆盖 kind 与标识字段，`input` 等未编辑字段原样保留。
- **本地校验镜像**（仍只镜像不需要注册表状态的规则，竞争 scope、cron 语法、表达式语法、引用闭包继续归服务端 gate）：保留动作拒绝；producer 目标与 action 冷启动配对（Create 目标须配创建类 action，execution-scoped 目标不得配创建类 action，action 缺失时不报此项）；`enabled` 显式为真而无 action 时拒绝；webhook input_mapping 空键与重复键；metadata_exists 空键与重复键；execution_prefix 声明为空；agent 定义中已知但非 agent 族的 hook 点拒绝（workflow 侧后端按全局已知判定，保持镜像不加严）；hook event_payload 的模板结构检查（未闭合、空表达式、孤立闭合符；路径语法仍归服务端）。
- **表单语义提示**：hook 表单在 gate 点显示“同步 veto 可拦截被守卫步骤”的说明，无 handler 且效果分类为 request/mutated 时显示缺少同步 handler 的提示（与 trigger-closed 提示互斥，关闭点优先），关闭点文案改准为“无处理器时该点没有消费者”。
- **审计展示**：事件页展开区在 hook 审计行存在时显示耗时与效果分类，使已解析字段有展示面。
- **国际化**：新增 gates 与 handler 提示文案进 messages 分片（en/zh 对齐），重新生成合并文件与 paraglide 输出。

## 三、明确不修

- 未知 `event_type` 的本地拒绝：需要整份后端事件类型词表镜像，漂移成本高于收益，服务端 gate 继续权威。
- 竞争 scope 字段（dispatch_mode、priority、max_triggers、模板级 enabled）的结构化表单：继续归 JSON 页签，本地不做 scope 检查，服务端校验权威。
- producer target 标识与 action 标识不一致：后端存储形状本就双份且不要求相等，运行时以 action 为准，前端不虚构本地拒绝规则。
- 节点级 hooks 的结构化编辑、message node 动作编辑面：前端没有对应编辑面，保留词汇镜像供将来解码，继续以 JSON 页签为准。
- condition 表达式语法与 hook 条件表达式语法：归服务端校验，前端不复制表达式求值器。

## 四、验收

- 表单动作下拉不再提供保留压缩动作；存量含保留动作的定义打开时保留原值显示，本地校验拒绝保存并给出明示。
- 含多元素 hook_type 数组的订阅在表单中完整呈现，编辑其他条件字段不丢失订阅；单元素仍写回普通字符串。
- 删除中间 hook 条目后，其余条目的 event_payload、checkpoint_description 保持归属不变；畸形条目后的条目写回不串键。
- 编辑 producer 的 cron、鉴权等字段后，target.input 保持不变。
- 本地校验新增规则均有单测；词汇层新增可选子集与效果分类有单测；既有单测相应更新（条目视图下标、条件视图集合）。
- `npm run test` 相关文件、`npm run check`、`lint:i18n`、`lint:ui` 通过；不触碰后端代码，不跑 Rust 编译。
