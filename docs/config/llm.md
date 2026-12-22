# LLM 配置（llm-providers / llm-profiles / llm-auth）

LLM 相关配置均为"一记录一文件"家族，支持 `index.json` 清单或扁平 glob；项目层按记录 `id` 覆盖 settings 层。样例文件（`*.example.*`）永不加载。索引非法、文件无法读取或记录无法解析时启动失败，不跳过坏记录。

宿主程序化提供的 profile / provider / auth provider 与文件族按 `id` 合并：程序化值优先，文件族补充缺失记录；显式 `store_path` 优先。`llm-auth` 的三个来源也是按 `id` 合并，项目层高于 settings 层，ambient 层仅在显式开启时加入。

## llm-providers/

定义公开端点与连接默认值（无秘密），供 profile 通过 `provider_id` 引用。

文件：`{layer}/llm-providers/*.toml`，索引：`index.json`（`type: llm_providers`，路径如 `./*.toml`）。

关键字段（`LlmProviderDefinition`）：

- `id`、`name`、`description`
- `base_url`、`auth_type`（`native`/`bearer`/`basic`/`header`/`custom`）、`format`（`OPENAI_CHAT`/`OPENAI_RESPONSE`/`ANTHROPIC`/`GEMINI_NATIVE`/自定义）
- `api_version`
- `[model_discovery]`：`kind`（`models_endpoint` 或 `static_list`）、`path`、`json_path`，或内联 `[[model_discovery.models]]`（`id`、`name`、`context_window_size`）
- `[metadata].tags`

## llm-profiles/

定义模型档案，profile 是 LLM 调用的最小单位，agent / workflow 节点通过 `profile_id` 引用。

目录：`{layer}/llm-profiles/<group>/*.profile.toml`（如 `openai/`、`anthropic/`、`gemini-native/`），索引：`llm-profiles/index.json`（`type: llm_profiles`）。

关键字段（`LlmProfile`）：

- `id`、`name`、`format`、`model`
- `provider_id`：引用 provider 定义；显式字段优先
- `api_key`：支持 `${OPENAI_API_KEY}` 插值
- `base_url`、`auth_type`、`custom_headers`、`custom_body`、`query_params`
- `generation`：`temperature`、`max_tokens`、`thinking`、`tool_choice`、`parallel_tool_calls` 等
- `parameters`：格式特定 passthrough
- `timeout`、`max_retries`、`retry_delay`
- `tool_call_protocol`：`native` / `json_wrapped` / `json_unwrapped` / `json_schema` / `strict_json_schema`
- `stream_options.include_usage`
- `context_window_size`、`max_output_tokens`
- `proxy`、`no_proxy`
- `circuit_breaker`
- `auth`：引用凭据库（`provider_id` + `method`）
- `compat`、`identity`、`transport`、`env`
- `prompt_caching`
- `token_estimation`：按模型校准 token 估算系数
- `[metadata]`：`tags`、`context_budget_percent`

### 提示词缓存（prompt_caching）

`prompt_caching` 是 profile 级默认值，当前仅 Anthropic 格式的请求会把它转换为 `cache_control` 断点（system、工具声明、最后一条消息）。其他格式忽略该字段，由 provider 自行处理隐式缓存。

```toml
[prompt_caching]
# 省略 ttl：使用 provider 默认的 5 分钟档位
# ttl = "5m"
# ttl = "1h"   # 扩展档位，需要端点支持
```

- 不写 `[prompt_caching]` 即关闭显式缓存。
- `ttl` 只接受 `"5m"` 与 `"1h"`；其他值在配置加载或 profile 校验时直接失败。
- `ttl = "1h"` 与 `compat.supports_long_cache_retention = false` 冲突时校验失败，避免配置意图被静默忽略。
- 交互式 chat、agent loop 与 workflow 节点继承 profile 配置；标题、摘要、回顾、审批与 RAG 合成等一次性侧调用会在请求级显式关闭缓存，避免写入不会被复用的前缀。
- 缓存命中与写入 token 会进入用量统计；Anthropic 的 `cache_read` / `cache_write` 会分别计费。

### Token 估算系数（token_estimation）

不同模型的 tokenizer 对英文、CJK、代码符号、空白、图片的分段差异很大。`[token_estimation]` 允许按 profile 覆盖本地估算器，用于上下文预算、压缩触发、provider `count_tokens` 回退和 metrics；该配置不会发送给 provider。

```toml
[token_estimation]
# 文本分类系数（token / 字符）
# cjk_factor = 1.0
# latin_factor = 0.25
# symbol_factor = 1.0
# whitespace_factor = 0.2
# other_unicode_factor = 1.0

# 结构开销（token / 项）
# message_overhead = 4
# tool_overhead = 0

# 图片
# image_pixels_per_token = 750.0
# image_base_tokens = 200
# remote_image_tokens = 170

# 音频/文件附件
# attachment_overhead = 200
```

