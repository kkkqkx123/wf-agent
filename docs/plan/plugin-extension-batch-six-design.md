# 插件扩展点第六批：剩余任务设计与实施

> 性质：设计方案 + 实施计划，逐任务给"缺口证据 → 契约 → 落点 → 验收"。
> 上游：`docs/plan/plugin-middleware-and-extension-wiring-design.md` 第七节（下称"总设计"）给出六项任务的意图；本文按代码事实校正后落地，凡与总设计写法不同者，一律在第五节列明原因。
> 基线：`1617b93` + 批次一至五（工作区未提交变更）。遵循 `AGENTS.md`：代码英文、文档中文、禁 `mod.rs`、严格 crate DAG、开发期不留兼容分支。

---

## 一、摘要

六项任务里，**两项按总设计原样落地，两项需要先修正前提，两项按代码事实改判**。

| 任务 | 总设计写法 | 代码事实 | 本批结论 |
|---|---|---|---|
| 悬空权限位 | `compaction` 由顾问落地后生效，`storage`/`native_codec` 删除 | `storage`、`native_codec` 全仓零消费（仅 `PluginPermission` 定义两处）；`compaction` **已在使用**：`plugin_bridge/hooks.rs::required_permission_for_hook` 把压缩信号点绑定到它，压缩引擎贡献注册也走同一权限 | 删除两个空壳位；`compaction` 保留并补一条"谁在用"的注释 |
| 会话轮次门控 | 新增 4 个钩子点进 `CHAT_HOOK_TYPES` | `CHAT_HOOK_TYPES` 不存在，`is_known_hook_point` 只认 agent + workflow 两类；chat 主路径零 `fire` 调用 | 新增 4 点词表 + 4 处 fire；静态钩子配置面不新增（见 3.2 决策） |
| 记忆后端 | 新增 `memory-provider` 贡献 + sqlite 默认 | 记忆是进程内 `DashMap`；`wf-tools` 无 sqlx 依赖；贡献链路要跨 SDK/三后端/桥接 | 立 `MemoryBackend` trait + 进程级安装端口 + 文件后端默认；插件贡献单列（见 4.3 决策） |
| 压缩顾问 | 新增 `compaction-advisor` 建议贡献 | 顾问通道已被 `CompactionEngine` 全量替换方案**明确下线**（`docs/plan/compaction-engine-replacement-design.md`），引擎侧现只有"整链替换"一种扩张方式 | 不新增顾问贡献（见 6 节），改为把"微调"约束写清并核对权限门控 |
| REST 工具 | 清单校验 + 安全默认 | `ToolType::Rest` 与执行器齐备；清单 `tools` 段只做 JSON 反序列化，不校验 config | 注册期校验 + `network` 权限 + 传输安全默认（https / 非私网 / 超时与重试上限） |
| 双轨会话互斥 | 会话元数据加形态标记，入口互斥 | 线性 chat 与对话树共用一个 `session_id`；树侧 `load_or_adopt` 会把线性历史静默采纳 | 形态标记落 `AgentRuntimeConfig.session_shape`，四个入口全部校验 |

---

## 二、顺序与不变量

1. **形态判定先于任何写入。** 线性入口与树入口都要在落第一条消息前判定形态，判定失败即返回，不留半条数据。
2. **钩子只做门控与观测，不做整形。** 正文改写在中间件的 `after-llm-invocation`（批次二已建端口），钩子侧只回答"能不能继续"。两者不抢同一位置。
3. **门控点必须进 `is_gate_hook`。** 否则 `Veto` 只进审计、不生效，形成"看起来能拦、实际拦不住"的假门。
4. **形态标记只增不改。** 一个 `session_id` 一旦落成 `linear` 或 `tree` 就不可翻转，翻转等于两套历史互相冒充。
5. **插件失败不阻塞宿主。** 记忆后端、REST 校验、钩子调用一律"失败回退 + 告警"。

---

## 三、会话轮次门控（对应总设计 7.2）

### 3.1 词表

`wf-types/src/hook.rs` 新增 `CHAT_HOOK_TYPES`，四点均进 `is_known_hook_point`：

