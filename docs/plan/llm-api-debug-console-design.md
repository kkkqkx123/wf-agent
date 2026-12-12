# LLM API 调试台与自定义测活设计

> 取代 `docs/plan/llm-endpoint-probe-design.md`（已废弃：该方案围绕"端点验真 / 模型真假判定"，目标不成立，实施后得不到可行动结论）。
>
> 背景：`wf-agent` 的 LLM 调用被 codec 与 `LlmGateway` 全权收口——这是运行时的正确选择，但也意味着**没有任何入口能让用户看见线上到底发了什么、服务端原样返回了什么**。四种 codec 把响应解析成 `LlmResult` 之后，状态码、响应头、原始 body、SSE 帧序列全部消失；`validate` 只做离线 schema 校验；`assemble_check` 把发现失败降级成日志警告。用户接入自建中转、本地推理服务、或非 chat 的兼容端点（embedding / rerank / 图像 / 私有网关）时，只能靠猜和重试。
>
> 本设计把目标从"判断模型真假"改成"**让用户自己发一次请求，看见原文，用断言表达期望**"，并支持批量与自由内容输入。

## 结论速览

1. **删除"真假判定"是对的，不是妥协**。返回 `model` 字段可被中转伪造，`/models` 列表也可伪造，判据本身不可证伪；把"告警"包装成"结论"只会制造误判。真正能落地的是"请求—原文—断言"这条链：结论由用户自己写，系统只负责如实呈现与判定。
2. **核心是三层：请求执行器、断言引擎、批量矩阵**。三者都不依赖 chat 语义，因此天然覆盖 embedding、rerank、图像、私有网关与非标准 provider。
3. **不复用 `LlmGateway`**：它强制 profile + codec + `LlmRequest` 结构，响应被解析后原始报文即丢弃，也发不出非 chat 请求。调试台需要自己持有 `reqwest::Response`。
4. **也不复用 `wf-tools` 的 REST 工具执行器**：`RestToolConfig` 的准入策略是"仅 https + 禁 loopback/私网/云元数据"。而调试 LLM 端点的主场景恰恰是 `http://localhost:11434`（Ollama）、局域网 vLLM。两者目标冲突，硬接会把最常用的场景挡在门外。
5. **复用三处既有能力，避免第二套规则**：`endpoint_url` / `apply_auth_and_headers`（URL 拼接与鉴权头注入，provider-agnostic）、`wf_llm::proxy`（代理与凭据不落日志）、`AuthRegistry::apply`（OAuth 凭据刷新后拿到注入了鉴权字段的 profile）。前两者当前未对外开放，需要两行可见性调整（见任务一）。
6. **"模型列表获取"降级为调试台的一个预设用例**，不是独立子系统：同一执行器、同一套自定义头、同一份原始响应视图。比现在的 `/llm/providers/{id}/models` 多两点价值——能用临时地址与临时 Key，且拉不到时能看到原文而不是一句错误。
7. **不做 hurl 兼容**。只借它的行式断言形态，不解析 `.hurl` 文件的 entry / `[Options]` / capture 段。断言 DSL 单行、无布尔组合、无脚本，实现复杂度可控，覆盖测活够用。
8. 估算 **6–8 人日**（执行器 + 断言 + 批量 + 前端调试台 + CLI），不含测试与文档。

## 一、为什么删掉"真假判定"

保留这段是为了让文档自洽，避免后来者又把它加回来。

| 原判据                  | 为什么不成立                                                                                                                |
| -------------------- | --------------------------------------------------------------------------------------------------------------------- |
| 比较请求模型与返回 `model`    | 字段由服务端自由填写。中转把 `claude-sonnet-4-5` 路由到便宜模型，仍可回 `claude-sonnet-4-5`；反过来，网关重写模型名（`gpt-4o` → `gpt-4o-2024-08-06`）会被误判为造假 |
| 用 `/models` 列表判断能力   | 列表是声明，不是证据；中转常把全量模型名一次列出，与实际可用性无关                                                                                     |
| 能力微探针（视觉/工具/推理/JSON） | 只能证明"这一次这一句通过了"，不能证明"能力不存在"；而失败可能来自配额、参数、系统提示、上下文——归因不唯一                                                              |
| 硬编码探针内容              | `Reply with exactly: OK` 对聊天模型有效，对 embedding / rerank / 图像模型直接报参数错误，于是"探针失败"变成"端点不可用"，结论方向反了                          |

