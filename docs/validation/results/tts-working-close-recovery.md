# CTP-TTS-WORKING-018 活动平今单换会话恢复

2026-11-27 北京时间23:26–23:27，在 TTS 7×24、SDK 6.7.11 上对 `rb2701.SHFE` 执行授权的一手模拟测试。Trader 回报的交易日为 `20261128`，开仓成交的 `TradeDate` 为 `20261127`。持仓分桶用 CTP 交易日，成交时间用 `TradeDate` 和 `TradeTime`。

| 阶段 | 原平今单 | CTP 今仓 | 冻结 | 重建可平今 |
|---|---|---:|---:|---:|
| 买开成交后 | 尚未挂单 | 1 | 0 | 1 |
| 原会话挂平今 | 系统号2532，未成交余量1 | 1 | 1 | 0 |
| 原 API 释放后，新会话完成查询 | 同一系统号、原 FrontID/SessionID/OrderRef、开平标志 `3` 和未成交余量1 | 1 | 1 | 0 |
| 新会话撤销原单 | 同一系统号，状态 `5` | 1 | 0 | 1 |

换会话时先完成新 Trader 登录，再释放原 API，然后由新会话请求持仓、持仓明细、订单、成交和账户。查询窗口未观察到订单或成交变化回报。新增插单有开仓、挂平今和收尾平仓各一次，旧平今单重发为零。撤销从新会话发出，使用原 FrontID、SessionID、OrderRef 和交易所系统号。平仓结束后，独立只读会话确认零持仓、零活动委托。

## Core 对账

固定版本 Nautilus LiveNode 使用上述换会话时点的记录离线冷启动。Core 恢复买开成交2340和同一笔活动平今单2532。平今单是 `ACCEPTED`、`reduce_only=true`、未成交余量1，净持仓为多头1手。适配器候选账本同时从查询重建今仓1、冻结1、可平今0，保留开平标志 `3`。Core 已实现损益仅计开仓手续费 −3.11 元，费用由同交易日合约费率计算，与账户手续费增量核对。

两个恢复订单都归属 `EXTERNAL`。回放用事后采集核对费率和完整实验记录，向 Core 提交的报告只包含活动快照已有的一笔成交和两笔委托。三个反例分别改成原登录会话号、改掉活动单系统号或去掉持仓冻结，均在 Core 启动前被拒绝。016原始冻结重建及017终态对账均复验通过，两种 SDK 分别通过3项探针单测。

本次验证覆盖可控换会话、跨会话撤单和实收活动快照冷启动。原生采集器发出撤单，Core 独立回放。突发断网后重连、恢复期间新成交、策略归属与从 Nautilus 发起真实撤单待验。样本只有 SHFE 今仓，平昨及跨结算待验。

## 证据与复现

原始换会话采集 `events.jsonl` SHA-256 为 `5a7d055369dd5fa9c5099978c593c27d57cd986bb1059ebc6caec00097c97dec`，独立只读和费率采集为 `2988458f19233e27ca5d04baace15edfff73efc0dd2895e47a70ac70bb12fe75`。换会话采集的前后快照请求基号分别为80和130，撤后为90，最终为110。原始记录仅在本地保管。[机器记录](tts-working-close-recovery.json)

```bash
umask 077
execution=target/test-environment-state/tts-7x24/run-1795793186397847896-5
fees=target/test-environment-state/tts-7x24/run-1795793247443943275-3
target/debug/ctp-close-reconstruction --tts-capture "$execution" target/validation/tts-working-ledger-018.json
target/debug/nautilus-ctp-tts-node --tts-working-close-replay "$execution" "$fees" target/validation/tts-working-core-018.json
```