| 点 | 时机 | 语义 | 效果类别 | 门控 |
|---|---|---|---|---|
| `BEFORE_CHAT_TURN` | 用户消息落库之前 | 可拒绝本轮（合规拦截、配额、会话级前置条件） | `Request`（必须同步处理器） | 是，`Veto` 直接拒绝本轮 |
| `AFTER_CHAT_TURN` | 答复落树之后 | 观测：正文长度、状态、耗时；供审计与遥测 | `Observable` | 否（观测点不接受否决） |
| `BEFORE_TITLE_GENERATION` | 标题生成之前 | 可抑制生成（改用本地标题策略/已有标题） | `Request` | 是，`Veto` 跳过生成 |
| `BEFORE_RECAP_GENERATION` | 纪要生成之前 | 同上 | `Request` | 是，`Veto` 跳过生成 |

`hook_checkpoint_timing` 为四点显式返回 `Manual` 并注明"会话链无检查点"，避免落到"未知即 Manual"的巧合语义。

### 3.2 钩子定义从哪里来（决策）

三种可选来源，取舍如下：

| 方案 | 代价 | 结论 |
|---|---|---|
| 会话记录加 `chat_hooks` 配置段 | 要改创建会话的请求体、`openapi` 与前端类型，为一个尚无调用方的配置面扩协议 | 不做 |
| 复用 `AgentRuntimeConfig.hooks`（`AgentHookType` 枚举） | 枚举是 agent 词表，塞会话点会让 `AGENT_HOOK_TYPES` 与配置校验互相污染 | 不做 |
| **只走动态处理器** | 插件 `hook-handler` 贡献注册到 `HookHandlerRegistry`，`fire` 按类型通知，无需静态定义 | **采用** |

因此 chat 四点以 `fire(registry, &[], point, ctx, event_bus)` 触发：静态定义为空，动态处理器（插件）照常被通知。这正是企业落地要的形态——策略写在插件里，宿主不留配置面。将来若要做会话级静态钩子（带条件表达式），前提是先有"会话策略"配置面，属独立立项。

### 3.3 落点

| 位置 | 改动 |
|---|---|
| `wf-api/src/conversation/turn.rs::submit_turn` | 校验形态与占用后、写消息之前 fire `BEFORE_CHAT_TURN`；`Veto` → `Conflict("turn rejected by hook: …")`，本轮不落任何消息 |
| `wf-api/src/conversation/turn.rs::converge_answer` | 答复落树后 fire `AFTER_CHAT_TURN`（数据含 turn/node/state/正文长度），不看否决 |
| `wf-execution-shared/src/title.rs::generate_title_text` | 生成前 fire `BEFORE_TITLE_GENERATION`；`Veto` → 返回 `None`（调用方保持既有"无标题"路径） |
| `wf-execution-shared/src/recap.rs::generate_recap_text` | 同上，`Veto` → 返回 `None` |

### 3.4 一并补齐：会话响应整形

批次二把会话侧响应整形记为"随会话批次一起做"，因为要重算内容哈希。本批补上：

- `wf-api/src/chat.rs`（线性流式）：`TurnAccumulator` 产出 `assistant` 后、`session.record_reply` 之前过 `after-llm-invocation`；
- `wf-api/src/conversation/turn.rs::generate_answer`：同上，在返回 `GeneratedAnswer` 之前；
- 窄工具轮（`generate_readonly_answer`）：对折叠后的答复正文同样过一遍。

哈希无需单独重算：树写入时按最终正文 `message_hash(&answer.message)` 计算 `MessageRef`，改写发生在写入之前即自动一致。这是本批把整形放在"落库前"而不是"落库后回写"的原因——落库后回写才需要 `superseded` 归档，落库前改写不需要。

---

## 四、记忆后端（对应总设计 7.3）

### 4.1 缺口

`memory_remember` / `memory_forget` / `memory_list` 读写 `MemoryStore.memory`（`DashMap<String, Value>`），进程重启即丢；会话笔记（`record_note` 等）是执行内作用域，本就随执行消失。两者语义不同，缺的是"长期记忆的持久化与可替换"。

### 4.2 契约

`wf-tools/src/predefined/memory/backend.rs`：

| 项 | 内容 |
|---|---|
| `MemoryBackend` trait | `load_all() -> Vec<(String, Value)>`、`put(key, value)`、`remove(key) -> bool`、`clear()`；`Send + Sync` |
| `InMemoryBackend` | 现有 `DashMap` 语义，作为无持久化环境的默认 |
| `FileMemoryBackend` | 单文件 JSON 快照；写入走"临时文件 + rename"保证原子；文件缺失视为空；解析失败告警并回退为空（不阻塞工具） |
| 进程级安装 | `install_memory_backend(Arc<dyn MemoryBackend>)` / `current_memory_backend()`，沿用 `set_process_compaction_limits`、`install_process_port` 的既有范式 |

