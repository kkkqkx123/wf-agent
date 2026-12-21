# 运行时 LiteLLM 模型与价格目录方案

## 背景与目标

此前 `wf-pricing` 通过 `build.rs` 把本地 `litellm_public.json` 编进二进制，并用它同时支撑
token 计价和模型元数据。实际落地中这份文件没有进入仓库，干净 clone 下构建脚本会静默写入
空表，价格解析、模型元数据以及依赖真实条目的测试都会退化；同时元数据解析还存在缓存缺失时
重复解析整份 JSON、进程内多级缓存等复杂机制。

调整后的方向：

- 保留 LiteLLM 的数据结构和元数据解析能力，不删除这条信息源；
- 不在仓库中保存 LiteLLM 完整列表，也不保存裁剪后的列表；
- 运行时获取 LiteLLM 列表，按当前内置 provider 自动裁剪，裁剪结果只存在于内存快照；
- 同一份快照同时为内置 provider 提供模型元数据、模型列表兜底和 token 价格；
- 提供运行时刷新 API，并在配置中支持可选的启动刷新/周期刷新；
- 移除编译期内嵌、`include_str!`、按需重复解析、全局惰性缓存等复杂机制；
- 不修改 `llm-suite` 的协议与 trait，只调整 wf-agent 侧的数据来源和接线。

## 现状与需要顺带修复的问题

- `wf-pricing/build.rs` 读取被 `.gitignore` 忽略的 `litellm_public.json`，缺失时填入空对象。
- `wf-pricing/src/metadata.rs` 通过 `include_str!` 读取构建产物，`ModelMetadataResolver::from_embedded`
  在缓存未命中时反复解析整份 JSON；`wf-llm-catalog` 又维护了 `MODEL_METADATA_CACHE`。
- `StaticPricingResolver` 绑定内嵌表，`ProviderMappedPricingResolver` 和
  `CompositePricingResolver` 主要服务于“本地 provider id → LiteLLM 命名空间 → 内嵌价格表”
  的多层查找。
- 元数据消费方包括启动期 profile 窗口/思考能力回填、API 思考能力富化、模型列表静态补全、
  会话切模型时的图片能力判断，以及后续逐模型思考等级能力。
- 拉取后的 `llm-suite` 已移除 `ModelMetadata.cost`，wf-agent 当前 `metadata.rs` 的构造与测试
  仍引用该字段，这是本次改造必须同步修复的编译项。

## 设计决策

### 数据来源与存储

- LiteLLM 上游 JSON 作为外部数据源，由运行时配置的 URL 获取；默认指向 LiteLLM 官方原始文件，
  允许通过配置或环境变量换成镜像地址，便于内网或代理环境使用。
- 完整列表和裁剪列表均不提交仓库、不打进二进制、不写磁盘缓存；裁剪结果保存在进程内不可变快照。
- 刷新是显式动作：通过 API 或配置开启的启动/周期任务触发。查询热路径只读当前快照，不触发网络。
- 默认不阻塞启动；未成功刷新前快照为空，元数据、LiteLLM 价格和模型列表兜底均返回空结果，
  显式 profile 配置与 provider 实时发现不受影响。

### 快照与查询模型

内存中维护一个不可变快照，通过共享句柄原子替换；读取方获取句柄后读取，不持有全局可变解析状态。

快照由四部分组成：

- 元数据投影：模型键到 `ModelMetadata` 的映射，保留上下文窗口、最大输出、图片/音频模态、
  reasoning 标记、思考等级、模型类型和线格式提示；
- 价格投影：模型键到 `ResolvedPricing` 的映射，仅对真正携带价格字段的条目生成；
- 模型列表投影：按内置 provider 命名空间分组的 `ModelInfo` 列表，用于发现不可用时的兜底；
- 快照状态：来源 URL、获取时间、ETag/Last-Modified、上游条目数、保留条目数、各 provider 保留数、
  刷新耗时的统计信息。