**替代逻辑**：把"判定权"交回用户。系统提供三样东西——可靠的请求构造、完整的原始响应、可编程的断言——用户用一行 `status == 200` 或 `jsonpath $.data[0].embedding exists` 表达"什么叫通过"。因为断言是用户写的，就不存在"系统替他下错结论"的问题。

## 二、目标能力

| 能力              | 说明                                                                       |
| --------------- | ------------------------------------------------------------------------ |
| 自由请求            | 自定义 method、path、headers、body 原文；可选流式读取                                   |
| 目标两种来源          | 已注册 profile（自动取 base_url / 鉴权 / 代理 / OAuth 凭据），或临时端点（base_url + Key，不落库） |
| 自由内容            | body 原文透传，可含图像（URL 或 base64 data URL）、任意字段，不限于 chat 结构                   |
| 断言              | hurl 风格行式表达式，判定通过/失败并给出实际值                                               |
| 批量              | 一个用例 × 变量矩阵（多模型 / 多地址），并发可控，429 自动降速                                     |
| 原始返回            | 状态码、响应头、原始 body（截断标记）、流式帧序列与到达时间                                         |
| 模型列表            | 预设用例：`GET {base}/models`，自动适配 `data[*].id` / `models[*].id`，仍可改 path 与头  |
| 可用于非标准 provider | 不假设任何响应结构；URL 可以是完整地址（含 `?api-version=` 之类）                              |

## 三、与既有能力的关系

| 需求                                                                                    | 复用                                                                      | 为什么不自己写 / 为什么不复用                                          |
| ------------------------------------------------------------------------------------- | ----------------------------------------------------------------------- | --------------------------------------------------------- |
| URL 拼接（含 base 已带路径或查询串、`?alt=sse` 这类尾部查询）                                             | `llm-suite-codec` 的 `endpoint_url`                                      | 已有成熟规则（Azure 风格 base、路径自带 query）；自己拼必然在边缘场景出错             |
| 鉴权头注入（`native` / `bearer` / `x-api-key` / `x-goog-api-key`）+ profile 头 + query params | `apply_auth_and_headers`                                                | 这是最容易漂移的一处：格式与鉴权方式的映射一旦有两份实现，调试台的结论就会与真实调用不一致             |
| 代理                                                                                    | `wf_llm::proxy::{build_http_client, compose_proxy_url, credential_key}` | 凭据只在内存合成地址中出现、错误不外泄，这条约定不能绕开                              |
| OAuth / 存储凭据                                                                          | `AuthRegistry::apply(profile)` 返回 `ResolvedAuth.profile`（鉴权字段已注入）       | 自带刷新；不可能在调试台里重写一遍 token 生命周期                              |
| 流式透传                                                                                  | `wf-server` 的 `sse_response`（接受任意 `Bytes` 流）                            | 与执行流共用同一套 SSE 帧写入                                         |
| 请求/响应编辑器                                                                              | 前端 `MonacoEditor.svelte`                                                | 已存在，支持 JSON 高亮与只读模式                                       |
| 模型列表                                                                                  | 降级为预设用例，内部走同一执行器                                                        | `ModelCatalog` 会把 body 丢进错误字符串，诊断时看不到原文；且它要求 provider 已注册 |

**一处必须的跨仓改动**：`endpoint_url` 与 `apply_auth_and_headers` 位于 `llm-suite-codec` 的 `codecs/shared/`，该模块当前是 `pub(crate)`。需要把它提升为可导出（改 `codecs.rs` 的模块可见性并 re-export 两个函数），再由 `wf-llm` 门面 re-export。这是两行可见性调整，不含逻辑，但要走 `llm-suite` 仓库的提交与子模块指针升级。

**取舍说明**：若完全禁止子模块改动，替代方案是在 `wf-api` 复制一份鉴权头映射（约 5 行 match）。不建议——两份规则一旦分叉，调试台的"请求成功"就不再等于"运行时也会成功"，整个功能的价值归零。宁可付一次跨仓成本。

## 四、能力模型

