# CUA 集成：问题清单与修改方案

> 配套文档：`docs/plan/cua-computer-use-integration-design.md`（下称"设计"）。  
> 本文是**执行清单**，不是评估报告：每条问题都给到「证据 → 根因 → 改法 → 验收断言」，可以按批次直接开 PR。  
> 事实基准：`cua-driver` **0.74.2**（`trycua/cua` 源码树，本机编译并跑通，见 §9）、`wf-agent` 提交 `38269e5`。  
> 证据分两类，文中逐条标注：**【实测】** = 在 0.74.2 二进制上跑出来的输出；**【代码】** = 仓库内代码位置。两者冲突时以实测为准（现有测试正是一处冲突，见 CUA-003）。

---

## 0. 一句话结论

集成方向、分层、失败关闭的默认值都对；问题集中在两处"照着错误前提实现"（输入锁与图片能力），以及一处"用反事实桩数据自证"。**必须先修的四条里，有两条会让系统在完全正常的日志下把模型变成瞎子**——这是唯一的阻断级问题。

修完之后，本项目能拿到的额外收益不是"能用"，而是"可解释"：桌面动作的风险分级、失败是否可重试、截图到底有没有进模型，三件事都能被断言而不是被相信。

---

## 0.1 实施进度

分两轮落地，**19 条问题 + 3 条 codec 全部完成**（CUA-013 的预设本体按独立设计另排期，见 `tool-preset-design.md`）。

### 第一轮：codec + P0

| 条目 | 状态 | 落点 | 验证 |
| --- | --- | --- | --- |
| CUA-001 截图在 `openai_chat` 静默消失 | **已完成** | `llm-suite-types/src/message.rs`、`llm-suite-codec/src/codecs/openai_chat{,/messages}.rs` | `cargo test -p llm-suite-codec --test tool_result_media` 4/4 绿（`#[ignore]` 已删） |
| CUA-002 `destructiveHint → System` | **已完成** | `predefined/computer/catalog.rs::annotation_risk` | `cargo test -p wf-tools --test computer_policy_snapshot` |
| CUA-003 反事实桩数据 | **已完成** | `tests/computer_contract.rs` 桩注解改为 0.74.2 真实值；新增 `tests/fixtures/cua-driver-0.74.2-tools.json` + `tests/computer_policy_snapshot.rs` | 同上，10/10 → 11/11 绿 |
| CUA-004 `startup_timeout_ms` 死配置 | **已完成** | `bootstrap/computer.rs` | `cargo test -p wf-runtime --lib` 198/198，含"静默端点按预算失败"用例 |
| Codec-1 / 2 / 3 | **已完成** | 图片旁挂 + `ERROR: ` 失败前缀 + 三类媒体占位 | 同 CUA-001 的 4 条测试 |

### 第二轮：P1 + P2（用户 pull 后接续）

| 条目 | 状态 | 落点 |
| --- | --- | --- |
| CUA-005 风险档 | **已完成**：未分级写入工具 `System → Execute`（仍 Discovery-only + 人审 + 持锁） | `catalog.rs::unlisted` |
| CUA-006 失败码 | **已完成**：`input_busy→Timeout`、`window_target_not_found`/`element_disabled→NotFound`、`invalid_arguments→ParamInvalid`；删不可达的 `policy_denied` 分支 | `effect.rs::failure_code_for_driver_code` |
| CUA-007 重放语义 | **已完成**：`ComputerToolPolicy` 增 `replay`，`retry_safe` 与 risk 解耦 | `catalog.rs`、`computer.rs::register_computer_tools` |
| CUA-008 partial | **已完成**：`effect=partial → PartialFailure`，先于 error code 判断 | `computer.rs::failure_code_for_outcome` |
| CUA-009 policy_file | **已完成**：desktop 校验存在性/可读，container 只校验非空白 | `config.rs::validate` |
| CUA-010 遥测 | **已完成**：`ComputerConfig.telemetry=false` 默认，恒注入 `DO_NOT_TRACK=1` | `config.rs::driver_env`、`wf-config`、`infrastructure.md` |
| CUA-011 就绪状态 | **已完成**：`ComputerReadiness` 共享状态，bootstrap 写入，`/health` 暴露 `computer` 字段 | `wf-integration/computer/readiness.rs`、`ApiContext`、`health.rs` |
| CUA-012 auto 语义 | **已完成**（改设计）：auto = 放行截图、由 codec 承载决定；装配期不再声称有能力链路 | 设计文档 §1/§4.1/§6 |
| CUA-014 授权颗粒度 | **已完成（配置面）**：`grant_scope`（per_call 默认/per_target/per_execution），宽档在工具元数据留 `approval_scope`；审批层接线为后续 | `ComputerConfig`、`computer_tool`、`wf-config`、`infrastructure.md` |
| CUA-015 next_call/hint | **已完成**：`DriverOutcome` 读 `hint`/`next_call`，marker 追加 `next=`/`hint=`（200 字截断） | `effect.rs::marker` |
| CUA-016 模板/示例 | **已完成**：`[computer]` 注释块 + `config-examples/infrastructure/computer.toml` | `deploy/templates`、`config-examples` |
| CUA-017 headers 脱敏 | **已完成**：手写 `Debug`，敏感 header 输出 `<redacted>`；`Serialize` 保留 | `wf-types/tool/mcp_connection.rs` |
| CUA-018 会话并发/命名 | **已完成**：per-session async mutex；`allow_tools → reveal_tools`（旧名兼容一个版本） | `computer.rs::ensure_session`、`wf-config` |
| CUA-019 设计文档 | **已完成**：6 处事实修正（输入锁/图片能力/verify_state/CLI 开关/Direct 数/warn） | `cua-computer-use-integration-design.md` |

**验证**：`cargo check --workspace --all-targets` 通过；核心 crate 测试全绿（wf-tools 550+、wf-integration 127、wf-config 420、wf-types 178、wf-runtime 198、wf-server 369+1、两端集成测试 4+11）。`/health` 新增 `computer` 字段导致 OpenAPI 快照刷新，同时带入了仓库既有的 openapi 漂移（license / Anchor 字段），已随快照一并提交。

**实测分布变化**（同一份 66 工具快照）：

