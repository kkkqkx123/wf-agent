# 托管组件供给设计（component store）

> 日期：2026-12-06（决策更新）
> 基线：`wf-agent` `d53b247`；`code-context-engine` `c7ae027`；`ssh-wrapper` `e2694a5`（未改动）
> 对端：`code-context`（CCE，二进制 `cce`，工作区版本 0.1.0）、`ssh-wrapper`（CLI，v0.5.0）
> 范式样板：`transport/sidecar.rs`（进程监管）、`deploy/scripts/fetch-package.sh`（下载与校验手法）

本文回答一个问题：**要不要在现有 integration 之上再加一层"托管服务"，由 wf-server 管理自己依赖的外部可执行文件**。结论在前，论证与落地设计在后，不贴实现代码。

本轮相比初稿的四处决策更新：

* 三个仓库同属作者，**授权不再是障碍**；CCE 已整体迁到 Apache-2.0，仓库内残留的 GPL 声明属迁移未清干净，本轮补齐 `LICENSE` 并修正 README。
* **运行期安装纳入范围**：服务进程自己从公开 release 下载组件，不再要求"必须先跑部署脚本"。
* **分发渠道确定为 GitHub Releases**：匿名、直连、无鉴权；镜像只需保持同样的路径布局。
* **CCE 全局共享**：一台机器一个版本、一个进程，不做按工作区的版本隔离。

---

## 一、结论摘要

1. **要加，但不是加"托管服务"，而是补"物料供给"。** 现有 `transport/sidecar.rs` 已完整承担进程托管（拉起、就绪探测、退避重启、优雅停机、日志尾部、单实例锁），缺的是另一件事：**这个二进制从哪来、是不是我要的那个版本、能不能验**。再叠一个平行的"托管服务"会与 sidecar 抢同一份生命周期。
2. **落点是组件仓储 + 解析器 + 安装器**：固定目录布局、安装期校验、启动期解析成绝对路径、版本显式锚定、状态可观测。它不解析依赖、不支持版本范围、不做后台升级——**是仓储，不是包管理器**。
3. **安装有两个入口，同一份实现契约**：部署期由 `deploy/scripts/fetch-components.sh` 预置（离线、批量、镜像场景），运行期由服务进程在解析失败且配置允许时自行下载（`auto_install` + `component_version`）。两者写出的目录形状与 `install.json` 完全一致，可以互相接管。
4. **`code-context` 与 `ssh-wrapper` 共用一个仓储，传输方式保持各自现状**。前者继续走 `Managed` 回环 HTTP（sidecar 已就绪），后者继续"每次调用一个短命进程"；仓储只负责把"裸名经 PATH 查找"换成"已校验的绝对路径"。
5. **不建议把 ssh-wrapper 改成常驻 MCP 服务。** `mcp-serve http` 确实存在，但改成常驻会同时丢掉本仓的三层策略（连接白名单、同名代理的路径重写、工具目录的本地拥有权），并与它自带的 daemon 连接池形成两层池化；收益只有"省一次进程启动"，而该开销已被 daemon 摊掉。
6. **CCE 按机器全局使用**：一个仓储、一个版本、一个进程。版本是宿主机决策，不是工作区决策；工作区之间共享可执行文件，但索引数据仍各归各的数据目录。

---

## 二、现状基线

### 2.1 两条集成的形状不同

| 维度 | code-context（CCE） | ssh-wrapper（远端工具） |
|---|---|---|
| 传输 | HTTP over loopback，`TransportMode::{External, Managed}` | 每次调用一个短命子进程，`tool list/run --json` |
| 进程归属 | 托管模式由 `start_sidecar` 拉起并监管 | 无常驻进程；ssh-wrapper 自带 daemon 由其自行管理（空闲 180s 自退） |
| 二进制来源 | `managed_binary`，原默认 `cce-server`，裸名走 PATH | `binary`，默认 `ssh-wrapper`，裸名走 PATH |
| 缺料时的行为 | 终态 `Stopped`，不重试，提示配置 | `BinaryNotFound`，目录拉取失败即降级为"只有本地工具" |
| 已有校验 | 健康探测按子系统判定（`/api/health`） | 无；仅按 stdout 信封能否解码判断协议 |
| 数据/状态目录 | `{project}/.wf/code-context`，`runtime.lock` 独占 | 不在本仓 |

两条集成共用同一份不确定性：**"名字"而不是"已校验的路径"**。

### 2.2 现状暴露的四个具体问题

