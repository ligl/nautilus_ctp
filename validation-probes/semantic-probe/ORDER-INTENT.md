# 开平意图传递与订单事件重建

ORDER-INTENT-004是G1-04的首个切片，对应R01/R02。执行前要求：策略构造带ctp.offset标签的限价单，通过真实RiskEngine与ExecutionEngine送到客户端；客户端读取实际SubmitOrder.order_init.tags，严格解析为OPEN、CLOSE_TODAY或CLOSE_YESTERDAY。普通CLOSE在本人工市场无法唯一解析，必须拒绝。

分别测试三种有效意图，以及标签缺失、冲突、重复、未知值、大小写错误、空值；额外普通业务标签应原样保留。拒绝由候选适配器校验执行，不能误称Nautilus内置CTP校验。分别记录进入客户端的命令数和模拟CTP发送计数，拒绝时后者为0，Core订单可观察拒绝原因。

人工初始化同策略Long1以允许真实reduce_only平仓命令经过风控；这里只验证指令，客户端接受后不成交。reduce_only不是区分平今/平昨的通道，两个意图须独立保留。一个订单对应一个发送请求，不在客户端拆单。

源进程退出后，另一个进程读取磁盘中的真实SubmitOrder及Core订单事件，用公开OrderAny::from_events重建订单；比较身份、标签、reduce_only及Accepted/Rejected状态，再运行相同标签解析。原始命令的position_id、params分别做serde往返校验，不能误称它们全都存入OrderInitialized。

这只证明订单事件重建，不证明节点数据库恢复、冻结恢复、重放后再次交易或未知提交安全。今昨账本、冻结/成交/撤余序列、拆单编排、HedgeFlag、交易所编码与SDK发送仍待后续G1-04及真实环境验证。输入为人工探针，非TTS/SimNow回报。

## 复现

```bash
CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 cargo build --locked --offline --manifest-path validation-probes/semantic-probe/Cargo.toml --bin order-intent
mkdir -p target/validation
probe_intent_root=$(mktemp -d "$PWD/target/validation/order-intent.XXXXXX")
timeout 180s target/debug/order-intent docs/validation/fixtures/order-intent.json "$probe_intent_root/run" "$probe_intent_root/result.json"
```

输入见[fixture](../../docs/validation/fixtures/order-intent.json)。13个独立子进程各运行一次真实LiveNode，随后第14个子进程只重建订单事件和命令，禁止复用已有目录。全部源节点退出后才开始事件重建。文件正常写入并sync_all，未测试写入中断、强杀或文件系统崩溃。

transport_commands字段沿用原探针，实际表示到达客户端的SubmitOrder。是否模拟发送须看intent_transport_request事件：四个有效案例各一条，九个非法案例零条。整个实验没有调用SDK下单。标签校验是候选适配器函数，不是Nautilus自动提供CTP业务校验。

params-only反例只说明本轮tags契约不会自动读取params，并不否定其他显式采用params的适配方案。实际命令往返能保留params和position_id，不表示Core订单事件本身就包含这两个命令字段；本实验没有把事件重建结果放回节点Cache或继续交易。

已执行结论和证据见[ORDER-INTENT-004](../../docs/validation/results/order-intent.md)。
