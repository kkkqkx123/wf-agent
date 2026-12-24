# 沙箱 Landlock 文件强制层改进设计

范围：`crates/infra/wf-sandbox` 的 Landlock 文件系统强制（`cmd_landlock.rs`、`cmd.rs` 的 `ApplyOptions`、seccomp 文件类门、OverlayVFS 的路径检查）及 `wf-types` 的 `PathPolicy`/`FilesystemPolicy` 契约。本文是独立任务：分析现有问题，给出改进设计与实施顺序，不依赖 LSP 等上层能力；LSP 专用 confined 配置档见 `docs/analysis/wf-agent-LSP后端引擎集成设计方案.md` §10.7，是本任务的一个下游消费者。

## 实施状态

| 任务 | 状态 | 说明 |
|---|---|---|
| L1 | 已完成 | `PathPolicy` 扩为四桶（read/write/remove/execute）；`cmd_landlock` 增 REMOVE/EXECUTE 访问掩码（`access_masks`）与父进程 ABI 探测（`landlock_abi`，handled 集合按 ABI 增长，TRUNCATE 随写/删桶，REFER 只探测不启用）；派生函数 `derive_path_policy` 落位 `wf-sandbox/src/path_policy.rs` |
| L2 | 已完成 | runtime 构造 OverlayVFS 改吃合并策略派生的 `PathPolicy`；删除 `VfsConfig.path_policy` 与 `VfsProvider::path_policy()`（含 HostFs/OverlayVfs 实现与 os-hook 取策略路径）；wf-config 删除对应校验，错误指向 `filesystem` 清单 |
| L3 | 已完成 | `ApplyOptions` 删除 `path_policy`，新增 `LandlockEnforcement`（Off/BestEffort 默认/Required）；`prepare` 阶段探测、派生、fail-closed 判定，`pre_exec` 只执行确定性 restrict；shell spawn、CLI executor、ACP host、os-hook 四调用点改默认 BestEffort；LSP 新增 `lsp-confined` 档（Required）与 `apply_lsp_confined_profile`，管理器接线；`lsp` 档同走派生 BestEffort |
| L4 | 已完成 | `build_filter`/`policy_denied_syscalls`/`base_allowed_syscalls` 增 `landlock_active` 入参：生效时跳过 filesystem 修改/删除类组（deny-list 与 allow-list 双模式），Landlock 未生效时空策略等既有类级拦截不变；纯逻辑单测覆盖 deny 集增减 |
| L5 | 已完成 | 新增 `normalize_path`（相对→cwd 绝对、最长存在前缀 canonicalize、尾部词法归一，含悬挂软链解析）；OverlayVFS `check_path` 与 Landlock 规则安装共用；祖先回退仅当祖先已被同桶覆盖才允许（防放宽不变式），Required 模式不可安装即 Err、BestEffort warn 后跳过；相对路径无 cwd 计为不可安装 |
| L6 | 已完成（含真机验证） | 纯逻辑单测全补（派生四桶、enforcement 判定用可注入 ABI、规范化含软链逃逸与 `..`、seccomp deny 集、OverlayVFS 软链逃逸/删除桶）；内核集成测试以 `landlock_abi() == 0` 运行时门控并显式 SKIP 输出原因。已在 WSL2 内核 6.18（Landlock ABI 7）上真机执行通过：允许目录内写/读/删成功、桶外写与删均被 EACCES 拒；devs（4.15）上确认走 skip |

真机验证回填（2026-12-24，WSL2 内核 6.18.58.1-microsoft-standard-WSL2，`CONFIG_SECURITY_LANDLOCK=y` 且在 LSM 列表中）：

- 探测修正：空 handled 集合在真机被拒（ENOMSG/EINVAL），旧探测（原实现即如此、从未在真机跑过）会误判不可用。现探测先走 VERSION 查询（返回 ABI 版本），回退为具体位探测（v1 掩码 → TRUNCATE → REFER）。
- 创建修正：`landlock_create_ruleset` 的 size 参数传 0 在真机返回 EINVAL，且 flags 参数必须显式传递（变参未传实参时寄存器为垃圾值）。两处创建调用已补 `sizeof(attr)` 与显式 flags=0。
- exec 语义修正：execve 路径遍历要求被覆盖的祖先目录具备 EXECUTE（search）位；LSP 执行桶已补祖先目录（/usr、/opt）。
- 环境结论：devs（4.15）不支持且无 sudo、/dev/kvm 不可达用户态、qemu 未安装，容器共用宿主内核亦不能提供 Landlock；在 devs 上可下载环境的方式是 LXD 虚拟机（守护进程 active、当前用户在 lxd 组、镜像站可达，如 `lxc launch ubuntu:24.04 --vm`，自带 6.8+ 内核）；本机 WSL2 已原生支持，无需另行下载。 |

