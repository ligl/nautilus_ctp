# Trading Calendar 模块设计

状态：已确认设计，待编码及实测。从零实现，不以旧 Calendar 的接口、格式、发布机制或兼容性为约束。文件契约见 [Trading Calendar 文件格式](trading-calendar-format.md)。

## 定位与工程原则

纯 Rust，为实盘及历史回测提供统一、确定的计划交易日历查询。文件是计划事实唯一来源；数据生产、公告解析、网络服务均在 Adapter 之外。复用 NautilusTrader 的 Instrument、InstrumentStatus、Cache、Clock 及数据/执行机制，不修改 Core。CTP 业务交易日、时间戳解析及合约级限制归 Adapter；计划阶段不代表实际市场状态或下单权限。日历不承担 Bar 聚合策略。

vn.py 提供时间戳及聚合业务场景参考；WonderTrader 的有限共享时段类别、本地文件、初始化编译、整数比较值得采用。保留显式交易日和夜盘映射、历史归属、覆盖契约，不采用节假日排除法、静态品种归属、循环时间 offset 或通用基础数据管理器。

## 所有权与生命周期

TradingCalendar 是普通不可变领域对象，不是全局单例，不持有 Rc、Arc、RefCell 或全局静态状态。上层运行环境创建并管理实例；Nautilus 核心线程内需要共享所有权时优先 Rc<TradingCalendar>，临时访问使用借用。只有实际跨线程消费者需要共享时才由上层采用 Arc；不预设 CTP 回调线程必须查询日历。不引入查询锁。

## 领域事实

TradingDay（交易日期及可选夜盘自然日期）、ScheduleCategory（共享类别）、ProductAssignment（历史归属）为输入事实。TradingSession 是派生结果，包含 trading_day: jiff::civil::Date、start/end: UnixNanos、phase: TradingPhase。阶段候选 AuctionOrdering、AuctionMatching、Continuous、CancelOnly；休市不是阶段。区间左闭右开，不直接据此丢弃收盘 Tick/Bar。

## 初始化编译与运行时布局

Load → Validate → Resolve → Expand → Index → Publish。合并年度文件，校验覆盖和归属，选择日盘模板，解析时区，按实际使用的 (交易日, 类别) 共享预展开绝对时段。运行时不必保留原始类别及归属规则。优先候选布局：

```rust
pub struct TradingCalendar {
    exchanges: Box<[ExchangeCalendar]>,
}
pub struct ExchangeCalendar {
    exchange: Exchange,
    date_start: Date,
    date_end: Date,
    time_start: UnixNanos,
    time_end: UnixNanos,
    civil_start: Date,
    civil_days: Box<[CivilDayEntry]>,
    trading_days: Box<[Date]>,
    product_lookup: HashMap<String, usize>,
    products: Box<[ProductCalendar]>,
    session_ranges: Box<[SessionRange]>,
    sessions: Box<[TradingSession]>,
}
struct CivilDayEntry { day: u32, night: u32 }
struct ProductCalendar { session_sets: Box<[u32]> }
struct SessionRange { start: u32, len: u16 }
pub struct TradingSession {
    pub trading_day: Date,
    pub start: UnixNanos,
    pub end: UnixNanos,
    pub phase: TradingPhase,
}
```

布局为核心数组示意，另需名称映射、已验证查询范围及时区定位信息。自然日索引有效值指向交易日，已验证范围内无映射使用 CLOSED；前夜延续从前一自然日 night 取得。所需品种归属在初始化时必须完整，运行时不传播未知候选。检查所有整数索引及长度转换，不允许溢出。品种独立索引、绝对时段共享；不提前去重完整品种索引序列。30年、每年245交易日、100品种、每日6类别、每类别8时段，时段直接存储完整 TradingSession，避免查询时转换；原24字节时段估算不再适用，实际布局及内存由 size_of 和 benchmark 验证。

## 时间定位与查询

固定 UTC 偏移必须经初始化验证，覆盖相关自然日及夜盘边界；使用防溢出的整数自然日定位。存在历史偏移变化时预编译自然日绝对边界并二分定位，拒绝未解决的歧义时间。不得无条件假定 Asia/Shanghai 恒为 UTC+8。

session_at 的候选仅为当日日盘、当晚夜盘、前一自然日夜盘延续。按所属交易日查品种 SessionSet，比较集合内绝对区间；相同交易日候选去重后检查完整绝对时段集合，无需 SessionSource 字段。全局非重叠保证唯一匹配。夜盘最多跨一个自然日，日盘仅在交易日期当天。固定偏移路径 O(1+K)，K 为候选时段数；变偏移路径另有 O(log D) 定位成本。

