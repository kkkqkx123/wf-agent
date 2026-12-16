# 输入框选区与复制补齐方案

范围：全量 TUI 输入框（`crates/app/tui/tui-components/src/composer.rs`、`crates/app/cli/wf-tui/src/interactive`、`crates/app/cli/wf-tui/src/tui`）、mini 输入框（`crates/app/cli/wf-mini/src/editor`）、共享粘贴净化（`crates/app/cli/wf-cli-shared/src/paste_paths.rs`）。Web 输入框维持原生 textarea 行为：浏览器已覆盖文本选区复制/剪切/粘贴与图片字节粘贴，本轮不改 Web 选区语义，仅在验证时确认无回归。

背景：既有 `docs/plan/composer-clipboard.md` 已完成双通道粘贴、大粘贴折叠、图片路径 staging。但两个 Rust 输入框只有光标、没有选区，导致：草稿子串无法复制/剪切、粘贴不能替换选区、Shift+方向键在 TUI 被 transcript 选区占用、mini 无任何程序化复制出口、kill 类 删除（Ctrl+K/U/W）删完即弃没有 yank 回路。参照 `ref/opencode`：editor 自带 selection，Ctrl+C 在有编辑选区时优先复制、copy-on-select 不清选区、占位符复制时展开。本轮按依赖顺序依次完成，第一项不依赖后端纯状态逻辑先行，全部验证集中一次远程执行。

## 任务清单（按实施顺序）

### S1 共享粘贴净化

粘贴体进入任一 Rust 输入框前统一净化：CRLF/CR 归一保留，新增剥离 ANSI 转义序列与 C0 控制字符（换行与制表除外）。实现点在共享 `paste_paths` 的纯函数，TUI 与 mini 都调用它，不各写一份。净化后为空的粘贴由现有空粘贴回退读剪贴板逻辑接管，不在此改路由。

### S2 大粘贴占位符信息量与点击展开（TUI）

折叠占位符从 `[Pasted N]` 改为携带规模的形式 `[Pasted ~N lines]`（N 为行数），编号唯一性规则不变；mini 同步改同一标签形态。TUI 输入框点击落在占位符范围内（或光标进入该范围）时就地展开为全文并定位到展开末尾，展开后该部件退出旁表；复制整段时已有展开逻辑保持不变。点击折叠占位符的判定在交互层基于已有格子定位，不给渲染层加点击状态。

### S3 TUI 输入框选区模型与 kill/yank

为 `tui-components` 的 Composer 增加选区锚点状态，语义与编辑器惯例一致：

- Shift+Left/Right/Home/End/Up/Down 以当前光标为锚扩展选区；再次反向收缩到锚点时选区消失。普通方向键、Home/End 移动光标并清除选区。注意 transcript 键盘选区优先于输入框选区：已有 transcript 选区时 Shift 台 chord 仍归 transcript；无 transcript 选区时才落到输入框选区。
- 选区内的文本在渲染时以反显样式呈现，与 mention/附件的既有分层叠加不冲突。
- 输入字符、粘贴文本、Backspace、Delete 在有选区时先删除选区再执行原动作；选区删除复用既有语义单元判定边界，避免把半截 mention 引用留给用户。
- kill 回路：Ctrl+K（删至行尾）、Ctrl+U（删至行首，新增）、Ctrl+W/Alt+Backspace（删前一词）、Alt+D（删后一词）把删除文本存入 kill 缓冲；Ctrl+Y 在 kill 缓冲非空时 yank 入光标处，在空时**保持既有行为**（复制默认目标，即最后助手消息/代码块），不破坏现有 `/copy` 与配置。Ctrl+C 在有输入框选区时复制选区并展开其中的折叠占位符，不触发双击退出；Ctrl+X 剪切选区并入 kill 缓冲。
- 鼠标准确性：双击词时同时选中该词并复制，三击时选中整段并复制（选中范围可见，之后 Ctrl+X 可剪切）；单击拖选输入框本轮不做，拖动画仍归 transcript 选区。

### S4 mini 选区、kill/yank 与程序化复制出口

为 mini 的 EditorCore 增加与 S3 同义的选区锚点与 kill 缓冲，键位映射新增 Shift+方向/Home/End、Ctrl+X、Ctrl+Y。核心保持纯状态逻辑（不碰剪贴板与文件系统）：

- Ctrl+C：有选区时复制选区；无选区维持中断语义。
- Ctrl+X：剪切选区入 kill 缓冲；无选区时剪切整行入 kill 缓冲。
- Ctrl+Y：kill 缓冲非空时 yank；空时复制整行草稿（展开折叠占位符）到系统剪贴板——此为 mini 新增的复制出口，解决此前完全无程序化复制的问题。
- 复制写出在编辑循环层执行，复用共享写后端：本地工具优先，失败回退 OSC52 写到当前 prompt 输出流；结果以既有 notice 机制（回合后打印）反馈字数或失败原因，不引入新通知通道。
- 渲染：选区段以反显转义包裹，与既有 suggestion 灰显互不干扰；光标定位宽度计算不变。

### S5 mini 剪贴板读异步化

mini 当前 Ctrl+V / 空粘贴读剪贴板是同步阻塞事件循环（最坏多个候选工具的超时叠加）。改为与 TUI 同义的异步模式：发起时快照当前行内容，检测期间继续编辑、仅渲染不插入；完成后校验期间未编辑才插入，校验失败丢弃并给 notice；读期间重复 Ctrl+V 只提示进行中。图片字节与文本都走同一完成回调，stage 逻辑不变。

### S6 不做项与理由

- Web 大粘贴折叠：原生 textarea 滚动可承载全文，折叠收益低且会改变浏览器原生撤销语义，维持现状（与既有方案 K4 的判断一致）。
- 非图片文件路径粘贴 staging：展开到任意文件需 TUI/mini 的附件载荷模型与字节预算同步扩展，超出本轮选区主线；图片路径与 `data:image` 行为保持不变。
- 输入框内鼠标拖选（TUI）：拖动画在会话屏已被 transcript 选区占用，强行分区判定误触率高；键盘选区与双击/三击选区覆盖主要场景。

## 完成记录

S1–S5 已依次实施：共享粘贴净化与占位符标签、TUI 点击展开、TUI 与 mini 的选区模型及 kill/yank、mini 程序化复制出口与异步剪贴板读。验证在 devs 服务器执行一次集中测试（`wf-cli-shared`、`tui-components`、`wf-mini`、`wf-tui` 四个包，含新增单元测试），结果全绿；改动文件已单独 rustfmt 并同步。S6 不做项维持原判。

## 验证策略

所有改动完成后集中验证一次，禁止按任务逐次全量编译。Rust 侧同步到 devs 服务器执行受影响 crate 的 `cargo check` 与单元测试（`tui-components`、`wf-tui`、`wf-mini`、`wf-cli-shared`），输出先重定向文件再阅读。新增纯逻辑测试：粘贴净化（ANSI/控制字符剥离、换行保留）、选区扩展/收缩/替换删除、kill 后 yank、占位符展开定位、mini 选区复制文本取值。既有测试若因占位符标签形态变化断言失败，同步更新断言而非放宽逻辑。
