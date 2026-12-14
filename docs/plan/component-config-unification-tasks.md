# 外部组件配置统一任务清单与修改方案

背景：`component-config-unification-design.md` 已定方向。本文件为任务清单与修改方案。直接修改原模块，不新增替代模块，不做兼容，不迁移旧数据。TOML 键与序列化形状不变，默认行为不变。

## T1 共享键束与统一校验落入 component 模块

现状：`validate_component_keys` 在 `wf-config` 工具处理器，四个已校验配置各有一份组件校验，规则三处重复且已分叉（`computer`/`browser` 不认识自安装键）。

修改：`component` 模块新增共享的已校验键束（store id、钉选版本、回退开关、自安装开关），附带按段名校验、可选输入组装、解析请求构造三类能力；校验核心只实现一次，空 id 禁用 store、自安装必须指明版本、非法 id 与版本格式拒绝三条规则与现有文案保持一致。`wf-config` 的原校验函数改为薄委托，签名与调用点不变。

验证：现有组件键相关的单测按新位置更新断言，错误文案不变；`wf-config` 全量单测通过。

## T2 路径判定收敛到 resolve 模块

现状：`computer`/`browser` 各有一份盘符拼写识别与翻译函数，`remote_tool` 与传输描述用简版绝对路径判断。

修改：识别与翻译函数移入 `resolve` 模块一份，新增“已配置二进制”构造入口封装覆盖路径推导（含 WSL 翻译存在性回退）；四个请求构造全部改走该入口。`remote_tool` 与传输描述自动获得盘符拼写支持，最终可用性仍由解析阶段统一检查，行为等价。

验证：原有的盘符拼写单测随函数迁移，覆盖路径断言不变；解析模块单测全过。

## T3 四个集成改走共享键束

现状：传输描述、`remote_tool`、`computer`、`browser` 各声明四个组件字段，各自实现校验与请求构造。

修改：四个已校验配置以扁平嵌入方式持有共享键束，TOML 与序列化键不变；各自删除组件校验与请求构造体，本域规则保留；请求构造改为键束加二进制名的统一调用。外部仅有两处读取 store id 的启动装配点随字段路径更新。

验证：四个模块的单测更新构造与断言；默认配置的校验与请求构造结果与之前一致。

## T4 computer 与 browser 补齐自安装开关

现状：`computer`/`browser` 无自安装键，请求构造写死关闭；`remote_tool` 与传输描述已有。

修改：两处输入与已校验配置新增开关，默认关闭；校验与请求构造透传。发布描述表暂无对应条目，显式打开走统一的未知组件明确报错。启动装配的通用解析流程无需改动，已支持按请求开关安装。

验证：默认关闭的断言不变；新增显式打开的透传单测；无发布描述时安装报错路径走现有未知组件错误。

## T5 输入侧共享键束与装配瘦身

现状：四个段输入各声明四个可选组件键，各自调用原校验函数。

修改：`wf-config` 工具处理器新增共享的可选键束，各段输入扁平嵌入，TOML 形状不变；四个变换函数改走共享键束组装。装配期的段匹配分支保持显式，分支体只剩本域变换调用。

验证：`wf-config` 装配单测（有效段加载、未知段拒绝、禁用规则）全过；变换默认值断言不变。

## T6 模板注释对齐并同步

现状：`tools.toml` 的 `[computer]` 缺组件键注释，`[browser]` 缺版本、回退、自安装注释；`computer.toml`/`browser.toml` 缺版本与自安装注释。

修改：只改 `config-examples/` 源，按 `[code_context]`/`[remote_tool]` 口径补齐注释；运行同步脚本生成 `deploy/templates/`。不手改生成目录。

验证：同步脚本检查模式通过；生成目录无手改残留。

## 非目标

二进制键名统一、全局组件段、表驱动段注册、发布描述新增、运行时行为变更均不在本轮。

## 实施顺序与验证

按 T1 至 T6 顺序修改，每项附带受影响单测的同步更新。全部完成后走一次远端同步与编译检查，不在本地重复编译；另做一次受影响 crate 的远端单测。全程不执行本地 `cargo` 编译。

## 预存阻塞已解决

远端 `cargo check --locked` 全仓通过（`check-unify-final.log`，`=== DONE ===`），含 `wf-runtime`。阻塞原因是 `simvec` 子库升级（`rm remote mode`）删掉了落盘兼容键，见 `simvec-remote-mode-removal-followup.md`，已按该说明修复（适配层失败关闭，契约层与 `qdrant`/`memory` 后端不动）。定向复查：`vector-contracts --features simvec` 单测 55 通过（含新增落盘键拒绝单测）。

* 全仓 `cargo check --locked` 曾被唯一预存失败阻塞（`vector-contracts` 引用的落盘键在已检出的 `simvec` 新版中不存在），见上；按跟进说明修复后通过。
* 定向 `cargo check --locked -p wf-integration -p wf-config` 通过，零错误零警告。
* 定向 `cargo test --locked -p wf-integration -p wf-config` 通过：`wf-integration` 422 通过，`wf-config` 157 通过（含新增的桌面与浏览器自安装透传单测）。
* `wf-runtime` 的 6 行启动装配点（字段路径变更）已随本次全仓检查通过得到编译验证。
* `scripts/sync-deploy.sh --check` 通过；`deploy/templates/` 含同步带入的既有 `[browser]` 段补齐（生成目录此前漂移）。