1. **裸名经 PATH 查找**：`SidecarSpec.program` 注释即写明"相对名走 PATH"，`resolve_program` 对裸名做 PATH 解析；`SshWrapperClient` 直接 `Command::new(binary)`。同一台机器上多个版本、容器镜像里的旧版、`~/.cargo/bin` 与 `/usr/local/bin` 打架，都会静默选中错误的那一个。
2. **版本无锚**：托管模式无法表达"我要 0.1.x"，只能"有什么用什么"。升级是隐式的：运维替换了 PATH 里的文件，下一次重启就换了版本，没有记录、没有校验、没有回退点。
3. **名称已经漂移**：本仓原默认 `managed_binary = "cce-server"`，而 CCE 的 `[[bin]]` 名是 `cce`、安装脚本落地的也是 `$BIN_DIR/cce`；`cce-server` 只是它的 **systemd 单元名**。默认值把"服务名"当成了"二进制名"，**默认配置指向一个不存在的文件**。这正是"依赖外部可执行文件"的典型事故形态。
4. **缺料不可自愈且信息不足**：sidecar 对"二进制缺失"直接终态（设计上正确：重试装不上文件），但提示只有"configure the service binary or install it"，没有告诉运维**哪个组件、哪个版本、期望放在哪**。ssh-wrapper 侧更松：目录拉取失败只 warn，模型看到的是"工具不存在"，根因埋在日志里。

---

## 三、问题定性：缺的不是"托管服务"，是"物料托管"

把"托管"拆成两件事，缺哪件一目了然：

| 能力 | 原状 | 判定 |
|---|---|---|
| 进程拉起与监管（启动、就绪、退避重启、优雅停机、日志尾部） | `transport/sidecar.rs` 完整具备 | 复用 |
| 单实例保护（数据目录独占锁） | `exclusive_lock` + `runtime.lock` | 复用 |
| 健康与可用性判定（按调用范围区分子系统） | `HealthReport` + `CallScope` | 复用 |
| 熔断与快速失败 | `transport/breaker.rs` | 复用 |
| **物料来源（从哪拿到二进制）** | 无：裸名 / 手工路径 | 本轮补齐 |
| **物料完整性（这个文件是不是我要的）** | 无 | 本轮补齐 |
| **版本锚定与切换（升级/回退）** | 无：靠替换 PATH 里的文件 | 本轮补齐 |
| **缺料时的可行动诊断（哪个组件、哪个版本、放哪）** | 只有一句泛化提示 | 本轮补齐 |
| **安装期与运行期的职责划分** | 无划分 | 本轮补齐 |

因此本次增量的正确形状是"仓储 + 解析 + 安装"，与 sidecar 是**串联**关系（先解析出绝对路径，再交给 `SidecarSpec`），不是并列关系。

**适用前提**：如果部署形态只有开发者本机、组件靠 `cargo install` 或仓库内构建，那么 PATH + 文档就够，本文的大部分收益不成立。组件层的收益随三个变量的乘积增长：装机数量、运维对"同名不同版本"的辨识能力缺口、需要托管的组件个数。当前已经有两个组件，且第二个（CCE）恰好是"名字与版本都容易错"的重资产，因此判定为**值得做，但按最小形状做**。

---

## 四、方案取舍

| 备选 | 做法 | 确定性收益 | 成本/代价 | 结论 |
|---|---|---|---|---|
| A. 维持现状 + 文档要求手工安装 | 只补文档与错误文案 | 低：版本仍不可验，换机器仍可能选错 | 最低 | 不足，作为兜底而非方案 |
| B. 组件仓储 + 解析 + 安装（本文） | 固定目录、安装标记、解析成绝对路径、版本锚定、双入口安装 | **高**：路径、版本、完整性三件事同时可验 | 中：一个模块 + 一个部署脚本 | **采用** |
| C. 把两个组件都改成常驻托管服务 | ssh-wrapper 走 `mcp-serve http` 常驻 | 中：省进程启动、配置集中 | 高：丢策略层、双层池化、故障面转移到宿主 | 否（见 4.1） |
| D. 容器化组件（podman/docker） | 每个组件一个容器 | 高：环境完全固化 | 高：目标装机环境未必有容器运行时，镜像体积与运维门槛陡增 | 否，作为部署侧替代选项记录 |
| E. 运行期自动下载 | 启动时缺失即联网拉取 | 高：装机即自愈，无需预置 | 中：把"缺料"变成"启动时依赖外网"；离线场景仍需预置 | **采用，但严格受限**（见 5.5） |
| F. 直接把 CCE 打进 wf-agent 发行包 | 一个包内自带两个二进制 | 高 | 中：平台矩阵 × 体积 × 升级节奏；授权已无障碍 | 暂不默认，保留为离线包选项 |

