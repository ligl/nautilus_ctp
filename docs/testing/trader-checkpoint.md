# Adapter 当前验证记录

以实际执行的提交和输入为单位。本页记录可以复核的事实；[上线清单](production-readiness.md)给出它们不足以放行的部分。公开交易客户端只读。当前依赖为 Nautilus 0.71.0（git `a9acb69496241fb96051cbfdc0b40ffe04cdb16c`）、ctp2rs 0.2.0（git `c116be6813aded017e155e36daf77d3dda84b33a`），以 [Cargo.lock](../../Cargo.lock) 为准。

## 单 SDK 迁移验收边界

当前工程仅支持官方 CTP。见[迁移场景覆盖与证据边界](ctp-single-sdk-migration.md)。以下按各次实际执行的旧提交保留双 SDK、TTS、LocalCTP 及其他历史结果；这些不是当前单 SDK 版本的通过数。

<a id="2026-12-27完整离线项目回归"></a>

## 2026-12-27：完整离线项目回归（迁移前）

验证提交 `33799d6c0fedc0fa3e9b188d7a204ed8cefe728c`，qcore、锁定 Nautilus a9acb694、默认精度 Debug。`CARGO_NET_OFFLINE=true RUSTFLAGS='-D warnings' CARGO_BUILD_JOBS=4 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 bash test.sh --full` 退出 0；工作区在整个运行期间保持干净，HEAD 一致。

| 范围 | 实际结果 |
| --- | --- |
| 外层项目驱动 | 14/14 命令退出 0，0 失败，另有 9 项 DEFERRED、2 项 BLOCKED |
| 无 SDK Rust 测试 | 75 通过、1 忽略 |
| CTP / OpenCTP Rust 测试 | 各 583 通过、21 忽略（库、集成及文档统计） |
| Execution/Account 子驱动 | 31 项命令通过，18 项旧协议 DEFERRED；两 ABI 全命令夹具各 72 个测试实例通过，另含启动范围、取消成交恢复、周期双向/零仓、Trader 断线及两进程持久化 |
| MD Recovery 子驱动 | 11/11；双 ABI 登录超时、投影及 Live Recovery 通过 |
| 历史并发和 Provider | 两 ABI 各自的历史并发、Provider 构建、生命周期、发现 8/8 |
| Data Closeout | 3 项命令通过、5 项 DEFERRED；内部 Data Regression 27 项通过、10 项 DEFERRED；额外本地原生交付时延夹具通过 |

证据目录 `test_data/local/evidence/validation/project.LDImbd`，根 `SHA256SUMS` 的 122 项全部校验通过。此次完整回归覆盖此前正常构建 Clone 缺失修复、私有成交缺费停发与标准重放、范围解耦和启动仓位差异，补齐当前提交的完整离线默认精度验证。此前被中止的 `project.0l6FVj` 保留为失败证据。Release、高精度及真实/模拟前置未验，本轮无实际交易或结算确认；生产发送、无仓位身份的双向启动、逐笔原始费用与跨会话身份等上线限制仍见[清单](production-readiness.md)。

## 2026-12-27：原生覆盖快照正常构建补验

`ffc863a` 启动 `bash test.sh --full`，布局、无 SDK（75 通过、1 忽略）及 A/B verifier 通过；Execution/Account 的 CTP 非测试库构建退出 101，`ExecutionCoverage` 新增 Clone 依赖测试专用的 `PositionSnapshot: Clone`（E0277）。中止该轮（130），其余未完成路径不计为通过。原始证据 `test_data/local/evidence/validation/project.0l6FVj`。

`PositionSnapshot` 的 Clone derive 改为正常构建可用，源码 diff SHA-256 `edc33725224e33a618098d7bb841c8d677ea8a2f816f2ff0457a69d07cc5c7c0`。`cargo build --locked --offline --no-default-features --features <family> --lib` 分别在 CTP、OpenCTP 退出 0（qcore、Debug，`RUSTFLAGS=-D warnings`）。日志见 `test_data/local/evidence/validation/native-coverage-build.lSBqRf`，SHA256SUMS 全部通过。保留原生快照字段、报告范围和会话验证逻辑，完整回归待重新运行。

## 2026-12-27：私有成交费用失败及标准恢复

基线 `9f55338`；验证源码及测试 diff SHA-256 `680ec847d798dcf8fa2bfccb98e61dd11a371ef38c1dc566947f4760512a3b59`。qcore、锁定 Nautilus a9acb694、默认精度 Debug、`CARGO_BUILD_JOBS=4`、`CARGO_PROFILE_DEV_DEBUG=0`、`CARGO_INCREMENTAL=0`、`RUSTFLAGS=-D warnings`、离线。

