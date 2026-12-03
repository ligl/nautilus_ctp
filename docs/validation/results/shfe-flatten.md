# CTP-SHFE-FLATTEN-033 清仓命令和今昨多空全组合

锁定 NautilusTrader `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`，测试 LocalCTP 6.7.2 的 `rb2510.SHFE`、同账户、投机属性。以实际开仓和回放结算生成四个持仓桶，分别为昨多、昨空、今多、今空。每桶取空或有仓，共 16 个组合。每个存在的昨仓 2 手，每个存在的今仓 1 手。附加测试覆盖已有平昨冻结，以及没有仓位但存在活动开仓单。[用例、命令及原始采集哈希](shfe-flatten.json)

## 通用命令的行为

实际 Nautilus 策略调用 `close_all_positions`。观察器记录策略经过风险检查到达执行客户端的命令，禁用该路径的柜台发送。通用命令在目标合约下查询本策略持有的 Core 仓位，并对各仓位发一笔反向 `MARKET`，默认 `reduce_only=true`。若调用时未传标签，命令不含 CTP 开平标志。传入的标签会复用于每一笔生成的订单。这个接口也没有产生撤单命令。[锁定版 NautilusTrader 策略实现](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/trading/src/strategy/mod.rs)

以下用同一方向表示最小的四种今昨仓组合。平多发卖，平空发买。两边有仓时分别处理。

| 该方向期初库存 | 通用清仓发出的命令 | CTP 清仓按桶发送 |
|---|---|---|
| 空仓且无活动委托 | 0 笔 | 0 笔 |
| 仅今仓 1 手 | 1 笔共 1 手，开平未指定 | 平今 `3` × 1 |
| 仅昨仓 2 手 | 1 笔共 2 手，开平未指定 | 平昨 `4` × 2 |
| 昨仓 2 手、今仓 1 手 | 1 笔共 3 手，开平未指定 | 平昨 `4` × 2，加平今 `3` × 1 |

四桶齐全时，Core 保有独立多、空仓位。虽然净仓为零，通用命令仍分别发出卖 3 手和买 3 手。按桶提交时共有四笔，两个方向各一笔平今和一笔平昨。另在清空行情缓存的对照中，Core 以 `MARKET_PRICE_UNAVAILABLE` 拒绝了两笔通用市价单，执行客户端收到零条报单。

## 柜台结果与清仓完成条件

主矩阵共取得 32 笔真实 LocalCTP 子单成交，并观察到 48 次把整侧数量放进不足日期桶的拒绝。今昨同侧分别持有 1、2 手时，用平今 `3`、平昨 `4` 或普通平仓 `1` 一次报 3 手均被拒绝。拒单后仓位无变化。SHFE 普通平仓按昨仓处理。[上期技术 CTP 客户端开发指南 §4.2.7.1](https://github.com/ctp-api/CTP-Quantitative-Trading/blob/main/CTP%20Client%20Development%20Guide.md)

分桶策略通过 Nautilus 的普通 `submit_order` 生成显式带 `ctp.offset` 的减仓限价单。所有观测到的方向、数量、开平意图都与 LocalCTP 实测的子单一致。Native 路径对每笔子单等真实成交并复查，只有对应桶扣减，最终四桶和冻结归零。再运行一次计划得到零笔。试验先平昨再平今，用于固定回归顺序。

已有平昨挂单时，冻结对应桶 1 手，清仓计划须先核对活动委托。撤销原单后冻结解除，按当前库存重新计算。空仓但仍有活动开仓单时，通用清仓发出零笔命令。分桶清仓试验先撤开仓单，再确认四桶和活动委托均归零。

满足清仓语义的方案是由适配层或策略层协调。先明确账户、合约、套保属性和多空方向，停止该范围的新开仓，处理相关活动委托并重查，再按今昨分桶发独立子单。清仓完成以成交和最终查询为准，所有目标桶及相关活动委托都归零。拆分可用 NautilusTrader 公开接口表达，无需改 Core。部分成交、撤单竞态和拒单后的整组续作属于清仓任务的后续状态，当前矩阵验证了整笔成交与已有挂单清理。Native 试验和 Nautilus 命令观测分别运行，生产适配器的在线清仓编排仍待接线。

## 复现

使用 [LocalCTP 6.7.2 的构建方式](../../../validation-probes/tts-probe/README.md#localctp-672-回放跨日)。下例选全四桶用例。原生探针的 `--flatten-case` 接受 `0`–`15`、`frozen` 和 `pending-open`。用例数字的四位分别控制昨多、昨空、今多、今空，由最低位起。

```bash
umask 077
workspace="$PWD"
vendor="$workspace/target/test-environments/localctp/LocalCTP-273988397c4c1cbf6b0b9537175df4df1e96f0b8"
library="$vendor/bin/linux/libthosttraderapi_se.so"
hash="$(sha256sum "$library" | cut -d ' ' -f 1)"
capture="$(mktemp -d "$workspace/target/validation/localctp-flatten.XXXXXX")"
(
  cd "$capture"
  TZ=Asia/Shanghai "$workspace/target/localctp-probe/debug/nautilus-ctp-localctp-probe" \
    "$library" "$hash" "$vendor/bin/linux/instrument.csv" --flatten-case 15
)
target/debug/nautilus-ctp-tts-node --localctp-flatten-observe \
  "$capture" generic target/validation/flatten-generic.json
target/debug/nautilus-ctp-tts-node --localctp-flatten-observe \
  "$capture" split target/validation/flatten-split.json
```
