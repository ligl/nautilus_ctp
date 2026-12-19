# 工程测试与验收

统一入口：仓库根目录执行 `bash test.sh --full`（默认 Debug 正确性回归），`bash test.sh --full --release` 额外执行 Release 专用性能与 Soak。常规 Rust 回归仍使用 `bash test.sh [Cargo test 参数]`。

| 范围 | 长期入口 | 验证边界 |
| --- | --- | --- |
| M3 六所经济事实 | [分层矩阵与排程](../design/ctp-exchange-rules-design.md) §51、[采集入口](../../tools/ctp-capture/README.md) | 只读、写操作、结算及标准消费者分层验收，专用工具自测另跑 |
| 全量离线回归 | [run-project-validation.sh](../../tests/regression/run-project-validation.sh) | 布局、无 SDK、双 ABI、MD、Provider、Data、A/B 和 Soak |
| Data/Calendar | [run-data-validation.sh](../../tests/regression/run-data-validation.sh) | 生产投影、Core 消费、合成与既有输入回放、基准和状态有界性 |
| Native MD | [run-md-recovery-validation.sh](../../tests/regression/run-md-recovery-validation.sh) | SDK fixture 与故障注入 |
| Native Trader | [run-execution-account-validation.sh](../../tests/regression/run-execution-account-validation.sh) | 只读、标准 LiveNode 原生命令及有限恢复；独立进程 Redis Cache 恢复需本机 redis-server，缺失明确 DEFERRED |
| 数据综合回归 | [run-data-closeout.sh](../../tests/regression/run-data-closeout.sh) | Data、性能 A/B、原生发布时序 |
| 离线账户证据 | [run-execution-evidence.sh](../../tests/regression/run-execution-evidence.sh) | 原始账户事实分析，不是生产经济映射 |
| 布局审计 | [check-project-layout.py](../../tests/regression/check-project-layout.py) | 本地路径、脚本语法、依赖 pin 和锁存在性 |

```bash
bash test.sh
bash test.sh --no-default-features --features openctp
bash test.sh --no-default-features
bash test.sh --full
bash test.sh --full --release
```

默认不编译 Release；多合约回放与可选原始录制回放使用 Debug，耗时不能与 Release 基线比较。性能 A/B、两项 benchmark 及两项 soak 默认记录 `DEFERRED_RELEASE_OPT_IN`；显式开启后才执行。直接调用 project/data shell 脚本可设置 `CTP_TEST_RELEASE=1`；环境证据记录该选择。

全量入口自动发现与根 Cargo.toml 锁定版本一致的 Linux SDK headers（CTP 6.7.13 / OpenCTP 6.7.11）；仍允许 HEADERS_CTP / HEADERS_OPENCTP 环境变量或两个显式目录参数覆盖，随后两个可选参数分别为已有 instrument capture、CPU 编号。运行时保留实时终端输出、逐项日志、status.tsv、环境信息和 SHA256SUMS。新归档路径为 `test_data/local/evidence/validation`，历史报告中的旧路径保持原样。详见 [证据存储契约](evidence-storage.md)。默认离线回归不连接真实或模拟柜台，不报撤单。

[Core 消费测试](../../tests/core-consumers/README.md) 与 [生产回放工具](../../tools/market-replay/Cargo.toml) 使用独立锁文件；[SDK 采集工具](../../tools/ctp-capture/README.md) 不属于默认回归，在线使用需独立授权。历史研究仅通过 [归档索引](history.md) 查询。

## 验收原则

验收对象首先是 Nautilus 原生消费者的正确行为，不是 CTP 柜台完整业务重建。分别记录事实校验、报告表达/覆盖、Core 实际差异处理及命令所需原生约束；已一致的报告去重测试不能替代对账差异处理测试，安全拒绝不等于恢复成功。同日、跨日、进程重启、重连是同一报告/对账契约的不同测试输入。旧 fixture 门禁不得反向定义目标；修改不正确的测试前提而不削弱真实市场与安全不变量。

## 当前阶段

整体生产门槛及本批验收见 [CTP Adapter 上线清单](production-readiness.md)。下面保留各阶段历史总结。

2026-12-14：`eb42ca2` 已完成双 SDK 各 479 PASS / 0 FAIL / 13 ignored，全量离线实际执行 12/12 EXIT_0，Data 六组配对 A/B。M5 局部 Hot Path 优化及证据审查已收尾：同 mimalloc 基线正式比较 60 组、Allocation 92 组、双 ABI Release hotpath-alloc 独立断言 4/4 PASS；保留尾延迟归因、native callback/queue、Core apply 与实际 SDK RTT 未验范围，不再重复基准或推测性优化。M4 补充离线专项 18/18、P5 跨日身份与历史活动订单专项 10/10（不同 commit 的独立测试，不是新全量回归）。P5 新场景已纳入默认命令及 Redis 持久化回归，最终全量待执行。当前主线以 SimNow 原厂 6.7.13 为准：SimNow 仿真环境 m2701 已于实际 Trader day 20261215 建立两手今多留样、原始明细匹配的只读同日观察已通过；下一真实 Trader day 后执行只读 observe，再按独立授权进入 M3 Resume/Finish，研究混仓物理分配、普通 Close 计费及最终结算。已有六所日内费率、单手冻结/撤单释放和非空 QUICK/RESTART 证据不重复。TTS 跨日 PositionDetail InvestUnitID 差异与 RESTART SIGSEGV 暂挂起，不修改生产投资单元范围。M4 未知历史费用、身份/覆盖、gross position 及 Core Hosted 启动取消/经济修正限制仍保留；原厂标准消费者在线验收未闭合。最近全量 9 项 deferred / 2 项 blocked 不自动改判，生产发送仍关闭。详细来源、命令、hash 与边界见 [Trader 阶段记录](trader-checkpoint.md)。