热路径无文件/网络 I/O、字符串解析、动态分配、查询锁、历史规则遍历或重复时区解析；无状态、支持乱序查询。仅在业务需要时调用，不要求每 Tick 查询。

## 初始化完整性与查询覆盖

调用者指定所需品种集合及自然日期闭区间 [D0,D1]。构建前必须验证日盘日期事实完整覆盖 [D0,D1]，夜盘起始日期事实完整覆盖 [D0-1,D1]，以及所有相关日盘和夜盘映射引用的交易日及其所需品种类别归属完整（包括自然日期范围之外的所属交易日）。所有相关时段均须成功展开并通过全局非重叠验证。公开日期查询范围与要求自然日期范围相同；sessions 仅接受该范围内交易日，返回完整时段。额外编译的所属交易日不扩大公开范围。不得将自然时间查询范围外的时段误认为可查询。

缺失必要事实或冲突导致所要求范围构建失败。加载文件可以包含额外数据，但不自动扩大已验证查询范围。自然时间范围以 D0 本地零点至 D1 次日本地零点的半开绝对区间表示。范围内查询确定，唯一匹配返回 Some，无匹配返回 None；范围外返回 OutOfCoverage。未知品种或交易所返回相应错误。不引入类别全集覆盖字段、可能时段并集或运行时 Unknown 合并算法。

前后日期及前后时段查询仅在连续已验证范围内搜索；若未找到且覆盖边界不足以证明不存在，返回 OutOfCoverage。不得跳过未知缺口。初始化错误与查询错误语义分离。

## 索引方案取舍

自然日候选直接索引为首选。对照方案为每品种按绝对开始时间排序的共享时段整数索引，二分定位，天然支持前后时段查询，无需自然日转换；比较正确性、内存及实测性能后选择生产方案。不同时维护两套生产索引，不引入可插拔查询引擎。共享模板亦可作为基准对照。

## 公共查询契约

| 接口 | 语义 | 目标复杂度 |
|---|---|---|
| is_trading_day | 指定交易日期是否开市 | O(1) |
| previous_trading_day / next_trading_day | 严格早于/晚于输入日期 | O(log N)，另需覆盖检查 |
| trading_days | 闭日期范围内交易日 | O(log N) 返回切片，遍历 O(M)，另需覆盖检查 |
| sessions | 品种指定交易日全部计划时段 | O(1) 定位，O(K) 遍历 |
| session_at | 时间戳所属计划阶段 | O(1+K)，固定偏移路径 |
| previous_session | 最近 end <= timestamp 的时段 | 取决于搜索范围 |
| next_session | 最近 start > timestamp 的时段 | 取决于搜索范围 |

N 为交易日数，M 为返回日期数。日期范围及前后搜索不得跳过未知缺口；覆盖边界不足以证明不存在时返回错误。sessions 对已验证范围内确定非交易日返回空，超出已验证范围返回错误；直接返回 Result<&[TradingSession], CalendarQueryError>。session_at 返回 Result<Option<&TradingSession>, CalendarQueryError>。trading_day_at 由 session_at 派生，不推断非交易时段 CTP 业务日期。连续交易判断由 phase 派生。累计交易时长、有效交易时间坐标可由连续交易区间派生，按消费者需求后续实现，不新增持久化事实。

## Rust 公共接口候选

TradingCalendar::load 构建实例；exchange(Exchange) -> Option<&ExchangeCalendar> 定位交易所，优先复用 Adapter 交易所类型。日期查询归 ExchangeCalendar，品种查询采用集中访问，不新增 View。TradingSession 提供 contains(UnixNanos)（左闭右开）和 is_continuous()。previous/next 日期返回 Result<Date, CalendarQueryError>，日期范围返回 Result<&[Date], CalendarQueryError>，previous/next session 返回 Result<&TradingSession, CalendarQueryError>。品种参数采用规范化 &str（若已有合适领域标识则优先复用），通过 HashMap<String, usize> 借用查找，无分配、无大小写转换或合约解析。不公开 ProductIndex，不引入绑定身份机制。加载接口为 load(root: &Path, requirements: &[CalendarRequirement]) -> Result<Self, CalendarLoadError>，CalendarRequirement 包含 exchange: Exchange、products: Vec<String>、start/end: Date（自然日期闭区间）。每交易所统一要求范围；重复交易所要求拒绝，空品种集合可用于仅日期查询。不同上市时间品种的联合回测覆盖仍待整体审查，不将缺失归属解释为未上市。CalendarQueryError 候选为 UnknownProduct、OutOfCoverage、InvalidDateRange；初始化错误单独提供文件路径及冲突上下文。索引失效或缺少已验证归属属于构建不变量破坏，不作为正常查询错误。

