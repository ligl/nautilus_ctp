# Nautilus 原生架构与 Adapter 契约研读

日期：2026-12-12。源码基准：Nautilus `663695d39621a249858e2e05c64b1e2035d5b803`；CTP `90514802f5f8559e2cf681d1a3265c26f41bc86c`。研究范围：架构、Adapter ports、LiveNode lifecycle、DataEngine、ExecutionEngine、RiskEngine、Portfolio、CacheView、报告与标准对账、原生执行上下文；官方 OKX 和 Betfair 的相关真实实现。阅读官方 Adapter Developer Guide 的基础/运行时/执行/报告/费用/身份/事件契约、Architecture、Adapters、Execution Policies、startup/runtime reconciliation、Accounting 相关章节、标准测试规范。本文是锁定版源码学习笔记和后续必读索引，不替代上游契约、用户批准的 CTP 领域规则或实际验证。不是所有 upstream crates/adapter 的逐行审计；未运行测试，不改生产代码或依赖。

## 0. 锁定版复核（0.71.0，930aa1a2）

- [Adapter Developer Guide](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/docs/developer_guide/adapters.md) 和 [ExecutionClient](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/common/src/clients/execution.rs#L484) 保留标准账户和报告入口。Core 将 `reconciliation_instrument_ids` 传给 `generate_startup_mass_status`。公开 CTP 客户端在经济投影和 Core 覆盖检查前应用该范围，避免范围外未知手续费阻断所选合约。原生查询保留账户、交易日及会话校验。范围为空时使用全账户投影。范围限定此次报告及其启动见证，持续私有回报仍按现有会话路径处理。
- [LiveNode](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/live/src/node/mod.rs#L852) 在有限超时内收集报告、应用启动对账并初始化 Portfolio，然后启动策略。[Hosted 的停止状态](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/live/src/node/state.rs#L199) 仍由标志位传递，[启动对账等待](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/live/src/node/mod.rs#L3209) 在 Owned 模式可由进程信号中断。CTP-only 宿主继续使用有限 `timeout_reconciliation`、无 lookback，并显式关闭 `generate_missing_orders`。
- 对已确认身份的 Core `Canceled` 订单，启动 MassStatus 可报告柜台 `Canceled` 或 `Filled` 以及新增的逐笔成交。原生成交须覆盖柜台累计量，未入账成交须精确解释累计增量且具备可表达的费用。柜台仍为 `Canceled` 时，原生执行时间须不晚于已确认的撤单时间。Core 补记部分成交后保留余量已撤的状态，完全成交后推进为 `Filled`。 [Core 成交投影](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/live/src/execution/manager.rs#L5092) · [成交后的订单状态](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/model/src/orders/mod.rs#L1713)
- 运行期持仓检查发现差异后，LiveNode 按合约和回看时间窗请求 `GenerateFillReports`，再由 Core 应用准备完毕的 `FillReport`。CTP 独立成交查询允许给身份已确认的 `Canceled` 订单补报原生逐笔成交。订单条款、剩余数量、查询窗口和费用证据校验仍适用。会话一旦保留同一原生订单的撤单事实，新增查询成交就须符合已知撤单时间和累计成交量，Core 尚未应用撤单时也一样。 [运行期查询生成](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/live/src/execution/manager.rs#L3278) · [LiveNode 成交报告处理](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/live/src/node/reconciliation.rs#L419)
- 私有成交回报使用报告路由、仍在等待成交的本地订单或退休订单保留的原生撤单时间。新增成交的原生执行时间须不晚于该时间，即使回报在撤单之后才收到。同秒事件保留原生时间的精度，已交付的相同回报继续按原生身份去重。尚在等待撤单累计成交量的本地订单先交付符合原生证据的 `OrderFilled`，补齐数量之后交付 `OrderCanceled`。
- 成交先交付时，本地订单和标准报告路由各自保留该订单已交付的最晚原生执行时间，标准报告路由也纳入已覆盖的启动成交。之后收到的柜台撤单时间须不早于这个时间。普通订单状态更新会保留这项证据，成交回报乱序时仍以执行时间为准。
- 运行期独立持仓查询在同一合约同时有多、空仓时提供两条方向汇总。Core 有两侧报告时会同时比较净量和两侧数量，因此可以在净量相等时通过原生成交查询调查差异。CTP 方向汇总不携带仓位身份或开仓均价。无柜台仓位身份的双向敞口在启动 MassStatus 继续受原有约束。 [Core 持仓比较](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/live/src/execution/reconciliation.rs#L248) · [Core 启动持仓检查](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/live/src/execution/manager.rs#L1915)
- 运行期报告保留柜台实报的零数量及其方向。Core 依据方向字段识别两侧报告，因此柜台多零、空零时仍能发现 Core 等量多空仓的差异。只有原生查询实际返回的方向才生成报告。启动 MassStatus 的显式空仓仍投影为单条 `Flat`。 [PositionStatusReport 的方向判定](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/model/src/reports/position.rs#L142)
- [DataActor 的 Bar 预热](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/common/src/actor/data_actor.rs#L6890) 提供标准 Bar 订阅更新时的历史与实时排序。CtpBar 走独立 CustomData 请求、应答和订阅路径。用 Adapter 的历史预热探针核对这条路径实际交付的顺序、覆盖终止和指标输入。

## 1. 系统模型：ports and adapters，而非柜台业务移植

[docs/concepts/architecture.md:10](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/concepts/architecture.md#L10)、[docs/concepts/adapters.md:8](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/concepts/adapters.md#L8)、[docs/developer_guide/adapters.md:725](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L725)：Kernel 持有共享 Cache、Portfolio、Data/Risk/ExecutionEngine、Trader、Clock 与消息设施。LiveNode 负责运行时连接、调度、启动对账、持续检查和停止。Adapter 通过 DataClient / ExecutionClient / InstrumentProvider 与外部协议交互。Factory 接收宿主 TraderId、Clock、只读 CacheView 及具体配置；客户端 trait 为 async_trait(?Send)。客户端属于 node 所在线程；只将 owned Send 参数传给 worker，不携带 live Rc/RefCell Cache。不要在 Adapter 写 Core Cache，不建立另一个 Order/Position/Account 权威。

| 消费者 | 所有权和职责 | Adapter 的输出 |
| --- | --- | --- |
| DataEngine | subscription owner、路由、数据处理、Cache、发布 | DataEvent，完整类型及请求相关 ID |
| RiskEngine | 通用风险、订单数量价格、reduce-only 等 | 提供可信合约和账户状态；补真实 CTP 约束 |
| ExecutionEngine | resolved client origin、Order/Position 生命周期、执行事件应用、单报告 reconciliation | 真实 OrderEvent、ExecutionReport，命令结果 |
| Portfolio | AccountState 应用、账户和 Position/Order 的经济消费 | reported balance/margin 等外部事实 |
| ExecutionManager | 启动 mass、运行期差异处理、未决提交、去重与恢复策略 | 有效范围内真实报告 |
| LiveNode | 客户端生命周期、报告任务 admission/deadline、Core 线程 finalization、启动策略 | 满足各 lifecycle postconditions |
| InstrumentProvider | 标准定义加载及 InstrumentStore | 合约身份、RawSymbol、价格/数量精度等 |

单线程 Core 不是整个系统单线程；Adapter 网络或 SDK worker 可以并发。选中一条消息后 Core 串行应用，不保证独立通道的全局 FIFO，也不能把 event ts 当成全局排序。Cache 是领域状态与历史索引，不是所有 SDK 协议事实的存储。上游允许必要 protocol cache；不因拥有 local state 就等于 OMS。

## 2. 生命周期：连接就绪与对账是宿主的两个阶段

实际 [crates/live/src/node/mod.rs:1255](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/mod.rs#L1255)、[crates/live/src/node/mod.rs:1298](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/mod.rs#L1298)、[crates/live/src/node/mod.rs:1340](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/mod.rs#L1340)、[crates/live/src/node/mod.rs:1029](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/mod.rs#L1029)：

1. Kernel/engine start；LiveNode 绑定 runner senders。
2. Data clients connect，先 drain instrument events 到 Cache。
3. Execution clients connect，处理初始 account events；执行端补充所需 instrument definitions。结束后 drain pending events。
4. LiveNode 调用 generate_mass_status；ExecutionManager 处理报告。启动检查 unresolved positions。Core 创建 external order 后调用 register_external_order。
5. 启动 Trader/Strategy/Actor；运行期由 LiveNode 调度 inflight/open/position checks。
6. 标准停止/断开/资源释放；本地任务不应脱离 node 生命周期。

[docs/developer_guide/adapters.md:786](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L786) 的 connect postcondition 不是 socket online，而是 transport 可用和必需 bootstrap 状态可见。重复 connect 也要验证同代实际 readiness。账户事件可在 connect 中被处理（[crates/live/src/node/mod.rs:2208](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/mod.rs#L2208)）；但执行客户端补发的 instrument data 在 exec connect 结束后统一 drain（[docs/developer_guide/adapters.md:1509](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L1509)）。因此不能把等待账户可见的规则机械套用到补发 instrument cache，否则可能死锁。没有发现通用 post-reconciliation adapter ACK；register_external_order 是具体外部订单关联回调，不是全局 ACK。禁止自行扩张为新的恢复协议。

当前 CTP [src/execution.rs:437](https://github.com/ligl/nautilus_ctp/blob/90514802f5f8559e2cf681d1a3265c26f41bc86c/src/execution.rs#L437) 仅判断 channel 存活就提前返回 connect；首次发送 AccountState 后设置 generation，没有显式确认当前账户/bootstrap 已应用。应核对真实 LiveNode 启动及重复 connect 的时序，不直接声称已发生死锁或实盘故障。[src/execution/session.rs:458](https://github.com/ligl/nautilus_ctp/blob/90514802f5f8559e2cf681d1a3265c26f41bc86c/src/execution/session.rs#L458) 重连取得却丢弃 account projection；已知有效账户报告不应以无关完整历史作为发布前提，仍须遵守时效和同代作用域。后续按宿主真实调用顺序重构。

## 3. 行情、定义及账户的事件路径

[crates/live/src/runner.rs:566](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/runner.rs#L566) 将 DataEvent 转发给 DataEngine；[crates/data/src/engine/dispatch.rs:171](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/data/src/engine/dispatch.rs#L171) quote/trade 尝试写 Cache 再发布；缓存写失败仍可能发布，不能把收到回调当成写入成功或耐久 ACK。bar 经过标准 sequence/processing；[crates/data/src/engine/dispatch.rs:270](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/data/src/engine/dispatch.rs#L270) CustomData 进入 Cache 后发布。相反 ExecutionEvent::Data 仅通过 msgbus 发布（[crates/live/src/runner.rs:630](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/runner.rs#L630)）；要求 late subscriber 能读最新 CloseAvailability 的现有 CTP 方案应保留 DataEvent 路径。

Subscription 是持续意图，Request 是带 freshness、过滤、correlation 的一次请求。[docs/developer_guide/adapters.md:872](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L872)：不得用解析缓存冒充新请求响应；book logical update 的 F_LAST、snapshot F_SNAPSHOT/clear 都是 Core 契约。[crates/common/src/providers.rs:41](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/providers.rs#L41) InstrumentStore 是标准 Provider 本地定义容器，不是 Core Cache 第二所有者。执行端/解析任务保留必要定义查找并消费标准定义更新是合法协议状态。CTP 的累计快照差量、交易窗口和 Bar 边界是市场约束导致的最小转换；不能把真实非逐笔快照强说成逐笔成交，也不应因 Core 有 BarAggregator 就强用不满足 CTP 语义的原生聚合。既有 Data/Calendar/Provider 验收保持。

[crates/live/src/runner.rs:630](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/runner.rs#L630)：ExecutionEvent::Account 发送到 Portfolio.update_account；[crates/portfolio/src/portfolio.rs:4699](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/portfolio/src/portfolio.rs#L4699) 实际更新 Cache account state。CTP 的 Reported account 以柜台真实资金事实生成标准 AccountState；Core 仍消费 Position/PnL/Account/Risk。已批准的 Free/Locked/Total 与保证金映射不改。手续费真实成交与资金报告两个事实来源不能重复扣费。不要实现 CTP 结算账本替代 Portfolio；Backtest 经济模拟保留专题延期。

## 4. 正常执行：Core 路由与 Adapter 的合法状态

[crates/risk/src/engine/mod.rs:584](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/risk/src/engine/mod.rs#L584)、[crates/execution/src/engine/mod.rs:2556](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/engine/mod.rs#L2556)：Core 已有 Order、PositionId/OMS 检查、instrument、client origin 绑定；在 client.submit_order 成功接管后 mark_orders_dispatched，若返回 Err 则 Core deny。由此，Err 只能用于尚未接管的失败，已进入发送边界的失败必须按证据产生标准结果或保留未决。异步 worker 不需要重建整个 Core risk/order state；只补 CTP 确实需要的 offset、native identity、整手、合约限制、请求关联及物理占用。

[crates/live/src/execution/context.rs:27](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/context.rs#L27)：OrderIdentity 含 client、strategy、instrument、side、type；OrderContext 添加 price、quantity、time in force、reduce_only 等原始条款。官方指南明确认可在 worker 中保留这一 owned context，加上 native binding、request correlation、cumulative fills、replace state；[docs/developer_guide/adapters.md:1509](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L1509)。因此此前“保存 OrderContext 本身即 OMS 化”的判断不成立。真正问题是何时使用、保留多久、是否有消费者，以及是否让它替代 Core 的生命周期。

[crates/live/src/execution/emitter.rs:559](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/emitter.rs#L559)、[crates/live/src/runner.rs:615](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/runner.rs#L615)：emitter 只是 typed message 交付，try_send 成功仅证明入队；Core apply、Portfolio/Position、策略消费和 Cache persistence 是之后独立阶段。Core Order event sourced，TradeId 去重/价格修订、Position 防重复应用由标准机制管理，event_id 不是普适去重键，详见 [docs/concepts/execution/policies.md:25](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/concepts/execution/policies.md#L25)。真实回报可迟到，不能按 transport error 猜终态。Cache enqueue before send 不保证 durable commit。不要为弥补不存在的 exactly-once 承诺重建持久化账本。

命令结果分类（[docs/developer_guide/adapters.md:1657](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L1657)、[crates/live/src/execution/failure.rs:28](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/failure.rs#L28)）：NotSent、VenueRejected、Ambiguous；确定未发在 Submitted 前后对应 Denied/Rejected；撤/改单的 Denied 与 Rejected 按是否送达、确证结果区分，未知结果无终态、不能盲重发。retryability 与 outcome ambiguity 是不同轴。

**具体新增发现**：[src/execution.rs:413](https://github.com/ligl/nautilus_ctp/blob/90514802f5f8559e2cf681d1a3265c26f41bc86c/src/execution.rs#L413) 已实现 retain_unresolved_submissions=true，但 [src/factories.rs:58](https://github.com/ligl/nautilus_ctp/blob/90514802f5f8559e2cf681d1a3265c26f41bc86c/src/factories.rs#L58) 未覆盖 factory 的 requires_order_retention_on_command_timeout；[crates/common/src/factories/client.rs:103](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/factories/client.rs#L103) 默认 false，[crates/live/src/node/builder.rs:674](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/builder.rs#L674) 在建 client 前检查 RetainUnresolved / ResolveLocally。后续应补标准 factory hook 和错误配置拒绝测试，不自建超时策略。

## 5. 私有更新路由：四种证据状态，不是永久 Tracked

[docs/developer_guide/adapters.md:1509](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L1509) 明确区分：

| 路由 | 证据 | 交付 |
| --- | --- | --- |
| Tracked | 活动、提交未决或终态成交尚未完成的已归属 context | 正常 typed OrderEvent，可证先接受后成交，重复去重 |
| External | 无 tracked/pending/terminal ownership，真实外部订单 | OrderStatusReport / FillReport，不伪造策略身份 |
| Recovered | 已知终态归属，收到新成交身份 | FillReport 附保留的 client identity，不复活 tracked context |
| Suppressed | 已证实重复、过时、被替换 | 不发布 |

丢失元数据、解析失败、尚未绑定 venue id 均不证明 external。终态 status 重复不应再发；venue filled 但最后真实 trade 尚未交付不等于 tracked 生命周期完成。活跃 context 不任意逐出；bounded tombstone/replay 依据 venue replay contract，可用共享 FifoCache，但不能假设 FIFO/TTL 适合 CTP。

实际 OKX [crates/adapters/okx/src/execution.rs:1822](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/okx/src/execution.rs#L1822)：register_external_order 收到 Core 指定身份，从 Cache 取 OrderContext，登记 venue 关联。Betfair [crates/adapters/betfair/src/execution.rs:1404](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/betfair/src/execution.rs#L1404)：未跟踪的订单通过 fill/status reports 交付；[crates/adapters/betfair/src/execution.rs:3921](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/betfair/src/execution.rs#L3921)：重连 generation gate 下发送标准 MassStatus 并提交本地 native state。不能把 Betfair 具体状态结构/锁复制成通用机制。

CTP [src/execution/dispatch.rs:638](https://github.com/ligl/nautilus_ctp/blob/90514802f5f8559e2cf681d1a3265c26f41bc86c/src/execution/dispatch.rs#L638) 对未注册原生私有 order 直接 Err，trade 则 held 或因缺定义 Err；没有明确 External/Recovered 分流，terminal 仍长期保留 Tracked。当前 4096 累计容量与重启整历史安装不是合理的目标契约。后续先建立标准四路 route，再证明原生去重、今昨库存单次更新、活动及未决身份保留；不能简单删除保护迟到回报的证据。已归属终态后真实新 fill 由标准报告恢复，若费用无法表示则按明确边界处理。

## 6. Reconciliation：核心服务请求，而非重建柜台

[docs/developer_guide/adapters.md:1142](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L1142) 明确五个 report 方法：

| 方法 | 真实调用者 |
| --- | --- |
| generate_order_status_report | 未决/缺单 targeted probe |
| generate_order_status_reports | mass、周期 open check |
| generate_fill_reports | mass、targeted/position difference fill query |
| generate_position_status_reports | mass、周期 position check |
| generate_mass_status | startup，每 client；也可供 reconnect 的标准报告 |

注意：CTP 单笔 targeted report 已有独立路径；上一份复审摘要所称“普通委托查询”准确指 bulk order reports，不是所有单笔 query。三 bulk 当前共用四流 Coverage→MassStatus→filter，需解耦。标准 mass 默认组合三 bulk；SDK query pacing 可要求串行 override，但不反转依赖。OKX [crates/adapters/okx/src/execution.rs:2271](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/okx/src/execution.rs#L2271) / [crates/adapters/okx/src/execution.rs:2295](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/okx/src/execution.rs#L2295) 是独立 collector、组合窗口、complete flag、flat 报告、关联的实际例子。一个 report 可以有必要多请求，不能机械要求“一接口一 SDK 请求”。

[crates/common/src/clients/execution.rs:55](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/clients/execution.rs#L55) 与 [crates/live/src/execution/client.rs:109](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/client.rs#L109)、[crates/live/src/execution/client.rs:337](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/client.rs#L337)：ExecutionReportTask 的 collection worker-safe，不访问 live Cache；finish 同步 Core thread，worker 结束后执行，被取消不执行；两阶段都不得 apply execution events。LiveExecutionClient 已负责 per-client admission、worker/inline、receipt finalization 生命周期，不另建通用 report scheduler。

[crates/live/src/execution/manager.rs:761](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L761)：manager 处理 retained fills、raw reports、order/fill 关联、order-only projection、外部订单和经济应用；[crates/live/src/execution/manager.rs:4721](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L4721) 状态差异及 missing fills 按 authoritative 策略；[crates/live/src/node/mod.rs:1029](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/mod.rs#L1029) LiveNode 检查 unresolved positions。有效报告是 input，Core 是否一致是 result。当前 CTP project_mass_status + ensure_cache_covered 预先要求 gross/filled qty 一致，违反这个依赖方向；但这不意味着删除全部验证即可交易。特别是无稳定 venue_position_id 的 gross 双向 startup 路径（[crates/live/src/execution/manager.rs:1737](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L1737)）仍需实证，不伪造 ID 或压成净仓。

### 6.1 历史覆盖与查询范围

[docs/developer_guide/adapters.md:1242](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L1242)、[docs/developer_guide/adapters.md:1395](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L1395)、[docs/concepts/execution/reconciliation_startup.md:268](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/concepts/execution/reconciliation_startup.md#L268)：

- open_only 保留 open 和 inflight，不用 !is_open 当 terminal；时间过滤只作用于 closed orders，活动单不因早于 lookback 而丢失。
- 失败的 active-order source 或 in-scope active row 无法解析必须报错。bounded 历史缺失可保留已成功 authoritative active orders/positions，用 set_report_window(Some(cutoff), false) 诚实声明；固定一个 cutoff，不能按各查询时间漂移。
- 历史 incomplete 不自动否定明确 PositionStatusReport；无 explicit position 时 bounded fill 的经济作用由 Core order-only/retained-closing 规则限制。不能假定 None lookback 等于完整永久历史。
- **Commission construction failure 是 partial bounded history 的明确例外**：required fill 费用无法表示时不能通过丢弃它、标 incomplete 来规避，应失败 affected report/mass。
- MassStatus.ts_init 必须在首请求/Cache read/collection 前捕获，用与本地 fill ts_init 一致的 clock；runtime stale suppression 依赖它，不用完成时间覆盖。
- 单笔 Ok(None) 是成功且没有匹配的查找；full-history mode 的 negative probe 可能产生本地终态，open-only 不会直接取消。覆盖不足 Err。supports_order_status_query 需要无 venue id 的真实 client-only lookup；当前 CTP false 有合理依据。
- provides_bulk_position_coverage 针对某 instrument/account 缺行是否可证明 flat，不是策略级 PositionId 是否存在。CTP 当前 false 可作为保守限制，但理由应改为实际 scope/完整性，而非没有策略级持仓；明确的 zero report 仍不能遗漏。
- 不能把 TradingDay 直接转为自然日 cutoff；CTP 日内可查询范围及夜盘事实必须验证。当前拒绝全部 start/end/lookback 的兼容性缺口按这些规则重构。

### 6.2 Instrument scope 与持仓报告

[docs/developer_guide/adapters.md:1454](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L1454)：先按实际明确配置的 instrument scope 分类；in-scope active miss 必须错误，in-scope bounded historical miss 警告并标 incomplete，明确 out-of-scope 才可跳过。不要每条 report 临时请求 instrument，startup 时 emitted instrument events 在报告应用时可能还未进入 Cache。正确位置是在 connect 批量补 account open orders/positions 所需 definitions，并经 DataEvent 发布；[docs/developer_guide/adapters.md:1509](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L1509)。

此前 NC-10 的“复用 Provider 加载”需精确限定在 bootstrap 或标准定义更新，不是在 report conversion 内发请求。此前“全账户任何市场缺定义必失败”也需区分实际明确 scope 与账户风险约束，不允许为让测试通过临时过滤真实风险。当前 CTP 没有 evidence 证明可以缩小账户风险范围，不能自作主张忽略外部持仓。

[docs/developer_guide/adapters.md:1191](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L1191)：PositionStatusReport 应忠实表达 quantity/side/真实 avg_px_open（不同会计均价可用 OpeningOnly/precision），明确 Flat 需要覆盖证明；不造均价、不造 venue_position_id。不依赖今昨库存全部可安装才生成 standard gross report。SHFE 今昨数量/冻结服务 CloseAvailability 与显式 Offset，而不是 PositionStatusReport 的一般前提；额外核验应由相应消费者证明必要性。

### 6.3 手续费与已批准 CTP 策略

[docs/developer_guide/adapters.md:1320](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L1320)：FillReport.commission 为 Money；calculate_commission 是 inferred-fill hook，不是缺失 CTP native 历史费用的捷径。Some 是已知、None 是无 override 可能使用通用公式、Err 是适用但无法表示必须 fail closed。requires_authoritative_fills=true 只禁止 status-only inferred fills，不禁止 position-only synthetic corrections。

CTP 既有用户裁定：真实 typed OrderFilled 可在手续费未知时保留 None，不丢真实量价；历史已入账费用不重算；估算须有适用费率证据；无费用不造零。官方指南私有 stream 的 TC-E89 默认要求不可表示的 commission 不消费 dedup key/不 terminalize，修复后 replay 恰一次；这与“没有逐笔费用事实但真实量价可表达的 tracked OrderFilled(None)”不能直接混为一谈。需要将未知事实、已知费率却计算/表示失败、untracked FillReport 无法构造分开，依据既有批准政策及实际 Core 消费测试记录明确的 CTP exception；不擅自更改费用规则。必须补 TC-E88/89 适用子集，不能用未知费 gate 的单个正例替代。

## 7. 对后续重构的约束

- 先使用标准接口独立测试：DataEvent/ExecutionEvent、granular reports 与 scope、标准 Core Cache consumption、实际 Reconciliation 差异；不要以内部 private fixture 成功定义生产 contract。
- 根据 [docs/developer_guide/adapters.md:35](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L35)，上游指导分为 shared rules、common patterns、examples、exceptions。共享契约优先；具体 adapter 布局不是必选模板。CTP exception 必须说明外部事实、为何标准方案不足和独立反例。
- 现有 OrderContext/Native SDK scope/实际 offset/真实物理库存保留必要用途；拆 tracked ownership、terminal recovery、native correlation 和 replay 的生命周期；先证实标准路由再简化。
- 回归采用官方 [docs/developer_guide/spec_exec_testing.md:1930](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/spec_exec_testing.md#L1930) TC-E84–87（open/filled/long/short）、TC-E88–89（费用失败及重试）及 [docs/developer_guide/spec_data_testing.md:1056](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/spec_data_testing.md#L1056) lifecycle；实际场景不适用要说明。CTP SDK fixture 与标准 LiveNode 双路径，独立确认事件顺序、Cache、实际发送次数、覆盖、不盲重发、真实市场约束。已批准本机集中测试，不把文档或静态审查称 PASS。
- 本次新增/修正结论并入 NC-01–10 后再开始实施。第一纵向切片优先 granular 报告与实际 Core 差异消费；在改动 session 时必须同时考虑 bootstrap/readiness 与 factory retention hook；费用/双向/缺历史限制有证据才移除。原生产发送门禁保持，依赖不改，不提前承诺能安全覆盖所有柜台业务。

## 8. 长期学习与实现检查

任何新功能先定位锁定上游 trait、真实调用者、数据及状态所有权、正常路径/失败路径/公开测试，再分析 CTP 特有事实；引用具体代码与版本，不只根据函数名或其他 adapter 印象推导。遇到 Core 未支持的必要语义先判断是否可组合标准机制；若确实无法表达，陈述能力边界与例外，不默认建设通用替代系统。更新依赖时重新核对受影响契约。研究记录是供未来 AI/开发者恢复上下文的入口，不声称模型永久掌握所有 Nautilus 实现。


## 9. 第二轮：Order / Position / OMS / Risk / Account 的消费链路（2026-12-12）

仍使用同一 Nautilus pin，CTP 研究基线 `7ff82717b467e90b12b96215fbde7f506e1a1a01`。研读官方 Positions、Execution、Accounting、Portfolio、Cache、Orders 及对应 Rust 源码；进一步核对 Interactive Brokers 和 OKX 的真实代码。本节是学习笔记与后续验证任务，不修改已批准的 CTP 领域决策，不扩大现有执行支持范围。

### 9.1 OMS 是 Nautilus 的逻辑持仓路由，不等于交易所今昨仓分类

[docs/concepts/positions.md:190](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/concepts/positions.md#L190)、[docs/concepts/execution/index.md:93](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/concepts/execution/index.md#L93)、[crates/common/src/cache/mod.rs:494](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/cache/mod.rs#L494)：策略显式 OMS override 优先，之后按 execution client 的设置，缺失/不明确的 client 来源有 NETTING fallback。策略与 venue 可采用不同 OMS。NETTING 通常按 instrument+strategy 管理一个逻辑 position；HEDGING 可具有多个逻辑 position。未认领 external 的净仓有 account-scoped identity 等特殊处理；不可把普通 strategy netting ID 机械用于外部仓。

[crates/execution/src/engine/mod.rs:3764](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/engine/mod.rs#L3764)、[crates/execution/src/engine/mod.rs:3838](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/engine/mod.rs#L3838)、[crates/execution/src/engine/mod.rs:3876](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/engine/mod.rs#L3876)：Core 首先确定 order origin 和有效 OMS；已有 order-position 索引优先；HEDGING 可使用确有依据的 venue position identity 或由 Core 分配；NETTING 使用标准规则。Core 校验 position scope，不接受随意替换 ID。原生柜台缺少策略 position identity 时，正常 tracked fill 可不填 position_id，由 Core 依据原有订单关联路由。切换 TradingDay 不直接关闭或重建 Core Position。

CTP 不应自建逻辑 Position、逐策略今昨仓、策略成交归属或虚拟仓系统。实际 physical quantity 属于 account+instrument+side+原生 bucket（若规则需要）；多个逻辑仓共享物理可平资源。举例：策略 A 多2，B 多3，柜台今2昨3，不足以证明 A=今2、B=昨3；按真实可平量和显式分配规则使用物理资源，而不是重写逻辑成交历史。保留已批准显式 offset、CloseAvailability 和 pure allocate_close。当前 CTP `SubmitIntent` 要求开仓不带 position_id、平仓带 position_id（[src/execution/intent.rs:237](https://github.com/ligl/nautilus_ctp/blob/7ff82717b467e90b12b96215fbde7f506e1a1a01/src/execution/intent.rs#L237)），是当前受限能力，不是 Nautilus 普遍 invariant。Core HEDGING 可对已有逻辑仓增仓、NETTING 可显式传正确 ID。以后扩展前先以真实策略命令、Core 路由及 CTP 外部约束证明支持边界；不能无理由将现有受限候选扩张为领域规则。

### 9.2 Reduce-only 是标准订单指令，Offset 是外部执行约束

[docs/concepts/adapters.md:276](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/concepts/adapters.md#L276) 要求 send-or-reject：reduce_only=true 必须映射到可证明执行相同意图的外部指令，或发送前拒绝；不可静默清除。真实 OKX [crates/adapters/okx/src/execution.rs:3020](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/okx/src/execution.rs#L3020) 根据 side 和 close intent 选 position side，并在 [crates/adapters/okx/src/execution.rs:3089](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/okx/src/execution.rs#L3089) 验证 wire value。说明用等效 venue instruction 是正常适配，而非必须有同名 flag。CTP 的显式 CloseToday/CloseYesterday 必须同时满足逻辑减仓意图与真实物理资源约束。

[crates/trading/src/strategy/mod.rs:1180](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/trading/src/strategy/mod.rs#L1180)：Strategy.close_position 默认创建反向 market order，使用对齐后的整个 position quantity，默认 reduce_only=true，将 tags/params 传递并携带 position.id；它不是一个 venue-aware close allocation API，不区分今昨，不自动拆单。当前 CTP 隔离发送仅支持有限 LIMIT/DAY 和显式 offset；不能宣称标准 close_position 已端到端可用。既有 pure allocation 输出独立标准命令是合适的显式能力补充；后续应研究标准 market/time-in-force、tags/params 兼容路径，明确不支持的组合，不能在 Adapter 内暗中将单个 Core Order 拆成多个独立身份或把 market 偷换成 limit。

### 9.3 RiskEngine 已有 reservation 与账户路由，不要再建通用风险系统

[crates/risk/src/engine/mod.rs:584](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/risk/src/engine/mod.rs#L584)：RiskEngine 从 Cache 取订单，对显式 position 的 reduce-only 检查方向和数量；[crates/model/src/orders/mod.rs:1839](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/orders/mod.rs#L1839) would_reduce_only 使用 leaves_qty，不是总历史委托数量。[crates/risk/src/engine/mod.rs:1348](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/risk/src/engine/mod.rs#L1348) 从实际 routed account 取账户快照，并执行通用 risk 检查。[crates/risk/src/engine/mod.rs:1261](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/risk/src/engine/mod.rs#L1261) 已有 unreflected reservations，覆盖资金和 position exposure，按 Core Order 状态释放；[crates/risk/src/engine/mod.rs:1495](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/risk/src/engine/mod.rs#L1495) 有 account/instrument/side 级数量减去 open leaves 与未反映 reservation 的计算；[crates/risk/src/engine/mod.rs:2920](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/risk/src/engine/mod.rs#L2920) 计算 reduction 并记录适用 reservation。不能断言这些检查在所有订单类型、bypass、reported mode、并发 close 或精确 strategy Position 下都是强约束；需要针对实际入口实证。它们也不包含 CTP 的今昨分桶。

[crates/common/src/cache/mod.rs:6484](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/cache/mod.rs#L6484)：orders_for_position 通过现有索引取得关联订单；is_order_dispatched 是 process-local handoff 标记，直到第一次状态变化，不是所有已发送订单的长期标记。现有 CTP [src/execution/dispatch.rs:169](https://github.com/ligl/nautilus_ctp/blob/7ff82717b467e90b12b96215fbde7f506e1a1a01/src/execution/dispatch.rs#L169) 用它补 Core dispatch 与 Submitted 之间的窗口，再结合 open/inflight/leaves。该计算不是必然冗余：它试图约束单个逻辑 Position 的并发 close；但不得重新实现通用 risk 或累计同一承诺两次。应先以实际 Core reservation 的消费者、是否覆盖精确 position、订单列表批处理及 callback 顺序测试证明差异，之后才决定保留/简化。逻辑可平量和物理可平量不是同一量，两者不能相加或相互代替。物理冻结已经反映的占用不能再扣一次，未反映的原生请求需证据驱动临时保护；不能凭 TTL 释放未知命令。

### 9.4 Account 的计算所有权与 Portfolio 的估值是两个不同问题

[docs/concepts/accounting.md:74](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/concepts/accounting.md#L74)、[crates/portfolio/src/portfolio.rs:3795](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/portfolio/src/portfolio.rs#L3795)：reported margin/cash 的 calculate_account_state=false 分支不会执行普通 Order event 驱动的资金重算；[crates/portfolio/src/portfolio.rs:4210](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/portfolio/src/portfolio.rs#L4210) 也不按 calculated margin 的规则 recompute。Core 仍处理真实 OrderFilled、Position/PnL、策略事件；RiskEngine 仍使用 reported Free 和自己的适用 reservation/新单风险估算。不要把 calculated 的净仓保证金/结算算法当作 reported 的运行路径。

[crates/model/src/position.rs:679](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/model/src/position.rs#L679) 成交更新包含 trade identity、commission 和 PnL；[crates/execution/src/engine/mod.rs:4442](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/engine/mod.rs#L4442) 将成交交给 position/portfolio consumer。资金报告没有替代 fill；费用不能在 Adapter 再建立独立 PnL/现金账本重复入账。Core 对未知费用的处理和 FillReport 必需 commission 仍遵循 §6.3 的例外边界。

[crates/portfolio/src/portfolio.rs:902](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/portfolio/src/portfolio.rs#L902) 与 [crates/portfolio/src/portfolio.rs:1427](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/portfolio/src/portfolio.rs#L1427)：Portfolio::equity 以 balances_total 为起点，普通期货未实现盈亏仍叠加；[docs/concepts/portfolio.md:153](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/concepts/portfolio.md#L153) 明示 venue total 未归一化，reported equity 可能与交易场所不同。此为上游已知表达边界，不是 reported account 错误启用了 calculated。当前 CTP [src/execution/account.rs:70](https://github.com/ligl/nautilus_ctp/blob/7ff82717b467e90b12b96215fbde7f506e1a1a01/src/execution/account.rs#L70) 实现 free=Available、locked=实际占用候选、total=free+locked，保留原始 Balance/PositionProfit 等 info；是否完整适用目标柜台仍待实证。复核既有总规范 §13.20 数学反例：若 venue equity=120000、生命周期 unrealized=20000、真实 free=110000、locked=10000，则 Core total=120000、equity=140000；强行使 equity=120000 会要求 total=100000、locked=-10000，破坏余额语义。此例是条件推导，不是新增实际柜台观察。不通过虚构扣款、日切重开 Position 或修改 Account 语义来掩盖；保留真实柜台资金及可用量，明确原生估值兼容限制和策略风险输入。Backtest 具体模拟专题仍延期，不新增 clearing engine。

### 9.5 Interactive Brokers 的实际实现：broker adapter 不等于 broker 业务复刻

这是新的官方参考，针对 CTP 更有可比性，但不可直接移植其业务语义。

- [crates/adapters/interactive_brokers/src/execution/reports.rs:263](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/interactive_brokers/src/execution/reports.rs#L263) 先取实际 open orders，再按命令需要取 completed orders；[crates/adapters/interactive_brokers/src/execution/reports.rs:512](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/interactive_brokers/src/execution/reports.rs#L512) 以独立 request scope 采集 positions_multi，并以 PositionEnd 完成。位置报告从 signed quantity、实际定义及 average cost 映射，不依赖全量 order/trade history 相等。其 position query 中确有 per-record get_instrument 的实现；这与指南要求优先 bootstrap preload 存在表面差异，应按缓存命中/实际路径和 venue-specific exception 理解，不能把它作为 CTP 逐行网络查询的普遍许可。
- [crates/adapters/interactive_brokers/src/execution/core.rs:1511](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/interactive_brokers/src/execution/core.rs#L1511) 组合 order/fill/position evidence；缺 commission 时复查 position 稳定性。只是确认了这一额外条件存在，未完整审查 assemble_mass_status 的全部 missing commission 分支，不据此改变 CTP 已批准费用政策。
- [crates/adapters/interactive_brokers/src/execution/core.rs:2209](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/interactive_brokers/src/execution/core.rs#L2209) 外部订单注册从 Core 取得已 open 的 Order，再将 venue selector 转换为实际 IB order ID；并不是恢复全部历史订单。
- [crates/adapters/interactive_brokers/src/execution/account.rs:641](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/interactive_brokers/src/execution/account.rs#L641) PositionTracker 保留 broker contract 的 signed quantity 和 bounded own-fill IDs，用于识别 position update 是否来自普通自身执行或外部变化（例如 option exercise）。这是有明确消费者的 protocol observation，而不是新的 strategy Position ledger。CTP 可借鉴这种以特定消费目的界定状态的方式，不复制其净量和 external-change 推断。
- [crates/adapters/interactive_brokers/src/execution/account.rs:501](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/interactive_brokers/src/execution/account.rs#L501) 从账户报告选择 total/free 后使用标准 AccountBalance 构造；IB 的 fallback 和资金字段不等于 CTP 真实占用规则。不可用其他 adapter 的资金 clamp 推翻已批准的负 Available 保留原则。

### 9.6 后续实现检查矩阵（新增研究结论）

| 实际 Nautilus 消费者 | 首先利用 | 仅在有证据时补充 |
| --- | --- | --- |
| Strategy submit/close | 标准 Order、PositionId、params/tags、OrderList | 显式 offset 及可证的物理分配；不冒充 close_position 全支持 |
| ExecutionEngine | resolved origin、Order/Position 生命周期、OMS 与 event application | 原生身份映射、request correlation、active context |
| RiskEngine | 标准 validation、reported free、reservation | CTP 真实 bucket 及未反映承诺；单个逻辑仓缺口须实证 |
| Portfolio | AccountState、真实 fills、标准 PnL | 外部资金事实、估值口径差异；无影子账户 |
| Reconciliation | 独立报告、真实 scope、bounded history、external registration | 仅报告所需额外 native fact，非全量库存安装 |
| Backtest | 标准撮合、Account/Position 接口 | 另行验证实际交易日、保证金与资金规则，不阻塞本次研究 |

重点回归：多策略同合约、HEDGING/NETTING override、标准 position-linked close、不同订单状态间 handoff、并发 close/部分成交/撤单、实际物理冻结与 pending overlap、reported account 与 Core risk 的一致性，以及 venue-equity/core-equity 口径。上述均为研究/验证任务，不声明已通过。先明确公开 Adapter 的支持边界，再实施纵向能力；不因发现缺口就增加完整 CTP 业务系统。本轮未修改生产实现、测试、依赖或交易权限。


## 10. 第三轮：运行时、消息交付、任务所有权与并发正确性（2026-12-12）

Nautilus pin 不变，CTP 研究基线 `197078d19a792099922ccd460341edc31cfe0d6e`。实际研读 Live、MessageBus、Callback Queueing 文档，AsyncRunner、ExecutionReportTask、LiveExecutionClient、TaskGroup/TaskSlot、DataEngine dispatch、OKX task helper，以及 CTP 现有 session、query、native release 路径。以下是静态契约研究与后续验证要求，不声称已有运行证据。

### 10.1 四层执行边界

1. Core thread 持有非 Send 的领域对象、Cache、MessageBus、客户端 trait object；标准命令在 Core 线程解析路由、持仓关联及风险。
2. Adapter command handoff 将 owned 的必要命令上下文交给异步 I/O owner；不把 live Cache borrow 传到 worker。
3. Worker 或 SDK callback 通过已安装的 sender 交付标准事件、报告或数据；网络任务可以并发，不获得领域状态写权限。
4. Core runner 选取消息并应用 engine 操作；随后根据 callback dispatch 契约交付策略/actor 回调。

[crates/live/src/runner.rs:477](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/runner.rs#L477)、[crates/live/src/runner.rs:566](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/runner.rs#L566)、[crates/common/src/clients/execution.rs:55](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/clients/execution.rs#L55)。不能把单线程 Core 解释为 SDK 无需线程安全，亦不能因此普遍使用 Arc/Mutex 包装所有 Core state。Native SDK 单 owner、跨线程 callback 的事实复制与发送、有限同步是合理适配。Nautilus 的任务机制优先承担通用任务管理，不替代 SDK 资源所有权。

### 10.2 Runner 与 MessageBus，不同交付契约

[docs/concepts/live.md:394](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/concepts/live.md#L394)：七条独立内部 unbounded channel；time/system、execution event、execution command、external ingress、data work 有优先顺序，data event/command 在两者 pending 时交替；具体 eligibility、timer fairness 和 callback budget 以 node/runner 实现为准。独立队列没有全局 FIFO，也没有自动 producer backpressure。慢的同步 handler 阻塞所有分支；持续过载会增加延迟/内存。队列监测属于运行证据和应用控制，不能把优先级当实时期限或吞吐保证。

[crates/common/src/msgbus/api.rs:1499](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/msgbus/api.rs#L1499)：send typed endpoint 将事件交给指定 handler，publish typed topic 通知订阅者。原始 topic 同步交付；标准 actor/strategy/algorithm 回调在运行中通过 callback queue 在边界执行（[docs/concepts/callback_queueing.md:17](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/concepts/callback_queueing.md#L17)）。Live 每轮最多交付 1024 callbacks，Backtest 在模拟时间推进前交付 pending；相同订阅优先级不保证插入顺序。回调因果与 publication order 不等于原始跨 channel 发送顺序。运行外同步；不要将 raw MessageBus publication 当成非重入队列。

[docs/concepts/callback_queueing.md:47](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/concepts/callback_queueing.md#L47)：Event 记录事实，Cache 记录当前状态。on_order_filled 可读已应用的 Position，但 Cache 可能已包含后续状态；不能从当前累计值倒推单个事件的增量。标准 submit_order 返回意味着同步初始化等直接效应，不等于 SDK 已收单；派生回调稍后执行。不得修改已发布消息；[docs/concepts/message_bus.md:35](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/concepts/message_bus.md#L35) 请求参数留在 request、response metadata 留在 response、局部工作流状态留在 owner。

CTP 的 CloseAvailability 走 DataEvent，OrderFilled/AccountState 走 ExecutionEvent。[crates/live/src/runner.rs:617](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/runner.rs#L617) 与 [crates/data/src/engine/dispatch.rs:270](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/data/src/engine/dispatch.rs#L270)：CustomData 通过 DataEngine 写 Cache 后 publish；ExecutionEvent::Data 仅 topic publish。即使同一 worker 先发送 inventory 再发送 fill，独立通道也不能保证策略 fill handler 读取同一切面的 physical view。保留独立状态的新鲜度、scope、generation/validity 证据；不把两个 channel 做成伪事务、不用 sleep 等待同步。标准 Order/Position 可读不等于 physical view 最新；真正的 close 命令仍按其 native owner 的当前有效证据准入。后续测试分别断言：发送、engine 应用、回调、可读性、两类事件乱序、持久化。不要用事件入队成功冒充 Core apply 或 durable commit。

### 10.3 TaskGroup：任务代次不等于 native session 代次

[crates/live/src/task.rs:18](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/task.rs#L18)、[crates/live/src/task.rs:264](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/task.rs#L264)：
- TaskGroup 管理一个生命周期 generation 的 unit-output tasks；TaskSpawner 绑定代次；cancellation token 是信号而非 spawn capability。
- begin_shutdown 同步关闭 admission 并请求取消；finish_shutdown 先 graceful，后 forced abort，仍超时则保留 task ownership；旧任务未 drain 不可 start_generation。
- Drop 只能请求 abort，不证明 join；TaskGroupGuard 用于 partial setup rollback，但仍需异步 drain。
- 有单一身份/typed result 的 task 可用 TaskSlot/SharedTaskSlot；不要求所有任务都套 TaskGroup + oneshot；选择与 owner 契约一致的最小结构。

[crates/adapters/okx/src/common/task.rs:18](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/okx/src/common/task.rs#L18) 是官方实际例子：generation-bound TaskSpawner、取消优先 select、TaskGroup shutdown 期限。该例不证明可无条件取消正在发送的 CTP 命令，也不证明丢弃 SDK future 就释放 SDK。

CTP [src/execution.rs:266](https://github.com/ligl/nautilus_ctp/blob/197078d19a792099922ccd460341edc31cfe0d6e/src/execution.rs#L266) 已采用标准 TaskGroup 和 bounded drain，且另等 NativeFrontSlot::wait_idle。[src/ctp_api/native.rs:116](https://github.com/ligl/nautilus_ctp/blob/197078d19a792099922ccd460341edc31cfe0d6e/src/ctp_api/native.rs#L116) 通过 lease+Notify 确认 native Release 完成，[src/ctp_api/native.rs:201](https://github.com/ligl/nautilus_ctp/blob/197078d19a792099922ccd460341edc31cfe0d6e/src/ctp_api/native.rs#L201) 将 API/SPI/flow 等资源所有权移至 Release 线程；失败/超时不能立即释放这些资源或创建新 native owner。这是 C FFI 特有安全边界，不能因为 Nautilus 有 TaskGroup 就删除。保留既有 ABI/SDK release 证据和 OpenCTP quiet heuristic 的特定范围，不将其推广为 Core 同步机制。TaskGroup generation、native login session identity、query RequestId、Core order identity、TradingDay 是不同概念，不能相互替代。当前 worker 内只读重连可跨多个 native epoch 但仍在同一 task generation，这是合理区分；不需要新建通用 generation manager。

CTP 当前用 TaskGroup + worker_result oneshot 保存 application Result（TaskGroup 只 join unit-output）。后续可考察 TaskSlot typed owner 是否更简单，但现有 bounded native release 和未发送命令的 failure event 不得丢失，不做机械替换。

### 10.4 ExecutionReportTask 与原生查询所有权

[crates/common/src/clients/execution.rs:55](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/clients/execution.rs#L55)、[crates/live/src/execution/client.rs:205](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/client.rs#L205)、[crates/live/src/execution/client.rs:337](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/client.rs#L337)：
- generate_*_task 在 Core 线程生成 owned collection/finish；collection 是 Send future，不得访问 live Cache；finish 同步访问当前 Core state，两阶段都不得 apply execution events。
- LiveExecutionClient 管理每 client report admission，spawn 到 TaskSlot 并 join；CollectedReport receipt 仍持 admission，直到 finish/drop；sequential fill session 可在多个 receipt 之间共享 admission。
- 取消 collection 不运行 finish；已取消但仍在 terminating 的 worker 不允许新 report 冒进。inline fallback 仍持有 client borrow/admission；不能在 inline collection 任意修改会影响后续 report delivery 的 state。
- 这是报告任务的生命周期契约，不是全部 SDK command 的 admission，也不保证由 collection 委托给第三方 worker 的底层操作已经停止。

现有 CTP [src/execution.rs:188](https://github.com/ligl/nautilus_ctp/blob/197078d19a792099922ccd460341edc31cfe0d6e/src/execution.rs#L188) 的 collection 只向已存在的 TraderWorker try_send Coverage 请求并 await oneshot；Core finish 再借 Cache。此设计没有把 live Cache 移出 Core，线程边界正确，但 Core report future 的取消与 TraderWorker 的 native query 分离。[src/execution/session.rs:408](https://github.com/ligl/nautilus_ctp/blob/197078d19a792099922ccd460341edc31cfe0d6e/src/execution/session.rs#L408) worker 接管请求后继续采集、最后 response.send，忽略接收端已关闭。由源码可推导：若 Core report deadline 先到，已提交 SDK query 可能继续直至其自身期限或终止回报；报告 finalizer 不会运行，但 worker 不因此自动释放 query。并非已观测故障或 native API 支持 cancel 的证明。

正确处理方向：区分未开始/已开始/已收到终止事实。未开始且 caller 已取消的只读任务可考虑跳过；已开始的 SDK query 仍由单 owner 完整 drain，或在无法证明结束时 invalidate/release；不能仅 drop receiver 就开启冲突查询。取消报告不应丢弃期间独立真实 private callbacks，亦不得改变其 Core application。当前 QueryGuard 在未完成 drop 时失效 native session（[src/ctp_api/trader/query.rs:312](https://github.com/ligl/nautilus_ctp/blob/197078d19a792099922ccd460341edc31cfe0d6e/src/ctp_api/trader/query.rs#L312)）；这不是应被无条件删除的冗余。需要验证报告取消、迟到最后行、Core 再次 admission、native pacing、shutdown 与 command outcome。不要为此新增独立 report task manager。

### 10.5 CTP 现有单队列、私有事实与流控

[src/ctp_api/trader/query.rs:338](https://github.com/ligl/nautilus_ctp/blob/197078d19a792099922ccd460341edc31cfe0d6e/src/ctp_api/trader/query.rs#L338) QueryPacing 按单 native session 的 request id 与下一次允许时间控制查询，等待期间继续消费 events；[src/ctp_api/trader.rs:1230](https://github.com/ligl/nautilus_ctp/blob/197078d19a792099922ccd460341edc31cfe0d6e/src/ctp_api/trader.rs#L1230) collect_investor_query 交错交付已捕获 private callbacks、核验 request id/scope、直到 last。复用原生 serial owner 是合理的。time::sleep_until 用于真实流控 deadline，与用任意 sleep 掩盖同步缺陷不同；仍要区分可证协议 pacing、reconnect backoff 和单纯猜测时序。

[src/execution.rs:495](https://github.com/ligl/nautilus_ctp/blob/197078d19a792099922ccd460341edc31cfe0d6e/src/execution.rs#L495) 使用容量 1 的统一 WorkerRequest channel；commands 和 report/query 共用，try_send 在满时失败。[src/execution.rs:580](https://github.com/ligl/nautilus_ctp/blob/197078d19a792099922ccd460341edc31cfe0d6e/src/execution.rs#L580) 只有成功入队才向 Core 返回已接管；失败未发送与已接管后的未知结果必须保持不同标准路径。[src/execution/session.rs:267](https://github.com/ligl/nautilus_ctp/blob/197078d19a792099922ccd460341edc31cfe0d6e/src/execution/session.rs#L267) private events 优先、requests 次之、auto-refresh 最后；一旦在请求分支 await 多个 SDK query，外层 select 不会再处理新命令，内部 collector 仍处理 private updates。由此存在两个需实测的行为：全量四流 query 占用唯一 owner 可推迟后续取消/提交；持续 private activity 可延后 background refresh。这是静态调度关系，不是已测 latency、死锁或必然饥饿。

优先消除 NC-01 的不必要查询耦合，测量实际 queue pressure、query deadline 与 command handoff；再决定是否需要最小 admission/coalescing/priority 调整。不要直接用无界队列替换容量 1（隐藏 overload），也不要先引入新的通用 scheduler。真实交易所请求频率、SDK serial 约束和命令结果归属是必须保留的边界。read-only query 可以失败/取消，不等于 state-changing command 可 retry。

### 10.6 连接、失效、关闭和 readiness

[docs/developer_guide/adapters.md:786](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L786)：start 安装 plumbing；connect 成功需 transport + 必需 bootstrap 可用；disconnect 禁止新网络工作并关闭 transport；stop/reset/dispose 幂等或明确可重试清理，不能丢弃 unresolved ownership。sender setup 在 factory/constructor 及 start；thread-local sender lookup 仅在绑定线程使用，worker 继承 owned sender。当前 CTP constructor/start emitter 安装方向正确（[src/execution.rs:116](https://github.com/ligl/nautilus_ctp/blob/197078d19a792099922ccd460341edc31cfe0d6e/src/execution.rs#L116)、[src/execution.rs:417](https://github.com/ligl/nautilus_ctp/blob/197078d19a792099922ccd460341edc31cfe0d6e/src/execution.rs#L417)）。

[src/execution/session.rs:102](https://github.com/ligl/nautilus_ctp/blob/197078d19a792099922ccd460341edc31cfe0d6e/src/execution/session.rs#L102) worker 在 stop/fault 先失效 generation，隔离发送路径 drain 已接管但未发的 queued commands，再 close SDK；有明确职责。当前只读 reconnect 不丢失全部任务所有权，但已有 account projection 未发布，重复 connect 的 channel-liveness 也不证明 ready（§2）。重构应从 Nautilus lifecycle postconditions 推导，而非引入柜台业务恢复状态机。区分 transport validity、account/report observability、命令所需局部 native capability；不要把无关 report 失败扩大成所有能力失效，也不允许未证明可用的交易。

[docs/concepts/live.md:97](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/concepts/live.md#L97)：shutdown 有 delay_post_stop recovery window，在此期间继续处理 evidence、无新 reconciliation query；仍未确认的 retained submission 到边界应返回错误并列出 IDs，同时继续 disconnect/cleanup。accepted 不等于 cancel 已完成/position flat；不能在 CTP 内再实现一套全局 shutdown recovery policy。必须补 §4 的 factory retention 声明及真实 Core stop/timeout 验证，保留未发命令明确失败和已发未知不盲重试。

### 10.7 第三轮对 CTP 重构的实际影响

| 保留的机制 | 必须收敛或验证的部分 |
| --- | --- |
| 单 native owner、RequestId、query pacing、scope validation、callback facts | 报告粒度按消费者；取消与 drain；异步查询不可阻断无关事实 |
| TaskGroup、NativeFrontSlot、SDK release lease | 不重复实现任务管理；typed result/owner 选择；连接 ready 与 session validity |
| 标准 ExecutionReportTask、Emitter、DataEvent | finalization 不改变 Core；区分 enqueue/apply/durable；跨通道时序不作假设 |
| 必要 active OrderContext、pending native facts | 标准 tracked/external/recovered route，安全 retirement，不建立全历史 OMS |
| Core Cache/Risk/Position 与物理数量投影 | 不复制 Core，验证逻辑/物理承诺、跨通道 freshness、实际命令准入 |
| 现有 Data/Calendar/Provider 验收契约 | 继续深入标准 DataEngine subscription/request/bar 消费，而非因 Trader 重构破坏已验证模块 |

下一步研究标准 DataClient、DataEngine、subscription owner、request/response correlation、Bar 聚合与历史/实时一致性，及官方 DataTester/ExecTester 验收体系。后续工程测试必须区分 task cancellation、native completion、Core state application、strategy callback 和 persistence；至少覆盖 query abort before/after send、迟到/交错回调、worker exit、reconnect readiness、queue full、shutdown unresolved、同一事件在两个通道的可见顺序。以上是研究发现和验证要求，不是通过声明。本轮无生产代码、依赖、测试或发送权限改动。


## 11. 第四轮：DataClient / DataEngine、订阅、历史请求、实时和回测（2026-12-12）

基准 Nautilus `663695d39621a249858e2e05c64b1e2035d5b803`，CTP `6ea13b33ceb6c310c8e1022a83d432138fe73bdb`。研读标准 DataClient、DataClientAdapter、DataEngine request/response/registry/bar/dispatch、BarAggregator、BacktestEngine replay、官方 Adapter guide、Bar 与 data testing 文档、OKX 历史响应、Betfair 成交转换、IB bar stream 的局部实现，以及 CTP Data、Provider、BarSeries、Replay 和现有验证入口。不是全部 DataEngine 或所有 adapter 的逐行审计；未新增运行证据。

### 11.1 标准订阅所有权与原生订阅不是一回事

[crates/data/src/engine/mod.rs:909](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/data/src/engine/mod.rs#L909) 先验证 routing、保留 intent、准备 groups 再 dispatch。[crates/data/src/client.rs:66](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/data/src/client.rs#L66) DataClientAdapter 保存各标准数据类型的 active subscription set 和 SubscriptionRegistry；[crates/data/src/client.rs:274](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/data/src/client.rs#L274) 处理 retained intent；[crates/data/src/client.rs:705](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/data/src/client.rs#L705)、[crates/data/src/client.rs:851](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/data/src/client.rs#L851) 通过 batch helper 只对实际需要的 member 调用底层 client，并考虑 partial acceptance。[crates/data/src/engine/mod.rs:1144](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/data/src/engine/mod.rs#L1144) unsubscribe 按实际 route 与 retained intent 处理。[crates/data/src/engine/bar.rs:460](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/data/src/engine/bar.rs#L460) internal bar 在仍有 exact-topic consumer 时保留 aggregator。不能把某一种 subscription 的 owner/release 规则机械推广到其他类型。

CTP [src/data.rs:106](https://github.com/ligl/nautilus_ctp/blob/6ea13b33ceb6c310c8e1022a83d432138fe73bdb/src/data.rs#L106) Subscriptions 的 quote/trade/book/depth/bar/raw 及 native_instance，解决多种标准消费需求共享一个 SDK symbol subscription。DataEngine 不知道这种原生合并关系；Adapter 需要维护它以及 SDK ack、consumer admission boundary 和原生连续性，不需要再保存 Strategy/Actor 级 owner 或重建通用 subscription registry。[src/data.rs:1122](https://github.com/ligl/nautilus_ctp/blob/6ea13b33ceb6c310c8e1022a83d432138fe73bdb/src/data.rs#L1122) worker 按最新 desired 配置订阅/退订，[src/data.rs:1240](https://github.com/ligl/nautilus_ctp/blob/6ea13b33ceb6c310c8e1022a83d432138fe73bdb/src/data.rs#L1240) 以实际 receipt boundary 隔离迟到旧帧；这不是重复 Core cache。

需要验证标准多 actor 同类订阅、不同数据投影共享一个原生 feed、部分失败、最终取消、退订后重新订阅、reconnect 后 replay intent。不能把 DataClient 方法返回 Ok 等同 SDK 已确认订阅。已有 data subscription soak/recovery fixtures 是证据入口，非本轮新 PASS。

### 11.2 请求与响应：一次请求有独立 identity、freshness 和 completion

[docs/developer_guide/adapters.md:872](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L872)：Subscription 是持续意图；Request 是当前或历史数据查询。除明确接口允许 cache 结果外，显式请求需要真实 provider fetch；原始 params、identity、filters、correlation 不应被擅自改变。[crates/data/src/engine/mod.rs:1605](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/data/src/engine/mod.rs#L1605) 直接提交错误由 engine 转成 terminal failure envelope。异步任务接管后错误需要标准 DataRequestFailed（[crates/data/src/engine/mod.rs:1934](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/data/src/engine/mod.rs#L1934)），可带已成功部分响应；ResponseEnvelope 通过 completion/correlation 处理多阶段数据，不能靠只返回 Ok 或日志使 caller 永久等待。

[crates/adapters/okx/src/data.rs:1674](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/okx/src/data.rs#L1674) 明确区分 Complete（完成 envelope，可写 catalog）、Truncated（带部分数据的 failure，可缩小窗口重试）、Unverified（plain response，不能声明完整覆盖）；[crates/adapters/okx/src/data.rs:3042](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/okx/src/data.rs#L3042) request_bars 保留 start/end/limit/request_id/params，以 task 收集并发送对应响应。这是按需求提供真实事实的参考，不要求所有 adapter 实现历史服务。CTP live DataClient 当前无历史 request override（[src/data.rs:736](https://github.com/ligl/nautilus_ctp/blob/6ea13b33ceb6c310c8e1022a83d432138fe73bdb/src/data.rs#L736) 至 impl 结束）；SDK 不提供相应事实时，采用标准 unsupported 路径，不把本地快照缓存/回放工具伪装为 query API。独立 Catalog 或另一个 DataClient 提供历史是正常系统组合。Provider 的 load 与 DataClient request_instruments 是不同接口；当前 Provider 可查询定义，并不等于 CTP DataClient 已支持 TC-D01 标准 request。需要根据实际消费需求补能力或明确缺口，而非报告已通过。

### 11.3 Instrument 定义的 ownership

[docs/developer_guide/adapters.md:911](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L911) 明确 fetch/accept/update/publish：bootstrap/stream/refresh/request 共用接受规则；定义更新先同步 parser cache，再通过 DataEvent 发布；跨任务必须有可证应用边界；material definition comparison 不等于 InstrumentId equality。ExecutionClient 若保留定义应订阅标准 instrument updates，保留 InstrumentSubscription guard，重连前检查旧 cache；与 strategy subscription 无关。

[src/data.rs:308](https://github.com/ligl/nautilus_ctp/blob/6ea13b33ceb6c310c8e1022a83d432138fe73bdb/src/data.rs#L308) CTP 先查 Core Cache，再调用标准 Provider 补缺，异步完成后再次核对 Core 定义，优先保留宿主未归 Adapter 所有的 metadata；[src/provider.rs:127](https://github.com/ligl/nautilus_ctp/blob/6ea13b33ceb6c310c8e1022a83d432138fe73bdb/src/provider.rs#L127) 通过 InstrumentStore 保存加载结果。方向正确；不为 report 内逐行网络请求建第二套 provider。当前支持范围为 configured futures，不能泛化到所有合约、动态 definition updates 或无 calendar 覆盖标的。后续若支持定义变更，按真实 venue revision/timestamp 与上游接受路径设计。

### 11.4 Bar 的 aggregation source 表示生产者边界，不表示 venue 原生提供 K 线

[crates/data/src/engine/bar.rs:441](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/data/src/engine/bar.rs#L441)：INTERNAL 由 Core 创建 aggregator，EXTERNAL 交给 client；[crates/data/src/engine/bar.rs:899](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/data/src/engine/bar.rs#L899) LAST internal bar 订阅 TradeTick，其他价格类型订阅 QuoteTick，composite 可用 external bar 源。[crates/data/src/aggregation.rs:83](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/data/src/aggregation.rs#L83) 是标准 price/size 与 bar update 的输入。内部 aggregation 不能恢复源数据未提供的逐笔价量或外部交易时段语义。

CTP 采用 external LAST bar（[src/data/bars.rs:43](https://github.com/ligl/nautilus_ctp/blob/6ea13b33ceb6c310c8e1022a83d432138fe73bdb/src/data/bars.rs#L43)），是因为在 DataEngine 之外由 adapter 构造，不意味着柜台直接发送 Bar。原始累计 Volume/Turnover、半秒边界、真实交易时段、盘间休市、稀疏行情、连续性和部分日极值需要特定转换。[src/data/observation.rs:201](https://github.com/ligl/nautilus_ctp/blob/6ea13b33ceb6c310c8e1022a83d432138fe73bdb/src/data/observation.rs#L201) 维护原始计数器观察基准；[src/data.rs:1389](https://github.com/ligl/nautilus_ctp/blob/6ea13b33ceb6c310c8e1022a83d432138fe73bdb/src/data.rs#L1389) trade projection 与 bar observation 路径明确分开；不能仅把 snapshot-derived TradeTick 输入标准 TimeBarAggregator 就宣称 WH6 一致性。此前 data regression 的半秒/evidence/clock 结果继续作为证据，不在本次重新推断市场规则。原生 BarAggregator 可用于其实际输入与窗口语义满足的独立需求，不强制全部周期或价格类型由 CTP 自研；现有 SHFE rb/hc/bu、MINUTE/HOUR/DAY/WEEK LAST 支持边界不能自动扩大。

官方 Betfair [crates/adapters/betfair/src/data.rs:468](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/betfair/src/data.rs#L468) 按 (instrument, price) 的累计成交量差量构造 TradeTick，证明标准 TradeTick 允许特定外部聚合事实的适配实践；其 price-level evidence 与 CTP 全市场累计 Volume+LastPrice 不同，不证明每条 CTP snapshot 对应一笔真实成交，也不保证多笔不同价位成交可精确还原。IB [crates/adapters/interactive_brokers/src/data/streams.rs:755](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/interactive_brokers/src/data/streams.rs#L755)、[crates/adapters/interactive_brokers/src/data/streams.rs:963](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/interactive_brokers/src/data/streams.rs#L963) 有 historical bar subscription 与 resume/duplicate/revision state；说明为外部流语义保留明确目的的本地状态是合理的，不应复制不适用的恢复规则。

### 11.5 DataEngine 接收 Bar 与 Backtest 事件时间

[crates/data/src/engine/dispatch.rs:501](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/data/src/engine/dispatch.rs#L501) live/aggregator bars 以标准 BarType 写 Cache 并按需 publish；validate_data_sequence 可拒绝较旧 event/init 时间，但不是 source correctness 检验，不能替代 Adapter 的成交量守恒、边界、OHLC 校验。历史 response 的 bars 走批量 cache 路径（[crates/data/src/engine/dispatch.rs:465](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/data/src/engine/dispatch.rs#L465)），request-generated historical aggregation 有独立 historical insert；不是实时 on_bar 流的同义词。不能为 warmup 伪造实时事件或把已知迟到数据静默当新行情。

[docs/concepts/data/bar.md:19](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/concepts/data/bar.md#L19)：完整 Bar 在执行模拟中不得早于其形成时刻可见；[crates/backtest/src/engine.rs:449](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/backtest/src/engine.rs#L449) 按 ts_init 排序，[crates/backtest/src/engine.rs:1100](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/backtest/src/engine.rs#L1100) 先将该数据送模拟 venue，再经 DataEngine 处理，交付 callbacks、deferred commands 和 settle。Live/Backtest 共享标准领域消费，但 arrival ordering 与模拟 venue 时间推进有不同机制。ts_event 描述外部事件/Bar 结束；ts_init 是可用/初始化时间的运行契约，不得为回测便利伪造提前可见。CTP [src/data/bars.rs:722](https://github.com/ligl/nautilus_ctp/blob/6ea13b33ceb6c310c8e1022a83d432138fe73bdb/src/data/bars.rs#L722) 用 cutoff 决定可关闭 window、end 为 ts_event、实际 now 为 ts_init；支持有证据的晚发布，不能统一把二者改成分钟起始。原始行情回放 [src/data/replay.rs:39](https://github.com/ligl/nautilus_ctp/blob/6ea13b33ceb6c310c8e1022a83d432138fe73bdb/src/data/replay.rs#L39) 复用 ActiveMarket 投影，[src/data/replay/driver.rs:129](https://github.com/ligl/nautilus_ctp/blob/6ea13b33ceb6c310c8e1022a83d432138fe73bdb/src/data/replay/driver.rs#L129) 使用 kernel clock 并验证 input.ts_init，actor 不自行推进 time。故此路径是最小原生事实适配，不是第二个 BacktestEngine。历史 OHLCV 直接回放仍须正确转换 WH6 标签及可见时间；已聚合 Bar 与原始 CTP 输入不得混作独立成交事实重复馈送。历史回放一致性应按同一 observable 输入、订阅及 deadline policy 比较，不把实际 live latency 与理想历史时间戳视为必然相同。

### 11.6 新增确认的 lifecycle 问题

[src/data.rs:564](https://github.com/ligl/nautilus_ctp/blob/6ea13b33ceb6c310c8e1022a83d432138fe73bdb/src/data.rs#L564) MD connect 在 is_connected=false 但 commands channel 仍存活时直接返回 Ok。与 Trader 类似，这不满足 [docs/developer_guide/adapters.md:786](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L786) 的 repeated connect readiness 契约。worker reconnect 尚未完成时，channel alive 不等同 native front 可用。应在统一 lifecycle 重构中同时修正 MD/Trader，以实际同代 readiness、bounded connection deadline 与标准任务/资源所有权为依据；不改已验收的行情聚合模型。未观测实际错误发生率，不声称存在死锁。Provider cache bootstrap 与原生 release lease 仍保留。

## 12. 官方 Adapter 验收体系及本项目后续测试原则（2026-12-12）

已研读 [docs/developer_guide/spec_data_testing.md:17](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/spec_data_testing.md#L17) 的 Rust/Python DataTester 配置、时间戳及 TC-D01/20/21/30/31/40/41/70–73；[docs/developer_guide/spec_exec_testing.md:20](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/spec_exec_testing.md#L20) 的 ExecTester、RiskEngine bypass 与 reconciliation 配置、TC-E80–89 分组。此前 §6 已研究报告与 commission 相关规则。此次建立验收映射，不声称已经执行官方全部用例。官方示例是消费合同测试工具，不是全部生产能力证明。

| 契约/用例 | CTP 当前依据与下一步 |
| --- | --- |
| TC-D01 request instruments | Provider load 有独立测试；DataClient request 并未实现，不等价 PASS；明确支持计划 |
| TC-D10/12/20/30/40 | 标准 book/quote/trade/bar 实际消费、tick scale、OHLCV；保留 CTP 快照/差量语义专项证据 |
| TC-D21/31/41 | live client 无历史请求实现，明确 unsupported；Catalog/Replay 测试另记 |
| TC-D70/73 | actor stop/retirement、最后 owner 释放、实际 SDK unsubscribe/ack；已有 soak 与 recovery runner，需补标准用例映射 |
| TC-D71/72 | 只支持已定义参数；不静默忽略改变语义的未知 params；不把历史请求列 PASS |
| TC-E80/82 | 标准 market open/close；现有隔离 LIMIT/DAY 不得标 PASS，明确能力缺口 |
| TC-E81 | cancel all on stop；当前 public read-only 与 cancel_all 未支持，不以单笔 cancel 冒充 |
| TC-E84–87 | prior session open/filled/long/short；Core 已一致仅证明幂等，应增加真实可表达差异、标准报告及实际 Core consumption |
| TC-E88/89 | deterministic offline fee-failure tests；区分 unavailable fee vs unrepresentable required fee；不随意改用户批准的 policy |

官方 ExecTester 以 bypass RiskEngine 隔离 adapter execution contract，真实风险消费必须另外使用正常 RiskEngine 验证；两套不是替代。CTP [examples/node_data_tester.rs:132](https://github.com/ligl/nautilus_ctp/blob/6ea13b33ceb6c310c8e1022a83d432138fe73bdb/examples/node_data_tester.rs#L132) 使用自身标准 actor（不是官方 DataTester 实例），覆盖 CTP raw/订阅/书本等需求。[tests/regression/run-data-validation.sh:61](https://github.com/ligl/nautilus_ctp/blob/6ea13b33ceb6c310c8e1022a83d432138fe73bdb/tests/regression/run-data-validation.sh#L61) 已有 unit、provider、Core consumers、生产 replay、WH6/JoinQuant、bench、soak、storage 与 native 样本入口；[test.sh:2](https://github.com/ligl/nautilus_ctp/blob/6ea13b33ceb6c310c8e1022a83d432138fe73bdb/test.sh#L2) 统一 full suite。避免重新建设重复测试 runner：保留有价值的原生证据，按官方 test ID 及具体能力建立索引，用真实缺口决定新增测试。风险/成交/任务失败优先以无副作用离线 SDK fixture 覆盖，不未经用户授权发送任何柜台交易。正式结论分别标为 PASS（实际运行证据）、FAIL、UNSUPPORTED（明确产品能力边界）、DEFERRED（尚未运行/依赖缺失），不是官方测试名或 exit=0 就意味着生产可用。

## 13. 阶段性研究收敛

四轮学习已覆盖总体架构、标准 Adapter 契约、ExecutionEngine/ExecutionManager、OMS/Risk/Portfolio、LiveNode/TaskGroup/消息时序、DataEngine/Provider/Replay 与官方测试规范的相关主链路。OKX、Betfair、IB 的相关代码已交叉核对；Binance/Bybit/Polymarket 等未完成全面研究，不宣称掌握全部 Nautilus 子系统。当前足以回到 NC-01–10 的有序重构设计，但实际每个变更仍应核对锁定 trait、caller、失败路径、标准测试，针对性补读官方 adapter，不无限延长脱离需求的学习。

后续先形成最小纵向切片：独立 Order/Position/Fill reports 的消费者、真实 scope/coverage、费用可表达边界、Core 原生差异消费；保留单 native worker 与必要 protocol state，移除 report 与 inventory/全历史匹配的非必要依赖。优先修复已明确的 factory retention 契约，生命周期统一阶段同时修正 MD/Trader repeated connect readiness 和 reconnect account observability。避免重新设计已经验证的 Data/Calendar/Provider、另建 OMS/结算/报告调度系统。未经实际代码、双 SDK 本机测试和标准 consumer 验收，生产发送门禁不改变。本轮仅补充研读文档，不修改生产代码、测试、依赖或权限。
