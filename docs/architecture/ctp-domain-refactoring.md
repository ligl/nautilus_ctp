# CTP Adapter 领域重构设计与验收

日期：2026-12-05。状态：领域边界和开发方式已确认；R0 静态设计已完成，C 已通过清理回归，S 已通过验收，R1 开始实施。下列旧基线仅是原始研究依据，不是当前构建 pin。审查基线 main@9f4bceb6e7ee9168bf52cb90a7f76005aed7ec19；锁定 Nautilus 4fe0e3c3b60f05b31f8682f24609d5914ddd4267。参考 develop c09af0cc46a627ebab1f16725307c98640ce32c9。本文作为后续重构的权威入口，优先于既有文档中与本文冲突的目标描述；历史源码行为和实验记录不因此改变。

具体模块、接口、数据流、状态机和编码验收统一维护于[重构编码设计规范](ctp-refactoring-implementation.md)，不再另建互相冲突的编码方案。本文保持领域原则与项目约束的权威性；编码规范不得违反这些原则。

## 1. 领域边界

**已确认领域契约（2026-12-11，取代2026-12-05的真实交易所 Venue 规定）**：Nautilus 通过 Adapter 与 CTP 柜台交互。CTP 是统一 Nautilus Venue 和接入边界，Account 是资金边界，Exchange 是合约实际市场及规则属性，Instrument 是交易对象。Live、Replay、Backtest 使用同一套 InstrumentId（Venue=CTP），实际交易所保留于 Instrument.exchange（MIC）、必要原生 ExchangeID 和原始订单/成交身份；RawSymbol 保留 SDK 原文。每个真实资金账户独立，同一账户跨市场共享资金、保证金及风险，不复制或人为拆分。单一原生模拟 CTP Venue 对应一个模拟资金账户，不新增跨 Venue 资金共享机制或双 Venue 兼容模式。账户风险与恢复覆盖真实全范围，未知市场不得静默排除。InstrumentId 固定格式 `<NormalizedContract>-<ExchangeMIC>.CTP`，Symbol 固定为 `<NormalizedContract>-<ExchangeMIC>`；所有合约均携带实际市场 MIC，使用连字符而非内部点，不依赖是否发生重名。Venue=CTP，Exchange 为同一真实 MIC，RawSymbol 保留 SDK 原文。 具体合约年月规范化、MIC 映射、历史迁移及运行验收见[总规范 §13.20](ctp-refactoring-implementation.md)，尚未完成，不据此宣称当前代码已经迁移。

| 边界 | 含义 | 不承担的职责 |
|---|---|---|
| CTP 接入服务 | MD/Trader SDK、前置、认证、会话、请求及回调 | 不按交易所拆分连接或资金 |
| Account | 权威资金、保证金、冻结、可用资金、账户级执行和恢复 | 不按 Exchange 复制账户 |
| Exchange | 合约市场身份、交易日历、开平和撮合规则、结算、原生身份作用域 | 不是 Adapter 连接主体或资金所有者 |
| Instrument | 具体交易对象及价格、数量、合约属性 | 不改变真实市场身份 |

CTP 的交易所对连接和资金组织是隐式的，但市场身份及规则必须明确。多个真实资金账户仍须独立；登录用户、投资者、资金账户、broker、环境及客户端 ID 不得未经验证直接等同。

一个真实资金账户 → 一个 Nautilus Account → 一个 ExecutionClient，统一 Venue=CTP、AccountId issuer=CTP；实际账户部分按 broker/investor/environment 等权威身份确定。支持的真实市场范围是业务能力限制，不是 Nautilus 多 venue 路由或资金边界。MD 按实际行情接入环境组织会话，订阅使用合约标识；Trader 按真实交易接入及账户组织。不得将 CTP 伪装成六个独立交易平台。

## 2. 开发方式

领域建模 → 上游机制研究 → 整体架构设计 → 编码设计 → 重构实现 → 独立验收 → 工程审查。以审查报告的 37 项问题为验收追踪基线，不逐项打补丁。现有实现只是工程资产，不是新设计的约束；复用语义正确的实现，替换错误模型，清理失效状态、接口、兼容层、代码和文档。无须全量推倒重写，不新增无消费需求的抽象、单例或重复缓存。坚持 Rust、单一事实来源、状态所有权清晰、高内聚低耦合、类型约束与明确错误语义。不修改 Core、不绕过 Core 事件和报告直接写 Cache。

上游参考按语义选取：IB 的接入服务与市场分离；OKX/Binance 的客户端通用机制、回报与标准成交；Betfair 的按价格累计量增量投影。Betfair 按价格分桶累计量与 CTP 全合约累计量并不等价，不直接搬用其成交分配算法。锁定版本用于实施依据，develop 用于学习与演进比较。

## 3. 重构范围及关闭方向

