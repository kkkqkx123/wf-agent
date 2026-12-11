# 调试台与自定义测活（`wf llm-probe`）

本文件描述 `wf-api` 的 `llm::probe` 模块：它让操作者自己发一次 LLM/HTTP 请求，看原始返回，用行式断言表达"什么叫通过"。

## 为什么绕过 `LlmGateway`

网关强制 `profile_id` 解析、走 codec 编解码，并把响应收敛成 `LlmResult`。这对运行时是正确取舍，但意味着状态码、响应头、原始 body 与 SSE 帧序列在解析后即被丢弃，也发不出非 chat 请求（embedding / rerank / 图像 / 私有网关）。调试台需要相反的东西：任意 method、path、body，以及未解析的响应。

因此它不复用网关，也不复用 `wf-tools` 的 REST 工具执行器——后者的准入策略是"仅 https、禁 loopback/私网/云元数据"，与"调试本地 `http://localhost:11434`"直接冲突。

## 复用了什么

| 能力 | 来源 | 原因 |
| --- | --- | --- |
| URL 拼接 | `llm_suite_codec` 的 `endpoint_url`（经 `wf-llm` re-export） | base 已带路径、带查询串、path 自带 `?alt=sse` 等边缘形态已有成熟规则 |
| 鉴权头注入 | `apply_auth_and_headers` | 格式与鉴权方式的映射只能有一份，否则"调试成功"不等于"运行时成功" |
| 代理 | `wf_llm::proxy::build_http_client` + `credential_key` / `compose_proxy_url` | 凭据只在内存合成地址中出现，不落日志 |
| OAuth / 存储凭据 | `AuthRegistry::apply` 返回的 `ResolvedAuth.profile` | 自带刷新，不重写 token 生命周期 |
| 流式推送 | `wf-server` 的 `sse_response` | 与执行流共用帧写入 |

## 请求组装顺序

1. 解析目标：profile 走 `AuthRegistry::apply`；临时端点拼一个内存 profile（`auth_type` 缺省 `bearer`）。
2. 变量插值：`{{model}}`、`{{base_url}}`、`{{api_key}}`、自定义 `vars`。未绑定的占位符直接报错，不静默留字面量。`{{api_key}}` 禁止出现在 body。
3. `endpoint_url(base_url, path)`；path 若以 `http(s)://` 开头则原样采用。
4. `apply_auth_and_headers`（在清空头层的 profile 副本上调用，只注入鉴权与 query）。
5. 合并头表，优先级：identity < `profile.headers` < `profile.custom_headers` < 用例自定义头。存在注入的凭据时，鉴权头不允许被覆盖。
6. body 原文透传；`Content-Type` 仅在缺失时推断（`{`/`[` → JSON，否则 `text/plain`）。

脱敏：`api_key` 与已知鉴权头值（长度 ≥ 8）在请求回显、响应 body、响应头与流式分块中替换为 `***`；`set-cookie` 折叠为 `<redacted>`。

## 断言语法

单行 `[not] <source> <operator> <expected>`，`/.../ ` 为正则字面量。

| source | 说明 |
| --- | --- |
| `status` | 状态码 |
| `header <name>` | 头值，名大小写不敏感 |
| `jsonpath <path>` | 支持 `$`、`.field`、`[n]`、`[*]`；不支持过滤器与递归 |
| `body` | 原文（流式为拼接全文） |
| `duration` | 总耗时（毫秒） |
| `stream.events` | 收到的分块数 |
| `stream.first` | 首个分块原文 |

操作符：`==`、`!=`、`contains`、`matches`、`exists`、`>`、`>=`、`<`、`<=`。

刻意不做：布尔组合（多条件写多行）、表达式脚本、完整 JSONPath、capture 级联。语法错误与断言失败严格区分——语法错误在发请求前返回，不会伪装成端点故障。

## 结果

- `verdict`：`passed` / `failed` / `observed`（无断言时）。
- 网络失败（连接、TLS、超时）记入 `response.network_error`，并强制 `failed`，不会读成"通过"。
- body 上限 1 MiB、单块 64 KiB，超出置 `body_truncated`。批量只保留首个失败行的原始响应。

## 接口

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| POST | `/api/v1/llm/probe/run` | 单次运行（含断言） |
| POST | `/api/v1/llm/probe/batch` | 矩阵批量，并发 ≤ 4，429 转串行并尊重 `Retry-After` |
| POST | `/api/v1/llm/probe/models` | 模型列表预设（`GET {base}/models`），保留原始响应 |
| POST | `/api/v1/llm/probe/stream` | SSE 推送 `meta` / `chunk` / `done` / `failed` |

探测失败是**结果**（200 + `verdict: failed`），不是 HTTP 错误；只有参数非法、profile 缺失、断言语法错误与服务端故障走错误码。

## 命令行

`wf llm-probe run --file case.json [--model M] [--assert '...'] [--out raw.json]`、`wf llm-probe batch --file batch.json --models a,b`、`wf llm-probe models <url> --key K`。断言失败返回 `EX_DATAERR`，服务不可达返回 `EX_UNAVAILABLE`，可直接进 CI。

## 边界

- 允许 loopback 与私网（本地推理是主场景），拦截 link-local 与云元数据地址；该接口不注册为工具、不供模型调用。
- 不落库、不写 audit（审计以 `execution_id` 为入口，调试没有执行上下文）。
- 只支持 JSON 与纯文本 body，`multipart/form-data` 不做。
- 重试默认关闭，由操作者显式开启。
