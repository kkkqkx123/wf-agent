# 桌面端 GPUI 迁移设计与功能清单

> 状态：设计稿
> 参考基线：`https://github.com/kkkqkx123/gpui-kit`（浅克隆，含全部 submodule）
> 对照对象：`apps/web-app`（SvelteKit 5 + Tailwind 4 + Monaco + xterm + Cytoscape）
> 目标：用 GPUI 实现与 Web 端大致对齐的原生桌面工作台；不追求像素级一致，不保留 Web 运行时。

## 0. 结论与范围

1. 桌面端以 **gpui-kit（主体为 longbridge 的 gpui-component，现统一为 gpui-kit）** 为 UI 基座，使用其 `0.11.0` 版本线与精确固定的 `gpui-pre = 0.3.14` 快照。
2. 五个 submodule 分别补齐组合图、系统托盘、全局热键、图像处理、开机自启：
   - `crates/compograph`：petgraph + 自研布局/渲染/交互的图可视化，替代 Cytoscape。
   - `crates/tray`：macOS / Windows / Linux 原生托盘与菜单。
   - `crates/global-hotkey`：系统级全局快捷键。
   - `crates/gpui-image`：图片解码、变换、缓存与显示。
   - `crates/autostart`：登录启动注册。
3. 代码高亮统一改为 **tree-sitter**，替换 Shiki；语言覆盖按需开启 feature，不要求与前端 token 级完全一致。
4. 编辑器、LSP、终端采用 **Zed 风格**：
   - 编辑器基于 gpui-base 的 `EditorState` / display map / decorations；
   - LSP 使用 `lsp-types` + stdio JSON-RPC 自建客户端；
   - 终端使用 `alacritty_terminal`（VT）+ `portable-pty`（进程），自绘 GPUI 终端元素。
5. 页面按 `apps/web-app/src/routes` 的 16 个路由逐一迁移，布局与信息架构大致对齐；Web 端重型组件不做等价移植，改用原生实现或明确降级。

非目标：

- 不嵌入 Monaco / xterm.js / Cytoscape / Shiki / markstream-svelte。
- 不追求与 Web 端逐像素、逐 token 一致。
- 不在第一阶段实现 Office/PDF 的完整原生预览与浏览器自动化视图。
- 不在第一阶段实现多窗口、插件市场、远程协同编辑。

## 1. 参考基线与依赖锁定

### 1.1 版本基线

| 项 | 版本/位置 |
|---|---|
| gpui-kit 主体 | `crates/kit`、`crates/base`、`crates/component`、`crates/assets`，`0.11.0` |
| GPUI 快照 | `gpui-pre = 0.3.14`、`gpui-pre-platform = 0.3.14`、`gpui-pre-macros = 0.3.14` |
| compograph | submodule，`cg-types` / `cg-graph` / `cg-layout` / `cg-render` / `cg-interact` / `host-gpui` 等，`0.1.0` |
| tray | submodule，`tray-core` + `tray-host-gpui` |
| global-hotkey | submodule，`global-hotkey-core` + `global-hotkey-host-gpui` |
| gpui-image | submodule，`gpui-image-core` + `gpui-image` |
| autostart | submodule，`autostart-core` + `autostart-host-gpui` |
| 项目工具链 | 工作区 `stable`；gpui-kit 为 edition 2024，依赖侧可正常编译 |

### 1.2 锁定原则

- 桌面端以该 fork 的 commit 为基线，通过 **path 依赖 + 精确版本** 引入；升级时 gpui-kit 与五个 submodule 一起升级。
- 五个 submodule 的 `gpui-kit` / `gpui-fast` feature 必须与主应用的 GPUI flavor 一致；`gpui-pre` 与 `gpui-fast` 不可混用。
- compograph 是独立 workspace，不在 gpui-kit 的成员列表内；集成时使用其 `host-gpui`，并确保其 `gpui-pre = 0.3.14` 与主工程一致。
- CI 增加一条版本一致性检查：所有 submodule 的 `gpui-kit`、`gpui-pre`、`gpui-pre-platform` 必须指向同一组精确版本。

### 1.3 Feature 选择

- `component`、`assets`：默认开启。
- 桌面窗口后端：Linux 开启 `x11` 与 `wayland`；Windows/macOS 使用默认后端。
- `tree-sitter` + 逐语言 feature：先开启 Markdown、Rust、TypeScript/TSX、JavaScript、Python、JSON、TOML、YAML、Bash、HTML、CSS、SQL、Go、Java、C/C++，其余按需追加。
- `gpui-image`：默认开启 PNG/JPEG/GIF/WebP/BMP；TIFF/AVIF 按需开启。
- `gpui-webview`：默认不开启；仅在浏览器/Office 预览阶段评估后引入。
- `gpui-shell`：暂不引入，桌面端不需要 JS 扩展运行时。

## 2. 总体架构

### 2.1 进程与线程模型

```text
┌───────────────────────────────────────────────────────────────┐
│ GPUI 主线程（UI / 渲染 / 输入 / Entity）                       │
│  - 窗口、Dock、页面、命令面板、快捷键                          │
│  - 订阅 DomainEvent，更新 Entity 并 notify                     │
└───────────────┬───────────────────────────────┬───────────────┘
                │ flume / mpsc                    │ 原生回调桥
┌───────────────▼───────────────┐   ┌────────────▼───────────────┐
│ Tokio 后台运行时               │   │ 系统集成线程                │
│  - wf-api 内嵌 或 wf-client    │   │  - tray / global-hotkey     │
│  - SSE / 事件流 / PTY 字节     │   │  - autostart / 通知          │
│  - 图片解码 / 文件监听          │   │  - 单实例 / 深链             │
└───────────────┬───────────────┘   └────────────────────────────┘
                │ stdio JSON-RPC
┌───────────────▼───────────────┐
│ LSP 子进程（每语言/工作区）     │
└───────────────────────────────┘
```

