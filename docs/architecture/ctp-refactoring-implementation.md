# Adapter 运行契约

工程使用 NautilusTrader 0.72.0（`02c03cc`）与 ctp2rs 0.2.0（`c116be68`）；具体 revision 以 [Cargo.toml](../../Cargo.toml) 和 [Cargo.lock](../../Cargo.lock) 为准。官方 CTP 6.7.13 是唯一支持的原生 SDK ABI，其绑定始终编译；离线历史消费不需要加载 SDK 动态库或建立原生会话，md-store 仍可作为独立 package 构建。版本、运行库来源和柜台验证不可相互替代。

## 连接、会话和原生资源

[ctp_api](../../src/ctp_api) 持有原生会话、回调队列、查询关联和流控。回调复制必要字段入队，不跨线程持有 Core 的本地状态。按请求身份、会话代次、查询范围、最后一行、错误和释放结果判断完整性。超时不是请求已取消；旧代回报不得污染新代，报单结果未知不能自动重发。

MD 的有序前置表示同一逻辑服务，传输恢复不等同数据连续或交易就绪。Trader 使用一个前置；当前没有 Trader 自动多前置切换。配置和日志只用脱敏身份。[运行库兼容校验](../../src/ctp_api/native.rs) 只接纳与构建相符的锁定官方 CTP 版本。原厂 6.7.13 工厂带 `production_mode` 参数；版本前缀本身不是完整 ABI 证明。

每代原生句柄及回调队列一旦失效不能因后续 connect 回调恢复。SDK `Release` 交给独立线程；显式 close 最多等待 2s，超时、Release 未正常返回或未能启动释放线程，都**不**授权复用槽位或提前销毁 SPI、流目录等资源。只有正常释放、销毁资源后才能启用下一代。不保留针对第三方 SDK 的回调静默等待；真实 ABI 生命周期验收及历史边界见[迁移记录](../testing/ctp-single-sdk-migration.md)。

从 MD 入队到 [Core 分发](../../src/data/publication.rs)是两道边界。后者用同 FIFO 的私有标记检查每批 256 个事件的分发进度，停止时等待标记及未标记尾部排尽。分发确认不是策略成功处理，也不证明柜台数据完整；过载不通过悄悄丢帧来维持“连续”状态。

