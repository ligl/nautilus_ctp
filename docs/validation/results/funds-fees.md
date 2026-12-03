# FUNDS-FEE-001：资金投影、未知手续费与消费者

日期：2026-11-11。验证R09及GAP-FEE/BALANCE/MARGIN。Nautilus固定 `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`；不改Core、不直接写Cache、不用Python或SDK。

**结论：找到一个在明确人工资金口径下同时对齐权益与可用资金风控的公开投影候选。未知手续费能在正常成交事实中保留，但尚未验证从恢复报告到Position／Portfolio净盈亏的完整表达和后续补齐。完整支持CTP仍未证明。**

## 输入及方法

[fixture](../fixtures/funds-fees.json)明确为人工算例，非柜台数据。CTP头文件只证明Balance、Available、PositionProfit、CurrMargin、Frozen*等字段存在，不证明任意市场资金公式。资金测试额外假设Balance1000已包含浮盈50，Available800；这是本轮的独立口径，不能当作所有CTP账户的结论。

公开客户端向数据队列提供合约和Quote，向Portfolio提供AccountState；启动对账或正常执行队列提供成交。实际运行LiveNode.run，真实策略提交HIGH、LOW，经RiskEngine进入探测客户端，再回送执行事件。observed记录Account、Position、Portfolio快照、策略回调及transport命令，不以成功构造对象代替消费者验证。

人工合约多1@100、bid/ask150/152、乘数1产生浮盈50。报告型MarginAccount的calculate_account_state=false由公共账户事件路径实际观察确认。本轮cross-margin initial40/maintenance100只是候选字段传递，不证明它们分别等价CTP冻结/占用保证金。

风险边界采用人工初始保证金率1：HIGH为9@100，需900；LOW为8@100，需800。可用800的独立预期是拒绝HIGH、接受LOW；不验证当前交易所真实保证金率、跨品种优惠或异步回报期间的累计冻结。

## 资金结果

| 投影total/locked/free | 实际观察 | 裁定 |
|---|---|---|
| 1000/50/800 | checked构造拒绝，1000不等于50+800 | 原始字段不能直接一一塞入该等式 |
| 1000/200/800 | Account保留800可用，HIGH拒绝、LOW接受；Portfolio权益1050 | 本算例含浮盈口径被重复计算，消费者语义未通过 |
| 950/150/800 | Portfolio权益1000、浮盈50、可用800；HIGH拒绝、LOW接受；margins40/100保留 | 明确口径下的候选子项通过；Core total被定义为现金部分，原始Balance1000另存info，不能混称 |
| 1000/50/950 | 可用变成950，HIGH900实际到达客户端，Portfolio权益1050 | 改写Available导致风控边界错误 |
| 1000/0/1000，原值只放info | info保留Available800，Core仍按free1000接受HIGH，Portfolio权益1050 | 元数据存在不代表消费者采用它 |

所有有效投影中，报告型账户没有自行重复扣除cross-margin，输入margin仍为40/100。这里只证明本轮快照与订单场景的保留行为；对账时点、账户权益定义、日结、费用、抵押及真实保证金模型未验。候选950投影不能未经实际市场profile核实便用于CTP。

## 手续费结果

| 场景 | 实际观察 | 满足性判断 |
|---|---|---|
| 正常OrderFilled(None) | 策略和Core订单/持仓事件保留null及UNKNOWN元数据；Position佣金表为空；Portfolio已实现0 | 原始未知状态保留，数字层尚无费用完整性表达 |
| 正常及启动恢复，已知0或2.5 | 四例均保持数量1、成交T1、已知费用；Portfolio分别为0、-2.5 | 已知费用的这些Core子项通过 |
| 未知成交后，上报账户汇总手续费2.5 | Account总额/可用变成997.5/797.5，Portfolio权益997.5；原成交费用仍null，Position佣金表空，已实现仍0 | 权威余额可更新；账户汇总不会自动归属或回填逐笔费用 |
| 后来假定取得T1费用2.5，立即补FillReport | 原成交仍null，Portfolio已实现仍0，数量未重复增加 | 本轮即时补报没有完成费用修正；不代表所有其他修正/重放方案均不可行 |
| 同TradeID同数量/价格的OrderFilled，后来填2.5重送 | 日志明确Duplicate fill，原费用未改，数量未重复增加 | 去重生效，重送不能当作已验证的费用修正方案 |
| 启动恢复尝试FillReport.commission=null | 类型反序列化拒绝 | 该报告类型仍不能直接表达未知费用 |
| 不生成未知费用FillReport，允许合成 | 对账后策略启动，仓位1，Core只持有合成成交，没有算例原始T1 | 只恢复暴露，没有恢复原始成交事实，不能通过 |
| 同上，关闭generate_missing_orders | 启动对账错误，策略未启动 | 保守保护成立，不等于恢复支持 |

正常未知、明确为零的数字盈亏都是0，但原始事件和佣金表可区分；因此不能说Core已把原始null改成了零。另一方面，Portfolio快照没有单独的费用完整性字段，本轮is_stale=false只说明已有估值输入，不能被当成费用完整。当前数值0不能自动解释成权威净盈亏。

已知费用已计入Position净盈亏时，报告型Account仍保留最新柜台上报余额。后续账户汇总快照能改变余额与权益，不会自动改写历史成交手续费或Position盈亏；策略需要明确读取哪种口径，避免再次扣费或把不完整盈亏当完整。

## 源码及边界

锁定的[AccountBalance](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/types/balance.rs)约束total=locked+free；[Portfolio](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/portfolio/src/portfolio.rs)对报告型MarginAccount保留上报状态并将持仓浮盈加入权益；[RiskEngine](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/risk/src/engine/mod.rs)使用账户free进行初始保证金检查。上述结论另有真实策略运行证据。

[FillReport](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/reports/fill.rs)要求Money，[OrderFilled](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/events/order/filled.rs)允许None；[Position](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/position.rs)在数值盈亏计算中只减去已提供费用。即时补报的处理还受[LiveNode的近期成交去重](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/node/mod.rs)及[ExecutionEngine](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/engine/mod.rs)重复成交规则影响。

本轮没有穷尽超过去重窗口的对账、撤销后重建、PositionAdjusted或独立费用账本等公开组合；不能裁定Core整体无解。账户汇总手续费不能未经覆盖范围和时点证明便分摊到某笔成交。真实费用来源、费率版本、平今差异、跨日、负权益、多币种、真实保证金和跨进程恢复仍需验证。

后续[FEE-CORRECTION-002](fee-correction.md)已追加验证OrderWithFills及运行期MassStatus：已知费用报告确实到达Core，仍未更新已有成交费用。此处16例及指纹保留原实验版本。

## 复现及证据

[工具说明](../../../validation-probes/semantic-probe/FUNDS-FEES.md)给出命令及最小复现case-id。16例完成：14次真实节点运行、两个结构负例，无HARNESS_ERROR；退出0只代表实验完成。逐项输入/输出、断言、策略事件、后补费用消息和文件指纹见[机器记录](funds-fees.json)。完整本地输出在 `target/validation/funds-fees.json` 与同名log。

构建、检查和格式检查通过。一次实验观察层解析带币种金额的格式错误已修正并重新运行，失败日志不计为Core缺陷。新增直接nautilus-trading依赖用于实际策略，所有上游仍为同一revision；根Cargo.toml/Cargo.lock及上游源码未改动。G1-06、R09、完整CTP资金/费用满足性仍未验收通过。
