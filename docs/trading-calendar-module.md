# Trading Calendar 模块设计

状态：设计收敛候选，未实现、未实测。文件契约见 [Trading Calendar 文件格式](trading-calendar-format.md)。

## 定位与工程原则

纯 Rust，为实盘及历史回测提供统一、确定的计划交易日历查询。文件是计划事实唯一来源；数据生产、公告解析、网络服务均在 Adapter 之外。复用 NautilusTrader 的 Instrument、InstrumentStatus、Cache、Clock 及数据/执行机制，不修改 Core。CTP 业务交易日、时间戳解析及合约级限制归 Adapter；计划阶段不代表实际市场状态或下单权限。日历不承担 Bar 聚合策略。

vn.py 提供时间戳及聚合业务场景参考；WonderTrader 的有限共享时段类别、本地文件、初始化编译、整数比较值得采用。保留显式交易日和夜盘映射、历史归属、覆盖契约，不采用节假日排除法、静态品种归属、循环时间 offset 或通用基础数据管理器。

## 领域事实

TradingDay（交易日期及可选夜盘自然日期）、ScheduleCategory（共享类别）、ProductAssignment（历史归属）为输入事实。TradingSession 是派生结果，包含 trading_day: jiff::civil::Date、start/end: UnixNanos、phase: TradingPhase。阶段候选 AuctionOrdering、AuctionMatching、Continuous、CancelOnly；休市不是阶段。区间左闭右开，不直接据此丢弃收盘 Tick/Bar。

## 初始化编译与运行时布局

Load → Validate → Resolve → Expand → Index → Publish。合并年度文件，校验覆盖和归属，选择日盘模板，解析时区，按实际使用的 (交易日, 类别) 共享预展开绝对时段。运行时不必保留原始类别及归属规则。优先候选布局：

```rust
struct ExchangeCalendar {
    civil_start: Date,
    civil_days: Box<[CivilDayEntry]>,
    trading_days: Box<[Date]>,
    products: Box<[ProductCalendar]>,
    session_ranges: Box<[SessionRange]>,
    sessions: Box<[SessionPeriod]>,
}
struct CivilDayEntry { day: u32, night: u32 }
struct ProductCalendar { session_sets: Box<[u32]> }
struct SessionRange { start: u32, len: u16 }
struct SessionPeriod {
    start: UnixNanos,
    end: UnixNanos,
    phase: TradingPhase,
}
```

布局为核心数组示意，另需名称映射、覆盖索引、可能时段集合及时区定位信息。自然日索引有效值指向交易日，保留 CLOSED 和 UNKNOWN 两个不同值；前夜延续从前一自然日 night 取得。品种索引未知归属用保留值。检查所有整数索引及长度转换，不允许溢出。品种独立索引、绝对时段共享；不提前去重完整品种索引序列。30年、每年245交易日、100品种、每日6类别、每类别8时段，按24字节时段及4字节归属估算核心数组约11.3 MiB，非实际布局测量。

## 时间定位与查询

固定 UTC 偏移必须经初始化验证，覆盖相关自然日及夜盘边界；使用防溢出的整数自然日定位。存在历史偏移变化时预编译自然日绝对边界并二分定位，拒绝未解决的歧义时间。不得无条件假定 Asia/Shanghai 恒为 UTC+8。

session_at 的候选仅为当日日盘、当晚夜盘、前一自然日夜盘延续。按所属交易日查品种 SessionSet，比较对应来源的绝对区间；不得将同一集合的其他来源重复计入匹配。夜盘最多跨一个自然日，日盘仅在交易日期当天。固定偏移路径 O(1+K)，K 为候选时段数；变偏移路径另有 O(log D) 定位成本。

热路径无文件/网络 I/O、字符串解析、动态分配、查询锁、历史规则遍历或重复时区解析；无状态、支持乱序查询。仅在业务需要时调用，不要求每 Tick 查询。

## 覆盖及 Unknown

交易日期覆盖与夜盘起始日期覆盖独立，按文件契约合并，缺口保留 Unknown。已知正映射与完整性声明不得冲突。自然日索引之外的日期默认为未知，不得视为休市。