刷新流程在锁外完成下载、解析和裁剪，完成后一次替换快照；失败时保留旧快照并返回错误，不做部分更新。
同一时间只允许一个刷新任务，并发请求合并到同一次刷新。

### 裁剪规则

裁剪集合由当前内置 provider 模板决定，按显式维护的“内置 provider id → LiteLLM 命名空间”表生成；
文件层自定义 provider 若显式声明 `litellm_provider`，也并入裁剪集合，配置变更在下次刷新时生效。

逐条处理上游条目：

1. 跳过 `sample_spec`、非对象条目和缺少有效模型键的条目。
2. 确定条目所属命名空间：优先读取条目的 `litellm_provider` 字段并规范化大小写；缺失时仅在模型键
   带 `namespace/model` 形式时使用前缀作为候选。无法确定或不在裁剪集合内的条目丢弃。
3. 只保留 `chat`、`responses`、`image_generation` 三种模式，其他模式丢弃。
4. 生成元数据投影：数值零值视为缺失；图片能力由 `supports_vision` 或模态列表中的 `image` 派生；
   思考等级只保留可识别的等级名称；线格式按 provider 命名空间推断，无法确定时保持未设置。
5. 生成价格投影：只有条目实际提供输入/输出/缓存/阶梯价格字段时才生成价格；没有价格字段的条目
   只提供元数据，不返回零价格，避免把未知价格误算为免费。价格按每 token 字段换算为每百万 token，
   保留缓存读写、5 分钟/1 小时缓存写、阶梯价格和缓存归属规则。
6. 保留原始键：公开表同时存在规范短名和 provider 限定键时各自保留，查询先尝试限定键再回退短名；
   生成按 provider 的模型列表时，去掉属于当前命名空间的前缀，得到可配置的模型 id。

裁剪结果不保证与上游更新同步到每个模型，但结构、字段解析和降级规则完全由本地代码控制，缺失字段不会
导致构建或请求失败。

### 内置 provider 信息来源

- 元数据查询：按 profile 或 provider 解析 LiteLLM 命名空间，先查限定键再查规范短名，返回快照内
  已物化的 `ModelMetadata`。
- 价格查询：`PricingResolver` 先查 `wf-storage` 的手动 `pricing_rule`，未命中再查 LiteLLM 快照；
  价格解析器持有目录句柄而不是启动时快照副本，刷新后新用量立即使用新价格。provider 自报费用仍由
  gateway 透传，估算报告仍不参与计价。
- 模型列表：支持实时发现的 provider 仍以实时结果为主，用 LiteLLM 快照补齐缺失的上下文窗口和最大输出；
  发现被禁用、失败或返回空列表的内置 provider 使用快照中该命名空间的模型列表作为兜底。
  默认不把 LiteLLM 中所有模型无条件并入实时发现结果，避免账户不可用或已下线的模型污染列表；
  用户仍可通过独立的刷新接口更新目录，使内置 provider 的模型信息无需升级软件即可变化。

### 刷新触发与配置

配置项覆盖：

- 上游 URL（默认 LiteLLM 官方地址，可由配置/环境变量覆盖）；
- 是否在启动后后台刷新（默认关闭，不阻塞服务启动）；
- 可选的周期刷新间隔；
- 请求超时、代理（复用现有 HTTP/proxy 语义）和最大响应体限制。

显式 API 始终可用，不受启动/周期开关限制。

### 刷新 API

沿用 `/api/v1/llm` 路由组和统一响应封装、OpenAPI 生成方式：

| 方法 | 路径 | 语义 |
|---|---|---|
| GET | `/api/v1/llm/catalog` | 返回当前快照状态：是否可用、来源、获取时间、上游/保留条目数、各内置 provider 保留数、是否正在刷新、最近一次错误 |
| POST | `/api/v1/llm/catalog/refresh` | 触发一次同步刷新并返回结果摘要 |