### 4.1 为什么 ssh-wrapper 不改常驻 MCP

`ssh-wrapper` 已具备回环限定的 `mcp-serve http`，技术上可被当作托管服务。但改常驻会付出三笔代价：

* **策略层错位**：本仓的 `[remote_tool]` 不只是转发，它还做连接白名单（`connection_allowlist`）、同名代理的路径重写（`proxy_remote_root` + `proxy_except`）、工具目录注册为原生工具并带刷新间隔。这些是 wf-agent 侧的产品语义，走 MCP 客户端后"同名覆盖本地工具"这一条无法表达。
* **双层池化**：ssh-wrapper 自带 daemon 做连接池，空闲 180s 自退。再套一个常驻 `mcp-serve`，等于在池外面再加一层生命周期与超时语义，两边超时要对齐，否则出现"外层还活着、内层已换连接"的错位。
* **故障面转移**：现在每次调用是独立进程，`kill_on_drop` 保证超时即回收，一个卡死的 SSH 会话污染不到宿主。改常驻后，卡死发生在宿主进程的邻居进程里，只能靠外层超时兜底。

收益侧只有"少一次进程启动"，而该开销已被 daemon 摊薄。**结论：ssh-wrapper 保持命令行走廊，组件层只负责路径与版本。**

---

## 五、设计

### 5.1 分层与边界

| 层 | 位置 | 职责 | 明确不做 |
|---|---|---|---|
| 仓储层 | `wf-integration/src/component/store.rs` | 目录布局、安装标记读写、指针切换、校验、GC | 不联网、不解析依赖、不判断"这个版本能不能用" |
| 解析层 | `component/resolve.rs` | 按"配置显式路径 → 仓储 → PATH"给出绝对路径与来源标签 | 不启动进程、不碰传输 |
| 安装层 | `component/install.rs` | 下载 release 资产、校验、解包、落位、切换指针 | 不做版本范围、不做后台更新 |
| 适配层 | `code_context` / `remote_tool` / runtime bootstrap | 把解析结果塞进 `SidecarSpec` 或 `Command`，做各自的前置检查 | 不认识仓储目录结构 |

依赖方向不变：`wf-integration` 仍是 infra 叶子，新增模块只用 workspace 已有的 `sha2`/`hex`/`flate2`，并为归档解包新增 `tar`（rust-lang 维护），不引入新的本地 crate 依赖。

### 5.2 仓储布局

根目录由环境变量或宿主默认决定（见 5.4），布局固定：

```
<root>/
  .lock                        # 安装/切换/GC 的互斥锁（create_new 语义）
  <component-id>/              # code-context | ssh-wrapper
    current.json               # {"version":"0.1.0"}，指针文件而非符号链接
    0.1.0/
      bin/<executable>
      install.json             # 安装标记
      LICENSE                  # 随组件携带的许可证副本
```

四条设计取舍：

* **用指针文件而不是符号链接**：Windows 创建符号链接需要额外权限；指针文件是纯数据，跨平台一致，也能被 `install.json` 的校验一并覆盖。
* **版本目录不可变**：安装 = 写新目录 + 原子改名；切换 = 重写指针；回退 = 指针指回旧目录。任何时刻磁盘上都有一份完整可用的旧版本。
* **`install.json` 是运行期唯一信任来源**：记录组件 id、版本、平台三元组、二进制相对路径、sha256、来源 URL、安装时间。运行期不读 `deploy/` 下的任何清单——部署目录在装机后可能不存在，而安装标记必然与被安装的文件在一起。
* **id 与版本都是受限路径段**：id 只允许小写字母、数字与连字符，版本只允许字母数字与 `. - _ +`，杜绝 `../` 逃逸。

### 5.3 解析顺序与失败语义

顺序固定，每一跳都有明确的来源标签，不允许静默跨越：

| 顺序 | 来源 | 命中条件 | 未命中的行为 |
|---|---|---|---|
| 1 | 配置显式绝对路径 | `managed_binary` / `binary` 是绝对路径且可执行 | 继续 |
| 2 | 仓储 | 指针（或钉住的版本）可读 + 二进制存在且可执行 + 可选校验通过 | 仅"缺失"继续；版本冲突、记录损坏、校验失败一律终止 |
| 3 | PATH 裸名 | 仅在未开启 `require_component` 时 | 终态失败 |