| 指标 | 修复前 | 第一轮后 | 第二轮后 |
| --- | --- | --- | --- |
| 风险 System / Execute / ReadOnly | 43 / 11 / 12 | 34 / 18 / 14 | **10 / 42 / 14** |
| 持输入锁 | 13 | 43 | 43 |
| 人审 | 57 | 57 | 57 |

`Execute` 档从 11 涨到 42，是因为 CUA-005 把未分级工具从 `System` 降到 `Execute`；`System` 只剩 10（静态表显式列为快照类与不可逆 Hidden 工具），风险分级重新有了区分度。

**实现时定下的四个口径**（后续 review 请按这四条对齐）：

1. **图片旁挂只对"有地址的图"生效**。Chat 的图片 part 只认 URL，`file_id` 形式的引用无法上抬，此时退回占位句——模型仍然知道有图。
2. **占位句是自然语言，不是标签**。`[image]` 会被模型当成观察内容本身；一句话才能让它改走 `get_window_state` 的元素树。
3. **`tool_result_images` 默认 `followup_user`**，`text_only` 是给明确不支持视觉的端点留的逃生门。字段落在 `ProviderCompat`，走 serde 自动进配置，无需改 `wf-config`。
4. **会话四件套豁免注解合并**。`end_session` 的 `destructiveHint` 说的是"销毁 UI 状态"，不是数据丢失；抬到 `Execute` 只会造出"有风险但无闸门"的怪组合。

---

## 1. 分级口径

| 级别        | 定义                          | 处理要求              |
| --------- | --------------------------- | ----------------- |
| **P0 阻断** | 会产出"看起来成功但语义错误"的结果，或让安全边界失效 | 合并前必须修，且必须带能失败的测试 |
| **P1 重要** | 与设计不符、引入不稳定行为或不可运维状态        | 本迭代内修，可分批         |
| **P2 改进** | 成本、体验、文档一致性                 | 排期修，不阻断           |

---

## 2. 事实基线（先看这组数字，后面所有判断都建立在它上面）

> 本节是**修复前**的基线，保留原样以便对照；修复后的同类数字见 §0.1。

【实测】启动 `cua-driver mcp`（0.74.2，Xvfb 1280x800）做完整 MCP 握手后 `tools/list`，按 `catalog.rs` 现有规则回放分类：

| 指标                                | 实测值                            | 与设计/实现的差距                                                                                      |
| --------------------------------- | ------------------------------ | ---------------------------------------------------------------------------------------------- |
| 工具总数                              | **66**                         | 设计按可移植契约 28 个估算，实际运行面是 66                                                                      |
| 静态表之外（走兜底分支）                      | **24**                         | 兜底 = `System + Discoverable + 人审 + 不持锁`                                                        |
| 最终风险 System / Execute / ReadOnly  | **43 / 11 / 12**               | 设计的 `Execute` 档几乎被注释合并吞掉                                                                       |
| 曝光 Direct / Discoverable / Hidden | **27 / 31 / 8**                | 设计的"25 个 Direct"实际是 27，且 schema 更大                                                             |
| Direct 档位 schema 成本               | **66,590 字符 ≈ 19k tokens / 轮** | 原估算 7.5k，偏低 2.5 倍；全量 66 个 ≈ 43k                                                                |
| Direct 且需人审                       | **18**                         | 20 步任务 ≈ 40 次弹窗                                                                                |
| 持输入锁的工具                           | **13**                         | 兜底分支的 24 个工具里绝大多数是真实输入工具（`double_click`/`right_click`/`mouse_*`/`browser_*`/`set_value`），全部不持锁 |

【实测】真实注解（与设计假设相反）：

```
click      readOnly=false destructive=true  idempotent=false openWorld=true
type_text  readOnly=false destructive=true  idempotent=false openWorld=true
end_session readOnly=false destructive=true idempotent=true  openWorld=false
get_window_state readOnly=true destructive=false idempotent=false
```

【实测】`tools/list` 的顶层字段含 `risk` 与 `capabilities`（每工具一个数组，如 `input.pointer.click`），但 `rmcp 3.5.1` 的 `Tool` 结构体没有 `#[serde(flatten)]` 扩展位（`src/model/tool.rs:17`），这两个字段在 typed 化时被**静默丢弃**，所以适配器只能看到 annotations。这条决定了 CUA-005 的可行解。

---

## 3. 问题总表

