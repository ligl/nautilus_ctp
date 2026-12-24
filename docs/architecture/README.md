# Adapter 架构

| 要回答的问题 | 现行入口 |
| --- | --- |
| 谁拥有订单、持仓、账户和市场事实？ | [领域边界](ctp-domain-refactoring.md) |
| 哪个模块负责连接、行情、执行与恢复？ | [Adapter 运行契约](ctp-refactoring-implementation.md) |
| Nautilus 如何使用这些能力？ | [锁定版本的上游消费契约](nautilus-adapter-contract-study.md) |
| 原厂 SDK 能提供哪些事实，证据边界在哪里？ | [CTP 6.7.13 协议研究](ctp-protocol-and-domain-study.md)；[六所交易规则研究](exchange-rules-study.md)（研究证据，而非现行接口） |

现行契约由领域边界、运行契约和专题设计共同组成。研究中的旧候选、逐轮结论与样本不覆盖后续接受的设计；上游消费契约有锁定 revision 的适用边界。按领域查[详细设计与源码](../design/README.md)。生产准入与未验证项目见[上线清单](../testing/production-readiness.md)，历史结果见[验证索引](../testing/README.md)。研究结论不代替目标 SDK、账户或柜台的验证。
