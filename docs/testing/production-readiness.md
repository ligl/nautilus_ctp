# CTP Adapter 上线清单

**当前公开执行客户端只读。** 生产 SDK 模式、账户登录与标准对账成功均不会打开报撤单入口。以下是普通投机期货的生产门槛；测试命令、运行计数及日志分别见[测试入口](README.md)和[当前验证记录](trader-checkpoint.md)。

| 门槛 | 当前有何证据 | 还须证明什么 |
| --- | --- | --- |
| SDK、正式直连与账户绑定 | 锁定官方头文件及原厂 ABI 隔离夹具；动态加载证据独立。标准 LiveNode 已用夹具验证认证、账户、预热和停机。 | 由经纪商核准 SDK/ABI、直连终端采集、账户与环境；在独立授权下完成目标柜台只读登录，核对投资者及资金账户 / CNY，确认 Core 实际应用账户报告。 |
| 生产报撤 | **阻塞**，非测试构建禁止原生发送。隔离夹具证明命令交付、拒绝与不确定结果处理，不授予交易权限。 | 明确首发账户、合约和操作；验证未决提交、停发、恢复和人工处置。先闭合适用经济事实，再单独批准生产发送。 |
| 标准对账及历史覆盖 | 历史原厂 ABI 夹具验证过启动范围、迟到全成/部分成交、运行期双向与显式零仓。已知 Netting 跨策略、实际双方向报告的标准启动恢复可用；六所已有外部平仓工作单可物化、认领、撤单及释放冻结，已确认 Netting 及 Hedging 精确索引或唯一反向仓位的真实未入账外部平仓成交可恢复，包括已有合法 EXTERNAL 仓位的未认领成交、已认领 Netting ReduceOnly 的唯一 EXTERNAL 仓位标准回退及跨策略共享目标量校验，以及无既有仓位时完整同批按实际成交时间可验证的多笔及部分开平成交（Netting 同向开仓；Hedging 每周期唯一目标），以及已有合法仓位且真实同批新增、减仓严格晚于既有经济历史时的联合恢复。Hedging 同批双向实际开平后全平或单方向剩余的启动恢复已获隔离证据。**Hedging、混合 OMS、未归属或缺必要方向的最终双向开放敞口启动比较阻塞**，原因是锁定 Core 比较及原生仓位身份表达范围不足。 | 真实目标账户的原始委托/成交身份、原始费用、缺行语义及可验证历史窗口。外部平仓须有明确可应用的 Core 归属；多目标歧义、超剩余量及缺少合法目标且无完整先行开仓事实的未认领经济成交保持阻塞；多仓位下已有精确索引的恢复按各仓位实际容量独立验证。不填造仓位 ID 或合成成交来消除差异。 |
| 可平量与冻结 | 夹具包括多个工作单、部分成交、撤单和迟到成交；原厂 SimNow 六所单手冻结/释放已有记录。 | 实际今昨仓/混仓分配、已有工作单和部分成交后的可用量；迟到成交后恢复依赖同会话、同原生委托及已交付累计量。 |
| 费率、保证金、资金与结算 | 有原厂日内费率与账户观察，仍无可覆盖目标范围的完整最终结算见证。历史原始费用缺失不能按零处理，普通平仓不凭仓位猜计费分档。 | 按目标柜台/账户、合约、交易日和费档核对逐笔与最终结算；先取得确认状态和账单作用域证据。只读连接不确认结算。 |
| 断线、重启与真实日切 | 历史原厂 ABI 有隔离的持久化恢复和会话失效测试。已释放的本地仿真订单在锁定 Redis Cache 中丢失转换初始化，跨进程恢复 BLOCKED，SQL 标准路径待验证。活动 Trader 路由失效后要求宿主重建会话并标准对账；只读重连不是执行恢复。 | 在目标环境演练停发、保存及恢复 Core 状态、核对未决命令、跨日、对账和重新就绪。Trader 多前置自动切换待实现，当前只接受一个 Trader 前置。 |
| 行情、日历与历史 | 可验证隔离 MD 恢复、Provider、标准与扩展 Bar 的同库查询，以及历史/实时接缝。随仓日历覆盖 2026、2027 年，品种时段覆盖依已知合约存续期确定。 | 对首发合约验证前置连续性、独立参考、历史窗口及交易日历；跨年使用经校验的年度日历。 |
| 容量及下游集成 | 旧 Release 有多合约负载和持续运行样本；最新 Debug 专项不能更新性能基线。Capitus 为独立消费者，曾完成 CtpBar 离线 Catalog 接入验证；旧双 SDK 编译证据属于当时依赖，升级至新 Adapter 后需下游单独复验；见[专项记录](trader-checkpoint.md#最近离线专项回归2026-12-24)。 | 目标会话队列/见证保留、峰值与退出行为须以相同测量契约对比；下游须先统一所有 Nautilus crate 的版本和来源，再验证最小只读 LiveNode，不由 Adapter 单方宣布兼容。 |

## Nautilus 0.72.0 升级复验（2027-01-01，02c03cc）

升级提交 `5d7bd7cb193e198364f9962915aa8331860ec958` 的完整离线回归 EXIT_0，默认/高精度及可选存储、独立 md-store、六市场隔离 Limit 及 Core 标准恢复通过。同 Venue 混合合约独立 OrderList、六市场 Netting/Hedging 单方向生命周期与已确认工作单恢复已获隔离证据；Netting 双向多报告启动比较已获离线专项证据；MarketToLimit 纯价格漂移恢复及原生未确认提交身份缺口保留。实际目标柜台、生产经济事实与发送授权仍 BLOCKED / DEFERRED。详见[本次验收](trader-checkpoint.md#2027-01-01nautilus-0720--02c03cc-升级)。

## Execution 生产就绪复审（2026-12-26，Nautilus a9acb694）

从标准消费者复核剩余软件缺口。已有 Core `RetainUnresolved`、标准订单/成交/持仓报告和 reported Account 路径可以复用；以下按首发普通投机期货实施顺序排列，仍需独立柜台证据和交易授权。先限定账户、合约、委托类型、允许的开平偏移以及恢复范围，再确认该范围的准入。

| 优先级 | 现行路径与具体限制 | 下一阶段验收 |
| --- | --- | --- |
| P0（离线实现已收敛） | [启动报告](../../src/execution/reports/mass.rs) 的 `ensure_position_report_coverage` 保留缺行及不可表达的双向敞口限制；显式单向/Flat 及已知 Netting 多空双方向数量差异交给 Core。关闭合成纠正的 LiveNode 能先应用真实成交，再拒绝未解决的仓位差异。 | 在真实目标账户验证原始成交、费用及覆盖，以及宿主必须使用的 `generate_missing_orders=false` 和 `filter_position_reports=false` 配置。锁定 Core 的 `generate_missing_orders` 默认开启，factory 接口无法强制此全局配置；宿主必须显式关闭。 |
| P0（隔离命令离线验证） | [启动入口](../../src/execution.rs) 始终遵守标准报告 scope；完整原生快照用于会话 OrderRef 种子。已恢复活动单的命令冲突按合约限制，隔离 Limit 和独立列表发送覆盖六市场，已证 DCE/GFEX/CZCE/CFFEX 即时市价类型同步覆盖，明确选定的合约范围约束本代次发送。分配器不可用时保留报告路线并关闭 native dispatch。 | 历史原厂 ABI 夹具验证过范围外历史费用不阻断选定 RB 开平命令、同会话引用递增和冲突命令拒绝。仍须以实际柜台证据验证首发范围；共享资金的未知费用继续限制开仓，选定物理快照内未解决的持仓/冻结仍可限制整个物理投影。 |
| P0（费用失败处理离线实现） | [私有成交通道](../../src/execution/orders/witness.rs) 本地成交费用不可表达时停止本代次发送和交付，保留 Core 未决订单；[标准报告路线](../../src/execution/routing/delivery.rs) 单笔费用失败保持会话可用且不消费已交付成交键，等待有效重放或标准查询。隔离模式同时限制受影响合约及共享资金的新开仓。 | 验证真实账户可提供的逐笔原始费用及适用期证据；标准报告修复重放可由 Core 一次入账，尚须证明 CTP 实际恢复来源。本地 typed 路线需重建会话并完成标准对账；历史已入账的 `commission=None` 仍需外部事实与 Core 明确的经济修正契约。 |
| P0 | [TraderWorker](../../src/execution/worker.rs) 活动 report route 失效后释放会话；[报告任务](../../src/execution/report_tasks.rs) 可使用本代次本地选择器查询待确认单，但 `supports_order_status_query=false` 保留 Core 的未决处理，跨代次未确认身份仍无法关联。 | 同日已确认订单、未决提交、迟到回报、跨日缺失查询分别进行真实恢复。按原生身份与 Core 索引对账；只能证明部分查询能力时保留能力边界，不猜测重发或关闭。首发宿主演练停发、重启、标准对账及人工处置。 |
| P0 | [账户报告](../../src/execution/account.rs) 已消费 CNY Available 和实际冻结；Adapter 原生层尚无结算确认请求流程，费率预取也没有最终逐笔实收。 | 以正式柜台或 SimNow 仿真的实际结算状态、账户作用域、账单完整性、费用和保证金为输入，按[确认授权契约](../development/test-environments.md#生产与结算确认)实施最小 native admission。显式只读路径不确认结算。 |
| P1 | [订单见证](../../src/execution/orders.rs) 单代次本地订单含退休见证上限 4096，[命令尝试](../../src/execution/commands.rs) 本地/报告各 8192，[报告见证](../../src/execution/routing/witnesses.rs) 成交上限 16384、报告订单 4096。 | 使用首发峰值及整个交易会话测量保留量、队列压力与停发/恢复，保留迟到回报正确性。必要时研究有原生覆盖证据的安全回收，不能按订单终态或时间直接删除。 |

第一项已完成离线实施和标准 Core 验证。第二项已完成报告与隔离发送的范围解耦，真实首发市场、物理覆盖及费用准入仍需柜台证据。第三项已收敛费用失败时的交付行为，实际原始费用来源及本地未决恢复仍需柜台证据。第四、五项涉及生产恢复和结算契约。Hedging、混合 OMS、未归属或缺必要方向的双向启动 gross 限制仍保留；首发限定范围须由账户实际状态证明满足。

## 2027-01-01 交接复审与 P0 顺序

E1—E3.2d 已取得对应离线语义、独立库/feature 和 SDK/LiveNode 夹具证据；根完整驱动在首次运行被 SIGTERM 中断，剩余组件逐项补验通过，实际提交及计数见[检查点](trader-checkpoint.md#2027-01-01e1e32d-累计离线验收)。E3.3 保持 DEFERRED，参见[锁定 Core 复核](../architecture/nautilus-adapter-contract-study.md#market-to-limit-审查2027-01-01)。生产发送 BLOCKED。

仅对已有本机私有采集运行 `inventory-ctp-6713-evidence.py`、`extract-ctp-6713-evidence.py --m3-only` 和 `verify-ctp-6713-commission.py --settlement-readiness`。126 个 run 中 90 INVENTORIED、17 INCOMPLETE_OR_CONFLICT、19 MISSING_EVENTS；90 个哈希复核通过。86 个额度恢复候选和 4 个双轮本地稳定观察均缺远端交易日覆盖、私有查询交接证明。90 份原生约束聚合均未证明快照原子性与开平数量作用域。48 个只读结算候选 run，仅四次结算观察，两次正文为空，两次正文 7473 字节因 `NATIVE_SEQUENCE_UNPROVEN` 保持 BLOCKED；无一组符合当前完整作用域匹配门槛，账户关联和费率生效时间仍未证明。原始数据留本机，摘要归档于 `test_data/local/evidence/validation/order-semantics.PV3FZg`。

| P0 项 | 当前边界与下一验收 |
| --- | --- |
| 真实身份 | 当前 `VenueOrderId`/`TradeId` 使用已知合约、交易日、原生 ID；实际全局唯一性、原始字节/作用域及 TradeId 36 字节上限须由目标柜台证据验证。先核对同账户、同合约、订单/成交及重复回报；有效原生事实与可表达身份独立判断。 |
| 未决提交、断线重启、日切 | 复用 Core Cache 持久化、RetainUnresolved 与标准对账；同代次可查询原生选择器，跨代未确认订单缺少标准持久化选择器。隔离恢复用例已补验；真实覆盖仍 DEFERRED。首发宿主须演练停发、重启、原生查询覆盖及人工处置，保持未决结果待核实。 |
| 资金、费用、保证金及结算 | 账户消耗实际 Available 和冻结/占用事实，估算费用须有适用条件，逐笔实收仍需同账户结算及身份证明。先取得完整适用范围账单和确认状态；依据现有原生证据及 Core reported account 路径确定最小准入，不以账户残差确定逐笔佣金。结算确认独立授权。 |
| 物理库存及工作单冻结 | 六市场物理结构、Limit/独立列表及已证即时 Market 隔离命令路径已有离线覆盖；目标柜台混仓、方向、活动单、部分成交/迟到成交及真实日切的重复快照须验。保留账户作用域、原生有效覆盖以及合约级命令准入边界。外部平仓私有成交待标准 Cache-backed 查询验证归属时，保留原始费用见证并暂停受影响的物理刷新。 |
| 首发范围 | 需操作者明确目标账户、实际合约、允许的标准订单类型及 offset、初始仓位/活动委托和恢复范围；按上述真实事实建立最小 native admission，当前保持非测试发送门禁关闭。条件单由 Capitus 实际需求决定。 |

下一项实施以首发范围和有判别力的证据为前提。缺少事实的部分为 DEFERRED 或 BLOCKED，并行推进可独立完成的标准契约验证。

## 宿主运行边界

CTP 专用 LiveNode 使用 `reconciliation: true`、`filter_unclaimed_external: false`、`generate_missing_orders: false`、`filter_position_reports: false`、`reconciliation_lookback_mins: None`、`submission_recovery_policy: RetainUnresolved` 和有限的启动对账超时；若启用运行期 open check，不指定 lookback。多 Adapter 共用宿主时须评估全局合成订单策略。若启用周期持仓检查，启动延迟至少覆盖 `position_check_lookback_mins * 60` 秒；窗口超出当前会话时保留未完成状态及告警。详见[宿主配置与依据](system-integration-review-20261214.md#21-宿主-livenode-的权威成交配置静态复审补充)。

Capitus 本机 `develop` 的 `e2edd653` 已锁定相同 Nautilus revision，但 Adapter 锁在 `8977c9f`，Node 常驻宿主仍是明确未实现占位，Kyber 为已确认需求、尚未实现。联调 **BLOCKED** 于实际宿主及控制接口。锁定 Core 提供 `Controller::start_strategy/stop_strategy`、`RiskEngine::set_trading_state` 和标准风险事件；`Reducing` 单笔提交要求命令明确 PositionId、准确开放仓位及 ReduceOnly，拒绝列表提交，已由 CTP 的独立日期桶用例验证。Active 下 Hedging ReduceOnly 命令可使用已有精确 Core 订单仓位索引；新订单缺少该关联仍 BLOCKED，即使有唯一反向开放仓位，因为 Adapter CacheView 只读且成交应用时的回退目标可能改变。Node 负责真实生命周期与风险限制应用，Kyber 消费标准订单、成交、持仓、账户和风险状态并监督控制结果。账户、策略、合约等交叉作用域应由宿主依标准机制验证；Core 的全局 TradingState 不能自动表达所有作用域。重启须恢复生效的人工限制后再启动策略。Capitus 的 [Node](https://github.com/ligl/capitus/blob/e2edd653/crates/node/README.md) 和 [Kyber](https://github.com/ligl/capitus/blob/e2edd653/docs/architecture/kyber/kyber.md) 提供职责依据。后续依实际宿主完成独立锁定版本接入验证。

## 怎样解读回归门禁

- [根驱动](../../tests/regression/run-project-validation.sh)明确将生产执行、Hedging/混合/未归属的双向启动恢复，以及 Redis 本地仿真订单恢复列为三项 `BLOCKED`。现有采集、真实行情、历史研究、标准对账遗留范围、原始身份/费用缺口、非空发送、迟到回报安全回收、真实日切和长会话性能是九个独立的延期标记。代码路径或隔离用例成功不能将其改判。
- 迁移前的[执行子驱动固定记录](https://github.com/ligl/nautilus_ctp/blob/614b3c19ae28e87b32ab8fd5610d5f038002d9ab/tests/regression/run-execution-account-validation.sh)按每个 ABI 报九个已退役旧入口，共 18 次 `DEFERRED_STANDARD_RECONCILIATION`；当前官方 ABI 驱动保留对应九个延期状态。标准流程对其中部分行为已有证据；不能将旧场景计为通过，也无需恢复旧业务账本。[逐项映射及边界](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/production-readiness.md#L32-L46)。
- 2026-12-27 历史提交 `33799d6` 的完整离线项目回归外层 14 项均通过，保留 9 项 DEFERRED 与 2 项 BLOCKED；双 ABI 历史并发、正常构建、标准成交和恢复均有本次证据。不能继承为单 SDK 新提交通过；真实市场经济事实和生产发送门禁仍待验。见[迁移场景及独立证据](ctp-single-sdk-migration.md)。
- 先通过当前提交的离线回归，再按照[环境与授权约定](../development/test-environments.md)进行目标柜台验证、宿主联调和单独放行。真实或模拟前置连接、结算确认、实际报撤均不属于离线回归。