失败语义分四类，各自给不同的处置与文案（文案必须含组件 id、期望版本、仓储根、安装命令）：

| 情形 | 分类 | 处置 |
|---|---|---|
| 组件未安装（无目录/无指针） | 缺料 | 可自动安装；否则终态，附安装命令 |
| 声明版本与指针不符 | 版本冲突 | 默认终态，报出期望与实际，**不回退 PATH**；开启 `auto_install` 时改为安装钉住的版本后重新解析 |
| 校验和不符 | 完整性 | 终态，拒绝启动该组件，提示重装（可能是半拷贝或篡改） |
| 指针存在但二进制不可执行 | 缺料/损坏 | 终态，报权限与路径 |

**只有"缺失"允许跳到下一跳**，这是本轮最重要的语义收紧：初稿允许"任何存储层失败都回退 PATH"，那恰好会把"版本错了/文件坏了"伪装成"用了个别的版本"，与本层目的相反。

**回退到 PATH 必须留痕**：命中第 3 跳时打一条 warn，包含解析出的绝对路径与"建议改用仓储"的提示；托管部署可直接用 `require_component` 关闭该跳（fail-closed）。

### 5.4 配置面

不新增配置文件（`tools.toml` 的段白名单已收敛，加文件要动加载器，收益不足），在既有两个段里加同名键：

| 键 | 适用段 | 语义 |
|---|---|---|
| `component` | 两者 | 组件 id；缺省 `code-context` / `ssh-wrapper`，空串表示不使用仓储 |
| `component_version` | 两者 | 期望版本；缺省跟随 `current.json`；`auto_install` 时必须显式 |
| `require_component` | 两者 | 真 = 禁止回退 PATH |
| `auto_install` | 两者 | 真 = 钉住的版本不在场时由服务进程下载（含指针落后于钉住版本的升级场景） |

同时**收窄既有键的语义**：`managed_binary` / `binary` 降级为"显式路径覆盖"，裸名仍可用但只作为最后回退并告警（`AGENTS.md` 已声明不做向后兼容）。`managed_binary` 的默认值修正为 `cce`。

环境变量（走既有 `WF_<DOMAIN>_<KEY>` 约定，进 `deploy/env/wf-server.env.template`）：

| 变量 | 作用 | 默认 |
|---|---|---|
| `WF_COMPONENTS_ROOT` | 仓储根 | 个人：`$XDG_DATA_HOME/wf/components`，无则 `~/.local/share/wf/components`；托管服务由安装脚本在新建 env 文件时钉到 `$DATA_DIR/components`（既有 env 需手工补一行） |
| `WF_COMPONENT_BASE_URL` | 发布主机（保持 GitHub 路径布局） | `https://github.com` |
| `WF_COMPONENTS_VERIFY` | 启动期是否重算 sha256 | 关（安装期始终校验） |

**仓储根是宿主级而不是工作区级**：可执行文件在机器上只有一份，按工作区各放一份会立刻回到"同名不同版本"的老问题。把根放在 `$DATA_DIR` 下还有部署上的好处：托管单元的 `ReadWritePaths` 已含 `$DATA_DIR`，`ProtectSystem=strict` 下无需改 systemd 单元。

### 5.5 安装：部署期与运行期

**同一套落位步骤，两个触发入口**：

1. 取制品 → 校验（sha256 强制）→ 解包到 `<id>/.staging-<pid>-<ts>`；
2. 把可执行文件归一到 `bin/<name>`，写 `install.json`；
3. 原子改名为 `<id>/<version>`（版本目录不可变，已存在则视为幂等）；
4. 重写 `current.json`；
5. 任一步失败清空 staging，不留半成品。

三个触发场景：

* **部署期预置**：`fetch-components.sh` 以 root 落位并 `chown` 给服务用户。适合离线机房、批量装机、镜像烘焙。
* **运行期自愈**：服务启动时解析失败、且该段配置了 `auto_install` + `component_version`，就在进程内下载并安装，然后重新解析。这里的"失败"限定为**物料不在场**：组件没装，或指针指着的版本不是钉住的版本（升级）。完整性失败、记录损坏不会触发下载，直接报错。这就是"运行期安装"的完整含义：**服务自己补料，不依赖运维先跑脚本**。
* **手工运维**：直接调脚本装指定版本，或改指针回退。

限制（有意为之）：

