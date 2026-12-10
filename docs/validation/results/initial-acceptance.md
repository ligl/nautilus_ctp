# CTP-INITIAL-ACCEPTANCE-025 首个交易切片的四项验收

> 历史研究记录：原验收编号与实验程序仅对应其记录版本；退役工具使用 [冻结历史版本](../history.md) 复现。现行能力与验证入口见 [当前索引](../README.md)。

2026-11-28，锁定 NautilusTrader `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`。TTS 6.7.11 和原厂 SimNow 6.7.13 独立构建，使用各自授权的模拟账户。范围为单账户、单策略、`rb2701.SHFE` 投机多头和一手限价订单。整个实验未改 Core。结果与环境原始文件的 SHA-256 收录在[机器记录](initial-acceptance.json)。

| 验收项 | 本批结果 | 仍需的证据 |
|---|---|---|
| 1. 策略直达柜台及开平库存 | TTS 和 SimNow 均通过开仓、挂平今、撤单、再平今清仓。Native 和 Core 最终零仓，独立只读查询无活动订单 | 实际昨仓、平昨、跨结算有仓转桶。两次成功交易均在各自同一 Trader 交易日内 |
| 2. 费用、资金及净损益 | 两环境均用同一 SDK 会话的空仓可用现金初始化 Core 风控。柜台资金口径、保证金、冻结及本轮净损益差额已量化 | 两环境的逐笔费用权威来源、非零持仓时的完整账户权益及跨结算仍阻断严格账务验收 |
| 3. 有限历史及未知提交 | 实收变体下，缺权威成交、同键冲突、未知单无匹配及同 OrderRef 异会话均阻止 LiveNode。经核对的本地成交补齐有限历史后恢复。TTS 在线注入回报丢失后，由完整查询认领原活动单，零重发。SimNow 首次没有即时回报，私有流回放查明明确拒绝 | 生产发送前的持久意图及进程间未知提交成功分支仍待验 |
| 4. 原厂 SDK 交易复验 | SimNow 通过同一策略的当日闭环，实测必须处理结算确认和立即成交的回报次序；原厂费率和资金有额外差异 | 平昨、跨结算以及完整账务需同样本证明 |

## 策略与原生柜台

有界探针负责验证账号为空仓、没有活动委托、合约和盘口有效，然后给出该试验允许的阶段和报价。真实 Nautilus 策略通过 `submit_order` 和 `cancel_order` 发命令，经历风控和公开 ExecutionClient。Rust SDK 子进程核对命令意图与有界阶段匹配后才执行 `ReqOrderInsert` 或 `ReqOrderAction`。成功样本每个环境3笔委托、1笔撤单。SDK 的原始 OrderRef 与 Core ClientOrderId 在请求记录中关联，成交通知往回映射后由原策略观察。根据实际柜台开平标志，买开为 `0`、卖平今为 `3`。挂单、撤单后的 `ShortFrozen` 都是 `0 → 1 → 0`。Core 保留减仓属性，CTP 业务标志仍保留在适配器。

