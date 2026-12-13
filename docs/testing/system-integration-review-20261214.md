# 系统集成与剩余验收复审（2026-12-14）

本记录为固定版本的静态专题复审和 owner 已提供的测试输出归档，不替代现行领域契约，不是全源码逐行证明或生产验收。Adapter 基线 [4c3c7a4](https://github.com/ligl/nautilus_ctp/commit/4c3c7a46924b44ebf57b9dab942b9759f0bba1cb)，Nautilus [663695d](https://github.com/nautechsystems/nautilus_trader/commit/663695d39621a249858e2e05c64b1e2035d5b803)，Capitus develop [3777e0e](https://github.com/ligl/capitus/commit/3777e0e222e8d7410019f9aab9749db76211fe57)。不升级依赖、不修改 Core、不开放生产发送，不发起在线采集或订单。

## 1. 已取得的本机证据

Owner 2026-12-13 执行 ./test.sh --full --release，MD fixture 输出明确 head=4c3c7a46924b44ebf57b9dab942b9759f0bba1cb。证据目录 project.sF79oe/execution-account.oBxS9m；本轮仅取得终端输出，未取得完整本地环境/哈希文件。layout、no-sdk、ab-verifier、execution-account 均 EXIT_0；Execution 17/17 实际命令 EXIT_0，18 项旧恢复入口 DEFERRED_STANDARD_RECONCILIATION。双 SDK 各 459 unit passed / 0 failed / 13 ignored；此前 native-commands、trader-rates、trader-rates-wrong-scope 三项失败均在双 SDK 通过。预取/按需费率、空查询、查询期间停机、六所 public-mass、已覆盖历史及三项独立进程 Redis 恢复按各自断言验收。CTP MD 的 login-timeout、projection-recovery、live-recovery 三项通过，OpenCTP MD unit 编译期间 Ctrl+C；未完成 MD 顶层、Provider lifecycle/discovery、Data closeout、Release A/B 和 soak。本次无新增失败，但不得记录顶层 12/12 或生产 PASS。

## 2. Nautilus 消费契约

源：[ExecutionClient](https://github.com/ligl/nautilus_ctp/blob/4c3c7a46924b44ebf57b9dab942b9759f0bba1cb/src/execution.rs#L459)、[独立报告](https://github.com/ligl/nautilus_ctp/blob/4c3c7a46924b44ebf57b9dab942b9759f0bba1cb/src/execution.rs#L323-L389)、[MassStatus](https://github.com/ligl/nautilus_ctp/blob/4c3c7a46924b44ebf57b9dab942b9759f0bba1cb/src/execution.rs#L754-L852)、[Core manager](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs)、[Core LiveNode](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/mod.rs)。

- Cache、逻辑订单、持仓、Reported Account、Portfolio 与持久化归 Core；Adapter 保存原生请求/回报关联、第一费用证据、物理今昨仓与冻结等必要事实。get_account() 从 Cache 读取；register_external_order() 使用 Core 已登记身份，不猜测归属；保留 requires_authoritative_fills/retain_unresolved_submissions。
- supports_order_status_query=false，缺少未决 client-only 查询覆盖；provides_bulk_position_coverage=false，缺行并非已证 flat。不能直接改为 true。
- bulk order/position 拒绝时间范围，fill 仅接受无范围或完整有序时间对且位于会话已观察范围，MassStatus 拒绝非空 lookback。Core LiveNode 实际传递 reconciliation_lookback_mins；接入只读运行须明确配置无 lookback，而不是静默截断或返回假空报告。
- Core position-only synthetic fills 不受 requires_authoritative_fills 的全面保护，现有 ensure_no_unverified_position_correction 为临时经济表达守卫；不可删除或扩展成独立对账系统。Core shutdown 在 disconnect_clients 之前取得 unresolved_submissions，最终未发送拒绝到达 Cache 不等于正常停机已闭合（既有 §13.35 限制）。
- native_send_enabled 在公开构造始终 false，隔离测试才启用发送；现阶段可集成行情和受限只读 Trader，不承诺生产下单。

### 2.1 宿主 LiveNode 的权威成交配置（静态复审补充）

固定 Core 663695d：[`LiveExecutionEngineConfig`](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/config.rs#L437-L492) 的 `generate_missing_orders` 默认 true。Adapter 的 `requires_authoritative_fills=true` 及拒绝 inferred commission 不等于禁止所有合成持仓成交：[`check_position_discrepancy`](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L4050-L4263) 与 startup position reconciliation 均受 `generate_missing_orders` 控制，而运行期 [LiveNode authoritative-fill-first fallback](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/reconciliation.rs#L480-L516) 在没有已应用权威 fill 且未被阻塞的分支仍可调用 synthetic reconciliation。 `provides_bulk_position_coverage=false` 仅防止以缺行推定 flat，不阻止对明确返回的非空或 flat 报告进行差异修正。

因此当前锁定版本 CTP-only LiveNode 的受限只读/隔离执行集成应显式使用以下宿主配置（不是新增 Adapter 配置）：

```rust
.with_exec_engine_config(LiveExecutionEngineConfig {
    reconciliation: true,
    reconciliation_lookback_mins: None,
    generate_missing_orders: false,
    open_check_lookback_mins: None,
    ..Default::default()
})
```

保留真实 OrderStatusReport/FillReport/PositionStatusReport 和标准 Core reconciliation。关闭 generate_missing_orders 并不是关闭 reconciliation，也不是拒绝所有外部订单；但它是整个 LiveNode 的全局策略，同时禁用部分缺失订单生成（例如带 venue position identity 的孤立成交），不能对多 Adapter 宿主静默设置。现有 [standard execution fixture](https://github.com/ligl/nautilus_ctp/blob/7f6ae5210789c466ed311c735e6246cb316f2a0c/src/execution/tests/standard_execution.rs#L643-L650) 已明确使用 generate_missing_orders=false，故既有成功证据不能外推到默认 true 配置。保留启动 gross guard；不通过删除位置报告、虚假 flat、修改 tolerance 或伪造零手续费解决。

运行期 open check 若显式开启须维持无时间范围；position check 若开启，Core 默认 fill lookback 60 分钟可能跨越 Adapter 当前已观察覆盖起点，查询可能拒绝，不能把此类拒绝视作平仓或成功对账。默认集成不额外启用定期检查；后续须以实际覆盖与明确差异场景验证，不能用缩短窗口掩盖历史缺口。配置只限制风险，并不能证明未知历史费用、gross 双向恢复或 clean shutdown 成立。未来多 Adapter 部署若需要差异化策略，应研究上游按 client 权威性控制 position-only synthetic fallback 的标准契约；本轮不改 Core、不创建上游 issue、不改生产权限。无新运行测试。

## 3. 六市场事实与费用

依据 [ExchangeRules §39–45](../design/ctp-exchange-rules-design.md) 和 [原厂手续费实证](ctp-6713-commission-verification.md)。区分既有 owner 原生 SimNow 观察、离线 SDK fixture、源码静态推断。已记录六所日内纯今仓样本与单手多仓卖平冻结 0→1→0（6/6），不推导混仓、短仓、多工作单、部分成交均已实证。DCE/CZCE/CFFEX 当日 QUICK/RESTART 条件额度样本为已平仓，非混仓；GFEX pure today 候选仍不证明混仓规则。第一套 SimNow 跨真实交易日 path seed 尚未连接成功、零报撤单、无 carry 仓。原厂结算 20261211 COMPLETE_EMPTY，未取得正文。

SHFE/INE 的显式今昨档、其他四所普通 Close 的物理分配与计费分配继续分离。CFFEX 无成交挂/撤单账户 Commission 各 +1 的模拟证据不能当逐笔 Fill commission 或当现行生产规则；GFEX 半分残差及最终费用未证。账户累计费用不分摊成虚构成交费用。生产费用保留原始费用优先、未知不等于零、严格前置费率观测、精确 Money；同日费率不证明全日有效，不能使用当前费率补历史缺口。不得提前启用尚未证实的混仓 quota/舍入模型或扩大生产权限。

## 4. 性能热点与测量边界

- [ActiveMarket::process_frame](https://github.com/ligl/nautilus_ctp/blob/4c3c7a46924b44ebf57b9dab942b9759f0bba1cb/src/data.rs#L1243-L1459) 已按订阅选择字段、共享 source observation、auction 与 Bar 计划。Raw 有 CustomData Arc 分配；depth/deltas 同时启用时分别构造深度视图；每 frame 遍历实际订阅的 bar series；这些是可测候选，不是已证性能缺陷。先比较 Raw-only、Quote-only、5 periods、All 与原基线，不为减少一次遍历破坏时间及订阅语义。
- [resolve_instrument](https://github.com/ligl/nautilus_ctp/blob/4c3c7a46924b44ebf57b9dab942b9759f0bba1cb/src/execution/reconciliation.rs#L676-L689) 对 Cache 中 CTP 合约线性扫描，每次解析需维持唯一匹配；大批报告可能重复扫描，优先测量 startup/mass report 的行数与合约数敏感性，再考虑一次报告内局部索引，不另建全局合约库。
- PhysicalInventory 已按变更合约维护增量和发布水位；不以单会话性能之名引入 TTL 淘汰或新并行账本。原生 SDK RTT、Core 实际 apply、回报排队和本地函数 benchmark 分开测量。
- M5 前基线 2ceb10d / m5-baseline.0coheqnq 已有局部测量；当前结构收敛基线无新 Release 结果。run-m5-baseline.py 为独立入口，test.sh --full --release 不调用它。新版本应与同机、同 CPU/SDK、同 Rust flags、同负载的旧结果比较；记录中位数、p95/p99、范围、分配/队列容量与会话内增长。没有预定阈值或端到端预算，不主张已通过性能验收。Debug fixture 样本不是 Release 基线。

## 5. 测试覆盖与剩余验证

旧 9 个恢复场景每 SDK 延期，按领域重新映射，不恢复旧 identity store fixture。trader-fills / overnight 的已覆盖历史及 rollover 有标准 r3-covered/r4-rollover 与 Redis；private-live/command-replies/private-trade 有标准命令竞态、迟到/重复及已知费用回报；detail-mismatch 有物理冻结不一致与独立 PositionStatusReport；multi、真实缺失身份/未知手续费历史、恢复期正常停机、非空账户生产发送、跨日真实混仓仍非完整覆盖。仅有近似场景不算原场景验收通过。保留 18 个 DEFERRED 标记，后续按标准消费者断言替换，不批量标 PASS。

顶层 script、MD 和 Data 入口存在重复 unit/provider/calendar/verifier 测试；独立执行能力有价值，先保留脚本行为，不因中断而降低覆盖。当前剩余工作为 OpenCTP MD / 双 SDK Provider / Data closeout（包括 parquet-catalog-roundtrip 仍 DEFERRED_STORAGE_BACKEND）及 M5 独立基线。若需要统一完整 clean-checkout 证据，则运行全量入口；无需重复真实柜台实验已验证的单手冻结。不要把 Ctrl+C 当代码失败。

## 6. Capitus 接入前置

实际源码：[workspace Cargo.toml](https://github.com/ligl/capitus/blob/3777e0e222e8d7410019f9aab9749db76211fe57/Cargo.toml#L44-L53) 使用 crates.io Nautilus 0.69.0，与 Adapter 0.70.0 git 663695d source 不同。Rust 类型/trait 跨不同 crate identity 不能视为相同；须统一版本及 source（包括 transitive 依赖），先检查 cargo tree -d，再通过最小集成构建；不擅自升级 Capitus。
[capitus-node backtest](https://github.com/ligl/capitus/blob/3777e0e222e8d7410019f9aab9749db76211fe57/crates/node/src/backtest.rs) 仍为合成 CurrencyPair + zero MakerTakerFeeModel 的 Struxis 接入验证，不能直接作为国内期货真实回测执行模型。建议先 DataClient/Provider/只读 LiveNode，再将统一 CTP Venue / canonical InstrumentId / external Bars 按现有 Strategy 与 Struxis 消费；Adapter 不进入 Struxis。回测单独验证保证金、今昨仓、费用和交易时段，不假设实时 SDK 自动给出模拟经济规则。 
[capitus-data catalog](https://github.com/ligl/capitus/blob/3777e0e222e8d7410019f9aab9749db76211fe57/crates/data/src/catalog.rs#L20-L38) 已有 Continuous 与 AcceptUnverified；Continuous 不能验证国内期货休市/节假日/稀疏 Bar，AcceptUnverified 诚实但不是完整性证明。需另设计 session-aware coverage，重用 CTP 交易日历及明确 source 产出契约，核对 ts_event/ts_init（select 当前要求二者严格递增）、实际收线及 warmup actual bars，不能用假 Bar 填补间隙。Adapter storage JSON roundtrip 不等于 Capitus ParquetDataCatalog 接入已验收。当前未修改 Capitus 或实际编译集成。

## 7. 验收顺序

1. 本机可用后：同源 clean checkout，unset CTP_API_INCLUDE_DIR，完成 ./test.sh --full --release。若采用分项续测则分别保存实际 HEAD/环境和子报告，不伪造单次全量状态。
2. 独立运行 python3 tests/regression/run-m5-baseline.py，与 2ceb10d 既有样本对照。必要时使用与前次相同的 --cpu 参数；当前不进行推测性生产优化。
3. 真实环境可用后继续既有 M3 跨日 A/B/C/D 与结算正文研究；不得在无独立授权时连接、留仓或报撤单。处理历史身份/手续费/双向及标准停机的真实缺口，未闭合前生产只读门禁保留。
4. Capitus 接入先统一 Nautilus pin、做只读接入和真实 session-aware 研究数据契约，然后再讨论回测经济模型及交易准入。现有架构总体保留。

本次仅文档更新，未运行 Rust 编译、SDK、性能测试或在线验证；不宣称所有模块已穷尽审查。
