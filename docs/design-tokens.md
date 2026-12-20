# 设计令牌速查表

本文面向 Web、TUI、VS Code 等多端的界面实现，说明当前可用的语义令牌与密度档位。目标是让各端在不复制样式细节的前提下，对齐颜色、字号、圆角与间距。

## 颜色语义

- 背景与前景：`background`、`foreground` 用于页面底色与正文。
- 卡片与浮层：`card`、`popover` 用于内容卡与浮动面板，浮层可叠加 `shadow-popover`。
- 主次操作：`primary` 用于默认强调按钮，`secondary`、`accent` 用于弱强调与悬停。
- 状态色：`success`、`warning`、`destructive`、`info`、`running` 分别表达成功、警告、危险、信息与运行中。画布中的执行色统一经由展示模型的正规化函数映射，不直接写死色值。
- 品牌色：`brand` 仅用于品牌锚点，例如主 Run 按钮、空状态图标与关键入口，不用于大面积背景。
- 边界与输入：`border`、`input`、`ring` 用于分割线、输入边框与焦点环。
- 侧栏：`sidebar` 系列用于导航底色与激活态。
- 交互选中：`state-hover`、`state-selected`、`state-selected-inactive` 分别用于悬停、激活选中与失焦选中；`state-selected-inactive` 由自定义主题令牌白名单覆盖。IDE 的 Monaco 主题由这些令牌实时换算，语法色沿用 `code-*` 系列，编辑器与全局主题保持一致。
- 图表：`chart-1` 至 `chart-5` 用于指标与分析图表。
- 终端：`ansi-*` 系列用于渲染 shell 输出，亮色与暗色两套。
- 代码：`code-keyword`、`code-string`、`code-comment`、`code-number`、`code-function`、`code-type` 用于语法高亮。
- 差异色：`diff-add`、`diff-change`、`diff-delete` 表达新增、修改与删除，供编辑器行号格子与缩略图滚动条共用，编辑器按当前主题换算为十六进制。

明暗两套主题分别在 `:root` 与 `.dark` 下定义，token 均以 HSL 通道存储，便于叠加透明度。

## 字号与密度

- 字号档：`text-heading`、`text-title`、`text-body`、`text-caption`、`text-small`、`text-micro`，均随 `font-scale` 缩放。
- 密度档：`compact`、`default`、`comfortable` 三档，分别调整 `font-scale` 与 `space-scale`（间距与控件高度）。偏好保存在本地并在首屏前应用，避免闪烁。
- 画布字号：`canvas-node-font-size`、`canvas-edge-font-size` 随界面字号流动，缩放补偿由 `canvas-zoom-compensation` 在运行时写入。
- 内容宽度：`content-max-width` 约束列表页居中宽度，画布路由保持全幅；`layout-content-min` 是三列布局主内容列的硬下限（480px），列预算 `src/lib/layout/columns-budget.ts` 以此决定检查器压缩、检查器降级 Sheet 与侧栏折叠 Rail 的顺序，明暗两套取值相同（尺寸不随主题变化）。`chat-content-max-width`（48rem）是聊天阅读宽度轴：会话正文、欢迎屏与 Composer 输入区共享同一列宽，经 `--spacing-chat-content` 映射为 `max-w-chat-content` 工具类；`composer-dock-height` 是运行时令牌，由 `ChatComposerBar` 的 ResizeObserver 把 Composer 实际高度写入聊天列容器，Transcript 底部预留与尾部渐隐按它取值，聊天页之外保持 0px。
- 页面留白：`page-pad` 用于横向留白，`page-pad-y` 用于纵向节奏；`card-pad` 用于卡片内边距，三者均随 `space-scale` 缩放。
- 控件高度：`control-h-sm`、`control-h-md`、`control-h-lg` 固定三档控件高度，`nav-row-h` 约束导航行高。
- 图标刻度：四档语义尺寸 `xs`、`sm`、`md`、`lg` 分别对应 12、14、16、20 像素，由 `src/lib/ui/icons/sizes.ts` 定义；图标与图标按钮默认接受语义名，仅画布等运行期测量场景才写像素数字。

## 圆角与阴影

- 圆角：`radius-sm`、`radius-md`、`radius-lg`、`radius-xl` 由基础 `radius` 与密度派生。
- 阴影：`shadow-card` 用于内容卡，`shadow-frost` 用于固定铬与毛玻璃，`shadow-island` 用于常驻工作台面板（侧栏、编辑区、终端），`shadow-popover` 用于瞬时浮层。所有阴影共用 `shadow-tint` 作为投影色，避免各档阴影色相不一致。
- 表面工具类：`surface` 用于内容卡（背景、边框、圆角、`shadow-card`），`surface-island` 用于常驻工作台面板，`surface-float` 用于瞬时浮层。组件不得再手写 `rounded-lg border border-border bg-card` 这类组合。
- 微型原子：`Chip`（类名构造函数 `chipClass`，含常规、警告、危险三种语气与等宽开关）承载状态类微型标记，`Kbd`（`kbdClass`）承载键位提示；调用点不得再手写细边框加极小字号的组合或裸键帽元素。
- 动效时长：速度阶梯三档 `motion-fast`（150ms）、`motion-normal`（200ms）、`motion-slow`（300ms）；语义名 `motion-pop`、`motion-panel`、`motion-toast` 分别映射 fast/normal/slow，统一浮层弹出、面板进入与提示进入的节奏。时长与主题无关，单一 `:root` 值同时服务明暗两套主题。缓动约定：进入动画 ease-out（位移变换优先 `ease-out-expo`，纯淡入用 `ease-standard`），退出动画 ease-in；循环动画（脉冲点、骨架屏）不取三档，保留各自周期。减少动效偏好下全部经 0.01ms 钳制降级为瞬时。

## 层级与差异色

- 层级阶梯：`z-canvas`（画布内层、吸顶表头、尺寸手柄）、`z-canvas-float`（画布内浮层提示）、`z-workbench`（工作台内嵌面板与移动端覆盖）、`z-scrim`（遮罩）、`z-overlay`（对话框、抽屉、菜单、全屏快速选择、图片灯箱）、`z-tooltip`（工具提示，单列一层以盖过对话框）、`z-toast`（轻提示与全屏聚焦层）。阶梯值由 `--z-*` 令牌定义，工具类在 `app.css` 中翻译；不得再写裸层级数字。
- 差异色：`--diff-add`、`--diff-change`、`--diff-delete` 在明暗两套主题下各有一组值，行号格子与编辑器缩略图共用同一份来源。

## 使用原则

- 优先使用语义 token，禁止在组件内写死色值。
- 品牌色只做锚点，不做状态色替代。
- 新增多端复用组件时，先查本表，再考虑新增 token；新增 token 必须同时给出明暗两套值。
- 画布相关的颜色必须经由展示模型的正规化入口，保持服务端渲染与测试的回退一致。