| 工作包 | 根因及目标 | 主要验收 |
|---|---|---|
| WP-01 行情 | 重复累计量基线、时间和连续性混杂；以单合约统一观察事实投影原始快照、Quote/Book、兼容 TradeTick、Bar | 回退、重复、未来/乱序、缺口、重订阅、单边盘口、LastPrice、量价信息损失及 Core 消费 |
| WP-02 Calendar / Bar | 计划时段与观测证据分离；按声明的窗口及可归属量价发布 | 未知不等于休市，跨日/竞价/收盘/断线不错误归属；不完整窗口不伪装完整 Bar；以独立样本验收 |
| WP-03 账户与路由（P0） | 删除资金账户与交易所强绑定的目标设计；统一资金及全账户风险 | 单一 CTP Venue 下不同真实市场合约共享同一资金，不重复投影；RiskEngine/Portfolio/Cache/报告/多账户隔离及未知市场风险验收 |
| WP-04 订单成交库存 | 原始身份、开平、今昨、冻结及实收费用；策略生命周期复用 Core | 零重发、原身份唯一、量价守恒、跨自然日、可平量不重复扣减、外部及多策略归属 |
| WP-05 恢复对账 | 权威查询切面、会话代次、应用结果、持久化和状态收敛 | 未完整验证或 Core 尚未收敛不可交易；断线新增成交、跨日、重复事件及进程重启 |
| WP-06 工程 | 生命周期、回调背压、查询限流、故障注入、版本管理、独立 oracle | SDK 资源释放及异常路径、真实节点、性能、可维护性和文档一致性 |

TradeTick 的快照兼容投影须声明价格/成交时刻/方向精度限制；不得虚构逐笔事实。统一观察状态不预设必须新增类型；日历保持计划事实职责，重新审查现有设计与 Bar 边界。Bar 完整性是可证明的快照观察及聚合契约，而非恢复真实逐笔。优先复用正确的既有实现。

执行领域需清理 CtpExecutionClientConfig.exchange、账户 issuer 必须等于 Exchange、按 venue 截断 ExecutionCoverage / RecoveryBaseline 等错误边界；具体 Rust 接口、字段和 ID 编码仍待设计。账户查询覆盖其完整实际敞口，尚未支持的市场必须保留为风险/恢复事实或明确阻断执行，而非过滤后声称账户完整。Core 持仓与 CTP 今昨、冻结、套保、投资单元库存区分，避免同一资金/数量重复记账。

## 4. 上游兼容性门禁

锁定源码证据（静态确认，不代表运行通过）：
- [ExecutionEngine::register_venue_routing](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/engine/mod.rs#L612-L640) 支持一个客户端注册多个 venue 路由。
- [RiskEngine::order_account_id](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/risk/src/engine/mod.rs#L1311-L1342) 支持按路由选择账户。
- [Portfolio::resolve_account_for_instrument](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/portfolio/src/portfolio.rs#L3485-L3502) 明确考虑 IB 式 provider account，但部分其他查询仍依赖 venue 或显式 account。
- MassStatus 的 venue 语义、Portfolio 所有消费路径、账户状态和保证金投影、跨市场风险与恢复必须实际验证。统一 CTP Venue 是已批准的领域身份调整，不是运行规避手段；禁止临时改写 ID、复制资金、伪造报告或忽略未支持市场规避缺口。上述旧多 venue 路由研究仅保留为历史依据。

交易就绪必须蕴含同代权威事实已验证、Core 已应用并收敛、账户全范围风险可知且相关命令能力验收通过。传输在线、查询结束、消息入队与对账完成分别定义。不具备公开接口闭环时保持门禁。

## 5. 阶段及验收

D0：完整领域建模和整体架构审查；D1：分工作包编码设计，明确数据流、状态所有权、错误契约与独立测试；D2：重构行情及聚合，账户兼容性探针并行；D3：统一账户、最小执行与恢复纵向链路联合重构；D4：完整专项验收、性能和文档审查。D0/D1 未完成不得将本文候选直接当生产接口。WP-03、WP-04、WP-05 的相关门禁同时闭合前不得开放真实报单。

现有研究探针及静态报告是有限证据。测试基于独立业务事实、反例和原生消费者，拒绝用当前实现输出当 oracle。保留原始审查报告问题编号，记录问题与新设计/测试/commit 的映射；问题关闭必须有适用范围及独立证据。历史验证记录保持原貌。本次仅同步设计裁定，不宣称已重构、编译或运行验收。

相关入口：[开发原则](../development/ctp-adapter-development.md) · [当前实现及设计](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/ctp-rust-adapter-design.md) · [语义契约](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/ctp-semantic-contracts.md) · [验证总计划](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation-plan.md)。


**2026-12-10 R1 语义收敛：** [实施契约 §13.9 与 §13.15](ctp-refactoring-implementation.md#1315-r1-领域语义终审及整体实施授权2026-12-10) 为当前费用及 R1 细化依据。计算手续费不是柜台实收，账户资金以柜台报告为准，策略经济状态由 Core 管理；费率缺失不能阻止已确认真实成交交付。逻辑仓不是物理可平量，连接有效不是交易就绪，恢复敞口不是恢复策略历史。R1 验证受控基础执行，不提前开放生产、通用平仓或声称完整恢复；不另建 OMS、独立身份文件、FeeLedger 或通用 reconciliation。
