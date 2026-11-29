# CTP-FEE-SOURCE-038 柜台费用能否归到原成交

本轮检查 TTS 6.7.11、SimNow 6.7.13 的 SDK 字段，并用既有有仓账户做 TTS 只读复查。目标是确定柜台能否为 Nautilus 的首次成交事件提供可核对的逐笔费用。[结构化结果与原始采集哈希](ctp-fee-sources.json)

| 来源 | 这两个 SDK 的表达能力 | 实收证据 |
|---|---|---|
| `Trade` 和 `InvestorPositionDetail` | 有成交号，`Trade` 也有委托系统号，均无手续费金额字段 | TTS 查到 19 笔成交、10 条开仓明细。当前 1 手的持仓明细可对应原开仓成交 |
| `InvestorPosition.Commission` 和 `TradingAccount.Commission` | 有手续费金额，键分别为仓位分组、账户，无成交号 | 同一批 TTS 只读查询中，持仓行手续费为 0，账户手续费为 312.57 元 |
| `InstrumentCommissionRate` | 提供开仓、平仓和平今的按额、按手费率，无成交号 | 按回报费率及原始 19 笔成交计算，未取分合计 312.574800 元。先累计再取分得 312.57 元，逐笔取分再累加得 312.58 元 |
| `SettlementInfo.Content` | 按结算日及分片序号返回正文，需用实收正文确认是否含可配对成交号和手续费 | TTS 查询已有实际成交的交易日 20261128，成功结束、正文 0 条。SimNow 本轮连接超时，历史 20261126 查询成功结束、正文同样 0 条 |

历史 TTS 实收还提供了六个逐笔成交后的账户检查点。无论把费率计算值保留原精度、到查询时才对累计金额取分，还是将相邻账户检查点的分差记给该笔成交，六个账户值都一致。两种口径给同一笔开仓分配的数值分别为 3.10373 元和 3.11 元。账户对账可以确认累计费用，两组证据都没有提供带成交号的费用金额来裁决逐笔口径。[六个原始检查点](tts-native-fill-retry.md)

**接入裁定**。当前 SDK 与模拟柜台证据可支持保留原成交、记录账户手续费以及按费率估算；权威逐笔费用和严格逐笔净损益仍未验证。IB 式按成交号配对需要一个已验证的逐笔费用来源。结算正文是否足以提供该来源仍取决于目标柜台的实际样本。[首次成交与迟到手续费接口对照](fee-first-publication.md)

本轮 TTS Trader 仍为 20261129，查询到今仓 1 手、昨仓 0 手。两套在线探针均未发送报单。

## 复现

按 [SDK 构建及只读连接说明](../../../tools/tts-probe/README.md) 构建。TTS 只读命令从仓库根目录执行。

```bash
(
  umask 077
  source config/test-environments/tts-7x24.local.env || exit 1
  CTP_CAPTURE_POSITION_DETAIL=1 CTP_CAPTURE_SETTLEMENT_DAY=20261128 \
  CTP_TTS_INSTRUMENT=rb2701 CTP_CAPTURE_FEE_RATE=1 \
  timeout 55s target/tts-probe/debug/nautilus-ctp-tts-probe \
    config/test-environments/tts-7x24.example.toml --read-only
)
```
