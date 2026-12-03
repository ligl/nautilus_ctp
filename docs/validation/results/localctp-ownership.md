# CTP-OWNERSHIP-042 同账户策略归属与手工单

使用 LocalCTP 6.7.2 和锁定的 Nautilus Core `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`。同一模拟账户和 SHFE 合约的原生回报来自真实 LocalCTP SDK。两个策略随后在 LiveNode 中通过公开订单 API 发出相同的开仓命令，执行探针按显式测试关联回送原始 SDK 委托和成交。手工单由第二个 Trader 登录会话直接发送，恢复查询由第三个会话发起。三个会话 ID 不同。[结构化结果与采集哈希](localctp-ownership.json)

| 最小对照 | 实际观察 |
|---|---|
| A 开多 1 手，B 开空 1 手 | 柜台多、空各 1 手，净仓 0。A、B 各收到一次自身成交。Nautilus 仓位和订单分别保留原 `StrategyId` |
| 独立会话的手工开仓单 | 手工单挂单时在 Core 显示 `EXTERNAL`。成交后保留外部多仓 1 手，账户多 2、空 1。A、B 各自的成交回调没有增加 |
| 冷启动直接使用柜台汇总仓位 | 相同持久缓存加柜台多 2、空 1 的无仓位 ID 报告，Core 返回 `Unresolved positions`。实验关闭合成补单 |
| 冷启动按已核对的归属恢复 | adapter 将持久化的策略及外部成交身份与新会话原委托、原成交和柜台多空汇总核对，再发布带稳定仓位 ID 的逐仓位报告。新进程保留三个原订单及成交。A、B 分别从自身策略的公开 Cache 视图读到原仓位。原单零重发 |
| 外部平今减少共享多仓 | 柜台实收确认手工成交、多仓由 2 降至 1。原有归属账本与新柜台总量冲突，且有 A 和外部两个多仓候选。探针保留实际成交号与账户多空，并拒绝为任一候选生成逐仓位恢复报告 |

验证支持保留已知订单归属与外部身份的公开接口路径。恢复依赖已持久化的订单、成交和可核对的仓位 ID。目标柜台上的相同场景及歧义解除后的继续交易仍待验证。策略自身减仓已有本地实收对照。手工开仓样本没有持仓冻结，本轮证据未覆盖手工平仓挂单的冻结分配。[策略主动减仓](localctp-owned-reduction.md)

## 复现

按 [LocalCTP 构建说明](../../../validation-probes/tts-probe/README.md#localctp-672-回放跨日) 构建，使用隔离目录。

```bash
umask 077
ws="$PWD"
vendor="$ws/target/test-environments/localctp/LocalCTP-273988397c4c1cbf6b0b9537175df4df1e96f0b8"
lib="$vendor/bin/linux/libthosttraderapi_se.so"
hash="$(sha256sum "$lib" | cut -d ' ' -f 1)"
capture="$(mktemp -d "$ws/target/validation/ownership.XXXXXX")"
(
  cd "$capture"
  TZ=Asia/Shanghai "$ws/target/localctp-probe/debug/nautilus-ctp-localctp-probe" \
    "$lib" "$hash" "$vendor/bin/linux/instrument.csv" --ownership
)
target/debug/nautilus-ctp-tts-node --localctp-ownership-replay \
  "$capture" target/validation/ownership-042.json
```
