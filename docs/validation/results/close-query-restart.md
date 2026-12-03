# CTP-CLOSE-QUERY-RESTART-015 活动平仓单与查询对账恢复

2026-11-26。Nautilus 固定 `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`。本轮把014的候选查询重建接到006的跨进程持久化路径，并用013的公开数据通道交付恢复后的分桶可平量。使用人工回报和单账户、单策略、单活动平今单。[查询重建](close-reconstruction.md) · [公开策略消费](close-availability.md) · [持久化恢复](accepted-recovery.md)

源进程发出一笔人工平今2手，收到 Accepted 后按正常停机保存 Core 订单事件、原命令、账户与仓位关联及冻结。恢复进程对人工查询独立调用014的重建逻辑，将 `OrderSysID`、开平标志、剩余数量、重建后的冻结与源记录核对。实验中 `rb2701.SHFE` 形状的查询范围对应既有 `I.FUNDCTP` 受控节点案例，人工系统号按该案例的模拟交易所 ID 填写。这个实验没有验证柜台账号、合约或订单标识的实际对应关系。

| 阶段 | 策略公开读到的今仓／今冻结／可平今 | 恢复前后的同一 Core 订单及聚合持仓 |
|---|---|---|
| 查询核对后，恢复平今2 | 3／2／1 | Accepted，成交0，持仓5 |
| 恢复后收到成交1 | 2／1／1 | PartiallyFilled，成交1，持仓4 |
| 策略撤余后收到确认 | 2／0／2 | Canceled，成交1，持仓4 |

昨仓和可平昨在三个阶段均为2。恢复进程保持原策略归属、原仓位 ID 和平今标签，旧订单提交次数为0，收到一次成交并发出一次撤单。四个对照分别注入系统号不符、平昨与原平今冲突、委托查询缺终止标志、查询切面不明。四者均在组装恢复节点前返回恢复待核对，策略未收到可平量。错开平对照的总仓和冻结总量仍与源一致。

六个独立进程符合预期，源文件字节一致。默认恢复模式13项和公开今昨消费5项回归均通过。结果限于已接受、未成交的订单及正常退出。柜台非空样本、已部分成交快照、查询时间边界、真实系统号关联及强杀恢复还待验证。

## 复现

```bash
CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 cargo build --locked --offline --manifest-path validation-probes/semantic-probe/Cargo.toml --bin accepted-recovery
mkdir -p target/validation
probe_restart_root=$(mktemp -d "$PWD/target/validation/ctp-close-query-restart.XXXXXX")
timeout 100s target/debug/accepted-recovery --ctp-query \
  docs/validation/fixtures/close-reconstruction.json docs/validation/fixtures/accepted-recovery.json \
  "$probe_restart_root/run" "$probe_restart_root/result.json"
```

[机器记录](close-query-restart.json)
