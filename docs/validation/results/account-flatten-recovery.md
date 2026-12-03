# CTP-ACCOUNT-FLATTEN-035 全账户清仓中断恢复

在锁定的 Nautilus Core 和 LocalCTP 6.7.2 上，验证已持久化清仓子单、柜台已处理、adapter 尚未收到结果时，强制终止 adapter 后可以继续同一账户全量清仓。两个场景各有两个 SHFE 合约、五个今昨及方向仓位桶、共 7 手，开局两笔活动委托均已确认撤销。[机器记录及采集哈希](account-flatten-recovery.json)

| 中断时原单在柜台的状态 | 新进程对原单的处理 | 新发子单 | 最终状态 |
|---|---|---:|---|
| 昨空平仓单已成交 2 手 | 新 Trader 会话查回原委托和成交号，在 Core 重建同一订单及累计成交 2 手 | 4 笔，共 5 手 | 柜台持仓、冻结、活动委托及 Core 仓位均归零 |
| 昨空平仓单挂 2 手，成交 0 手 | 新 Trader 会话查回原单及 2 手冻结，以原单身份撤单，查询确认撤销和解冻，再据实拆单 | 5 笔，共 7 手 | 柜台持仓、冻结、活动委托及 Core 仓位均归零 |

两组实测的 adapter PID 均更换，旧进程退出码为 SIGKILL，Trader SessionID 从 0 变为 1，LocalCTP 柜台进程及其账户数据在试验中持续运行。原生 SDK 采集中原 `OrderRef=100` 各只出现一次发送。旧进程尚存时，同一作业的新进程获取锁失败。作业完成后再次请求恢复，在连接柜台之前被拒绝。

恢复先用持久化的交易日、原 FrontID、SessionID 和 OrderRef 定位唯一原委托，再核对合约、方向、平今昨标志、投保属性、投资单元、数量及价格。以成交号核对成交累计和变动后的账户库存。原单仍活动时，先核对冻结与剩余数量，再撤原单并查询终态。Core 确认原委托终态和已成交数量后，adapter 才能从最新库存继续。查询或身份无法核实时进入 `RECONCILIATION_REQUIRED`。

本轮实测限定同一交易日以及首笔子单中断。LocalCTP 当前撮合路径在报单时按整笔数量成交，在行情推动时按全部剩余数量成交，因此部分成交用字段样本覆盖。原单 2 手已成交 1 手且余量冻结 1 手时允许对账。缺成交、缺冻结或原会话不符时拒绝。撤销后仍保留已成交的 1 手，只有无冻结的剩余 1 手可用于续作。五笔子单的中断矩阵已另行验证。[任一子单中断验收](account-flatten-all-children.md)

## 复现

先按 [LocalCTP 6.7.2 构建方式](../../../validation-probes/tts-probe/README.md#localctp-672-回放跨日) 构建探针，并构建 Nautilus 节点。从仓库根目录运行以下脚本。将 `mode` 改为 `working` 可验证中断时原单仍挂着。

```bash
set -eu
umask 077
export TZ=Asia/Shanghai
mode=filled
workspace="$PWD"
vendor="$workspace/target/test-environments/localctp/LocalCTP-273988397c4c1cbf6b0b9537175df4df1e96f0b8"
library="$vendor/bin/linux/libthosttraderapi_se.so"
hash="$(sha256sum "$library" | cut -d ' ' -f 1)"
probe="$workspace/target/localctp-probe/debug/nautilus-ctp-localctp-probe"
node="$workspace/target/debug/nautilus-ctp-tts-node"
scratch="$(mktemp -d "$workspace/target/validation/account-resume.XXXXXX")"
socket_dir="$(mktemp -d /tmp/ctp-flat.XXXXXX)"
socket="$socket_dir/broker.sock"
mkdir "$scratch/broker"
flag=--account-server
marker=test_close_reply_withheld
if [ "$mode" = working ]; then
  flag=--account-working-server
  marker=test_close_working_reply_withheld
fi
(
  cd "$scratch/broker"
  exec "$probe" "$library" "$hash" "$vendor/bin/linux/instrument.csv" "$flag" "$socket"
) >"$scratch/broker.log" 2>&1 &
broker_pid=$!
trap 'kill "$broker_pid" 2>/dev/null || true' EXIT
for attempt in $(seq 1 100); do
  [ -S "$socket" ] && break
  sleep 0.1
done
[ -S "$socket" ]
args=(--localctp-flatten-socket "$socket" "$scratch/broker" "$scratch/job" flatten-resume-035)
"$node" "${args[@]}" start >"$scratch/original.log" 2>&1 &
old_pid=$!
trap 'kill "$old_pid" "$broker_pid" 2>/dev/null || true' EXIT
for attempt in $(seq 1 100); do
  rg -q "$marker" "$scratch/broker/events.jsonl" && break
  sleep 0.1
done
rg -q "$marker" "$scratch/broker/events.jsonl"
cp "$scratch/job/job.json" "$scratch/checkpoint.json"
kill -KILL "$old_pid"
wait "$old_pid" || [ "$?" -eq 137 ]
timeout 30s "$node" "${args[@]}" resume
wait "$broker_pid"
trap - EXIT
unlink "$socket"
rmdir "$socket_dir"
```
