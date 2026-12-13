# ExchangeRules 交易所领域规则研究

2026-12-13：用户确认先研究 Adapter 所需的交易所规则，再设计 ExchangeRules；不先建立占位接口。本文件汇总各轮研究，属于进行中的领域研究，不是现行实现契约、生产准入或验收声明。基线 Adapter `d1da448d4e6a5bd87800218361b1e39196b46412`；CTP 6.7.13、ctp2rs `f5d1e3244bb1e8831742e0efbe7a707780e39261`；Nautilus `663695d39621a249858e2e05c64b1e2035d5b803`。遵循 [CTP 协议研读](ctp-protocol-and-domain-study.md) 与 [Nautilus 契约研读](nautilus-adapter-contract-study.md)。

## 1. 范围与证据

仅普通单腿期货、投机、Nautilus 标准执行/对账/自动平仓及成交费用；不建立完整柜台结算、资金、保证金或逻辑持仓引擎；reported account 不变。不修改 Core、ctp2rs、依赖或已有生产权限。H=锁定 SDK 声明；M=同版本官方说明；R=交易所正式规则；O=本项目观察；O-ext=外部柜台观察；S=第三方业务说明（含交易所规则转载）；I=推导/候选；U=待证。头文件不能代替行为保证，第三方模拟环境不能代替生产证据。旧版 CTP 说明仅为线索，不作 6.7.13 协议依据。

