# RECOVERY-SUBMIT-GATE-007：恢复期间独立策略新单门禁

状态：判据先于实现记录，现已执行；限定结果见[验证报告](../../docs/validation/results/submit-gate.md)。沿用ACCEPTED-RECOVERY-006正常退出的Accepted快照；人工完整历史、已知零费用及单活动平仓订单。Gate-002为独立策略，只提交买开1@100，不认领原持仓，也不成交该新订单。原持仓由Probe-001恢复。

独立策略启动后先经公开策略→风控→执行客户端提交GATE-PRE。恢复策略等待其实际终态后再核对恢复，避免仅凭启动顺序或时间延迟假定门禁生效。候选适配器在任何新SubmitOrder发送前检查账户会话就绪，未就绪时回送明确Rejected、发送0、冻结不变。门禁不依赖策略ID或订单ID。

正常恢复核对完成后，独立策略再次提交GATE-POST：客户端应收到并模拟发送一次、订单Accepted、Gate-002收到回调。之后才继续原订单成交1、撤余1，原单提交0、持仓5→4、冻结2→1→0，Portfolio已实现5。新买开订单保留活动状态、成交0，不把它计入原平仓冻结或持仓。

异常对照为原订单标签丢失、位置索引丢失、客户端索引丢失及查询找不到原活动单。每项均先实际提交一次并被拒；恢复检查失败后再提交一次，仍Rejected、模拟发送0、原冻结2不释放、原单无成交或撤单。只有策略没有启动的查询失败不能作为独立策略实际下单保护的替代。

另外执行关闭门禁的观察对照：同一独立策略在READY前的买开单应实际到达客户端且Accepted，记录UNGUARDED_SUBMISSION_EXPOSED。对照不是生产行为或支持通过；用于证明单靠恢复策略自身不下单无法保护另一策略。全部新单必须走真实命令链路，禁止直接调用客户端伪造独立策略。

本轮仅验证单执行客户端、单账户会话的SubmitOrder边界；不宣称Core自动提供门禁、全局多客户端隔离、SubmitOrderList/改单/算法/模拟订单路径、未知提交、崩溃原子性、真实SDK或CTP开仓冻结规则通过。

## 复现

```bash
CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 cargo build --locked --offline --manifest-path validation-probes/semantic-probe/Cargo.toml --bins
mkdir -p target/validation
probe_gate_root=$(mktemp -d "$PWD/target/validation/submit-gate.XXXXXX")
timeout 300s target/debug/submit-gate docs/validation/fixtures/submit-gate.json "$probe_gate_root/run" "$probe_gate_root/result.json"
```

[fixture](../../docs/validation/fixtures/submit-gate.json)独立列出六项case的模式、尝试/拒绝/接受/发送次数和READY预期。源进程与六个恢复进程PID各异，均真实运行LiveNode；Gate-002不设置原合约的外部订单认领，Probe-001保留原持仓归属。父进程保存源缓存/冻结并为每例复制输入，最后检查源字节未变。

1ms定时器仅轮询实际回调设置的阶段标记，不以等待1ms推断拒单或READY；未收到预期回调不会自动放行。Probe-001等待GATE-PRE的拒绝回调后核对恢复；Gate-002等待恢复检查完成后发GATE-POST；原平仓后续人工成交等待GATE-POST接受回调。没有在策略外直接调用客户端提交。

初轮在源节点正常停止期间触发原10秒探针预算，保留于target/validation/submit-gate-run-001/source.log。文件后端对每次Core写入执行sync_all，本环境独立五次写入/fsync耗时约3.24秒；文件持久化探针预算调整为60秒，其他探针仍为10秒。不以放宽诊断预算证明恢复延迟达标，也不改变任何业务判据。最终结果为target/validation/submit-gate-002.json。
