# WH6 跨交易所行情样本

数据于 2026-12-05 从 Win 虚拟机的 WH6 6.8.964 下载到客户端缓存，再导出至 Ubuntu。各合约各周期均取自 WH6 对应的原始缓存，保留了原始时间标签。分钟、小时、日线及周线独立保存。共 6 家交易所、15 个合约、105 份行情 CSV，包含 160,792 根 K 线。每个合约保存 6,000 根 1 分钟线。

- [manifest.csv](manifest.csv) 逐文件记录交易所、合约、WH6 内码、时段类型、周期、K 线条数、实际首尾时间、缓存来源和 SHA-256。
- [session-samples.csv](session-samples.csv) 记录 2026-12-04 交易日逐合约从分钟缓存观察到的连续区间。区间右端为最后一分钟起点加一分钟，缺分钟照实保留。
- 各合约目录中的 `raw/` 是原样复制的 WH6 缓存。CSV 限定北京时间 2026-03-01 至 2026-12-05，避免前一年度同月合约复用内码。原始二进制仍可能含旧合约。郑商所保留 WH6 原生代号 `SR701` 和 `AP701`，对应 2027 年 1 月合约。
- CSV 保留缓存末尾记录。其中周五夜盘后的日线和周线可能仍在形成，验收时按对应业务日和收盘时刻判断是否已收盘。分钟数据中的缺柱也保留原状。
- 时段分类采用各产品常规交易时段，并对照 12 月 4 日交易日的实际分钟标签。[上期所与上期能源交易时间](https://www.shfe.com.cn/services/calenderandholidays/tradinghours/) · [各交易所品种交易时段](https://futures.cmschina.com/main/busihall/transaction/riskmanage/tradingtime/index.shtml) · [广期所碳酸锂合约](https://www.gfex.com.cn/en/LithiumCarbonateO/202601/bfb5c3606c8e4736abc7a82acc9bb520/files/6172e018686548e69c26a7d1ce6357e7.pdf#page=7)