一次"调试运行"（probe run）由四部分组成：

**目标**：`profile_id`（可选 `model` 覆盖）或临时端点（`base_url` + 可选 `api_key` + 可选 `auth_type`）。临时端点不落库、不进凭据库、不参与运行时 profile 解析。

**请求**：`method`、`path`（相对 base_url，或可直接给完整 URL）、`headers`（键值表）、`body`（原文文本）、`stream`（布尔）、`timeout_ms`、`retry`（次数，默认 0——调试不替用户重试，避免把瞬时错误掩盖成"偶发成功"）。

**断言**：零到多行表达式。空断言表示"只观察不判定"，用于纯探索。

**变量**：`{{model}}`、`{{base_url}}`、`{{api_key}}`、`{{var.NAME}}`。批量时由矩阵逐行替换。`{{api_key}}` 只允许出现在 header 或 query，**不允许出现在 body**——否则 Key 会随请求体进日志、进失败回显、进用户复制走的面板。

批量是同一份用例 × 变量矩阵，不是另一套模型。

## 五、执行器设计

### 五之一：请求组装顺序

1. 解析目标：profile 走 `AuthRegistry::apply` 得到注入了鉴权字段的 profile；临时端点直接拼一个内存 profile（`api_key` / `auth_type` / 代理取自请求，`auth_type` 缺省为 `bearer`，因为这是中转与自建网关的绝大多数形态）。
2. 插值变量（仅 header 与 path/query 允许 `{{api_key}}`）。
3. `endpoint_url(base_url, path)` 合成 URL；path 若是绝对 `http(s)://` 开头则直接采用（这是非标准 provider 的关键：有些网关把版本段与资源名混在一条路径里，无法用 base + 相对路径表达）。
4. `apply_auth_and_headers` 注入身份头、profile 头、`custom_headers`、query params。
5. 覆盖用例自定义头。**合并方式**：先把待设置的头收敛成一张表再统一写入——`reqwest` 对同名头是追加而非替换，逐层 `header()` 会产生重复头，导致服务端读到两个 `Content-Type`。优先级：身份默认头 < profile.headers < profile.custom_headers < 用例自定义头。
6. 鉴权头不允许被用例覆盖（`authorization` / `x-api-key` / `x-goog-api-key`）。理由：覆盖后出现的 401 会被误读成"Key 无效"，而真实原因是用户自己写了错值；需要换鉴权方式时，正确入口是改 profile 的 `auth_type` 或临时端点的 `auth_type`。
7. body 原文透传，不做 JSON 重排（重排会改变用户看到与发送的顺序，也让"格式非法"这类真实错误被本地 JSON 校验掩盖）。`stream` 为真时按 SSE 逐块读。

### 五之二：响应捕获

| 字段                       | 口径                                                         |
| ------------------------ | ---------------------------------------------------------- |
| `status` / `status_text` | 原样                                                         |
| `headers`                | 全量，`set-cookie` 折叠、`authorization` 类脱敏                     |
| `content_type`           | 用于前端选渲染器（JSON / 文本 / HTML / 二进制）                           |
| `body`                   | 原始文本，上限 1 MiB；超出则截断并给 `body_truncated` 与 `body_bytes` 实际长度 |
| `elapsed_ms`             | 从发出到读完的总耗时                                                 |
| `ttft_ms`                | 流式下首个数据块的到达时间；非流式为响应头到达时间                                  |
| `stream_events[]`        | 序号、`at_ms`（相对发出时刻）、原始文本片段（单块上限 64 KiB）                     |
| `error`                  | 网络级失败分类（连接 / TLS / 超时 / 非法 URL），与 HTTP 状态区分开               |

**为什么保留原始文本而不解析**：解析就要选一种结构，选错就把"非标准 provider"排除在外。调试台的职责是呈现，不是理解。JSON 美化只在前端做，且可切换回原文。

### 五之三：超时、取消与并发

- 单次调用由调用方持有一个覆盖全流程的单一 deadline（沿用 `backends/probe.rs` 的既有范式：一个 deadline 管连接、发送、读体，内部各阶段不再各自设超时）。
- 批量总预算与单次 deadline 分开：单个 20 秒、整批 90 秒；超预算的条目返回"未测"，不返回假失败。
- 取消：前端关闭调试台或切换用例时，服务端通过连接断开感知并丢弃该次结果（不落任何状态，因为没有状态可落）。

