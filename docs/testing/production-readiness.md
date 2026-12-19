# CTP Adapter 上线清单

本页记录普通投机期货接入正式期货公司柜台的上线门槛。代码和离线验证以当前候选提交为单位。隔离 SDK 可证明协议与 Nautilus 消费行为，实际柜台与账户支持范围由独立验收记录确认。

| 门槛 | 当前状态 | 放行证据 |
| --- | --- | --- |
| 生产报撤单与账户准入 | **阻塞**。正式构建当前为只读，命令发送只有隔离夹具证据。 | 明确首发账户、合约和操作清单。按目标柜台证明认证、账户绑定、报撤、拒单、停发及重新就绪，并单独批准生产发送。 |
| 标准报告与持仓对账 | **离线已验**。双 SDK 通过启动范围、迟到全成和部分成交、运行期双向持仓与显式零仓专项。 | 目标账户须验证私有回报及查询交错时的柜台实报、原始身份和费用、缺行语义和可用窗口。 |
| 可平量和冻结 | **离线已验，真实经济事实待验**。原生库存使用独立持仓和委托证据。 | 终态迟到成交后按同会话、同委托及累计真实成交恢复可平量。目标账户还需验证实际今昨分配、已有工作单、冻结和部分成交后的可用量。 |
| 断线、重启与交易日切换 | **阻塞**。活动 Trader 会话失效后由宿主重新建立并对账。 | 宿主演练暂停发送、保存 Core 状态、核对未决提交、恢复查询、重新就绪。用目标账户验证跨交易日、真实恢复和结算。还需在目标环境复验传输层重连和 Core 持久化。 |
| Trader 多前置自动切换 | **待实现**。当前正式柜台只读验收使用单个 `trader_front`。 | 区分启动失败后换前置和活动会话断线后切换，验证重新认证、账户绑定、旧会话退役、未决命令及 Core 对账。 |
| 历史执行与启动持仓覆盖 | **受限**。缺少原始身份或费用、无柜台仓位身份的双向持仓等情况仍可能阻止启动。 | 首发账户与宿主恢复合同须有明确的事实来源及人工处置路径。缺失原生事实继续按未知处理。 |
| 成交费、保证金、资金和结算 | **阻塞**。已有日内费率和独立账户专项，保留未知历史费用与普通平仓混合计费边界。 | 按目标柜台、账户、交易日、合约及费用档取得原始证据，对照逐笔和最终结算。确认实际适用的账户和操作范围。 |
| MD、交易日历、历史预热 | **离线已验，部署覆盖待验**。行情恢复、历史请求、合约 Provider 和隔离并发通过统一回归。 | 真实前置和目标合约的连续性、独立行情对照、日历覆盖及策略启动所需历史窗口。随仓库日历当前覆盖 2026 年，跨年部署需经校验的年度发布物。 |
| 发行回归和容量 | **离线已验，容量待验**。本地 Release 完成多合约采样及持续运行，配对性能基线仍缺失。 | 按目标会话流量验证原生队列、见证保留容量、峰值与停机，并在同一测量契约下做基线对比。 |
| Capitus 接入 | **外部待办**。本机 Capitus 仍锁定 crates.io Nautilus 0.69.0；Adapter 锁定 0.71.0 git `930aa1a2`。 | 统一所有 Nautilus crate 的版本和来源，检查依赖树，编译并运行最小 DataClient、Provider 和只读 LiveNode，再完成目标策略、历史和执行配置验收。 |

## 2026-12-19 离线候选验收

干净工作树 `e2e706f` 执行 `CARGO_NET_OFFLINE=true bash test.sh --full --release`，退出码 0。顶层 14 项执行成功、9 项延期、2 项阻塞。执行与账户子报告 29 项成功、18 项旧场景延期。原厂 CTP 6.7.13 和 OpenCTP 6.7.11 的库测试各 527 通过、21 忽略、0 失败。行情恢复子报告 11 项成功，两套 SDK 的 Provider 和行情与历史重叠场景也通过。数据专项 32 项成功，包括 CtpBar 存储往返、12 合约 43,212 帧的 Release 回放和两组各 864,240 帧的持续运行。Release 配对性能因缺少兼容的 mimalloc 基线延期。