关键点：

- GPUI 的 UI 状态只能在主线程读写；后台任务通过通道把结果送回，再用 `cx.spawn` / `AsyncApp::update` 落到 Entity。
- `wf-api` 是 tokio 异步接口，不能直接在 GPUI 执行器里阻塞；由独立 Tokio runtime 承载。
- PTY 原始字节、SSE 帧、图片解码、文件监听全部走后台线程，UI 只消费已规范化的事件。

### 2.2 Crate 划分

在 `crates/app/` 下新增 `desktop/` 分组，与 `cli/`、`tui/` 同级：

| Crate | 职责 |
|---|---|
| `desktop` | 二进制入口、窗口、Dock、页面装配、主题、偏好、托盘/热键/自启接线 |
| `desktop-data` | 后端适配层：内嵌 `wf-api` 与远程 `wf-client` 的统一接口、事件规范化、缓存与订阅 |
| `desktop-terminal` | PTY 会话管理、VT 解析、终端网格绘制、输入编码、选择/搜索/链接 |
| `desktop-editor` | tree-sitter 语言注册、LSP 客户端、编辑器扩展、diff 装饰、Git gutter |
| `desktop-graph` | 工作流定义到 compograph 的映射、富节点叠层、连线交互、布局选择 |

依赖方向保持严格 DAG：

```text
desktop-data ← desktop-terminal / desktop-editor / desktop-graph ← desktop
```

`desktop` 只做装配，不直接承载可复用逻辑；后续需要独立复用时可以再拆分。

### 2.3 后端适配

`desktop-data` 提供统一的后端门面，屏蔽内嵌与远程差异：

- 内嵌模式：启动 `wf-runtime`，构造 `ApiContext`，直接调用 `wf-api` 的领域函数。
- 远程模式：使用 `wf-client`（已生成 OpenAPI 客户端），走 HTTP + SSE，复用其 `ExecutionFrame` / `SystemFrame` 解码。
- 统一事件：以 `wf_types::events::ExecutionStreamEvent` 与各领域 DTO 为核心，补一层 `DomainEvent`：
  - 执行流事件、Agent 对话流事件；
  - 系统事件总线事件；
  - PTY 输出/退出；
  - 文件系统变化；
  - LSP 诊断/进度。

选择建议：

- 第一阶段默认 **内嵌模式**，减少本地端口、鉴权和进程管理成本；桌面端直接持有 `ApiContext`。
- 保留远程模式开关，复用前端已有的 Remote Servers 能力与 `wf-client` 的 SSH 隧道配置。
- 内嵌与远程共用同一套 UI Entity；后端差异只存在于 `desktop-data`。

### 2.4 状态与持久化

- 每个领域一个 Entity：会话、执行、工作区、终端、编辑器、Git、设置、通知。
- 页面级状态保留在页面 Entity 内，跨页面状态放在应用级 store；不引入全局可变单例。
- 持久化位置：平台配置目录（macOS `~/Library/Application Support`、Windows `%APPDATA%`、Linux `$XDG_CONFIG_HOME`）。
- 持久化内容：窗口位置/大小、Dock 布局、打开的标签、最近工作区、主题/字号/密度、快捷键绑定、桌面集成开关。
- 敏感信息：模型 API Key、远程令牌走系统钥匙串；不落明文配置。
- 布局保存复用 gpui-kit Dock 的可序列化状态；页面内分栏宽度单独保存。

### 2.5 主题与设计令牌

- 以 `apps/web-app/src/lib/ui/styles/tokens.css` 与 `docs/design-tokens.md` 为语义来源，建立 Rust 侧 `DesktopTheme`。
- 映射关系：
  - `background` / `foreground` / `card` / `popover` / `border` / `input` / `ring`
  - `primary` / `secondary` / `accent` / `muted` / `brand`
  - `success` / `warning` / `destructive` / `info` / `running`
  - `sidebar` 系列
  - `chart-1..5`
  - `ansi-*` 终端 16 色
  - 代码 token 角色（keyword/string/comment/number/function/type）
- 圆角、间距、字号、密度档位由主题派生；工作台页面使用紧凑档，管理页面使用默认档。
- 支持浅色、深色、跟随系统；自定义主题先支持 JSON 覆盖语义 token，不做完整 CSS 级扩展。

### 2.6 国际化

- gpui-kit 使用 `rust-i18n`；桌面端建立 `desktop-i18n` 资源，key 与 `apps/web-app/messages/fragments/*.json` 保持一致。
- 第一版可用脚本把现有英文分片转换为 Rust i18n 资源，中文分片随后补齐；禁止在 Rust 代码里硬编码可见文案。
- 日期、数字、时长格式统一走一个格式化模块，避免各页面各写一套。

## 3. Web 组件到 gpui-kit 的映射

