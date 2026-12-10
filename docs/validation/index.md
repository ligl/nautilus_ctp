# 验证用例及证据索引

> **历史实验索引（2026-12-10）**：此处记录各历史基线上的研究证据，不是当前生产能力矩阵。Trader C 阶段回归已通过，标准执行/对账仍暂缓；现行状态见 [C/S checkpoint](design/ctp-trader-r1-checkpoint.md)。历史实验需重新证明适用性后才能进入现行验收。

方法调整：以[CTP与官方adapter差异](../ctp-official-adapter-differences.md)为主线。006/007保留为辅助接入证据，停止无差异依据的通用功能扩展；原运行记录不变。

SHFE 清仓的接口裁定以 032/033 为依据。034–036 记录 `flatten_all` 的流程回归，接入兼容性进度依据 CTP 字段及 Nautilus 公开接口的最小对照。

状态：整体验收尚未完成；[POS-RECOVERY-001](results/position-recovery.md)已执行52个真实Core持仓/恢复组合，包含条件下的正向结果与冷恢复缺口，不计为完整G1-02/03通过。另有[环境库版本](results/environment-preparation.md)、[工厂注册](results/g0-registration.md)、[TTS连接](results/tts-connect.md)及[节点生命周期](results/node-lifecycle.md)基础证据。G1 编号引用[关键实验规格](cases/g1-public-api.md)，V 编号引用[总计划](../validation-plan.md)。

[FUNDS-FEE-001](results/funds-fees.md)进一步完成16项R09资金/费用实验：限定口径下的资金投影候选通过消费者子项，未知费用及补报恢复仍未闭环。该结果不把G1-06或R09整体改为支持。

TTS 7×24 两次登录和只读查询成功。资金有一条CNY记录，持仓、委托和成交为成功结束的空查询。另收到SHFE合约及回放行情，观测到行情与登录交易日不同。Nautilus业务映射仍待验证。[TTS-READ-ONLY-001](results/tts-read-only.md)

SimNow 第二套 API 测试环境已通过独立 6.7.13 探针的双前置连通、客户端认证、登录和四类只读查询。行情回报的交易所字段为空，可根据同一合约的查询元数据核对交易所。费率回报为单投资者范围，指定 SHFE 后返回交易所仍为空，费率与 TTS 不同。非空交易样本待验。[SIMNOW-READ-ONLY-001](results/simnow-read-only.md)

两套环境的实收只读回报均已回放到实际 LiveNode。策略读到 CNY 账户和 `rb2701.SHFE` Quote。空查询通过启动对账，缺结束、查询错误、非空成交和断线均阻止启动。长连接和非空对账待验。[CTP-LIVE-READONLY-011](results/live-read-only-replay.md)

TTS 单合约连续采集与离线验证通过。20条实收快照在两个独立 LiveNode 进程中按相同顺序到达策略，价量与时间逐条匹配。截断记录被拒绝。[TTS-TICK-REPLAY-012](results/tts-tick-replay.md)

策略通过公开自定义数据收到 TTS 和 SimNow 的原行情交易日、自然日期及累计量。SimNow 证实混用两种日期会产生 24 小时时差，TTS 快照片段验证累计量窗口净增与首条基线的差别。[CTP-MARKET-CONTEXT-040](results/ctp-market-context.md)

[FEE-CORRECTION-002](results/fee-correction.md)新增8次真实节点实验：OrderWithFills及运行期MassStatus的六个原位补费目标未满足，两个已知费用启动对照通过。确认报告收到仍不等于费用修正；GAP-FEE继续开放。

相同成交号通过 `OrderFilled` 补费会被去重。首次成交携带费用时，策略、持仓与 Portfolio 口径一致。延后首次成交会在 Core 暂时保留未成交状态。[CTP-FEE-FIRST-PUBLICATION-037](results/fee-first-publication.md)

实收 TTS 持仓和账户佣金均无法按成交号归因。19 笔成交复算量化了逐笔与累计取分的 1 分差异，历史结算查询无正文。两版 SDK 成交与持仓明细均无费用字段。[CTP-FEE-SOURCE-038](results/ctp-fee-sources.md)

