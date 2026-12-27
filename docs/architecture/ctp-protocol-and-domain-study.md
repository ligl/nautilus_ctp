# CTP 6.7.13 协议与领域研读

## 0. 研究契约

2026-12-12：按用户明确限定，以 CTP 6.7.13（Linux x86_64，SDK 目录 v6.7.13_20260225_api_traderapi_se_linux64，ctp2rs revision f5d1e3244bb1e8831742e0efbe7a707780e39261）为唯一研究基线。旧版本指南、第三方实现和其他 SDK 不作为本研究的协议依据。不改变工程现有兼容性范围、依赖 pin 或生产权限。与 [Nautilus 原生架构与 Adapter 契约研读](nautilus-adapter-contract-study.md) 配合：Nautilus 定义目标契约，CTP 提供原生事实与外部约束；既有 Adapter 实现不是 CTP 事实来源。

证据分层：H = 原始头文件直接声明；M = 同版本官方业务说明（尚未取得完整 6.7.13 文档）；R = 现行交易所正式业务规则；O = 实际柜台观察（注明环境与时间，不把单次观察普遍化）；I = 设计推论；U = 未证实。以下 C1/C2 以 H 为主。网络检索未取得完整 6.7.13 官方业务说明，故不以旧版在线镜像、历史 PDF 或 Mini 产品文档填补缺口。头文件存在接口不代表柜台已启用能力，不保证业务唯一性、原子性、重放完整性或错误码语义。

原始文件：[Trader API](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcTraderApi.h)、[MD API](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcMdApi.h)、[结构](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcUserApiStruct.h)、[类型](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcUserApiDataType.h)。后文 T/M/S/D 分别指这四个文件（M 文件缩写不同于证据级别 M）。行号为锁定文件位置，非版本通用。

| 专题 | 状态 |
|---|---|
| C1 系统边界、API/SPI 与事实流 | H 初审 |
| C2 会话、身份、流控、恢复序号 | H 初审，行为待证 |
| C3 合约与市场 | H 初审，市场约束待证 |
| C4 行情 | H 初审，既有样本版本/口径待证 |
| C5 订单、成交与身份 | H 初审，状态组合、身份、回显与时间待证 |
| C6 持仓与平仓 | H 初审，市场分组和冻结规则待证 |
| C7 账户、费用、结算 | H 初审，资金及费用实证待完成 |
| C8 恢复与正确性 | H 初审，连续性及查询覆盖待证 |

### 0.1 中国期货市场重点第三方实证参考（2026-12-12）

