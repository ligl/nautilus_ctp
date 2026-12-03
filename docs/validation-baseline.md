# D01：范围与版本基线

记录日期：2026-11-11。状态：本地基线已核对；根工程编译和工厂注册运行已通过，见[G0-REG-001](validation/results/g0-registration.md)。另一个独立crate已通过节点基础生命周期与TTS连接失败清理子项，见[NODE-LIFECYCLE-001](validation/results/node-lifecycle.md)，未通过CTP业务初始化。独立SDK版本工具构建及库加载见[ENV-PREP-001](validation/results/environment-preparation.md)，与Nautilus接入验证分开记录。

后续调查补充：优先选择 ctp2rs，锁定 `2bad971d48d30ee5923f75e82f39dd58b8fe0af9`（manifest 0.1.11-alpha1）；已用于独立的[TTS采集工具](../validation-probes/tts-probe/README.md)，根工程依赖不变。该仓库内 Linux 6.7.13 头文件作为结构研究样本，不能替代目标官方 SDK 包基线。选型比较见 [binding 审查](ctp-binding-selection.md)，来源及满足性要求见 [CTP 需求映射](ctp-requirements-map.md)。

## 已确认的本地事实

| 项目 | 值及证据 |
|---|---|
| 本仓库 HEAD | `b013e9e25bfe20ed326ad8b32d56be2ba469ad7f`；文档及其他未提交变更另行保留，HEAD 不代表完整工作区 |
| 当前包 | `nautilus-ctp 0.1.0`，edition 2024，保留 `nautilus-ctp-compat-smoke` 二进制目标。[Cargo.toml](../Cargo.toml) |
| Nautilus revision | `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`；四个直接依赖相同 |
| 锁文件 | 工作区已有 `Cargo.lock`，尚未跟踪；其中 14 个上游 Nautilus 包均为 0.69.0、同一 git revision；不证明已编译 |
| 工具链 | `rustc 1.99.1 (58cf8f9c3 2026-10-13)`；`cargo 1.99.1 (5f94df478 2026-08-27)` |
| 本机平台 | `Linux x86_64`；发行版、libc、原生编译器及链接依赖尚未作为部署基线确认 |
| 锁定源码可用性 | Cargo 源码缓存 HEAD 已核对为锁定 revision；可进行本地只读审查 |
| 相邻上游仓库 | `../nautilus_trader` HEAD 为 `1ed1c445e0c75cc85cc12417c9b9f77d20c257df`，版本不同，不能作为本项目锁定证据 |

本次读取时的文件校验值：

```text
Cargo.toml sha256 f659e765991292e88f8855df03fc4c741c05a848ec89c51d0fe34dca1259f3b4
Cargo.lock sha256 d99d29a28ac9d470ba4f581cdead9e2a0144e106484fba5b9dcaa7517727f21e
```

初次复核方式：`git rev-parse HEAD`、`rustc --version`、`cargo --version`、`uname -sm`、`sha256sum Cargo.toml Cargo.lock`；用 `tomllib` 读取锁文件中所有 `nautilus-*` 包的 source。初次复核只有读取；后续 check/run 的执行证据另见 G0-REG-001。根锁文件未重新生成。

## 锁定源码的静态复核

源码缓存位置为 `/home/amose/.cargo/git/checkouts/nautilus_trader-3c6af4345b4d438b/4fe0e3c`，仅是本机查阅位置；可复现依据为下列不可变链接。

| 核对项 | 观察及边界 |
|---|---|
| [上游 manifest](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/Cargo.toml) | workspace version 0.69.0、edition 2024、rust-version 1.99.1 |
| [工厂接口](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/factories/client.rs) | Data/Execution 工厂均公开；接收 CacheView、Clock，返回客户端 trait 对象 |
| [节点 builder](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/node/builder.rs) | 公开 add_data_client/add_exec_client/build；注册只保存工厂，不能替代 build 验证 |
| [live features](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/Cargo.toml) | 默认 node/plugin；python 为单独 feature。当前 manifest 使用默认 features，最终解析图仍须 G0 核对，不能仅凭此断言完全无 Python 依赖 |
| [执行接口](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/clients/execution.rs) | retain_unresolved_submissions、requires_authoritative_fills、provides_bulk_position_coverage 默认分别为 false、false、true；CTP 不能直接沿用而不验证 |
| [持仓修正](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/reconciliation/positions.rs) | partial-window 路径仍取该合约第一条带均价报告；另有公开 without_synthetic_reports 函数，但是否能安全组合进真实 LiveNode 流程仍需实验 |
| [订单快照](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/events/order/snapshot.rs) | 有 tags 且从 order 复制；不证明完整序列化/恢复路径无损 |

这些结果仅更新静态证据，不将历史文档的全部源码结论自动升级为本次复核。

## 范围基线与未决项

当前将全部能力保留在调查目录，先做“单账户、单策略、一个模拟期货合约、限价命令”的 SDK 无关实验。这是实验切片，不是最终产品范围，也不代表已排除其他业务。

| 决策 ID | 未决信息及取得方式 | 影响 |
|---|---|---|
| O01 | 已取得本地6.7.13候选包及供方TTS6.7.11包，完成库指纹和版本加载；本地包原始来源、完整ABI及目标前置版本接受度仍 OPEN | 版本子项已有证据，SDK连接/业务验收未完成 |
| O02 | 目标部署 OS/架构/libc/编译器、动态库加载与分发方式 | 阻断目标平台结论 |
| O03 | 交易所及产品：SHFE、INE、DCE、CZCE、CFFEX、GFEX 作为待核对目录；逐产品匹配 SDK、前置及规则 | 阻断各市场完整支持结论，不假定单测全覆盖 |
| O04 | 期货、期权、组合/行权等最终必需项；见能力目录，尚未排除任何调查类别 | 阻断整体完整支持裁定 |
| O05 | TTS 7×24 和 SimNow 第二套 API 测试环境均已完成登录、只读查询及首条行情采集。SimNow 已确认本次运行的前置及 SDK 模式。[TTS 证据](validation/results/tts-read-only.md) · [SimNow 证据](validation/results/simnow-read-only.md) | 下一项验证非空业务样本及 Nautilus 消费。 |
| O06 | 账户/策略/节点部署拓扑、是否接纳手工交易、是否必须多账户同进程 | 阻断拓扑结论 |
| O07 | 交易日历、规则、费率/保证金参数的权威来源、版本及生效时间 | 阻断对应业务规则验收 |
| O08 | 持久化后端及故障模型、备份/保留周期、未知订单恢复时限 | G1 先验证公开恢复路径；生产恢复结论待定 |
| O09 | 负载、延迟、恢复时间、资源预算和持续运行覆盖窗口 | 阻断 V13 性能验收 |

在 G0 执行时记录实际依赖图/features、原生库与锁文件；不能通过换成本地另一版本上游、添加 Python 或 Core patch 来解决构建问题。每次基线变化保留旧结果并重新标注适用范围。
