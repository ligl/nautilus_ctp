# CTP-CARRY-STRATEGY-039 策略读取跨日可平量

使用 LocalCTP 6.7.2 实收 SDK 回报和锁定的 Nautilus Core。将同一笔开仓的结算前后持仓、持仓明细及平昨流程交给两个独立 LiveNode 进程。探针在已核对原始成交身份后，经公开 DataEngine 发送 `CtpCloseAvailability`。实际策略用 `subscribe_data/on_data` 接收快照，同时用公开 Cache 视图读取原 Core 仓位及成交号。[机器记录与采集哈希](localctp-strategy-availability.json)

| SDK 阶段 | 策略读取 Core 仓位 | 策略收到可平今 | 策略收到可平昨 |
|---|---:|---:|---:|
| 20250408 开仓后 | 多 1 | 1 | 0 |
| 20250409 结算后 | 多 1 | 0 | 1 |
| 平昨单冻结 1 手 | 多 1 | 0 | 0 |
| 撤销原平昨单后 | 多 1 | 0 | 1 |
| 平昨成交后 | 0 | 0 | 0 |

前四个阶段的 Core 仓位 ID 和原开仓成交号相同。结算后新进程仍只看到这一笔原开仓，第二个成交号直到最终平昨时才进入仓位。相同的 Core 聚合仓位对应不同的 CTP 可平量。独立 adapter 可以按原始日期桶和冻结发布明确的策略可平量，同时保留 Core 的仓位身份与真实成交。回放不向 SDK 报单。

两份含结算币种的独立 LocalCTP 采集均通过。较早一份缺少结算币种的采集在 Core 初始化前被拒绝。本轮覆盖单合约、单投机多仓。北京时间 14:44，TTS 仍为今仓 1、昨仓 0。SimNow 的正向有仓跨日仍缺样本。[LocalCTP 原生跨日证据](localctp-rollover.md) [公共柜台跟踪](tts-simnow-yesterday-offset.md)

## 复现

按 [LocalCTP 原生跨日验证](localctp-rollover.md#复现) 采集回报。用相同的 `--localctp-rollover-replay` 命令运行新增策略观察，在输出的 `opening.strategy_availability` 和 `rollover.strategy_availability` 核对策略实际回调。探针内置五阶段断言，并验证两个独立进程的原成交身份一致。