| Web 能力/依赖 | 桌面实现 | 迁移方式 |
|---|---|---|
| AppShell / Sidebar / TopBar | `component::sidebar`、`toolbar`、`title_bar`、`status_bar`、`window_border` | 重写外壳；Dock 承载页面 |
| SplitView / ResizeHandle | `component::dock`、`resizable` | 用 Dock 的可拖拽分栏与标签组替代 |
| Tabs | `component::tab` | 直接使用，支持溢出/拖拽 |
| Dialog / Sheet / Drawer | `component::dialog`、`sheet` | 直接使用 |
| Dropdown / ContextMenu / MenuBar | `component::menu`、`native_menu` | 页面内菜单用 GPUI 菜单，窗口菜单用原生菜单 |
| Toast / Notification | `component::notification` + 系统通知 | 应用内 Toast + 桌面通知 |
| CommandPalette | `component::command` + Action/Keymap | 重写搜索源与命令注册 |
| Hotkeys | GPUI `Action` + `Keymap`；全局热键用 submodule | 保留现有快捷键目录与冲突检测 |
| Table / List / Tree / 虚拟滚动 | `component::table`、`list`、`tree`、`virtual_list` | 直接使用；列定义与行渲染重写 |
| Form / Input / Textarea / Select / Combobox / Switch / Slider / Date / Color | `component::form`、`input`、`select`、`combobox`、`switch`、`slider`、`calendar`、`color_picker` | 直接使用，补齐校验与错误态 |
| Markdown 流式渲染 | `component::text::TextView` / `TextViewState` | 重写消息渲染与增量追加 |
| 代码块高亮（Shiki） | `component::highlighter` + tree-sitter | 替换为 tree-sitter；语言别名映射 |
| Monaco 编辑器 | gpui-base `EditorState` + `component::input` | 重写编辑器页面；tree-sitter + LSP |
| Diff 视图 | `component::diff` | 直接使用；补 Git 行级装饰 |
| xterm 终端 | `desktop-terminal`（alacritty_terminal + portable-pty） | 自研终端元素；复用 wf-api PTY 会话 |
| Cytoscape 工作流图 | compograph + `desktop-graph` | 映射图数据；富节点叠层与连线交互自研 |
| 图表 / Insights | `component::chart`、`plot` | 折线/柱/面积/饼图直接用；热力图自绘 |
| 图片 / 附件 / 灯箱 | `gpui-image` + `component::attachment` | 解码/缩略图/缓存直接用；灯箱自研 |
| PDF / Office / 浏览器 | `gpui-webview`（实验）或系统打开 | 第二阶段评估；不作为首期阻塞项 |
| 语音输入 | `component::speech` | 可选，按平台能力接入 |
| 系统托盘 | `tray-host-gpui` | 直接使用 |
| 全局热键 | `global-hotkey-host-gpui` | 直接使用 |
| 开机自启 | `autostart-host-gpui` | 直接使用 |
| 无障碍 | gpui-kit AccessKit | 逐页补角色/名称/状态与键盘路径 |
| i18n | `rust-i18n` | 资源转换 + key 对齐 |

## 4. Submodule 专项分析

### 4.1 compograph（组合图 / 图可视化）

本体改造设计见 [compograph 工作流图增强设计](./compograph-workflow-enhancement-design.md)；本节只说明桌面端如何接入。

能力：

- L1：`StableGraph`、节点/边业务数据、坐标外挂、变更事件、JSON/DOT 导入导出、petgraph 算法桥（最短路、SCC、PageRank、MST、拓扑排序等）。
- L2：9 种布局，包括 presets、random、force-directed、grid、circle、breadth-first、concentric、radial、hierarchical，支持增量布局与后台收敛。
- L3：canvas 绘制、边直线/折线/贝塞尔/自环、箭头族、节点形状族、标签、相机平移缩放、点选/框选/悬停、空间索引、LOD、PNG 导出、复合节点。
- 交互：空白拖拽平移、滚轮/捏合缩放、节点拖拽、点选/多选、框选、悬停 tooltip。
- 宿主：`host-gpui` 提供 `GraphHub`、`LayoutDriver`、`graph_view` 与主题映射。

迁移方式：

- 工作流定义与执行图统一映射为 `GraphStore`；节点业务数据用应用侧 side table 保存（compograph 的 `NodeData` 目前只有 `label`）。
- 只读执行图先落地：节点/边形状 + 状态色 + 标签 + 点选跳转 Inspector + 布局切换。
- 可编辑工作流图第二阶段落地：
  - 节点卡片：在画布上叠加 GPUI 元素层（按相机变换定位），或扩展 `cg-render` 的绘制命令；优先叠层，避免 fork 内核。
  - 端口与连线：compograph 现有点选/拖拽/框选可复用，新增端口命中、连线预览、DAG 校验与增删边命令。
  - 撤销/重做：应用层命令栈，记录节点/边/坐标变化。
  - 布局：编辑态用 hierarchical / grid，执行态用 hierarchical / force；切换时使用其布局动画。
- 缺口：富节点内容、端口交互、边创建、迷你地图未内建；这些放在 `desktop-graph`，不回改 compograph 内核。

### 4.2 tray（系统托盘）

能力：

- `tray-core` 框架无关，`tray-host-gpui` 提供 GPUI 适配；菜单项可绑定 GPUI `Action` 或回调。
- macOS `NSStatusItem` + `NSMenu`；Windows `Shell_NotifyIcon` + `HMENU`；Linux `ksni` / StatusNotifierItem + `DBusMenu`。
- 平台不可用时 `is_available()` 返回 false，不阻塞启动。

