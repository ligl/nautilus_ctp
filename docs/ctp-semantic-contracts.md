# D03/D05：CTP 关键字段与语义映射规格

状态：文档规格v1；[持仓/恢复52项](validation/results/position-recovery.md)与[资金/费用16项](validation/results/funds-fees.md)已有Core运行观察，完整映射未验收。范围为单腿期货最小切片及明确标记的扩展探测。CTP依据见[业务资料](ctp-business-evidence.md)与[结构映射](ctp-requirements-map.md)。SDK与Nautilus revision继承[版本基线](validation-baseline.md)。

后续[Δ01/Δ02差异裁定](ctp-position-offset-differences.md)对照官方adapter完成六对最小字段反例；明确普通报告的损失边界、属性身份候选及尚未验证的公开策略消费路径，不将历史/人工profile用于当前市场。

## 基础领域边界

**已确认领域契约（2026-12-05）**：Nautilus 通过 Adapter 与 CTP 柜台交互，不直接连接柜台所接入的交易所。CTP 是接入边界，Account 是资金边界，Exchange 是市场规则边界，Instrument 是交易对象边界。同一真实资金账户在获准交易的多个交易所间共享资金、保证金及风险；禁止按交易所复制、虚构或人为拆分账户。交易所身份保留在 InstrumentId.venue、市场规则及原始订单/成交身份中。账户查询、恢复与风险事实覆盖真实账户全范围，不能因某市场尚未实现而忽略其风险敞口。具体 Nautilus provider account、多 venue 路由及报告映射尚待公开接口实证。

具体重构与验收遵循 [领域重构设计与验收](ctp-domain-refactoring.md)。以下字段规格和历史验证证据继续按其原有适用范围使用；不能将单市场试验的账户标签解释为真实资金账户边界。

## 持仓投影

原始查询行必须完整保留账户、ExchangeID、InstrumentID、PosiDirection、HedgeFlag、InvestUnitID、PositionDate、TradingDay，以及 Position/YdPosition/TodayPosition 和各冻结字段。先按规则 profile 解释每行，再聚合同一个账户/合约/方向/属性的暴露，不能跨账户、方向、套保或投资单元直接合并。

候选 Core 投影为 PositionStatusReport 的 account_id、instrument_id、position_side、quantity、venue_position_id；今昨/冻结等状态仍由权威账本维护。Core position ID 与逻辑 venue ID 的关系另记，不能靠随每次查询生成新 ID 来回避对账。

| CTP 数据 | 处理要求 | 禁止的捷径 |
|---|---|---|
| PosiDirection | 用持仓方向常量解释，分别映射 Long/Short | 直接用 Direction 的买卖常量转换 |
| PositionDate + Position/TodayPosition | 使用已声明 profile 的行分组，保留逐行来源，再算 side 总量 | 把一行都当成一个独立 Core position、漏行或今昨重复累计 |
| YdPosition | 保留其原字段含义；S-HIST profile 中是昨收盘值 | 直接当作当前剩余昨仓或可平昨仓 |
| LongFrozen/ShortFrozen 等 | 保留原值；与订单冻结按 profile 对齐，原始与本地在途冻结分别标记 | 未核对含义便相加、或用 total-free 推算持仓冻结 |
| OpenCost/PositionCost | 保留并待确认成本口径、乘数、币种及结算影响 | 直接把某个成本除以手数作为 avg_px_open，触发 Core 错误修正 |
| 查询开始/结束与覆盖 | 以 domain、会话代次、request_id 组成收集上下文 | 用 bIsLast 一项判断完整成功且状态一致 |

在 S-HIST 汇总口径的独立算例中，Position=4、TodayPosition=2、YdPosition=5，当前剩余昨仓为2而不是5；这并非无条件适用于所有市场行的算法。G1-02 的双向3/2算例继续作为 Engine 探测，但在接真实查询前须完成 profile 验证。

## 开平命令与多阶段身份