| ID      | 级别 | 问题                                                          | 关键证据                                                                                          | 影响                                                        | 批次 |
|---------|------|---------------------------------------------------------------|---------------------------------------------------------------------------------------------------|-------------------------------------------------------------|------|
| CUA-001 | P0   | 工具结果里的截图在 `openai_chat` 链路上静默消失               | 【实测】四 codec 对照测试 + `openai_chat/messages.rs:195`                                         | OpenAI 兼容端点（多数国产模型/vLLM）上 agent 全程闭眼       | 1    |
| CUA-002 | P0   | `destructiveHint=true → System` 让设计的 `Execute` 表整段失效 | 【实测】11 个输入工具全部被判 System                                                              | 风险分级失去区分度，`SecurityPreset` 分档失效               | 1    |
| CUA-003 | P0   | 契约测试用反事实桩数据自证                                    | 【代码】`tests/computer_contract.rs` 桩里 `click` 为 `destructiveHint:false, idempotentHint:true` | 上述两条永远不会被测试拦住                                  | 1    |
| CUA-004 | P0   | `startup_timeout_ms` 是死配置                                 | 【代码】`bootstrap/computer.rs:73` 无超时；`connection.rs:82` 签名无超时                          | `required=true` 时启动会挂很久才失败                        | 1    |
| CUA-005 | P1   | 24/66 工具落兜底：System + 不持锁                             | 【实测】24 个含 `double_click`/`right_click`/`set_value`/`mouse_*`/`browser_*`                    | 点两下算系统级风险，却完全不串行                            | 2    |
| CUA-006 | P1   | `input_busy` 未映射为可重试                                   | 【实测/代码】`tool.rs:119` 产出该码；`effect.rs:178` 无分支                                       | pid 车道冲突被当成永久失败，模型不会重试                    | 2    |
| CUA-007 | P1   | `retry_safe` 用 `risk == ReadOnly` 代理                       | 【代码】`computer.rs:458`                                                                         | `get_window_state` 会话过期后不重放，最需要重试的工具不重试 | 2    |
| CUA-008 | P1   | `effect=partial` 未映射 `partial_failure`                     | 【代码】`effect.rs` 按 `None` 取码                                                                | 与设计 §7 相反，半成功的动作被当普通失败                    | 2    |
| CUA-009 | P1   | `policy_file` 不校验存在性                                    | 【代码】`config.rs:207` 只查空白                                                                  | 配错路径到 driver 启动才失败，报错不再指向配置              | 2    |
| CUA-010 | P1   | **默认开启遥测**（未注入 `DO_NOT_TRACK`）                     | 【实测】首次运行即打印遥测提示；`telemetry.rs:221` 认 `DO_NOT_TRACK`                              | 企业环境的合规问题，且文档没提                              | 2    |
| CUA-011 | P1   | `required=false` 降级无状态承载                               | 【代码】`bootstrap/computer.rs` 只 `warn!`                                                        | 运维无法回答"电脑工具为什么没起来"                          | 3    |
| CUA-012 | P1   | `text_only=auto` 语义退化                                     | 【代码】仓库无按模型能力裁剪图片的链路                                                            | 三个枚举值实际只有两个                                      | 3    |
| CUA-013 | P2   | Direct 档位成本 19k tokens/轮                                 | 【实测】见 §2                                                                                     | 每轮都付，成本不可控；解法见 tool-preset-design.md          | 3    |
| CUA-014 | P2   | 人审颗粒度过细                                                | 【实测】18 个 Direct 工具需逐次审批                                                               | 20 步任务 ≈ 40 次弹窗，实际不可用                           | 3    |
| CUA-015 | P2   | `next_call` / `hint` 到不了模型                               | 【代码】`tool_output.rs::content_blocks` 只认顶层结构化键                                         | 丢掉 CUA 最值钱的恢复能力                                   | 3    |
| CUA-016 | P2   | 部署模板/示例缺 `[computer]`                                  | 【代码】`deploy/templates/infrastructure/tools.toml`                                              | 用户只能靠读文档发现该能力                                  | 3    |
| CUA-017 | P2   | `headers` 明文参与 `Debug`/`Serialize`                        | 【代码】`wf-types/tool/mcp_connection.rs`                                                         | 现在不漏，但只是"没人打印"                                  | 3    |
| CUA-018 | P2   | 会话并发细节 + `allow_tools` 命名                             | 【代码】`computer.rs::ensure_session`；`config.rs::tool_allowed`                                  | 冗余成对调用；字段名易被读成白名单                          | 3    |
| CUA-019 | P2   | 设计文档本身需修正 6 处                                       | 见 CUA-019 小节                                                                                   | 后来者会继续按错前提实现                                    | 4    |

---

## 4. P0 逐条

### CUA-001 工具结果里的截图在 `openai_chat` 链路上静默消失 ✅ 已修

**现象**

桌面观察工具的真实返回是「一张 png + 一段文字摘要」：

```json
{"content":[{"type":"image","mimeType":"image/png","data":"iVBORw0KGgo..."},
            {"type":"text","text":"✅ Desktop screenshot 1280x800 (screen 1280x800)..."}],
 "structuredContent":{"capture_id":"capture_9ee8...","screenshot_width":1280,...}}
```

【实测】这份真实 payload 走完 `effect::driver_blocks` → `tool_output::message_from_execution` → 四个 codec，结果是：

```
openai_chat      image=false placeholder=false   ← 图没了，且没有一个字提示
openai_response  image=true  placeholder=false
anthropic        image=true  placeholder=false
gemini_native    image=true  placeholder=false
```

复现测试：`crates/infra/llm-suite/crates/llm-suite-codec/tests/tool_result_media.rs`。它在修复前是红的（上表就是它的失败报告），修复后 4/4 绿，`#[ignore]` 已删除，现为常规回归——**这条测试的存在意义就是它必须是绿的之前先红过**。

**根因**（三段叠加，每一段单独看都"合理"）

1. `codecs/openai_chat/messages.rs:195`：工具结果固定走 `"content": tool_result.fallback_text()`。注释写的是"Chat tool messages carry text-only content"，判断正确。
2. `llm-suite-types/src/message.rs::fallback_text()`：只 `filter_map` 出 `Text` 块，`ImageUrl` 静默丢弃。
3. 同一处 168-180 行的白名单允许 `ImageUrl` / `FileInput` 通过校验（不报错），于是"校验通过 + 内容丢失"。

**影响面**

`text_only = "auto"` 是默认值。凡是走 OpenAI Chat Completions 协议的端点——DeepSeek、Qwen、GLM、vLLM、Ollama 网关、以及大量把各家模型统一到 chat 协议的自建网关——模型**每一轮都在请求截图，每一轮都收不到**，只看到 "✅ Desktop screenshot 1280x800"。日志、`effect=confirmed`、契约测试全是绿的。

这是"最坏的一类 bug"：不是崩溃，是让 agent 在自信地胡说的同时把成本花在没用的截图上。

**修改方案**

分两层，第一层必须做且零风险，第二层决定体验。

**(a) 让降级诚实：`fallback_text` 不再吞掉非文本块**

`llm-suite-types` 的 `ToolResultContent::fallback_text` 现在只取 `Text` 块，其余块静默消失。改为遍历全部块：`Text` 取文本，`ImageUrl` / `FileInput` 各生成**一行自然语言占位**（"工具返回了一张图片，但当前供应商无法在工具结果里承载图片"），最后仍以 `content` 兜空。三条要点：

- 占位必须是模型能读懂的自然语言，不能是 `[image]` 这类标签——它的作用是让模型知道"我看不见"，从而改走 `get_window_state` 的 element 树而不是靠像素猜。
- 只对没有文本形式的块生成占位；`Text` 原样保留。
- 这是**唯一**一处 `fallback_text`，因此 `anthropic` / `openai_response` / `gemini_native` 的降级路径会一并变诚实。改完跑 `cargo test -p llm-suite-codec`，确认现有断言没有依赖"空字符串"。

**(b) 让图真的到：`openai_chat` 把图片旁挂成紧随其后的 user 消息**

