# CTP 6.7.13 协议与领域研读

## 0. 研究契约

2026-12-12：按用户明确限定，以 CTP 6.7.13（Linux x86_64，SDK 目录 v6.7.13_20260225_api_traderapi_se_linux64，ctp2rs revision f5d1e3244bb1e8831742e0efbe7a707780e39261）为唯一研究基线。旧版本指南、第三方实现和其他 SDK 不作为本研究的协议依据。不改变工程现有兼容性范围、依赖 pin 或生产权限。与 [Nautilus 原生架构与 Adapter 契约研读](nautilus-adapter-contract-study.md) 配合：Nautilus 定义目标契约，CTP 提供原生事实与外部约束；既有 Adapter 实现不是 CTP 事实来源。

证据分层：H = 原始头文件直接声明；M = 同版本官方业务说明（尚未取得完整 6.7.13 文档）；R = 现行交易所正式业务规则；O = 实际柜台观察（注明环境与时间，不把单次观察普遍化）；I = 设计推论；U = 未证实。以下 C1/C2 以 H 为主。网络检索未取得完整 6.7.13 官方业务说明，故不以旧版在线镜像、历史 PDF 或 Mini 产品文档填补缺口。头文件存在接口不代表柜台已启用能力，不保证业务唯一性、原子性、重放完整性或错误码语义。

原始文件：[Trader API](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcTraderApi.h)、[MD API](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcMdApi.h)、[结构](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcUserApiStruct.h)、[类型](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcUserApiDataType.h)。后文 T/M/S/D 分别指这四个文件（M 文件缩写不同于证据级别 M）。行号为锁定文件位置，非版本通用。

| 专题 | 状态 |
|---|---|
| C1 系统边界、API/SPI 与事实流 | H 初审 |
| C2 会话、身份、流控、恢复序号 | H 初审，行为待证 |
| C3 合约与市场 | 待研读 |
| C4 行情 | 待研读 |
| C5 订单、成交与身份 | 初步字段发现，待专题 |
| C6 持仓与平仓 | 待研读 |
| C7 账户、费用、结算 | 待研读 |
| C8 恢复与正确性 | 初步问题，待专题 |

## C1. API 边界与事实流

H：MD 与 Trader 各自有 API/SPI、Create、RegisterFront、RegisterSpi、Init、Release、Join、GetTradingDay。MD 支持 UDP/组播创建选项，行情及询价订退订、深度行情通知（M 28–163）；Trader 支持认证、登录、通用合约查询、委托/成交/持仓/资金查询、私有及公共流（T 30–280, 575–800）。MD 的组播合约查询不是通用合约定义查询。Trader 的合约状态通知和一次性行情查询不等于 MD 实时行情订阅。两个 Create 都提供 production mode，选择的是 SDK 运行模式，不证明真实柜台许可。

H：请求有 int 返回，普通 Trader 请求带 nRequestID；响应包含 nRequestID、bIsLast 和 RspInfo(ErrorID, ErrorMsg)（S 362–367），主动 OnRtnOrder/OnRtnTrade 不带这组响应参数；MD 订阅请求只接受合约数组和数量，订阅响应仍带 request ID 和末尾标记。业务命令另有 OnRspOrderInsert、OnErrRtnOrderInsert、OnRspOrderAction、OnErrRtnOrderAction 和状态/成交通知。I：必须区分立即调用结果、响应关联、响应结束、实际业务事实与 Core 应用；不能将 int 返回或终止标记视为交易成功或全局一致快照。U：准确返回码含义、乱序/重复/空终止行、回调线程与缓冲生命周期，需 6.7.13 说明或实证。不能从函数名推导全部传输保证。

I：CTP 是经纪接入边界；CTP Venue 与真实交易所属性的 Nautilus 映射仍是 Adapter 的领域选择，非 SDK 规定。内部柜台拓扑不是本研究从 SDK 所能确认的事实，不引用历史架构图为现代部署证据。