初始化派生所有类别的日盘（含 day_without_night）、当晚夜盘及次日延续时段的本地时间并集。仅当所有可能所属交易日期均在类别全集完整性范围内，才能用并集排除未知候选；否则保守传播 Unknown。尤其未知夜盘归属不能仅依据查询自然日期在类别覆盖内就排除。无需额外配置时间分界。已知日期及归属使用精确时段；已知休市候选直接 NoMatch。未知归属不得推断品种未上市或休市。

每个来源产生 Match、NoMatch、Unknown。仅在其他候选确定不影响结果时返回唯一 Match；全部 NoMatch 才返回 None；任何仍可能影响结果的 Unknown 返回错误。多个已知 Match 为构建不变量失败。部分覆盖合法，矛盾数据拒绝构建。错误区分 OutOfCoverage、UnknownProduct、UnknownSchedule、UnknownExchange；初始化无效数据与查询缺失语义分离，最终 Rust 错误类型待定。

## 公共查询契约

| 接口 | 语义 | 目标复杂度 |
|---|---|---|
| is_trading_day | 指定交易日期是否开市 | O(1) |
| previous_trading_day / next_trading_day | 严格早于/晚于输入日期 | O(log N)，另需覆盖检查 |
| trading_days | 闭日期范围内交易日 | O(log N + M)，另需覆盖检查 |
| sessions | 品种指定交易日全部计划时段 | O(1) 定位，O(K) 遍历 |
| session_at | 时间戳所属计划阶段 | O(1+K)，固定偏移路径 |
| previous_session | 最近 end <= timestamp 的时段 | 取决于搜索范围 |
| next_session | 最近 start > timestamp 的时段 | 取决于搜索范围 |

N 为交易日数，M 为返回日期数。日期范围及前后搜索不得跳过未知缺口；覆盖边界不足以证明不存在时返回错误。sessions 对确定非交易日返回空，对未知日期/归属返回错误；优先借用切片或无分配迭代。session_at 返回 Result<Option<TradingSession>, CalendarQueryError>。trading_day_at 由 session_at 派生，不推断非交易时段 CTP 业务日期。连续交易判断由 phase 派生。累计交易时长、有效交易时间坐标可由连续交易区间派生，按消费者需求后续实现，不新增持久化事实。

## Adapter 集成

品种识别归现有 CTP Instrument 转换，不由日历解析 InstrumentId。初始化或订阅时绑定交易所及品种，内部紧凑索引仅对当前实例有效，不持久化或跨实例复用。公开绑定形式需审查实际 Adapter 源码后确定，不提前引入包装层。合约级最后交易日限制由品种时段与合约允许范围求交；不得假定 expiration_ns 等于最后可交易时间。实际 CTP 状态与计划日历分离。

## 不变量与验证

构建时验证 schema、覆盖、日期及夜盘唯一归属、类别引用、历史归属唯一、端点偏移、绝对时段有序非重叠（含跨交易日）、夜盘早于所属日盘、索引有效性。运行时不可变，结果确定；同一品种交易日的任意时段 s 内时间戳查询应返回 s 及所属交易日（相关覆盖足以确定时）。

测试包括周五夜盘、周六凌晨、节前取消、节后首日、跨年、缺失年度、历史规则切换、阶段端点、历史时区、未知传播及非法文件。独立线性参考算法直接从文件事实推导，不能共享优化候选筛选逻辑；属性测试比较 Match、NoMatch、Unknown 及跨文件划分一致性。基准比较紧凑共享模板与共享绝对预展开：连续 Tick、随机历史、多品种、1/10/30年、多线程、零分配、初始化峰值内存及 Adapter 整体吞吐和延迟。不得预设未经测量的性能结论。

## 实施范围及剩余核验

候选组织 calendar/{mod.rs,format.rs,compile.rs,calendar.rs,tests/}，不新增 Manager/Provider/Resolver 等抽象。当前仅设计，不代表代码或生产日历已完成。六所完整历史规则、类别全集事实、合约限制、Adapter 实际品种及时间戳调用链、最终 Rust API、性能仍需核验。覆盖并集采用保守语义，不承诺在任意部分数据下返回最精确的已知结果。
