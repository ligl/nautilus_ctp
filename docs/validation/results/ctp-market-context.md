# CTP-MARKET-CONTEXT-040 行情时间、交易日与累计量的公开接口

用已采集的 TTS 6.7.11 和 SimNow 6.7.13 SDK 行情回报，回放进锁定的 Nautilus Rust LiveNode。策略订阅标准 `QuoteTick` 和公开自定义数据 `CtpMarketSnapshotContext`。每次 `on_quote` 都核对该快照的合约、事件时间、接收时间和序号，确认关联的原始行情字段已先到达 `on_data`。[策略实收结果与输入哈希](ctp-market-context.json)

| 实收样本 | Trader 登录交易日 | 行情 `TradingDay` | 行情 `ActionDay` | 策略观察 |
|---|---|---|---|---|
| TTS，20 条 | 2026-11-26 | 2026-11-25 | 2026-11-25 | 保留回放行情原日期。累计量从 1,077,346 到 1,077,659，窗口内净增 313 |
| SimNow，1 条 | 2026-11-25 | 2026-11-25 | 2026-11-24 | 同时读到原始两个日期和原累计量。按 `ActionDay` 解释时，事件为 11 月 24 日 17:51:02（上海时区）。代入 `TradingDay` 会使事件时间晚 24 小时 |

两套共 21 条快照的日期、事件与接收时间、累计量经独立脚本逐条比对原回报。标准 `QuoteTick` 只表达一档买卖价量、合约和时间。adapter 可通过公开数据通道保留场所业务日期及累计量。两种时间戳表示与采集字段的映射，本实验未验证目标交易所日历和实时前置时钟准确性。

TTS 的 19 个快照间隔中有 3 个累计量不变，最大单间隔增量为 87。两个 SDK 的 `DepthMarketData` 均包含累计量、成交额和最后价，无逐笔成交号；两个快照之间只观测到计数变化，无法从该输入恢复真实逐笔成交的分笔、时序和每笔价格。首条的 1,077,346 是窗口基线，313 是窗口内净增。真实跨休市、交易日切换时累计量重置及 Bar 口径留待有对应原始时间序列时裁定。

## 复现

按 [只读回报回放说明](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/validation-probes/tts-node/README.md#只读回报回放) 构建节点并取得输入。使用 `--read-only-replay <capture-dir> rb2701 <output.json>`，在成功场景的 `observed.market_contexts` 和 `observed.quotes` 核对策略回调。两个环境的四类启动异常对照仍通过，LocalCTP 跨日策略消费也已复验。
