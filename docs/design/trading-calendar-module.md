# Trading Calendar 模块设计

状态：核心查询及 Adapter 接入已实现，生产数据和性能仍待验收。从零实现，不以旧 Calendar 的接口、格式、发布机制或兼容性为约束。文件契约见 [Trading Calendar 文件格式](trading-calendar-format.md)。

## 定位与工程原则

纯 Rust，为实盘及历史回测提供统一、确定的计划交易日历查询。文件是计划事实唯一来源；数据生产、公告解析、网络服务均在 Adapter 之外。复用 NautilusTrader 的 Instrument、InstrumentStatus、Cache、Clock 及数据/执行机制，不修改 Core。CTP 业务交易日、时间戳解析及合约级限制归 Adapter；计划阶段不代表实际市场状态或下单权限。日历不承担 Bar 聚合策略。

vn.py 提供时间戳及聚合业务场景参考；WonderTrader 的有限共享时段类别、本地文件、初始化编译、整数比较值得采用。保留显式交易日和夜盘映射、历史归属、覆盖契约，不采用节假日排除法、静态品种归属、循环时间 offset 或通用基础数据管理器。

## 所有权与生命周期

TradingCalendar 是普通不可变领域对象，不是全局单例，不持有 Rc、Arc、RefCell 或全局静态状态。上层运行环境创建并管理实例；Nautilus 核心线程内需要共享所有权时优先 Rc<TradingCalendar>，临时访问使用借用。只有实际跨线程消费者需要共享时才由上层采用 Arc；不预设 CTP 回调线程必须查询日历。不引入查询锁。

## 领域事实

TradingDay（交易日期及可选夜盘自然日期）、ScheduleCategory（共享类别）、ProductAssignment（历史归属）为输入事实。TradingSession 是单一计划交易阶段的连续非空时间区间，不是完整日盘、夜盘或连接 Session；不新增 Segment/Period 层。TradingSession 是派生结果，包含 trading_day: jiff::civil::Date、start/end: UnixNanos、phase: TradingPhase。阶段候选 AuctionOrdering、AuctionMatching、Continuous、CancelOnly；休市不是阶段。区间左闭右开，不直接据此丢弃收盘 Tick/Bar。

## 初始化编译与运行时布局

Load → Validate → Resolve → Expand → Index → Verify → Return。合并年度文件，校验覆盖和归属，选择日盘模板，解析时区，按实际使用的 (交易日, 类别) 共享预展开绝对时段。运行时不必保留原始类别及归属规则。优先候选布局：

```rust
pub struct TradingCalendar {
    exchanges: Box<[ExchangeCalendar]>,
}
pub struct ExchangeCalendar {
    exchange: Exchange,
    civil_start: Date,
    civil_days: Box<[CivilDayEntry]>,
    trading_days: Box<[Date]>,
    product_lookup: HashMap<String, usize>,
    products: Box<[ProductCalendar]>,
    sessions: Box<[TradingSession]>,
}
struct CivilDayEntry { day: u32, night: u32 }
struct ProductCalendar {
    session_ranges: Box<[SessionRange]>,
}
struct SessionRange { start: u32, end: u32 }
pub struct TradingSession {
    pub trading_day: Date,
    pub start: UnixNanos,
    pub end: UnixNanos,
    pub phase: TradingPhase,
}
```

布局为核心数组示意，另需时区定位信息。CivilDayEntry 的有效索引指向交易日，CLOSED 表示已知不存在，UNKNOWN 表示事实不足。SessionRange 为半开数组索引区间，start=end=u32::MAX 表示未知归属；品种直接持有范围索引，实际 TradingSession 仍按 (交易日, 类别) 共享。不持久化品种自然日覆盖缓存，直接检查候选索引。检查索引、长度及保留值冲突；实际内存布局及性能待测。

## 时间定位与查询

固定 UTC 偏移必须经初始化验证，覆盖相关自然日及夜盘边界；使用防溢出的整数自然日定位。存在历史偏移变化时预编译自然日绝对边界并二分定位，拒绝未解决的歧义时间。不得无条件假定 Asia/Shanghai 恒为 UTC+8。

