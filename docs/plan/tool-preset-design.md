# 工具面裁剪与场景预设设计

> 触发问题：接入 CUA 后单个 agent 面对 **66 个桌面工具、全量 schema 约 43k tokens**；现状下 27 个进 `Direct` 档、每轮约 19k tokens。工具"能用"但不可用——成本、注意力、误调用概率都被拉满。
> 本文回答三件事：① 仓库**已有**哪些工具筛选能力（§2）；② 为什么这些能力不够（§3）；③ 在手动指定之外补一层**场景预设**的设计（§4–§7）。
> 事实基准：`cua-driver` 0.74.2 实机 `tools/list`（66 工具），`wf-agent` 提交 `38269e5`。§9 附录给出全部实测数字与复现方式。
> 文末 §8 单独给出 codec 的优先级判断——它与本文的预设工作正交，但必须先做。

---

## 1. 问题定义

"工具太多"不是一个数字问题，是四个问题的叠加：

| 问题 | 表现 | 实测 |
|---|---|---|
| **成本** | 每轮请求都带全部 schema | 66 个全量 ≈ 43k tokens；按现策略 27 个 `Direct` ≈ 19k |
| **注意力** | 模型要在一堆同族工具里挑 | 列表类工具 6 个（`list_windows`/`list_apps`/`get_accessibility_tree`/…），语义相近 |
| **误调用** | 有 `run_script`/`set_config`/`kill_app` 在场时的风险 | 这 8 个已 `Hidden`，但同族"半危险"（`install_*`、录制）仍在池内 |
| **不可解释** | 运维说不清"这个 agent 能用哪些工具" | 现状取决于 3 个列表 + 工具元数据 + 运行时覆盖的交集 |

真正的矛盾在于：**工具面是随驱动/插件增长的，而配置是手写的**。0.74.2 比设计文档假设的 28 个多出 38 个，全靠手写清单必然滞后。

---

## 2. 现状：仓库已经有的筛选能力

先明确结论：**筛选能力是齐的，缺的是"场景"这一层抽象和成本的可见性。** 现有一共有六层可用手段。

### 2.1 四桶曝光与单一决策源

`wf-types::tool::ToolExposure` 定义四档：`Direct`（进初始 schema）、`DirectModelOnly`（可见但禁止流程/子 agent 自动调用）、`Discoverable`（不进 schema，只注入元数据，经 `general` 工具调用）、`Hidden`（注册但永不可见）。

`wf-tools::tool_exposure::resolve_tool_exposure` 是唯一的决策源，产出一个 `ExposureResolution`，含 `visible` / `discoverable` / `gated` / `hidden` 四桶与 `general_enabled` 一个开关。装配期用它拼 schema，运行期用同一结果做callability 判定（`check_direct_tool_callable`），两者不会漂移。这一点设计得很好，**任何新增的筛选机制都必须接进这个函数，而不是在它旁边再开一条判断链**。

### 2.2 配置面：`[config.available_tools]`

`wf-types::tool::AvailableTools` 已经提供了完整的手动控制面：

| 字段 | 语义 |
|---|---|
| `available` | 可用池。存在即闭集白名单，缺省表示"继承全部注册工具" |
| `initial` | 进初始 schema 的工具；非空时，未列出的 `Direct` 工具落入 `gated`（待激活），不是隐藏 |
| `discoverable` | 只注入元数据、经 `general` 调用 |
| `hidden` | 显式黑名单，优先级最高 |
| `enable_general_tool` | 是否暴露 `general` 代理；缺省自动（discoverable 非空即开） |
| `require_approval` | 逐工具要求审批 |
| `allowed_workflows` | 工具可被哪些流程使用 |

### 2.3 决策优先级链

`effective_exposure` 的顺序是明确的，且已在多处消费：

```
hidden 黑名单  >  运行时 exposure_overrides  >  discoverable 列表  >  工具自身 metadata.exposure
```

`available` 池在进入这条链之前做一次硬过滤（`AvailablePool::allows`），不在池内的工具连桶都进不去。

### 2.4 `general` 代理与元数据注入

`Discoverable` 的工具不占 schema，但会以文本形式注入系统提示词：每个工具一行 `- name: description Parameters: a(string, required), ...`（`tool_description_generator.rs`）。渲染风格由 `tool_call_protocol.description_style` 与 `include_description` 控制，支持 `brief` / `detailed` / `markdown`，也能退化成"仅工具名"。

