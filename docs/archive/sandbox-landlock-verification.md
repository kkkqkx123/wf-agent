# 沙箱 Landlock 真机验证记录

记录自动化测试（`docs/plan/sandbox-landlock-hardening.md` L6）之外的真机验证
用例、探测方法与结果，供后续在新内核环境回归时参考。日期：2026-12-24。

## 结论摘要

- 本机 WSL2 内核 6.18 原生支持 Landlock（ABI 7），`landlock_kernel_enforcement_end_to_end`
  真机通过，无需另行下载环境。
- devs（4.15）原生不支持（syscall 返回 ENOSYS）；在 devs 上可行的下载路径是
  LXD 虚拟机（自带新内核），容器方案无效（与宿主共用内核）。
- 真机验证发现并修复了三个从未在真机运行过的旧实现问题（见下文），修复后
  本机与 devs 两侧 landlock 测试组均为 16 passed（devs 走运行时 skip）。

## 环境矩阵

| 环境 | 内核 | Landlock 支持 | 判定依据 |
|---|---|---|---|
| 本机（WSL2） | 6.18.58.1-microsoft-standard-WSL2 | 支持，ABI 7 | `/proc/config.gz` 中 `CONFIG_SECURITY_LANDLOCK=y` 且 `CONFIG_LSM` 含 landlock；`landlock_create_ruleset(NULL, 0, VERSION)` 返回 7 |
| devs | 4.15.0-213-generic | 不支持 | 同一探针返回 ENOSYS(38)；内核配置无 Landlock 项；活动 LSM 为 `capability,yama,apparmor` |

devs 侧约束（实测）：无免密 sudo、`/dev/kvm` 属主 root 且权限 600（当前用户不可用）、
未安装 qemu、docker/podman 均与宿主共用 4.15 内核；网络可达
（kernel.org、archive.ubuntu.com、kernel.ubuntu.com、images.linuxcontainers.org 均可访问）；
LXD 守护进程 active 且当前用户在 `lxd`/`docker` 组，内存 31G、磁盘 5.9T 可用。

## 探测方法（python ctypes 直调 syscall）

在没有现成工具时，用 python 的 ctypes 直接调用 `landlock_create_ruleset`(444)，
逐项验证参数语义。步骤为：准备 attr 结构体（仅 handled_access_fs 字段），
分别以不同 handled/size/flags 组合调用并观察返回值与 errno；最后以 VERSION
查询（attr=NULL、size=0、flags=1）确认 ABI 版本。本机结果：

| 组合 | 结果 | 结论 |
|---|---|---|
| handled=0, size=8 | ENOMSG | 空 handled 集合被真机拒绝，不能作可用性探针（旧实现误判） |
| handled=v1 全集, size=0 | EINVAL | size 参数必须传结构体大小，0 被拒（旧实现两处创建均传 0） |
| handled=v1 全集, size=8 | 成功 | 正常创建路径 |
| handled=TRUNCATE 位, size=8 | 成功 | ABI≥2 |
| handled=REFER 位, size=8 | 成功 | ABI≥3 |
| VERSION 查询 | 返回 7 | 真机 ABI 版本为 7（优先使用此查询） |

devs 上同一探针首项即返回 ENOSYS(38)，据此判定不支持。

## 验证用例与结果

### 1. 内核集成测试（仓内用例，本机真机）

`crates/infra/wf-sandbox/src/cmd_landlock.rs` 的
`landlock_kernel_enforcement_end_to_end`，以 `landlock_abi() == 0` 运行时门控
（不支持时打印 SKIP 原因后返回）。子进程经网关 `cmd::apply` 以四桶策略
（读=工作区+系统目录、写=工作区、删=工作区、执行=系统 bin 目录及祖先）运行
`/bin/sh -c`，断言四件事：工作区内写+读成功、工作区外写被拒且文件未创建、
工作区内删除成功、工作区外删除被拒且文件存活。