session_at 的候选仅为当日日盘、当晚夜盘、前一自然日夜盘延续。按所属交易日查品种 SessionRange，比较集合内绝对区间；相同交易日候选去重后检查完整绝对时段集合，无需 SessionSource 字段。全局非重叠保证唯一匹配。夜盘最多跨一个自然日，日盘仅在交易日期当天。固定偏移路径 O(1+K)，K 为候选时段数；变偏移路径另有 O(log D) 定位成本。

热路径无文件/网络 I/O、字符串解析、动态分配、查询锁、历史规则遍历或重复时区解析；无状态、支持乱序查询。仅在业务需要时调用，不要求每 Tick 查询。

## 初始化完整性与查询覆盖

load(root) 加载所有合法事实，不绑定业务品种或日期范围。非法事实、冲突及违反不变量导致加载失败；缺失事实保留未知，不影响其他完整范围的使用。消费者使用前调用 validate_coverage(product, start, end) 验证所需自然日期闭区间。

夜盘覆盖不由文件额外声明。合并年度文件后，若自然日 D 之后的首个已知交易日 T 满足 (D,T] 交易日期覆盖连续完整，则 D 的夜盘映射由 T.night == D 唯一决定。按连续覆盖区间线性生成；首段亦适用，尾部及缺口保留无法证明的 UNKNOWN。显式正映射直接使用，即使中间覆盖有缺口；负事实仅在连续覆盖证明后成立。已知中间交易日不得被夜盘归属跨越。该领域不变量的六所历史适用性待核验。

品种交易日覆盖由完整 TradingDay、唯一有效类别及成功展开的全部时段决定。自然日 D 的品种时间覆盖要求 D.day、(D-1).night、D.night 均已知，所有正映射候选的品种时段均完整；查询时直接检查三个候选及其范围索引，不保存重复覆盖数组。不进行运行时未知候选推理。日期查询覆盖与品种时段覆盖独立；不把缺少归属解释为未上市。

时间查询先检查品种自然日覆盖，完整时返回唯一 Some 或确定休市 None，否则 OutOfCoverage。前后搜索不得跨越未知自然日；日期搜索不得跨越未知交易日期事实。返回完整时段而非裁剪。初始化错误与查询错误分离。

## 索引方案取舍

自然日候选直接索引为首选。对照方案为每品种按绝对开始时间排序的共享时段整数索引，二分定位，天然支持前后时段查询，无需自然日转换；比较正确性、内存及实测性能后选择生产方案。不同时维护两套生产索引，不引入可插拔查询引擎。共享模板亦可作为基准对照。

## 公共查询契约

| 接口 | 语义 | 目标复杂度 |
|---|---|---|
| is_trading_day | 指定交易日期是否开市 | O(1) |
| previous_trading_day / next_trading_day | 严格早于/晚于输入日期 | O(D)，D 为实际扫描自然日数 |
| trading_days | 闭日期范围内交易日 | O(D + log N) 返回切片，遍历 O(M)，D 为覆盖检查日期数 |
| sessions | 品种指定交易日全部计划时段 | O(1) 定位，O(K) 遍历 |
| session_at | 时间戳所属计划阶段 | O(1+K)，固定偏移路径 |
| previous_session | 最近 end <= timestamp 的时段 | 取决于搜索范围 |
| next_session | 最近 start > timestamp 的时段 | 取决于搜索范围 |

N 为交易日数，M 为返回日期数。日期范围及前后搜索不得跳过未知缺口；覆盖边界不足以证明不存在时返回错误。sessions 对已验证范围内确定非交易日返回空，超出已验证范围返回错误；直接返回 Result<&[TradingSession], CalendarQueryError>。session_at 返回 Result<Option<&TradingSession>, CalendarQueryError>。不公开 trading_day_at 或语义模糊的 is_trading_at；调用者直接读取 session_at 的 trading_day 或 phase。不推断非交易时段 CTP 业务日期。连续交易判断由 phase 派生。累计交易时长、有效交易时间坐标可由连续交易区间派生，按消费者需求后续实现，不新增持久化事实。