[FEE-HISTORY-003](results/fee-history.md)用8个独立进程执行4次节点与4项适配器门禁。完整历史、已知费用及单策略独占合约认领时，身份/策略消费者/净盈亏恢复子项通过；未认领则归属EXTERNAL。未知费用、有限历史、多策略和完整恢复仍未通过。

[ORDER-INTENT-004](results/order-intent.md)完成13次真实节点及独立进程订单事件重建：开/平今/平昨标签保留、非法意图拒绝。仅通过G1-04的指令通道与订单事件子项，今昨/冻结及完整恢复未验。

[CLOSE-BUCKETS-005](results/close-buckets.md)完成五次真实节点：平今/平昨接受、成交1、撤余的账本与Core状态一致，重复成交只记一次，对应bucket不足时拒绝。仅限单策略、单活动订单；持久恢复、并发及真实柜台映射未验。

在同样的人工库存上，五个节点通过公开数据订阅验证了策略读取今昨可平量的路径。三个正向序列保留开平意图，两个超量例在策略端停止。[CTP-CLOSE-AVAILABILITY-013](results/close-availability.md)

持仓汇总、持仓明细和活动委托的候选重建通过12个人工算例。相同聚合持仓下，活动平今或平昨产生不同分桶可平量。TTS 明细查询已通过空终止，实际非空数据待补。[CTP-CLOSE-RECONSTRUCTION-014](results/close-reconstruction.md)

人工非空查询已接入活动平仓单的跨进程恢复。核对后策略通过公开接口收到恢复的可平量，原平今单继续成交和撤余，旧订单发送为零。系统号、开平或查询覆盖有冲突时不发布可平量。[CTP-CLOSE-QUERY-RESTART-015](results/close-query-restart.md)

TTS 一手模拟实测已取得非空持仓、明细、活动平今单和两笔成交。实收 `ShortFrozen` 的 0→1→0 与平今挂单、撤销相符，候选账本重建可平今 1→0→1。已清仓。实际昨仓待验。[CTP-TTS-FREEZE-016](results/tts-close-freeze.md)

同一 TTS 实收样本已通过 LiveNode 冷启动对账。Core 恢复两笔成交和一笔撤单，最终净仓为0，已实现净损益为 −16.18 元。两笔费用由同日合约费率计算，并各自与隔离后的账户汇总增量核对。最终账户资金映射待验。[CTP-TTS-EXEC-017](results/tts-execution-replay.md)

TTS 活动平今单换 Trader 会话后，仍查到同一系统号、原委托会话、冻结1和余量1。新会话撤销原单后冻结归零，旧单零重发。实收活动快照离线回放在 Core 恢复为 `ACCEPTED`、余量1、净多1，适配器账本可平今0。突发断网恢复、平昨和跨结算待验。[CTP-TTS-WORKING-018](results/tts-working-close-recovery.md)

用 TTS 实收字段构造五个查询交错回放，覆盖查询中撤单、成交、查询结束后才收到撤单，以及缺回报导致的快照冲突。五次均阻止 LiveNode 启动。两组完整复查分别恢复撤后可平今1和成交后净仓0。原生竞态和自动重试待验。[CTP-TTS-QUERY-RACE-019](results/tts-query-race.md)

在 TTS 实际持仓查询和委托查询之间撤掉平今单，收到了冻结1和已撤订单组成的混合快照。原生探针丢弃该批次后在同一会话重查，恢复可平今1。实收混合批次阻止 Core 启动，完整重查离线恢复撤单与净多1。原生真实成交交错待验。[CTP-TTS-NATIVE-QUERY-RETRY-020](results/tts-native-query-retry.md)

在 TTS 持仓查询和成交查询之间实际平今成交，首批被作废。同会话重查恢复净仓0，通知与查询的6次观察归并为两笔成交。六个账户手续费检查点证明本样本存在累计取分效应，单笔候选与账户净额相差1分，严格费用对账拒绝启动。[CTP-TTS-NATIVE-FILL-RETRY-021](results/tts-native-fill-retry.md)