模型通过 `general` 工具调用它们，内层调用走同一条执行管线（审批、可见性、超时、checkpoint 全生效）。

### 2.5 激活与运行时覆盖

`gated` 桶里的工具可通过 TOOL_VISIBILITY unblock 正式激活进 schema；`exposure_overrides` 提供运行时的逐工具覆盖（强于配置列表，弱于黑名单）。

### 2.6 computer 工具已自带可筛选的元数据

内化时已经写好了机器可读的分类信息（`predefined/computer.rs`）：

- 名称统一前缀 `computer_`；
- `metadata.category = "computer"`；
- `metadata.tags = ["computer", "desktop", <driver 工具名>]`；
- `metadata.custom_fields.manual_gate` / `idempotent` / `open_world`；
- 风险档由 `catalog.rs` 给出（`ReadOnly` / `Execute` / `System`）。

也就是说，"按域、按风险、按能力"选工具所需的信号**已经在注册表里**，不需要解析名字字符串。

### 2.7 小结

| 能力 | 现状 |
|---|---|
| 按名单裁剪 | 有（`available` / `initial` / `discoverable` / `hidden`） |
| 按风险裁剪 | 只能靠手写名单间接实现，无一等入口 |
| 按域（computer / filesystem / …）裁剪 | 元数据有 `category`，但配置层没有按类选择的能力 |
| 预设/场景 | **无** |
| 成本可见性 | **无**（装配期不打印任何 token 估算） |
| 通配/模式匹配 | **无**，`AvailablePool::allows` 是精确字符串比较 |

---

## 3. 为什么现有能力不够

### 3.1 手动指定 = 写 66 行，且每版驱动都要重写

`available` 是精确名闭集。要让一个 agent 只用观察类桌面工具，得逐条列出——而 driver 从 28 个长到 66 个只用了一个小版本。清单式配置必然滞后，滞后的表现是"新工具默认不可见"（可接受）或"新工具默认全可见"（不可接受，取决于用户是否写了 `available`）。

### 3.2 "降级到 Discoverable" 不是免费的

实测单工具平均成本：

| 表示形式 | 字符/工具 | tokens/工具 |
|---|---|---|
| `Direct`（完整 schema + description） | 2,282 | ≈652 |
| `Discoverable`（元数据行，默认风格） | 915 | ≈261 |
| `Discoverable`（仅工具名） | 17 | ≈5 |

`Discoverable` 只省 60%。把 66 个工具全塞 `Discoverable` 仍有 **≈17k tokens/轮**——和现状的 19k 几乎没差别。**这条否掉了"全转 Discoverable"这个最直觉的解法**：要真正降成本，必须把工具移出可用池（`Hidden` 或不在 `available` 里），而不是换个桶。

### 3.3 单工具 schema 本身很大

| 工具 | tokens |
|---|---|
| `get_window_state` | 3,260 |
| `run_steps` | 2,088 |
| `click` | 1,939 |
| `set_config` | 1,852 |
| `start_recording` | 1,799 |
| `start_session` | 1,770 |
| （单工具中位数） | 455 |

前 6 个工具合计 ≈12.7k tokens，占全量（43k）的 30%。这意味着**"只留 6 个核心工具"仍要付 6–8k**，预设必须挑选，而不是"留一批"。

### 3.4 会话四件套本可以不暴露

`start_session` / `get_session` / `list_sessions` / `end_session` 合计 ≈ **2,144 tokens/轮**。但适配器已经接管了会话：会话名由 `wf-<execution_id>` 注入、过期前主动 `get_session` 探活、丢失后重建重试——**模型从来不需要自己开会话**。这 2.1k 是纯浪费，且 `start_session` 的参数还会诱导模型去传别人的会话名。

### 3.5 三个列表的一致性靠人保证

`available ⊇ initial ∪ discoverable ∪ hidden` 是隐式约束（API 校验与实体装配都会撞上它），写漏一条的表现是"工具静默消失"或"配置校验报矛盾"。手写三个列表时这不是一个小概率错误。

### 3.6 成本完全不可见

装配期不打印任何估算，`Direct` 档炸了 19k 也没人知道，直到上下文预算告急或模型开始乱选。

---

## 4. 设计

### 4.1 目标与非目标

**目标**

