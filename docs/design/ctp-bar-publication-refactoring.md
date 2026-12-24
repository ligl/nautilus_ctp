# CTP Bar：收线、发布与消费

<a id="52-bounded-implementation-review-disposition"></a>
## 收线不等于完整市场事实

每个合约共享源观察与交易日计划，每个 BarType 独立维护已接纳的窗口、覆盖及退役状态。计划失败不复用过期计划，也不把单一 Bar 计划错误传播给无关的 Quote/TradeTick。价格、累计量、源时间顺序与传输连续性各自判断。[窗口、半秒归属及日终反例](ctp-bar-aggregation.md)。

| 窗口 | 退役时机 |
| --- | --- |
| 日内普通窗 | 时钟预算默认 2000ms。若同一连续阶段的后窗已有合格进展（可为无成交），前窗覆盖完整，可按「前窗结束、后窗接收」两时刻中较晚者提前收线。无效观察不提供该证据。 |
| 日内阶段尾窗 | 使用独立 phase-end 预算，默认 2000ms。不会因休市后零差或下一阶段进展而提前收线。无需硬性规定“收盘前最后若干秒必须有 Tick”。 |
| 交易日/周窗 | 固定结束后 2000ms，不受上述两项日内参数影响。时钟到期仍须覆盖最终计划阶段；完全没有观察到最后阶段/交易日会使已聚合量失效。 |

预算按毫秒配置及检查换算；400/1000ms 和 0/0 都是比较条件，不是线上配置。等待上界取两项日内预算和固定 2000ms 中的最大值。[预算与退役判断](../../src/data/bars.rs)。

[Live 会话](../../src/data/live_session.rs) 同时冻结 cutoff 和当时已占位的 callback FIFO 前缀；先消费该有限前缀，再按同一 cutoff 退役所有已到期窗。后续 callback 不延长此前缀。[Replay](../../src/data/replay.rs) 按记录接收时刻推进，不按源时钟倒推可见性。窗口结束是 `ts_event`，实际发布时刻是 `ts_init`。已退役窗不因迟来观察重开。这是有限等待契约，不保证收到全部盘后记录。

**怎样核量。** 每个 BarType 独立记账：`published_quantity` 是已成功构造的 Bar 量（不是下游已消费证明），`pending_quantity` 是当前暂存量，`late_quantity` 是迟到/退役窗拒收的采样量，`unallocated_quantity` 是已知却无法归窗的量，而 `invalidated_quantity` 是失效窗中原有量或准入后被拒的已知直接增量。无法归属的区间可同时使旧窗失效，但新差量和被丢弃的旧量不重复记。中断清理待定窗、覆盖、参考价及订阅基线，保留退役边界；停机后看到的失效量可能含正常清理的未完窗口。这五项描述已投影的量，不要求之和等于原生累计 Volume：订阅前历史、未知差值及无法投影的事实不在同一分母。

## 标准 Bar 与 CtpBar

同一 BarType 的标准和扩展订阅共享一次原生订阅、一次聚合和一个截止时间；后加入的订阅者附着到已有序列，最后撤销时退役。只要有任一输出需求，就先交付一份合格的标准 Bar；只有存在扩展需求且末个合格观察具有有效 OI，才再发布一份 `CtpBar` CustomData。无效 OI 不阻断标准 Bar。合格的零成交观察可以更新窗口 OI（包括变为无效），不能独立形成窗口。

[CtpBar](../../src/market_data/bar.rs)含同源 OHLCV、BarType、两个时间以及必填的整手持仓量；实值零合法。若通过子周期构造父线扩展，`from_last_child` 要求真正的最后子 Bar 及其匹配扩展；直接按 Tick 聚合可观察到没有发布子 Bar 的时段内的 OI，二者不能任意替代。

| 消费方式 | 约束 |
| --- | --- |
| 实时订阅 | 标准 Bar 按 BarType 交付到原生 Cache/指标路径。CtpBar 使用显式 client ID 和 `CtpBar::data_type(bar_type)`；只消费扩展时用 `bar()` 驱动指标，不与自动标准更新重复计数。 |
| 策略预热 | `request_bars` 读标准 OHLCV 投影；`request_data` 读完整 CtpBar。二者来自[同一个 Catalog 分区](ctp-md-store.md)，不要求两份持久化记录。按请求覆盖和可见时点检查结果，不能将历史不足当成预热成功。 |
| 回测 | 同一窗口需要两种事件时，`into_backtest_data` 按“标准 Bar → 自定义扩展”生成；只有一个标准 Bar 驱动撮合，不能再独立送第二根同窗标准 Bar。 |

## 验证边界

固定 RB2701 原生录制对 WH6 的 1m 样本中，默认及 hybrid 均匹配 44 个普通窗、4 个开盘窗和 2 个收盘窗；零延迟只匹配 40 个普通窗。相同录制重复运行不是独立样本。这不验证全部已启用品种和周期，也不证明真实前置故障、吞吐或盘后最终性。[固定样本与 oracle](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/design/ctp-bar-publication-refactoring.md#52-bounded-implementation-review-disposition)；[当前行情证据](../testing/data-acceptance.md)。

<a id="53-s-migration-of-legacy-non-calendar-test-paths-2026-12-10"></a>
已退役的非日历 fixture 及替代断言见[固定迁移记录](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/design/ctp-bar-publication-refactoring.md#53-s-migration-of-legacy-non-calendar-test-paths-2026-12-10)，不是另一套生产收线规则。
