# Web 前端总览

> 范围：`apps/web-app`（Modular Agent Framework 的 Web 前端，npm workspace 成员）
> 状态：基于当前代码的静态分析

`apps/web-app` 是框架唯一的人机交互面：全高终端页承载 TUI 程序（含 lazygit），IDE 页承载轻量文件树、编辑器与内嵌终端，Git 页承载仓库工作台，知识库页承载索引检查、source 同步与检索预览。终端一律经由 PTY 持久会话走透明字节管道，前端只做渲染与键位归属，不接管应用自身的模式设置。

## 终端键位总则

浏览器保留键是唯一的硬顶：页面要么收不到事件，要么拦截无效，只能由用户侧键位重映射绕开。其余按键一律归终端所有，应用内快捷键在终端聚焦时主动豁免，不与终端争键。

## 文档索引

| 文档 | 内容 |
|------|------|
| [01-browser-reserved-keys 浏览器保留键清单与替换建议](./01-browser-reserved-keys.md) | 三档保留键清单、与 lazygit 缺省键位的冲突对照、重映射原则与建议、用户自定义禁区 |
| [02-rag 知识库界面](./02-rag.md) | `/rag` 页面结构、服务层与错误语义、预览固件、工具引用展示 |
| [03-git-key-bindings Git 按键绑定清单与 lazygit 对照](./03-git-key-bindings.md) | Git 页面当前按键清单、直达映射、与 lazygit 的差异取舍 |
