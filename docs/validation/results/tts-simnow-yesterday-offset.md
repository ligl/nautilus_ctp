# CTP-YESTERDAY-OFFSET-031 平昨分桶反例与跨日准备

2026-11-28，在 TTS 7×24 6.7.11 和原厂 SimNow 6.7.13 的授权模拟账户验证 `rb2701.SHFE`。每次先独立开一手，持仓查询确认今仓 1、昨仓 0，唯一在持明细的开仓日期和成交号与本次开仓一致。再分别尝试显式平昨 `4` 和普通平仓 `1`。[证据哈希与机器断言](tts-simnow-yesterday-offset.json)

| 柜台 | Trader 交易日 | 显式平昨 `4` | 普通平仓 `1` | 同轮清仓 |
|---|---|---|---|---|
| TTS | 20261129 | 拒绝，回调 1009 | 拒绝，回调 1009 | `3` 平今成交 |
| SimNow | 20261127 | 拒绝，回调 51 | 拒绝，回调 51 | `3` 平今成交 |

四次错误委托都未出现在本轮委托和成交查询中，今仓仍为 1、冻结仍为 0。随后用独立平今请求清仓，四份终态均为零仓、零冻结、零活动委托。SimNow 另用独立登录复查零仓。SimNow 锁定 SDK 将 51 定义为平昨仓位不足。TTS 的 1009 是本轮原始回调值，其发行包所带 CTP 错误表对此号码给出另一个业务含义。适配器应按柜台保留原码，并以交易类别和查询结果核定语义。测试中两种请求均返回同步受理码 0，最终拒绝由异步回调证实。

上期技术开发指南将 SHFE 的普通平仓 `1` 和平昨 `4` 描述为同效。本轮柜台证据覆盖的是仅有今仓时两种报法都拒绝。适配器应在发送前按分桶检查数量，通用 `reduce_only` 只能表达减仓，无法表达使用今仓还是昨仓。[CTP 客户端开发指南 §4.2.7.1](https://github.com/ctp-api/CTP-Quantitative-Trading/blob/main/CTP%20Client%20Development%20Guide.md)

## 正向跨日样本

反例清仓后，TTS 新开一手投机多头作为跨日样本，原开仓成交 `756`、系统号 `758`。最初账户零仓，开仓后持仓 `PositionDate=1`、今仓 1、昨仓 0、冻结 0。探针将出站开仓引用和原生开仓证据同步写入私有目录。随后另起 Trader 会话完成持仓、明细、委托、成交和资金查询，复核同一开仓成交仍在现交易日的今仓桶，并显示 `WAITING_FOR_NEW_TRADER_DAY`。当前只保留这手模拟持仓，无活动委托。

已启动限定 30 小时的查询进程，每 10 分钟用新 Trader 会话检查。交易日递增后，需要同一开仓日期和成交号、`PositionDate=2`、昨仓实际数量 1、今仓数量 0。满足后才尝试一手平昨挂单，先验冻结，再撤单和核对解冻，最后用平昨成交清仓。若新交易日仓位消失，结果会记录该观测。发现持仓归属、桶或委托不一致时暂停发送。平昨发送前也保留持久预留，失败后需要先核对已发请求。当前跨日实测仍在等待柜台交易日变化。

两边本轮只读结算查询均正常结束且无正文。TTS 请求其已越过的 `20261128`，SimNow 请求当前 `20261127`。后一日期仍未跨出该柜台的当前交易日，逐笔费用继续保持未知。

## 复现

使用对应的已启用报单的模拟配置。反例默认发显式平昨，设置 `CTP_CONTROL_CLOSE_OFFSET=1` 可测普通平仓。反例通常会用平今清仓。跨日模式只适用于 TTS，并需使用独立的私有目录保存唯一的开仓凭据与状态。

```bash
umask 077
CTP_CONTROL_CLOSE_OFFSET=4 CTP_TTS_INSTRUMENT=rb2701 \
  target/tts-probe/debug/nautilus-ctp-tts-probe "$tts_test_profile" --yesterday-offset-control
CTP_CONTROL_CLOSE_OFFSET=1 CTP_SIMNOW_INSTRUMENT=rb2701 \
  target/simnow-probe/debug/nautilus-ctp-simnow-probe "$simnow_test_profile" \
  config/test-environments/simnow.local.toml --yesterday-offset-control
```

跨日试验用同一个 `CTP_CARRY_DIR` 运行一次 `--rollover-open`，以后用 `--rollover-resume` 核对或完成试验。不要在原目录另开第一腿。本轮私有状态位于 `target/validation/tts-rollover-031`。

2026-11-30，原测试仓已真实转昨并平掉。TTS 在原生委托和成交中把显式平昨归一化为普通平仓，实收回放已验证如何保留原意图。[正向平昨实测](tts-rollover-normalized.md)