- 未设置的字段沿用内置默认值；只覆盖实际校准过的维度。
- 所有系数必须为有限非负数，`image_pixels_per_token` 必须大于 0，否则 profile 校验失败。
- 解析顺序：请求级覆盖 > profile `[token_estimation]` > 内置默认值。
- 校准方法：用代表性英文、中文、代码、JSON、工具声明和图片请求，对比 `estimated_tokens` 与 provider 返回的 `prompt_tokens`，每次只调整一个维度。
- 估算用于预算与压缩决策，不用于最终计费；provider 提供精确 `count_tokens` 时应优先使用。

### 本地分词器（token_estimation.tokenizer）

在系数之外可以按 profile 指定真实分词器。命中本地分词器时，文本计数使用它；消息封装、工具封装、图片与附件仍使用系数。

```toml
[token_estimation.tokenizer]
# auto | heuristic | tiktoken | hf
kind = "auto"
# tiktoken 专用；显式指定时必须填写
# encoding = "o200k_base"
# hf 专用；必须是本地普通文件
# path = "/opt/tokenizers/qwen2.5/tokenizer.json"
# add_special_tokens = false
```

- `auto`：按模型名匹配 llm-suite 分词器层的单一内置映射（由 `wf-llm` 门面委托合成，不再有第二份宿主映射表）。只覆盖有公开稳定词表的 OpenAI 系列（`gpt-4o`/`gpt-4.1`/`gpt-5`/`o1`/`o3`/`o4` → `o200k_base`，`gpt-4`/`gpt-3.5`/嵌入系列 → `cl100k_base`），分隔符边界匹配并处理 provider 命名空间与微调命名；其他模型回退系数。已停服的旧模型家族（GPT-3/Codex 补全系列及其别名）不做模型名映射。显式 `tiktoken`/`hf`/`heuristic` 配置原样保留，不做模型名推断。
- 运行时 LiteLLM 目录（模型元数据、价格与模型列表兜底的数据源）为程序化配置：`LlmConfig.catalog_refresh` 可设来源 URL（或环境变量 `WF_LITELLM_CATALOG_URL` 换镜像）、启动刷新、周期刷新间隔、请求超时、响应体上限与代理；默认不刷新、不阻塞启动，显式刷新 API 始终可用。开启 `startup_refresh` 时会在注册 profile 前等待启动刷新完成（失败仅告警并降级），使启动 profile 能从快照回填窗口字段；周期刷新在后台复用当前裁剪集合。目录裁剪集合由内置 provider 映射加文件层、插件与 API 注册 provider 的 `litellm_provider` 声明维护，provider 注册/删除与显式刷新会同步更新该集合。
- `heuristic`：强制使用系数估算，便于对比与排障。
- `tiktoken`：`encoding` 必填，支持 `o200k_base`、`cl100k_base`。
- `hf`：`path` 必填，只接受本地普通文件，禁止 URL 与运行时下载；`add_special_tokens` 默认 `false`。
- 显式指定（`tiktoken`/`hf`）在应用启动时做 checked 解析：后端未编译进当前构建、HF 文件不可加载或规格无效时直接终止启动并指明 profile，不静默降级为系数。`auto` 映射失败保持 best-effort：告警一次后回退系数，不阻断运行。请求热路径上的分词器解析/编码失败同样告警一次并回退系数。
- Anthropic Claude 与 Google Gemini 未公开分词器，本地无法精确，仍以 provider `count_tokens` 为准。
- 解析顺序不变：请求级 > profile > 模型自动映射 > 系数默认值。
- 计量来源：计数结果（`count_tokens`）一律带来源层（provider 接口 / 本地分词器并给出分词器 id / 本地启发式）；配置层只校验 HF 文件的存在、类型与大小，文件内容能否加载由启动校验负责。

## llm-auth/

声明式认证（不含密钥）：端点、client id、环境变量名。驱动内置认证表面；插件可注册更丰富实现。

文件：`{layer}/llm-auth/*.auth.toml`，索引：`index.json`（`type: llm_auth`）。

关键字段（`AuthProviderConfig`）：

- `id`、`method`（`api_key` 或 `oauth`）、`display_name`、`login_label`
- `api_key` 方法：`env`（环境变量名）
- `oauth` 方法：`flow`（`device` 或 `pkce`）、`is_subscription`、端点（`device_authorization_url`、`authorize_url`、`token_url`）、`client_id`、`scope`、`redirect_uri`、`loopback`、`token_content_type`（`form`/`json`）、`preset`（内置 OAuth 预设名）
- 内置 OAuth 预设：`openai-codex`、`github-copilot`、`google-vertex`、`xai`、`kimi-coding`、`anthropic`、`meta-muse`
- `store_path`：凭据库路径（`AuthConfig` 层），默认 `~/.wf/auth.json`

## 作用总结

- `llm-providers`：连接与发现默认值，可被 profile 覆盖
- `llm-profiles`：模型能力与生成参数，agent/workflow 通过 `profile_id` 引用
- `llm-auth`：认证声明，驱动登录流程与凭据库；密钥永不写入配置文件