环境约束（实测 2026-12-24）：devs 内核为 4.15，无 Landlock（需 ≥5.13 且 LSM 启用）。一切 Landlock 内核集成测试在 devs 上只能走运行时跳过，真实行为验证需另行在新内核环境执行；纯逻辑层（策略派生、路径规范化）单测不受此限制，须在本任务内补齐以保证 devs 可回归。

实施回填（2026-12-24，devs 内核 4.15 与本机 WSL2 6.18 双环境验证）：

- devs 定向验证通过：wf-sandbox 新增纯逻辑与 gated 测试全绿（240 passed；6 个既有失败为环境问题——无 node 二进制、python <3.9 无 `ast.unparse`，与本次改动无关），wf-config/wf-types 全绿，clippy 对受影响 crate 无新增警告。具体条目见 L6 行。
- 既有失败（非本次引入）：wf-shell 两个沙箱用例在 devs 上确定性失败——检测到的 shell 为 bash 4.4，其启动调用 `socket(AF_UNIX)`，被既有 seccomp 网络拒绝组以 SIGSYS 杀死（子进程层无网络组未改动；dash 不调用 socket 故 os-hook 用例通过）。修复方向是网络组区分 AF_UNIX 本地套接字，属独立后续任务。
- 实现取舍：祖先回退按"祖先须被同桶覆盖"不变式实现（见 L5 行），与风险节的过宽防护一致；LSP 两档把构造时实际存在的系统/PATH 目录纳入读/执行桶（不存在的候选不列），否则 Landlock 生效时服务器二进制无法 exec、加载器无法读库。
- 配置破坏：`VfsConfig.path_policy` 已删除，外部手写配置若含该字段将反序列化报错，迁移到 `policy.filesystem` 四组路径（read/write/remove/execute）；`ApplyOptions.path_policy` 同步删除，仓外调用方改用 `LandlockEnforcement`。

## 问题分析

### 现状结构

- 三个配置面互不感知：`SandboxPolicy.filesystem`（`wf-types/script/sandbox.rs`，seccomp 的文件类 syscall 门读它）、`VfsConfig.path_policy`（`PathPolicy`，仅 Landlock 与 OverlayVFS 读它）、静态分析门（`command_policy` 对命令文本做路径检查，是启发式而非内核强制）。
- `cmd_landlock.rs` 本体只有读/写两个规则桶；`LANDLOCK_WRITE_ACCESS` 故意不含 `REMOVE_*`，写不 imply 删除；handled 集合固定 ABI v1（5.13 起），不探 ABI 版本，不含 TRUNCATE/REFER 位。
- `ApplyOptions.path_policy: Option<PathPolicy>` 由调用方决定传不传。

### 问题清单

**问题 1（核心）：双数据源导致政策可单边失效。** `filesystem` 与 `VfsConfig.path_policy` 是两份独立配置，没有任何一致性校验，后果矩阵：

| 只配了哪份 | seccomp 文件类门 | Landlock | 实际效果 |
|---|---|---|---|
| 只配 `filesystem` | 放行修改类 syscall（全路径） | 多数调用方不传 `path_policy`，无规则 | 内核层文件政策实际无人 enforced，只剩文本分析门 |
| 只配 `path_policy` | 因 `filesystem.write` 为空而 KILL 掉 mkdir/unlink/truncate | 限路径返回 EACCES | 合法写操作被 seccomp 直接杀进程，无诊断 |
| 两份都配但不一致 | 各自为政 | 各自为政 | 以更严者偶然生效，无人保证 |

更具体地，删除类语义直接矛盾：seccomp 在 `filesystem.allowed_remove_paths` 非空时放行 unlink/rename，而 Landlock 的写桶永不给 REMOVE 位，于是"配了可删、内核拒绝"；反之 deseccomp 放行范围是全局 syscall 类别、Landlock 是路径级，两层粒度也对不齐。

**问题 2：覆盖面近乎为零。** 生产调用方中只有 shell 的 os-hook 策略从 VFS provider 取 `path_policy` 传入；`wf-shell` spawn、CLI executor、ACP host、LSP profile 全部传 `None`。Landlock 基础设施存在但基本闲置——LSP 场景里"可选沙箱档"名义存在、实际只是 seccomp，是这条的直接例证。