部署配置与运行时资源分离：[config](../../src/config/mod.rs) 提供可复用的原生客户端 Config，[Settings](../../src/config/settings.rs) 是严格 Serde 文件层 DTO，保存环境变量引用与原始日历目录，不序列化含 `SecretString` 的真实凭据或编译后的 `TradingCalendar`。转换经既有文件日历加载并在内存解析完整凭据集合，产出标准工厂接受的原生 Config；其余构造、业务校验、连接、对账和只读准入不变。相对 SDK、日历路径均由宿主指定的部署目录锚定。具体配置示例见 [README 部署配置](../../README.md#serde-部署配置)。

## 行情、日历、Provider 与历史

| 模块 | 当前职责与边界 |
| --- | --- |
| [Calendar](../design/trading-calendar-module.md) | 只读的本地日期与时段事实；区分确定休市和覆盖未知。日历即使在仅订阅 Quote/Book 时也需要；它不发布实际市场状态，也不决定委托可否成交。 |
| [Provider](../design/ctp-instrument-provider-design.md) | `InstrumentProvider` 精确、批量及支持范围内的全量查询。验证原生定义、范围、唯一性、结束标志和释放；完整后提交 Store。Data 冷路径重检 Core Cache，保留已有非市场字段；冲突拒绝，不直接改 Cache。 |
| [Data](../../src/data.rs) / [Replay](../../src/data/replay.rs) | DataClient 持有宿主生命周期及 Cache 接口，[订阅意图](../../src/data/subscriptions.rs)与[原生会话](../../src/data/live_session.rs)各自组织；Live 和 Replay 共用[逐合约投影](../../src/data/projection.rs)。每合约共享源时间与累计量观察，按各投影的字段和订阅准入生成快照、Quote/Book、快照派生 TradeTick 及 Bar。快照正差不能恢复真实逐笔或主动方。断线影响相应窗口，不跨缺口补造数据。 |
| [Bar 聚合](../design/ctp-bar-aggregation.md) / [发布](../design/ctp-bar-publication-refactoring.md) | 每周期维护自己的窗口；持仓量扩展与标准 Bar 共用聚合。实际品种范围、半秒归属和收线边界见专题。 |
| [md-store](../design/ctp-md-store.md) | 可选录制旁路、后台写入、离线对账与有条件修复、独立多周期聚合。盘中和盘后只持久化 CtpBar 分区；标准 Bar 是同分区的读取投影。Live 和 Backtest 经既有客户端接收历史，不从原生 SDK 请求不存在的历史 K 线。 |
| [离线历史入口](../design/ctp-md-store.md#离线历史读取与计划窗口) | 共用 Calendar 和生产 Bar 分窗逻辑，提供计划窗口；`md-store` 可单独启用以读取可见记录。覆盖判断与原生行情连续性分离，不引入第二套聚合算法。 |

## Execution：命令、报告与恢复

[执行客户端](../../src/execution.rs) 和[执行模块](../../src/execution)通过标准事件与报告连接 Core。**非测试构建的原生报单与撤单发送恒关闭**。认证成功、账户就绪、生产模式参数或隔离测试通过均不开放发送。

执行客户端准备标准[报告任务](../../src/execution/report_tasks.rs)，[报告模块](../../src/execution/reports.rs)按订单、成交、持仓与 MassStatus 组织转换；[私有事实路由](../../src/execution/routing.rs)维持唯一代次锁及交付见证。[TraderWorker](../../src/execution/worker.rs)持有串行原生请求和生命周期，[LocalOrders](../../src/execution/orders.rs)持有本地原生选择器索引及终态见证，隔离发送准入与[物理可用量](../../src/execution/worker/availability.rs)不改变 Core 的标准订单/仓位所有权。


- **标准查询和报告。** 账户为 reported 而非 calculated。启动 MassStatus 遵守请求的合约范围；查询完整性和经济事实在相应范围内验证。实时私有流仍按会话处理。显式方向零仓与缺行不同。显式的单向数量差异交给 Core 应用真实成交并判断对账结果；仅保留未覆盖的非零敞口、缺少开仓覆盖的平仓以及无原生仓位身份时可能被净额掩盖的双向敞口约束。运行期可报告同一合约两个方向的数量；启动时若现有开放仓位及未入账、已归属的实际成交均支持 Core Netting，保留原生查询实报的多空两条方向报告（含零），由 Core 比较净量和两侧数量。Hedging、混合 OMS、无法归属的双向敞口及缺失必要方向仍受覆盖约束。适用宿主必须启用仓位报告并禁止合成仓位纠正（`filter_position_reports: false`、`generate_missing_orders: false`）；锁定公开 factory/客户端接口无法强制该 Core 配置。
- **身份、订单及迟到成交。** 使用原生订单/成交身份和代次证据；接受确认过的事实并按标准路线交付。重复回报去重，冲突不作为重放。对累计成交、撤单剩余和迟到成交分别检查：真实执行时间不晚于已知撤单时间；先交付合格未入账成交，再完成相应终态。不能凭接收顺序认定交易顺序，不能仅据终态删除仍需的见证。
- **标准订单意图（E1/E2.1/E2.2）。** CTP 客户端默认 Hedging OMS，遵循 Core 策略的 Hedging/Netting 覆盖。Hedging 使用命令的明确仓位关联或 ReduceOnly 命令省略 PositionId 时 Core 已有的精确订单仓位索引；Netting 从 Core Cache 的策略及合约取得唯一且作用域一致的仓位，允许命令省略 PositionId。新仓、同方向加仓及已关闭且无冲突工作单的仓位重开映射 Open；关联开放仓位的反向订单（含非 ReduceOnly）映射 Close 意图，须完整满足逻辑与物理可平量。ReduceOnly 必须对应方向相反的开放仓位；跨零仓和无明确目标的减仓拒绝。DCE/CZCE/CFFEX/GFEX 的无标签减仓单腿结构映射为 Close；SHFE/INE 的无标签减仓先保留为未分配的日期桶意图，在 Worker 同一代次/交易日的有效物理库存上执行 `CtpExecutionClientConfig.close_priority`。None 不设默认优先级、仅唯一足量单桶可执行；Some 使用既有 TodayFirst/YesterdayFirst/TodayOnly/YesterdayOnly 完整分配语义，只有分配结果恰为完整单腿时才发送对应 Offset。优先桶部分足量产生两腿时即使另一桶能单独满足也不改优先级；须跨桶、策略所限桶不足、物理量未知或无配置的双桶歧义时拒绝。不隐式拆单、缩量、发送普通 Close 或变更显式 Offset；独立 OrderList 的每笔减仓使用相同原生偏移规则及 Core 逻辑可平量；普通 Close 市场不应用日期优先配置。可选 `ctp.offset` 保留精确控制，标签重复、未知或与标准意图/交易所规则冲突时拒绝。恢复从 Core 初始化和关联重建可确定的意图；自动日期桶平仓依据已确认原生委托身份、条款及已保留成交 offset，不根据当前库存重选或重发；成交后获得的开仓 PositionId 不作为原始平仓目标；未成交的恢复加仓保留 Core 关联。Hedging 中无 Core 订单仓位关联的 ReduceOnly 仍拒绝，即使当时只有一个反向开放仓位。Adapter 的 CacheView 只读，无法建立持久 Core 关联；首次成交的唯一反向仓位回退不能保证提交与成交之间的目标稳定。Netting 可复用现有唯一 Core 仓位。已归属的标准订单报告保留 Core 原始 ReduceOnly 标记，实际 native offset 独立用于成交、恢复和方向覆盖校验。结构识别不扩大隔离发送范围或正式构建能力。
- **跨日期桶平仓计划（E2.3）。** 原生策略可用 `close::plan_position_close(&cache, position_id, quantity, priority)`（可由 DataActorNative 的只读 Cache 借用调用），从精确 Core PositionId 取得账户、合约、方向及扣除已交接/在途/活动减仓后的逻辑可平量，读取对应账户/合约的 `CloseAvailability` 最新缓存快照。与执行命令预检共享逻辑可平量算法；None 在日期市场仅允许唯一完整桶，显式优先策略允许有序两腿，普通市场忽略日期优先策略。计划不预留、无发送权限、不保证时效或原子完成。各腿由调用者使用独立 ClientOrderId、同一 PositionId、ReduceOnly 和显式 offset 标签分别走标准 Strategy.submit_order / RiskEngine / ExecutionEngine；Core Reducing 不接受 SubmitOrderList，不能用列表或 Adapter 隐式子单绕过。每腿须独立通过风控和现有逻辑/物理准入，独立处理拒绝、部分成交、撤单及重新规划。未改变单笔订单自动选择、列表边界、恢复身份和发送门禁。
- **限价单有效期（E3.1）。** 标准独立 Limit 支持 Day、IOC、FOK；分别编码为 GFD/AV、IOC/AV、IOC/CV，订单快照、报告、身份匹配、恢复及物理冻结沿用精确有效期，不将未知原生条款猜为 Day。已接受的即时单非排队终态按真实累计成交量投影为 Canceled，全部成交为 Filled；不得因 FOK 条款丢弃异常但已确认的实际成交。即时单缺少 CancelTime 时，使用已有终态观察截止时间作为成交证据上界，不声称是交易所撤单时刻；存在原生撤单时刻则继续严格验证。独立 OrderList 同样支持 Day/IOC/FOK 限价成员；GTC 及其他未证条件不开放。六市场隔离验证仍须与真实柜台准入分别判断。
- **即时市价单（E3.2a，结构、报告及隔离执行）。** 对 DCE 的 Market IOC/FOK、CZCE 的 Market IOC，标准 Market 初始化不带价格，原生编码为 AnyPrice + IOC + AV/CV，LimitPrice=0 是协议占位而非委托价。只识别明确市场、同样的原生条件及精确零占位；报告为 Market、无 price，成交校验保留身份、日期、数量及真实成交价，不增加虚构的限价约束。原生回报若带非零价格、转限价或其他条件则不猜测。此转换路径限明确的 AnyPrice 市场与即时有效期；DCE/GFEX Market IOC/FOK、CZCE Market IOC 的隔离执行已实现，实际柜台准入待证。具体交易所证据与剩余问题见[验证记录](../testing/trader-checkpoint.md#e32a即时市价单结构和报告待验收)。
- **SHFE/INE 市价保护意图（E3.2b，未放行原生转换）。** 使用标准、可持久化的 Core MarketOrder 初始化 tags 表达调用者明确给出的 `ctp.protection_price=<decimal>`；仅 SHFE/INE 独立 IOC/FOK Market 接受此扩展，必须唯一、正值、精确 Decimal、符合合约价格网格，不能填入 Market 初始化 price、用于 Limit 或其他交易所。原始保护价与限价分别保存；恢复以初始化 tag 为准，Core 后续 OrderUpdated.protection_price 若存在必须一致，任何历史冲突不能由最后一次覆盖消除。原始意图不证明当日涨跌停板、适用数量或会话有效，也不赋予报单权限。当前标准报告不能独立、无损恢复外部 Market 的 protection_price，CTP 6.7.13 新市价报单及回报字段尚无直接证据；因此 native_order、prepare_member 与原生活动恢复仍拒绝带保护价的 Market，AnyPrice 正价格回报仍不猜测为保护价或 Limit。禁止自动取涨跌停价、隐式限价替代、另建持久化或提前制造 OrderUpdated。相关[验证记录](../testing/trader-checkpoint.md#e32b保护价意图与恢复待验收)。
- **CFFEX 深度市价（E3.2c，结构、报告及隔离执行）。** 独立标准 Market IOC 必须通过原始 Core 初始化 tags 明确选择 `ctp.market_depth=1` 或 `ctp.market_depth=5`；分别映射 BestPrice/IOC/AV、FiveLevelPrice/IOC/AV，LimitPrice=0 仅为占位。不接受缺省/重复/其他档位、Limit 附带档位、保护价混用、其他交易所使用档位、FOK/Day/GTC 或转限价。原生快照及现有有界订单见证保留档位；本地恢复重读初始化，已证明身份的查询/对账核对原始档位，重复原生事实不允许档位改变。标准 OrderStatusReport 只能表达 Market IOC 的状态、成交量及无限价属性，不能独立恢复外部原始档位；不伪造初始化 tag，外部对账物化的订单不要求原本不存在的 tag。无行情替代、无额外持久化、无 Core 修改。一档/五档 IOC 已通过隔离执行；实际柜台及合约准入待验证，正式发送门禁保持关闭。转限价另行处理。见[当前验证记录](../testing/trader-checkpoint.md#e32c中金所深度市价语义待验收)。
- **GFEX 即时市价（E3.2d，结构、报告及隔离执行）。** GFEX 期货的市价 FAK/FOK 复用已有无用户保护价的独立 Market IOC/FOK 路径：AnyPrice/IOC/AV 或 CV，LimitPrice=0 为协议占位；交易所按方向的涨跌停板参与撮合，不由 Adapter 读取当前行情生成伪限价。订单报告保留 Market、原始 TIF 及真实成交事实；未知组合、非零占位、深度/保护价标签、Market Day/GTC、剩余转限价仍拒绝。规则及通用 CTP 结构有证据，GFEX IOC/FOK 隔离执行已验证，当前 6.7.13 实际柜台请求、回报及合约准入仍未实证；详见[验证记录](../testing/trader-checkpoint.md#e32d广期所即时市价语义待验收)。
- **市价单准入。** 支持的无保护价 Market 复用标准 RiskEngine 的市场价格与资金检查，Adapter 保留原始无价格意图，并按已观察的原生 market-order 数量字段校验正值边界；缺字段或非正 SDK 数值没有确立限额。开仓仍受未知历史费用限制，校验绑定账户/合约/当日及乘数的开仓费率两个分项均存在、非负，不用假定委托价计算未知成交额；实际成交发生后使用其真实价格和数量计算可表达费用。平仓准入仍使用独立物理库存、Core 逻辑仓位与冻结。不改变生产资金、保证金、结算证据要求。
- **Core 本地仿真订单释放。** 独立订单由 Nautilus OrderEmulator 持有和触发，通过原始初始化之后的实际转换初始化及紧随的 OrderReleased 确认 native Market/Limit 条款。保留 ClientOrderId、方向、ReduceOnly、标签和原生类型的既有准入；Limit 转换保留明确的本地 trigger instrument，Adapter 不用它生成原生条件。正常 RiskEngine 检查在释放时应用，未释放订单无法进入原生发送。已知的转换后初始化同样用于恢复、native offset 和 CFFEX 深度原始条款比对。**Redis 跨进程恢复 BLOCKED**：锁定 Core 的 Redis add_order 在转换时替换列表为首个（原始本地）初始化，丢失转换后的初始化；恢复出的订单类型与真实 native 委托不一致，Adapter 拒绝启动对账，不重发、不重建 Core 订单。SQL Cache 源码具备事务化保留转换初始化及首后续事件的路径，但本机无隔离 PostgreSQL 运行证据，仍 DEFERRED。六市场隔离运行与正式准入分别验收；原生条件单、联动订单和此前未证的 Market 类型继续受各自限制。
- **独立 OrderList。** 锁定 0.72.0 Core 允许同 Venue 不同 InstrumentId 的成员，混合合约不能附共享 PositionId。与单笔相同的精确原始初始化、市场、合约、有效期、订单身份及 Cache 关联校验逐成员执行；共享开放仓位的减仓总量在交接前按 Core 逻辑可用量验证，不计尚未成交的加仓。列表最多占用本代次既有本地委托见证容量，Worker 按成员顺序独立报单及预留物理库存，部分提交失败按原始各成员真实结果处理；无原生原子列表保证、无隐式拆单、重发或补量。同合约独立列表的开仓、加仓、减仓、取消及混合有效期已有六市场隔离覆盖；同 Venue 跨合约成员准备及作用域、数量校验有 Rust 测试，SHFE 与 DCE 同列表实际隔离原生执行通过。Core 风险累计使用代表合约，实际跨产品资金和保证金准入仍须独立证据。联动 OTO/OCO/OUO 尚未适配，Reducing 状态继续由 Core 拒绝列表。
- **柜台已有外部平仓单。** 已验证原生身份、条款及累计量的未成交活动/已撤委托，可使用标准 OrderStatusReport 由 Core 物化，原生 Close/CloseToday/CloseYesterday 反映为 ReduceOnly。状态报告无需先证明平仓逻辑归属；已认领活动单可按真实原生选择器走标准撤单，实际冻结由原生快照恢复及释放。未入账外部平仓成交按 Core 标准归属（已物化订单沿其保留的 Core 策略归属；未认领的外部委托使用 EXTERNAL），须有同账户/合约方向相反的已确认开放 Core 仓位及该周期实际执行时间覆盖，或满足下述完整同批开平条件。Netting 使用标准策略/合约仓位 ID，EXTERNAL Netting 使用 Core Cache 的账户作用域 external_netting_position_id，包括可识别的旧版仓位 ID；Core 对已认领 Netting ReduceOnly 且策略标准仓位未开放的订单，可回退至同账户/合约方向相反的唯一开放 EXTERNAL Netting 仓位，已有订单仓位索引优先。共享 EXTERNAL 目标按实际仓位身份覆盖当日属于各策略及未认领的全部待应用减仓，单笔和合计均不得超出该目标实际容量。标准策略仓位可能在回退成交前被另一笔实报开仓建立时，必须有完整同批先行开仓覆盖以使用策略自身仓位，否则拒绝不确定的回退；实际回退完成后的独立策略开仓可按标准成交时间恢复。Hedging 优先使用 Core Cache 已保留的订单仓位索引，无索引时使用 Core ReduceOnly 的唯一反向仓位选择，订单事件中保留的仓位关联须一致。按完整当日原生成交查询核对该 Core 策略归属的未入账反向减仓；Netting 拒绝冲突的反向 Open，Hedging 无索引的订单按 Core 首次成交选择条件核对完整剩余量（未物化订单使用已验证原生委托数量），每个目标仓位独立核对同次覆盖的所有此类订单剩余量与索引关联至该仓位的未入账量，须有既有仓位或完整同批的真实先行加仓覆盖，以确保应用次序不导致错误开仓。真实逐笔费用、合约、委托及成交身份校验继续适用。Worker 私有流没有当前 Core Cache 仓位视图，外部平仓成交先保留已验证的原生行、费用及日期截止见证，经独立标准成交查询验证 Core 归属后返回 FillReport；查询不是入账确认，重复仍由 Core TradeId 处理，隔离物理刷新在未解决待报时保持暂停。未知费用、缺少合法目标或超量不得生成经济事件。未认领成交适用可验证 EXTERNAL 仓位及完整同批开平的相同标准目标选择；宿主须保留 Core 的 filter_unclaimed_external=false。Hedging 多个反向仓位中已有精确 Core 索引的恢复适用相同事实校验；无索引的多目标歧义阻塞。在完整 MassStatus 中，同一账户、策略及合约没有既有仓位且相关经济委托均未物化时，按锁定 Core 的成交时间排序核对真实先行开仓覆盖。允许多笔同向 Netting 开仓、多个平仓委托及部分成交；只计实际开仓成交量，减仓时不得超出先前实际可平量，反向 native Open 只能在该逻辑敞口归零后开始新周期。Hedging 按实际多空方向分别验证，每个待减仓方向的当前周期须有唯一开仓订单对应目标；不同方向的同秒成交可独立应用，无平仓的方向及最后一次平仓后的纯开仓无目标歧义限制。不同周期的独立开平允许顺序恢复，无索引平仓首次成交还必须满足整单剩余量，同一时间戳中其它平仓成交先应用的最小可用量亦须满足。已首次归属的平仓单不得跨周期转移目标，开仓订单不得跨周期复用已关闭关联。SHFE/INE 当前日开仓覆盖要求实际 CloseToday，其余四所要求实际 Close。检查仅针对完整原生报告覆盖，Core 应用所有真实 FillReport；独立成交查询仍须有现存目标。Netting 混合同秒方向/开平、Hedging 同一方向同秒混合开平、待减仓方向多个同时开放目标、历史身份冲突及超量继续阻塞。Hedging 双向实际开平成交后最终净空仓或单方向敞口可走标准 Core 对账；最终双向开放敞口仍缺可独立比较的 Core 启动报告契约。既有仓位与同批新增开仓量联合恢复可使用已识别目标的当前逻辑量和严格晚于其保留经济事件的真实加减仓。Netting 按标准目标选择，Hedging 新增加仓须已有一致的 Core 订单仓位索引；无索引减仓首次成交前存在竞争的新开仓时拒绝，已有明确索引的减仓仍可独立应用。只计实际新增成交，逐时间组核对剩余量、方向及生命周期；SHFE/INE 的 CloseYesterday 不能借用当前批新增开仓量，按既有量的保守剩余覆盖。独立查询不能计入其它尚未应用的开仓成交。同秒开平顺序不明、待应用成交早于既有仓位历史、跨既有生命周期的联合恢复仍受限制。
- **查询一致性补验。** 已确认的本地 CFFEX Market 的运行期 `QueryOrder` 与标准查询均从 Core 原始初始化读取预期档位，核对实际匹配的原生行；已有同代次原生见证的活动及终态查询均校验档位不变。外部物化订单仍使用实际标准报告，不需虚构原始档位标签。
- **MarketToLimit（E3.3，DEFERRED）。** 当前不开放原生转换、活动恢复或标准报告映射。锁定 Core 的价格更新事件能够表达转限价，但纯价格漂移对账与外部初始化仍有缺口；六所转价及原始指令语义亦须分别核实。详见[契约研究](nautilus-adapter-contract-study.md#market-to-limit-审查2027-01-01)。
- **逻辑与物理可平量。** Core 拥有策略逻辑仓位；Adapter 只以独立的柜台持仓、工作委托与适用今昨规则判断原生约束。一侧证据失效并不作废无关标准报告；不得把账户总体可用量当作每个策略都可重复使用的额度。[交易所规则](../design/ctp-exchange-rules-design.md)限定 offset、费用与已知证据。
- **隔离命令范围。** 启动 MassStatus 与重复报告使用标准请求范围；完整原生快照保留会话 OrderRef 分配证据。隔离发送确认选定合约及其交易所规则，恢复活动单的身份、条款及逻辑平仓冲突按合约限制命令。范围外已识别市场的事实继续走报告路线；原生引用分配失败关闭本代次发送并保留有效报告。物理持仓/冻结投影仍按选定可发送范围维护，无法确认的身份及无效物理覆盖保持保守限制，共享资金涉及未知费用时继续限制开仓。
- **费用和资金。** CTP 原生成交行不能直接提供逐笔实收手续费；可表达的首次成交费用、账户报告和历史恢复使用各自的证据，不以资金残差反推未知手续费，不用当前费率为历史成交重定价。标准成交/报告、估算与最终结算不能混为一谈。 缺费用的私有标准成交不交付、不消费已交付去重键，继续接受有效重放/标准对账；隔离命令限制受影响合约及新增资金暴露。缺费用的本地 typed 成交停止当前代次，Core 保留未决订单，须由宿主重建会话和标准对账。原生 CTP 成交回调和查询均缺逐笔实收费用，恢复来源需独立证明。
- **断线与恢复。** 未决发送、原生会话失效或缺少经济事实时不宣告交易就绪。重新建立会话后由宿主使用 Core 持久化和标准对账恢复；不另建影子订单账本、不因重连重发命令。不支持的启动情形、目标柜台实证、容量和经济最终性见[上线清单](../testing/production-readiness.md)。

[锁定版 Core 调用路径](nautilus-adapter-contract-study.md)解释上述区分；[当前验收记录](../testing/trader-checkpoint.md)只证明对应提交、SDK、样本和环境。离线 fixture 不是实际生产准入。

### 六市场订单语义复审（2027-01-01）

下列矩阵覆盖现有单腿投机期货的结构。六市场新仓与同方向加仓均为 Open，Limit Day/IOC/FOK 均有原生 GFD/AV、IOC/AV、IOC/CV 编解码测试。产品、数量及交易阶段的柜台准入仍为 DEFERRED；六市场 Limit 和独立列表已通过隔离生命周期验证，DCE/GFEX/CZCE/CFFEX 已证即时市价类型也通过隔离执行，正式发送 BLOCKED。

| 市场 | 标准减仓意图与原生偏移 | Market IOC/FOK 原生转换及报告边界 |
| --- | --- | --- |
| SHFE | CloseToday/CloseYesterday；无标签依唯一足量桶或显式优先策略选择完整单腿 | 保护价标签表达明确意图，实际 wire、保护价回报和同日价格界限采证待验 |
| INE | 同 SHFE，物理库存适用独立交易所规则，柜台准入待验 | 同 SHFE，保护价 wire 及实际报告 DEFERRED |
| DCE | Close，总可平量；实际今昨扣减与计费分档独立 | IOC/FOK AnyPrice，零价占位；标准 Market 报告保留真实成交 |
| CZCE | Close，总可平量；独立费用证据 | IOC AnyPrice，FOK 缺规则及柜台证据，保持拒绝 |
| CFFEX | Close，总可平量；独立费用证据 | IOC BestPrice/FiveLevelPrice，原始档位由明确标签选择；标准报告缺档位属性，已证本地身份与原生见证校验档位；FOK 的适用规则与柜台组合尚缺直接证据 |
| GFEX | Close，总可平量；混合计费规则待证 | IOC/FOK AnyPrice，零价占位；实际柜台编码、回报和合约准入 DEFERRED |

一致性审查使用标准 Core `OrderInitialized`、`OrderContext`、Cache 关联、ExecutionEngine 命令交接及实际 RiskEngine Reducing 消费。已有 `ReduceOnly` 必须匹配精确仓位与完整可平量；两日期桶规划交给调用者逐腿发独立订单，每个 ClientOrderId 有独立身份与风控。独立 OrderList 可表达完整订单成员及按实际 Core 仓位分组的聚合减仓；Reducing 状态拒绝列表提交。数量维持正整手及原始委托量，限价按合约网格，Market 真实成交价格仍按网格校验；费用、累计成交、撤单剩余、重复及乱序回报分别基于原生事实校验，允许 Core 应用已验证的迟到成交。即时单异常部分成交不能因 FOK 意图被舍弃。原生冻结释放按实际未成交余量/已交付成交及有效库存见证；会话失效时重建并对账。实际跨日覆盖、两侧逻辑持仓恢复、混合冻结、真实费用等 P0 继续依赖[生产清单](../testing/production-readiness.md)。

六市场 Limit 的隔离生命周期覆盖新仓、同方向加仓、独立 ReduceOnly、Day 工作单撤单、IOC/FOK 全量成交、重复原生回报及标准 Core 仓位身份。六市场已确认活动平仓单启动恢复、撤单及冻结恰好释放一次均通过隔离验证，无报单重发。开仓无需证明已有可平库存，保留已有 SHFE 零仓覆盖边界；其余市场的缺失方向行仍不推断零仓。普通 Close 市场实际混合今昨仓的部分消耗不能仅凭成交量确定日期分配，物理投影失效后须重新查询原生库存；真实成交沿标准机制交付。

六市场 Hedging/Netting 生命周期及已确认活动非 ReduceOnly 平仓的启动、撤单恢复均已通过原厂头文件隔离验证。逻辑冻结涵盖所有已交接、在途和活动的反向工作单。Netting 使用订单事件的已确认 PositionId 补充 Core 中可能缺少的独立订单仓位索引。

当前未对齐部分：

- 跨零仓反手要求独立平仓和开仓原生意图，单笔标准订单无法保持 CTP 原生单腿身份及数量，禁止隐式拆单。双向 gross 已知 Netting 跨策略启动使用新版 Core 的多报告路径；Hedging、混合 OMS、无已知归属或缺必要原生方向的恢复仍受门禁。
- CZCE FOK 和 CFFEX FOK 缺少已证规则/原生条件。SHFE/INE 市价保护价仍有 wire 与报告表达缺口。Market Day/GTC、MarketToLimit 不支持；真实市价资金、交易所准入和跨会话历史恢复实证仍待补。
- 联动列表（OTO/OCO/OUO）尚无完整标准命令与原生生命周期映射。独立列表已验收，同 Venue 跨合约列表已有 SHFE 与 DCE 同列表隔离执行样本。跨产品实际资金、保证金及其他组合的柜台准入仍待证。Core Reducing 不接受列表。
- 产品、交易阶段、真实资金/手续费、原生数量约束、历史及日切覆盖仍须取得实际证据；六所正式 native dispatch 均 BLOCKED。
