# TTS-READ-ONLY-001 登录、查询和行情采集

2026-11-26 北京时间17:17–17:18。OpenCTP TTS 7×24，SDK 6.7.11，ctp2rs 锁定 `2bad971d48d30ee5923f75e82f39dd58b8fe0af9`。两次只读运行均退出0。凭据由进程环境注入，记录使用账户代称 A。[配置](../../../config/test-environments/tts-7x24.example.toml) · [探针复现说明](../../../validation-probes/tts-probe/README.md)

| 断言 | 两次实际观察 |
|---|---|
| Trader、MD 登录 | 请求1、2各收到一条非空终止回报，错误码0，登录 `TradingDay=20261126`。 |
| 资金查询 | 请求10收到一条CNY资金记录，错误码0且 `is_last=true`。两次样本中 `Balance=Available`，已采集的保证金、冻结、手续费及盈亏字段均为0。 |
| 持仓、委托、成交查询 | 请求11、12、13各收到一条 `data=null`、错误码0、`is_last=true` 的终止回报。三类查询均成功结束，样本为空。 |
| 合约和行情 | 第二次运行查询并订阅 `rb2701`。合约查询返回SHFE、乘数10、最小变动1；订阅确认后收到一条有买卖一档的非空快照。 |

第二次运行中，行情快照的 `TradingDay` 和 `ActionDay` 均为 `20261125`，`UpdateTime=13:47:13`，本机接收日期为北京时间11月26日。登录交易日、行情原始日期和接收时刻应各自保留。该差异出现在TTS的回放行情中，只有一条快照，无法裁定累计量重置、夜盘归属或实际日切。[TTS 7×24 回放说明](https://github.com/openctp/openctp/wiki/CTP%E6%8E%A5%E5%8F%A3%E5%BC%80%E5%8F%91%E2%80%9C%E8%91%B5%E8%8A%B1%E5%AE%9D%E5%85%B8%E2%80%9D)

本轮证实了R06在空样本下的成功终止、R07/R08的单条回放行情输入，以及R09的空仓资金快照。没有确认跨查询一致性。今昨与冻结、非空委托和成交身份、手续费和结算口径需要带业务数据的样本。探针直接调用TTS SDK，登录和查询结果尚未接入Nautilus Engine。两次运行均未报单或确认结算。

## 本机证据

运行目录位于 `target/test-environment-state/tts-7x24/`。原始采集保留在本机，未纳入仓库。

| 运行目录 | 回调数 | `events.jsonl` SHA-256 | `summary.json` SHA-256 |
|---|---:|---|---|
| `run-1795684672416602491-3` | 8 | `e620da469ab1f16b930c339cfd6ba2f52966ef55f85a14cab60c976fe5a832c2` | `5d541446c626ae13df659ddbb20e72b0167c29ee78687ee1cf7545f0a8293229` |
| `run-1795684696687022601-3` | 11 | `32bb9c7fb008de8d452b300f7ded636f403680b0ec9703ba30affb0fad4d8191` | `99a07725afb975ac9d63a3d8b6fe9f83452741e1f38e7faf198bcffac0f455b3` |

17:20 通过[本机配置文件](../../../validation-probes/tts-probe/README.md#只读测试)加载凭据再次运行，退出0。11条回调覆盖双前置登录、四类查询以及 `rb2701` 合约和首条行情。证据目录为 `run-1795684834891139526-3`，`events.jsonl` SHA-256 为 `9b967f61d5ee4584944565c24dba18f85389bb498b98b439b1ee718ccd839fa2`。

后续用新采集的回报在 LiveNode 中验证了只读账户、合约和策略 Quote 消费。[CTP-LIVE-READONLY-011](live-read-only-replay.md)