* **不做后台自动更新**：只在启动解析时补缺，不在运行中轮询 release，也不会因为远端发了新版就换二进制。
* **不做热切换**：安装只写新目录并改指针，**不杀正在运行的旧进程**。换版本由"重启服务"承接；Unix 上旧进程继续持有旧 inode，不会被半途替换。
* **不改写系统目录**：安装位置是服务自己拥有的数据目录，不碰 `/usr`，也不以 root 运行服务进程。
* **校验不可关**：缺失 `.sha256` 视为失败；只有部署脚本提供 `--allow-missing-checksum` 这一显式逃生口，运行期安装没有该开关。
* **单一写入者**：`.lock` 用 `create_new` 语义；锁超过 30 分钟视为安装器已死并允许接管，避免一次崩溃永久锁死仓储。

**为什么现在可以接受运行期下载**：初稿把"运行期联网"整体否掉，理由是"把确定性换成外网依赖"。但确定性的来源不是"禁止下载"，而是**钉住版本 + 强制校验 + 失败可见**。当三件事都成立时，下载只是获取物料的手段；反过来，禁止下载并不能阻止运维从别处拷一个来路不明的二进制。真正要避免的是"启动时静默拿最新版"，这一点由 `auto_install` 必须配 `component_version` 直接堵死。离线部署仍然预置，运行期安装只是可选项而非默认路径。

### 5.6 分发：GitHub Releases

制品发布在各自项目的 release 页，匿名直连，不读任何 token：

```
<base>/<owner>/<repo>/releases/download/v<version>/<component>-<version>-<os>-<arch>.tar.gz
<base>/<owner>/<repo>/releases/download/v<version>/<component>-<version>-<os>-<arch>.tar.gz.sha256
```

* `base` 默认 `https://github.com`；镜像只要复刻同样的路径布局即可，服务端与脚本都不需要额外配置。
* 组件与仓库的映射写在代码里的发布描述符中（`code-context` → `kkkqkx123/code-context-engine`，`ssh-wrapper` → `kkkqkx123/ssh-wrapper`），不在运行期读外部清单。
* 平台标签用 `<os>-<arch>`（如 `linux-x86_64`），由编译期常量决定，不做运行期探测猜测。
* 资产下载走直接 URL，不调用 GitHub API，因此不受匿名 API 限流影响；重定向由 HTTP 客户端自行跟随。
* 运行期安装只支持 `http(s)`；离线目录用脚本的 `--from-dir`（不经过网络，也不经过服务进程）。

### 5.7 与两条传输的衔接

`code-context`（复用既有链路，只换解析来源）：

* 引导期顺序变为：解析组件（含可选自动安装）→ 得到绝对路径 → 照旧建数据目录、写服务端配置、抢 `runtime.lock` → `start_sidecar`。
* `SidecarSpec.program` 从此只接受绝对路径，"二进制缺失"的终态文案带组件 id、版本与安装命令。
* **CCE 全局共享一个进程**：`wf-server` 每个进程只有一个 runtime、一个 code-context 服务、一个托管 CCE；多目录请求不会按目录再拉一个 CCE。组件层因此**不做按工作区的版本隔离**：一台机器一个版本，换版本是宿主级动作。索引数据仍在配置的 workspace 根的 `.wf/code-context` 下，共享的是可执行文件，不是数据。
* 配置变更需要换二进制时，走既有的"停旧起新"路径（`reconfigure_code_context`，目前仅由测试/未来管理入口触发），重解析后按新路径启动。

`ssh-wrapper`（传输不动，加前置检查）：

* 解析出绝对路径后照旧按次调用；`config.binary` 被替换为绝对路径，`Command::new` 不再做 PATH 查找。
* 新增一次**启动期前置检查**：仅当配置钉了版本时执行 `--version` 并比对。ssh-wrapper 输出裸版本号（如 `0.5.0`），解析时去掉可选的程序名前缀与 `v` 前缀。
* 检查失败不阻塞启动：warn + 不注册远端工具（与既有"目录拉取失败即降级"一致），但把根因写清（组件缺失 / 版本不符 / 探测失败），而不是让模型去猜。
* CCE 不做线上版本握手：它的 `/api/config` 不回版本，也没有 `/version` 端点；但托管模式下"由我们解析出绝对路径、由我们拉起"本身就是版本证明。

### 5.8 可观测性