在 `codecs/openai_chat/messages.rs` 处理 `ToolResult` 的分支里，除了照常输出 `tool` 消息（文本走 (a)），再把结果里的图片块逐个抬成一条紧随其后的 `user` 消息：一句说明 + 一个 `image_url` part。消息顺序为 `assistant(tool_calls) → tool → user(image)`，`tool_call_id` 关联不变，这是各家 OpenAI 兼容端点都能接受的最小形态。

是否旁挂由 profile 兼容项决定：新增 `tool_result_images`，取值 `followup_user`（默认）或 `text_only`。后者是给明确不支持视觉的端点留的逃生门，此时图片只剩 (a) 的占位句。该字段需要同时在 `wf-config` 的 profile 兼容段暴露。

**(c) 与 CUA-012 合并**：装配期按模型能力决定默认值，`auto` 才有意义。

**验收断言**

1. `tests/tool_result_media.rs` 四个 codec 全绿，且 `openai_chat` 分支断言输出里出现 `data:image/png` 或占位文本（二者至少一个）。
2. 新增一条"纯图无文字"用例（`blocks = [ImageUrl]`，`content` 为空），断言结果不是空串。
3. 手工半程 e2e（§8）：真 driver 截图 → 真 codec 编码 → 断言 body 里 image 存在。

**风险与代价**

旁挂会改变消息条数，破坏前缀缓存；每张图约 1.5k tokens。缓解：仅当结果里确有图片、且 `text_only != always` 时旁挂；driver 侧已有 `max_image_dimension = 1568` 上限（【实测】`get_config`）。

---

### CUA-002 `destructiveHint=true → System` 让设计的 `Execute` 表整段失效 ✅ 已修

**现象**

`catalog.rs::annotation_risk` 把 `destructiveHint=true` 映射到 `System`，再与静态表取严。但【实测】driver 把 `destructiveHint` 当作"这次调用有物理副作用"，**每一个输入工具都是 true**。于是静态表里写 `Execute` 的 11 个工具（`click`/`drag`/`type_text`/`press_key`/`hotkey`/`clipboard_write`/`invoke_menu`/`run_steps`…）全部升到 `System`。

连锁后果：

- 设计 §6.2 那张表在真实环境里**一行都不生效**；
- 依赖 `Execute` 分档的下游策略（`always_allow_execute`、`SecurityPreset::Permissive`）永远命中不到输入工具；
- 43/66 工具是 `System`，风险分级退化成"大多数都是最高级"，等于没有分级；
- `end_session` 最难看：静态 `ReadOnly` + 无闸门，注释把它抬到 `System`，最终是 **System 风险 + Direct 曝光 + 无人工闸门**。

**修改方案**

改 `catalog.rs::annotation_risk` 的三条映射：

| 注解                       | 现在           | 改为             | 理由                                                                                                            |
| ------------------------ | ------------ | -------------- | ------------------------------------------------------------------------------------------------------------- |
| `readOnlyHint = true`    | `ReadOnly`   | `ReadOnly`（不变） | 观察类，只读语义成立                                                                                                    |
| `destructiveHint = true` | **`System`** | **`Execute`**  | driver 用它表示"这次调用有物理副作用"，每个输入工具都是 true。`System` 只留给静态表里不可逆的操作（`run_script` / `kill_app` / `set_config` / 录制回放） |
| `readOnlyHint = false`   | `Execute`    | `Execute`（不变）  | —                                                                                                             |

再补设计 §6.1 承诺但未实现的漂移告警：`policy_for` 在合并前比较"静态表风险"与"注解推导风险"，不一致时 `warn!` 一次，字段带工具名与两个风险档。它的目的不是修 bug，而是让下一版 driver 改注解时不必靠人肉发现。

会话类四件套（`start_session` / `get_session` / `list_sessions` / `end_session`）**豁免注解合并**：这里的 `destructiveHint` 描述的是"销毁 UI 状态"，不是用户数据损失；抬到 `Execute` 只会让 `end_session` 变成"有风险但无闸门"的怪组合。用一张显式的 `SESSION_TOOLS` 表承载，并在注释里写明理由。

**验收断言**

1. 用真实 66 工具注解快照（CUA-003 的 fixture）跑分类，断言：`click.risk == Execute`、`get_window_state.risk == System`、`end_session.policy == (ReadOnly, Direct, gate=false)`、`list_windows.risk == ReadOnly`。
2. 断言"`System` 且 `manual_gate=false`"的工具集合恰好等于 `SESSION_TOOLS ∪ {静态表里的免审工具}`。
3. 断言 `Execute` 档里至少有 `click` / `type_text` / `press_key`（防止再次被整体抬升）。

---

### CUA-003 契约测试用反事实桩数据自证 ✅ 已修

**现象**

`crates/engine/wf-tools/tests/computer_contract.rs` 的桩 driver 里：

```sh
{"name":"click",...,"annotations":{"readOnlyHint":false,"destructiveHint":false,"idempotentHint":true}}
```

【实测】真实契约是 `destructive=true, idempotent=false`。测试断言 `risk == Execute`、`idempotent == true`，全部建立在与真实驱动相反的数据上。这不是覆盖率问题，是测试在保护一个不存在的世界——所以 CUA-002 与 CUA-005 永远不会被 CI 拦住。

**修改方案**

1. 把桩数据改成真实注解（`click`: `destructiveHint: true`、`idempotentHint: false`），并把断言相应调整到真实结果。
2. 新增 fixture 快照测试：把本次【实测】的 66 工具 `tools/list` 原文存入 `tests/fixtures/cua-driver-0.74.2-tools.json`（去掉 `outputSchema` 控制体积），测试对每个工具跑 `policy_for`。
3. 断言写成**不变量**而不是逐字段硬编码：driver 加工具不应让测试红，加错分级才应该红。三条不变量见 CUA-002 的验收清单。

先写测试再修代码：`cargo test -p wf-tools --test computer_policy_snapshot` 在 CUA-002 修复前是红的（8 条断言里 2 条失败），修复后 10/10 绿。CUA-005 的风险半边仍未做，测试对该差异用 `println!` 显式列出而不是断言通过——把它写成绿会让下一个人以为这条也修完了。

---


### CUA-004 `startup_timeout_ms` 是死配置 ✅ 已修

**现象**

