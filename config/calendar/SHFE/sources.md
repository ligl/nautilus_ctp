# SHFE 2026 交易日历来源

2026-12-07 整理。年度文件覆盖 2026-01-01 至 2026-12-31，含 242 个交易日和 235 个夜盘起始自然日。`schedule.toml` 扩展至数据集列出的 19 个期货品种：`AD, AG, AL, AO, AU, BR, BU, CU, FU, HC, NI, OP, PB, RB, RU, SN, SP, SS, ZN`。

- 交易日及夜盘归属来自上期所公布的 2026 年休市安排，并与 [Markets Open 2026 假期数据](https://marketsopen.today/data/china-exchange-holidays-2026.json)（`2026.10.22-rc.1`，CC BY 4.0）逐日比对，242 个交易日和夜盘映射完全一致。
- 上述品种时段以 [Futures Clock 开放数据](https://futuresclock.com/data/trading-hours.json)（`1.9.21`，数据审阅日 2026-12-04）整理；其汇编要求注明来源，许可范围和免责声明见[许可说明](https://futuresclock.com/data/license.txt)。上期所[官方交易时间](https://www.shfe.com.cn/services/calenderandholidays/tradinghours/)列出的集合竞价和连续交易阶段已保留。
- 集合竞价时段另与三个独立第三方项目交叉核对：[EasyTradingTeam/EasyTrading](https://github.com/EasyTradingTeam/EasyTrading/blob/39fb6e6d9a4b8951b891fe3fdbd0d5ab759f3408/demo_nodejs/lib/Md.js) 和 [akfamily/akquant](https://github.com/akfamily/akquant/blob/414fe8174de51c5c87c44c65f8e5f4989a72d450/src/calendar/schedule.rs) 明确记录日盘 08:55-08:59 报单、08:59-09:00 撮合及有夜盘品种 20:55-20:59 报单、20:59-21:00 撮合；[itfin/Tx](https://github.com/itfin/Tx/blob/c4c80cbf4d97590daa3f56dd12ce05a9b482b2bc/core/ftbase.q) 独立记录竞价前时段及 09:00/21:00 连续交易开始，与上期所官方时段相符。其余交易时段仍按 Futures Clock，并非官方完整合约清单。
- Futures Clock 的 live-linked 品种清单不等同于 CTP 实时合约查询结果，也不能证明覆盖全部曾上市或当前可挂牌品种。其部分记录的 `scheduleValidFrom` 落在 2026 年内；因未取得相应历史快照，本配置将列出的时段用于全年，年内变更仍需按交易所公告核验。该数据是用户同意的第三方补充，不替代官方公告。

上期所年度休市公告中的夜盘取消日和恢复日：

| 节假日 | 停夜盘自然日 | 恢复日盘 | 公告 |
| --- | --- | --- | --- |
| 元旦 | 2025-12-31 | 2026-01-05 | [上期发〔2025〕385 号](https://www.shfe.cn/publicnotice/notice/202512/t20251226_829924.html) |
| 春节 | 2026-02-13 | 2026-02-24 | [上期发〔2026〕58 号转载](https://finance.eastmoney.com/a/202602093645646434.html) |
| 清明节 | 2026-04-03 | 2026-04-07 | [上期发〔2026〕127 号](https://www.shfe.com.cn/publicnotice/notice/202603/t20260331_830986.html) |
| 劳动节 | 2026-04-30 | 2026-05-06 | [上期发〔2026〕165 号转载](https://finance.eastmoney.com/a/202604273720305216.html) |
| 端午节 | 2026-06-18 | 2026-06-22 | [上期发〔2026〕238 号](https://www.shfe.com.cn/publicnotice/notice/202606/t20260615_832075.html) |
| 中秋节 | 2026-09-24 | 2026-09-28 | [上期发〔2026〕327 号](https://www.shfe.com.cn/publicnotice/notice/202609/t20260921_833503.html) |
| 国庆节 | 2026-09-30 | 2026-10-08 | [上期发〔2026〕327 号](https://www.shfe.com.cn/publicnotice/notice/202609/t20260921_833503.html) |

夜盘归属所属交易日；周五夜盘可归属下周一交易日。节后首个交易日没有前一晚夜盘，恢复交易当晚的夜盘归属下一交易日。跨年夜盘和自然日覆盖仍须结合下一年度日历判断。
2027 年度文件已补充，2026 年末夜盘归属可由下一年度交易日核验。

```bash
cargo run --locked --bin ctp-calendar -- --root config/calendar check
cargo run --locked --bin ctp-calendar -- --root config/calendar check --coverage SHFE RB 2026-01-01 2026-12-30
cargo run --locked --bin ctp-calendar -- --root config/calendar at SHFE RB 2026-10-09T21:00:00+08:00
```

## 2027 年计划日历（2026-12-26）

- GM 3.0.193 年度采集返回 243 个交易日、236 个夜盘起始自然日，与[年度休市公告或转载](https://www.shfe.com.cn/publicnotice/notice/202612/t20261218_834543.html)所列休市安排核对一致。夜盘锚点按相邻交易日推导。
- 品种归属按 GM 已返回合约存续期与标准时段生成。新增 GM 返回的 CM、WR 时段归属。 缺失覆盖保留未知，待新的合约证据更新；临时调整仍需交易所公告核验。
- 原始归档及校验摘要见[当前验收记录](../../../docs/testing/trader-checkpoint.md)。