刷新接口的行为约定：

- 不接收任意 URL 作为请求参数，源地址只来自运行时配置，避免 SSRF 和不可信输入；如需支持管理端覆盖，
  后续通过显式白名单配置扩展。
- 支持条件请求（ETag/Last-Modified）；上游未变化时返回“未变化”状态和现有快照统计。
- 同一时刻的并发刷新合并为一个实际请求；进行中的调用等待结果或在超时后返回明确错误。
- 上游网络失败、响应超限、非法 JSON、裁剪后为空等情况返回错误，并保持旧快照继续服务。
- 响应只返回统计信息和状态，不回传完整 LiteLLM 原文或完整裁剪表。
- 现有 `/llm/providers/{id}/models` 与 `/llm/models` 不隐式触发 LiteLLM 刷新；它们的 `refresh`
  参数仍只控制 provider 实时发现缓存。前端或调用方需要更新目录时先调用刷新接口，再刷新模型列表。

### 已注册 profile 的元数据边界

目录刷新会立即影响模型列表、价格解析、API 读路径上的思考能力计算和图片迁移判断，也会影响后续新建或
更新的 profile。启动时已经写入已注册 profile 的 `context_window_size` / `max_output_tokens` 是由
目录回填的值，当前结构无法区分它和用户显式配置；为避免覆盖显式值，刷新不主动改写已注册 profile。
如果后续需要热更新已注册 profile 的派生字段，应先引入“显式配置 vs 目录派生”的来源标记，再在刷新
成功后重算派生字段。该边界在文档和接口状态中明确说明。

### 移除的旧机制

- 删除 `wf-pricing/build.rs`、`include_str!` 读取构建产物的路径、`.gitignore` 中
  `litellm_public.json` 条目和 `scripts/fetch-litellm-pricing.sh`。
- 删除 `StaticPricingResolver`、仅服务于内嵌表的 `ProviderMappedPricingResolver` /
  `CompositePricingResolver`，以及 `ModelMetadataResolver::from_embedded` 的按需解析和
  `wf-llm-catalog` 的全局元数据缓存。
- `wf-llm-catalog` 不再依赖 `wf-pricing`；它拥有运行时 LiteLLM 目录服务、裁剪和快照查询。
- `wf-pricing` 收敛为 `pricing_rule` 存储解析器和运行时价格解析排序；LiteLLM 价格投影作为
  第二级查询来源。
- 清理 `ModelMetadata.cost` 的剩余构造、测试和文档描述。

## 模块落点

### wf-llm-catalog

- 内置 provider 模板与 `litellm_provider` 映射保持为单一来源，负责裁剪集合和查询命名空间解析。
- 新增运行时目录服务：配置、单次刷新、快照持有与原子替换、状态查询、按 provider/model 的元数据/价格/模型列表查询。
- 将原 `wf-pricing/src/metadata.rs` 中的 LiteLLM 字段解析逻辑迁移为快照构建逻辑，不再在查询时解析 JSON。
- 目录服务通过可注入的下载函数或共享 HTTP 客户端取得原始 JSON，便于测试和复用现有代理/超时语义。

### wf-pricing

- 保留 `StoragePricingResolver` 和 `pricing_rule` 存储映射，用于用户手动指定长尾价格。
- 运行时组合解析器先查手动规则，再查目录服务的价格投影；解析过程中应用本地 provider id 到
  LiteLLM 命名空间的映射。
- 删除与内嵌公共表、构建脚本、临时下载脚本相关的代码和依赖。

### wf-runtime

- 启动时构造目录服务并放入共享运行上下文，按配置决定是否启动后台刷新/周期刷新。
- 把目录服务句柄注入 gateway 的 pricing resolver；有存储时保留手动规则优先，无存储时仍可用目录价格。
- 启动期 profile 元数据回填改读目录服务；保留显式配置优先、目录未加载时降级的语义。