**问题 3：静默降级不可见。** 内核无 Landlock 时 `apply_landlock` 直接返回 Ok；`pre_exec` 在 fork 子进程里执行，本就不能打日志，上层也收不到"未 enforcement"的信号。请求了路径限制而实际没有，调用方无法区分。实测 devs 内核 4.15 无 Landlock，意味着当前开发/CI 环境根本走不到 Landlock 分支，回归无感（见问题 6）。

**问题 4：权限模型缺删除、截断与执行粒度。** 只有读/写两桶：(a) 允许目录内 `rm`/`rename` 源端删除被内核拒绝，与 seccomp 的 remove 配置矛盾（问题 1 的层间形态）；(b) TRUNCATE（ABI2）不在 handled 集，`truncate(2)` 不经 TRUNCATE 规则单独治理（仅受打开时 WRITE_FILE 检查约束），与配置者意图不完全对应；(c) READ_ACCESS 内含 EXECUTE，数据目录自动可执行，且无法表达"可执行不可读"；(d) 无"只删不写"等组合，tmp 类场景只能整桶放行。

**问题 5：不存在的路径静默跳过。** 规则添加时用 `O_PATH` 打开路径，打开失败（不存在、拼错）即静默跳过整条规则。代码注释称靠 VFS gate 兜底，但多数调用方没有 VFS gate。效果双向难排查：拼错的允许路径让合法访问吃 EACCES；给叶子路径建规则而父目录不存在时，子进程连目录都创建不了。

**问题 6：路径语义三层不一致。** `absolutize` 只拼 cwd、不 canonicalize、不处理 `..` 与符号链接分量。Landlock 按 inode 授予（打开瞬间跟随软链，之后同 inode 别名互通，本身是正确语义），但 OverlayVFS 的 `check_path` 是词法 `scope_contains` 比较。同一份 `PathPolicy` 被两层按不同语义解释：工作区内软链指向外部时，词法门放行、内核拦截（用户困惑）；允许目录本身是软链时，词法门对外部别名的判定也不可靠。

**问题 7：相对路径依赖调用方传 cwd。** tokio 的 `Command` 无法反查自带 cwd，相对策略路径的基准靠调用方记得填 `ApplyOptions.cwd`，漏填则规则按进程当前目录打开、绑错 inode 或落入问题 5 的静默跳过。服务接线后（问题 2 的修复方向）这是新增的系统性风险点，须在派生层统一处理而不是靠每个调用方自觉。

**问题 8：零测试。** `cmd_landlock.rs` 无测试；runtime 测试只验证 VFS gate 对文本命令的拒绝归因，从不验证 Landlock 规则真实生效。叠加问题 3 的环境限制，Landlock 分支实质上从未在真实内核上被执行验证过。

**问题 9（低）：** 规则添加失败时 `ruleset_fd` 未关（fork 子进程随即退出，影响小）；Landlock syscall 号 444/445/446 硬编码（主流 64 位 arch 一致，32 位 x86 不同，当前平台面可接受，记录即可）。

## 设计方案

总原则：**单一策略源、父进程定 enforcement、Landlock 生效时路径拒绝优先于 syscall 杀进程。**

### 1. 单一策略源（对应问题 1、2）

- 文件政策的唯一配置面是 `SandboxPolicy.filesystem` 的四类路径（read / write / remove / execute）。删除 `VfsConfig.path_policy` 字段：仓内引用仅限 `wf-config` 的一处校验与测试（已核查，无 deploy 模板与文档引用），属开发期可接受的破坏性变更。
- 新增派生函数：由合并后的 `SandboxPolicy`（经 `SandboxPolicyManager::merge` 与默认策略合并的结果）派生内部 `PathPolicy`。OverlayVFS 与 Landlock 吃同一派生结果，消灭双数据源。
- 派生函数位置放在 `wf-sandbox` 内部（与 `cmd_landlock` 同crate），签名只吃 `&FilesystemPolicy`，四组路径缺省（`None`）按空处理。

### 2. 权限模型补全（对应问题 4）

- 内部 `PathPolicy` 扩为四桶：`allowed_read` / `allowed_write` / `allowed_remove` / `allowed_execute`。`allowed_execute` 为空时保持现状（读桶含 EXECUTE）；非空时 read 桶去掉 EXECUTE、execute 桶单独给。
- `cmd_landlock` 增加 `REMOVE_ACCESS`（读写全集 + REMOVE_FILE | REMOVE_DIR）与 `EXECUTE_ACCESS`；写桶、删桶、执行桶各挂一轮规则。父目录规则覆盖子级，不存在路径的处理见 §4。
- ABI 探测放在父进程 `prepare` 阶段：以空属性创建规则集探 ABI 版本，不支持探测的老内核回退 v1 集合。ABI ≥ 2 时将 TRUNCATE 纳入 handled 集合并给写桶/删桶规则（truncate 本质是写，低风险）；REFER 暂不纳入，跨目录 rename/link 保持 v1 写检查语义，探测结果只记录为后续启用 REFER 的前置（启用 REFER 会改变 rename 检查条件，须单独集成测试后才可打开）。

