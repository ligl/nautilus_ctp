# 同一成交的费用修正探针

FEE-CORRECTION-002继续验证R09/GAP-FEE：实际成交T1已经进入Core后，能否通过公开OrderWithFills或MassStatus补齐费用。固定上游版本与边界沿用[FUNDS-FEES](FUNDS-FEES.md)，不改Core、不写Cache、不接实际账户。

[人工fixture](../../docs/validation/fixtures/fee-correction.json)共8例：两种报告各覆盖未知→2.5、未知→2.5重复两次、已知0→2.5；另有两个独立节点的启动已知费用对照。新的逐笔权威费用是显式假设，不表示CTP Trade含有该字段。

执行前目标：原T1、订单身份、数量1、价格100不变，成交费用及Position佣金变成2.5，Portfolio已实现=-2.5；策略只收到一次真实成交，客户端只收到一次下单。不能靠捏造撤销成交、改变价格或数量触发修正。订阅Core原始成交报告发布，核实消息实际经过执行引擎；最后账户事件用作队列处理完成屏障。

```bash
CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 cargo build --locked --offline --manifest-path validation-probes/semantic-probe/Cargo.toml --bin funds-fees
timeout 180s target/debug/funds-fees docs/validation/fixtures/fee-correction.json target/validation/fee-correction.json > target/validation/fee-correction.log 2>&1
```

报告中的MassStatus通过正常ExecutionEvent队列进入ExecutionEngine运行期处理，不能与LiveNode启动时ExecutionManager的恢复路径混称。启动对照也不是跨进程持久恢复证据。退出0只表示实验完成，实际满足性由保存的消费者状态和断言判断。
