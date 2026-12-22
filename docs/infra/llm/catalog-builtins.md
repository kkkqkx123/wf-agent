# 内置 Provider 目录与运行时 LiteLLM 目录

本篇覆盖 `wf-llm` 暴露的内置 provider 定义与运行时 LiteLLM 目录服务：
`wf-llm-catalog` crate。它提供编译期内置的 provider 定义列表与命名空间
映射，以及在运行时获取、裁剪并持有 LiteLLM 表的目录服务。

## 内置 provider 定义

- `builtin_provider_definitions()`：返回所有内置 `LlmProviderDefinition`。
- `builtin_provider_ids()`：返回内置 provider id 列表。
- `register_builtin_providers(registry)`：把内置定义注册到 `ProviderDefinitionRegistry`。

常量：`BUILTIN_*_ID`（每个内置 provider 的 id，如 `BUILTIN_OPENAI_ID`、
`BUILTIN_ANTHROPIC_ID`、`BUILTIN_GITHUB_COPILOT_ID` 等）。

OpenCode 相关常量：`OPENCODE_CLIENT_HEADER`、`OPENCODE_CLIENT_NAME`、`OPENCODE_SESSION_HEADER`。

## 自定义 LiteLLM 命名空间

- `custom_litellm_of` / `litellm_provider_for` / `resolve_litellm_namespace` /
  `provider_mapping_for`：provider id → LiteLLM 命名空间映射与自定义声明处理。
  内置模板自带 `litellm_provider` 声明；文件层自定义 provider 显式声明同名
  元数据后，声明在命名空间解析与目录裁剪集合中一律优先，下一次刷新生效。

## 运行时 LiteLLM 目录服务（LiteLlmCatalogService）

上游 LiteLLM JSON 表在运行时获取（默认官方原始文件，配置或环境变量
`WF_LITELLM_CATALOG_URL` 可换镜像），完整列表与裁剪结果不进仓库、不进
二进制、不落磁盘。

- **快照**：不可变三投影——元数据（模型键 → `ModelMetadata`）、价格（模型键 →
  `ResolvedPricing`，仅真正带价条目）、模型列表（按命名空间分组的 `ModelInfo`，
  剥前缀为裸模型 id）；另有来源 URL、获取时间、ETag/Last-Modified、上游与
  保留条目数、各 provider 保留数等统计。刷新在锁外完成下载与裁剪后一次替换；
  失败保留旧快照并返回错误；同一时刻只允许一个刷新任务，并发调用串行合并，
  后到者以新校验器条件请求通常得到“未变化”。下载按分块累计字节数，超过配置
  上限立即中止，不会先整体物化超大响应体。
- **裁剪**：集合由内置 provider 模板映射与当前已注册 provider（文件层、插件与
  API 注册）的 `litellm_provider` 声明共同决定；目录服务持有当前集合，显式
  刷新、启动与周期刷新以及 provider 注册/删除更新都会刷新它。逐条跳过
  `sample_spec`、非对象条目与缺少有效模型键的条目；命名空间优先取条目
  `litellm_provider`（规范化大小写），缺失时仅从 `namespace/model` 键前缀取
  候选，不在集合内丢弃；只保留 `chat` / `responses` / `image_generation` 模式。
  上下文窗口等数值字段的零值视为缺失；图片能力由 `supports_vision` 或模态列表
  派生；思考等级只保留可识别名称；线格式按命名空间推断。规范键与限定键各自
  保留，查询先限定后短名。价格按每 token 字段换算为每百万 token，保留缓存
  读写、5 分钟/1 小时缓存写、阶梯价格与缓存归属；价格字段只要显式出现即生成
  投影（显式零价按免费计价），完全未提供价格字段的条目不生成零价投影。
- **查询**：`metadata_for` / `metadata_for_namespace` / `metadata_for_namespaces`
  按限定键优先、规范短名回退查询，返回的 `id` 回显请求的模型名；
  `models_for_namespace` 返回该命名空间的裁剪模型列表；服务自身实现
  `PricingResolver`（provider 参数即命名空间），供定价两级解析的第二级查询。
  查询只读快照，永不触发网络。`ModelMetadata` 只描述窗口、模态、reasoning 与
  思考等级等稳定属性，不承载费用字段。
- **配置与触发**：`CatalogConfig` 覆盖来源 URL、请求超时、响应体上限与可选
  代理（复用共享 HTTP/代理语义）。默认不刷新、不阻塞启动：未成功刷新前快照
  为空，元数据、目录价格与模型列表兜底均返回空结果，显式 profile 配置与
  provider 实时发现不受影响。开启 `startup_refresh` 时在注册 profile 之前
  等待一次刷新完成（失败仅告警并继续降级），使启动注册的 profile 能拿到快照
  回填；周期任务在后台按当前裁剪集合刷新。显式刷新 API
  （`GET /api/v1/llm/catalog`、`POST /api/v1/llm/catalog/refresh`）始终可用，
  不受启动/周期开关限制，且不接受任意 URL 参数。

## 模型默认分词器

模型名到 OpenAI encoding 的映射是 llm-suite 分词器层的单一职责
（`llm_token::tokenizer::auto_encoding_for_model`）；`wf-llm` 门面的
`default_tokenizer_for_model` / `resolve_token_estimation` 只做委托合成，
`wf-llm-catalog` 不维护第二份模型前缀表。

- 只覆盖有公开稳定词表的 OpenAI 系列（`o200k_base` / `cl100k_base`），
  分隔符边界匹配，`openai/` 等命名空间前缀与微调命名沿用
  llm-suite 的规范化规则。已停服的旧模型家族（GPT-3/Codex 补全系列
  及其别名）不做模型名映射，不保留兼容路径。
- profile 显式配置 `tiktoken` / `hf` / `heuristic` 时原样保留；配置 `auto`
  或未配置时命中才合成显式 `tiktoken` 规格，未命中保持原请求形状。
- 启动校验基于门面解析结果做 checked 校验，不保留独立映射假设。

## 语义约定

- **目录先行边界**：目录刷新立即影响模型列表、价格解析、API 读路径的思考
  能力计算与图片迁移判断，也影响后续新建或更新的 profile；开启
  `startup_refresh` 时启动注册的 profile 由已加载快照回填窗口字段（失败时
  保持显式配置），之后的刷新不主动改写已注册 profile（结构上无法区分回填值
  与显式配置，需热更新时先引入来源标记）。
- **模型列表**：实时发现仍为主结果，目录快照补齐缺口；发现被禁用、失败或
  返回空列表的内置 provider 使用快照模型列表兜底。目录不会被无条件并入实时
  结果，`refresh` 参数仍只控制 provider 实时发现缓存。
- **命名空间映射**：内建映射 + 文件层 `litellm_provider` 声明；自定义网关无映射时回退规范短名。