1. 用**场景名**而不是工具清单来描述"这个 agent 需要哪类能力"。
2. 预设必须**可组合、可覆盖、可校验**，且不破坏 `resolve_tool_exposure` 的单一决策源地位。
3. 预设展开后，成本可估算、可观测、可设预算。
4. 不降低任何现有的安全强度（`Hidden`、审批、`allow_tools` 三者的语义不变）。

**非目标**

- 不引入按调用动态增减工具（运行期的工具集仍在一轮内稳定，保证请求前缀稳定与 KV 缓存友好）。
- 不做语义检索式工具选择（embedding 选工具）：收益不确定，且与"可审计"冲突。
- 不改 driver 侧工具面。

### 4.2 核心决定：预设是"装配期展开"，不是运行时分支

这是本文最重要的一条。

**做法**：预设不进入 `resolve_tool_exposure`，而是在它之前把预设**展开成具体的四个列表**（`available` / `initial` / `discoverable` / `hidden`），写回该次执行的实体配置。之后整条链路——曝光解析、审批、schema 组装、`general` 注入、API 校验——**零改动**。

**为什么不能放在配置加载期**（这是关键约束）：computer 工具名在 `bootstrap` 连上 driver、拿到 `tools/list` 之后才存在，而配置加载远在此之前；API 侧对 agent 定义的工具名校验也在工具注册之前。所以在配置期展开会得到空集或误判。

**为什么不能在运行时加第五层**：现有优先级链已经把"谁更严"表达清楚了。再插一层，就必须回答"预设与 override 谁优先""预设与 hidden 冲突怎么办"，而这些答案会在四条消费路径（schema 组装、callability、general 代理、API 校验）上各自漂移一次——这正是仓库一直在避免的重复决策源。

**展开时机**：工具注册完成、执行装配开始之前，一次算出、整轮不变。展开函数只依赖注册表（`ToolRegistry`）与预设定义，是纯函数，可单测。

### 4.3 预设的数据模型：规则，不是名单

一个预设 = 一组**选择规则 + 桶指定**，按顺序应用，后者覆盖前者：

| 组成部分 | 作用 |
|---|---|
| `domain` | 限定作用域（如 `computer`），匹配 `metadata.category`，避免跨域误伤 |
| `include` | 选择器：工具名精确值、`prefix:*` 通配、标签、风险档 |
| `bucket` | 命中后放进哪个桶：`direct` / `discoverable` / `excluded` |
| `max_risk` | 兜底闸门：任何档位都不会让风险高于此值的工具进入 `direct` |
| `hide_session` | 域内"由适配器托管"的工具类（computer 的会话四件套），恒 `excluded` |

选择器用**已有元数据**而不是名字清单：`category`、`tags`、风险档、`manual_gate`、`idempotent`。这样 driver 新增工具时会自动落进某个域与某个风险档，不需要改预设。

`prefix:*` 只作为逃生门（用户的本地 MCP server 没有 category），不作为内置预设的主要手段。

### 4.4 展开与优先级

展开规则按以下顺序执行，保证"预设只能收紧，不能放宽"：

1. 若配置里同时出现 `preset` 与手写的 `available`，**配置校验期直接报错**（互斥）。理由：两种语义并存时，"谁裁谁"没有直觉答案，而错误配置的表现是工具静默消失。
2. 预设展开出初始的四个列表。
3. `add` / `remove` 增量覆盖（`remove` 永远优先于 `add`）。
4. `max_risk` 与 `hide_session` 做最后一道收紧。
5. 校验展开结果满足 `available ⊇ initial ∪ discoverable`，否则装配期报配置错误（不是静默丢弃）。
6. 结果写回实体配置，交给现有 `resolve_tool_exposure`。

与现有三层的交互（**不变**）：

- `Hidden` 黑名单仍然最强，预设无法把被隐藏的工具放出来；
- `[computer].allow_tools` 仍然决定"这台机器的 operator 允不允许危险工具"，预设决定"这个 agent 需不需要这类能力"——**两条正交的轴**，不要合并；
- `require_approval` 与审批体系不受预设影响；预设不是安全边界，只是工具面边界。

### 4.5 内置预设

#### 通用场景（跨域）

