# CTP-LOCALCTP-ROLLOVER-032 回放触发结算、今仓转昨与平昨

2026-11-28，使用 LocalCTP 源码 `273988397c4c1cbf6b0b9537175df4df1e96f0b8`、独立 CTP 6.7.2 ABI 和现有锁定 Rust 绑定。NautilusTrader Core 仍用 `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`。本证据来自独立本地数据库和回放行情，使用的是 LocalCTP 模拟柜台。[LocalCTP 回测模式](https://github.com/dearleeyoung/LocalCTP#运行模式说明) [机器记录与原始采集哈希](localctp-rollover.json)

## 原生 LocalCTP 验证

向 `rb2510.SHFE` 输入 `20250408` 的盘中盘口，并开一手投机多仓。随后输入同日 `17:01` 的结算盘口，等 SDK 的 `GetTradingDay()` 确实变为 `20250409`，再输入次日盘口。LocalCTP 生成了前一日结算单，查询收齐 15 个非空片段。切换前后原开仓成交号和 `OpenDate` 一致，只变更当前交易日和持仓日期桶。

| 阶段 | 净多 | 今仓 | 昨仓 | 昨仓冻结 | 可平昨 |
|---|---:|---:|---:|---:|---:|
| 第一天开仓 | 1 | 1 | 0 | 0 | 0 |
| 结算后 | 1 | 0 | 1 | 0 | 1 |
| 平昨 `4` 挂单 | 1 | 0 | 1 | 1 | 0 |
| 撤掉原平昨单 | 1 | 0 | 1 | 0 | 1 |
| 新平昨 `4` 成交 | 0 | 0 | 0 | 0 | 0 |

第一天用显式平昨尝试关闭今仓，第二天用平今尝试关闭唯一昨仓。两次收到 LocalCTP 原生拒绝，完整查询都未找到对应委托和成交，库存保持一手。最后成交回报原始开平标志明确为 `4`。三轮原生实测均通过。从第一条 SDK 回调到最终查询完成耗时约 2.5–6.9 秒。

## NautilusTrader 冷启动对账

第一进程用 LocalCTP 实际开仓委托与成交建立并持久化聚合仓位。第二进程加载同一缓存，用次日实收持仓报告对账，净多仍是一手，原开仓成交只出现一次。将原生平昨挂单、撤单和最终成交按实际顺序交给公开执行引擎接口后，Core 订单分别进入 `ACCEPTED`、`CANCELED`、`FILLED`，净仓最终为零，原持仓仅含开、平各一笔真实成交。今昨、冻结、可平昨由适配器按原始日期桶维护。两轮跨进程复验均通过，回放期间零新报单。另用实际回报变体改错开仓日期、移除昨仓冻结、改错结算单币种，三项均在初始化 Core 前拒绝。

LocalCTP 的资金查询币种为空，结算单明确返回 CNY。执行回放用结算单确认币种，并用初始快照的可用额引导账户初始化。这一过程只验证执行和库存，尚未验证完整权益或权威逐笔手续费。Core 成交费用仍为未知。

## 复现

用锁定源码的 6.7.2 头文件和同版生成的动态库。LocalCTP 回测模式会清空运行目录中的本地模拟账户数据，所以探针要求全新目录。使用已经编好的本地探针和 Nautilus 节点，命令均从项目根目录执行。

```bash
umask 077
workspace="$PWD"
vendor="$workspace/target/test-environments/localctp/LocalCTP-273988397c4c1cbf6b0b9537175df4df1e96f0b8"
library="$vendor/bin/linux/libthosttraderapi_se.so"
library_hash="$(sha256sum "$library" | cut -d ' ' -f 1)"
capture="$(mktemp -d "$workspace/target/validation/localctp-rollover.XXXXXX")"
(
  cd "$capture"
  TZ=Asia/Shanghai "$workspace/target/localctp-probe/debug/nautilus-ctp-localctp-probe" \
    "$library" "$library_hash" "$vendor/bin/linux/instrument.csv"
)
target/debug/nautilus-ctp-tts-node --localctp-rollover-replay \
  "$capture" target/validation/localctp-core-032.json
```

LocalCTP 已补齐可重复的跨日库存和适配器语义验证。TTS 公共柜台的一手留仓及 SimNow 原厂正向平昨仍各自保留独立证据。
