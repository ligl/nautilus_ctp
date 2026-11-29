# CTP-TTS-EXEC-017 实收委托与成交启动对账

TTS 7×24 的单账户开多、平今挂撤、平今清仓样本已通过 Nautilus LiveNode 的启动对账。探针使用 Nautilus revision `4fe0e3c3b60f05b31f8682f24609d5914ddd4267` 的公开工厂和执行客户端接口。原始成交来自 TTS SDK 6.7.11，补采费率只读，Core 回放离线，新增报单为零。

| TTS 业务事件 | Nautilus 启动后 |
|---|---|
| 买开1手，成交价3060，成交编号1467 | `FILLED`，保留系统号3573、成交编号、价格、方向、数量和成交时间 |
| 卖平今挂1手后撤销，系统号3574 | `CANCELED`，`reduce_only=true`，无成交 |
| 卖平今1手，成交价3059，成交编号1468 | `FILLED`，系统号3575，`reduce_only=true`，成交字段一致 |
| 最终空仓，毛平仓损益 −10 元 | 一个已关闭的持仓，数量和 Portfolio 净仓均为0，已实现净损益 −16.18 元 |

原样本的成交通知和最终查询逐条相符，另一次只读会话的订单、成交和收尾资金查询和原样本相符。开平标志保留在适配器证据里。Core 报告用 `reduce_only` 表达减仓，平今细节仍需适配器保存。委托接受和终态时间取回调接收时间，成交时间按 CTP `TradeDate`、`TradeTime` 和上海时区转换。限价、当日有效取自一手探针的发送参数。冷启动使用 FrontID、SessionID、OrderRef 生成候选客户端编号，开平共用一个本样本的持仓编号。三个订单在 Core 均归属 `EXTERNAL`，原策略身份恢复待验证。

## 费用证据

单独会话在同一 TTS 交易日（2026-11-26）查询 `rb2701.SHFE` 的合约手续费率。开仓、平今按成交额费率均为0.000101，按手费率均为0。两笔分别以成交价乘以合约乘数10、手数和费率，得到3.0906元和3.08959元，取分后各为3.09元。开仓前、开仓后、平仓后的三次查询分别隔开两笔成交，账户汇总手续费的两次增量都为3.09元。程序先按费率独立计算，再用这两个增量核对。缺失费率或费率与分阶段费用不符时，拒绝构造报告。

成交结构本身没有手续费字段。该结果验证了这一组同日、已隔离样本的费率推算，费率生效边界、舍入策略及交易所或经纪商的逐笔费用来源仍需查证。账户使用交易前的资金快照初始化 Core。最终资金快照在保证金和冻结归零后仍显示 `Balance` 与 `Available` 不同，本轮只验证持仓已实现损益，最终账户权益和可用资金投影保持待验。[CTP Mini API 手续费率查询](https://www.simnow.com.cn/DocumentDown/api_3/5_2_4/SFIT%2BCTP%2BMini%2BAPI-V1.7.0.pdf)

Core 日志对两笔报告都打印了构造推断成交的中间消息。该版本的外部订单恢复逻辑随后丢弃临时推断成交，改用传入的 FillReport。最终订单事件序列只有两笔成交，成交编号、委托编号、账户、合约、时间、方向、量价、费用均与输入逐笔一致。[固定版本恢复逻辑](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/manager.rs#L5064-L5099)

两个独立节点进程产生相同的机器记录。另用原文件副本构造三个反例，分别删除平今成交通知、去掉成交查询结束标志和改错平今费率，三个反例均在启动节点前拒绝构造报告。TTS 和 SimNow 两种 SDK 构建各通过3项探针单测，两套已存只读样本的 LiveNode 回放复验通过。

## 复现

原始文件只在本地保管。执行样本 `events.jsonl` SHA-256 为 `8a6abcd11f4e5eeea0f191f3820ce74c7e4d738f151d06062691f819cb5ebcb4`，费率样本为 `fd09103e1cd4f4f424ba94e87ea8dd8ce487ba7c0af9fd9c4a70c6cc0215be40`。使用节点探针 README 的构建方式，在仓库根目录运行。[机器记录](tts-execution-replay.json)

```bash
umask 077
target/debug/nautilus-ctp-tts-node --tts-execution-replay \
  target/test-environment-state/tts-7x24/run-1795688690083900114-236 \
  target/test-environment-state/tts-7x24/run-1795688983087232631-253 \
  target/validation/tts-exec-017.json
```

这组证据覆盖单账户、单合约、同日、两笔完整成交流和一个终态撤单。活动平今单随原生 Trader 断线恢复、今昨切换、实际平昨、SimNow 非空实收对照仍待验。
