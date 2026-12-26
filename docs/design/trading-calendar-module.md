# 交易日历：加载与查询

[TradingCalendar](../../src/calendar/mod.rs) 从本地[年度文件与时段模板](trading-calendar-format.md)加载计划事实。实例加载后不可变；行情客户端持有 `Arc<TradingCalendar>`，Live 与 Replay 使用同一套查询。日历不访问柜台、不发布实际市场状态、不决定报撤单权限，也不替聚合器分配收盘 Tick。

## 输入与覆盖

- `TradingCalendar::load(root)` 校验日历、夜盘归属和品种时段，编译为可共享的绝对时间区间；`exchange(CtpExchange)` 取得某交易所的视图。品种输入为规范化代码，不从 `.CTP` venue 猜实际交易所。
- 交易日和夜盘自然日分别记录。自然日的盘中查询需要该日的日盘、前一天和当天起始的夜盘映射，以及相关品种时段都可判定；缺年度、缺归属、缺品种覆盖不能解释为休市。自然日查询与业务交易日查询并不等价。
- 现有 [config/calendar](../../config/calendar) 为六所各提供 `2026.toml`、`2027.toml`、`schedule.toml` 及数据来源说明。这不是任意年度、所有品种或异常调整的覆盖承诺。核对合约生存期和实际来源后再使用；[生成器](../../tools/ctp-calendar-generator/README.md)输出的是待复核文件。

## 公共查询契约

| [ExchangeCalendar 方法](../../src/calendar/query.rs) | 返回语义 |
|---|---|
| `is_trading_day`；`previous_trading_day` / `next_trading_day` | 已知日期是否开市；严格早于/晚于给定日期，不穿过未知区间 |
| `trading_days(start, end)` | 两端均包含，返回已知交易日切片；范围反转或覆盖不足报错 |
| `sessions(product, trading_day)` | 指定品种及业务交易日的全部计划阶段；确定非交易日可返回空切片 |
| `session_at(product, time)` | 用 `start <= time < end` 查询；`Some` 命中阶段，`None` 为已知非交易时段 |
| `previous_session` / `next_session` | 分别取最近的 `end <= time`、`start > time` 的完整时段，不裁剪 |
| `validate_coverage(product, start, end)` | 检查所需自然日期闭区间的完整性，不修改日历 |

`TradingSession` 包含业务日、开始/结束时间、阶段（报单竞价、集合撮合、连续交易或只撤单）。`CalendarQueryError` 区分 `UnknownProduct`、`OutOfCoverage` 和 `InvalidDateRange`；加载非法文件是另一类错误。覆盖证据不足时，不能用 `None`、空切片或 `false` 代替错误。多周期 Bar 跨休市如何累计交易时长见[聚合契约](ctp-bar-aggregation.md)。

[日历回归](../../tests/calendar.rs)涵盖跨年、周末夜盘、半开端点和未知覆盖。查询成本可用[独立基准](../../tests/calendar_performance.rs)测量，不从索引形状推断生产延迟。[原始设计及索引权衡](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/design/trading-calendar-module.md)。