- [Data 验收契约与剩余覆盖](data-acceptance.md)
- [Trader 阶段记录](trader-checkpoint.md)
- [系统集成与剩余验收复审（2026-12-14）](system-integration-review-20261214.md)
- [S 性能审查](s-performance-review-20261210.md)
- [记录模板](record-template.md)
- [文档总索引](../README.md)

旧统一回归 58bada0 顶层 12 项 EXIT_0，性能审查已通过 S 清理范围。E1–E5 集中本地回归在 `97dd8d3` 取得双 SDK 标准执行与 Redis 恢复证据，`dd78ca6` 的四项空仓/费率活动路由失效补测通过；旧文件身份测试已退役，最终清理修订 `4cc020c` 全量离线回归 12/12、执行账户 17/17 项实际命令 EXIT_0（project.dCjtBK）；后续联合研究 J11/J12 局部修正 `4a2639e` 同样通过完整离线回归 12/12、执行账户 17/17（project.bQIfmA）；性能审查、延期/阻塞及证据限制详见当前 checkpoint。独立 SDK 协议诊断保留于 `src/execution/tests/native_protocol.rs`，不拥有 Core 经济状态或持久化。EXIT_0 仅代表实际命令成功，DEFERRED 不计通过，生产交易仍关闭。记录实际 commit、环境、锁、输入、判据与结果，不通过删除安全断言取得绿色结果。

[CTP 6.7.13 原生实证复审](ctp-6713-native-evidence-review.md)：七个实证专题、既有 SimNow 样本和本机离线 inventory。未替代真实柜台验收。

[CTP 6.7.13 手续费验证与六市场离线回归](ctp-6713-commission-verification.md)：原生采集、结算候选及公开 LiveNode 费用验证。对 ctp、openctp 分别运行 `python3 tests/regression/run-native-command-fixture.py --family <family>`，可用 `--settlement-cents`、`--persistence`、`--lifecycle-only` 分别检查实时开平和启动对账、隔离 Redis 重启、断线缺口与重放。

### M5 性能基线（独立、显式 Release）

此入口不包含在 `test.sh --full --release` 中，须独立执行。运行 `python3 tests/regression/run-m5-baseline.py`（默认 CTP/OpenCTP 各5次局部 Execution 测量，第一 SDK 5次现有 Data projection benchmark）；可选 `--cpu N`（必须属于 affinity）、`--family ctp|openctp|both`、`--repeats N`（>=3）、`--skip-data`。输出独立 m5-baseline.* evidence directory，report.json 为局部样本摘要，Data 原始日志另存。不连接柜台；不测 Core 实际应用和 SDK RTT。详见实施契约 §13.50；性能结论待实际数据和相同负载 A/B。每轮必须与 2ceb10d 的 28 个 `(path, scale)` 组合及样本数完全一致，拒绝重复、缺失、替代组合和无效延迟分位数。可先运行 `python3 tests/regression/run-m5-baseline.py --self-test` 检查解析器，不需要 Rust 或 SDK；这不是实际性能结果。

### Allocator 与性能证据

与锁定 Nautilus revision 663695d 一致，lib-test executable 和两个 examples 统一使用 mimalloc 0.1.52（libmimalloc-sys 0.1.49）；CountingAllocator 只在 hotpath-alloc 测量时包裹同一个 allocator。依赖是 dev-dependency；生产 adapter rlib 不声明 global allocator，宿主选择。独立 Capitus Node 的 allocator 由其 executable 负责。启动日志 register_allocator_mimalloc 只注册元数据。M5 和 allocation 报告/环境记录 allocator、锁定版本及 allocator 环境参数。旧 System evidence 不变，不能与新 mimalloc 结果视为同一 allocator 下的代码 A/B。

首次在本机执行 `cargo fetch --locked` 取得新增开发依赖，再执行双 SDK 回归及独立 M5/Allocation。Data closeout 的配对 A/B 在新 allocator 基线未设置时明确记录 DEFERRED_ALLOCATOR_BASELINE；已测得兼容基线后指定 `CTP_DATA_AB_BASELINE=<commit> ./test.sh --full --release`。旧 System 的历史 Data A/B 仍可独立执行 `python3 tests/regression/data-projection-ab.py --baseline 41ee4e2 --candidate db6d2c1`，不代表新 allocator 验收。Cargo.lock、manifest、benchmark、allocator 和实际 artifact provenance 一致性门禁保留。不要用旧测量自动宣布新 allocator 性能通过。

### 掘金历史行情研究

[Goldminer 工具](../../tools/goldminer/README.md)：免费权限下的历史 Snapshot 采集、离线转换、现有 Rust 生产回放及 WH6 固定窗口对账。独立研究入口，不纳入默认联网测试；实际一致性和权限仍待验收。

[Goldminer RB2701 2026-12-15 实证](goldminer-rb2701-20261215.md)：三日完整历史生产回放及独立成交量对账，复市证据链修正候选，WH6 尚未验收。

原生 CTP / GM 原始双源 Snapshot 对账：见 [Goldminer 研究入口](../../tools/goldminer/README.md#原生-ctp-与-gm-原始-snapshot-双源对账)。
比较同一 RB 连续阶段的实际重叠观测，不自动修复或认证原生流覆盖；
实测状态见 [Data 验收记录](data-acceptance.md)。
