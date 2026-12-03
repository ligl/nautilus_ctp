# ORDER-INTENT-004：开平意图通道与订单事件重建

日期：2026-11-12，Asia/Shanghai。Nautilus固定`4fe0e3c3b60f05b31f8682f24609d5914ddd4267`。对应R01/R02及G1-04首个切片。

**结论：候选ctp.offset标签能经过真实策略→RiskEngine→ExecutionEngine→客户端，并在公开订单事件重建后保留。平今和平昨虽同为reduce_only=true，仍可由标签区分。非法意图可由适配器明确拒绝并反馈Core/策略。该子项通过不等于今昨账本、冻结、成交、完整恢复或SDK报单支持。**

## 输入与路径

执行前记录[规格](../../../validation-probes/semantic-probe/ORDER-INTENT.md)及[人工fixture](../fixtures/order-intent.json)。模拟市场不为普通CLOSE选择今昨。每例独立进程及LiveNode，通过启动权威报告导入同策略Long1@100，已知手续费0；平仓指令Sell1、reduce_only=true、position_id=A-I-L，因此不是绕开风控直接调用客户端。Core仅知道聚合Long1，本轮不将其伪称当日/昨日库存。

策略用公开order factory构造限价单，并经submit_order发送。客户端读取真实SubmitOrder.order_init.tags校验，不从输入fixture直接制造命令结果。验证器要求恰好一个ctp.offset值，接受OPEN/CLOSE_TODAY/CLOSE_YESTERDAY；重复、缺失等拒绝。标签之外的业务tag原样保留。这是候选适配器策略，不是Core内置CTP校验。

客户端有效分支记录一条模拟发送请求，再向Core提供Submitted/Accepted；非法分支仅提供Submitted/Rejected，Core保留原因并向策略回调。没有实际SDK请求，也没有新增成交；导入的历史开仓成交与本轮待测订单分别记录。

## 实际结果

| 输入 | 客户端命令数 | 模拟发送数 | Core及策略结果 |
|---|---|---|---|
| OPEN | 1 | 1 | Accepted；标签/方向/flags原样到达 |
| CLOSE_TODAY | 1 | 1 | Accepted；Sell、reduce_only=true、位置关联保持 |
| CLOSE_YESTERDAY | 1 | 1 | Accepted；与平今flags相同，但offset标签仍可区分 |
| OPEN并带两个普通业务tag，其中一个含中文 | 1 | 1 | Accepted；额外标签保持 |
| 缺失、冲突、重复相同值、畸形key，共4例 | 各1 | 各0 | Rejected，要求恰好一个标签 |
| 未知值、值大小写错误、空值，共3例 | 各1 | 各0 | Rejected，值无效 |
| 普通CLOSE | 1 | 0 | Rejected，本人工profile无法唯一解析 |
| offset只放SubmitOrder.params | 1 | 0 | params到达客户端，订单tags仍为空；按本轮tags契约拒绝 |

共13次真实LiveNode，所有命令保真、预期发送计数、Core状态及策略回调断言通过。九个非法案例仍进入了客户端，所以不能把transport_commands数组长度当作已发送SDK报单数；模拟发送以intent_transport_request事件计数。拒绝成功只证明保护和反馈通道，不证明相应非法指令具有交易支持。

## 跨进程重建

全部源进程结束后，第14个独立进程读取磁盘中的实际Core订单事件和SubmitOrder，使用公开[OrderAny::from_events](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/orders/any.rs)重建13个订单。初始化事件、标签、reduce_only、订单身份及Accepted/Rejected状态均保持，再次解析标签的结果一致。初始化事件按完整JSON比较，不只比较某一个标签。

真实[SubmitOrder](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/messages/execution/submit.rs)序列化往返也保持完整命令，包括position_id和params。但这两个命令字段不能因命令序列化成功便视作已由订单事件完整持久化；Core订单事件重建并未证明节点中的仓位关联、冻结或数据库恢复。params-only对照也不意味着所有采用params的方案不可行，只说明不会自动变成本轮约定的tags。

## 判定边界与下一项

本轮仅完成G1-04的意图传递、适配器保护和订单事件重建切片。平今/平昨的真实可平量、今昨冻结、部分成交后撤余、拆单编排、HedgeFlag/InvestUnitID、交易所编码和SDK发送仍未验证。reduce_only本身既没有表达今昨区别，也不能代替CTP库存账本；普通CLOSE在真实市场可能有具体规则，本轮人工拒绝不能当作通用CTP规则。

下一项按既有G1-04算例验证Long今日3/昨日2：平今2接受、成交1、撤余1时，今日冻结依次2→1→0，昨仓始终2，并与真实Core订单、持仓及策略消费者比对；接受后持久恢复另单独记录。完整G1-04和CTP支持仍未验收。

后续[CLOSE-BUCKETS-005](close-buckets.md)已完成上述单订单正常冻结/部分成交撤余切片，接受后持久恢复仍未验。本页保留原实验的范围与指纹。

## 检查与证据

离线构建全部Rust探针、格式检查通过。原16项资金/费用、8项费用修正及8阶段历史重建回归保持原业务断言与裁定。根及探针manifest/lock、原持仓main.rs和上游源码未修改。本轮只扩展本地探针，不访问真实账号。

完整输入、实际命令、Core事件、策略回调、重建结果和文件指纹见[机器记录](order-intent.json)，本地日志与分阶段文件为`target/validation/order-intent-run-001`。退出0表示这些切片断言通过，不表示所有CTP业务能力通过。
