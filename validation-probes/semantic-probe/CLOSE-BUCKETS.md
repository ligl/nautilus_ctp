# 今昨冻结与部分成交撤余探针

CLOSE-BUCKETS-005对应G1-04、R01/R02/R03。先行验收：人工市场严格区分今日/昨日库存，Long今日3、昨日2，初始冻结0；Core通过完整历史公开对账恢复聚合Long5。不得从Core聚合仓位推导今昨库存，初始bucket来自单独人工权威输入。

平今2接受时今日冻结2、可用1；成交1@105后今日总量2、冻结1、可用1；策略公开撤余1后今日冻结0、可用2，昨日总量及可用始终2。Core聚合数量应5→5→4→4，订单Accepted→PartiallyFilled→Canceled、成交量1、剩余1，原position/strategy身份不变。已知费用0，开仓成本100，最终持仓已实现5。每阶段保存策略实际可见Core订单和持仓，不能只检查适配器自算账本。

平昨2作为对称对照，只改变昨日bucket。平今4、平昨3虽然不超过聚合Long5，却超过对应bucket可用量：候选适配器必须拒绝，模拟发送0、冻结不变，不得自动借用另一bucket。另注入同一成交两次，适配器及Core都只能计一次，策略只收到一次成交。

接受与成交回报使用正常公共执行队列，撤单必须由策略经公开cancel_order进入执行客户端，不能直接调用客户端替代。模拟发送前预占持仓冻结；本轮记录接受后的冻结，不声称未确认在途阶段没有冻结。行情及资金口径不属于本实验的验收范围。

本轮不验证接受后崩溃/持久恢复、撤单拒绝/失败、成交晚于撤单、同合约多订单并发、跨日、空头对称场景及真实市场冻结查询规则。成功仅说明候选适配器bucket账本可以与这些真实Core事件收敛，不证明Core内置今昨模型，也不是SDK/柜台证据。

## 复现

```bash
CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 cargo build --locked --offline --manifest-path validation-probes/semantic-probe/Cargo.toml --bin close-buckets
mkdir -p target/validation
probe_bucket_root=$(mktemp -d "$PWD/target/validation/close-buckets.XXXXXX")
timeout 180s target/debug/close-buckets docs/validation/fixtures/close-buckets.json "$probe_bucket_root/run" "$probe_bucket_root/result.json"
```

[fixture](../../docs/validation/fixtures/close-buckets.json)在运行前写明全部阶段的预期库存、冻结、可用、Core数量及订单状态。每例在独立子进程运行LiveNode。初始聚合仓位由昨日开2、今日开3两笔已知零费用的人工历史经公开启动对账导入；适配器账本在独立模块close_buckets.rs，未直接写Core Cache。

客户端记录模拟撤单请求时仍持有剩余冻结，再由立即到达的人工撤单确认释放。bucket_transport_cancel包含book_before_ack，bucket_input_cancel_ack记录回报；这不证明延迟/拒绝/交错场景。本轮三例正常序列、两例超对应bucket拒绝；重复成交例在适配器重复接收并向Core重复投递不同event_id、同TradeID及经济内容的事件。

结果与限制见[CLOSE-BUCKETS-005](../../docs/validation/results/close-buckets.md)。G1-04整体验收仍未完成。

## 策略公开读取可平量

`--public` 使用相同的人工库存和执行输入。适配器在初始、接受、成交和撤余阶段向 DataEngine 发布 `CtpCloseAvailability`。策略通过 `subscribe_data/on_data` 读取目标账户、合约、仓位及分桶可平量，且在初始快照到达后才决定是否提交。正例对照独立的公开库存轨迹和 Core 订单、持仓轨迹；两类超量例在策略侧停止。默认模式保留模拟执行客户端的超量拒绝对照。

```bash
probe_bucket_root=$(mktemp -d "$PWD/target/validation/close-public.XXXXXX")
timeout 180s target/debug/close-buckets --public docs/validation/fixtures/close-buckets.json "$probe_bucket_root/run" "$probe_bucket_root/result.json"
```

结果记录在[CTP-CLOSE-AVAILABILITY-013](../../docs/validation/results/close-availability.md)。
