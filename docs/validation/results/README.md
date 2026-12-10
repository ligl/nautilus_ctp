# Validation results

按领域导航既有证据。这里保留 Markdown 和 JSON 的原路径，避免破坏脚本或复现命令。原报告中的 PASS 仅限当时提交、输入及验证范围，不代表当前生产能力；历史候选设计以现行契约为准。

| 领域 | 证据 |
| --- | --- |
| Native / SDK | [环境准备](environment-preparation.md)、[TTS connect](tts-connect.md)、[TTS read-only](tts-read-only.md)、[SimNow SDK smoke](simnow-sdk-smoke.md)、[SimNow read-only](simnow-read-only.md) |
| Data / Bar / Replay | [RB Bar 边界](rb-bar-boundary-research.md)、[TTS Tick Replay](tts-tick-replay.md)、[Session Bars](session-bars.md)、[日线回测](shfe-daily-backtest.md)、[Session Bar 持久化](session-bar-persistence.md)、[市场上下文](ctp-market-context.md)、[Live read-only replay](live-read-only-replay.md) |
| Provider / Execution | [合约订单验证](ctp-instrument-order-validation.md)、[字段差异 JSON](ctp-field-differences.json)、[SimNow 有仓资金](simnow-position-funds.md)、[费用来源](ctp-fee-sources.md) |
| 历史工程验收 | [G0 registration](g0-registration.md)、[Initial](initial-acceptance.md)、[Remaining](remaining-acceptance.md)、[Final follow-up](ctp-final-followup.md) |

对应的 JSON 文件与报告同目录；使用原始文件名复现。退役证据见 [history](../history.md)。当前回归记录在 [阶段 checkpoint](../plans/ctp-trader-r1-checkpoint.md)，运行目录生成于 target/validation，不将本机日志自动写入 Git。

当前 S 性能审查：[2026-12-10 Data Projection A/B + Soak](s-performance-review-20261210.md)。