| 预设 | 内容 | 适用 |
|---|---|---|
| `none` | 空池，纯对话 | 写作/问答 agent |
| `minimal` | 只留 `general` + 记忆类 | 需要少量外部能力但不想给工具面的 agent |
| `coding` | 文件系统（读写受 path grant 限制）+ shell + code_context，**不含 computer** | 编码 agent |
| `research` | web/search + knowledge + memory，**不含 shell 与 computer** | 调研 agent |
| `desktop_ops` | `computer.interact` + 文件系统只读 | 桌面自动化 agent |
| `all` | 继承全部注册工具（等价于今天不写 `available`） | 调试/评测用，默认不推荐 |

#### computer 域四档

按 §3 的实测成本测算（`Direct` = 完整 schema，`Discoverable` = 元数据行）：

| 预设 | Direct | Discoverable | 排除 | 默认元数据 | 仅名字元数据 | 适用场景 |
|---|---|---|---|---|---|---|
| `computer.observe` | 4 | 7 | 55 | ≈5.6k | ≈4.0k | 只看不动：截图/窗口/应用清单，用于"解释屏幕上发生了什么" |
| `computer.interact` | 9 | 19 | 38 | ≈15.2k | ≈10.0k | 常规桌面任务：观察 + 点击/输入/按键/滚动/启动 |
| `computer.browse` | 9 | 38 | 19 | ≈19.4k | ≈10.1k | 浏览器类任务（`browser_*` 一族） |
| `computer.full` | 48 | 0 | 18 | ≈33k | ≈33k | 评测与排障，等价于今天的"全可见减去危险项" |

选型建议：

- **默认给 `computer.interact` 搭配"仅名字"元数据**（≈10k），这是"能用且不至于瞎"的平衡点。代价要说清：仅名字时模型不知道参数形态，第一次 `general` 调用容易错参，靠 `general` 返回的格式错误自纠一次——这一步的成本（一轮往返）要低于省下的 5k tokens/轮 才划算，建议按场景实测再定默认值。
- `observe` 档适合把桌面能力塞进一个通用 agent（只让它看得见、别动手）。
- `interact`/`browse` 仍偏贵，因为 `get_window_state`（3.3k）、`click`（1.9k）这些工具本身大。**真正的省钱手段是让 agent 不需要这些大 schema**——例如把 `get_window_state` 的 `Direct` 换成 `Discoverable`（省 3.3k，代价是模型要多走一次 `general`），这是预设之外的产品决策，需要按场景实测再定。
- 四档全部**不含**会话四件套与危险工具（`run_script`/`kill_app`/`set_config`/`install_*`/录制/回放/更新检查）。

#### 为什么 `full` 也要排除会话与危险项

`full` 的语义是"这个域的全部**可给模型用**的能力"，不是"driver 的全部能力"。把 `run_script` 放进任何一个内置预设，等于把"绕过工具面执行任意代码"的路径默认打开——它是 `Hidden`，只能靠 operator 的 `allow_tools` 显式开启。这条要写进预设文档的首段。

### 4.6 自定义预设

配置面（`[config.available_tools]` 增两个字段）：

- `preset`：内置预设名或本地预设名；
- `preset_add` / `preset_remove`：增量覆盖，`remove` 优先。

本地预设定义在 agent/workflow 定义内的 `[[config.tool_presets]]`，字段与 §4.3 的规则表一一对应（`domain` / `include` / `bucket` / `max_risk`）。

校验规则（全部在配置或装配期报错，不静默）：

1. 未知预设名；
2. `preset` 与 `available` 同时出现；
3. 展开后 `available` 为空但 `initial` 或 `discoverable` 非空；
4. `include` 的选择器语法错误；
5. 展开后 `available ⊉ initial ∪ discoverable`。

### 4.7 成本可观测

预设解决了"怎么配"，还需要解决"配完多贵"。三件事，都很便宜：

1. **装配期打印一行估算**：`computer preset=interact direct=9 discoverable=19 excluded=38 est_tokens=10200`（`tracing::info!`，按估算函数计算，字符数/3.5）。
2. **状态端点暴露**：`computer: { preset, direct, discoverable, excluded, est_tokens }`。这条与"降级原因进状态"是同一处改造，可以合并做。
3. **超预算告警**：`[config.available_tools] token_budget`（可选）；超出时 `warn!` 一次，不阻断。给运维一个"这个 agent 的工具面是不是失控了"的信号。

### 4.8 安全不变量

预设是工具面机制，不是安全机制。以下六条必须成立，且应写成测试：