迁移方式：

- 菜单：显示/隐藏主窗口、新建会话、最近执行、暂停/恢复当前执行、打开设置、退出。
- 行为：关闭窗口时可选最小化到托盘；托盘左键恢复窗口；菜单状态与主窗口 Entity 同步。
- Linux 注意：GNOME 需要 AppIndicator 扩展；无托盘时自动降级为普通窗口并提示。
- 单实例：配合本地 IPC（Unix socket / Windows named pipe）把第二次启动的深链转交给已有实例。

### 4.3 global-hotkey（全局热键）

能力：

- `global-hotkey-core` 包装跨平台全局热键；`global-hotkey-host-gpui` 把 OS 事件桥回 GPUI 主线程，支持 Action 与回调。
- macOS Carbon `RegisterEventHotKey`；Windows `RegisterHotKey`；Linux X11 `XGrabKey`，Wayland 走 XDG GlobalShortcuts portal 回退。
- 不可用时明确返回不可用，不挂起。

迁移方式：

- 默认提供“唤起主窗口”“新建会话”“快速提问”三个全局热键，均可在设置中修改/禁用。
- 设置页提供录制、冲突检测、平台可用性提示；与页面内快捷键目录分开管理。
- Linux 纯 Wayland 无 portal 时提示不可用；不要静默失败。

### 4.4 gpui-image（图像）

能力：

- 解码 PNG/JPEG/GIF/WebP/BMP，TIFF/AVIF 可选；SVG 直通 GPUI。
- 变换：resize、crop、rotate、flip、filter、thumbnail、auto_orient（仅 EXIF Orientation）。
- `ImageSource` 桥接、LRU 缓存、可选的 `Image` / `ImageFallback` 组件。

迁移方式：

- 附件缩略图、头像、Markdown 图片、图片灯箱统一走 `gpui-image`。
- 解码与缩放放后台线程，UI 只接收已就绪的 `ImageSource`。
- GIF 先按静态首帧处理；动画播放作为后续增强。
- 上传前压缩/尺寸预检：复用前端 `image-preflight` 的规则，在 Rust 侧实现同等限制。

### 4.5 autostart（开机自启）

能力：

- macOS `SMAppService`（macOS 13+），旧系统 `LaunchAgent`；Windows `HKCU\...\Run` 或计划任务；Linux XDG autostart `.desktop`、systemd user unit、Flatpak portal。
- `autostart-core` 为 `Send + Sync`，`autostart-host-gpui` 做线程校验。

迁移方式：

- 设置页“启动与窗口”分区增加“开机启动”和“启动时最小化到托盘”。
- 展示 `RequiresApproval` 等平台状态，并提供跳转系统设置的提示。
- 与托盘、单实例联动：自启时默认隐藏窗口，仅保留托盘与全局热键。

## 5. 页面级迁移清单

### 5.1 路由总览

| 路由 | 桌面布局 | 主要复用 | 需要自研 | 数据来源 |
|---|---|---|---|---|
| `/chat` | 会话栏 + 会话树 + 消息区 + 输入区 + Inspector | `sidebar`、`tree`、`message_scroller`、`text`、`attachment`、`input` | 工具卡、推理块、交互卡、@提及、队列、锚点 | `wf-api::chat` / agent loop / conversation |
| `/checkpoints` | 标签页 + 时间线 + 文件历史 + 审批 | `tab`、`table`、`diff`、`dialog` | 检查点链视图、审批操作 | `wf-api::checkpoint` |
| `/dashboard` | 指标卡 + 最近执行 | `grid_layout`、`table`、`empty` | 少量指标卡组合 | `wf-api` dashboard/execution listing |
| `/events` | 三标签 + 实时流 + 过滤 | `tab`、`virtual_list`、`input`、`badge` | JSON 查看器、实时缓冲 | `wf-api::events` / EventBus |
| `/executions` | 列表/表格 + 指标 + 过滤 + 对比 | `table`、`form`、`dock` | 双栏对比、卡片视图 | `wf-api::execution_*` |
| `/executions/[id]` | 图 + 时间线 + 节点轨迹 + Inspector | `dock`、`tab`、`tree`、`compograph`、`diff` | 执行图映射、日志树、注解 | `wf-api::workflow` / `agent` / `audit` |
| `/git` | 变更列表 + Diff + 分支/提交 | `table`、`diff`、`menu`、`input` | 提交图、分支切换交互 | `wf-api::git` |
| `/ide` | 文件树 + 标签 + 编辑器 + 搜索/历史/终端 + 状态栏 | `tree`、`tab`、`editor`、`diff`、`status_bar`、`dock` | LSP 客户端、快速打开、大纲、Git gutter | `wf-api::fs` / `git` / `pty` + LSP |
| `/insights` | 图表 + 查询 + 结果表 | `chart`、`table`、`form` | 热力图、查询编辑器、导出 | `wf-api::query` / analysis |
| `/rag` | 统计 + 源列表 + 摄入 | `table`、`form`、`progress` | 少量状态展示 | `wf-api::rag` / `rag_source` |
| `/resources` | 标签 + 工具/技能/后端/鉴权 | `tab`、`table`、`switch`、`badge` | 登录态展示 | `wf-api` resources / auth |
| `/settings` | 分区导航 + 表单 | `setting`、`form`、`input`、`switch`、`slider`、`kbd` | 快捷键录制、主题编辑、桌面分区 | `wf-api::config` / 本地偏好 |
| `/templates` | 列表 + 创建/导入 | `table`、`dialog`、`form` | 模板卡片、拓扑预览 | `wf-api::template` / definition |
| `/templates/[kind]/[id]` | 编辑器 + 版本 + 能力 + 拓扑 | `dock`、`tab`、`editor`、`compograph` | 模板编辑表单、版本差异 | `wf-api::template` |
| `/terminal` | 多标签/分屏终端 | `tab`、`dock` | 终端元素、会话管理 | `wf-api::pty` |
| `/triggers` | 记录表 + Hook + 派发 | `table`、`form`、`input` | JSON 负载编辑器 | `wf-api::trigger` |