## 六、断言引擎

### 六之一：语法

单行、三段式（取值源 + 操作符 + 期望值），可加 `not ` 前缀取反：

| 形式                                        | 判据              |
| ----------------------------------------- | --------------- |
| `status == 200` / `status < 400`          | 状态码数值比较         |
| `header content-type contains json`       | 头名大小写不敏感，值含子串   |
| `header x-request-id exists`              | 头存在             |
| `jsonpath $.data[0].id == "gpt-4o"`       | 取首个匹配并比较        |
| `jsonpath $.data[*].id contains "gpt-4o"` | 通配：任一匹配满足即通过    |
| `jsonpath $.error exists`                 | 路径可解析且值非 null   |
| `body contains "OK"`                      | 原文子串（流式为拼接后的全文） |
| `body matches /"usage"\s*:\s*\{/`         | `/.../` 包裹的正则   |
| `duration < 3000`                         | 毫秒              |
| `stream.events >= 1`                      | 收到的数据块数         |
| `stream.first contains "data:"`           | 首块原文            |

操作符集合固定为 `==`、`!=`、`contains`、`matches`、`exists`、`>`、`>=`、`<`、`<=`；取值源固定为 `status`、`header`、`jsonpath`、`body`、`duration`、`stream.*`。期望值可用引号包裹成字符串，或写 JSON 字面量（数字 / `true` / `false` / `null`）。

### 六之二：刻意不做的部分

|   |   |   |
| - | - | - |

- **不做布尔组合**（`&&` / `||` / 括号）。要多条件就写多行——每行独立报告，失败定位反而更清楚。这是 hurl 的做法，也避开了优先级与短路语义的坑。
- **不做表达式脚本**（无函数调用、无算术、无变量引用）。需要计算就由批量矩阵枚举。
- **不实现完整 JSONPath**。仅支持 `$.a.b[0].c` 与 `$.a[*].b` 两类；不支持过滤器 `[?(@.x)]`、递归下降、切片。文档与 UI 提示都写明"这是子集"，避免用户写规范 JSONPath 却被静默判错。
- **不做断言复用与继承**。用例自带断言，批量行为与单次完全一致。

### 六之三：失败呈现

每条断言给出：表达式原文、是否通过、取值源实际值（截断到 200 字符）、失败原因（路径不存在 / 类型不匹配 / 值不等 / 正则不匹配）。整体 `verdict` 为 `passed` / `failed` / `syntax_error`——**语法错误必须与断言失败分开**，否则用户改错一个引号会以为服务端有问题。语法校验在提交时即返回，不发起网络请求。

## 七、模型列表：预设用例

不是独立端点逻辑，而是一份内置用例模板：

- `GET {base}/{path}`，`path` 默认 `models`，可改（如 `/v1/models`、`/openai/v1/models`）。
- 响应解析做**宽松回退**：先试 `data[*].id`，再试 `models[*].name`，再试根数组的 `$[*].id`；都不成立时不算失败，而是把原始响应交回并给一条提示"未能识别模型列表结构，请自行查看原文或调整断言"。
- 输出既给"模型名数组"，也给完整原始响应。列表拉不到时，用户看到的是一手错误页而不是一句转述。
- 复用同一执行器，因此自定义头、代理、临时 Key 全部生效。

## 八、批量测活

**矩阵维度**：`models[]`（写入 `{{model}}`）、`endpoints[]`（写入 `{{base_url}}`），两者可同时给，组合相乘。模板里若出现 `{{model}}` 而矩阵未提供模型，直接报参数错误——不猜默认值。

**执行**：并发上限 4，结果按输入顺序返回；任一请求命中 429 时整批降为串行并尊重 `Retry-After`（上限 5 秒，只退避一次）；总预算 90 秒。

**结果表**：每行给出变体标识（model / endpoint）、`verdict`、`status`、`ttft_ms`、`elapsed_ms`、失败断言摘要。

**内存取舍**：批量结果只保留摘要 + 首个失败项的完整原始响应；其余项不保留 body，需要时按行重放一次。理由很直接——20 个模型 × 1 MiB 的 body 全部留在响应里，会让这个接口在浏览器侧先崩掉。