1. 预设**不能**把 `Hidden` 的工具放进 `visible`（黑名单仍然最强）。
2. 预设**不能**降低任何工具的审批强度；`require_approval` 只增不减。
3. 预设**不能**让风险高于 `max_risk` 的工具进 `direct`。
4. `preset_remove` 优先于 `preset_add`。
5. 展开失败（未知预设、列表矛盾）必须让装配失败，不允许"忽略预设继续跑"。
6. 预设不改变 `[computer].allow_tools` 的语义：被预设排除的工具，即使 operator 放行也仍然不可见——两个轴互不覆盖。

### 4.9 兼容与迁移

- 不写 `preset` 的配置行为**完全不变**（继承全部注册工具）。
- `[computer]` 可以在自己的配置里给一个 `default_preset`（默认 `interact`），避免升级后 agent 突然多出 66 个工具；显式配置的 `preset` 覆盖它。
- 现有 `deploy/templates` 与 `config-examples` 补一段注释示例，指向本文档。

---

## 5. 与现有机制的边界（明确不改什么）

| 机制 | 是否改动 |
|---|---|
| `resolve_tool_exposure` 决策链与四桶语义 | **不改** |
| `general` 代理、元数据注入、激活流程 | **不改**（只是注入内容变少） |
| `ToolExposure::DirectModelOnly` 语义 | 不改 |
| 审批、`manual_gate`、`path_grants` | 不改 |
| `[computer].allow_tools` / `deny_tools` | 不改（正交轴） |
| `AvailableTools` 现有五个字段 | 不改，**新增** `preset` / `preset_add` / `preset_remove` / `token_budget` |
| API 工具名校验 | 需调整：校验要能看到**展开后**的名单。否则预设选中的工具永远不经过"工具是否存在"的检查，预设里写错一个名字的表现是静默少一个工具 |

最后一行是唯一需要动外部行为的点，实现时注意顺序：**展开 → 校验**。

---

## 6. 落地批次

| 批次 | 内容 | 前置 | 规模 |
|---|---|---|---|
| **T1 展开器** | 预设数据结构 + 展开函数 + 五条校验 + 装配期接入 + 单测 | 无 | ~350 行 |
| **T2 内置预设** | 通用 6 档 + computer 4 档 + `[computer].default_preset` | T1 | ~200 行（数据为主） |
| **T3 成本可见** | 装配期估算日志 + 状态端点字段 + `token_budget` 告警 | T1 | ~120 行 |
| **T4 用户自定义预设** | `[[config.tool_presets]]` + API 校验顺序调整 + 文档 | T1 | ~250 行 |

T1 必须先做，且必须在 `computer` 的工具面**已有 66 个**的现实下验证（不是用桩数据）。

---

## 7. 验收

1. 单测：预设展开对真实 66 工具快照（同 `computer_policy_snapshot` 的 fixture）产出预期的四桶与估算值。
2. 单测：六条安全不变量逐条断言（尤其 1 与 6）。
3. 集成：同一 agent 配置在 `preset=none` / `observe` / `interact` 下，装配出的 schema token 数分别落在预期区间，且 `resolve_tool_exposure` 代码路径未变。
4. 回归：不写 `preset` 的既有 agent 行为不变（快照对比 schema 字节）。
5. 端到端：`desktop_ops` agent 能完成"观察 → 点击 → 再观察"，且 `computer_start_session` 从未出现在 schema 里。

---

## 8. codec 优先级

预设解决"给模型看多少工具"，codec 解决"给模型看什么内容"。两者正交，但**codec 必须先修**——原因很直接：预设优化的是每轮 10k 量级的浪费，codec 缺陷造成的是"模型完全看不到画面"的功能性失真。省钱不能让 agent 失明。

### 8.1 Codec-1（P0，阻断）：工具结果里的截图在 `openai_chat` 上静默消失

已实证：真实 driver 返回的 `image/png` 块经四个 codec 编码后，只有 `openai_chat` 既没有图也没有占位说明。

```
openai_chat      image=false placeholder=false
openai_response  image=true
anthropic        image=true
gemini_native    image=true
```

根因在两层：`ToolResultContent::fallback_text()` 只拼 `Text` 块（图片被静默丢弃），`openai_chat/messages.rs` 的工具消息固定走这个函数。修复方案与验收见 `docs/plan/cua-integration-remediation-plan.md` 的 CUA-001：先让降级诚实（占位句），再让图真的到（旁挂 user 消息 + 兼容项开关）。