- 锁定 Core `reconcile_fill_report` 对已有 TradeID 去重，Position 只累计实际给出的手续费，故移除 `commission=None` 的本地首次交付例外。两 ABI 原生 `r1-partial/unknown` 夹具产生真实部分成交、重复回报及未能证明早于成交的费率。Worker 退出并释放模拟 SDK，Core 保留 `PendingCancel`（真实原生报撤各一次），累计成交 0、无 TradeID、无持仓，LiveNode 在停机时返回执行客户端断开失败。该错误为原生代次失效的预期结果。
- 实际 ExecutionEngine 消费测试中，缺费标准报告没有 Fill 或已交付去重键；独立原始费用 2 CNY 的夹具证据修复后，Core 重复应用只保留一笔真实成交、1 手仓位和 2 CNY 费用。另验证 public/隔离/范围外三种 worker 路径，费用失败维持有效报告会话，隔离路径限制受影响合约和新增资金暴露，范围外缺费不使已覆盖物理投影失效；后续有成交前费率证据的重放只交付一次。
- 前两轮 CTP 专项运行分别因测试观察者在 Core 启动阶段借用冲突、将预期断开错误当成成功返回而失败；已修正测试观测与断言，保留真实命令、成交和 Core 状态判据。早期日志 `commission-recovery.a3JV69`、`commission-recovery.Mw43rW` 分别保存。

| 离线命令 | CTP | OpenCTP |
| --- | --- | --- |
| `cargo test --locked --offline --no-default-features --features <family>,md-store --lib` | 551 通过、21 忽略 | 551 通过、21 忽略 |
| `python3 tests/regression/run-native-command-fixture.py --family <family> --settlement-cents` | 11/11 | 11/11 |
| 同入口 `--startup-scope` | 7/7 | 7/7 |
| 同入口 `--canceled-fill-recovery` | 5/5 | 5/5 |
| 同入口 `--working-recovery` | 7/7 | 7/7 |

最终十项命令全部退出 0。日志及状态表 `test_data/local/evidence/validation/commission-recovery.NITm3p`，SHA256SUMS 全部核对通过，执行前后源码及测试 diff 一致。缺费用的标准报告可重试；本地 typed 缺费仍需停止本代次、由宿主重建并标准对账。真实原始逐笔费用来源、历史已入账 None 的修正契约与结算仍需证据。未连接真实或模拟柜台，公开发送门禁关闭，本次专项未覆盖全量、高精度和 Release。

## 2026-12-27：标准报告与隔离原生命令准入

基线 `8d29ad4`；实际验证源码及测试 diff SHA-256 `a1a80517f2d0b83e509bff0fc3920e4250ba2b007425f08711311790d5837aa8`，qcore、锁定 Nautilus a9acb694、默认精度 Debug、`CARGO_BUILD_JOBS=4`、`CARGO_PROFILE_DEV_DEBUG=0`、`CARGO_INCREMENTAL=0`、`RUSTFLAGS=-D warnings`、离线。

- 两套 ABI 的实际 LiveNode 夹具均验证启动范围仅选 RB，范围外 HC 历史成交缺费用，完整原生快照保留该会话 OrderRef 105。RB 隔离开平单使用 106、107，成交、账户和持仓断言通过。另一个场景中范围外当前会话引用 `BAD` 不可用于数字分配，RB 启动报告可用，提交在实际发送前拒绝，原生报撤调用均为零。
- 工作单恢复中，原生平仓 offset 与 Core 意图冲突、前一交易日活动单覆盖冲突分别保留标准报告，受影响合约撤单拒绝且没有原生报撤调用。命令范围与恢复阻塞在当前代次内有效；物理投影对未确定的持仓/冻结仍保持保守约束，共享资金的未知费用仍限制开仓。

| 离线命令 | CTP | OpenCTP |
| --- | --- | --- |
| `cargo test --locked --offline --no-default-features --features <family>,md-store --lib` | 550 通过、21 忽略 | 550 通过、21 忽略 |
| `python3 tests/regression/run-native-command-fixture.py --family <family> --startup-scope` | 7/7 | 7/7 |
| 同入口 `--working-recovery` | 7/7 | 7/7 |
| 同入口 `--canceled-fill-recovery` | 5/5 | 5/5 |
| 同入口 `--persistence` | 4/4 两进程场景 | 4/4 两进程场景 |

最终十项命令均退出 0；日志及状态表见本机 `test_data/local/evidence/validation/native-admission-scope.e7BNZC`，SHA256SUMS 全部核对通过，源码及测试 diff 与执行前一致。较早的 CTP 验证 `native-admission-scope.vR6wJw` 仅包含新增引用异常用例前的结果。本轮未执行无 SDK、完整项目驱动、Release、高精度和实际前置验证。公开客户端发送门禁仍关闭；跨市场生产准入、未知费用的标准恢复、真实结算、物理冻结覆盖和容量仍待验证。

## 2026-12-26：启动仓位报告契约收敛

基线 `b72e151`；实际验证源码及测试 diff SHA-256 `9bd7c085bac2335ce9e39a087427841b405e3a79e900acbf0b63c6eaddc92be1`，qcore、Rust 1.100.1、锁定 Nautilus a9acb694、默认精度 Debug、`CARGO_BUILD_JOBS=4`、`CARGO_PROFILE_DEV_DEBUG=0`、`CARGO_INCREMENTAL=0`、`RUSTFLAGS=-D warnings`、离线。非测试发送门禁保持关闭。