失败姿态：后端 `load` / `put` 失败只 `warn`，工具照常返回成功或空列表——记忆是辅助能力，不得让工具调用失败。

### 4.3 为什么本批不做 `memory-provider` 贡献（决策）

| 事实 | 影响 |
|---|---|
| 新贡献类型要同时改 SDK trait、`ContributionType` 枚举、注册器、管理器表、native FFI、Lua handlers、Wasm 组件声明表、运行时桥接（`eval-judge` 这类"建议型"贡献即 8 个文件、18+ 处） | 与本批其余五项的行为改动混在一起，评审无法分辨"记忆语义变了"还是"接线变了" |
| 记忆读写在工具执行路径上同步发生，插件实现要跨 FFI 进入每次 `memory_list` | 需要先定"调用超时与降级"细则，否则一次插件卡顿会拖住工具调用 |
| 内置文件后端已满足"重启可召回" | 没有插件也能用，符合总设计"避免必须装插件才能持久化"的初衷 |

因此本批只落 trait + 端口 + 两个后端；插件贡献待 trait 稳定后单独立项，桩已留好（安装端口即注入点）。

---

## 五、REST 工具显式化（对应总设计 7.5）

机制已在：`ToolType::Rest`、`RestToolConfig`、`RestExecutor`（错误分类、重试、熔断、三类拦截器）。缺口是**受支持性**与**安全默认**。

### 5.1 注册期校验（新增）

`wf-plugin/src/manifest.rs::register_manifest_tools` 在反序列化出 `Tool` 之后、注册之前校验：

| 规则 | 理由 |
|---|---|
| `config` 为 `rest` 时 `base_url` 必填且可解析 | 缺 base_url 的 REST 工具在调用期才炸，属"加载期能发现却留到运行期"的错误 |
| scheme 必须 `https` | 明文传输凭据是配置事故，不是使用自由 |
| 主机不得为 `localhost` / 环回 / 私网 / 链路本地 / 云元数据地址（`169.254.169.254`） | SSRF 面收敛，属可枚举校验项 |
| `timeout` ≤ 600_000 ms、`max_retries` ≤ 5 | 与执行器默认值同量级，防止"一次工具调用跑一小时" |
| 清单未声明 `network` 权限 → 拒绝 | 网络由宿主发起，但发起权应显式授予；与"贡献工具需 `tool` 权限"同级 |

常量与判定集中在 `wf-plugin/src/manifest.rs` 的 `validate_rest_tool`，错误信息带插件 id 与字段名。

### 5.2 执行期兜底

注册期校验的是配置里的 `base_url`，而最终 URL 由调用参数决定（`build_full_url` 会把 `parameters.url` 拼进去），所以执行前再判一次：**最终 URL 必须与 `base_url` 同源**（协议 + 主机 + 端口一致），路径、查询串可自由变化。判定失败返回 `ToolError::ValidationFailed`，请求不发出。

选"同源"而不是"再跑一遍私网判定"的理由：私网判定允许 `http://127.0.0.1` 的本地工具与测试桩继续工作，而"同源"是一条更强的、可静态说清的规则——**一个 REST 工具只与它配置的那台主机通信**，参数最多选路径。

---

## 六、压缩顾问（对应总设计 7.4）：改判

总设计要求新增 `compaction-advisor` 建议贡献。代码事实是：`docs/plan/compaction-engine-replacement-design.md` 已把顾问通道**下线**，理由是"顾问的建议会被引擎校验夹取，插件无法真正决定压缩行为；与其维护一条只能微调的通道，不如让想改策略的插件实现完整引擎"。该结论与 `wf-execution-shared/src/compaction/` 的现状一致：引擎注册表只有 `CompactionEngine` 一种扩张方式，`builtin` 引擎的规划由自身配置驱动。

因此本批**不重新引入顾问**，理由不是"工作量"，而是：同一位置出现"引擎替换"与"建议微调"两套机制，会让插件作者无法判断该实现哪个，也让引擎的决策路径分叉。可接受的做法只有一个方向：

| 需求 | 落点 |
|---|---|
| 想整体换策略 | 实现 `CompactionEngine` 贡献（已有） |
| 想微调阈值/块大小 | 内置引擎的配置项（已有） |
| 想按租户/预算动态决定 | 中间件的 `before-llm-invocation` 无法覆盖（压缩发生在装配之前），属真实缺口，但应由"压缩策略选择器"承担，不是顾问 |