复现测试在 `crates/infra/llm-suite/crates/llm-suite-codec/tests/tool_result_media.rs`，**已随本轮修复转绿**（4/4，`#[ignore]` 已删除）。修完的形态：`fallback_text` 对没有文本形式的块生成一句占位（`FileInput` / `InputAudio` 同样覆盖，即 Codec-3 一并完成），`openai_chat` 再把有地址的图片抬成紧随 `tool` 消息之后的 `user` 消息；后者由新兼容项 `tool_result_images`（`followup_user` 默认 / `text_only` 逃生门）控制。

### 8.2 Codec-2（P2）：`openai_chat` 丢掉工具失败标记

`anthropic` 与 `gemini_native` 都会读消息 metadata 里的 `is_error` 并写进 wire；`openai_chat` 不读，只输出 `{"role":"tool","content":...}`。OpenAI Chat 协议确实没有 `is_error` 字段，所以这不是"写错了"，而是"少了一个补偿动作"。

影响有限但不是零：失败文本已经进了 `content`（`tool_output.rs` 在失败时把错误文本前置成块），模型能读懂；但一旦文本被截断或本地化，失败与成功就无法区分。**已随本轮修复实现**：失败结果统一前缀 `ERROR: `，空 body 兜底为 `(the tool returned no text)`（部分网关拒绝空 `content`），与另外三个 codec 的语义对齐。

### 8.3 Codec-3（P2）：`fallback_text` 是"通用兜底"，却只对图片做了特殊处理

`FileInput` 等非文本块目前既不报错也不提示（`openai_chat` 的校验放行了 `FileInput`，然后 `fallback_text` 把它们吃掉）。**已随本轮修复实现**：`withheld_media_note` 覆盖图片 / 文件 / 音频三类，各给一句自然语言占位；`text_with_carried_media(CarriedMedia)` 让真正被承载的块不出占位句，避免出现「下一句就带着图、这一句却说图没送到」的自相矛盾。

### 8.4 与预设的关系

- Codec-1 修完之前，`computer.observe` 这类"只观察"的预设没有意义——观察类工具的价值全在图像上。
- `computer.interact` 的 15k 成本里，`get_window_state` 占 3.3k。若 Codec-1 修好后发现"element 树 + 截图"两者都需要，那这 3.3k 就花得值；如果只靠 element 树就够，才谈得上把它降到 `Discoverable`。
- 因此排期建议：**Codec-1 → 预设 T1/T2 → 用真实任务回测哪档预设够用 → 再决定大 schema 工具的去留**。
- 现状：Codec-1/2/3 已完成，预设本体尚未开始（进度见 `cua-integration-remediation-plan.md` §0.1）。

---

## 9. 附录：实测数据与复现

**采集环境**：Ubuntu 24.04 / x86_64 / `cua-driver 0.74.2`（源码自建）/ Xvfb 1280x800；`protocolVersion 2025-06-18`；`tools/list` 共 66 项。

**成本口径**：字符数 / 3.5 估算 tokens（与仓库既有估算习惯一致）。`Direct` = `description` + `inputSchema` 的 JSON 长度；`Discoverable` = `- name: description Parameters: ...` 一行（默认风格）或 `- name`（仅名字）。

| 口径 | 字符 | ≈tokens |
|---|---|---|
| 66 个全 `Direct` | 150,659 | 43,045 |
| 66 个全 `Discoverable`（默认） | 60,845 | 17,384 |
| 单工具 `Direct` 平均 | 2,282 | 652 |
| 单工具 `Discoverable` 平均 | 915 | 261 |
| 单工具 `Discoverable` 仅名字 | 17 | 5 |
| 会话四件套 `Direct` | — | 2,144 |

**四档预设的测算依据**：`observe` = `get_window_state`/`get_screen_size`/`list_windows`/`get_desktop_state` 直连，`list_apps`/`verify_state`/`check_permissions`/`get_config` 等可发现；`interact` = 再加 `click`/`type_text`/`press_key`/`scroll`/`launch_app`；`browse` = 再加 `browser_*` 一族；`full` = 除危险项与会话四件套外全部直连。

**复现**：按 `docs/plan/cua-integration-remediation-plan.md` §9.1 构建 driver，起 Xvfb，用任一 MCP 客户端发 `initialize` + `tools/list`，把结果存为 fixture 后按上面的口径统计即可。
