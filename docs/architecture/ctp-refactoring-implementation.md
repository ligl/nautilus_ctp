# CTP Adapter 编码设计规范

2026-12-10，S 阶段整理。当前构建 pin Nautilus `663695d39621a249858e2e05c64b1e2035d5b803`、ctp2rs `f5d1e3244bb1e8831742e0efbe7a707780e39261`。R0 静态终审完成，C 清理回归已通过，S 已通过统一离线回归、性能复核与文档布局检查，R1 开始实施，R2–R5 和生产交易仍受门禁约束。本文件区分现行约束、目标契约与实际支持状态；不能把目标写成已实现能力。

原 §1–12 的历次候选、37 项审查矩阵、完整 D/P/E/V 研究与来源在 [固定历史规范](https://github.com/ligl/nautilus_ctp/blob/46c9e5c4a147585b48922dec8b357eb091de4722/docs/ctp-refactoring-implementation.md) 中可复现（历史状态不变）；本文件不再并列维护已被取代的算法与旧执行设计。Trader 最终 §13 保留原编号与主要证据。当前工程进度见 [C/S checkpoint](../testing/trader-checkpoint.md)。

## 1. 领域与运行时边界

**最高设计约束（2026-12-12）**：以 Nautilus 原生消费契约为唯一设计起点。CTP 提供外部事实、能力与约束，不是要在 Adapter 内实现的完整业务系统。任何新增对象、状态、查询、任务、全局门禁都必须有具体 Nautilus 消费需求或可证的原生协议缺口。现有实现、测试和局部安全门禁不能反向规定标准接口目标。下述历史实施记录仅说明当时做了什么；与此原则冲突的候选不再是后续实现依据。

- [领域原则](ctp-domain-refactoring.md) 和 [开发原则](../development/ctp-adapter-development.md) 为强约束。CTP 是统一 Nautilus Venue 与连接/Provider 边界，真实资金账户是风险和资金边界，Exchange 是真实市场属性，Instrument 是交易对象；Live/Replay/Backtest 共用 Venue=CTP 的 InstrumentId，真实市场保留于合约属性与原生身份。不得拆分或复制同一账户资金，不得忽略未订阅合约的真实风险。
- 使用 Nautilus 公开 Rust 接口：Core 持有标准 Cache、订单、持仓、资金及通用风险/对账生命周期；Adapter 采集并转换外部事实，仅持有协议关联与消费者确实需要而标准模型无法表达的最小属性。不修改 Core/ctp2rs，不建设平行 OMS/Portfolio/通用对账引擎。
- 一个根 Cargo 包；Native SDK family `ctp` / `openctp` 互斥，实际柜台配置独立。共享日历为不可变领域对象；只在真实跨线程使用时由调用方共享。无全局可变单例。原生 worker 不持有 Core 的 Rc/RefCell；宿主通过标准事件/报告交付及只读 CacheView 协作，不直接写 Core 业务缓存，不跨 await 持有宿主借用或同步锁。
- 连接状态、原生订阅确认、数据有效性、账户事实和执行放行是不同事实。LiveNode 连接不能依赖尚未进行的 Core 启动对账，传输重连不能自动表示账户/执行就绪。

## 2. 模块职责与接口

| 模块 | 职责 | 不承担 |
| --- | --- | --- |
| calendar | 本地 TOML 编译、计划交易阶段及交易日查询 | 实时市场状态、账户或成交事实 |
| common / market_data | 共用市场属性、原生字段转换、CtpTick | 隐藏全局状态 |
| ctp_api | ABI、原生 MD/Trader 资源、回调/请求关联、查询流控 | 策略/订单/资金经济状态 |
| config / factories | 显式连接配置、合约和 route、公开工厂 | 自动发现真实账户或授权交易 |
| provider | 公开 InstrumentProvider/Store、原生定义查询与校验 | MD 生命周期、执行授权 |
| data / replay | 每合约唯一源观察、标准数据投影、外部 Bar、生产投影回放 | 还原真实逐笔或独立交易风险引擎 |
| execution | 标准执行客户端、原生账户映射及最小身份；目标命令/报告见 §13 | 自建通用恢复或经济账本 |

Data 配置必须含交易日历，即使仅订阅 Quote/Book；指定实际合约列表并使用统一 CTP venue 路由；实际市场由合约定义确定。重复或有歧义的 wire symbol 拒绝。MD 多前置表示同一逻辑服务的有序候选，Trader 单前置；实际 native SDK 路径和 ABI 校验与生产模式分别配置。认证及凭据不得写入日志或持久化证据。数据与执行独立连接。

## 3. Data / Calendar / Bar 现行契约

规范性专题：[Calendar 文件格式](../design/trading-calendar-format.md)、[Calendar 查询](../design/trading-calendar-module.md)、[Bar 现行契约 §52](../design/ctp-bar-publication-refactoring.md#52-bounded-implementation-review-disposition)。[Data 验收](../testing/data-acceptance.md) 记录运行证据及延期边界，不扩大支持范围。

- Native MD 的 CtpTick 是行情快照，不是逐笔成交。Quote/Book 使用相应有效字段；Snapshot-derived TradeTick 仅代表可信累计量正差按有效 LastPrice 的有损投影，不虚构主动方向、原始逐笔或历史成交。独立字段错误不能自动扩散到所有投影。
- 唯一每合约源计数、单调源序水位、实际合约/日历时间域；首次订阅、回调溢出/断线及失去连续性需要重定基，不能把历史量补发。已知休市与未知覆盖不同。Live、HistoricalTest 和 Replay 复用观察语义；HistoricalTest 不开放原生实时时钟 Bar。源时间与接收/运行时钟独立，不用任意 5s/60s 静默、队列年龄、未来时差作为生产连续性判据。
- Bar 共享同一源观察与业务日计划；每周期独立窗口/覆盖/数量诊断、各订阅有独立准入。不用 Nautilus 原生逐笔聚合替代 CTP 规则，不依赖子周期每根发布成功。Calendar 计划失败替换旧计划结果，不回退旧业务日；不清除无关投影的源计数。未知或未观测覆盖不能被猜测补齐。
- 普通 SHFE 末半秒归下窗、阶段收盘例外归左，是原生样本支持的约定，不宣称交易所逐笔规则。竞价/跨休市及精确端点、可信零差链、不可分配正差依专题契约；无证据的异常量不能进入后窗。稀疏同阶段不因静默失效，不生成虚假零成交 Bar。
- 普通同阶段后窗证据可缩短截止，实际阶段尾窗仍用配置时钟截止。默认 2000/2000ms 不变；400/1000ms 仅研究候选。Live FIFO 截止和 Replay recorded receipt 顺序同语义；发布后不可重开。有限发布时间并不保证交易所完整。
- 当前 Bar 支持 gate 为 SHFE RB/HC/BU 的已允许分钟/小时/日/周 LAST External Bar。RB2701 1m 原生 WH6 对照与其他周期/市场独立证据区分；不从受控样本推导全市场生产可用。
- 旧非日历 fixture 的历史断言仅是历史研究，不定义现行算法；删除它们须把仍有效的数量、覆盖、断线、窗口退休断言迁移到真实计划路径，不能为清理降低安全覆盖。

## 4. Instrument Provider

规范性专题：[Provider 设计与证据](../design/ctp-instrument-provider-design.md)。Core Cache 是标准合约定义的权威；Provider Store 记录加载结果与初始化状态。冷路径仅查询缺失定义，查询期间宿主可能写入同 ID，市场事实一致保留 Core 已有非市场字段，冲突明确失败。标准 DataEvent 交付缺失定义，定义先于依赖它的数据/订单/报告；不直接写 Cache。

精确及批量查询须完整终止、ID 唯一、作用域正确、整批转换、native release 确认后提交 Store；失败/取消不能留下部分定义。全量定义限六所支持的普通期货，显式分类范围，错误/未知/重复/溢出/空结果 fail closed，成功替换 Store 并设 initialized；非空 filters 未支持时明确拒绝。全量不是实时同步，也不等于订阅范围。独立 Provider Session 不订阅不相关 private/public streams。账户合约定义需求由真实完整账户范围决定，不能依赖行情主合约集合。

示例节点从离线查询记录引导合约时，使用记录中的 `ExchangeID`、`ProductID`、`DeliveryYear` 和 `DeliveryMonth` 生成标准 ID，以 `InstrumentID` 保留原生代码。目标定义必须唯一且所属请求成功结束。缺少权威交割年月的旧记录需要可信定义补充后才能用于引导。

## 5. 原生协议与验证

Native owner 维护实际资源、代次隔离、有界回调和真实失效传播；回调复制原生输入并入队，不能阻塞等待 Core、不静默丢失或 panic 穿越 FFI。查询串行并遵守实际流控、timeout、request id、bIsLast、scope；超时不表示 SDK 已取消，旧代回调不得污染新代。资源释放须确认；仅保留有证据的 SDK 兼容等待，不添加业务 sleep。交易命令和查询重试不同。

[当前验证索引](../testing/README.md) 是现行运行入口，[历史归档](../testing/history.md) 是原始证据入口。固定依赖、双 ABI、无 SDK 和真实标准 Core 消费分层验证；EXIT_0 不等于业务/生产验收，DEFERRED 不计通过。记录 commit、输入、环境、判据和日志；不以删除断言、模拟专用 Core 写入或数量通过率替代语义证明。Data/Calendar/Provider 已建立的开发契约保留，新增功能必须有实际缺口与回归依据。

## 6. 当前能力与实施门禁

C 后实际 Execution 仅支持受限只读：原生登录/账户绑定、资金及可选费率观测、原生查询、有限未成交开仓委托报告、最小原生身份耐久；非空持仓/成交历史/保留身份恢复拒绝，重连仅传输恢复。R1 隔离 SDK fixture 经标准 LiveNode 接口执行单笔 submit/cancel 及附有独立已知费用的真实 fixture 成交。公开 Trader 客户端支持有明确柜台身份的单笔查询，未开放报撤单、持仓恢复、自动平仓或真实成交费用投影。历史经济恢复及费用导入已移除。§13 规定 R1–R5 的目标契约。

## 13. Trader 重构最终编码规范（2026-12-10，R0 设计收敛）

**状态：R0 静态终审已完成；C 与 S 均已通过验收，当前进入隔离 R1a，生产交易关闭。** 本节统一收束 [Trader 重新设计研究](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/ctp-trader-redesign.md) §1–21 的已确认原则与候选，取代本文件旧 Trader/Execution/Recovery 编码目标及相冲突的旧 E/Batch 实施顺序。历史代码、实验及验收记录不更改，Data/Calendar/Provider 已有契约和验收范围不改变。领域权威仍为 [领域重构设计](ctp-domain-refactoring.md)。实施锁定 Nautilus `663695d39621a249858e2e05c64b1e2035d5b803`；此前研究与历史实验引用 `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`，仅 §13.12 所列接口已按实际版本重新核实。**不修改 Nautilus Core 或 ctp2rs，不建立平行 OMS/Portfolio/Reconciliation。** 未经过独立运行证据的兼容性、费用、市场规则不得宣称支持。

### 13.1 设计目标与范围

用户确认：一个真实资金账户对应一个标准 Account、一个 CtpExecutionClient，CTP 为 provider，交易所为合约市场属性/规则边界，参考 IB；自动平仓和实时可用量属于最终必需功能；所有恢复、对账优先使用 Nautilus 提供的机制；未知手续费不得擅自裁定。

上游优先是实施约束：任何新增通用机制先给出 Core/官方 Adapter 的真实源码、标准接口尝试及未覆盖反例。已存在机制直接复用，不因局部失败重建整套交易系统。以事件驱动、状态所有权、错误契约及独立可复现证据为主，不以类型/模块数量或代码行数为目标。

目标能力：标准 Order 命令和事件、账户资金和持仓、原生查询及报告、实时原生今昨可平量、自动选择 Offset、必要多订单提交、未知提交与断线/重启恢复。最终覆盖支持的普通期货市场；首个纵向实现仍限 SHFE 普通投机单腿期货 Limit/Day，明确开平仓和撤单，已知经济事实的 fixture/test profile。扩展 SHFE/INE 自动平仓及其他交易所普通 Close 必须逐市场验证。未支持组合、套保、投资单元、多币种及订单类型等不默认开放；账户其他真实敞口不得过滤掉后称完整。

### 13.2 最小架构与所有权

```text
Strategy / UI / Capitus
      | standard Orders / OrderList; CTP close allocation helper + read-only availability
Nautilus RiskEngine / ExecutionEngine / ExecutionManager / Portfolio / Cache
      | standard Commands / Events / Reports, standard event subscriptions
CtpExecutionClient
      | command/event translation, identity, account/position report projection
      | CTP-specific native quantities and minimal unsynchronized facts
TraderSession (native API owner)
      | login, request correlation, callback routing, query pacing, resource lifecycle
ctp2rs / CTP or OpenCTP
```

Core 独占 Order/Position/Account/StrategyId/PositionId 生命周期、资金及策略 PnL 模型、订单状态机、风险检查、通用对账调度及状态恢复；Adapter 不直接更新这些模型或伪造事件。Core Cache 及持久化优先承载其通用状态。Adapter 持有不可从 Core 表达的原生身份、Offset、真实今昨数量、原生回报及暂未收敛事实；不保存第二份策略账本。TraderSession 不依赖 Core/StrategyId/PositionId/Portfolio，只处理原生协议。用 Core 所属线程读取 Cache，异步任务用标准 OrderIdentity/OrderContext 和 owned 原生参数，不跨线程访问 Rc/RefCell。

候选模块按已有工程组织：ctp_api/trader（原生协议）；execution.rs（ExecutionClient 和生命周期）；必要时拆分 commands/events/identity/positions/reconciliation/account，先复用现有正确函数，不要求机械创建每个文件。Offset 分配是纯函数/轻量公共辅助接口，不是 Actor、全局单例或隐藏执行管理器。只新增真实消费者需要的类型。

### 13.3 原生协议层

保留 NativeFront/ABI 检查、资源 lease、回调队列及 overflow/失效唤醒、RequestID、OrderRefAllocator、原生编码与 scope 校验、查询流控和真实 release 防护。两个 ABI 使用现有 feature `ctp`/`openctp`；环境配置不与 ABI 概念混淆。不要因 Trader 重构修改共享 Data 底层的既有 SDK 防护。现有 250ms OpenCTP release quiet period 属专项兼容措施，除非实验证明无须保留，不添加业务等待 sleep。

原生 owner 序列化 SDK 调用并持续消费回调。connect/auth/login/必要结算确认 -> LoginFacts；allocate_order_ref -> 带日/会话作用域编号；insert/cancel -> 原生 dispatch fact（非 Accepted/Canceled）；独立 query_account/orders/trades/positions/details/rates -> typed complete rows 或明确错误；NativeEvent 持续传递 order/trade/insert/action response/error/connection facts。不要让查询在途阻断私有回报交付。回调只拥有数据复制及入队，不能静默丢失或 panic 穿越 FFI。原生编号/请求号以实际原生唯一性作用域分配，允许不同原生作用域的合法数字复用；本地 generation 仅隔离旧代事件，不替代 TradingDay/FrontID/SessionID。回报关联在调用 SDK 前可用，兼容重入。

查询按 SDK 实际约束串行，保留已验证流控/timeout（现有 1100ms、有限明确流控 retry 是保守起点非生产通用定值）。bIsLast+正确 request id+无错误才是单次查询完成，不等于多个查询原子一致。超时后不得假定 SDK 已取消，需隔离迟到结果或退役代次；明确业务错误和传输/关联失效分开，证据不足保守关闭。交易命令不得使用查询自动 retry。私有流 QUICK/RESUME/RESTART、结算确认、跨日与生产柜台连接行为需专项验证，不未经证据切换当前模式。

### 13.4 Account、OMS 与市场属性

一个 provider AccountId（实际 broker/investor/environment scope 明确，issuer=CTP）和一个执行客户端覆盖该账户支持的实际市场；InstrumentId.venue=CTP，真实交易所为合约属性。AccountType Margin、报告型账户为正式标准模式（用户于2026-12-11确认；历史 funds-fees probe 已验证 calculate_account_state=false）。默认 Hedging，尊重 Core strategy OMS override；真实双向敞口与策略逻辑 OMS 不是同一概念。Netting 不能以反向 Open 产生真实双向仓再让 Core 净额抵消；只支持语义匹配的明确操作，不自动反手。多个逻辑 Position 可共享账户原生方向库存，禁止凭柜台方向或今昨桶捏造逻辑 ID/策略归属。

资金使用标准 AccountState，采用用户于2026-12-11正式确认的 Reported MarginAccount 契约：calculate_account_state=false、is_reported=true；Free=CTP Available，Locked=真实资金占用，Total=Free+Locked；账户级 MarginBalance(None) initial=FrozenMargin、maintenance=CurrMargin；必要柜台原始经济事实保留在 info，缺失为未知。普通期货 Locked 的 CurrMargin+FrozenMargin+FrozenCommission+FrozenCash 候选公式须核实实际柜台字段互斥及完整性，不能伪造缺失项。使用精确余额不变量及非负 Locked 校验，保留真实负 Free，不以 clamp 或虚假占用适配 Portfolio Equity。原生 Portfolio Equity 与柜台权益的已知口径差异明确保留；柜台权益从权威报告读取。历史 SimNow 043 的 Balance-PositionProfit 有限样本仅为历史证据，不再作为正式余额映射。柜台负责资金、保证金、手续费及日结；不实现独立账本、账户管理器或 Live 结算引擎，不修改 Nautilus Core。具体样本和运行验收见 §13.20。

统一 CTP Venue 下 Portfolio::equity(CTP, account_id) 覆盖该账户的 CTP 合约；账户级 build_snapshot 同样可用。仍需验证报告余额与原生未实现盈亏的口径，不能以身份统一推定权益计算正确；详见 §13.20。账户查询、资金更新经标准 query_account/AccountState；根据实际回报及时更新，不阻塞每笔交易等待全账户查询。费率按真实 scope/version 查询和解释，不推断手续费权威性。

### 13.5 原生订单身份与标准恢复（2026-12-10 修订）

用户批准取消 Adapter 独立订单身份文件持久化。Nautilus Cache/ExecutionEngine 拥有订单状态与持久化；使用公共 OrderIdentity、OrderContext、CommandFailure，按官方 Binance/OKX 模式从 Cache 订单及柜台证据重建运行时关联。保留 CTP 原生身份作用域与请求关联，不复制订单生命周期。已知 VenueOrderId 优先通过 Core 索引和柜台查询恢复；未取得 VenueOrderId 的提交须验证原生回显/可逆关联或 Core 已有机制，不以价格、数量或时间猜测归属。Cache 异步写入不等于耐久确认，不承诺 exactly-once；未知结果不重发、不伪造终态。采用标准 RetainUnresolved 及报告覆盖语义。

生产路径不得依赖 IntentStore、文件锁、同步磁盘写入或额外存储目录。旧文件不自动删除；已有部署须在升级前单独审查未决记录及迁移。历史离线 fixture 仅暂时保留既有 SDK 故障断言，待标准执行集成测试替代后删除。生产报单保持禁用，直至跨进程关联、真实成交/持仓报告和费用等门禁得到验证。此条款优先于本文及历史 checkpoint 中保留独立身份持久化的旧决定。

### 13.6 标准命令与事件

首期实现 submit_order、cancel_order、query_order、query_account 以及第13.8节报告接口；标准 list/batch/cancel-all 作为后续明确能力，modify/不支持类型明确拒绝。读取 Core Order，验证 instrument/route/account/策略 PositionId、价格数量、TIF、支持的 Offset 和 reduce_only 一致性。首期保留 `ctp.offset=OPEN|CLOSE_TODAY|CLOSE_YESTERDAY` tags；普通 Close 在对应市场规则已验证后支持。命令接管前的确定未发送错误才同步 Err；Core 会将 Err 视为 Denied。接管后通过标准事件反映确定失败或保留未知，不同步 Err 否定可能真实存在的订单。

Submitted 表示本地开始对外提交，非交易所受理；ReqOrderInsert 0 仅 SDK 调用事实。OrderStatus 与 OrderSubmitStatus 联合原生关联证据判断 Accepted/Rejected/Canceled；OnRsp/OnErrRtn 不等于终态，cancel reject 不等于 order reject。真实 Trade 才能生成 Filled；累计 VolumeTraded 仅检测缺失，不能差量合成。TradeId 按真实唯一作用域稳定转换，重复和冲突区分；TradeDate/TradeTime/TradingDay 使用正确时间语义，保留源精度，接收时间不冒充成交时间。

先成交后订单：可唯一关联时使用标准事件路径，必要时真实受理证据补 Accepted；不能唯一关联时按原生订单 selector 局部暂存并查询标准报告，参考 IB held fills，不查全账户。禁止将已知本地未决单错误导入外部。Core 负责部分成交、PendingCancel、迟到成交等状态机。撤单本地拒绝 CancelDenied，明确柜台拒绝 CancelRejected，只有真实终态才 Canceled。终态已存在的迟到回报不得复活；不提前释放有未处理真实成交的数量。

自动分配生成的每笔 Order 对应一笔 CTP 委托、独立 ClientOrderId/VenueOrderId，允许相同 PositionId；不在 Adapter 内隐藏母子拆单。先单笔，后普通 OrderList。列表完全未接管且预检失败可 Err；接管后逐笔标准事件，不原子承诺、不自动撤销已受理单/补单；同一批及并发命令不得超出具体逻辑 Position 或物理桶可平量。ExecutionAlgorithm 仅真正动态执行需求使用。Core RiskEngine/Cache/dispatch tracking 优先保护逻辑约束，不重复其通用风险保留；实证缺口再局部补充。

### 13.7 实时可用量与自动平仓

最终必须支持。CTP query 受流控且 OnRtnTrade 不携带完整新持仓；明确采用**最小原生数量投影**作为实现起点，而非复制策略 Position 或完整原生 OMS。普通投机单腿按账户、合约、方向、交易日区分今昨；先持有四个非负整手数量（今多、昨多、今空、昨空）及必要有效性/交易日。若实证可从 Core gross totals 推导某个分量才减少存储；Core 逻辑仓可能受外部成交、费 gate、历史修复影响，不预设等同。今昨数量不保存均价、PnL、策略 ID，不另持久化历史账本。

初始/重连/跨交易日从权威原生持仓查询；标准 position report 与原生属性复用同一批 rows；同代可信实时 trade 增量更新对应桶，外部真实成交亦计入；实际交易日变化不按本地午夜猜测，需新日事实。SHFE/INE 依据已核实 PositionDate/Position 等字段，禁止把 YdPosition 或 LongFrozen/ShortFrozen 名称直接当当前可平量。其他市场普通 Close 的扣桶及费用规则分别验证。只允许真实原生成交更新物理量，Core synthetic/declined fill 不改写真实库存。重复回报按稳定原生成交键避免重复作用；无可信基准不得发布伪精确实时值。

查询与成交重叠：标准 ExecutionManager 已处理 Core 活动 revision/stale report；原生今昨属性的局部基准覆盖仍不可从报告入队证明。只在已证实快照/增量覆盖关系下初始化或替换相关桶；利用原生 request scope、交易日、同代连续回报与实际样本验证。初期查询活动交错且无法判定覆盖时，仅标记受影响合约/侧 unknown，等待下一次标准查询/必要局部查询，不盲目把快照加所有成交，也不设置固定 sleep 或通用全账户 ObservationCut。完整查询无活动不自动证明未送达远端成交不存在；柜台最终校验始终有效。查询校准复用标准报告调度优先，无独立周期库存对账引擎。具体覆盖判据由 R2/R3 的原生竞态实证决定，未验证不开放相关实时自动平仓。

占用优先由 Cache 的 open/inflight/dispatched、OrderContext、offset tags、明确 native identity 按需推导；去重 ClientOrderId，account_id 尚未存在时按已确认 route/scope 关联，排除未接管/纯本地条件单。原生外部委托即使被 Core 过滤仍占用真实库存；OrderStatusReport 无 offset，需保留最小原生属性。正常同步不保存第二份活动订单集合；仅补充已接管未反映、外部订单、原生成交与 Core 事件错序等必要事实。用同一物理数量基准计算：活动/未知订单占用 Q-F；确证终态占用 C-F（Q 原数量，F 已计入物理基准成交，C 终态确认累计成交）。已知未发/拒绝且无成交占用0。available=position-sum(reservations)，不另维护 frozen/available 两套可变计数；矛盾/负值标 unknown，禁止截断掩盖。若 Cache 合并开销或复杂度经实证不合理，允许薄原生数量上下文，但须说明具体缺口、边界及回收策略，不能变成第二套 OMS。

在单一序列化接管路径检查并登记本次实际占用；逻辑 Position 剩余与原生桶可用量为独立约束。正常成交后占用与物理量等量减少，可用不重复扣减；确认撤销只释放已证实未成交部分；未知发送保留。可利用 Polymarket 的标准 order/position/fill_declined 事件订阅观察 Core 同步，优先标准 Cache，不强制每笔 ACK，不将事件通知当 durable proof；作用域、去重、订阅生命周期和重入需测试。

策略消费者使用标准公开 CustomData（已有 close-availability probe 5 个 LiveNode 人工场景通过），提供账户/合约/方向今昨数量、有效占用、可用量、交易日及有效性/时间，不能把账户桶标成某一策略独占。只读数据在相关变化时发布，非每 tick 全量广播；初始订阅应能获得当前有效视图（需验证标准数据订阅/cache 入口），失效显式通知。不要把账户私有交易数据混入公共行情或跨账户泄露。Core 线程公共纯函数 allocate_close(request, logical_available, native_available, explicit_priority) -> 1–2 个 (Offset, Quantity) 或明确失败；用户策略/UI 生成标准 Order/OrderList，共享 PositionId；Adapter 实际接管时复核。显式 TodayOnly/YesterdayOnly 不替换；TodayFirst/YesterdayFirst 按明确的严格优先级分配（先尽量使用指定桶，再用另一桶），跨桶最多两笔；不为减少委托数量改写优先级。默认优先级由调用者/配置显式提供，未裁定不擅选；不自动撤其他单/反手/锁仓/按费用优化。数据展示和发送授权分开，不能承诺本地快照保证柜台受理。

### 13.8 标准 Reconciliation 与连接恢复

**职责裁定**：Adapter 提供可表达、可信且范围明确的外部报告；Nautilus 发现并处理其领域状态差异。必须区分（1）原生事实自身无效或无法表达，（2）事实有效但 Core 尚有差异，（3）原生命令所需的局部约束未知。第一类按接口契约报错，第二类优先走原生对账，第三类限制相关命令而非拒绝无关报告。不得以全账户业务重建、Core 预先一致、全部历史完整作为所有查询/报告的统一前提。缺失且不能安全表达的证据仍如实失败；不制造空报告、未知费用、身份或成交。

必须实现标准 generate_order_status_report(s)、generate_fill_reports、generate_position_status_reports、generate_mass_status、register_external_order；用 ExecutionReportTask 的 worker-safe collection + core-thread finish，两个阶段均不得 apply execution events。原生 rows 同源转换今昨属性与标准 position reports，不额外独立 recovery scheduler。MassStatus 组合粒度报告；默认 helper try_join 未设置实际历史窗口，CTP 可以小型 override 按 SDK pacing 串行并设置真实 set_report_window。实际覆盖不足不能称完整；失败返回 Err，不以 Ok(None) 规避 startup（仅 warn）。provides_bulk_position_coverage 仅在成功完整查询的缺行确实表 flat 时承诺。真实账户所有风险范围不得静默过滤。标准 report 对外部订单按 register_external_order 关联，缺失原生 offset 由原生事实保留，不虚构归属。

优先 requires_authoritative_fills=true；验收配置 generate_missing_orders=false（禁止缺仓合成路径，不等于禁用全部历史调整）。LiveNode/ExecutionManager 处理启动 mass、运行期 inflight/open/position 检查、activity revisions、fill 查询与应用检查、重试和去重。断线停止新发送，保留未知身份，正常 release 旧代/重连/核对账户交易日，使用标准 reports（参考 Betfair post-reconnect mass emitter）；传输在线、report 入队、Core 已收敛不是一回事，验证标准公开就绪边界，失败限制相关能力。不建 RecoveryBaseline、全账户 ObservationCut/AdmissionCut、PrivateBatch ACK 或 VirtualRecovery。原生断线导致的局部数量未知要反映给消费者；正常成交不是会话失效。

关键兼容性门禁：无真实 venue_position_id 的 CTP gross 双向聚合与锁定 Core startup 逐报告净额比较不兼容（多5空2、多个 Hedging PositionId，即使真实一致亦可能失败；允许合成时还可能产生错误新增仓）。旧 52 例真实 LiveNode 人工实验的 24 个无稳定身份分支被阻止，稳定身份18例保留真实历史正确、4例仅暴露恢复、6例阻止；不能推广为任意多策略场景通过。标准真实 report 保留方向、数量与真实可比价格，不伪造账户方向 ID 为策略 ID，不强制 Netting/过滤报告/调整 tolerance/伪造历史绕过。运行期同时 Long/Short 报告触发 gross compare；完整查询明确缺侧为0时验证 zero-quantity directional reports（OKX flat 补报为参考），不把它当 startup 修复。测试明确空仓但 Cache 非空。若标准接口仍无法承载某一场景，在支持矩阵声明不支持，保持相应启动/命令门禁，提出上游缺口而非修改 Core 或另建策略恢复。仅依靠报告成功、净量一致或暴露恢复不足以认定正确恢复。完整丢失策略历史无法从聚合账户快照恢复原始策略归属和 PnL，此信息边界接受为限制，不设计虚构重建。

### 13.9 手续费契约（2026-12-10 用户批准）

实时原生 Trade 是权威量价事实，但不提供逐笔实际手续费。计算费用、柜台累计费用、结算实收是不同作用域与时点的事实，不要求未经证明逐笔相等。参考项目：WonderTrader HFT 的真实成交路径 [TraderAdapter](https://github.com/wondertrader/wondertrader/blob/08b230dd05facf6d650d949bfe51054115a2ecb1/src/WtCore/TraderAdapter.cpp#L2227-L2244) → [HftStraBaseCtx](https://github.com/wondertrader/wondertrader/blob/08b230dd05facf6d650d949bfe51054115a2ecb1/src/WtCore/HftStraBaseCtx.cpp#L531-L548) → [本地费用](https://github.com/wondertrader/wondertrader/blob/08b230dd05facf6d650d949bfe51054115a2ecb1/src/WtCore/HftStraBaseCtx.cpp#L780-L899) → [日终资金日志](https://github.com/wondertrader/wondertrader/blob/08b230dd05facf6d650d949bfe51054115a2ecb1/src/WtCore/HftStraBaseCtx.cpp#L941-L962)，与柜台资金报告独立。vn.py 标准实盘 TradeData 无 fee；TqSdk 实盘中继及 PeopleQuant 后台计算细节未充分公开验证，不能推断普遍日终不修正。历史 [柜台实收证据](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/ctp-fee-sources.md) 证明累计、逐笔取分和结算存在差异；外部 [模拟器实验](https://github.com/dream-until-dawn/futures-position-simulator-go/blob/main/docs/design.md) 提示通用 Close 的收费档与物理扣桶可不同，不直接推广为正式规则。

- 复用 rates.rs 的 RateTerms::estimate：C=Q*(P*M*Rm+Rv)，开/平/平今六项均保留，按额与按手相加；缺失非零，明确零有效。不擅加固定项、返佣、报撤单费用或取分规则。成交价、真实成交手数、合约乘数、已证实计费档；Decimal checked arithmetic + Money::from_decimal_exact(CNY)，超过可表达精度明确失败，不虚构费用。六个市场共用投机单腿期货估算。显式 Open、CloseToday、CloseYesterday 分别使用开仓、平今、平仓档。普通 Close 不推断今昨分配。原生成交回报与命令 offset 冲突须处理为冲突，不用策略开仓日猜收费档。
- 费率是账户绑定且有观察时间的合约参考事实，不写入公共 Instrument；验证 broker/investor scope、instrument/exchange、investment unit、日及会话覆盖。精确期货定义及唯一费率行已绑定时，手续费回报的 BizType 仅在查询层检查冲突。空值保留为 None，明确 Future 可用，其他非空编码拒绝。原始估算与结算候选共用该规则。查询成功不证明任意过去或未来有效；只在已批准适用范围内使用，失效或矛盾重新核验，不能默默使用上一日或其他账户费率。复用已有 SDK worker 和最小 scope 缓存，不每笔成交同步 query、不新增 FeeEngine/Actor/ledger。已有 AccountState.info 的费率观测不是自动有效性授权。
- 已知费率和档位的实时 fill 以 Some(Money) 发布；明确为估算，利用 OrderFilled.info 保存最小来源/费率观察标识与原生 offset/trading day 等可追溯事实，固定格式待实际编码和持久化测试，不含凭据。已知零 Some(0)，未知 None。真实量价事实即使费用未知也必须在身份及 Core 事件语义可证时进入标准路径，不因 fee gate 丢弃或无限等待；保留原因，限制新开仓及依赖费用完整性的能力。撤单不依赖费用，必要风险降低仅在身份、真实物理数量、命令能力等约束满足时允许，不把它当无条件开放平仓。Core 的数字 PnL 不自动表达费用完整性。
- 报告型账户 calculate_account_state=false：资金来自 TradingAccount/AccountState，费用进入 Position/Portfolio；不能重复扣减柜台 Balance，不能拿不同范围的策略估算总和冒充柜台 Commission。结算单按真实成交身份匹配仅作核验，差异有明确范围、时点及来源；不自动重发 fill、虚构 void、直接写 Position 或分摊账户累计差额。日终解析和完整核验属后续范围。
- 已发布成交费用随 Core 持久化；同一真实成交重放保持原金额/身份，不用新费率重算旧事件。未入 Core 的历史成交只用有证据的结算费用或历史适用费率。FillReport.commission 为 Money 无通用 info，不能表达未知费用或自动标记估算来源；需验证标准恢复入口与持久化来源可追溯性，证据不足返回 Err，不以零、虚假成交或空报告充数。未能修正历史费用是明确限制；标准 IB 超时费用路径与 Betfair 零费用路径不是 CTP 零费授权。

**公开客户端与对账费用（2026-12-12）**

- 公开私有回报、GenerateFillReports 及 MassStatus 共享该连接启动时按 rate_instruments 查询并绑定的费率。新成交仅在登录交易日一致、成交秒起点严格晚于该合约观察且不晚于接收时估算。精确到 Money 可表示范围。SHFE、INE、DCE、CZCE、CFFEX、GFEX 共用档位选择逻辑。RateFacts 在当前账户内按完整 InstrumentId 查找合约并核对交易日和乘数。CommissionRate 根据原生开平标志选档，计算不按交易所分支。普通 Close 要求平仓与平今两档参数完整、非负，在实际成交价下产生相同的未舍入每手金额。仅舍入到分后相同不足以确定费用。隔离结算实验仍要求普通 Close 两档参数相同。时序检查防止倒用费率，无法证明实际生效时间。重连替换本代观测。
- 私有回报先核验原生委托条款。普通及显式平仓的 OrderStatusReport 标记 reduce_only。由锁定 Core 的 [Hedging 持仓选择](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/engine/mod.rs#L4051-L4121) 处理，已验证同策略、同账户、同合约的唯一反向持仓。不得把本地 PositionId 写为 venue_position_id。先到的成交保留首次计算金额，重复事件去重。
- [定期持仓对账](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L2998-L3088) 使用带双边时间窗的 GenerateFillReports。支持从本次账户绑定至查询观测之间的闭区间，按成交时间先筛选。窗口不能覆盖时返回 Err。无时间窗仍限登录交易日。独立查询要求已确认委托，MassStatus 可在完整原生条款及逐笔成交覆盖下接收新外部开仓。对账的持仓差额检查只计尚未入账的真实成交，不发合成成交，不写 Cache。缺少平仓归属的外部历史不推断。
- [Core 从 FillReport 生成 OrderFilled](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/reconciliation/orders.rs#L925-L944) 时不填 info。回放核对账户、交易日编码、委托与成交身份、方向、开平、价量及时间；仅 reconciliation 事件允许缺少 info，已有字段必须相符。已入账手续费优先，未知值不得重算。来源可用成交标识、日志 rate_received_at_ns 与启动 AccountState.info.ctp_rates 关联，FillReport 无法携带该关联。Redis 恢复原金额不等于恢复逐笔费率来源。
- requires_authoritative_fills 保持 true。推断成交钩子 calculate_commission 缺少原生开平及交易日，显式返回 Err，禁止通用费率回退。未入账的断线缺口仍受 §13.28 约束。

锁定上游依据：[Money](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/types/money.rs#L575-L613)、[OrderFilled](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/events/order/filled.rs)、[FillReport](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/reports/fill.rs)、[Position](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/position.rs#L1275-L1309)、[reported account](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/portfolio/src/portfolio.rs#L3800-L3827)、[commission-only correction restriction](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/engine/mod.rs#L4749-L4757)。费用政策已批准，运行验证和生产授权未通过。旧条款的“费用未裁定/不得估算”均由本节替代；旧已知费用 oracle 保留为独立验证基准，不能把 oracle 当作生产来源。

### 13.10 实施顺序与可执行验收

每一阶段均在锁定依赖、双 ABI 原生 fixture、真实 Core 公共接口下开发，保留旧证据；不直接写 Core 业务 Cache，不以 fixture-only 专用命令代替生产入口。不把静态推演、测试进程 EXIT_0、报告入队当业务通过。对原有 37 项关闭矩阵保留历史，新增证据按适用范围对应；不重新宣称已关闭。

| 阶段 | 交付 | 独立退出判据 |
| --- | --- | --- |
| R1a | 原生 session/命令/事件最小路径，标准 ExecutionClient、§13.9 计算费用 | 双 ABI 编译、真实 LiveNode public submit/cancel、真实已知费 oracle 与六项费率计算开/平、未知费真实成交；未发/立即拒绝/未知/重入/先成交/重复/部分成交撤余/迟到拒绝；不复制 Core 状态机；旧 Data/Calendar 回归 |
| R1b | 账户标准映射与最小原生身份恢复 | Core Account/Portfolio/Risk 消费，统一 CTP venue 下跨实际市场交易；已确认原生身份与 Core Order 恢复、未确认提交各 crash window；未证实恢复必须明确阻断而非新建独立持久化，资金口径未证实不得放开 |
| R2 | 实时可用量与自动平仓辅助 | 原生持仓/成交/订单同基准守恒，外部 open/close、错序与终态缺成交、未知发送、快照交错、跨日、重复、未发布费用；公共策略收到可用/失效视图，显式/自动平今平昨，两个策略与同一 Position 并发不越界；独立订单/OrderList 部分拒绝不否定已发单 |
| R3 | 统一标准查询/报告及 Core 对账（同日、跨日仅事实覆盖不同） | 真实 LiveNode 启动及运行期，不用自定义恢复；单侧多策略、双向多 Hedging ID、空仓/失败/缺侧、缺真实成交、retained cache/冷缓存、外部/无归属成交、有限历史、费用已知；匹配 gross 与策略归属/历史盈亏；不能通过则明确支持范围并阻断 |
| R4 | Nautilus 生命周期下的原生连接、断线及重连 | 双进程强杀、旧连接 release、断线中成交、private stream 覆盖、重新登录/结算/跨日、unknown submit 零盲重发；标准查询收敛及实时库存失效恢复；逐市场规则与真实账户 scope |
| R5 | 最终验收与清理 | 已授权仿真柜台的真实标准命令消费、已批准费用策略、资金/保证金完整性、故障注入、长时压力、资源/内存/延迟、跨市场回归及独立工程审查；有证据才移除旧依赖并开放明确生产 profile |

R1 与 R3 的最小报告能力可交叉实施，以真实 Core 路径测试；上述顺序是交付门禁，不要求先完成全部 session 细节再跑最小闭环。首个实施切片：在旧基线保持未授权生产发送保护，复用 native wire encoding/session/identity 正确部分，接通标准 SubmitOrder、CancelOrder 与真实已知 fee fixture 的事件交付；以真实 LiveNode 断言 Order/Position、重复/撤单/未知行为。不要从重写 IntentStore/VirtualRecovery 开始。每个切片提交前运行相应 tests、记录独立断言和可复现命令。用户本地 Rust/SDK 环境执行真实验证，未返回结果不标通过。最终设计不要求先编写所有模块或永久冻结内部结构；必要调整必须沿上游优先原则，不增加未经证明的通用机制。

### 13.11 设计收敛裁定及剩余门禁

已确定：架构所有权、provider/venue、标准命令事件及报告、原生层边界、最小身份、原生数量投影、实时可用量公共消费、自动平仓标准独立 Order/OrderList、标准 Reconciliation、费用契约已批准（§13.9）、分阶段测试与失败语义。R0 架构设计和静态终审已完成（§13.13）；C 与 S 均已通过验收，R1 开始实施，后续阶段须满足各自退出判据。不可证明的事项不当成待继续无限架构研究，直接作为下阶段运行验证/能力门禁：

- Core 双向聚合且多个逻辑 Hedging ID 的启动与持续对账；标准零方向报告及有限历史/冷恢复。
- 原生持仓 query 与私有 trade 的精确覆盖、跨日、市场规则，实时自动平仓可用量。
- Core 原订单/PositionId 与最小原生身份的崩溃耐久；标准 event-store 公开能力是否能替换身份同步记录。
- 正式柜台账户/保证金/私有流/结算范围，双 ABI 标准执行能力。
- 手续费实施与运行验证（§13.9），以及默认平仓优先级（不设默认，明确参数可先验证）。实际授权仿真交易与生产 gate 仍未开放。

旧架构保留证据而非保留普遍机制：以新标准路径替代旧 IntentStore（只保留不可重建身份）、InventoryJournal（只保留必要物理数量和占用约束）、VirtualPositions/VirtualRecovery、RecoveryBaseline、ObservationCut/AdmissionCut、PrivateBatch/ApplicationProof、SettledHistory 的通用经济历史职责；不得直接删除仍承担有效故障保护的代码，必须有对应替代验收。旧生产只读门禁在重构中持续有效。

主要源码与证据：[完整 Trader 研究 §1–21](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/ctp-trader-redesign.md)、[双向恢复](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/position-recovery.md)、[可平量策略消费](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/close-availability.md)、[真实未知提交](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-native-unknown-submit.md)、[双进程接管](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-native-cold-takeover.md)、[查询竞态](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-query-race.md)、[资金费用](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/funds-fees.md)、[SimNow 有仓资金](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/simnow-position-funds.md)、[费用来源](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/ctp-fee-sources.md)、[既有执行验收](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/design/ctp-execution-acceptance.md)。补充上游锁定证据：[Redis insert](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/infrastructure/src/redis/cache.rs#L515-L523)、[Redis add](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/infrastructure/src/redis/cache.rs#L1828-L1831)、[Postgres add](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/infrastructure/src/sql/cache.rs#L1180-L1185)、[event-store capture](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/event_store/src/capture/adapter.rs#L225-L266)、[durable watermark/anchor](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/event_store/src/writer/mod.rs#L270-L329)、[Portfolio equity & account snapshot](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/portfolio/src/portfolio.rs#L851-L952)。本次为静态源码、既有运行证据和规范收敛；未运行新编译/柜台试验、未修改生产代码，不声称所有门禁解决。


### 13.12 R0 编码前终审（2026-12-10）

**审查裁定：架构原则通过；R1 暂缓。** 原 §13 的旧版本研究依据不等于当前构建版本；先完成一次有限的基线复核和 R1 契约收敛，不重开全套架构研究。审查仓库基线 main@39216dd373c08cda62122d3149ba58778f4661a7。根 Cargo.toml 与 semantic-probe/Cargo.toml 实际锁定 Nautilus `663695d39621a249858e2e05c64b1e2035d5b803`（2026-12-08 升级提交 507f81a），不是此前研究版本 `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`。上游 compare 为 ahead 472、behind 0。历史实验保留各自版本；禁止只替换链接 SHA 就宣称全部已复核。当前实际 ABI feature 与 ctp2rs revision f5d1e3244bb1e8831742e0efbe7a707780e39261 保持不变。

#### 终审发现与裁定

| ID | 等级 | 问题 | 修订/门禁 |
| --- | --- | --- | --- |
| TA-01 | P0 | 设计源码基线错误 | 当前 pin 为唯一实施依据。已重新核实本文列出的关键接口；其他引用仍是历史依据。R1 前有限复核当前 Order/Position event、emitter、标准启动/恢复、IB/OKX 对应入口和实际 fixture 版本，建立当前版最小测试清单；不升级依赖、不修改 Core |
| TA-02 | P0 | 启动与生产能力门禁未区分清晰 | R1a 只能用隔离 fixture 的明确已知费、标准 AccountState、完整空仓或受控真实种子报告和真实 LiveNode startup/command/event 路径；不能关闭 reconciliation 或虚构 mass status 使测试通过。真实 SDK 发送继续被原有门禁阻止。没有合法资金/库存/费用和恢复能力不得开放 |
| TA-03 | P1 | 已确认未知提交被旧版本通用逻辑重新设计 | 当前 retain_unresolved_submissions=true 已由 LiveNode/manager 自动登记；保留现有 true，非候选。当前 Core validate_submission 阻止已 dispatch/非 INITIALIZED 或 RELEASED 的重复提交，Adapter 只保证原生身份耐久、无盲重发和实际 SDK 发送结果；不再建设通用提交注册表 |
| TA-04 | P1 | 标准报告查询契约过于粗略 | 按当前 adapter guide：open_only 含 open/inflight，时间窗只过滤闭合单；活跃订单完整覆盖强制；查无订单 Ok(None) 与失败 Err 区分，历史不全与缺失权威费用不同（后者 required fill request Err，不以 incomplete 掩盖）。未实现的默认 empty/Ok(None) 不能当成功；根据实际能力声明 supports_order_status_query / provides_bulk_position_coverage |
| TA-05 | P1 | 逻辑持仓与物理今昨库存混淆风险 | 自动分配在上层、一个 Order 一笔原生委托。原生实时量是基于已观察事实的可用候选而非远端瞬时权威；不得在快照覆盖未确定时开放自动平仓。物理数量正确不证明策略 PnL、跨日结算或具体 lot 归属正确 |
| TA-06 | P1 | 原生身份存储可能过早固定 | 当前 Cache::add 仍异步且普通持久化错误只记录日志；仍需必要耐久关联。当前 flush_db/CacheDatabaseAdapter::flush 是删除持久数据，绝不能用作 fsync/barrier。先验证真实标准耐久接口，否则保留现有最小身份写入；Core Order/PositionId 耐久另验 |
| TA-07 | P1 | 双向聚合对账缺口仍存在 | 当前 manager 的无 ID/Hedging startup 分支仍按逐报告净量比较；gross side compare 仍要求 Long/Short 两侧。不得强制 Netting、伪造 ID、过滤报告绕过。显式零方向只在真实覆盖证明且标准实验通过后采用；必须验证空仓但 retained cache 非空。R3 实际能力门禁，不用 Adapter 恢复引擎规避 |
| TA-08 | P1 | 撤单 Err 与未支持命令默认返回语义 | 当前 Engine handle_cancel_order 对 Err 仅 log，并非自动生成 CancelDenied；必须走正确标准事件及 causation_id，保留未知状态。未支持 list/modify/batch 等入口明确拒绝且验证 Core 消费，不依赖 trait 默认 log/Ok |
| TA-09 | P1 | 期货合约到期语义尚未纳入 | 当前 ExecutionClient::settles_contract_expirations 钩子（默认 false）关系 Core InstrumentClose settlement。需验证 CTP 实际交割/到期柜台行为与标准 hook，禁止既由交易所结算又由 Core 合成一次；未验证到期交割不开放该能力，不新建到期引擎 |
| TA-10 | P2 | R1/R2/R3 顺序可能导致 fixture-only 或提前冻结库存模型 | 按纵向最小切片：先标准 LiveNode 配置与最小报告/账户入口、已知费显式 Order；再正常执行/取消/身份；R2 原生数量与公共消费者，R3 扩展标准查询和恢复。R1 不依赖 R2 全量库存投影，仍检查明确逻辑目标；R1 的 fixture 不作真实柜台授权。只有实际反例才新增数据结构 |
| TA-11 | P2 | 标准公共 CustomData 是已验证候选但不应成为额外消息系统 | 复用现有 probe/标准订阅，定义私有账户作用域、初始快照、失效和更新顺序；不承诺所有策略可见账户数据、不跨账户广播、不另建发布调度器 |
| TA-12 | P2 | 旧规范历史条款与现行条款冲突 | §13 与本节仅覆盖 Trader；旧 E/Batch 与旧通用证明不作为现行实施目标，历史验收保留。领域原则不变，Data/Calendar/Provider 不变 |

#### 当前源码复核的具体结果

- [ExecutionClient hooks](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/clients/execution.rs#L107-L197)：retain_unresolved_submissions、requires_authoritative_fills、handles_order_venue、supports_order_status_query、provides_bulk_position_coverage、settles_contract_expirations 均存在。authoritative fills 不阻止 position-only synthetic。retain 由 [manager](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L2199-L2238) 自动登记。
- [Engine submission eligibility](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/engine/mod.rs#L2346-L2405)、[submit](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/engine/mod.rs#L2556-L2656)、[list](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/engine/mod.rs#L2658-L2810)、[cancel](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/engine/mod.rs#L2895-L2912)：同步 submit Err -> Denied、成功后 dispatch 标记；list Err 会否决列表；cancel Err 仅日志。Core 现有重复保护不能代替跨进程身份耐久。
- [Startup](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/mod.rs#L927-L1075)：Ok(None) 只警告，Err 中止；callbacks drain/检查新增保护；unresolved positions 阻断启动。 [Startup gross gap](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L1689-L1810) 与 [runtime comparison](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L4006-L4050) 已核实；[runtime activity and coverage](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L3336-L3479) 仍存在；[no-ID repair](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L4386-L4412) 已引入 source_client/OMS 解析，但净量比较缺口未消失（L4567 起）。
- [官方 Adapter 报告契约](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L1244-L1299)、[费用与 bounded history](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L1326-L1438) 作为当前标准接口优先依据。该文档的费用失败处理不授权 CTP 新费用计算政策。
- [OrderContext](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/context.rs#L23-L92)、[ExecutionReportTask](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/clients/execution.rs#L60-L98) 仍存在，后者禁止 collection/finish 应用 execution events；[Portfolio::build_snapshot](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/portfolio/src/portfolio.rs#L968-L1005) 仍按账户汇总。
- [Cache add/flush](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/cache/mod.rs#L2805-L2853)、[普通 persistence error](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/cache/mod.rs#L8993-L9006)、[Redis insert](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/infrastructure/src/redis/cache.rs#L565-L579)、[SQL write_general](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/infrastructure/src/sql/cache.rs#L512-L516)、[flush 删除契约](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/cache/database.rs#L155-L166)。

终审另行明确：原生 RequestID/OrderRef 的唯一性以原生事实所需作用域为准，不能将本地 generation 代替柜台原始交易日/前置/会话，也不能要求不同 generation 永不重复数字；必须隔离旧代事件且不混淆 identity。交易日历/时段是计划规则，不代表柜台已结算或当下所有命令可接受；不新增交易时钟或 blanket cancel prohibition。保证金/结算/PnL、默认平仓优先级和手续费的未决门禁保持不变。

**R0 终审退出条件：** 当前 pin 的 R1 关键 source/event/emitter/official adapter 接口逐项复核、真实标准 fixture/test 清单（明确启动与账户输入、拒绝/未知/真实成交/取消、双 ABI/no production send）、文档基线一致，之后再进入 R1。R2–R5 的实际兼容性和生产门禁不提前宣布通过。此次仅静态审查与文档修订；未完整审计 472 个上游提交、未执行编译或新柜台测试、未修改生产代码。


### 13.13 最新 develop 复审及 R0 退出裁定（2026-12-10）

复审依据：GitHub develop HEAD `9e0595419fdf9287423d304f73a85bdd5369bb3a`，commit committer 时间 2026-12-09 10:02:08 UTC。实际工程 pin 仍为 `663695d39621a249858e2e05c64b1e2035d5b803`；[compare](https://github.com/nautechsystems/nautilus_trader/compare/663695d39621a249858e2e05c64b1e2035d5b803...9e0595419fdf9287423d304f73a85bdd5369bb3a) ahead 19 / behind 0。**最新源码审查基线不等于构建基线，不修改 Cargo.toml、Cargo.lock 或依赖。** 若后续用户要求升级，应先同步根工程及 semantic-probe 的统一 pin 与 lockfile 并运行兼容回归，不顺带升级 ctp2rs 或改动 Data。

#### 最新变化与裁定

- 88034776b：LiveExecutionClient::collect_report_or_inline 统一四种粒度报告的 worker 选择及 inline admission，reserve_report_task 防止同 client 重叠采集；worker 结束才取得 CollectedReport 的 finish。Core 同时封装 missing_order_query_clients 对覆盖/失败的判断，project_order_fills 先按 ts_event 排序并对 working Order 应用、去重，再交付标准事件。保留标准 ExecutionReportTask；无需 Adapter 复制通用 report worker、采集 admission、缺单调度或成交回放排序。CTP 原生查询串行、RequestID、pacing 和真实数据覆盖仍属 SDK 适配，不能与 Core report admission 混为一谈。默认 generate_mass_status 仍 try_join 且未 set_report_window，CTP 可薄组合粒度查询。
- 34c0259f3：新增 test_emitted_command_failure_resolves_only_matching_inflight_commands 验证 modify/cancel denied/rejected 精确按 causation_id 解析，新增 mapped hedge leg 归属测试及单边时间窗测试。CTP 直接使用 ExecutionEventEmitter::emit_order_cancel_denied/rejected 并传对应 command_id；不自建 Core 撤单命令状态机。保留必要 RequestID/ActionRef/原生目标对应关系。
- 50cd35e85：LiveNode config 校验 timeout_reconciliation deadline 溢出；37bf8838f：构造、启动及 dispatch/shutdown 重构。复用标准 node 生命周期与 timeout，不另设通用恢复时钟；SDK 自身超时/退役属于原生通信。
- aa327f4bb、f89d1fb9e 分别处理 Architect AX replacement ID 与 Lighter nonce supersession，属于各市场身份/协议差异，不能直接移植 CTP。
- 对当前 pin 与最新 HEAD 文件实际比较：ExecutionEngine、ExecutionEventEmitter、Portfolio、IB execution/core.rs 与 updates.rs、OKX execution.rs、Polymarket lifecycle.rs blob 相同；ExecutionClient trait、Order 状态实现、Cache mod.rs、live node/reconciliation.rs 文本去空白后相同。仅将此视为相关文件比较，不宣称全部上游代码无语义变化。已重新读取最新 Order transition 与 filled（Submitted/PendingCancel/Canceled 允许真实迟到成交）、emitter cancel、IB submit、OKX submit、LiveExecutionClient report collection、startup 与 gross 比较源码；原 §13/13.12 架构裁定继续成立。
- 最新 startup unresolved 仍对无 venue_position_id 的非全 Netting 仓位按单条报告比较 signed sum；runtime gross compare 仍要求同时 Long/Short。双向聚合缺口未消失；不能以最新 commit 自动宣称支持。保留 R3 的标准接口反例及明确失败边界。
- Cache add / flush_db 语义、账户级 PortfolioSnapshot、retain_unresolved_submissions、requires_authoritative_fills、settles_contract_expirations、OrderContext 及标准报告接口仍沿用 §13.12。无证据支持新增通用 OMS/recovery/ACK。费用未裁定，真实发送仍关闭。TA-01 的版本混淆已修正；TA-02 的实施条件明确如下，不再要求 R0 预先完成 R1 运行测试。

#### R1a 最小纵向实施及独立验收清单（适用于当前 pin；如升级先回归）

| 检验 | 通过条件 |
| --- | --- |
| 固定依赖 | 根工程/semantic-probe 同一 Nautilus rev；cargo --locked，分别 ctp 与 openctp；不混合 SDK feature |
| 受控启动 | 标准 LiveNode + 正常配置 reconciliation=true、generate_missing_orders=false，受控原生 fixture 的 AccountState 和完整真实 scope 报告，空账户可为空报告但必须来自成功 fixture 查询；种子非空账户用真实标准事件/持久化输入和相应报告；无直接改 Core 业务 Cache、无伪造空 mass；错误及覆盖未知明确失败 |
| 发送边界 | fixture transport/受控原生 SDK fixture 与真实生产前置隔离，验证生产门禁仍关闭；先登记必要原生关联；一条 standard SubmitOrder 对应一条 native insert；重复 command 无第二次 insert |
| 开仓/明确平仓 | SHFE 投机单腿 limit Day、明确 offset，真实已知费的 fixture trades；检查 Core Order、PositionId、数量、成交次数、费用及标准账户消费者；不要求先完成 R2 自动平仓算法 |
| 异步回报 | 确定未发/已发拒绝/未知三类，标准 Denied/Rejected/保留未决；先成交后委托、重复、累计超前、部分成交及迟到 trade；无虚构 fill；真实事实不被终态旧回报覆盖 |
| 撤单 | standard CancelOrder 经原生 action，确定本地拒绝与柜台拒绝使用对应 emitter 并保留 causation_id；成功 action 响应不等同 Canceled；部分成交后撤余/逆序、未知、迟到 error；不重复释放 |
| 查询 | 标准 query_order 与 generate_order_status_report 区分，order absence 与 error 不同；open/inflight filter、完整活跃覆盖、真实 bounded window、必需成交费用失败 Err；不使用未实现 trait 默认返回充数 |
| 回归与证据 | 现有 Data/Calendar/Provider baseline 不变；用户本地双 ABI 编译/测试，保留 native capture 与 Core 断言及命令结果；无实际运行不得标记通过 |

**最终复审结论：R0 静态架构和实施契约审查完成；R1a 具体实施以 C/S 门禁退出为前提。** 不需要再次扩展文档设计；R1–R5 的运行门禁不因此关闭。当前构建依赖保持实际 pin；最新 HEAD 的研究用于确认设计方向而非自动批准升级。若发现真实反例，依上游优先原则最小调整。未执行新 Rust/SDK/真实柜台测试、未完整审计所有最新上游改动、未修改生产代码或用户未裁定政策。

最新源码：[report collection](https://github.com/nautechsystems/nautilus_trader/blob/9e0595419fdf9287423d304f73a85bdd5369bb3a/crates/live/src/execution/client.rs#L103-L211)、[missing-order coverage](https://github.com/nautechsystems/nautilus_trader/blob/9e0595419fdf9287423d304f73a85bdd5369bb3a/crates/live/src/execution/manager.rs#L2676-L2740)、[fill projection](https://github.com/nautechsystems/nautilus_trader/blob/9e0595419fdf9287423d304f73a85bdd5369bb3a/crates/live/src/execution/manager.rs#L4969-L5000)、[startup gross gap](https://github.com/nautechsystems/nautilus_trader/blob/9e0595419fdf9287423d304f73a85bdd5369bb3a/crates/live/src/execution/manager.rs#L1689-L1810)、[runtime gross](https://github.com/nautechsystems/nautilus_trader/blob/9e0595419fdf9287423d304f73a85bdd5369bb3a/crates/live/src/execution/manager.rs#L4025-L4069)、[startup](https://github.com/nautechsystems/nautilus_trader/blob/9e0595419fdf9287423d304f73a85bdd5369bb3a/crates/live/src/node/mod.rs#L933-L1084)、[Order transitions](https://github.com/nautechsystems/nautilus_trader/blob/9e0595419fdf9287423d304f73a85bdd5369bb3a/crates/model/src/orders/mod.rs#L242-L307)、[cancel emitter](https://github.com/nautechsystems/nautilus_trader/blob/9e0595419fdf9287423d304f73a85bdd5369bb3a/crates/live/src/execution/emitter.rs#L267-L305)、[IB submit](https://github.com/nautechsystems/nautilus_trader/blob/9e0595419fdf9287423d304f73a85bdd5369bb3a/crates/adapters/interactive_brokers/src/execution/core.rs#L1115-L1168)、[OKX submit](https://github.com/nautechsystems/nautilus_trader/blob/9e0595419fdf9287423d304f73a85bdd5369bb3a/crates/adapters/okx/src/execution.rs#L2420-L2474)。


### 13.14 当前实现整体复审与实施顺序校正

审查基线 main@102a13ec0a2dbd9db65dcc3ba70f60fb91b172bd；实际 Nautilus pin 663695d39621a249858e2e05c64b1e2035d5b803。以 §13.5 的用户修订和 §13.10 的 R1–R5 交付门禁为准，不另立 P 系列验收体系。P0a/P2a/P3a 仅是内部提交切片，不代表 R1/R3 退出。已确认生产独立 IntentStore 取消，旧 test-only fixture 暂留至替代验收；§13.10–13.13 中要求独立耐久记录的历史表述以 §13.5 为准。

| 发现 | 裁定 |
| --- | --- |
| R1a 首个标准 LiveNode submit/cancel/known-fee fixture 闭环尚未实现，先做了部分 R3 查询 | 暂停独立 Reports 扩展，优先完成 R1a 纵向闭环；仅实施其所需最小标准报告 |
| 已确认订单 Core 双向索引和 OrderContext | 保留，不能当作未确认订单恢复或经济恢复完成 |
| targeted status method 只支持已知 venue ID，返回 Err 表达不可证明的缺失；capability false | 保留受限能力，不能开启自动 missing-order resolution；必须通过 Core 真实消费及原生 scoped query 证据再扩展 |
| order_query.rs 是未注册旧并行实现，引用已删除 fixture_execution_active 且重复现有查询 | 从活跃树删除，Git 历史保留 |
| TraderHealth::is_current 要求 command/private revision 恒为零 | 仅适合旧只读门禁，不是最终账户 freshness 或 session validity。R1 必须建立标准回报消费者并验证正常命令/成交后继续运行，不能仅绕过该门禁 |
| generate_mass_status 仍只支持无成交无持仓的工作单，bulk/fill/position、register_external_order、QueryOrder 尚缺 | 不称标准 reconciliation 完成；保持未支持能力显式失败；最终采用 ExecutionReportTask 的 worker-safe collection + core finish，复用现有 SDK worker，不创建通用调度器 |
| order_report 对终态/成交时间、跨日撤单和市场范围仍有限 | 不扩大未证实时间语义；真实成交、取消及历史窗口需对应原生证据 |
| 旧 core-persistence runner 引用已删除路径且参数不受当前 runner 支持 | 明确 DEFERRED_STANDARD_IDENTITY_RECOVERY，不把旧独立存储证据当新标准证明 |

后续执行：R1a 先用离线本地 SDK fixture 和真实 LiveNode 标准入口验证空账户启动、显式单笔开/平、回报/撤单及已知 fee oracle；复用共享 OrderContext/CommandFailure、标准 emitter 与 Core lifecycle。仅保留必要原生关联及稳定 ID；不引入独立存储、不写 Core 业务 Cache、不新增用户可见 fixture-only 交易接口。继续验证未发/拒绝/未知/重复/错序/迟到成交；不提前开放正式或模拟柜台。之后 R1b 验证账户消费和无独立文件的崩溃关联（失败则限制该能力），R2 真实今昨数量和可平量，R3 完整标准报告与对账，R4/R5 按原门禁。手续费真实来源、双向 gross 与策略历史不足仍是能力约束，不猜测或绕过。每次本地 test ok 自动续做可推导任务，只有缺本地执行或权威证据时中断。

本次静态整体审查未执行本地 Rust/SDK 或在线操作。102a13e 尚无明确用户测试回报；需在修复后跑统一全量离线回归，审查实际 nested status 而非仅 exit code。

### 13.15 R1 领域语义终审及整体实施授权（2026-12-10）

用户批准 §13.9 费用政策及 R1 整体方案。R1a/b 为内部步骤，完整 R1 为交付及审批单位；不逐提交审批，不重开已裁定语义。当前审查基线 932ac317efb99318f999a27c53dc54bce565a766，实际 pin 不变。本节明确现行契约，优先于历史审查阶段和 checkpoint 旧门禁表述；不提前宣称 R1 通过。

| 域 | 不变量与失败语义 |
| --- | --- |
| Account/route | CTP 是统一 Venue 和接入边界，真实资金账户唯一。登录凭证、投资者、资金账户及 client ID 由原生证据绑定；真实交易所为市场规则/合约属性与原生报单路由。查询全账户风险，未知市场不得静默排除。正式 Reported MarginAccount 资金契约见 §13.4：Free=Available、Locked=真实占用、Total=Free+Locked，账户级 initial=FrozenMargin、maintenance=CurrMargin；不重复扣费、不伪造资金，保留柜台权益与原生 Portfolio Equity 口径差异。资金缺口限制相关命令。 |
| Lifecycle | Transport valid ≠ 可执行 ≠ 账户最新 ≠ Core 收敛 ≠ 经济费用完整。正常私有回报不永久失效 session；查询结束和入队不证明 Core 已消费。各命令按所需证据准入，撤单不要求新开仓费用/资金完整；无原生目标不能发送。恢复权限必须由当前代、权威覆盖、标准 Core 消费及命令约束共同支持。禁止把 fixture profile 当生产绕过。 |
| Order identity | ClientOrderId 是 Core 逻辑身份；本地原生键含真实 trading day/front/session/ref；交易所键采用原生 exchange/system ID 及实际唯一作用域（当前编码 instrument:day:system）；账户隔离在 client scope 内。不能用进程 generation 或经济属性替代原生身份。已确认 Core 双向索引与柜台一致才关联，未确认订单未知则保留，不能误认 external。 |
| Command | 未接管且确定未发送可同步 Err；接管后通过真实标准事件处理确定未发送/明确拒绝/未知。Submitted 不是 Accepted，SDK 0 不是交易所受理；撤单请求成功不是 Canceled。重复命令不能否定原单；同一撤单失败按 causation_id 关联。未知发送不盲重试，不承诺 exactly-once。 |
| Trade | 真实原生 Trade 才能改变成交量，累计 VolumeTraded 只作覆盖检查；有证据的稳定键去重，矛盾重复不能静默吞掉。正确账户/订单/合约/offset 归属后发布；先成交可暂存，暂存有界，不能因费用缺失丢弃已确认成交。真实迟到事实交给 Core 状态机，旧终态不得复活；不从订单状态合成 Trade。 |
| Position / close | Core 逻辑 Position 与 CTP 物理库存不等价。R1 明确开/平仅隔离受控 SHFE 单腿样本，验证 logical PositionId、direction、reduce_only、native offset 与实际数量；不能凭逻辑仓证明物理可平量。未完成 R2 前不承诺一般可平量/并发平仓安全，不开放真实报单。Hedging 与 Netting 语义不匹配的反向 Open 不支持。 |
| Fees | §13.9 已批准；估算不等于实收，None 不等于零，费用完整性不等于量价完整性。金额可表达不证明历史来源可追溯。账户汇总和策略计算费用不同 scope；不重扣、不虚构补偿。 |
| Query / recovery | 查询成功与权威覆盖、Core 应用、身份恢复、敞口恢复、策略历史恢复分别判断。无行不当然不存在；未知、冲突、覆盖不全 Err。已知原生身份恢复需要正例；未确认提交无法恢复时明确失败并阻断，不称恢复成功。标准 RetainUnresolved、Reports、ExecutionReportTask 与 Core persistence 优先；不要求或声称恢复不可获得的策略归属。 |
| Time | TradingDay 不等于自然日 TradeDate，不用本地午夜或接收时间代替原生事实；原生 query row receipt 不等于远端 atomic cut；日历仅计划事实，不代表结算或受理。 |
| Bounded state | 保留最小原生关联和未收敛事实；活动/未知不能被逐出，终态清理需迟到回报与 Core 可证明覆盖，不能固定上限满了就静默删除。溢出、冲突、传输失效可观察且安全退役；不建立第二套 OMS/库存账本/费用账本。 |

R1 统一验收：§13.10、§13.13 已列场景保留，增加费率两项非零、明确零/缺失、开平三档、Decimal/native Money 精度与序列化、真实 LiveNode 累计 PnL、报告型资金不重复扣费、未知费用真实成交仍交付且后续开仓门禁、同一 TradeId 持久化/恢复不重算、无来源历史报告 Err、结算差异不生成成交/调整等；正例与负例分别断言 SDK 调用次数、Core 最终状态、权限边界和资源释放。已知费 oracle 与计算费用场景独立，不让计算函数生成自己的预期值。R1 全部适用测试完成后整体复审并报告结果；允许分提交和集中本地回归，失败继续修复，不把 DEFERRED/静态检查/安全阻断当恢复成功。R2–R5 原有门禁不变。当前仅完成文档终审，无新 Rust/SDK/柜台运行证据、无生产权限变更。

### 13.16 R2 领域语义确认（2026-12-10）

用户确认 R2 领域审查。R2 的详细实现设计在 R1 运行验收后确定，本次不编码。

- 普通投机单腿的 Native Inventory 以真实资金账户、合约、持仓方向、交易日及今昨为作用域；四个非负整手数量，不是策略 Position 或净仓。保留其他投保/投资单元/组合维度的未知或未支持风险，不混入已验证库存。原生成交方向 Buy/Sell、库存方向 Long/Short、操作 Offset 不等价。真实原生 trade 经身份、scope、覆盖和去重后改变库存，独立于 Core 是否已归属/应用和手续费是否可算；不能因未关联 Core 订单丢外部事实。R1 原生交付边界须能保留这些事实，不要求 R1 实现库存模块。
- Reservation 是已接管、可能产生平仓效果的数量约束，包含尚未柜台确认、未知发送、外部委托及终态尚缺的真实成交；柜台 Frozen 是观察事实，不能与 reservation 重复扣减。可用量是同一基准的派生量。接管/原生发送之前串行核验两重约束并占用；活动或未知 Q-F，确证终态 C-F，F 必须是已纳入该物理基准的成交量，而非任意 Core filled_qty。只有确定未发/未成交部分才能释放。数量冲突、缺覆盖、负值标 unknown，不 clamp 掩盖。真实成交使库存和对应占用等量减少；不通过累计成交差合成 trade。
- 逻辑 Position 的剩余可平与账户物理桶可用是独立约束；不能给各策略分配虚构的专属今昨桶。逻辑可平需考虑同一 Position 已接管的未完成平仓，优先从 Core Cache 的订单及状态推导；锁定 RiskEngine 的单笔 reduce-only 不证明并发合计不超量。需要何种额外最小未同步事实由 R2 实证决定，不预先复制 OMS。策略可读快照不是预占或发送许可；外部会话的并发行为不受本地原子接管控制，柜台仍为最终裁决者。
- 自动平仓仅分配明确请求的 Offset/Quantity，不主动交易、反手、锁仓或自动撤单。TodayOnly/YesterdayOnly 严格限定桶，TodayFirst/YesterdayFirst 严格优先使用指定桶（哪怕需要两单），不是最少单数优先；调用者显式给定优先级。标准 Order/OrderList 独立 ClientOrderId，可共享 PositionId，不能隐藏母子委托。接管时复核数量，部分失败按真实逐单事件处理。
- 原生库存有效性按 scope/day/coverage 判定，0 不等于 unknown；查询成功不证明原子快照，不把迟到 trade 重复应用到已覆盖的快照。R3 通过标准 reports 提供同源权威基准及 Core 收敛，R4 负责断线/跨日连续性。普通 Close 的扣仓规则和计费额度规则分别验证，不能从今昨扣减推断手续费。未验证规则不开放相关操作。

**R2 Native-first 实施细化（2026-12-11，静态候选）**：锁定版 [Cache::orders_for_position / is_order_dispatched](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/cache/mod.rs#L6484-L6522) 与 [ExecutionEngine::handle_submit_order](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/engine/mod.rs#L2556-L2656) 已提供标准订单 handoff 事实：同步 adapter 接管成功后、Submitted 消费前，Core 标记 dispatched；因此逻辑可平直接从 Position.quantity 减去同一 Position 其他已 dispatched/open/inflight 的 reduce-only 反向订单 leaves_qty，排除本次候选与终态，不需要额外逻辑仓或逻辑 reservation map。未接管的 Initialized/Emulated/Released 不是已发送事实。负值、作用域冲突或非 reduce-only 的反向活动单必须明确失败；物理桶和同一基准下的原生冻结仍需独立验证，不能以此逻辑约束替代。先实现此独立子契约，不开放一般平仓、OrderList 或真实发送；R1/R2 运行验收仍待本地统一执行。

**自动平仓分配**：公开 SDK-independent `close::allocate_close` 直接接收 Nautilus Quantity、逻辑可平量、已知物理今昨可平量（未知为 None）及显式 ClosePriority，返回 1–2 个 (Offset, Quantity)。复用原有领域 Offset（移动至 common::enums），不创建 Order、ClientOrderId、Position 或发送请求；调用方使用标准 OrderFactory / Strategy，接管仍重新校验。此原入口仅适用于显式今昨分桶；现行六所统一入口为 `close::allocate_close_for_market(instrument, request, logical_available, native_available, priority)`，从 `CloseAvailability::capacity` 取得 dated/total-only 容量，普通 Close 不指定今昨优先级。空仓、未知、不足、非整手、市场/容量不匹配及严格优先级纳入无 SDK 测试。详见 [ExchangeRules §13](../design/ctp-exchange-rules-design.md)。

**策略消费实施候选**：锁定版 `ExecutionEventEmitter::send_custom_data` 仅发布消息，不能为晚订阅提供 Cache 最新值；`DataEngine::handle_custom_data` 先写标准 Cache 再发布。因此采用现有 DataEvent sender 和账户专属 DataType，策略 `subscribe_data(type, None, None)` 只订阅本地主题，`CacheApi::custom_data` 读取最新观察，不接入 MD 订阅，不写 Core Cache，不增加库存服务。CloseAvailability 仅表达物理账户库存/有效占用及日/时间，None 为覆盖失效；与 Core 订单跨通道并非原子快照，发送前仍重新核验。宿主必须配置私有数据的外部 egress/记录权限，账户主题只提供路由隔离而不是访问控制。运行期失效尽力经现有 sender 发布，停止后的缓存不能作为恢复授权。

**物理侧最小候选**：现行隔离执行从已覆盖的空仓启动、同交易日、已关联原生事实开始；在此范围直接从 Dispatch 已保留的真实 trade 推导对应方向和桶的持仓，从原生委托接管与终态事实推导 Q-F / C-F。不增加独立库存/冻结账本，不使用 Core filled_qty 替代真实原生覆盖，不把查询无行、终态缺回报、外部成交或跨日当作已知零。尚未关联的 native facts 阻断发送，R3 负责权威非空和外部覆盖后再扩展。当前 scan 是受控路径的最小正确性候选，非生产性能方案；不影响真实生产权限。

参考源码：[vn.py PositionHolding/OffsetConverter](https://github.com/vnpy/vnpy/blob/master/vnpy/trader/converter.py#L88-L226)、[WonderTrader TraderAdapter](https://github.com/wondertrader/wondertrader/blob/08b230dd05facf6d650d949bfe51054115a2ecb1/src/WtCore/TraderAdapter.cpp)、[锁定 RiskEngine](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/risk/src/engine/mod.rs#L602-L628)、[Cache](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/cache/mod.rs#L6331-L6484)。历史证据：[公开可平量](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/close-availability.md) 为人工 LiveNode 样本；[活动平今换会话](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-working-close-recovery.md) 为受控 TTS SHFE 今仓单例；[查询竞态](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-query-race.md) 为真实记录离线重排，非所有实际竞态已覆盖。不直接移植参考系统扣桶、冻结截断或收费规则。R2 运行验收仍未进行。

### 13.17 R3 领域语义确认（2026-12-10）

用户确认 R3 领域审查；详细实现设计在 R1/R2 运行证据基础上确定，本轮不编码。Query 是采集，Report 是事实表达，Reconciliation 是标准 Core 差异检查/修复，Recovery 是失去能力后的恢复，Convergence 是在指定作用域内的验证结果。R3 不另建恢复引擎、周期调度或经济账本。

- 权威来源按事实划分：CTP 的真实原生订单、成交、物理库存、资金事实；Core 的 ClientOrderId、StrategyId、逻辑 PositionId 与已保存经济历史。原生事实权威不表示历史完整或可推断策略归属。报告必须有账户/合约/实体/交易日/时间窗口/完整性/时效范围。成功查询不表示原子快照；未知不等于零或不存在。MassStatus 的 reports_complete 仅表达所需报告源完成，不证明原子性、全生命周期或 Core 应用；实际 bounded window 必须诚实。缺少启动必需证据 Err（LiveNode 的 Ok(None) 仅 warn）。先校验重复/矛盾再写入 keyed reports，避免 map 覆盖掩盖冲突。
- 复用标准 granular reports、MassStatus、register_external_order、ExecutionReportTask；worker collection 不访问 live Cache，finish 在 Core 线程，两阶段不得自行 apply execution events。SDK 串行 pacing 与原生覆盖由 Adapter 保证；Core 处理其活动 revision、报告过时、去重、差异、重试及标准事件应用。原生未送达事实不等于 Core revision 已观察；R2 库存基准与标准 position reports 同源，仍需证实覆盖关系。无通用 ACK/ObservationCut/VirtualRecovery。
- 单订单 Ok(Some) 是可信事实，Ok(None) 仅在标准 missing-order 推导所需的不存在性已证实时允许，不能仅因日内查询缺行；未知/冲突/范围不足 Err。supports_order_status_query 不得超出真实身份与覆盖能力，因为 Core missing-order resolution 可生成 Rejected/Canceled；bulk 查询仍需诚实。provides_bulk_position_coverage 仅在缺行能证明该合约账户 flat 时 true，失败/不全不得伪作空。Owned、已证实 External、Unresolved 分开；未确认本地提交不能误认 external，不用经济相似性推断归属。真实外部成交/占用纳入 R2，不因 Core 策略过滤丢风险事实。
- 一致性是对账应用与验收结果，不是有效报告生成的前置要求。按实际消费者区分订单身份/状态、真实成交、Long/Short gross、可比较的成本口径、费用/经济历史、资金及策略归属；净仓相同不足。保留 §13.8 双向无 venue_position_id 的 startup 兼容性反例。不能用人工方向 ID 假装真实逻辑 PositionId、强制 Netting、过滤某一侧或调整容差规避。当前持仓聚合不能唯一反演历史。敞口恢复、身份/归属恢复、经济恢复分别声明；安全阻断不等于恢复成功；无法从标准接口实现的场景明示限制，提出上游缺口，不修改 Core。
- 费用沿用 §13.9：已发布成交保持原费用，未入 Core 的历史成交仅依据可证明历史费率或结算实收。FillReport 无未知 commission 表达；缺必要依据 Err。calculate_commission 钩子针对 inferred fills 且无原生 Offset，不是 CTP 历史真实成交恢复捷径。requires_authoritative_fills=true 只禁止订单状态推断成交，position-only synthetic correction 不由该钩子保证；验收 generate_missing_orders=false 并实际检查事件和最终状态，无虚构成交。报告成功、事件入队、Core 已应用及收敛分别验证；重复报告不能重复改变经济状态。

源码依据（实际 pin 663695d39621a249858e2e05c64b1e2035d5b803）：[ExecutionReportTask](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/clients/execution.rs#L55-L98)、[MassStatus](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/reports/mass_status.rs#L50-L75)、[startup Err/None](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/mod.rs#L978-L1002)、[missing-order resolution](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L3895-L3998)、[startup no-ID comparison](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L1737-L1810)、[runtime revision/coverage](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L3357-L3479)。[历史52例实验](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/position-recovery.md) 基于旧 pin 与人工输入：18例稳定人工身份下真实历史路径通过，4例仅敞口恢复，30例阻断（含24例无稳定身份）；不作当前 pin/真实柜台/磁盘恢复验收。R3 当前仅确认语义，运行门禁未通过。

### 13.18 R4 领域语义确认与服务周期简化（2026-12-10）

用户补充正式 CTP 柜台并非 24h 持续可连接；继续按修订后的 R4 推进。期货公司服务窗口、交易所合约交易时段、柜台 TradingDay、原生登录会话及应用进程生命周期是不同概念。不硬编码统一柜台服务时间，不扩大既有 Trading Calendar 职责。正常计划启停由应用/外部 supervisor 调用 Nautilus LiveNode 标准生命周期；Adapter 不增加跨日/节假日/日夜盘调度器，不要求进程 24h 在线，不把 TTS 7x24 模式当生产规则。正常服务窗启停优先复用标准 startup reconciliation，包括有仓、有历史、日盘夜盘同交易日、跨日及故障后进程重启。进程重启本身不保证恢复成功，必须验证标准持久化与原生事实覆盖。不得假定登出等于撤销委托。未收到明确停止指令的断线不能仅凭时钟分类为计划停止。

- Native API instance、Native Session、Generation 独立：代次用于隔离回调/请求/任务，不代替原生交易身份；释放旧 SDK 不取消实际订单/成交。明确未发送的排队命令按标准事件结束，已发送或结果不明保留身份/占用，不盲重发。旧代响应不得进入新请求；失去观察能力不等于业务终态。SDK release/lease/回调溢出等现有防护保留。
- 计划停止关闭命令准入、按标准生命周期处理未决事实并释放资源，不再重连。运行期间非计划断线停止新暴露，标记受影响库存/资金覆盖未知；仅有限退避重连，失败交给应用层，不无限循环等待下一服务窗口。复用已有 backoff 与 SDK 生命周期，不引入定时业务等待；重连预算由实际环境及实施证据确定。MD/Trader 各自通信连续性独立，不因 Trader 断线任意改动已验收 Data/Calendar/Provider。
- 两个锁定 SDK 的 RESTART/RESUME/QUICK 语义已核对，6.7.13 增加 RESUME_FROM_SEQ_NO 参数，当前使用 QUICK + 独立临时 flow。私有流回放仅事实获取，不是历史完整性或对账证明；模式选择、流序号/持久 flow 的必要性由 R4 实测确定，不新增无证据持久文件。旧日及断线窗口未知必须如实表达。重连仅复用 R3 标准 report/manager，Betfair 的 generation/gate 与标准 mass dispatch 是参考，不把入队当应用确认。Core 应用及命令相关收敛用公开机制实证，不预设通用 ACK。若标准运行期恢复无法安全完成，明确停止并由上层标准重启，不另建恢复引擎。
- Open 需有效账户/风险/费用及覆盖；Close 需逻辑与物理数量、占用及相关风险可信；Cancel 仅在可靠目标、权限、传输及必要约束满足时允许，不要求开仓费用完整；Query 不以完整交易就绪为前提。执行许可仍受 R1–R5 与明确授权门禁。未知提交用原生/Core 可证身份恢复；旧 TTS 双进程实验依赖已取消的 IntentStore，不是新路径的验收证据。安全阻断不冒充成功。
- TradingDay 依据实际登录/原生事实，非本地午夜或计划日历。同日和跨日不构成两套 Recovery/Reconciliation；当前登录日约束查询范围、库存分类、费率和原生身份，使用同一 Nautilus 报告与生命周期机制。旧日限定观测需要重新取证；不因交易日变化要求重建逻辑 Position、订单历史或启动独立恢复流程；若运行中发现日切仍须安全失效和限制命令，不能仅按时钟滚动今昨数量。真实历史身份/原费用不重算，旧交易日委托/成交仍可能需要处理，不能丢弃。日结价格、结算单、确认状态、资金结算及到期交割不同；不重置逻辑成交成本、不虚构成交/重复计盈亏，确认结算有副作用，未经明确授权不调用。报告型账户跨日与 Core 浮盈/已实现口径、合约到期 settles_contract_expirations 必须实证，无法证明则不开放该场景。

依据：[当前 TraderWorker](https://github.com/ligl/nautilus_ctp/blob/8c5c6105ab48004c425cd91b87748a7fc0742f19/src/execution/session.rs#L90-L174)、[CTP 6.7.13 header](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcTraderApi.h#L630-L647)、[6.7.11 header](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.11/v6.7.11_20250617_api_traderapi_se_linux64/ThostFtdcTraderApi.h#L587-L602)、[Betfair reconnect](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/betfair/src/execution.rs)、[历史 TTS 强杀接管](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-native-cold-takeover.md)。R4 语义收敛，未修改运行时代码，无新柜台、Rust 或跨日验证；具体服务窗口及重连参数不在 Adapter 预设。R5 仍需终审。

### 13.19 R5 领域终审与全局实施收敛（2026-12-10）

按用户继续指令结束全局领域设计阶段，回到已批准的完整 R1 实施；R2–R5 的详细设计依据前置运行证据，不提前编码。R5 是完整架构的生产验收，不新增领域模块。生产目标为真实期货公司服务周期内正确执行及服务周期之间事实连续性，而非全天候在线。范围为经证实市场的普通投机单腿期货；不默认支持期权、组合、特殊投资单元、套保及交割，不能忽略未支持真实风险。

- 验证 Account 唯一资金边界，标准 Order/原生委托一一对应、Trade 幂等、gross 与逻辑归属、库存守恒、费用来源及标准对账无虚构事实、代次隔离与实际交易日。运行场景既要有成功交易也要有故障安全，不用全拒绝冒充生产能力。
- 资金为报告型账户；Balance-PositionProfit 仅在可证估值基准使用。日内浮盈亏、平仓、冻结、跨市场、跨日结算与策略原始成本不重复计量；当前 valuation_basis_verified=false / margin_projection=unmapped 是真实限制。保证金/结算口径需目标柜台证据。
- 测量 callback/command/fill/库存路径 p50/p95/p99、吞吐、队列、查询干扰、内存和 SDK/task/flow 释放；基线及阈值在验收前依据实际业务负载确定，不任意宣称微秒目标。单服务窗持续负载与多窗重复启停均需检查；有界性不依赖每天重启，活动/未知不可静默逐出。保留 Data/Calendar/Provider 回归。
- 证据分层：单元、双 ABI native fixture + 实际 LiveNode、授权 TTS、授权 SimNow、目标期货公司柜台分别证明自己的范围；不能互相替代。统一 bash test.sh --full，明确 PASS/FAIL/DEFERRED/UNSUPPORTED/BLOCKED，EXIT_0 不等于业务 PASS。在线真实/模拟交易与结算副作用仍需明确授权。仅有独立可复现证据的生产 scope 才可开放；保留凭据、原始私有日志与 SDK state 本地。
- 关键开放验证：无原生逻辑 PositionId 的 gross startup、无独立 IntentStore 的跨进程未知提交关联、日结与原始成本的经济口径。失败必须明示能力限制，不修改 Core、不补建平行 OMS/ledger/恢复引擎、不硬编码服务窗口。

R1 开始落实 §13.9：将原生 typed RateFacts 保留至隔离 fixture Dispatch，实际查询六项费率并对同日实际 fill 使用 RateTerms::estimate；fixture 明确保证费率适用性，不将普通柜台观测 effective_time_verified=false 自动升级为生产依据。保留独立已知费 oracle；未知费用交付 None 并记录来源、限制新 Open。修正锁定 Core Order::tags 接口比较。新增同一真实 LiveNode fixture 的按额+按手计算及未知费部分成交验证候选。未运行 Rust/SDK 回归；生产发送仍关闭。R1 还需完成账户/命令/恢复及所有验收，当前不是 R1 exit。

### 13.20 账户经济与交易日适配：设计审查（2026-12-11）

本节是 §13.4 账户经济部分的后续裁定及未决问题记录；其他 OMS、订单、恢复契约不因本节改变。遵循[最高设计原则](../development/ctp-adapter-development.md)：Nautilus 是第一服务对象，CTP SDK 是事实来源及约束。现有实现可以重构，不构成设计约束。以下区分已确认领域原则、已核对源码事实及尚未冻结的候选方案。

**已确认领域原则**

- 保留原生 AccountState、MarginAccount、Position、Portfolio、RiskEngine、Cache 与标准事件路径；不建立第二套账户账本，不修改 Core。CTP 规则首先作为原生状态的生成规则研究，不按 SDK 概念逐一创建对象。
- 逐日盯市在相同估值价格且无新增费用等经济事件时只改变资金结存、盯市成本及资金使用权，不产生新增经济收益，不改变持仓数量、方向、原始成交或逻辑 Position 生命周期。不通过虚构成交、Funding Payment、PositionAdjusted 或现金注入模拟浮盈结转。
- Total 为负可表示余额口径的债务；是否实际资不抵债还须判断 Equity。Free 为负表示资金缺口，不等同穿仓或负购买力。Locked 表示资金占用/限制，不应为负；Margin 要求亦非负。不得用负 Locked 表达浮盈、信用或额外购买力。普通期货账户目标不变量：Total = Free + Locked，Locked >= 0，故 Free <= Total。底层构造允许负数不代表领域合理；不能截断负 Free 后宣称保留真实资金缺口。
- Live 优先接收并转换柜台权威结果；不重新模拟柜台日终结算。柜台休市不可连接时无需人为生成结算事实，重新连接取得新交易日权威状态。Backtest 优先复用原生计算、撮合、订单及持仓，只补充影响经济和交易行为的必要规则；账户计算模式尚未确定。
- UnixNanos 记录真实事件时间；TradingDay 用于日/周/月/年业务统计，周五夜盘可归属下一交易周；持仓时长与连续权益回撤使用真实时间。日收益与生命周期交易收益是不同统计对象。

**锁定 Nautilus revision 663695d39621a249858e2e05c64b1e2035d5b803 的源码事实**

- [AccountBalance](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/types/balance.rs#L46-L170)：new_checked 校验币种及余额恒等式，便捷构造器对非负 Total 截断 Free/Locked。不得以构造器的宽松性绕过领域语义。
- [Portfolio equity](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/portfolio/src/portfolio.rs#L896-L952)：reported margin equity 为 total 加原生未实现盈亏；同账户跨 venue 不可直接相加 equity，避免重复现金。优先核对账户级快照。
- [估值价格](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/portfolio/src/portfolio.rs#L3298-L3355)：默认 MarkPrice 优先，随后多仓 Bid/空仓 Ask、Last、Bar Close（受配置/数据有效性影响）。[MatchingEngine](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/matching_engine/mod.rs#L2015-L2026) 的 MarkPrice 还触发相应条件单，不能只为权益相等而伪造估值事件。
- [RiskEngine](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/risk/src/engine/mod.rs#L2133-L2174) 使用 Free 扣除尚未反映的资金预留；保证金校验调用原生 MarginModel。未发现独立通用 Buying Power 接口。
- [MarginAccount](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/accounts/margin.rs#L808-L820) 接收完整 AccountState 时分别更新余额与保证金，不触发逐项 margin 重算；支持账户级 margin（instrument_id=None）。Calculated Account 的 Initial/Maintenance 分别用于订单/持仓保证金；官方 Binance/Bybit reported margin 保留交易场所报告口径，不能将计算模式分工机械套用于所有报告模式。
- [Backtest liquidation](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/backtest/src/exchange.rs#L1972-L2076) 消费 maintenance margin，frozen_account 会禁用该路径；SimulationModule 的现金调整不改变原生开仓成本，PositionAdjusted 不提供不改变数量的成本重置。frozen_account 不是已确认的 CTP 回测方案。
- 官方开发指南要求账户 bootstrap 和 reconciliation 先于开放命令；标准 AccountState.info 可保存扩展经济事实，但不能假设 RiskEngine 自动消费这些字段。

**已排除的通用映射及反例**

若 E 为柜台动态权益、U 为原生生命周期未实现盈亏、A 为柜台可用资金，则 T=E-U、F=A、L=T-F 仅是同时满足原生权益及可用资金的代数条件，并非普遍可行的领域映射。例：E=120000、U=20000、A=110000，产生 T=100000、F=110000、L=-10000，违反 Locked 的经济语义。禁止将该公式作为通用正式契约，禁止用负 Locked 或虚增 Total 掩盖矛盾。§13.4 的历史有限样本证明仅限其原条件；Balance-PositionProfit 在跨交易日的盯市成本与原生生命周期成本不一致时可能重复计入已结转收益。原始柜台字段保留，不把未验证的估值口径标为正确。

**未决设计与验收门禁**

1. 确定原生 Total 的会计确认边界，研究已结转或可使用但尚未结束持仓生命周期的收益；同一估值截面才能比较 E 与 U，禁止用迟到行情差额污染 Total。
2. 查明 CTP 实际估值价格与账户/持仓明细字段（ByDate/ByTrade）口径；LastPrice 是否适合原生 MarkPrice 尚待验证，并检查触发单等其他消费者。
3. FrozenMargin/CurrMargin 对应 Initial/Maintenance 仅是有源码用途依据的候选，需核对报告语义及原生强平、汇总和账户占用；不重复计量保证金，不把冻结手续费当保证金。
4. 账户查询与成交、委托冻结、撤单、行情、跨日、重连的时间覆盖及资金预留协调；不得用任意等待或重复账本代替证据。
5. Backtest 优先验证 calculated 模式可否最小适配，再审查 reported/frozen 路径及其他原生行为；跨交易日收益输入可复用原生 Statistic，需验证年化参数及 UTC 自然日聚合边界。
6. 反例覆盖普通开平、浮盈超过保证金、负可用、跨日结算、部分平仓、多策略/多 venue、订单资金预留、重连、估值错位、回测重复运行；同条件对比动态权益、可用资金、保证金、订单及统计。当前只有源码审查与代数推导，无新增 SimNow 或本地运行验证，未授权据此开放生产交易。

每次讨论形成明确领域结论后同步本节；候选、排除、已确认和运行证据分别记录。设计冻结前不以现有实现限制推导，不提前编码。

#### 官方会计契约补充审查（2026-12-11）

锁定版 [Accounting Guide](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/concepts/accounting.md#L74-L150) 明确：Locked 是不可用于新订单的预留抵押资金；Free 用于新订单；Total 可按 venue 报告 wallet/net liquidation/margin balance 等不同口径。不能将 Total 一律定义为生命周期静态现金，也不能将 Locked 定义为无经济含义的代数余项。

锁定版 [Portfolio Guide](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/concepts/portfolio.md#L153-L169) 明确记录 reported-account 的 venue total 不做归一化，原生 Portfolio equity 可能与 venue equity 不同。该差异是官方已知能力边界，不是 Adapter 必须通过扭曲其他账户字段消除的错误。在同一估值截面，若 E-U<A，则同时要求原生 equity=E、free=A、total=free+locked、locked>=0 不可满足。禁止以负 Locked、虚构成交或资金流、重置 Position 成本强行满足。该反例为数学推导，不代表已观测 SimNow 账户采用该规则。

候选优先级：首先维护原生余额经济语义、真实可用资金、订单/持仓语义及柜台权威经济事实；在可兼容范围内实现原生 equity 一致。若原生口径存在不可消除差异，明确区分 venue reported equity 与原生计算 equity；具体 Total 选择、Locked 的真实占用含义、原生风险校验覆盖、策略查询与统计输入仍需审查，尚未冻结。不可仅为数学可行而选 Total=max(E-U,A)，也不可默认 Total=Balance 适用于所有 CTP 账户（期权、信用、其他资金项目需单独核实）。不新增账户模型；优先标准 AccountState.info 保留柜台权益等扩展事实。原生 Portfolio equity 的局限不等于可以放弃正确的账户经济结果或回测验收。

[Accounting Guide 的 settlement 与 margin scopes](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/concepts/accounting.md#L238-L290) 进一步确认：reported cash/margin account 跳过 fill-driven balance calculations；结算精度可能不同于内部 PnL；MarginAccount.apply 替换两个保证金集合（余额及保证金同时为空的事件除外），故包含余额的更新不得遗漏仍有效的保证金项。后续账户更新设计必须遵守这一原生契约。

以上为官方指南及此前固定 revision 源码的审查结果，无新增运行验证；没有批准最终字段映射或修改业务代码。

#### 从资金占用与使用权推导余额（2026-12-11，候选）

外部业务依据：[CTP SDK 字段说明](https://pythonhosted.org/python-ctp-deps/struct_c_thost_ftdc_syncing_trading_account_field.html)、[信易资金字段](https://www.shinnytech.com/pages/app-explain-account-fields)、[TqSdk Account](https://doc.shinnytech.com/tqsdk/latest/reference/tqsdk.objs.html)、[无限易资金说明](https://infinitrader.quantdo.com.cn/docs/quick_start/b4_fund.html)、[QuantDo 资金计算](https://doc.quantdo.com.cn/helpbook/QDPFutures/QDPv5.0/baf104c63627da02f6d1c4bb8c68c0ce/index.html)。普通资金公式以权益扣持仓保证金及冻结保证金/手续费/其他资金得到 Available；参与资金使用的权益可能受浮盈使用限制，不能普遍认定等于动态权益。上述第三方文档不是 SimNow 当前账户参数或实收证据。

候选：Free=Available；Locked=CurrMargin+FrozenMargin+FrozenCommission+FrozenCash；Total=Free+Locked。仅适用于已核实上述占用项互斥、完整且非负、无其他资金限制/抵押/信用或特殊产品影响的普通期货账户。保留柜台原始 Balance/Available/各占用项及交易日，不用 Balance-Available 将不可用盈利冒充冻结资金，也不凭任意差额创造资金。Total 此时是资金使用口径下的总余额，可能随可用浮盈变化；不是普遍的生命周期现金余额，也不保证等于 venue 动态权益。若字段缺失/重复或存在其他项目，需按真实规则补全，不将未知视零。

反例：本金100000，生命周期浮盈20000，固定占用10000。若浮盈可用，Available=110000，则 Total=120000、Locked=10000，原生 Portfolio equity=140000 而柜台权益=120000；若浮盈不可用且尚未结算，Available=90000，则 Total=100000、Locked=10000，原生 equity=120000；结算后同样的盈利转为资金使用权，Available=110000，原生 equity 可出现同样的重复计量。这些为简化推导，非实收。故候选映射满足资金语义但不能同时承诺原生 equity 在全部场景一致。应明确 venue 权威权益与原生计算权益的区别，禁止将原生重复计量结果用于交易日收益/仓位权益基准而不注明局限。研究优先级不等于放弃用户要求，最终设计须明确正确经济数据和回测的原生可达性。

下一步核对锁定版官方 Adapter 是否已有以 Free 与实际占用生成 Total 的先例，以及标准账户查询/快照/统计如何消费该口径；审查 CTP 原始账户占用项、柜台参数以及 SimNow 样本的资金恒等式。保证金映射仍需单独确认，Locked 包括非保证金冻结，不等同 MarginBalance 总和。未冻结正式公式，未修改业务代码，无新增运行验证。

#### 原生 variation settlement 机制审查（2026-12-11）

固定 Nautilus revision 663695d39621a249858e2e05c64b1e2035d5b803 已存在期货式期权（Futures-style Options）的盯市结算机制，并非通用期货结算接口。

- [MarginAccount](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/accounts/margin.rs#L130-L320) 提供 initialize_option_variations、record_option_variation_fill、settle_option_variation、option_variation。OptionVariation 保存 quantity、basis、last_settlement；真实 fill 改变清算基准，Settlement/ContractExpired 结算事件计算 pending_cash、更新账户余额及清算基准，不重置 Position 成本。重复/冲突/逆序结算有明确校验。
- [Portfolio](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/portfolio/src/portfolio.rs#L1427-L1565) 对适用持仓排除普通未实现盈亏的权益加项，改为尚未结算的 variation；Position 本身仍按交易生命周期报告盈亏。此为 Nautilus 已有领域实践，可作为期货结算语义参考。
- [position_uses_option_variation](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/portfolio/src/portfolio.rs#L3498-L3509) 同时要求 premium-based instrument class、OptionPremiumStyle::FuturesStyle、calculated account。[SimulatedExchange::process_instrument_close](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/backtest/src/exchange.rs#L1183-L1221) 也仅对相应 premium style 路由结算。普通 FuturesContract 不得伪装成期货式期权以进入此路径；公开 settle_option_variation 方法存在不代表完整原生消费链路支持普通期货。
- [账户级 snapshot equity](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/portfolio/src/portfolio.rs#L1154-L1171) 对 reported margin 直接使用余额加全部 unrealized，不读取 clearing basis 或 info 中的结转金额。切换到账户级 snapshot 可解决跨 venue 现金重复汇总问题，但不能解决已结转收益重复计量问题。
- 因此，在当前 pin、不修改 Core、不改变 Instrument/Position 语义的约束下，未发现将普通期货接入原生 variation equity 路径的合法入口；不在 Adapter 中复制 OptionVariation 或设计通用结算对象作为当然前提。此前 E-U<A 的不可兼得反例仍然成立。原生 Portfolio equity 并不保证与柜台权益一致（官方 Portfolio Guide 已说明）。
- 后续以 Live 账户资金使用权及真实占用映射（候选 Free=Available、Locked=经核实的实际占用、Total=Free+Locked）和柜台权威 equity 原始事实为起点；对原生 equity 有差异的状态明确标识，不将错误权益用于风控仓位基准或回测收益。不得声称已经满足所有原生消费者。需继续确认标准 AccountState.info 的公开读取/持久化/订阅路径，以及 Backtest 采用最小必要账户状态生成和独立交易日收益输入的可达性。若原生能力确实不足，记录限制并由用户决定目标取舍或向上游提出通用能力需求；不擅自降低验收标准。
- 本轮为固定源码审查，无运行验证、无业务代码修改、未冻结账户投影公式。

#### 原生账户查询、订阅、持久化及交易日统计入口（2026-12-11）

固定 Nautilus revision 663695d39621a249858e2e05c64b1e2035d5b803 的源码审查：

- [Account trait](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/accounts/mod.rs#L52-L84) 提供 last_event/events；[Cache](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/cache/mod.rs#L8710-L8723) 提供 account_ref/account；[AccountState](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/events/account/state.rs#L68-L133) 的 info 是原生可序列化字段，JSON roundtrip 测试存在。柜台权威权益及其他扩展事实优先通过标准 AccountState.info 保留与读取；不增加独立账户账本、账户管理器或仅为这些事实另建 CustomData 广播。
- [Portfolio::update_account](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/portfolio/src/portfolio.rs#L4699-L4757) 先更新 Cache 再发布 events.account.{account_id}；[MessageBus](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/msgbus/api.rs#L560-L570) 提供 subscribe_account_state。优先通过原生事件消费账户变化，释放共享借用后发布，按真实账户身份授权及路由。
- [Redis Cache](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/infrastructure/src/redis/cache.rs#L1848-L1855) 序列化完整 last_event，包括 info；源码支持标准持久化入口，不等于已验证 Redis 恢复/压缩后所有字段与历史完整性，也不等于异步写入已耐久确认。BaseAccount purge 可清理历史并保留至少一个事件。不得用 Cache.events 代替永久结算档案。
- [BaseAccount::base_apply](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/accounts/base.rs#L259-L293) 的 snapshot_is_current 仅限制部分完整快照清理行为，仍无条件 update_balances 并追加 event；last_event 为最后追加而非最大 ts_event。Adapter 必须确保同一账户更新有效代次、顺序与覆盖，不依赖 Core 自动拒绝迟到快照；info-only/部分更新不保证 last_event.info 仍含全部柜台事实，需维护完整发布契约或明确缺失/来源时间。不能将历史恢复事件视为当前权威资金。
- [PortfolioStatistic](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/analysis/src/statistic.rs#L36-L151) 可直接消费 Returns；[SharpeRatio](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/analysis/src/statistics/sharpe_ratio.rs#L53-L91)、[SortinoRatio](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/analysis/src/statistics/sortino_ratio.rs#L56-L110) 接收可配置年化 period（默认252），按 UTC 日分桶；每交易日仅一个唯一日期标签的 Returns 可保持输入样本而不添加周末零收益。交易日标签仅用于统计索引，不改写真实事件时间；其他指标须逐项确认输入契约。
- [PortfolioAnalyzer](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/analysis/src/analyzer.rs#L429-L453) 的 set_portfolio_returns_from_snapshots 接受原生快照，内部 UTC 自然日聚合并向前填充（§13.20 前述限制），且原生快照 equity 可能重复计量结转收益，故不能直接宣称内置回测报告符合 CTP TradingDay 统计。优先按真实交易日结算权益与外部现金流生成正确收益序列，再复用原生 Statistic 数学实现；日收益样本须区分交易日零收益和缺失/非交易日，年化周期明确配置，不默认认为252适用于所有历史区间。若日内有出入金，需明确现金流时点与收益方法，不能把出入金当交易收益。
- 以上确认原生账户读取与订阅接口、序列化路径以及部分统计入口可复用，不确认最终余额公式、原生权益一致性、全部 Redis 恢复语义或 Backtest 资金状态生成。无新增运行验证，无业务代码修改。下一步审查原生 calculated/reported Backtest 在资金状态改变及订单风险校验之间的公开接入和事件顺序，区分资金、保证金计算的真实缺口与可复用原生机制。

#### Backtest 原生账户计算及多市场资金边界（2026-12-11）

固定 Nautilus revision 663695d39621a249858e2e05c64b1e2035d5b803 的源码审查，以下为能力边界与候选实施路径，非最终设计。

- [SimulatedVenueConfig](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/backtest/src/config.rs#L262-L355) 支持 FeeModel、MarginModel、SimulationModule、frozen_account、liquidation 等独立配置；FeeModel/MarginModel 仍需按实际参数能力验证，不能宣称完整支持平今/平昨、方向差异费率及账户级保证金抵扣。原生撮合、订单、Position、虚拟时钟优先复用。
- [SimulationModule](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/backtest/src/modules/mod.rs#L180-L185) 的完成结果为 Vec<Money>，不是 AccountState；[资金调整](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/backtest/src/exchange.rs#L809-L859) 默认同时修改 total/free，不能独立重新分配资金，也不应将结转当新增经济收益。process_modules 在 frozen_account 时跳过；Calculated Account 会重新计算保证金及资金占用，不能假定一次外部 AccountState 修改能够持续有效。
- [BacktestExecutionClient::generate_account_state](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/backtest/src/execution_client.rs#L190-L204) 通过原生 portfolio_update_account endpoint 发送完整 AccountState。可研究通过宿主注册的最小事件消费者生成模拟账户状态，不直接改写 Cache，不复制撮合/订单/持仓。冻结账户只是候选关闭原生自动计算的手段，亦关闭原生强平和部分其他计算；不能无条件采用。
- [BacktestEngine replay_data_row](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/backtest/src/engine.rs#L1098-L1146) 先向 exchange 和 DataEngine 交付数据，再交付回调、drain commands、settle venues，最后才在时间戳边界运行模块；[settle_venues](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/backtest/src/engine.rs#L2436-L2494) 每轮成交回调后继续排空命令，支持同时间戳成交触发的订单。因此末尾 SimulationModule 或低优先级周期性账户更新不足以保证每笔 risk 检查使用正确余额。标准 strategy submit 进入 risk_engine_queue_execute；候选事件订阅需实证在所有相关回调、命令排空、账户反映及预留释放之间的正确顺序，避免重入和重复扣除；不把“有 Actor 接口”当完成证明。
- **新增重要限制：多 venue 共享账户。** [BacktestEngine::add_venue](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/backtest/src/engine.rs#L304-L354) 为每个 venue 固定创建 `{venue}-001` AccountId，构造并注册具体 BacktestExecutionClient；SimulatedVenueConfig 不提供共享 AccountId，routing 不是共享资金配置。add_instrument 按 instrument.id().venue 查 exchange，SimulatedExchange::add_instrument 要求 venue 一致；原生标准 add_venue 路径不能直接满足 CTP 单资金账户跨真实交易所共享资金的需求。禁止以每市场复制全部资金、任意拆分资金或篡改 InstrumentId.venue 假装具备 Live/Backtest 语义一致性。单 venue/单市场回测可先验证经济规则，但不能视为多市场通过。
- 下一步优先审查公开 BacktestEngine/kernel/client 注册、routing/account 查找及官方 sandbox 机制是否存在合法共享账户接入路径；若不存在明确记录当前 Core 能力边界，不能为此自行修改 Core 或默认重建完整 BacktestEngine。分别确认单市场最小经济适配与多市场共享资金问题，避免混入无关抽象。回测验收不仅检查最终 PnL，还要在同一交易路径比较每笔风险判断、结算前后可用资金、费用、保证金和连续权益；同时间戳连续开仓/平仓再开仓/多策略并发、跨市场资金竞争与重置复跑必须覆盖。
- 本轮未修改代码、未运行测试、未冻结 Backtest 账户模式或余额公式。

#### 统一 CTP Venue 的重新审查（2026-12-11）

用户指出 Live 的交易接入边界为 CTP，Backtest 应优先模拟同一边界，而非默认每个底层交易所独立开户。此前多市场共享资金限制仅针对 InstrumentId.venue 保留真实交易所的既定映射，不代表 CTP 统一模拟 venue 不可行。重新审查该映射，不受旧实现约束。

固定 revision 的 [FuturesContract](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/instruments/futures_contract.rs#L50-L97) 已有独立 exchange（文档要求 ISO 10383 MIC）、raw_symbol 与 info；[InstrumentId](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/identifiers/instrument_id.rs#L39-L57) 以 symbol+venue 唯一识别合约。官方 [Adapter 指南](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L615-L642) 要求双向映射不合并不同合约。标准 Backtest 注册、行情路由、模拟交易所一致性校验均按 InstrumentId.venue，而非 exchange 字段。

优先候选：Live/Backtest 均使用 CTP 作为 Nautilus venue，真实交易所作为合约属性保留于 exchange（正确 MIC）与必要原生 ExchangeID 元数据，raw_symbol 保留 SDK 原始合约名；symbol 必须在 CTP 范围唯一且双向可逆（若存在跨交易所重名，采用明确交易所限定编码）。如此单一 add_venue(CTP) 有望直接使用一个原生模拟账户与各合约匹配引擎，无须另建共享资金机制。仍需审查官方 broker adapter 先例、合约 ID 唯一性、订单路由、日历、数据历史迁移及全部原生消费者，未冻结身份变更。§13.4 与既有真实交易所 Venue 规定在本项审查完成前仍为现行实现契约，不据候选立即改代码或将同一合约在 Live/Backtest 使用不同 ID。此次两个预期 IB 源码路径及文档路径未找到，尚未核实官方 IB symbology。无运行验证。

#### 统一 CTP Venue：锁定版 IB 与原生消费机制审查（2026-12-11）

已核实官方 Rust IB adapter，而非其他版本的 Python 实现：

- [IB canonical identity](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/interactive_brokers/src/common/consts.rs#L23-L30) 独立定义 IB_VENUE/IB_CLIENT_ID。
- [Symbology](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/interactive_brokers/src/common/symbology.rs#L79-L128) 的 instrument_id(contract, Option<Venue>) 与 contract(instrument_id, Option<exchange>) 区分目标身份和原生市场；[venue mapping](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/interactive_brokers/src/common/symbology.rs#L676-L745) 支持 symbol prefix override，并为 CFD/Commodity 使用 IBCFD/IBCMDTY pseudo-venues。[官方 IB 指南](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/integrations/interactive_brokers.md#L677-L710) 明确该命名空间不代表独立路由机制。IB 普通期货默认仍按实际 exchange 映射；不能宣称 IB 已采用统一 broker venue 方案。可借鉴的是映射分离与非物理 venue 的合法先例。
- [IB provider](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/interactive_brokers/src/providers/instruments.rs#L1322-L1347) 优先使用缓存的原生 contract/details 进行反向转换；CTP 应优先使用原生 Instrument.raw_symbol、exchange 和必要 info 获取真实 SDK 参数，不从 .CTP 后缀猜测交易所。
- [Cache account lookup](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/cache/mod.rs#L8789-L8816) 按 venue 对应唯一 issuer 账户；同 venue 多账户时默认查询不唯一，需要明确 AccountId。RiskEngine 的 unreflected_reservations 按 AccountId 聚合（1292–1309、2157–2174），因此统一 CTP account 是原生共享资金的自然边界。[SimulatedExchange](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/backtest/src/exchange.rs#L550-L565) 按完整 InstrumentId 注册各合约独立 matching engine，而非按真实交易所属性；单一 CTP simulated venue 与多合约原生撮合在结构上兼容。
- 推荐身份候选：Live 和 Backtest 均用 Venue=CTP；真实 exchange 保存在 FuturesContract.exchange（MIC）及必要原生 ExchangeID；raw_symbol 为原生合约名。Symbol 在 CTP 命名空间唯一、跨历史有效、双向可逆，未核实名称冲突与郑商所短年份循环等历史身份问题前不冻结具体编码。无需为兼容而提供两种 Venue 模式或维护两套 InstrumentId。真实交易所的规则、日历、今昨仓、手续费、报单和报告关联必须使用实际交易所属性，不能用 CTP venue 代替。
- 上述结果支持统一 CTP Venue 作为优先设计，消除为底层交易所额外共享账户的需求；尚未完成真实合约身份覆盖、数据与订单消费者审查及运行验收，因此尚不覆盖 §13.4 的正式身份契约，不修改代码。单 venue 不自动解决逐日结算、浮盈可用性、保证金、RiskEngine 预留时序等经济限制。下一阶段核实符号唯一性和生命周期、MIC、原生消费者及数据迁移边界，形成身份设计终审后再决定正式变更。

#### 统一 CTP Venue：合约身份契约终审候选（2026-12-11）

固定 Nautilus revision 的 FuturesContract/OptionContract 均独立保存 id、raw_symbol、exchange(MIC)、activation_ns、expiration_ns、info；OptionContract 另有 underlying_instrument_id。InstrumentId 按最后一个点分隔 Symbol/Venue；Symbol.root/topic 对内部点有特殊处理，不随意增加点分隔市场后缀。Cache 按完整 InstrumentId 保存定义、按 Venue 过滤；统一 Venue 后原生 venue 查询代表 CTP 全部合约，真实交易所筛选使用 Instrument.exchange。参考 IB symbology 1292–1346 的期货年份解析，不机械复制其月份字母格式。

推荐候选：
- Live/Replay/Backtest 使用同一个 Venue=CTP 与同一套 InstrumentId；真实交易所是合约属性，客户端/账户按 CTP 接入范围组织。账户 ID 的实际 account 部分仍按真实 broker/investor/environment 作用域唯一，不要求 Live 与模拟账户编号相同。
- 普通期货 Symbol 优先保留原生品种大小写并规范为 product+YYMM；郑商所三位 YMM 依据可信 DeliveryYear/DeliveryMonth 等合约定义规范化（SR701 在2027/2037分别为 SR2701/SR3701），禁止从运行当前日期猜测历史年份。YYMM 只保证明确百年范围内的年份区分；若要求跨世纪历史，需升级身份编码。RawSymbol 保持 SDK 原文；Exchange 使用实际 ISO 10383 MIC，必要时 info 保留 CTP ExchangeID；MIC 与 SDK 枚举不是同一编码，须逐项核对。
- 外部依据：BigQuant 中国期货代码说明 https://bigquant.com/data/datasources/cn_future_instruments 与 https://v6.bigquant.com/data/datasources/cn_future_adjust_factor 明确郑商所三位代码可能跨十年复用（SR409）；这不是全市场合约唯一性证明。ISO MIC 注册机构 https://www.iso20022.org/market-identifier-codes 为 MIC 核验入口；本轮未核实六市场完整映射。
- 同一 canonical Symbol 必须唯一映射真实合约；完整合约全集、期权/组合、历史重名、原生回报缺 ExchangeID 等场景待核验。发现冲突应拒绝歧义，不静默合并；按下述用户正式裁定始终附加交易所 MIC，不动态按当前碰撞添加后缀导致历史 ID 改变。反向报单以缓存原生 Instrument 定义及实际市场为依据，不依赖从 Symbol 逆猜 SDK 字符串。
- Calendar 仍按真实 exchange/product 规则查询；CTP Venue 不替代交易所规则。DataClient/ExecutionClient/Provider/Replay 同源身份转换；BarType、订单/成交/持仓报告、费率作用域及历史目录均依赖完整 ID。旧市场后缀历史数据需要显式离线迁移或源导入时转换，保留原始数据与可追溯映射，不双发两套身份；已有测试证据按原身份版本保留。
- 终审剩余门禁：实际合约全集及跨历史身份覆盖、六市场 MIC 核验、期权/组合编码边界、原生消费者和历史迁移验证。当前为设计推荐而非正式身份变更，§13.4 尚未覆盖；不修改业务代码，不新增运行验收。若用户批准统一 CTP Venue 的领域选择，后续应一次性修订跨文档旧身份契约，而不是长期保留冲突规范。

#### 用户正式裁定：统一 CTP Venue（2026-12-11）

用户确认前述统一身份设计，现作为正式领域契约，覆盖 §13.4 及历史研究中的真实交易所 Venue、多 venue 路由及共享资金候选。Live、Replay、Backtest 一律采用 Venue=CTP；真实交易所为 Instrument 属性；单一原生模拟 CTP Venue 对应统一模拟资金账户；不增加多 Venue 兼容模式。历史源码、旧 ID 数据和测试证据保持原貌，不视为新契约的运行验收。Symbol 的 YYMM 方案、跨市场/跨历史唯一性、六所 MIC、期权与组合支持边界、历史数据迁移仍为待验证细节，用户确认身份原则不等于确认这些细节。后续统一重构 Provider/Data/Execution/Calendar 集成、报告及 Replay/Backtest 消费，不修改 Nautilus Core。账户经济、结算和风险校验尚未解决的限制不因 Venue 统一而消失。此次仅文档裁定，无代码修改及运行验证。

#### 用户正式裁定：InstrumentId 市场限定编码（2026-12-11）

InstrumentId 固定格式 `<NormalizedContract>-<ExchangeMIC>.CTP`，Symbol 固定为 `<NormalizedContract>-<ExchangeMIC>`；所有合约均携带实际市场 MIC，使用连字符而非内部点，不依赖是否发生重名。Venue=CTP，Exchange 为同一真实 MIC，RawSymbol 保留 SDK 原文。 示例 SR2701-XZCE.CTP，raw_symbol=SR701（2027年1月白糖示例）。本裁定覆盖此前仅在发现重名后才决定市场限定编码的候选，以及不含市场限定的 ID 示例。

锁定源码 [InstrumentId::from_str](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/identifiers/instrument_id.rs#L148-L204) 按最后一个点解析；[Symbol](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/identifiers/symbol.rs#L95-L129) 内部点触发 composite/root/topic 语义， [Switchboard](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/msgbus/switchboard.rs#L629-L678) 的部分 order book 订阅使用 symbol.topic()，同 root 会产生相同通配模式。因此选择连字符，避免主动引入该语义；不是对所有消费者已运行通过的声明。

验收：ID parse/display roundtrip、symbol 非 composite 且 topic 精确、不同 MIC 同名合约不合并、SDK 原生身份反向转换、CZCE 十年周期区分、BarType/行情订阅/订单与报告/历史数据一致性、单 CTP venue 回测资金共享。MIC 全表、NormalizedContract 年份规范化细节、期权/组合、历史迁移仍待验证；不从 ID 字符串猜测原生报单参数。仅同步文档，不修改业务代码，不新增运行验证。

#### 六市场 MIC 与普通期货年月规范化审查（2026-12-11）

交叉核对 [国内市场 ISO 代码](https://docs.dolphindb.cn/zh/modules/MarketHoliday/release.html)、[广期所 MIC 公告转载](https://www.ccbfutures.com/main/a/20250526/73189.shtml)、[市场覆盖](https://www.onetick.com/derivatives-markets-market-data-coverage) 与 [ISO 10383 映射资料](https://docs.rs/RustQuant_iso/latest/RustQuant_iso/iso_10383/index.html)：SHFE→XSGE、DCE→XDCE、CZCE→XZCE、CFFEX→CCFX、INE→XINE、GFEX→GFEX。INE 保留 segment MIC XINE，不归并 XSGE。当前映射有交叉来源支持；未直接逐行读取 ISO 注册机构最新 CSV，验收时核对 https://www.iso20022.org/market-identifier-codes。优先复用现有 Exchange 类型提供固定双向映射，不新增 registry/配置/全局缓存。

[CTP 6.7.11 OnRspQryInstrument 文档镜像](https://ctp.madongdong.com/6.7.11_API/JYJK/CTHOSTFTDCTRADERSPI/ONRSPQRYINSTRUMENT.html) 明确 InstrumentID、ExchangeID、ProductID、DeliveryYear、DeliveryMonth、ProductClass、ExpireDate、OpenDate；DeliveryYear/Month 取自交易所。普通期货候选：用可信 ProductID + DeliveryYear 的末两位 + 两位 DeliveryMonth 生成 NormalizedContract，保留品种原始大小写；再附加 -MIC.CTP。校验 ProductClass、实际 Exchange、年份与月份合法性、原生代码与交割年月一致性；不将 ExpireDate 年月直接当交割年月，不从当前日期推断 CZCE 十年归属，不将缺失/矛盾定义猜成有效身份。YYMM 仍需明确支持的百年历史范围，超出不得静默合并；期权/组合不套普通期货公式。原生报单和订阅依可信定义 raw_symbol/ExchangeID，历史记录缺失定义时显式失败或要求可信补充。示例 SR701 + DeliveryYear=2027 + DeliveryMonth=1 -> SR2701-XZCE.CTP；2037 -> SR3701-XZCE.CTP。

当前源码/API 文档及公开市场资料审查，无真实合约全集字段级验证。既有 TTS 880 普通期货历史验收不能自动视为新规范通过。后续用完整实际定义验证 canonical ID 唯一性、字段一致性、历史重复、SDK roundtrip、消息路由、旧数据迁移及单 venue 回测。待补证后冻结 NormalizedContract 细节；已批准的 -MIC.CTP 格式不再讨论。未修改业务代码。

#### 身份剩余门禁集中审查（2026-12-11）

- ISO 注册机构 https://www.iso20022.org/market-identifier-codes 显示 2026-11-09 发布、11-23 生效，下一期12-14；原始 CSV/PDF 获取失败，六市场映射仍为交叉来源支持，不能标为注册表逐行核验通过。
- 公开真实静态数据 https://bigquant.com/data/datasources/cn_future_static_data 显示 AP610/AP611/AP612/AP701/AP703 的 DeliveryYear/Month 分别为 2026/10、11、12、2027/1、3，zn2705–2709 为2027/5–9，支持标准年月转换。早期第三方 CTP 接入记录 https://www.youquant.com/digest-topic/535 与 https://www.youquant.com/user-guide/回测系统/自定义数据源/自定义数据源范例 存在 DeliveryYear=1701/1501 的异常样例；不是当前 SDK 实测，不得对异常值盲目取模。普通期货身份须校验完整交割年、合法月份、原生代码及品种一致性。建议明确支持2000–2099的历史交割年份范围（本轮设计建议，非已批准的跨世纪契约）。
- 通过完整 Git tree（truncated=false）审查现有 WH6 历史目录：18 个六所合约目录，按数据集日期、市场与大小写规则生成迁移候选，18 个不同 canonical ID，无冲突。此仅目录级检查，不是原生合约定义验证：
  - test_data/wh6/2026-12-05/CFFEX/if2612 → IF2612-CCFX.CTP
  - test_data/wh6/2026-12-05/CFFEX/t2612 → T2612-CCFX.CTP
  - test_data/wh6/2026-12-05/CFFEX/t2703 → T2703-CCFX.CTP
  - test_data/wh6/2026-12-05/CZCE/ap701 → AP2701-XZCE.CTP
  - test_data/wh6/2026-12-05/CZCE/sr701 → SR2701-XZCE.CTP
  - test_data/wh6/2026-12-05/DCE/jd2701 → jd2701-XDCE.CTP
  - test_data/wh6/2026-12-05/DCE/m2701 → m2701-XDCE.CTP
  - test_data/wh6/2026-12-05/GFEX/lc2701 → lc2701-GFEX.CTP
  - test_data/wh6/2026-12-05/GFEX/si2701 → si2701-GFEX.CTP
  - test_data/wh6/2026-12-05/INE/nr2701 → nr2701-XINE.CTP
  - test_data/wh6/2026-12-05/INE/sc2701 → sc2701-XINE.CTP
  - test_data/wh6/2026-12-05/SHFE/ag2702 → ag2702-XSGE.CTP
  - test_data/wh6/2026-12-05/SHFE/bu2701 → bu2701-XSGE.CTP
  - test_data/wh6/2026-12-05/SHFE/cu2701 → cu2701-XSGE.CTP
  - test_data/wh6/2026-12-05/SHFE/rb2701 → rb2701-XSGE.CTP
  - test_data/wh6/2026-12-06/DCE/jd2709 → jd2709-XDCE.CTP
  - test_data/wh6/2026-12-06/DCE/y2709 → y2709-XDCE.CTP
  - test_data/wh6/2026-12-06/SHFE/rb2709 → rb2709-XSGE.CTP
- [真实捕获](../../test_data/shfe_rb2701.json) 不含 DeliveryYear/DeliveryMonth；[capture loader](../../examples/support/instrument_capture.rs) 仍按 id.symbol 与 InstrumentID、id.venue 与 ExchangeID 匹配；[integration tests](../../tests/integration/instruments.rs) 仍断言旧 ID/Exchange。原先880期货的统计不包含可供本轮检查的完整字段级定义全集，不能作为新编码通过证据。捕获字段扩展、权威合约定义迁移及 native 查询/回报反向匹配须在实施时统一修改；禁止把缺失年月补为猜测值。
- WH6 使用小写 if2612/ap701/sr701 等，与 SDK 原生品种大小写不同。迁移必须以源数据实际身份、可信定义及历史日期共同核对，目录映射仅候选，保留原始数据，不直接重命名原件，不用运行日期猜郑商所年份。先生成显式映射、验证一对一关系及行数/时间/价格/数量不变，再导入 canonical ID 的新数据；旧 Cache 中订单/成交/持仓不可仅改字符串，涉及在途或未平仓时须有明确停机恢复与历史身份计划。
- 关闭静态设计研究的范围：统一 Venue、固定 -MIC.CTP 格式、原生 Symbol 非 composite、真实 Exchange 属性、单模拟账户的结构依据已经明确，不继续引入新抽象。剩余验收一次列全：ISO 原始表六项核对；两 SDK 完整 instrument capture 含年月字段；全集逐行 canonical/反向映射/冲突拒绝；历史样本迁移与内容守恒；原生解析/BarType/精确订阅/订单报告/恢复及单 CTP venue 两市场资金竞争运行测试。普通期货为当前支持范围；期权/组合/TAS 不套普通期货公式、不静默丢弃账户风险。当前未实现新身份契约，不能在无新代码和本地/柜台运行证据情况下宣称这些验收通过。此轮仅文档，不修改生产代码。

#### 保证金领域映射及回测能力边界（2026-12-11）

身份设计已结束：Symbol 为统一规范化标识，RawSymbol 为交易所原生标识，Exchange 为实际市场属性；异常字段及历史迁移归实施校验，不再作为领域未决问题。

锁定 Nautilus [MarginModel](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/accounts/margin_model.rs#L28-L65) 明确 initial(order)/maintenance(position)；[MarginAccount](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/accounts/margin.rs#L550-L715) 累加两者作为计算型账户资金占用（上限 clamp），账户级和合约级条目均累加。[RiskEngine](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/risk/src/engine/mod.rs#L2633-L2735) 新开仓要求调用 MarginModel 的 initial，与 Free 扣除未反映预留后比较，不以 reported MarginBalance.initial 代替新订单计算。[Backtest liquidation](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/backtest/src/exchange.rs#L1972-L2076) 则使用 maintenance 作强平比例分母，不能据此宣称国内强平规则一致。

Live 推荐映射：账户级 MarginBalance(None, CNY) initial=FrozenMargin、maintenance=CurrMargin，分别为委托冻结与持仓占用；使用柜台投资者实际占用，不用 ExchangeMargin 代替客户保证金，不同时发布重叠账户/合约级保证金。冻结手续费、冻结资金不是保证金；保留原生字段。此为基于原生计算职责的推荐映射，待用户确认及样本验证，不能把 CurrMargin 宣称为所有强平阈值。Reported account 保留柜台余额与保证金，不本地重算；余额总额/权益问题仍按前述独立审查。TqSdk 文档 https://doc.shinnytech.com/tqsdk/latest/reference/tqsdk.objs.html 说明 ctp_available 与 ctp_balance 扣除保证金及冻结费用、权利金的关系，支持普通期货资金分配方向；特殊资产及账户范围仍需核对，不能仅凭公式推导全账户。

CTP 技术开发指南公开镜像 https://github.com/ctp-api/CTP-Quantitative-Trading/blob/main/CTP%20Client%20Development%20Guide.md 第3章说明昨仓/今仓保证金价格基准、MarginPriceType、单向大边以及中金所跨品种大边。社区说明 https://www.vnpy.com/forum/topic/7685-ctpjie-kou-zhi-bao-zheng-jin-de-ji-suan-yu-you-hui?page=1 补充方向与价格规则；国联期货 https://www.glqh.com/cjwt/41364.jhtml 客户风险度为占用保证金/权益。资料不代表当前 SimNow 或任意生产账户具体参数已经核实。Backtest 必须区分客户保证金率与交易所保证金率，支持按金额/手数计算 M=q*(p*m*r_money+r_lot)，价格基准按实际规则；原生 MarginModel 没有 side、offset、TradingDay、账户与其他持仓上下文，无法仅凭该接口一般性表达方向差异、今昨仓价格基准、跨品种抵扣和冻结手续费。不能暗中用保守近似冒充完全一致，不能因为有缺口就新增完整保证金引擎；先明确对称费率、统一价格基准、无抵扣条件下的原生复用范围，然后对实际不满足的场景选择最小接入或明确能力限制。下一步审查原生计算型账户是否在成交/价格变化/日结前后正确生成资金状态及可用浮盈规则；无业务代码修改、无运行验证。

#### 原生计算型期货账户：净仓保证金与浮盈资金边界（2026-12-11）

固定 Nautilus revision 663695d39621a249858e2e05c64b1e2035d5b803：
- [MarginAccount::calculate_pnls](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/accounts/margin.rs#L833-L905) 对普通期货按成交/Position 计算已实现 PnL，Portfolio [AccountsManager::update_balances](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/portfolio/src/manager.rs#L73-L160) 更新账户余额并扣手续费；持仓期间原生权益为 total + lifecycle unrealized。日结不能作为额外收益直接加到 calculated total，否则重复计量且未来平仓再次结转累计 PnL。
- **新增关键源码事实**：[AccountsManager::update_positions_in_place](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/portfolio/src/manager.rs#L240-L298) 将同账户同合约多个 Position 按时间折叠为净数量与净开仓均价，再以 abs(net_qty) 和 net_avg_px 调用 maintenance model；净量0时不计算正持仓保证金。双向等量持仓在国内期货单向大边仍占一侧保证金，而非净仓0；即便自定义 MarginModel 也无法通过零净量未调用的路径纠正。这是原生 calculated 模式的实质能力限制，不等于禁止策略 Hedging 或真实双向持仓。
- [Portfolio::update_instrument_id](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/portfolio/src/portfolio.rs#L3610-L3640) 行情到达使 unrealized cache 失效，但 initialized 或非 pending 时提前返回，不在正常行情路径持续重算余额/保证金；pending 重算也使用净开仓均价。原生普通期货 Free 不随浮盈浮亏按 CTP 规则变化；RiskEngine 使用 Free，不以 equity 替代。Calculated margin 的锁定上限又可能隐藏正 total 下的负可用资金。
- 数学反例（假设无费用/冻结、单向一手、开仓3000、乘数10、保证金10%、初始100000，保证金基准固定开仓价）：mark3100，原生 T100000 L3000 F97000 E101000；若 CTP 浮盈可用，F98000，实际占用仍3000；若 mark2900 且浮亏扣可用，F96000，原生仍97000。日结3100后实际权益仍101000，若结转现金使 T101000，原生 Position U1000 导致 E102000。若同时平仓3200又按原生累计收益2000入账，则重复1000。即使保证金固定、无抵扣，仍无法同时满足原生 E、F、L 的全部语义。
- 设计结论：优先复用原生 Position/撮合/费用/订单；Calculated 模式只对明确限制的近似回测成立，不作为完整 CTP 经济模拟。完整报告型模拟为下一阶段优先候选：在正确事件边界生成标准 AccountState，不新增独立 Account/Portfolio/OMS；必须明确模拟经济事实与原生余额/权益语义冲突、最小结算基准与手续费/保证金事实来源、同时间戳风险预留。冻结账户不是完整解决方案；仍须验证事件时序与原生强平等能力边界。未批准具体余额公式、未改代码、未运行验证。

#### Calculated 与 Reported 账户所有权互斥：设计纠偏（2026-12-11）

用户指出不得混淆两种账户模式。固定 revision 的 [Accounting 指南](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/concepts/accounting.md#L73-L95) 与 [订单更新](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/portfolio/src/portfolio.rs#L3800-L3860)、[持仓更新](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/portfolio/src/portfolio.rs#L4195-L4265)、[pending 账户更新](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/portfolio/src/portfolio.rs#L3700-L3735) 明确：同一普通 MarginAccount 的 calculate_account_state true/false 互斥决定自动账户状态维护；false 时订单驱动余额/手续费及初始保证金计算、持仓驱动 maintenance 重算、pending 行情账户重算跳过。MarginAccount::apply(808–821) 仍接受并保存标准 AccountState，reported 仍维护原生订单/Position/Portfolio PnL 与权益、RiskEngine 新单 margin 估算及 Free 检查。Reported 模式不会自动重复扣除手续费、重复平仓现金结转或按净仓重算柜台保证金。

因此，前节 calculated 的净仓/逐日现金调整反例仅用于评价 calculated 模式，不得当作 reported 模式固有缺陷。Reported 仍存在 Portfolio equity 将 total 加 lifecycle U 的估值契约问题（与账户自动计算互斥无关）；应分别验证 reported 余额映射与风险估算，不继续讨论已跳过的 calculated 更新路径。Backtest [initialize_account](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/backtest/src/exchange.rs#L2310-L2350) 以 calculate_account_state=!frozen_account 配置计算所有权；frozen=true 只是停止部分原生更新，并非自动获得模拟柜台报告，需验证标准 AccountState 发布来源、更新时序及其他 frozen 限制。Live 以真实报告为权威；若 Backtest 选择 reported，则模拟报告为账户资金状态唯一写入事实来源，原生 Position 仍负责交易生命周期经济结果。不得同时执行两套账户状态维护。尚不据此冻结 Backtest 模式或具体余额公式；本轮仅源码核对与设计文档纠偏，无运行验证、无业务代码修改。

#### Reported Account 的资金投影优先级及回测接入决策候选（2026-12-11）

在用户纠正计算所有权后，不再把 calculated 的更新行为引入 reported 设计。锁定源码再次确认 [Portfolio::calculate_snapshot_equity](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/portfolio/src/portfolio.rs#L1154-L1171) 对 reported margin 仍将全部 lifecycle unrealized 加入 total；[官方文档](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/concepts/portfolio.md#L135-L169) 明示 reported equity 可不同于 venue equity。例：真实权益120000、生命周期浮盈20000、真实占用10000、Available110000。若要求原生权益正确，则 T100000、F110000、L-10000，不符合资金语义；若保留真实 F110000、L10000、T120000，原生权益140000。无一般性三字段映射可同时保证两套语义，无需再反复搜索余额公式。

推荐决策（未代用户批准）：标准 AccountBalance 首先忠实表达账户资金使用状态，F=Available、L=已证明互斥的实际资金占用、T=F+L；不把负 locked、虚假保留或余额 clamp 当作解决方案。普通期货 L 候选 CurrMargin+FrozenMargin+FrozenCommission+FrozenCash，具体账户数据契约需样本验证；如范围不完整，不能伪造完整资金状态。使用 new_checked 及显式 L>=0 校验保留真实负 Free（derived constructors 会 clamp）。真实柜台 Balance/PositionProfit/CloseProfit 等原生经济事实保留在标准 AccountState.info（已核实字段支持），不新增 Account/Portfolio 或账本；明确柜台权益读取与原生 Portfolio.equity 的区别，后者不宣称与柜台一致。若要求原生 equity() 本身在全部场景一致，则当前约束下不可满足，需上游提供 reported valuation 语义扩展；不得擅自降低用户要求。日级统计使用真实账户权益与现金流事实、TradingDay 标签，调用原生 statistic 的 returns 接口，不能使用有重复计量的原生权益曲线冒充一致。无独立持仓生命周期计算。

Backtest 若要求相同 CTP 资金语义，采用 reported 状态来源的方向；[BacktestExecutionClient::generate_account_state](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/backtest/src/execution_client.rs#L190-L204) 已使用标准 Portfolio.update_account endpoint；[process_modules](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/backtest/src/exchange.rs#L1794-L1818) frozen=true 时直接跳过，因此不能建议 frozen + SimulationModule 作为已可用路径。优先验证标准 actor/event handler 是否能在风险检查前发布完整 AccountState，特别是同时间戳多次成交与后续订单；此前已确定仅 timestamp 尾部更新不足。模拟输入为原生订单/Position/行情、交易日历、权威日结价及柜台经济规则；只补足日结基准、原生状态不能推导的必要事实，不复制 OMS。此轮不冻结模拟接入实现，不修改业务代码、未运行测试。下一步集中验证事件发布时序、风险预留释放与最小模拟资金投影；如原生公开接口不能满足则明确限制。

#### Reported 回测账户：标准事件接入与时序门禁（2026-12-11）

锁定源码确认 [ExecutionEngine 普通成交](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/engine/mod.rs#L3380-L3439) 先 update_cached_order、handle_order_fill，再 publish_order_event、publish_position_events；[订单发布](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/engine/mod.rs#L4370-L4408) 同一订单事件分别发布策略主题和类别/合约主题。推荐只订阅 events.order.* 的一个主题族，避免重复消费，不以 PositionEvent 代替全部订单事件（接受、撤销、修改也会影响冻结）。[TypedRouter](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/msgbus/typed_router.rs#L38-L67) 高 priority 优先；[MessageBus](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/msgbus/mod.rs#L109-L113) 支持释放借用后重入发布；[Portfolio.update_account](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/portfolio/src/portfolio.rs#L4699-L4757) 同步应用 AccountState 后发布账户事件，按 event_id 避免重复应用。可采用一个同步高优先级 typed handler 读取 Cache 中已更新的原生 Order/Position，生成完整标准账户报告，释放所有 Cache/内部状态借用后调用标准 endpoint，不直接写 Cache。普通 Actor 延迟 callback 是否满足同样时序需实证，不把 priority 当作运行通过。只处理所属模拟账户，排除初始化/未受理等无经济变化的事件，不能重复入账 fill/restate/void；失败不得继续用旧资金执行。

[Backtest drain_exec_client_events](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/backtest/src/engine.rs#L2572-L2590) 逐个交付执行事件并 drain callbacks；[settle_venues/drain_command_queues](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/backtest/src/engine.rs#L2436-L2525) 同时间戳内循环执行 fill-triggered commands，timestamp 尾部 module 更新太晚。[Risk Reservation](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/risk/src/engine/mod.rs#L2030-L2060) 在 order open/closed 时释放本地预留，依赖新 AccountState 已反映实际冻结/释放。反例 F=10000，首单占用6000，接受后真实F=4000；下一单6000若读旧F会错误通过。反之若新F已扣冻结而本地 reservation 未释放会重复扣减。必须以真实 BacktestEngine 验证。

行情路径 [replay_data_row](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/backtest/src/engine.rs#L1098-L1148) 先 route exchange，再 DataEngine，再 drain callbacks/commands/settle；行情高优先级 handler 为资金投影候选，但需核对撮合已排队而尚未交付的成交、价格缓存可见性、策略行情回调和定时器顺序。不能仅证明订单事件正确就宣称全部时序正确。结算依据真实可用时间及 TradingDay，不以自然日零点或最后 bar 强行发布。

最小实施候选为一个回测账户状态生产组件（内部同步订阅及日历/价格输入），不创建独立 Account/Portfolio/OMS，不通过 frozen SimulationModule::process，不改变原生撮合。验收统一覆盖：启动初始报告；订单接受后连续资金竞争；部分/全部成交后立即新单；撤销/拒绝/改单；同时间戳多合约/多策略；市场涨跌后策略立即报单；结算后首单；重复/更正事件；AccountState.info 与资金一致；无 RefCell 重入错误、无陈旧报告覆盖、无漏扣/双扣。未完成运行验证，资金映射最终取舍仍待裁定；本轮仅静态接入设计与文档更新，无业务代码修改。

#### 模拟 Reported Account 的最小经济事实与日结基准（2026-12-11）

普通线性人民币期货、无特殊资产/权利金、完整交易历史、相同估值/费用条件下，E=B0+净出入金+累计生命周期净已实现PnL+当前未实现PnL，逐日结算是收益归属与资金使用基准变化，不改变累计权益。复用 [Portfolio::realized_pnls/realized_pnl_for_account](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/portfolio/src/portfolio.rs#L686-L832) 的账户范围原生聚合，含 position snapshot 去重/历史周期计算（同文件2894–3195）；不可简单求和当前 open Position，亦不可假设 purge 后累计收益仍完整（realized_pnls 先枚举当前 cache positions）。原生 realized 净值已含费用，不再扣一次。需确保完整历史保留或使用最小累计已结经济标量，未实证前不新增历史账本；直接同步订单 handler 不应为调用 Portfolio 而持有冲突借用，具体读法须运行验证。

日结公式及今昨仓成本依据：[中金财富期货](https://www.ciccfutures.com.cn/cjwt_8.jhtml)、[平安期货](https://futures.pingan.com/service/settlement-inquiries.shtml)、[中银国际期货](https://www.bocifco.com.cn/newsinfo.aspx?cid=3&id=42144)。仅账户日盈亏可由 E(t)-E(prev settlement)-日内净出入金推导，无须逐笔日结账本。仅当可用资金规则需要分别处理日内平仓与持仓盈亏时，才须获取这两个量。对普通线性期货，按实际今昨桶及真实平仓分配计算日内未实现 U_d：今仓以其开仓成本，昨仓以昨结算价；日内已实现净收益 R_d=E(t)-E(prev)-日内净出入金-U_d；如需要柜台毛平仓盈亏再加回当日费用（须独立证实来源）。若按方向/逐仓选择性计入盈亏，不能用账户净 U_d 代替规则所需粒度。原生 Position.events、avg_px_open、quantity、commissions 等是事实来源，但单一 avg_px_open 不能区分今昨成本，且原生净仓/策略归属不一定等于柜台开平分配；复用执行已需要的真实今昨库存语义，缺少的仅补足成本/结算事实，不复制 Position/OMS。

最小状态：当前 TradingDay、上次结算权益基准、有效昨结算价（每持仓合约）、规则/费率版本及原生数据不能推导的今昨分配事实；B0/出入金等作为输入，按需要保存，不先设计新对象。日结须以实际可知结算价和时间更新基准；不能用自然日或最后bar代替。保证金、冻结、可用资金仍按真实规则计算而非从生命周期盈亏直接推定；Algorithm 与 AvailIncludeCloseProfit 独立，见 https://documentation.help/CTP-API-cn/ONRSPQRYBROKERTRADINGPARAMS.html；实际柜台参数及作用粒度未验证，不冻结默认规则。原生 AccountState.info 可承载真实权益和日结字段，账户余额映射/原生 equity 冲突仍待用户裁定。此轮静态设计及文档更新，无业务代码、运行测试。

#### 研究范围收敛：Backtest 专题延期（2026-12-11）

用户确认当前关注领域及架构可行性，不继续展开 Backtest 具体模拟细节，后续另行专题研究。统一 CTP Venue、统一合约身份、Reported Account 的互斥计算所有权、标准 AccountState 报告入口、原生订单/持仓/风险消费及交易日与事件时间分离的结构依据已明确。Backtest 具备原生 reported 状态接入的静态候选路径；这不等于已通过端到端运行验收，也不代表原生 Portfolio.equity 在所有柜台资金口径下一致。既有余额/权益数学反例保留为明确兼容边界，Live 的具体资金映射仍须按柜台事实及 Nautilus 契约确认。Backtest 的保证金、浮盈可用性、今昨成本、日结、事件时序、历史数据及交易日统计细节归后续专题，不再阻塞当前 Live Adapter 设计，不提前增加模拟账户组件或修改 Core。本次仅记录研究范围裁定，无业务代码或运行测试。

#### Live R1 账户报告契约收敛（2026-12-11）

Backtest 模拟专题已延期，本节仅 Live。柜台是资金、日结、实际保证金及可用资金的权威来源，Adapter 不重新计算柜台资金、不按自然日重置账户、不维护独立账本。CTP [OnRspQryTradingAccount](https://documentation.help/CTP-API-cn/ONRSPQRYTRADINGACCOUNT.html) 提供 Balance、Available、CurrMargin、FrozenMargin、FrozenCommission、FrozenCash、PositionProfit、CloseProfit、Commission、PreBalance、TradingDay 等；[TqSdk 字段文档](https://doc.shinnytech.com/tqsdk/latest/reference/tqsdk.objs.html) 支持普通期货资金与冻结分类，但不证明全部生产柜台口径。此次 CTP 6.7.11 镜像正文获取失败，不能宣称新 ABI 逐字段核验完成。

推荐正式采用 Margin/Reported（calculate_account_state=false，AccountState.is_reported=true），F=Available，L=实际资金占用（普通期货候选 CurrMargin+FrozenMargin+FrozenCommission+FrozenCash，须确认互斥完整性），T=F+L，账户级 MarginBalance(None) initial=FrozenMargin、maintenance=CurrMargin，保留必要柜台原始经济字段于 AccountState.info；不得重复报告同一保证金或使用 derived clamp 隐藏真实负 Free。原生 Portfolio equity 与柜台 Balance 的普遍一致性限制见前述反例；不为追求该值而伪造资金占用。此映射优先级及具体字段公式仍待用户确认，不覆盖 §13.4 的历史有限样本验收或冒充已批准最终映射。用户批准后应统一修订 §13.4/13.15 等正式条款，旧证据保持原貌。

报告生命周期复用既有标准 query_account、Native 请求/回调、AccountState 和 ExecutionEventEmitter/Portfolio 入口；启动和重连先获得当前代完整权威账户报告，账户/币种/业务范围/TradingDay/终止回报核验后发布；真实回报触发按现有查询流控及时刷新，合并重复刷新需求，不每笔阻塞查询，不为尚未取得的柜台报告虚构增量。查询返回时间不是柜台原子切面，过期代次/明显较旧报告不覆盖新事实。正常盘间断线不是自然日结算事件。账户报告时效与订单/成交事实分别判断，真实成交不因资金查询失败丢弃；不得以陈旧报告宣称账户资金最新。RiskEngine 使用 reported Free 与原生预留、仍计算新单初始保证金；柜台最终决定受理，原生预留在 open/closed 时释放，报告滞后导致的资金检查缺口须实证并作为新开仓准入边界，不能默认重新建影子资金账本。撤单及真实减仓不因缺少新开仓资金信息一律阻断，仍满足原生身份和数量等必要条件。后续 R1 验收集中核对正/负浮盈、资金不足、冻结/撤销、成交、跨 TradingDay 重连、迟到报告、账户级保证金及风险消费；不继续研究模拟算法。本轮无业务代码修改、无运行测试。

#### 用户正式裁定：Live Account 领域契约结束（2026-12-11）

用户确认上一节账户资金映射原则：优先忠实表达真实资金使用状态，Free=Available、Locked=实际资金占用、Total=Free+Locked；账户级 MarginBalance initial=FrozenMargin、maintenance=CurrMargin，柜台权益及必要原始事实保留在 AccountState.info。已将 §13.4、§13.15 Account/route 正式条款同步，覆盖此前 Balance-PositionProfit 优先映射及保证金映射候选；历史样本与研究记录不改。具体 Locked 字段组成、异常账户范围、负可用资金、报告时效及风险消费属于实施验收，不再重开账户领域设计。原生 Portfolio Equity 的已知限制明确接受为兼容性边界，不宣称全部经济指标已经通过实盘验收。Backtest 具体模拟继续延期至专题，回归 R1–R5 Execution 重构主线。不修改 Core、业务代码或历史测试结果，本次仅文档裁定。


### 13.21 R1–R5 整体实施复审（2026-12-11）

基准 main `de4a81958b819130e4f359425ece19d1d1eaaf48`；锁定 Nautilus `663695d39621a249858e2e05c64b1e2035d5b803`。本节是依据既有批准契约的实施收敛，不扩大真实交易权限，不替代 R1–R5 运行门禁。

**保留**：统一 CTP venue 与 RawSymbol；reported account 与标准 AccountState；Core Order/Position/Portfolio/dispatch index；显式 Offset、纯分配函数、独立标准 Order/OrderList；标准 Reports/Reconciliation；原生 CustomData/Cache 消费。读侧观测不是发送许可，不要求两个事件通道原子同步。

**不得直接扩展当前隔离 Dispatch 为生产 OMS**。它保留所有 Tracked 及 TradeSnapshot，MAX_ORDERS=4096 是整个代次累计接管上限而非活动单上限；没有安全的终态退休路径。publish_availability 对每个合约/方向/桶重新扫描全部历史，且每次相关变化发布整个账户向量；锁定 CacheConfig 默认 data_capacity=10000（每 DataType 历史），因此标准 Cache 的复用本身不证明内存/吞吐合理。当前代码只作为有限隔离场景的实现候选，不是最终性能方案。不得仅增大上限、定时清空去重记录或把扫描分散到其他模块。

**现行 R2/R3 收敛顺序（2026-12-12 修订，替代以全批一致性为目标的旧顺序）**：

1. 从标准 OrderStatusReport、FillReport、PositionStatusReport 及其消费者需要的事实出发，复用标准采集与对账机制。按报告自身 scope、时效、身份及表达能力核验原生事实；有效差异交给 Core。必要物理库存投影可以共享原生采集，但不得以库存基准可安装或 Core 已匹配作为所有报告生成条件。查询完成不是原子快照，覆盖不足不伪装完整。
2. 原生物理投影仅维护 Nautilus 不表达的方向/今昨数量和有效占用及覆盖状态；同基准下真实原生成交增量更新，与 Core 成交归属和手续费是否已计算独立。优先采用四个整手数量及必要占用事实，不重复构建逻辑 Position/资金或标准订单状态。活动原生关联、未决发送、终态未覆盖成交的保留周期由实际证据决定；历史去重不得随订单终态任意丢弃。无可信回收边界时明确阻断，不假设 TTL。
3. 查询与实时回报复用原生事实核验及投影规则：当前 QueryOrder 可经 Core 确认撤单，但 Dispatch 不消费同一权威查询终态，物理占用只能保守保留。不能依靠 Core filled_qty 或 synthetic fills 修复物理库存。先解决共同事实入口和覆盖，再开放非空发送；不另建一般对账引擎。
4. 策略消费保留 DataEngine / Cache 原生机制，评估按账户+合约的数据粒度与失效传播，避免整账户历史重复复制；只发布相关变化，区分未知与零、保留真实交易日。账户专属 topic 不是权限机制，须实际验证宿主外部 egress/recording 过滤；未验证不得宣称私有数据隔离。最终粒度用真实样本与内存/延迟基准决定。
5. R4 复用 LiveNode 生命周期与标准恢复机制；当前只读重连与隔离执行故障退出是临时安全门禁。已发且结果不明的委托保持未决；明确未消费、未发送的排队命令必须经标准事件失败。真实市场停开盘约束不导出 24h 连接调度器。R5 增加长时/多合约/活动单与历史规模分离的验收。

源码依据：[Core Cache handoff](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/cache/mod.rs#L6484-L6522)、[DataEngine custom cache](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/data/src/engine/dispatch.rs)、[CacheConfig](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/cache/config.rs)、[IB order updates](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/interactive_brokers/src/execution/updates.rs)（实际 native order tracking/finished group archive，仅参考原生身份生命周期，不能推导 CTP 安全退休规则）。修复明确的 EventSender import 与执行故障的未发送队列收尾。未运行本地 Cargo 或原生回归，生产仍禁用。

**首个共同事实入口**：live SPI fill 与 query trade 复用 `trade_fact` 的原生身份、方向、开平、真实价格/限价、数量与日历时间校验；query 临时索引核对每笔 trade 的原生委托及全批累计成交守恒，拒绝重复、孤儿、缺失或超量，不再为查询和实时分别设计成交转换。此步骤不推断手续费、策略归属或历史完整性；现有非空恢复门禁不变。下一步由同一 coverage 验证物理持仓、明细及活动平仓占用。

**物理基准验证候选**：`inventory::validate_baseline` 在同一批已通过 order/trade 守恒校验的 coverage 上处理 SHFE 物理仓。PositionDate 为分桶事实，TodayPosition 与 Position 交叉核对；明细 Volume 汇总为方向 gross，当前交易日买/卖开与显式平今的净增量核对今仓。OpenDate 只用于日历合法性及明细身份，不直接推导今昨。活动显式平仓余量与对应冻结字段相等，只扣一次；未知/负数/重复/不一致拒绝。空 SpecPosiType 仅限同批唯一真实普通开仓成交证据匹配，非通用默认。历史实收 SHFE 多头今仓证据为 [016](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-close-freeze.md)，短头和昨仓仍需独立柜台验证。暂不安装基准、不开放非空执行；与标准 PositionStatusReport 的经济及 gross 收敛需继续验证。避免重复生成 OrderStatusReport。

**历史实施记录：R3 已有历史只读报告候选（不是目标契约，须重构）**：锁定 Core [manager.rs 1737–1810](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L1737-L1810) 与 4567–4630 无 venue_position_id 的启动路径按净量比较。只对无双向敞口且 Core gross 逐方向完全相符的合约生成标准 PositionStatusReport；不填虚构 ID 或成本。标准 FillReport 只能使用已经存在且与原生 trade 逐字段吻合的 Core OrderFilled 原始费用（含 CTP offset/TradingDay provenance），缺失/冲突/多版本/未知费用拒绝；不以当前费率回算历史，不把 Core PositionId 用作 venue ID。已有确认身份订单可携带实际 fills，未归属经济订单仍阻断。原生全批和 Core 当前日成交反向核验，避免以缺行回滚历史。此为只读匹配已有历史的有限候选，不证明历史成本、未知成交恢复或生产放行；隔离 worker 空仓门禁不变。待本地运行验证原生 Core 去重及无经济变化。

**实时物理投影实施**：同一 worker 持有每合约四个整手 quantity/reserved，预占、真实成交、确证终态释放按 §13.16 checked delta 原子更新对应桶。按 native Q/C/F 而非 Core filled_qty 更新，不再扫描完整历史计算可平量；原生事实先于费用与 Core 交付。任何原生观察错误使覆盖失效（含查询期间），不得继续发送。现有空基准和原生身份保留上限仍在，非空安装、外部事实、原生安全退休未验。此为静态候选，待本地测试。

**CustomData 收敛**：改为 AccountId + InstrumentId 专属 DataType；每条 CloseAvailability 只表达该合约两方向四桶，普通变更只发布受影响合约，覆盖失效/恢复才遍历已知合约。保留标准 DataEngine/Cache，不重复保存最新经济快照。策略按账户与合约订阅/读取，不再采用整账户向量接口。实测 Cache 历史容量、外部转发隔离仍待验收。

**原生身份与查询收敛**：原生 local/request/venue/raw-wire 索引仅解决协议归属，不能成为 OMS。全账户 TradeId 唯一归属，原始回报保留用于重复/矛盾判断；查询撤单终态与 SPI 同走 Q-C 释放，Core 仍走标准报告/事件。不因查询缺行或回报超时虚构终态；查询冲突失效。仍无证据允许代次内任意删除原始终态及迟到成交身份，保留明确容量门禁而非 TTL。R5 必须验证长期安全退休后才扩大生产能力。

**标准 granular 报告收敛**：同一 native collector 处理 Position/Detail/Order/Trade 的串行请求、作用域及私有回报；runtime coverage 记录采集前 native activity revision，不再把正常活动永久等同于查询不可用，startup 零活动 latch 保留。标准 ExecutionReportTask 的 worker 阶段采集、Core continuation 复核及生成报告；批次失败不得返回假空。仅当前登录交易日的 venue-default 查询，无明确 start/end 历史窗口；当前支持子集需要已有可信 Core 经济历史和 gross 一致，不能据此启用一般缺失订单/持仓恢复能力。MassStatus.ts_init 使用采集前时间；不证明远端原子性。

**R4 服务周期收尾**：公开只读 client 使用现有退避和每次 LiveNode worker 最多三次重连尝试（静态保守默认值，非柜台服务时间规则，尚需目标环境验收）。连接成功更新现有 health/epoch 以便显式只读查询，不发布自动资金恢复、不重置累计预算、不启用执行；启动 mass status 只允许第一代次。隔离执行发生故障仍终止而非自行重放或构造恢复 ACK，后续由宿主标准启动处理。R3 批次报告用真实成交推导 avg_px/ts_last，校验成交在接受/终态及观察时间之间。生产日切、带仓运行恢复、目标柜台费率及结算证据仍不可由静态代码代替。

**R5 集中验收边界**：统一入口保留全部既有回归，细分历史恢复、双向 gross 兼容、非空发送、原生身份安全退休、日切、长会话性能和生产放行的阻塞/延期状态。当前候选尚未执行 Cargo 验证；本地 `bash test.sh --full` 的退出码不能替代真实柜台与 Core 应用证据。R1–R5 不标记验收完成，不扩大生产权限。发布 CloseAvailability 失败时同步撤销物理基准，禁止继续以旧基准发送。

**历史实施记录：有限非空启动（2026-12-12，待本地运行验收；仅当前隔离门禁，不是目标契约）**：同一 scoped Coverage 生成标准 MassStatus 与物理库存；仅隔离 SDK fixture 中允许已确认 Core 历史且状态、成交量、原始委托条款、显式 offset、路由及原生身份完全相符的基准安装。通过既有 worker 安装同代基准，复用已有原生索引、成交去重和今昨数量；不重放历史经济事件，不伪造发送尝试。锁定 LiveNode 在 startup reconciliation 成功后启动策略，未提供通用 post-reconciliation adapter ACK；该限制不得被解释为一般运行期恢复许可。带仓关闭及上一原生会话活动单撤销已增加离线验证候选，持久化重启、跨日和执行重连仍未验收。历史段落的空仓限制对应各自提交，不代表本次隔离候选状态。公开生产权限不变。


### 13.22 Nautilus-centric 现行实施纠偏（2026-12-12）

基线 `548b87b`，锁定 Nautilus 不变。以下问题直接来自当前实现而非 CTP 业务要求：

| 位置 | 现有局限 | 现行裁定 |
| --- | --- | --- |
| `reconciliation::project_mass_status` / `ensure_cache_covered` | 报告生成前要求 Core 现有成交量、gross 持仓及活动单已匹配 | 分离原生事实合法性、标准报告表达与覆盖、Core 对账结果；允许 Core 已有能力处理的真实差异进入标准对账。不直接移除已证双向 gross/未知费用等表达门禁。 |
| `covered_fill_report` | 已存在 Core fill 是唯一费用来源 | 原有 fill 保留原费用；对未入 Core 的真实成交研究标准接口和已批准费用政策下可证来源。无可表达费用时保留明确限制，不构造费用。 |
| `DispatchBaseline::prepare/install_baseline` | 在 mass report 返回前验证精确 Core 历史并安装隔离执行基准 | 属于隔离 fixture 的临时限制，不得升级为一般 Recovery 机制；依据公开 Core 生命周期与命令实际所需原生事实重新审查，避免完整历史镜像及重复状态机。 |
| `PhysicalInventory` / `Tracked` | 当前会话内投影、累计历史和容量限制 | 实时可平量需求保留；从 Core Order/Position/Cache 与标准事件出发，只补原生今昨和必要未同步占用/身份；先证明每个保留字段的消费需求，不默认保留全量 CTP 历史。 |
| `session` / 跨日 fixtures | 当前只读重连、隔离执行退出；测试按同日/跨日命名 | R4 只负责 Nautilus 生命周期下原生连接与失效；同日/跨日/重启是 R3 同一契约的测试输入，不新增独立跨日业务恢复。 |

实施优先级：先核查锁定 Nautilus 原生报告、覆盖/缺行语义、Core 对账的真实差异处理、外部身份注册、费用表达与应用生命周期，再按纵向最小能力重构；把现有匹配/拒绝测试分别归类为正例、能力限制或应改为真正差异处理的测试，不以保持旧测试全绿阻止纠偏。保留真实协议、身份、费用、风险及数据正确性的有效断言。生产发送继续关闭。此次修订是现行规范，不是代码已完成或运行验收声明。

### 13.23 E1–E5 现行候选契约与集中验收门禁（2026-12-12）

本节收敛 §13.22 后的实现，不修改已批准的领域、费用、账户及市场规则；历史实施记录中的四流联合查询、空仓 latch、只允许第一代、独立文件身份持久化及不刷新重连资金等描述不是当前目标或当前实现。详细实施轨迹见 [Execution Core 重建](../design/ctp-execution-core-rebuild.md)，验证结果以 [Trader checkpoint](../testing/trader-checkpoint.md) 的具体 revision 和实际运行证据为准。

| 所有权 / 消费者 | 当前实现边界 |
| --- | --- |
| Nautilus Order / Position / Portfolio / Cache | 唯一标准领域状态及持久化所有者；Adapter 不直接写 Core Cache，不重放自有经济账本 |
| 标准 Reports / ExecutionManager | 当前登录交易日独立订单、成交、持仓查询；Core continuation 完成投影与身份核验；MassStatus 统一组合原生事实；可表达的真实订单状态差异进入标准对账 |
| Native Trader session / worker | 单原生所有者、请求/原始 wire identity、回调作用域和有界 handoff；显式代次隔离、真实 release；启动前公开只读重连发布新 reported account，活动路由丢失不自行恢复交易 |
| NativeRouteSeed / Dispatch / ReportRoutes | 仅保留原生关联、命令结果及已交付事实的去重证据；无通用 Core apply ACK；NativeRouteSeed 的精确匹配为当前隔离发送限制，不是标准报告要求 |
| PhysicalInventory / CloseAvailability | 六所统一按方向表达 dated（SHFE/INE）或 total-only（DCE/CZCE/CFFEX/GFEX）物理仓和有效占用；独立 position/order 刷新及代次检查；DataEngine/Cache 标准消费；未知不等于零。六所原生字段投影为待验收候选，实际隔离发送门禁仍限既有 SHFE 样本；详见 [ExchangeRules §§12–13](../design/ctp-exchange-rules-design.md) |
| 公开 factory / config | 统一 Venue=CTP、真实市场属性及 reported account；公开 execution 只读，隔离 fee oracle 和标准发送候选仅由测试 factory 构造 |

当前仍不能宣称一般意义上的完整生产 Adapter：历史新成交缺权威费用、历史窗口/缺行覆盖未证、双向 gross 和 Core position-only synthetic correction、跨进程无原生身份的未决提交、外部经济事实、原生终态安全退休与长会话容量、多策略物理竞争、各市场实际冻结/今昨语义、经济账户实测、Backtest 经济模拟均需对应独立证据。当前 fail-closed 不是目标业务规则；未证能力不得通过虚构事实或删除断言开放。

E5-C 已增加九个历史命令场景的标准 LiveNode 对应候选，但尚未执行；旧文件身份测试仅作为待退役证据，不属于生产。先在当前提交运行双 SDK 完整离线回归，核对标准场景的原生入口次数、Core 状态/经济不变量、释放证据；再删除旧测试模块及仅服务该模块的 helper/runner，复跑同一全量入口。不可把测试文件保留解释为允许独立持久化，也不可将未验证的替代覆盖当作已完成删除条件。

集中验收使用 `git pull --ff-only origin main`、`bash test.sh --full`；记录实际 HEAD、环境、顶层及子项 status、日志及 DEFERRED 原因。无 SDK、CTP、OpenCTP、标准 Core 消费、隔离 SDK、Redis 进程恢复、Data/Calendar/Provider、历史回放及性能按现有统一 runner 的实际覆盖审查。Redis 缺失、fixture 未执行、编译失败及未验证业务一律不计 PASS。真实柜台及生产放行需要另外授权和证据。E5-D 静态收敛不等同于 E5 退出。

### 13.24 E5-E 旧身份 fixture 退役与最终回归（2026-12-12）

双 SDK 标准命令、独立进程 Redis 恢复与生命周期补测已取得替代执行证据（97dd8d3 与 dd78ca6），旧文件身份账本及其专用测试已退役。保留九个有独立价值的 SDK 协议诊断与原生回调顺序测试于 execution/tests/native_protocol.rs；不依赖独立经济状态或身份持久化。标准 LiveNode/Redis 路径不变。历史未验证业务仍显式 DEFERRED，不通过删除旧机制宣称支持任意历史成交、未知提交关联、gross 恢复或生产权限。旧部署记录不得自动删除。最后门禁为清理修订的完整本地离线回归及性能审查；目前尚无该修订的运行证据。详细见 Trader checkpoint。

### 13.25 重复连接与定向查询（2026-12-12）

- 依据[锁定的 Adapter Developer Guide](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L808-L814)，MD 的重复 connect 仅在已连接时直接成功。原 worker 恢复或退出期间返回错误，保留订阅与原生所有权，由原 worker 继续恢复。
- 单笔订单报告、QueryOrder 和包含终态的批量订单报告可复用当前代次已经证明的撤单时间。worker 仅随本次查询传递匹配记录的累计成交量与时间，核对原生身份、委托条件和插入时间，投影时复核撤单时钟、成交量及观测上界。没有证据时仍要求自然日唯一。只查活动订单无需终态时间。跨代次、重启均不继承此证据。
- GenerateFillReports 仅提供 VenueOrderId 时，从规范身份校验合约和交易日，使用该合约定义筛选原生行后再解析目标成交。显式合约必须一致。全账户查询继续验证完整范围，未知市场、未证明的费用和目标缺行仍按既有规则处理。

### 13.26 停机退订与迟到成交归属（2026-12-12）

[LiveNode 停机](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/mod.rs#L2524-L2602) 时，策略停止回调发出的退订可能晚于原生 Release 才到达客户端。[DataClientAdapter](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/data/src/client.rs#L806-L844) 依赖成功返回清除对应订阅。已丢弃订阅意图、命令通道已移除、任务组关闭且为空、原生资源槽已空闲时，MD 对有效退订按已释放处理。仍校验合约、数据类型和 Bar 周期。不得接受新订阅、跳过重新连接前的 DataEngine reset，或将该返回解释为柜台退订 ACK。活动 worker 的订阅和重连逻辑不变。

[锁定的成交去重契约](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L1615-L1628) 要求实时派发与对账路径共享成交身份。隔离 Dispatch 收到终态订单的迟到成交时，必须先核对等待订单回报的本地成交。相同市场、合约、交易日和 TradeID 若已对应不同 OrderSysID 或原始成交事实冲突，停止本代派发并失效可平量，不向 Core 发送冲突成交。已有归属一致的重放、原始手续费和标准 FillReport 规则不变。

### 13.27 活动路由失联后的显式对账与重复只读快照（2026-12-12）

锁定上游的 [LiveNode 启动对账](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/mod.rs#L927-L1058) 由 ExecutionManager 消费。运行时宿主也可以按[标准测试机制](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/testing.rs#L422-L440)请求 ExecutionEngine.generate_mass_status，随后调用 [ExecutionEngine.reconcile_execution_mass_status](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/engine/mod.rs#L1975-L2034)。后者没有启动流程的全部检查，运行时 MassStatus 也不会触发 LiveNode 重跑启动流程。Adapter 只返回报告，Cache 更新归 Core。

- 活动路由失联继续结束原 worker。宿主须处理 disconnect 暴露的原始失败，确认释放后才能显式重连并请求新快照。新的 AccountState 只表明新连接的账户观测。没有自动重新发单、自动对账或交易恢复。
- 公开只读客户端首次生成快照仍需初始证据未变，成功时安装一次路由。同代重复请求使用原路由，直接读取订单、成交、持仓，不重装路由、不清空去重记录、不重新绑定订单。隔离命令路径仍只允许一次启动安装。
- 每次快照在首个请求前记录 ts_init，三次采集及投影须处于同一连接代次和同一活动版本。之前已处理的私有活动不阻止新的只读查询。校验已有原生身份、终态、累计成交和重复成交内容，复用已证撤单时间。失联、路由故障或采集期间活动变化使本次请求失败。该检查无法证明远端快照原子性或断线区间完整性。
- 离线实证限于同一进程、同一交易日、已知交易所订单身份的未成交挂单离线撤销。跨日启动前连接恢复、历史费用缺失、未决提交和双向持仓仍遵守各自门禁。

### 13.28 断线期间的成交与已入账成交重放（2026-12-12）

同一交易日内，已知 SHFE 外部开仓挂单断线后部分成交或全部成交。重连后独立查询订单与持仓可取得累计成交量及多头数量。订单报告交给 Core 时，`requires_authoritative_fills` 要求保留未入账差额，不能仅凭累计数量推算逐笔成交。

锁定的两套 SDK 中，`ReqQryTrade` 返回的 `CThostFtdcTradeField` 提供成交编号、订单编号、价量等事实，缺少逐笔实收手续费。锁定的 [FillReport](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/reports/fill.rs#L55) 要求具体的 Money。按[上游报告失败语义](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L1334-L1356)，缺少原始费用时定向成交查询和完整快照均返回错误，不丢弃成交、不以零值、账户汇总或当前费率代填。未入账成交的自动恢复仍待逐笔权威费用来源及其与成交身份的绑定证据。

离线对照通过 ExecutionEngine.process 输入含原始费用、开平标记和交易日的测试 OrderFilled。随后两次取得完整快照，每次分别交给 Core 对账并单独重放同一 FillReport。订单累计数量、手续费、持仓数量和已实现盈亏应保持稳定。私有路由对同一成交身份且数量变化的回报返回冲突。该对照仅验证已有成交的重复处理，没有提供生产费用来源。


### 13.29 标准批量撤单与按合约撤单（2026-12-12）

基线 904d9be。现有单笔撤单已通过隔离 LiveNode 验证，但公开 trait 的 batch_cancel_orders 与 cancel_all_orders 原先无实现。锁定 Core 的 [Strategy.cancel_all_orders](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/trading/src/strategy/mod.rs)、[ExecutionEngine.handle_cancel_all_orders](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/engine/mod.rs) 和 [OKX adapter](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/okx/src/execution.rs) 表明 strategy_only=true 由 Core 展开；CancelAllOrders 自身按 execution client/account/instrument/side 而不是发起策略过滤。CTP 只从 Core Cache 选择已绑定的 venue 工作订单，不做原生账户全撤广播，不重复撤 PendingCancel，不猜测未绑定提交；Core 负责本地/模拟订单。BatchCancelOrders 校验每个原始成员的账户、策略、交易员、合约、client/venue 双向索引及重复目标；保留各自 command_id。任一成员验证失败不送任何成员，已确认身份的有效成员发送本地 CancelDenied；无证身份不伪造事件。所有合法成员占现有 worker 通道一个 slot；队列满/关闭或关闭代次时逐个拒绝未发送成员。worker 串行复用原单笔 dispatch.cancel（含 report-owned 路径），每个目标有独立原生请求与回报语义；不承诺柜台原子性、不将 ACK 当撤销、不重试不明结果，失效后不发送剩余成员。未新增 OMS、后台任务、持久账本或 Core 改动。公开交易门禁仍关闭；仅隔离测试允许发送。


### 13.30 不支持改单的标准命令结果（2026-12-13）

锁定的 [Strategy.modify_order / modify_orders](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/trading/src/strategy/mod.rs#L353-L580) 在发出命令前生成 PendingUpdate；[ExecutionEngine.handle_modify_order / handle_batch_modify_orders](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/engine/mod.rs#L2865-L2893) 的 Err 只记录日志。按[上游命令结果契约](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L1665-L1684)，确定未发送且可归属的改单，需发布带原 command_id 的 OrderModifyDenied。Core 负责消解对应 PendingUpdate，adapter 不修改订单状态。验证现有订单的 client/trader/strategy/account/instrument 及双向 venue index；不明身份只报错、不伪造事件。BatchModifyOrders 显式遍历同父作用域下的各独立 child，不以某 child 失败阻断可归属 sibling 的本地拒绝。所有改单仍不支持，不进入 worker、不发原生请求、不做 cancel-replace、不放开生产 gate。单笔/批量 LiveNode fixture 复用三笔外部挂单，断言原始 command causation、原价格及身份、Accepted 恢复、非目标不变，零 insert/action。待本地双 SDK 验证。


### 13.31 撤单身份与本地请求拒绝分离（2026-12-13）

锁定 Strategy.cancel_order / cancel_orders 在命令发出前写入 PendingCancel；ExecutionEngine.handle_cancel_order / handle_batch_cancel_orders 的 Err 只记日志。原 validate_cancel 把身份与 params 混合验证，导致身份已明但不支持参数的单笔/批量撤单未送 SDK 且未产生 CancelDenied。现在校验订单归属和双向索引后单笔非空参数明确拒绝；批量父/子非空参数使全批未发送，仍收集所有唯一且身份明确的 denial targets，保留各子 command_id，发送 CancelDenied，不能确定归属的不伪造事件。空参数等同无参数。批量拒绝交付失败不阻断后续成员尝试。原子性仅限本地未发，原生部分失败及未决结果处理不变；不更改 cancel-all 的无逐单 pending parent 语义。新增参数负例规划测试、单笔/批量 LiveNode PendingCancel → Accepted、原命令因果、零 native 请求断言。待本地验证，生产权限及手续费不变。


### 13.32 已处理业务拒绝与未发送队列收敛（2026-12-13）

§13.31 本机双 SDK 14/14 PASS，批量参数拒绝后 Core 仍记录 Err。锁定上游命令结果政策及 OKX/Bybit batch cancellation 按各成员交付 NotSent outcome；这里 Ok 仅表示处理完成。全批每个原始成员均有唯一已验证归属且本地 CancelDenied 全部成功入队时返回 Ok；缺失/重复归属、空且非法批次或事件交付失败仍 Err。不改变原生权限。复用 attempt_all 尝试所有独立未发成员并保留首个交付错误。用于 admission 拒绝、当前批次失败后尚未发送的后缀和退出队列。正常终止的 worker 关闭 mpsc admission 后以 recv 至 None 取完缓冲与已有 permit，不能将 try_recv Empty 当作终结。既有 TaskGroup 有界停机不变；原始 worker 错误仍保留。不重放已送或可能已送成员。新增确定性 permit/交付错误单测及遍历单测；未本机执行。此修正仅闭合仍在队列及显式处理失败后的后缀，外层 shutdown select 中断正在 await 的预发送费率查询/已取出批次仍需单独解决，不能宣称所有停机路径已闭合。


### 13.33 Worker 停机与异步预发送准备（2026-12-13）

§13.32 本机已通过。原 run 用 shutdown select 直接取消整个 serve，异步缺失手续费查询期间会丢掉已出队的订单和批次后缀。现在停机选择下移到 serve 的等待、只读查询/刷新和显式 prepare_submission_rates；费率准备与同步 submit 分离，前者不调用 ReqOrderInsert，后者保持原生关联/Submitted/SDK 手续的无 await 边界。submit_one 在准备取消后仅对此确定未送订单发布 OrderDenied；批次后缀逐个拒绝，不拒绝已完成 handoff 的成员。准备返回后再检查 generation、transport 和 route，关闭 admission 时不继续新发送；已开始同步 handoff 的并发停机仍属于原生未决证据，不声称全局原子停机。只读查询取消保持响应通道关闭及既有 QueryGuard 失效机制，既有 TaskGroup 停机上限不变。新增确定性 pre-send future drop 与优先停机选择单测；实际异步费率查询中断与 Core 停机事件消费仍需专项集成验证。无新任务、账本或 Core/费率算法/生产权限变更。


### 13.34 停机和混合撤单私有回报专项证据（2026-12-13）

锁定 LiveNode run_with_mode 在 finalize_stop 断开客户端后执行 drain_final_channels；不把 adapter event enqueue 当成 Core 消费证明。新增 --command-races 三个真实 LiveNode 隔离场景：commission-shutdown（原生手续费查询已进入，fixture marker 握手后主动 stop，故意不返回终结响应；原候选断言 run 成功（本机证据否定，见 §13.35）、最终 Core Denied、无 Submitted/venue/trade、零原生报撤单）；batch-cancel-rejected（第一笔柜台拒绝且在第二笔请求期间重复同一拒绝，第二笔取消并重复回报，第一笔恢复 Accepted，第二笔 Canceled）；batch-cancel-late（第一笔 immediate -1 未决，第二笔请求期间收到第一笔权威取消且重复，两笔各 Canceled 一次）。两批次保留第三笔非目标订单，检查原 PendingCancel causation、拒绝只对应第一命令、零 CancelDenied/重发。仅测试 fixture 的事件握手使用定时轮询，生产不新增等待或状态。待双 SDK 本机执行，未证明任意回报交错、批量报单停机或生产行为。


### 13.35 停机判定与最后事件排空的上游契约限制（2026-12-13）

Owner 7ed8e92 CTP 6.7.13 commission-shutdown 首次运行：查询已进入并故意不返回、Trader Release、Strategy 收到 OrderDenied(CTP shutdown before native send)，但 LiveNode 返回 Submission recovery incomplete at shutdown: unresolved client order IDs ["O-OPEN"]；原 run? 断言失败，未执行后续 cache 检查、混合撤单和 OpenCTP。锁定 663695d Core crates/live/src/node/mod.rs initiate_shutdown (2524)、finalize_stop (2555–2625) 在停止策略及 grace period 后、disconnect_clients 前截取 unresolved_submission_ids，注释明确后续 drain 不得使此次 incomplete 判定变成成功；run_with_mode 在 finalize_stop 后 drain_final_channels (1898–1901)。manager.rs 369–411 将 Denied 视为已确认，但只能在事件已应用后生效。system/src/kernel.rs stop_trader (905–915) 只停止 Trader 组件，disconnect_clients (1232) 之后才调用 Adapter disconnect；ExecutionClient 无独立的 pre-grace 停机通知。Adapter 继续保留 retain_unresolved_submissions=true、标准 emitter、现有停机时限，不添加 Core 旁路、伪造 Submitted/Denied、关闭未决保护或延长等待。专项验收改为精确断言唯一上游错误，随后独立断言最终 Core Cache 一笔 Denied、唯一原生未发拒绝、零 Submitted/venue/trade/position 与零 SDK 报撤单；测试 PASS 仅表示复现兼容性限制且拒绝正确落地，不代表 LiveNode 正常停机。真正的 clean shutdown 仍 BLOCKED：需上游在冻结判定前提供明确的停止接单/未发命令收敛及事件消费阶段，或等价标准契约；待本机双 SDK 验证最终 cache 与混合撤单。

### 13.36 Execution 主线收敛裁定（2026-12-13）

基线 `f6034a087bdf9275b1fa20f0559a7e37e48c3800`，Nautilus pin `663695d39621a249858e2e05c64b1e2035d5b803`，CTP 6.7.13 / OpenCTP 6.7.11，ctp2rs pin 不变。依据 AGENTS、§13.22、E1–E5、ExchangeRules §25–29、当前源码及本机 checkpoint。此节是余下主线优先级及边界裁定，不宣称已实施生产路径。§13.34–35 双 SDK 专项 6/6 证明所测局部命令及未发拒绝；正常停机限制保持 BLOCKED。停止将隔离 fixture 命令组合当作当前主线。

**已建立且保留：** 单一 CTP Venue/账户、Nautilus 标准 reported account、独立 granular reports、标准 Reconciliation 与 Core 持久化、标准命令/事件相关性、native callback/资源 owner、六所 canonical intent/wire 与 dated/undated close representation。Data/Calendar/Provider 冻结。历史 E1–E5 重构不再从头重做；现有报告适用范围和独立证据仍有效，不等于全量生产。

#### 当前真实断点（P0 是生产必要条件，非已发生事故）

| ID | 源码实况（基线相对路径） | 主线裁定 |
| --- | --- | --- |
| M1 原生经济事实 P0 | execution/session.rs::open_account 只在 rate_instruments 非空时执行组合 query_rate_facts；ctp_api/trader/rates.rs:327–388 组合 broker params/lookup/margin/commission 与独立缺失费率查询并存，后者仅由隔离 Dispatch::prepare_submission_rates 调用；RateFacts 有作用域、收取时点、无已证 effective interval。 | 第一优先。按 ExchangeRules §25–29 查明未请求、完整空、错误、错域、多行和有效时点区别。独立手续费取得不依赖保证金/账户诊断；保留已有配置及诊断消费契约，下一实现批次分离两类需求，不能无视 QueryGuard 失效而声称仍连接。确有原生行为证据才改变 selector/缓存/刷新；不再扩大额度数学候选。 |
| M2 生产命令所有权 P0 | factories.rs 的公开 factory 不产生 DispatchProfile；execution.rs:750–845 public generate_read_only_mass 与隔离 Coverage/InstallRoutes 两路，submit/list 检查 profile；dispatch.rs:54–105 oracle/stable/cents 仅 fixture，prepare_member:132、NativeRouteSeed::prepare:453 显式 SHFE gate。 | 不能直接把 fixture profile 暴露为生产配置。目标为一个原生 session、一个标准 report/reconciliation 流程及最小 native command association；独立附加命令约束。先消除临时匹配式 seed 作为生产命令前提；将 fixture 的注入事实限定在 test，实际生产费用来源使用与报告一致的证据契约。不能把标准报告/命令事件入队当 Core apply ACK。 |
| M3 计费/物理约束 P0 | common/exchange_rules.rs 和 execution/inventory.rs 支持 dated/undated；routing.rs:102–108 生产 activation 的 commission_quotas 空，:706–757 仅证实额度或金额等价才可计费。现有本地 typed 路仍用隔离费用及显式 offset。 | SHFE/INE、DCE/CZCE、CFFEX、GFEX 逐类核对原生计费档与实际持仓/冻结、数量限制；不能因为 SHFE fixture 工作就推广到六所。普通 Close 的 quota 只是条件模型，先证明必要事实不能直接取得、模型适用和连续性，再决定最小状态维护；GFEX 未证规则保持独立。PhysicalInventory 只保留实际可平量与未反映承诺，不成为策略持仓。 |
| M4 恢复可表达性 P0 | execution.rs:320–385 拒绝部分 history window，:531–543 两个 Core 自动 coverage 能力仍 false；reconciliation.rs:675–705 gross 保护；历史费用、未绑定跨进程 submit 缺原生关联，FillReport 必需 Money。 | 统一以 Core report/identity/reconciliation 消费者为准。只要求各命令/报告真正依赖的事实；已确认身份的撤单不应被无关经济历史阻断。缺失原生事实保持未知，已入账费用不改，双向 gross 不伪造 ID，不重新引入身份/费用账本。明确受支持的恢复范围与不可表达限制。 |
| M5 生产资源/验收 P1（开放前必做） | dispatch.rs:39–45、800–801、1044–1050 终态收据/请求容量会阻断长期新命令；routing.rs:27–30、448、793–814 report witness/action 容量；§13.35 已证上游停机限制。 | 按 §13.49，以交易时段内性能和峰值负载为优先；资源生命周期以原生 session/generation 为边界，保留必要的迟到/重放证据，容量须覆盖目标会话负载，不直接提高 cap 或删除去重证据。正常停机限制独立跟踪，不关闭 retain_unresolved_submissions；全量双 SDK/no SDK、Core persistence、性能和获授权柜台证据各自验收。 |

#### 状态所有权裁定

| 对象 | 所有者/用途 | 处理 |
| --- | --- | --- |
| Account、Order、Position、策略经济与持久化 | Nautilus | KEEP，不再维护同义 ledger |
| AccountProjection | CTP 真实资金字段到 reported account 的 transient mapping | KEEP；free/locked/total 并非宣称 Portfolio equity 与柜台恒等；可选费率诊断不应是所有资金报告的业务前提 |
| RateFacts + Commission | 当前代次/账户的原生观察与首次金额决策 | KEEP 证据；消除获取策略受 fixture profile 限定的目标缺口，不另建 FeeLedger 或日终补账 |
| Dispatch / ReportRoutes / NativeRouteSeed | SDK request/local/venue correlation、回报去重、held facts、标准事件/报告路径 | CONSOLIDATE 按真实消费边界；原始 request identity、raw selector 和未决证据不能删除；NativeRouteSeed 当前整历史预匹配属于隔离门禁，不是生产目标。禁止为了复用名称就把两个历史 owner 合成更大 OMS |
| PhysicalInventory / ExchangeRules | 真实市场今昨/方向、冻结、开平及计费约束 | KEEP 物理与逻辑区分；ExchangeRules 不承担费率查询/订单生命周期，不为未证 quota 新增状态 |
| TraderWorker | 单原生 owner、查询 pacing、生命周期 | KEEP，已验证 cancellation/queue/causation 契约；不新增任务/连接来绕开查询 |

#### 实施顺序与停止条件

1. **M1 柜台事实优先**：复用既有 6.7.13 selector 采集工具与现有证据；上次 SimNow 连接拒绝，未取得新响应，未在此轮连接或验证服务器状态。精确合约先行，品种/空 selector/Group/重复有效性待实际结果。工程上可独立处理获取与诊断的耦合，但不能猜测实际费档或有效区间。真实额度来源不明则记录 BLOCKED，不扩展数学推导。
2. **M2/M3 统一纵向执行**：从一个标准真实命令到原生 attempt、typed event/report、Core Cache/Position/Account，使用真实已证费率与适用规则。先设计清除隔离 profile 的生产前提、明确 startup report 与 native association 独立所需事实，再编码；生产发送保持关闭。全六所为最终范围，分组验证而非改变领域目标。
3. **M4/M5**：在共同纵向路径上验证实际恢复差异、物理约束、长期身份容量和上游停机边界；统一全量回归后再进入授权的模拟/生产验收。无证据不得放行。
4. **延后项**：原生改单支持（当前标准拒绝已验）、更多等价 fixture 排列、额外 wrapper/registry、任意缓存/账本、历史手续费修正能力（现有上游限制独立跟踪）。仅当具体消费需求或新证据改变主线条件才重新纳入。

本轮仅做基线整体复审及更新现有权威契约/README/checkpoint；不新增平行计划文档，不修改 Rust/SDK/Core/依赖、生产权限，不运行编译或柜台。下一工作批次从 M1/M2 交界的真实获取契约和统一启动边界开始，不再从命令生命周期派生局部工作。


### 13.37 M1 启动手续费获取与诊断分离（2026-12-13）

按 §13.36 M1 及 ExchangeRules §30，将现有 rate_instruments 启动列表改为精确手续费预取，共用 on-demand 的原生 lookup/rate row 取得。保证金和柜台参数没有运行时经济消费者，保留既有独立 capture 诊断，不新增配置或 session。旧 schema 1 组合诊断实值不再由 AccountState.info 自动提供，使用既有 schema 2/null 键；真实 reported funds 不变。成功空响应不产生费率、不阻断已验证资金报告；协议/作用域失败仍失效并阻断启动，非完整生产生命周期。无扩大 selector/time/市场或交易权限。待双 SDK 本机测试；下一步仍须真实原生事实及 M2 统一执行，不再延伸 quota 数学。


### 13.38 M2 第一批：共同首次对账采集（2026-12-13）

M1 获取机制双 SDK 46/46 已验；原生经济事实限制保留。基线 c0b21f7。此前 public generate_read_only_mass 通过三次独立 Report 请求收集首次对账，隔离命令通过 Coverage 请求；二者已共用 compose_mass_rows，仍有不同的初始采集时点、账户绑定和失效边界。本批统一首次 generate_mass_status 的 Coverage 请求，由同一 TraderWorker 串行采集 Orders → Trades → Positions 并检查 native account / generation / activity，携带当代原生费率观察；只在 Core 线程投影标准 MassStatus，保留 report activation 与 Core apply 的区别。首次采集采用原隔离 Coverage 的单次 config.connect_timeout 整体预算（公开首次对账原为每查询一份预算），ts_init 取 Worker 实际开始采集时点，不再取 client 发请求前时点；这是明确的启动契约变化，不声称远端原子快照。采集失败仍按 worker 既有 pre-route transport recovery / isolated failure 处理。

统一后公共路径不需要 NativeRouteSeed、PhysicalInventory 或命令 profile。隔离命令在共同报告投影后额外验证既有 NativeRouteSeed 和可选 physical projection；其已覆盖 Core 费用条件、SHFE 门禁及 typed/local vs report-owned witness 分工不变。公开首次报告继续使用 scoped observed rates；隔离首次仍只承认已有 Core 历史费用，避免用 fixture oracle 生成标准报告。运行中的独立 order/fill/position report 与 public repeat mass（复核同一 activity revision 和 retained witnesses）保持既有机制，不重装路由；隔离重复 mass 仍不支持。原先的 startup mock 调整为单个 Coverage 请求、精确 collected_from 断言，重复请求和过期代次断言保持。

本批完成共同初始采集而非完成 M2：NativeRouteSeed 的全历史匹配、ReportRoutes/Dispatch 的原生所有权分裂、真实发送费用策略和各所门禁尚未收敛。下一批按命令实际依赖的 native identity / physical / fee 三项审视 seed 与 report-owned 关联，优先消除不必要的历史经济相等前提；不新增并行 OMS、不开放 production。原始原生字段与已验证恢复保护不削弱。待双 SDK 本机 execution::、lifecycle-only、settlement-cents 与已存在 persistence 场景验证，未运行编译或真实柜台。


### 13.39 M2 第二批：首次报告的经济证据与本地命令关联分离（2026-12-13）

基线 cea7f51，§13.38 双 SDK 本机回归已验。共同首次 MassStatus 不再因隔离命令 profile 而选择不同费率输入，始终采用已绑定 RateFacts/原 Core 费用契约，不使用 fixture oracle。NativeRouteSeed 不再要求 report-owned 的订单为零成交开仓或无经济历史；共同报告已验证的该类订单及其成交属于 ReportRoutes，而非本地命令关联。ReportRoutes::activate 在两路径接收全部 native trade rows，根据标准报告的 order ownership 仅种入自己拥有的成交及原始费用，保留本地 typed replay witnesses 于 Dispatch；不存在订单 witness 的报告成交仍拒绝。既有 Core 本地工作单的原生 identity/offset/quantity/price、原成交覆盖及终态收据保护保持，不降低未证本地经济恢复门禁。仍保留账户级 MassStatus 完整性、gross、原费/有效时点与无身份 close 限制；未知费用不能通过此次重构变成可表达报告，不宣称撤单已可脱离所有启动经济门禁。报告归属的实时经济变化仍按已有机制使物理投影失效并刷新。生产发送与 SHFE 隔离范围不变。

扩展既有 complete_native_batch_projects_original_core_history_without_economic_reconstruction 单元场景：同一合约一笔本地已入账 2 CNY 和一笔外部真实 opening，位置数量 2，缺失或晚到费率仍拒绝；早于成交的测试费率允许共同报告，NativeRouteSeed 只保留本地关联，ReportRoutes 只保留外部成交 first fee 3.1062 CNY，原 Core 不被修改。待双 SDK execution:: 与已有 standard fixture 回归。下一批仍须解决本地已确认 venue 订单在启动对账后的命令关联建立与历史覆盖耦合、统一运行时 trade witness 所有权；不把本批视作 M2 完成。未连接真实柜台。


### 13.40 M2 第三批：恢复订单统一归属标准报告（2026-12-13）

基线 f4676ba；§13.39 双 SDK 166/166 已验。删除 NativeRouteSeed 及其 orders/terminal/by_local/by_venue/by_wire/trade_owner 历史重建。首次 MassStatus 全部恢复订单/成交（包括 Core 已知本地订单）统一由 ReportRoutes::activate 保留 native selector、Core OrderContext、first fee/replay witness。Dispatch 本次代次从空命令关联开始，仅实际新提交命令进入 typed owner；原生 OrderRef allocator 仍基于完整 coverage，unknown historical fee gate 与物理发布合约范围保留。Core 仍是 Order/Position/Account 所有者。已知恢复订单取消使用现有 report-owned cancel 原始 native selector，拒绝 causation 保留；正常终结走标准报告，恢复平仓取消后的冻结释放通过已有独立 position/order 原生重查确认，不再由重建的 typed order 递减。已知 venue 的 report trade 优先于未绑定新 submit 的偶合 OrderRef，真实双重归属拒绝。Core pin engine/mod.rs::cached_fill_position_id、reconciliation/orders.rs::reconcile_fill_report 使用 Core 已有订单持仓关联；不伪造 venue position ID。

保留隔离 working-order 的原始开平意图/SHFE/逻辑 close 保护（validate_recovered_commands），未知费/完整 mass/gross/原始时间条件均不放宽；不再要求历史成交数量与 Core 事先完全相等，不复制历史 orders/trades，也不为 terminal history 重建 command attempt。public_report_scope 仍限定 query-first fee 路径，不再决定恢复 owner。测试复用 mixed startup 断言两个费用均由同一报告 owner 持有；现有 r3-working/r3-close-working 期望标准 reconciliation canceled，保留原最终状态、一次撤单、冻结释放与冲突阻断断言；新增 --working-recovery 仅聚合已有五个场景，不增加 fixture 类型。待本机双 SDK unit、working-recovery、persistence；已知恢复订单后续新增成交的独立 LiveNode 场景尚未直接验证，当前只以 Core 源码与既有 report 路径为依据。生产权限、M1 真实证据、§13.35 不变。剩余 M2：新提交的 typed 生命周期与 report native witness 重叠、fixture fee profile 隔离，勿再重建历史 OMS。


本批同时保留已覆盖回放无新物理影响的不变量：exact native order + raw selector 或 Report trade witness（native row、venue 一致）不再触发 Dispatch 物理失效，但仍走原 report consumer 的身份检查/交付契约；变化或冲突不当作重复。mixed startup 增加 exact replay 与变更数量的断言，r3-covered 仍验证历史重复后新平仓。恢复历史现在共享既有 MAX_REPORT_ORDER_WITNESSES=4096 / MAX_REPORT_TRADE_WITNESSES=16384 上限，而不是另占 typed receipts；这不是生产容量结论，长会话容量/退休在 M5 统一处理。


### 13.41 M2 第四批：运行时成交证据统一及 fixture 费用隔离（2026-12-13）

基线 1b5965b，§13.40 双 SDK 156/156 已验。复核 locked Core runner.rs:615–665 的 Order/Report 标准消费者及 adapters.md:1319 起的费用契约：两种交付入口并不要求两份原生经济事实。保留当前代实际 submit 的 typed lifecycle 与外部/恢复/晚到 terminal 的 report lifecycle；不新建 OMS 或修改 Core。ReportRoutes 中的 TradeWitness 作为已观察 native trade row、venue association、first fee 的共同原生证据；Dispatch 删除全局 trade_owner、每单复制的完整已交付 trade row，仅保留已入队 typed fill 的 TradeId set、累计数量、原生命令及 terminal 协议证据。未关联的 held trade 仍需要暂存原生行/first fee 及接收时点供延后交付，这不是第二个长期成交账本。统一校验 verify_local_trade 检查 generation/account/fault、完整 TradeSnapshot 与 venue，Local 表示已观察而非入队或 Core apply ACK；跨归属冲突仍拒绝，terminal 晚到新成交仍通过标准报告。原 InvestorRow 的账户身份由 TraderSession 验证后才进入这两个消费者；共同证据不重复存同代 investor 字段。原 per-order/cumulative/cancellation/held 容量约束不放宽，已交付 ID 仍用于区分真实重复与未交付 held；长期退休统一留 M5。

删除 DispatchProfile 名称及其将 native send 与 fixture fee oracle 绑定的设计。CtpExecutionClient 私有 native_send_enabled 独立默认 false，仅现有隔离 test factory 设置；没有公共配置入口或生产授权。CommissionPolicy 归 commission.rs，默认同标准报告 PriorTo(native execution time) 的观察时点契约，非 test 编译没有 fixture map、stable-rate bypass、settlement-cent candidate。原 isolated SDK fixture 仍使用其明确策略，保留未知费用和已覆盖测试行为；真实有效期、六所计费 allocation、实际 native admission 尚未闭合，默认策略可表达性不代表生产发送可用。query-first fee 的隔离范围保护及 SHFE 发送验证门禁不变，后续必须以真实约束与 Core 标准消费验证为依据，不能机械放开。扩展已有 held/duplicate 单测校验共享 witness 冲突；待本机 execution::、无 test 的两 SDK cargo check、原 native fixture 全量回归。至此 M2 的历史所有权、共享已观察成交证据及 fixture 费率和命令准入结构性分离候选完成；并非所有 runtime 原生订单状态合并成单个 struct，当前 typed association 与 report-owned selectors 仍各自服务不同交付，query-first 仍有隔离限制。下一主线 M3 六所真实约束与费率适用证据；本批不得作为生产放行证据。


### 13.42 M2 阶段收口与验收边界（2026-12-13）

Owner 本机基线 `5e729d61d997dd11728039feb4996beb451a163f`：CTP 6.7.13 / OpenCTP 6.7.11 各非 test `cargo check --locked --no-default-features --features <family>` 成功、execution:: 67 passed / 0 failed / 3 ignored、默认 native command fixture 62 次实际 Rust 测试 PASS、--persistence 三组双进程场景 6 次实际 Rust 测试 PASS。合计 270 次通过、零失败，另有两次 check 成功；6 个 ignored 入口不计入测试数，fixture 外层 PASS 不重复累计。两个 check 同有 dispatch.rs 的 Money 未使用导入警告；本收口提交将导入移入 test module，属于非行为修正，尚未在 Owner 本机复验。

据 §13.36、§13.38–41 接受 M2 **架构收敛及所覆盖的离线回归**：同一 Worker 初次 Coverage 和标准 MassStatus；恢复及外部原生订单、成交由标准报告 owner 处理；当前代实际新发命令保留最小 typed correlation/terminal receipts；共同 TradeWitness 保存原生身份、原始行及 first fee；不重复构建历史 OMS；fixture oracle/stable/cents 仅 test，发送准入与计费策略独立。TradeWitness 已观察、typed event 已入队、Core 已应用是不同事实。保留 typed 与 report 两种标准消费入口，不以合并类型为阶段目标。日志覆盖已测命令竞态、费用等待停机、重复/held 单元、六所 public-mass、public private fee、Core 双进程恢复；其中六所 public-mass 属隔离原生 fixture 报告能力，而非六所实际发送。标准恢复后的新增工作单成交仍缺独立 LiveNode 场景，归 M4；长期 receipts/witness 容量和退休归 M5。§13.35 clean shutdown 仍 BLOCKED；本次停机 PASS 为既有已知上游失败与最终未发 Denied 的精确复现，不是正常停机。

阶段划分保持 §13.36 M1–M5。M1 获取机制已验、实际柜台事实未闭合；M2 架构范围已验（本提交仅导入和文档清理，待集中 check 复验）；下一实施阶段 M3 六所计费档、原生数量/冻结/可平量和命令约束，以 locked Nautilus 消费者及真实 CTP 证据为起点。先厘清可直接查询的事实及缺失原因，再评估必要的派生状态；未证实费档/有效期/额度不推造，GFEX 独立待证，不放宽 SHFE 隔离限制、query-first 或公开 native send。M4/M5 未完成。不得据本阶段离线结果声明生产就绪或改动 Core、SDK/依赖 pin、Data/Calendar/Provider。无真实柜台连接、无实际报撤单、无生产权限变更。

执行节奏：以既定阶段作为交付单位，阶段内自主完成可推导的研究、实现、复审、文档及回归准备；仅对真实领域冲突、必需外部证据、授权或本机验证集中提出阻塞。阶段末报告区分已实现、已验证与未证实，不以局部 fixture PASS 替代阶段目标。

### 13.43 M2 最终确认及 M3 事实审查（2026-12-13）

Owner 本机 `5831656f43a348d7d65074406033c01a1f096e24`：CTP 6.7.13 / OpenCTP 6.7.11 非 test cargo check 均成功、无 warning；execution:: 各 67 passed / 0 failed / 3 ignored，共 134 项测试通过。§13.42 清理提交验收完成；M2 架构及已覆盖离线范围正式关闭，不重复扩展命令 fixture。下一主线 M3。

M3 从现有六所完整规则输入、locked Core 消费和原生采集重新核对，详见 [ExchangeRules 设计 §31](../design/ctp-exchange-rules-design.md)。精确费率获取机制已实现；真实作用域/生效区间与混合档的计费事实仍缺。物理 dated/undated 投影、总/分桶冻结与 working leaves 交叉核对已存在，但普通市场真实混仓、同向开仓冻结及非 SHFE 准入尚未证实。四个 InstrumentField 量字段只有订单类型维度，不赋予 Offset 维度。GFEX 单独待证；不能用同费率 fixture、现仓数量或全账户累计费用猜测混合费档。

本轮复用现有本机历史 capture 与脱敏 extractor，新增独立 native constraint observation（不要求 trade 查询作为物理证据前提），统计六所原生 position/order 截面的零/非零/混仓冻结比较、同向冻结、缺失和冲突、工作平仓多单/部分成交，以及四个数量字段原值分布；沿用 hash 校验和运行时 SDK provenance 标签。不引入额外 runtime state、算法或连接，不修改业务 Rust、Core、SDK pin、Data/Calendar/Provider 或生产权限。Python self-test 和 Owner 本地证据尚待执行；当前无新增原生柜台实证，M3 为 EVIDENCE BLOCKED，不得以研究/工具完成标成实际交易约束通过。优先离线已有 captures；确有缺项时再进行明确授权的最小只读采集，禁止无授权交易或结算确认。M4/M5 不提前宣告。

### 13.44 M1/M3 六所实际只读证据（2026-12-13）

Owner 在 `797946b` 运行 extractor 与 inventory self-test 均 PASS；SimNow 6.7.13 六所精确/品种/重复查询及 QUICK/RESTART 共8次 exit=0、11个 inventory hash 全部核验，详见 ExchangeRules §32。19/19 费率请求完整且非空，精确/重复6所一致，空 ExchangeID/BizType/InvestUnitID、InvestorRange='3' 与已实现的 exact instrument + account scope 契约吻合。M1 六所仿真精确费率取得证据已补齐，不证明费率有效期/生产柜台适用性；无需新 RateFacts 数据源、品种 fallback 或全市场批量费率假设。六所数量字段实测不同（CZCE market 0/0），不得推断 offset bounds。新8次采集10个可比较截面、30次重复 SHFE 方向观察均为零冻结/零 leaves；QUICK/RESTART 两轮各稳定但均无当日成交和序号通知，远端覆盖/交接未证。M3 查询子任务有实证，非零冻结、真实混仓、普通 Close 差档分配、GFEX 独立差档、有效时点、实际结算仍缺。下一步仅选择有判别力的隔离模拟成交/工作单或跨日样本，先准备窄范围专用采集和检验，不放宽生产发送、启用额度 seed、自动确认结算或修改 Core；真实模拟报撤单须明确授权。M4/M5 状态不变。

### 13.45 M3 差档观察入口（2026-12-13）

§13.44 只读六所实证后，仅新增 SimNow 原生采集工具纯今仓差档实验，见 ExchangeRules §33。复用已有隔离命令/查询，单手目标全空基线，独立账户/现仓保护，固定模拟前置、显式许可、无自动结算确认，失败停机，原始事实私有。候选 exporter 比较账户 Commission 差分与两档原始费率、明确历史半分诊断不改变生产费用。当前只准备工具，未实际下单或本机编译；M3 仍未关闭，M4/M5 和生产门禁不变。

### 13.46 M3 外部证据阻塞与 M4 独立切入点（2026-12-13）

M3 已覆盖六所精确费率、纯今费用、非空回放、单手非零冻结/释放；双 SDK 六所库存投影回归通过。真实日切 path 工具本机编译/自测通过，第一套 connect timeout，零交易，见 ExchangeRules §43–45。计费分配/有效期、实际结算仍未闭合，不初始化 quota，不放宽 native send。

M4 初步源代码复查：execution.rs generate_mass_status 先统一 project_mass_status，再安装独立 command_seed 和 report owner；cancel_order 本身按 Core Cache identity/venue ID 校验，不直接计算 fee，但 startup report 若因无权威历史费而失败，仍无法据此声称可恢复撤单。保留标准启动 Err 与完整报告要求，不以虚构费用或部分 MassStatus 绕过。standard_execution.rs r3-working/r3-close-working 验证的是已恢复工作单撤单；r3-covered/r3-physical-refresh 验证历史已覆盖后的新交易，不等同已恢复原工作单的后续成交。下一独立验收优先验证已恢复工作单在真实 LiveNode 标准消费者上的后续原生 fill、重复回调、原始费用不变、订单/Position/Account 和物理投影收敛，使用明确隔离且已知的 fee evidence，不依赖 M3 未证额度。此处只记录检查与下一验收范围，尚未新增该 fixture 或改变生产算法。M5 和上游 gross/停机限制不变。

### 13.47 M4 标准恢复支持范围与剩余消费者验收（2026-12-13）

以锁定 Nautilus 663695d39621a249858e2e05c64b1e2035d5b803 为准。复读 `crates/live/src/execution/manager.rs` create_order_fill：FillReport 通过原 order identity 转成 reconciliation=true 的 OrderFilled，fee=Some(report.commission)，venue_position_id 取实际 report，按 account/instrument/trade key 去重；不得制造 venue_position_id 或补写原始 commission。Adapter `reconciliation.rs` independent_*、compose_mass_rows、ensure_cache_covered；`execution.rs` report tasks/coverage flags、generate_mass_status/cancel_order；`routing.rs` deliver_trade/covered replay；`session.rs` independent physical refresh：保留原生事实、report 表达、Core 应用及命令准入四个独立责任。

| 恢复范围 | 当前契约/证据 |
| --- | --- |
| 已绑定当日原生订单 | 标准单笔/批量报告；有效订单事实不要求持仓或费用匹配；Core identity 校验，不按价格/量猜测订单 |
| 已知历史成交 | 原始已入账 commission 优先，真实 identity/offset/数量/价格一致；首次 witness 与原费冲突拒绝；不重新计价 |
| 缺失真实成交 | 可表达的原生 fill + 权威费用（或严格早于成交的适用 rate）进入标准 Core 报告；未证 M3 分档或费率有效期保持 unknown，不能使用零/当前费率补造 |
| 工作单恢复后撤单 | r3-working/r3-close-working 已有本机 fixture；单独 cancel 不依赖重新计算成交手续费；但完整 startup mass 失败仍不能启用 native send，未证明未知历史经济下可启动并撤单 |
| 已恢复工作单后续成交 | 新增 r3-recovered-close-fill：历史开仓 1 手/原费2 CNY，旧 session 工作平今单冻结1；在标准 LiveNode on_start/有效可平观察后通过 fixture trigger 发送旧成交重放、新平今真实成交两次、终态订单。Fixture 以明确 test-only original fee oracle 3 CNY，非真实市场费率；复用 ReportRoutes，无新 typed command/原生 insert/action。Core 必须保持历史开仓1次/2 CNY、新平仓1次/3 CNY、同一原逻辑 PositionId、flat、realized PnL -5 CNY；只在标准账户报告 total/free=999995、locked=0 且原生物理可用量投影重新有效且 flat 时停止。fixture 原生查询与状态切换以 atomic flag 关联；不在生产增加 sleep、状态账本或测试入口。 |
| 标准持仓报告 | 方向 gross、显式零；SHFE/INE dated rows 合计，其余 total 不重复加 TodayPosition；无稳定 venue_position_id 的双向 gross startup 保持拒绝，不用 net/伪造 ID/tolerance 绕过；无历史不能推回策略归属 |
| 查询历史覆盖 | mass lookback、order/position 时间窗口未覆盖；fill 仅支持当前 login day 与经过证明的 session 内时间范围；supports_order_status_query / provides_bulk_position_coverage 仍 false，缺行不承诺 flat 或订单终态 |
| 进程恢复 | 复用 Core Cache/Redis 持久化测试（public-replay/r3-covered/r4-rollover），不另建账本；无可信 venue identity 的未决提交、缺经济历史和双向 gross 仍不可完整恢复 |

验收入口：两 SDK 的 reconciliation::/routing::/inventory:: 单元测试，`run-native-command-fixture.py --working-recovery`（含上述新场景及五个已有回归），`--lifecycle-only` 与 `--persistence` 复核标准恢复及跨进程边界。新场景加入默认完整 fixture 套件。M4 本轮完成源代码边界复查和独立场景候选实现；尚未在 owner 本机运行新回归，不能标记 M4 验收 PASS；仍有外部费用、历史窗口、gross 和未知提交原生事实/上游可表达性限制。生产算法及发送门禁不变，M3 真实跨日阻塞不解除，M5 不冒充完成。

### 13.48 M4 双 SDK 集中回归验收（2026-12-13）

Owner 本机 qcore、HEAD 7960d4a、Nautilus crates 0.70.0、Cargo.lock ca778b70，提交的完整终端记录 SHA256 f5dfdef75bdf4769c569c5d96e52a5b1168b5a13cc0699a8c9178a9c0dadc72b（私有原始日志不入 Git）。CTP 6.7.13 与 OpenCTP 6.7.11 各 execution:: 67 PASS/0 FAIL/3 ignored（需独立 SDK fixture 的入口）；--working-recovery 6/6、--lifecycle-only 5/5、--persistence 3/3（每个跨进程场景两次 Rust test invocation）全部通过。合计134个单元测试通过及28个逻辑集成场景通过，34次独立单测试运行成功。新增 r3-recovered-close-fill 双 SDK 各 PASS，原生重复/历史回报、零新报撤单、同 PositionId 原始费用2/新增3/累计5 CNY、flat 原生库存及 reported funds 断言通过。原生释放完成。public-replay 同日重启 mass report in_sync=1、fills=0，后续实际 close fee 3.1372 与原 3.1062 保持，realized -6.2434 CNY；r3-covered、r4-rollover 两进程均 PASS。Core 的 Generated inferred fill 日志不能单独作为实际合成成交入账证据；最终 OrderFilled 使用原生 TradeID/fee。残留多仓 warning 属故意保留仓位的 cancel/seed fixture；seed immediate -1 ambiguous 后原生回报完成；physical freeze mismatch 后独立刷新；Redis overcommit 和本地无认证为环境告警，不是这次恢复回归失败，生产部署仍需独立审查。

裁定：M4 §13.47 已定义可实现范围 OFFLINE_ACCEPTED；不继续增加同类 fixture 或另建恢复账本，不把历史窗口、未知原始手续费/未绑定订单身份或无可用 venue position identity 的 gross 限制标成已支持。生产发送门禁不变，M3 真实跨日仍 BLOCKED_EXTERNAL_ENVIRONMENT。

M5 接续：初步复核当前 dispatch.rs::retire 仅把 active Tracked 转入 TerminalReceipt，by_local/by_venue/by_request 关联仍需服务迟到回报；4096 terminal receipts、8192 command attempts；routing.rs 4096 order witnesses、16384 trade witnesses、8192 cancel attempts、256 held report trades 是失效保护而非安全退休协议。下一步以原生 session/replay/迟到事实为约束，区分未决命令、已终态关联、已交付 trade identity/fee、Core 应用及可重建证据，先判断可安全退休的最小范围，再测容量边界及长会话。未证同日迟到上界或 replay cursor 时不使用 TTL/清空集合/盲目扩大 cap；保留 §13.35 upstream clean shutdown BLOCKED。全量双 SDK/no SDK、Core persistence、长运行资源/性能及真实柜台验收独立，不把本轮 M4 PASS 外推为 M5 或生产可用。

### 13.49 M5 优先级调整：交易时段内性能优先（2026-12-13）

Owner 明确 CTP 目标部署约束：柜台按日定时开放，不以持续多日的原生连接为运行目标。因此修正 §13.48 的 M5 工作顺序：**交易时段内性能优先于单会话长期驻留优化**。这不是所有 CTP 柜台开放时段或连接上界的实证；具体开放、夜盘、断线和交易日边界依实际配置与原生事实。LiveNode 进程生命周期、原生 MD/Trader session/generation 生命周期、TradingDay 不等同；不能以午夜、休市、预计时段结束或重连自动判定未决命令已终结，也不能清除 Core 经济历史。

1. 先建立 Release 可重复性能基线，保留现有 Data/Calendar/Provider 正确性。优先量化原生行情 callback→队列→解析/投影→标准发布，以及交易命令准备/校验→SDK 入口、原生 order/trade callback→归属/费用/物理投影→标准 event/report 入队与 Core 消费；分别记录真实端到端和 adapter 局部耗时，不把柜台网络延迟、查询节流或 Core 应用时间当成 adapter CPU 耗时。测吞吐、p50/p95/p99/max、队列峰值/积压、分配/复制、CPU 与内存峰值；记录负载、样本、硬件、SDK、commit、编译配置，重复同机 A/B。无已约定数字预算前不虚构通过阈值。
2. 静态审查和 profiling 结合，定位热点上的锁竞争、全历史/全账户扫描、无必要复制/分配及重复投影；先测量再修改，不为理论上的长期内存节省增加每笔事件成本。保留既有状态正确性、标准消费者、原生查询完整性及必要的有界队列。Data 已有 Release A/B/soak，先复用并核对当前基线；Execution 性能另建立独立覆盖，不以 debug 功能测试或柜台 RTT 代替。
3. 以目标单次交易会话的峰值累计报撤单/成交与突发回调为容量设计输入（具体峰值待测/确定）；验证运行中的延迟退化、内存增长斜率、队列积压及容量边界 fail-closed。终态收据与 first-fee/native identity witness 若当代仍可能迟到或重放则保留；在 native release/代次隔离及未决状态交接契约确认后释放代次私有资源，由 Core 持久化和标准 reconciliation 恢复。不增加日内 TTL/LRU、凭日期清空或仅为长期运行构建复杂退休系统；如当前容量不足以覆盖实际单会话目标，依据测量及证明再设计最小修正，不能假定现有 4096/16384 等上限已足够。
4. 保留重复正常交易会话/断线的释放、代次隔离和资源回收测试，以发现跨代泄漏；不再将连续多日不间断 Trader 连接或无限历史驻留列为优先目标。既有 §13.35 上游 clean shutdown 限制、M3 外部证据阻塞、M4 表达边界、全量双 SDK/no SDK 回归与生产发送门禁不变。

本节仅调整 M5 优先级和验收目标，未执行 benchmark、未修改生产实现、未确定交易负载数值或生产性能预算。

### 13.50 M5-A 局部 Release 基准（候选，2026-12-13）

复查当前源码确认普通 inventory delta 只发布 changed instrument（dispatch.rs publish_availability），非 §13.22 旧全历史扫描候选；PhysicalInventory 是按 instrument/side 的增量数量与承诺。需要测量而非推测：mutate 中重复 split/lookup、take_changes 的 HashSet 分配、每次 observation Vec/CustomData 构造、submit prepare 的 Core 查找和 clone、ReportRoutes 的 mutex、字符串 key/ID/fee/时间解析、held scan。尚未证实这些是主要瓶颈，不先改生产。

新增 test-only benchmark_m5_ 三入口：标准 Core Cache 中有效单笔开仓 prepare_submit（不执行 SDK/native send）；1/32/128 个 synthetic SHFE 合约覆盖的 inventory 开/冻结/撤销释放/实际平仓局部增量及改变合约的标准 CustomData 入队；256/2048/4096 distinct order+trade 标准 ReportRoutes order/fill/terminal/duplicate fill（真实生产函数、已知较早 fixture fee rate、每笔原生 identity 独立，不重复造经济事实；同步 drain receiver 与准确手续费/去重/容量断言）。后一组是累计不同 witness 的负载区间，不是连续连接时长或吞吐上界，不修改任何 cap。每组保留 p50/p95/p99/max、样本数和 sampled_ops_per_sec（含计时开销、排除 fixture 构造与 drain，不等同连续吞吐）。使用已有 Data Release benchmark，不重造行情聚合器。

统一 run-m5-baseline.py 默认双 SDK、各五次独立 Release 测量，自动按 pin 解析头、独立环境覆盖、可选 CPU pin，保存 commit、锁、硬件、rustc、raw logs、样本及报告、hash；Data 在第一 SDK 同样重复测量并保留原有输出。无固定性能阈值，不据 exit0 声称性能达标；运行实际输出之后再决定 A/B 与优化。此轮不含 native callback bridge→worker queue、SDK submit/cancel 入口、typed dispatch 整体、Core apply、真实柜台 RTT、内存峰值、跨代资源回收等后续独立测量；不将局部基准冒充端到端验收。候选尚未本机编译，M5-A 结果待本机证据。

### 13.51 M5 前领域与抽象收敛复审（候选设计，2026-12-13）

Owner 要求暂停性能优化，优先审查领域表达、组织、命名、抽象合并与拆分。基线 2ceb10dd7763eb0d80bcc69838a3342636bd9412；Owner qcore m5-baseline.0coheqnq 全部完成，双 SDK 各5轮、每轮28项 Execution 局部测量及 CTP Data 5轮。上传汇总 CTP/OpenCTP P50：submit prepare 626/648ns，单合约 open 132/133ns、close 135/136ns、availability publication 2187/2171ns，4096报告 order fill 4810/4757ns、duplicate fill 1020/1030ns。局部证据仅作重构前 baseline，Data 原始日志、硬件元数据和全链路仍待分析。不可据此声称性能预算满足或生产验收。

**判别标准。** 每一持久状态必须对应标准 Nautilus 消费者不能自行恢复的原生事实、不可省略的协议进度或已验证的外部约束；每个状态有唯一逻辑所有者与明确生命周期。纯计算/转换用函数即可；不按每个 noun 新建 Service/Manager/Repository/trait，不因模块行数大而制造层。跨线程边界以 locked Core trait 为准，不以统一所有权为由将 Core Cache 移入 worker。已知事实、适用性、报告/事件交付、Core apply 和 native send 分开。以下为待整体确认的目标方案，不是当前已实现契约。

**实际调用链与证据。** `execution.rs:647–720,749–830` 创建一个 TraderWorker，默认只读时 dispatch=None，启动统一报告及原生事实先激活 ReportRoutes；隔离发送另装 command_seed。 `session.rs:428–518,395–427` 依是否有 Dispatch 分别调用 observe_routed/deliver_live，在查询期间重复该分派。 `dispatch.rs:379–430,910–1043,1073–1244,1450–1512` 持有 active/terminal、local/request/venue/wire indexes、本地 held、incremental inventory、publication、fee 和命令 admission，负责实际 typed event； `routing.rs:65–168,200–338,456–528,632–817` 持有 native order、owner、action、held、trade witness、quota 和 report delivery。两路径已按互斥所有权及 shared fee witness 防冲突，并非证明同一 order 被重复记账；但为身份关联、查询首见、迟到回报、待关联成交重复表达并交叉校验。 `dispatch.rs:572–639` 更换 immutable Arc<RateFacts> 时显式同步 self.rate_facts 和 worker.report_rates； `execution.rs:488–525,229–322` 同步 register_external_order/on_instrument 以及 ExecutionReportTask.finish 需要跨宿主与 worker 的已确认身份/定义/first fee 查询及原子注册。上游 pin 663695d：crates/common/src/clients/execution.rs:47–87,469–504；crates/live/src/execution/context.rs:27–105；crates/live/src/execution/manager.rs:5730–5808。Core 的 FillKey 去重及 FillReport->OrderFilled(reconciliation=true) 是其自身机制；adapter witness 用于 native identity/conflict、first fee 及自身交付防重，不是另一份经济账本或 apply ACK。

#### 13.51.1 Execution 概念裁定（候选）

| 概念/现有结构 | 唯一必要职责 | 收敛方向 |
| --- | --- | --- |
| CtpExecutionClient | Core 同步 CacheView/OrderContext 提取、standard trait、报告 finish 和 worker 边界 | 保留，移出内部领域计算；不新建 client wrapper |
| TraderWorker | 唯一 SDK session 操作及原生 callback consumer、request/refresh/stop | 保留；execution/session.rs 改 worker.rs；普通和隔离入口共用处理流程，send capability 独立，仍关闭 |
| Native order association（Tracked, TerminalReceipt, NativeOrderWitness, owners, indexes） | 本代 exact native selectors、实际订单原生条款和 Core identity/context 绑定；已发送命令所需事件交付进度 | 合并绑定规则、定义查找和订单事实所有权；订单尚无 OrderSysID 时以真实 local selector/ClientOrderId 关联；有权威 venue 后按 VenueOrderId 关联，保留 local aliases，不创建假 VenueOrderId 或新持久 identity；恢复/外部直接使用已知 venue，Core owner 可能暂未知。先按单一记录语义，是否保留轻量 terminal receipt 取决于字段生命周期、Rust layout 与实测，不强行合并所有字段。无需重新建立 Core OrderStatus |
| CommandAttempt（原生层）/ by_request, cancel, rejected_cancels, ReportCancel | request id、local/venue selector、原始 payload echo、command UUID 因果关联、该次尝试结果与历史迟到冲突 | 保留 CTP API CommandAttempt；上层以 generation+request id 统一相关性，insert/cancel 和 order 本体分开，取消 rejection 只终结本次 action；保留精确回执、可重撤、旧错误不得污染新尝试。无需第二份 payload 或逐笔持久账本 |
| TradeWitness / HeldLocalTrade / HeldTrade / TradeCoverage | 单笔原生 TradeID + 完整不可变事实、第一费用观察（含 unknown）、关联与交付进度 | 以 scoped TradeId 单记录统一 first observation 与 pending；by_venue 只作等待索引，不重复复制完整 trade/fee。Query-only、等待订单、typed enqueue、report enqueue、startup inclusion 必须能区分；查询成功不代表 private delivery、startup inclusion 不代表 Core apply，first unknown 不能被新费率覆盖。不要把这些独立语义硬塞进一个互斥 enum；最少表达必要状态，不另建 trade ledger |
| ReportRoutes / ActiveRoutes | 当前实际混合原生事实库、共享 handoff 和 report/cancel 交付 | 不保留按交付模式分割的第二事实所有者；也不直接并入 Dispatch 形成更大 engine。共享范围限定 Core hooks/finish 确需访问的 generation-scoped association、definitions、first fee 及冲突；worker-only command/inventory 留 worker。保留同步注册原子性及代次验证，未验证异步替换前不删 Mutex 或绕过同步 hook |
| Dispatch | 当前命令准备、native send、命令相关性、经济事实处理、库存发布混杂 | 消解该职责集合；准备移入 commands（SubmitIntent 仍是临时有效意图），订单/成交公共事实验证从 reconciliation 分离为自然领域函数，交付用现有 ExecutionEventEmitter + 标准 Report，不造 Emitter wrapper 或 EventBus。协调代码留 worker；按当前 Rust 借用/线程需求决定最少结构 |
| PhysicalInventory / CloseAvailability | 实际账户方向/手数与有效平仓占用；独立 native snapshot baseline、增量及标准 CustomData | 单一物理状态，不持有策略仓位或独立订单/成交历史。把 baseline validity / delta publication watermark 从命令相关性中分离，保持只发布 changed instrument；当前隔离发布能力不无意扩展到公开只读。内部整数与外部 Quantity 转换是合理边界；统一数量与 reservation 不变量，Dated/Undated 实质是 date-specific/total-only close commitment，数量始终有今昨属性。CloseCapacity 是计算结果而非状态。保留已发布的 CtpCloseAvailability type/data_type/serde 公共契约；破坏性重命名另需消费者迁移 |
| RateFacts / CommissionPolicy / ExchangeRules | account/day/contract scoped commission observation、首次费判定、纯交易所规则 | RateFacts 当前只含 commission，rename CommissionRates 或 CommissionRateObservations 待定；runtime 与旧 schema null fields 分离，兼容诊断输出不保留伪业务字段。worker 一个当前 rate snapshot owner，查询冻结取得的 Arc；查询中旧 callback 仍用 prior，完成后一次替换。生产 CommissionPolicy 无状态，测试 oracle 不规定生产架构，研究收拢 test-only 注入。ExchangeRules 保持静态六市场规则，不按交易所创建 traits；offset admissibility/physical consumption/fee allocation 独立；M3 未证额度不初始化、不重新定价 |
| reconciliation.rs | 当前混合 report 构造/查询筛选/覆盖校验与共享 native ID/time/terms | 主要职责为标准 reports 及覆盖，候选 reports.rs；公共身份/时间/原生条款/事实转换移至适当的 orders/trades 或共同函数，不逐个概念包装。Core 仍唯一 Reconciliation 执行者 |
| WorkerRequest / Observation<T> / CoverageRequest | owned request/response，generation check，查询观察与取消时刻证据 | 保留跨线程 message；仅在同一真实 request semantics 时合并（QueryOrders 与 QueryOrder 的返回/因果不同，不能仅因命名接近合并）。改用准确命名，避免泛化 Observation 被误作完整 snapshot 或 ACK |

#### 13.51.2 目标调用契约及实施顺序（候选）

同一 worker 消费原生 callback：先验证 native scope/identity 并读取或建立唯一关联与首见 trade facts，再依据该次命令、订单条款、当前证据确定可表达的标准 event/report；只有确凿增量可改变 physical inventory，外部未覆盖经济变化继续失效并独立刷新。保留 pre-send association+Submitted 入队+SDK 同步 handoff 及回调重入顺序；送达失败/部分副作用失败停止代次，不在当代重发或抹去原生事实。Core register hook 与 report finish 保留同步及版本/代次检查。当前 read-only 与 isolated profile 的 query-first 规则差异是临时门禁，不作为永久事实模型，也不在本次结构重构放宽。Report-only 不是把所有 native facts 自动变成 report，未绑定 submit 无 fake venue；未知经济事实不伪造。真实成交首次观察与 Core application 之间仍有明确边界。

执行模块候选：根 execution.rs（client trait）、worker.rs（原 session）、commands.rs（准备与尝试；现 intent + dispatch 准备逻辑）、orders.rs（身份/条款及最小交付关联）、trades.rs（唯一成交 witness/待关联，非经济账本）、reports.rs（标准报告及覆盖）、inventory.rs、commission.rs、account.rs。该清单是职责边界，不强制每项一个新 struct 或先创建空模块；如普通函数或同一小 module 更自然则直接使用。共享状态命名依据实际所有权最终确定，不新增泛化 Context/Manager/Store 作为中间层；保持 ctp_api::TraderSession 原生资源所有权及生产 factory 契约。

先做不改变行为的最小迁移：①移出 prepare/共用 fact conversions 和明确 worker 命名；②单一当前 fee snapshot 与统一 native definition resolution；③统一 order/command association 与 pending/first-fee witness，逐个覆盖回报/查询竞态，删除被替代索引和路径，不维持新旧两套；④独立 physical availability 发布并清理诊断/测试专用模型。顺序可依据实际 Rust 借用调整，但每个提交保留标准消费者和现有断言。Data 下一步仅研究 snapshot 层命名与字段复用、trade_tick/bar observation 职责；保留唯一累计 counter、per-instrument projection、live/replay 同路；Calendar/Provider 保持领域边界。CTP API 检查 test-only PrivateBatch 等实际使用后移动，保留 protocol/query pacing/native resource lifetime；common 仅放真正共享定义。全工程公共 API/serde/fixture 调用方影响须在实施前复核，尚未批准 breaking API。

回归标准：既有双 SDK 134 unit/28 M4 logical scenarios 及 M1/M2/M3 本地相关测试不降断言，native command races/cancel retry/query-first/late duplicate/terminal fill/recovered close/independent query/first fee/unknown fee/failed enqueue/physical refresh/Redis persistence、no SDK、Data/Calendar/Provider 全回归。Release 与 2ceb10d 相同基准同机 A/B，先保存原样本/环境并确保同一测量路径，不人为删减工作量；新增端到端测量另项。M3 跨日/费用有效性、上游 shutdown/gross 等限制及发送门禁保持。此轮完成 Execution 主要结构与调用链的设计复审，不声称逐函数死代码证明、全工程细节审查或已实现/测试新设计；先完成跨模块复审后才实施。

### 13.52 跨模块抽象复审及 Dispatch 删除裁定（2026-12-13）

Owner 已明确同意最终删除 Dispatch 结构及 dispatch.rs 模块，不以换名的 ExecutionManager/ExecutionState 替代。§13.51 所述命令、身份、原生事实、首次费用、库存、标准交付等必要职责必须先自然迁移；删除不等于丢弃现行协议状态或验收不变量。其余以下为候选收敛方向，尚未实施。源码基线 0206758（生产代码与 2ceb10d 相同）。

**Data。** 复查 data.rs:106–239,803–860,1245–1357,1497–1598 及 data/replay.rs、book.rs、observation.rs、trade_snapshots.rs、sessions.rs、periods.rs、bars.rs、egress.rs、market_data.rs。ActiveMarket 按 instrument 持有订阅/接收代次、唯一累计量观察、各投影状态与日历上下文，集中组织正确，候选命名 InstrumentData；不得拆成独立拥有累计成交量或重建历史的管理器。Admission 泛型有真实 live Instant 与 replay u64 消费；MarketCalendar 的 Borrowed/Shared 分别对应 live 借用及 replay 所有权需求，当前保留，不为消除 enum 给每个热路径增加 Arc 或虚分派。QuoteSnapshot::from_raw 与 TimedSnapshot::new 在正常生产路径重复验证相同合约身份，候选收敛为一次验证的 MarketSnapshot（或在已验证输入上建立短期时间视图）；test-only 构造仍必须检验错误输入。保留 raw 发布即使时间不可解析、标准数据拒绝无效时间、字段按需转换、所有权移动和每帧 last price 单次校验、连续性失效语义。RawMarketData 与 CtpTick 含相同 SDK 字段主体，但前者无已确定 InstrumentId 且含 Admission，后者是公开 CustomData；可研究共享字段主体或统一生成/转换，不合并不同身份阶段、不改变公开字段/JSON/DataType。未经公共 API 审查不采用嵌套字段 + Deref 伪装兼容。

MarketObservationState 是唯一 source watermark/counter owner；CounterSample/Delta/Change/Observation 具有真实差异（不可用、基准、连续增量、已知但不可分配/中断不能相混）。TradeTicks primed 与 BarObservations 的 located endpoints/auction/off-session zero 属不同消费者进度，保留；trade_snapshots.rs 名不副实，候选 trade_ticks.rs + bar_observation.rs 或归入 bars 子模块，auction evidence 共用，不让 Bar 依赖合成 TradeTick。MarketStreams 只是投影字段聚合，可在 InstrumentData 内自然收敛，但不合并独立消费者历史；BookSnapshots 两份状态是 depth/delta 各自的订阅及发布进度，非两套源 book，不强行合并导致重订阅错误。ValidatedBook 每帧共用，保留。calendar::TradingSession 与 data::sessions::Session/TradingDay/Window 不重复：后者把连续阶段和竞价映射为 Bar 累计交易时长、窗口与收盘规则；候选命名 BarSession/BarDayPlan/BarWindow，归入 bars 下 schedule/periods，不把半秒归属等聚合政策放进通用 calendar。BarSeries/Ohlcv/CoverageProgress 具真实聚合职责，不因文件大重写已验证算法。Egress/DispatcherReceipt 需要标准 dispatcher drain acknowledgment，入队不等于消费；仅改善命名/组织，不删除恢复排空。MdSubscriptions 是 native ack/请求状态，Data Subscriptions 是标准消费者需求，两层不是重复所有权。

**Calendar / Provider / CTP API。** Calendar TOML/compile/query 三职责及紧凑只读索引保留；Provider 已使用 Nautilus InstrumentStore，不新增合约仓库。NativeFront/Slot/Lease/NativeSessionValidity 与 CallbackSink/Stream 有资源独占、异步释放及有界跨线程职责，保持现有 ctp/openctp ABI 差异及 OpenCTP release quiet 契约。TraderHealth 实际是 transport validity + command/private revision 的共享见证，is_current() 意为初始局部证据未被任何活动消耗，并非一般健康或实时就绪；候选 TraderSessionEvidence、initial_evidence_unchanged()，分清 is_transport_valid、activity_revision；不可解释为远程原子性。PrivateBatch、private_batch/retire_private_order 以及 TraderEvents 的 attempts/resolved_* 已明确 cfg(test)，不是生产持久状态；优先移入测试专用子模块并审查哪些遗留 fixture 仍验证独有原生协议不变量，不能以不在生产编译为由删除有效覆盖。ctp_api::trader 的生产原生 query/command/callback/snapshot/order_ref 边界基本合理，不新建泛型 Session trait 或 SDK facade。FrontStatus 与 NativeSessionValidity 分别表示 Nautilus front 发布和原生有效性，不合并；common/reconnect 的连接恢复政策与 credential 的 config 职责需归位。

**公共模型 / common。** close.rs 的 PhysicalBucket/PhysicalPosition 内部整手与公开 CloseBucket/ClosePosition 的 Quantity 边界合理，重复的是不变量表达及命名。ClosePosition::Undated 仍包含 today/yesterday，只是 reserved 总量，候选区分 date-specific 和 total-only reservation；CloseCapacity 是派生值，保留用来约束显式/普通平仓而不单独持久化；对外 CloseAvailability 的账户/合约/交易日及未知/空/已覆盖零语义不变。检查 CloseInventory 重复 instrument_id 及 capacity(instrument,side) 参数、legacy available/dated_buckets、allocate_close 与 allocate_close_for_market；前者作用域验证与兼容存在真实用途，候选以 market-aware 入口为主，不能未审查外部消费者而删除公开类型/字段/函数。ExchangeRules 继续承担 offset 结构约束、物理消费和费用分配的独立纯规则，不按交易所建 trait，不在此次修改 M3 未证算法。common/enums.rs:68–81 仍公开 From<CtpExchange> for Venue 与 TryFrom<Venue> for CtpExchange，和已确定统一 Venue=CTP / Exchange 为真实市场属性的领域目标冲突；对 src 主要使用者扫描未找到显式 CtpExchange::try_from 或 Venue::from(CtpExchange...)，不等同完整 callsite 证明（含 .into()/泛型/外部）。应优先审查并退役该 legacy 转换，明确迁移 ctp_venue()/MIC；禁止把转换改成所有 Exchange 自动映射 CTP 而保留不可逆伪语义。common/parse.rs:114 parse_shfe_future 是历史兼容候选，需全仓及 Capitus 使用者审查。common 不再扩大：候选 exchange（native code/MIC/统一 venue 与 ExchangeRules）、instruments（canonical ID/definition/quantity limits）、config（credential），SDK 数值转换及共享 front lifecycle 各归真实职责；保留 lib.rs 已公开 exchange/instruments/common paths，任何 breaking cleanup 需显式迁移计划，非单纯重命名即通过。

**整体实施约束。** 按依赖和独立验证切片，不机械拆文件，不另起平行架构。优先 Execution 的事实所有权和 Dispatch 实质消除，再处理 Data 局部中间层/命名和 CTP API/公共 API 清理；可先做不改语义的必要小迁移。保留 Data/Calendar/Provider 既有算法、统一 live/replay、六市场/双 SDK/no SDK、M4 标准 Core 恢复、M3 外部证据门禁及 upstream shutdown/gross 限制。每切片删除被替代状态/路径，原有 fixture 断言不降，最终同机 Release A/B 对照 2ceb10d；不因结构更少即宣称性能更好。此轮完成主要模块与跨层职责审查，尚未完整追踪全部公开 API 外部调用、证明死代码可删或确定 Rust 最终存储布局；尚未改生产代码、运行测试或批准破坏性接口。下一步为整体终审及实施切片，不再重复泛泛列举模块。

### 13.53 Execution 状态所有权收敛第一切片（2026-12-13）

继承 §13.51–13.52 删除 Dispatch 的裁定。Owner 上传 e706512 双 SDK 本地证据：各 456 unit PASS/0 FAIL/12 ignored；OpenCTP 清理 ctp2rs 绑定与取消 CTP_API_INCLUDE_DIR override 后重新构建成功，Native SDK/LiveNode 离线 fixture 已通过。该证据只覆盖上一版，不覆盖下列修改。

本切片：0a5acee 删除 Dispatch.rate_facts，TraderWorker.rates 单一当前费率快照所有者；在 query_missing_commission 期间借用 prior，完整查询及有效性检查成功后仅更新 Worker 的 Arc，其他报告冻结需要的 Arc，不更改费用或时间准入。删除无生产调用者的 PositionDetailSnapshot/query_position_details/PositionDetail callback 链路（独立 SDK 事实采集工具不改）。763189d 删除未调用的 SubmitIntent::from_live_order 及其 live bool，移出测试专用 from_command，去掉仅测试读取的 CommandAttempt.trading_day 副本及 commands/order_ref/intent 宽泛 dead_code suppressions。0f60a8d 将命令准备、逻辑仓约束、批量撤单选择、未发送拒绝、恢复命令验证及对应测试从 Dispatch 移入 commands.rs（原 intent.rs）；保留基准测试名称及原有工作量。所有修改未本地编译或运行。

下一切片继续落实唯一 native association 和 scoped TradeId witness。当前 by_wire 与 definitions 并不完全同义（前者仅本代提交过的合约，后者覆盖 Core 已登记定义）；不可直接替换并增加热路径锁访问而忽略 pending/local selector 归属。命令相关性需统一 request id 的 native echo 与 causation，不能把报单/撤单尝试终结等同订单终结。held 本地队列与 report 队列仅保留一次事实及一次首次 fee 观察，独立表达等待关联与 enqueue 进度；禁止以 Core apply ACK 代替。现有 CommissionPolicy oracle/IsolatedStable/settlement candidate 仍未清理：固定历史 fixture 时间与真实 rate receipt 不满足 prior-time 约束，需改造 fixture 真实输入及预期，不用 cfg(test) 跳过生产算法、不把未验证结算候选变成生产计算；历史恢复场景保留 Core 原始手续费证据。未完成 Dispatch 删除，不改生产发送门禁、M3 实盘事实门禁、Core 或 SDK pin。

验证：先本机双 SDK lib 与全 native command fixture，切换 SDK 时取消头文件 override 或用各自头文件/独立 target；最终完整离线套件及同机 Release A/B 仍按 §13.51 执行。

### 13.54 成交事实与首次费用唯一所有权（2026-12-13）

基线 6648a47，承接 §13.51–13.53。候选 7ed0e52/58e6bf0/81343dc：删除 HeldLocalTrade/HeldTrade 独立事实结构，唯一 scoped TradeId -> TradeWitness 保存原生行、venue 与首次费用（含 unknown）。本地及报告等待集合仅以 VenueOrderId -> Vec<TradeId> 保留到达顺序；报告路径不再全表扫描待关联成交、分配全局 sequence 或排序。报告 held_count 仅维护原容量约束，非第二份事实；保留原 16384 已留存见证、256 report pending、256 local pending 与每单 4096 本地已入队成交约束。订单关联继续用现有精确原生选择器；不得因 pending 发现而重新分配订单归属。Query-first 到 held 再到报告入队直接推进原 witness，不复制/替换已知费用或重算 quota。

TradeCoverage 明确 Query、Startup、HeldReport、ReportObserved、ReportEnqueued、HeldLocal、LocalObserved、LocalEnqueued；前二项分别是查询首见/启动报告覆盖，均非 private enqueue，更非 Core apply ACK。LocalObserved 是已保存原生行及费用而未成功入队；HeldLocal 保存原观察时刻与 fee source/rate_received，释放时从同一 witness 取得。原生行及费用的查询与本地交付一致；持有既有同步 route lock 的一次短非 await enqueue 成功才推进到 LocalEnqueued，发送失败保留证据并阻断重复尝试。移除 Tracked.trades 和 TerminalReceipt.trades HashSet，活动单仅保留成功入队笔数维持 per-order 容量，已入队 TradeId 证明由唯一 witness 给出。局部物理数量与 Core 经济状态所有权不变，不增加独立订单/成交账本。

扩展既有 local_held_trade_keeps_first_fee_and_duplicate_does_not_reprice，覆盖失败通道保留首次费用及禁止重复尝试；runtime_external_order_uses_core_registration_before_acceptance 追加同 venue 非按 TradeId 排序的两笔 pending FIFO、费用和计数归零断言；保留 quota、query-first、历史覆盖、迟到回报及身份冲突既有测试。所有候选尚未 Rust 编译或运行。Mutex 持锁时间及 enum 存储布局的实际性能影响需同机 M5 Release A/B，不能只凭删除 HashSet 宣称更快。仍未消除订单关联/命令尝试两路径及 Dispatch 容器；物理库存发布与 CommissionPolicy fixture 收敛继续按 §13.51。M3 外部证据、Core、SDK pin、production gate 不变。

补充：首次非 pending 的报告成交也在 enqueue 前留存 ReportObserved，成功才推进 ReportEnqueued；关闭通道时费用可查询、不可重价或在原代次重复尝试。已有 Query/HeldReport 见证在发送失败时维持原状态，worker 仍按原错误契约结束代次。同步扩展 report 路径闭通道反例，尚未执行。

### 13.55 物理可平状态及原生定义收敛第三切片（2026-12-13）

基线 bb2ff51。78cae80/24011ba：保留 PhysicalInventory 的四桶/总冻结、纯 native rows 投影、增量及 changed contract 算法，迁移运行期有效性/发布水位、DataEvent sender 至 inventory::PhysicalAvailability，由 TraderWorker 独立拥有；不再由 Dispatch 持有库存。当前仅隔离发送模式构造该对象，read-only 不获得新的 CustomData 发布或交易许可。Dispatch 只借用物理对象，提供 native attribution、current day、pending/命令就绪门禁；启动安装、已验证快照 rebase、预发送 reserve/rollback 与原生事实 observe_release/observe_fill 明确区分。后者失败只使物理覆盖失效，不将已发生真实成交或终结事实改成命令失败。发布有效性需要当代日、有效库存、无待关联本地成交，普通增量只发布 changed contract，覆盖失效/恢复全量发布。发布失败不推进 watermark，并结束命令 admission；此错误不等同真实物理事实无效。原 AccountId、TradingDay、CloseAvailability data type/serde/数量及 SHFE zero scope 不变。临时两个可选 worker 字段只用于已有隔离能力安装并校验一致性，不作为新的长期 command manager；待删除 Dispatch 时消除临时耦合。

415e66a/cf6ffe4：删除 Dispatch.by_wire 第二份合约索引。submit_order/list 已在 Core 同步 handoff 通过 on_instrument 登记定义，现从唯一 generation-scoped ReportRoutes.definitions 解析有 OrderSysID 的私有回报。resolve_native_order 同一次短锁内给出 canonical InstrumentId、VenueOrderId 及报告侧原生订单见证是否存在；本地 callback routing 及 local observe 复用该 identity，不重复本地 wire 查找，未获 OrderSysID 的本地回复保留原 local selector，绝不构造假 venue。Report projection 仍独立验证条款及身份。明确拒绝本地与报告路径同时声明同一 venue 的冲突，pending order query 在绑定前使用同一映射和归属检查。无 Core cache 跨 worker 或新的持久 OMS。

验证候选：availability_publication_distinguishes_coverage_pending_and_changed_contracts、failed_publication_is_not_a_published_watermark、report_owned_venue_cannot_be_bound_by_local_selector；扩展混合恢复 test 的当前/未知/过期 generation 和 report venue 声明断言。原 benchmark_m5_submit_and_inventory_publication 拆成 commands::tests::benchmark_m5_submit_prepare 和 inventory::tests::benchmark_m5_inventory_publication，28 个原 path/scale、样本数、热循环、库存范围和每次 changed contract 断言保留；run-m5-baseline.py 使用 benchmark_m5_ substring，无需修改。尚未编译、执行或测量，特别是共享定义访问和物理借用边界需完整双 SDK 回归及同机 Release A/B。剩余：本地/报告订单关联及 request correlation 单一所有权、待关联索引最终合一、CommissionPolicy fixture 分叉和 Dispatch 删除。保持 M3 外部证据及生产发送 gate，未修改 SDK pin 或 Core。

### 13.56 结构收敛实施终点（2026-12-13，静态候选）

- 删除 `Dispatch` 与 `execution/dispatch.rs`，原 `session.rs` 收敛为 `worker.rs`。TraderWorker 直接拥有运行期资源、费率、物理可平状态、命令相关性和本地交付记录；同一个 private consumer 服务公共只读与隔离发送，后者仍须通过启动覆盖及发送门禁。不得重新引入总控包装。
- `commands::CommandAttempts` 为 generation 内唯一 request-id 表，保留原生请求 echo、命令类型及撤单 causation。已拒绝尝试仍保留以验证重复回报，不把同步返回码视为业务终结；本地记录仅引用请求号，原有容量分别保持。
- `routing::NativeOrderWitness` 统一已证明的 VenueOrderId 归属和原生 selector，`OrderOwner` 区分 Local(ClientOrderId)/Report。LocalOrders 只维护尚无 venue 的精确 local selector 和本地交付所需进度；已证明的原生 row 用同一 Arc。TerminalReceipt 不持有命令尝试副本。不得用 OrderRef 单独建立成交归属，不制造原生 selector。
- 一个 TradeWitness 表及一个 venue -> 待关联 FIFO；原生到达顺序保持；成功 enqueue 后才删除待关联索引，失败不得宣称 Core 已应用。首个费用证据（包括未知）不覆盖、不重复计费；独立查询与私有事实不得暗中切换归属。
- 删除 `CommissionPolicy`、`RateEvidence`、稳定费率时间绕过及隔离结算舍入分支；真实费率推导在 typed/report 路径统一采用 `observed < executed` 与精确 Decimal Money。已知原始费用仍优先，未知 typed fee 仍限制新敞口，标准 FillReport 不允许未知费用。研究性结算候选仅保留在测试中。
- 历史离线 fixture 注入测试专用 RateFacts 而非指定 TradeId 的费用 oracle；真实 SDK rate fixture 的成交采用当日 wire 时间，并保证秒精度的执行时间晚于回调接收时间。settlement-rates 场景精确费用 3.1062/3.1372，Core Position 合计 -6.2434，Portfolio 币种精度 -6.24；独立柜台资金 999993.75 不改写 Core 成交。settlement-cents 场景以合成按量费率验证 3.11/3.14。此为合成样例，不是实际期货公司结算规则验证。
- 状态：实施候选静态收敛；本轮环境没有 Rust 编译器/SDK 依赖，未运行 Rust、native fixture 或性能 A/B。先前 e706512 双 SDK 通过证据不覆盖本候选。必须在本机对当前 commit 执行完整双 SDK 离线回归和同机 Release 性能复核；不扩大真实柜台生产发送门禁，不修改 Core 或依赖 pin。

### 13.57 恢复结构审查：研究状态退役、Data 投影归属和命名（2026-12-14）

本轮基线 7cb9b8d。§13.56 已取得 4c3c7a4 的双 SDK Execution 17/17 实际命令通过，不能据此认为 §13.52 Data/CTP API/common 候选全部完成。恢复原结构主线，不转入 Capitus 接入。

- [b170606](https://github.com/ligl/nautilus_ctp/commit/b17060635bad5632b8f45913aec099eedd3cc99f)：ActiveRoutes 的 commission_quotas 从未有生产可信 seed，所有 insert 仅依赖已存在值或测试人为初值。删除整张空状态及其查找/失效/恢复路径，report_fee 仍优先已知首次/原始费用，其余仅从真实 offset 与精确前置费率估算；普通 Close 不明分配且两档不同仍拒绝。候选 CommissionPlan/allocate_commission/quota_model 迁入 ExchangeRules tests，原纯计算研究不删；旧人为 seed 的 route test 替换为首费保持、反序关联、重复、缺行、未知混仓拒绝的生产契约。失败估算不留虚假见证。ContractRateRow<T>/ObservedRate<T>/collect_single_rate_with<T> 收敛为专用 CommissionRateRow/ObservedCommissionRate/collect_commission_row，保留原生 scope、错误/终止/重复行及 private consumer，schema 2 不变。
- [c6d0588](https://github.com/ligl/nautilus_ctp/commit/c6d05885c775890a3ddf988c8dab636d250366e2)：ActiveMarket→InstrumentData；去除只聚合字段的 MarketStreams，独立消费者状态不合并。trade_snapshots.rs 分解为 trade_ticks.rs 和 bar_observation.rs；共用 auction_trade/AuctionTrade 回归 observation.rs；BarObservation/BarActivity/BarObservationState 明确不是共同 counter。默认 CLOSE_DELAY 归 bars.rs。QuoteSnapshot→MarketSnapshot：from_raw 一次校验 native raw symbol/optional exchange 对应定义、保存 canonical InstrumentId，TimedSnapshot 仅比较 canonical ID 后解析时间。保留原始 tick 诊断的时间不可解析语义、标准投影拒绝、按需字段转换、单帧 last_price 验证、Live/Replay 同一入口。无外部字段、JSON/DataType、聚合算法、时钟或发布顺序改变。
- [8a58d36](https://github.com/ligl/nautilus_ctp/commit/8a58d36edd5aca955b483acb283aeefa1cc6a989)：TraderHealth→TraderSessionEvidence，health()→session_evidence()，is_current()→initial_evidence_unchanged()，名称区分 native transport、局部活动 revision 与初始 evidence latch；不改原子状态、锁或生命周期。RateFacts→CommissionRateObservations，只代表观察费率，不证明实际有效时间、账户原子截面或保证金。保留 schema 2 诊断兼容。
- Provider validate_definition 复用已有 native_future_symbol，消除 CZCE 原生代码转换公式重复（不改变 raw symbol/market/quantity/经济定义校验）。Calendar compiled plan/query/TOML 分离、UNKNOWN/CLOSED/覆盖范围区分与 Provider 的临时原生查询及 Nautilus InstrumentStore 当前有真实职责，不为文件数或名称重构。
- ReportRoutes/ActiveRoutes 仍有同步 Core hooks/ExecutionReportTask.finish 与 worker 之间的关联、首次费用及待关联进度共享职责；保留 Mutex 原子性。LocalOrders active/terminal 不同生命周期、CommandAttempts request-id 与 NativeOrderWitness venue-id 各有独立语义；不因统一命名合并。仍需终审 routing/orders 中共用事实转换、reconciliation 模块名称和边界、Data sessions/periods/egress 术语、RawMarketData/CtpTick 公共映射及 common/public API。From<CtpExchange> for Venue/TryFrom<Venue> for CtpExchange 与统一 CTP venue 的契约冲突仍待调用者审计与迁移；未批准 breaking API，不直接删改。parse_shfe_future/public close 接口同理。

状态：本轮代码已提交但在线环境无 rustc/cargo/rustfmt，无 SDK 编译、单元/native/Release 动态证据。源码引用复查不等于编译通过；不将 4c3c7a4 历史结果计入新 commit。保持 M3 外部事实门禁、M4 既有覆盖、生产只读及 Core 不修改；恢复电脑后统一验证，不要求此刻用户执行。后续继续原定结构终审，而非把本轮当作全工程结案。

### 13.58 继续结构终审：执行事实/报告边界、Bar 时间及公共 API（2026-12-14）

本轮基线 920f1ed，延续 §13.57，不以历史测试通过代替当前候选验证。

- [3908d43](https://github.com/ligl/nautilus_ctp/commit/3908d4332163f729b981c5265fa71f6bd5d37233)：原 reconciliation.rs 混合标准报告、native identity/time/price、Core attribution 与 coverage，拆分为 native_facts.rs 和 reports.rs，移除旧模块。commands/orders/inventory 对共享 native facts 直接依赖，reports 仅构造/筛选/验证标准报告和 Core 关联，Core 仍拥有唯一 reconciliation 执行。迁移原单元测试及内部引用，未建立额外账本。
- [7434423](https://github.com/ligl/nautilus_ctp/commit/7434423527caf7f66523b4bb23a5dd0437a90b52)：删除 trade_fact() 重复转换；validated_trade() 解释原生 Trade，ValidatedTrade::check_order() 复用该结果检查 native Order 的身份/条款/数量/方向/offset/limit/先后时间。标准报告、批量覆盖、typed fill 共用此逻辑；保留 replay witness 提前检查和首费优先。增加错误 system ID、offset、数量、价格、时间、exchange 六项反例。ae24f65 同步修正 reports 测试中 trade_id 局部变量遮蔽及迁移后的函数路径。
- [ae24f65](https://github.com/ligl/nautilus_ctp/commit/ae24f6534a4e8ae2dbc2295de24955c68d224cb6)：sessions.rs→bar_schedule.rs，Session/TradingDay/TradingSegment/Window→BarSession/BarDayPlan/BarSegment/BarWindow。Calendar 真实计划阶段与 Bar 聚合时间轴不混淆，保留半秒、连续时长、竞价、窗口及 close deadline 的原算法。egress.rs→publication.rs，Egress→DataPublisher，DispatcherReceipt→DispatcherAck，明确同 FIFO 的 dispatcher 进度标记不是策略消费成功，保留原队列上限、注册/重注册、drain、错误及恢复机制。
- [5fd2a05](https://github.com/ligl/nautilus_ctp/commit/5fd2a05287dfe52600c43d9354b856a10a3647fc)：ReportRoutes/ActiveRoutes→ExecutionRoutes/ActiveExecutionRoutes，OrderOwner→OrderRoute，order_owner→order_route，owners→core_attributions，NativeOrderWitness.route 表达 Local/Report 交付路径而非逻辑订单所有权；保持共享 mutex/generation/activation、单一 trade witness、pending FIFO、原生选择器及初始费用。check_native_order_terms 归 native_facts。LocalOrders 活动单、TerminalReceipt 终态迟到证据、CommandAttempts request correlation 和 PhysicalAvailability native quantities 均有独立实际职责；保留而非重新构造总控或合并成平行 OMS。
- RawMarketData/CtpTick：检查两个结构共同字段 29 个，两个方向显式映射均逐一同名，无漏项。Raw 独有 runtime received_at，公开 Tick 独有 canonical instrument_id 与 exchange_timestamp。不同身份/时间阶段有必要，保留公开扁平字段、JSON/DataType 和显式移动映射，不引入宏、Deref 包装或伪身份。增加全字段 round-trip 测试（不同盘口各层、sentinel、None、runtime admission、重新解析 timestamp）。
- 公共 API：按固定版本扫描 56 个 src Rust 文件与 35 个仓库其他 Rust 文件（bin/examples/tests/tools），以显式 Venue/Exchange 转换、into/try_into、类型注解及相关调用为线索；未发现现行库内实际依赖两个 legacy CtpExchange/Venue trait impl 的调用。此为静态调用点审计，不是 Rust 类型解析或外部用户证明。删除二者是合适的破坏性清理候选，但本轮保留公共兼容，不把 From<CtpExchange> 改为静默映射 CTP；增加明确使用说明：ctp_venue() 为统一 routing boundary，future_id()/split_future_id()/MIC 为合约市场属性。parse_shfe_future 仍在 integration/instruments.rs 使用，allocate_close 仍在内部测试及公开测试消费者使用；后者是显式今昨桶纯计算而非市场规则选择，推荐已知 instrument 时 allocate_close_for_market，不直接删除兼容入口。lib.rs 既有 exchange/instruments/common paths 先保留；credential、reconnect、纯规则等确有多处消费，不因 common 名称泛化而拆一堆只有一层包装的模块。待明确外部迁移范围后可统一处理公开 API 退役。
- 静态检查已按模块核对迁移后引用和主要脚本筛选入口；无 Rust 工具链，未执行编译、回归或动态性能。当前仍须审查 CTP API 原生协议、资源与查询/回调组织及跨层最终一致性，特别是 test-only 归属和是否还存在仅因历史方案存留的机制。不能宣称整个重构阶段通过或改变 M3/M4/M5 验收要求、生产只读、SDK pin/Core。

### 13.59 CTP API 结构终审（2026-12-14）

基线 b1aa7a5，承接 §13.58。实际检查 native.rs、callback.rs、protocol.rs、md.rs 及 MD SPI、Trader session/query/snapshot/commands/order_ref/rates/SPI、相关单元测试和 Execution 消费者。保留已验证的 ABI、流控、回报与资源安全语义，不以减少类型数量代替职责审查。

- [4e4b85f](https://github.com/ligl/nautilus_ctp/commit/4e4b85f07e76de096aef6860b128efb86994f2ec)：Event::Private(TraderPrivateEvent) 取代重复的三种 PrivateOrder/Trade/Command；TraderEvents.private 直接持有 Vec<TraderPrivateEvent>，删 clone_private、scope_private_event 的重复转换及 next_event 的无效循环。一个 typed payload 从 SPI 到 worker，Arc payload clone 仅用于失败时仍保留事实；consume_scoped_private 统一作用域验证及逐项交付，保留成功前缀退休、失败事实与后缀保留、原代次失效、通用错误关联、null private gap、4096 容量及 ingress 顺序。TraderEvents 不再独立接收一份 NativeSessionValidity；从其 CallbackStream 失效，避免传入错误代次。未改 CommandObservation 的原生回执验证或 Core 持仓订单所有权。
- [be8e03c](https://github.com/ligl/nautilus_ctp/commit/be8e03cef85bc141cda679a7215179a202f34061)：有 payload 的 MD 登录/订阅回报和 Trader 登录/认证、instrument/account/commission/order/trade/position response 都用 emit_with，先 try_reserve 再复制原生行。Discovery 的原生轻量筛选仍在构造前；错误、终止、异常身份及 null 语义保留。receipt clock 在获容量后采样，仍在同步 SPI 内而非 dequeue；不能据此宣称动态性能改善。QueryPacing→TraderRequests，queries→requests，FIRST_QUERY_ID→FIRST_REQUEST_ID，next_query_at 明确只控制查询节流；报撤单共享 ID 分配，不共享 query spacing。保留 1100ms 间隔、-2/-3 一次未入队重试、等待期私有事实处理与 QueryGuard 取消失效。
- [521b94e](https://github.com/ligl/nautilus_ctp/commit/521b94e07f4dd34fdb6577396215afb2cd12c0d0)：ContractRates→ContractCommissionObservation；schema_version=2、effective_time_verified=false、broker_params=null、margin=null 在 Serialize 边界输出，不再作为运行状态字段；JSON schema 2 与旧消费者键值保持，未证有效时间不能变为 true。移除 TradeSnapshot/PositionSnapshot 宽泛 allow(dead_code)，逐一核对实际生产消费者。增加 command_request_ids_share_query_sequence_without_consuming_query_spacing、rejected_callback_reservation_never_constructs_payload 测试及既有诊断 schema 断言，尚未执行。
- 保留的必要抽象：NativeFront 持有 SDK api/SPI/flow/quiet/lease，NativeFrontSlot 代表逻辑客户端原生资源占用，NativeFrontLease 仅确认 Release 后显式归还（不能改 RAII 自动解锁），NativeSessionValidity 代表单 handle 的不可逆会话有效性；二者分别保护资源复用与事件/命令准入，非重复状态。OpenCTP 库保活、未确认构造/Release 失败保守封锁、异步 release worker 与 callback quiet 属 ABI/资源安全，不能在未重新验证双 SDK 时删除。原 OpenCTP 专用 release thread 的 250ms quiet、最多 500ms 检查窗口是版本相关启发式，不是已证明的 Release 契约，仍为后续本机 native 验收关注点；官方 CTP 不执行此等待。MD ACK deadline 与 Trader query spacing 的 sleep_until 是明确协议计时，不是普通热路径人为延迟。
- MdSubscriptions 的 desired/active/rejected/pending 分别表达需求、柜台已确认、同实例拒绝和唯一在途变更；Data 层订阅不是第二份 native ack。TraderRequests 与 OrderRefAllocator 分别管理 API 请求关联和本地订单引用，CommandAttempt 保留原生命令 echo，不等同于逻辑订单。QueryGuard 是已接受 SDK 请求取消时的 fail-closed 边界；InvestorRow<T> 确实服务 order/trade/position 的共同 broker/investor/investment-unit 校验，原始 OrderSysID 和资金账号仍保留必要差异，不机械拆分。Response.check 与 check_send 区分异步业务回报和同步发送结果；不合并。当前没有发现需重新包装 SDK 或重写全部 session 的充分理由。AccountSnapshot 的 cfg_attr(test, derive(Default))、PositionSnapshot 的 cfg_attr(test, derive(Clone)) 只生成测试 trait 实现，并非独立测试状态污染生产结构。
- 当前对 19 个相关 API/Execution 源文件核对旧模块/类型及方法引用，未发现本轮已替代名称的残留。静态文本核查不等于编译验证，当前运行环境实查无 rustc/cargo/rustfmt。无新 SDK/柜台、动态测试或性能结果。保留 M3/M4/M5 门禁、SDK pin、生产只读、不修改 Core。下一步为全工程跨层结构/实际消费路径最终审查、文档与公共兼容接口统一决策；旧版本的 PASS 不覆盖此候选。Owner 暂无需操作本机，之后集中完整双 SDK 回归和同机 M5。

### 13.60 全工程跨层结构终审及静态收敛检查点（2026-12-14）

基线 87fe8fc。沿 Nautilus factory/Cache/DataEngine、Live/Replay 数据与订阅、Provider、Trader bootstrap/worker/standard report/native commands/close availability 的实际调用路径检查；保留 §13.57–13.59 已裁定边界。

- [549d3ce](https://github.com/ligl/nautilus_ctp/commit/549d3ce214793b47743c6929ecd173c891a62722)：validate_definition/cached_future/same_market_definition 迁入 common::parse（instruments 的现有内部实现）；Provider 专注临时查询/批次/Store。Live/Replay/ExecutionRoutes/Cache 合约校验不再依赖 Provider 生命周期。sdk_decimal 归共享 native scalar conversion（common），protocol 继续使用它；不修改数值规则或公开 import。no-SDK 路径维持现有 feature gate。
- [08d9af1](https://github.com/ligl/nautilus_ctp/commit/08d9af165b92050b7b0feb77d91652418d51232a)：AccountProjection 仅含标准余额、保证金、info、原生行接收时间。bootstrap 独立返回 session、account projection、Option<Arc<CommissionRateObservations>>，初始及只读重连直接移交 worker，诊断借用序列化，不另持有 fee 状态。保留资金 projection、首费、查询次序、失败释放、只读回收及 JSON。
- Data 的 Core 意图、MdSubscriptions native ack、InstrumentData 各投影消费进度不可混淆；Replay 不拥有原生连接，不复制聚合算法，虚拟 admission/clock 与 Live native ack 是两个真实运行边界。Provider Store 与 Core Cache/运行期只读定义快照用途不同，不引入跨 worker Cache 借用或全局合约注册表。Execution 的 query facts/standard reports/command echo/route witness/physical inventory/standard Core ownership 各自保护不同不变量，保留现有证据门禁。无新增平行 OMS、经济账本或 SDK 包装。
- 对固定提交 08d9af1 的 91 个 Rust 文件逐批扫描已替换的类/模块及共享方法调用；发现 inventory 测试仍使用 TraderHealth、Trader discovery 测试仍指向 Provider 的 validate_definition，当前提交修正。此为有限静态引用检查，不是编译器解析；另检查 13 个关键回归脚本入口，M5 benchmark_m5_ 筛选不变。账户新增诊断不改变余额/保证金/receipt 的测试候选。
- Capitus develop 3777e0e 的 workspace 与 7 个 crate manifests 未发现 nautilus_ctp 依赖；Nautilus 仍是 crates.io 0.69.0，与本工程 0.70.0 git pin 不同。未修改 Capitus。不能以内部无直接调用证明全部外部用户不存在。公共 From<CtpExchange> for Venue / TryFrom<Venue> for CtpExchange 仍为退役候选；当前不批准 breaking API，保留兼容但不得用于 routing，明确 ctp_venue/future_id/split_future_id。parse_shfe_future、allocate_close、common 路径保持兼容，不能静默改变语义。
- README 现行主线及 Provider 当前状态同步，旧历史数据与固定 commit 链接保留。后续不继续无依据地重命名/拆模块；先取得编译、双 SDK/无 SDK/Core consumer/全量离线证据，再根据真实缺陷或同机性能差异处理。M3 外部事实和 Core 限制仍独立，生产门禁不变。本机不可用、在线实查无 cargo/rustc，未执行 Rust、native fixtures、动态性能或 layout 脚本；历史 4c3c7a4 已执行的 17/17 与部分 MD 不覆盖当前版本。完成此静态审查切片，不宣称全工程重构验收通过。

### 13.61 单原生代次容量审查（2026-12-14）

基线 a089f75。检查 orders.rs、commands.rs、routing.rs、worker.rs、Trader callback/query 的实际增长和生命周期。容量是未验证的 fail-closed 上限，不是吞吐或生产容量承诺。单交易时段仍可能积累大量报撤单，不能以柜台每日关闭证明这些值足够。

| 对象 | 当前上限与增长 | 裁定 |
| --- | --- | --- |
| LocalOrders / TerminalReceipt | 原先 active 4096 与 terminal 4096 独立检查；终态迁移可能失败 | [baca718](https://github.com/ligl/nautilus_ctp/commit/baca7183206e32e52fbf4dfa4f714561c944ad66) 统一 4096 本地订单 witness 预算，admit 前计算 active + terminal，retire 只转换不增长总量；同步 rate prefetch 检查。保守收紧当前隔离路径，未声称生产容量足够 |
| CommandAttempts | local insert/cancel 共 8192，report cancel 独立 8192；原始 native echo 保留至代次结束 | 不按终态/TTL 删除。local insert/cancel 共用预算可能使撤单耗尽；拒绝次数及在途工作单共同决定实际需求，后续明确撤单安全余量和容量预算，不凭空扩大上限 |
| Report order / attribution | report native witness 4096、Core attribution 4096；local witness 单独由 local admission 控制 | 保留独立语义，不误认为两类 map 共用一个 cap；register 中按 client id 扫描 attribution，候选热点待测 |
| TradeWitness | 16384，包含已覆盖/已入队/查询及 held-local；额外 report-held 最多 256，local-held 最多 256（计入 16384），单 typed order fill_count 最多 4096 | first fee、身份与交付状态保留，不以 Core enqueue 或已终态直接清除。报告/成交超限仍 fail-closed；高频 partial fill 负载必须实测 |
| Callback / request | execution callback channel 128，query private retained 4096，worker request channel 1；独立 discovery channel 4096、合约 discovery 16384 | 分别代表 ingress burst、等待消费者的未处理事实、命令交接、查询行发现；不是等价的队列，不合并。overflow 失效，不能静默丢成交或重试原命令 |

新单接纳后必须保留完成既有事实交付所需资源；容量耗尽不应首先在正常终态迁移才被发现。本轮增加 admitted_order_reserves_its_terminal_receipt 测试：半数直接迁移、半数延迟迁移，预算满时拒绝新增，已有订单均可迁移且总量不增长。该测试仅为静态候选，未执行 Rust。无新增生产交易权限。该修改不保证 TradeWitness 或 CommandAttempts 等其他有限容量可覆盖任意工作负载；尤其不能把拒绝撤单当作生产安全方案。应在实际负载及风险约束明确后，验证按单会话最坏可接受订单量、撤单次数、partial fills 和 callback burst 的容量；保留失败证据并依标准对账恢复。

后续性能测量关注 pending_report_cancels 对整个 attempts map 的扫描、core_attributions 的唯一性扫描、native definitions 的字符串 lookup、全批 snapshot 校验及 mutex 持有时间。现阶段不增加反向索引、LRU、TTL、后台清理任务或重复经济账本。既有 M5 同机 Release 与全量测试待本机恢复；M3/M4、Core clean shutdown、生产门禁不变。

### 13.62 首次撤单与待关联成交容量不变量（2026-12-14）

基线 e9f7c4b，延续 §13.61，不扩大任一原有上限。

- Local CommandAttempts 的 8192 容量原来由 insert 和 cancel 共同消耗；反复收到撤单拒绝的历史 attempt 可能挤占其他尚未撤单订单的首次撤单空间。现有 typed local 路径在报单接纳前同时检查 insert slot 和首次 cancel slot，实际 before-send 关联提交时预留；每个 Tracked 只持有一个 first_cancel_reserved 标志。首次 native cancel handoff 消耗自己的预留（无论即时返回成功与否）；已收到明确拒绝后的后续撤单只能使用未预留空间，不能占用其他订单的预留。未消耗预留而进入终态时释放该 slot；所有已经发出的原始 command echo 仍保留。局部不变量为 local_count + reserved_local_cancels <= 8192。两个独立的 local/report attempt 预算仍保留。见 9e73f52、7629392、bb08e15（共同构成接口迁移；中间提交不可单独作为构建基线）。
- TradeWitness 原先以 trades.len() - held_count 检查 16384 上限，report-held 转为已交付时可能耗尽空间。现统一以 trades.len() 为主预算，含 local-held、report-held、query、startup、observed 与 enqueued；report-held 256 及 local-held 256 瞬时限制保留。已有 witness 通过状态转换交付或重复校验不需再获取一个 slot；新身份在容量满时拒绝，原始费用保持。总预算仍为 16384（较旧 report-held 附加容量保守收紧最多 256）。不删除真实历史，不改 Core 应用语义。
- 增加 local_attempt_budget_protects_first_cancels_from_other_retries（预算状态转换测试），扩展 held_report_preserves_original_fee_and_never_infers_mixed_close_allocation（以测试专用 synthetic occupancy 填满共享 map，验证新 TradeID 拒绝、两条既有 held 成交仍交付、原费及去重不变，移除仅测试填充后继续原始 repeat snapshot 验证）。源文件及调用点已静态核对，未执行 Rust 编译/测试。

限制：首次撤单预留只保障已接纳的本地订单拥有相应关联容量，不能保障 SDK 接受、连接有效、任意次数重试或已恢复/外部 report order 的撤单容量。报告撤单 8192 预算、未知外部成交量、累计 TradeWitness 和单笔最多 4096 个 typed fill 的限制仍未得到生产负载证明；不承诺已接纳订单的未来所有成交均可容纳。若需要按数量预留部分成交，需先确定真实合约数量限制、整数手最小成交、账户外部活动与可接受的拒单策略，不以任意固定配额或另建经济账本冒充安全闭合。后续同机 Release M5、完整双 SDK/no SDK、正式柜台证明仍独立待验；native_send_enabled 生产常量 false 不变。

### 13.63 Trader 回调与请求调度复审（2026-12-14）

基线 f233f1c。检查 callback.rs、trader/query.rs、trader.rs、execution/worker.rs 及现有 pacing/private delivery 测试。保留单原生 Trader handle、单请求 ID namespace、单 callback consumer；SDK 回调先 try_reserve 再复制 payload，满队列使原生代次失效。128 个 callback slots 含已预留尚未提交的 payload；4096 retained private observations 是等待下游消费的事实，不是额外可丢弃的缓冲。consume_private 仅删除已成功消费前缀，失败保留原事件与后缀并退休代次。Arc 共享私有 order/trade payload 与该失败语义一致，不移除或替换为跨线程 SDK 指针。

Worker 外层 biased select 顺序为 shutdown、private activity、route change、显式 request、后台 refresh。查询 pacing 的 1100ms 是现有原生 query attempt 最小间隔，仅在明确 -2/-3 即时 flow-control 时最多重试一次且用新 ID；不是报撤单限速。查询 pacing 与收集阶段继续消费 private facts；QueryGuard 对未完成逻辑查询（含 future drop）使代次失效，不能假设取消 Rust future 就取消 SDK 请求。已有 pacing/timeout/retained-prefix tests 覆盖该契约。

**限制与裁定：** 优先级仅在下一次 select 生效，进行中的 query/refresh 可使报撤单等待，单 slot 请求队列不能承诺每种命令的独立 QoS。持续可读的 private callback 在 biased select 下也可能推迟显式 request 或 pacing timer；保留当前事实优先策略，不能在缺少完整回调 cutoff 与原生请求并发契约时反转优先级、丢弃查询或强行抢占。collect_investor_query 的查询结果 Vec 没有统一行数上限；128 队列限制不是整个查询结果的内存限制，查询响应也不能被截断为成功。后续基于实际 account-wide row counts、burst、可接受命令等待和内存预算裁定是否需要有界收集/调度改进，不臆造统一行数或延迟阈值。

本轮仅进行两个保持语义的热点路径简化：[0c0098a](https://github.com/ligl/nautilus_ctp/commit/0c0098afdae5520705f93fc6d4f3eb96d5fbdca8) consume_private_events 按独立字段借用 broker/investor/account，不再逐次复制三个 String，保留相同身份及 session validity 检查；[9f6058a](https://github.com/ligl/nautilus_ctp/commit/9f6058a1dab98b0b2945c7086f5bd1dad81843e1) 在单次 serve 内复用 session evidence（共享原子状态而非缓存值）及固定 login day，减少外层循环 Arc clone/drop 与日期 String 构造，仍在原位置读取 revision/validity。run 先退出 serve 再换 native session，新的 serve 重新获取证据和日期。未改变队列、查询时序、回报投影、费用或命令准入；未运行 Rust 编译与性能测试，不量化收益。

待本机恢复：除既有 M5 局部路径外，区分 callback ingress/queue/consumer、query pacing/SDK RTT 与显式命令排队时间，覆盖空闲与高 burst、有查询在途时的撤单/停机、query result row count/peak RSS、满队列及代次失效的正确性。生产发送保持关闭。至此结束无实测条件下的主动调度性能改造，转向正式柜台认证/结算确认契约研究，不重复已闭合的静态审查。

### 13.64 Hot path 分配与额外异步请求专项审查（2026-12-14）

基线 1dec156，固定 Core 663695d39621a249858e2e05c64b1e2035d5b803。区别成功常态路径、初始/重连/订阅变更、错误恢复、输出所有权所需分配。目标不是宣称整个 Nautilus/SDK/allocator 零分配，而是正常行情/订单/成交投影无无关堆分配、无额外 I/O await、无 per-event spawn；柜台 query 不得与正常报撤单无关地耦合。以下为源码证据而非实测 allocation/latency 数据。

| 路径 | 实际开销 / 裁定 |
| --- | --- |
| MD SPI raw_snapshot → RawMarketData | 六个 text 调用（InstrumentID/ExchangeID/ExchangeInstID/TradingDay/ActionDay/UpdateTime），非空字段原先先 Vec 后 String，额外无效 UTF8 路径更多；即使仅订阅 Bar/Quote 也复制所有 raw 字段。8a4e19e 修复合法 UTF8 字节缓冲直接转 String，保持首 NUL/UTF8 lossy/trim_end，加入等价测试。仍有每个非空字段的拥有型分配。进一步将内部 RawMarketData 改为 ABI 有界 inline 字段，只有实际 CustomData 订阅才构造公共 CtpTick String；须保留原始字段、lossy/空/NUL 语义，评估 mpsc element size/cache footprint、replay 与两个 SDK 实际字段上限，不先改变公共类型。 |
| InstrumentData::process_frame → MarketSnapshot → TimedSnapshot | 无 raw 订阅时 move 三个 String，有 raw 时 clone；snapshot_datetime 每帧 format! 构造日期时间 String，另有 per-frame 交易日解析、timezone 查询、split_future_id 和产品/交易日历查找。优先消除临时 format、使用已验证的本地数值日期/时间解析与稳定 timezone；须证明非法时间、毫秒、half-second boundary、日期/日历语义一致。保留所有订阅共用 counter、按日编译 bar plan 和固定五档验证。 |
| Quote / Bar / Depth / TradeTick / Deltas | Quote/Bar 正常构造及固定数组没有显式逐事件 Vec；锁定 Core OrderBookDepth 用 10 档 inline SmallVec，CTP 五档 clone 不必然 heap allocation；TradeTick synthetic ID 每次成交 format!；BookSnapshots::deltas 变化时 Vec 增长/转移，输出所有权必要，重复无变化不应预分配；CustomData Arc、公共 CtpTick 字符串、Core 发送队列存储属于输出契约。BarSeries VecDeque 为跨窗口复用状态，不把一次首次扩容当逐 tick 分配。 |
| MD run_md_session / MdSession::next_callback | 正常投影同步、不发 Trader query、不 per-tick spawn；外层 select 等待 callback、subscription watch 和 bar deadline。每轮全市场 next_deadline 扫描/定时 future 重建、submit_next_subscription→next_change 扫描 active/desired 即使稳定订阅也发生；只有实际订阅差异才调用原生 subscribe/unsubscribe。后续优先以实际变更驱动订阅调度、缓存最早 deadline 且正确维护 frozen FIFO cutoff；不将 timer/receive await 误称为远程请求。 |
| DataPublisher | 同步 send；每批 dispatcher marker、Core response handler rearm 有控制事件及分配，正常 publish 不 await；drain 等 ACK 属停机。不能以删除 backlog evidence 换取表面速度。 |
| Execution report route | native definition tuple key lookup 构造 String（含重复回报），5597b21 改单一按 exchange 分区的 HashMap<String, InstrumentAny> 借用 &str 查找，保留冲突规则，不新增第二索引；8 个 route lookup 与 resolve_native 调用统一改用 definition。Order/TradeId format!、native witness row clone、Box<ExecutionReport> 与共享 mutex 仍存在；deliver_trade 已计算 order/trade ID 后 validated_trade 又构造，优先复用验证结果但不跳过早期 duplicate / identity gate。 |
| Local typed fill / PhysicalAvailability | 当前仅隔离 send profile，fill 构造临时 Vec<(key,String)> 后 collect metadata、format offset/day/fee provenance、库存 publish 每次 day.to_owned、take_changes、Vec sort；无变化时 Vec 为空但 day 仍可能分配。先避免无变化分配、直接构造最终 info（保留费用 provenance）并检查 take_changes 容量复用。原生 witness/去重不能无证淘汰。 |
| Native command handoff | dispatch_insert/cancel 同步 SDK 调用，无 query pacing、无 handoff 后 await/retry；但 submit_one 在 prepare_submission_rates 对缺失 contract 开仓可能等待 instrument+commission 原生查询（隔离路径），不能把有缓存与 miss 的延迟混为一谈。默认交易工作集应在 bootstrap 准备费率/定义，缺事实拒绝或独立显式准备；是否取消 lazy query 需整体费用准入裁定，本轮不改行为。 |
| Execution activity-driven queries | account_refresh_deadline(active, changed, poll, next_query) 在 changed 时无条件 Some(next_query)，即 account_refresh_interval=None 仍会在命令/私有事实 revision 变化后安排 ReqQryTradingAccount；以 1100ms query pacing 合并，非每回调必发一次，但与后续命令共享 worker。隔离 physical invalid 且 safety guard 满足后 refresh_physical 串行 Positions+Orders 两次 query。显式 QueryAccount/QueryOrder/reconciliation 查询也是冷/控制路径，但同样占用原生 owner。不能因没有额外 spawn 就宣称命令不受异步查询影响。 |

**优先级：** P0 决定活动触发 account refresh 与费率 miss/physical rebase 的策略及 latency budget（reported account 时效和实际 close availability 不得被静默牺牲），真实测量 query RTT/pacing 与 submit/cancel queue age；P1 MD inline raw wire fields、无分配 timestamp 构造、stable subscription/deadline 扫描；P2 复用 Execution ID 验证、native witness ownership、inventory publication scratch/metadata，按分配数据决定。自动结算确认只允许新 execution generation bootstrap，不能在 hot path 或 error42 后自动确认重发。保留现有生产 native send gate。

已提交两项不改变行为的优化 [8a4e19e](https://github.com/ligl/nautilus_ctp/commit/8a4e19ec19d184eb6c893b5d1cacab4e583f908b)、[5597b21](https://github.com/ligl/nautilus_ctp/commit/5597b21d733733c33021fabecd257505c2ae936d)。未执行 Rust 编译、alloc counter、flamegraph 或 M5；当前环境无 rustc。后续 Release 同机对比应按 raw ingress→projection→publication、quote/bar/delta/trade、report new/duplicate、submit warm/miss 分开记录 alloc calls/bytes/realloc、p50/p95/p99 与 query count；显式区分 SDK/依赖/Core 输出所有权及测试 harness，自测不得计入生产证明。不得仅以 throughput 推断零分配。

### 13.65 Hot path P0：正常报单无隐式原生查询（2026-12-14）

Owner 同意 §13.64 将 hot path 优化作为当前主线。以 d1794e5 为基线。本节取代 §13.26–13.37 等早期章节的 isolated lazy commission acquisition 目标及 §13.64 中尚待裁定的报单费率 miss 路径；旧测试证据仅属于旧版本。

- [a85a045](https://github.com/ligl/nautilus_ctp/commit/a85a045f3fe7f445fa3b91aa7b0a9cf45c80776f) 删除 prepare_submission_rates；submit_inner 保留重复身份/会话/物理/额度及费率适用性检查。Open 必须具有当前会话、目标合约、有效估算条件下的已观察费率；空或缺失本地拒绝、零 native insert，不尝试新的 instrument/commission query。Close 保持原有降低风险与物理可用量契约；真实成交的未知费率及报告规则不修改。
- [b8ce549](https://github.com/ligl/nautilus_ctp/commit/b8ce54900bff4a52199c2c602280ee35c82b49fd) submit_one 改同步，single/list 每成员检查 generation、native validity、route health、physical owner，begin_shutdown 先清 generation 再发 stop；已开始的同步 handoff 仍由 native attempt 持有。保留 before_shutdown 保护真实 read-only query/refresh、队列 drain 和未发送 suffix 拒绝。不添加新任务/会话/请求通道。不再有 pre-send rate await；并不消除已经在途的其他 native query 对 dequeue 的排队影响。
- [6812e0c](https://github.com/ligl/nautilus_ctp/commit/6812e0cb6cf8e1a120964d77101c130b4b404dbe) 删除 query_missing_commission、append_commission、has_contract 及仅为 runtime merge 服务的测试；rate_instruments 启动预取保留，非运行时可变费率集。账户/市场作用域与估算经济语义不修改。新增可交易合约在现阶段由宿主在启动/重新对账前配置；不假设有动态盘中费率生效或自动扩展契约。
- [2cbdb0b](https://github.com/ligl/nautilus_ctp/commit/2cbdb0bdd0308c826311fb617b03bf6467c9b4e7) 有 account_refresh_interval 时将 activity 合并入周期，自动 deadline = max(上次 refresh 完成时间+interval, native next_query_at)，活动不加速周期。None 仍为活动触发，显式 QueryAccount 独立。配置与 README 已更新。此项是 Some 的行为改变而非零资金查询：Reported Account 无其他柜台资金来源，不能静默禁用其更新；用户未明确要求用无限期陈旧资金换取速度。物理失效后的 guard + positions/orders rebase 属必要恢复，不在正常增量路径查询，仍与原生 owner 串行。生产保持禁止发送，settlement confirmation 目标仅 bootstrap、不在命令失败重试。
- [ecef7be](https://github.com/ligl/nautilus_ctp/commit/ecef7be9cd0030bc859050f7e0c8bfd944e75eb2)、[7569179](https://github.com/ligl/nautilus_ctp/commit/75691793416b53ce955c427f064e75bcd128eaa5)、[89270eb](https://github.com/ligl/nautilus_ctp/commit/89270ebe0536d62b68c200a019e1815c3b5eda47)、[bc467d1](https://github.com/ligl/nautilus_ctp/commit/bc467d1275e865d2b97ca05da7ef7e095d1f3218) 同步迁移真实 SDK fixture：--rate-admission（旧 --on-demand-rates 参数作兼容别名）包含成功 startup rate / absent prefetch / successful empty prefetch 三个案例；两次独立 opening denial 均无 Submitted/venue/trade/fee，C++ SDK entry count 断言 missing 0 instrument/commission、empty 1+1（仅启动）、success 1+1 且费率先于原生 insert。删除原有不可能再出现的 commission-shutdown lazy-rate wait 场景，--command-races 保留两批混合撤单案例，read-only before_shutdown 单元契约仍在；不能由删除旧场景推导所有 Core shutdown 已通过。上述分步提交为一个完整变更集合，以最终 main 验证而非中间 commit。

本地待执行：双 SDK `--rate-admission`、`--command-races`、`--lifecycle-only` 和全量 release regression；比较真实 SDK RTT、activity cadence、submit/cancel queue age。已回读核心调用链及相关测试，未发现上述已删除函数的剩余调用；连接器环境无 Rust 工具链/柜台/用户本机，未编译、未执行测试，未量化性能收益。此节不宣称所有额外请求或排队开销已消失。P1 优先减少 MD 每回调 String 与 timestamp format 分配，再处理稳定订阅扫描；P2 延续 Execution 内存、库存发布和 mutex 审查。

### 13.66 Hot path P1：MD 内联字段、时间解析和稳定调度（2026-12-14）

基线 5179cfa。固定 ctp2rs f5d1e3244bb1e8831742e0efbe7a707780e39261，核对原厂 6.7.13 与 6.7.11 Linux header 的 ThostFtdcUserApiDataType.h：InstrumentID、ExchangeInstID 为 char[81]，ExchangeID、Date、Time 为 char[9]。本轮不改公共 CtpTick schema、Nautilus Core、bar/quote/trade 领域语义及生产权限。

| 变更 | 实现与边界 |
| --- | --- |
| RawMarketData / MarketSnapshot | [35408e6](https://github.com/ligl/nautilus_ctp/commit/35408e6ebac5dc5f9a5c7c322a0d7a8c49e00bda)、[458aaf5](https://github.com/ligl/nautilus_ctp/commit/458aaf55fcae7e131f3f327be6696aef2628ff18)、[878bc62](https://github.com/ligl/nautilus_ctp/commit/878bc62d11e375be0f447503e680b6d0755efeea)：内部 WireText<N> 内联字节、长度，异常长文本 Owned fallback。SDK 首 NUL、UTF8 lossy、trim_end 保持原义，未截断非法编码或任意 replay string，replay 不重新 trim 或切 NUL；raw CustomData 需要时才转换公共 String。常规六字段及正常 normalized label 不再有堆字符串分配。非 raw 时移走日期文本，raw 时复制内联文本（异常 Owned 仍可能 clone）。SDK array 类型直接匹配泛型容量，编译时验证。代价是每个队列元素增大，需同机测 size_of/缓存局部性、mpsc block/峰值占用；不宣称总内存下降。 |
| 时间 | 878bc62、4fd19dc：8 字节日期及 8 字节时刻使用 21 字节栈数组构造同样 YYYYMMDD HH:MM:SS.mmm 字节序列、同一 Jiff strptime，异常长度沿旧 format 路径；不改毫秒、夜盘、日历或错误语义。a847316 缓存锁定 Core bundled IANA Shanghai TimeZone（仅不可变时区，不缓存偏移/交易日），首用初始化；不宣称依赖 parser 或 IANA 所有分配已验证。 |
| 订阅调度 | [feb675a](https://github.com/ligl/nautilus_ctp/commit/feb675a0e3710583f6c55475a1fed3d6b05c92e5)：dirty 仅在 actual intent change、terminal ACK 时置位；pending 时不清除，完整扫描无差异才清除；同意图不分配 key。稳态 O(1) 判断，不逐 callback 扫描 native subscription diff。保留一条 in-flight、拒绝作用域、过期和先退订后订阅顺序。 |
| Bar deadline | [031fa7b](https://github.com/ligl/nautilus_ctp/commit/031fa7b8429b247126c5b3324c39d7fb7b72e383)：live MD session 只缓存最早 deadline 与合约 owner；每次 quote/ACK 只读取改变合约自身 series，owner 消失或推迟则重扫；配置变更/close_due 完成后全量重算。并列 deadline 可任选 owner；保持原 FIFO prefix cutoff、select 优先级、close_due 顺序和零额外 task/heap timer queue。Replay 仍使用原权威全扫逻辑，未引入第二聚合算法。timer future 重建仍在，尚无实测理由变更。 |

新增/调整测试：wire text SDK 等价（含无 NUL、无效 UTF8、Unicode 尾空白、超长 replay 含 NUL/尾空格）、正常内联 label 及 raw 保留、294 组日期/时间/毫秒组合与旧 parser 结果等价（另非法 millis）、stable subscription dirty 行为、earliest owner 变更和 rescans；既有回调/聚合/回放测试迁移字段类型。所有 Rust 测试尚未编译运行。实际环境无 Rust 工具链（command -v rustc/cargo 无结果）；连接器仅做源码回读。以上多提交为同一迁移集合，最终 HEAD 验收，不以中间 commit 为可编译基线。

P1 源码候选收敛：普通 MD SPI 六字段、normalized labels、时间格式化的显式堆分配已消除；标准 Quote/Bar 路径仍需 allocation counter 独立验证，保留 Core event/channel、CustomData Arc/String、Deltas Vec、synthetic TradeID、VecDeque 首次增长等必要/待审查分配。待用户本机双 SDK full release、原始行情 replay/WH6 等价、allocation 和延迟/队列元素尺寸对比。下一 P2 审查 Execution ID 重复构造、inventory publication 空变化及 scratch、metadata 与 witness 所有权、锁作用域；不为追求 zero alloc 移除权威证据。

### 13.67 Hot path P2：Execution 临时分配与报告路由收敛（2026-12-14）

基线 0179ec6；锁定 Core 663695d39621a249858e2e05c64b1e2035d5b803。以正确性为约束消除正常处理中的非必要分配、重复身份构造与重复加锁。当前 native send 仍限隔离 fixture；没有改动生产交易权限、费用计算语义、原始证据保留规则或查询调度。

| 变更 | 实现与边界 |
| --- | --- |
| 库存发布 | [3b427ae](https://github.com/ligl/nautilus_ctp/commit/3b427ae0d93a2c49eaf34f6842163c0f168b54c0)：day/validity/changed 都无变化直接返回；复用 changed HashSet 和 publication_scope Vec 容量，普通 delta 只遍历 dirty IDs，full publication 合并当前及已变化的 scope，保持确定性顺序和未知覆盖。published_day 只在变化时复制，输出拥有的 day、inventory Vec、CustomData Arc 仍必要。完整 enqueue 成功才清除 dirty、推进 published watermark；部分发布失败仍终止 generation，不增加重试。测试补充容量复用、无变化静默、失败保留 dirty。 |
| 成交身份 | [6bdc721](https://github.com/ligl/nautilus_ctp/commit/6bdc721b0fb5a77d155bd21d9f6a3f555579cb9a)、[eab88d0](https://github.com/ligl/nautilus_ctp/commit/eab88d0ce8b3e1dbf8b84ca8c04db465ba1b5e69)：TradeIdentity 仅借用 exact native row 并持 canonical venue/trade ID，同日只解析一次 TradingDay；标准 report 路径先基于已验证身份去重，再对首次处理做原价格/数量/时间/合约校验。check_order 以已经验证的 instrument、day、system_id 等值替代再生成 venue ID。原 replay 冲突、原始 fee、Held/Observed/Enqueued 状态不变。单次正常 report fill 的显式 ID format 调用由 4 次（有 native order 关联时另 1 次）变为 2 次；不是所有 typed/recovered 路径都已消除重复身份构造。 |
| Typed fill metadata | [c74abe8](https://github.com/ligl/nautilus_ctp/commit/c74abe88f4f3911512e15aaa5ef5327d21bcf6ca)：从原 source、交易日和静态 offset 标签直接构造最终 Core info；消除临时 Vec 和 3 个 owned String，保留原键、大小写、顺序及可选 fee rate timestamp 的字符串表示。最终 IndexMap/Ustr interning 及有值时 timestamp.to_string 仍保留。 |
| CloseAvailability DataType | [53ef93e](https://github.com/ligl/nautilus_ctp/commit/53ef93edbc3f123022c133634f2303eef53d84e3)：每字节 format! 和多个中间 hex String 改预估准确容量的一个输出 String 直接 append hex；仍需 instrument.to_string 与最终拥有型 DataType。既有 lowercase hex scope 编码保持一致，新增与旧 formatter 的等价测试。 |
| Report order 锁 | [bdcbb12](https://github.com/ligl/nautilus_ctp/commit/bdcbb127a6c4a97048400048d141ba470a9fb60c)：标准 private order projection、native witness validation、Core attribution read、report enqueue、witness update 使用同一 active revision 的一次 Mutex acquisition，去除原 project_order 后第二次 lock 及重复 witness check；保留账户/代次/故障校验，缩小 TOCTOU 窗口。投影计算现在在同一段临界区内完成，单次持锁时间可能增加，须用测量判断真实竞争开销。Held suffix 仍在释放锁后按原顺序处理。仅测试保留原 projection wrapper。 |
| Terminal receipt | [a6809dd](https://github.com/ligl/nautilus_ctp/commit/a6809dd76019c1ae61754349e3d2f5373e860a16)：Core Instrument::raw_symbol 已返回 Symbol，终结收据直接持 interned Symbol，避免复制 String；验证仍比较精确原始 symbol，不修改 raw selector。 |

审查保留项：TradeWitness 继续保存完整的 TradeSnapshot（含原始字符串），当前 private callback Arc<InvestorRow<TradeSnapshot>> 到 witness 的首次 row clone 及 held trade 重放复制仍存在。不能为了零分配改成哈希摘要、缩短 replay 生命周期或额外维护事实索引。将 native witness 改为共享 scoped row 的所有权迁移会影响 query/typed/report/held 四条路径，需用相同 workload 的 alloc/profile 数据再决定；不增加第二种证据容器。Typed fill 仍有 resolve_native_order/trade_coverage/ensure_unclaimed_trade 等多次 lock，不能在未建立原子 admission/witness handoff 契约前把必要检查移到锁外。报告 Box、最终事件容器、Nautilus channel、ID intern 首次分配属于保留开销。

验证状态：本轮已回读修改后的生产代码与相关测试；容器 command -v rustc/cargo 均无结果，不能执行 Rust 编译、双 SDK 测试、release benchmark 或 alloc count。新增库存和 DataType 等价测试、已有 native_trade_validation、报告/恢复/重复成交测试为本地验证入口，不宣称 PASS。P2 为静态优化候选完成，不是整条 Execution 零分配证明。P3 同一机器、同一 SDK 和锁定 Core 的基线/候选 A/B，分开测 MD ingress/standard projection/raw custom、Execution report order/fill/duplicate、typed submit/cancel/fill、inventory no-change/delta/full、native query count 和 command queue age；此前 M5 workload 不变，新增 allocation 指标单独采集，不能把测试 harness 及准备开销计入被测路径。

### 13.68 Hot path P3：独立分配测量与同机 A/B 证据（2026-12-14）

基线 3ba2ab0。保留原 M5 延迟 workload、样本数量及无 instrumentation 构建；新增 opt-in hotpath-alloc Cargo feature，仅在 SDK lib unit-test binary 的 cfg(test) 启用 System 转发 allocator，不改变任何生产 allocator、Nautilus Core、SDK 版本、命令权限或 query 行为。

- [377fa50](https://github.com/ligl/nautilus_ctp/commit/377fa506bd5fe4f23ba16d59dc6853ad58578cd2)：src/hotpath_alloc.rs 当前线程 TLS scope，alloc/alloc_zeroed/realloc/dealloc 次数和请求字节分别统计，realloc 区分 old/new bytes；统计器不锁、不分配，RAII 在异常 unwind 也清除 scope。独立 calibration 校验 64/128-byte 分配、重分配、释放、零初始化及空 scope。Rust allocator 优化消除的调用不计；此非进程 RSS、峰值 live heap、其他线程、C++/SDK malloc 或 Core 实际应用测量。
- [ad28c43](https://github.com/ligl/nautilus_ctp/commit/ad28c438cd59019eb959ae2b71e2bcb7af6c2555) 及 commands/inventory/routing M5Samples 迁移：同一 28 个 Execution workload 在普通 build 仍使用 Vec<u64> 与原 Instant 统计；allocation build 仅输出 M5_ALLOC，不输出 M5_BENCH，计数作用域仅包含既有被测同步函数，不包括调用前 fixture、样本容器、调用后断言与消费。首次创建/扩容仍计入（包括原生证据和 Core enqueue 所需的分配），不能将全部计数称为浪费。
- [1d83eb6](https://github.com/ligl/nautilus_ctp/commit/1d83eb661921fd59b0417bf6748b58f29beafe72)、[0eeb3c4](https://github.com/ligl/nautilus_ctp/commit/0eeb3c461943a75de081da56dbb96d0f65cc69bf)：四个原 Data profile 各四 round、3600 frames/round，scope 包括 frame 前严格早于 receipt 的 close、projection、同 receipt close、sink 消费和输出析构；输入预构造、初始化 baseline、末尾 tail close 不计。仅 allocation build 预填 sink Bar 统计 map 和常量 Price，普通 latency build 保持原 sink 断言。allocation round 0 单独记录；A/B latency comparator 排除 round 0。该 workload 不含 SPI、MD mpsc、DataPublisher、真实 Core application，不能据此评估 P1 live deadline 优化。
- [46dc356](https://github.com/ligl/nautilus_ctp/commit/46dc356222527c830f2b070ad741af0d3d628871)、[244bfd9](https://github.com/ligl/nautilus_ctp/commit/244bfd9cfd646e26d9e9f1f82c53ebe976923232)：追加两个 20,000-sample 严格 zero alloc/zeroed/realloc 检查，六个 SDK 文本字段均非空的 raw_snapshot（不含队列/FFI）和已初始化无变化的 PhysicalAvailability::publish（同时断言无消息）。
- [a1af0e4](https://github.com/ligl/nautilus_ctp/commit/a1af0e4ba702f5420147203e96674854e70b057b)：run-hotpath-alloc.py 每 SDK、每重复必须收集完整 46 keys（28 Execution + 2 strict + 16 Data），至少 3 repeats。拒绝未知/重复/缺失、错误 sample count、负值/非整数/缺字段、allocator failure 和 strict zero contract 违反。记录环境、原始日志、samples、每次 workload 平均 counts/bytes per op 的跨重复 median/max、SHA256SUMS；max_per_op_average 不是逐操作最大值，禁止拿 allocation build latency 和普通 build 对比。
- [cee94b0](https://github.com/ligl/nautilus_ctp/commit/cee94b0f6a69351335937d8d3a17ca5ce269e883)：compare-m5-baselines.py 校验两份已完成 evidence manifest、同 CPU/affinity、SDK、toolchain、lock、profile、repeats、scope 与 workload，直接从 raw logs 重建 Execution p50/p95/p99/max/ops rate 和 Data warm round p50/p95/p99/max/frames rate 对比；不设无证性能 PASS 阈值。旧 2ceb10d baseline 如果不满足同机契约需重跑，不能比较不同机器结果。旧版无 allocation instrument，无法从旧 latency 推导 old alloc count；若要历史 allocation A/B，需将同一 scoped harness 回植到原代码且确认相同 measurement boundary。

本轮实际执行：当前 Python 3.13.5 环境中提取并运行 run-hotpath-alloc.py 的 workload/parse/self_test（3768 bytes，FNV1a 0x6fabc09a，与仓库回读对应段一致），46 keys、1 valid、9 invalid rejected PASS；同时提取既有 run-m5-baseline.py 的 expected_measurements/records/self_test（2401 bytes，FNV1a 0x3559322a，与仓库一致），1 valid、5 invalid rejected PASS。以上不是完整 runner、compare 工具、Rust calibration 或性能实测。当前容器无 rustc/cargo（command -v 无输出），未运行本地 CTP/OpenCTP SDK fixtures、编译或性能验证。

本机验证顺序（用户可操作本机时统一执行）：
```bash
git pull --ff-only origin main
python3 tests/regression/run-m5-baseline.py --self-test
python3 tests/regression/run-hotpath-alloc.py --self-test
./test.sh --full --release
python3 tests/regression/run-m5-baseline.py --family both --repeats 5
python3 tests/regression/run-hotpath-alloc.py --family both --repeats 3
python3 tests/regression/compare-m5-baselines.py BASELINE_EVIDENCE CANDIDATE_EVIDENCE
```
同机 A/B 两组需使用相同可选 --cpu N（N 在实际 affinity 内）。P0 --rate-admission 仍独立验证隐式 instrument/commission query count；自动资金/恢复 query 的实际 RTT、命令排队 age、MD callback queue 到 Core apply、锁等待/持有时长、native SDK/其他线程分配和实际峰值内存均不在本轮 benchmark scope，须另有证据后才能声称完整 hot path 性能通过。P3 工具候选完成，实际性能验收未完成；不继续无 profile 依据的大规模结构重构。

### 13.69 Hot path 第二轮复审（2026-12-14）

基线 8ad8e87。重新检查 native callback、MD worker、projection/publication、Core command preparation、Trader worker、typed/report ingress、native handoff 及锁定 Core 类型。以下是静态审查；P0–P3 新代码尚无统一编译或实测验收，不把无显式分配等同于整个链路零分配。

本轮明确收敛：
- [642deff](https://github.com/ligl/nautilus_ctp/commit/642defffa475d4a420811ddefcd342395cfb0fa1) report-owned cancel 直接借用已验证的原始 InvestorRow，不深拷贝 String 字段。保留 route lock 覆盖 synchronous SDK handoff 的语义；不宣称缩短 SDK 阻塞时间。
- [084ba1e](https://github.com/ligl/nautilus_ctp/commit/084ba1ef9a158404c6f03a202e496196c4654d9d)、[50e56e3](https://github.com/ligl/nautilus_ctp/commit/50e56e39af69439d3e15ab25b703aab6f976d3aa)、[1722c7c](https://github.com/ligl/nautilus_ctp/commit/1722c7c8750ba4807b3c39ea237ac080a0971cb2) single cancel inline，real batch 仍保留 Vec；同一队列 reservation、原顺序、每成员 generation admission 和未发送 suffix denial；补充 single/batch/empty iterator 等价测试。WorkerRequest inline payload 尺寸需测量，不宣称总体内存下降。
- [d23d3af](https://github.com/ligl/nautilus_ctp/commit/d23d3afcc77ac0dbedb0b92b9e4a3edb220ef179)、[215a8fa](https://github.com/ligl/nautilus_ctp/commit/215a8fa3fe0bf67c177239c15c81302154023e06) serve loop 读取同一代 route health/active 一次锁，已确认 active 后不再重复查询；具体 delivery/send 的独立代次/故障检查保持。相同 Core attribution 直接返回，首次注册仍查重；不建立第二个 attribution index。
- [e7bd3c02](https://github.com/ligl/nautilus_ctp/commit/e7bd3c02f4414f5483d38e923f16ca8f8dcd075a) report_count=0 时不扫描 local command attempt witnesses；存在 report-owned attempts 时仍保留原有检查，不能据此声称所有撤单 O(1)。
- [dafb20b](https://github.com/ligl/nautilus_ctp/commit/dafb20b165965518915feb4d9ee1b766a0403c8b) 锁定 Core TradeId(StackStr) 最大 36 bytes，snapshot-derived synthetic ID 正常 native volume 来源 i32，使用栈上 36-byte buffer 与 TradeId::from_bytes，消除 format! 临时 String；保持 CTP-hex timestamp-hex volume 文本、错误拒绝和去重语义；新增与旧 formatter 的边界等价测试。此结论不适用于 Core VenueOrderId(Ustr)。

仍需处理/实证：
1. P0 仅保证正常同步报撤单不主动查询；account_refresh_interval=None 仍由 command/private revision 触发 account query，Some 按周期合并，明确 QueryAccount 不受周期限制。异常 physical rebase 串行两次 query。优先级 shutdown > native private > route change > request > automatic refresh；持续私有回报、已发 query/pacing 均可能延迟新命令。不能删掉 Reported Account 的事实来源，也不能未验证 CTP 请求/响应相关性就并发、抢占或增开 native session。下一步实测 query count、RTT、queue age、priority starvation；不改变当前刷新策略。
2. Core logical_close_available 调用 pinned Cache::orders_for_position 返回 Vec<OrderRef> 且扫描历史关联订单；当前无已确认的等价只读 iterator API。不能以另建 Adapter logical position ledger 绕开 Core。多腿 prepare_close_list 仍有重复逻辑检查；先用 close/list benchmark 测量，区别 physical reserve O(1) 与 Core logical validation O(n)。
3. Submit prepare 持有/clone InstrumentAny，入口另 clone 给 on_instrument；动态 definition handoff 与真实订单约束不能省略。Report trade witness 首次深拷贝完整 native TradeSnapshot，held replay 还会复制；后续评估沿现有 Arc<InvestorRow<TradeSnapshot>> 统一持有，而非第二份事实表。Local typed trade 多次 identity format / lock，标准 order report 仍有两处 canonical VenueOrderId 构造；保留跨路径验证，未做盲目合并。Core Ustr 的 venue/metadata interning 亦不等于无分配。
4. MD P1 消除明确文本分配及全市场 per-tick deadline scan，不证明 Jiff parser、mpsc block、Core dispatcher marker、CustomData、Deltas、状态扩容无分配。Depth 和 Deltas 同档订阅时重复 depth projection；五档有界，待 profile 决定是否共享。DataPublisher 每 256 events marker/handler rearm 有控制事件和分配，正常 publish 无 await；不得删除 backlog/gap 证据来优化。Callback queue 及 worker select 仍有同步、原子和 timer 成本，无 per-tick spawn。
5. 额外正确性发现（独立于性能）：Core TradeId 36-byte limit；SDK 6.7.13 ThostFtdcTradeIDType[21] 可容纳最多 20 字节常规 NUL-terminated ID。当前 canonical instrument:day:trade 格式如 rb2701-XSGE.CTP:20261214:... 固定前缀 25 字节，剩余 11；无法由 header 证明所有柜台 TradeID 都满足该限制。当前超长会 fail closed，非已观察实际柜台错误。需要六市场真实 TradeID 长度/唯一性契约与向后兼容 identity 研究；不得截断、任意 hash 或改写已持久化 ID。本轮仅修复 synthetic MD ID 的临时分配。

P3 measurement boundary 复审：现有 M5 28 execution keys 不是完整命令 handoff（submit_prepare_open 不包括 native insert/cancel 或 Core apply），16 Data round 不包括实际 SPI queue/worker deadline/dispatcher；2 strict zero keys 仅 raw_snapshot copy 与 unchanged inventory。无 lock wait/hold、native query RTT、queue age、peak RSS 证据；后续补真实 workload/同机对比，再决定结构级优化。当前容器 command -v rustc/cargo 均无结果，本轮未编译、未运行 Rust tests、未进行性能实测。多文件提交为一组候选，以最终 main 验收；不改变生产 send gate、不修改 Core、不增加异步任务/原生请求。

### 13.70 静态终审：原生成交身份表达与 Core 命令契约（2026-12-14）

以 a371584 为起点，继续 §13.69 的正确性问题，不修改交易权限、经济规则或 Core pin。

- 固定 ctp2rs f5d1e3244bb1e8831742e0efbe7a707780e39261 的 [CTP 6.7.13 DataType header](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcUserApiDataType.h#L189) 与 [OpenCTP 所用 6.7.11 DataType header](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.11/v6.7.11_20250617_api_traderapi_se_linux64/ThostFtdcUserApiDataType.h#L183) 均定义 TThostFtdcTradeIDType[21]；普通 NUL-terminated 内容最多20字节。TradeField 分别含 ExchangeID、TradeID、Direction、OrderSysID、TradingDay、InstrumentID 等字段，但字段声明不能证明六所 TradeID 的唯一性、长度分布、跨 session/交易日复用或方向作用域。
- 固定 Core 663695d 的 [TradeId](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/identifiers/trade_id.rs) 使用 StackStr，new_checked 与 from_bytes 的最大容量均为36字节。现有 canonical identity 为 instrument:trading_day:trade_id。例如 rb2701-XSGE.CTP:20261214: 固定25字节，仅剩11字节；1/2/3 字母 product 分别剩12/11/10字节。这是表达能力缺口，不是已观察柜台错误。不能由 SDK 容量推断实际一定超长；当前超长 fail closed，禁止截断、哈希代替原始身份、猜测跨市场唯一性或静默改写已持久化的 ID。
- [ee5583b](https://github.com/ligl/nautilus_ctp/commit/ee5583bdf15101efdaa585e3c09262f21d3ec2e3) 将 native_facts::trade_id 与 TradeIdentity::new 的最终编码统一到私有 encode_trade_id；日/原生 ID 验证仍由各原有入口承担，不重复校验，不改变成功 ID 的字节，不绕开 Core 校验。不可表达时错误给出 instrument/day/encoded_bytes；新增六市场、1/2/3 字母 product 的合成边界样本（36字节成功、37字节拒绝、空/冒号/空格/非ASCII ID、非法日期）。这些是编码契约测试，不是实际合约或原生 TradeID 证据。未改变去重/恢复 key、VenueOrderId 或 Core 类型，也未解决全部长度兼容性。后续先用权威原生证据确定原生标识唯一性域及持久化兼容，再决定是否有无碰撞、可复现的表达；若 Core 无法表达，保留限制并评估上游契约，不另建本地持久化身份账本。
- 核对 Core [OrderList::validate](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/orders/list.rs) 已拒绝空和重复成员，当前 prepare_close_list 在索引 prepared[0] 前已执行 validate 且检查列表长度一致，不是空列表 panic。Core [Strategy::cancel_orders](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/trading/src/strategy/mod.rs#L695-L790) 正常构造同 instrument、同发起策略的子命令；[ExecutionEngine](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/engine/mod.rs#L3067) 转发 batch。Adapter 当前按每个 exact child 的 Cache 归属验证，cancel_collection_preserves_core_scope_and_member_identity 明确保留已证明的跨策略 batch 成员。未发现足够依据将父 strategy_id 改成额外授权边界，保留现行行为及测试。CancelAll 的 venue/client/account/instrument scope 亦保持。
- 回读 live MD 最早 deadline owner cache：配置变更全扫、owner 推迟或退休重算、其他合约只在更早 deadline 时替换、close_due 后全扫；冻结 FIFO cutoff 独立。此次未发现可证明的遗漏，不凭推测重写 timer 或增加新队列。

验证：本轮容器 command -v rustc/cargo 均无输出。对前一轮 M5 parser 与 self-test 从源码回读后提取执行 Python 3.13.5，实际得到 Execution 1 valid/9 rejected、Data 1 valid/6 rejected，owner 日志16条 Data 记录全部通过。该执行发生在本轮，补证上一 checkpoint 中的 parser 结果；没有执行整仓脚本、Rust 编译、SDK 或性能测试。新 TradeId Rust 测试待本机集中验收。生产发送限制与 M3/M5 外部证据门禁保持。

### 13.71 Execution 生命周期静态复审：独立报告终结边界（2026-12-14）

基线 42a81d9。回读 execution.rs 的 connect/begin_shutdown/drain、pending/targeted/independent report task、initial/repeat mass，以及 worker.rs 的 generation 分配、inactive read-only reconnect、队列 drain、private activity、同步 submit/cancel 和 routing.rs 的 active route/fault 生命周期。保持 Nautilus Core 为逻辑订单、持仓、账户和 reconciliation 的唯一消费者。

- 确定性缺陷：register_external_order/on_instrument 的归属或定义错误通过 record_fault 使 active report route 失效并通知 Worker；Worker 发现 fault 到退出并清零 Generation 之间存在窗口。原 pending/targeted/independent Core-thread finalizer 仅检查 generation/transport/activity revision，无法观察不伴随原生回调的 route fault；已经采集的 order/position report 仍可能返回成功。修复 [9228e38](https://github.com/ligl/nautilus_ctp/commit/9228e3807d8c5d845b4f832d5755204a06188e12)：三种任务准备阶段以及投影前、返回结果前检查同一 generation 的 route health，复用现有 ensure_healthy，不增加新的状态机或异步请求。尚未安装 route 的合法独立查询仍允许；不将 route fault 当作 transport 断线。此检查不能证明返回后的 Core apply 与 native callback 原子化。
- [1d09155](https://github.com/ligl/nautilus_ctp/commit/1d091558eb449ae86c82f2d9e3f85b32cbe68382) 在既有 startup_report_requires_complete_consistent_queries 的模拟 Worker 测试中，保持 generation=1、transport 有效及 activity revision 不变，注入投影过程中的 route fault，验证 finalizer 拒绝；此前采集的 targeted/independent report 同样拒绝，后者不得进入 projection；新 report task 不得建立。保留原跨 generation 和 activity revision 的拒绝测试。未改变 native fixture 断线测试或已有经济事实断言。
- 生命周期静态核对：inactive read-only reconnect 可以更换原生 session/账户观测，但不能自动恢复 private routes；已 active 的 route 或 isolated command owner 发生故障走 terminal 路径，关闭 admission 并 drain 确定未发送队列；现有 attempt/witness 不因连接变化被假定为成功或失败。同步 SDK handoff 不放入可取消的 read-only future，停机时未开始的 batch suffix 单独拒绝。以上为静态契约核对，不是所有 native shutdown/reconnect race 已验证。
- 保留待审查：direct QueryOrder/QueryPending 在 Worker 内 enqueue，与 Core-thread report task 是不同交付边界；query-first fee witness 与最终报告可交付性并非同一事实；initial route activation 不等于 Core apply ACK。继续按各自实际消费者及现有测试审查，不引入第二套持久化账本、通用事务协议或重复对账机制。未知历史费用、gross venue position identity、真实跨日及生产门禁仍受原约束。

验证：回读上述两个 GitHub commit diff；当前容器 command -v rustc/cargo 无输出。未执行 Rust 编译、单元测试、SDK fixture、柜台或性能测量。新增模拟 Worker 回归随双 SDK 本机集中验收；不宣称新 HEAD 通过。

### 13.72 Execution 生命周期静态复审：Worker 直接查询、原生订单事实与报告交接（2026-12-14）

基线 c6f5496。继续 §13.71，不改变 Nautilus Core pin、生产 native-send gate、费率计算规则或持久化身份。

- [8b8f853](https://github.com/ligl/nautilus_ctp/commit/8b8f8537c2ce7925737b69b0b4b938e4e200b19a)：TraderSession::collect_report/query_instrument_orders 已经验证查询期间 activity revision，但其成功不是后续投影/交付的证据。Worker 的 direct QueryOrder 只在投影前验证 revision，QueryPending 在查询结束后缺少显式 revision/route-health 复查。统一现有同步查询边界的 ensure_order_query_cut，检查 nonzero/current generation、transport validity、原始 activity revision、route health，覆盖查询前、投影前、投影结果返回/入队前；不增加原生 query、async task、order ledger 或常态报撤单步骤。未激活 route 的合法只读查询仍允许。QueryPending 若已观察到原生绑定事实而最终交付失效，不能撤销或凭空改写该事实，也不能清除 acceptance_report_pending。此检查不是原子远端快照、跨线程原子 enqueue 或 Core apply ACK。
- [21b1d8f](https://github.com/ligl/nautilus_ctp/commit/21b1d8f345c5485c2a6854ee79097a38171fa037)：direct QueryOrder 原来将 try_send_execution_report 与 mark_query_cancel_enqueued 的错误一起当作普通查询失败记录警告；QueryPending 则传播此类错误。锁定 Core 的 emitter::try_send_execution_report 仅证实入队、错误为未初始化或关闭的 delivery channel。将直接定向查询的投影 Result 与 Core enqueue/本地进度更新分离；前者失败仍可独立记录，后者错误传播至 Worker run。活跃 route 不做 read-only reconnect、走既有 terminal/drain；取消进度只在 enqueue 成功后更新。不声称所有 query 错误可重试（QueryGuard 仍可使 transport 失效），不改变只读重连预算。
- [5bc1582](https://github.com/ligl/nautilus_ctp/commit/5bc1582e06c5857008d39c096b27576f122317ad)、[2cb6964](https://github.com/ligl/nautilus_ctp/commit/2cb6964c33215174ac8933ba2e01f6fa2b1097a1)：report-owned witness 已检查 native order stable terms，TerminalReceipt 也验证 InsertDate/InsertTime；活跃本地绑定的 SPI、pending query、scoped query、physical rebase 原先未完整重核。复用 native_facts::check_native_order_terms 对首次已绑定 native row 校验不变量（包括 insert_date/time），保留原有 raw OrderSysID、状态、累计数量、Core identity/经济事实检查；scoped query 仍只有 normalized OrderSnapshot，不能声称已验证原始填充字节。新增测试分别用 SPI/查询重放合法 resting row，再改变 InsertTime，要求拒绝、不交付新事件、不退休订单、原始绑定不变且撤销 isolated availability。增加稳定字段比较，无新的复制/分配或异步工作；实际性能影响待测。
- Query-first commission witness 复核：independent_fill_reports 在选定批次全部投影验证后 retain_query_commissions；在同一 route lock 下先验证全部已有 witness、容量及经济事实，再提交新增 Query witness。Query 不属于 report_covered；后续私有回报复用首笔 fee，不能以已查询为由抑制真实 fill。LocalObserved/ReportObserved 不等于 Enqueued，Held 与 Query 不等于 Core apply。既有 all_market_external_private_fee_shares_bound_rates_without_repricing、local_held_trade_keeps_first_fee_and_duplicate_does_not_reprice、held_report_preserves_original_fee_and_never_infers_mixed_close_allocation 覆盖这些语义。查询完成后报告可能因其他批次/最终快照检查失败而未交付；保留已验证的原生事实/首笔费用不等于完成交易对账，不回滚或重定价该 witness。当前未发现需要重写 fee witness 的确定性理由。对不同回报时间、实际六市场费用及 Core 应用仍需独立证据。
- Initial MassStatus consumer：锁定 Core 663695d 的 [LiveNode::perform_startup_reconciliation/reconcile_startup_mass_status](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/mod.rs#L927-L1073) 等待 client.generate_mass_status，接收 Some 后由 ExecutionManager 应用，检查 unresolved_positions；[manager](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L761-L876) 有自己的 raw publication/fill keys/调整报告处理。Adapter activate 发生在报告组成后而非 Core apply 完成后；Startup witness 仅代表本次快照内的原生覆盖，不是逐笔 ACK，不应开启生产发送。保留当前账户与交易报告职责、真实 fills/未知费用 fail-closed、gross mismatch 保护，不构造第二套 reconciliation 或本地持久化。仍需 actual LiveNode consumer tests 验证 startup 交接、取消/超时与 late callback，不能以 Core engine 单元调用代替 manager/runner 实际时序。

验证：本轮实际回读四个实现/测试 commit diff；容器 command -v rustc/cargo 无输出。新增 direct_order_query_cut_rejects_stale_or_faulted_evidence 是确定性 guard 单元测试（inactive/active、revision、generation、fault、transport），非完整 native race 或关闭通道端到端测试；新增 bound-local SPI/query 测试未编译。未运行 Rust、SDK 或性能测试。后续集中处理 terminal receipt/迟到成交的 remaining consistency 及 deferred 验收项映射，不扩大实现范围。

### 13.73 静态终审收口：TerminalReceipt、剩余证据及集中验收（2026-12-14）

基线 8a1b367。完成本轮 §13.65–13.72 所列的剩余静态检查范围，进入候选验证而不是生产验收。未执行新 HEAD 的 Rust 编译、SDK fixture 或性能测量；不将旧 commit 的 PASS 继承为新 HEAD 的 PASS。

**迟到回报与资源边界。** 核对 orders.rs 的 retire/TerminalReceipt/observe_private/observe_command、routing.rs 的 native witness/coverage 以及已执行 fixture 入口。订单退休只将活动对象换为较小的 terminal protocol witness，保留 LocalOrderIdentity、原始 selector、command attempt 和 trade witness；不是删除事实或 Core 状态。相同已入队 TradeID 不重复发布；经济冲突不能作为普通重放；terminal 新成交保留标准 report delivery 路径并使物理库存失效，不能直接修改已结束 typed order 或推断 Core 修复完成。Held/Observed 不可当成 Enqueued；非零累计成交及 first fee 不能被 TTL 清除。现有固定容量预算仍可能拒绝单会话后续工作，真实峰值和安全回收边界未证明，不新增 LRU/TTL/跨日账本。正常 CTP session 生命周期与 Core 事实保留分别验证。

[517cd27](https://github.com/ligl/nautilus_ctp/commit/517cd276a24ba82288d28641e3d07b2856828362) 修复 TerminalReceipt::verify_order 使用 report_state 而非直接 state，与正常 report 投影的 canceled 约束对齐：剩余可撤数量为正、remaining 只能是零或 quantity-traded，保留原始撤单数量和时钟证明。现有 recovered_trade_cannot_bypass_a_pending_trade_identity 新增合法 0/1 及非法 -1/2 反例。不是实际交易所字段分布的新证据，不宣称 terminal recovery 全部解决。[70112e2](https://github.com/ligl/nautilus_ctp/commit/70112e232d5273a3c9a5d01b85b9b913fd53d302) 修正 Provider discovery fixture 旧日志中的 snprintf 截断警告：固定三字母生成 ProductID 的精度，保持 512/4097 合约生成语义。容器 GCC 独立等价性程序以 -O2 -Wall -Wextra -Wformat-truncation=2 -Werror 编译执行，4097 个生成 symbol 完全一致；不是完整 SDK header/fixture 编译。

**Deferred / Blocked 映射。** 依据当前 tests/regression/run-project-validation.sh、run-execution-account-validation.sh、run-data-closeout.sh 与 run-native-command-fixture.py；以下状态保持原门禁。现有 isolated fixture 已覆盖部分标准消费者，不等于实际外部业务覆盖。所有候选新增测试等待本机结果。

| 顶层 case | 已有实现或证据入口 | 关闭所缺证据 |
| --- | --- | --- |
| native-evidence-intake / DEFERRED_EXISTING_CAPTURE | Data replay、已有合约查询 capture 入口 | 当前可用原始 capture、scope 和独立 oracle |
| real-native-market / DEFERRED_EXTERNAL_ENVIRONMENT | MD controlled recovery/delivery timing | 真实独立 fronts、多品种跨时段及真实延迟 |
| historical-research / DEFERRED_NOT_CURRENT_ACCEPTANCE | JoinQuant/WH6 研究与现有历史工具 | 独立研究任务，不是本轮回归的假失败或通过 |
| standard-execution-reconciliation / DEFERRED_R1_R5 | public-mass 六市场、public-rates、explicit/partial/full lifecycle、R1/R2/R3/R4 isolated consumer | 实际 LiveNode/Manager/runner 的全部目标范围和真实原生事实；不能用旧九个 legacy fixture 名称直接替换成 PASS |
| execution-history-recovery / DEFERRED_ORIGINAL_IDENTITY_AND_FEE | Core Redis two-process public-replay/r3-covered/r4-rollover，original identity 与 fee gate | 原始历史身份/费用完整覆盖，未知费用、TradeId 容量及跨日历史；不以费率重新定价旧成交 |
| execution-gross-recovery / BLOCKED_CORE_NO_VENUE_POSITION_ID | directional report、gross mismatch fail-closed | Core 可表达的双边 gross position identity 与实际 consumer 证据 |
| execution-nonempty-send / DEFERRED_NATIVE_BASELINE_AND_OWNERSHIP | working-recovery 六个场景、physical refresh、rate-admission、R2 close availability | M3 实际 native baseline、混仓/今昨、冻结、费用及归属的完整证据；生产发送仍禁用 |
| execution-safe-retirement / DEFERRED_LATE_CALLBACK_COVERAGE | bounded terminal/attempt/held witnesses、late callback/duplicate tests | 迟到窗口与安全回收边界、单会话峰值及跨 generation 证据 |
| execution-rollover / DEFERRED_NATIVE_EVIDENCE | next-day lifecycle、r4-rollover persistence、prior-active-conflict | 真实交易日切换、隔夜持仓、今昨转移及重新登录证据 |
| execution-long-session-performance / DEFERRED_BENCHMARK | M5 28 keys、Data 16 keys、Allocation Profiling、bounded soak | 最新候选同机 Release/alloc A/B、会话峰值与可解释预算，不要求无意义的多日持续连接 |
| production-execution / BLOCKED_R1_R5_ACCEPTANCE | production native_send_enabled 恒 false，fixture 允许受控调用 | 上述实际范围验收、未决经济语义及生产准入单独评审 |

Nested execution 旧九项 trader-fills/trader-fills-overnight/trader-fills-multi/trader-fills-detail-mismatch/trader-fills-private-live/trader-fills-command-replies/trader-fills-stop-during-recovery/trader-fills-new-order/trader-fills-private-trade 继续显式 deferred（每 ABI），不是当前 runner 未执行的九个普通单元测试；其标准替代覆盖部分分散在 public-mass、r1-fill/r1-partial、r3/r4、native_protocol、生命周期及命令 race fixture。不能按名称机械解除 gate。Data closeout 仍含 real-independent-fronts、real-multi-product-oracle、real-native-latency、parquet-catalog-roundtrip；JSON storage write/read 不是 parquet 证据。

**统一验证入口（Owner 恢复本机后执行；现在不要求执行）。** 固定 clean main，记录 HEAD、SDK header pin、CPU 与 Rust 工具链；不执行真实柜台操作。full release 已包含双 SDK unit、native commands（含 rate-admission、working-recovery 与命令竞态场景）、Redis persistence（若 Redis 可用）、provider/MD/data 回归、Data A/B 及 soak，无需先单独重复 full 或 rate-admission。M5 与 alloc runner 独立，不能从 full release 的 EXIT_0 推断其通过。

```bash
cd ~/workspace/nautilus_ctp
git pull --ff-only origin main
unset CTP_API_INCLUDE_DIR
set -o pipefail
./test.sh --full --release 2>&1 | tee /tmp/ctp-full-release.log
# 仅在前项实际执行的回归无失败后运行：
python3 tests/regression/run-m5-baseline.py --family both
python3 tests/regression/run-hotpath-alloc.py --family both
```

M5 默认 repeats=5，alloc=3；与旧 2ceb10d 基线按相同机器/SDK/环境参数和 workload 对比，只有完整可比 evidence 使用 compare-m5-baselines.py BASELINE_DIR CANDIDATE_DIR。旧 41ee4e2→4c3c7a4 Raw 回归 +5.21% 仍需新 A/B 判断；不证明某项优化已经消除它。保存完整 evidence 目录、status.tsv/nested status、SHA256SUMS 与 M5/alloc 输出，不只保存 EXIT_0。所有本地或原生测试需记录实际 HEAD；未取得新测量不承诺性能改进。真实 SimNow M3、历史与 Core gross blocker 不包含在上述离线命令，另行按既定真实环境方案验收。

静态终审阶段状态：STATIC_REVIEW_COMPLETE_FOR_CURRENT_SCOPE / CANDIDATE_BUILD_AND_REGRESSION_PENDING / M5_MEASUREMENT_PENDING / PRODUCTION_EXECUTION_BLOCKED。此处收口的是已规划的静态审查范围，不是穷尽所有缺陷；在有新的确定性证据或验证失败前，不继续推测性重构。保持上游 Core、交易费率、生产准入不变。容器确认仅有 GCC 无 rustc/cargo；新增 Rust 反例未编译。不得将静态收口记作测试通过。
