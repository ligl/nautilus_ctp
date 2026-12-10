# CTP-INSTRUMENT-ORDER-057 合约、精度和报单前校验

2026-12-01。输入为 TTS 7×24、SimNow 第一套和 LocalCTP 已采集的 SHFE 合约与快照。锁定 Nautilus `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`。订单实验经真实 LiveNode 的公开策略、RiskEngine 和 ExecutionClient，发送端由本地记录器代替。SDK 报单为零。

| 范围 | 实际观察 |
|---|---|
| 合约身份 | TTS 和 SimNow 均解析为 `rb2701.SHFE`，LocalCTP 为 `rb2510.SHFE`。三个样本的最小变动价位均为 1、乘数 10、最小手数单位 1。SimNow 行情缺 ExchangeID 时，通过唯一 InstrumentID 元数据映射到 SHFE。 |
| 错误元数据 | 同一代码落在两个交易所时拒绝选择。零价格步长、零乘数、到期早于上市和非期货产品类别均拒绝。 |
| 错误盘口 | 7 项异常均拒绝，覆盖合约或交易所不符、无效价格哨兵、买卖价倒挂、价格不落在价位网格，以及零数量和小数手数。 |
| Core 精度门槛 | `3074.1` 和 `1.5` 手分别以价格精度、数量精度原因被 Core 拒绝，执行客户端未收到命令。 |
| 适配器价位网格 | 人工步长 5 样本中，`3070` 到达模拟发送端，`3071` 虽满足小数位数要求，仍在执行客户端按最小变动价位拒绝。 |
| 适配器涨跌停 | 以一条 TTS 实收快照为准，两个价格边界 `2909` 和 `3216` 可通过，越界一跳的两个例子均在模拟发送前拒绝。 |
| 适配器参数能力 | 当前限价 Day 验证范围内，Market、GTC、FOK 和 PostOnly 均在执行客户端明确拒绝。该对照限定本次适配器能力范围。 |

14 笔策略命令中，5 笔合法命令到达模拟发送端，2 笔由 Core 拒绝，7 笔由适配器候选拒绝。策略回调与 Core Cache 状态逐例匹配。合法 payload 的交易所、合约、报价和整数手数保持一致，`3074` 的两手单输出 `VolumeTotalOriginal=2`。数量用手表达，乘数 10 作为合约属性保留。

涨跌停只对固定实收快照做边界测试。动态涨跌停刷新、数据失效时的换价规则、不同品种实际每笔最小及最大数量、其他交易所与扩展订单能力仍需各自验收。只读回放和 056 恢复矩阵已复跑通过。

## 复现

```bash
CARGO_TARGET_DIR="$PWD/target" cargo build --locked --offline \
  --manifest-path validation-probes/tts-node/Cargo.toml
target/debug/nautilus-ctp-tts-node --ctp-instrument-order-replay \
  target/test-environment-state/tts-7x24/run-1795793247443943275-3 \
  target/test-environment-state/simnow-first/run-1796101561679522526-5 \
  target/validation/ctp-056-localctp.xgijYK \
  target/validation/ctp-instrument-order-057-rerun.json
```

机器记录在 `target/validation/ctp-instrument-order-057-final.json`。输入原始日志留在本机。相关回归见[只读回放](live-read-only-replay.md)和[恢复故障矩阵](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/ctp-recovery-faults.md)。
