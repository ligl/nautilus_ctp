# 第三方历史行情：可核对什么

原生 CTP 快照和接收时间是已采事实。Goldminer（GM）的历史 Tick 可作独立对照，不是 CTP SDK 的历史接口，也不是实时 Adapter 依赖。WH6、GM 或交易所日终统计只能支持各自字段和采样口径。某时段两份文件相同，不等于证明没有共同缺失，更不等于交易所逐笔成交完整。

## 时间、字段与重数

- 先固定实际合约、业务日、交易阶段和观察范围，再比较共同字段。保留原始时间标签、缺省/哨兵、重复行及顺序。相同快照可能重复出现；出现次数不同不能直接记作网络丢包。
- 独立源的时间标签不等于 Adapter 的原生接收时间，不用固定半秒偏移跨合约或跨阶段套用。缺失成交量、持仓量、盘口或接收时刻都不能填零；日线 LAST 收线和最终结算统计是不同事实。
- 盘后 `reconcile` 只在既定映射、同一连续阶段的实采左右锚点、位置唯一等条件满足时补齐允许的字段；推导的 `ts_init` 不冒充已采时间。核对不完整时保留未决，不覆盖原始录制。完整规则见[存储契约](ctp-md-store.md#3-盘后-tick-对账与独立-bar-聚合)，操作见[工具指南](../../tools/ctp-md-store/README.md#53-盘后运行)。

## CtpBar 本地历史

CTP 客户端从同一 [Nautilus Catalog](ctp-md-store.md#4-live-预热和-backtest) 提供标准 Bar 投影或完整 CtpBar，不在请求时查询第三方。需要把同窗两种事件供给回测时，使用 [`CtpBar::into_backtest_data`](../../src/market_data/bar.rs) 的顺序，避免重复驱动标准 Bar。

SDK 无关的离线研究可直接读取 Catalog 中的 CtpBar，使用同一生产 Bar 计划窗口进行覆盖核对，而不启动 Native 会话或客户端。合约定义的选择和时间可见性仍须由消费者独立校验；详见[无 SDK 历史读取与计划窗口](ctp-md-store.md#无-sdk-历史读取与计划窗口)。

## 历史样本的证据边界

记录过 RB2701 日盘重叠区间 7,899/7,899 条一致；夜盘同合约的 native 10,858 条与 GM 10,860 条并不完全相同。不能据日盘样本宣布全交易日、所有品种或盘后结算均已验证。原窗口、字段和原始输入指纹保留在以下固定版本：

<a id="h2-实施记录2026-12-16"></a>
<a id="h3-原生夜盘边界复核2026-12-17"></a>
<a id="h3-六合约夜盘双源对照2026-12-17"></a>
<a id="h3-rb-夜盘负半秒假设复核2026-12-17"></a>

[H2 候选对齐](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/design/ctp-historical-market-data.md#h2-实施记录2026-12-16) · [原生夜盘边界](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/design/ctp-historical-market-data.md#h3-原生夜盘边界复核2026-12-17) · [六合约双源对照](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/design/ctp-historical-market-data.md#h3-六合约夜盘双源对照2026-12-17) · [RB 夜盘半秒假设](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/design/ctp-historical-market-data.md#h3-rb-夜盘负半秒假设复核2026-12-17)。