`ComputerConfig.startup_timeout_ms` 在 `config.rs` 定义、`wf-config` 校验、文档 `docs/config/infrastructure.md` 写着"界定握手"，但装配路径没用：

```rust
// crates/app/wf-runtime/src/bootstrap/computer.rs:73
manager.connect_server(&config.server_name, server_config).await
```

`McpConnectionManager::connect_server`（`connection.rs:82`）与 `connect`（`:97`）都没有超时参数；`RmcpClient::connect` 内部的握手只受 rmcp/传输自身行为约束。不可达的 `/mcp` 端点或卡住的 stdio 握手会把启动拖到 TCP/进程级超时，而 `required=true` 的语义是"尽快失败并给出可操作的失败类"。

**修改方案**

装配段用 `tokio::time::timeout` 包住 `connect_server`：

- 超时后先 `manager.disconnect(&config.server_name)` 清掉半开状态（`connect` 在取消时会把 registry 条目留在"已注册未连上"），再返回 `ComputerError::HandshakeFailed`；
- `detail` 要带三样：`backend`、目标（http 的 `host:port` / stdio 的二进制路径）、`startup_timeout_ms` 的实际值。运维看到一条日志就该知道是哪个端点慢或哪个二进制不存在；
- 发现阶段同样把 `startup_timeout_ms` 传进 `discover()`（内部 `list_tools(timeout_ms)` 已接受超时参数），保证"握手 + 发现"共享一个总预算，而不是各自等默认值。

**验收**：新增测试——`[computer].backend = http` 指向一个只 accept 不响应的本地 socket，断言启动在 `startup_timeout_ms ± 20%` 内失败且错误文本含 backend 与地址。

---

## 5. P1 逐条

### CUA-005 24/66 工具落兜底：`System` + `Discoverable` + 不持锁 ✅ 已修

【实测】走兜底的 24 个：`bring_to_front browser_click browser_dialog browser_download browser_motion_policy browser_navigate browser_pointer browser_prepare browser_select browser_set_input_files browser_type check_for_update double_click get_accessibility_tree get_browser_state get_recording_state mouse_button_down mouse_button_up mouse_drag page parallel_mouse_drag right_click set_value zoom`。

`catalog.rs::INPUT_TOOLS` 是 11 个名字的硬编码白名单，兜底分支给 `input = false`。结果是"点两下"的 `double_click` 在风险上被当成系统级操作，在并发上却完全不设防——两头都错。

**修改方案**：把 `input` 从"名单"改成"注解推导"，名单只作补充。

`policy_for` 的兜底分支（静态表没有该工具时）改为：

- `drives_input = annotations.read_only != Some(true)` —— driver 给**每个**驱动输入的工具都标 `readOnlyHint = false`，这是经 rmcp typed `Tool` 后唯一幸存的信号；用"名单"判断必然每版都漏。
- 风险从 `System` 降为 `Execute`：未知不等于危险，只是未知；`System` 交给静态表显式列举。
- `manual_gate` 保持 `true`，曝光保持 `Discoverable`——这两条本来就该失败关闭。

同时把已知输入工具补全进 `INPUT_TOOLS`（`double_click`、`right_click`、`mouse_button_down/up`、`mouse_drag`、`parallel_mouse_drag`、`set_value`、`bring_to_front`、`type_text_chars`、`browser_click`、`browser_type`、`browser_pointer`、`browser_select`），来源是 driver 的 `docs/action-result-contract.md` 动作清单。名单负责"精确分级"，注解负责"不漏"。

> `capabilities` 字段更精确（`input.pointer.click`），但当前拿不到：rmcp 的 `Tool` 没有扩展位（§2 第三条实测）。若将来需要，只能额外发一次裸 `tools/list` 或等 rmcp 支持 `Extensions`——不建议现在为此重写传输层。注解推导已覆盖 100% 的实测样本。

**验收**：快照测试断言 24 个兜底工具全部 `input == true`，且 `risk` 不再默认 `System`。

### CUA-006 `input_busy` 未映射为可重试 ✅ 已修

`effect.rs::failure_code_for_driver_code` 认 `user_busy → Timeout`，但没有 `input_busy`——而 `input_busy` 恰恰是 `Lane::Pid` 冲突的拒绝码（【实测】`cua-driver-core/src/tool.rs:119`），语义就是"等一下再试"。现在它落到 `tool_reported_failure`，模型读到的是一条普通失败。

同时【实测】确认这三个码真实存在于 0.74.2，需要补映射：

| 驱动码 | 来源 | 建议映射 |
|---|---|---|
| `input_busy` | `tool.rs:119`（pid 车道） | `Timeout`（可重试） |
| `window_target_not_found` | `platform-windows/tools/list_windows.rs:213` | `NotFound` |
| `invalid_arguments` | `platform-linux/tools/click.rs:1021` 等 | `ParamInvalid` |
| `element_disabled` | 交互目标被禁用 | `NotFound`（重新观察可恢复） |
| `stale_element_token` | 快照过期 | `ToolReported` + 提示"重新观察"（保持现状即可） |

另外 `policy_denied` 这一支大概率不可达：driver 的策略拒绝走 MCP error 文本（`"Permission denied: user policy: ..."`）而非 `structuredContent.code`。要么删掉该分支并注明原因，要么按错误文本兜底——**建议删掉**，因为文本匹配会随着 driver 改文案而静默失效，而"策略拒绝"本该在启动前由 `policy_file` 决定（配合 CUA-009）。

### CUA-007 `retry_safe` 用 `risk == ReadOnly` 代理 ✅ 已修

```rust
// crates/engine/wf-tools/src/predefined/computer.rs:458
let retry_safe = policy.risk == ToolRiskLevel::ReadOnly
    || info.annotations.as_ref().and_then(|a| a.idempotent) == Some(true);
```

`get_window_state` / `get_desktop_state` 的静态风险是 `System`（设计要求的），`idempotent` 在契约里是 `false`（【实测】）。于是**最需要"重取一次快照"的两个工具恰好不在重放集合里**：会话过期时直接把失败抛给模型。

风险（严重程度）与可重放性（幂等性）被挤进同一个字段，语义必然打架。

**修改方案**：给 `ComputerToolPolicy` 增一个独立维度 `replay: bool`，默认 `false`。三张观察类表（`CONTENT_FREE` / `CONTENT_READS` / `SNAPSHOT_READS`）置 `true`；输入类只认 `idempotentHint`，不认风险档。

