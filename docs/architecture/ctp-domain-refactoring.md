# CTP Adapter 的领域边界

Nautilus 定义客户端接口和订单、持仓、账户、缓存及对账的生命周期。CTP SDK 提供原生事实、可执行的操作和外部约束。Adapter 的任务是交付 Nautilus 所需的事实，不是复刻柜台系统。事实有效、标准报告可表达、Core 已成功应用、柜台允许执行这四件事分别判断。

## 身份、资金与归属

- **Venue** 是统一接入边界 `CTP`。**Exchange** 是合约实际市场，在定义中保留 MIC 和必要的原生 ExchangeID，不是第二个资金账户。
- **Instrument** 使用 `<NormalizedContract>-<ExchangeMIC>.CTP`，原始代码保留在 RawSymbol。Live、Replay 与 Backtest 用同一身份；不能从 Venue 或猜测的年月恢复真实交易所或交割合约。
- **Account** 对应真实资金边界；同一账户的跨市场敞口、资金与保证金不按交易所复制。区分登录用户、投资者、资金账户和 broker。Core 持有标准账户和逻辑持仓；原生今昨库存、冻结、可平量及适用费率仅服务于需要该事实的消费者。
- **Adapter** 持有会话、原生身份关联、已交付事实的见证与必要转换状态。策略归属、订单状态机、Portfolio、持久化和标准对账由 Core 所有；不在 Adapter 另建 OMS、资金账本或通用对账引擎。

## 数据与操作的边界

CTP 行情是快照。快照中的累计量不等同逐笔成交，计划交易时段不等同实际开市；没有证据的窗口不作为完整行情提供。行情投影、历史与回放遵守相同的合约身份和领域时间。

柜台报告可以合法地与 Core 不一致，差异通常是对账的输入。显式合约范围不能被当作全账户仓位，未返回的行不能随意当作零；未知费用、仓位身份和未决提交不能猜测。网络已连接、启动对账结束、可以报单是不同状态。费率计算与最终柜台实收、物理库存与逻辑仓位也分别验证。

以锁定的 Nautilus 实际消费者和 CTP 原生事实核对新增能力。对行为、证据与尚缺条件的具体边界，见[运行契约](ctp-refactoring-implementation.md)、[上游契约](nautilus-adapter-contract-study.md)与[上线清单](../testing/production-readiness.md)。
