# CTP-LIVE-READONLY-011 只读回报进入 LiveNode

> 历史研究记录：原验收编号与实验程序仅对应其记录版本；退役工具使用 [冻结历史版本](../history.md) 复现。现行能力与验证入口见 [当前索引](../README.md)。

2026-11-26，Linux x86_64，Nautilus 固定 `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`。分别从 TTS 7×24 6.7.11 与 SimNow 第二套 6.7.13 采集完整的只读回报。两份输入都包含一条 CNY 资金记录、三类成功的空交易查询和 `rb2701` 行情。新增采集字段 `ProductID`、`ProductClass`、`OpenDate`、`ExpireDate` 用于构造期货合约；使用 SDK 原回报中的上市日、到期日、合约乘数与价格步长。[运行说明](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/validation-probes/tts-node/README.md#只读回报回放)

## 实际结果

| 检查点 | TTS 与 SimNow 实际观察 |
|---|---|
| 账户与合约 | 公开 DataClient 将合约送入 DataEngine，ExecutionClient 经 Portfolio 账户更新入口发布资金。普通策略从 Cache 读到 `rb2701.SHFE` 及 CNY 账户，资金与原回报一致，Portfolio 锁定余额为零。 |
| 启动对账 | 持仓、委托和成交查询按域、种类、请求号匹配，确认结束标志后才生成空的 `ExecutionMassStatus`。TTS 的空终止带错误码0，SimNow 的 `RspInfo` 为空，两种输入均完成对账。对账通过后策略才订阅行情。 |
| 行情消费 | 实际订阅命令到达 DataClient，行情经 DataEngine 交给策略。两份 Quote 的买卖一档价量、合约 ID、事件及接收时间均与原回报独立核对。SimNow 原行情缺 `ExchangeID`，在35条合约回报中按 `InstrumentID` 精确匹配到唯一SHFE记录。 |
| 异常样本 | 每份输入各注入四项异常。未结束查询、查询错误、非空成交和断线均返回 `RECOVERY_REQUIRED`，未生成空执行报告，未触发策略行情订阅。十次 LiveNode 实例均正常退出并清理两个客户端。 |

行情的 `ts_event` 由 `ActionDay + UpdateTime + UpdateMillisec` 按 Asia/Shanghai 转换，`ts_init` 使用采集接收时间。TTS 样本的行情交易日和自然日均为11月25日。SimNow 样本的行情交易日为11月25日、自然日为11月24日。两者均于11月26日采集。原始交易日及自然日保留在结果记录中。合约上市日和到期日没有日内时刻，回放按当地日界设置探针所需时间戳。

资金投影限于本次 `Balance=Available`、保证金和冻结等字段均为零的单币种样本。账户按首个验证交易所登记，未验证跨市场路由。两套 SDK 的回报先采集再回放。LiveNode 内的实际登录、持续行情和断线重连尚待接入。异常样本为回放注入，仍需非空持仓和成交来验证实际执行对账。

## 证据

锁定离线构建、回放复验、原节点三项生命周期回归和 TTS 双前置连接回归均已通过。脱敏机器记录包含策略观察、失败原因、退出记录和输入 SHA-256。原回报和运行日志保存在本机 `target/`。[机器记录](live-read-only-replay.json)
