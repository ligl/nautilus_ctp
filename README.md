# nautilus_ctp

本项目验证：在纯 Rust、独立仓库、不修改 NautilusTrader Core 的约束下，NautilusTrader 能否完整承载 CTP 的行情、交易与恢复语义。

当前工作进入基于全项目审查的领域驱动重构阶段。以真实 CTP 领域事实为设计起点，研究 NautilusTrader 公开 Rust 机制，重新确定职责、状态所有权、接口和不变量，而非逐项补丁。CTP 柜台是接入边界，真实资金账户跨交易所统一，实际交易所仍是合约与市场规则的身份。见[领域重构设计与验收](docs/ctp-domain-refactoring.md)及[CTP与官方adapter的差异](docs/ctp-official-adapter-differences.md)。历史实验保留为限定证据，完整支持 CTP 尚未证明。

根包已实现标准 Rust `LiveNode` 的六所期货只读行情、CNY 账户初始化和部分启动对账。启动报告支持空状态和符合条件的零成交开仓挂单。六所行情已在 TTS 取样验证，SimNow 第一套已验证 SHFE 报价和账户初始化。成交、持仓及完整委托恢复仍待实现，执行客户端当前仅提供只读能力。[实现状态与运行方式](docs/ctp-rust-adapter-design.md#当前实现)

临时验证程序和复现实验集中在 `validation-probes/`，各验证包独立构建。生产 adapter 在 `src/`。历史机器证据中的 `tools/` 路径保留当时的采集记录。

## Build

The default feature `ctp` selects the original CTP SDK (currently 6.7.13). The `openctp` feature selects OpenCTP (currently 6.7.11). These stable feature names identify SDK families, not versions or trading environments. The ABI version remains pinned in Cargo.toml through the corresponding ctp2rs features. Use a matching SDK distribution and the public ctp2rs setup instructions. SDK selection does not select or authorize a trading environment.

- Original CTP: `cargo build --locked`
- Pure Rust modules: `cargo test --locked --no-default-features`
- OpenCTP TTS compatibility: `cargo build --locked --no-default-features --features openctp`

The two SDK features are mutually exclusive; do not use `--all-features`. Actual production trading remains subject to the documented implementation and acceptance gates.

## MD front failover

`CtpFrontConfig.addresses` is an ordered, nonempty list of distinct `tcp://host:port` endpoints for the same logical service. MD starts with the first address; an evidenced front failure advances to the next address. A failed sweep is bounded by the candidate count, and runtime recovery uses exponential backoff between sweeps. Local or unknown failures retry the current endpoint; fatal failures stop. There is one native session at a time, no automatic failback, no parallel feed, and no dynamic ranking. `connect_timeout` is per candidate, not the total sweep deadline. TD and instrument-query configurations must contain exactly one address until TD failover is implemented. In `node_data_tester`, `CTP_MD_FRONT` accepts comma-separated endpoints; `CTP_TRADER_FRONT` remains single-address.

## Market data status

**DEVELOPMENT_ACCEPTED** — tested production-code baseline `ef1becd` (2026-12-08); maintenance phase. This status covers the documented data-only development scope, not production certification.

The Data module supports configured futures instruments, native MD and production historical replay. The supported data projections are CtpTick, QuoteTick, snapshot-derived TradeTick, OrderBookDepth, OrderBookDeltas and external Bar. The exchange/product trading calendar is required. TradeTick represents admitted cumulative-volume differences sampled at LastPrice, not exchange tick-by-tick executions. Live Bar aggregation follows CTP trading sessions and uses an explicit publication deadline; historical test fronts cannot subscribe to live Bars. Replay uses the same projection logic and a virtual clock.

Only the six documented streaming projections are supported; instrument metadata bootstrap is not an instrument-update stream. Historical request methods are not supported by the CTP client; supply historical data through the replay feed. Internal MD failover retains subscriptions. A full stop/disconnect that discards active subscriptions requires a host DataEngine reset or a new node before reconnecting; it is not transparent failover. Treat socket/login health, source time, price freshness and trade permission as separate facts. Existing Core cached prices are not invalidated automatically, and snapshot-derived TradeTick must not be treated as exchange execution-by-execution data.

For the current acceptance evidence, limitations and data-only regression entry points, see [Data module acceptance](docs/validation/design/ctp-data-acceptance.md). Controlled dual-ABI recovery, JSON roundtrip and production replay tests have passed. The paired release benchmark shows no consistent material throughput or median service-time regression. This is not a claim of production certification, true independent upstream failover, exchange-wire latency, or full execution support. Parquet/Redis storage and execution are outside this data acceptance.

## Execution development status

Trader / Execution development is now the active workstream. The execution client remains read-only. See [Execution development baseline and acceptance](docs/validation/design/ctp-execution-acceptance.md) for scope, evidence, and gated implementation order.

## Test

Use the test-only launcher to keep Nautilus logs at WARN by default, including lazy logger initialization. It forwards Cargo and test-harness arguments unchanged:

```bash
bash test.sh
bash test.sh --no-default-features --features openctp
bash test.sh --no-default-features
bash test.sh --lib data::tests -- --nocapture
NAUTILUS_LOG="stdout=Info" bash test.sh
```

The existing validation launchers also default to `NAUTILUS_LOG=stdout=Warn`. A caller-supplied setting takes precedence. Explicit logger configurations in standalone probes may still override the environment. Plain `cargo test` does not set this environment variable automatically; use the launcher or supply it directly. Production `cargo run` and the adapter configuration are unchanged.

## 文档入口

- [CTP adapter crate 开发原则](docs/ctp-adapter-development.md)记录领域驱动重构、按业务语义选择上游参照、单 Cargo 包结构与整个 crate 的工程约束。
- [领域重构设计与验收](docs/ctp-domain-refactoring.md)：已确认领域边界、重构方法、六个工作包、设计和验收门禁。
- [重构编码设计规范](docs/ctp-refactoring-implementation.md)：持续维护的唯一编码设计入口；按章节记录已冻结契约、候选方案、验收和未决项，全部设计门禁关闭后进入生产编码。
- [多session与业务交易日验证](docs/validation/results/session-bars.md)：原生聚合边界、两种跨时段策略，以及External Bar和交易日元数据的真实策略消费。
- [跨夜Bar持久化与恢复](docs/validation/results/session-bar-persistence.md)记录Parquet回读、交易日元数据及半根日线的跨进程恢复。
- [开平、今昨与持仓属性差异裁定](docs/ctp-position-offset-differences.md)：官方式投影的具体信息损失、候选补齐层和策略消费边界。
- [CTP与官方adapter差异矩阵](docs/ctp-official-adapter-differences.md)：当前主线、官方源码参照、剩余语义差异及实验准入。
- [验证总计划](docs/validation-plan.md)：范围、文档待办、能力矩阵、阶段门槛与工作顺序。
- [双向持仓与有限历史结果](docs/validation/results/position-recovery.md)与[复现工具](validation-probes/semantic-probe/README.md)：直接检查Core承载CTP语义的正向条件及恢复缺口。
- [恢复期间独立策略新单门禁](docs/validation/results/submit-gate.md)：READY前拒绝、核对成功后接受，以及关闭门禁的暴露对照。
- [接受后跨进程恢复结果](docs/validation/results/accepted-recovery.md)：公开持久后端装载原活动订单，零重发后继续成交/撤余，另有10项异常保护。
- [今昨冻结、部分成交与撤余结果](docs/validation/results/close-buckets.md)：五次真实节点，独立今昨账本与Core订单、持仓及策略收敛。
- [开平意图与订单事件重建结果](docs/validation/results/order-intent.md)：13次真实节点及独立进程事件重建，标签保真与非法意图拒绝。
- [跨进程历史重建结果](docs/validation/results/fee-history.md)：检查磁盘事实、原身份、策略归属和费用；4次真实节点及4项适配器门禁。
- [已有成交费用修正结果](docs/validation/results/fee-correction.md)：两类报告收到已知费用后仍未修正原成交费用，两个启动对照正确。
- [资金／手续费消费者结果](docs/validation/results/funds-fees.md)与[复现说明](validation-probes/semantic-probe/FUNDS-FEES.md)：真实策略、RiskEngine、Account、Position与Portfolio的资金投影、未知费用及补报观察。
- [测试环境选择](docs/test-environments.md)：TTS主要在线测试、SimNow最终原厂验证、LocalCTP可选回放与环境就绪门槛。
- [环境准备结果](docs/validation/results/environment-preparation.md)与[配置基线](config/test-environments/README.md)：原始包/库校验值、版本加载结果及未决连接项。
- [TTS连接结果](docs/validation/results/tts-connect.md)与[运行说明](validation-probes/tts-probe/README.md)：ctp2rs真实双前置连接证据及只读登录/查询入口。
- [节点生命周期结果](docs/validation/results/node-lifecycle.md)与[运行说明](validation-probes/tts-node/README.md)：真实LiveNode正常启停、初始化失败及TTS原生连接清理的证据。
- [范围与版本基线](docs/validation-baseline.md)、[能力目录](docs/ctp-capability-catalog.md)：已确认事实及未决范围。
- [CTP binding 选型](docs/ctp-binding-selection.md)：优先 ctp2rs，与 rn7s2/ctp-rs 的源码对比及待验收项。
- [CTP 需求依据与映射](docs/ctp-requirements-map.md)：以 CTP 字段和业务要求为起点，逐项检查 Nautilus 的满足性。
- [业务依据](docs/ctp-business-evidence.md)、[语义映射规格](docs/ctp-semantic-contracts.md)、[独立算例](docs/validation/fixtures/ctp-semantic-probes.json)：版本化业务资料、具体模型缺口和九项未执行探针。
- [G1 最小契约](docs/g1-contracts.md)、[关键实验](docs/validation/cases/g1-public-api.md)、[用例索引](docs/validation/index.md)：实现前的语义及验收规格。
- [验证记录模板](docs/validation-record-template.md)：输入、预期、实际结果及证据要求。
- [独立 Rust 接入约束](docs/official-adapter-integration.md)：架构边界。
- [当前 smoke 说明](docs/rust-integration-smoke.md)：注册示例的用途及限制。
- [初次兼容性审查](docs/nautilus-compatibility.md)：历史静态审查及 P01–P20。
- [执行与持仓专项审查](docs/execution-compatibility-audit.md)：开平、身份、持仓与对账。
- [交易时段与 K 线专项审查](docs/session-and-bar-compatibility.md)：BAR/SESSION 用例。

所有 Nautilus 依赖当前锁定到 `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`。范围与验收文档先行，取得运行证据后再更新兼容性结论。