TTS 成交编号7757和7759。SimNow 成交编号2707和2726，SDK 返回的系统号与交易编号有前导空格，关联时规整，撤单 SDK 请求仍使用原生系统号字段。SimNow 首次请求的同步返回为成功，但当前会话没有收齐委托结果。独立查询没有该委托，使用私有流 `RESTART` 查到该请求的错误42。锁定SDK的错误定义为结算结果未确认。查明拒绝后按测试账户范围完成结算确认并开始新试验。原厂立即成交的委托在有系统号的情况下直接进入全成交状态，之前没有 TTS 样本常见的工作态。适配层据系统号和柜台确认的订单状态建立身份，持仓只由成交通知更新。首个修正前的成交探针对已开仓做了原生保护清仓，成功记录使用之后完成全部策略命令的那一轮。[上期技术 CTP 客户端开发指南](https://github.com/ctp-api/CTP-Quantitative-Trading/blob/main/CTP%20Client%20Development%20Guide.md)

## 账务裁定

| 当前轮账户差额 | TTS | SimNow |
|---|---:|---:|
| 新开一手后占用保证金 | 2157.40 元 | 4926.40 元 |
| 挂平今期间新增手续费冻结 | 0 | 3.114 元 |
| 平仓毛损益增量 | −20 元 | −10 元 |
| 账户累计手续费的两段增量 | 3.12、3.11 元 | 3.084、3.083 元 |
| 同交易日费率推算的单笔原值 | 3.11282、3.1108 元 | 3.079、3.078 元 |
| 毛损益减实际累计手续费增量 | −26.23 元 | −16.167 元 |

TTS 五个快照中，`Balance−Available` 可以由资金保证金占用、冻结、累计费用与平仓损益解释。本次持仓浮盈为零。按同日全部成交原值先累加再取分，与账户手续费检查点逐一吻合。SimNow 五个快照中，`Balance−Available` 与在仓保证金和冻结吻合，提交平今的费用冻结在撤单后解除。同日费率推算比实收账户手续费增量每笔低0.005元，现有样本不足以归因差额。两边初始空仓均使用 SDK 可用现金构造风控状态，SimNow 保留原始小数精度作为证据，进入该风控试验时只保守取到分。实时成交字段没有逐笔费用，桥接发给 Core 的 `OrderFilled.commission` 为 `None`。表中的末行是账户差额计算的业务净损益。

TTS 请求了 `20261128` 与 `20261127` 两个结算日的结算单。SimNow 请求了当前会话的前一交易日 `20261126`。三次均成功终止且无正文。结算确认成功、结算单可得及权威逐笔费用分别验收。

## 有限历史及未知报单

026 用[018 的实收通知、委托与成交查询](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-working-close-recovery.md)重放故障。将完整成交流裁到只有平今一笔时，虽然持仓查询报告为0，缺开仓成交时仍拒绝进入运行。当本地保留且已核验的原始两张成交通知补齐历史时，恢复两笔真实成交及零仓。同一成交键的价格产生冲突时拒绝恢复。对未知提交，按原交易日、FrontID、SessionID、OrderRef、合约、方向、开平、数量和价格核对，精确匹配得到原活动单及余量1；查询无匹配或 OrderRef 属于另一 SessionID 时保持未决，启动阻断。原生进程强杀后未知报单的正向路径仍待实测。

另外在运行中的 TTS 策略试验中为同一笔真实挂单注入确认回报丢失。适配层暂缓把原委托工作态交给 Core，等待本次完整委托查询。用原发单交易日、会话、委托引用及限价和开平匹配后，只用查询结果送出系统号7812的确认。策略随后用该系统号撤销并清仓，原挂单零重发。独立只读账户复核零持仓、零活动委托。该试验覆盖同会话的在线缺回报恢复。复现时给下面的 TTS 策略命令设置 `CTP_BRIDGE_QUERY_ACK=1`。

后续 027 补齐旧 Nautilus 进程被强杀后的未知提交成功分支。新 Trader 会话查回原单和冻结，新 Core 保留原策略归属，原委托零重发。[跨进程实测](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-native-unknown-submit.md)

```bash
umask 077
target/debug/nautilus-ctp-tts-node --tts-finite-recovery \
  target/test-environment-state/tts-7x24/run-1795793186397847896-5 \
  target/test-environment-state/tts-7x24/run-1795793247443943275-3 \
  target/validation/tts-finite-026.json
```

## 策略链路复现

SDK 构建间隔离 6.7.11 和 6.7.13。两个命令都要求使用打开 `orders_enabled` 的实验副本。SDK 子进程强制校验模拟前置、本机凭据和单一合约，配置示例本身保持只读。命令中的市场输入目录来自只读采集，资金与仓位在执行时用新的 SDK 会话查询。

```bash
target/debug/nautilus-ctp-tts-node --tts-strategy-bridge \
  target/tts-probe/debug/nautilus-ctp-tts-probe "$tts_test_profile" "$tts_capture" \
  target/validation/tts-strategy-025.json
target/debug/nautilus-ctp-tts-node --simnow-strategy-bridge \
  target/simnow-probe/debug/nautilus-ctp-simnow-probe "$simnow_test_profile" \
  config/test-environments/simnow.local.toml "$simnow_capture" \
  target/validation/simnow-strategy-025.json
```
