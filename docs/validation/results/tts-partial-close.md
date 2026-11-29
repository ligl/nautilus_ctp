# CTP-PARTIAL-CLOSE-030 部分成交、活动余量及撤余恢复

2026-11-28，TTS 7×24 6.7.11 模拟账户，`rb2701.SHFE` 投机多头。NautilusTrader 锁定在 `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`，Core 无修改。[原生结果、机器断言及采集哈希](tts-partial-close.json)

## 已通过的 Core 冷恢复

从一轮四手开仓、四手平今的 TTS 完整实收回报构造离线变体。只修改关闭委托的累计成交量与余量、对应成交数量和库存冻结字段，再通过两次独立 Core 进程验证。种子进程用原始开仓成交建立今仓 4 手，并将原平今保存为 `SUBMITTED`。新进程用变体中的部分成交报告绑定原系统号。报告只确认委托身份，真实成交事件应用前的成交量仍为零。适配器再按该变体成交号补记一手，同键再投递由适配器跳过。逐笔手续费保持未知。

| 阶段 | Core 订单 | 已成交 / 活动余量 | 今仓 | 冻结 | 可平今 |
|---|---|---|---:|---:|---:|
| 旧进程持久记录 | `SUBMITTED` | 0 / 待确认 | 4 | 待核 | 待核 |
| 冷恢复并补记一手 | `PARTIALLY_FILLED` | 1 / 3 | 3 | 3 | 0 |
| 撤销余量 | `CANCELED` | 1 / 0 | 3 | 0 | 3 |

可平今按 `TodayPosition−ShortFrozen` 重建。撤余释放未成交部分冻结，保持实际成交和聚合仓位。恢复期间零重发。缺成交、重复成交、冻结缺失、委托余量不一致均在加载 Core 前拒绝。原始全成捕获也无法通过要求真实部分成交查询的模式。CTP 的订单通知和成交通知存在到达时间差，恢复应依赖实际成交数据核对数量和价格。[CTP 客户端开发指南](https://github.com/ctp-api/CTP-Quantitative-Trading/blob/main/CTP%20Client%20Development%20Guide.md)

## 原生柜台与交易日复查

先后以 4、8、12 手在 TTS 授权模拟账户测试六轮。六笔目标平今单均进入全成交，各自只有一笔同数量成交通知，未捕获仍排队的部分成交。探针在每轮结束前核对零仓和无活动委托。另做一次 12 手薄盘口定向测试，35 秒内收到 20 条报价，买一量为 721–936 手，未触发目标平今，随后按实查持仓清仓。最后独立只读会话确认零持仓、零冻结、零活动委托。真实部分成交及活动余量仍需柜台样本。

本轮还观测到 TTS Trader 交易日从早先记录的 `20261128` 切换至 `20261129`。切换后查询前一日 `20261128` 的结算单，回调正常终止且无正文。当日切换未带仓，无法据此验收实际今仓转昨和平昨。

## 复现

原生探针仅对已启用报单的 TTS 模拟配置执行，范围是 `rb2701` 和 2–12 手。探针会先查空仓和活动委托，完成后撤余并核对清仓。如需只在买一挂量小于委托量时才试平今，可设置 `CTP_PARTIAL_REQUIRE_THIN_BID=1`。

```bash
umask 077
CTP_TTS_INSTRUMENT=rb2701 CTP_PARTIAL_LOTS=4 \
  target/tts-probe/debug/nautilus-ctp-tts-probe "$tts_test_profile" --partial-close-test
target/debug/nautilus-ctp-tts-node --tts-partial-close-replay \
  "$four_lot_full_fill_capture" "$tts_market_capture" control target/validation/tts-partial-030.json
```

只有同时获得新 Trader 会话的完整部分成交查询和后续原单撤余证据，才可将回放模式改为 `native`。
