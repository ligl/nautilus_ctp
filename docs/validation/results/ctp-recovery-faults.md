# CTP-RECOVERY-056 断线恢复、身份冲突与行情缺口

2026-12-01。输入来自 TTS 实收恢复查询、隔离 LocalCTP SDK 新采集及 SimNow 第一套的 rb2701 夜盘开盘快照。人为注入的只有断线、查询失败、重复、迟到和身份碰撞条件。执行侧使用现有恢复接口启动真实 LiveNode。行情侧用相同输入分别运行 LiveNode 和 BacktestEngine。

| 项目 | 实际结果 |
|---|---|
| MD 与 Trader 独立状态 | 注入 MD 断线后，行情新鲜度失效，完整 Trader 对账仍可确认。Trader 在查询中或最后一段回报后断线，旧查询作废，行情状态保持独立。过期会话的断线通知和查询行未改变本轮对账 |
| 查询门槛 | 八种故障均阻止 LiveNode 启动，缓存未写入执行状态，零报单。覆盖两处 Trader 断线、旧会话结束标记、新旧会话晚到私有成交、异步查询错误、两种即时流控返回。使用完整新批次恢复原订单和两笔真实成交，零重发 |
| 限流重试 | 即时返回 `-2` 或 `-3` 时，候选等待 1 秒再发查询。到时仍处于未就绪，完整通过重查后才进入就绪。1 秒是实验配置 |
| 订单关联 | 使用两笔真实 LocalCTP 回报，将新会话的 OrderRef 改成旧会话相同值，保留原 FrontID、SessionID 和 OrderSysID。按下单身份关联委托，按柜台系统号关联成交。先到的新成交等待委托，迟到的旧成交仍归原单，两个重复回报各被忽略。改为下一业务日的未识别成交无归属 |
| 行情重连 | 注入 21:01:10 断线、21:02:20 恢复，移除中间 140 条快照，另复投一条旧快照和一条重复快照。策略公开收到行情失效与恢复状态。两条引擎路径均跳过断线与恢复所在的两个不完整分钟，21:01 收线量 14,505，21:04 收线量 6,601，OHLCV、TradingDay 和发柱上下文均一致 |

行情恢复第一条快照只用于累计量重新定基。恢复当分钟的后续快照更新基线，完整下一分钟才重新发柱。该规则避免把缺口累计量放进新柱。适用范围是本轮验证的主动断线通知、已知重连基线及分钟窗口。

已有独立策略报单门槛、TTS 原生换会话重查、六个时段聚合用例、受控跨日和 SimNow 实收分钟线均重跑通过。故障矩阵覆盖恢复决定与冷启动公开链路。运行中接收真实 SDK 断线并同步撤销 READY、原生自动重订阅及实际前置流控限值仍需后续验证。身份碰撞的归属和去重在独立候选中断言。已有实收冷恢复使用当时真实、未改动的订单关联。

## 复现

执行前使用已归档采集及隔离 LocalCTP 目录。原始 SDK 回报保留在本机。

```bash
target/debug/nautilus-ctp-tts-node --ctp-recovery-fault-replay \
  target/test-environment-state/tts-7x24/run-1795793186397847896-5 \
  target/test-environment-state/tts-7x24/run-1795793247443943275-3 \
  target/validation/ctp-056-localctp.xgijYK \
  target/validation/ctp-recovery-056-rerun.json

python3 validation-probes/semantic-probe/scripts/simnow-reconnect-fixture.py \
  "$(cat target/validation/simnow-054-bars.latest)/spec.json" \
  target/validation/session-056-simnow-reconnect-rerun-spec.json
target/debug/session-bars --compare-backtest \
  target/validation/session-056-simnow-reconnect-rerun-spec.json \
  target/validation/session-056-simnow-reconnect-rerun \
  target/validation/session-056-simnow-reconnect-rerun.json
```

本轮机器记录在 `target/validation/ctp-recovery-056-final.json` 和 `target/validation/session-056-simnow-reconnect-002.json`。两项回归证据为 `target/validation/ctp-056-submit-gate-002.json` 与 `target/validation/ctp-056-native-query-regression.json`。[原生换会话查询对照](tts-native-query-retry.md) · [交易门槛对照](submit-gate.md)