|  |  |  |
| --- | --- | --- |
`retry_safe` 的计算随之改成 `policy.replay || annotations.idempotent == Some(true)`，与 `risk` 彻底解耦。这样 `get_window_state` / `get_desktop_state` 会话过期后能自动重取一次快照，而 `click` 依然不会被重放（`idempotent=false`）。

### CUA-008 `effect=partial` 未映射 `partial_failure` ✅ 已修

设计 §7 明确要求 `partial → partial_failure`（"模型修，不进熔断"）。现在按 `error.code == None` 取到 `tool_reported_failure`，而 `partial` 通常不带错误码，所以永远进不了 `partial_failure`。

**改法**：失败码的选择从"只看 `error.code`"改为"先看 `effect`"——`effect == "partial"` 直接判 `PartialFailure`，其余仍走 `failure_code_for_driver_code`。这是唯一不需要新 wire 词汇的解法：`partial_failure` 已在 `ToolFailureCode` 里，只是没人给它喂值。

**验收**：单测喂 `{"effect":"partial"}`（无 error code），断言 `PartialFailure` 且 `is_failure()` 语义不触发熔断计数。

### CUA-009 `policy_file` 不校验存在性 ✅ 已修

`config.rs:207` 只查空白，`driver_env()` 直接把路径注入。设计与文档都写"文件不存在视为配置错误"。

**改法**：`validate()` 对 `policy_file` 增加存在性与可读性检查（读一次 metadata 即可），错误信息带路径。按后端分支：`desktop` 校验本地文件，`http` 只校验非空白——策略文件在远端起作用，本地路径无意义。

### CUA-010 默认开启遥测 ✅ 已修

【实测】第一次运行 `cua-driver` 就打印：

```
Cua Driver sends content-free product telemetry by default.
Run `cua-driver telemetry disable` to stop it.
```

适配器 `driver_env()` 只注入 `CUA_DRIVER_DISABLE_UNRESTRICTED=1`。`cua-driver` 认 `DO_NOT_TRACK=1`（`telemetry.rs:221`，跨工具通用 opt-out）与 `CUA_DRIVER_TELEMETRY`。对一个可能跑在内网、承载屏幕内容的平台，"默认外发遥测"必须由框架显式关掉，而不是指望用户手动跑一次 `telemetry disable`。

**改法**：`ComputerConfig` 增 `telemetry`（默认 `false`），`driver_env()` 在未显式开启时注入 `DO_NOT_TRACK=1`（`telemetry.rs:221` 认这个跨工具 opt-out，优先于驱动自己的开关）。也可以同时注入 `CUA_DRIVER_TELEMETRY=0` 做双保险，但不必两个都设。

配套：文档 `docs/config/infrastructure.md` 的 `[computer]` 段补一行"框架默认注入 `DO_NOT_TRACK=1`，需要上报时显式设 `telemetry = true`"；设计 §4.1 的"恒注入变量"表加进这条，与 `CUA_DRIVER_DISABLE_UNRESTRICTED` 并列。

### CUA-011 `required=false` 降级无状态承载 ✅ 已修

设计 §10 要求"降级为不注册 + 告警，**并在状态里留下未就绪原因**"。实现只 `warn!`。`wf-api` / `wf-server` / 前端对 `computer` 零命中，运维无法回答"这台机器为什么没有桌面工具"。

**修改方案**（最小可用）：

1. `bootstrap/computer.rs` 返回 `ComputerReadiness { enabled, ready, backend, registered, reason }`，写入 runtime 的可观测状态（与现有健康检查快照同级）。
2. `wf-api` 的状态端点增加 `computer` 字段（只读，不需要前端 UI）。

`reason` 复用 `ComputerError` 的变体名 + detail，别新造词汇。

### CUA-012 `text_only=auto` 语义退化 ✅ 已修

设计称 `auto` 的图片"是否最终投递由已有的按模型能力投递链路决定"。仓库里**不存在**逐请求按模型能力裁剪图片的代码：`supports_image()` 只出现在 `wf-chat/src/chat.rs::switch_profile` 的历史迁移路径。

所以 `auto` 的实际语义是"无条件发图"，与 `never` 无法区分，三个枚举值退化成两个。

两条路，建议选 (2)：

1. 补一条逐请求的能力链（在大改 chat 层，收益低于成本，且容易和 CUA-001 的修复打架）；
2. **改设计**：把 `auto` 定义为"由各 codec 的承载能力决定"（CUA-001(a) 已实现），并在文档里删掉"已有能力链路"的说法。装配期只保留 `always` / `never` 两个显式值。

选 (2) 的理由：图片能否进模型取决于**编码器形态**（`openai_chat` 不能、`anthropic` 能），而不是"模型支不支持视觉"。把决策点放在能看见 wire 的那一层，比放在装配期更准。

---

## 6. P2 逐条

### CUA-013 Direct 档位成本 ◐ 移交 `tool-preset-design.md`（预设本体另排期）

【实测】27 个 Direct 工具 schema + description = 66,590 字符 ≈ **19k tokens/轮**，全量 66 个 ≈ 43k。这已经超过多数模型的单次工具预算的合理占比。

**本条已升级为独立设计**：单纯调整 `catalog.rs` 的曝光表只能治一次（driver 加工具就复发），且实测 `Discoverable` 并不免费——单工具元数据行平均 915 字符 ≈ 261 tokens，把 66 个全转 `Discoverable` 仍有 17k/轮。真正的解法是按场景裁剪可用池，见 `docs/plan/tool-preset-design.md`（预设、四档 computer 场景、成本估算与预算告警）。实现时 `catalog.rs` 的曝光表退化为"预设未覆盖时的默认值"。

### CUA-014 人审颗粒度 ✅ 已修

【实测】18 个 Direct 工具 `manual_gate=true`，一个 20 步的桌面任务大约 40 次审批弹窗。设计把"观察也需人审"论证得很扎实（屏幕内容确实敏感），但**逐次**审批和"这个执行能不能读屏幕"是两个问题。

|  |  |  |
| --- | --- | --- |
建议给 `[computer]` 增加会话级授权：本次执行内按 `target`（pid + window_id）一次性授权，复用 `path_grants` 的既有形态与 UX，避免新造审批概念。默认关闭（`[computer].grant_scope = "per_call" | "per_target" | "per_execution"`）。

