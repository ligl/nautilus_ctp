# CTP-ACCOUNT-FLATTEN-034 全账户清仓命令联测

业务入口 `flatten_all(request_id)` 绑定当前 adapter 账户。命令无合约、方向、今昨或数量参数。账户级编排由 adapter 负责，注册到 Nautilus 的内部组件只使用公开订单 API 转发已经拆好的子单。调用方只发一次清仓请求。[机器记录与原始日志哈希](account-flatten.json)

本轮联测使用 LocalCTP 6.7.2、两个 SHFE 模拟合约 `rb2510` 和 `hc2510`，覆盖同账户、投机属性和空投资单元。Nautilus Core 保持锁定版本 `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`。LocalCTP 账户与订单目录按试验隔离。

## 正常处理

1. adapter 全量查询账户委托、持仓、持仓明细、成交和资金。交易回报导致查询版本变化时重查。
2. adapter 记录并撤销两笔活动委托，一笔待开仓单与一笔冻结昨仓的平仓单。用完整原始身份定位撤单。确认两笔终态后再重算全部库存。
3. adapter 按实际查询的合约、方向和今昨拆出五笔减仓子单。每笔经 Nautilus 风控和执行客户端，随后发送给 LocalCTP。每笔柜台成交及其影响都和原指令核对，按原成交号回送 Core 后才继续。全账户原有 7 手库存，最终两合约、多空、今昨、冻结和活动委托均为零。Core 聚合仓位也归零。
4. 对已完成的请求用相同 `request_id` 再调用一次，返回已保存状态，SDK 报单及撤单计数没有变化。

## 异常与重复请求

| 场景 | 断言 |
|---|---|
| 账户起初空仓，但有活动开仓单 | 先撤该开仓单，子单 0 笔，再经全量查询确认完成 |
| 第二笔子单被拒 | 首笔成交保留，柜台原生拒单进入 Core。任务为 `BLOCKED`，报告已确认剩余 5 手，后续子单 0 笔 |
| 柜台首笔成交后丢失响应 | 原始 SDK 采集有真实成交，adapter 只知道其已送出。任务为 `RECONCILIATION_REQUIRED`，将最近的余仓标为尚未确认。同一请求重入不会再报 |
| 相同请求重入 | 用无效 SDK 路径调用仍能返回已有状态，原生采集文件哈希保持一致 |

拒单试验仅在独立 LocalCTP 账户，把第二笔在 SDK 侧的数量改为超过该日期桶库存，由柜台异步拒绝。响应丢失试验让 LocalCTP 确认成交后关闭通讯，adapter 保留了持久送单记录。该轮证明状态停住和重入零重发。同交易日首笔子单的跨进程恢复已另行验证。[清仓中断恢复](account-flatten-recovery.md)

每次可能改变库存的发送前将子单及其原生身份同步落盘，完成要求完整终态查询。当前验证使用单个 LocalCTP 账户，包含已验证的 SHFE 单腿期货属性，部分成交、日切或外部账户活动导致无法对账时进入待核对状态。Core 风控账户使用本地执行试验的可用额，费用和完整权益仍由独立账务验收。

## 复现

使用 [LocalCTP 6.7.2 的构建方式](../../../validation-probes/tts-probe/README.md#localctp-672-回放跨日)。从项目根目录运行：

```bash
umask 077
workspace="$PWD"
vendor="$workspace/target/test-environments/localctp/LocalCTP-273988397c4c1cbf6b0b9537175df4df1e96f0b8"
library="$vendor/bin/linux/libthosttraderapi_se.so"
hash="$(sha256sum "$library" | cut -d ' ' -f 1)"
scratch="$(mktemp -d "$workspace/target/validation/account-flat.XXXXXX")"
target/debug/nautilus-ctp-tts-node --localctp-flatten-all \
  "$workspace/target/localctp-probe/debug/nautilus-ctp-localctp-probe" \
  "$library" "$hash" "$vendor/bin/linux/instrument.csv" \
  "$scratch/job" flatten-001 success
```

各故障试验须另开作业目录，模式为 `reject`、`lost-reply` 或 `empty`。相同目录和请求 ID 则用于验证重复请求行为。
