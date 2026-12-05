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
night_coverage_start = 2026-12-03
night_coverage_end = 2026-12-07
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
category_coverage_start = 2026-01-01
category_coverage_end = 2026-12-31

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

day 必填，night 可选；day_without_night 可选，仅在品种当日没有计划夜盘且日盘安排不同于 day 时替代 day。没有该字段则使用 day。纯日盘类别不得定义 day_without_night。不保留 day_with_night。是否有夜盘由日期映射和类别共同决定。day 锚定交易日期，night 锚定夜盘自然日期。start_day_offset 和 end_day_offset 均默认 0；日盘仅允许 0，夜盘允许 0 或 1，独立凌晨时段两个端点均为 1。时段左闭右开，实际绝对时段必须有序且不重叠。phase 候选值 auction_ordering、auction_matching、continuous、cancel_only，表示计划阶段而非实时权限。

assignments 按类别批量列出品种，valid_from 包含、valid_until 不包含，均为交易日期。每品种每已知交易日最多一个有效归属；缺失归属为未知。类别引用必须存在。历史规则变化新增类别并调整有效区间，不以新规则覆盖旧类别。常规类别包括商品纯日盘、夜盘至23:00/01:00/02:30、股指及国债期货等，完整历史清单待核实。

## 完整性与跨文件合并

交易日期覆盖和夜盘起始自然日期覆盖独立，均为闭区间。年度文件按所属交易日期年份存放完整 TradingDay，night 可以跨年。night_coverage_start/end 声明该文件对该自然日期范围的夜盘映射完整性：范围内未引用的夜盘日期确定无夜盘，范围外未引用则未知。显式映射本身是正事实。合并所有文件后校验重复日期、重复夜盘归属及覆盖冲突；任何其他文件的正映射不得与某文件的完整性声明冲突。覆盖间断保留未知。跨年声明允许，但生产者必须协调文件边界，不能声明尚未掌握的映射。

category_coverage_start/end 为类别全集完整性的闭区间（所属交易日期）。范围内所有可能类别必须已定义，归属缺失仍为未知。范围外不得以现有类别并集排除未知时段。对未知夜盘归属，若无法证明所有可能所属交易日期均在类别完整范围内，则不得用类别并集排除该候选；保守返回未知。该字段是上一轮完整性契约的具体化，不是品种归属有效期。

日盘仅发生于交易日期当天；夜盘仅发生于起始自然日及次日，全部夜盘时段必须在所属日盘开始前结束。不得假设 night 必为上一交易日。绝对区间按时区解析，拒绝未明确解决的歧义或不存在的本地端点；同品种跨交易日的已知时段亦不得重叠。

## 特殊安排及覆盖

交易所休市删除对应交易日，取消夜盘省略 night；品种临时调整通过短期类别归属表达，避免独立 override 规则引擎。合约级最后交易日限制由 Adapter/Instrument 层处理，待核实生命周期语义。交易日期覆盖与时间戳覆盖不同，跨年度夜盘按全局事实及独立覆盖声明处理，缺失不能视为休市。初始化校验 schema、交易所、覆盖、日期、引用、有效区间及实际时段冲突。正式数据生产和来源核验不属于本模块。
