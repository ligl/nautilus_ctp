# D03–D06：G1 最小语义契约

状态：实验规格v0；[双向持仓/有限历史Core子项](validation/results/position-recovery.md)已有运行证据，完整契约未验收；不是生产适配器的最终协议。配套[关键实验](validation/cases/g1-public-api.md)。

约束补充：本契约是待验证方案，不是 CTP 的权威定义。以 [CTP 需求 R01–R12](ctp-requirements-map.md)为外部输入检查其充分性；每个 fixture 要标明来自 SDK 结构、官方规则、真实样本还是故障注入。缺官方行为/市场规则时，结果限于假设范围，不能只因本契约通过就判定满足 CTP。

字段级补充以[CTP 语义映射规格](ctp-semantic-contracts.md)为准：今昨仓、查询覆盖、身份关联和未知费用均有独立算例。G1 固定零费率仅为链路测试输入，不能回避 GAP-FEE；账户等式满足也不能代替 GAP-BALANCE 的语义验证。

## 公共路径和模型边界

mock 客户端通过公开工厂创建，由真实 LiveNode/Engine 驱动。测试可观测事件和 transport 请求，但不能直接写 Core Cache 来制造通过结果。输入是模拟规范化事件，不冒充已确认的 CTP SDK 字段映射。

首次切片使用账户 `A`、策略 `S`、模拟合约 `I`、整数手数、价格步长 1、乘数 1、币种 CNY。固定时间由 fixture 给定，禁止以 sleep 猜测事件完成。每例隔离状态，等待指定事件及状态收敛；实现时统一配置 10 秒测试超时，超时失败并记录最后状态，不代表生产时限。

## 最小映射与校验

| 逻辑字段 | G1 契约 | 断言/恢复要求 |
|---|---|---|
| 账户/合约/策略身份 | 独立标识，不用裸合约代码或净持仓代替复合身份 | 重启及报告顺序变动不改变映射；不同账户不共享关联 |
| position identity | 先试 Account × Instrument × Direction 的稳定标识；G1 固定单一投机属性 | Core PositionId 与 venue_position_id 分别记录，不假定必然一一对应；同侧聚合规则可追溯 |
| 数量/冻结 | 账本记录 long/short × today/yesterday 的总量和冻结，available=total-frozen | 每个 bucket 满足 0≤frozen≤total；冻结属于活动订单且不得重复计入 |
| 开平意图 | 候选 tag `ctp.offset=OPEN/CLOSE/CLOSE_TODAY/CLOSE_YESTERDAY`，大小写及值严格校验 | 必须恰有一个有效值；缺失/冲突/未知值拒绝且 transport 请求为零；其他非 CTP tag 不受影响 |
| CLOSE | 仅在规则解析能唯一对应一个报单时允许；G1 不自动选择今昨仓 | 含糊时拒绝，不静默变为平今/平昨；规则映射留给市场规格 |
| Order identity | ClientOrderId 是本地命令身份；mock venue order ID、session tuple、trade ID 分开保存 | 相同订单不得因超时重发；不同会话复用局部引用不碰撞 |
| Fill identity | mock 用 Account × TradingDay × Exchange × TradeID 作为实验去重键 | 此键仅为实验假设，真实键待 SDK fixtures 核对；Trade 结构没有 FrontID/SessionID，不得要求直接从 Trade 读取；payload 冲突须告警并停止安全收敛 |
| 时间 | 显式区分 event/init 时间及 TradingDay；G1 使用固定值 | 不从 UTC 日期推导交易日；时间字段不丢失 |
| 均价 | 报告可含或不含均价；两种情况分开测试 | 省略均价只能作为待验证替代路径，不能用隐藏必要信息换取 PASS |
| 账户快照 | G1 固定 total=100000、free=90000、locked=10000 CNY | 只证明事件消费及快照保真，不推广到实际保证金/盈亏公式 |

CTP 适配前必须补 R02 的按市场行分组规则，不能由 Position/TodayPosition/YdPosition 字段名直接推导通用公式。R09 中 Trade 没有逐笔 commission，实验中的零手续费不是从原始 CTP Trade 读取，真实费用来源与分配待定。

