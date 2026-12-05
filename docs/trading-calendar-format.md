# Trading Calendar 文件格式

状态：设计候选，尚未完成六所历史规则核验；示例不是生产数据。与 [模块设计](trading-calendar-module.md) 配套。

## 职责与组织

Adapter 只消费本地 TOML 文件，不生产数据、不抓取公告、不调用外部服务、不推断缺失日期。按 SHFE、INE、DCE、CZCE、CFFEX、GFEX 分目录，每个目录包含 schedule.toml 和 YYYY.toml。年度仅为物理组织边界。

## 年度文件

```toml
schema_version = 1
exchange = "SHFE"
coverage_start = 2026-12-04
coverage_end = 2026-12-08
days = [
    { date = 2026-12-04, night = 2026-12-03 },
    { date = 2026-12-07, night = 2026-12-04 },
    { date = 2026-12-08, night = 2026-12-07 },
]
```

coverage_start/end 均包含端点。覆盖内未列出的日期为非交易日，覆盖外未知。date 是交易日期；night 是归属该交易日的夜盘起始自然日期，可跨年度；缺失表示交易所未安排夜盘，而非数据未知。周五夜盘归属后续周一交易日。文件必须完整列出声明覆盖内的交易日；交易日期唯一、递增，night 早于 date 且不能归属多个交易日。交易所安排夜盘不代表每个品种参与。

## schedule.toml

类别是交易所内有限、可枚举、自包含的标准时段定义；品种只维护历史类别归属。类别标识由文件定义，不硬编码为 Rust enum。以下为结构示例，非核实后的规则及归属。

```toml
schema_version = 1
exchange = "SHFE"
timezone = "Asia/Shanghai"

[schedules.DAY_ONLY]
day = [
    { start = 08:55:00, end = 08:59:00, phase = "auction_ordering" },
    { start = 08:59:00, end = 09:00:00, phase = "auction_matching" },
    { start = 09:00:00, end = 10:15:00, phase = "continuous" },
    { start = 10:30:00, end = 11:30:00, phase = "continuous" },
    { start = 13:30:00, end = 15:00:00, phase = "continuous" },
]

[schedules.NIGHT_0230]
day = [
    { start = 08:55:00, end = 08:59:00, phase = "auction_ordering" },
    { start = 08:59:00, end = 09:00:00, phase = "auction_matching" },
    { start = 09:00:00, end = 10:15:00, phase = "continuous" },
    { start = 10:30:00, end = 11:30:00, phase = "continuous" },
    { start = 13:30:00, end = 15:00:00, phase = "continuous" },
]
night = [
    { start = 20:55:00, end = 20:59:00, phase = "auction_ordering" },
    { start = 20:59:00, end = 21:00:00, phase = "auction_matching" },
    { start = 21:00:00, end = 02:30:00, end_day_offset = 1, phase = "continuous" },
]

[[assignments]]
schedule = "DAY_ONLY"
products = ["WR"]
valid_from = 2026-01-01
valid_until = 2027-01-01

[[assignments]]
schedule = "NIGHT_0230"
products = ["AU", "AG"]
valid_from = 2026-01-01
valid_until = 2027-01-01
```

day 必填，night 可选；day_without_night 可选，仅在品种当日没有计划夜盘且日盘安排不同于 day 时替代 day。没有该字段则使用 day。不保留 day_with_night。是否有夜盘由日期映射和类别共同决定。day 锚定交易日期，night 锚定夜盘自然日期。end_day_offset 默认 0，跨午夜显式为 1。时段左闭右开，实际绝对时段必须有序且不重叠。phase 候选值 auction_ordering、auction_matching、continuous、cancel_only，表示计划阶段而非实时权限。

assignments 按类别批量列出品种，valid_from 包含、valid_until 不包含，均为交易日期。每品种每已知交易日最多一个有效归属；缺失归属为未知。类别引用必须存在。历史规则变化新增类别并调整有效区间，不以新规则覆盖旧类别。常规类别包括商品纯日盘、夜盘至23:00/01:00/02:30、股指及国债期货等，完整历史清单待核实。

## 特殊安排及覆盖

交易所休市删除对应交易日，取消夜盘省略 night；品种临时调整通过短期类别归属表达，避免独立 override 规则引擎。合约级最后交易日限制由 Adapter/Instrument 层处理，待核实生命周期语义。交易日期覆盖与时间戳覆盖不同，跨年度夜盘必须合并相邻年度数据，缺失不能视为休市。初始化校验 schema、交易所、覆盖、日期、引用、有效区间及实际时段冲突。正式数据生产和来源核验不属于本模块。
