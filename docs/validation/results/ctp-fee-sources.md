# CTP-FEE-SOURCE-038 柜台费用能否归到原成交

本轮检查 TTS 6.7.11、SimNow 6.7.13 的 SDK 字段，并用既有有仓账户做 TTS 只读复查。目标是确定柜台能否为 Nautilus 的首次成交事件提供可核对的逐笔费用。[结构化结果与原始采集哈希](ctp-fee-sources.json)

| 来源 | 这两个 SDK 的表达能力 | 实收证据 |
|---|---|---|
| `Trade` 和 `InvestorPositionDetail` | 有成交号，`Trade` 也有委托系统号，均无手续费金额字段 | TTS 查到 19 笔成交、10 条开仓明细。当前 1 手的持仓明细可对应原开仓成交 |
| `InvestorPosition.Commission` 和 `TradingAccount.Commission` | 有手续费金额，键分别为仓位分组、账户，无成交号 | 同一批 TTS 只读查询中，持仓行手续费为 0，账户手续费为 312.57 元 |
| `InstrumentCommissionRate` | 提供开仓、平仓和平今的按额、按手费率，无成交号 | 按回报费率及原始 19 笔成交计算，未取分合计 312.574800 元。先累计再取分得 312.57 元，逐笔取分再累加得 312.58 元 |
| `SettlementInfo.Content` | 按结算日及分片序号返回正文，需用实收正文确认是否含可配对成交号和手续费 | TTS 查询已有实际成交的交易日 20261128，成功结束、正文 0 条。SimNow 本轮连接超时，历史 20261126 查询成功结束、正文同样 0 条 |

历史 TTS 实收还提供了六个逐笔成交后的账户检查点。无论把费率计算值保留原精度、到查询时才对累计金额取分，还是将相邻账户检查点的分差记给该笔成交，六个账户值都一致。两种口径给同一笔开仓分配的数值分别为 3.10373 元和 3.11 元。账户对账可以确认累计费用，两组证据都没有提供带成交号的费用金额来裁决逐笔口径。[六个原始检查点](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-native-fill-retry.md)

**接入裁定**。当前 SDK 与模拟柜台证据可支持保留原成交、记录账户手续费以及按费率估算；权威逐笔费用和严格逐笔净损益仍未验证。IB 式按成交号配对需要一个已验证的逐笔费用来源。结算正文是否足以提供该来源仍取决于目标柜台的实际样本。[首次成交与迟到手续费接口对照](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/fee-first-publication.md)

本轮 TTS Trader 仍为 20261129，查询到今仓 1 手、昨仓 0 手。两套在线探针均未发送报单。

## CTP-FOLLOWUP-053 结算单空响应归因

2026 年 11 月 30 日，对现有 TTS 7×24 和 SimNow 第二套账号分别执行三种只读查询。两套登录及账户查询均成功，六笔结算请求均收到 `bIsLast=true`，无明确业务错误，原始结算记录均为空。字段记录保留查询日期和币种，省略账户标识。

| 环境 | 交易日留空 | 交易日留空且指定 CNY | 明确指定交易日 |
|---|---|---|---|
| TTS 7×24，Trader `20261130` | 空，`run-1796035624136522216-6` | 空，`run-1796035630498072463-11` | `20261129` 为空，`run-1796035637121524485-16` |
| SimNow 第二套，Trader `20261127` | 空，`run-1796035624332930921-5` | 空，`run-1796035632237659741-27` | `20261127` 为空，`run-1796035639481003679-49` |

上期技术的开发指南列出结算单查询和结算确认两个独立接口。其开发说明把留空日期定义为查询上一交易日结算单。LocalCTP 的同类查询已返回 15 个正文片段、7,431 字节，可以按成交号匹配手续费。极星手册还展示了 SimNow 社区账号的结算单，证明至少有其历史示例具备账单正文。该示例的现行前置、账号权限和费用明细粒度仍需实测。[CTP 客户端开发指南](https://github.com/ctp-api/CTP-Quantitative-Trading/blob/main/CTP%20Client%20Development%20Guide.md#423-结算单确认) [上期技术开发说明归档](https://www.cnblogs.com/dion-90/articles/8592575.html) [极星账单查询手册](https://www.itf.com.cn/upfile/news/2024/12/19/%E6%9E%81%E6%98%9F9.5%E8%AF%B4%E6%98%8E%E4%B9%A6.pdf) [LocalCTP 结算对照](remaining-acceptance.md)

已确认标准实时成交结构缺少逐笔手续费字段。对于空结算单，已复核两套仿真账号的日期和币种参数。仍需要同一账号在另一组前置或客户端查到的结算单，或柜台对结算生成、可查范围及权限的说明，才能区分账号和服务端原因。SimNow 第一套在此轮拒绝连接，同账号对照仍待恢复。

## 夜盘同账号对照

22:51 同账号同时向两套 SimNow 前置查询 `20261130` 结算单。第一套处于 `20261201`，返回 19 片、9,297 字节；第二套仍在 `20261127`，正文为空。第一套原文能按两个开仓成交号唯一匹配 3.07 元和 3.19 元。两套结果表明该测试账号可以读取结算正文，柜台环境及其结算数据状态影响可查性。TTS 切日后仍未返回正文，实时成交结构的限制继续适用。[夜盘证据](ctp-final-followup.md#ctp-followup-054-夜盘跨日与结算续验)

## 062 换品种复算

2026-12-03 在 SimNow 第一套只读查询热卷 `hc2701` 费率，并指定查询 `20261201` 的结算单。结算正文共 28 个片段、13,600 字节，逐片校验哈希。按成交号、合约、开平、价格和数量核对三笔历史实收。开仓、平今和平昨的结算费用均为 3.18 元，合计 9.54 元。

以 12 月 3 日查到的费率反算 12 月 1 日三笔成交，未取分估算依次为 3.179、3.182、3.183 元，合计 9.544 元。逐笔取分后累加、累计后取分与结算费用均为 9.54 元。由于复算费率来自后续交易日，这组数据可确认该样本两种复算方式无分差，仍不足以反推柜台通用取整规则。与早先 19 笔 TTS 样本的 1 分差合看，差额随每笔成交的小数尾数及累计方式而变。

脱敏结构化结果保存在 `target/validation/ctp-062-hc-rounding.json`。实收费率及结算分别来自 `target/test-environment-state/simnow-first/run-1796268486418368210-6` 和 `run-1796268509783755326-6`。两次均只读。

## 复现

按 [SDK 构建及只读连接说明](../../../validation-probes/tts-probe/README.md) 构建。TTS 只读命令从仓库根目录执行。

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
