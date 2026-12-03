# ACCEPTED-RECOVERY-006：接受后活动平仓单跨进程恢复

日期：2026-11-12，Asia/Shanghai。Nautilus固定`4fe0e3c3b60f05b31f8682f24609d5914ddd4267`；对应G1-04、R01/R02/R03及V09子项。

**结论：在正常退出、完整人工历史、已知零手续费、单策略独占合约及明确今昨库存条件下，公开持久化后端路径能恢复已接受的平今订单，并在真实LiveNode中继续成交/撤余。两次恢复均零重发；10个异常对照均阻止READY。完整G1-04及CTP支持仍未证明。**

## 实际路径

[先行规格与复现](../../../validation-probes/semantic-probe/ACCEPTED-RECOVERY.md)、[独立预期表](../fixtures/accepted-recovery.json)沿用今日3、昨日2、平今2已接受但未成交的基线。源进程由真实策略经风控/执行引擎提交一次，在Accepted回调记录原SubmitOrder与冻结2、发送阶段ACKNOWLEDGED，正常停止后退出。父进程保存回调记录，恢复进程开始前已完成落盘。

Core公开的LiveNodeBuilder::with_cache_database_factory及exec_engine.load_cache接入实验文件后端。后端仅实现CacheDatabaseAdapter，保存Core实际提供的订单事件、账户、合约、持仓及索引，再返回CacheMap/索引；Core自身执行load_cache/cache_all。后端不持有Cache，不直接写其状态，也未修改上游。离线OrderAny::from_events只负责后端订单解码；恢复后仍运行真实客户端连接、启动对账、Portfolio和策略，未使用跳过连接的只读replay模式。

恢复进程各读源文件副本。策略on_start核对原初始化事件（含tags）、账户/订单/柜台身份、Probe-001、位置/客户端索引、完整查询中的Accepted且成交0，以及自身可见的Long5仓位与冻结账本；满足后才记录READY并注入人工后续成交。身份由Core实际缓存和策略消费者读取，不以JSON往返成功代替节点恢复。

## 实际结果

共13个独立子进程、9次真实LiveNode，全部先行预期及加强后的断言通过。

| 阶段 | 今日数量／冻结／可用 | 昨日数量／冻结／可用 | Core持仓 | 原订单 |
|---|---|---|---|---|
| 恢复并核对 | 3／2／1 | 2／0／2 | Long5 | Accepted，filled0、leaves2 |
| CLOSE-T1成交1@105 | 2／1／1 | 2／0／2 | Long4 | PartiallyFilled，filled1、leaves1 |
| 策略撤余确认 | 2／0／2 | 2／0／2 | Long4 | Canceled，filled1、leaves1 |

两次正常恢复分别读取相同源Accepted快照；BUCKET-CLOSE、A-I-L及Probe-001保持，标签仍为ctp.offset=CLOSE_TODAY。每次旧订单提交0、策略成交回调1、客户端撤单1、取消回调1，Portfolio已实现5。撤单经过真实策略到执行客户端路径，人工确认才释放余量。两次恢复不是连续重启幂等或崩溃恢复证明。

| 异常对照 | 实际保护 |
|---|---|
| 持久订单tags丢失 | 初始化事件不一致，策略记录RECOVERY_REQUIRED |
| 位置索引丢失、客户端索引丢失 | 两项均因RECOVERY_INDEX_MISSING阻断；公开对账没有自动补齐 |
| 冻结文件缺失、JSON损坏 | 实际文件读取/解码失败，节点运行前阻断 |
| 冻结数量冲突、发送阶段UNKNOWN | 账本构造检查失败，节点运行前阻断 |
| 查询错误、查询不完整 | 客户端分别报错，LiveNode启动失败，策略未启动 |
| 完整查询未找到原活动单 | 实际返回缺少原单的报告，RECOVERY_QUERY_ORDER_MISSING阻断 |

10项异常中均没有READY、旧单重发、人工成交或撤单；运行到策略阶段的账本仍冻结2，没有把未查到原单解释成拒单并释放。节点运行前的四项保护没有实际可交易节点，不能计作恢复成功。验收器显式区分正常恢复和异常保护，异常意外进入READY将使实验失败。

## 证据与边界

[机器记录](accepted-recovery.json)保留完整输入、实际Core订单事件、命令、查询、策略回调及阶段断言，另含构建文件与各阶段证据指纹。最终工作目录为target/validation/accepted-recovery-run-002；source-cache.json、source-freeze.json全过程字节未变，13个子进程PID各异。原始首轮结果另存于target/validation/accepted-recovery.json，最终轮新增损坏文件/客户端索引/查询缺单对照及更严格的READY判据。

离线锁定构建全部探针、格式检查通过；今昨冻结、资金/费用、费用修正、历史重建和开平意图五组实验回归保持原业务裁定。探针manifest/lock本轮相对CLOSE-BUCKETS-005有意新增ahash、bytes、ustr直接依赖（版本均已在既有锁文件中），记录新指纹；根manifest/lock、原持仓main.rs及上游源码保持不变。

人工查询包含完整历史和权威Accepted输入，不能代表真实CTP登录/查询覆盖、交易所冻结规则或身份关联已验证。不完整查询在客户端显式报错，尚未验证SDK分页、错误及结束标记如何得出完整性。恢复期间新提交数为0，但没有让另一独立策略主动尝试新单，故不证明全局报单门禁完备。

只覆盖正常退出后、成交前的Accepted快照。尚未覆盖强杀、写入中断、跨文件原子性、文件系统故障、已部分成交快照、恢复后再次重启、多活动订单竞争、迟到成交与撤单竞态、拆单、多策略和真实柜台。文件后端为实验实现，尚非生产持久化方案。下一步应先补全恢复期间新单门禁与未知提交/落盘发送窗口，再扩展并发及真实环境；费用和有限历史缺口继续开放。

后续[RECOVERY-SUBMIT-GATE-007](submit-gate.md)已补充单账户/单客户端下另一真实策略的普通SubmitOrder门禁及关闭门禁对照；本页原实验的未覆盖范围与指纹保持。多客户端和未知提交/崩溃窗口仍未验证。