真实缺口的处理方式记入观察项，不在本批造机制。

---

## 七、双轨会话互斥（对应总设计 7.6）

### 7.1 形态标记

`wf-types/src/conversation/tree.rs` 新增：

```text
enum SessionShape { Linear, Tree }
```

落点 `AgentRuntimeConfig.session_shape: Option<SessionShape>`（会话记录即 `agent_execution` 记录，两种入口都已写它）。`None` 表示"尚未定型"，仅在首次成功写入时定形。

### 7.2 入口矩阵

| 入口 | 读到 `Linear` | 读到 `Tree` | 读到 `None` |
|---|---|---|---|
| 线性 `chat::stream` | 通过 | 拒绝：`Conflict("session … belongs to a conversation tree; use the tree endpoints")` | 定形 `Linear` 后通过 |
| 树 `submit_turn` / `step` / `surgery` / `create_session` | 拒绝：`Conflict("session … is a linear chat session; migrate it or start a new tree session")` | 通过 | 定形 `Tree` 后通过（`create_session` 直接写 `Tree`） |

树侧 `load_or_adopt` 的采纳逻辑保留，但**只对 `None` 生效**：一旦会话被线性入口定形为 `Linear`，树入口不再静默采纳其历史，而是返回带迁移提示的冲突——这正是总设计要的"给出迁移提示而不是静默采纳"。

### 7.3 迁移路径

不在本批做自动迁移。错误信息给出两条可操作路径：新建树会话（`POST /chat/sessions`）后重放历史，或继续用线性入口。自动迁移需要"历史重放 + 消息 id 重映射 + 时间戳保持顺序"，属独立立项。

---

## 八、悬空权限位（对应总设计 7.1）

| 权限位 | 现状 | 处置 |
|---|---|---|
| `compaction` | 已使用：`plugin_bridge/hooks.rs::required_permission_for_hook` 把 `CONTEXT_COMPRESSION_REQUESTED` 绑定到它 | 保留，补注释说明"这是压缩通道唯一的门控位" |
| `storage` | 全仓零消费 | 删除 |
| `native_codec` | 全仓零消费（`LlmCodec` 已覆盖编解码贡献） | 删除 |

删除后清单里出现这两个名字即反序列化失败，错误信息由 serde 给出未知变体，符合"开发期不留兼容"。

---

## 九、验证矩阵

| 维度 | 用例 |
|---|---|
| 词表 | 四个 chat 点 `is_known_hook_point` 为真；`is_gate_hook` 覆盖三个门控点、不覆盖观测点；`hook_checkpoint_timing` 四点均为 `Manual` |
| 门控 | `BEFORE_CHAT_TURN` 返回 `Veto` → 本轮不落用户消息、返回冲突；`BEFORE_TITLE_GENERATION` 返回 `Veto` → 不产生标题 |
| 观测 | `AFTER_CHAT_TURN` 被通知且数据含 turn/node 标识；观测点的 `Veto` 不改变结果 |
| 响应整形 | 插件改写 `after-llm-invocation` 正文 → 落库正文为改写值，且树不因此变脏（哈希按改写后正文计算） |
| 记忆 | `put` 后重建后端实例仍可 `load_all` 到同一条；文件损坏时回退为空且不报错 |
| REST | 缺 `base_url`、`http://`、私网主机、`timeout` 超限、缺 `network` 权限五条各自拒绝并给出字段名 |
| 双轨 | 线性会话走树入口被拒；树会话走线性入口被拒；错误信息含可操作提示；未定型会话首次写入后定形且不可翻转 |
| 权限 | `storage` / `native_codec` 出现在清单中加载失败 |
| 回归 | 全部插件位为空时，chat / 树 / agent / 工作流四形态行为与改前一致 |

---

## 十、需要同步修订的文档

| 文档 | 改动 |
|---|---|
| `docs/spec/plugin-forms.md` | 权限表删 `storage` / `native_codec`；钩子点清单补 chat 四点；REST 工具列为受支持形态并写入安全默认 |
| `docs/infra/plugin/hook-handlers.md` | 补"会话轮次门控"一节：四点语义、门控与否决生效范围 |
| `docs/engine/execution-modes.md` | 四形态索引补 chat 四点与双轨互斥规则 |
| `docs/analysis/context-compression-plugin-extension.md` | 改为现状说明：顾问不提供，扩张方式只有引擎替换与内置配置 |
| `docs/plan/plugin-middleware-staged-implementation.md` | 十节补"批次六已落地"与差异表 |

---