- 首先在原 guard 添加实际 Core 消费测试，复现 `CTP physical and Core gross positions differ`（退出 101）。显式 2 手/Flat 现在生成标准报告，Core 在禁止合成纠正时确认未解决仓位，并保留已记入的订单、成交及经济数据。保留遗漏非零敞口、负方向预计敞口及净量一致但双向 gross 无法表达的限制。
- 两套 ABI 新增真实 LiveNode 启动范围夹具：原生实际开仓 1 手与手续费 3.1062 CNY，持仓快照分别为 2 手和显式零仓。Core 各入账一笔真实成交及原始费估算、保留 1 手仓位，随后因 `Unresolved positions during startup reconciliation` 拒绝启动策略；无原生报撤或虚构纠正。原范围外未知费用、范围内缺费用拒绝及迟到成交恢复判据仍通过。
- 首轮双 SDK 库各 549 通过、1 失败、21 忽略；失败均为 2027 年日历扩展后旧 Data 测试把 2026-12-31 当作未知覆盖。负例改用现有固定测试日历，保持失败断言，无 Data 运行逻辑改动。

| 离线命令 | CTP | OpenCTP |
| --- | --- | --- |
| `cargo test --locked --offline --no-default-features --features <family>,md-store --lib` | 550 通过、21 忽略 | 550 通过、21 忽略 |
| `python3 tests/regression/run-native-command-fixture.py --family <family> --startup-scope` | 5/5 | 5/5 |
| 同入口 `--canceled-fill-recovery` | 5/5 | 5/5 |
| 同入口 `--persistence` | 4/4 两进程场景 | 4/4 两进程场景 |
| `cargo test --locked --offline --no-default-features` | 75 通过、1 忽略（无 SDK） | — |

最终九项命令均退出 0。原基线和首轮证据 `test_data/local/evidence/validation/startup-position-scope.ijPhyi` 单独保留；最终日志 `test_data/local/evidence/validation/startup-position-scope.MQnUQc`，SHA256SUMS 逐项通过，源码及测试 diff 与执行前一致。宿主须显式 `generate_missing_orders=false`、`filter_position_reports=false`；公开 Core factory API 不暴露该全局配置，不能由 Adapter 强制。未运行完整项目驱动、Release、高精度或真实前置，经济事实及生产发送准入仍未验收。

## 2026-12-26：Execution 生产就绪复审

源码 `2f4041e18d1a3859ac377fd09668f8c8a0d801e7`，锁定 Nautilus a9acb694，qcore、Rust 1.100.1、Debug、默认精度、`--locked --offline`、`RUSTFLAGS=-D warnings`，无实际柜台连接。

| 命令（分别使用 `ctp,md-store` 和 `openctp,md-store`） | CTP | OpenCTP |
| --- | --- | --- |
| `cargo test --locked --offline --no-default-features --features <family>,md-store --lib execution::` | 95 通过、11 忽略 | 95 通过、11 忽略 |
| 同配置 `--lib factories::tests::execution_factory_requires_unresolved_order_retention` | 1/1 | 1/1 |

证据存于本机 `test_data/local/evidence/validation/execution-readiness.MGbsw9`，状态表及 SHA256SUMS 均核对通过。静态复核锁定 Adapter Guide、ExecutionClient、factory builder、ExecutionEngine、LiveNode、ExecutionManager 及 TC-E84–E89 的分工和错误路径；[上游契约](../architecture/nautilus-adapter-contract-study.md) 和[上线清单](production-readiness.md)已补充报告有效性与 Core 应用、隔离命令 scope、未知费用及恢复的具体实施判据。库回归保留现有边界，未运行 ignored Native 命令场景，未改变生产发送、经济投影或对账行为。

## 2026-12-26：GM 2027 年计划交易日历

- GM 3.0.193 年度采集首次终端连接失败（1001），重试成功；SHFE 267、INE 69、DCE 255、CZCE 274、CFFEX 32、GFEX 59 个年度重叠合约，INE.ec2702 单查为空，其他 EC 合约提供同品种时段；无 pending 品种。
- 六所各 243 个交易日；SHFE、INE、DCE、CZCE 各 236 个夜盘锚点，CFFEX、GFEX 无夜盘。逐日核对年度休市安排和节前夜盘锚点通过。保留 2026 年模板及归属，追加 2027 年有效区间。CFFEX 股指/国债覆盖分别至 9 月 17 日/9 月 10 日，GFEX PD/PT 至 12 月 14 日，INE EC 至 12 月 27 日；DCE L-F、PP-F、V-F 缺失年度归属。2027 年末自然日夜盘覆盖仍需 2028 年事实。
- 本地原始归档（Git 忽略）`test_data/local/evidence/validation/calendar/run-20261226-2027/gm-calendar.tar.gz`，SHA-256 `78e469995cea0aca6cc63cc78988ff2ff16de90907cf3f1538d1b17c63d030dd`；同一归档离线重生成的 12 份 TOML 和报告逐字节一致。
- Python 生成器测试 29/29；现有本机 `target/debug/ctp-calendar` 对独立候选和合并配置均加载通过，SHFE RB `2026-12-31` 至 `2027-12-30` 覆盖通过，`2026-12-31T21:00:00+08:00` 返回 closed。`cargo test --locked --offline --no-default-features --test calendar` 退出 101，本机缺锁定 Nautilus a9acb694 checkout，未重新编译 Rust 消费端；跨年覆盖断言已同步更新，随后 qcore 补验 12/12 通过，见下节。后续临时调整、品种新挂牌及缺失覆盖仍需验证；未连接 CTP 前置。