## 九、接口设计

三条端点，挂在 `llm` 路由组下，与 `/llm/profiles/validate` 并列，共用鉴权中间件与成功信封。

**`POST /api/v1/llm/probe/run`** — 单次运行（含断言）

|   |   |
| - | - |

- 请求：目标（`profile_id` | 临时端点）、请求定义（method / path / headers / body / stream / timeout_ms / retry）、`asserts[]`、`vars`。
- 响应：`request_echo`（脱敏后的实际请求：URL、头、body）、`response`（状态、头、body、截断标记、耗时、TTFT）、`asserts[]`、`verdict`、`error`。

**`POST /api/v1/llm/probe/batch`** — 批量

- 请求：同一份用例 + `matrix`（models / endpoints / vars）+ `concurrency`。
- 响应：`rows[]`（上述摘要）、`summary`（通过 / 失败 / 未测）、`truncated`。

**`POST /api/v1/llm/probe/stream`** — 流式运行，SSE 向下推帧

- 帧类型：`meta`（脱敏请求摘要）、`chunk`（序号 + 相对时间 + 原始文本）、`done`（状态、耗时、断言结果、body 字节数）、`failed`（网络级错误）。
- **前端必须用 `fetch` + `ReadableStream` 手动解析 SSE**：浏览器 `EventSource` 只支持 GET，无法携带请求体。这一条要写进前端实现说明，否则实现时会返工。

**错误语义**：断言失败与端点不通都是**结果**（200 + `verdict: failed`），不是 HTTP 错误。只有参数非法、profile 不存在、断言语法错误、服务端内部故障走 HTTP 错误码。

## 十、CLI

| 命令                                                                                               | 用途                                         |
| ------------------------------------------------------------------------------------------------ | ------------------------------------------ |
| `wf llm-probe run --file case.json [--model M] [--assert '...']... [--out raw.json]` | 单次运行；`--assert` 可重复追加断言（CI 常用）；`--out` 归档原始响应 |
| `wf llm-probe batch --file case.json --models a,b,c [--concurrency 4] [--json]`                  | 批量测活                                       |
| `wf llm-probe models --url U [--key K] [--path models] [--header 'k: v']... [--json]`            | 拉模型列表并打印原文诊断                               |

退出码沿用既有 sysexits 映射：全部断言通过 0；存在断言失败或语法错误用业务失败（`EX_DATAERR`）；服务不可达用 `EX_UNAVAILABLE`。这样它能直接进 CI——一条 `wf llm-probe run` 就是一次端点冒烟。

## 十一、前端调试台

布局：左侧请求、右侧响应，底部断言。

- **请求区**：目标选择（profile 或临时端点）、method + path、headers 键值表（可增删、可从 profile 一键带出）、body 用 `MonacoEditor`（JSON 高亮，可切纯文本）、流式开关、超时。
- **图像输入助手**：上传图片 → 转 data URL → 按当前 body 的 JSON 结构插入到指定位置（若 body 不是 JSON，退化为"复制 data URL"）。这是"图像输入需要特殊处理"的落点：不替用户猜结构，只提供转换与插入位置提示。
- **响应区**：状态与耗时条、头表格、body（原文 / 美化切换）、流式时间线（按到达时间列出每块，可展开原文）。截断时明确标出"已截断，实际 N 字节"。
- **断言区**：行列表编辑，本地做括号与引号配平提示，提交后以服务端语法校验为准；结果按行着色，失败行内联显示实际值。
- **批量**：矩阵配置 + 结果表；点行回看该行原始响应（触发重放，UI 明示"这是重放结果，不是当时的响应"）。
- **预览模式**：fixture 覆盖"200 通过""401 失败""流式正常""拉列表结构不识别"四种形态，保证 `check:preview` 通过。
- **文案**：走 Paraglide 的 `messages/{en,zh}.json`，缺键即类型错误。


## 十二、代码落点