### wf-api / wf-server

- `ApiContext` 持有目录服务句柄；元数据查询、模型列表补齐、思考能力富化和图片迁移判断改读当前快照。
- 新增目录状态与刷新接口，更新 `wf-server` 路由、`utoipa` 文档和 OpenAPI 快照。
- 现有模型列表接口在实时发现不可用/禁用/为空时回退到目录模型列表，并继续优先使用实时发现。

### 其他调用方

- `wf-chat` 切换 profile 时的图片支持查询、`wf-api` 的迁移查询改读目录服务，不再走全局缓存函数。
- `wf-llm` 门面继续导出目录服务、元数据查询和 provider 映射接口；移除旧的嵌入式表构造导出。

## 安全与健壮性

- 源 URL 默认可信配置，API 不接受任意 URL；通过配置覆盖以支持镜像/内网源。
- 限制响应大小、超时和重定向；解析失败、空裁剪结果视为刷新失败，不替换旧快照。
- 只记录统计、错误摘要和来源元数据，不把完整表或模型条目写入日志。
- 刷新失败不影响已加载快照，服务启动时无快照也不阻塞请求；所有查询保持显式配置优先。
- 使用现有 rustls HTTP 栈和代理配置，不引入 native-tls 或独立网络客户端。

## 测试策略

- 裁剪测试使用少量合成条目（包含支持/不支持 provider、限定键/规范键、不同模式、有无价格字段、
  阶梯价格、缓存 TTL、`sample_spec`），不依赖完整 LiteLLM 文件；验证裁剪结果和零价格不误生成。
- 快照测试覆盖原子替换、失败保留旧快照、并发刷新合并、条件请求未变化、裁剪为空报错。
- 解析/转换测试覆盖元数据字段、思考等级、线格式推断、价格换算、缓存归属和 provider 映射。
- 集成测试覆盖目录刷新后新用量价格变化、模型列表兜底与实时发现优先、手动 `pricing_rule` 优先于目录价格。
- API 测试覆盖状态/刷新接口、错误响应、OpenAPI 文档生成；更新 OpenAPI 提交快照。
- 原依赖本地忽略文件的 `gpt-4o` 等真实条目断言改为 fixture 断言，确保干净 clone 可运行。

## 实施顺序

1. 修复 `ModelMetadata.cost` 移除导致的编译问题，刷新 `Cargo.lock` 并确认工作区可编译。
2. 在 `wf-llm-catalog` 实现 LiteLLM 目录服务、裁剪、快照和单元测试；删除内嵌表与按需解析机制。
3. 接通 `wf-runtime` / `wf-pricing` / `wf-api` / `wf-chat` 的元数据、价格和模型列表查询。
4. 增加目录状态与刷新 HTTP API，更新 OpenAPI 快照与 API 文档。
5. 清理构建脚本、下载脚本、忽略项和旧文档，按 wf-agent 规范运行格式化和全量 clippy；提交
   `llm-suite` 子模块指针和 `Cargo.lock` 更新。

## 需要同步重写的文档

- `docs/infra/pricing/README.md`：改为手动规则 + 运行时 LiteLLM 价格投影。
- `docs/infra/llm/catalog-builtins.md`：改为内置 provider 映射、运行时目录裁剪和快照查询。
- `docs/infra/llm/config-discovery.md`：补充目录刷新与模型列表富化/兜底顺序。
- `docs/infra/plugin/custom-provider.md`、`docs/app/api/07-llm-template-builder.md`：删除
  `ModelMetadata.cost` 和内嵌表描述，改为目录服务语义。
- `docs/plan/thinking-capabilities.md`：数据层来源改为运行时 LiteLLM 快照，不依赖内嵌文件。
- `docs/app/api/08-wf-server-http-layer.md`、`docs/app/api/09-openapi-doc-generation.md`：补充目录状态与刷新接口。