## 2026-12-26：Nautilus a9acb694 依赖升级离线回归

执行源码 [12cb1bcc](https://github.com/ligl/nautilus_ctp/commit/12cb1bccae698ce4fdce132c0007ed3a226313d1)，Nautilus 0.71.0 / a9acb694，与 Capitus develop [6520e04e](https://github.com/ligl/capitus/commit/6520e04e362b12d786f30d70200d83f8d9bcfb12) 使用同一实际 Git 来源。Linux x86-64 云环境、Rust 1.100.1、Debug、锁定依赖、无实际柜台连接。

| 执行命令 / 范围 | 实际结果 |
| --- | --- |
| `CARGO_NET_OFFLINE=true bash test.sh --full` | 外层 12 个命令通过、2 个失败、11 个预定延期或生产准入阻塞。无 SDK Rust 75 项通过、1 忽略；CTP / OpenCTP 默认精度各 582 项通过、21 忽略。Execution/Account 31 项命令通过（含本轮 Redis 跨进程恢复），MD Recovery 11 项通过，双 SDK Provider 构建及生命周期/发现均通过，Data 子驱动 27 项通过、0 失败。 |
| `cargo test --locked --offline --features md-store,high-precision --no-fail-fast` | 594 项通过、0 失败、22 个原定忽略。 |
| `cargo test --locked --offline --no-default-features --features openctp,md-store,high-precision --no-fail-fast` | 594 项通过、0 失败、22 个原定忽略。 |

全量驱动退出码为 1；原厂 CTP 与 OpenCTP 的 `native_two_contracts_during_history_requests` 均在云端报 `Operation not permitted (os error 1)`，未完成历史并发证明。随后在 qcore 以包含新年度日历、Adapter 和夹具源码相同的提交补验，见下节。之前版本的 qcore 成功记录不能替代本轮。高精度是 Rust 测试矩阵，不是高精度完整原生夹具或 Release 性能验收。没有修改上游 Core、没有绕过测试、没有接入真实或模拟交易柜台。生产准入边界保持不变。

## qcore 补验：b3afb42（2026-12-26，上海时间）

本机 Ubuntu 26.04 / Rust 1.100.1 / 默认精度 Debug，`--locked --offline`，`CARGO_BUILD_JOBS=4`、`CARGO_PROFILE_DEV_DEBUG=0`、`CARGO_INCREMENTAL=0`、`RUSTFLAGS=-D warnings`。开始时 `HEAD=b3afb42e70a7a524eeda60b659251dd045c68eaf`，相比 `12cb1bc` 无 Adapter 源码、Cargo 清单/锁或回归夹具变更，新增年度日历和相应断言；运行期间仅提交行情审计文档。

| 命令 | 结果 |
| --- | --- |
| `cargo test --locked --offline --no-default-features --features ctp,md-store --lib --no-run` | EXIT_0 |
| `python3 tests/regression/run-native-command-fixture.py --family ctp --md-history-overlap` | PASS，1 项通过，0 失败 |
| `cargo test --locked --offline --no-default-features --features openctp,md-store --lib --no-run` | EXIT_0 |
| `python3 tests/regression/run-native-command-fixture.py --family openctp --md-history-overlap` | PASS，1 项通过，0 失败 |
| `cargo test --locked --offline --no-default-features --test calendar` | 12/12，0 失败，含跨年覆盖断言 |

两 ABI 均观察到 `Fixture MD delivered four callbacks during pending history requests` 和 `CTP history overlap PASS`，补齐本次 Nautilus 升级云端两项 EPERM 验证缺口。和原全量驱动结果分别记录，其他延期和生产阻塞未发生变化。本地证据 `test_data/local/evidence/validation/qcore-latest.Di5yEz`，`SHA256SUMS` 全部核对通过；前一轮 `qcore-latest.be4eO1` 未形成完成结果，未计入通过。未接入真实 SDK 前置，未执行 Release 性能验收。

## CtpBar 消费会话：2026-12-26 定向验证

默认原厂 CTP 6.7.13、默认精度、Debug，启用 `md-store`，无柜台连接。以下是本次阶段验证，不代替双 SDK 或高精度全量回归。

| 离线命令 | 结果与边界 |
| --- | --- |
| `cargo test --locked --offline --features md-store --lib warmup::` | 8/8。真实 DataEngine、CTP Replay 客户端、Parquet Store 和 4 个原生消费者共用行情：预热者去重交付，普通消费者不受影响，提前关闭者不被迟到响应重新打开，历史不完整者收到 2 条部分载荷但交付 0 条；部分历史及运行期缺口失败立即释放其订阅，不影响普通消费者。另验证历史合约可见时刻、多周期、缺口与休市、错误身份、溢出和冲突重复。 |
| `cargo test --locked --offline --features md-store --lib history_source::contract::` | 4/4。只选最近可见版本；同一初始化时刻定义冲突拒绝，跨时刻非行情属性可变，行情事实及定点精度不能漂移。 |

此阶段在隔离构建副本中使用锁定 revision 的 Nautilus / ctp2rs 源码，registry 的 437 个包名称、版本、来源和校验和均与仓库锁一致。仓库清单与锁未改。未测试实盘、OpenCTP、高精度或完整矩阵。

## 最近离线专项回归：2026-12-24

以下按实际源码提交分别记录，不与旧全量回归累加。Rust 1.100.1 / Linux x86-64，锁定依赖离线，未连接柜台。

| 提交及范围 | 实际结果 | 证据限制 |
| --- | --- | --- |
| `09665975`：Data、Execution、Native、工具联合重构源码 | 裸无 SDK 26；md-store 无 SDK 常规/高精度各 33；CTP/OpenCTP 库各 538（各 21 忽略）；独立 Store 两族各 10（各 2 忽略）；CTP 高精度 reconcile/history 7（1 忽略）；两族 quote-event 定向各 2 通过 | 557 个原库测试实例（含忽略）按 130 个测试组路径映射逐项核对无遗漏；新增录制队列职责与 MD 布局测试。常规 Debug，不将其视为 Release 性能或实际 SDK/柜台验收。 |
| `a7424c45`：SDK 无关 Bar 计划模块归属 | 裸无 SDK 26 项；无 SDK md-store 常规/高精度各 33 项；CTP/OpenCTP 库各 536 项（各 21 忽略）；CTP/OpenCTP/CTP 高精度 reconcile 各 4 项，均通过 | 4 个跨目录 path 声明移除；规划器函数、字段和测试主体经逐字节核对仅改变导入及可见性。无 SDK 裸/常规/高精度严格 Clippy 通过；双 SDK 仍有此前 17 条结构诊断，未新增或豁免。 |
| `a0ee577a` 局部 Clippy 清理 | 无 SDK 常规/高精度各 33 项；CTP/OpenCTP 各 536 项（各 21 忽略）；三组 reconcile 各 4 项通过；无 SDK 双精度严格 Clippy 通过 | 34 条局部诊断消除，剩余 17 条结构诊断纳入后续阶段；没有新诊断、没有 lint 豁免，依赖及锁不变。 |
| `212e723c`（基线 `aca7ea08`）Recorder / Aggregate 共用合约版本写入 | 基线新增聚合测试复现 `Conflicting futures definition for rb2701-XSGE.CTP`；修复后无 SDK 常规/高精度各 33、CTP/OpenCTP 库各 536（各 21 项原定忽略）、CTP/OpenCTP/CTP 高精度 `ctp-md-store --test reconcile` 各 4 项通过，零失败 | 临时真实 Parquet：旧版本保留、新版本入库、重复写文件字节不变、冲突不发布 Bar、并发的同版本冲突中仅一方成功。Debug，`--locked --offline`，`RUSTFLAGS=-D warnings`；无柜台、完整原生夹具或 Release 验证。 |
| [`9aacd66b`](https://github.com/ligl/nautilus_ctp/commit/9aacd66bdba394198ebbb099cf4c7b99e7fdecbf) SDK 无关历史窗口规划及 CtpBar 消费接入 | 原厂 CTP / OpenCTP 各 531 项库测试通过，21 项原定忽略 | 库回归，不是全量项目驱动；计划覆盖不等于已发生的行情。 |
| [`b36768c4`](https://github.com/ligl/nautilus_ctp/commit/b36768c48ac2b4efbd4afcd1c243a696c3634cd5) Recorder 合约版本 | 无 SDK `md-store` 库 33 项通过，0 忽略；CTP / OpenCTP 各 536 项库测试通过，21 项原定忽略；Recorder 高精度新增回归 5/5 | 临时真实 Parquet Catalog 的独立录制/重启、幂等和冲突回归；未重跑完整原生夹具、历史并发或 Release 性能。 |
| Capitus [`71a75ed6`](https://github.com/ligl/capitus/commit/71a75ed6dda14fc2d0fc610fe41e9afcfe7a16a2) / [`edb92ef9`](https://github.com/ligl/capitus/commit/edb92ef9f6c3c4c3ae741cc21b57f45550836658) | 前者 Data 标准精度 38、高精度 39 项通过（CTP 1m/日线临时 Catalog 到 SQLite v2）；后者仅同步 Adapter revision 和锁，Data、Strategy、Node 两套 SDK 编译通过 | 消费方离线合成样本与编译，不证明实际期货数据覆盖、柜台结算或生产放行。 |

联合重构源码 `09665975` 的 Python 离线回归：Goldminer 97、日历生成器 29、采集统计 11 项通过；独立 Capture 的 TTS / SimNow / LocalCTP 库各 11 / 23 / 6 项通过，三族 bin 编译、严格 Clippy 通过。根包裸无 SDK、md-store 无 SDK 双精度严格 Clippy 通过。原 51 条去重诊断中的 49 条已修正；其余两条为同一 MD 内联载荷的体积诊断，经明确批准在 `e64a596a` 以带原因的精确 `#[expect(clippy::large_enum_variant)]` 声明设计例外，未修改队列或引入 Box。该提交双 SDK Adapter 库与测试、独立 Store 双 SDK 及 CTP 高精度 `--all-targets` 严格 Clippy 均通过，没有其他新增豁免。Rust 1.100.1 x86-64 两族 `RawMarketData/MdEvent/Event` 各 880 字节，两个 wrapper 的构造无额外分配；定向测试不包含队列分块分配、FFI 或 SDK。Cargo 清单、两份 Cargo.lock 未改，布局检查通过。

提交 `212e723c` 的严格 Clippy **未通过**：无 SDK 库测试 9 条、CTP/OpenCTP 库测试各 50 条，独立 reconcile 的 Clippy 在 Adapter 生产库的 30 条诊断处停止；无 SDK 高精度在生产库 5 条诊断处停止。单独在基线 `aca7ea08` 复跑无 SDK 和 CTP 的 Clippy，诊断文件及类别的集合和次数均相同（未新增已报告的诊断）。合计 51 条去重存量诊断、22 个文件，包含 34 条局部清理项及 17 条类型/参数/表示结构问题，未豁免或降低门禁。该提交所有修改的 Rust 文件格式校验通过，整仓格式仍有 64 个未触及文件的既有差异；根锁和依赖清单未修改。

Recorder 测试细节及复跑命令见[行情验收](data-acceptance.md#recorder-合约版本回归2026-12-24)。未连接柜台；全量回归另见下节。

## 最新全量离线回归：234ebf62（2026-12-24）

- 实际运行本地提交 `fdb11d524e0693f66f9b653123ded1b4de2b2d26`，发布对应的 [`234ebf62`](https://github.com/ligl/nautilus_ctp/commit/234ebf62cd4ea5fdb2c869058aa62501769284e8)；二者树完全一致（`1ca29857bc55613d65d809b6f8c0729e1a77ce45`）。其后仅加入经批准的两个 MD Clippy 注解和验证文档，不改变运行逻辑。Rust 1.100.1 / Linux x86-64，`CARGO_NET_OFFLINE=true bash test.sh --full`，Debug、锁定依赖、4 个编译作业、`RUSTFLAGS=-D warnings`，无真实或仿真柜台连接。
- **顶层退出码 1：14 个实际执行项中 12 个 EXIT_0、2 个 EXIT_1。** 两项 CTP/OpenCTP 历史并发夹具均在 `UnixDatagram::bind` 处报 `EPERM`（Operation not permitted），独立 Unix datagram socket 探针复现同一环境限制。该云端运行未验证这两项历史并发，不计为通过；随后 qcore 补验结果见下节。另有 9 个 DEFERRED、2 个 BLOCKED，生产准入仍关闭。
- Execution / Account：29 个实际分项通过；两族普通 Rust 测试各 572 项（各 21 项原定忽略），Native 命令场景各 72/72；两族 read-only、启动范围、迟到成交、周期双向及显式零仓、原生费率 scope 均通过。2 项跨进程 Core 持久化因该环境缺少 redis-server 延期，18 项旧入口按原计划延期。
- MD Recovery 11/11、Provider 6/6、Data Regression 27/27、Data Closeout 3/3 实际分项通过。未启用 Release 性能/Soak，未提供外部实采样本；这些延期不计作通过。实际 CTP/OpenCTP SDK 和真实资金、结算及生产发单证据仍缺失。
- 证据归档 `nautilus-ctp-maintenance-validation.zip`（581,853 字节；SHA-256 `0b442ba64d69f9c43ef1ddac7900942705837bde720817cf4e6b730a2905f240`），顶层 `SHA256SUMS` 逐项核验通过；包含全量及独立验证记录，原始日志不入 Git。

## qcore 补充离线验收：083021c（2026-12-25，上海时间）

本机 Ubuntu 26.04 / Rust 1.100.1 / 默认精度 Debug，锁定依赖离线，`RUSTFLAGS=-D warnings`；首轮终端输出显示 `HEAD=083021c`，最后一项在同一工作目录单独复跑（编译并发降为 1，未再次打印 HEAD）。

| 云端未完成项 | CTP | OpenCTP |
| --- | --- | --- |
| 两合约历史查询与实时行情并发（`--md-history-overlap`） | PASS | PASS |
| 隔离 Redis 跨进程 Core 恢复（`--persistence`） | PASS | PASS |

- 两族历史并发各 1 项 Rust 测试通过；隔离 MD 夹具在历史请求待完成时交付四个回调，完整覆盖与故意缺失覆盖的终止均通过既定断言。
- 两族 Redis 恢复分别有四组明确 PASS（public-replay、r3-covered、两组 r4-rollover），每族八次 Rust 子测试通过。第一次 OpenCTP Redis 日志停于启动，未计通过；第二次单独复跑获得完整四组 PASS。
- **合并覆盖结论：四项云端环境阻塞/延期均由 qcore 补验通过。** 保留原云端全量驱动 12/14、退出码 1 的事实；不把两次运行合并为一次 EXIT_0，也不计入其他 DEFERRED / BLOCKED。Redis 运行时内存 overcommit 告警仍存在，但本次夹具通过；不因该告警推导验收失败。
- 输入为用户提供的两份终端输出；原始日志不入 Git。上述只是本地隔离 SDK 夹具及 Core 恢复证据，不代表真实 SDK、柜台经济事实或生产发送准入。

<a id="当前离线回归bc473ee"></a>

## 更早全量离线回归：bc473ee

- 提交 `bc473eeaeefeaa74f0244020a194b413362616c0`；Linux x86-64，Rust/Cargo 1.100.1，锁定依赖离线执行 `bash test.sh --full`，使用 Debug 断言、不生成调试符号、关闭增量，两个编译作业；未连接交易前置。
- 本次云端证据目录：`test_data/local/evidence/validation/project.sOw2br`，归档名 `nautilus-ctp-bc473ee-cloud-debug-evidence.zip`（含状态表、日志、环境及校验摘要，原始日志不入 Git）。执行与账户子报告：31 项实际执行，全部成功；另有 18 项旧入口延期。两套 SDK 各通过 570 项普通 Rust 测试（21 项原定忽略），各通过 72 个 Native 命令场景；只读 LiveNode、启动范围、迟到成交、双向及显式零仓的周期查询、Redis 跨进程恢复均通过。行情恢复子报告 11/11，Provider 构建、生命周期、合约发现 6/6，Data Regression 27/27，Data Closeout 最后实时恢复用例亦通过。
- CTP、OpenCTP 的 MD 历史并发用例本次均为 `EXIT_1`。云环境禁止创建 Unix 数据报套接字（`EPERM`），夹具在 `UnixDatagram::bind` 阶段失败；此环境无法验证该场景，不能计入通过。它不是已证实的 Adapter 数据错误。两套 Provider 夹具已通过。
- **整批状态：退出码 1。** 顶层 14 项实际执行中 12 项 `EXIT_0`、2 项 `EXIT_1`（上述云环境历史并发限制）；另有 9 项 `DEFERRED`、2 项 `BLOCKED`，未执行的生产及原生证据门槛保持不变。工作树与锁文件未变更，根证据校验摘要核对通过。不把 Debug 结果当作 Release 性能证据，独立 store workspace 未执行普通测试矩阵。
- 独立格式检查 `cargo fmt --all -- --check` 退出 1，57 个文件、2,176 个格式差异块。该次 ABI 提交唯一修改的 Rust 文件在修改前后原有格式差异相同。本轮无 SDK 测试退出 0，但清单仍报告未使用依赖 `nautilus-live` 与 `tempfile` 两条警告。C++ 的 `-Werror`、Python 的 `-Werror` 只覆盖下述夹具，不等于全仓 Rust 无警告。

此前完整 Release 对应 **另一提交、另一 OpenCTP ABI**：`e2e706f` 顶层实际 14 项成功、9 项延期、2 项阻塞；原厂 6.7.13 和当时 OpenCTP 6.7.11 的库测试各 527 通过、21 忽略，[证据记录](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1376-L1382)。不可与本轮累加。

<a id="当前-sdk-边界"></a>

## SDK 边界（迁移前历史证据）

| 家族 | 工厂签名（Linux） | 版本见证 |
| --- | --- | --- |
| 原厂 CTP 6.7.13 | MD 四参、Trader 二参，最后一参接受 `production_mode` | 与原厂版本前缀匹配；夹具分别验证 true/false。 |
| OpenCTP TTS 6.7.2 | MD 三参、Trader 单参，没有该布尔参数 | 匹配 `openctp-tts v6.7.2`；原厂 `v6.7.2`、旧 TTS 6.7.11、相似版本不算。测试库标记 `openctp-tts v6.7.2_fixture`。 |

[供方 TTS 6.7.2 下载包](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1564-L1577)经 HTTP 获取，以下 SHA-256 标识实测字节，不是供方签名：

| 产物 | SHA-256 |
| --- | --- |
| ZIP | `2e03acaf1c608e10ae6a2ed339f884d3be3a77fb98fcd99ba50bdf4fbe2276dd` |
| Linux x86-64 MD 库 | `3bad22baec4c179b66e98e59bb1c2c881f94ffc7230ba54f4fd1a7c2ed683e3c` |
| Linux x86-64 Trader 库 | `d941a86d5c5126dc52766e30f8a89822f198569c9d955dc67cf6cd5bd0f1af5b` |

重新下载同一 ZIP 后包摘要一致，按包内 Linux 库重算了完整摘要；旧记录中的 Trader 摘要不完整，以上表为准。两库静态符号及版本字符串符合上表。供方与锁定头文件原始文本不同；同条件预处理后 MD 的 22,343 个 token、Trader 的 26,446 个 token 及宏定义一致。两族各四个原编码头文件核对 Git blob，四个 session/provider 夹具以 GCC 14.2 和 `-Werror` 编译通过，导出工厂不串 ABI，Python 验证 18/18。**均非供方二进制动态加载证据**；6.7.11 回调静默期记录不能替代 6.7.2 实际 Release/回调时序验证。

## 原生事实与未闭合的经济问题

| 已观察 | 不能由此推出 |
| --- | --- |
| 原厂 SimNow 六所各一组单手挂平、撤单与冻结释放，6/6；CFFEX 样本的申报费用可在未成交时单独发生。[记录](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L834-L844) | 不能把冻结手续费当最终实收，也不能推断所有多笔、部分成交及混仓场景。 |
| 2026-12-15 原厂仿真环境只读调查：六所 849 合约；189 个精确费率请求有 187 个有效响应，分层矩阵 37/72 格观察到费率，35 格无样本。前一日结算两次正文相同，但分片序号全零，严格完整性核验阻塞；确认记录的账户和币种作用域未证。[记录](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1186-L1203) | 费率观察不等于逐笔及最终费用，收到结算正文不等于确认完成。 |
| 同次阶段的 SimNow `m2701` 留样最后一次只读核对：实际 Trader day 20261215，今多 2、昨 0、无活动单和冻结。TTS 的另一留样观察到次日两合约变昨仓，但明细投资单元不一致，随后 RESTART 退出 139。[SimNow](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1197-L1203) · [TTS](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1162-L1174) | 不代表当前账户仍具同一持仓；不能据此重下单、清仓、放宽投资单元范围或认定 Core 跨日恢复成功。 |

详见[原生身份与覆盖复核](ctp-6713-native-evidence-review.md)及[费用证据](ctp-6713-commission-verification.md)。缺真实费用、原始身份或窗口覆盖时仍按未知处理。

## 六所行情语义审计工具（2026-12-26）

- 扩展 RB 专用离线原生分窗审计为六所合约限定、原生定义与业务日历驱动的诊断工具，新增量额单位候选、竞价/跨阶段观测、分窗回退及输入 SHA 记录。现有生产 Bar 准入与聚合语义未改。
- `python3 tests/regression/test-research-native-boundary-latency.py` 10/10；依赖其入口的 `python3 tests/regression/test-research-native-close-policies.py` 6/6，均通过。合成夹具不替代真实行情。本机六所日盘采集补验结果见下节；该工具变更阶段未连接柜台、未运行 Rust 或完整回归。

### qcore 六所实际行情审计补验（2026-12-26）

源码 `b3afb42`，使用既有九合约原厂 SimNow 下午采集及独立成功结束的原生 Instrument 查询，9/9 退出 0（`DIAGNOSTIC_ONLY`），共 59,551 帧；首轮未提供 Instrument 证据的 9 项退出 2，随后补入真实查询复跑。两种分窗候选在五周期均未观察到映射回退，CZCE MA 与 INE SC 的量额候选存在显著不匹配，未观察竞价/夜盘，真实市场 Bar 最终性仍待验。详见[行情分项及证据](data-acceptance.md#qcore-实际离线审计2026-12-26)。未改变生产聚合策略或连接外部柜台。

## 既有里程碑索引

### Nautilus 0.71.0 升级（2026-12-18）

[锁定来源、消费者和 EMA 历史/实时接缝](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1286-L1292)。该次还不是当前 OpenCTP 6.7.2 的 SDK 验收。

### ctp-md-store 阶段 0：基线与接口验证

[Catalog 分区、同时间快照重数和恢复接口](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1428-L1442)。

### ctp-md-store 阶段 1：独立录制和盘中分钟 Bar

[录制与封口、断线和恢复](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1444-L1457)。 后续 [Recorder 合约版本回归](data-acceptance.md#recorder-合约版本回归2026-12-24) 验证跨次录制保留独立初始化时刻的合约定义及同版本冲突检查。

### ctp-md-store 阶段 2：Live 预热和 Backtest

[同库查询与历史可见性](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1459-L1472)。现行实现已统一持久化 CtpBar，标准 Bar 是同分区的 OHLCV 投影；详见[存储设计](../design/ctp-md-store.md)、[行情验收](data-acceptance.md)及[双 SDK CtpBar 定向记录](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1554-L1562)。

[历史索引](history.md)保留阶段原文、输入身份与原始日志去向；不得据旧候选恢复已退役的发送门禁或生产设计。