### 5.2 对话工作台

布局：

- 左侧会话栏（可折叠）+ 会话树栏 + 中间消息区 + 底部输入区 + 右侧 Inspector。
- 使用 Dock 组织右侧 Inspector，允许拖出/停靠；会话栏与树栏用 `resizable` 控制宽度。

消息区：

- `MessageScroller` 虚拟列表承载消息；尾部跟随模式用于流式输出。
- 每条消息内部用 `TextViewState` 增量 Markdown；代码块走 tree-sitter；工具调用、推理、交互卡是独立行渲染器。
- 锚点/跳转：维护消息索引到虚拟行号的映射；滚动到指定消息时先定位行，再等待该行挂载后精确定位。
- 流式节流：后台按帧合并 token，避免每个 token 触发一次完整重排；未闭合代码围栏按纯文本降级，闭合后再高亮。

输入区：

- 文本输入使用 `input::Textarea` 或自定义 `InputState`；@提及、/命令、模型/Agent/工作流选择器用弹出层。
- 附件、图片粘贴、拖放、队列、停止/续写、全屏编辑按现有交互迁移。
- IME：使用 GPUI 输入法事件，不在输入过程中做破坏性重排。

Inspector：会话元信息、上下文用量、执行摘要、检查点、工具统计。

### 5.3 执行与工作流

执行列表：

- 表格/卡片双视图、状态过滤、时间范围、引擎类型过滤、版本过滤、指标卡。
- 对比模式：左右两个 Inspector 并排，差异高亮。

执行详情：

- 顶部紧凑工具条：状态、重跑、追加、转 Steering、派发、附加、复制。
- 主区：执行图（compograph，只读）+ 时间线 + 节点轨迹 + 日志树 + Inspector 标签页。
- 运行中节点：状态色 + 脉冲动效；选中节点联动 Inspector 与节点轨迹。
- 事件订阅：执行流事件驱动图与时间线增量更新，断线重连后按执行 ID 重放/补齐。

工作流编辑器（模板详情）：

- 画布 + 左侧节点面板 + 右侧属性面板 + 顶部工具条。
- 节点卡片叠层、端口、连线、DAG 校验、版本保存、试运行。
- 首期可以只做只读拓扑预览 + 表单编辑；图编辑作为后续阶段。

### 5.4 IDE

布局：

- 文件树侧栏（或 Dock 左栏）+ 编辑器标签组 + 右侧历史/大纲/终端 Dock + 底部状态栏。
- 支持预览标签、固定标签、拖拽排序、关闭/重开、diff 标签。

编辑器：

- 基于 gpui-base `EditorState`：多光标、选择、折叠、换行、搜索、诊断、语义 token。
- tree-sitter：语法高亮、折叠范围、结构选择、大纲提取；语言按文件扩展名与首行识别。
- LSP：补全、悬停、跳转定义、查找引用（若服务器支持）、代码操作、格式化、诊断；按工作区配置服务器命令。
- Git：行级 gutter、diff 标签、保存冲突提示。
- 快速打开：`Mod+P` 浮层，支持文件模糊匹配、`:行:列`、`>` 命令模式。
- 大纲：tree-sitter 提取 Markdown 标题与常见语言符号；无 LSP 时也可用。

搜索/替换：

- 文件内容搜索走 `wf-api::fs` 或本地 ripgrep 风格实现；结果列表/树两种视图；替换、排除、忽略规则后续补齐。

终端：

- 与 `/terminal` 共用 `desktop-terminal`；IDE 内作为底部/右侧 Dock。

### 5.5 Git

- 变更面板：未暂存/已暂存、ahead/behind、按文件分组。
- Diff：`component::diff`，支持并排、行内高亮、hunk 暂存、冲突标记。
- 分支切换、提交、推送、提交图、blame。
- 数据优先走 `wf-api::git`，保持与 Web 端同一套服务端行为；本地直连 git2 仅作为性能优化备选。

### 5.6 管理页面

- 仪表盘：指标卡 + 最近执行 + 快捷入口。
- 事件：实时流、依赖视图、操作视图、搜索过滤、清空确认、JSON 详情。
- 检查点：链、文件、审批三标签；文件历史 Diff 与恢复。
- RAG：统计、源列表、摄入、删除、集合/命名空间。
- 资源：工具、技能、后端、鉴权四类；开关与登录态。
- 模板：列表、搜索、导入、克隆；详情页编辑、版本、能力、拓扑。
- 触发器：触发记录表、Hook 列表、JSON 派发、清理。
- 洞察：查询构建、图表、结果表、导出。

这些页面以 `table`、`form`、`tab`、`dialog`、`chart` 为主，工作量集中在数据适配与少量自定义视图。

