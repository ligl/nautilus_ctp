# CTP-TTS-FREEZE-016 实收平今与冻结回报

2026-11-26 北京时间18:24–18:26，TTS 7×24，SDK 6.7.11，`rb2701.SHFE`，单一模拟账户、投机、多头。授权的一手实验包含三次模拟报单，开多1手、挂平今1手后撤单、再平今1手清仓。另用新会话只读核对清仓结果。

| 阶段 | 实收持仓／委托 | 候选重建可平今 |
|---|---|---|
| 开仓成交后 | 今仓1、昨仓0，`ShortFrozen=0`，持仓明细剩1 | 1 |
| 平今委托工作中 | 开平标志 `3`，交易所系统号和未成交余量1俱在，`ShortFrozen=1`、`LongFrozen=0` | 0 |
| 原委托撤销后 | 同一系统号，状态 `5`，未成交余量字段仍为1，`ShortFrozen=0` | 1 |
| 平今成交并清仓 | 成交开平标志 `3`，Position、TodayPosition 均为0，开仓明细剩0且已平1 | 0 |

三个非空样本重建出的 Nautilus `PositionStatusReport` 都是多头1手。候选账本保留分桶与开平，因而能反映聚合量相同但可平量变化的过程。两笔实际成交通知与最终查询的系统号、成交编号、开平和数量一致。测试结束后独立的只读会话确认无持仓、无活动委托。

TTS 实际普通开仓明细的 `SpecPosiType` 为空，严格重建模式下会拒绝。实收验证仅在该明细的 `TradeID` 已与同合约、同交易日的已知普通买开成交匹配时，允许这个空值。不能据此将其他账号、其他品种或特殊持仓的空值默认成普通仓。

资金查询显示保证金开仓后增加2142元、平仓后回到基线。本次账户汇总手续费先增加3.09元，再增加至较基线6.18元。两笔成交字段本身仍无逐笔手续费。该观察保留了费用来源边界，单次账户差额没有推广为通用逐笔费用映射。

当前结果覆盖 TTS 单腿多头今仓、挂单冻结、撤单释放及平今成交。相邻查询过程中未观察到成交或委托变化回报，跨查询原子性仍未证明。实际昨仓、平昨、夜盘日切及活动订单原生重连恢复待验。本组实收终态委托与成交的 Core 冷启动对账已在后续试验完成。[CTP-TTS-EXEC-017](tts-execution-replay.md)

## 证据

模拟交易的64条回调及请求标记位于 `target/test-environment-state/tts-7x24/run-1795688690083900114-236`，`events.jsonl` SHA-256 为 `8a6abcd11f4e5eeea0f191f3820ce74c7e4d738f151d06062691f819cb5ebcb4`。清仓后的独立只读结果位于 `run-1795688743210704467-3`，同文件 SHA-256 为 `2b07922a2c7337b4dd4d443d2a92e1ba29426e588f59e1dde3e09f7add5f8006`。原始记录仅保存在本机。两种 SDK 探针的默认只读路径独立构建，014的12项人工基线复验通过。[机器记录](tts-close-freeze.json)

```bash
CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 cargo build --locked --offline --manifest-path validation-probes/semantic-probe/Cargo.toml --bin ctp-close-reconstruction
target/debug/ctp-close-reconstruction --tts-capture \
  target/test-environment-state/tts-7x24/run-1795688690083900114-236 target/validation/tts-freeze-016.json
```