### 3. 强制模式显式化（对应问题 3）

- `ApplyOptions` 新增 enforcement 模式（默认 BestEffort，两档可选）：
  - **BestEffort**：现状行为（内核无 Landlock 时跳过），但父进程 `prepare` 阶段探测后输出一次 warn 日志，而不是在子进程里静默认过。
  - **Required**：父进程探测到 Landlock 不可用、或派生策略中任一路径不可安装（见 §4）、或 `restrict_self` 失败前置条件不满足时，直接 Err 拒绝 spawn（fail-closed 在父进程发生，可观测、可归因）。
- `landlock_available` 提升为 crate 内可见，探测点收敛到 `prepare`，`pre_exec` 里的 `apply_landlock` 只执行确定性动作。
- 非 Linux 平台：`apply`/`apply_tokio` 现状为 no-op；Required 在非 Linux 上应 Err（能力不存在即不满足强制），BestEffort 保持 no-op。此差异须在文档与错误信息中明示，上层（如 LSP confined 档）在 macOS 上会直接起不来——这正是预期行为。

### 4. 路径规范化单源（对应问题 5、6、7）

- 新增路径规范化函数供 Landlock 规则安装与 OverlayVFS `check_path` 共用：相对路径按命令 cwd 拼绝对（cwd 缺失且路径相对 → 派生阶段 Err）；对最长存在前缀做 canonicalize，再把剩余分量按词法归一化（`.` 跳过、`..` 回弹）拼回。
- 不存在路径的规则安装：向上回退到最近存在祖先给父规则（子进程可自建中间目录）；若回退祖先到达根仍无规则可挂（如拼错的顶级路径），Required 模式 Err，BestEffort warn 后跳过。父级规则同时解决了"叶子目录尚不存在"的常见情形。
- OverlayVFS `check_path` 改用同一规范化结果后做包含比较，与内核 inode 语义在软链场景下收敛（双方都以 canonical 存在前缀为基准）。

### 5. 网关内部派生（对应问题 2、7）

- 删除 `ApplyOptions.path_policy` 字段，`apply`/`apply_tokio` 在 `prepare` 阶段从 `policy.filesystem` 派生并安装规则；相对路径的 cwd 基准仍由 `ApplyOptions.cwd` 提供（仅在策略含相对路径时必填，缺失时按 §4 Err）。
- 调用方接线随之收敛：`wf-shell` spawn、CLI executor、ACP host、LSP profile 不再各自决定传不传，统一走默认 BestEffort；需要强制的场景（如 LSP confined 档）显式选 Required。shell os-hook 策略删除从 VFS provider 取策略的路径。
- OverlayVFS 的构造改由 runtime 从派生结果注入（runtime 本就持有 resolved 策略），`VfsProvider::path_policy()` 接口随之删除。

### 6. seccomp 对齐（对应问题 1 的层间形态）

- `prepare` 先定 Landlock 是否生效（内核可用 + 派生策略非空 + enforcement 非 Off），再把结果传给 seccomp 过滤构建。
- Landlock 生效时：跳过 seccomp 的 filesystem modify/delete 类拦截组——路径拒绝交回 Landlock 返回 EACCES（进程存活、可诊断），不再用 KILL_PROCESS 杀掉合法进程；base deny 名单（ptrace/mount/io_uring 等）不变。
- Landlock 未生效时：保留现有 seccomp 类级拦截作为兜底（现状严格档行为不变）。
- 副作用：BestEffort 在老内核上仍是"seccomp 类级拦截"姿态，须在策略文档里写明这不是路径强制。

## 任务分解

按依赖顺序执行，每步结束保持全仓可编译；Rust 编译与单测按 devs 指南在 devs 执行，内核集成测试按门控跳过。

### L1 权限模型与 ABI 探测

- `PathPolicy` 扩四桶；`cmd_landlock` 增加 REMOVE/EXECUTE 规则集与 ABI 探测工具函数；派生函数先落位（可暂不切调用方）。
- 不改任何现有调用方行为（新字段默认空，现两桶语义不变）。

### L2 单一策略源切换

- runtime 构造 OverlayVFS 时改吃派生结果；删除 `VfsConfig.path_policy` 与 `VfsProvider::path_policy()`；同步删除 `wf-config` 对应校验与相关测试中的构造点；配置层错误信息指向 `filesystem` 路径清单。
- OverlayVFS 的 `check_path` 暂保留词法实现（语义对齐在 L5），但其政策来源已收敛。