### CUA-015 `next_call` / `hint` 到不了模型 ✅ 已修

driver 的 `structuredContent` 除 `effect/route/delivery/summary` 外还有 `hint`、`next_call`、`escalation`、`evidence`、`committed`（`docs/action-result-contract.md`）。适配器把整个 `structuredContent` 塞进 `payload["driver"]` 保留审计，但 `tool_output::content_blocks` 只抬顶层键，`driver` 这个键不会进文本——于是"安全的重修调用"永远到不了模型。

**改法**：marker 追加一行 `next=...` / `hint=...`（截断到 200 字符），审计字段保持不变。

### CUA-016 部署模板缺 `[computer]` ✅ 已修

`deploy/templates/infrastructure/tools.toml` 里有 `[shell]`、`[code_context]`、`[remote_tool]`，没有 `[computer]`；`config-examples/` 同样。段名白名单里有 `computer`，所以不会误判，但默认模板不带发现路径。

**改法**：模板追加注释块（`enabled = false` + 三行说明 `backend` / `binary` / `required`），`config-examples/` 补一个 `computer.toml` 示例。

### CUA-017 `headers` 明文参与 `Debug` / `Serialize` ✅ 已修

`McpStreamableHttpConfig.headers` 带 token，参与 `Debug` 与 `Serialize`。当前没有任何路径打印 server config（查过 `wf-api` / `wf-server` / 健康路径），所以**现在不漏**，但这是"靠没人打印"。

**改法**：手写 `Debug`，`Authorization` / `*token*` / `*key*` 一律输出 `<redacted>`；`Serialize` 保留（配置回写需要），在 `McpServerStatusSnapshot` 里过滤。

### CUA-018 会话并发与 `allow_tools` 命名 ✅ 已修

- `ensure_session` 无 per-session 锁，同一 execution 的两个观察调用会并发 `start_session`（driver 幂等，无害，但产生多余成对调用）。加一把 per-session `tokio::Mutex` 即可。
- `forget_idle` 只在建会话时调用，语义上是"顺便清理"。要么改周期任务，要么在注释里写明这是有意的惰性清理。
- `allow_tools` 实际是"给 Hidden 解禁"，不是白名单（`tool_allowed` 只处理 deny）。名字容易被读成白名单：只想开 `click` 的用户会得到 60+ 工具。建议改名 `reveal_tools`（保留旧名兼容一个版本），或至少在文档首行加粗说明。

### CUA-019 设计文档需要修正的 6 处 ✅ 已修

下表「位置」列均指**设计文档**的章节号，不是本文的章节号。

| 设计位置 | 现状 | 应改为 |
|---|---|---|
| §5 | "driver 没有全局输入锁，锁必须由适配器持有" | 0.74.2 有 `Lane::Desktop`（等待）/ `Lane::Pid`（立刻 `input_busy`）；适配器那把锁是**冗余**的，且拦不住 pid 冲突。要么删锁，要么改成"仅为跨执行排队"并补 `input_busy` |
| §1/§4.1 | "图片是否投递由已有的按模型能力链路决定" | 该链路不存在；能力由 codec 形态决定（CUA-001/012） |
| §2 | `verify_state` "不在 portable contract 里" | 它在 28 个可移植工具内（R2、`read_only: true`）。"清单必须来自运行时发现"依然成立，举例要换 |
| §4.1 | `--direct` / `--socket` / `--grant` 为可选开关 | 实际只有 `--text-only` 进了配置；`--direct` 在 macOS 上是 TCC 归属选择，跨平台默认行为不同，需要说明 |
| §6.2 | 25 个 `Direct` 工具 | 实测 27 个、19k tokens/轮（见本文 §2 事实基线） |
| §6.1 | "不一致则取严并 `warn!`" | `warn!` 未实现（CUA-002 补上） |

---


## 7. 批次计划

| 批次 | 目标 | 包含 | 主要 crate | 预估 diff | 前置 |
|---|---|---|---|---|---|
| **PR-1 亮灯** | 让模型真能看见屏幕，让风险表真能生效 | CUA-001(a)(b)、CUA-002、CUA-003、CUA-004 | `llm-suite-codec`、`llm-suite-types`、`wf-tools`、`wf-runtime` | ~450 行 + 3 个测试 | 无 |
| **PR-2 分类** | 让分级、串行、重试、失败码与真实驱动一致 | CUA-005、006、007、008、009、010 | `wf-tools`、`wf-integration` | ~350 行 | PR-1 的 fixture |
| **PR-3 可运维** | 状态可见、审批可用 | CUA-011、012、014、015、016、017、018（CUA-013 移交 `tool-preset-design.md`） | `wf-runtime`、`wf-api`、`wf-config`、`deploy` | ~500 行 | PR-2 |
| **PR-4 文档+e2e** | 设计与代码对齐，补端到端验证 | CUA-019、§8 的 e2e 脚本 | `docs/`、`e2e/` | ~300 行（文档为主） | PR-1~3 |

PR-1 内部顺序建议：先写 CUA-003 的失败测试 → 再修 CUA-002 → 再修 CUA-001（测试已经是红的，天然验证）→ 最后 CUA-004。

**跨仓库提醒**：`crates/infra/llm-suite` 是 git submodule（`kkkqkx123/llm-suite`），CUA-001 的 `fallback_text`、`openai_chat` 编码器与新的 `tests/tool_result_media.rs` 都落在该仓库，需要在 llm-suite 单独提一个 PR 并升 pin，否则 wf-agent 侧的修复不生效。这也是为什么 CUA-001 必须排在 PR-1：它跨越了两个仓库的边界，越晚做越低效。

---

## 8. 端到端验证方案

### 8.1 目标：一条能失败的链路

现有 56 个测试全部绿，但没有任何一个跨过"driver → 适配器 → 消息 → codec"。CUA-001 就是这么漏的。补一条按环境变量启用的半程 e2e（`e2e/run-computer.sh`，`WF_E2E_COMPUTER_DRIVER` 未设置时直接 skip）：