TTS 实收成交跨进程持久化已验证提交前后强杀、确认丢失重投、双写者、冲突整批拒绝及损坏保护。两个独立 LiveNode 从同一已提交记录恢复相同两笔成交和净仓0，严格费用校验仍阻断。[CTP-TTS-FILL-JOURNAL-022](results/tts-fill-journal.md)

已通过运行中的 LiveNode 向 Core 交付 TTS 实收成交。全成交委托先到时等真实成交；通知与查询重报只应用一次。账本提交后，在 Core 应用前后强杀并重启均恢复相同零仓与两笔成交。Core 运行态采用内存模式。[CTP-TTS-LIVE-FILL-023](results/tts-online-fill.md)

Core 持久化也开启后，强杀可留下订单已成交但持仓仍多1的文件。开启合成补单的对照进入运行但生成额外成交，损益少计13.10元。带检查的恢复拒绝该文件，从实收历史重建后两笔成交、零净仓和净损益均正确。[CTP-TTS-DUAL-STORE-024](results/tts-dual-store.md)

TTS 与 SimNow 均通过真实 Nautilus 策略、公开执行客户端和原生 SDK 的开仓、挂平今、撤单、再平今清仓。原厂环境单独验证结算确认、系统号格式及立即成交回报。资金费用差异已量化，有限历史与未知提交控制已执行。实际平昨、跨结算与权威逐笔费用仍待验。[CTP-INITIAL-ACCEPTANCE-025](results/initial-acceptance.md)

TTS 实际强杀持久化的 Nautilus 进程时，柜台已接收原平今单。新 Trader 会话查回原单与冻结，新 Core 恢复策略归属及系统号，零重发。独立复查确认清仓。两环境的单手保证金计算与实收一致，当前交易日的结算单均无正文。[CTP-NATIVE-UNKNOWN-SUBMIT-027](results/tts-native-unknown-submit.md)

TTS 实际强杀 Core 和 SDK 所在进程组后，新 SDK 的独立 Trader 会话查回原委托与冻结，并核对开仓明细及真实成交。新 Core 恢复原策略身份，由原策略撤单和平今，原单零重发。独立会话核对终态为零仓、零活动单。[CTP-NATIVE-COLD-TAKEOVER-028](results/tts-native-cold-takeover.md)

TTS 双进程退出后，新 Trader 会话查到原平今单已全成。原策略订单只补记一笔柜台成交，净仓及冻结归零，原单零重发。再次冷启动保持相同成交与持仓。[CTP-NATIVE-COLD-FILL-029](results/tts-native-cold-fill.md)

部分成交剩余挂单已通过基于 TTS 实收字段的离线冷恢复。补记一手后保留三手余量及冻结，撤余只解除冻结。真实 TTS 部分成交查询仍待取得。[CTP-PARTIAL-CLOSE-030](results/tts-partial-close.md)

TTS 与 SimNow 的纯今仓实测中，显式平昨和普通平仓均拒绝，随后平今清仓。TTS 已另开一手用于跨日，独立登录复核原开仓成交和同日今仓，正向平昨等柜台切日。[CTP-YESTERDAY-OFFSET-031](results/tts-simnow-yesterday-offset.md)

LocalCTP 用回放在秒级推动结算，实际 SDK 查询证实原开仓成交从今转昨，随后平昨冻仓、撤单解冻、平昨成交清仓。两次独立 Core 启动对账通过。[CTP-LOCALCTP-ROLLOVER-032](results/localctp-rollover.md)

LocalCTP 实收跨日回放进入公开策略接口。Core 始终保留原开仓身份，策略能区分今仓、昨仓及平昨冻结时的可平量。[CTP-CARRY-STRATEGY-039](results/localctp-strategy-availability.md)

041 集中复验剩余接入项。LocalCTP 新采集复验跨日并从结算正文唯一匹配逐笔费。TTS 与 SimNow 历史夜盘样本的原始行情交易日标签不同。在线有仓切日、目标柜台带成交号费用和连续跨界行情仍受样本条件限制。[CTP-REMAINING-041](results/remaining-acceptance.md)