## C2. 生命周期、身份与连续性

### C2.1 状态分层

H：Init 使接口开始工作；OnFrontConnected 在登录前；OnFrontDisconnected 注释明确 API 自动重连；OnHeartBeatWarning 表示长时间未收到报文（T/M 32–45）。GetTradingDay 在登录成功后正确（T 598–601, M 103–106）。GetFrontInfo 在连接后提供正确前置地址，登录后才提供正确流控（T 603–607）。RegisterNameServer 优先于 RegisterFront（T 615–620, M 114–119）。H：Release 是对象删除；Join 等待接口线程结束。无头文件保证 Release 在任意回调线程可调用或返回后无竞态，需实证。

H：ReqAuthenticate 包含 BrokerID、UserID、UserProductInfo、AuthCode、AppID；认证响应含 AppType（S 118–144）。登录请求含密码、终端信息、动态口令、短信验证码等字段，Trader 另有认证方式查询、验证码与 OTP 登录接口。终端信息注册/上报接口明确区分中继多连接模式与操作员模式（T 650–692）。不能将这些模式一概要求普通直接客户端实现；真实接入要求由柜台与现行监管规定验证。

I：通信连接、认证、登录、账户绑定、报表可用、Core 对账、具体命令准入分别成立；API 自动重连不证明自动恢复以上各项。无必要建立并行领域状态机，但不得丢失原生代际与能力状态。结算确认是独立请求，另有查询接口；不自动确认，不从登录推导已确认或交易就绪（T 710, 800; S 2026–2041, 5744–5753）。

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

## C5 前置发现：订单回显字段与原生计数

H：InputOrder、Order、InputOrderAction、OrderAction 均有 OrderMemo 与 SessionReqSeq（S 1344–1413, 1416–1553, 1672–1715, 1718–1785）。OrderMemo 注释为报单回显字段，原生类型 char[13]（D 6605）；若以 NUL 终止字符串编码，最多 12 字节。SessionReqSeq 注释为 session 上请求计数、API 自动维护，类型 int（D 5074）。Trade 结构（S 1902–1969）没有这两字段。现有命令构建 commands.rs 60–108 使用默认结构，设置 OrderRef/RequestID 等但未填 OrderMemo；现有研究不能证明 ctp2rs 是否支持可靠读取 API 自动计数或是否保留请求修改。

I：若 OrderMemo 在原生委托回报与后续查询中确实无损保存，有机会使用 Core 已持久化 ClientOrderId 的可逆/可验证关联，改善跨进程未决提交；不意味着可以存任意长度 ID，不使用截断或未经证明唯一的哈希直接归属，不为此建立平行持久化账本。SessionReqSeq 可能帮助同一会话命令关联，不是跨会话全局订单 ID。U：字段允许字符、编码、长度、回显覆盖、柜台/交易所传递范围、查询保留期限、被拒/已撤/已成交/跨进程/跨日及其他会话行为；必须有现代证据。C5 专题继续核实，并与锁定 Nautilus ClientOrderId/metadata/event 持久化能力对照。

## 下一步与验证

1. 继续 C3 合约、产品、交易所、状态字段；C4 深度快照与时间/数量语义；C5 原生订单状态和关联字段。
2. C2 未证问题建立只读观测计划：GetApiVersion、登录身份与 GetFrontInfo、实际序号回调、查询范围/终止；记录版本、环境、作用域、接收时间，不收集密码或个人敏感数据。
3. OrderMemo 和回放行为先检查本地 SDK wrapper 与离线 fixture；fixture 只能证明本方处理正确，不能证明柜台行为。若确需真实交易/重传实验，单独获得用户授权，制定最小验证方案，不把任何实际发送、撤单、结算或超限测试纳入默认研究。
4. 当前仅静态研究，无实现修改、无真实/模拟柜台连接、无新运行验收。上述潜在优化不是批准的重构任务。完整专题完成后再与 Nautilus 契约联合复审。
