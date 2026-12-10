# TTS-TICK-REPLAY-012 连续采集与离线回放

2026-11-26，使用 TTS 7×24、SDK 6.7.11、固定版本 Nautilus，在已配置的模拟账户上只读采集 `rb2701`。验证目标是按记录顺序离线重放同一批实收快照，让策略重复收到相同的 Quote。

首次目标为20条，25秒采集窗口内收到14条。记录保留，运行标为失败。多条采集窗口放宽至60秒后，采集了20条完整快照。从第一条到最后一条，本机接收时长为39.37秒，原始行情时间跨度为9.5秒（2026-11-25 13:56:43.000至13:56:52.500）。

| 验证项 | 实际结果 |
|---|---|
| 两次独立回放 | 每次策略按记录顺序收到20条 `rb2701.SHFE` Quote。两次结果文件字节一致。 |
| 独立对照原数据 | 逐条对照买卖一档价量、合约、事件时间、接收时间、交易日、自然日和累计成交量，20条全部一致。 |
| 离线执行 | 额外用系统调用跟踪复跑，未观察到 `connect` 调用，报告与前两次一致。 |
| 旧记录和截断记录 | 旧单条样本仍可回放。首轮只收到14条的记录被识别为不完整并拒绝启动。 |

本轮通过的是单合约短片段的原始行情采集及 LiveNode 策略消费。整交易日、跨休市、夜盘切换、Bar 结果和 BacktestEngine 同输入对照仍待验证。

## 复现与证据

在仓库根目录执行。探针和节点构建方法见各自运行说明。[采集](../../../validation-probes/tts-probe/README.md#只读测试) · [回放](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/validation-probes/tts-node/README.md#只读回报回放)

```bash
(
  umask 077
  source config/test-environments/tts-7x24.local.env || exit 1
  CTP_TTS_INSTRUMENT=rb2701 CTP_TTS_QUOTE_COUNT=20 timeout 90s \
    target/tts-probe/debug/nautilus-ctp-tts-probe config/test-environments/tts-7x24.example.toml --read-only
)
```

完整输入位于 `target/test-environment-state/tts-7x24/run-1795686923879795894-242`，其 `events.jsonl` SHA-256 为 `793e713523ab4ae1a00718ca53a56dc7730be766735139e64afd0ab6426e9703`。回放报告和网络调用跟踪位于 `target/validation/tts-tick-replay.SOhR19`，回放报告 SHA-256 为 `043da0049841f60bd109485c54e4c91a6a190fd445b6c6c0c79c4be4958130cb`。
