# Trading Calendar 模块设计

状态：设计候选，未实现、未进行性能实测。文件契约见 [Trading Calendar 文件格式](trading-calendar-format.md)。

## 定位与边界

为实时交易及历史回测提供统一、确定、高性能的计划交易日历查询。纯 Rust，复用 NautilusTrader 机制，绝不修改 Core。本地文件为唯一计划数据来源；不负责数据生产、网络查询、实际市场状态或订单权限。CTP 业务交易日、行情时间戳解析归 Adapter；实际市场状态使用 Nautilus InstrumentStatus；合约生命周期由 Instrument/Adapter 负责；行情聚合及执行归 Nautilus。

## 领域模型

TradingDay：交易日期及可选夜盘起始自然日期。ScheduleCategory：交易所内有限的共享时段类别。ProductAssignment：品种在历史有效区间内所属类别。TradingSession：由日期和类别计算得到的轻量值对象，包含 trading_day: Date、start/end: UnixNanos、phase: TradingPhase。Date 使用 jiff::civil::Date。TradingPhase 候选枚举 AuctionOrdering、AuctionMatching、Continuous、CancelOnly；休市不是阶段。计划阶段不等于实时权限。

## 内存布局（候选）

初始化编译，运行时不可变共享。按交易所组织连续数组：
- trading_days: Box<[TradingDay]>，保存日期及日盘、夜盘时间锚点。
- civil_days: Box<[CivilDayEntry]>，自然日整数偏移直接寻址。每项包含 day、night_start、night_carry 三个候选 TradingDayIndex，分别表示当日日盘、当晚开始及前晚延续的夜盘。必须区分不存在与未知。
- schedules: Box<[ScheduleCategory]>，类别名称初始化映射为整数 ScheduleId；共享 day、night、可选 day_without_night 时段模板。
- products: Box<[ProductAssignment]>，按交易日索引直接取得 ScheduleId，未知归属使用保留值。
- SessionPeriod 保存 start_offset_ns、end_offset_ns、phase。跨午夜结束偏移可超过24小时。

优先共享模板、按需计算绝对时段，而非每品种完整展开。以固定时区偏移区间为例，绝对时段由自然日零点加纳秒偏移计算；历史时区变化必须在初始化时正确处理，不得对全部历史硬编码 UTC+8。完整按类别预展开作为基准对照。最终布局以正确性与实测决定。

100品种、30年、每年245交易日、u16 ScheduleId 的归属数组约1.4 MiB；此为单项估算，不是模块总内存。避免运行时字符串解析、历史规则遍历、动态分配、查询锁、网络或文件 I/O。无状态查询，不默认引入游标。预绑定品种整数索引，避免热路径重复名称解析。只在业务确需时查询，不要求每 Tick 无条件调用。

## 查询算法

时间戳定位自然日索引，获取最多三个候选交易日；分别取得该品种在候选交易日的类别，选择对应夜盘或日盘模板，计算绝对区间并比较。品种类别变化以所属交易日为准（周五夜盘属于周一，使用周一类别）。不硬编码凌晨/日盘/晚间分界。目标 O(1+K)，K 为少量候选时段数量，与历史长度无关。支持乱序和随机查询。自然日定位须满足时区及覆盖契约。

## 接口候选

| 接口 | 语义 | 目标复杂度 |
|---|---|---|
| is_trading_day | 交易日期判断 | O(1) |
| previous_trading_day / next_trading_day | 前后交易日 | O(1)，需日期索引支持 |
| trading_days | 日期范围查询 | O(1+N) |
| sessions | 品种指定交易日全部时段 | O(K) |
| session_at | 时间戳所属计划时段 | O(1+K) |
| trading_day_at | 所属时段的交易日 | O(1+K) |
| is_trading_at | 是否处于计划连续交易阶段 | O(1+K) |
| next_session / previous_session | 前后计划时段 | 取决于搜索范围 |

session_at(product: ProductId, timestamp: UnixNanos) -> Result<Option<TradingSession>, CalendarError>。Some 表示已知时段，None 表示确定无时段，Err 表示未知或错误。trading_day_at、is_trading_at 复用 session_at；非交易时段不推断 CTP 当前业务交易日。sessions 优先考虑无分配迭代访问。前后时段不提前引入复杂索引。

## 覆盖与错误

候选错误 OutOfCoverage、UnknownExchange、UnknownProduct、UnknownSchedule、InvalidCalendar。交易日期覆盖不等于时间戳覆盖；年度合并后仍须保留缺失区间。下一年度首个交易日夜盘可能开始于上一年度。只有确认所有可能影响查询的候选均无时段，才能返回 None；无关候选的未知归属不应阻止已能确定的结果。精确边界算法待闭合。

## 初始化与不变量

读取并校验 TOML，合并年度数据，处理时区及时间锚点，编译类别与品种归属，构建自然日及前后交易日索引，发布不可变快照。校验交易日唯一严格递增、夜盘归属唯一且早于交易日期、类别唯一及历史稳定、归属唯一及引用有效、绝对时段有序且不重叠、时段归属唯一、未知不等于休市、接口结果一致、确定性。计划区间左闭右开；不能据此直接过滤收盘 Tick/Bar。

## 特殊安排与集成

交易所休市/取消夜盘由年度文件表达；品种临时调整通过类别归属表达。不引入通用 override 引擎。合约最后交易日缩短优先通过品种计划时段与合约允许交易范围求交；不能假定 expiration_ns 等于最后可交易时间。需要核实 Nautilus Instrument 与 CTP 字段。实际状态和计划不混用。

## 验证计划

文件格式、覆盖、引用及冲突校验；周末、节假日、闰年、跨午夜、跨年度、取消夜盘、类别变更、集合竞价、区间端点；属性测试唯一归属及查询一致性；实盘与回测同输入同结果；连续 Tick、随机历史、多品种交替、10/30年覆盖、多线程只读、初始化及内存、零核心查询堆分配。比较共享模板与完整预展开，不预设未经测量的纳秒指标。

## 未闭合事项

六所真实及历史规则验证、合约级限制、跨年度时间戳覆盖精确算法、CTP 时间戳解析与 Nautilus 实际调用链、最终 Rust API、性能基准。当前文档记录已讨论设计，不代表生产数据、实现或验证已完成。