### 5.7 设置

分区与 Web 端对齐，并增加桌面子区：

- 通用：语言、通知、代理、数据目录、自动归档、更新。
- 外观：主题、字号、密度、代码预览、终端字体。
- 模型/Agent/MCP/技能/命令/自动化/Hook。
- 浏览器/计算机操作（桌面端先降级或隐藏）。
- 快捷键：录制、搜索、冲突检测、恢复默认。
- 工作区：忽略规则、文件搜索。
- 用量：配额、热力图、趋势。
- 远程：服务器、SSH、密钥。
- 备份与保留策略。
- 桌面：托盘、全局热键、开机自启、关闭行为、通知、单实例。

设置项变更即时应用（主题/字号/密度）或保存后应用（需要重启的项明确提示）。

## 6. 关键功能实现思路

### 6.1 流式 Markdown 与虚拟滚动

- `TextViewState::push_str` 增量追加；解析与布局在 UI 帧内合并，长文档按块缓存已完成段落。
- 流式期间对未闭合结构做容错：未闭合代码围栏按纯文本显示，表格未闭合时按段落显示。
- 消息列表与 Markdown 内部滚动分离：外层虚拟列表负责消息级滚动，内层 `TextView` 负责单条消息折行；禁止双重滚动抢占。
- 自动跟随只在用户位于底部时启用；用户上滚后显示“回到底部”按钮。

### 6.2 高亮（tree-sitter）

- 移除 Shiki 依赖；统一由 gpui-base 的 `InputHighlighter` 接缝供给样式区间。
- 组件层开启 `tree-sitter` 与语言 feature；Markdown 代码块通过语言别名映射到 tree-sitter 语言，未知语言回退纯文本。
- 编辑器与 Markdown 代码块共用同一套语言注册表与主题映射，避免两套高亮规则。
- 不要求与 Web 端 token 完全一致；以“可读、增量、不卡顿”为验收标准。
- 折叠、结构选择、大纲直接使用 tree-sitter 语法树，减少额外解析器。

### 6.3 编辑器与 LSP（Zed 风格）

- 编辑器状态：`EditorState` + display map（换行、折叠、内联装饰）；多光标与编辑命令复用 gpui-base。
- 语言服务：
  - `desktop-editor` 内实现 LSP 客户端：按工作区/语言启动服务器，stdio JSON-RPC，`initialize` / `didOpen` / `didChange` / 诊断 / 补全 / 悬停 / 定义 / 代码操作 / 格式化。
  - 文档同步采用增量编辑；诊断按文件缓存并在 gutter/状态栏汇总。
  - 服务器配置来自设置或项目配置；未配置时只提供 tree-sitter 能力。
- 大纲与引用：优先 LSP，缺省用 tree-sitter 符号查询。
- 大文件：按需加载/分块，避免一次性把超大文件全部送入高亮与 LSP；超过阈值降级为纯文本 + 行号。

### 6.4 终端（Zed 风格）

- 终端仿真：`alacritty_terminal` 负责 VT 解析、网格、滚动缓冲、选择与搜索；`portable-pty` 负责本地进程。
- 会话来源：
  - 内嵌模式优先复用 `wf-api::pty` 的会话注册/attach/写入能力，保持与 Web 端一致的“脱离后重挂”语义；
  - 纯本地临时终端可直接 `portable-pty`，不进入会话注册。
- 渲染：自定义 GPUI Element，按单元格绘制前景/背景/光标/选择；等宽字体与 ANSI 主题来自设计 token。
- 输入：键位编码、IME、括号粘贴、鼠标上报、resize；终端内快捷键优先级高于全局快捷键。
- 链接：OSC 8 超链接与 URL 识别，点击走系统浏览器。
- 搜索：终端内查找，结果高亮与跳转。
- 安全：命令执行仍受后端沙箱/审批策略约束，桌面端不绕过。

### 6.5 工作流图

- 数据映射：工作流定义节点/边 → `NodeData`/`EdgeData` + 应用侧 side table（类型、状态、端口、错误、耗时）。
- 布局：编辑态 hierarchical；执行态 hierarchical 或 force；大规模执行按 LOD 降级。
- 交互：
  - 只读：点选、框选、缩放、平移、悬停提示、双击折叠复合节点。
  - 编辑：节点拖拽、端口连线、删除、复制粘贴、撤销重做、DAG 校验、自动布局。
- 富节点：应用侧叠层绘制卡片（标题、图标、状态、指标、端口），命中测试与相机变换由 `desktop-graph` 统一处理；若叠层性能不足，再评估扩展 `cg-render` 的自定义节点内容。
- 导出：复用 compograph 的 PNG 导出；工作流定义仍走 JSON/TOML。

### 6.6 Git 与 Diff

- 变更列表与 Diff 使用 `component::diff`；并排/行内模式、hunk 折叠、语法高亮。
- 行级暂存、按 hunk 暂存、提交选中行；提交信息编辑用多行输入。
- 分支切换、ahead/behind、push、冲突解决、提交图。
- 数据层优先复用 `wf-api::git`，避免桌面端与 Web 端行为分叉。

### 6.7 图表与洞察

- 折线/柱/面积/饼/雷达/桑基直接用 `component::chart`；K 线用于耗时/配额趋势可选。
- 热力图、日历热力图用 `grid_layout` + 自定义单元格绘制。
- 查询编辑器用 `input` + 语法高亮；结果表用 `table`；导出 CSV/JSON。
- 大数据量结果分页或虚拟滚动，避免一次性渲染全部行。