* 引导期一行结构化 info：组件 id、请求版本、解析版本、来源（`config`/`store`/`path`）、绝对路径、是否校验。
* 状态对象扩展一节 `component`，与既有 `sidecar` 并列（两者回答两个不同问题：进程在不在、物料对不对）。
* **不需要新路由**：`GET /api/v1/system/code-context` 已把 `CodeContextStatus` 整体嵌进返回体，且响应声明为 `serde_json::Value`，扩字段即可被运维看到，不牵动 OpenAPI 快照与前端客户端。远端工具侧暂不单独开面板，引导日志足够。
* 失败文案统一由 `ComponentError` 生成：缺料文案带组件 id、期望版本、仓储根与一条可直接执行的 `fetch-components.sh` 命令；版本冲突、校验失败、二进制损坏则给出期望值与实际值以及处置建议。

### 5.9 安全与合规

* **授权已澄清**：`wf-agent` 为 GPL-3.0，`ssh-wrapper` 为 MIT，`code-context-engine` 已整体迁移到 Apache-2.0（本轮补齐 `LICENSE`，并修正 README 的中英文许可证段落）。三个仓库同属作者，因此"下载自有制品""随包分发"都不存在授权障碍；本轮仍不默认捆绑，理由只剩平台矩阵、体积与升级节奏。
* **校验和强制**：安装期必须验证 `.sha256`；启动期可选用 `WF_COMPONENTS_VERIFY` 再算一次。哈希按流式读取，不把百 MB 二进制读进内存。
* **不做管道安装**：不使用 `curl … | sh`，脚本只"下载 + 校验 + 解包 + 落位"。
* **路径约束**：id/版本受限、`install.json` 的二进制路径必须是版本目录内的相对路径、归档解包由 tar 库拒绝 `..` 逃逸。
* **不以 root 运行**：组件由服务用户拥有、目录 `0750`；安装脚本以 root 落地后 `chown` 给服务用户，服务进程自身只在 `auto_install` 时写自己的数据目录。
* **`noexec` 提醒**：若 `$DATA_DIR` 以 `noexec` 挂载，组件无法执行，属部署约束，README 已写明。
* **供应链后门最小化**：不做运行期自动更新、不做版本范围解析、`install.json` 记录来源 URL 便于事后审计；签名（minisign/ed25519）留作后续增强。

### 5.10 deploy 侧改动

新增 `deploy/scripts/fetch-components.sh`，与 `fetch-package.sh` 同风格（flag 驱动、严格校验、可离线）：

| 参数 | 语义 |
|---|---|
| `--component <id\|all>` | `code-context` / `ssh-wrapper` / `all` |
| `--version <v>` | 安装或卸载的版本 |
| `--root <dir>` | 仓储根（默认 `$WF_COMPONENTS_ROOT` 或 `/var/lib/wf/components`） |
| `--base-url <url>` | 发布主机覆盖（支持 `file://` 镜像） |
| `--from-dir <dir>` | **离线安装**：从本地制品目录安装，不联网 |
| `--sha256 <hex>` | 无 `.sha256` 兄弟文件时显式指定 |
| `--allow-missing-checksum` | 显式放宽（默认严格） |
| `--list` / `--dry-run` / `--uninstall` / `--gc` | 查看、演练、卸载、清理 |

脚本与运行期实现共用同一份契约：目录形状、`install.json` 字段、`bin/<name>` 归一、指针文件、GC 保留当前与上一版、拒绝删除当前版本。

配套改动：

* `install-server.sh`：新增 `FETCH_COMPONENTS=yes|no`（默认 `no`）、`COMPONENTS_ROOT`（默认 `$DATA_DIR/components`）、`COMPONENT_VERSIONS=id=version[,id=version]`、`COMPONENT_BASE_URL`；渲染新 env 时同时锚定 `WF_COMPONENTS_ROOT`。
* `deploy/env/wf-server.env.template`：补 `WF_COMPONENTS_ROOT` / `WF_COMPONENT_BASE_URL` / `WF_COMPONENTS_VERIFY`。
* `deploy/README.md`：新增"组件安装"一节，说明布局、在线/离线安装、升级回退、`noexec` 与"一个机器一个仓储"。
* `config-examples/infrastructure/tools.toml`：两个段补新键的注释示例；`deploy/templates/` 由 `scripts/sync-deploy.sh` 生成，不手改。
* `scripts/sync-deploy.sh`：显式排除 `rag-*.example.toml` 这类**字段参考**样例。它们描述的是宿主代码里的结构体而非 wf-config 文件域，去掉 `.example` 落到 `deploy/templates/` 后会被 `render-config.sh` 原样拷进生产配置目录，成为一个没人读的文件——同步规则堵住这条路径，`--check` 也随之从"报 4 个缺失"回到一致。