LocalCTP 完成 16 个今昨多空组合和两个已有活动委托场景。通用 Nautilus 清仓按 Core 仓位发不带开平标签的反向市价单。显式四桶拆分、撤单和终态零仓均有验证。[CTP-SHFE-FLATTEN-033](results/shfe-flatten.md)

账户级 `flatten_all(request_id)` 已在两个 SHFE 合约联测。adapter 先撤旧委托，再经 Nautilus 通道逐笔提交分桶子单。正常、空仓有挂单、子单拒绝和成交后丢响应分别取得证据，相同请求零重发。[CTP-ACCOUNT-FLATTEN-034](results/account-flatten.md)

全账户清仓在首笔子单已成交或仍挂单时强杀 adapter，新 Trader 会话查询并恢复原单，零重发，继续完成全账户清仓。部分成交的库存及冻结一致性已通过字段样本验证。[CTP-ACCOUNT-FLATTEN-035](results/account-flatten-recovery.md)

同一交易日，第 1 至第 5 笔清仓子单分别以「已成交」和「仍挂单」中断，10 组均零重发并完成。前序成交身份无法对账的反例停在待核对，零新报单。[CTP-ACCOUNT-FLATTEN-036](results/account-flatten-all-children.md)

[ACCEPTED-RECOVERY-006](results/accepted-recovery.md)完成13个独立子进程、9次真实节点：正常退出后的Accepted快照经公开持久化后端装载，两次零重发继续成交/撤余；10项异常保护通过。仅限完整人工历史、已知零费用及单策略单订单，强杀/原子性、全局新单门禁及并发仍未验。

[RECOVERY-SUBMIT-GATE-007](results/submit-gate.md)完成7个独立进程及真实节点：关闭候选门禁的对照暴露READY前独立策略报单；启用后初次拒绝，恢复核对成功才接受第二单，四项异常下两次均拒绝。仅限单账户/单客户端普通SubmitOrder，不计完整G1-04/05或多策略持仓恢复。

[CTP-FIELD-DIFF-008](../ctp-position-offset-differences.md)按官方adapter差异主线执行六对CTP字段形状反例，确认今昨/冻结/属性/查询开平的投影损失，并验证静态属性身份候选。未运行LiveNode、官方adapter或SDK；只计差异归因，不计CTP兼容PASS。

[CTP-SESSION-BAR-009](results/session-bars.md)对照10组原生配置，以六个LiveNode验证session重锚短柱、跨session累计交易时间、跨午夜/周末及连续业务日线。策略公开读取标准External Bar与TradingDay/context；仅限人工日历和确定性事件时间，不计真实市场、BacktestEngine或完整BAR-P0通过。

Δ06的持久化子项已通过本地复验。六个场景的Bar和交易日元数据经Parquet跨进程回读，跨夜半根日线经原生Redis检查点及LiveNode策略钩子恢复，读回完整状态后再次重启无重复输出。[CTP-PERSISTENCE-010](results/session-bar-persistence.md)

按上期所螺纹钢时段构造的两个完整交易日，以及 SimNow 夜盘首尾的实收分钟线，均已走实际 BacktestEngine 并与 LiveNode 对齐。完整实收交易日及墙钟实时比较正在采集。[CTP-SESSION-BAR-055](results/shfe-daily-backtest.md)

056 用实收回报注入八类恢复故障，验证 LiveNode 启动门槛，另完成跨会话身份碰撞和 SimNow 缺口回放。真实 SDK 运行期断线联动仍待验。[CTP-RECOVERY-056](results/ctp-recovery-faults.md)

057 用三套环境合约样本和真实 LiveNode 报单链路核对 SHFE 合约身份、手数和小数精度、价位网格、涨跌停及订单能力。合法 payload 原样到达模拟发送端。[CTP-INSTRUMENT-ORDER-057](results/ctp-instrument-order-validation.md)

G1 覆盖的是最小模拟切片，不表示原用例全部完成。“待展开”表示尚缺独立规格，不能凭 G1 关联标记通过。