| 位置 | 内容 | 说明 |
| --- | --- | --- |
| `crates/app/wf-api/src/llm/probe.rs` + `probe/{request,response,assert,batch,models,types}.rs` | 执行器、响应捕获、断言引擎、矩阵、预设用例 | 无 `mod.rs`，按仓库约定用同名文件承载模块声明 |
| `crates/app/wf-api/src/llm.rs` | 模块声明与导出 | 与 `llm_profile` / `llm_provider` 平级 |
| `crates/app/wf-server/src/api/llm.rs` | 三条路由 + handler + utoipa 注解 | 只做传输与信封 |
| `crates/app/wf-server/src/sse.rs` | 复用 `sse_response` 推原始流 | 不新增 SSE 实现 |
| `crates/app/wf-server/src/openapi.rs` | 注册三个 handler | 否则前端类型不生成 |
| `crates/app/wf-client/openapi.json` | 快照刷新（`WF_REFRESH_OPENAPI=1 cargo test -p wf-server --all-features --lib openapi::tests::committed_snapshot_matches_document`） | |
| `apps/web-app/src/lib/api/schema.d.ts` | `cd tools/openapi-codegen && npm run gen` | |
| `apps/web-app/src/lib/services/llmConsole.ts`（或并入 `resources.ts`） | 三个调用封装 + SSE 解析 | SSE 用 fetch 流式读 |
| `apps/web-app/src/lib/components/domain/resources/ProbeConsole.svelte` | 调试台面板 | 挂在资源页新增的「调试台」标签下（与模型/工具/脚本/技能并列），不新增顶层路由 |
| `crates/app/cli/wf-cli-shared/src/args_llm.rs`、`cmd/llm.rs` | `llm-probe` 命令组 | 走 `ClientHandle`，不新增传输实现 |
| `crates/infra/llm-suite/crates/llm-suite-codec/src/codecs.rs` | 提升 `shared` 可见性并 re-export 两个函数 | 唯一跨仓改动，两行 |
| `crates/infra/wf-llm/src/lib.rs` | re-export `endpoint_url` / `apply_auth_and_headers` | 纯 re-export，不承载逻辑 |
| `docs/infra/llm/probe.md` + `docs/infra/llm/README.md` 索引 | 能力文档与断言语法参考 | 实现阶段同步 |

**命名边界**（避免与两处既有同名概念混淆）：本设计对外叫"调试台 / 测活"，接口挂在 `/llm/probe/*`；`llm_suite_gateway::RequestProbe` 是网关观测钩子（`fn` 指针），`wf-debugger` 的 `probes` 模块是 agent 轨迹离线分析。三者在文档里都要写清，代码注释只描述自身意图，不引用本文档章节。

## 十三、分阶段与验收

**阶段一 · 执行器与原始响应**：目标解析（含 `AuthRegistry` 取凭据）、URL 与头组装、body 透传、非流式与流式读取、原始响应结构、模型列表预设用例、CLI `run` / `models`。

验收：对 Ollama（`http://localhost:11434`，无 Key）、OpenAI 兼容中转、Anthropic 原生、Gemini 原生、一个 embedding 端点各发一次请求，都能看到状态码、头与原文；base_url 自带 `/v1` 与自带 `?api-version=` 两种形态都不出现双斜杠或丢参数；流式端点能看到逐块时间线。

**阶段二 · 断言与批量**：断言 DSL 与求值、语法校验、失败呈现、批量矩阵、429 降速、CLI `batch`、前端调试台页面。

验收：`status == 200`、`jsonpath $.data[0].id == "..."`、`body matches /.../` 三类断言行为正确；写错语法返回语法错误且不发请求；20 个模型批量在 429 下不雪崩；退出码在 CI 中可判定。

**阶段三 · 内容与闭环**：图像输入助手、变量矩阵（多地址）、结果归档（`--out`）、"把调通的请求存为 REST 工具 / provider 定义"的可选入口。

验收：图像请求能带 data URL 到达服务端并被正确解析；`--out` 产出的归档可离线回读。

**估算**：阶段一 2–3 人日，阶段二 2.5–3.5 人日，阶段三 1–1.5 人日。

## 十四、测试计划

