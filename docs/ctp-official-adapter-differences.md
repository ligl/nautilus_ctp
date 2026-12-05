# CTP 与官方 adapter 的差异及验证主线

日期：2026-11-12。按用户纠正重排验证方向：目标是判断 **CTP 相比官方 adapter 所需的额外语义，能否在不修改 Core 的条件下完整实现**。不以通用功能测试数量、节点运行次数或拒单保护数量衡量兼容性进度。

本页对照本机锁定源码 `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`，选择 OKX/Bybit 的衍生品双向持仓和 IB 的传统经纪商业务作参照；没有假定官方 adapter 只有数字货币或只有净持仓。只读源码比较不代表运行验收，也不代表已穷尽所有官方实现。CTP 侧仍采用[已登记的6.7.13头文件及业务资料](ctp-requirements-map.md)，市场规则和数据可得性须另核实。

## 统一资金账户与接入边界（2026-12-05 裁定）

**已确认领域契约（2026-12-05）**：Nautilus 通过 Adapter 与 CTP 柜台交互，不直接连接柜台所接入的交易所。CTP 是接入边界，Account 是资金边界，Exchange 是市场规则边界，Instrument 是交易对象边界。同一真实资金账户在获准交易的多个交易所间共享资金、保证金及风险；禁止按交易所复制、虚构或人为拆分账户。交易所身份保留在 InstrumentId.venue、市场规则及原始订单/成交身份中。账户查询、恢复与风险事实覆盖真实账户全范围，不能因某市场尚未实现而忽略其风险敞口。具体 Nautilus provider account、多 venue 路由及报告映射尚待公开接口实证。

因此优先研究 IB provider account 和多交易所合约/路由，以及 Core 消费契约；数字货币 adapter 的单平台账户模型不得直接套用。此项是确定的领域要求，而非待证的 CTP 事实；待验证的是 Nautilus 公开接口能否承载它。后续执行 [领域重构设计与验收](ctp-domain-refactoring.md)。

## 已查到的官方实现基线