用户确认将 [futures-position-simulator-go](https://github.com/dream-until-dawn/futures-position-simulator-go) 纳入长期领域研究参考。已审阅基线 `c1a95625df7251e1ffb08073dc5464fc2a1075cf`；后续引用应记录具体 commit、文件、实验日期及环境，不以滚动分支替代可复核证据。

该项目研究国内期货持仓、资金、费用与结算模拟，包含 CTP/SimNow 与快期模拟的对照、脱敏观测、反例和判别实验。优先查阅：

| 资料 | 用途 |
|---|---|
| [cn-futures-rules.md](https://github.com/dream-until-dawn/futures-position-simulator-go/blob/c1a95625df7251e1ffb08073dc5464fc2a1075cf/docs/cn-futures-rules.md) | 市场规则、实证与未解决问题，特别是 §13 #4/#5/#19/#21 |
| [design.md](https://github.com/dream-until-dawn/futures-position-simulator-go/blob/c1a95625df7251e1ffb08073dc5464fc2a1075cf/docs/design.md) | 持仓/资金/结算设计及决策演进；注意历史方案与后续更正 |
| [probes.md](https://github.com/dream-until-dawn/futures-position-simulator-go/blob/c1a95625df7251e1ffb08073dc5464fc2a1075cf/docs/probes.md) | 实验方法、柜台观测与判别条件 |
| [silent-risks.md](https://github.com/dream-until-dawn/futures-position-simulator-go/blob/c1a95625df7251e1ffb08073dc5464fc2a1075cf/docs/silent-risks.md) | 未覆盖场景与已知风险 |
| [fee/fee.go](https://github.com/dream-until-dawn/futures-position-simulator-go/blob/c1a95625df7251e1ffb08073dc5464fc2a1075cf/fee/fee.go)、[fee/basis.go](https://github.com/dream-until-dawn/futures-position-simulator-go/blob/c1a95625df7251e1ffb08073dc5464fc2a1075cf/fee/basis.go) | 费用计算、计价基准和舍入候选 |
| [结算与费率数据](https://github.com/dream-until-dawn/futures-position-simulator-go/tree/c1a95625df7251e1ffb08073dc5464fc2a1075cf/testdata/refdata) | 可复核的第三方脱敏样本 |

证据契约补充：第三方观察记为 O-ext（外部观察），实现及作者推论记为 I-ext；与 H/M/R 和本项目 O 分开。它是重点研究参考而不是 6.7.13 协议依据、正式交易所规范、生产能力证明或运行时依赖。模拟柜台行为不自动外推生产柜台；SDK 版本、费率有效时间、账户适用范围、样本身份、数据覆盖和实验可判别性均须审查。优先复用公开实验方法与现有原始证据，而非照搬模拟结算内核、增加平行账本或修改 Nautilus Core。

长期研究范围：手续费（费率、计价、舍入、日内/结算口径）、今昨仓与平仓分配、保证金与冻结、持仓成本与盈亏、逐日盯市及跨日、交易所差异与数量/价格约束。Nautilus 目标契约优先，仅实现 Adapter 所需能力。

## C1. API 边界与事实流

H：MD 与 Trader 各自有 API/SPI、Create、RegisterFront、RegisterSpi、Init、Release、Join、GetTradingDay。MD 支持 UDP/组播创建选项，行情及询价订退订、深度行情通知（M 28–163）；Trader 支持认证、登录、通用合约查询、委托/成交/持仓/资金查询、私有及公共流（T 30–280, 575–800）。MD 的组播合约查询不是通用合约定义查询。Trader 的合约状态通知和一次性行情查询不等于 MD 实时行情订阅。两个 Create 都提供 production mode，选择的是 SDK 运行模式，不证明真实柜台许可。

H：请求有 int 返回，普通 Trader 请求带 nRequestID；响应包含 nRequestID、bIsLast 和 RspInfo(ErrorID, ErrorMsg)（S 362–367），主动 OnRtnOrder/OnRtnTrade 不带这组响应参数；MD 订阅请求只接受合约数组和数量，订阅响应仍带 request ID 和末尾标记。业务命令另有 OnRspOrderInsert、OnErrRtnOrderInsert、OnRspOrderAction、OnErrRtnOrderAction 和状态/成交通知。I：必须区分立即调用结果、响应关联、响应结束、实际业务事实与 Core 应用；不能将 int 返回或终止标记视为交易成功或全局一致快照。U：准确返回码含义、乱序/重复/空终止行、回调线程与缓冲生命周期，需 6.7.13 说明或实证。不能从函数名推导全部传输保证。

I：CTP 是经纪接入边界；CTP Venue 与真实交易所属性的 Nautilus 映射仍是 Adapter 的领域选择，非 SDK 规定。内部柜台拓扑不是本研究从 SDK 所能确认的事实，不引用历史架构图为现代部署证据。

## C2. 生命周期、身份与连续性

### C2.1 状态分层

H：Init 使接口开始工作；OnFrontConnected 在登录前；OnFrontDisconnected 注释明确 API 自动重连；OnHeartBeatWarning 表示长时间未收到报文（T/M 32–45）。GetTradingDay 在登录成功后正确（T 598–601, M 103–106）。GetFrontInfo 在连接后提供正确前置地址，登录后才提供正确流控（T 603–607）。RegisterNameServer 优先于 RegisterFront（T 615–620, M 114–119）。H：Release 是对象删除；Join 等待接口线程结束。无头文件保证 Release 在任意回调线程可调用或返回后无竞态，需实证。

H：ReqAuthenticate 包含 BrokerID、UserID、UserProductInfo、AuthCode、AppID；认证响应含 AppType（S 118–144）。登录请求含密码、终端信息、动态口令、短信验证码等字段，Trader 另有认证方式查询、验证码与 OTP 登录接口。终端信息注册/上报接口明确区分中继多连接模式与操作员模式（T 650–692）。不能将这些模式一概要求普通直接客户端实现；真实接入要求由柜台与现行监管规定验证。

I：通信连接、认证、登录、账户绑定、报表可用、Core 对账、具体命令准入分别成立；API 自动重连不证明自动恢复以上各项。无必要建立并行领域状态机，但不得丢失原生代际与能力状态。结算确认是独立请求，另有查询接口；不自动确认，不从登录推导已确认或交易就绪（T 710, 800; S 2026–2041, 5744–5753）。

**O（2026-12-12，原厂 6.7.13 实证）**：相同历史 SHA256 SDK、binding f5d1e32。在 1dac490 的未 Init smoke 中，MD/Trader Create、RegisterSpi、GetApiVersion 成功；MD Release 进入 CFtdcMdApiImpl::Release → CThostFtdcUserApiImplBase::Release → CThread::Join → pthread join(threadid=0)，SIGSEGV。在 bbd7834 的 loopback smoke 中，MD/Trader 均执行 Init，观察两个本机 TCP accept，随后两者 Release 返回、SPI wrapper 与调用者 SPI 析构成功。只证明该 SDK/主机组合、这两条测试路径；不证明未 Init Trader Release 必然崩溃，也不证明所有 Init 返回后的异步异常均可安全释放。未验证柜台握手、登录或业务。

I：不得把 Create 后任意状态的 Release 当作安全兜底。原厂采集器在 Init 未正常返回时保留不完整 native generation 至进程退出并标记失败。生产源码复核：md.rs / trader.rs 的 Create 非空检查后立即交 NativeFront；initialize 同步闭包持有 API、SPI、flow 与 lease，执行注册/Init，无 await；unwind 时保留资源及占用 lease，正常返回才进入登录/查询路径。因此现有两条生产入口已具备该异常保护，无需为 smoke 改造生产路径。NativeFront 的泛型构造与 close 接口本身未显式编码 Init 状态；后续若新增构造入口必须维持此约束。当前仅源码复核，不宣称生产异常路径的原厂实测已通过。

### C2.2 身份与作用域

H：RspUserLogin(S 60–99) 包含 TradingDay、LoginTime、BrokerID、UserID、FrontID、SessionID、MaxOrderRef、各交易所时间、SysVersion、LoginDRIdentityID、UserDRIdentityID、LastLoginTime。QryUserSession 与 UserSession(S 2594–2603, 1972–1999) 有独立会话查询与 LoginDate/Time。H：FrontID/SessionID 为 int（D 1129/1134），OrderRef 为 char[13]（D 59）。不将有符号 session 强制变为正数，不把 OrderRef 等同全局订单号或假定 MaxOrderRef 的跨进程/中心唯一性。LoginDate 不等同 TradingDay；各交易所时钟字段不是逐笔事件时间。

H：Investor、TradingCode、QryTradingAccount(S 534–587, 2482–2493) 表明 BrokerID、UserID、InvestorID、AccountID、ExchangeID、ClientID、InvestUnitID、CurrencyID、BizType 是不同字段；交易编码关联投资者与交易所；不能用 UserID 替代 InvestorID/AccountID，也不能用交易所 ClientID 替代 Nautilus ClientId。I：保留原生作用域，账户映射仍由 Core/Adapter 契约定义。U：实际账户多投资单元、业务类型、币种、多中心路由与会话编号重复范围，需对应业务证据；不要求与当前简单账户相同。

### C2.3 GetFrontInfo：流控信息不是固定常数

H：Trader.GetFrontInfo(CThostFtdcFrontInfoField*)，地址连接成功后正确，流控登录成功后正确（T 603–607）。FrontInfo 包含 FrontAddr、QryFreq、FTDPkgFreq（S 13418–13425），QueryFreq 为 int（D 6733）。这证明 SDK 有可读的实际前置流控参数，不证明单位、零值含义、时间窗口、是否账户/会话共享、运行时更新或超限返回码。不得直接把 1 / QryFreq 写成通用算法，亦不能把 FTD 流控无条件理解为每秒最大报单数。

现状对照：Adapter 的 trader/query.rs 277、396 使用固定 1100ms 查询间隔；所审阅 query.rs、trader.rs、native.rs 未见 GetFrontInfo 调用。I：这是待审查的策略参数，不是已证实柜台规则。先核实 ctp2rs 暴露能力及实际柜台返回值，再判断是否需要按真实额度调度，禁止无依据放宽。U：多会话竞争、查询/FTD 区别、流控响应与请求是否入队。优先只读观测，不对真实柜台做压力或超限试验。

### C2.4 私有流序号与恢复

H：SubscribePrivateTopic 必须 Init 前调用，省略则不接收私有流。RESTART 本交易日重传，RESUME 上次接收进度续传，QUICK 登录后新流，RESUME_FROM_SEQ_NO 从指定序号（从 1 开始）重传；公共流另外支持 NONE（T 630–647; D 12–19）。Create FlowPath 为订阅信息文件目录（T 577–581）。H：OnRtnPrivateSeqNo(int nSeqNo) 在处理私有流之前被调用，参数是即将处理的序号（T 50–52）。不是已处理完成回执，不能将观察序号直接持久化为 Core 已应用水位。H：Order/Trade 各有 SequenceNo，Order 还有 NotifySequence、BrokerOrderSeq、SessionReqSeq；名称和类型不同，尚无证据证明它们与私有流序号一一对应。

现状对照：TraderSession::open（trader.rs 821–878）创建临时 flow 目录，Execution 使用 QUICK，InstrumentQuery/Discovery 不订阅私有流；已检查的 callback.rs 无 on_rtn_private_seq_no 处理。I：现行 QUICK + 标准 reconciliation 不应因存在重传接口而自动判定错误；新能力需要验证后才可能补充证据。SDK 的流文件没有被证明与 Core 持久化原子一致，不能取代 Core。U：序号作用域、单序号对应回调数量、交易日重置、重放起点是否含指定序号、重放结束标记、跨中心/跨日行为、已处理与已收到的区分、历史费率及缺失订单映射。无证据时不实现独立 cursor ledger，不假定 RESUME 足以恢复订单/持仓/经济状态。

### C2.5 Provider 与 Execution 会话

H：不订阅私有流的查询 Session 无法在 Init 后通过正式接口升级为执行 Session。现有 provider.rs 138–153、trader.rs 1420–1442 批量查询后 Release，DataClient 优先读 Core Cache（data.rs 310–343）。I：保留独立短期查询与执行会话，复用协议实现而非运行时状态；不因减少一次冷启动登录引入共享机制。U：是否存在真实柜台会话数量限制、重复登录冲突或显著开销，待实际证据。未联系柜台。


## C3. 合约、产品与市场约束（6.7.13）

### C3.1 原生定义与标识

H：Exchange(S 370–377)、Product(S 380–423)、Instrument(S 426–497) 分别表达交易所、产品和合约。InstrumentID 与 ExchangeInstID 分别是 CTP 合约代码和交易所合约代码（D 54、84 均 char[81]），ProductID 与 ExchangeProductID 亦分立。reserve 字段明示为保留的无效字段，不作为身份来源。QryInstrument(S 2684–2699) 有 ExchangeID、InstrumentID、ExchangeInstID、ProductID 选择器；MD SubscribeMarketData(M 129–139) 仅有合约数组及数量，SpecificInstrument(S 5468–5473) 仅有有效 InstrumentID。不能由 MD 订阅参数证明跨市场同名合约可区分，也不能由头文件证明所有普通合约名称在柜台全局唯一。

H：ProductClass 有 Futures、Options、Combination、Spot、EFP、SpotOption、TAS、MI（D 652–666），当前范围普通 Futures，不自动开放其他品类。Instrument 有明确 DeliveryYear/Month、CreateDate、OpenDate、ExpireDate、Start/EndDelivDate。交割年月不是到期日、自然时钟或原生 symbol 后缀推断值。

现状对照：common/enums.rs 117–166 由真实 ProductID/DeliveryYear/Month + MIC 构造统一 Venue=CTP 的 YYMM 合约；Provider checked_batch 对实际定义及请求 ID 检查；data.rs 603–604 拒绝同一 MD 订阅集合的重复原生 symbol。此方向正确。当前 native_future_symbol 对 CZCE 使用 YMM，其余 YYMM；provider.rs 162–192 将这一候选规则也作为实际 RawSymbol 验证条件。H 不保证该规则的所有品种/历史适用性，须以实际合约定义/交易所规则验证；不得把猜出的 native code 替代已加载 RawSymbol。YYMM 丢失世纪信息，现有近现代合约范围可用，不宣称任意世纪唯一。全市场发现应验证支持范围、冲突、真实字段，而非据名字补全信息。

### C3.2 柜台可查询的市场约束

H：Product 包含 VolumeMultiple、PriceTick、Max/MinMarketOrderVolume、Max/MinLimitOrderVolume、PositionType、PositionDateType、CloseDealType、TradeCurrencyID、MortgageFundUseRange、UnderlyingMultiple、OpenLimitControlLevel、OrderFreqControlLevel；Instrument 包含每合约价格/数量参数、PositionType/PositionDateType、多空保证金率、MaxMarginSideAlgorithm 等。D 720–722 定义 Net/Gross；630–632 定义 UseHistory/NoUseHistory；5513–5515 定义 Normal/SpecFirst 平仓处理（仅能说明是否投机平仓优先，不能推导今昨顺序）；6880–6904 附近定义开仓量和报单频率的控制粒度（不控制、产品级、合约级）。这些是字段语义，不是具体账户实际额度、保证金、手续费、交易权限或自动平仓算法。Product/Instrument 同名字段若冲突，不从头文件假定优先级。

现状对照：common/parse.rs 30–120 仅采集普通期货所需基本元数据，币种固定 CNY、lot_size=1、价格精度由原生 PriceTick 推导，未映射原生最小/最大报单量。Provider 有相应 CNY 和 RawSymbol 验证。I：保留当前明确支持范围；下一轮联合审查 Nautilus FuturesContract 及命令准入是否需要真实数量上下限、币种、PositionDateType 等，不一股脑复制 Product/Instrument 到 Core。lot_size=1（数量步长）与 MinLimitOrderVolume（命令最小量）不是一个概念。不能使用 Instrument 的 Long/ShortMarginRatio 代替账户实际费率；C6/C7 专题再研究。U：具体市场返回值、参数作用域及更新时机。

### C3.3 市场状态不是交易日历

H：Instrument.InstLifePhase（未上市、上市、停牌、到期，D 696–702）、IsTrading、InstrumentStatus(S 5476–5497) 是不同事实。后者包括 ExchangeID、SettlementGroupID、InstrumentID、ExchangeInstID、TradingSegmentSN、EnterTime、EnterReason；没有独立业务日期字段。D 1066–1080 列举 BeforeTrading、NoTrading、Continous、AuctionOrdering、AuctionBalance、AuctionMatch、Closed、TransactionProcessing；D 1088–1092 列举自动/手动/熔断进入原因。SDK 同时有 OnRtnInstrumentStatus（T 280）。交易状态是动态观测而不是未来交易日历；不能把 IsTrading 当作当下交易阶段或账户交易权限。I：后续审查原生状态是否可补充标准 InstrumentStatus 消费；不替换已经验证的 Calendar，不假定所有合约状态回报都具有非空合约 ID 或固定粒度。U：公共流状态覆盖、进入时间日期归属、状态粒度、断线重放、快照初始值及与计划交易时段冲突时的处置。

## C4. 行情快照、成交与时间（6.7.13）

H：DepthMarketData(S 904–1001) 包括 TradingDay、ActionDay、UpdateTime/UpdateMillisec、InstrumentID、ExchangeID、ExchangeInstID、LastPrice、Volume、Turnover、OpenInterest/PreOpenInterest、开高低收、结算价、涨跌停、五档 Bid/Ask 价量、AveragePrice、BandingUpper/LowerPrice 等。头文件分别称 TradingDay 为交易日、ActionDay 为业务日期、UpdateTime 为最后修改时间。D 1124/1149/1189/1209/1214：Volume、Millisec 为 int，Price、Money、LargeVolume 为 double。Volume 的注释仅为数量，Turnover 为成交金额；累计范围、单/双边、缺失标记、盘口有效性、固定推送频率、半秒归属和跨夜字段可靠性不能仅靠头文件推出。Trader 的 QryDepthMarketData(S 2702–2711; T 159) 返回同一深度行情结构，不是历史逐笔成交查询。

H：该结构没有逐笔成交 ID、每次成交量/时间、主动方、逐条委托 ID 或行情序列号；字段同一帧并不证明有成交或连续无缺口。I：即使经过实证确定同交易日可信累计 Volume 差为 dV，LastPrice 也只给最后价格，不能恢复 dV 的价格路径。例：前一累计量100，当前103，最后价3100；三手可能全在3100，也可能先在3099/3101后在3100。不能确定每手成交顺序、价格、主动方。Turnover 差在已验证计量口径下可约束总金额/加权均价，仍不足恢复逐笔。五档盘口差仅是可见档位的状态变化，不能推断原生逐单增删原因。C4 保留 CtpTick 作为原始快照领域表示，QuoteTick/Depth 为可表达的状态，TradeTick/OrderBookDeltas 为明确的衍生投影，External Bar 为采样聚合。私有 OnRtnTrade 是账户成交，不是全市场逐笔行情。

现状对照：data/observation.rs 205–270 按业务交易日及可信连续性检查累计差、回退/异常 Turnover；data/trade_snapshots.rs 76–136 仅在相应连续阶段及有可信增量时产生 LastPrice 采样、AggressorSide::NoAggressor、合成 TradeId；该 ID 不是交易所成交号。data.rs 1612–1629 以 ActionDay + UpdateTime + UpdateMillis 拼接上海时区时间，并要求毫秒在有效区间。calendar/历史样本与前期 WH6 对齐证据属于实际行为/工程目标，不是头文件的保证；不因为 C4 头文件无法证明半秒规则就删除已有经验证逻辑，也不把 WH6 对齐误称为全交易所逐笔真实 OHLC。I：保留有效连续性与缺失事实处理；需在最终联合审查核对当前 CtpTick 未保存的字段（例如 banding、ExchangeInstID）是否对真实消费者有必要，而非无条件扩大映射。U：6.7.13 柜台各交易所/品种时间日期、累计口径、盘前/竞价/休市边界、极值、缺失值、重复及间隔分布；需以有实际 SDK 版本记录的样本验证。已存历史样本若无版本信息，不升级为 6.7.13 的直接证据。

## C5. 订单与成交（6.7.13）

### C5.1 原生订单是多维事实

H：InputOrder(S 1344–1413) 通过 OrderPriceType、Direction、CombOffsetFlag、CombHedgeFlag、TimeCondition、VolumeCondition、MinVolume、ContingentCondition、StopPrice、ForceCloseReason 等描述命令。D 812–842 有任意价、限价及其他价格条件，922–932 有 IOC/GFS/GFD/GTD/GTC/GFA，940–944 有任意/最小/全部数量，952–982 有条件触发。存在枚举不等于每个交易所/品种/账户支持，不能直接把 Nautilus 的每一种 OrderType/TIF 与某个枚举无条件对应。ActionFlag Delete/Modify（D 990–992）也不证明所有市场支持直接改单。当前 SHFE 投机、限价、GFD、显式今昨的离线命令子集是能力范围而非目标领域定义。

H：OrderStatus 与 OrderSubmitStatus 是独立枚举（D 576–612）。OrderStatus: 0 全成、1 部成在队列、2 部成不在队列、3 未成在队列、4 未成不在队列、5 撤单、a 未知、b 未触发、c 已触发。OrderSubmitStatus: 0 报单已提交、1 撤单已提交、2 修改已提交、3 已接受、4 报单拒绝、5 撤单拒绝、6 改单拒绝。I：报单拒绝与撤单拒绝不等价；撤单拒绝不能把原订单置 Rejected；不在队列不能凭名称等同 Canceled 或 Rejected；Unknown 不能自动报不存在。一个状态值不能解释完整命令结果。原生合法状态与当前 Core 可表达/已支持范围分别判断。

现状对照：trader/snapshot.rs 273–285 只投影 Resting、Partial、Filled、Canceled；对 SimNow SHFE AllTraded+InsertSubmitted 有证据例外（版本未核实，不称 6.7.13 普遍事实）。2/4、触发态、未知及多数提交状态组合仍未映射。reconciliation.rs 775–815 另检查命令条件和数量及市场范围。I：这不是完整状态表；后续从实际标准 Core OrderStatus 语义、6.7.13 柜台组合证据设计最小映射，不扩大未经验证的生产能力，不将不支持误称无效柜台事实。

### C5.2 请求、回报、成交是不同证据

H：ReqOrderInsert/ReqOrderAction 返回 int；OnRspOrderInsert/Action 具有 request ID/last/response info；OnErrRtnOrderInsert/Action 没有独立 callback request ID 参数但有原生 payload；OnRtnOrder 与 OnRtnTrade 分别返回 Order/Trade（T 74–91, 263–280, 693–755）。无头文件保证全部回调必达、固定先后、唯一响应、立即返回的精确错误语义或重试幂等性。Order 提供 VolumeTotalOriginal、VolumeTraded、VolumeTotal；Trade 提供 Price、Volume、TradeID、OrderSysID、TradingDay、TradeDate/Time、OffsetFlag、HedgeFlag、TradeSource。TradeSource 枚举包含交易所普通回报与查询（D 5038–5040），不保证所有柜台使用方式。I：按原生事实关联命令，累计订单变化不能制造逐笔 Fill，不能把响应成功当作成交或撤单成功；保留未决命令，不因无回报自动重发。Query 事实与私有回报需以身份和事实内容去重，来源标签不能替代成交身份。当前 commands.rs 139–158 已显式分离回调参数 ID、payload ID、终止标记及错误；标准 LiveNode 既有隔离证据仍保留，但不能将 fixture 当柜台证明。

### C5.3 身份、查询能力与恢复边界

H：Order 同时含 OrderRef、RequestID、FrontID、SessionID、OrderLocalID、OrderSysID、BrokerOrderSeq、SequenceNo、NotifySequence、TradingDay、SettlementID、ExchangeID、InstrumentID、AccountID、InvestUnitID。Trade 含 TradeID、OrderSysID、OrderRef、OrderLocalID、BrokerOrderSeq、SequenceNo、TradingDay、ExchangeID、InvestorID/InvestUnitID；不含 FrontID/SessionID、AccountID 或 OrderMemo。InputOrderAction(S 1672–1715) 支持原始 FrontID/SessionID/OrderRef、ExchangeID/OrderSysID 及独立 OrderActionRef/RequestID 等字段。头文件不规定任意一组组合键的全局唯一性、寿命或撤单选择器优先顺序。I：本地提交关联、柜台确认身份、成交身份、撤单尝试身份必须区分，不把 trimmed venue id 回填为原始 SDK 选择器。

H：QryOrder(S 2422–2441) 仅可按 BrokerID、InvestorID、ExchangeID、InstrumentID、OrderSysID、InsertTimeStart/End、InvestUnitID 查询；没有 TradingDay、OrderRef、FrontID、SessionID、OrderMemo 过滤器。QryTrade(S 2444–2463) 类似，以 TradeID 与 TradeTimeStart/End 替代订单过滤器；没有 OrderSysID 或 TradingDay。字段缺失不是证明一定只能查当日，查询历史范围、留存、空字段通配、时间区间及完整性仍待实证。I：若使用 OrderMemo，必须在受支持的账户/合约等查询范围内检索后关联，而不是伪造原生 memo 查询参数。不能由一次空查询证明不存在未决订单；当前登录日限制是保守支持边界，不是头文件保证。

现状对照：reconciliation.rs 640–646、217–218 将 InstrumentId+TradingDay+原生规范化 ID 组成 Nautilus VenueOrderId/TradeId；commands.rs 109–138 保存原始 OrderSysID 供撤单。需验证该身份组合在同交易日、跨产品/投资单元/自成交或不同来源中是否唯一及原始 ID 的空格/大小写语义；不可仅因数组长度或示例通过认定全市场唯一。当前 Trade 无账户字段，关联必须依赖真实 scoped query/private 语义，不得凭空补出账户身份。OrderMemo/SessionReqSeq 详见 C5.5。

### C5.4 时间戳语义缺口

H：Order 有 InsertDate、InsertTime、ActiveTime、SuspendTime、UpdateTime、CancelTime；后三类时间及 ActiveTime 都没有各自日期，Trade 有独立 TradeDate/TradeTime；TradingDay 不等同自然日期。D 159–164 日期/时间 char[9]，该结构无毫秒字段。I：InsertTime 不是经头文件保证的交易所接受时间；CancelTime 不可无条件拼接 InsertDate。跨午夜或夜盘到日盘的订单仍可能属于同一业务日；字段本身不足确定取消/最后更新时间的自然日期。现状 reconciliation.rs 811–832 将 InsertDate/InsertTime 作为 ts_accepted，非撤单 ts_last 初始等于 accepted，撤单拼 InsertDate/CancelTime 并要求 last>=accepted 且 <=observed；这会拒绝一部分真实跨自然日取消，甚至可能对夜盘到次日日盘的时刻错误归日。后续须根据实际交易日历、原生字段、回报接收时间及 Core timestamp 契约研究可证的最小投影，不能简单加一天或用 TradingDay 替换 InsertDate。此为静态语义风险，不是已经复现的柜台错误；当前不改实现。

### C5.5 订单回显字段与原生计数

H：InputOrder、Order、InputOrderAction、OrderAction 均有 OrderMemo 与 SessionReqSeq（S 1344–1413, 1416–1553, 1672–1715, 1718–1785）。OrderMemo 注释为报单回显字段，原生类型 char[13]（D 6605）；若以 NUL 终止字符串编码，最多 12 字节。SessionReqSeq 注释为 session 上请求计数、API 自动维护，类型 int（D 5074）。Trade 结构（S 1902–1969）没有这两字段。现有命令构建 commands.rs 60–108 使用默认结构，设置 OrderRef/RequestID 等但未填 OrderMemo；现有研究不能证明 ctp2rs 是否支持可靠读取 API 自动计数或是否保留请求修改。

I：若 OrderMemo 在原生委托回报与后续查询中确实无损保存，有机会使用 Core 已持久化 ClientOrderId 的可逆/可验证关联，改善跨进程未决提交；不意味着可以存任意长度 ID，不使用截断或未经证明唯一的哈希直接归属，不为此建立平行持久化账本。SessionReqSeq 可能帮助同一会话命令关联，不是跨会话全局订单 ID。U：字段允许字符、编码、长度、回显覆盖、柜台/交易所传递范围、查询保留期限、被拒/已撤/已成交/跨进程/跨日及其他会话行为；必须有现代证据。C5 专题继续核实，并与锁定 Nautilus ClientOrderId/metadata/event 持久化能力对照。


## C6. 持仓、平仓与交易数量约束（6.7.13）

### C6.1 原生持仓是聚合事实，不是 Core Position

H：Product/Instrument 的 PositionType（D 720–722 Net/Gross）、PositionDateType（D 630–632 UseHistory/NoUseHistory）与 InvestorPosition 的 PosiDirection（D 730–734 Net/Long/Short）、PositionDate（D 620–622 Today/History）是不同维度。InvestorPosition(S 736–839) 同时包含 BrokerID/InvestorID/ExchangeID/InstrumentID/InvestUnitID/HedgeFlag、TradingDay/SettlementID、YdPosition、Position、TodayPosition、开平数量/金额、PositionCost/OpenCost、盈亏、保证金、冻结、组合/TAS/期权字段。H：YdPosition 注释上日持仓，Position 与 TodayPosition 注释均为今日持仓；不足以确定各市场真实数量关系。不将 YdPosition 直接认作剩余昨仓，不从 PositionDateType 枚举推断所有市场的行拆分公式。

InvestorPositionDetail(S 5584–5647) 有 OpenDate、TradeID、Direction、HedgeFlag、Volume、OpenPrice、CloseVolume/Amount、TimeFirstVolume（先开先平剩余数量）、两种盈亏、保证金、特殊/组合标志，无 Nautilus 逻辑 PositionId。明细不是完整历史成交或 Core 策略归属账本，不能用明细逐行建立策略 Position，也不能由 TimeFirstVolume 注释推断全部市场的平仓选择算法。QryInvestorPosition/Detail(S 2466–2479,5568–5581) 的作用域是 broker/investor/exchange/instrument/invest unit；无日期、账户或对账切点参数。真实返回行数、零持仓、省略语义、作用域与细分规则待证。

现状对照：snapshot.rs 351–379 投影 Long/Short、Today/Yesterday、投机、Position/TodayPosition、LongFrozen/ShortFrozen；reconciliation.rs 检查同日投机持仓。SHFE、INE 按方向汇总互不重复的今昨行，校验 TodayPosition 与分桶一致。DCE、CZCE、CFFEX、GFEX 每个方向只接收一行 Position 总量，要求 TodayPosition 在零与总量之间，不重复累加；若同合约双侧非零则明确拒绝无 venue position identity 的标准表示。I：这个限制来自当前锁定的 Core 消费者及支持范围，不是 CTP 数据无效。持仓报告与命令准入的事实要求不同；不能让费用/冻结或明细查询阻断本来可表示的数量报告。后续验证其他市场的净/综合、今昨与投保分组；不虚构 PositionId 或用净值替代 gross。

### C6.2 冻结、可平量与自动平仓

H：LongFrozen/ShortFrozen、CombLongFrozen/CombShortFrozen、StrikeFrozen/AbandonFrozen/YdStrikeFrozen、FrozenMargin/FrozenCash/FrozenCommission 是不同字段（S 736–839）；名字并不能证明 LongFrozen 究竟冻结哪一侧持仓，也不能证明组合/执行冻结是独立或重叠集合。H：OffsetFlag 枚举含 Open/Close/ForceClose/CloseToday/CloseYesterday/ForceOff/LocalForceClose（D 850–862）；Product.CloseDealType 是 Normal/SpecFirst（D 5513–5515）。这些不构成各交易所今昨优先、普通 Close 的实际分配、强平权限或冻结占用公式。禁止用一个固定跨市场算法代替现行规则。

现状对照：inventory.rs 187–258 限制 SHFE 投机、同日、明确今昨 bucket，长仓行使用 ShortFrozen、短仓行使用 LongFrozen，要求另一冻结字段为零；数量 Q 与冻结 F、活动平仓单剩余量匹配后才建立可增量维护的物理约束（available=Q-F），已有冻结不再次预留；失配仅使增量准入未知。该映射是已验隔离场景的约束，不是仅靠 H 证明的全市场公式。U：真实柜台各市场冻结方向、冻结更新时点、外部撤单、今昨分配、组合/特殊仓位。I：对普通期货的自动平仓只需要最小物理数量与占用约束，逻辑订单/Position 由 Core 所有；不用明细维护第二份经济账本。

### C6.3 原生最大报单量是候选验证来源

H：ReqQryMaxOrderVolume / OnRspQryMaxOrderVolume（T 707,88），QryMaxOrderVolume(S 2002–2023) 有 Direction、OffsetFlag、HedgeFlag、MaxVolume 和合约/投资者/投资单元选择器；MaxVolume 注释最大允许报单数量。不存在由 H 保证的“可平数量”公式、价格输入、有效期或原子 reservation。U：该查询是否返回配置静态上限、账户动态约束、当前可平量上限或其他含义，须 6.7.13 官方说明或真实观察；不能从接口名认定它可替代冻结计算。I：优先作为只读证据，与真实 position、冻结和 product/instrument 下单量对照；不引入逐笔同步查询依赖或假定通过查询就获得发送许可。不在本轮新增接口。旧版文档对 MaxVolume 的解释不纳入本研究。

## C7. 账户、保证金、费用及结算（6.7.13）

### C7.1 资金事实不等于统一权益公式

H：TradingAccount(S 632–733) 明确区分 PreBalance（上次结算准备金）、Balance（期货结算准备金）、Available（可用资金）、WithdrawQuota（可取资金）、Reserve、CurrMargin、FrozenMargin/Cash/Commission、Commission、CloseProfit、PositionProfit、Credit/Mortgage、ExchangeMargin/DeliveryMargin、ReserveBalance、各类特殊产品、币种和业务类型。没有名为 Equity 的直接字段或头文件中的通用资金恒等式。Balance 不能仅凭英文名等同 Core cash total 或 Portfolio.equity；Available 不等于 WithdrawQuota。冻结、当前保证金与特殊产品字段之间是否有重叠及是否都应进入 Core locked 尚需实证。

H：BrokerTradingParams(S 6670–6687; T 349,896) 有 MarginPriceType、Algorithm、AvailIncludeCloseProfit、CurrencyID、OptionRoyaltyPriceType、AccountID。D 2093–2099 的 Algorithm 四种注释为浮盈浮亏都计、仅计亏、仅计盈、都不计；D 2107–2109 平仓盈利包含/不包含；D 2439–2445 保证金计价：昨结算、最新、成交均价、开仓价（注意枚举名 SettlementPrice 的注释为最新价）。它们证明柜台具有相关算法参数，不证明各参数在 Available、WithdrawQuota、Balance 上的具体公式或实际配置。BrokerTradingAlgos(S 6702–6717) 另有按 exchange/instrument 的持仓、保证金率查找及资金处理算法编号（D 2475–2503）。不是可直接复制到 Core 的完整算法实现。

现状对照：execution/account.rs 35–99 以 reported account 为准，free=Available，locked=CurrMargin+FrozenMargin+FrozenCash+FrozenCommission，total=free+locked；原生 Balance/PositionProfit 等置于 schema3 info，portfolio_equity_matches_broker=false；MarginBalance 为 account scope，preserve 负 Available，缺失或负占用不填零。I：这是 Core 恒等式下的受限资金投影而非已证明的 CTP 权益公式；实际锁定项是否独立、Currency/BizType/质押/交割/特殊产品等适用范围待查。继续用 reported account，绝不建立平行 calculated account。当前 rates.rs 185–228,273–315 已查询并记录 BrokerTradingParams，仅当 rate_instruments 非空进入该批次，未将参数当成资金计算引擎。不能再把相关接口列为尚未实现。

### C7.2 保证金来源与估计

H：Instrument 的 Long/ShortMarginRatio、MaxMarginSideAlgorithm；InstrumentMarginRate(S 842–869) 提供 InvestorRange、HedgeFlag、Long/Short 按金额及按数量保证金参数、IsRelative；ExchangeMarginRate/Adjust(S 1156–1211) 另含交易所及跟随/不跟随交易所参数；BrokerTradingParams 有价格基础；SDK 另提供产品组、组合/SPMM/RCAMS/RULE 等保证金查询（T 812–818,944–995）。IsRelative 注释是否相对交易所收取，不给相加或替换公式；查询字段不含有效日期。I：实时保证金占用采用实际账户/持仓事实，费率仅是有范围、时点及算法的估算输入；不把单一比例套用于所有订单、持仓、组合或价格基础，不将投机率推广到套保。U：相对率组合、单边大额算法、报价/成交基础、日内调整、有效时间、组/单一投资者优先与保证金释放。

### C7.3 成交费用与报撤费用是不同经济事实

O（Owner 2026-12-12，原厂 SDK 6.7.13、第二套 SimNow、Trader TradingDay=20261211）：完成 rb2701 1手与2手各一次开平，前后六费率相同，四笔成交原始费3.036/3.035/6.072/6.070，日内账户 Commission 增量3.041/3.040/6.082/6.080（约 2e-15 浮点尾差），每手差0.005，复现 J16 外部盘中观察。两手均单笔成交；预测逐笔结算四舍五入合计18.22，逐手18.24，实际日内18.243，原始18.213。结算确认成功不等于结算单核验。该差分是同一模拟环境账户级观察，不能视作 Trade 自带 Commission 或生产实际收费，不推断0.005的经济性质。保留原有 Reported Account，结算费用候选与日内观测分开，不重复入账；目前不放开生产费用 gate。见 docs/testing/ctp-6713-commission-verification.md。


O（2026-12-11 交易日，原厂 6.7.13，run-1797080621651294963-210209）：SHFE/rb2701 精确期货定义 ProductClass=1、乘数10，按金额三档均0.0001、按手均0；带 SHFE 的手续费请求16回报 ExchangeID/BizType 均空、InvestorRange=3、InvestUnitID 空。查询返回同前缀期权定义，须精确匹配合约。精确期货定义及唯一费率行绑定后，空 BizType 保留为 None，可用于估算。查询层拒绝明确冲突或未知非空编码。费率生效时间仍需另证。

H：InstrumentCommissionRate(S 872–901) 区分开仓、平仓、平今及各自按金额/数量的两个费率，另有 investor range、business type、invest unit 等；InstrumentOrderCommRate(S 4706–4731; T 220,839) 另有报单与撤单的 ByVolume/ByTrade 参数，含 hedge flag 等。Trade(S 1902–1969) 不含逐笔 Commission；OnRtnTrade 和 OnRspQryTrade 均使用该结构（T 130,271）。Position/Account 有聚合 Commission，不是逐笔费用分摊。SettlementInfo 有 Content 文本，不能假定一定含所需逐笔结构化字段。上述结论限定本研究的普通期货成交接口，不声称任意专用接口不存在费用信息。

[CTP 客户端开发指南](https://www.eastmoneyfutures.com/software/9809db08-c8cb-4cc4-b631-8a16f0c2dfb9/0f757a06-10a5-48c2-817e-362b42202b51/f3ec4355-a448-45d7-bd51-3124d046092a/CTPcdg_ch.pdf#page=37) 的历史示例中，平仓数量可以同时覆盖今仓和昨仓。它说明仅凭普通平仓指令不能推导出统一的费用档位，不能据此设定当前各市场的扣减顺序。锁定 6.7.11 和 6.7.13 的 CThostFtdcTradeField 给出 OffsetFlag、Price 和 Volume，没有逐笔费用或其中的平今手数。

现状对照：rates.rs 计算未舍入估计 q*(p*multiplier*by_money+by_volume)，六个市场均检查交易日、合约和乘数，区分 Open/CloseYesterday/CloseToday。普通 Close 仅在两档参数完整有效且按实际成交价计算的未舍入每手金额相同时估算。RateFacts.effective_time_verified=false，不是历史结算证据。reconciliation.rs 对已入账成交使用原 Core fill commission，新增成交仅按实施契约 §13.9 使用早于成交的本代观测，未知费用不造零。I：保留原始费用事实与估算的明确区别；估算公式与生效时间须具体柜台核实。新增的研究点是独立报撤费用，未纳入现有成交费估算，不应把它强行分摊到 Fill；若市场确有该费且 Core 存在标准表示，再决定适配。U：真实费率 scope、日内调整、舍入/合计、零/缺失、平仓分配、是否收报撤费用与结算对照。无证据不改变已批准手续费策略。

### C7.4 结算、确认与交易日

H：SettlementInfo(S 1110–1127) 有 TradingDay、SettlementID、SequenceNo、Content、账户、币种；QrySettlementInfo(S 2748–2759) 明确有 TradingDay 查询字段，与 QryOrder/Trade 不同；SettlementInfoConfirm(S 2026–2041) 有 ConfirmDate、ConfirmTime、SettlementID 等，另有 QrySettlementInfoConfirm(S 5744–5753)，确认是独立主动业务。SDK 无完整的日结经济转移公式、留存范围、Content 格式、确认与交易许可关系、结算时间或跨夜规则保证。I：明确自然日、业务日、结算编号与确认日，不按自然午夜重置业务状态，不把确认请求纳入自动恢复。Core 的持仓经济历史与 CTP 逐日盯市不同，不得用结算价改写历史成交或补造经济事件；Live/Backtest 的结算模拟另行专题论证。U：需同一账户实际交易日边界观测及现行规则，结算内容只保留最少必要的脱敏证据；未经授权不确认结算。

## C8. 恢复、覆盖与正确性（6.7.13）

### C8.1 五层独立正确性

H：通信自动重连、登录身份、私有流恢复模式及 OnRtnPrivateSeqNo 在处理前通知（C2），订单/成交/持仓/资金有各自查询接口及响应终止标记（C1/C5/C6/C7）。这些头文件未提供同时冻结多个业务查询的原子快照接口，也未给出跨接口统一事务版本或 Core 持久化 ACK。不能把 bIsLast 认作全账户一致性或全历史覆盖，不能因三次查询完成就推导原子快照；也不能从无文档推导柜台必然没有内部快照机制。每次查询的身份、范围、采集时点、终止和回报连续性须单独验证。

I：区分 (1) transport/login 可用 (2) 原生事实接收与范围覆盖 (3) 标准报告可表达性 (4) Core 对账应用及持久化 (5) 具体命令发送许可。有效的外部差异是 reconciliation 输入，而非因与 Core 不等就判原生事实无效。私有流补齐可以改善第二层，不能替代第三至第五层。原生 Trade 没有逐笔费用或 Core PositionId，恢复序号不能创造缺失的经济/策略身份。

现状对照：execution.rs 248–290 捕获 initiating generation 与 activity revision，查询投影前后核对；344–375 在同一 generation 收集三类独立报告，session/health/route activation 校验；reconciliation.rs 82–155 校验同一日、真实数量和身份，当前对无已知历史费用、gross 双侧、无法证明外部经济归属、已终结状态冲突仍 fail closed。session.rs 145–226：已启用路由失效终止并交由宿主标准重新对账；路由启用前可有限重新连接和上报新账户，不能跨代继续同一报告。I：这些是已验隔离策略，不是 SDK 要求 adapter 必须因任何回报终止。初始 activity==0 限制与顺序查询的严格性需在真实并发回报证据下复审，不扩展自有恢复引擎；尤其不能把“安静期间无本地回调”当作全局原子性证明。

### C8.2 私有序号的验证门禁

候选观察：同一原生身份/交易日下 sequence 的回调关联、是否连续、重复/多条映射、查询响应期间穿插、重连前后、交易日切换；明确序号到回调到 Core 应用的三层边界。若实际 SDK 支持且有收益，再考虑将 sequence 作为诊断/缺失证据，不建立独立持久化 cursor 或承诺无损自动重放。RESTART/RESUME_FROM_SEQ_NO 的准确边界、是否有末尾标志、跨日及跨中心范围均 U。真实 replay 可能带回私有账户数据，必须限定授权环境；不得在研究默认范围发送订单、撤单、确认结算或故意压测真实流控。

## 初审汇总与后续工作（2026-12-12）

C1–C8 已完成基于 6.7.13 原始头文件的首轮领域初审。未完成同版本官方业务说明、现行市场规则和实际柜台实证；不将初审等同生产验收。再次检索 6.7.13 官方完整说明仍未取得，旧版本、Mini、第三方 wrapper 不作为本研究事实证据。

| 优先级 | 实证/联合审查题目 | 主要影响 |
|---|---|---|
| P0 | OrderMemo 回显与查询留存、原生 ID 作用域、SessionReqSeq | 未决提交关联与去重 |
| P0 | OrderStatus × OrderSubmitStatus、跨自然日订单时间、查询覆盖 | 标准报告及命令结果 |
| P0 | 各市场今昨数量/冻结方向、MaxVolume 实际含义 | 平仓约束与正确性 |
| P0 | 原始费用、独立报撤费用、历史费率生效、账户资金投影 | FillReport、reported account |
| P1 | GetFrontInfo 单位/作用域与私有流序号、重放界限 | 调度及恢复证据 |
| P1 | 产品/合约量限、币种、状态通知、动态市场约束 | Instrument、Calendar、命令准入 |
| P1 | 带明确 6.7.13 SDK 版本的 MD 采样与边界 | 既有 Data 证据的版本适用性 |

P0/P1 指研究优先级而非已确认缺陷或编码计划。下一轮首先按当前锁定 Nautilus 的实际消费链确定哪些事实必须适配；再检查 ctp2rs 6.7.13 wrapper 对新接口的暴露；有可执行本地 fixture 或已授权既有样本时验证本方逻辑。真实柜台实证须独立授权，不能由 fixture 证明外部行为。保持当前所有验收门禁和生产只读，不因新增研究修改运行时实现。 

## 下一步与验证

1. C1–C8 H 初审与第二轮静态联合契约审查均已完成。见下方 J1–J10；完整 6.7.13 官方业务说明未取得，实证 gate 保留，不再重复开设相同的静态研究专题。
2. C2 未证问题建立只读观测计划：GetApiVersion、登录身份与 GetFrontInfo、实际序号回调、查询范围/终止；记录版本、环境、作用域、接收时间，不收集密码或个人敏感数据。
3. OrderMemo 和回放行为先检查本地 SDK wrapper 与离线 fixture；fixture 只能证明本方处理正确，不能证明柜台行为。若确需真实交易/重传实验，单独获得用户授权，制定最小验证方案，不把任何实际发送、撤单、结算或超限测试纳入默认研究。
4. 当前仅静态研究，无实现修改、无真实/模拟柜台连接、无新运行验收。上述潜在优化不是批准的重构任务。完整专题完成后再与 Nautilus 契约联合复审。

## 第二轮：Nautilus × CTP 6.7.13 联合审查与研究收敛（2026-12-12）

本节完成上一轮 P0/P1 的逐题静态联合审查。结论分 MUST（已有证据的设计义务/修正）、KEEP（保留现行设计）、OPTIONAL（有真实消费者才做）、BLOCKED（依赖明确缺失外部事实或 Core 语义，维持安全边界）。它是研究结论与后续实施输入，不是运行验收、自动授权发送或整套代码重写许可。锁定两版本由当前 Cargo.toml 验证：Nautilus 663695d39621a249858e2e05c64b1e2035d5b803，ctp2rs f5d1e3244bb1e8831742e0efbe7a707780e39261；研究仅 CTP 6.7.13。当前公开执行构造 dispatch_profile=None（execution.rs 134），继续只读；隔离 fixture 的发送能力不升级为生产能力。

### J1. Wrapper 暴露能力与证据边界（C1/C2）

已读锁定 ctp2rs [build.rs](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/build.rs#L176-L226)、[v1alpha1/mod.rs](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/src/v1alpha1/mod.rs)、[parser.rs](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/codegen/parser.rs#L183-L218)、[generator.rs](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/codegen/generator.rs#L67-L139) 和 [SPI generator](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/codegen/generator.rs#L257-L306)。该 crate 从所选 SDK 原始类声明提取非静态方法，生成 API/SPI 并按默认 snake_case 命名，包含 OUT_DIR 生成文件，不是人工维护的固定接口清单。由生成机制可预期 get_front_info、on_rtn_private_seq_no、req_qry_max_order_volume/on_rsp_qry_max_order_volume、req_qry_instrument_order_comm_rate/on_rsp_qry_instrument_order_comm_rate、on_rtn_instrument_status 可暴露；OrderMemo/SessionReqSeq 由 bindings 生成结构字段。未运行 build.rs、未取得 OUT_DIR、未检查真实动态库执行，故仅为静态生成可达性，不宣称已编译通过或柜台启用；无需预设修改 ctp2rs。未来本地最小编译探针验证签名与 ABI，记录实际 GetApiVersion 和 SDK header/library 组合，区分编译证据、fixture 与真实柜台。

KEEP：独立临时 InstrumentQuery/Discovery，不共享 execution native owner；Cache 优先，登录/查询/Release 生命周期独立；Init 前私有流配置约束不变。MD/Trader transport 独立；不复制 IB registry，不构造自有柜台管理系统。

### J2. Instrument / Risk / Calendar（C3）

锁定 [FuturesContract](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/instruments/futures_contract.rs#L48-L161) 有 min_quantity/max_quantity、currency、size_increment、lot_size、info；默认 min_quantity=1、max_quantity=None、margin_init/maint 默认零。实际 [RiskEngine::check_quantity](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/risk/src/engine/mod.rs#L1799-L1842) 消费通用上下限，quote quantity 和 validated full position exit 有例外。当前 intent.rs 186–198 另检查 contract 的 bounds。MUST：定义最小/最大订单量应从原生事实进入合适的 Core 公共字段；通用字段只能放对所有已宣称支持类型成立的上下限，Limit/Market 不同约束用最小命令特有校验，不能错误拦截合法类型。当前仅 Limit/GFD 普通期货发送子集可先验证对应 limit bounds；必须保留按命令类型判断与 full-exit 的真实柜台限制。零值/缺失值不得自行解释为无限或零手。CNY 与普通 futures 的明确范围保持；不同币种/组合产品先验证，非本轮新增支持。不把费率默认值或 instrument margin 字段冒充真实账户资金。保留真实 RawSymbol，交割字段构造 canonical ID，禁止从时钟猜年份；CZCE 候选格式只有真实定义吻合才成立。已有 cache/replay 版本兼容测试须随任何 schema 改动调整。

R：上期所 [交易管理办法（2026-09-14 生效）](https://www.shfe.com.cn/regulation/exchangerules/otherrules/202609/t20260914_833388.html) 第32条允许特定指令附 FOK/FAK，数量上下限可按产品合约另行调整，交易统计的成交量/持仓量为单边。这是 SHFE 市场规则，不自动证明 CTP wire 编码/返回值，亦不能普遍推广。不得把合约当前 MaxVolume 当历史不变约束。

OPTIONAL：[InstrumentStatus](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/data/status.rs#L29-L54) 与 [MarketStatusAction](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/enums.rs#L1080-L1112)、[DataClient subscribe_instrument_status](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/clients/data.rs#L256-L262)、[DataEngine](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/data/src/engine/mod.rs#L1860-L1862) 已有标准表示与消费者。连续交易/收盘等可在身份、作用域及时间证实后映射 Trading/Close；NoTrading 不等于 Halt，竞价报单/平衡/撮合不能一律映射成连续交易。未知 is_trading/is_quoting 可保持 None。CTP 通知来自 Trader，不能为了可选 status 让 MD-only 永久连 Trader。只在真实需求与可用事实明确后用标准发布；Calendar 仍是计划交易日/阶段和回测的权威输入，动态 status 不替换日历。不额外设计市场状态引擎。

### J3. MD：快照语义、连续性与回测（C4）

KEEP：DepthMarketData 无全市场 trade ID、单笔数量、主动方和行情序号；TradeTick 为受限的可信累计差采样，QuoteTick/Depth 为可见状态，External Bar 是 adapter 聚合而非柜台原生 K 线。SHFE 当日单边统计的官方规则支持该市场统计口径研究，但不证明任一 6.7.13 回调的 Volume/Turnover 重置、更新频率及跨边界归属。保留既有 WH6/录制/稀疏行情/半秒边界验收，不推翻有证据的实现，不把版本未记录的历史样本当 6.7.13 直接运行证据。新增字段如 banding、ExchangeInstID 仅在消费者明确时映射。MUST：后续真实样本标记 SDK 与后台版本、连接代、交易所/合约、订阅应答和原始时间/累计量/盘口；离线回放按原版本或明确兼容证据归档。未知缺口不能生成伪逐笔或伪连续性；无成交静默与断连分别处理。

### J4. 订单身份、OrderMemo、SessionReqSeq（C5）

实际 [ClientOrderId](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/identifiers/client_order_id.rs#L41-L56) 是校验 ASCII 的 Ustr，无 12 字节通用契约；[OrderInitialized](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/events/order/initialized.rs#L116-L132) 有 tags/exec_algorithm_params；[OrderStatusReport](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/reports/order.rs#L43-L76) 的 client_order_id 可选但 venue_order_id 必需；[Live manager](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L960-L1058) 以 client/venue 关联 Core 或发现外部订单。当前 correlate_cached_order（execution/reconciliation.rs 370–410）先查 Core venue index，对同账户未确认本地订单拒绝无证据的外部分类。已确认身份的路径正确。

KEEP：confirmed ID -> Core venue index；在当前 worker 的原生 selector 能证明未确认订单时关联；跨进程未知提交无可靠关联则 retain unresolved（ExecutionClient retain_unresolved_submissions）。不以 side/price/qty/time 相似匹配，不自动重报，不另建 durable identity ledger。
OPTIONAL/BLOCKED：OrderMemo 只有 char[13]，NUL 字符串最多 12 字节；若实证回显和查询留存可靠，仅在可逆且符合范围的 ClientOrderId，或 Core 初始化事件已持久化、可验证唯一的显式关联 tag 时才使用。不能要求任意 Nautilus ClientOrderId 短化、截断或仅凭 hash 认领；不能在发送后才创建持久映射，不能假定 Core 持久化提交与 SDK send 原子。确需 tag 时另经用户批准公开契约，验证事前持久化与恢复路径；不修改 Core。原生 query 无 memo selector，必须在有证范围内取事实再匹配。SessionReqSeq API 自动维护且为 int，只可作同会话候选命令证据，不能充当全局 ID、private stream sequence 或跨进程索引。Native OrderSysID/TradeID 现用 instrument/day/normalized ID；保持原始撤单选择器。MUST 验证唯一性作用域（尤其同合约同日自成交/对侧成交、跨投资单元、中心、日期，raw padding），不能因夹具未冲突而证明普遍唯一。若证实 trade ID 仅在订单范围唯一，应以实际身份组合及 Core 去重契约设计，而非随意加随机数；冲突未解决时保持隔离。历史查询无 TradingDay 参数；有时间条件不等于历史跨度保证。

### J5. 订单状态、时间、报告正确性（C5/C8）

锁定 [OrderStatus](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/enums.rs#L1521-L1560) 将 Denied/Submitted/Accepted/Rejected/Canceled/Expired/Triggered/PendingUpdate/PendingCancel/PartiallyFilled/Filled/Voided 分开；[OrderRejected](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/events/order/rejected.rs#L35-L62) 不需要 venue_order_id；[OrderCancelRejected](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/events/order/cancel_rejected.rs#L35-L67) 为独立命令事件，venue ID 可选。标准 OrderStatusReport 却要求 venue_order_id。

MUST：保留原始两轴状态和已证明命令结果，按事件类型与订单状态分别投影。明确未送出的本地拒绝 -> Denied；实际已送出但不确定 -> Submitted/保持 pending，不产生成功/拒绝事实；具备明确关联及报单拒绝证据 -> OrderRejected（无需伪造 venue ID）；撤单/改单拒绝仅对应命令，原订单继续按真实状态；已证明 accepted/resting -> Accepted；真实成交构成部分/全部成交；已证明取消及实际累计成交覆盖 -> Canceled；只有真实触发/到期证据才映射 Triggered/Expired。对 NotQueueing、Unknown 与 submitted/rejected 等未验证组合不建立全笛卡尔映射；原生合法事实并非支持失败的假数据。无 venue ID 拒绝报告的可表示性限制必须显式，不能用本地 ref 假装交易所 order ID。现有四态实现与 SHFE 例外仅当前隔离子集，需分离 native classification 与 command admission，按真实组合扩展；没有证据不开放市场单、条件单或直接改单。FOK/FAK 等市场规则并不证实 CTP 每种组合，先证实订单语义。

MUST：order_report（reconciliation.rs 810–815）把 CancelTime 拼 InsertDate，已证字段缺日期，存在可静态构造的跨自然日错误；例如 23:30 报单、次日 00:30 撤单，或夜盘 21:30 报单、同一业务日次日日盘 09:30 撤单。后者即使时间检查通过的某些排列也可能归错日，不能以大小关系作为唯一日期判定。候选修正：真实 calendar 的该 TradingDay 时间段、insert datetime、已知成交与接收界限共同约束可行日期；如仅一个可信候选才使用；明确实时接收时间是否为观察近似，不能替代未经证实的历史事件时刻；多解/无解标示不可证明而非任意加一天。ts_accepted 是实际接受语义，InsertTime 只是报单时间，ts_last 是最后事件时刻（[report fields](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/reports/order.rs#L66-L72)）；需核实 Active/Update/Cancel 的原生含义和时区、秒级精度。不能仅按 TradingDay、夜盘或本地日期填充。验证周末节假日前后、跨午夜、夜盘到日盘、跨交易日、空/异常日期、真实成交晚于报单，历史报告和实时路径一致。此为现有源码已确认的语义缺口，非已执行柜台复现；不在研究 commit 编码修正。

### J6. 物理约束与 gross reports（C6/C8）

KEEP：Core 管逻辑订单/Position/Risk/OMS，Adapter 只管理无法由 Core 推知的原生物理 bucket 和占用事实；关闭历史明细不是报表前置，PositionDetail 不作完整经济账本。当前 SHFE Q/F 计算、working close coverage、隔离 fixture 已建立最小准入边界，其他市场公式不能由枚举推出。MUST：今昨分组、净/综合、冻结方向与作用域、普通 Close 的实际扣减用现行具体市场规则加同版本柜台观察证实；分别报告实际数量与命令可用量，不让冻结缺失阻断可表达的持仓报告。没有明确原生 bucket 不推断任意自动平仓或分配成交费率。ReqQryMaxOrderVolume 无价格参数、不是预留、与 Instrument bounds 不同；OPTIONAL 作为只读验证/诊断，不增加逐笔同步查询，更不直接替代 Q-F。真有动态不可获的准入限制由柜台裁决。

对上一轮 gross 结论作精确修正：[PositionStatusReport](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/reports/position.rs#L42-L74) 可表达 side 与 quantity 且 venue_position_id 可选；[Live periodic check](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L3357-L3425) 对同 account/instrument 的 reports 聚合；[PositionQuantityComparison](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/reconciliation.rs#L217-L249) 同时比较净量及双侧量，多腿不一致时 [manager](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L4054-L4121) 延后自动修正。**所以“没有 venue position identity 就完全不能表达/比较 gross”不准确。** 但 [startup apply](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L1428-L1495) 对每一报告独立调用 [reconcile_position_report](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L4386-L4411)，无 venue_position_id 进入 [netting path](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L4567-L4628) 以净量对单个 report 比较并可能合成修正，不能直接把同合约两份 gross 报告送入该路径当成安全恢复。startup unresolved 检查还有仅全 Netting positions 的聚合匹配条件（1688–1735）。BLOCKED：保留现有 gross 启动 gate，必须以实际 locked Core consumer 的多空同量/不同量、净零但 gross 非零、多策略 Hedging/Netting、缓存为空/已有正确/冲突、持仓报告前有未应用成交等矩阵验证。不得伪造 PositionId 或丢掉一侧。后续可研究周期数量比较是否可独立服务，只解除证据覆盖的部分，不声明 gross 自动恢复已支持。

### J7. 成交费用与账户资金（C7）

[FillReport](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/reports/fill.rs#L39-L70) commission: Money 是必需字段；[OrderFilled](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/events/order/filled.rs#L49-L92) commission: Option<Money>。因此真实私有成交与未知历史 FillReport 并非同一表示问题。现有 dispatch.rs 1315–1375 已在隔离发送模式用准确 native trade 事实推进物理状态，费用未知时发布 None + provenance，限制新敞口；已知估算保留 source/rate timestamp。KEEP，不重复实现，不因费率获取失败消除实际成交；历史仅用已证明原始 fee/明确生效且经验证的估算政策，不用 0 填补。标准 requires_authoritative_fills ([trait](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/clients/execution.rs#L152-L165)) 阻止仅凭订单状态推断 Fill，position-only correction 不在该 hook 内，故须另检持仓合成路径；不把 true 当成 Core 全局禁止推断的开关。普通 Trade 没有逐笔手续费，Broker/Position 汇总也不提供逐笔分摊。报撤费用与成交费用分离；OPTIONAL：只在具体产品实际收费证实后研究 Core 原生表示，当前 AccountState 可保留实际余额变化/原生费用事实，不向不存在的 Fill 分摊。未经 Core 消费契约确认不宣称有独立报撤费用事件接口。SettlementInfo 文本有 TradingDay selector，不证明完整历史逐笔费用或可机械解析；不自动确认结算。

KEEP reported account。实际 [AccountBalance::new_checked](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/types/balance.rs#L67-L96) 强制 total=locked+free；[MarginBalance](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/types/balance.rs#L472-L489) 支持无 instrument_id，[MarginAccount](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/accounts/margin.rs#L419-L434) 有账户级 margin；现有 account.rs 35–99 已正确使用标准结构、保留负 Available，不虚构 instrument margin。当前 locked=CurrMargin+FrozenMargin+FrozenCash+FrozenCommission 是受限投影，尚非完整 CTP Balance/Equity 恒等式；必须实证这些金额的重叠、质押/交割/特殊品种及币种范围。CNY 受限账户先测；BrokerTradingParams 已实现查询和记录，只用于理解原生事实及估算验证，不复制保证金/逐日盯市算法。发现新的 freshness 风险：session.rs 340–370 的自动 refresh 以 command/private revision 变化为触发，execution.rs 817–833 支持显式 QueryAccount；市场价格变化无本账户交易也可能改变 Available。MUST 明确观察时点与 freshness 契约，使用标准 QueryAccount，并在确有实时资金要求时按经证实的柜台流控做有界、合并的账户查询；不能将市场每个 tick 触发 query，不能用本地 calculated account 填补。具体周期和是否需自动轮询由消费者、柜台行为和延迟需求决定，不预设 1s/5s。

R：现行上期所 [交易规则修订及结算规则公告（2026-06-12 实施）](https://www.shfe.com.cn/publicnotice/notice/202605/t20260529_831862.html?updatetime=short)、[INE 结算细则 2026-06-18 修订](https://www.shfe.com.cn/regulation/ineregulation/businessmethods/settlement/202606/t20260622_832188.html) 支持按日结算制度，不证明经纪商客户账户字段恒等式。上期所 [2026-10-29 公告](https://www.shfe.com.cn/publicnotice/notice/202610/t20261029_833872.html) 中新修订结算管理办法于 2027-01-15 收盘后生效，研究日尚未实施；2026-12-11 征求意见稿不当成现行规则。只把交易所规则当市场事实，不能当成 CTP 6.7.13 API 回调契约。

### J8. GetFrontInfo、流控与恢复（C2/C8）

OPTIONAL：get_front_info 登录后观测 FrontAddr/QryFreq/FTDPkgFreq，先确认 ctp2rs 编译和柜台字段，再确定单位、窗口、0 的意义及共享范围。现有 query.rs 373–408 单一原生请求 owner，使用 1100ms 配额间隔、sleep_until 同时 select 接收事件、-2/-3 仅有限 retry；1,100ms 是保守本地策略，并非 6.7.13 通用标准。无新证据不调快；原生 API 返回 int 与回调 RspInfo.ErrorID 不应混用；尤其立即返回不确定的交易命令不重发。真实规则若需更保守则遵从；不为此新增全局 limiter/共享会话，不用 sleep 遮掩同步。

OPTIONAL：on_rtn_private_seq_no 仅作为诊断、连续性候选证据；尚不能证明序号作用域/回放终点/丢失检测、Core apply/commit 一致性。保留 QUICK + standard reconciliation 和 current generation owner；不默认使用 RESUME/RESTART，不新增持久 cursor；即使 sequence replay 能补齐 native Trade，仍不能补上缺失的历史费用或逻辑 position identity。真实回放/跨中心必须验证后再改变恢复策略。KEEP：已活跃 route 失效后停止发送、隔离旧回调、释放、宿主标准重启/对账；预激活仅可读恢复；不同 generation 不拼接报告。无需为相同/不同业务日复制两套 reconciliation 流程。

MUST：查询范围与能力声明匹配。锁定 [ExecutionClient coverage hooks](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/clients/execution.rs#L175-L187) 允许 supports_order_status_query=false 与 provides_bulk_position_coverage=false；现有 execution.rs 478–489 两者已 false，正确避免 client-only 未决状态/省略 flat 的过早推断。已确认身份 targeted query 可在已证同日范围独立服务；历史范围请求当前明确拒绝（310–332）。无证明不将空查询等同不存在或 flat。Core periodic manager 已有 activity revision 与 grace/retries（3357–3425、4054–4121），不要让 Adapter 重建恢复引擎；Adapter generation fence 和真实证据验证仍必要，但当前初始 revision==0 与每个 report 必须无 private activity 的严格门禁是否可减少，需以跨查询更新、重复/乱序、旧代迟到、缺失/冲突注入验证。不能把 quiet window 当原子快照，也不要求 Core 已匹配才返回有效报告。保留 bounded witness 及安全容量上限，只有真实去重/late callback 退休证据允许调整，不直接移除或无界扩容。

### J9. 统一问题处置矩阵（静态阶段完成）

| 上轮问题 | 静态决策 | 实证/验收判据 |
|---|---|---|
| OrderMemo / SessionReqSeq | OPTIONAL，暂不进入默认身份路径 | 字段编码、实际回显及 query 留存、跨会话唯一、Core 事前关联持久化；不能证明则不用 |
| 原生 ID 唯一性 | MUST 验证作用域，保持现有受限映射 | 同订单多 fill、对侧相同 TradeID、重复原始事实、冲突身份不误归属、不重复成交 |
| 二维订单状态 | MUST 扩展合法事实映射，按消费者区分 | accepted、reject、cancel reject、partial terminal、unknown、触发/过期、外部单；真实未知不报成功/拒绝 |
| 跨自然日时间 | MUST 修正日期假设 | 跨午夜、夜转日、假期、空/歧义日期；唯一可证时间，真实 fill 顺序 |
| 今昨与冻结、gross | MUST 验证分组；gross startup BLOCKED | SHFE/INE/DCE/CZCE/CFFEX/GFEX 各自实际支持范围；多空对冲、外部冻结、今昨切换、不产生虚假逻辑仓 |
| MaxVolume | OPTIONAL 证据，不作同步前置 | 同账户/合约/方向/offset/hedge 对照可用量及产品上下限；不假定预留 |
| 成交/报撤/历史费 | KEEP 实时 None 与历史证据门禁；MUST 证明生效 | 真成交独立费用、零与未知、日内费率变化、报撤无成交、原始结算证据 |
| Reported account | KEEP，MUST 定义 projection 适用域及 freshness | 无交易价格变化/浮盈亏、负可用、保证金冻结与释放、跨日、实际货币与余额 |
| GetFrontInfo | OPTIONAL，默认节流不变 | 6.7.13 wrapper 编译、登录后字段有效性、单位/作用域，真实限制不放宽 |
| Private sequence | OPTIONAL，默认 QUICK 不变 | 单序号/多回报、重复/缺口/恢复边界，独立于 Core apply/commit；不能证实则仅诊断 |
| Instrument/status/产品约束 | MUST 数量约束真实映射；status OPTIONAL | 真实定义、Limit/Market 差异、RiskEngine/venue admission、缺失参数；MD-only 生命周期不变 |
| MD 版本适用性 | KEEP，MUST 新样本记录版本 | 不虚构逐笔、真实连续性和回放边界对照；不以 fixture 证明柜台 |
| 历史/缺失覆盖、生命周期 | KEEP false hooks/generation fences，减少门禁须有证 | 同代报告、空与未覆盖区别、旧代回调、启动/周期实际 Core 消费，无平行 ledger |

### J10. 阶段关闭与实施界限

静态阶段的全部题目已作出处置，不再另开同样的 API 研读轮次。可直接决定的保留/排除项已收敛；必要修正集中为：原生身份与报告状态/时间、合约实际数量约束、跨市场持仓与账户适用范围和 freshness、能力声明与测试证据一致。不能静态解决的外部事实移入明确实证 gate，不假装已解决，也不因此阻塞无依赖的静态决策。应先消除已证缺口，再按真实消费者和已授权样本推进最小改动；禁止把本研究清单等同开发全部 CTP 功能的任务。

实际验证分三层：A. 本地编译 6.7.13 wrapper 探针及离线 fixture/locked Nautilus consumer（能验证编译和 Adapter/Core 逻辑，不证明柜台语义）；B. 已授权取得的同版本真实柜台只读记录和结算对照（只读请求也需明确授权，不假定有账号访问）；C. 必须发生真实委托/撤单、重连/重放或跨日事件的专门实验，独立授权、限定市场/账户/风险、保留脱敏证据。没有真实柜台授权/环境/6.7.13 完整官方说明，故 B/C 不执行。没有 Rust 代码修改、依赖变更、编译/新回归或生产能力声明。当前支持边界与 E1–E5 验收状态仍以 checkpoint 为准。

### J11. 首批局部实现（2026-12-12）

以已通过完整离线回归的 4cc020c 为运行时代码基线。J5 的取消日期缺口先采用保守同业务日 DAY 订单候选集合：InsertDate..TradingDay 的全部自然日（包含非交易日，以避免将取消回报强制限定在计划撮合时段），再使用报单时间、接收/查询观测时间排除不可能候选，仅唯一时投影。跨午夜和可唯一确定的夜转日可处理；周末跨度与多解仍拒绝。该约束限定当前已声明支持的同业务日范围，并未证实 CTP 所有 CancelTime/TradingDay 行为，InsertTime 的接受语义仍待原生证据。J2 的原生四个数量字段已在 Provider、标准 Instrument、命令准入及录制/回放统一接入；只有两种类型共同的正数界限进入通用字段，其他正数界限只检查对应的限价新命令；不以当前限额否定历史事实，不猜测零/缺失。具体实现与测试待运行记录见 [checkpoint](../testing/trader-checkpoint.md)。未验证的外部事实继续保持 J9/J10 的门禁，不重开静态研究或扩大生产支持。

### J12. 第二批局部实现：报告语义与资金时效（2026-12-12）

7429f17：以 `account_refresh_interval: Option<Duration>` 明确可选空闲资金观测周期；None 保留原有活动触发及标准 QueryAccount。只在已激活会话使用同一 TraderWorker 与原生查询节流，按完成时点调度下一次，不积压，不新增定时任务，不由 MD Tick 触发。明确不是固定最大时延保证，继续以原生账户行接收时间表示观测时点，保留现有 generation/revision/scope 校验。新增 deadline 测试与隔离原生资金变化 fixture，未执行。资金经济投影及手续费策略不改变。

b3ccbc4：仅扩大标准订单报告语义，不扩大原生发送能力。原生 NoTradeQueueing/PartTradedQueueing + CancelSubmitted/CancelRejected 且有 venue ID、数量及现有支持范围约束时，报告 Accepted/PartiallyFilled；不从提交状态推断某次取消结果。原生 command admission/恢复仍用原有严格 state；未知/NotQueueing/trigger 及其他终态仍待证。已观察形态 Canceled+InsertRejected、无 venue ID、无成交不属于 open-only 订单，完整历史报告仍不可表达，不能产生猜测的 VenueOrderId 或 Core 归属。统一时间投影的重复终态验证，复用有界 native witness 已证明的取消时间，仅同订单、同数量、同原生时钟且不晚于当前观测时使用；未证明的多义日期仍报错。未新增持久化状态。参见当前 checkpoint 的新测试和未运行限制。

当时阶段结论（现行 SDK 支持范围已由[单 SDK 迁移](../testing/ctp-single-sdk-migration.md)替代）：后续不重复静态研读：首要为本地双 SDK/no-SDK 回归，实证 gate 仍需单独授权环境和实际数据。6.7.13 研究基线不变；既有 OpenCTP 工程兼容范围不因此删除。

### J13. J11/J12 局部修正离线验收（2026-12-12）

运行时代码 4a2639e 完整离线回归 12/12、执行账户 17/17、MD recovery 11/11、双 SDK Provider 和 Data closeout 通过；双 SDK 库单元测试各 421 passed。新增数量、取消时间、历史事实和资金刷新测试通过，空闲资金变化隔离原生用例通过。证据、性能边界及未执行项目见 [checkpoint](../testing/trader-checkpoint.md)。此验收不证明真实 6.7.13 柜台行为，不改变 J9/J10 门禁。后续进入已有实证的只读整理与最小必要验证准备，不以静态猜测扩展发送权限。

### J14. 原生实证阶段复审（2026-12-12）

详见 [V1–V7 实证复审](../testing/ctp-6713-native-evidence-review.md)。已恢复历史 SimNow 6.7.13 同日身份、跨日今昨、平仓反例、有仓资金、结算逐笔费用及冷恢复证据；发现开仓同向冻结的过度拒绝候选缺口，原始记录复核前不放宽门禁。流控单位、序号覆盖、长期 Trader 实测和其他市场仍 U。当前只读诊断及统一离线 inventory 已准备，真实原始私有数据仍在 owner-local，不宣称完成实证验收。

### J15. 实证提取与同向开仓冻结修正（2026-12-12）

详见 [V1–V7 原生实证复审](../testing/ctp-6713-native-evidence-review.md#owner-local-targeted-excerpts--2026-12-12)。15 份本机脱敏摘录复核 048：rb2701 今多1、买开余1、LongFrozen=1/ShortFrozen=0；hc2701 今空1、买平今余1、同样冻结字段。旧同向冻结必须为零的前置约束过宽。3d8db43 仅允许同日 SHFE 普通单侧今仓、原生活动开仓数量和同向冻结完整一致时排除开仓占用；实际平仓冻结仍与明确今昨平仓承诺核对、仅扣一次。未知/重复/不符/昨仓与 gross 歧义仍 fail closed；不扩展其他市场、发送能力或维护开仓账本。镜像短头规则是受限推论，非实收短头开仓冻结正例。新合成测试未执行。身份证据支持既有 SHFE 限定映射，不证明全域唯一；37 条资金观察否定两种通用 Balance 恒等式，保持 reported projection；订单时钟和结算费用值仍缺失。剩余实际序号、流控、长期运行等 gate 保留，不重复历史采集。

### J16. 费用外部实证复算与研究方向收敛（2026-12-12）

使用 §0.1 外部项目锁定版本的 20260911/14/15/17/18/21/22 七张结算数据及 20260914/15 两份费率快照进行程序化离线复算。两次快照覆盖 62 个合约，六项参数一致；20260915 包含适用范围。共 108 条明细，总额 870.59 CNY，各日明细和结算总额一致。86 条具有对应合约费率且档位无歧义；8 条借用同品种费率且档位无歧义；这 94 条按候选算法全部匹配（64 条非零金额费用、30 条固定/零费用）。剩余 14 条为 DCE/CZCE 通用 Close 且今昨费率不同，均可由候选费率解释，但未独立确定分类，不计为预测命中。9 条记录缺直接合约费率（其中 1 条也属于上述 14 条）。跨日费率恒定未证，第三方 SDK 版本和生产适用性未证；公开明细缺完整 TradeID/OrderSysID，不能证明逐委托与逐成交的区别。

定点复算：64 条金额费用，逐明细普通四舍五入 64/64，银行家舍入 56/64，向上取整 46/64，截断 23/64。阈值 1..10 匹配分别 46/49/57/60/64/56/51/41/30/23，唯阈值 5 全匹配。16 条多手金额费用，整条明细取分 16/16，逐手取分 6/16。关键反例 rb2701 3.104→3.10、3.105→3.11，j2701 35.685→35.69；见 [20260914 结算](https://github.com/dream-until-dawn/futures-position-simulator-go/blob/c1a95625df7251e1ffb08073dc5464fc2a1075cf/testdata/refdata/ctp-settlement-20260914.json)、[20260921 结算](https://github.com/dream-until-dawn/futures-position-simulator-go/blob/c1a95625df7251e1ffb08073dc5464fc2a1075cf/testdata/refdata/ctp-settlement-20260921.json)。两份费率快照无同档按额与按手同时非零样本，无法裁决分别舍入与合计舍入的差别。

候选规则：以真实成交价、乘数、数量及适用投资者费率计算 `RoundHalfUp(price * multiplier * qty * by_money, 2) + qty * by_volume`；按额部分使用 checked Decimal、明确 midpoint-away-from-zero（非负费用）。将最终结算成交手续费作为 Nautilus 成交费用的计算目标，盘中资金预收与冻结继续由 Reported Account 交付。日终结算作为算法验证证据，不改写已发布成交，不重复扣款，不提前建立费用差额引擎。外部模拟数据的盘中额外 0.005/手不能外推生产、也不能作为结算公式附加项。通用 Close 的物理仓位消耗不必等同于费用分类，当前 SHFE 支持范围不因此扩大。

本项目 6.7.13 SimNow 062 三笔 hc2701 按同候选复算匹配（费率跨日、不能区分逐笔与累计）；054 有权威结算匹配但本机原始正文未取回。038 的 6.7.11 样本排除出本研究裁决。下一步先复用 owner-local 原始成交、同日费率、结算记录，验证费率作用域与有效性、部分成交舍入粒度、locked Nautilus Money/Reported Account 消费；仅在现有样本不足时另行授权最小实验。现有未知费用门禁、支持边界和生产权限不变。本节只记录研究参考与候选，不修改运行时代码、不声明完成实证验收。