---

## 六、资源与规模

* **磁盘**：每组件每版本一份完整二进制，建议保留两版。CCE 体积（含 20+ 语言 tree-sitter 语法与 tantivy）需按实际制品填入 README，不猜测数值。
* **常驻进程**：本方案**不新增**常驻进程。CCE 仍是"一个 wf-server 进程一个 CCE"，与是否使用仓储无关；ssh-wrapper 维持零常驻。
* **内存**：参照 `docs/dev/server依赖与内存占用分析.md` 的实测口径（空闲 RSS 约 38.7 MiB、strip 后约 110 MiB）。托管 CCE 是"再加一个自带索引与解析器的进程"，增量需在目标硬件实测。"全局一个进程"既是产品决策，也是内存约束的直接结果。
* **启动开销**：安装期校验一次 sha256（百 MB 级数百毫秒）；启动期校验默认关闭，托管主机可开。运行期自动安装只在缺失时发生，正常情况下启动路径不碰网络。

---

## 七、落地状态

本轮已实现（`wf-integration` / `wf-config` / `wf-runtime` / `deploy`）：

| 范围 | 内容 |
|---|---|
| 仓储与解析 | `component/{store,resolve,error}.rs`：布局、指针、`install.json`、校验、GC、锁、三跳解析 |
| 安装 | `component/install.rs`：GitHub release URL、超时与体积上限、`.sha256` 严格校验、tar.gz 解包、`bin/` 归一、原子落位 |
| 运行期安装 | `bootstrap/component.rs`：钉住版本不在场且 `auto_install` 时下载后重解析，日志记录来源与版本 |
| 配置 | `tools.toml` 两个段新增四个键；默认二进制名修正为 `cce`；`auto_install` 必须配版本 |
| 接入 | code-context 托管启动前解析；remote-tool 解析后替换 `binary` 并按需探测版本 |
| 可观测 | `CodeContextStatus.component`（id、请求版本、解析版本、来源、路径、是否校验） |
| 部署 | `fetch-components.sh`、`install-server.sh` 钩子、env 模板、README、tools.toml 示例 |

后续可选：

* 管理端点（安装/切换/重启一体化）：当前安装只在启动期发生，换版本需要重启；若要"浏览器里点一下"，需要一个带单飞锁与进度回写的运维接口，并把 `reconfigure_code_context` 接上去。
* 制品签名：在 sha256 之外加 minisign/ed25519，解决"发布页本身被篡改"的场景。
* 多平台制品：目前只定义 `linux-x86_64` 形态；macOS/Windows 需要扩展名与"运行中不可替换"的切换语义。
* 离线发行包：授权澄清后，可以把两个组件打进"离线单机包"，与脚本下载并存。

---

## 八、测试与验证

* 仓储（`wf-integration` 单测）：指针切换与回退、校验和不符拒绝、执行位缺失拒绝、GC 保留当前与上一版、拒绝删除当前版本、id/版本路径逃逸、锁互斥与释放。
* 解析：三跳顺序、钉住版本与指针冲突、`require_component` fail-closed、显式路径优先、校验失败终止且不回退、缺失文案包含组件 id 与安装命令。
* 安装：归档嵌套 `bin/`、扁平归档归一、缺少目标二进制时不留版本目录、本地目录安装、release URL 形状、`--version` 输出解析、校验文件格式。
* 配置：两个段的默认值、非法组合（空 id + 其他键、`auto_install` 无版本、非法 id/版本）、转换后请求字段。
* 运行期安装判定：缺失与"指针落后于钉住版本"可触发安装；完整性失败、记录损坏不触发。
* 部署脚本：`bash -n`；离线 `--from-dir` 安装；`file://` 镜像安装；`--list` / `--gc` / 拒绝卸载当前版本；校验和不符失败。
* 编译：`cargo check --workspace --all-targets`、`cargo clippy --workspace --all-targets`、`cargo fmt --all -- --check`、`bash scripts/sync-deploy.sh --check`。工作区级门禁顺带清掉了两处既有阻塞：`wf-client` 的 `resume` 调用未跟上服务端新增的可选 body（改为空 body 恢复，保留旧语义），以及 `wf-workflow` 一处冗余闭包。
* 手工：本地构建 CCE 制品 → `fetch-components.sh --from-dir` 安装 → 托管启动确认日志中的绝对路径与来源 → 换版本重启确认指针生效 → 删二进制确认终态文案。

---

## 九、明确不做

