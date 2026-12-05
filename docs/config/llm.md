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
