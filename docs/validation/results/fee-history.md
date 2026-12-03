# FEE-HISTORY-003：跨进程重建、费用与策略归属

日期：2026-11-12，Asia/Shanghai。Nautilus固定`4fe0e3c3b60f05b31f8682f24609d5914ddd4267`；R09/GAP-FEE及G1恢复子项。

**结论：完整历史从空仓开始、逐笔费用已知、单策略独占合约时，适配器保存事实后通过公开启动对账重建空Core节点的候选成立。原订单/成交/仓位身份、成交时间、数量、价格及策略归属保留，净盈亏正确。未配置认领时，经济状态正确但归属EXTERNAL。这个条件结果没有解决未知费用或有限历史，也不是运行期原位修正。**

## 先行规格与输入

执行前记录[规格及复现说明](../../../validation-probes/semantic-probe/FEE-HISTORY.md)、[人工fixture](../fixtures/fee-history.json)。输入仅含一账户、一合约、一笔买入开仓1@100；历史完整且期初为空、合约由Probe-001独占均为明确算例前提。未接实际CTP账号、SDK或结算单；TTS主测、SimNow最终原厂验证的安排不变。

第一子进程运行真实策略，经RiskEngine下单，收到费用None的T1并退出。随后保存实际收到的成交及命令为ledger.json，另存费用2.5为fee-authority.json，绑定账户、合约、柜台订单、TradeID、成交时间；原始null不改。新的逐笔费用来自人工独立假设，不是从Core结果或账户汇总反推，也不证明CTP Trade有此字段。

恢复进程读取磁盘输入，将原事实投影为公开OrderStatusReport、FillReport、PositionStatusReport组成的ExecutionMassStatus，经真实LiveNode启动对账进入Core。关闭generate_missing_orders，客户端要求权威成交；不直接写Cache，不修改上游。合约bid/ask100/100，浮盈为0；新的人工权威账户余额997.5、可用797.5，已含费用。

## 实际结果

共8个独立子进程，其中4次真实节点运行、4次在候选适配器门禁处退出。

| 阶段 | 实际结果 | 裁定 |
|---|---|---|
| 原始进程：费用未知 | 策略收到T1，原commission=null、Portfolio已实现0 | 保存未知事实，0仍不能解释成完整净盈亏 |
| 新进程：已知2.5，不配置认领 | 原订单FEE-LIVE、成交T1、仓位A-I-L、数量1、价格100、成交时间均保持；费用2.5、Portfolio已实现-2.5；订单/成交/持仓归属EXTERNAL，原策略按自身ID查不到持仓 | 仅经济状态恢复，策略归属不满足 |
| 新进程：已知2.5，独占合约认领 | 上述身份及经济结果保持；订单、成交、持仓均属Probe-001；策略on_start按自身ID查询得到数量1、佣金2.5、已实现-2.5 | 明确前提下的恢复子项通过 |
| 再一个新进程：同一账本再次认领重建 | 同样通过全部身份、数量、费用、策略消费者及净盈亏断言 | 同一持久输入可在第二个空节点重建，不依赖旧进程内存 |
| 费用仍未知 | PENDING_PER_FILL_FEE，未创建节点 | 门禁保护成立，费用恢复仍未解决 |
| 费用绑定其他TradeID | FEE_BINDING_MISMATCH，未创建节点 | 不将其他成交费用误配给T1 |
| 历史覆盖不完整 | INCOMPLETE_HISTORY，未创建节点 | 不把数量恢复误称完整历史恢复 |
| 合约所有权歧义 | AMBIGUOUS_OWNERSHIP，未创建节点 | 拒绝把独占合约认领推广到共享合约 |

三个恢复节点均未向客户端提交订单。两个认领节点的Portfolio权益为997.5、持仓净盈亏-2.5；报告型账户没有再次按持仓佣金扣减余额。恢复前后ledger及费用权威文件字节保持，原始null仍在账本。Core生成新的对账事件ID及接收时间，原事件保留在适配器账本，不声称事件流逐字节相同或原始成交回调重新通知策略。

## 公开接口依据与边界

[LiveNode::add_strategy](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/node/mod.rs)读取策略external_order_instrument_ids，将认领注册到公开执行链路；[Strategy](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/trading/src/strategy/mod.rs)提供该方法。本轮通过实际订单、持仓及策略自身CacheApi查询验证了消费者结果，而不只检查配置存在。

认领粒度为合约，本轮只有一个所有者；不能据此证明同合约多策略逐单恢复可行。历史完整性、期初状态、持仓覆盖及费用权威均来自外部契约，Core不会凭缺失数据恢复未知真值。若费用暂不可得，本轮选择阻止恢复，尚未证明既保持可交易又完整表达未知净盈亏的方案。

这是正常退出后保存适配器账本、随后重建空Core节点的候选；未使用或验证Nautilus原生数据库/事件存储恢复，未覆盖进程中途崩溃、发送与落盘竞态、原节点继续运行、旧缓存费用更正、同缓存重复对账、跨日、平仓、今昨/冻结或多策略。与[FEE-CORRECTION-002](fee-correction.md)合看，已有成交原位补费仍未解决；完整R09、G1-03/06和CTP支持仍未验收。

## 验证与证据

离线构建所有探针、格式检查通过。原16项资金/费用及8项原位补费案例回归，业务断言与裁定不变。根manifest/lock、探针manifest/lock、原持仓main.rs及上游源码未改。完整8阶段输入、输出、断言、进程ID和文件指纹见[机器记录](fee-history.json)；本地工作目录为`target/validation/fee-history-run-003`。

首轮探针只填写StrategyConfig，未实现自定义策略的external_order_instrument_ids返回方法，因此节点未取得认领。修正工具接线后重跑；首轮`fee-history-run-001`的结果不计为Core语义缺陷，也未降低策略归属验收要求。
