# CTP-NATIVE-UNKNOWN-SUBMIT-027 跨进程未知提交与保证金复验

2026-11-28 在 TTS 6.7.11 模拟账户实测 `rb2701.SHFE`。NautilusTrader 保持锁定版本 `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`。本次补充首轮验收的未知提交成功分支，并在两套环境查询合约保证金率及柜台资金计算参数。[首轮验收](initial-acceptance.md) [机器记录与原始事件哈希](tts-native-unknown-submit.json)

## 未知提交恢复

1. Nautilus 策略发出实际限价平今。原生探针在调用 `ReqOrderInsert` 前同步落盘原交易日、前置、会话、委托引用及订单参数。柜台受理并回报挂单后，探针暂缓转发工作态。旧 Core 在内存与磁盘上均只有 `SUBMITTED`，无交易所系统号，此时对旧 Core 发送 `SIGKILL`。
2. 独立 SDK 子进程继续运行并启用新 Trader 会话。新会话查完持仓、持仓明细、委托、成交及资金，核对原交易日、前置、会话、引用、合约及订单参数，找到原系统号 `7841`。柜台实收今仓 1 手、平今冻结 1 手、挂单余量 1 手、可平今 0 手。
3. 新 Nautilus 进程读取 Core 持久缓存副本及同批查询，通过公开对账接口将 `CTP-STRATEGY-70` 恢复为 `ACCEPTED`，保留 `CtpTts-001` 的策略归属和原开仓成交 `7819`。恢复期间发送委托 0 笔。将实收数据中的原会话号改错，或移除柜台冻结，各自均在加载 Core 前被拒绝。
4. 原生保护流程用新 Trader 会话撤销原挂单，再平今清仓。整个试验共向柜台提交 3 笔委托，分别为开仓、原平今挂单及收尾平今。随后独立只读登录确认零仓、零活动委托，成交查询与原生收尾核对一致。

实际强杀对象为 Nautilus 控制进程，原生 SDK 子进程承担原单撤销和保护平仓。新 Core 使用新 Trader 会话的查询完成对账。两进程同时丢失、物理断网和恢复后由新 Core 在线继续管理原单仍待验。

后续 028 已验证 Core 与 SDK 同时退出，原单继续挂在柜台时由新策略在线撤单并平仓。[双进程强杀与策略接管](tts-native-cold-takeover.md)

## 保证金及结算单

| 样本 | Trader 交易日 | 投机保证金率 | 一手开仓保证金 |
|---|---|---:|---:|
| TTS 6.7.11 | 20261128 | 多空均为成交额的 7% | 3077 × 10 × 7% = 2153.90 元 |
| SimNow 6.7.13 | 20261127 | 多空均为成交额的 16% | 3079 × 10 × 16% = 4926.40 元 |

两个一手样本都与实收保证金核对一致，在所查询投资者范围内，每手固定保证金项均为 0。两套柜台均返回 `MarginPriceType=4`（开仓价）及 `Algorithm=2`（只计浮亏）。TTS 参数回报将人民币写成 `RMB`，且 `AvailIncludeCloseProfit` 为空，保留未知。SimNow 为 `CNY`，`AvailIncludeCloseProfit=0` 表示计入平仓盈利。SimNow 保证金率回报的交易所字段为空，合约查询已核对唯一的 `rb2701.SHFE`。这些字段支持该合约单腿开仓保证金验算。组合保证金、浮盈口径和完整资金投影仍需非零变化样本。

同一晚两环境的 Trader 交易日不同。各自按柜台当前交易日发起的结算单查询均正常终止且无正文。权威逐笔手续费、实际跨交易日有仓转换和平昨继续开放，不能用本机或行情日期推定柜台仓龄。

## 复现

使用已启用报单的 TTS 模拟实验配置和只读行情目录。命令包含实际模拟交易并强杀它启动的 Nautilus 试验子进程。日志和缓存保存在本地 `target`。只读保证金和参数采集分别使用 `CTP_CAPTURE_MARGIN_RATE=1` 和 `CTP_CAPTURE_TRADING_PARAMS=1`。

```bash
umask 077
target/debug/nautilus-ctp-tts-node --tts-native-crash-recovery \
  target/tts-probe/debug/nautilus-ctp-tts-probe "$tts_test_profile" "$tts_capture" \
  target/validation/tts-native-crash-027.json
```
