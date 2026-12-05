# 上期所 2026 年交易日历来源

2026-12-05 核对。年度文件覆盖 2026-01-01 至 2026-12-31 的交易日期，含 242 个交易日和 235 个有夜盘起始自然日的交易日。品种时段首批覆盖螺纹钢（RB）、热轧卷板（HC）和石油沥青（BU）期货。

- 年度休市以交易所公布的 2026 年安排为依据。常规交易按周一至周五，节假日和调休周末按交易所公告处理。 [上期所休市安排](https://www.shfe.com.cn/services/calenderandholidays/holiday/)
- 三个品种共享一套日盘和夜盘时段。日盘和夜盘分别含申报、撮合和连续交易阶段。三个品种的常规夜盘于当日 23:00 结束。 [上期所交易时间](https://www.shfe.com.cn/services/calenderandholidays/tradinghours/) · [上期所日盘集合竞价研究](https://www.shfe.com.cn/services/marketresearch/magazine/202408/W020240814416403834724.pdf)
- 普通夜盘归属之后首个交易日。周五晚可归属下周一，节前取消的夜盘从恢复交易的首个交易日省略，恢复当晚的夜盘写在下一交易日下。

| 节假日 | 停夜盘自然日 | 恢复日盘 | 公告 |
| --- | --- | --- | --- |
| 元旦 | 2025-12-31 | 2026-01-05 | [上期发〔2025〕385 号](https://www.shfe.cn/publicnotice/notice/202512/t20251226_829924.html) |
| 春节 | 2026-02-13 | 2026-02-24 | [上期发〔2026〕58 号（东方财富转载）](https://finance.eastmoney.com/a/202602093645646434.html) |
| 清明节 | 2026-04-03 | 2026-04-07 | [上期发〔2026〕127 号](https://www.shfe.com.cn/publicnotice/notice/202603/t20260331_830986.html) |
| 劳动节 | 2026-04-30 | 2026-05-06 | [上期发〔2026〕165 号（东方财富转载）](https://finance.eastmoney.com/a/202604273720305216.html) |
| 端午节 | 2026-06-18 | 2026-06-22 | [上期发〔2026〕238 号](https://www.shfe.com.cn/publicnotice/notice/202606/t20260615_832075.html) |
| 中秋节 | 2026-09-24 | 2026-09-28 | [上期发〔2026〕327 号](https://www.shfe.com.cn/publicnotice/notice/202609/t20260921_833503.html) |
| 国庆节 | 2026-09-30 | 2026-10-08 | [上期发〔2026〕327 号](https://www.shfe.com.cn/publicnotice/notice/202609/t20260921_833503.html) |

自动采集、人工补录和校验发布使用同一套维护入口。 [上期所日历维护工具](../../../tools/calendar/README.md)

遇到跨年夜盘，按所属交易日写入下一年度文件。当前完整自然日查询覆盖至 2026-12-30。2026-12-31 的交易日及当日交易日阶段可用 `sessions` 查询，整天的自然日覆盖要等 2027 年上期所交易日和夜盘归属录入后才能判定。

```bash
cargo run --locked --bin ctp-calendar -- --root config/calendar check
cargo run --locked --bin ctp-calendar -- --root config/calendar check --coverage SHFE RB 2026-01-01 2026-12-30
cargo run --locked --bin ctp-calendar -- --root config/calendar at SHFE RB 2026-10-09T21:00:00+08:00
```
