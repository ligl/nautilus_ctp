# Trading Calendar 文件格式

状态：Adapter 已实现格式加载与校验，尚未完成六所历史规则核验；示例不是生产数据。与 [模块设计](trading-calendar-module.md) 配套。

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

day 必填且非空，night 可选；day_without_night 可选，仅在品种当日没有计划夜盘且日盘安排不同于 day 时替代 day。没有该字段则使用 day。纯日盘类别不得定义 day_without_night。不保留 day_with_night。是否有夜盘由日期映射和类别共同决定。day 锚定交易日期，night 锚定夜盘自然日期。start_day_offset 和 end_day_offset 均默认 0；日盘仅允许 0，夜盘允许 0 或 1，独立凌晨时段两个端点均为 1。时段左闭右开，实际绝对时段必须有序且不重叠。phase 候选值 auction_ordering、auction_matching、continuous、cancel_only，表示计划阶段而非实时权限。

assignments 按类别批量列出品种。使用大写 CTP ProductID（ASCII 字母及数字；允许非首尾、非连续的连字符）。valid_from 包含、valid_until 不包含，均为交易日期。每品种每已知交易日最多一个有效归属；缺失归属为未知。类别引用必须存在。历史规则变化新增类别并调整有效区间，不以新规则覆盖旧类别。常规类别包括商品纯日盘、夜盘至23:00/01:00/02:30、股指及国债期货等，完整历史清单待核实。

## 完整性与跨文件合并

年度文件按交易日期所属年份存放完整 TradingDay，night 可以跨年。只声明交易日期覆盖，不配置夜盘覆盖或年度依赖；夜盘自然日期映射及其覆盖由交易日事实推导。

领域不变量：若自然日 D 存在夜盘，其所属交易日必须是严格晚于 D 的第一个交易日 T；不要求 D 本身为交易日，也不要求每个交易日存在夜盘。每个交易日最多一个夜盘开始日期，每个夜盘日期最多一个归属。该不变量作为当前设计契约，六所历史规则仍待正式核验。

合并全部年度文件后，校验日期、覆盖及夜盘归属。若 D 与其后首个已知交易日 T 之间的 (D,T] 交易日期事实连续完整，则 D 的夜盘事实由 T.night 唯一决定：相等为有夜盘，否则为无夜盘。相邻交易日之间可线性生成映射；连续覆盖首段同样适用。尾部缺少后续交易日或中间覆盖缺口时，无法证明的夜盘事实保留未知。显式正映射直接作为已知事实使用，即使中间日期覆盖有缺口；不得据此宣称其他日期事实完整。若已知中间交易日违反归属不变量，加载失败。不得把缺失年度解释为休市。

日盘仅发生于交易日期当天；夜盘仅发生于起始自然日及次日，全部夜盘时段必须在所属日盘开始前结束。绝对区间按时区解析，拒绝未明确解决的歧义或不存在的本地端点；同品种跨交易日的已知时段不得重叠。

## 严格文件校验

所有文件 DTO（年度、交易日、类别、时段、归属等）拒绝未知字段，避免拼写错误被解释为缺省事实；实现使用 Serde 拒绝未知字段，并使用 TOML 原生本地日期和时间值。schema_version 必须受支持，exchange 与目录一致，覆盖起止均属于文件年度且有序，days 唯一递增且位于覆盖内。night 严格早于 date；同品种有效归属区间不得重叠，即使重叠处没有已知交易日。拒绝非法引用及索引溢出，不静默修复或默认补齐必要事实。

## 特殊安排及覆盖

交易所休市删除对应交易日，取消夜盘省略 night；品种临时调整通过短期类别归属表达，不引入 override。合约级限制归 Adapter/Instrument 层。加载验证事实合法性，初始化推导品种覆盖，消费者使用前验证所需范围。缺失事实不等于休市或未上市。正式数据生产和来源核验不属于本模块。