* **不做包管理器**：无依赖解析、无版本范围、无传递依赖、无冲突求解。
* **不做后台自动更新**：运行期安装只在启动解析时补缺，且必须显式钉版本；不做轮询、不做"最新版"。
* **不做运行中热切换**：指针切换后由重启承接，不杀正在运行的进程。
* **不把 ssh-wrapper 改成常驻 MCP 服务**：理由见 4.1。
* **不做按工作区的组件版本隔离**：一台机器一个版本；工作区共享可执行文件，只隔离数据。
* **不默认把 CCE 打进发行包**：授权已无障碍，但平台矩阵、体积与升级节奏仍不划算；留作离线包选项。
* **不为组件单独建配置文件**：段白名单与加载器成本高于收益。
* **不引入 `desiredState` 式的状态收敛**：与 sidecar 现有"状态可观察、重试有预算"的模型重复；缺料就是终态，等人的动作或一次显式安装。

---

## 十、待定事项

1. **发布流水线**：两个仓库的 release 资产由谁产出（CI 矩阵、tag 规范、是否附带 `LICENSE` 与 `NOTICE`）。命名契约已定，产出方式待落地。
2. **签名**：是否在 sha256 之外加签名，以及密钥托管方式。
3. **管理端点**：是否需要"运行中安装 → 切换指针 → 重启托管服务"的一体化入口；若要，先决定它与配置热重载的边界。
4. **离线发行包**：是否为无外网场景提供捆绑两个组件的单机包，以及包体积上限。
5. **非 Linux 平台**：macOS/Windows 的制品命名与"运行中不可替换"的切换流程是否纳入近期范围。

---

## 十一、证据清单

| 声明 | 证据 |
|---|---|
| 托管模式已有进程监管 | `crates/infra/wf-integration/src/transport/sidecar.rs`（`SidecarSpec`、`SidecarPhase`、`start_sidecar`） |
| 旧实现裸名经 PATH 解析 | `sidecar.rs` `resolve_program`；`remote_tool/client.rs` 中 `Command::new(&self.config.binary)` |
| 二进制缺失为终态不重试 | `sidecar.rs` 缺料分支与对应用例 |
| 默认名漂移 | `transport.rs` 原默认 `managed_binary = "cce-server"`；CCE 仓 `crates/app/cce-server/Cargo.toml` 的 `[[bin]] name = "cce"`、`deploy/install.sh` 安装到 `$BIN_DIR/cce` |
| CCE 配置经环境变量注入 | `code_context.rs` 的 `cce_server_command`（`CCE_CONFIG`） |
| ssh-wrapper 支持 `--version` | ssh-wrapper 仓 `src/main.rs`（`--version`/`-v`/`version` 分派，输出裸版本号） |
| ssh-wrapper daemon 空闲自退 | ssh-wrapper 仓 `AGENTS.md`（180s 无活动退出） |
| ssh-wrapper 有回环限定 MCP | ssh-wrapper 仓 `src/mcp/server.rs`（拒非回环 host） |
| 本仓远端策略层 | `remote_tool/config.rs`（`connection_allowlist`、`proxy_remote_root`、`proxy_except`）、`bootstrap/remote_tool.rs` |
| 数据目录与单实例锁 | `wf-config/src/layout.rs`（`CODE_CONTEXT_DIR`、`ensure_project_code_context_dir`）、`code_context.rs` `prepare_managed_service` |
| 一个服务进程一个 runtime / 一个 CCE | `wf-server/src/main.rs`（单次 `Runtime::bootstrap_with_source`）、`wf-server/src/directory.rs`（目录只作请求作用域） |
| 状态面已存在，扩字段即可 | `wf-server/src/api/system/code_context.rs`（`/system/code-context` 返回 `CodeContextStatus`）、`wf-api/src/infra/diagnostics.rs` |
| 单元写权限受限 | `deploy/systemd/wf-server.service.template`（`ProtectSystem=strict` + `ReadWritePaths` 含 `$DATA_DIR`） |
| 既有下载与校验约定 | `deploy/scripts/fetch-package.sh`（占位基址、`.sha256` 兄弟文件） |
| 许可证现状 | 本仓 `LICENSE`（GPL-3.0）；ssh-wrapper `LICENSE`（MIT）；CCE 本轮新增 `LICENSE`（Apache-2.0）且 README 中英文段落已改 |
| 内存与体积基线 | `docs/dev/server依赖与内存占用分析.md`（空闲 RSS 38.7 MiB、strip 后约 110 MiB） |