1. 起 Xvfb（无头 Linux）或复用当前 `DISPLAY`；
2. 以 stdio 方式拉起 `cua-driver mcp`，完成握手；
3. 断言 `tools/list` 非空，且 `click` 的风险档为 `Execute`；
4. `start_session` → `get_desktop_state`，断言结果里有 `image` 块；
5. 把该结果原样喂给四个 codec 编码，断言 `openai_chat` 的 body 里出现 `data:image/png`。

第 4、5 步是关键：**它们在 PR-1 之前会失败**，这正是我们要的。

### 8.2 已经在本地跑通的部分

本次复核已经手工完成了 1-4 步（详见 §9），第 5 步以 `tests/tool_result_media.rs` 的形式固化。剩下的是把它包成脚本并接进 CI 的按需 job（`WF_E2E_COMPUTER_DRIVER` 未设置时 skip）。

### 8.3 容器形态（C3）

`cua-driver serve` + streamable HTTP 后端，只验连通性与工具数，不验点击（容器内无 a11y）。用 `docker compose` 起一个带桌面的镜像即可，优先级低于桌面形态。

---

## 9. 本机验证条件：能不能真的跑起来？

结论：**能，但不是"下载二进制"这条路**。三条渠道只有一个通，通的那条我们走完了。

### 9.1 三条获取渠道实测

| 渠道 | 结果 | 说明 |
|---|---|---|
| GitHub Releases | **不可用** | 最新 tag 是 `cua-spaces-v0.41.67` / `cua-sdk-v0.31.19` / `cua-spacesd-v0.19.1`；`cua-driver-v0.74.2`、`v0.74.1`、`v0.74.0` 全部 404。仓库里的 0.74.2 是**未发布版本** |
| npm `@trycua/cua-driver` | **不可用（对我们要的形态）** | latest 0.73.7（0.74.x 未上架）。主包是 Node SDK（`dist/index.js` + napi `.node`），平台包 `@trycua/cua-driver-linux-x64-gnu` 只给 `libcua_driver_sdk.so` + `.node`，**没有独立 CLI 二进制**，不能当 stdio MCP server 用 |
| 源码自建 | **可用，已成功** | apt 装 X11 开发库后 `cargo build --bin cua-driver`，首次 ~6 分钟（5 核），产物 `target/debug/cua-driver` 826MB |

构建命令（可复现）：

```sh
apt-get install -y libx11-dev libxcb1-dev libxkbcommon-dev libxrandr-dev \
                   libxi-dev libxtst-dev libxext-dev libxfixes-dev \
                   libxcomposite-dev libxdamage-dev libxcursor-dev
cd libs/cua-driver/rust && cargo build --bin cua-driver
./target/debug/cua-driver --version   # cua-driver 0.74.2
```

环境：Ubuntu 24.04 / x86_64 / rustc 1.99.1 / Xvfb 21.1.11（`:99` 1280x800x24）/ 5 核 8G / crates.io 可达。

### 9.2 实际验证到的内容

| 验证项 | 结果 | 方式 |
|---|---|---|
| 二进制可运行、版本对齐 | ✅ `cua-driver 0.74.2` | `--version` |
| MCP 握手（protocolVersion 2025-06-18） | ✅ 协商成功，server 返回 `tools`/`resources` 能力与 instructions | 手写 JSON-RPC over stdio |
| `tools/list` | ✅ **66 个工具**，含 `risk`/`capabilities` 顶层字段 | 同上 |
| 注解与设计假设的偏差 | ✅ 证实 `click` = `destructive:true, idempotent:false` | 同上 |
| 真实工具调用 | ✅ `get_screen_size`（1280x800）、`get_config`（`max_image_dimension:1568`） | `tools/call` |
| 真实截图链路 | ✅ `get_desktop_state` 返回 `image/png` 块 + 文本摘要 | `tools/call` |
| 截图→codec | ❌ **`openai_chat` 丢失**（本次最关键发现，已固化为失败测试） | Rust 测试 |
| 遥测默认开启 | ✅ 首次运行即打印遥测声明 | 首次执行 |
| AT-SPI 输入（真实点击） | ⚠️ 不可用：容器无 a11y bus（`ZBus Error: NotFound`），`click` 类无法真实执行 | driver stderr |
| 真实 LLM provider | ⚠️ 无 key，只验证到 codec 编码出的 body，未验证供应商响应 | — |
| macOS / Windows 平台行为 | ⚠️ 无法验证 | — |
| 容器形态 `/mcp` 端点 | ⚠️ 未验证（需要桌面镜像） | — |

### 9.3 这对方案意味着什么

- **CUA-001 / 002 / 003 / 005 / 006 的全部判断都有实测支撑**，不是读代码读出来的。
- 修复后的验收可以本地闭环到"codec 编出的 body 里有图"，只差供应商那一段——而供应商差异（是否支持 user 消息里的 data URI）本来就需要在真实部署里看。
- 真实点击类 e2e 需要带 AT-SPI 的桌面环境（`dbus-daemon` + `at-spi2-registryd`），容器里可以装，但不在本机范围内。

---

## 10. 附录：复现步骤

1. 按 §9.1 装依赖并构建驱动，确认 `--version` 输出 `cua-driver 0.74.2`。
2. 起 `Xvfb :99 -screen 0 1280x800x24` 并 `export DISPLAY=:99`（同时建议 `export DO_NOT_TRACK=1`，理由见 CUA-010）。
3. 用任一 MCP 客户端对 `cua-driver mcp` 发 `initialize` + `tools/list`，导出 JSON 作为 CUA-003 的 fixture；注意 `initialize` 的 `protocolVersion` 用 `2025-06-18`。
4. 复现截图丢失：`cargo test -p llm-suite-codec --test tool_result_media`，修复前应为 FAILED，且打印的四行对照里只有 `openai_chat` 是 `image=false placeholder=false`。

---

## 11. 与设计的关系

设计文档**不需要重写**：接入面、分层、失败关闭、`effect` 语义、不重塑 schema 这些骨架判断都成立，且被实测验证过。需要改的是六条**事实陈述**（CUA-019）和三张**表**（风险表、Direct 清单、可重试表）。建议 PR-4 一次性改完并在文档头部加一行"本文数字基于 `cua-driver 0.74.2` 实机 `tools/list`（66 工具）复核"，避免下一轮实现又照着旧数字写。