## 十一、实施记录

### 11.1 落地清单

| 任务 | 状态 | 关键落点 |
|---|---|---|
| 悬空权限位 | 完成 | `wf-plugin-sdk/src/manifest.rs` 删 `Storage` / `NativeCodec` 两个变体与字符串映射；`Compaction` 保留并改写注释，说明它是压缩通道唯一门控位 |
| 会话轮次门控 | 完成 | `wf-types/src/hook.rs` 新增 `CHAT_HOOK_TYPES` 四点、四个常量，并入 `is_known_hook_point`、`hook_effect`、`is_gate_hook`、`hook_checkpoint_timing`；`wf-api/src/infra/chat_hooks.rs` 统一发射；`conversation/turn.rs` 回合开始门控与回合结束观测；`title.rs` / `recap.rs` 生成前门控 |
| 会话响应整形 | 完成 | `conversation/turn.rs::shape_answer` 与 `chat.rs::drive_turn` 在落库前过 `after-llm-invocation`，哈希按改写后正文计算 |
| 记忆后端 | 完成（插件贡献延后） | `wf-tools/src/predefined/memory/backend.rs`：`MemoryBackend` trait、`InMemoryBackend`、`FileMemoryBackend`、进程级安装端口、`WF_MEMORY_FILE` 约定；三个 `memory_*` 工具改走该端口 |
| REST 工具显式化 | 完成 | `wf-plugin/src/manifest.rs::validate_manifest_tool`（`network` 权限、`base_url` 必填、https、非私网、超时与重试上限）；`wf-types/src/tool/runtime_config.rs` 的 `rest_base_url_problem` / `is_local_or_private_host`；`wf-tools/src/executor/rest.rs::same_origin` 执行期兜底 |
| 压缩顾问 | 改判（不新增通道） | 见第六节；`docs/analysis/context-compression-plugin-extension.md` 改为现状说明 |
| 双轨会话互斥 | 完成 | `wf-types/src/conversation/tree.rs::SessionShape`；`AgentRuntimeConfig.session_shape`；`wf-api/src/conversation/store.rs` 的 `session_shape` / `pin_session_shape` / `require_tree_shape` / `require_linear_shape`，`load_or_adopt` 拒绝对已定形线性的会话采纳；`create_session` 写 `Tree`，线性入口在 `finish_turn` 携带上下文并写 `Linear` |

### 11.2 与本文前几节的差异

| 项 | 前文写法 | 实际做法与原因 |
|---|---|---|
| 记忆后端默认实现 | sqlite | 文件 JSON 快照。`wf-tools` 无 sqlx 依赖，为一个键值映射给工具层引入数据库依赖不划算；trait 已定，换实现只替换 `FileMemoryBackend` |
| `memory-provider` 贡献 | 本批落地 | 延后。见 4.3：贡献链路要跨 SDK/三后端/桥接，与行为改动混在一起无法评审；安装端口已是插件注入点 |
| 标题/纪要门控位置 | 设计未指定 | 放在 `wf-api/src/title.rs`、`recap.rs` 的漏斗处而不是 `wf-execution-shared` 的 `generate_*`：那里才有 `ApiContext` 与钩子注册表，且这两个漏斗本来就是唯一入口 |
| 会话形态校验位置 | 四个入口各自校验 | 收敛为 `store.rs` 三个函数（读、定形、拒绝对向入口），入口只调用，不各写判断 |

### 11.3 验证

| 项 | 结果 |
|---|---|
| `cargo check --workspace --all-targets` | 0 error（仅修复一处未使用导入） |
| `cargo test -p wf-types -p wf-plugin -p wf-tools -p wf-agent -p wf-workflow -p wf-execution-shared --lib` | 1714 passed, 0 failed |
| `cargo test -p wf-api -p wf-runtime -p wf-types -p wf-tools --lib` | 1386 passed；另有 1 例 `wf-tools::failure_protection::test_cooldown_expires` 在并发跑全量时偶发失败（10ms 冷却 + 20ms 睡眠的时间敏感用例，单独运行通过，与本批改动无关） |
| 新增用例 | 词表（四点已知、三点门控、四点无检查点）；REST 配置（缺权限/缺 config/明文/私网/超时/重试/通过/非 REST 不校验）与执行期同源拒绝；记忆（文件后端重开可读、损坏快照回退空、工具经端口跨注册表重建仍可召回）；会话（树入口拒绝线性会话且不建树、线性入口拒绝树会话、回合门控否决后不落任何消息） |