单腿命令需要已验证的 offset/hedge、方向、数量、价格条件、时效/量条件和账户路由。一个 Nautilus Order 对应一个 CTP Order；跨今昨拆单在提交前公开编排，产生独立子订单。CLOSE_TODAY 必须只减少明确的当日 bucket；CLOSE 在没有可证明的解析规则时拒绝。

[ORDER-INTENT-004](validation/results/order-intent.md)已验证tags候选通道经过真实策略/风控/执行至客户端，以及独立进程订单事件重建。平今/平昨标签可区分，非法标签由适配器拒绝；Core不内置这项CTP解析。SubmitOrder的position_id/params另行保留，不能因订单tags重建成功便判完整冻结/节点恢复通过。

[CLOSE-BUCKETS-005](validation/results/close-buckets.md)进一步验证人工今昨账本与Core聚合仓位的正常单订单收敛、对应库存不足拒绝及重复成交。未用Core总仓猜今昨，也未证明并发冻结、真实查询映射或接受后恢复。

身份持久化分层保存：

| 阶段 | 保存的关联 | 未确定时的行为 |
|---|---|---|
| 提交前 | 本地账户命名空间、ClientOrderId、交易日、FrontID/SessionID/OrderRef、请求代次、意图 | 落盘后才允许进入可能发送状态 |
| 柜台回报 | 已知本地身份与 ExchangeID/TraderID/OrderLocalID、状态/原始内容 | 保留未关联回报，不按裸 OrderRef 猜归属 |
| 交易所身份出现 | ExchangeID/OrderSysID 与原 ClientOrderId 的关联及历史 | 为空不代表拒单；不同账户/交易日不可直接共用单号命名空间 |
| 成交先到 | Trade 中有的 TradeID/OrderSysID/OrderRef/交易日等原值 | Trade 无 FrontID/SessionID，靠已证明的关联查找；歧义时不归入任意策略 |

上表是适配器身份契约，不宣称字段组合具有未经核实的全历史唯一性。去重键最终需真实样本和官方定义确认；同键不同 payload 为冲突，不静默覆盖或再记一笔。

## 查询收集与覆盖判据

每个查询上下文至少为 `Trader-domain × connection_epoch × request_id × query_kind × filter`，状态为 COLLECTING / COMPLETE / FAILED / INTERRUPTED。在途 query 结束后不能仅因 request_id 被复用而接收上一会话迟到记录。

- 数据为空与“数量为0的有效记录”分开保存；空数据加结束标志不自动表示失败，也不自动表示某合约确实无仓。
- 只有所有分片无错误、正常结束、上下文匹配、请求范围已知，才可标记收集完成。断连、超时及错误均不能提供完整覆盖。
- 收集完成后，还需解决查询与增量回报的时间边界，才可用于交易就绪及权威空仓判断；各查询独立完成不代表跨订单/成交/持仓的全局原子快照。
- 没有完整报告不构成 flat 证据；Nautilus 的 provides_bulk_position_coverage 只能在明确语义下设置，不能把局部过滤失败升级成全量覆盖。

原生撤单和成交实验已验证单账户、单合约的整批作废与同会话重查。探针在 Trader 回调入队前更新执行版本，并在核对业务字段后检查版本。成交键在此账户范围含交易日、交易所、合约和成交编号，同键同字段归并，同键冲突拒绝。本地原始成交已通过跨进程原子提交和提交前后强杀测试，Core 在线联合提交与跨结算仍待验证。[原生成交](validation/results/tts-native-fill-retry.md) [跨进程去重](validation/results/tts-fill-journal.md)

同一平今成交出现在 Core 持久订单而未出现在持久持仓时，恢复不能只核对净仓。实收反例中合成补单达到净仓0，但使持仓成交身份和已实现损益偏离。探针检查两边的成交身份及字段，并用完整实收历史重建，保留故障文件。[双持久状态恢复](validation/results/tts-dual-store.md)