本机证据保存于 `test_data/local/evidence/validation/project.ykOSFv`，根清单 SHA-256 校验通过 125 份文件。顶层阻塞为生产执行和缺少柜台仓位身份时的启动双向持仓恢复。柜台与账户、跨交易日、真实行情及 Capitus 联调等待对应环境和证据。

## 离线验收与运行配置

- 一次统一回归使用 `bash test.sh --full --release`，两个 SDK 分开构建。证据记录在 `test_data/local/evidence/validation`。配对性能只有处于同一依赖和测量契约的基线才可比较。
- 先完成 Adapter 自身的离线验收，再使用同一 Adapter 在目标环境验证柜台和账户。完成这两层验收后进入 Capitus 集成。
- `execution-account` 同时执行两套 SDK 的只读端到端示例、隔离报撤单及成交、标准对账和 Redis 恢复。只读示例覆盖合约加载、账户对账、历史预热、实时行情、预热不足退出和 SDK 释放。`md-recovery`、Provider 与数据专项记录独立的行情故障恢复、合约发现、回放与存储证据。
- CTP 专用 LiveNode 使用 `reconciliation: true`、`generate_missing_orders: false`、`reconciliation_lookback_mins: None`、有限的启动对账超时。运行期 open check 如启用，使用无 lookback 请求。多 Adapter 宿主须核对全局合成订单策略及其影响。
- 如启用周期持仓检查，把 `reconciliation_startup_delay_secs` 设为至少覆盖 `position_check_lookback_mins * 60` 秒。以本次成功完成的启动对账为起点，先由私有回报处理同代活动。在完整窗口可用后，由周期检查补查可验证成交。超出本会话的窗口是查询失败，宿主应保留未完成对账状态和明确的告警。发生断线或重启时重建相同的覆盖边界。

## 旧恢复场景与当前离线证据

回归中的 18 条 `DEFERRED_STANDARD_RECONCILIATION` 对应两个 SDK 各九条旧入口。下表说明现有标准流程覆盖的行为及仍需验收的边界。实际运行结果以当前候选的逐项退出码为准。

| 旧入口 | 当前标准流程 | 待验边界 |
| --- | --- | --- |
| `trader-fills` | `public-mass` 在六个市场夹具验证启动成交、后续私有成交和原生身份。 | 目标柜台历史覆盖及原始身份、费用。 |
| `trader-fills-overnight` | `r4-rollover` 验证两进程恢复、跨日身份复用及平昨；Trader lifecycle 验证隔离会话退休。 | 实际交易日切换、隔夜仓与结算。 |
| `trader-fills-multi` | `startup-scope`、`periodic-gross-position` 和 `periodic-zero-position` 验证多合约启动范围、运行期双向持仓和显式零仓。 | 缺少原生仓位身份的双向持仓启动；真实账户多品种覆盖。 |
| `trader-fills-detail-mismatch` | `r3-physical-refresh` 验证冻结不一致时停用可平量，并按独立原生快照恢复；标准执行使用委托、成交和持仓报告。 | 柜台的真实冻结、今昨仓和缺行语义。 |
| `trader-fills-private-live` | `public-mass` 和 `public-rates` 验证运行期私有成交及 Core 入账。 | 柜台私有回报及查询窗口覆盖。 |
| `trader-fills-command-replies` | `native-commands` 验证隔离报撤、拒绝、结果不明、迟到回报与重试。 | 目标账户的实际命令准入及协议行为。 |
| `trader-fills-stop-during-recovery` | `startup-stop`、`startup-hosted-stop` 和 `startup-timeout` 验证启动对账等待中的信号、停止与期限；`runtime-stop` 验证运行期停机。 | 目标柜台慢查询时的停机和恢复。 |
| `trader-fills-new-order` | `runtime-private-stop` 和 `runtime-timeout-recovery` 验证原生报告查询未完时仍交付私有委托。 | 目标柜台启动快照与新增私有委托交错时的覆盖。 |
| `trader-fills-private-trade` | `receipt-fill` 验证报告收取与私有成交交错、重复抑制和旧报告失效。 | 真实迟到窗口、跨会话覆盖和回收边界。 |

正式柜台和 SimNow 访问按 [环境与授权约定](../development/test-environments.md) 执行。 [执行专项记录](trader-checkpoint.md) · [行情验收](data-acceptance.md) · [宿主集成与历史范围](system-integration-review-20261214.md)
