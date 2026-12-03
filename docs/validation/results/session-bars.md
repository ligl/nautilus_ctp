# CTP-SESSION-BAR-009：多session与非自然日交易日

日期：2026-11-12，Asia/Shanghai。Nautilus锁定`4fe0e3c3b60f05b31f8682f24609d5914ddd4267`。对应Δ06、R07/R08及BAR-P0-01/02/04/05的限定子项。

**结论：在明确给定的人工session/业务交易日配置下，独立适配器聚合并发布标准External Bar的路径可行，实际策略能取得OHLCV、真实自然时间收线点、TradingDay和短柱/聚合策略元数据。已验证按session收短柱与跨session累计有效交易时间两种策略，以及夜盘跨午夜、跨周末和连续业务日。原生聚合只能覆盖部分配置，不能靠一个固定偏移完整实现这些业务日分组。完整CTP行情支持仍未证明。**

## 官方基线与差异

[Bybit parse_kline_bar](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/bybit/src/common/parse.rs#L1040)可把场所K线转换为标准Bar；CTP当前研究的DepthMarketData输入是行情快照，本轮差异在于需要自行规范化累计量、确定session和业务日后再聚合。并非重新测试官方K线转换功能。

锁定[TimeBarAggregator](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/data/src/aggregation.rs#L1540)支持民用时区与固定origin偏移；[官方数据概念文档](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/docs/concepts/data/index.md#L450)说明日历边界不包含交易所session/节假日。ForexSession工具也不等于CTP品种交易日历。

## 先行预期与运行方法

[规格与复现](../../../validation-probes/semantic-probe/SESSION-BARS.md)、[独立fixture](../fixtures/session-bars.json)明确：人工Asia/Shanghai时段，交易日由显式session表定义，输入字段TradingDay须与之匹配。ActionDay/UpdateTime在本profile中表示真实自然时间，保持原事件日期，不将夜盘时间改写为业务日期。

每个case先实际执行原生TimeBarAggregator/VirtualClock，再运行独立聚合候选及新的LiveNode子进程。Native只共用输入规范化，Bar构造由Core完成；两种路径都对照先写入fixture的黄金OHLCV/收线点。没有给原生聚合器注入虚假tick触发flush。

六个真实节点的数据客户端重新从原快照输入运行候选，不读取父进程生成的Bar作为输入。输出经公开DataEvent→DataEngine→实际策略subscribe_bars/on_bar；交易日/短柱/有效交易时长等context经CustomData→subscribe_data/on_data。策略不访问适配器内部状态。验证全部字段、context先于相应Bar、Core缓存数量/最后Bar及累计量守恒。

原生采用LeftOpen/close timestamp，虚拟驱动在同一时间戳先执行定时器、后输入快照，按所声明的[start,end)策略对照。结果只覆盖此明确调度顺序，未验证所有历史/实时边界组合。

## 实际结果

| 场景 | 独立预期 | 原生实际观察 | 补齐路径 |
|---|---|---|---|
| 两段对齐分钟线 | 4根有效柱，休市无柱 | 禁用无更新柱时4根匹配；启用时92根，多出88根零量柱 | 策略收到4根，逐字段匹配 |
| 09:00–10:15、10:30–11:30按session小时线 | 10:00满柱、10:15短柱、11:30满柱 | 原生11:00柱混入休市前后两个session的数据，数量/边界不符 | 三根匹配，10:15柱明确partial |
| 同样时段累计60个有效交易分钟 | 10:00、11:15满柱，11:30余15分钟短柱 | 固定小时边界与交易时间桶不一致 | 第二根跨休市间隙但有效时长为3600秒；三根匹配 |
| 工作日夜盘跨午夜及次日日盘 | 同TradingDay一根，15:00收，量12 | 当地午夜拆成两根；15小时偏移数值与时间匹配 | 策略收到一根，TradingDay=20261112 |
| 周五夜盘/周六凌晨与周一日盘 | 人工TradingDay=20261116，一根量10 | 当地午夜拆成三根；15小时偏移仍拆成两根 | 一根，周一15:00收，原自然时间保留 |
| 连续两个业务交易日 | 两根日线，量12/5；同一自然日21:00随业务日切换累计量重置 | 午夜分组混合业务日；15小时偏移在普通连续日例中匹配 | 两根分别归属20261112/20261113，午夜不重置，同自然日业务日变化可重置 |

累计交易时间用例第二根OHLCV为101/104/101/104、量5，覆盖10:00–10:15及10:30–11:15；收线时间11:15是实际自然时间，并未把休市从时间戳中删除。按session重锚的小时用例则在10:15先收一根短柱，两种定义明确区分。

10组原生配置中，3组数值/收线点匹配黄金，7组暴露所指定policy下的差异。原生匹配只表示该输入与配置的OHLCV/时间正确，不表示原生Bar自动携带TradingDay或获得交易所日历。

3项异常输入也符合独立预期：TradingDay与session表冲突→TRADING_DAY_MISMATCH；休市快照→OFF_SESSION；同TradingDay午夜累计量下降→CUMULATIVE_VOLUME_DECREASE。它们是候选输入模型保护，不是额外真实节点测试，也不证明已解决真实前置重连或回放覆盖。

## 支持范围与剩余问题

此结果证明：通过独立Rust适配器补齐session/交易日聚合，再接入未修改的Nautilus，是已运行的条件可行路径。标准Bar本身没有业务日期和partial/policy字段，必须使用配套CTP context；通用只读取Bar的策略不会自动理解这些额外语义。

本轮是确定性事件时间驱动：候选在每个计划收线点触发，原生用真实VirtualClock定时器；LiveNode实际数据/策略链路运行。它不等于在真实墙钟上跨夜运行，也没有运行BacktestEngine、序列化context到目录并恢复，因此尚不能声明完整回测/实时/持久化等价。

时段、周末归属及交易日配置全部人工指定，未取得真实品种规则、节假日临时调整或实收CTP时间字段样本。输入假定ActionDay有效、同TradingDay累计量连续、已知期初累计0；未知期初、重连、重复、迟到、计数修正、不同前置日期字段行为仍未覆盖。样本LastPrice的OHLCV属于采样快照重建，不保证还原两次快照之间的真实逐笔高低价。

每条Bar流只启用一种定义；同一BarType并行发布多套policy、不同品种日历路由、元数据丢失/恢复、墙钟定时器、真实日历和市场样本仍需CTP差异验证。没有修改Core或根工程依赖。探针新增nautilus-data和jiff直接依赖，均为已有锁定版本，最终锁变化仅为两个依赖边。

完整输入、10组原生输出、6个节点策略/缓存观察、元数据与指纹见[机器记录](session-bars.json)。最终工作目录为target/validation/session-bars-run-003，前两轮输出保留。离线锁定构建、格式检查及文档链接检查通过。后续应优先接真实品种日历与CTP原始行情，裁定实际字段/累计量口径，再验证同定义的回测输入路径。

2026-11-26 补充。相同六个场景已完成Parquet目录回读与策略消费，另验证两交易日样本中半根日线的恢复。真实日历、实收快照和BacktestEngine输入路径仍待验证。[CTP-PERSISTENCE-010](session-bar-persistence.md)
