# FEE-CORRECTION-002：已有成交的费用修正

日期：2026-11-12，Asia/Shanghai。对应R09、GAP-FEE、G1-06；Nautilus固定`4fe0e3c3b60f05b31f8682f24609d5914ddd4267`。

**结论：本轮OrderWithFills及运行期MassStatus都收到已知费用，但没有更新已有成交的手续费与净盈亏。问题不限于上一轮单笔FillReport的近期过滤。已知费用从启动时输入的两个对照正确；尚不能证明CTP完整费用支持，也不能断言所有公开替代方案均不可行。**

## 规格与实际路径

先记录[人工输入及目标](../fixtures/fee-correction.json)和[实验说明](../../../validation-probes/semantic-probe/FEE-CORRECTION.md)，再扩展已有Rust探针。新逐笔费用2.5是人为假定取得的权威信息，不是CTP Trade提供的手续费字段。测试不连接TTS或SimNow，不修改Core，也不直接写Cache。

真实策略经RiskEngine提交一笔买1@100，客户端通过正常执行队列返回成交T1。首次手续费分别为未知None或明确0，然后以相同订单、TradeID、数量、价格、成交时间提供已知费用2.5。两种报告分别为：

- OrderWithFills：Filled订单及原T1的FillReport。
- MassStatus：同订单、成交及Long1持仓，通过ExecutionEvent队列进入运行期ExecutionEngine；快照收集时间设在原成交之后，成交时间仍保留。

这是运行期报告处理，不是直接调用Live ExecutionManager的启动/恢复算法。通过订阅Core的原始FillReport发布确认已到达内部消费者；后置AccountState事件提供处理完成屏障，没有用sleep推断完成。

修正目标要求订单成交费用、Position佣金、Portfolio已实现均更新，且T1身份、数量、价格保持，策略只有一次成交回调、客户端只有一次下单。重复两次补报覆盖数量幂等。未捏造撤销成交或修改成交价格来强制触发修正。

## 结果

| 路径 | 首次费用／补报次数 | Core发布已知费用报告次数 | 最终原成交费用／Position佣金 | Portfolio已实现 |
|---|---|---|---|---|
| OrderWithFills | 未知／1 | 1 | null／空 | 0 |
| OrderWithFills | 未知／2 | 2 | null／空 | 0 |
| OrderWithFills | 已知0／1 | 1 | 0／CNY 0 | 0 |
| 运行期MassStatus | 未知／1 | 1 | null／空 | 0 |
| 运行期MassStatus | 未知／2 | 2 | null／空 | 0 |
| 运行期MassStatus | 已知0／1 | 1 | 0／CNY 0 | 0 |
| 独立启动对照 | 已知0 | 1 | 0／CNY 0 | 0 |
| 独立启动对照 | 已知2.5 | 1 | 2.5／CNY 2.5 | -2.5 |

六个修正案例均没有达到-2.5的目标，但保持原订单/成交身份、价格100、持仓数量1、一次策略成交回调、一次客户端提交。全部原始报告均带2.5费用，证实“报告收到”不等于“历史费用修正生效”。已知零的修正同样不生效，不能仅归因于null表示。

后续账户快照均更新余额997.5、可用797.5及Portfolio权益997.5，仍未改变Position净盈亏。账户汇总和逐笔归属是不同事实，不能凭权益正确便判费用链路通过。两个启动对照来自独立空节点，订单为OPEN、策略归属EXTERNAL，不能将它们当作FEE-LIVE/Probe-001的持久恢复、所有权保留或原位修正证明。

## 源码解释与剩余范围

锁定版本的[LiveNode](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/node/mod.rs)近期过滤只直接匹配ExecutionReport::Fill。这两种报告通过该入口后，[ExecutionEngine](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/engine/mod.rs)仍调用逐笔对账；[reconcile_fill_report](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/reconciliation/orders.rs)在发现已有TradeID时直接返回None，没有先比较或更新费用。该源码解释与本轮原始报告及消费者结果一致。

这里验证的是原位重报路径。独立权威历史重建、完整费用来源和覆盖证明、带所有权的持久恢复、消费者费用完整性标识仍未验证。PositionAdjusted或FillVoided类型的存在不能单凭签名认定可用，更不能把手续费迟到伪装成真实成交撤销。后续方案必须继续保持业务事实、策略归属及净盈亏一致。

后续[FEE-HISTORY-003](fee-history.md)已验证完整历史、已知费用、独占认领下的跨进程空节点重建子项；它没有改变本轮原位修正未生效的裁定。

## 复现与检查

8次真实LiveNode运行，无运行错误或HARNESS_ERROR。六个修正目标未满足，两个已知费用对照通过；执行完成不代表兼容性通过。完整输入、Core原始报告发布、策略事件、账户/订单/持仓/Portfolio及文件指纹见[机器记录](fee-correction.json)。本地日志为`target/validation/fee-correction.log`。

离线构建、格式检查通过。重跑FUNDS-FEE-001原16例，所有原业务断言及裁定保持；根manifest/lock、原持仓实验main.rs及上游源码未改。原结果文档的源码指纹保留为历史版本，本轮另存新指纹。完整R09、G1-06和CTP支持结论仍未验收。