[最小接入验证顺序](../validation-plan.md#7-当前优先级与验收线)以已验证的单策略作为基线，优先执行同账户归属及恢复。有仓资金和部分成交可独立验证，目标柜台切日、逐笔费用和连续行情分别跟踪。

LocalCTP 实收样本在 LiveNode 中验证两策略与外部手工单归属。裸汇总仓位阻断冷启动，核对原成交后按仓位 ID 投影则保留三方身份，零重发。[CTP-OWNERSHIP-042](results/localctp-ownership.md)

同账户有 A 多、B 空及外部多仓时，A 的显式平今保持其原仓位归属，B 与外部的仓位和成交身份保持一致。原生柜台明细也指向本例先开仓的 A。[CTP-OWNED-REDUCTION-044](results/localctp-owned-reduction.md)

反转同侧开仓顺序后，柜台实际扣的是先开的外部明细，Nautilus 仍将 A 的平今归 A。账户多空总量一致，柜台平仓毛盈亏与策略毛盈亏相差 20 元。[CTP-OWNED-REDUCTION-ORDER-045](results/localctp-reduction-order.md)

TTS 留仓转昨，原成交身份保持，显式平昨请求 `4` 被柜台按普通平仓 `1` 回报并实际清仓。LiveNode 保留原平昨意图且策略能读到可平昨。挂单冻结未取得完整在线证据。[CTP-TTS-ROLLOVER-046](results/tts-rollover-normalized.md)

两品种分批跨日实测在 LocalCTP 观察到旧活动单仍可查询、原冻结却已重算；切日后显式平今、平昨逐品种归桶通过。TTS 已建立螺纹钢和热卷的实际留仓及已知挂单。[CTP-MULTI-ROLLOVER-047](results/multi-product-rollover.md)

SimNow 第一套已按 TTS 的同一组设计建立螺纹钢多仓、热卷空仓和两笔 Day 挂单，独立只读会话核对原成交和挂单身份。待新 Trader 日查询昨仓、昨单和冻结，再验证今昨混仓下的实际扣减。[CTP-SIMNOW-MULTI-RESERVE-048](results/simnow-multi-reserve.md)

TTS 验证外部先开时柜台实际扣减外部明细。LocalCTP 与 LiveNode 复验减仓后的独立会话与冷启动。TTS 与 LocalCTP 薄盘口对照均一次全成。[CTP-FOLLOWUP-049](results/ctp-final-followup.md)

TTS 与 SimNow 均完成两品种在线转昨及今昨混仓扣减，SimNow 第一套另完成两策略在线恢复、结算后逐笔费用及夜盘开盘实收 Bar 对照。原生排队部分成交仍缺。[CTP-FOLLOWUP-054](results/ctp-final-followup.md#ctp-followup-054-夜盘跨日与结算续验)

SimNow 实收带仓及冻结快照投影后，可用资金与 Portfolio 权益同时吻合。直接将柜台权益用作现金会重复计入浮亏。[CTP-SIMNOW-POSITION-FUNDS-043](results/simnow-position-funds.md)

所有满足性结论还须关联 [CTP 需求 R01–R12](../ctp-requirements-map.md)及所需规则/样本。纯接口连通测试单独作为基础设施证据；不能用它替代 CTP 需求验收。

## 关键实验

| ID | 内容 | 能力 | 状态 / 运行证据 |
|---|---|---|---|
| G1-01 | 节点 build、启停及失败退出 | V01/V02 | 整体验收未完成；[基础生命周期及失败清理子项 PASS](results/node-lifecycle.md)，另有人工账户/合约Core初始化；真实业务READY与关闭竞态未验 |
| G1-02 | 双向持仓、报告顺序、重复快照 | V06/V08 | [Core子项条件通过](results/position-recovery.md)；今昨/冻结账本等整体验收未完成；另有[单策略完整历史跨进程重建子项](results/fee-history.md) |
| G1-03 | 有限历史和合成修正安全 | V08 | [已执行核心矩阵](results/position-recovery.md)；已有历史子项通过，空缓存有限历史仅暴露恢复；[跨进程重建](results/fee-history.md)要求完整历史及已知费用，完整支持未证 |
| G1-04 | 开平意图、冻结和恢复 | V06/V09 | [13项命令链路及订单事件重建子项通过](results/order-intent.md)；[五项单订单今昨冻结/部分成交撤余子项通过](results/close-buckets.md)；[正常退出后接受单恢复子项通过](results/accepted-recovery.md)；[单客户端恢复期新单门禁子项通过](results/submit-gate.md)；拆单、崩溃窗口、并发及真实规则未验 |
| G1-05 | 未知提交及重启去重 | V09 | 未知提交/崩溃窗口NOT_RUN；仅有[单客户端恢复期新单门禁子项](results/submit-gate.md) |
| G1-06 | 策略与数据/账户/执行双向链路 | V02/V04/V05/V10 | [资金/费用消费者子项已执行](results/funds-fees.md)；策略风控、成交回调和Portfolio有观察，未知费用未解，完整Quote/Bar与账务验收未完成 |

## 历史验收项逐项追踪

来源：[初次审查](../nautilus-compatibility.md)、[执行专项](../execution-compatibility-audit.md)、[时段专项](../session-and-bar-compatibility.md)。下列原始用例的整体验收均未完成；P01/P09/P10及CTP-P0-01/03已有上述Core子项证据，不将子项结果扩为整行通过。

| 原 ID | 能力 | 已有 G1 规格及仍需补充的范围 |
|---|---|---|
| P01 | V06 | G1-02；后续 SDK/环境验证 |
| P02 | V06 | G1-02/04；后续真实 bucket 查询映射 |
| P03 | V06 | G1-04 仅模拟；SHFE/INE 规则及 SDK 回报待展开 |
| P04 | V06 | 各交易所开平映射待展开 |
| P05 | V06 | G1-04 拆单；公开编排与实际市场冻结待验证 |
| P06 | V07 | Trade 先于 Order 的完整竞态规格待展开 |
| P07 | V07/V09 | G1-05；SDK 去重键与持久化崩溃点待补 |
| P08 | V09 | G1-05；实际未知报单恢复待补 |
| P09 | V08 | G1-02；实际启动报告待补 |
| P10 | V08 | G1-03；实际有限历史与均价精度待补 |
| P11 | V05 | 夜盘、周末/假日完整规格待展开 |
| P12 | V06/V10 | 日切、结算及费用不重复变化待展开 |
| P13 | V11 | 同账户两策略开仓归属、冷启动和本地策略主动减仓通过。目标柜台及不同开仓顺序待验。[归属恢复](results/localctp-ownership.md) [策略减仓](results/localctp-owned-reduction.md) |
| P14 | V08/V09/V13 | G1-05 仅失败查询；查询流控、重试及覆盖待展开 |
| P15 | V08/V11 | 外部手工开仓及身份恢复通过，实收手工平仓歧义触发报告拒绝，完整归属处置待验。[LocalCTP 对照](results/localctp-ownership.md) |
| P16 | V10 | G1-06 仅账户快照；实际费用/保证金待展开 |
| P17 | V06 | G1-04；实际策略/编排模式待补 |
| P18 | V11 | 多账户隔离与部署限制待展开 |
| P19 | V07/V12 | 限价 Day 的不支持参数拒绝已通过。原生市价、改单与扩展能力待展开。[057](results/ctp-instrument-order-validation.md) |
| P20 | V09 | G1-04/05；真实恢复后端和强杀待补 |
| CTP-P0-01 | V06/V08 | G1-02；日切、手工归属及跨重启身份待补 |
| CTP-P0-02 | V06/V09 | G1-04；各命令路径及交易所规则待补 |
| CTP-P0-03 | V08 | G1-03；无合成替代方案实际组合待验证 |
| CTP-P0-04 | V09 | G1-05；真实身份键/历史截断/跨日复用待补 |
| BAR-P0-01 | V05 | 人工日历下的休市边界、短柱和目录回读已有证据，实收样本待补。[009](results/session-bars.md)、[010](results/session-bar-persistence.md) |
| BAR-P0-02 | V05 | 人工日历下的休市无空柱与日收盘已有证据，真实午休和收盘待补。[009](results/session-bars.md) |
| BAR-P0-03 | V05 | 品种夜盘差异待展开 |
| BAR-P0-04 | V05 | 人工跨周末交易日归属及目录回读通过，真实周末和节假日日历待补。[009](results/session-bars.md)、[010](results/session-bar-persistence.md) |
| BAR-P0-05 | V05 | 螺纹钢时段的受控完整交易日、受控跨午夜及半根日线恢复已通过，完整实收全天日线正在采集。[009](results/session-bars.md)、[010](results/session-bar-persistence.md)、[055](results/shfe-daily-backtest.md) |
| BAR-P0-06 | V05 | 多周期直接/链式聚合等价待展开 |
| BAR-P0-07 | V04/V05 | 实收快照注入断线、迟到、重复和累计量重定基已通过。真实 SDK 重订阅待验。[056](results/ctp-recovery-faults.md) |
| BAR-P0-08 | V05 | 整段无 tick 的空柱策略待展开 |
| BAR-P0-09 | V05 | 受控同刻快照按半开区间包含一次，实收 15:00 边界待验。[055](results/shfe-daily-backtest.md) |
| BAR-P0-10 | V05/V14 | 确定性 LiveNode 与 BacktestEngine 已对齐，完整实收墙钟子项待收盘。[055](results/shfe-daily-backtest.md) |
| SESSION-P0-01 | V04/V09 | 受控独立断连状态及启动门槛已通过，运行期 SDK 联动待验。[056](results/ctp-recovery-faults.md) |
| SESSION-P0-02 | V09 | G1-05 仅 mock 重连；真实前置身份变化待补 |
| SESSION-P0-03 | V09 | 实收字段注入 OrderRef 复用，跨会话归属与迟到成交去重通过，原生复用待验。[056](results/ctp-recovery-faults.md) |
| SESSION-P0-04 | V09 | G1-05；真实前置切换待补 |
| SESSION-P0-05 | V09/V13 | 实收查询与受控限流和终止故障对照已通过，原生限值和持续恢复待验。[056](results/ctp-recovery-faults.md) |
| SESSION-P0-06 | V06/V09/V10 | 跨结算断线恢复待展开 |
| SESSION-P0-07 | V04 | 多订阅所有权及重订阅去重待展开 |
| SESSION-P0-08 | V11 | 多账户会话隔离待展开 |

## 新增能力覆盖缺口

文档语料 [S01–S09](fixtures/ctp-semantic-probes.json)全部为人工构造且 NOT_RUN：S01 历史昨仓反例；S02 双向分行；S03/S04 查询结束/错误及旧会话；S05 身份碰撞；S06 未知费用；S07 资金投影；S08 保护市价；S09 组合两腿。来源和范围由[业务资料](../ctp-business-evidence.md)及[语义规格](../ctp-semantic-contracts.md)约束，不属于真实 SDK 回报证据。

| 能力 | 文档及后续工作 |
|---|---|
| V03 | [能力目录 C02/C13](../ctp-capability-catalog.md)；SHFE 螺纹钢身份、精度、价格无效值和静态涨跌停已验，编码及动态参数待展开。[057](results/ctp-instrument-order-validation.md) |
| V10 | C09；[16项Core资金/费用消费实验](results/funds-fees.md)已有条件结果；GAP-FEE/MARGIN及真实CTP资金profile仍OPEN，不能将候选投影扩大为完整支持 |
| V12 | C10–C18；SDK 接口全清点、产品与特殊指令逐项验证待展开 |
| V13 | C19；FFI 所有权、回调/背压/限流、持续运行预算和用例待展开 |
| V14 | 各用例的可复现记录、基线变化影响分析及干净环境重跑待展开 |

后续实际运行结果按[记录模板](../validation-record-template.md)另建文件，再向此表填入路径。不得把“已有规格”改成“PASS”，也不得用聚合索引替代原用例断言。