- **组装单测**：URL 拼接（base 带路径 / 带 query / path 为绝对地址 / 尾部 `?alt=sse`）、头合并优先级与去重、鉴权头不可覆盖、`{{api_key}}` 出现在 body 时报错。
- **断言单测**：每个操作符 × 每个取值源的通过/失败分支；JSONPath 子集（含 `[*]` 任一匹配）；正则非法；语法错误与断言失败的区分；空断言走观察模式。
- **执行器集成测试**：用 `llm-suite-client` 的 `http_mock` 构造 200 / 401 / 500 / HTML / 超时 / 分块流 六种响应，断言原始响应字段与截断标记。
- **批量测试**：顺序保持、并发上限、429 后串行与 `Retry-After` 上限、总预算截断、只有首个失败项保留 body。
- **安全测试**：响应的 `request_echo` 与 `body` 中不出现 Key 明文；`set-cookie` 被折叠；错误消息不含代理凭据。
- **CLI 测试**：参数互斥（`--model` 与 `--models`）、`--assert` 追加、信封名稳定、退出码。
- **前端测试**：SSE 解析单测（含分块边界被切断的场景）、服务层映射、fixture 四形态。

## 十五、边界、安全与不做清单

| 项 | 结论 |
| --- | --- |
| hurl 兼容度 | 只借行式断言形态，不解析 `.hurl` 文件、不支持 `[Options]`、不做 capture 级联 |
| body 类型 | 只支持 JSON 与纯文本；`multipart/form-data`（含文件上传）不做，需要时用纯文本 + 用户自行编码 |
| 变量级联 | 用例之间不共享变量，一个用例一次运行，避免长成一个小型测试框架 |
| 重试 | 默认 0 次，由用户显式开启；调试场景自动重试会把瞬时故障掩盖成"偶发成功" |
| 安全口径 | 允许 loopback 与私网地址（本地推理、局域网 vLLM 是主场景），但**拦截 link-local 与云元数据地址**（`169.254.169.254`、`metadata.google.internal`）；该接口仅供本地/受信部署使用，不注册为工具、不供模型调用，因此不构成对 `RestToolConfig` 准入策略的旁路 |
| 与 REST 工具的关系 | 调通后可选"存为 REST 工具"，但 REST 工具要求 https 且禁私网，`localhost` 上调试成功的请求无法一键成工具。这个冲突如实提示，不做静默降级 |
| 结果留存 | 不落库、不写 audit（`wf-api/src/audit` 以 `execution_id` 为入口，调试没有执行上下文）。原始响应只在本次响应体里返回；需要归档由 CLI `--out` 自行完成 |
| 大响应 | body 截断 1 MiB、单块 64 KiB；批量只留首个失败项，其余按需重放并明示"重放" |
| 计费 | 调试请求会真实计费（尤其带图与长输出）。UI 在发送按钮旁常驻一句提示，不做二次确认弹窗——用户已明确在点"发送" |
| 层级/术语泄漏 | 代码注释只描述自身意图，不引用本文档结构；不出现方案代号 |

## 十六、实现进度

本次交付覆盖阶段一与阶段二，阶段三留待后续：

| 项 | 状态 |
| --- | --- |
| 执行器（目标解析、URL 与头组装、body 透传、流式读取、原始响应、脱敏） | 已实现 |
| 断言引擎（7 类取值源、9 个操作符、JSONPath 子集、语法错误与失败分离） | 已实现 |
| 模型列表预设（`data[*].id` → `models[*].name` → 根数组的宽松回退） | 已实现 |
| 批量矩阵（models × endpoints × vars，并发 4，429 转串行，首个失败保留原文） | 已实现 |
| 四条 HTTP 端点 + OpenAPI 注册 | 已实现 |
| CLI `llm-probe run / batch / models` 与退出码 | 已实现 |
| 前端调试台（请求编辑、响应查看、流式时间线、断言结果、批量表） | 已实现 |
| 能力文档 `docs/infra/llm/probe.md` 与索引登记 | 已实现 |
| 图像输入助手（上传转 data URL 并按结构插入） | 未实现 |
| 结果归档回放、调通后存为 REST 工具 / provider 定义 | 未实现 |

新增依赖只有 `wf-api` 的 `reqwest`：调试台必须持有未解析的响应，而门面没有也不该导出传输客户端。另有一处跨仓改动（`llm-suite-codec` 的 `shared` 模块可见性与两个函数 re-export），需先应用子模块补丁。
