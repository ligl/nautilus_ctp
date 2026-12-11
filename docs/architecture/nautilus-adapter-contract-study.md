# Nautilus 原生架构与 Adapter 契约研读

日期：2026-12-12。源码基准：Nautilus `663695d39621a249858e2e05c64b1e2035d5b803`；CTP `90514802f5f8559e2cf681d1a3265c26f41bc86c`。研究范围：架构、Adapter ports、LiveNode lifecycle、DataEngine、ExecutionEngine、RiskEngine、Portfolio、CacheView、报告与标准对账、原生执行上下文；官方 OKX 和 Betfair 的相关真实实现。阅读官方 Adapter Developer Guide 的基础/运行时/执行/报告/费用/身份/事件契约、Architecture、Adapters、Execution Policies、startup/runtime reconciliation、Accounting 相关章节、标准测试规范。本文是锁定版源码学习笔记和后续必读索引，不替代上游契约、用户批准的 CTP 领域规则或实际验证。不是所有 upstream crates/adapter 的逐行审计；未运行测试，不改生产代码或依赖。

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