### L3 网关内部派生与强制模式

- `ApplyOptions` 删除 `path_policy`、新增 enforcement 模式；`prepare` 阶段完成探测、派生与 fail-closed 判定；`pre_exec` 只做 restrict（seccomp 次序：Landlock 在 seccomp 之前安装的现状不变）。
- 四个网关调用点（shell spawn、CLI executor、ACP host、os-hook 策略）去掉 `path_policy` 传参，接默认 BestEffort。
- LSP profile 同步：`"lsp"` 档切到派生自动生效（BestEffort），新增 `"lsp-confined"` 档选 Required 并给四桶清单构造（清单内容按 LSP 设计 §10.7 的路径分类，本任务只提供机制）。

### L4 seccomp 对齐

- `build_filter` 增加 landlock_active 入参；生效时跳过 filesystem 修改/删除类拦截组；补纯逻辑单测（给定 filesystem 与 active 标志时 deny 集合的增减）。

### L5 路径规范化

- 新增规范化函数（相对→cwd 绝对、最长存在前缀 canonicalize、剩余词法归一）并接 OverlayVFS `check_path` 与 Landlock 规则安装；祖先回退与 Required 模式的 Err 条件按 §4 实现；补无内核依赖的单测（临时目录 + 软链 + `..` 分量 + 不存在尾路径）。

### L6 测试与验证

- 纯逻辑单测：派生四桶映射、enforcement 判定（以可注入的探测结果为假板，避免单测依赖宿主内核）、规范化、seccomp deny 集变化。
- 内核集成测试：以 `landlock_available()` 运行时门控，supported 时真子进程验证四件事——允许目录读写成功、根外写 EACCES、允许目录内删除成功、删除桶外目录被拒；不支持时明确 skip 并输出原因。devs（4.15）与 WSL2 上预计 skip，须在新内核环境手动执行一次并把结论回填本文状态表。
- 回归：全仓 check 与受影响 crate 定向测试（devs 指南流程）。

## 验收标准

- 配置面只剩一套：`filesystem` 四组路径同时驱动 seccomp、Landlock 与 OverlayVFS 检查；删除类行为三层一致。
- 无需上层传参即完成规则安装：shell spawn、CLI、ACP、LSP 四条执行路径在 BestEffort 下都获得 Landlock（内核可用时），内核不可用时有 warn 而非静默认过。
- Required 模式在内核不可用或路径不可安装时于父进程拒绝 spawn；LSP confined 档在无 Landlock 的 macOS/老内核上明确起不来而非裸奔。
- Landlock 生效时文件越界返回 EACCES 而非 seccomp 杀进程；不生效时严格档的类级拦截行为与切换前一致。
- 软链与 `..` 场景下 VFS 词法门与内核判定结论一致（单测覆盖）。

## 非目标

- Landlock 网络规则（ABI4，需内核 6.7+）：本次不做，loopback 放行仍由 seccomp 网络组决定。
- REFER 规则启用：只做到探测与记录，启用须单独集成验证（独立后续任务）。
- 非 Linux 的等效文件强制（macOS sandbox-exec / Windows ACL）：不做；Required 模式在这些平台直接拒绝。
- `command_policy` 静态文本门的改进：不在本任务，它与内核强制是互补层，收敛数据源后其职责不变。

## 风险

- **派生空策略改变严格档姿态**：默认策略 `filesystem` 四组为空列表，派生为空 `PathPolicy` 后 Landlock 跳过（与现状一致）；但 L4 后需确认空策略时 seccomp 类级拦截仍在（landlock_active 为假，兜底路径保留），严格档行为不变。
- **Required 默认值误伤**：任何调用方显式选 Required 都会在老内核与 macOS 上起不来。默认保持 BestEffort，Required 只许上层按场景显式选择（LSP confined）。
- **祖先回退过宽**：给不存在路径回退到祖先规则时，若祖先是 `/` 等宽根，等于把策略放宽。由于回退只对"祖先已在允许桶内"生效（祖先本身必须被某桶规则覆盖才有规则可挂），实际不会凭空放宽到全盘；实现时须保证这一不变式并加单测。
- **删除 `VfsConfig.path_policy` 的配置破坏**：当前仓内无生产配置引用（已核查 deploy 与运行时配置）；外部用户手写配置若含该字段会反序列化报错（serde 默认拒绝未知字段与否取决于既有设置），发布说明须点名迁移到 `filesystem` 四组路径。