## 资金、保证金与手续费缺口

以下 Core 事实从锁定源码复核：

- [AccountBalance](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/types/balance.rs)要求同币种且 total=locked+free，locked 的模型说明是待处理订单占用。
- [AccountState](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/events/account/state.rs)可携带 balances/margins 和 info；有 info 不代表策略/风控会使用其中数据。
- [FillReport](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/reports/fill.rs)的 commission 为必填 Money；[OrderFilled](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/events/order/filled.rs)允许 commission=None。两种路径并不等价，是否能组合完成恢复仍待验证。

| 问题 ID | CTP 要求与风险 | 必须实验的候选路径 / 当前结论 |
|---|---|---|
| GAP-FEE | CTP Trade没有逐笔手续费，FillReport却必填；填0会把未知金额伪装成已知零 | [运行](validation/results/funds-fees.md)确认OrderFilled(None)保留原值、数值盈亏仍为0；FillReport不接受null，即时补报及[订单附带成交/运行期完整报告](validation/results/fee-correction.md)均未修正已有费用；[完整历史+已知费用+独占认领的跨进程重建子项](validation/results/fee-history.md)通过，未知费用、原位修正及共享合约仍未解，OPEN |
| GAP-BALANCE | Balance、Available、CurrMargin及Frozen*不同；残差不等同某冻结项 | 人工“权益含浮盈”口径下，现金部分total950/free800/locked150使Portfolio权益1000且风险边界正确；直接total1000导致权益1050。只是限定profile候选，真实CTP口径仍须核实 |
| GAP-MARGIN | Core initial/maintenance与CTP权威保证金是否同义尚未证明 | 运行确认报告型账户保留cross-margin40/100，不自动重复扣减本例输入；真实保证金模型、字段同义和异步冻结仍待验 |

独立反例：若输入 Balance=1000、Available=800、CurrMargin=100、FrozenMargin=40、FrozenCash=0、FrozenCommission=10，取 locked=50 时 total≠free+locked；取 locked=200 虽满足等式，却不能据此声称 CTP 冻结资金为200。这组输入只是字段投影探针，不宣称是完整、真实的 CTP 资金公式。

TTS 同日六笔实收成交的六个资金检查点符合费率原值先累加、再取分。累计费用增量可能与单笔费率取分不同，已实测1分差异。因此账户增量仅作为累计费用对账证据，逐笔费用另保留来源与精度。无法确认逐笔口径时，严格启动路径拒绝费用报告。[费用取整反例](validation/results/tts-native-fill-retry.md)

真实资金采用何种投影、逐笔费用从何获取及何时结算，必须在有依据的 profile 中明确。无法满足时记录条件或限制，不用零费率、改写 Available 或旁路 info 假装完整支持。

## 当前指令扩展需要的新契约

S-SHFE-ORDERS 中带保护价的市价单需要保留保护价、适用交易阶段及剩余量处理。普通 MarketOrder、MarketToLimit 或限价替代都仅是候选，不能静默替换。当前 SDK 如何编码保护价和属性，尚须按目标 SDK 文档核对。

组合两腿独立开平不能用首轮单个 ctp.offset 标签完整表达；需要另定每腿意图、Hedge、身份、成交、保证金和恢复协议。规则描述不等于该产品在目标前置已上线，不能据此发送未声明能力的组合命令。

## 独立验收算例

配套 [JSON 算例语料](validation/fixtures/ctp-semantic-probes.json)，数据均为人工构造，不是历史交易回报。S01–S09 分别覆盖昨收盘反例、双向分行、查询结束、失败查询、身份碰撞、费用缺失、资金投影、保护市价与组合腿语义。

预期是业务算例或明确的设计要求；S02的Core投影子项及S06/S07消费者扩展已有上述独立工具结果，原始完整算例仍未整体验收。GAP-FEE/BALANCE等未确定的场景要求保留信息并显式未决，不能凭成功拒绝交易标为完整支持。