- 本机（WSL2 6.18）：通过，`cargo test -p wf-sandbox --lib landlock` 全组 16 passed。
- devs（4.15）：跳过，同一命令 16 passed（纯逻辑用例全过，e2e 走 skip）。

### 2. exec 祖先目录语义（python fork/exec 变体实验）

用 python ctypes 在子进程中：设 NO_NEW_PRIVS → 建立规则集 → restrict_self →
`execv` 目标 shell，比较四种规则：

| 变体 | 规则 | 结果 |
|---|---|---|
| A | /usr 只读、/usr/bin 仅 EXECUTE，exec /usr/bin/dash | ENOENT（解释器库不在规则内） |
| B | /usr 读+EXECUTE、/usr/bin 仅 EXECUTE，exec /usr/bin/dash | 同 A（解释器问题，与 exec 位无关） |
| C | /usr 读+EXECUTE、/bin 仅 EXECUTE，exec /bin/sh | 成功 |
| D | /usr 只读、/usr/bin 仅 EXECUTE，exec /bin/sh | EACCES |

结论：execve 的路径遍历要求被规则覆盖的祖先目录具备 EXECUTE（search）位，
仅给二进制所在目录 EXECUTE 不足。LSP 执行桶与 e2e 测试已据此补齐祖先目录
（/usr、/opt）。另注：`restrict_self` 未先设 NO_NEW_PRIVS 时返回 EPERM，
网关的 pre_exec 顺序（NO_NEW_PRIVS 在 Landlock 之前）正确。

### 3. 临时 Rust 探针示例（验证后删除，未入库）

在 wf-sandbox 下临时放置 example，构造与 e2e 相同的四桶策略对 `/bin/sh`
执行 `echo`，依次暴露并验证了三个问题：

1. 规则集创建 `size=0` → EINVAL；改传 `sizeof(attr)` 后消失。
2. `landlock_create_ruleset` 的 flags 参数必须显式传递：变参调用未传实参时
   对应寄存器为垃圾值（strace 显示 flags 为随机数），修复为显式传 0。
3. 补祖先目录 EXECUTE 后，spawn 由 EACCES 变为成功（stdout 正常回显）。

### 4. 纯逻辑单测（双环境一致）

两环境均为 16 passed，覆盖：handled 集合随 ABI 增长且永不含 REFER、
读写删执行掩码语义（写不含删、删为写超集、TRUNCATE 随 ABI2 加入写删桶、
读是否含 EXECUTE 取决于执行桶是否为空）、规则解析（已存在路径安装、
祖先覆盖回退、不可安装报错、相对路径无 cwd 报错）。另仓内
`path_policy`、`cmd` enforcement 判定、`cmd_seccomp` deny 集等用例本机与
devs 均已通过（后者见计划文档实施状态）。

## 后续在新内核环境复现的方法

- 本机 WSL2：直接执行
  `cargo test -p wf-sandbox --lib landlock -- --nocapture`（带 `--nocapture`
  可见 devs 上 SKIP 时的直通信息）；真实行为以 e2e 用例四项断言为准。
- devs 或其他老内核机器：用 LXD 启动自带新内核的虚拟机（镜像站可达，
  如 `lxc launch ubuntu:24.04 --vm <name>`），镜像默认内核含 Landlock
  （上线前先以本文的 python 探针或 VERSION 查询确认）；再按 devs 同步指南
  把源码放入虚拟机执行同一测试命令。容器/workspace 方案不能提供新内核。
- 判定口径：仅当 e2e 四项断言全过才记为真机通过；`landlock_abi() == 0`
  的 skip 不计通过。

## 附：关键环境参数速查

- Landlock syscall 号：444 create_ruleset、445 add_rule、446 restrict_self。
- 创建规则集第三参数 size 必须为 attr 结构体大小（8 字节），flags 必须显式传 0；
  VERSION 查询为 (attr=NULL, size=0, flags=1)，返回 ABI 版本而非 fd。
- handled_access_fs 的 TRUNCATE 为 1<<13（ABI2）、REFER 为 1<<14（ABI3），
  REFER 启用不在本实现范围（见计划文档非目标）。
