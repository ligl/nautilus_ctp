# Nautilus 的 Adapter 消费契约

此页描述 NautilusTrader 0.71.0 的实际调用方，具体源码证据保留其验证时的 revision。依赖升级须重查 trait、调用者、响应终止及测试，不把其他 Adapter 的市场特例当作通则。

## 0. 当前依赖（0.71.0，a9acb694）

当前上游锁定于 [a9acb694](https://github.com/nautechsystems/nautilus_trader/commit/a9acb69496241fb96051cbfdc0b40ffe04cdb16c)。源码复核确认 [ExecutionClient::generate_startup_mass_status](https://github.com/nautechsystems/nautilus_trader/blob/a9acb69496241fb96051cbfdc0b40ffe04cdb16c/crates/common/src/clients/execution.rs#L505) 保留合约范围参数，[LiveNode 调用方](https://github.com/nautechsystems/nautilus_trader/blob/a9acb69496241fb96051cbfdc0b40ffe04cdb16c/crates/live/src/node/mod.rs#L885-L936) 仍在总超时内传递该范围并应用报告，[BarAggregatorWarmup](https://github.com/nautechsystems/nautilus_trader/blob/a9acb69496241fb96051cbfdc0b40ffe04cdb16c/crates/data/src/engine/bar.rs#L1454-L1510) 仍以历史去重后按到达顺序释放暂存行情。这些接口核对不替代完整回归；历史运行证据不自动适用于新 revision。

### Execution 生产契约复核（2026-12-26）

- [ExecutionEngine 提交入口](https://github.com/nautechsystems/nautilus_trader/blob/a9acb69496241fb96051cbfdc0b40ffe04cdb16c/crates/execution/src/engine/mod.rs#L2048) 对 `submit_order` 的同步 Err 生成 Denied；成功返回后才标记 dispatched。异步 worker 后续确定未发送须主动生成 Denied。撤改使用相应命令 ID 的 Denied；未知发送不得本地伪造拒绝。
- [LiveNode builder](https://github.com/nautechsystems/nautilus_trader/blob/a9acb69496241fb96051cbfdc0b40ffe04cdb16c/crates/live/src/node/builder.rs#L638) 拒绝要求保留未决订单的 factory 搭配 `ResolveLocally`。CTP factory 已声明该能力，客户端也返回 `retain_unresolved_submissions=true`。标准 `RetainUnresolved` 默认值可复用。
- [Core MassStatus 应用](https://github.com/nautechsystems/nautilus_trader/blob/a9acb69496241fb96051cbfdc0b40ffe04cdb16c/crates/live/src/execution/manager.rs#L852) 先应用委托/成交后处理仓位，并返回 `unresolved_positions`；[LiveNode](https://github.com/nautechsystems/nautilus_trader/blob/a9acb69496241fb96051cbfdc0b40ffe04cdb16c/crates/live/src/node/mod.rs#L993) 在非空时拒绝启动。在 `generate_missing_orders=false` 时，仓位差异不会触发合成纠正；[未解决仓位检查](https://github.com/nautechsystems/nautilus_trader/blob/a9acb69496241fb96051cbfdc0b40ffe04cdb16c/crates/live/src/execution/manager.rs#L1872) 只遍历显式报告。因此报告有效性、缺失覆盖、Core 最终应用和宿主安全配置分别判断。`ensure_position_report_coverage` 保留缺行、负的预计方向敞口及预计双向敞口限制；显式单向/Flat 差异由 Core 判断。无 venue position ID 时 startup 仍按单个方向报告与账户净量比较，真实双向方向报告在运行期的可比较性不能推出 startup 可恢复性。`generate_missing_orders=false` 与 `filter_position_reports=false` 是该宿主契约的必要配置；[公开 factory trait](https://github.com/nautechsystems/nautilus_trader/blob/a9acb69496241fb96051cbfdc0b40ffe04cdb16c/crates/common/src/factories/client.rs#L76) 不暴露 Core 对账配置。
- 锁定 `generate_startup_mass_status` 的合约范围由上述 LiveNode 调用方传入，报告应用后才启动策略。隔离发送能力独立校验，启动报告遵守同一请求范围。原生 OrderRef 仍依据完整账户查询及当前会话身份分配；本地工作单恢复冲突和选定命令范围由 worker 校验。双 ABI 夹具验证范围外历史成交、引用分配不可用以及恢复活动单冲突均按各自的标准报告与命令结果处理。
- [锁定指南](https://github.com/nautechsystems/nautilus_trader/blob/a9acb69496241fb96051cbfdc0b40ffe04cdb16c/docs/developer_guide/adapters.md) 的 Commission failure handling 及 [TC-E88/E89](https://github.com/nautechsystems/nautilus_trader/blob/a9acb69496241fb96051cbfdc0b40ffe04cdb16c/docs/developer_guide/spec_exec_testing.md) 要求失败费用不产生虚构费用/终态，并保留恢复可能。CTP `requires_authoritative_fills=true` 与 `calculate_commission` 返回 Err 已覆盖推断成交路径；实际 native Trade 缺费用及本地 typed Option 例外仍需按首发范围完成端到端验证。详见[上线复审](../testing/production-readiness.md#execution-生产就绪复审2026-12-26nautilus-a9acb694)。

## 1. 历史锁定版复核（0.71.0，930aa1a2）

- [Adapter Developer Guide](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/docs/developer_guide/adapters.md) 和 [ExecutionClient](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/common/src/clients/execution.rs#L484) 保留标准账户和报告入口。Core 将 `reconciliation_instrument_ids` 传给 `generate_startup_mass_status`。公开 CTP 客户端在经济投影和 Core 覆盖检查前应用该范围，避免范围外未知手续费阻断所选合约。原生查询保留账户、交易日及会话校验。范围为空时使用全账户投影。范围限定此次报告及其启动见证，持续私有回报仍按现有会话路径处理。
- [LiveNode](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/live/src/node/mod.rs#L852) 在有限超时内收集报告、应用启动对账并初始化 Portfolio，然后启动策略。[Hosted 的停止状态](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/live/src/node/state.rs#L199) 仍由标志位传递，[启动对账等待](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/live/src/node/mod.rs#L3209) 在 Owned 模式可由进程信号中断。CTP-only 宿主继续使用有限 `timeout_reconciliation`、无 lookback，并显式关闭 `generate_missing_orders`。
- 对已确认身份的 Core `Canceled` 订单，启动 MassStatus 可报告柜台 `Canceled` 或 `Filled` 以及新增的逐笔成交。原生成交须覆盖柜台累计量，未入账成交须精确解释累计增量且具备可表达的费用。柜台仍为 `Canceled` 时，原生执行时间须不晚于已确认的撤单时间。Core 补记部分成交后保留余量已撤的状态，完全成交后推进为 `Filled`。 [Core 成交投影](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/live/src/execution/manager.rs#L5092) · [成交后的订单状态](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/model/src/orders/mod.rs#L1713)
- 运行期持仓检查发现差异后，LiveNode 按合约和回看时间窗请求 `GenerateFillReports`，再由 Core 应用准备完毕的 `FillReport`。CTP 独立成交查询允许给身份已确认的 `Canceled` 订单补报原生逐笔成交。订单条款、剩余数量、查询窗口和费用证据校验仍适用。会话一旦保留同一原生订单的撤单事实，新增查询成交就须符合已知撤单时间和累计成交量，Core 尚未应用撤单时也一样。 [运行期查询生成](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/live/src/execution/manager.rs#L3278) · [LiveNode 成交报告处理](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/live/src/node/reconciliation.rs#L419)
- 私有成交回报使用报告路由、仍在等待成交的本地订单或退休订单保留的原生撤单时间。新增成交的原生执行时间须不晚于该时间，即使回报在撤单之后才收到。同秒事件保留原生时间的精度，已交付的相同回报继续按原生身份去重。尚在等待撤单累计成交量的本地订单先交付符合原生证据的 `OrderFilled`，补齐数量之后交付 `OrderCanceled`。
- 成交先交付时，本地订单和标准报告路由各自保留该订单已交付的最晚原生执行时间，标准报告路由也纳入已覆盖的启动成交。之后收到的柜台撤单时间须不早于这个时间。普通订单状态更新会保留这项证据，成交回报乱序时仍以执行时间为准。
- 运行期独立持仓查询在同一合约同时有多、空仓时提供两条方向汇总。Core 有两侧报告时会同时比较净量和两侧数量，因此可以在净量相等时通过原生成交查询调查差异。CTP 方向汇总不携带仓位身份或开仓均价。无柜台仓位身份的双向敞口在启动 MassStatus 继续受原有约束。 [Core 持仓比较](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/live/src/execution/reconciliation.rs#L248) · [Core 启动持仓检查](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/live/src/execution/manager.rs#L1915)
- 运行期报告保留柜台实报的零数量及其方向。Core 依据方向字段识别两侧报告，因此柜台多零、空零时仍能发现 Core 等量多空仓的差异。只有原生查询实际返回的方向才生成报告。启动 MassStatus 的显式空仓仍投影为单条 `Flat`。 [PositionStatusReport 的方向判定](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/model/src/reports/position.rs#L142)
- [DataActor 的 Bar 预热](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/common/src/actor/data_actor.rs#L6890) 提供标准 Bar 订阅更新时的历史与实时排序。CtpBar 走独立 CustomData 请求、应答和订阅路径。用 Adapter 的历史预热探针核对这条路径实际交付的顺序、覆盖终止和指标输入。

## 行情与历史消费

DataClient 提供定义并经标准事件路线交付行情；Core 拥有 Cache 和订阅状态，不由 Adapter 直接写 Cache。标准 `Bar` 与作为 `CustomData` 的 `CtpBar` 是不同事件，不能假设自定义事件会自动更新标准指标或用于模拟撮合。

[Adapter 的历史实现](../design/ctp-md-store.md)区分窗口标签 `ts_event` 与在调用者时钟上可见的 `ts_init`。保留请求 ID、ClientId、参数和终止状态；已有的部分数据与“完整覆盖”分开，不能用成功空响应掩盖必要历史缺失。Live 由后台查询；Replay 的可见时点由虚拟时钟决定。

## 账户、路由及执行

Core Cache、Portfolio、RiskEngine 与 ExecutionManager 拥有各自的标准状态；CTP 侧只承担真实外部事实和协议关联，见[领域边界](ctp-domain-refactoring.md)。启动对账和运行期检查有不同输入与身份要求。独立查询不应因其他未授权能力而整体失效，真实经济证据不足也不能伪造报告。正式构建的原生发送门禁独立于 Core 接收报告；fixture 验证只代表所覆盖的调用路径。

[此前逐轮上游研读（固定版本）](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/architecture/nautilus-adapter-contract-study.md)中的旧 pin 与行号用于历史复现，而非新构建的接口说明。