## Rust 公共接口候选

TradingCalendar::load 构建实例；exchange(Exchange) -> Option<&ExchangeCalendar> 定位交易所，优先复用 Adapter 交易所类型。日期查询归 ExchangeCalendar，品种查询采用集中访问，不新增 View。TradingSession 提供 contains(UnixNanos)（左闭右开）和 is_continuous()。previous/next 日期返回 Result<Date, CalendarQueryError>，日期范围返回 Result<&[Date], CalendarQueryError>，previous/next session 返回 Result<&TradingSession, CalendarQueryError>。品种参数采用规范化 &str（若已有合适领域标识则优先复用），通过 HashMap<String, usize> 借用查找，无分配、无大小写转换或合约解析。不公开 ProductIndex，不引入绑定身份机制。加载接口为 load(root: &Path) -> Result<Self, CalendarLoadError>。ExchangeCalendar::validate_coverage(product: &str, start: Date, end: Date) -> Result<(), CalendarQueryError> 验证消费者所需自然日范围，不修改实例。CalendarQueryError 候选为 UnknownProduct、OutOfCoverage、InvalidDateRange；初始化错误单独提供文件路径及冲突上下文。索引失效或缺少已验证归属属于构建不变量破坏，不作为正常查询错误。

## 查询算法细化

is_trading_day 先检查日期覆盖，再按自然日期直接索引 day，CLOSED 表示休市。previous/next trading_day 检查输入日期覆盖后，从严格相邻自然日起沿方向扫描 day 索引：有效索引返回日期，CLOSED 继续，UNKNOWN 或越界返回 OutOfCoverage。trading_days 检查 start <= end 和覆盖后使用两次 partition_point 返回切片。sessions 通过品种名称查找、交易日索引、品种直接持有的 SessionRange 返回共享切片。

私有 session_ranges_for_date(&self, product: &ProductCalendar, date: Date) -> Result<[Option<SessionRange>; 3], CalendarQueryError> 集中读取 D-1.night、D.day、D.night，检查未知及越界、去重交易日候选、验证品种范围；固定数组，无堆分配。session_at、previous_session、next_session、validate_coverage 共用该方法。session_at 定位品种及自然日后检查返回的完整时段集合 start <= t < end。validate_coverage 遍历所需自然日期闭区间，不修改实例。无需来源字段。

previous/next session 不假设交易日集合按绝对时间整体有序；沿自然日方向搜索，分别选择最大 end <= t 或最小 start > t。候选端点按自然日分桶，不能跳过覆盖缺口。结束端点按 end - 1ns 所属自然日分桶，开始端点按 start 所属自然日分桶。输入 t 所属自然日必须完整覆盖；逐日搜索遇到未知覆盖即停止。previous 仅接受 end <= t 且 end-1ns 所属日已覆盖，next 仅接受 start > t 且 start 所属日已覆盖。逐日搜索首次存在有效端点的桶，选择最大 end 或最小 start；返回完整时段，不裁剪。无结果返回 OutOfCoverage。不提前增加第二套生产索引。

## 领域职责边界

TradingPhase 保留独立枚举，不复用 Nautilus MarketStatusAction。固定依赖版本 4fe0e3c3 的 InstrumentStatus 是实际市场状态变化事件，而 Calendar 是品种计划时间区间；不自动转换或发布 InstrumentStatus。Calendar 不判断订单提交、撤销、修改、撮合权限。CTP 业务交易日、行情时间戳校正和结算日期由 Adapter 负责。合约级有效时段为品种计划时段与合约允许范围的交集，不增加合约级日历文件或索引。Bar 聚合边界、休市跨越及累计交易时间策略归聚合模块，不提前增加相关 API。

