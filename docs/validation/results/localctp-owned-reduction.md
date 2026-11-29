# CTP-OWNED-REDUCTION-044 同账户按策略归属减仓

在锁定 Nautilus Core 和 LocalCTP 6.7.2 上，复用同一账户、同一 SHFE 合约的三方持仓场景。A 多 1 手，B 空 1 手，外部手工单多 1 手。LocalCTP 实际发送一笔先挂后成交的显式平今并保存委托、成交和持仓明细。另一个真实 LiveNode 从冷启动恢复后的仓位出发，由 A 经过公开订单接口发出一笔 `SELL`、`reduce_only=true`、`ctp.offset=CLOSE_TODAY` 的命令，并显式指定原 `OWN-A-LONG`。回放执行客户端逐项匹配命令与原始委托，再交付实际成交。[策略、柜台及恢复记录](localctp-owned-reduction.json)

| 检查点 | SDK 与 Core 的结果 |
|---|---|
| 发单前 | Core 分别保留 A 多 1、B 空 1、外部多 1。柜台汇总多 2、空 1 |
| 平今挂单 | SDK 标记为 `3`，柜台多仓冻结 1 手。Core 原委托为 `ACCEPTED`、归属 A |
| 平今成交 | SDK 成交为 `OffsetFlag=3`，多仓冻结归零，柜台多 1、空 1。A 只收到一次平今成交回调，A 的开仓成交与平仓成交同属原仓位 |
| 其他归属 | B 和外部各自仓位仍为 1 手，原仓位 ID 和成交记录一致。柜台持仓明细在本例也确认 A 对应的开仓明细从 1 手降为 0 |

结果证明 adapter 可以把已确认归属的策略平今意图经过 Nautilus 公共接口传递并对回原仓位。柜台委托携带的是账户、方向、开平和数量，策略的 `PositionId` 由 Nautilus 与 adapter 保留。本例 A 的开仓明细先于外部多仓。反转顺序后有独立的 LocalCTP 成本反例，目标柜台规则仍待验收。[开仓顺序对照](localctp-reduction-order.md) [外部平仓歧义对照](localctp-ownership.md)

## 复现

按 [同账户 LocalCTP 归属试验](localctp-ownership.md#复现) 使用新的隔离目录。原生探针参数改为 `--ownership-reduce`，节点继续使用 `--localctp-ownership-replay`。节点报告应包含 `strategy_reduction`，保存发出的策略命令、恢复的三个仓位、成交回调和最终原生数量。