[ORDER-INTENT-004](validation/results/order-intent.md)已验证Tag候选通道在正常策略路径及独立进程订单事件重建中的保真；实际编排路径和完整节点恢复仍须分别验证。未经验证的编排模式保持未知。真实 HedgeFlag、交易所路由和 CTP 字段宽度/编码等不在此模拟契约中默认确定。

[CLOSE-BUCKETS-005](validation/results/close-buckets.md)验证了单策略、单活动订单下的今昨可用量门禁及正常接受/部分成交/撤余冻结序列，并与实际Core持仓、订单和策略回调比对。该保护位于适配器；并发、乱序、跨进程冻结恢复及真实冻结字段解释仍待验证。

## 连接、恢复与提交状态机

MD 状态：DISCONNECTED → CONNECTING → READY → DISCONNECTED；保存期望订阅集合，READY 后恢复，不能改变 Trader 订单状态。

Trader 状态：DISCONNECTED → CONNECTING → INITIALIZING → RECONCILING → READY；认证/登录/结算/查询在 INITIALIZING 内分别记录完成条件。任一步失败、历史不足或快照覆盖不明确时进入 RECOVERY_REQUIRED，禁止新提交，保持事实可查询；只有权威证据充分且对账成功才能回 READY。

READY 条件是连接、账户、合约、持仓/订单/成交覆盖及恢复条件全部满足，不能仅看 is_connected。连接与业务就绪由适配器分别表达，不能谎报连接状态来掩盖业务故障。G1 同时记录 manager 是否就绪及适配器 gate，二者任一未满足均不能发送新订单。

提交状态：INTENT_DURABLE → MAY_HAVE_BEEN_SENT → ACKNOWLEDGED / REJECTED / UNKNOWN。发送前先持久保存身份与意图，并记录可能已发送；崩溃在发送边界两侧都按 UNKNOWN 处理。仅在发送操作确定未发生时，才允许标记 NOT_SENT 并按显式策略重新处理。超时、断线、查询缺失不是拒单证据；UNKNOWN 保留身份及冻结，等待可关联的权威回报。

成交以唯一真实回报为事实；OrderStatus 不能代替缺失 Fill。G1 候选启用 retain_unresolved_submissions 和 requires_authoritative_fills；查询未完整成功时不得声明 bulk position coverage。它们能否在 LiveNode 实际生效必须测试，特别是 authoritative fills 并不关闭全部持仓修正。

## 持久化与崩溃窗口

G1 后端可用测试目录中的本地持久存储，但必须销毁进程内对象并从文件恢复；重建对象但复用内存不是持久化证明。真正的进程崩溃/强杀及 fsync/文件系统保证在 G2 另验。

| 窗口 | 必须成立 |
|---|---|
| 意图记录前失败 | 零 transport 请求，无已提交状态 |
| 意图落盘后、发送前 | 恢复能区分确定未发与可能已发；后者先查询，不盲目重发 |
| 发送后、ACK 前 | UNKNOWN；冻结与关联保留，重启不重发 |
| Fill 收到后、中途落盘 | 重放不多记、不漏记；去重记录与账本更新须原子或可重放恢复 |
| Core 已处理、适配器尚未确认完成 | 重启不能静默丢失，也不能向 Core 重复增加成交，实际恢复通道待 G1 证明 |

需要保存：schema 版本、账户身份、订单意图/tags、局部及 venue 身份关联、发送阶段、去重键及回报内容校验、账本/冻结、交易日和回放位置。恢复遇到无法解释的版本、损坏记录、冲突回报时维持 RECOVERY_REQUIRED，不能用空库启动当作成功。

## 尚未解决的设计问题

1. Core 原生持久化/事件恢复与适配器日志如何保持一致：通过公开恢复机制实验决定，不能提前承诺跨库原子性。
2. 同侧多策略持仓与聚合 venue identity 的关系：G1 单策略不证明 V11。
3. 查询完成标记及快照边界、trade 去重键真实唯一性、今昨/套保维度：待实际 SDK 与 G2 规格补齐。
4. 运行已确认公开generate_missing_orders配置影响真实LiveNode恢复路径；关闭后完整/已有历史的稳定身份子项通过，冷有限历史被阻止。不能据此声称无合成即可完整恢复；without_synthetic_reports与hedge跳过逻辑的边界见运行记录。