公共接口收敛为 TradingCalendar::load、exchange；ExchangeCalendar 的 is_trading_day、previous_trading_day、next_trading_day、trading_days、sessions、session_at、previous_session、next_session、validate_coverage；TradingSession 的 contains、is_continuous。TradingSession 候选派生 Debug、Clone、Copy、PartialEq、Eq，字段公开；内部索引不公开。

## Adapter 集成

品种识别归 CTP Instrument 转换，不由日历解析 InstrumentId。2026-12-11 已确认 Venue=CTP：日历查询必须使用合约真实交易所属性（由 MIC/原生 ExchangeID 可靠转换为日历 Exchange）及规范品种，不使用 InstrumentId.venue 作为真实交易所。日历文件及查询结构不因统一 Venue 改变。初始化或订阅时确定交易所及规范品种标识；内部数组索引不对外暴露，不持久化或跨实例复用。不提前引入包装层。合约级最后交易日限制由品种时段与合约允许范围求交；不得假定 expiration_ns 等于最后可交易时间。实际 CTP 状态与计划日历分离。

## 不变量与验证

构建时验证 schema、覆盖、日期及夜盘唯一归属、夜盘归属严格后续首个交易日（已知事实不得冲突）、类别引用、历史归属唯一、端点偏移、绝对时段有序非重叠（含跨交易日）、夜盘早于所属日盘、索引有效性。运行时不可变，结果确定；同一品种交易日的任意时段 s 内、处于已验证自然时间查询范围的时间戳查询必须返回 s 及所属交易日。

测试包括未知字段拼写错误、显式正映射跨覆盖缺口、负事实不可跨缺口推导、保留索引值、前后交易日扫描遇未知停止、周五夜盘、周六凌晨、节前取消、节后首日、跨年、缺失年度、历史规则切换、阶段端点、历史时区、覆盖边界、初始化缺失及非法文件。独立线性参考算法直接从文件事实推导，不能共享优化候选筛选逻辑；属性测试比较匹配、确定休市、超出覆盖错误及跨文件划分一致性。基准比较紧凑共享模板与共享绝对预展开：连续 Tick、随机历史、多品种、1/10/30年、多线程、零分配、初始化峰值内存及 Adapter 整体吞吐和延迟。不得预设未经测量的性能结论。

## 测试与性能验收细化

独立参考实现从原始文件事实展开绝对时段，不复用生产编译结果或候选筛选。线性匹配 start <= t < end；前后查询分别取满足覆盖条件的最大 end、最小 start。测试每个时段 s-1ns、s、s+1ns、e-1ns、e、e+1ns（检查算术及覆盖边界，允许相邻阶段命中）；测试文件顺序、查询顺序、实例隔离、跨年、午夜及历史规则切换。属性测试验证参考等价、确定性、非重叠、覆盖安全及反查一致性。

基准规模：1年20品种、5年50品种、10年100品种、30年100品种。比较自然日直接索引与共享时段有序二分索引；线性参考仅作正确性基准。测量连续、随机、多品种交替、长假前后搜索、名称查找、零分配、常驻及峰值内存、初始化耗时、查询吞吐及延迟、Adapter 整体影响。优先复用现有基准工具，不增加生产依赖。内存估算不是实测。

合成性能对比可用 `cargo test --test calendar_performance -- --ignored --nocapture` 重跑。它比较三个查询负载，在已验证覆盖范围内使用二分索引，并在计时前逐条核对两种方案的结果。生产延迟、内存、并发和 Adapter 整体吞吐另行验收。

## 实施范围及剩余核验

实现位于 `src/calendar/`，集成测试位于 `tests/calendar.rs`。上层启动时加载 TOML 文件，通过必选的 `CtpDataClientConfig.calendar: Arc<TradingCalendar>` 向跨线程的行情任务共享实例；标准行情客户端不允许以缺失日历代替交易阶段知识。六所完整历史规则、合约限制、与 Nautilus 公共类型及新 Adapter 消费者的衔接、最终 Rust API、性能仍需核验。不审查旧 Calendar 迁移兼容性。动态热更新、累计交易时间双向转换及完整品种索引去重推迟至明确需求或实测收益出现。
