# Δ01/Δ02：开平、今昨与持仓属性的差异裁定

日期：2026-11-12。基线为锁定Nautilus `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`及ctp2rs内6.7.13头文件。本轮以[官方adapter比较](ctp-official-adapter-differences.md)为起点，确认哪些CTP语义在直接沿用官方式多空投影时会丢失，不验证通用节点功能。

**阶段裁定：普通多空可参考官方实现；今昨与冻结分配必须另有CTP语义层；套保/投资单元有公开身份扩展候选；仅凭通用订单查询报告不能重建平今/平昨意图。当前未发现这些字段在表达层面必然要求修改Core，但尚未证明完整、可消费的CTP补齐方案。**

## 官方实现解决到哪里

- [Bybit resolve_position_idx](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/bybit/src/common/parse.rs#L1109)通过side/reduce_only选择受影响的多空持仓侧。这解决多空选择，没有提供“同一多仓内今天或昨天”的选择依据。
- [OKX venue_position_id](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/okx/src/common/parse.rs#L1206)为衍生品多空构造不同ID。CTP可借鉴身份映射，但直接以合约×方向作全部身份会合并套保/投资单元。
- [IB专属订单tags](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/interactive_brokers/src/execution/transform/tags.rs#L28)提供附加命令属性的先例。CTP不必因没有专用OffsetFlag字段就修改Core；但请求表达与查询恢复是不同边界。

## CTP字段到公开模型的边界

| CTP维度 | 现有公开表达／参照 | 剩余差异及裁定 |
|---|---|---|
| Direction + Open/Close | OrderSide + reduce_only；参照Bybit | 普通买卖/开平侧有映射思路，但不覆盖强平类等全部offset；不能反推平今或平昨 |
| CombOffsetFlag中的平今/平昨 | 命令tags或显式params；参照IB专属属性 | 需CTP解释器保留原始字符及目标市场语义。tags可持久保留初始化意图的既有子项不再重复验证 |
| CombHedgeFlag、InvestUnitID | 专属命令属性及账户执行路由 | 必须匹配目标持仓属性。不能因总仓足够便从另一套保类别或投资单元扣减 |
| PosiDirection及Position | PositionStatusReport.side/quantity/venue_position_id；参照OKX | 可保留按侧聚合暴露，不再把双向持仓当新未知 |
| HedgeFlag、InvestUnitID | 候选稳定ID中纳入属性；公开PositionId | 静态上能区分，但还需订单、成交、持仓报告使用一致身份，且检查策略选择/归属。仅编码字符串不算完整恢复通过 |
| PositionDate、TodayPosition、YdPosition、TradingDay | PositionStatusReport没有对应业务字段 | 今昨/日切需要CTP账本；不把YdPosition直接当当前昨仓，也不按日期生成新Core仓位身份来伪装库存迁移 |
| LongFrozen、ShortFrozen及活动订单offset/余量 | PositionStatusReport没有按今昨可平量字段 | 需目标查询profile解释和活动订单对齐；不能仅由Core总量或未经核对的冻结字段名称推算 |
| OrderField查询中的CombOffsetFlag/CombHedgeFlag/InvestUnitID | OrderStatusReport可表达通用状态和reduce_only，缺这些专用维度，也无tags字段 | 查询原始事实/意图须先保留在CTP层，再生成Core报告；只保留通用报告会丢失重建所需信息 |

CTP结构字段和常量均从本机6.7.13头文件核对。这里只说明表达和损失位置，不冻结当前各交易所合法指令组合或查询行公式。

## 最小差异反例：CTP-FIELD-DIFF-008

[先行规格](../validation-probes/semantic-probe/CTP-FIELD-DIFFERENCES.md)及[独立输入/预期](validation/fixtures/ctp-field-differences.json)给出六对可替代状态。本轮构造真实公开PositionStatusReport/OrderStatusReport并比较业务字段；未启动LiveNode、未执行官方adapter，也未发送SDK命令。

| 反例 | 直接使用通用投影的结果 | CTP侧必须区分的结果 |
|---|---|---|
| 同为Long5，今日3与今日1 | 按侧持仓报告相同 | 平今2在一个状态可用、另一个不可用 |
| 同一持仓查询行，冻结总量2；活动单分别平今2/平昨2 | 按侧报告相同，原始持仓行也相同 | 按显式活动单分配后，今日可用分别1/3；本人工profile下只留汇总行不够 |
| 总量/今昨相同，HedgeFlag为投机/套保 | side-only报告相同 | 指定投机的平仓不能直接使用另一属性仓位；候选细分ID可以区分两者 |
| 总量/今昨相同，InvestUnitID为U1/U2 | side-only报告相同 | 指定U1的命令不能任意映射到U2；候选细分ID可以区分两者 |
| 人工日切：总量不变，今日3变0 | 按侧报告相同，候选稳定ID保持 | 平今可用量3变0；改变的是CTP库存语义，不是新开平一笔仓位 |
| 查询订单仅平今/平昨不同 | 通用OrderStatusReport相同 | 原意图不同，不能从通用查询报告单独恢复 |

六项均符合独立预期，完整原始输入、真实模型投影、业务差异及源码指纹见[机器记录](validation/results/ctp-field-differences.json)。相等比较不使用随机report_id/接收时间区分业务。数量和均价为相同的人工前提，未将CTP成本字段直接等同Core均价。

冻结反例假定完整、已接受、未成交活动平仓单是权威输入；故意不解释LongFrozen/ShortFrozen到今昨的市场含义。真实前置若已按日期提供完整冻结明细，可以有不同的数据收集方案，本例不证明所有CTP查询都丢失该信息。今昨公式仅引用2015版指南S-HIST的汇总口径，不能用于证明当前SHFE/INE或其他市场实收回报已正确映射。

## 能否在不改Core的条件下补齐

目前可分为三层，不把缺专用字段直接判成不可实现：

1. Core仍处理按方向及必要静态属性划分的聚合持仓、订单生命周期和成交。候选身份为结构化编码的账户×交易所×合约×方向×HedgeFlag×InvestUnitID；TradingDay/PositionDate不纳入该持仓身份。身份规则最终仍须对实际数据与部署命名空间核验。
2. CTP语义层维护今昨、冻结、原始订单属性与目标市场开平规则，在真实发送前验证意图与库存。适配器补齐可以构成支持，前提是业务结果及对外消费一致，而不是仅在内部JSON里保留字段。
3. 需要策略读取这些维度时，公开[CustomDataTrait/CustomData](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/data/custom.rs#L281)及[DataActor的subscribe_data/on_data](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/actor/data_actor.rs#L446)提供候选扩展通道。当前只确认公开源码存在该路径，未在本轮实现或验证它。通用Core风险检查不会因此自动消费自定义字段；[指定position_id的reduce-only检查](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/risk/src/engine/mod.rs#L602)读取的是仓位side/quantity。

既有CLOSE-BUCKETS-005中，Core订单/持仓由真实缓存读取，但今昨账本观测使用测试共享的Rc状态；它尚不能证明普通外部策略经公开接口已取得CTP可平量。此处是需要补齐的消费者边界，不再靠增加相同节点场景掩盖。

后续实验在相同人工库存上验证了消费者边界。策略通过公开订阅收到今昨可平量，并据此提交明确的平今或平昨。超出对应可平量的两例未产生提交命令。真实查询行到适配器账本的解释仍待非空回报。[公开可平量验证](validation/results/close-availability.md)

候选重建已用人工查询输入验证。对同一库存，以持仓明细校验当前今昨，以活动委托余量校验同桶冻结，匹配后输出策略可平量。缺结束标志、查询切面不明或冻结错桶时不输出可平量。TTS 实测明细查询仅有成功空终止，仍须用非空回报核对字段解释。[候选重建验证](validation/results/close-reconstruction.md)

后续一手 TTS 模拟实验已取得非空回报。多头今仓的平今挂单和撤单分别使 `ShortFrozen` 增、减1手，开仓明细的特殊持仓标志为空。该明细可由已知普通开仓成交关联确认，实际昨仓口径仍待补证。[实收平今冻结](validation/results/tts-close-freeze.md)

## 下一步及未决项

先取得或明确目标市场的查询行/冻结profile，补齐套保/投资单元与活动订单关联的真实输入；随后只验证上述CTP维度能通过候选公开扩展被策略读取、与实际请求/回报一致。下一项不是通用CustomData功能测试，而是明确CTP维度的消费和执行一致性。完整的多属性恢复、真实今昨规则、组合腿及结算仍未验。

本轮证明的是直接投影的信息损失和候选划分边界：**不能直接照搬现有side-only方案；公开扩展仍有补齐可能，尚无完整支持或整体不支持结论。**
