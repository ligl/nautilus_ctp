# CTP Trader 重构设计：基于 Nautilus 的最小适配

**最新 develop 复审（2026-12-10）：** 已按实际构建 pin `663695d39621a249858e2e05c64b1e2035d5b803` 与最新 develop `9e0595419fdf9287423d304f73a85bdd5369bb3a` 完成有限静态终审，详见 [最终规范 §13.13](ctp-refactoring-implementation.md#1313-最新-develop-复审及-r0-退出裁定2026-12-10)（commit `7757e30`）。旧 §13.12 的 R1 暂缓裁定已被新终审取代。R0 文档设计及静态终审完成，下一步为 S 全工程收敛（C 清理回归已通过），S 退出后才进入隔离 R1a 最小纵向闭环；实际依赖未升级、真实交易及费用门禁不变。本文其余源码版本和实验为历史记录，不是新 pin 的运行验收。

**2026-12-10 更新：R0 文档设计已完成。** 本文为研究记录，后续实施以 [重构编码设计规范 §13](ctp-refactoring-implementation.md#13-trader-重构最终编码规范2026-12-10r0-设计收敛) 为唯一现行 Trader 编码入口；当前阶段 S，R1a 暂缓。历史候选与最终规范冲突时以最终规范为准。

日期：2026-12-09  
状态：架构方向已确认；详细接口与兼容性验证待完成；暂停旧 Trader 增量开发。  
代码基线：`fd51c9b15809d0cc64513f884aa39a9876975745`；验收记录提交 `0a9155944ac35eda114515114d7d62a9c7a24f35`。  
Nautilus 锁定版本：`4fe0e3c3b60f05b31f8682f24609d5914ddd4267`。

本文汇总 2026-12-09 Trader（Execution / Reconciliation）重新审查及后续讨论，作为接续研究入口。本文中已确认的 Trader 架构原则优先于旧 Trader 设计中与之冲突的目标；不修改历史验证记录，不宣称新设计已实现或验收。Data、Calendar、Instrument Provider 的现有研发基线不在本次重构范围内；如需跨模块修改，先说明必要性。不得修改 Nautilus Core 或 ctp2rs，不开放未经验证的生产交易。

## 1. 已确认的架构原则

- Nautilus 是交易系统主体，CTP 是领域适配层。默认采用官方 Adapter 的通用机制，只有明确领域证据证明存在缺口时才增加最小扩展。
- 以 Interactive Brokers（IB）为主要架构参考：一个接入主体、一个真实资金账户对应一个执行客户端；多个交易所只是合约的市场归属和规则属性，不是独立的资金、连接、执行或对账主体。
- Account、Order、Position、Portfolio、RiskEngine、ExecutionEngine、Cache、ExecutionManager 均使用 Nautilus 标准模型；禁止建设第二套通用 OMS、账户账本、策略持仓账本或 Reconciliation Engine。
- Reconciliation **必须**基于 Nautilus 提供的接口、报告模型、任务调度和状态收敛机制设计；Adapter 只负责原生查询、身份关联、语义转换及必要的事实覆盖验证。明确缺口并验证，不因特殊场景自行重建对账系统。
- CTP 主要特殊性为交易日历、交易时段、开平仓及今昨仓。原生订单 ID、异步回报、未知提交、断线重连等是一般适配问题，不作为特殊执行架构的理由。
- 正常事件处理与异常恢复分离。真实回报不应普遍等待全账户一致性证明；命令准入只检查与命令相关的必要能力、原生规则及风险事实。查询完成、消息入队、Core 收敛、持久化与交易就绪不能混同。
- 优先 Rust、单一事实来源、清晰所有权、简单类型和明确错误语义；不使用任意 sleep 等待业务响应（协议流控、超时和重连退避按真实用途设计）。
- 手续费策略未裁定，不擅自使用零、估算、未知首发或事后补偿；不因手续费问题改变整个 Trader 架构。

## 2. 当前代码为何需要重新设计

在代码基线，`CtpExecutionClient` 支持连接、有限账户投影和受限 mass status；标准 submit/cancel/modify/list 等命令仍拒绝执行，粒度化订单、成交、持仓报告和运行期账户查询未实现。近期的 fixture_submit_close、FixtureObserve、FixtureRefresh 等是受控测试路径，不等同生产调用链。

旧方案过度集中于证明、归档、身份恢复与完整经济状态，容易使正常成交、账户、库存及异常恢复耦合。过去的实验和测试是有价值的证据，而不是继续沿用旧架构的理由。最新用户报告为 29/29 命令 EXIT_0，见 [执行验收记录](validation/design/ctp-execution-acceptance.md)；不是生产可用声明。

## 3. 目标职责与数据流

```text
Strategy / RiskEngine / ExecutionEngine / ExecutionManager / Portfolio / Cache
                       | standard Command / Event / Report
                 CtpExecutionClient
                 |               |
              Execution      Reconciliation
           command/event     query/report
                 |               |
    native identity / offset / position buckets / account mapping
                       |
                 TraderSession
         session / requests / callbacks / query pacing
                       |
                 ctp2rs / CTP or OpenCTP
```

TraderSession 是原生协议层：连接、认证、登录、结算确认（必要时）、原生报撤单、查询和响应收集、请求关联、流控、回调、SDK 资源释放。不得依赖 StrategyId、PositionId、Core Cache、Portfolio 或 Core 应用证明。允许协议层维护必要的会话代次、请求关联、回报连续性和资源状态。

CtpExecutionClient：遵循标准 ExecutionClient；读取 Core 订单及账户信息，转换命令和事件，处理 CTP 的最小必要领域差异。Reconciliation 子模块只负责查询和报告投影，不调度第二套恢复生命周期，不直接写 Core Order/Position/Account。

候选文件划分（不要求为抽象而建文件）：
`ctp_api/trader.rs`（及必要子模块）、`execution.rs`、`execution/commands.rs`、`execution/events.rs`、`execution/identity.rs`、`execution/positions.rs`、`execution/reconciliation.rs`。既有模块有正确语义的部分可以复用。

## 4. Account、Exchange 与 OMS

Account 使用 Nautilus 标准 Account；柜台为资金事实来源。AccountId issuer 表示 provider，InstrumentId.venue 保留真实交易所，按实际能力实现 handles_order_venue。不能按 Exchange 复制资金账户，也不能因仅支持部分市场而忽略账户其他真实风险敞口。

IB 的 handles_order_venue 与 AccountId 查询证明上游支持 provider 与 instrument venue 分离。Exchange 用于合约身份、市场规则、交易时段、原生 ExchangeID 和订单/成交 ID 作用域；不建立独立 Exchange 管理子系统。

默认 OMS 为 Hedging（候选设计裁定，尚需集成验证）；尊重 Nautilus 策略级 OMS override 与实际支持范围。Netting 的默认逻辑 PositionId 由 Instrument + Strategy 生成，Hedging 允许独立 PositionId；均由 Core 管理。原生双向持仓与策略 OMS 不是同一概念。Netting 策略不能将原生反向开仓造成的双向敞口误认为平仓或反手。多策略、多账户及 PositionId 作用域须验证。

CTP 的账户方向库存与 Core 策略 Position 是两个视角，而非两套策略持仓。不要引入 VirtualPosition 对象。对相同账户与合约的多空数量分别核对，不能仅比较净数量。今昨仓转换不应关闭并重新创建 Core Position。

账户资金字段映射仍需验证：现有 balance - position_profit / available / locked 公式仅为候选，不代表所有保证金、浮盈与资金口径均已验证。保留权威柜台事实，避免重复实现 Portfolio/RiskEngine。

## 5. 原生订单身份与持久化

IB 可以直接在 order_ref 中携带 ClientOrderId。CTP OrderRef 受字段长度及原生编号规则约束，当前实现使用数字引用，不能直接保存通用 ClientOrderId。

最小关联候选：
- 账户/环境作用域内 ClientOrderId ↔ (TradingDay, FrontID, SessionID, OrderRef)。
- 交易所受理后关联稳定 VenueOrderId；如撤单需要原始 OrderSysID（含原始填充），保留该字段。
- Offset 优先利用 Core 可持久化的订单属性（现有 ctp.offset tag 是候选）；不重复保存完整 Order、Strategy、Position 或历史经济账本。

Nautilus CacheDatabaseAdapter 已提供账户、订单、持仓、Order-Position、Order-Client 索引加载与持久化。优先使用 Core 自身持久化及通用 Cache 键值接口保存不可重建的 CTP 身份（需验证写入确认、重启加载、作用域与崩溃窗口）。若标准接口不能保证报单前必要持久化，则只实现最小身份记录，而非旧 IntentStore 全部职责。

未知提交不能因超时盲目重发；确定未发、明确拒绝、已受理、未知结果分别处理。Core 内存已应用不等于数据库已可靠落盘；需实际后端及崩溃实验。

## 6. 今昨仓：参考 WH6、博易大师及量化软件

### 6.1 使用语义

文华 WH6、博易大师提供普通平仓、指定平今/平昨及平仓优先级（具体功能随市场/下单模式而异）。普通平仓可以依据优先顺序选择可用库存；显式指定不应擅自改用另一桶。博易大师的持仓列表区分数量、可用数量与适用市场的今昨属性。快期有费用优先方式；vn.py OffsetConverter 与 TqSdk offset_priority 提供上层转换/执行辅助参考。

公开资料仅支持操作语义，不证明这些软件内部缓存、冻结或拆单的具体实现：
- [WH6 三键下单](https://www.wenhua.com.cn/new_guide/Wh6/sanjianxiadan.html)
- [博易大师三键下单](https://www.pobo.net.cn/helponline7/byds/help_10-2.html)
- [博易大师持仓信息栏](https://www.pobo.net.cn/helponline7/byds/help_14-1.html)
- 后续若研究 vn.py、TqSdk、快期实现，重新定位版本化源码或官方文档。

区分三种概念：
1. Position Bucket：真实账户持仓的今/昨数量属性。
2. Close Priority：平仓分配策略（TodayFirst、YesterdayFirst、显式指定）。
3. Offset：一笔具体原生委托的开平性质（Open、Close、CloseToday、CloseYesterday）。

### 6.2 市场规则

SHFE/INE 普通单腿期货是客户端需要主动选择平今/平昨的主要市场；DCE/CZCE/CFFEX/GFEX 普通平仓原则上使用 Close，由市场/柜台规则处理。具体 SDK 请求码、回报标准化（包括 Close 与 CloseYesterday）、实际库存扣减和手续费口径需按交易所、品种、柜台证据验证，不可用一套 FIFO 或费率规则推断所有市场。当前代码验收主要限 SHFE，不等于其他市场已经支持。

### 6.3 最小数量模型

候选按 (InstrumentId, PositionSide) 记录 today/yesterday（单账户、普通投机单腿期货范围）；暂不决定是否必须长期维护独立对象。优先利用原生查询、真实成交、Core 已有订单与成交事实。真实多仓 = 今多 + 昨多，真实空仓 = 今空 + 昨空。套保、投资单元等额外维度不得误并入普通范围。

原生开仓增加当前交易日桶；显式平今/平昨扣减相应桶；普通 Close 按已验证市场规则处理。交易日转换以 Trader 交易日与真实持仓事实确认，不按自然日零点假定结算；Calendar 是计划规则，不是结算完成证明。

可用量 = 对应桶实际持仓 - 有效平仓保留量。保留量包括活动平仓单及尚未被柜台反映的未决请求，避免重复扣减；不得直接将 LongFrozen/ShortFrozen 当成平仓冻结。原生样本表明开仓单也可贡献该字段。外部单亦须纳入实际库存判断。

同时满足逻辑 Position 可平数量与原生对应桶可平数量。逻辑 Position 默认由 Core 维护，不预设策略独占原生开仓批次；若批次归属影响费用、结算或业务核算，需独立验证。避免复制 Position、PnL、均价及历史。既有研究 [simnow-multi-reserve](validation/results/simnow-multi-reserve.md) 可作为反例来源。

### 6.4 普通平仓和自动分配候选

对于 SHFE/INE，假定对应桶可用量已经正确确定：
- 平今优先：today_qty = min(request_qty, available_today)，yesterday_qty = request_qty - today_qty。
- 平昨优先：反向分配。
- 显式平今/平昨仅允许对应桶；数量不足拒绝计划，不自动转换。
- 总量不足不偷偷部分提交；费用优先、自动反手、自动锁仓暂不纳入基础设计。

例如今仓 5 手、有效冻结 2 手；昨仓 3 手、有效冻结 1 手。请求平 4 手，平今优先得到平今 3 + 平昨 1，平昨优先得到平昨 2 + 平今 2。

**重要：分配计划不是发送授权。** 若需要两笔原生订单，不允许 Adapter 将普通 Nautilus Order 隐蔽拆成两笔 CTP Order 后自行维护聚合生命周期。优先研究 Nautilus 原生 OrderList / ExecutionAlgorithm / spawn 子订单机制，或在提交前由策略/Capitus/交易 UI 构造独立标准订单。具体接口、分配状态、共享 PositionId、部分拒绝/成交、撤单、保留量竞争、重启恢复及配置归属尚待验证。未批准新的自动拆单生产政策；默认优先级亦尚未裁定。

Offset Resolution 可以是纯计算函数，不预设 Actor、服务或复杂状态机；层次上应在原生请求发送之前，不进入 TraderSession。

## 7. 标准 Execution 与 Reconciliation

正常报单：Strategy → RiskEngine → ExecutionEngine → CtpExecutionClient → 原生身份登记 → ReqOrderInsert。按真实事实发布 Submitted、Accepted、Rejected、Filled、Canceled、CancelRejected 等。SDK 调用成功不是交易所受理；撤单等待不应隐藏独立的真实成交。未知提交保留未决，不重发。使用 Core 标准事件队列，不绕过 Core 状态所有权。

标准报告映射：

| Nautilus | CTP |
| --- | --- |
| generate_order_status_report / reports | ReqQryOrder |
| generate_fill_reports | ReqQryTrade |
| generate_position_status_reports | ReqQryInvestorPosition；必要时 PositionDetail |
| query_account / AccountState | ReqQryTradingAccount |
| generate_mass_status | 上述标准报告组合及真实历史覆盖 |
| register_external_order | 关联 Core 已识别外部订单的原生身份 |

优先利用默认 mass status 组合；如查询流控、历史作用域需要覆盖，则只做组合和覆盖声明。参考 IB 对有限历史的 report_window 处理；报告覆盖标记不等于证明恢复成功。查询失败或缺失不得伪装为空结果。

使用 ExecutionReportTask<T> 等上游标准任务接口，将 worker-safe 查询与 Core-thread 必要关联分离。启动由 LiveNode 调用 generate_mass_status，再由 ExecutionManager 收敛状态；运行期利用 targeted order queries、fill queries、position checks、activity revision、coverage、retry、grace window 等标准机制。

保留 requires_authoritative_fills、retain_unresolved_submissions 等有明确适用性的上游 hooks；前者不能自动禁止所有 position-only synthetic corrections。对于无法从真实历史恢复的场景，禁止用虚构成交或策略归属掩盖缺失；具体配置及公开机制需验证。正常成交不得普遍依赖全账户 MassStatus、ObservationCut、Core application proof；协议查询必要完整性与原生未反映风险仍需正确处理。

## 8. 未解决的兼容性问题

1. 聚合持仓：CTP 账户多空方向数量没有 Core 策略 PositionId。锁定 Core 运行期支持部分聚合比较，启动 Hedging report 有不同分支。通过最小真实 LiveNode 实验验证单/多策略 Netting、Hedging、多空同时持有、已有 Cache 缺失少量成交、空 Cache 有限历史、外部单。不虚构 venue_position_id，不建设 VirtualRecovery 作为默认路径；若公开接口不能正确表达则明确限制。
2. 手续费：原生 Trade 无逐笔费用字段；费率、累计账户金额、结算明细的权威性及时间不同。已观察逐笔/累计取整差异，部分柜台结算可按成交号配对，实时权威费用仍未证明。OrderFilled commission 可选但重复相同 TradeId 不能补费；FillReport commission 必须 Money。保留既有严格门禁，不擅自选择估算、None 首发、填零或补偿。见 [fee-source](validation/results/ctp-fee-sources.md)、[fee-first-publication](validation/results/fee-first-publication.md)。
3. 持久身份：Cache 通用写入是否满足报单前崩溃恢复，需验证具体后端；不能只凭 add() 成功判断可靠落盘。
4. 原生交易日转换、私有流重传范围、活动单及冻结、账户余额/保证金语义需要真实样本与标准 Core 消费验证。
5. 多订单平仓的 Nautilus 标准机制是下一阶段重点（见第 11 节）。

## 9. 现有实现的处理方向

| 机制 | 目标裁定 |
| --- | --- |
| TraderSession / Callback / QueryGuard / QueryPacing | 保留正确原生协议功能，清除上层业务耦合 |
| IntentStore | 缩减到最小不可重建原生身份；优先 Core 持久化 |
| Inventory | 仅保留必要今昨数量及真实可平约束；不另建策略持仓账本 |
| VirtualPositions / VirtualRecovery | 不引入独立对象或恢复引擎；必要兼容核对局部解决 |
| RecoveryBaseline / ObservationCut / AdmissionCut | 不保留为普遍执行架构；保留必要原生查询一致性与命令安全约束 |
| PrivateBatch / ACK / OrderApplication | 不作为通用成交处理契约；保留可靠回报交付及必要故障恢复 |
| SettledHistory / FeeRecords | 不继续扩展；先研究 Core 持久化和真实手续费能力 |
| AccountProjection / RateFacts | 保留正确事实转换，验证标准模型经济语义 |
| Reconciliation | 改为 Nautilus 标准接口及报告生成 |
| Fixture / 实验 | 保留证据和有价值的测试；新增实际生产调用链接入测试 |

以上是架构重构裁定，不是立即删除代码的指令。先验证替代路径，避免丢失已证实的领域不变量。

## 10. 实施与验收路线

暂停旧 E1–E5 / Batch 3 的增量扩展，保留历史验收记录。
- R0：完成从零设计与上游接口验证，明确生产路径和最小职责。
- R1：通过标准 ExecutionClient 完成最小报单、成交、撤单闭环；候选先限定 SHFE 普通投机单腿期货限价 Day、明确开平。费用等未决问题使用受控已知事实测试，不开放真实生产命令。
- R2：今昨仓、实际可平数量、身份关联、账户及市场规则；根据证据拓展支持。
- R3：实现标准粒度报告与 MassStatus，使用真实 LiveNode/ExecutionManager 验证。
- R4：未知提交、断线期间新增成交、跨交易日、进程崩溃和标准恢复。
- R5：双 ABI、授权仿真柜台、完整调用链、故障注入、压力/长期运行、资源释放与独立验收。

各阶段以实际 Core 订单、持仓、账户、Portfolio 与真实柜台事实为判据，不能以 EXIT_0 代替能力验收；不得直接写 Core Cache 的业务模型或用 fixture 专用命令代替正式接口。未验证功能明确拒绝或声明能力限制。

## 11. 接续工作入口（换电脑后从这里开始）

**下一步不是编码，而是研究 Nautilus 的 ExecutionAlgorithm / OrderList / exec_spawn 子订单机制，决定如何实现类似 WH6 的普通平仓及今昨优先分配，同时不在 Adapter 内隐藏拆单。**

具体顺序：
1. 查阅锁定上游 ExecutionAlgorithm、OrderFactory、SubmitOrderList、exec_spawn_id、PositionId 关联、RiskEngine/ExecutionEngine 路由与撤单规则的真实源码。
2. 比较提交前独立订单、OrderList、ExecutionAlgorithm 三种方案；用同一 Position 平今 3 + 平昨 2 的实际路径验证每笔订单身份、两笔共享逻辑目标、部分成交/拒绝、并发库存占用、撤单、重启及标准 reconciliation。
3. 明确 Offset Resolution 应位于何处、上层调用形式、是否需要 Adapter 暴露最小可用库存视图、持仓桶竞争处理；不得提前增加模块或状态机。
4. 再继续原生 TraderSession 最小接口、标准命令事件映射、今昨仓增量维护、标准报告兼容性、身份持久化和账户映射研究，最后形成统一编码规范。
5. 自主推进能够从事实推导的内容；真正的业务取舍（特别是手续费政策、默认平仓优先级、是否允许自动拆单）有冲突时再请求用户裁定。未确认政策不得擅自用于生产。

换机后：
```bash
git pull --ff-only origin main
```
阅读本文件，按第 11 节继续。当前阶段无生产代码修改，不需要因本文单独重跑编译测试。

## 12. 主要源码依据与历史证据

上游全部以锁定 commit 为准：
- [ExecutionClient trait / ExecutionReportTask](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/clients/execution.rs)
- [ExecutionEngine / OMS resolution](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/engine/mod.rs#L3635-L4014)
- [ExecutionManager](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/manager.rs)
- [LiveNode startup reconciliation](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/node/mod.rs#L914-L1065)
- [CacheDatabaseAdapter](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/cache/database.rs)
- [Cache](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/cache/mod.rs)
- [MassStatus](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/reports/mass_status.rs) / [FillReport](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/reports/fill.rs)
- [IB Execution Core](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/interactive_brokers/src/execution/core.rs) / [Commands](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/interactive_brokers/src/execution/commands.rs) / [Reports](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/interactive_brokers/src/execution/reports.rs)
- [OKX](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/okx/src/execution.rs)、[Binance Futures](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/binance/src/futures/execution.rs)、[Bybit](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/bybit/src/execution.rs)、[Betfair](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/betfair/src/execution.rs)。

历史资料：[领域重构原则](ctp-domain-refactoring.md)、[旧编码设计](ctp-refactoring-implementation.md)、[双向持仓恢复](validation/results/position-recovery.md)、[未知提交](validation/results/tts-native-unknown-submit.md)、[活动平今恢复](validation/results/tts-working-close-recovery.md)、[执行验收](validation/design/ctp-execution-acceptance.md)。

证据边界：本轮是已讨论方案的文档化，不是新运行实验；未重新编译、连接柜台、核验所有本地原始日志，未对所有上游 Adapter 逐行审计。已确认架构原则与待验证候选须分开。文档不意味着新生产能力已经开放。


## 13. R0 研究续记：平仓分配与标准 OrderList（2026-12-10）

源码审查结论（锁定 Nautilus commit）：

- Strategy::close_position 构造一个 Market Order，并以 Some(position.id) 提交；不会自动生成今昨仓拆分。不能直接宣称该方法支持 CTP 任意平仓；尤其当前首期只研究限价 Day。
- Strategy::submit_order_list 接收 Vec<OrderAny>、共同 PositionId、ClientId、Params，校验 INITIALIZED、同 venue、重复 ID，并将每笔标准 Order 以同一 position_id 加入 Cache；非 emulated、非 algorithm 列表走 RiskEngine。OrderList 是订单 ID 集合，不是一个汇总 Order，也不保证交易所原子执行。
- RiskEngine::handle_submit_order_list 逐笔检查并执行累计风险检查；ExecutionEngine::handle_submit_order_list 验证 route、统一 instrument（有共同 PositionId 时）、OMS、client claim，再调用 client.submit_order_list。Core 对 client.submit_order_list 的 Err 会否决整个列表，因此部分 dispatch/未知结果不能作为全列表 Err 返回。必须先完成可行的本地预检、明确接管列表，再逐笔通过标准事件表达失败/未发/成功/未知。ExecutionClient trait 默认 submit_order_list 仅记录未实现并返回 Ok，不会自动拆成逐笔调用；CTP 必须显式支持或明确拒绝。IB 已实现标准列表入口，参考其逐笔身份及 task admission，而非复制其所有 contingency 特性。
- ExecutionAlgorithm::spawn_limit 支持独立 ClientOrderId、exec_spawn_id、独立 tags、reduce_primary；还涉及 primary 数量扣减/恢复、子单取消拒绝及 late fill 等预算行为。适合确实需要母单执行语义时使用；对于一次静态今昨分配，不作为默认必需机制。
- Strategy::cancel_orders 是同合约标准 BatchCancelOrders 路径，对 active-local/emulated 等有限制；Adapter 必须实现其支持的逐笔撤单或明确不支持。列表不是 OCO/OCA，不因其中一笔完成而撤掉另一笔。
- RiskEngine 有风险保留和累计数量逻辑，但其 margin reduce-only 分支不能证明 CTP bucket 可用或具体逻辑 Position 剩余量已充分保留。不得假设 Core 风控覆盖 CTP 今昨库存竞争。

候选设计裁定：
1. 保持一个标准 Order ↔ 一个原生委托。单桶分配用一个 Order，跨桶静态分配优先在提交前构造两个独立标准 reduce-only Order，指向同一个逻辑 PositionId。需要组合提交时使用普通 OrderList；不设 contingency，不引入母单。两笔分别提交亦作为首期最小可行路径；OrderList 是候选便利接口而非 R1 必须实现的能力。
2. Close allocation 为纯函数，输入实际可用桶、目标逻辑可平量、明确数量与优先级；返回最多两个 (Offset, Quantity) 或明确失败。无自动开仓/反手、无费用策略、无隐形重试；不默认选 TodayFirst 或 YesterdayFirst。
3. 候选上层接口由 Strategy/Capitus/UI 使用 Adapter 提供的只读原生库存信息，生成标准 Order/OrderList。Adapter 仍在实际发送前按当前事实复核。显示或分配时的快照不等于保留或发送授权。具体暴露方式需研究，避免跨线程访问 Cache 或全局单例。
4. 同一逻辑 Position 的未完成平仓数量（含未决提交）与账户每桶未完成平仓数量须独立受限。优先利用 Core 活动订单、leaves_qty、PositionId 与原生身份事实；仅补充尚未反映的必要保留。外部委托计入原生约束；不能把同一冻结重复扣减，不能以撤单请求/超时提前释放。检查和登记保留需要在单一序列化准入路径完成；不能要求每次报单全账户查询。柜台拒绝仍是正常合法结果。
5. 无原生原子批量报单保证。第一笔受理、第二笔拒绝时第一笔保持真实状态，第二笔独立拒绝/未发，剩余 Position 由 Core 真实成交更新；不假装整体失败、自动撤回成交或自动补单。未知提交不得重发。标准 reports 仍按每笔订单和成交对账，不增加列表恢复引擎。

静态示例：P long 5，today available 3，yesterday available 2，计划 O1 sell close today 3 / O2 sell close yesterday 2。若 O1 成交 2、O2 成交 1，则 P long 2，两单各 leaves 1；O2 撤销确认后仅释放其 1 手剩余量，P 不因撤单变化。若其他策略占用 today，发送前必须按新事实拒绝超量部分或在尚未 dispatch 时拒绝整个计划；不改变已提交订单 Offset。

源码依据：
- [Strategy::submit_order_list](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/trading/src/strategy/mod.rs#L175-L337)
- [OrderList](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/orders/list.rs#L55-L165)
- [RiskEngine list](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/risk/src/engine/mod.rs#L774-L859) / [reserve_position](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/risk/src/engine/mod.rs#L2905-L2955)
- [ExecutionEngine list](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/engine/mod.rs#L2609-L2780)
- [ExecutionClient default](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/clients/execution.rs#L280-L285)
- [spawn_limit / reduce_primary](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/trading/src/algorithm/mod.rs#L535-L758)
- [IB list submission](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/interactive_brokers/src/execution/core.rs#L601-L660)
- [Strategy::close_position](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/trading/src/strategy/mod.rs#L1167-L1207)

验收待办：真实 LiveNode 测两单共享 PositionId、正常及逆序成交、部分拒绝/未发/未知、活动订单竞争、外部冻结、撤单与跨日、重启后标准 reports；验证 list error 不否决已发单。不得把静态源码推演当作实际通过。没有编译或柜台测试，无代码变更。下一步 R0 研究原生 TraderSession 的最小接口及回报契约；同时保留上述集成验证矩阵，待实现后执行。默认平仓优先级、自动拆单生产授权、手续费政策仍未裁定。


## 14. R0 研究续记：TraderSession 最小协议接口（2026-12-10）

### 14.1 现有代码事实与边界

当前 trader.rs::open 创建每代 NativeFront、临时 flow 路径及回调队列；execution 用途在 Init 前订阅 QUICK 私有/公共流，instrument query/discovery 不订阅执行流。两个 ABI 的 subscribe_private_topic 签名不同。login 通过 Connected、Authenticate（按配置）、Login 回调完成；bind_account 使用真实账户查询校验作用域。登录不等于交易就绪；当前代码未展示完整结算确认流程。真实生产柜台是否要求及如何确认结算、QUICK/RESTART/RESUME 的范围与 flow 文件策略、跨日会话行为仍需证据验证，不擅自改订阅模式。

NativeFront 保留 API/SPI/flow/library 生命周期、ABI 检查与 release lease，Release 在专门线程执行，只有确认结束才释放旧资源和允许新代；OpenCTP 存在 250ms quiet-period 的既有 SDK 安全规避，不是业务等待，需保留或经专项实验证明可以移除，不在 Trader 重构中顺带改共享 Data 底层。其有效性仍不等于全部 FFI 安全已证明。

现有 TraderEvents::next 将 PrivateOrder/PrivateTrade/PrivateCommand 留存在 private Vec，再返回 PrivateActivity；WorkerRequest 主要提供四查询 ExecutionCoverage、private snapshot/retire、fixture prepare/send 等；运行期标准粒度查询及正常命令缺少直达接口。旧 reopen 会核对 RecoveryBaseline，或进入 identity-recovery queryable；与目标的标准 Execution/Reconciliation 不一致。正常交易活动也会使 account 标记不 current；不应把正常成交等同连接失效。

### 14.2 目标接口（候选职责，不冻结 Rust 类型）

单个 native session owner 序列化 SDK 调用、请求号分配、OrderRef 分配、查询进度及回调路由；Core 客户端仍在其所属线程。若现有 worker 边界适用则复用，无需为各交易所分别创建 worker；不因 ctp2rs 的 Send/Sync 声明推导 SDK 任意并发调用安全。NativeFront 与 CallbackSink/Stream 保留共有安全机制。

- connect(config) -> LoginFacts（Broker/User/TradingDay/Front/Session/MaxOrderRef），按需要确认账户及结算；disconnect/close。
- allocate_order_ref() -> 带交易日/会话作用域的原生本地订单标识。原生层只负责分配不重复编号，不负责 ClientOrderId、策略或经济状态。执行层在 SDK 发送前完成必要身份持久化；分配不是发送授权。保留现有 order_ref.rs 的高水位、范围、不复用、不跨代；登录 MaxOrderRef 只是初值证据，额外观察范围和多会话行为需验证。
- insert_order(native request) / cancel_order(native target) -> 原生 dispatch fact（request_id、原生返回码、关联目标、代次）；不等待 Accepted/Filled/Canceled。原始 OrderSysID 拼写、FrontID/SessionID/OrderRef、ExchangeID 必要时完整保留。身份登记在 SDK 调用前，兼容 reentrant callback；本地未发送、SDK 返回码、异步错误及未知结果分开，不自动重发交易命令。
- query_account / query_orders / query_trades / query_positions / query_position_details / query_rates 等粒度方法。typed Result 返回原生 rows 与必要作用域/采集信息，不把四类查询固定绑定到每笔报单。支持必要过滤，不能声称超出柜台覆盖的历史；明细/费率按需查询。
- push NativeEvent（Order / Trade / InsertResponse / InsertError / ActionResponse / ActionError / GeneralError / Connection 状态等）。保留原生错误信息、RequestID、payload、时间及代次；空响应与空数据不同，异常缺失的私有回报须明确故障，不静默丢弃。

查询可异步等待 typed oneshot；原生事件持续向 execution 消费方送达。一个会话内可有一个 active query，查询流控与其排队独立于交易回报；采用 event-driven pump / select，处理回调、查询响应、原生命令、pacing deadline、shutdown。是否允许查询在途时发送交易请求，按两 ABI 协议/柜台实验确定；至少查询过程中不能等待整批查询完毕才交付私有成交。无必要不引入多线程、多 Actor 或通用请求框架。

### 14.3 请求、回报、查询失败

RequestID 是单代请求关联，不是 ClientOrderId 或 OrderRef；使用唯一不回绕命名空间，匹配回报种类和 request id；OnErrRtn 可能无 API RequestID，需要完整原生目标关联。请求返回 0 仅说明 SDK 接受调用（非交易所受理），OnRsp/OnErrRtn/OnRtn 不能相互替代。具体命令状态映射留下一阶段研究。先登记 pending context，再发 SDK；查询/命令返回码保持原始事实，不由原生层猜测 Core 终态。

现有 QueryPacing 串行、1100ms 间隔、-2/-3 即时流控返回时最多重试一次；这是现有保守参数，不宣称通用于所有生产柜台，也不自动用于报撤单。保留 monotonic clock deadline、实际流控和查询超时；不添加业务 sleep。bIsLast + 对应请求且无错误才表示单次查询完成；空结果允许但缺失/失败不能转换为零。查询之间不是原子远端快照；现有 TTS query-race/retry 实验已证明混合时点的危险。必要查询时序和 scope 事实交给标准 Reconciliation；对今昨可用量的局部一致性另验证，不恢复全局 admission cut。

QueryGuard 当前未成功完成即 invalidate 整个代次。新方案分开：明确未发送或完整终止的业务错误可只失败该请求（验证 SDK 语义后）；超时/取消时 SDK 已接受请求，不能假设取消已生效，必须继续消费并隔离直到匹配终态，或退役代次。回调断线、缺失/overflow、协议失去关联等导致不可信传输必须显式失败。先采用保守 fail-closed，只有证据支持才缩小故障范围。

### 14.4 连续事件与连接恢复

回调只复制拥有所有权的事实到有界队列，不调用 Core，不持有 SDK 借用跨线程，不在 FFI 内等待业务处理或 panic 展开。保留 overflow 立即标记失效与唤醒机制；下游队列同样不能静默丢弃执行回报。区分排队成功、消费成功、Core 应用及持久化；不重新引入通用 PrivateBatch/retire/application-proof。真实异常未交付通过标准报告收敛。交易回报与查询响应通过统一 ingress 分类路由，不能被 query consumer 吞掉。代次内有序消费；跨代迟到事实不直接当作新代响应，但不能忽略可能实际发生的成交，交由标准 reconciliation。

连接层只有 native lifecycle（等待前置/认证登录/有效/失效释放），执行层另有命令可用性判断；正常私有回报不是断线。失效后停止新发送，保留未知命令身份，退役旧代、确认释放、按实际 retry/backoff 重连，重新核对登录交易日及账户。避免旧请求跨代发送或盲目重发。启动由 LiveNode 原生 mass status；运行期恢复优先标准 order/fill/position query 和 report 路径。Betfair 已有 post-reconnect MassStatus 标准 emitter 提交示例；提交 report 不证明 Core 已完成恢复，需研究公开就绪/收敛边界及必要 CTP 可平桶事实，不能复制 RecoveryBaseline 或 Core 应用证明框架。原生层不判定 Nautilus 是否恢复成功。外部未决/无法确认的库存按实际受影响范围限制命令，现有生产 gate 不开放。

### 14.5 保留、移除与验证

保留：原生 SDK/ABI、两 feature 差异、NativeFront/lease/validity、有界 SPI queue、字段编码、scope、request correlation、query pacing、native order ref 和真实错误。简化：QueryGuard、原生 command reply context、worker request 类型。移除通用职责：ExecutionCoverage 作为必经接口、ObservationCut/AdmissionCut、PrivateBatch/retire/逐组应用证明、reopen baseline 验证。先建立替代路径再删除；现有 fixtures/证据不删除；不影响 Data/Calendar/Provider。

验收矩阵：两 ABI 的登录/结算行为、回调重入、正常报撤单返回与多路异步回复、空查询终态/非终态/错误/错号/迟到、查询期间成交及时交付、流控时保持回报通道、取消/超时后的关联隔离、overflow 唤醒、断线中未知提交与迟到回报、重连旧代释放/队列失效、跨交易日、真实 broker 私有流覆盖、标准 LiveNode reports。先使用 native fixture 与真实 Core 受控已知经济事实，再经授权柜台；不以静态源码或 EXIT_0 宣称生产可用。

源码依据（本轮代码仍与旧基线一致）：[TraderSession](../src/ctp_api/trader.rs#L717-L930)、[queries](../src/ctp_api/trader.rs#L951-L1180)、[TraderEvents / QueryPacing](../src/ctp_api/trader/query.rs#L231-L388)、[SPI callbacks](../src/ctp_api/trader/callback.rs)、[native commands](../src/ctp_api/trader/commands.rs#L721-L807)、[OrderRefAllocator](../src/ctp_api/trader/order_ref.rs)、[protocol](../src/ctp_api/protocol.rs)、[callback queue](../src/ctp_api/callback.rs)、[native resource lifetime](../src/ctp_api/native.rs)、[TraderWorker](../src/execution/session.rs)。证据：[TTS query retry](validation/results/tts-native-query-retry.md)、[query race](validation/results/tts-query-race.md)、[binding](ctp-binding-selection.md)。上游：[ExecutionReport emitter](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/emitter.rs#L623-L644)、[Betfair reconnect recovery](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/betfair/src/execution.rs#L3919-L3955)。

下一步：R0 标准命令与事件映射，逐项审核 CTP OrderStatus / OrderSubmitStatus、OnRsp/OnErrRtn、OnRtnTrade 与 Core Submitted/Accepted/Rejected/Filled/Canceled/CancelRejected 的映射，特别是先成交后委托、部分成交后撤单、非终态回报、重复回报和未知发送。继续保留手续费未裁定门禁。本轮仅文档与静态研究，无编译、无新柜台测试、无生产代码修改。


## 15. R0 研究续记：标准命令与事件映射（2026-12-10）

### 15.1 标准命令与原生发送

首期仍限 SHFE 普通投机单腿期货 limit Day + explicit Open/CloseToday/CloseYesterday、cancel、标准粒度查询；不开放生产命令。SubmitOrderList、batch cancel、cancel all 后续复用标准逐笔命令，ModifyOrder 未验证不支持，不将撤单重报冒充修改。保留 commands.rs::insert_request/cancel_request 的字段长度、Decimal/double 保真、身份/作用域、Direction/Offset/Hedge/Limit/GFD 等原生校验；上层读取 Core Order，使用已确认的 PositionId 及持久化 ctp.offset tag 候选。现有 intent.rs 禁止 list/algo/普通 Close 等是旧受限 profile；按阶段拓展，不误认为目前已有支持。

ExecutionEngine::handle_submit_order 在调用 client.submit_order 后，Err 会 Denied，Ok 才 mark_orders_dispatched。故只有确认尚未接管且未发送、无不确定副作用的失败才可用同步 Err；接管成功后由标准事件表达逐笔明确失败或未决，不能因 SDK/队列后续错误返回 Err 否决可能真实存在的订单。Submitted 是已开始对外提交的本地事件，不是受理；在身份登记与发送边界定义事件顺序，确保 reentrant callback 不早于本地提交事件被消费。异步接管但确定未发且尚未 Submitted 用 Denied；已 Submitted 后确认报单失败用 Rejected，具体边界经 fixture 验证。保持原生返回码，不将负值一概认定安全重发；查询流控 retry 不用于交易命令。

CancelOrder：使用原始本地身份或交易所系统号（原始 padding 保留），关联 Core command_id/causation_id 与原生 request_id/action_ref。当前 cancel_request 仅支持当前交易日，允许原会话 ID，不代表所有跨日撤单已支持。Core/Strategy 管理 PendingCancel，Adapter 不重复构造；本地拒绝发送用 CancelDenied，已送柜台的明确拒绝用 CancelRejected，成功的 action 响应不是 Canceled。撤单超时保持未知，由标准 query；只在已确认失效或终态时解除相关未完成保留，且考虑未交付成交。终态已确认后的迟到 action error 不应把订单重新打开或制造虚假拒绝事件。

### 15.2 原生状态投影

OrderStatus 描述委托状态；OrderSubmitStatus 描述报/撤/改请求提交状态；二者不是一一对应。当前 snapshot.rs::order_state 仅识别 NoTradeQueueing/Accepted、PartTradedQueueing/Accepted、AllTraded/Accepted、Canceled/Accepted，以及实测 SHFE SimNow AllTraded/InsertSubmitted 的例外。旧 CommandOutcome 还识别 Canceled + InsertRejected + 无 system_id + traded=0。现有状态分类不是完整 CTP 状态机。

候选事件契约：
- Unknown、InsertSubmitted、CancelSubmitted 等仅表示相应原生事实；不凭单一状态码推断受理、拒绝或撤销。
- NoTradeQueueing / PartTradedQueueing 且确切关联、有效 VenueOrderId、已受理证据：尚未发布 Accepted 时发布一次；成交只由真实 trade 生成。
- AllTraded：累计成交量用于发现缺失 trade，不以差量合成 Filled；实际成交齐全后由 Core 达到 Filled。SimNow 例外保留证据，不扩展为所有 InsertSubmitted 即受理。
- Canceled + InsertRejected（明确初始报单拒绝、无成交冲突）：Rejected，不是 Canceled。已受理订单的 Canceled 则表达真实剩余撤销；累计 traded 大于已知成交时，记录缺口，通过标准 FillReport/QueryOrder 收敛；不可释放仍不明的实际库存或虚构成交。
- PartTradedNotQueueing / NoTradeNotQueueing / NotTouched / Touched 及其他组合：初期不贸然映射；按订单类型、TIF、真实样本确定终态/触发语义，未支持明确报告。原生非排队不等于明确拒绝或撤销。
- InsertRejected、CancelRejected、ModifyRejected 分属不同请求；通过已关联的 OnRsp/OnErrRtn 错误或明确状态证据处理，不能将撤单拒绝转换成 OrderRejected。成功 OnRsp 不等于交易所受理或撤销。匹配 request_id/原生目标、回调 source、错误及终止属性；缺字段/冲突为未决或协议异常，而非终态。现有 snapshot 未保存完整 StatusMsg 等诊断字段，需补充必要原始事实，不依赖文本判定状态。

### 15.3 Core 已支持的真实竞态

锁定 Core OrderStatus::transition 与 OrderCore::filled 已允许 Submitted→Filled、PendingCancel→Filled、Canceled→Filled；partial fill 在 PendingCancel 时保持 PendingCancel 并更新 previous_status，在 Canceled 时保留 Canceled（若全部成交则 Filled）。CancelRejected 使用 causation_id 恢复正确先前状态。OrderAccepted 设置 venue/account/time；重复 Accepted 不应重复发送，尤其 PendingCancel + Accepted 可能改变状态。不能自行复制 Core 生命周期。

正常 fill 路径：验证 account/instrument/side/quantity/price/offset、原生订单/成交身份及费用证据，使用标准 OrderFilled（开仓 PositionId 由 Core 关联或生成，平仓关联指定目标）；TradeId 需按原生有效作用域稳定映射，重复同一成交不重复经济影响，冲突记录异常。Native order cumulative VolumeTraded 不是逐笔 trade、不可凭累计量生成 fill。时间使用真实 TradeDate/TradeTime 与日历语义（夜盘自然日与交易日不同），接收时间与 ts_init 不混同；精度不足保留实际分辨率。

Trade-first：若真实成交已经足以唯一确认本地订单/原生 venue identity，允许基于其受理事实补发尚缺 Accepted（或验证 Core Submitted→Filled 的标准直接路径）；不要求等待全账户查询或 OnRtnOrder。必须验证标准事件顺序、Cache 路由、费用与持仓归属。若 Trade 的 OrderRef 无 FrontID/SessionID 且无法唯一归属，不按 OrderRef 猜策略；以短期未关联事实等待身份回报或标准 targeted queries，不能直接发送成外部订单而错误夺走原归属。原生层不构造策略 PositionId。FillReport 也是标准路径，但其未知订单可能被 Core materialize external order，故已知本地未决身份不可误报为无主外部成交。

部分成交后撤销：真实 Trade 2 of 5 + Canceled 剩余3，Core Position 仅变化2；若先收到 Canceled 再收到真实 Trade 2，Core 仍保持 Canceled 并更新真实成交。此能力不意味着所有晚到场景均可不加区分，特别是 native inventory 不能按未核对的累计量解除保留。重复/乱序非终态快照不得覆盖终态。成交与撤单拒绝独立；取消错误不否定先前实际成交。采用按订单必要的事件投影、稳定身份及短期关联事实，不建设第二套 order state machine/PrivateBatch/Core ACK。

费用维持未裁定：OrderFilled commission Optional，FillReport commission required Money；本轮不决定 None 首发、零、估算或补偿。正常事件路径使用已知费用 fixture 验证，实际生产门禁仍关闭。

### 15.4 验收与下一步

验收：普通开仓/显式两种平仓、预检未发、SDK 立即拒绝/未知、callback 重入、真实受理、首个 trade 先到、重复 accepted/trade、状态累计超前、部分成交→撤单及相反到达顺序、撤单拒绝并发成交、已 Filled 后迟到 action error、断线未知提交、外部订单与未关联 trade；每项通过真正标准 ExecutionClient + LiveNode 入口，验证 Core Order/Position/TradeId 与原生事实，不能凭静态状态表宣布成功。暂不扩大费用/市场/订单类型政策。

源码：[native snapshot](../src/ctp_api/trader/snapshot.rs#L285-L520)、[native command wire/echo](../src/ctp_api/trader/commands.rs)、[old submit intent](../src/execution/intent.rs)。上游锁定版 [OrderStatus transition](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/orders/mod.rs#L207-L289)、[OrderCore::filled](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/orders/mod.rs#L1519-L1569)、[ExecutionEngine submit](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/engine/mod.rs#L2507-L2608)、[reconcile_fill_report](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/engine/mod.rs#L1558-L1638)、[emitter](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/emitter.rs)。

下一步：R0 今昨仓的最小增量维护，研究以 native Position snapshot + OnRtnTrade + 活动订单/未反映请求推导实际可平量，区分真实持仓与保留、查询与回报重叠、部分成交、外部委托、跨日；优先复用已有证据，不重建 VirtualPositions/InventoryJournal 全历史。之后研究标准报告、持久化、账户映射及最终统一编码规范。本轮仅静态源码审查与文档更新，无编译、无新柜台实验、无生产代码变更。


## 16. R0 研究续记：先证明今昨仓增量维护的必要性（2026-12-10）

本节修正第 6、13、15 节中预设的“Adapter 需要维护今昨仓、冻结与可平数量”方向。必须区分 CTP 专属信息不可丢失、功能需要查询该信息、是否需要本地长期增量维护三个命题。前两个不推出第三个。

### 16.1 基础执行不以本地今昨仓账本为必要条件

明确 Offset 的 Open / CloseToday / CloseYesterday（及以后经过验证的市场 Close）可直接转换原生请求。真正的账户物理库存、冻结、市场限制由柜台/交易所最终校验。可将明确的柜台拒绝映射为标准 OrderRejected，不需要为避免所有正常拒绝而在本地复制柜台的库存判定。查询、撤单、真实成交事件和标准持仓报告也不要求常驻 PositionBuckets。首期 R1 取消预设的本地 bucket capacity 准入前置条件，改为验证标准命令、真实柜台拒绝及 Core 状态正确性；仍不开放生产 gate。已知不合法的 offset、市场规则、账户/策略归属及逻辑平仓约束必须检查，不能因柜台存在而放弃。

须区分实际账户可平数量与策略逻辑 Position 可平数量。柜台只知道真实账户，不知道策略 PositionId。例如 P1 long2、P2 long3，P1 同时发两个各2手平仓，真实账户可能接受，但会越过 P1 的逻辑目标。上游 RiskEngine 单笔 reduce-only + PositionId 检查当前 side/quantity；不能据此证明并发订单的具体 PositionId 累计保护。优先验证 Core 已有活动/在途订单与保留机制、Cache::orders_for_position 等能否保证逻辑目标；若存在缺口，仅补充最小逻辑数量检查和必要的尚未反映请求关联，不把它误当作今昨仓账本必要性。不得屏蔽真实成交或伪造经济状态。

### 16.2 何时需要今昨仓信息

WH6 类自动平仓分配、展示可用今昨仓、发送前主动减少因库存不足导致的拒绝，确实需要取得原生持仓属性及相应可用量。仅要求传递显式 Offset、正常执行和标准 reconciliation 不需要常驻状态。是否要提供自动分配/实时展示、要求何种时效，是额外功能要求；不得未经用户确认变成所有基础执行命令的强制依赖。

比较顺序：
A. 不维护：明确 Offset，柜台最终验证；查询报告直接从原生获取。R1 首选。
B. 按需查询：原生持仓、必要活动订单，生成带交易日/采集时间/覆盖的可平量候选；保留查询间竞态和请求流控限制。允许结果过时或未知，不声称原子/保证受理。无需全账户历史重建。
C. 按需从 Core 推导：Core Position.events / Order.events、订单 tags、Cache::orders_for_position 已存在。仅在完整成交与显式 offset、初始真实持仓/日界、账户范围、外部活动、活动/未决订单等事实可证时可推导；Position.ts_opened 或总量不能直接区分今昨；Core events 不包含原生 Offset，闭仓历史/清理/外部订单/无费成交缺失均可能破坏推导。优先复用事实但不虚构完整性。
D. 最小增量投影：只有 B/C 无法满足已明确的查询时延/频率、策略实时可用量需求，或本地安全规则确实无法用现有事实实现，才考虑 native snapshot + authoritative trade deltas + necessary reservations。不是独立策略账本，不是通用恢复系统。即使本地实时投影也不能保证远端未发生尚未送达的活动，柜台仍为最终权威。

旧 [字段差异实验](ctp-position-offset-differences.md) 证明通用报告丢失今昨与冻结属性，并不证明必须维护账本。[close-availability](validation/results/close-availability.md) 五个 LiveNode 人工场景证明 CustomData 能表达、策略能使用可平量，并不证明常驻账本必要。[SimNow multi reserve](validation/results/simnow-multi-reserve.md) 证明 LongFrozen 同时可见于开仓/平仓，以及 TTS 零余量昨仓行 YdPosition=1；不能直接把原始冻结或 YdPosition 当可用昨仓。今昨正确取值仍需保留原生查询语义，不因取消增量机制而省略必要字段。

### 16.3 当前裁定与下一步

不预设 PositionBuckets、InventoryJournal、ReservationStore、VirtualPositions 或 CtpCloseAvailability 常驻发布。第 6/13/15 节涉及增量维护/发送前 bucket 准入的表述均改为条件性候选，而非必需实现。保留明确 Offset 以及原生事实的正确查询、原生身份、真实回报、逻辑 Position 防超平和标准 Reconciliation；费用政策不变。既有库存相关测试/证据保留，不为设计裁定立即删代码。

优先下一阶段研究标准 Reconciliation 报告的实际兼容性与启动/运行期收敛，验证显式 Offset 基础路径不依赖库存账本；另外在 R1 测试中纳入两个逻辑 Position 共享实际库存、同一 Position 并发 reduce-only、明确桶不足由柜台拒绝、部分成交和撤单、未知提交、跨日显式平仓，以及柜台/SDK 真实拒绝语义。若未来自动分配明确要求低延迟实时信息，再用实际查询成本/策略需求决定是否采用 B/C/D。此处未批准默认平仓优先级或自动拆单。

上游源码：[Position](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/position.rs#L105-L142)、[Cache](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/cache/mod.rs#L5825-L5859)、[RiskEngine 单笔 reduce-only](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/risk/src/engine/mod.rs#L584-L631)。本轮为需求反推、静态源码及历史证据审查；未执行新柜台/编译测试。显式桶不足的实际柜台拒绝、Core 并发逻辑平仓边界需验证，不宣称生产已经满足。


## 17. R0 研究续记：实时可平量与自动平仓（2026-12-10）

用户明确确认：**自动平仓与实时可用量是需要的功能。** 本节修正第16节中将两项视为可选需求的表述；仍保留第16节“先证明必要性、不得预设完整账本”的原则。基础显式 Offset 可由柜台最终校验，但完整目标还需要低延迟、可消费的原生可平量。自动平仓仅指关闭指定逻辑 Position/数量时选择合法 offset，不等于自动开仓、反手、锁仓或费用优化。

### 17.1 商业软件操作证据

WH6 按品种配置平今/平昨优先，普通平仓可跨桶分配；博易大师区分持仓数量、冻结、可用数量，三键下单显示可平今昨总量，指定持仓行带入对应可用量；快期专业版支持平今平昨、自动开平、条件触发时实时刷新数量。公开手册证明功能语义，不证明商业软件内部算法、查询频率或状态结构。参考：[WH6](https://www.wenhua.com.cn/new_guide/Wh6/sanjianxiadan.html)、[博易持仓栏](https://www.pobo.net.cn/helponline7/byds/help_14-1.html)、[博易三键](https://www.pobo.net.cn/helponline7/byds/help_10-2.html)、[快期自动开平](https://publish2.shinnytech.com/doc/qpro/latest/autotrade/auto_open.html)、[快期条件单](https://publish2.shinnytech.com/doc/qpro/latest/autotrade/how-conditional-insert-order.html)。不照搬商业软件自动撤原单、反手、锁仓和费率优先等额外政策。

### 17.2 开源实际实现（固定源码）

- vn.py commit c6e231caf32b7fc97e6459817fff66458cf7e7c4：[PositionHolding / OffsetConverter](https://github.com/vnpy/vnpy/blob/c6e231caf32b7fc97e6459817fff66458cf7e7c4/vnpy/trader/converter.py#L27-L225)。持仓快照覆盖 long/short today/yesterday；真实 trade 增量改变数量；active_orders 按 offset、direction、volume-traded 重算冻结；update_order_request 在原生回报前登记请求；SHFE/INE 普通平仓按今优先拆分。冻结截断与其他市场普通 Close 扣减算法是该实现选择，不能视作全部市场规则。vnpy_ctp commit 1be9bfb5292208e5c258cc769c90be4abe83f9a9：[定时轮询](https://github.com/vnpy/vnpy_ctp/blob/1be9bfb5292208e5c258cc769c90be4abe83f9a9/vnpy_ctp/gateway/ctp_gateway.py#L235-L253)、[持仓解析](https://github.com/vnpy/vnpy_ctp/blob/1be9bfb5292208e5c258cc769c90be4abe83f9a9/vnpy_ctp/gateway/ctp_gateway.py#L552-L610)。轮流查询账户、持仓，配合实时事件；SHFE/INE 昨仓使用对应 Position，不直接用 YdPosition 数值。不能照搬其快照覆盖/空回报处理，必须验证与交易增量重叠。
- WonderTrader commit 08b230dd05facf6d650d949bfe51054115a2ecb1：[onRspPosition](https://github.com/wondertrader/wondertrader/blob/08b230dd05facf6d650d949bfe51054115a2ecb1/src/WtCore/TraderAdapter.cpp#L1537-L1581)、[onPushOrder](https://github.com/wondertrader/wondertrader/blob/08b230dd05facf6d650d949bfe51054115a2ecb1/src/WtCore/TraderAdapter.cpp#L1950-L2068)、[onPushTrade](https://github.com/wondertrader/wondertrader/blob/08b230dd05facf6d650d949bfe51054115a2ecb1/src/WtCore/TraderAdapter.cpp#L2134-L2230)。四个持仓量和四个 available 量；快照初始化，首次委托回报占用，撤单返还未成交余量，真实成交更新持仓；开仓增加可用量，已有平仓冻结的成交不重复扣可用量。普通 Close 实现中先昨后今，与 vn.py 非 SHFE/INE 普通 Close 不同；必须以真实市场规则为准。不要照搬 available 与 frozen 的双重可变计数或截断掩盖差异。
- TqSdk commit 4ca1760a9d5908d4ff4e55606ed98ad27be829a1：[TargetPosTask::_get_order](https://github.com/shinnytech/tqsdk-python/blob/4ca1760a9d5908d4ff4e55606ed98ad27be829a1/tqsdk/lib/target_pos_task.py#L349-L405)。消费持续更新的 pos_long/short_today/his，按未结束订单的 direction/offset/volume_left 计算可用量，非分桶市场计 pending_frozen，offset_priority 由上层定义。证明消费端可以按需计算冻结/分配，不需要再持有完整库存副本。未审到其交易中继/柜台源端内部状态维护，不能把 SDK 数据引用更新误当作柜台原生推送 position。
- 共性：需要持续更新的物理持仓事实 + 活动/未决平仓订单数量 + 分配规则。不是第二个策略 Position、PnL 或 Reconciliation。vn.py 和 WonderTrader 明确存在成交驱动数量投影；TqSdk 从已更新的持仓数据按需扣未成交委托。不同实现之间没有一致的普通 Close 扣桶规则。

### 17.3 对本项目的最小候选设计

实时量需求使“每次平仓前查询/仅依赖柜台拒绝”不适合作为完整功能的默认路径（首期显式报单实验仍可不依赖账本）。CTP OnRtnTrade 是真实成交增量而非更新后持仓快照，查询又有流控。优先候选为 account-scoped native position quantity projection：每个 instrument 的 long/short today/yesterday 四个非负整数数量，必要交易日和有效性元数据；初始化使用真实 position query，后续真实原生成交增减，按需要查询校准，交易日变化重新取得权威快照；无需持久化第二份策略仓位或历史流水。物理数量不依赖手续费是否可发布给 Core，不能因此改变手续费政策。初期聚焦 SHFE/INE 普通投机单腿；其他市场若不能显式选择今昨，只需按相应市场的真实规则支持普通 Close，可平总量与今昨展示分开验证。

优先从 Core Cache 已存在的活动/在途 Order、原生 Offset、PositionId、成交事实导出冻结，只补充尚未由 Core 反映、外部活动、原生已成交未发布等必要差异。不得同时把柜台冻结与同批活动单重复扣除。按需计算 available，而不是保存可平量、冻结量、总量三套独立可变状态。原生投影应有单一更新所有者；查询及下单规划读取同一执行事实，不能跨线程不安全访问 Cache。对外只读可用量视图/标准 CustomData 候选，历史 close-availability.md 已证明消费通道可行；具体 API 待定。

需要证明冻结与成交错序不会重复/遗漏扣量。对于显式桶的单笔订单，若基准库存已计入该单 F 手真实成交、请求数量 Q，且仍活动或结果未知，则其占用候选为 Q-F（包含尚未交付的真实成交）。若已确证终态撤销，累计实际成交 C 大于 F，则只保留 C-F 等待缺失成交，不能马上将全部未在本地处理的余量释放。上述仅为同一库存基准下的守恒推导，需验证基准覆盖、身份、终态累计数量、Core/原生错序，不能直接用作未经测试的生产算法。查询覆盖时间不明确时，不能盲目覆盖当前数量后再次累加同一成交；局部不可信则标记受影响桶 unknown 并用原生查询与标准 reconciliation 恢复；不要重新引入全账户 ObservationCut/AdmissionCut。柜台仍是最终权威。

自动分配沿用第13节：明确优先级，单桶单 Order，跨桶两笔标准 Order（同 PositionId，可用 OrderList），不隐藏拆单、不新增 OMS、不自动开仓、不自动撤销他单。尚未确认默认平仓优先级、自动拆单失败重试及配置范围；仅确定需求和候选实现。

下一步：从已有真实回报与 fixtures 提炼最小今昨仓数量投影/冻结推导验收矩阵，先验证 (1) 是否能仅靠 Core 活动/在途订单计算冻结，(2) 原生成交/查询覆盖重叠和缺失，(3) 外部委托与手续费延迟差异，(4) 同一逻辑 Position 并发平仓约束；再确定最小额外字段，避免独立通用 OMS。随后继续标准 reconciliation。没有新运行测试、未修改生产代码及手续费政策。商业软件内部实现与 TqSdk 中继未核实，不将其作为源码证据。


## 18. R0 研究续记：Cache 与最小冻结事实（2026-12-10）

### 18.1 已确认的上游能力与缺口

锁定 Nautilus 版本：
- Order::is_open 为 Accepted/Triggered/PendingCancel/PendingUpdate/PartiallyFilled（非 emulated），is_inflight 为 Submitted/PendingCancel/PendingUpdate；二者相交，不能直接相加。Initialized/Emulated/Released 为 active-local，不一定已发送。
- Cache::orders_open_refs、orders_inflight_refs、orders_for_position、orders_refs 与 client_id 索引可提供普通订单事实。is_order_dispatched 记录客户端交付至首次状态转换的本地窗口，非柜台已受理证据，且 process-local。ExecutionEngine 在 client.submit_order 成功返回后才标记 dispatch；本次当前命令和同批列表内部仍须正确处理，不可将该标记当成发送前原子预留。
- Cache account_orders 索引在 account_id 已知才加入（add_order/refresh_order）；仅按 AccountId 过滤会有遗漏尚未获得账户 ID 的订单的风险。初期候选按 instrument 索引读取，结合明确 client 路由/当前账户及 native identity；不得将别的账户或本地 emulated/未发送订单误计为柜台冻结。当前准备发送的 order 不重复计算。
- RiskEngine::available_position_quantity 汇总同账户同合约同侧 Core Position，并减同方向 open orders leaves 和内部 position reservation；该通用算法没有 Offset/bucket/具体 PositionId 维度，也未按开平区分同方向订单。Reservation 是 RiskEngine 内部风险机制，不作为 Adapter 原生冻结接口。不能复制它或把其结果直接视为今昨可平量。
- 外部订单标准 OrderStatusReport 只有 reduce_only，没有 Offset/tag；ExecutionManager 创建外部订单时按 VENUE/RECONCILIATION 或 claim 设置标签；filter_unclaimed_external 可使外部订单不进入 Cache。register_external_order 提供标准身份关联，但不自动恢复原生 offset。因此 Cache 并非账户物理活动订单全集。原生外部平仓委托即使未被 Core 接管也必须计入；保留必要的原生订单事实而不是伪造策略订单。未明确桶时标记该侧分配未知，不能默认为零。

### 18.2 最小投影的数学契约（SHFE/INE 明确 offset 候选）

P_b 是当前物理库存投影（已计入真实原生成交），不是 Core 逻辑 Position。对每个影响该桶的平仓订单，Q=请求数量（首期不修改），F=已经计入该物理库存基准的该订单累计成交量，C=已确认终态的原生累计成交量。计算本地占用 R：
- 已接管且可能发送/仍活动：Q-F。
- 已确认撤销或其他不再成交终态：C-F，待已经发生但尚未计入库存的成交补齐；确认未发/明确拒绝且无成交为0。
- 已完全成交：等价 C=Q；真实成交未全部计入前不可将占用直接置零。

A_b=P_b-sum(R)。Q/F/C 仅在已验证同一交易日、订单关联、初始基准覆盖及合法数量时成立；0<=F<=C<=Q 只对已确认终态成立（活动状态可能 trade-first，当前累计 order snapshot 落后于 F）。负值/冲突不是截断为零后继续声称准确，应标记受影响范围 unknown 并查询/对账。新本地请求的占用是保守 reservation，非柜台冻结；对外区分物理 position、有效占用、可用候选，不声称与远端瞬时完全相同。

示例：初始今5，平今Q=3；已见订单累计2、trade 尚未到，P=5,F=0,R=3,A=2；真实成交2计入后 P=3,F=2,R=1,A=2。若撤单终态先到且 C=2、F=0，P=5,R=2,A=3；随后成交2到 P=3,R=0,A=3。若此时 Core 仍未收到 fee-gated fill，则 Core leaves 不能直接代表 R。反向到达时也必须相同。完整交易流缺失、基准不明不能用 order cumulative 构造成交。

### 18.3 状态最小化裁定

正常同步时直接使用 Core Order + ctp.offset tag + 原生 identity，按需计算占用；当 Core leaves 与物理投影基准一致，R=leaves_qty，不需要重复维护活动订单对象。只有不一致的具体反例才需要额外原生事实：已接管尚未被 Core 反映的命令、外部订单的 offset/必要未完成数量、真实累计成交与物理已计入量差异、终态未交付成交缺口。可复用身份/回报上下文，优先仅维护未收敛部分或原生专属字段；不可预先断言只要四个桶就足够，也不预建独立完整 NativeOrderBook/ReservationStore。必要的 dedup/基准覆盖信息必须明确；不能在 Core 未同步时丢掉唯一事实。若最终测得按需 merge 比薄原生数量视图更复杂，再据证据选择，不以减少字段数量牺牲正确性。

单一序列化准入路径：验证具体 PositionId 的逻辑可平数量（同 Position 已接管未终结平仓），验证账户桶候选可用数量，登记本次占用再发送。逻辑与物理两约束独立。不能借用其他策略逻辑持仓；账户原生桶可以共享，但是否允许具体 lot 归属涉及业务另议。读取 Cache 必须留 Core 所属线程、释放 OrderRef 借用后再写或发事件；不将 Rc/RefCell 跨 worker。物理数量独立于手续费发布，逻辑状态若不可靠则限制相关新命令，不擅自补费。柜台仍最终校验。

### 18.4 后续验证

先用静态独立数量反例和真实回报 fixture 验证：本地未发/已接管、list 中两笔、Accepted/Submitted/PendingCancel 去重、account_id 尚未建立、trade-first/order-first、部分成交后撤销及反序、手续费未发布、外部 close 与 open、filter unclaimed external、未知提交、断线、跨日和查询覆盖重叠。要求物理数量及占用守恒，正常成交不改变原先已保留的可用量；撤单只释放确证未成交部分；真实成交不能重复扣；同 Position 并发平仓不得侵占其他逻辑仓位。不为每次交易重查全账户，不建立另一套 Reconciliation。

源码：[Order predicates](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/orders/mod.rs#L438-L522)、[Cache queries/dispatch](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/cache/mod.rs#L5625-L5883)、[Cache add](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/cache/mod.rs#L3253-L3350)、[RiskEngine available_position_quantity](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/risk/src/engine/mod.rs#L1477-L1538)、[OrderStatusReport](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/reports/order.rs#L40-L117)、[external order](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/manager.rs#L4759-L4871)。

本轮为静态源码和守恒推导，无新编译/柜台试验，非最终数据结构裁定。下一步集中解决初始持仓查询与原生成交覆盖边界：优先实证已有 position query 的覆盖与回报交错，确定何时可用、何时局部 unknown、如何标准对账；之后进入报告兼容性。费用政策、生产 gate 不变。


## 19. R0 研究续记：上游能力优先（2026-12-10）

用户进一步明确研究方法：提出任何问题，首先审查 Nautilus 是否已实现相应机制，再研究官方 Adapter 的接入方式，最后才证明 CTP 特有缺口。此为强制设计审查原则，适用于第14–18节的候选机制。不得从国内软件拥有某机制直接推导 Nautilus Adapter 也需要独立实现它。

### 19.1 锁定上游源码确认

- ExecutionManager::prepare_position_report_check 保存 instrument/account 的 activity_revisions 与 client_coverage；reconcile_position_reports 遇到查询期间新增本地持仓活动即 defer；空报告只有在责任 client 覆盖及查询成功等条件满足时才进入核对；查询开始后新开的 position 也有保护。test_position_report_check_defers_activity_recorded_during_delayed_request 已存在（本轮读取，未执行）。observe_order_event 在 Filled 时记录 position activity。
- ExecutionEngine::is_order_snapshot_stale 检查 order fill/void 的 ts_init 与快照时点；不可误认为覆盖所有原生回报排序。
- fill_precedes_snapshot_reconciled_position / fill_precedes_reconciled_position 对有 RECONCILIATION_ORDER_TAG 的后续修正及未持有的 TradeId 判定历史成交覆盖，避免重复作用于 Core Position。handle_event 对 reconciliation fill 按 OMS/position 关联判断，普通实时 fill 不使用该特殊路径；不可把任意原生实时成交标记 reconciliation 来利用它。此机制针对 Core 合成修正，不证明 CTP 查询 row 的确切成交覆盖。
- ExecutionEngine::handle_event_with_position_application 已发布 order_fill_declined topic，作为等待应用的客户端在 fill/void 未被应用时的标准负确认；不得重建通用 ACK 协议。后续查证其官方消费者、成功应用通知与生命周期适用范围。
- ExecutionManager 已处理 in-flight checks、命令 causation_id、retained fill、position comparison、recent activity grace、retry 与缺失订单/成交查询。无需另建全局恢复状态机。注意 generate_missing_orders 和 aggregate multi-side limitations 尚需按真实 CTP 场景验证，不能以机制存在等同满足全部场景。
- IB generate_position_status_reports 从 positions stream 收集至 PositionEnd，账户/合约过滤及报告映射，venue_position_id None。Binance Futures 从 query_positions 生成报告，按 hedge side 构造可验证身份；OKX collect_position_status_reports 负责查询 scope、completeness 与 report 汇总。这些是标准报告适配证据，不代表三个官方 Adapter 的全部状态处理已逐行审核。
- PositionStatusReport 无今昨属性/原生交易日/冻结/成交覆盖序号；OrderStatusReport 无 native offset。标准 Core 通用状态不会自动包含这些事实。不要因专属字段缺失就提前设计新管理器。

### 19.2 对第18节的修正

优先让标准 Core Cache、Order/Position lifecycle、RiskEngine reservation、ExecutionManager 查询/对账调度、报告覆盖和活动保护承担已有职责。第18节 R=Q-F/C-F 只是原生数量一致性条件，不能直接视为新增 ReservationStore/独立 native order lifecycle 的设计决定。原生今昨可用量为已确认需求，但其最小实现仍待比较官方扩展与 Cache 可利用事实。首先验证能否随标准 position query/report 采集与 Core 事件消费补充原生属性；只有 Core 不可见的 Offset、外部物理委托、原生数量更新与查询覆盖等具体事实确实无法通过标准机制表达时，才允许局部补充。不要直接复用 Core 私有 activity revision 或创建一套同名版本机制；先查公开接入边界。无需在每笔交易前建立全账户 observation/admission proof。初始快照与成交包含关系不明确时不能伪造精确覆盖或假装空仓；Core 已有 defer 不自动证明原生桶快照有效。

### 19.3 接续研究

下一步先完成官方 Adapter 针对 account/position 更新、venue-specific state、订单/成交到 Core 的消费与恢复、query completeness 的实际源码对照，再列出 CTP 各项需求→现有机制→真实缺口→最小扩展的矩阵。重点区分 Core 的逻辑持仓对账与 CTP 专属原生属性投影，明确公开可复用接口及测试反例后才冻结数据结构。既有设计文档的候选条款不代表已批准独立实现；用户要求自动平仓及实时可用量不变，手续费不裁定，生产 gate 不开放。未修改生产代码、未运行新测试。

源码：[position report check prepare](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/manager.rs#L2727-L2764)、[reconcile position reports](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/manager.rs#L3137-L3258)、[activity test](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/manager.rs#L7876-L7953)、[observe order event](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/manager.rs#L3313-L3350)、[fill coverage](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/reconciliation/positions.rs#L420-L449)、[stale order snapshot](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/engine/mod.rs#L2019-L2039)、[fill application and decline](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/engine/mod.rs#L3121-L3201)、[PositionStatusReport](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/reports/position.rs#L32-L101)、[IB position reports](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/interactive_brokers/src/execution/reports.rs#L421-L505)、[Binance Futures position reports](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/binance/src/futures/execution.rs#L2901-L2980)、[OKX position reports](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/okx/src/execution.rs#L3623-L3680)。


## 20. R0 研究续记：官方 Adapter 的专属状态与 Core 事件消费（2026-12-10）

依据第19节上游优先原则，检查锁定 Nautilus 4fe0e3c3b60f05b31f8682f24609d5914ddd4267 的实际实现。

### 20.1 已有公开执行上下文及外部订单接口

nautilus_live::execution::context::{OrderIdentity, OrderContext} 从 &OrderAny 构造 Copy 的通用订单事实，供无法访问 Core Cache 的 live task 使用。包含通用身份、数量、价格、TIF、reduce_only 等，不含 CTP offset、原生订单身份及 position_id。先复用这些类型，必要时附加 CTP 专属字段及命令明确给出的 PositionId；不预建重复完整 Order/SubmitIntent 生命周期。TraderSession 仍只接收原生请求，不依赖这些 Core 类型。

OKX register_external_order 从 Core Cache 读取已导入限价单、转换 OrderContext、登记 websocket dispatch state；IB register_external_order 从 Core 获取 open order，用 VenueOrderId 解析原生 selector、异步关联实际 IB order id。CTP 应使用同一标准 hook 关联已被 Core 接管的外部订单，并保留报告丢失的 native offset；不重复生成策略/PositionId。hook 不能覆盖被 Core 过滤的外部物理委托，因此两者事实作用域需区分。

IB updates::hold_fill/resolve_held_fills 已有按具体原生 order selector 暂存成交、查询订单与成交后发布标准 report 的方案；查询失败/空时转发真实 fill reports，由 Core 对账。CTP trade-first 身份关联优先借鉴这一局部机制，不等待全账户 coverage 或通用 PrivateBatch；无法唯一归属的本地未决单不得贸然作为无主外部订单导入。

### 20.2 标准 Core 事件消费：Polymarket 实证

Polymarket lifecycle.rs::ensure_order_event_subscription 订阅 events.order.*，过滤 venue/account、读取 Core Cache 最新 Order，更新必要上下文、抵押占用及 lookup；ensure_position_event_subscription 监听 events.position.* 的 PositionClosed。ensure_settlement_observers 订阅 events.order_filled.* / events.order_fill_voided.* / events.order_fill_declined.*，在 stream drain 前安装，并在清理时标准 unsubscribe。registry::observe_fill_applied/observe_fill_declined 消费已应用/被拒绝的事件。其链上结算、撤销、抵押机制是 Polymarket 特有需求，不是 CTP 要复制的结构。

Core ExecutionEngine::apply_order_event 对普通 fill 先更新 Order Cache，再调用 handle_order_fill 更新 Position，后者发布 instrument order_filled topic，之后 publish_order_event 发布 strategy events.order.*，再发布 PositionEvent。order-only reconciliation (apply_position=false) 不走 handle_order_fill 的 instrument filled topic；普通 leg/spread 等还有其他路径。因此不能把单一 instrument topic 当作所有成交/持仓写入/持久化的通用 ACK，不能凭事件到达断言 Position 已正确更新。CTP 普通单腿若需观察 Core 同步，可使用标准 order/position events 与 Cache 核对具体状态；同一 fill 被多个 topic 通知不得重复计数。拒绝通知不等于原生真实成交不存在；原生数量不能随之撤销。需订阅生命周期、account/instrument/client 作用域及重入测试；不阻塞 Core、不给每笔正常交易增加应用握手。默认不引入 OrderApplication Proof、PrivateBatch ACK。费用政策不变。

### 20.3 其他官方适配经验

OKX update_position_mode 获取 venue account configuration、核验 position margin scope 及 OMS mode；Binance Futures resolve_order_position_identity 将原生 hedge side 与 standard order attributes 对应。Binance restore_close_position_quantities 在 quantity-free close-all order 缺少数量时利用同 account/instrument/side 唯一匹配的标准 position report 恢复 Core 所需数量，拒绝含混多条匹配。两者为明确 venue-specific 事实或窄范围转换的先例，不代表 CTP 应采用相同 position ID 或 close-all 规则。IB account.rs merge_account_updates_snapshot 保留按账户过滤的账户原生属性，仍使用标准 AccountState。不得把今昨仓放入资金余额或伪造 venue_position_id。

### 20.4 缩减当前候选状态

优先标准 Cache/OrderContext/事件/外部订单 hook/ExecutionManager 与报告；原生扩展只保留 Core 无法表达的 Offset、真实账户今昨数量及明确不一致窗口的必要事实。若 Core 方向总量已证明等于原生 gross exposure，可以研究只维护一个独立日期分量并推导另一个；但外部订单/成交、fee gate、Core synthetic corrections、净额及策略归属可能导致总量不等，不能先假定等价。四数量原生投影仍为候选，不冻结 Rust 结构，不引入独立 OMS。第18节数量守恒是约束不是必须增加的状态机。原生物理事实不能由 Core synthetic fills 代替；标准持仓报告不带今昨属性，普通 report 的 activity protection 不能自动认证 raw CTP snapshot 的成交覆盖。下一步优先研究标准报告启动及运行期的兼容性（真实双向聚合、缺失历史、外部单、requires_authoritative_fills/generate_missing_orders、应用通知和公开 hook）及是否可将 native 属性快照随同标准报告采集，无独立恢复框架。之后才据反例确定最小原生属性增量和可用量消费者接口。

源码：[OrderContext](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/context.rs#L23-L99)、[Polymarket lifecycle](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/polymarket/src/execution/lifecycle.rs#L153-L312)、[settlement registry](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/polymarket/src/execution/settlement/registry.rs#L468-L539)、[Core apply event](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/engine/mod.rs#L3202-L3370)、[event fanout](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/engine/mod.rs#L4209-L4234)、[filled topic](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/engine/mod.rs#L4318-L4387)、[OKX external](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/okx/src/execution.rs#L1723-L1743)、[IB external](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/interactive_brokers/src/execution/core.rs#L2138-L2190)、[IB held fills](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/interactive_brokers/src/execution/updates.rs#L2233-L2344)、[Binance close-all projection](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/binance/src/futures/execution.rs#L1527-L1606)、[OKX position mode](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/okx/src/execution.rs#L1548-L1603)、[IB account snapshot](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/interactive_brokers/src/execution/account.rs#L387-L432)。

本轮仅检查指定源码及记录设计候选，未执行 Rust/柜台测试，无生产代码修改。不宣称已证明 CTP 原生快照覆盖或实时可用量正确性；未裁定手续费、默认平仓优先级或生产自动拆单。


## 21. R0 研究续记：标准 Reconciliation 兼容性与真实缺口（2026-12-10）

### 21.1 标准路径及可复用边界

LiveNode startup 通过 generate_mass_status -> ExecutionManager::reconcile_execution_mass_status -> unresolved_positions -> register_external_order -> Portfolio initialize。必须的查询失败返回 Err，不能以 Ok(None) 或虚假空报告掩盖（Ok(None) 仅警告）。Manager 在状态修改前发布 raw reports，再去重、调整历史窗口、生成标准事件、检查应用结果；不需要 Adapter 重复上述通用职责。

运行期 node/reconciliation.rs 已实现 position reports -> plan_position_fill_reports -> 按 instrument/account/client 查询真实成交 -> prepare_position_fill_report 验证归属/重复/历史覆盖 -> 逐笔处理标准 FillReport -> 验证 activity revision 与 position_contains_fill_report，真实成交应用后等下一轮新鲜持仓报告才允许 synthetic fallback。已具备细粒度回放/应用检查，不能重建通用 ACK/恢复状态机。prepare_position_fill_report 通过 Cache client/venue ID、原生报告和已有 PositionId 核对，不能替无归属历史虚构策略。

ExecutionReportTask<C> 可让 worker 采集 owned raw native rows，core-thread finish 转换报告及读取必要上下文；文档明确两阶段均不得 apply execution events，finish 不等于 Core reconciliation 完成。可以研究同一原生查询采集今昨属性与标准报告，避免独立重复查询，但 finish 不能自行宣称原生快照覆盖正确或 Core 已收敛。PositionReportCheck/activity revision 是 manager/node 的查询计划，未通过标准 generate_position_status_reports 命令直接传给 adapter；不要依赖私有内部状态。原生快照包含哪些成交仍需局部证据，不能靠标准报告入队推断。

默认 generate_mass_status helper (execution.rs L525-L571) 使用 try_join 三类报告，但未调用 set_report_window；对于 CTP 查询流控和真实历史覆盖，优先复用三个粒度接口，并可用小型 override 组合标准 ExecutionMassStatus，明确实际 lookback/coverage，不误称默认 helper 已设置覆盖。ReqQryTrade/Order 的实际历史范围待验证，不能把请求的 lookback 当成柜台支持范围。reports_complete=false 在启动 mass manager 中仅警告（特定 bounded 条件），不是强制失败；必要历史不足须明确限制/错误。provides_bulk_position_coverage 只在已证实某 instrument 缺失行可表示 flat 时返回 true。

### 21.2 双向聚合持仓的真实兼容性缺口

CTP 账户/合约方向聚合数量不是 Core 具体策略的 PositionId。例：真实多5空2，Core 策略 A 多2、B 多3、C 空2，数量正确。不能为每个今/昨桶制造 Core Position，也不能为每个账户方向伪造一个与多个逻辑 PositionId 等价的 venue_position_id。

锁定 manager.rs L1515-L1638：unresolved_mass_status_positions 只遍历返回的 position report keys；netting_position_reports_match 快路径要求全部缓存仓位 OMS Netting，数量及可比价格匹配。Hedging 没有真实 venue_position_id 时，逐报告比较所有缓存仓位的 signed sum。上例 +3 与 +5/-2 逐条比较失败，即使真实多空一致。且 L4136-L4151/L4308-L4376 在生成修复阶段按是否有 venue_position_id 选择 hedge 或 net 路径，无 ID 的多空报告可能分别触发净额修复（generate_missing_orders=true），不能靠事后 unresolved 检查宣称没有副作用。不能为绕过检查将 Hedging 强制改 Netting、过滤 position reports、故意报告净量或增大 tolerance。

运行期 PositionQuantityComparison::quantities_match 比较净数量，并仅在 venue 同时有 Long 与 Short side reports 时比较 gross 两侧；is_long/is_short 只判断枚举，不检查 quantity（model position.rs L138-L151）。若只返回非零 Long3、Core Long5 Short2，净量同为3，可能被认作匹配。候选：仅在成功完整查询可证明缺失侧为零时，测试显式 Long/Short 两侧报告（含 zero quantity 的方向 report）是否在标准运行期正确触发 gross 比较；该构造语义与启动 per-report 检查仍需实际验证，不能宣布是完整解决方案。OKX 有缺失 flat row 补 PositionSide::Flat 报告的先例，但按稳定 venue position id 或净仓 scope；不可直接等同 CTP 的方向零报告。启动还须测试成功空仓但 Cache 非空，避免仅依赖 unresolved 遍历已有报告。禁止对查询失败补零。

已有 [position-recovery.md](validation/results/position-recovery.md) 52 个真实 LiveNode 人工输入实验：无稳定多空 identity 的24例启动被阻止；稳定 identity 完整/已有历史18例正确，冷缓存有限历史4例仅恢复暴露（参考已实现5变0），其余6例被阻止。该证据验证了真实缺口，而不是证明应将整个账户方向强制作为策略 Position。多策略 Hedging 共享同一原生方向的保留缓存恢复尚需专门测试。先用标准接口验证，不开发虚拟仓位重建。若锁定 Core 对这一场景确实无合法表达，则保留明确不支持边界或提出上游改进建议（不修改 Core）；不可隐藏失败。

### 21.3 真实成交、合成修复与启动限制

requires_authoritative_fills=true 只禁止由 order status 推断成交，不禁止 position-only synthetic corrections。generate_missing_orders=false 是现有标准配置候选，可关闭缺仓合成路径；adjust_mass_status_fills 仍调用 without_synthetic_reports（仍有 completed lifecycle 等非生成调整），不能断言所有报告都原样应用或所有 inferred fill 都禁止。验证两者组合、真实 fills 和 retained history 在标准 LiveNode 下的结果；不得虚构费用、历史成交或策略归属，不以 exposure-only recovery 认定完整恢复。保持生产门禁及未裁定费用政策。优先可恢复的 Core 持久化状态，不在 Adapter 维护第二套经济历史。

### 21.4 接续与验收

优先建立最小反例矩阵，复用已有 semantic-probe：单侧多个策略、双向多个 Hedging PositionId、全部 Netting 策略（不作为规避方案）、真实方向 ID 与逻辑 ID 不同、单侧报告净额相同但 gross 不同、完整空仓/查询错误、retained cache 缺少真实 fill、冷 cache 有限历史、外部单与无归属 fill。检查启动是否失败且无错误新增合成成交、运行期是否识别两侧差异、真实成交恰好一次、策略归属/经济语义不损失。必要时原生两侧数量核对仅作为 capability/事实校验，而非第二套 reconciliation；不以全账户证明作为正常发送前置。下一步先研究现有 probe 及标准配置能否解决上述明确缺口，再研究 identity 持久化和账户映射；自动平仓及实时可用量要求不变。没有新运行/编译测试和生产代码修改。

源码：[startup](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/node/mod.rs#L914-L1065)、[mass manager](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/manager.rs#L750-L890)、[startup unresolved](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/manager.rs#L1515-L1710)、[position repair](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/manager.rs#L4136-L4376)、[continuous node](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/node/reconciliation.rs#L233-L480)、[quantity comparison](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/reconciliation.rs#L209-L240)、[position side predicates](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/reports/position.rs#L130-L151)、[OKX flat reports](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/okx/src/execution.rs#L2996-L3108)、[mass fill adjustment](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/manager.rs#L5136-L5245)、[ExecutionReportTask and standard mass helper](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/clients/execution.rs).


## 22. R0 文档设计完成与实施交接（2026-12-10）

最终现行编码入口：[重构编码设计规范 §13](ctp-refactoring-implementation.md#13-trader-重构最终编码规范2026-12-10r0-设计收敛)，提交 [b903267](https://github.com/ligl/nautilus_ctp/commit/b903267f1e5cf1034013115c3f42951af13893ea)。本文件 §1–21 保留为研究轨迹和源码证据；冲突的候选以最终规范为准。不再逐轮追加相同问题的架构研究。

补充已核实事实：锁定 Redis/Postgres Cache 通用 add 是异步后台队列发送，返回成功不代表耐久；event-store 的 submit 与 durable watermark/anchor 不同。故以 Core persistence 恢复通用状态，报单前原生身份保留最小耐久机制直至有标准替代证据（TTS 027/028）；同时验证原 Core Order/PositionId 耐久，身份记录不代替 Core。报告型 MarginAccount 的 Balance-PositionProfit/Available 投影已有 SimNow 043 限定实证，非所有账户模式；Portfolio::build_snapshot(account_id) 支持多 venue 汇总，不重复相加每 venue equity。CustomData 消费路径已有 5 个 LiveNode 人工场景证明可行，实时原生数量算法尚未验收。以上与最终规范统一，不擅自解决手续费。

下一步 **R1a 标准最小执行闭环**，遵照最终规范 §13.10：复用 native session/wire/identity 正确部分，接通标准 SubmitOrder/CancelOrder 与真实已知费用 fixture 的事件交付，用真正 LiveNode 公共入口验收。R1–R5 是实际实施及验证阶段；双向聚合兼容性、原生快照覆盖、账户口径、崩溃耐久、费用及生产柜台均为明确门禁，不是已解决结论。默认平仓优先级不擅设，自动平仓与实时可用量均为必需目标。Data/Calendar/Provider 不变；真实生产交易保持关闭。仅文档修改，无新 Rust 编译或柜台试验。换机后先 git pull --ff-only origin main，再读最终规范，不从本文件旧候选恢复编码。