## 查询算法细化

is_trading_day 先检查日期覆盖，再按自然日期直接索引 day，CLOSED 表示休市。previous/next trading_day 使用有序交易日期 partition_point（分别以 d < date、d <= date 为谓词），检查输入及结果均在已验证连续范围。trading_days 检查 start <= end 和覆盖后使用两次 partition_point 返回切片。sessions 通过品种名称查找、交易日索引、session_sets 和 SessionRange 返回共享切片。

session_at 先检查绝对时间半开覆盖，再定位品种及自然日 D，读取 D-1.night、D.day、D.night，去重交易日候选，检查完整时段集合的 start <= t < end。无需来源字段。

previous/next session 不假设交易日集合按绝对时间整体有序；沿自然日方向搜索，分别选择最大 end <= t 或最小 start > t。候选端点按自然日分桶，不能跳过覆盖缺口。结束端点按 end - 1ns 所属自然日分桶，开始端点按 start 所属自然日分桶。输入 t 必须在 [time_start,time_end)；previous 仅接受 time_start < end <= t，next 仅接受 t < start < time_end。逐日搜索首次存在有效端点的桶，选择最大 end 或最小 start；返回完整时段，不裁剪。无结果返回 OutOfCoverage。不提前增加第二套生产索引。

## Adapter 集成

品种识别归现有 CTP Instrument 转换，不由日历解析 InstrumentId。初始化或订阅时确定交易所及规范品种标识；内部数组索引不对外暴露，不持久化或跨实例复用。不提前引入包装层。合约级最后交易日限制由品种时段与合约允许范围求交；不得假定 expiration_ns 等于最后可交易时间。实际 CTP 状态与计划日历分离。

## 不变量与验证

构建时验证 schema、覆盖、日期及夜盘唯一归属、类别引用、历史归属唯一、端点偏移、绝对时段有序非重叠（含跨交易日）、夜盘早于所属日盘、索引有效性。运行时不可变，结果确定；同一品种交易日的任意时段 s 内、处于已验证自然时间查询范围的时间戳查询必须返回 s 及所属交易日。

测试包括周五夜盘、周六凌晨、节前取消、节后首日、跨年、缺失年度、历史规则切换、阶段端点、历史时区、覆盖边界、初始化缺失及非法文件。独立线性参考算法直接从文件事实推导，不能共享优化候选筛选逻辑；属性测试比较匹配、确定休市、超出覆盖错误及跨文件划分一致性。基准比较紧凑共享模板与共享绝对预展开：连续 Tick、随机历史、多品种、1/10/30年、多线程、零分配、初始化峰值内存及 Adapter 整体吞吐和延迟。不得预设未经测量的性能结论。

## 测试与性能验收细化

独立参考实现从原始文件事实展开绝对时段，不复用生产编译结果或候选筛选。线性匹配 start <= t < end；前后查询分别取满足覆盖条件的最大 end、最小 start。测试每个时段 s-1ns、s、s+1ns、e-1ns、e、e+1ns（检查算术及覆盖边界，允许相邻阶段命中）；测试文件顺序、查询顺序、实例隔离、跨年、午夜及历史规则切换。属性测试验证参考等价、确定性、非重叠、覆盖安全及反查一致性。

基准规模：1年20品种、5年50品种、10年100品种、30年100品种。比较自然日直接索引与共享时段有序二分索引；线性参考仅作正确性基准。测量连续、随机、多品种交替、长假前后搜索、名称查找、零分配、常驻及峰值内存、初始化耗时、查询吞吐及延迟、Adapter 整体影响。优先复用现有基准工具，不增加生产依赖。内存估算不是实测。

## 实施范围及剩余核验

候选组织 calendar/{mod.rs,format.rs,compile.rs,calendar.rs,error.rs,tests/}，不新增 Manager/Provider/Resolver 等抽象。当前仅设计，不代表代码或生产日历已完成。六所完整历史规则、合约限制、与 Nautilus 公共类型及新 Adapter 消费者的衔接、最终 Rust API、性能仍需核验。不审查旧 Calendar 迁移兼容性。动态热更新、累计交易时间双向转换及完整品种索引去重推迟至明确需求或实测收益出现。