主要可复核来源（本轮仅资料和静态源码研究）：
- H：锁定 SDK [结构](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcUserApiStruct.h)、[类型](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcUserApiDataType.h)、[Trader API](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcTraderApi.h)。
- O-ext/I-ext：[futures-position-simulator-go，固定 c1a9562](https://github.com/dream-until-dawn/futures-position-simulator-go/tree/c1a95625df7251e1ffb08073dc5464fc2a1075cf)，[规则 §13 #4/#5/#8/#21/#23/#25](https://github.com/dream-until-dawn/futures-position-simulator-go/blob/c1a95625df7251e1ffb08073dc5464fc2a1075cf/docs/cn-futures-rules.md#L1076-L1097)、[quota.go](https://github.com/dream-until-dawn/futures-position-simulator-go/blob/c1a95625df7251e1ffb08073dc5464fc2a1075cf/quota.go)、[trade.go](https://github.com/dream-until-dawn/futures-position-simulator-go/blob/c1a95625df7251e1ffb08073dc5464fc2a1075cf/trade.go)、[费用回归](https://github.com/dream-until-dawn/futures-position-simulator-go/blob/c1a95625df7251e1ffb08073dc5464fc2a1075cf/conformance/ctpfixture/quota_test.go)、[额度测试](https://github.com/dream-until-dawn/futures-position-simulator-go/blob/c1a95625df7251e1ffb08073dc5464fc2a1075cf/quota_test.go)。
- S：[快期交易所平仓规则](https://www.shinnytech.com/articles/use-case/q72/v2-exchange-open-close-rules)、[申银万国六所计费说明（2026-07-03）](https://funds.sywgqh.com.cn/Pc/Customer_Service/Help_center/jsjg/124301.html)、[海证转载中金所平今计费说明](https://www.hicend.com/Pc/CustomerService/HelpCenter/2198)、[中银国际大商所日内费用（2024-09-12）](https://www.bocifco.com/newsinfo.aspx?cid=3&id=42143)、[易达 API](https://www.hanlinit.com/docs/programming-guide/)（YDPositionForCommission、CloseTodayFirst，非 CTP 契约）。中金所[原文入口](http://www.cffex.com.cn/cn/hs300wd/20180202/21454.html)、大商所[原文入口](http://www.dce.com.cn/dalianshangpin/ywfw/ywzy/jsywzy/498141/6266385/index.html)仍须取得直接现行规则。没有找到同版本 CTP 六所完整业务说明；GFEX 混合计费原始规则待证。
- O：[本项目 6.7.13 手续费实证](../testing/ctp-6713-commission-verification.md)，盘中观察与结算候选不可混用。

## 2. 六所规则矩阵（限定研究范围）

| 市场 | Offset / 实际持仓消耗 | 持仓表示候选 | 平仓计费 | 冻结候选 | 证据/缺口 |
|---|---|---|---|---|---|
| SHFE | 显式平今/平昨，普通 Close 按昨 | 分日期 | 对应 Offset | 分桶 | S、O（本项目 SHFE 隔离场景），6.7.13 普通 Close 语义待直接证据 |
| INE | 同 SHFE | 分日期 | 对应 Offset | 分桶 | S，待本项目实证 |
| DCE | 普通 Close，昨优先 | 合并 | 当日开仓额度；日内开仓费用另有调整 | 总量 | S、O-ext，显式平今/平昨改写见下；盘中客户费率口径待证 |
| CZCE | 普通 Close，同一投保属性内先开先平 | 合并 | 当日开仓额度 | 总量 | S、O-ext；投机优先规则对混合投保的影响超出本轮 |
| CFFEX | 普通 Close，先开先平 | 合并 | 当日开仓额度 | 总量 | S（含交易所规则转载），本项目实证待补 |
| GFEX | 普通 Close，先开先平 | 合并 | 平今档存在，额度规则候选 | 总量 | S，混合计费规则 U |

矩阵是研究分类，不是全市场命令准入。普通 Close 不会因混合费用而被拆成两份 Core fill：原生成交身份、数量与价格不变。DCE/CZCE 外部实证显示显式平今报单回报可被改写为 Close（交易日 20260924）；DCE 显式平昨亦见改写（20260917）；不能外推到所有交易所/版本或强平。自动平仓选择顺序（先今、先昨、低费用等）属于客户端意图/策略的候选，不能把它误作交易所强制消耗规则。

## 3. 原生参数与事实

H：Product (S380–423) 与 Instrument (S426–497) 含 PositionType、PositionDateType、VolumeMultiple、PriceTick、最小/最大限价/市价数量；CloseDealType 仅 Product 有。PositionDateType UseHistory='1'/NoUseHistory='2'（D630–632）；PositionType Net/Gross（D720–722）；CloseDealType Normal/SpecFirst（D5513–5515），仅描述投机优先，不给出今昨或手续费分配。优先读取适用原生参数，不能仅由枚举名推出完整持仓表示或冲突时 Product/Instrument 优先级。

H：ReqQryBrokerTradingAlgos (T899) / OnRspQryBrokerTradingAlgos (T352)，请求按 Broker/Exchange/Instrument (S6690–6699)，返回 HandlePositionAlgoID、FindMarginRateAlgoID、HandleTradingAccountAlgoID (S6702–6717)，三类编号均 Base='1'、DCE='2'、CZCE='3' (D2475–2505)。没有算法正文或手续费算法 ID；BrokerTradingParams 的资金/保证金参数也非手续费分配规范。不为未知含义新增运行时查询依赖。QryMaxOrderVolume 有 MaxVolume 及方向、Offset、Hedge 等选择器 (S2002–2023)，是否代表动态可平量仍 U。

H：Trade (S1902–1969) 有 OffsetFlag/Price/Volume，没有逐笔 Commission、平今计费手数或实际今昨扣减量。InvestorPosition (S736–839) 含 Position/TodayPosition/YdPosition/OpenVolume/CloseVolume/LongFrozen/ShortFrozen/Commission 等；PositionDetail (S5584–5647) 有 OpenDate、Volume、CloseVolume、TimeFirstVolume 等，非策略 Position 或逐笔手续费账本。合并口径候选 today=TodayPosition、yesterday=Position-TodayPosition，须验证非负及作用域；分离口径按 PositionDate 分桶，避免重复合计。O-ext 20260915 DCE.m2701 平掉昨仓后 YdPosition 仍为 1，故不可直接认作当前剩余昨仓。

## 4. 持仓消耗与手续费必须分离

O-ext：DCE/CZCE 交易日 20260921（预登记 ca0f3d4，夹具 ctp-slices-20260921 系列）：昨1，开今2，连续 Close1 三次。实际消耗 昨/今/今，费用档 今/今/昨；m2701 0.1/0.1/0.2，MA701 6/6/2。按实际消耗计费及按平仓前 TodayPosition 计费均被反例否定。20260923 多手外推：m2703 一条 Close2 费用0.3，MA703 一条 Close2 费用8；额度分方向外推 m2705 0.2、MA705 2。20260924 显式平今改写后额度耗尽仍收普通档。皆单一外部模拟柜台证据。

I：在已经验证采用额度规则的范围内，令 A 为当日尚未匹配的开仓手数。开仓 A+=Q；普通平仓 fee_today=min(A,Q)，fee_history=Q-fee_today，A-=fee_today。按账户、交易日、合约、投保属性、被平持仓方向隔离。卖平使用多头额度，买平使用空头额度。每笔 O(1)；状态不是物理持仓。实际先昨消耗时 close_history=min(Y,Q)，close_today=Q-close_history。例：今3昨4、额度3、Close5，则消耗昨4今1、计费今3昨2，剩今2昨0额度0。不得推断真实生产柜台必然如此。

费用候选为各档 Q*(P*M*ratio_by_money+ratio_by_volume) 之和；使用实际成交价格、乘数、适用账户费率及已验证计价基准。零费率与缺失不同。混合计费不改变原生 TradeID，不分裂 fill。参考实现同档费率时跳过额度消耗，若日内费率变化可能影响之后恢复；I：额度更新独立于金额是否相等。尚无实证的显式平今、强平、费率切换与舍入方式不得猜测。按笔与按段舍入可能不同，参考项目也保留此歧义。既有 SHFE 0.005/手盘中残差、实际结算差异不强行解释；保留估算来源。DCE 日内配对可同时改变开仓和平仓最终费率（S）；盘中预收策略与实际客户费率 U。不能承诺开仓时知道最终费用。参见上游 [#5904](https://github.com/nautechsystems/nautilus_trader/issues/5904)；不自行实现费用修正经济账本。

## 5. 冻结和可平约束

I：显式今昨市场分别计算可平今、昨；普通平仓市场候选只维护方向总平仓冻结，不预先为每笔订单固定今昨仓，成交时按实际规则扣减。今3昨4，活动 Close2 和 Close3，候选总可平2。参考项目 trade.go:259–270 采用扣掉其他挂单冻结后先昨分配，明确有挂单时该顺序为推导，不是实测；不可直接照搬其模拟账簿。

O：本项目仅 SHFE 投机隔离场景的冻结/订单匹配及物理准入获得证据；原生 LongFrozen/ShortFrozen 不等同 Core 的平仓冻结，且可能包含开仓等语义（见协议 C6）。其余市场的方向映射、冻结总量与活动委托剩余、部分成交/撤单/外部委托并发、同日恢复尚 U。总可平公式仅在确认 F 为同一作用域、无重复且纯平仓冻结时成立。标准数量报告不依赖冻结准入成功。

## 6. 跨日及额度恢复

I：额度从当前 TradingDay 起重放完整原生成交，按已证先后顺序且去重，一次构建 O(n)，正常增量 O(1)。同日恢复不滚仓；业务日切换重建物理今昨、清零额度（新日从零开始重放）、按活动单重新核冻结、验证适用费率；不可按自然午夜或登录次数清零，不改写 Core 经济历史。无需额外永久经济账本。完整覆盖和可靠切点未证时不宣称恢复成功。

反例：日初昨2，A=开2再平2，B=平2再开2；最终今2昨0，OpenVolume=CloseVolume=2，但额度分别0和2。累计量与当前持仓不足以恢复额度。不同合约/方向的事件可独立；同方向连续开仓或连续平仓对最终额度可交换，开平交错不可交换；恢复各历史成交费用时连续平仓的顺序也可能影响金额。

H：QryTrade (S2444–2463) 无 TradingDay 参数，有 Broker/Investor/Exchange/Instrument/TradeID/TradeTimeStart/End/InvestUnit；bIsLast 不证明完整历史或与私有流原子切点。TradeTime 秒级、TradeID 身份不保证排序、SequenceNo 只有序号注释、BrokerOrderSeq 非已证成交排序。OnRtnPrivateSeqNo (T52) 为处理前序号；SubscribePrivateTopic (T630–638) 有 RESTART/RESUME/QUICK/RESUME_FROM_SEQ_NO，未证重传终点、序号与成交关联、跨中心及查询排序。现有 TradeSnapshot 未保留 SequenceNo（src/ctp_api/trader/snapshot.rs:192–206,354–373），TraderSession QUICK 且按账户查询交易（trader.rs:878,1237–1247），reconciliation.rs:298 按时间和 ID 排序非柜台真实顺序保证。后续核查原生顺序、覆盖、查询与流去重/交接；仅在影响计费的局部键需顺序，不建立全账户严格排序系统。

## 7. 领域边界与不变量（设计输入，不是接口）

ExchangeRules 集中表达规则，尽量无状态；不维护每个 Instrument 的费率、物理数量、订单或账户。Instrument/Product 提供合约属性，RateFacts 提供适用费率，PhysicalInventory 持有物理数量/占用；计费额度属于动态事实（最终归属待设计），Execution 协调增量、恢复与去重，TraderSession 提供原生事实，Calendar/TradingDay 界定业务时间，Core 持有标准订单/逻辑持仓/Portfolio。规则粒度可能为 Exchange/Product/Instrument，账户费率是参数非交易所规则。先研究再决定 enum/trait/函数及输入输出，不预建六个 Policy。

普通单腿、有效独立作用域下的候选不变量：P=T+Y；A>=0 且 A<=当日开仓累计；有效平仓的实际今昨扣减之和=成交量；计费档位数量之和=成交量；只有纯平仓冻结约束已成立时 Available+Frozen=P。计费额度不恒等于 TodayPosition，计费今仓数量不恒等于实际平今数量。重复成交、拒单、撤单不消耗计费额度；费用未能表示也不应丢弃合法原生成交事实。

## 8. 下一轮与验收门槛

| 事项 | 当前证据状态 / 后续 |
|---|---|
| 自动平仓 | §9 已区分强制约束与选择偏好，并核对 Core 消费者；跨桶标准拆单及 MarketOrder 契约待验证 |
| 六所官方依据 | 补齐 GFEX 混合计费与各市场原始现行规范；CFFEX 直接原文、6.7.13 改写与字段行为；预收/日终调整不再是设计前置条件（§12） |
| 冻结 | 优先利用既有记录与离线夹具，验证总量模型及同方向多单/部分成交/撤单，非 SHFE 不扩大准入 |
| 恢复 | 验证原生顺序/覆盖/去重/并发切点；含同秒开平、重连、跨日、外部成交、零与费率变化 |
| 费用 | 确定原始 fee 计算与金额表示；DCE 最终调整与报撤费用单独处理，不猜、不重复扣款 |
| 设计实现 | 规则证据和实际 Core 需求闭合之后再定义接口、审查现有实现并给出聚焦测试 |

目前未完成六所生产规则证明、未运行新增测试、未接触柜台、未修改任何实现。以上仅研究阶段记录。未经明确授权不进行实际报撤单、结算确认或联系柜台。

## 9. 自动平仓与 Nautilus 订单身份（2026-12-13，第四轮）

### 9.1 交易所约束与客户端选择

S：软件厂商自身手册，而非交易所业务规范：
- [WH6 使用指南](https://www.wenhua.com.cn/new_guide/Wh6/)：优先平今品种设置。品种级偏好是客户端行为。
- [博易大师 7 三键下单](https://www.pobo.net.cn/helponline7/byds/help_10-2.html)：SHFE/INE 支持平今或平昨优先。
- [快期专业版自动开平](https://publish2.shinnytech.com/doc/qpro/latest/autotrade/auto_open.html)：SHFE/INE 优先低费仓，查询不到费率时默认平今；CFFEX 可设避免平今而反向开仓。后者是锁仓策略，绝非 reduce_only。
- [TqSdk TargetPosTask](https://doc.shinnytech.com/tqsdk/latest/usage/targetpostask.html)：offset_priority 可选择今、昨、开仓顺序；NoUseHistory 无法靠显式 Offset 指定实际今昨消耗。该工具是目标净仓管理，不等价于单笔减少逻辑持仓的标准订单。

I：交易所决定允许的 native offset 与实际消耗；客户端在允许的选择空间中决定优先级。两类规则不得混淆。普通 Close 市场无需提供虚假的“平今/平昨优先”控制。ExchangeRules 可以接收选择意图并计算合法分配，但不能擅自制定策略偏好。默认优先级未获用户确认；不照搬快期缺费率默认平今或反向锁仓策略。显式合法 offset 的调用意图不得静默覆盖；明确不能执行时在发送前拒绝，不把未平量转成开仓。

### 9.2 锁定 Core 实际消费者

Nautilus revision 663695d39621a249858e2e05c64b1e2035d5b803：
- [Strategy::close_position](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/trading/src/strategy/mod.rs#L1180-L1218) 从逻辑 Position 获取反向、可交易数量，创建 MarketOrder，reduce_only 默认 true，携带 PositionId 调 submit_order；无 CTP 今昨标签要求。
- [Order::would_reduce_only](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/orders/mod.rs#L1839-L1851) 判断方向与 leaves_qty 是否减少非 Flat 持仓。[RiskEngine](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/risk/src/engine/mod.rs#L603-L630) 对带 PositionId 的 reduce_only 检查对应持仓；风险校验不能替代账户物理可平检查。
- [ExecutionEngine](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/engine/mod.rs#L4085-L4120) 对无明确归属的 hedging reduce_only fill 可尝试唯一同账户/策略/合约的反向 Position；多个候选则不能推断。不得为 CTP 随意选逻辑仓。
- [ExecutionAlgorithm 文档](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/concepts/execution/algorithms.md#L89-L144) 提供 primary/spawned 订单、独立 ID、扣减 primary 余量、未成交恢复和晚到成交处理；[Rust TWAP](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/trading/src/algorithm/twap.rs) 是实际实现。可作为跨桶拆单的候选标准机制，不代表 CTP 自动接入已验证；当前执行入口对 exec_algorithm_id/exec_spawn_id 有隔离限制，算法注册、参数、PositionId 传递、生命周期和撤改单仍需专题核实。

当前 Adapter 基线 4c854fd 的源码与 d1da448 一致：intent.rs:31–48 强制 ctp.offset 标签，180–251 要求 limit price、reduce_only 与 offset 一致，SHFE 显式桶且 PositionId；dispatch.rs:142–180 支持 Core 已创建的至多两个独立显式桶的 OrderList，先校验逻辑总量；184–226 从 Core 逻辑持仓扣除已 dispatch/live/inflight 的其它减仓订单；608–700 从 worker 物理约束检查及 reserve；execution.rs:814–840 仍是隔离 dispatch_profile 门禁。标准 close_position 默认 MarketOrder 与当前仅限价的限制也是独立缺口。不能将临时准入限制升级为目标语义，也不能未经证据直接移除。reduce_only=false 不是对所有 OMS/净持仓意图一概“开仓”的充分证明；非 reduce_only 的翻仓/净额目标须独立研究，不纳入本轮。

### 9.3 最小平仓分配（I，不是已选接口）

明确被平逻辑仓与物理账户方向；有效请求量 Q 必须同时不超过逻辑可用量和适用物理可用量。逻辑可用从 Core 的仓与未完成减仓承诺获得；物理可用从 native position/冻结和已发送未反映的本地占用获得，不重复扣减。若请求过量，不静默缩量、反向开仓或撤销其它策略委托。

| 市场 | 有效数量约束 | 原生委托分配 |
|---|---|---|
| 普通 Close | Q<=对应方向总可平（总量模型待证） | 单个 Close |
| 显式今昨，单桶可满足且选中 | Q<=所选桶可平 | 单个 CloseToday/CloseYesterday |
| 显式今昨，需跨桶 | Q<=两桶可平总和 | 按已选择优先级分为两条原生委托 |

例：多今3、昨4，各桶无冻结，卖平5。今优先 => 今3/昨2；昨优先 => 昨4/今1。两种均减少逻辑仓5。优先低费候选比较相同价格、乘数下完整的每手按额+按量费率；若差值随成交价格变化可能改变排序，限价并非实际成交价，不宣称必然最低；缺失费率与平费的回退策略待用户选择。分配输出是计划，不发送订单、不持有动态状态。数量、价格及各腿交易所最小/最大报单量仍需分别检查。

### 9.4 一笔 Core 订单跨两个原生订单是执行契约问题

单桶/普通 Close 可一对一翻译；跨桶分配不能简单复用同一个 ClientOrderId 对应两个独立 OrderSysID，不能伪造一个 venue id 或吞掉单腿拒绝/撤单/部分成交。两条 native 指令没有已证原子性。所有腿在首次发送前完成适用规则、数量、费率、作用域及可用量检查仍不保证两腿均成交；第一腿成功第二腿失败必须如实处理。现有显式 OrderList 已使用标准独立 Core order 身份，可作为当前边界；但不能假定单笔标准 reduce_only 会自动变成 OrderList。ExecutionAlgorithm 的 primary/spawn 机制是下一步优先验证的候选，不立即决定落在哪个 crate、不要求修改 Core。目标是让常规 Nautilus 平仓请求可以表达和执行，且不破坏撤单、恢复、reconciliation、fill commission 与逻辑 Position 归属。

### 9.5 本轮结论与下一步

自动平仓的领域选择空间已经明确；ExchangeRules 负责合法分配，选择偏好属于调用方/配置的候选，不持有账户状态。需继续验证锁定 Core 标准拆单机制、MarketOrder 适用性和多腿失败语义，之后才决定完整 API。待补证的 GFEX、其他市场冻结、计费顺序/覆盖仍保持开放；DCE 盘中预收及结算调整按 §12 暂停专项研究。本轮仅源码及厂商文档研究，无运行/交易测试，无实现或生产权限变化。

## 10. 跨桶拆单的标准机制复审（2026-12-13，第五轮）

锁定 Nautilus 663695d39621a249858e2e05c64b1e2035d5b803。以下为源码事实与设计推导，不是已运行验收。

### 10.1 实际路由与能力

- [Strategy::submit_order_native](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/trading/src/strategy/mod.rs#L2447-L2538) 先在 Cache 登记 order/position/client，再按 emulation_trigger、exec_algorithm_id 或默认 risk 路由。普通 close_position（§9.2）不设置算法 ID。ExecutionAlgorithm 不是自动拦截所有 CTP reduce_only 的机制；不改 Core 路由、不从 Adapter 重入 Strategy 或伪造订单。
- [spawn_market / spawn_limit](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/trading/src/algorithm/mod.rs#L448-L586) 生成独立 ClientOrderId、沿用 trader/strategy/instrument/side，允许设置 reduce_only 和独立 tags，设置 exec_algorithm_id/exec_spawn_id；可扣减 primary 数量并登记 pending reduction。价格和有效期须保持用户意图，不能任意把市价变成限价。
- [ExecutionAlgorithm::submit_order](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/trading/src/algorithm/mod.rs#L1027-L1103) 显式接收 position_id/client_id，登记 Cache、发布初始化、构造 SubmitOrder、进入 RiskEngine 队列；params 从 primary 获取。子单不再由 Strategy 按算法 ID 重路由。应明确传递逻辑 PositionId 与 CTP client，不依赖 fill 后的推断。ExecutionEngine:3950–3977 另有从 spawn 向 primary 传播 PositionId 的机制，不替代提交前逻辑校验。
- [reduce_primary_order / restore_primary_order_quantity](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/trading/src/algorithm/mod.rs#L678-L804)：通过 OrderUpdated 扣减 primary 数量；拒绝/撤销/过期等未成交量恢复只在 primary 仍 active-local 且未 handoff 时成立。晚到成交处理及测试位于同文件 885 起、4899 起；不能把数量恢复理解成自动重试或保证原请求全部成交。
- [Strategy::cancel_order](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/trading/src/strategy/mod.rs#L616-L688) 仅 active-local 算法订单路由给算法；已交付子单走 ExecutionEngine。[默认算法 handle_cancel_order](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/trading/src/algorithm/mod.rs#L255-L312) 只取消所指本地订单，不遍历子单。不能假定撤销 primary 会自动撤销全部 CTP 子单。若选算法路径，需要明确组撤单、停止后不再派单、晚到成交与恢复的语义；TWAP 的调度恢复不是进程崩溃恢复证明。

### 10.2 三种路径与选择边界

| 路径 | 适用 | 评价 |
|---|---|---|
| 原生单笔翻译 | 普通 Close 或显式市场单桶足够 | 最小适配；一 Core order 对一原生 order |
| Core OrderList（调用方创建） | 显式市场跨桶且调用方可表达多单 | 已有隔离实现保留独立身份，先检查总逻辑量及各腿；非原子，逐腿事件，不保证全部成功 |
| Core ExecutionAlgorithm（调用方显式选择） | 需要可复用的主订单拆分/调度 | 有标准 spawn 机制，但需验证算法注册、提交参数、主单终态、撤单、重启以及持仓归属；不透明接管普通订单 |

拒绝在 Adapter 内将两个 OrderSysID 冒充同一 venue identity，或建立自制 parent-child 经济订单系统。单桶翻译和跨桶拆单是不同职责；ExchangeRules 只返回合法分配计划。I：优先保留现有 OrderList 作为最小跨桶机制，若实际 Nautilus/Capitus 使用场景需要主单拆分再验证 ExecutionAlgorithm，尚未决定最终公开 API 或 crate 归属。现有 intent/dispatch 限制算法字段且只支持显式 SHFE 限价；不得把它当作未来强制领域规则，但本研究不移除门禁。普通无算法 ID 的跨桶 reduce_only 仍存在标准接口表达缺口，不能宣称已支持。

若使用算法，应独立验证全部数量 spawn 后 primary 的状态（不假设零数量/终态合法）、剩余 primary 的 offset 表达（OrderUpdated 并未更新 tags）、子单失败/晚到成交、组取消与 restart，以及 worker 并发中两个桶预检与原生发送的非原子性；不在研究阶段选择实现细节。没有足够可用量时不静默缩量或反向开仓。禁止在未证策略默认值时选择平今/平昨/低费优先。

### 10.3 研究收敛与后续

跨桶问题属于 Core 订单表达/执行边界，而非交易所规则本身。停止为 ExchangeRules 扩展订单生命周期职责。回到领域主线：优先补齐 GFEX 计费规则、普通市场冻结证据和当日成交顺序/覆盖；核实适用客户费率及计费档位，不复现 DCE 预收策略（§12）。再以实际消费需求确定最小规则方法及状态输入。此后单独验证标准拆单路线，不阻塞单笔规则研究。本轮未修改代码、未执行测试或接触柜台。

## 11. GFEX、查询顺序、冻结与盘中收费补证（2026-12-13，第六轮）

### 11.1 GFEX：优先验证额度规则，不直接定案

S：[广期所公告〔2026〕53号转载](https://edu.xzfutures.cn/citic/mobile/indexMenu/toArticleDetail?id=a670aa37e9384cf9904b3ec5a81e9f7f)（2026-09-18 发布，09-22 交易时起）对指定 LC 合约明确区分普通与日内平今费率；[2026-07-08 国金期货转述](https://www.gjqh.com.cn/ws-2003417-c0002_2-cn/news_94448.shtml) 明确 PS/LC 存在两档不同费率；[2026-11-25 客户手续费公示](https://www.sywgqh.com.cn/Pc/Aboutus/Public_Info/history_fee/132339.html) 再证实际客户费率可能不同。[易达 API](https://www.hanlinit.com/docs/programming-guide/) 的 CloseTodayFirst 说明将 GFEX 与 DCE/CZCE/CFFEX 同归计费今仓优先。结合 [GFEX 交易管理办法转载第35条](https://edu.xzfutures.cn/citic/mobile/indexMenu/toArticleDetail?id=35216790ef1b4500835906ae36631475) 的实际先开先平规则，额度算法是优先候选（I），但未找到现行原始官方混合费用匹配算法，未取得 GFEX 原生判别样本，不能标记生产已验证。参考项目代码仅 DCE/CZCE 开放差异费率裸平。

新增数量约束：上述 GFEX 53号公告当时对指定 LC 合约最小开仓2手、最小平仓1手。该历史政策例证表明 MinLimitOrderVolume/MinMarketOrderVolume 只有订单类型维度，不保证能表示开平差异。当前 src/common/parse.rs 的 CtpOrderQuantityLimits 及 intent.rs 的数量检查须在未来扩展时按真实 Instrument、Offset、时效复核，不把历史数值写死或宣称公告至今未变。Core 通用 min_quantity 不应无依据阻断合法平仓；仍按实际 Core 消费者与原生约束研究。

### 11.2 已有查询样本直接否定返回顺序假设

O-ext（固定 c1a95625df7251e1ffb08073dc5464fc2a1075cf）：读取 testdata/ctp/ 下九份含 trades 的 JSON：ctp-slices-20260921-{5,10,15}.json、ctp-slices-20260923-{14,20}.json、ctp-slices-20260924-{4,8,11}.json、ctp-slices-20260915-9.json。各文件成交数/相邻同交易所 SequenceNo 下降次数分别 5/3、5/4、12/11、3/2、2/1、3/1、3/2、2/1、9/8；共44行，按 TradingDay/ExchangeID/TradeID/Direction/OrderSysID 去重仍44条。分组 TradingDay/ExchangeID/InstrumentID/HedgeFlag/被影响持仓方向（开仓同向、平仓反向）共10组；按 SequenceNo 升序比较 TradeDate+TradeTime，无时间逆序、无组内序号重复、无相邻同秒异 Offset 判别例。

例如 ctp-slices-20260921-4.json 的 DCE.m2701 回调记录顺序 SequenceNo 9309,9603,9441,9338，对应 21:06:08,21:06:37,21:06:24,21:06:13。采集源码 [query_batch.go:50–99](https://github.com/dream-until-dawn/futures-position-simulator-go/blob/c1a95625df7251e1ffb08073dc5464fc2a1075cf/cmd/oracle/ctp/query_batch.go#L50-L99) 按回调 append，[query_windows.go:185–201](https://github.com/dream-until-dawn/futures-position-simulator-go/blob/c1a95625df7251e1ffb08073dc5464fc2a1075cf/cmd/oracle/ctp/query_windows.go#L185-L201) 保持顺序，[dump_windows.go:126–154](https://github.com/dream-until-dawn/futures-position-simulator-go/blob/c1a95625df7251e1ffb08073dc5464fc2a1075cf/cmd/oracle/ctp/dump_windows.go#L126-L154) 仅过滤合约并追加脱敏记录。因此查询回调顺序不能直接用于额度重放。SequenceNo 与秒级时间在这些样本中相容，是候选而非同秒因果顺序或跨会话完整性保证。样本只含所选合约，不证明全账户覆盖；无新柜台操作。后续若已证顺序缺失，只在所有可能顺序给出同一目标结果时允许推导（例如同方向只有开或只有平，最终额度可确定）；不凭任意 ID 排序补造分歧费用。

### 11.3 冻结：补充外部样本，仍不升级准入

O-ext：读取 testdata/ctp/ctp-frozen-20260910.json：SHFE.rb2701 多头 Position=0、LongFrozen=1，证明冻结字段不能不分开平意图直接扣实际持仓。20260911：同合约多昨 Position=1、TodayPosition=0、ShortFrozen=1、LongFrozen=0；20260914：多今 Position=1、TodayPosition=1、ShortFrozen=1、LongFrozen=0；DCE.m2701 两方向均零仓零冻结，不能用于证明混仓冻结。另读取 testdata/probes/position-frozen-held-20260909{,-2..-9}.json（快期投影，不是 CTP 原生）：DCE.m2701 多今3、昨0，普通 Close1 挂单（-2）显示 volume_long_frozen=1、today=1、his=0，显式 CLOSETODAY（无后缀）亦同；SHFE -3..-9 见对应今昨/多空分桶。仅证单桶时冻结合计，不区分混合挂单的分配模型；没有普通市场今昨混合、多笔挂单与部分成交的原生冻结证据。总量约束仍是最小候选。不能将快期投影等同柜台字段，不能因分桶模型未证而要求本不必要的物理明细。

### 11.4 DCE：盘中客户口径不是唯一交易所规则

S：[中银国际 2024-09-12](https://www.bocifco.com.cn/newsinfo.aspx?cid=3&id=42143) 对日内费率较高的合约开仓按高档预收，结算按先开后平配对调整；[国联期货 FAQ](https://www.glqh.com/cjwt/41363.jhtml) 则说明盘中开、平双方按两档较高者，盘后重算。两份说明不能推出所有柜台的统一实时算法。O-ext §4 的 DCE.m2701 盘中样本已观察普通档0.2与平今档0.1的实际区分，不能将国联的较高档口径强加到它。交易所日终匹配规则、客户盘中预收政策和实际适用费率三者分离。ExchangeRules 负责市场分配；若需复现特定客户实时费用，计价/预收政策须有来源，不按 DCE 名称硬编码所有账户。用户已要求正常 fill 有手续费，但估算与柜台最终费用不能等同；未证的政策和上游费用修正限制保留为缺口。

### 11.5 状态与下一步

本轮实际执行外部样本读取与统计、采集源码核对、公示检索；未执行 Rust 回归、未联系柜台。GFEX 额度规则、原生普通市场混合冻结、同秒顺序及覆盖均未闭合；DCE 账户盘中预收策略虽未证实，按 §12 不再作为当前前置任务。优先以已有本项目 6.7.13 原始观测或只读资料补证；若缺少判别性证据，明确最小待验证事项而非重复扩大设计。现阶段已有充分领域依据定义研究范围内的规则输入/输出与支持边界；不提前编码未证规则。

### 11.6 期货公司政策是否已由 SDK 表达（补查）

H（同 §1 锁定 SDK）：InstrumentCommissionRate (S872–901) 有开/平/平今各按金额和数量的六费率，以及 InvestorRange、BrokerID、InvestorID、ExchangeID、BizType、InvestUnitID、InstrumentID；适用客户费率作为计算输入，不能再叠加猜测的经纪商加收。其实际适用范围、时点仍需验证；不能从字段名称推断所有柜台都返回最终客户结算费率。BrokerTradingParams (S6670–6687) 提供保证金计价、盈亏算法、可用是否含平仓盈利、权利金计价等，不提供成交手续费预收/日终调整模式。BrokerTradingAlgos (S6702–6717) 只有持仓、保证金率查找、资金处理编号，不证明可由其推导收费策略。CommRateModel (S6838–6852) 仅模板 ID/名称及查询结构；TraderApi 未暴露 ReqQryCommRateModel；SyncingInstrumentCommissionRate (S2380 起) / SyncDeltaInvstCommRate (S10438 起) 同样是费率参数，不能视为客户端可查询的预收策略。FeeAcceptStyle 枚举 (D2066–2077) 无对应 UserApiStruct 字段，不可凭名字作为运行时策略来源。InvestorInfoCommRec (S12658–12684, T511/1001) 是申报费及信息量统计，不是成交逐笔费用或预收政策。InstrumentOrderCommRate (S4706–4731) 为独立报撤费率。Position/Account 的 Commission/FrozenCommission 为实际聚合结果，不是规则参数；Trade 无逐笔费用。

S：[中银国际日内交易说明](https://www.bocifco.com.cn/newsinfo.aspx?cid=3&id=42143) 明确高平今费率的大商所合约盘中开仓预收较高费率、结算后重算；[鑫鼎盛手续费公示](https://www.xdsqh.com/info-publicity.aspx?id=62) 明确 DCE 日内开平双方按日内标准。这证明费率表与适用时点/条件是不同事实；同一组六费率不必然唯一确定所有盘中费用。尚未取得 M 或生产观察证明各柜台如何将预收策略编码到查询返回值，不将第三方 FAQ 的措辞差异直接证明为可配置柜台算法。I：当前不增加 BrokerPolicy、额外加收表或自建预收模型；继续使用已有 RateFacts 与 reported account，ExchangeRules 只解决已证市场分配及计算，缺失的实时计费策略明确保留为未证，不假定费率字段已完整表达。开仓时未来是否日内平仓未知，不能保证提前得到最终结算费用；不改变上游 #5904 研究及现有门禁。本次仅字段核查、资料与文档，未新增实验或实现。

## 12. 手续费研究范围收敛（2026-12-13，用户确认）

本节是对 §§4、8、9–11 中后续研究范围的更新，不抹除已有证据，也不改变当前生产准入。Nautilus 当前锁定版本没有经验证的、可独立修正已应用成交手续费的标准机制，相关问题已提交上游 [#5904](https://github.com/nautechsystems/nautilus_trader/issues/5904)。在该约束下，精确复现柜台盘中预收也不能解决日终退款/补收后订单及持仓累计费用不一致的问题。采用 Reported Account 时，实际账户资金及累计费用仍以柜台报告为准；不能据此宣称 Core order/position 的 commission 与 PnL 必然同步修正。

继续研究并实现的目标：
- 获取并验证 CTP 返回的适用客户费率、作用域及有效性，不另加未经证实的期货公司费率；
- 确定交易所计费档位、普通 Close 混合计费及必要的计费额度维护、恢复；
- 根据已证规则、实际成交价格/数量、合约乘数与适用费率计算单笔成交手续费，通过 Nautilus 标准成交回报交付；一笔原生成交仍对应一个 fill；
- 明确计算值的来源、适用范围和局限。可知规则下的成交时估算不等于最终结算实收；未知费率或未知适用规则不得伪造为零。正常交付 fill 的费用要求不变；不能因未知费用丢弃原生成交事实。

从当前 ExchangeRules 研究和实现的前置条件中移除：盘中预收算法复现、日终配对后的费用重算、退款/补收模拟、自建手续费调整或第二套经济账本。保留 §§11.4、11.6 的资料作为已知限制；不引入 BrokerPolicy。DCE 开仓时采用当前适用开仓费率，平仓时按已证市场匹配规则计算（以成交时估算标识，不保证等于盘中实际扣收或最终结算）；最终费用未来依赖仍未解决。若上游提供新的标准修正机制，再独立评估，不预先设计绕行方案。

当前剩余工作集中于 GFEX 混合计费证据、普通市场冻结约束、计费额度恢复的顺序/覆盖，以及最小规则输入输出和开平数量约束。预收与日终调整专项不阻塞 ExchangeRules 设计。未扩大任何市场的执行准入，未修改 Rust 实现或运行验证。

## 13. 最小规则输入输出与现有消费者（2026-12-13，第七轮，设计草案）

本节为研究所得的候选设计，不是已批准接口、实现或市场准入。§12 仍有效。基线 d168501，重新读取 common/enums.rs、common/parse.rs、ctp_api/trader/rates.rs、execution/inventory.rs、dispatch.rs、routing.rs。先确定函数契约，再决定具体 Rust 类型和模块；不为六家交易所建立六套 trait 实现，不新增全局规则服务或每合约规则实例。

### 13.1 从实际调用路径收敛

| 操作 | 最小输入（已绑定作用域） | 输出 | 调用/状态归属 |
|---|---|---|---|
| allocate_close | 市场、目标数量、物理可平约束、显式 offset/选择偏好 | 一或两条合法 offset+qty 分配；不足则拒绝计划 | Execution 计划，Core 管理订单；不发送委托 |
| consume_position | 市场、有效原生成交 offset、数量、成交前今昨数量 | 今昨数量变更 | PhysicalInventory 应用；冻结释放以该订单实际承诺/成交为准 |
| allocate_commission（可为内部方法） | 市场、原生 offset、数量、适用额度（仅需要时） | 开/普通/平今计费手数及额度变化 | Execution 保持唯一有序状态，非 RateFacts |
| calculate_commission | 上述计费分配、实际成交价、乘数、六费率 | 未舍入 Decimal 费用，另保留计费分配/额度变化 | 单一费用计算路径；Core Money 表示及时间/作用域验证由边界处理 |
| validate_order_quantity | 合约定义、订单类型、offset、数量、适用且有证据的临时/品种限制 | 是否满足该命令的约束 | 命令预检；不应用于历史成交或报告 |

开仓的简单数量变化可留在 inventory，没必要为恒等规则包装额外函数。PositionDateType/CloseDealType 是原生属性，不新增重复映射。冻结/释放/订单去重/会话健康/交易日/费率更新均不属于无状态规则函数。普通市场的总冻结是候选模型，实际输入必须区分已覆盖的零与未知；不可拿占位零代替未证规则。

### 13.2 手续费与物理持仓不需要互相依赖

已有 RateTerms::estimate（rates.rs:50–63）检查完整非负双项费率及正价格/乘数/手数，执行未舍入 Decimal 计算，应复用，不另写公式。CommissionRate::terms（103–115）目前普通 Close 只在实际成交价下两档等值时允许；RateFacts::estimate_commission（288–298）同时查找作用域与计算。候选拆分为 RateFacts 返回适用只读费率及 observation time，ExchangeRules 负责档位选择及金额；不迁移查询、缓存或费率绑定职责。rates.rs:314–321 当前按 Vec 查找，可待性能/生命周期需求确定是否改为索引，不为规则研究盲目重构。dispatch.rs:1425–1436 与 routing.rs:548–562 有不同调用路径，reconciliation 保留已入账原 fee；未来单一计算规则服务所有新增 fill，禁止重算覆盖历史已应用 fee。

以已证额度市场为例，qty=Q，A 为成交前已知额度。Open -> fee_open=Q，A'=A+Q；Close -> fee_today=min(Q,A)，fee_close=Q-fee_today，A'=A-fee_today。显式日期市场按真实合法 offset 分配，普通 Close=昨仅在规则已证后采用。所有非零档的 Q_i*(P*M*r_money+r_volume) 之和；零手档不调用要求正数量的 RateTerms::estimate。两档实际金额恰相等时，费用数值可确定而分配可能未知；不得因此猜测或跳过本来已知的额度变化。费率无效、额度不明、作用域未覆盖分别表达，不因缺少费用而否定原生成交事实，也不阻断本来可独立表示的仓位数量报告。Money::from_decimal_exact 是现有边界，尚未验证的舍入不加入规则。

PhysicalInventory 现有 [PhysicalBucket;4] 按多空今昨保存 quantity/reserved（inventory.rs:23–145），显式桶 reserve/release/fill 保持非负与 reserved<=quantity。普通市场候选改为每方向今昨物理量+总平仓占用；显式市场保持分桶占用。不能把总冻结任意拆成今昨以复用旧 CloseInventory 输出；先审查实际消费者，再决定是否增加总量表示。已有事实在覆盖良好时正常应用；新事实不应因暂时无法关联冻结而被否定。额度状态不跟随物理仓归零而删除，也不受冻结、撤单或报单触发。可作为同一 serialized execution owner 的独立最小状态字段，尚未决定类型归属。

### 13.3 额度恢复的最小边界

仅按当前 TradingDay/账户/合约/投保/持仓方向。可在完整当日成交覆盖且顺序可证时按 O(n)（排序另计 O(n log n)）重建；平时 O(1)。若完整覆盖下同一时刻的开平顺序不明，最终额度的两个极端为该组先平后开 A_hi=max(A-C,0)+O，先开后平 A_lo=max(A+O-C,0)（O=组内开仓总量,C=组内平仓总量，非负且忽略不适用事件）。两端相同则该组最终额度不依赖顺序；否则需证据，不能任意按 TradeID 排序。对已确定顺序的后续事件可以传播两端界，若最终合并为同一值可确定当前额度；这不证明历史每笔手续费。此为数学判据（非新运行时组件或替代完整覆盖），优先使用已验证顺序；不引入复杂区间框架。若覆盖不完整，不能套用公式。费率相同不能证明额度正确；当日已用额度必须独立推进。日切换按已证 TradingDay 从零重放，不在同日重连清零；去重与查询/私有流衔接由 Execution 处理。

### 13.4 数量限制与待证行为

common/parse.rs:48–111 保存 limit/market 各自最小最大量，并只在两类型相同的正值时投影通用 Core 限制。intent.rs:185–216 同时检查 generic min/max 及 limit 元数据。§11.1 的开仓2/平仓1历史公告表明仅比较订单类型不足以证明通用最小量。应区分 Core 通用约束与 native 命令适用约束；不可用较高开仓下限挡住合法全平，亦不可在未证时一律下调。现阶段先保留现有合约事实，未来以实际 Provider/Core 风控及公告有效期证据设计覆盖规则；不维护全市场政策数据库，不硬编码历史临时参数。

### 13.5 收敛和下一步

规则方法应当是按已知 CtpExchange 与必要合约属性选择的纯计算；不预先锁定 struct/enum/impl CtpExchange 或 common/execution 模块归属。可先对已经有充分证据的规则形成聚焦纯函数测试设计；GFEX 不同档额度、非 SHFE 原生冻结与可靠同秒排序/覆盖仍为待证能力。需要最小判别样本而非重复泛化：混合今昨一次跨额度成交与原生 fee delta；多笔普通 Close 挂单/部分成交/撤单前后的 native position/order 截面；同秒开平交错的私有流和查询 sequence/coverage；适用开平数量限制的 native 返回和公告。优先现有数据和离线验证；未经授权不发实际报撤单、不联系柜台。生产支持范围不因本草案改变。下一轮明确最终类型前优先解决这些最小证据缺口，若暂不可获得，保留未支持边界与确定性规则。未修改 Rust 或执行测试。

## 14. 证据缺口收敛与设计准入（2026-12-13，第八轮）

### 14.1 已有证据覆盖

复查 [6.7.13 native evidence review](../testing/ctp-6713-native-evidence-review.md)（§Owner-local targeted excerpts）及 [commission verification](../testing/ctp-6713-commission-verification.md)。历史清点120次运行，69完整，22882事件；15份针对性摘录共1002 Trader events，101非空持仓全SHFE（69今/32昨），798委托状态观测全SHFE。原始数据仍留在用户本机；报告并非重新读取私有原始数据，历史 SDK 版本标签不等于当前独立 attestation。既有六市场手续费 fixture 的 DCE/CZCE/CFFEX 两档等费，GFEX 两档公式不同但实际成交价下每手等费，证明交付路径而非混合计费算法。已有 SHFE 冻结反例及 3d8db43 的受限修正不扩展到其他市场。

### 14.2 外部样本直接复核（O-ext）

固定参考项目 c1a95625df7251e1ffb08073dc5464fc2a1075cf，读取 testdata/ctp/ 下 20260921 的 1–10 与 20260923 的 7–20 号截面。以下为人工对照原始 JSON 的独立数量和费用计算（不是 Rust/Go 运行验收）；手续费使用 Position.Commission 累计差值，浮点表示按已知固定手费比较。

| 合约 / 文件后缀 | 初始及操作 | 实际结果及费用增量 |
|---|---|---|
| m2701 / 0921 1–5 | 多昨1，开2，Close1三次 | 实际消耗昨/今/今；今仓 2/2/1/0；开0.4、平0.1/0.1/0.2，累计0.8 |
| MA701 / 0921 6–10 | 同上 | 今仓 2/2/1/0；开4、平6/6/2，累计18 |
| m2703 / 0923 15–17 | 多昨1，开1，一条 Close2 | 一条原生 Trade.Volume=2；今昨各扣1；开0.2、平0.3，累计0.5 |
| MA703 / 0923 18–20 | 同上 | 一条原生 Trade.Volume=2；开2、平8，累计10 |
| m2705 / 0923 7–10 | 多昨1，卖开空1，卖平多1，买平空1 | 多头平0.2，空头开0.2/平0.1；空头开仓额度不用于卖平多头 |
| MA705 / 0923 11–14 | 同上 | 多头平2，空头开2/平6；多空独立 |

各组均与 §4 物理先昨、计费额度匹配候选一致。24个截面，组内最终成交明细合计20条，含6个无成交基线；非独立来源，未验证实际多柜台、GFEX/CFFEX 或原厂6.7.13 同秒顺序。参考项目原始记录保留 YdPosition，在仓归零时仍可为1。一次批量自动重放尝试触及工具调用上限，未运行成功；不把人工核对标成自动测试 PASS。

### 14.3 GFEX 及数量约束

重新检索 [申银万国六所规则](https://funds.sywgqh.com.cn/Pc/Customer_Service/Help_center/jsjg/124301.html)、[2026-07-08 华鑫期货公告](https://www.hxqh.com/htmls/notice/20260708/85d7a9dd927d4d289dd310f579dce5bd.html)、[广期所交易管理办法2022转载](https://finance.sina.cn/2022-06-07/detail-imizmscu5490129.d.html?wm=3049_0015)。支持普通/日内费率区分及实际持仓先开先平，仍没有直接证明 GFEX 混合手续费匹配顺序的现行官方原文。更明确的开平数量差异来源：[PS2705、LC2705 广期所公告〔2026〕27号转载](https://gffcc.com/tzgg/jyts/530286) 与 [2026-07-14 PS2707/LC2707 公告转载](https://futures.hnchasing.com/newspage/20260714134505001373)，均有最小开仓5手、平仓1手的历史实例；[2026-09-18 LC 调整](https://news.smm.cn/news/2AYB2I4UHBKOZYB4HYIJZY75GRIXXGYF5URARMY) 为开2平1。不将历史政策数值硬编码或视作当下全部合约规则。CTP 合约字段不含 offset 维度，仍需实际柜台返回与 Core 数量限制语义核对。已有 Provider fixture 的 MinLimitOrderVolume/MinMarketOrderVolume=2 是合成输入，不是不同开平限制的证据。

### 14.4 待证项与最小获取方式

| 项目 | 现有可得证据 | 最小判别证据 / 尚不可宣称 |
|---|---|---|
| GFEX 混合计费 | 官方公告转载、易达第三方规则 | 同一投保/方向昨1、开今1后 Close2 单条成交；实际差异费率和成交前后费用可区分两档；更好有连续平仓耗尽反例。不将同费率样本当作匹配算法实证 |
| 普通市场冻结 | 快期单桶投影、SHFE 原生 | 今昨混合时多笔活动 Close、部分成交/撤单的原生 position 与 order 相关截面；检验总冻结等于有效平仓 leaves，排除同向开仓占用；不必要求能恢复每单今昨分配 |
| 计费顺序与覆盖 | §11.2 查询反例、外部 SequenceNo 候选 | 同秒同键开平交错、原生 query/private 序号及覆盖/交接；仅对结果有歧义的排序需要额外证明 |
| 开平数量 | 公告历史例、原生四个订单类型字段 | 对有效期内开平限制不同的合约读取 native limits，结合当前公告与已发生合法委托/拒单；不因公告而绕过 Core 风控 |

现有 [ctp-capture README](../../tools/ctp-capture/README.md) 已提供 CTP_CAPTURE_NATIVE_DIAGNOSTICS=1 及只读 QUERY_ONLY 模式，允许在授权后获取原生诊断及已发生订单事实；不会自动制造判别性成交。既有脱敏 extractor 的 TRADE 字段列表没有 SequenceNo，private_sequence 却独立保留；必要时先针对已存在 owner-local 原始记录扩展脱敏统计，不重复清点旧样本，不把原始账户数据提交 Git。本轮未联系柜台；不默认授权运行交易实验。若无现成数据，记录最小验证目标，等待有合适授权的采集机会，而非设计新业务系统。

### 14.5 研究退出与后续设计

主体领域关系足以开始正式 ExchangeRules 设计，未证项转为能力级准入/验证边界，不无限重复搜证或将全六所生产实证作为一切实现的前置条件。区分：原生合法事实接收、标准报告可表示性、手续费估算可确定性、物理数量投影可确定性、新命令准入。它们不是同一个全局支持开关。等价费率时金额可独立确定；若需要区分档位且缺证则不得猜，原生成交事实仍须保留，不能丢弃或发零费。已证显式 Offset 路径及现有门禁保留；外部 DCE/CZCE 证据支持聚焦离线候选算法，不能等同本项目生产验证。冻结不足不否定独立数量报告。设计下一步以 §13 的输入输出为基准，复用现有 Offset/RateTerms/Instrument 元数据，定义最少纯函数、明确调用时序和差异能力，不引入全市场规则数据库或 BrokerPolicy。§12 的预收/结算调整排除项不变。

本轮资料、源代码、既有样本复查与文档归档；没有修改实现、未通过新增自动回归、没有交易实验或扩大生产准入。

正式设计草案入口：[CTP ExchangeRules 详细设计](../design/ctp-exchange-rules-design.md)；本研究文档继续保存证据与未证边界，设计细节不在此重复。

### 数量限制补证（2026-12-13）

广期所公告〔2026〕80号（2026-12-10，[中信期货转载及原文链接](https://www.citicsf.com/e-futures/content/000509/827430)、[东方财富转载](https://finance.eastmoney.com/a/202612103952330844.html)）PS2712 开5/平1，LC2712 开2/平1；[郑商所〔2026〕137号交易管理办法转载](https://www.guosenqh.com.cn/article/128559/index.html) 规定开/平分别存在最小和最大量。该证据否定“限价/市价一致即可推出 Core 通用上下限”，但没有建立 SDK 字段对应 Offset 的精确定义。现行映射与边界见 [设计 §16](../design/ctp-exchange-rules-design.md)。不将公告数值硬编码为全所或长期规则。
