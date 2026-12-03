# 资金、手续费与真实消费者

本实验对应R09、S06/S07及G1-06扩展，使用固定Nautilus revision `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`。输入为[人工fixture](../../docs/validation/fixtures/funds-fees.json)，不是TTS/SimNow实收回报，也不是当前CTP通用资金公式。

```bash
CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 cargo build --locked --manifest-path validation-probes/semantic-probe/Cargo.toml --bin funds-fees
timeout 180s target/debug/funds-fees docs/validation/fixtures/funds-fees.json target/validation/funds-fees.json > target/validation/funds-fees.log 2>&1
```

末尾可追加case-id，例如 `live_unknown_then_fee_report`，仅复现该例。共16例：14个独立LiveNode.run实验，以及两个结构表达负例；退出0表示实验执行完成，不是所有投影或CTP支持通过。

真实策略从on_start提交命令，经RiskEngine送至探测客户端，再由公共执行队列送回Accepted/OrderFilled。对账分支由LiveNode启动调用客户端取得报告；订阅账户事件用于确认后续权威快照已经处理，不以sleep猜测完成。读取Account、Position、Portfolio及策略事件；不直接写Core Cache、改上游或连接实际账户。探测客户端只记录命令并生成明确标记的人工回报。

资金fixture显式假设Balance=1000已含浮盈50，Available=800；这是投影算例，不能推广到其他CTP口径。通过多1@100、bid/ask=150/152产生Core浮盈50；报告型账户的cross-margin候选值为initial40、maintenance100。初始保证金率1仅用于测试风控边界：HIGH需900，应按可用800拒绝；LOW需800，应接受。本轮不证明CTP实际保证金算法、套保优惠或多笔异步冻结预算。

比较五个投影：冻结50与可用800直接映射、权益直接作为total、扣除本算例浮盈后的现金部分作为total、用冻结50反推free、仅在info里保留原始字段。分别观察等式、Portfolio权益及实际策略风控结果，不能只看对象构造成功。

费用比较正常及启动恢复路径的未知、明确零和已知2.5。未知正常成交用OrderFilled(None)，从未给未知费用填Money(0)。另测试账户汇总手续费更新、同一TradeID的即时已知费用FillReport、同一成交的即时已知费用重送。后两例假定已获得新的逐笔权威费用，只是替代路径对照，不代表CTP Trade提供该字段。

后续[费用修正实验](FEE-CORRECTION.md)用同一二进制及独立fixture补充8例；此前16例输入及业务判据不变。

结果中的Portfolio数字与原始commission知识状态分别记录。已知费用应得到净盈亏0或-2.5；未知费用不能因Portfolio输出0就视为已知零。省略未知费用FillReport、开启/关闭合成、尝试commission=null分别记录，不能把暴露恢复或阻止启动计为完整手续费恢复。

已执行结果和限制见[FUNDS-FEE-001](../../docs/validation/results/funds-fees.md)。同crate新增直接nautilus-trading依赖以运行真实策略，版本仍统一；此前持仓实验的manifest/lock哈希属于当时基线，其main.rs不变。