### 6.8 图片、附件与语音

- 附件选择走系统文件对话框；拖放走窗口级 drop；粘贴图片走剪贴板读取。
- `gpui-image` 负责解码/缩放/缓存；缩略图在后台生成。
- 图片灯箱：缩放、平移、适应窗口、复制/保存。
- 语音输入按平台能力接入 `component::speech`，不可用时隐藏入口。

### 6.9 命令面板、快捷键与全局热键

- 命令面板统一索引：页面跳转、会话、执行、工作流、文件、设置项、IDE 命令。
- 快捷键：GPUI Action + Keymap；保留现有快捷键目录、冲突检测、用户覆盖与恢复默认。
- 全局热键：独立于页面快捷键；设置页展示平台可用性与冲突；终端聚焦时页面快捷键让位。
- 键位录制：捕获下一个组合键，校验保留键与冲突，写入偏好。

### 6.10 托盘、通知、开机自启、单实例、深链

- 托盘：显示/隐藏窗口、新建会话、最近执行、暂停/恢复、设置、退出。
- 通知：执行完成、需要审批、后台任务失败；应用内 Toast 与系统通知双通道。
- 开机自启：设置开关、启动时最小化；状态展示与系统设置跳转。
- 单实例：本地 IPC 转发第二次启动参数；深链（如 `wf://execution/<id>`）先落到单实例，再路由到页面。
- 关闭行为：可选退出、最小化到托盘、仅隐藏窗口；首次关闭时提示。

### 6.11 设置与偏好

- 使用 `component::setting` 组织分区与表单；每项有默认值、校验、说明与重置。
- 偏好变更走统一 store，持久化后通知相关 Entity 重绘/重建（主题、字体、密度、编辑器配置）。
- 需要重启的项（后端模式、LSP 路径）明确标注。
- 迁移 Web 端默认值，但桌面端可增加托盘/热键/自启/通知等分区。

### 6.12 预览与 WebView

- 第一阶段：图片、Markdown、代码、SVG、纯文本原生预览；PDF/Office/浏览器“用系统应用打开”或暂不提供。
- 第二阶段评估 `gpui-webview`（Wry）：
  - macOS WKWebView、Windows WebView2、Linux WebKitGTK；
  - Linux Wayland 不支持，需 XWayland；Windows 上 WebView 会覆盖 GPUI 浮层；
  - Linux 需要 X11 窗口模式；与 GPUI 浮层叠加仅在 `gpui-fast` 下可用。
- PDF 优先考虑原生渲染（pdfium 绑定）；Office 优先外部应用或服务端转换，避免把 WebView 作为唯一方案。

### 6.13 主题、i18n、无障碍

- 主题：语义 token 单一来源；compograph、终端、编辑器分别从 token 生成自己的主题，不各自维护色板。
- i18n：资源 key 与 Web 端对齐；新增文案必须中英同步；代码与日志只写英文。
- 无障碍：逐页补 AccessKit 角色/名称/状态/关系；键盘可完成主要流程；焦点陷阱、弹窗关闭、表格导航遵循 gpui-kit 既有行为。

## 7. 分阶段实施清单

### 阶段一：基线与技术验证

- [ ] 在 macOS / Windows / Linux 构建 gpui-kit 0.11.0 + 五个 submodule，确认版本一致。
- [ ] 跑通最小窗口、主题切换、AccessKit 检查。
- [ ] 验证 compograph demo：加载工作流图、布局切换、点选/框选/缩放。
- [ ] 验证编辑器示例：tree-sitter 高亮、折叠、LSP 补全/悬停/定义。
- [ ] 验证终端原型：PTY 启动、VT 输出、输入、resize、选择、粘贴。
- [ ] 验证托盘、全局热键、开机自启在三个平台的可用性与降级路径。
- [ ] 验证 `gpui-image` 解码/缩略图/缓存与图片粘贴。
- [ ] 输出验证记录与不通过项。

### 阶段二：应用骨架与数据层

- [ ] 新增 `crates/app/desktop` 及子 crate，接入工作区依赖与 CI。
- [ ] 实现 `desktop-data`：内嵌 `wf-api`、远程 `wf-client`、统一 `DomainEvent`。
- [ ] Tokio runtime 与 GPUI 主线程桥接；统一错误上报与日志。
- [ ] 应用外壳：标题栏、侧栏、状态栏、Dock、标签、可调分栏。
- [ ] 主题映射、字号/密度、浅色/深色/跟随系统。
- [ ] i18n 资源转换与语言切换。
- [ ] 偏好与布局持久化；最近工作区。
- [ ] 命令面板、快捷键注册、冲突检测。
- [ ] 单实例与深链基础。

### 阶段三：对话工作台

- [ ] 会话列表、会话树、消息虚拟列表。
- [ ] 流式 Markdown、代码块 tree-sitter 高亮、复制/折叠。
- [ ] 工具调用卡、推理块、交互审批卡、错误横幅。
- [ ] 输入区：@提及、/命令、模型/Agent/工作流选择、附件、图片粘贴、队列。
- [ ] 会话 Inspector、上下文用量、检查点摘要。
- [ ] 新建会话、切换会话、分支、重命名、归档。

### 阶段四：执行与工作流图