| 依据 | 锁定源码及已核实事实 | 对本项目的影响 |
|---|---|---|
| O1 | [OKX parse.rs](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/okx/src/common/parse.rs#L1104)：区分net与long/short，venue_position_id为衍生品多空生成不同身份 | 同时多空并非CTP独有；先沿用这种身份映射思路，重点检查额外的今昨、属性和冻结维度 |
| O2 | [Bybit execution.rs](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/bybit/src/execution.rs#L1745)：按position_idx和reduce_only确定持仓侧并保存订单身份 | 不重新验证普通多空路由；CTP开平与平今平昨不能只靠这些字段表达 |
| O3 | [IB tags.rs](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/interactive_brokers/src/execution/transform/tags.rs#L28)：解析IBOrderTags并校验专属字段 | 用订单tags承载场所专属指令有官方先例；任务是确认CTP属性组合的表达与消费，不继续把tags传递本身当主要未知 |
| O4 | [IB reports.rs](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/interactive_brokers/src/execution/reports.rs#L620)：按execution_id配对成交与CommissionReport，缺费用时报错 | 成交和费用分开到达已有处理；CTP的额外问题是能否取得可配对的权威费用，而不是先假定Core必须原位补费 |
| O5 | [IB core.rs](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/interactive_brokers/src/execution/core.rs#L1476)：明确session范围历史不能无条件声明完整；[OKX execution.rs](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/okx/src/execution.rs#L2256)合并订单/成交/持仓覆盖并设置report window | 有限历史与查询完整性也是已有问题；只验证CTP查询边界和缺失历史是否超出现有组合可承载范围 |
| O6 | [IB account.rs](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/interactive_brokers/src/execution/account.rs#L480)：分别选择账户total/free并构造AccountBalance | 账户字段投影属于已有适配模式；不能直接照搬IB公式，需检查CTP结算权益、可用、保证金和浮盈口径 |
| O7 | [IB spreads.rs](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/interactive_brokers/src/execution/spreads.rs#L24)：已有组合成交与腿的处理 | 不能未经比较便判组合不支持；剩余差异是CTP每腿开平/套保、组合持仓及保证金语义 |

## 需要裁定的差异

| ID／优先级 | CTP相对上述基线的额外要求 | 已有证据能说明什么 | 下一项最小裁定 |
|---|---|---|---|
| Δ01／P0 | Direction之外还有CombOffsetFlag；平今/平昨及市场平仓规则，组合还涉及每腿属性。O2的reduce_only和持仓侧不能等同这些意图 | ORDER-INTENT-004证明本地tags通道；不证明CTP请求字段和回报一致 | 从目标市场的合法InputOrder字段组合出发，对照O2/O3形成映射；检查Core命令能否保留所有必需属性，再验证仅有差异的转换 |
| Δ02／P0 | InvestorPosition有PositionDate、TodayPosition、YdPosition、冻结、HedgeFlag和InvestUnitID；Core侧聚合数量不足以表示所有维度 | LocalCTP 单合约投机多仓跨日时保留原开仓成交，策略通过公开自定义数据区分同一聚合量下的今昨可平及冻结。[策略实际回调](validation/results/localctp-strategy-availability.md) | 用目标柜台正向有仓跨日样本验证日期桶与原成交身份。其他投保属性与投资单元仍需独立验证 |
| Δ03／P0 | TradeField没有逐笔commission；InvestorPosition/TradingAccount的汇总Commission不自动提供逐笔归因。O4要求能按execution_id配对费用 | 首次成交带费用可正确入账，等待费用会延迟策略看见成交。两版 SDK 及实收查询只有费率和汇总金额；TTS 逐笔取分与账户差 1 分，现有结算查询无正文。[公开接口](validation/results/fee-first-publication.md) [柜台来源](validation/results/ctp-fee-sources.md) | 从目标柜台取得含成交号及费用金额的实收样本，核对关联唯一性、可取得时点及累计一致性 |
| Δ04／P0 | Balance/Available/CurrMargin/Frozen*与结算、浮盈的口径关系不等同O6中的字段选择 | FUNDS-FEE-001仅证明指定人工profile投影可行 | 用目标CTP账户资金与持仓/结算资料确定口径，核对策略可用资金、Portfolio权益及盈亏是否一致，找出必须替换/补充的消费者行为 |
| Δ05／P0 | CTP订单有会话引用到交易所OrderSysID的多阶段身份，成交不含FrontID/SessionID；查询经request_id/bIsLast分片 | 006/007没有验证CTP原始身份/回调，仅证明通用候选恢复和门禁 | 比较官方身份关联/历史覆盖做法，仅针对CTP缺失字段、查询窗口与回报交错构造反例。QryOrder/QryTrade头文件没有日期范围字段，但不能仅凭此断定实际保留期限 |
| Δ06／P0 | DepthMarketData是含累计量、TradingDay/ActionDay的行情快照；需要核对与逐笔数据、时间及session的表达差异 | TTS、SimNow 实收快照通过标准 Quote 加公开数据通道保留事件时间、交易日、自然日和累计量。快照窗口只能证明累计量变化。[策略实际回调](validation/results/ctp-market-context.md) | 取得目标前置真实跨休市和跨交易日的快照，验证累计量重置与 Bar 的时间及成交量口径 |
| Δ07／范围内必需 | 保护价/剩余量处理、套保、投资单元、组合各腿开平、期权行权等，不能默认为通用Order参数已覆盖 | O3/O7表明存在专属扩展和组合先例；尚未完成逐项差异比较 | 对每项查最接近官方实现及公开模型，记录可直接沿用、适配器补齐、条件支持或模型阻断；不能以拒绝该业务代替完整支持，也不先扩成通用指令测试套件 |

Δ01–Δ07仍需细分，但每一项都必须给出官方参照、CTP额外语义和具体损失点。“官方做过”不是CTP兼容保证；“某字段不是Core专用字段”也不是不可实现的充分依据。

Δ01/Δ02的本轮细化见[开平、今昨与属性差异裁定](ctp-position-offset-differences.md)：六对字段反例确认直接投影的信息损失，并区分候选公开扩展与尚未验证的策略消费。原始字段profile仍为人工/历史示例，不计真实市场映射通过。

Δ06已有[CTP-SESSION-BAR-009条件运行结果](validation/results/session-bars.md)：对齐分钟线及部分固定偏移可沿用原生，休市和跨周末业务日需要补齐；两种session策略、业务日线及公开Bar/context消费在人工日历下通过。真实市场日历、实收快照口径及完整回测/实时等价仍待验。

同一人工日历下，六组Bar与业务交易日元数据能够跨进程读回并交给策略。原生Redis状态与LiveNode钩子支持正常停机后继续聚合半根跨夜日线。自动恢复依赖探针在Nautilus多线程运行时上驱动节点。[CTP-PERSISTENCE-010](validation/results/session-bar-persistence.md)

实收行情已有具体映射证据：SimNow 快照的交易所字段为空时可以用唯一的合约元数据补齐，`ActionDay`、`TradingDay` 和接收日可分别保留并核对。连续快照的离线回放已可用于后续量差、日界和休市边界实验。下一步的裁定对象是这些字段在边界上能否产生正确的业务日与 Bar。[实收只读回放](validation/results/live-read-only-replay.md) · [TTS 连续回放](validation/results/tts-tick-replay.md)

## 对已有实验重新定位

- 工厂注册、节点生命周期、006持久化恢复、007通用门禁：保留为接入/候选方案的辅助证据，停止沿这条通用机制线继续扩展；不再计作新增CTP差异覆盖。
- 001持仓、004开平、005今昨冻结：与Δ01/02有关，但人工profile简化了真实CTP维度；下一步补真实差异输入，不增加同构节点组合。
- 资金/费用、历史重建及费用修正：与Δ03/04/05有关；先比较官方处理及CTP输入可得性，不将某个候选修正方式失败扩为Nautilus整体不支持。
- 已有结果不删除、不改写原始断言；这里只纠正它们对最终兼容性判断的证据权重。

## 后续实验准入与工作顺序

新实验先明确锁定版 Nautilus 对象及原生消费者的可观察行为，再列官方 adapter 基线、CTP 实收与可得时点、最小正反对照和预期输出。涉及原生状态时，分别核对策略回调、缓存、风控、Portfolio 以及恢复或回测，记录公开扩展能补到哪一个消费者。兼容性验收以这些输出为准。

先完成Δ01/02的真实字段映射、Δ03/04的数据来源与账务比较；随后针对Δ05/06的CTP回调/历史/时间差异做最小验证，并保留Δ07完整范围清点。只有某个CTP差异确实要求新的持久化或门禁行为时，再恢复该差异所需的有限实验。

当前结论仍是：**尚未证明Nautilus完整支持CTP；需要裁定的是上述差异是否能无损补齐，而非Nautilus通用功能是否正常。**
