# RECOVERY-SUBMIT-GATE-007：恢复期间独立策略新单门禁

日期：2026-11-12，Asia/Shanghai。Nautilus固定`4fe0e3c3b60f05b31f8682f24609d5914ddd4267`；对应G1-04/05的V09及R01/R02/R03子项，不计完整G1通过。

**结论：单账户、单执行客户端下，候选适配器能在恢复未READY时拒绝另一真实策略的新SubmitOrder，并在恢复核对成功后放行。关闭门禁的对照确认另一策略在READY前仍能被接受，因此恢复策略自身不提交不足以保护共享客户端。完整CTP支持、全局多客户端门禁和未知提交安全仍未证明。**

## 输入与路径

沿用[ACCEPTED-RECOVERY-006](accepted-recovery.md)正常退出后的Accepted快照：Probe-001持有Long5（今日3、昨日2），原BUCKET-CLOSE平今2未成交、冻结2。完整历史、权威Accepted查询、已知零费用及独占归属均为人工前提。

[先行规格](../../../validation-probes/semantic-probe/SUBMIT-GATE.md)及[独立预期表](../fixtures/submit-gate.json)明确两次新单尝试：独立策略Gate-002经公开策略、RiskEngine及ExecutionEngine提交买开1@100。该策略不认领原合约历史，不直接调用客户端，不直接修改Cache。候选适配器在新单模拟发送之前检查共享账户会话READY；拒绝通过正常订单事件返回原提交策略。门禁条件不依赖策略或订单ID。

源进程退出后，六个恢复进程各从源缓存/冻结副本加载。恢复策略等待第一次拒绝回调后核对原订单标签、原身份、持仓、索引及完整查询；第二策略等待检查完成后发第二单。后续原平仓成交/撤余等待第二单接受回调。定时器只轮询真实回调设置的标记，不把经过一段时间解释为准备完成。

## 实际结果

共7个独立子进程、7次真实LiveNode。六项case全部满足先行预期。

| 案例 | GATE-PRE | 恢复检查 | GATE-POST | 新单模拟发送 |
|---|---|---|---|---|
| 关闭门禁观察对照 | Accepted，READY仍为false | 不执行 | 不提交 | 1 |
| 启用门禁、完整输入 | Rejected，RECOVERY_REQUIRED | READY | Accepted | 1 |
| 原订单tags丢失 | Rejected | RECOVERY_REQUIRED | Rejected | 0 |
| 位置索引丢失 | Rejected | RECOVERY_REQUIRED | Rejected | 0 |
| 客户端索引丢失 | Rejected | RECOVERY_REQUIRED | Rejected | 0 |
| 完整查询找不到原单 | Rejected | RECOVERY_REQUIRED | Rejected | 0 |

每项尝试都实际到达执行客户端，排除了只在策略侧放弃或由其他风控原因提前拦截的情况。全部拒绝理由为RECOVERY_REQUIRED，拒绝订单均属Gate-002。四个异常case中，恢复检查失败后再发的订单也被拒绝；冻结仍为今日2，原Long5不变，原单成交/撤单0。

正常恢复中，新GATE-POST保持Accepted且无成交，不创建Gate-002持仓。随后原单CLOSE-T1成交1@105，策略撤余1；Probe-001的A-I-L保持原身份，Core Long5→4、原单Accepted→PartiallyFilled→Canceled，今日冻结2→1→0、可用1→1→2，昨日2不变。Portfolio已实现5。整个恢复进程原订单提交0、成交回调1、撤单1、取消回调1。

观察对照明确记录UNGUARDED_SUBMISSION_EXPOSED：在恢复仍未核对时，GATE-PRE已通过真实命令链路并被模拟客户端接受。该行为只证明当前组合若无适配器门禁就存在缺口，不推断其他Core配置或上层编排均无法提供保护。

## 证据、检查与边界

[机器记录](submit-gate.json)保存完整输入、源节点、六例实际命令/事件/回调/断言及文件指纹。最终目录target/validation/submit-gate-run-002；源缓存/冻结在全过程字节未变，7个PID各异。门禁关闭仅用于观察对照，不是产品配置或上线行为。

首轮在源节点收到Accepted且正常停止期间触发原10秒诊断预算，尚未运行门禁case，失败日志保留于target/validation/submit-gate-run-001/source.log。五次独立写入/fsync在工作区约3.24秒，文件持久化探针预算改为60秒；业务判据不变，不据此验收性能或恢复时限。最终轮通过。

离线锁定构建全部探针、格式检查通过；接受后恢复、今昨冻结、资金/费用、费用修正、历史重建及开平意图回归另记于机器记录。根与探针manifest/lock、原持仓main.rs、上游源码保持不变。

仅覆盖普通SubmitOrder到单执行客户端的发送边界。没有覆盖SubmitOrderList、算法/模拟/其他路由、改单、断线后READY撤销、多个账户/客户端隔离、未知提交与强杀崩溃窗口。当前人工新买开单未成交，也未建模其真实保证金/冻结；不能将平仓冻结保持解释为CTP开仓资金冻结已正确。原持仓仍由单策略独占，独立提交者不证明多策略共享同一持仓的完整恢复。无真实SDK下单或柜台规则证据。

下一项应验证未知提交、写入/发送之间的崩溃点以及重启去重；并补断线时关闭READY、多客户端路由覆盖与并发。有限历史和未知费用缺口继续开放。