- [ ] 执行列表表格/卡片、过滤、指标、对比。
- [ ] 执行详情：图、时间线、节点轨迹、日志树、Inspector。
- [ ] 执行流实时更新与断线重连。
- [ ] compograph 映射、只读执行图、布局切换、状态色。
- [ ] 工作流模板拓扑预览。
- [ ] 可编辑工作流图：节点卡片叠层、端口、连线、DAG 校验、撤销重做。
- [ ] 检查点链、文件历史 Diff、审批。

### 阶段五：IDE 与 Git

- [ ] 文件树、标签、快速打开、大纲、状态栏。
- [ ] tree-sitter 高亮、折叠、结构选择。
- [ ] LSP 客户端：诊断、补全、悬停、定义、代码操作、格式化。
- [ ] Diff 标签、Git gutter、保存冲突。
- [ ] Git 变更面板、分支、提交、推送、提交图。
- [ ] 内容搜索/替换、忽略规则。
- [ ] 终端 Dock 与多会话。

### 阶段六：管理页面

- [ ] 仪表盘、事件、检查点、RAG、资源、模板、触发器、洞察。
- [ ] 设置全部分区，新增桌面分区。
- [ ] 表格/表单/图表/空态/错误态统一组件封装。
- [ ] 页面级实时订阅与刷新策略。

### 阶段七：桌面集成与打磨

- [ ] 托盘菜单与关闭行为。
- [ ] 全局热键与设置录制。
- [ ] 开机自启与启动最小化。
- [ ] 系统通知。
- [ ] 图片灯箱、附件预览、语音入口。
- [ ] 无障碍逐页检查。
- [ ] 主题/密度/字体全页面回归。
- [ ] 性能：启动、内存、流式渲染、长列表、图布局、终端吞吐。
- [ ] 打包：macOS notarization、Windows 安装包、Linux AppImage/deb/rpm。
- [ ] 自动更新（如需要）与崩溃上报。

## 8. 验收标准

- 三平台可构建、可启动；启动到首帧与空闲内存有基线记录。
- 16 个路由均有可用的桌面实现，核心流程不依赖 WebView。
- 对话流式渲染在长会话与高频 token 下不卡顿；消息跳转准确。
- 编辑器可打开大文件，tree-sitter 高亮与 LSP 诊断可用；LSP 不可用时明确降级。
- 终端可运行交互式程序（含 TUI），选择、粘贴、resize、搜索可用。
- 执行图可缩放/拖拽/点选/框选，运行中状态实时更新；工作流编辑可保存并校验 DAG。
- 托盘、全局热键、开机自启在支持平台可用，不支持平台有明确提示。
- 主题、字号、密度、语言切换即时生效；无障碍主要流程可键盘完成。
- 关键页面具备空态、加载态、错误态与重试。
- 版本一致性 CI 通过；`cargo clippy --all-targets --all-features` 通过。

## 9. 风险与对策

| 风险 | 影响 | 对策 |
|---|---|---|
| GPUI 快照 API 变动 | 升级成本高 | 精确锁定 `gpui-pre`；gpui-kit 与 submodule 同步升级；升级前跑全量回归 |
| submodule 版本漂移 | 类型不兼容 | CI 校验 `gpui-kit`/`gpui-pre` 版本一致；统一 flavor |
| compograph 富节点能力不足 | 工作流卡片的观感与交互受限 | 应用侧叠层优先；必要时向上游提交扩展；首期只读 |
| compograph 连线编辑缺失 | 工作流编辑体验不完整 | `desktop-graph` 自研端口/连线；分阶段交付 |
| LSP 客户端工作量大 | IDE 深度不足 | 首期只做诊断/补全/悬停/定义/格式化；按语言逐步接 |
| 终端仿真复杂 | 兼容性问题 | 采用 alacritty_terminal；先覆盖常见 shell 与 TUI；建立字符/序列回归集 |
| tree-sitter 语言/二进制膨胀 | 包体变大 | 按需语言 feature；首期限定常用语言；后续可做动态语言包 |
| WebView 平台限制 | PDF/Office/浏览器体验不一致 | 不作为首期核心；PDF 评估原生；Linux 明确 X11 限制 |
| Linux 托盘/全局热键限制 | 功能缺失 | 可用性探测与提示；Wayland portal 回退；文档说明 |
| GPU/驱动差异 | 启动失败或渲染异常 | CI 三平台构建；软件渲染 fallback 评估；启动诊断 |
| i18n 双份维护 | 文案漂移 | 统一 key 与转换脚本；CI 检查缺失 key |
| 许可与署名 | 合规风险 | gpui-kit 与 submodule 均为 Apache-2.0；保留 NOTICE；项目 GPL-3.0 兼容 |

## 10. 待决策项

1. 后端默认模式：内嵌 `wf-api` 还是本地 `wf-server` + `wf-client`；远程模式是否首期提供。
2. 编辑器范围：首期只做 tree-sitter + 基础导航，还是同时接入完整 LSP。
3. 工作流图：首期只读执行图，还是同时交付可编辑工作流图。
4. PDF/Office/浏览器：原生渲染、WebView、系统外部打开，三选一或组合。
5. 窗口模型：单主窗口 + Dock，还是需要多窗口/独立面板窗口。
6. 更新机制：是否首期接入自动更新与签名分发。
7. i18n：是否首期完成中英双语，还是先英文后补中文。
8. 快捷键策略：沿用 Web 端默认键位，还是采用更贴近 Zed/winc 的桌面键位并做迁移提示。
