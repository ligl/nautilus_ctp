# CTP Execution Core 重建设计（2026-12-12）

状态：范围路线已获用户同意；本文为具体设计候选与验收门禁，尚未完成编码、运行验证或开放交易。基线 CTP `a153d099040d986f3584ea568a55cd5dceaf08a3`，Nautilus `663695d39621a249858e2e05c64b1e2035d5b803`。服从 AGENTS、现行总规范 §13.20/13.22 及已批准市场/费用/身份规则；不另立平行长期权威规范。设计冻结后将有效裁定合入总规范。保持单 crate、factory/config、依赖 pin、Data/Calendar/Provider 和双 SDK/no SDK。无 Core 或 ctp2rs 修改。现有 production gate 不动。

## 1. 实际契约和职责

本轮重新核对锁定 [ExecutionClient/ExecutionReportTask](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/clients/execution.rs#L50)、[factory retention](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/factories/client.rs#L103)、[LiveNode startup](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/mod.rs#L1029)，及本仓 execution.rs:188/437/526、reconciliation.rs:51、session.rs:252、dispatch.rs:638、ctp_api/trader.rs:1111、snapshot.rs、factories.rs。其余消费者依据[锁定版研读](../architecture/nautilus-adapter-contract-study.md)的源码索引，实施切片前须再核对实际调用分支。

- Core 拥有 Order、Position、Account、标准 reconciliation、risk、策略事件和持久化。Core thread 读 CacheView；worker 仅接收 owned Send 值；禁止将 live Cache borrow 跨 await/worker 或绕过 engine 写 Cache。
- Native owner 拥有 SDK session、scope、请求关联、命令 attempts、原生身份及回调的交付。SDK 串行查询和 pacing 是外部限制，不意味着全部业务查询必须捆绑。
- Report projection 是只读事实转换；不得应用 OrderEvent、安装交易 baseline 或要求 Core 状态预先匹配。Core thread finish 仅处理真实关联/定义等必要读取。命令与私有事件才负责标准 event routing。
- Physical availability 是账户+合约+方向+原生 bucket 的外部约束，不是策略仓 ledger。账户刷新独立于该 projection。
- 维持统一 Venue=CTP、已批准 InstrumentId/RawSymbol/MIC 契约；不从 scope 过滤中删除真实未知市场事实。

## 2. Reports：第一纵向切片

| 标准入口 | 原生必需事实 | 不得依赖 |
|---|---|---|
| 单笔 order | scoped orders、可证 selector/定义、真实状态数量时间 | position/details、全历史匹配 |
| 批量 orders | orders + 请求过滤；native 无 filter 时完整采集后过滤 | mass、fill commission、库存 |
| fills | trades、真实 trade/order ID、定义、可证费用；只有具体缺失身份时查询 orders | Core 必须已有全部 fills、全量 position/details |
| positions | position rows、定义、实际方向/数量、可证 scope | order/trade/position detail 完整历史、inventory readiness |
| mass | 上述 reports 按真实 lookback/scope 组合 | DispatchBaseline、Core 已完成对账 |
| account | scoped account observation、现有 reported mapping | mass、库存、dispatch ready |

复用 query collector 的 request correlation、bIsLast、scope validation、timeout 与 native pacing。当前 query_positions/query_trades/query_position_details 为私有原语，现 targeted orders 已可独立采集；将需要的原语逐步暴露到 worker，而非复制 SDK 路径。概念上的 query result 包含 native account binding、login day、generation、实际采集时段、完整/终止证据及 rows；仅当多个消费者有同一需求才抽象通用 wrapper。即使空行也验证 account/scope/终止成功。跨代、错误、超时或不覆盖请求的结果不能变成空成功。请求窗口只有在柜台真实覆盖经证明时才支持；当前仅当前交易日候选，不能将 calendar day 或自然日当作 query window。无法证明 start/end/lookback 覆盖就明确 Err；不要截断后假装完整。

ReportTask collection 无 live cache；finish 在 Core 线程验证请求/结果代次、所需定义及已有可信 identity association。Core 中未找到对应 order 并非无效 native row：允许可表达的 external report 不带 client_order_id，不猜归属。原始 identity 冲突、非可表示数量/状态/费用是失败而非虚构。保留当前身份生成与 raw selector 规则，进一步支持组合须有证据。Report status 与 Core filled_qty 不相等不是 report validation error。不能将 order 查询中的累计量构造成逐笔 fill。相同真实 trade 的原费用不得改写；已有匹配 Core fill 可提供历史费用事实；独立新 fill 仅在已批准费用政策允许且可证时构造必需 Money。未知历史 fee 返回明确不可表达，不造零、不用今日费率回填；真实 tracked OrderFilled(None) 按已批准规则单独测试。已知费用计算失败与费用事实未知区分。

Position rows 直接按实际账户/合约/方向聚合可表示数量，校验 hedge flag/重复行/范围等实际字段，保留明确零；不从 trade history 倒推持仓。无 venue_position_id 时 Core 无法无损对账的双向 gross 仍显式限制，禁止净额化掩盖风险或制造 position ID。provides_bulk_position_coverage 暂保守 false，直到证明缺行表示 flat 的实际 scope 和完整性；明确零报告仍应交付。requires_authoritative_fills 建议 true，验收 status-only 不生成 inferred fill；它不阻止 position-only synthetic corrections，后者必须单独通过真实 Core consumer 检查，不能用 hook 假装所有经济差异已安全。禁止以 incomplete mass 成功掩盖缺失经济事实。

查询期间私有回报必须独立交付，不丢弃；记录开始/结束和同代关联，不能宣称跨流原子快照。若相关事实变化使具体结果无法可靠表达则返回可诊断失败；不以任意 private activity 作为所有 report 的永久全局前置。按实际消费者验证 live query/回报乱序，标准 finish 不发事件。单笔无匹配返回 None 还是 Err 必须依据目标 selector 与已证明覆盖及 caller 行为决定；不可将“不知道”表达成“已不存在”。本切片首先交付只读能力，不开放发送。

## 3. Command 与 Private Event routing：第二纵向切片

命令在 Core thread 提取标准 OrderContext、已解析的 route/account/definition、用户显式 offset 与必要 position facts；释放 Cache borrow 后 bounded handoff。worker 校验当前 native scope/epoch/支持的 wire combination 和实际 admission；分配、记录真实 local selector，再调用 SDK。原生结果分为：确定未发送、已交给 SDK 但结果未知、明确柜台拒绝或接受；SDK 同步返回成功不等于 exchange accepted。使用原生 emitter/CommandFailure 等契约，保留 causation 和实际 timestamps；不得为未知 send 伪造拒绝或重发；factory retention=true 与现 client retain_unresolved_submissions=true 对齐。先用 builder 不兼容超时配置的失败测试及真实未决 submit 的 consumer 验证。

原生相关性：保留 FrontID/SessionID/OrderRef 及实际原始 OrderSysID bytes、规范化 venue ID、scope，分别服务 insert、cancel、query、private events；禁止把 request_id 当 order identity。已知 active tracked order 用真实标准 typed event；未绑定但可表达事实走标准 external/recovered report；Core register_external_order 后建立对应原生关联，不把回调作为全局 ACK；已知不应重复发布的事实走可证 suppression。trade 先于 order/association 可暂存有界 owned native fact；无法关联、溢出或冲突须诊断并触发适用标准查询/失效，不能随意丢经济事件、猜测归属或制造 OrderAccepted。真实重复按 scoped trade identity 和内容一致性区分，冲突不是重复。发布成功与 Core apply/durable commit 不等价；测试重启时以 Core 持久化及 venue 查询证据对账，不设计独立持久化。

只保留 active/pending/unresolved context、原生选择器、必要的增量和 dedup 证据；不安装全量历史、不无限保留已终结订单。上下文退役须证实无未决命令/未交付事实，迟到回报仍可经真实 Core/venue evidence 重新关联；不能按 TTL 释放未知交易承诺。具体 bounded eviction 和 callback/查询交叠的幂等路径必须在切片设计中用测试证明，不先指定无依据容量。标准 OrderList 保留每个原始 Core order 及独立结果；不假设原生原子 batch。现隔离 LIMIT/DAY/显式 offset 等支持约束保留，不宣称所有市场、order type/modify/close_position 已支持。未实现的命令必须明确拒绝而非默认 no-op success。

## 4. Physical Constraints：第三纵向切片

先使用 Nautilus RiskEngine 对逻辑 position、route account、reservation 的真实路径；按多策略共享物理仓、并发 close、partial fill/cancel、bypass 的 consumer 测试识别缺口。Adapter 只补 account+instrument+side 的物理可平资源及实际原生未反映承诺；SHFE/INE 为显式日期分桶，其余四所为总占用，不虚构今昨冻结或逐策略物理仓。保留 close.rs 的公开 CloseAvailability、原 dated-only allocate_close 和 DataEvent/CustomData Cache 消费路径；六所统一使用 capacity 与 allocate_close_for_market（见 [ExchangeRules §§12–13](ctp-exchange-rules-design.md)）。未知与已知零严格区分；规则表达、原生冻结证据与命令准入分离。

对每 bucket 可证数量 Q、已反映实际冻结 F、未反映有效承诺 U：仅当同 scope、同代、单位与归属均可证且 F/U 不重叠时，候选 available=Q-F-U；checked arithmetic，超额或不可证映射标记 unknown 而非 clamp 为零。U 只保留 SDK 已交接或未决且尚未反映的命令承诺；实际冻结已经包含时消除重叠，部分成交/撤单按真实证据更新。跨日/重连使旧物理证据失效，重新取当前真实事实，不重建逻辑仓。是否需要 PositionDetail 辅助分桶/成本/冻结，由各 exchange 的实际字段与测试决定；不得使标准 position report 依赖 detail。普通开仓/查询不依赖无关 close inventory；真正影响减仓安全的 scope unknown 时拒绝该指令。显式 reduce_only 必须等价 native offset 或发送前拒绝；不隐藏拆单、不放宽现有逻辑 position 安全边界。标准 close_position 的 market/TIF/position scope 支持是具体待验证能力，不暗改指令。

## 5. Session / Lifecycle：第四纵向切片

保留 NativeFrontSlot、TaskGroup、bounded handoff、单 native owner、真实 SDK release completion。区分 transport connected、account/bootstrap 可见、report availability、特定 command admission、physical evidence validity；不是五个新全局状态机。connect 重入验证同代真实 readiness，而非仅 channel 活着；账户初始事件与补发 instrument definitions 按 LiveNode 实际 drain 顺序，不能等待错误的 ACK。连接成功后可生成 scoped reports；Core 负责 startup reconciliation 后启动策略。无通用 post-reconciliation hook。正常 public factory 仍只读。

断开时 generation 失效，未发送和已交接未知分别处理，取消请求并 drain 原生回调/任务，等待 release 证明；不能用 sleep 替代事件。重连刷新真实 AccountState，不因 DispatchBaseline 缺失而丢弃；按有效 scope/timestamp 发布。旧回报不以新会话身份处理；真实 late fill 仍须通过已证 identity/查询交给 Core。同日/跨日/进程重启使用同一契约测试，不实现独立日切结算、position rollover ledger。保留 transport SocketState 真实语义。MD 重复 connect 修复属于独立已证缺陷，不重写 Data。

## 6. 切换与验收矩阵

每切片先核对锁定 trait/caller 和实际 SDK raw rows，再修改可编译纵向能力；现有 fixture 中真正的协议/经济正确性断言保留，预匹配门禁断言改为标准差异处理的验证，不为全绿弱化安全约束。

| 切片 | 退出条件（尚未执行） |
|---|---|
| 1 Reports | unrelated query failure 不阻塞独立报告；成功空/错误/未覆盖区分；Core order status difference 真正应用；可表达新 fill 与未知历史费用负例；直接 position/明确 flat/双向不可表达；mass 仅组合，无 baseline |
| 2 Routing | Core 原生 submit/cancel、拒绝与未知、factory retention；tracked/external/recovered/suppressed；先 trade 后 order、重复/冲突/late/restart；真实 typed event 与标准 reports 消费及幂等；仅隔离 SDK fixture |
| 3 Physical | 两个策略共享仓、精确 position 逻辑风险与物理 bucket、冻结不重复扣减、部分成交/撤单、跨通道 freshness、unknown vs zero、reduce-only 发送或拒绝；不阻塞无关 reports |
| 4 Lifecycle | repeated connect、初始 account 可见、reconnect account、跨日/同日/重启、timeout/cancellation/drain、真实 release、旧代隔离、未决保留 |
| 5 清理 | 删除失去消费者的 Coverage→Mass→filter、matched history、DispatchBaseline、startup gate；无永久 legacy fallback；双 SDK/no SDK 全量离线、Core/DataTester/ExecTester 对应能力、性能、历史数据回归；真实柜台需另授权 |

所有测试输出记录实际 revision、命令、退出码、覆盖范围与 PASS/FAIL/DEFERRED/UNSUPPORTED。历史 Data/Trader evidence 保留但不能视为当前 HEAD 的 PASS。用户本机统一 cargo test，远程静态设计不冒充编译通过。采用现有 test.sh --full 入口；不另建长期 runtime/OMS/测试体系。

## 7. 当前未决与冻结条件

本设计不预设新文件数量，不扩大公开接口或 SDK 支持范围。以下问题不妨碍先交付独立只读 reports，但限制对应能力：真实手续费来源及历史未知费用、双向 gross 的 Core 表达、实际 query window/缺行 coverage、position-only synthetic correction 对经济语义的影响、未决命令恢复与 bounded correlation 退役证明、实际交易所冻结分桶/commitment freshness、reported equity 已知口径差异。需要证据时只升级该能力，不推导额外 CTP 业务系统。明确不可表达时使用标准限制，不擅自改变费用、风险、身份、资金或生产交易权限。

本轮仅形成设计候选，未运行 Cargo、SDK、Redis 或柜台测试；未修改生产代码。下一步为切片 1 的具体字段/调用链与验收用例收敛，然后再替换实现。

## E1-A 实施记录：独立 granular reports

本提交将三个 granular 报告从四流 Coverage→Mass→filter 改为独立 ReportQuery/ReportBatch。Orders 使用原生 instrument selector；Trades/Positions 使用已绑定账户的独立查询再按请求范围过滤。复用既有 native query collector、pacing、scope、QueryGuard 和 Core-thread continuation。独立 position projection 仅由已支持 SHFE position rows 计算方向及 gross，明确 zero，不对缺行补零；不依赖冻结、opening details 或历史 trades。FillReport 仍只接受原始已持久化费用可证的真实 trade，未知新历史费用明确失败。OrderReport 不要求 Core 累计成交量/状态匹配，仍保留身份和已验证 native order 条件，avg_px 与缺失最后成交时间不伪造（原 order_report 映射未改变）。未证明历史窗口不支持。空 targeted fill 保守返回 Err（无法证明目标 order 在原生历史覆盖内），不据此关闭未决订单；非定向账户/合约成功空结果仍按真实查询语义返回。新增原始手续费复用及 Core cumulative/status 差异可报告的独立 projection 断言。

暂保留原 mass startup/isolated DispatchBaseline 和私有 activity revision 门禁：需要验证真实 Core startup position-only correction、fill coverage、private callback 交叠及未绑定 local identity 后再切换；不将其作为最终架构。未开放交易。新增 worker request 和 position projection 回归断言，更新旧 bulk fixture；未执行 Cargo/SDK/真实柜台测试。E1 整体未完成，不能视为当前 HEAD 已验收。

## E1-B：公开只读 MassStatus 切换

锁定 [ExecutionManager::adjust_mass_status_fills](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L5485) 和 [reconcile_position_report_netting](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L4567) 确认 generate_missing_orders 可触发 position-only synthetic correction；requires_authoritative_fills 不全面覆盖该路径。公开只读 client 改为顺序收集 Orders/Trades/Positions，复用 ReportTask 和原生串行 owner（上游默认 mass helper 并发 try_join 不适合当前 capacity-1 handoff）。组合边界验证同交易日、真实 order/trade identity、累计量与实际 trade coverage，使用真实 trade 推导 avg_px/ts_last；不需要 PositionDetails 或 DispatchBaseline。独立报告不承担跨流完整性检查。原始费用政策、未知外部历史、缺行/未绑定身份和无法安全表达的 gross position 仍明确限制。暂保留 position gross 校验，原因是未验证 synthetic correction 的经济语义，不是最终报告匹配原则。已确认订单的前向非经济 status 差异不再要求预先匹配；冲突 terminal 状态保守失败。只读启动零 activity gate 仍保留至 E2 私有事件路由替换。隔离 dispatch profile 暂用旧四流 baseline 路径，仅迁移期测试，E2/E3 替换后删除。新增公开 mass worker 3-source fixture、实际 Core 消费幂等及取消状态差异断言；未运行 Cargo/SDK/Redis 或实盘。E1 代码路径切换完成到当前可表达范围，运行验收和限制仍开放。

## E2-A：原生命令回执和宿主未决提交契约

锁定 [CommandFailure](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/failure.rs) 与 [factory timeout hook](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/factories/client.rs#L103)。公开及隔离 factory 显式要求 RetainUnresolved，与 client hook 一致。SDK immediate code 非零仍保留 ambiguous，不凭此发终结事件；标准预发送错误与明确柜台拒绝仍分开。发现旧 cancel_rejected 是 order 级永久 flag，且 cancel attempt 从不释放，造成确定撤单拒绝后无法再次撤单。改为按 native request ID 保留已拒绝 attempt/错误码的 protocol witness；只有严格 echo 匹配的明确拒绝且相关事件成功交付（或已观察到订单终结）才释放 active cancel slot；迟到重复拒绝不影响新 attempt，矛盾证据明确失败，ResponseOk/Incomplete 不作为撤单成功或允许重试的依据。保留原始 request/venue/local selector，限定现有隔离容量，不用 TTL 释放未决命令。本次尚未解决完整外部/恢复订单路由、退役及物理库存解耦；生产 gate 不变，未执行 Cargo/SDK 测试。

新增 `cancel-retry` 双 SDK 隔离 LiveNode fixture：第一次 native action 明确拒绝；策略收到唯一 CancelRejected 后再次撤单；第二次 action 中重放第一次原始拒绝回执，最终真实 OrderCanceled。验证实际 native action 次数为 2、迟到回执次数为 1、Core 不重复接收拒绝、不重复提交订单。测试已接入现有 regression runner，未执行。

## E2-B：公开只读 private order report route 与 Core 外部归属

锁定 [adapter guide tracked/external route](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L1529)、[runtime materialize_external_order](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/engine/mod.rs#L1472) 和 [startup external registration](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/mod.rs#L1080)。runtime register_external_order 在 initialized order/venue index 已入 Cache 但 Accepted 未应用时调用，不能要求此时 order.account_id/venue_order_id 已赋值。以真实 Core venue index、source client、order identity 验证，允许字段暂缺；不把注册当作全局 recovery ACK。

公开只读路径在 mass 成功组合后交接 definitions + 已确认 active OrderContext，使用同代有限职责的共享 ReportRoutes（不是第二 OMS/库存/全历史 baseline）。私有 Order 回报转标准 OrderStatusReport；未绑定且当前 scope 可证时保留 venue identity，Core 自行创建/归属；已注册订单复用 Core context；terminal 非经济回报交付后释放活跃关联。私有回报在 query pacing/collection 和 idle loop 使用同一报告路由。启动之前仍不消费未知归属事实；activation notification 处理保留回报与启动交接的竞态。公开 client 没有本地提交路径，不开放任何交易。当前仅支持已验证的零成交非经济状态回报；无可信原始费用/归属的私有 Trade 或含成交的 Order 明确失败，不伪造 FillReport。新合约定义缺失时失败，不猜 RawSymbol；账户报告刷新仍用原 reported mapping。已激活私有路由的 transport/error 不自动重开并假装连续，标准恢复未完成前退出，E4 再统一生命周期。隔离 tracked dispatch 仍为迁移期旧路径，待 E2/C、E3 收敛。未运行 Cargo/SDK/Redis/实盘验证。

E2-B 补充：无 Result 的 external registration hook 发生真实身份冲突时标记当前 route fault，通知 serialized worker 退出，而不是静默降级为无归属报告。新增真实 ExecutionEngine runtime 消费测试：外部 Accepted report → Core 创建并调用注册 → 后续 Canceled report 带 Core client_order_id → 重复 terminal report 通过 venue index 幂等；跨代、跨日及未知费用 trade 负例不得发布虚假经济事件。测试已编码、未运行。

## E2-C：Tracked 与终结回执分离

隔离 dispatch 将活跃 Tracked 与 TerminalReceipt 分开。终结后不再保留 instrument clone，不再允许 receipt 修改库存或生成 typed events；真实终结/已发布累计成交覆盖后退役活跃关联。当前日启动历史的已终结订单不再要求从 Core 重建 submit intent，仅活跃本地订单需验证原始命令语义；保留原生 identity/terms/trade witnesses 和命令 echo，重复/已覆盖回报走 Suppressed，矛盾或新经济事实明确要求标准 reconciliation。终结容量与活跃容量独立，尚无已验证 replay horizon，故不采用 TTL 误删。隔离路径的四流物理基线仍存在，不能声明已消除。未运行测试。

## E2-D：统一私有回报分流及库存有效性隔离

锁定上游 adapter guide 的 Tracked/External/Recovered/Suppressed 契约。所有 isolated SDK query/idle 回报使用 observe_routed：真实本地或 venue 绑定、已终结 receipt、待确认 submit 的可能关联进入本地 owner（仅 exact venue binding 才交付成交）；未知且无冲突的 venue 事实走同一个 ReportRoutes。启动仅零成交外部开仓工作单可跳过本地 intent/Tracked 重建，由 Core 注册。独立 scoped query 不再因为同合约的无关外部订单而失败。ReportRoutes 接收真实累计状态，requires_authoritative_fills 由 Core 决定待成交转移；已覆盖成交按 native snapshot + 标准 FillReport 证据去重；新外部开仓成交只有独立已证原始费用时可生成 FillReport（当前唯一 oracle 是隔离 fixture，公开路径不估算费）。外部 close / 无原始费 / 冲突 terminal 经济增量保守失败，等待真实语义证据；不使用 typed fill 绕过标准外部报告。已激活 routes 注册冲突 fail closed。

物理有效性与 route readiness 分开：未覆盖外部活动或 bucket delta 失败使 inventory_valid=false，发布未知可用量，拒绝新提交，不阻断已经拥有身份的真实 fill/cancel/reject 回报，也不阻断已关联撤单。dedup/cumulative witness 仅在事件 enqueue 成功后提交；发送失败仍结束当前代，不宣称 Core 已应用。E3 负责重新建立 physical evidence 及独立刷新；旧 isolated startup 四流门禁仍是临时验收边界。终结 receipt/已覆盖 replay witness 均有独立容量上限，未证安全退役周期不进行 TTL 删除。未运行 Cargo/SDK 测试。

E2 native/physical handoff 收敛：删除 DispatchBaseline 混合对象，改为 NativeRouteSeed（仅 native attribution/replay evidence）与独立 PhysicalInventory。原四流证据在隔离 fixture 仅用于既有经济校验和 OrderRef allocator 初始化，E3 再解除物理采集依赖。前向 terminal status 无需 Core 预先匹配；原始 intent 只用于活跃命令。未运行测试。

E2 Recovered：terminal receipt 之后的新 trade identity 通过标准 FillReport（非 typed lifecycle event）交付，验证原始 native selector/terms，保留 Core client identity；原始费用只来自现有独立 fixture oracle，外部/恢复 close 尚需明确经济表达，缺费不伪造。重复 trade 证据抑制，已知本地 trade 不得以不同 venue identity 成为 external。零成交外部 opening status 不无故使 physical inventory 失效。

E2 pending submit query：标准 task / QueryOrder 均支持 native owner 当前代尚存的 ClientOrderId→完整 FrontID/SessionID/OrderRef 证据，账户/合约/原始 selector 精确校验；不通过价格等猜测，不对空查询返回 None（上游会当 complete absence），不构造 venue ID。收集只绑定真实 native selector，不宣称 Core 已应用；query-bound acceptance/cancel 后续使用 idempotent status report，避免重复 typed lifecycle，真实 Trade 仍按已关联 typed events。未证持久化 local selector 的重启 pending 保留 unresolved；不创建文件账本。自动 open-check capability 暂保留 false 至本地测试通过。未执行测试。

新增 `insert-unknown-query` 双 SDK LiveNode fixture：SDK 返回 -1、无 Insert reply/OnRtnOrder，真实 scoped query 返回同价同量但不同 local/venue 的干扰订单及原始工作单；按 exact native selector 交付标准报告，Core 接受后策略撤单，验证一次原生 insert、一次 query、一次 action，无盲目重试。新增 recovered late fill oracle/未知费/重复证据断言。测试已编码未执行。

E2 最终路由收敛：report-owned 原生订单 selector/terms 与有原始费用的 trade-before-order 持有证据均有容量上限；先送真实 OrderStatusReport 再送 FillReport，防止 Core fill-only recovery 创造不符合 CTP 原始限价单语义的 Market order。保留 report-owned 终结 identity（只用于标准 report attribution，不是活跃 command context）；tracked terminal raw symbol/交易日校验，pending 查询不得回退已交付真实事实。新增先成交后订单的隔离 report ordering 断言。未知费仍是明确不可表达，不默认为零；测试未运行。


## E2 continuation — 2026-12-12

Implementation batch through `4b06b3566c3393c97621b8093e9d822914bba4f6` and this follow-up: active/terminal native attribution separation; standard report routes for external and recovered facts; independent physical validity; NativeRouteSeed and PhysicalInventory handoffs instead of DispatchBaseline; generation-local pending selector queries; native order-before-fill report ordering, bounded exact replay witnesses, and original-fee-only recovered fills. Core reconciliation initialization distinguishes restored report-owned orders from local submits, including strategy-claimed external orders. Held external trades preserve arrival order and submit preparation supplies instrument definitions to the report route.

New fixture scenarios/assertions: cancel retry with late rejection, ambiguous submit resolved by exact original native selector despite same-terms distractor, external Core registration and late report routing, recovered fee evidence and replay, order-before-fill ingress. All changes are **uncompiled/unexecuted** in this session. No PASS claim. Public execution remains read-only; isolated SDK send permissions unchanged. No Core, ctp2rs, Data, Calendar, Provider, settlement or persistence changes.

E2 remains incomplete as an acceptance gate: external-order cancellation is not yet implemented by the isolated native command owner; automatic status-query capability remains disabled pending verification; cross-generation unresolved submit identity needs actual Core recovery evidence; report/typed trade identity conflict handling and external economic history/close representation require additional verification. Original commissions are not fabricated. E3 still owns physical projection/bootstrap refactoring, including removal of the remaining isolated four-stream gate. Do not start production acceptance on this checkpoint.

Validation: local locked Cargo tests for each SDK feature and full offline regression, including the newly authored scenarios. No live or simulated front access authorized by this checkpoint.

E2 外部撤单：report-owned order 保留完整 scoped InvestorRow（含原始 padded OrderSysID），Core 已注册身份与最新 native working status 校验后沿同一 TraderSession 原生 cancel；不重建 SubmitIntent、不改为 Tracked。单独 action request echo 关联、未决不重发、明确拒绝后可再次撤单、原生 terminal report 而非 action success 确认结果。生产仍 read-only；仅已有隔离 SDK profile 可发送。未执行测试。

E2 跨路由成交身份：serialized owner 在进入 typed/held 路由前检查报告已交付/held trade identity，已有本地 trade_owner 不允许转外部，local held 重复/冲突在交付前验证，原生 Order 释放 held 之前再次核对报告 claim。未证 route migration 不猜归属，交由标准 reconciliation。新增 external-cancel-retry startup Core claim → 两次 action、第一次明确拒绝和迟到重复 → 第二次 terminal report 测试，预期 0 insert / 2 actions；原始 raw selector、跨日和 terminal cancel admission 负例。尚未运行。

## E2 route completion candidate — 2026-12-12

Through e63ca77 and this follow-up, external cancellation uses the complete account-scoped native order observation (including the raw padded OrderSysID), the actual Core venue/client indexes and owner context, and a separate request-echo attempt witness. A definitive rejection permits another action; a successful action response does not prove terminal order state. The terminal order observation goes through the standard report path. The new external-cancel-retry LiveNode fixture claims a venue-created order via Core, sends zero inserts and two actions, and tests delayed duplicate action rejection. Bidirectional live/report/held trade identity checks reject conflicting ownership before economic event publication; unproven route migrations require reconciliation rather than guessing. Selector/terminal/foreign identity tests and restart-pending negative assertions are encoded. No new production send authorization.

E2 implementation scope has a **conditional exit**: local same-generation pending query, report-owned cancel, tracked/recovered/external/suppressed routing are encoded. Cross-process unresolved submit with no Core venue binding and no retained native local selector cannot be safely attributed under the locked standard read-only CacheView and order-event contract. Preserve Submitted/unresolved and fail startup reconciliation where identity coverage is incomplete; no new insert, no rejection from absence, no terms matching, no separate durable identity ledger. Already confirmed Core venue indexes are restorable. E4 must handle connection generation and standard re-reconciliation; crash-window automatic identity recovery is explicitly unsupported absent authoritative identity evidence. Automatic periodic missing-order query capability remains conservatively disabled pending dual-SDK execution evidence. Existing four-stream isolated physical gate is still E3 work. Unknown historical commission and externally originated close allocation remain representability constraints; not solved by routing. No Cargo, SDK, Redis or live runs here. E2 code changes do not constitute acceptance. Local full offline regression and both SDK families remain mandatory.

## E3-A：物理平仓约束与标准报告彻底分离

实际锁定上游 RiskEngine（crates/risk/src/engine/mod.rs:602-628, 721-762）已通过 Core position/side/reduce_only 判断减仓风险；adapter 保留 Core order handoff 的剩余量聚合约束，未创建策略持仓。物理投影仅使用当前 PositionDate/TodayPosition/Position 和相应 LongFrozen/ShortFrozen，四桶按账户/合约/方向。初始化的有效承诺来自 F，不是 F+活动订单；只有同一采集窗口的 working close leaves 与 F 可证明一致时才允许后续精确增量 release/fill。匹配失败意味着 physical projection unknown，不是 PositionStatusReport 无效。历史 Trade 与 PositionDetail 不参与 physical seed；SDK 启动采集停止请求 PositionDetail，原生诊断接口保留。MassStatus position report 直接由原生 position rows 产生，独立 projection 失败不阻断报告或 native route handoff。未知物理可平量只拒绝 close，非减仓 opening 继续受 Core 风控、原生身份、未决成交和手续费等独立门禁；不把 physical invalid 扩展为全局命令不可用。新增无交易/开仓明细历史的物理 seed、冻结大于 Q、冻结/working leaves mismatch 负例。尚未编译或运行；当前只支持既有 SHFE 隔离命令语义。E3-B 处理独立有效性/刷新和实时 availability，E4 生命周期。

## E3-B：独立物理投影重新取得有效性

在现有 serialized native worker 的 query pacing 上加入失效投影刷新，不创建定时任务/账本。只有当前代次、同 trading day、无 held trade、无 unbound submit、无未决 cancel 且无 query acceptance pending 的情况下才收集 Position + Order 两种事实；两次查询前后 activity revision 一致仅证明本地观察窗口，非远端原子快照。实际 active local orders 必须有同一完整原生 selector/terms 与完全相等的已交付累计成交，terminal receipts 的终结状态与累计成交必须匹配；否则不 rebase（防止 late callback 重扣/重加）。按真实 broker Q/F 和 working leaves 校验，复用 report route definitions（worker 无 Core Cache），只替换四桶 physical projection，不改 Core orders/positions 或 route evidence。保留旧发布 contract scope，覆盖已归零的合约；失败保持 unknown，新 activity 后才允许再次尝试，不循环重试同一失败证据。账户刷新和命令优先。测试只编码未运行；尚需 dual SDK native rebase fixture，跨日失效及作用域细化留 E3/E4。额外修正 E1 mock raw native selector、GenerateFillReports 构造参数和 test-only diagnostic field，非通过声明。

E3-C verification candidate: r3-physical-refresh uses the real LiveNode and recovered original Core order/position; startup native Q=1/F=1 without working close makes physical unavailable while standard reports reconcile. Next paced position/order query returns Q=1/F=0; strategy consumes normal cached CloseAvailability and submits one CloseToday only after valid data, then observes flat inventory. Fixture rejects any PositionDetail request and any send before physical revalidation; expects exactly one startup trade query and one independent physical refresh, no history query in rebase. Report-owned held trades/unresolved native actions also defer physical rebase. All tests authored only; not run. Account-wide invalidation and the lack of independently verified remote atomicity remain explicit conservative limitations. No production send change. E3 code candidate (not accepted), E4 lifecycle next after local/offline gate as agreed.

## E4-A：Trader lifecycle 按当前 native generation 统一

基于 E3 HEAD 9375657。锁定上游 [LiveNode startup reconciliation](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/mod.rs#L944-L1097) 与 [adapter reconnect/task contract](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L2224-L2299)：连接成功不是 Core reconciliation ACK；同日/跨日统一以真实 generation/day 证据处理。一个 serialized worker 持有 TraderSession，TaskGroup/NativeFrontSlot 仍独立保证 bounded drain/Release。连接代次单调分配，0 仅为 disconnected，不重用旧 epoch，移除首代次硬编码。重复 connect 只有真实 transport/account readiness 且 worker admission 仍在时成功；正在重连返回明确未连接，而不创建并行 SDK handle。未激活报告且无隔离 command owner 的只读重连重新 bind account 并通过标准 AccountState 发布，然后声明 transport connected；不自动打开执行路由。失去已激活执行路由仍结束当前 worker，标准上游 startup reconciliation 未重新运行之前不得冒充恢复。启动前 private callback 保留在 SDK bounded queue，只有 route/isolated native seed 安装后消费；explicit AccountState/独立 report 不因尚无物理/command seed 而结束 worker。连接代次溢出拒绝。仍不开放 production send，未执行测试。

E4-B lifecycle test candidate: dual SDK fixture exercises two actual native Trader handles in separate same-day/cross-day cases. Pre-activation cut -> native Release with late callbacks -> account rebind and changed funds/day AccountState -> standard initial MassStatus from new generation; old completed report continuation fails, repeated connect during retry fails, repeated healthy connect is idempotent. Activated-route cut -> worker terminates, no third native session, no late Release callback publication, bounded drain returns original failure. Exactly two native authentications/releases, zero inserts/actions. Independent scoped order and account queries before isolated route installation no longer depend on Dispatch readiness. Test encoded, not executed; no production/simulated broker contacted.

E4-C activation/loss fence: generation invalidation precedes worker inspection of route installation. Under the same ReportRoutes lock, activation validates current nonzero generation and native initial evidence; a stale continuation cannot install an old route after transport replacement. Successful activation followed by loss ends the worker rather than reopening an already activated route. Public mass finalization verifies transport/generation after activation. Negative stale-epoch activation assertion authored, not run.

E4-D mass collection generation fence: every standard Orders/Trades/Positions batch now receives the initiating native generation explicitly. An expired or zero epoch is rejected before task admission, and the worker/continuation retain their existing generation checks. A replacement transport requires a new mass rather than continuing an old collection. Same-day/cross-day lifecycle fixture adds stale and zero generation admission assertions. Changes 1606d7c and 6d4441f authored, not compiled or executed. No production permission change.

## E4-E / E5-A — lifecycle fence and obsolete runtime coverage removal

Scoped pending/confirmed order report preparation now verifies the captured generation after acquiring native health, and finish checks the same epoch, transport and revision both before and after Core projection. A completed targeted report from an expired generation must fail. The former WorkerRequest::Coverage runtime branch had no caller in the inspected execution client or its fixture modules; standard granular reports and independent position/order physical refresh remain the runtime paths. Removed the runtime bundled collector and retained only the isolated startup native collection (also used by the historical test-only identity fixture). The boolean request is still explicitly startup-only. The isolated startup projection still has stricter matched-history semantics than the public mass composition; do not claim it is a unified runtime report path. The legacy file-backed identity fixture is test-only and remains until equivalent standard-client native failure/no-resend evidence is executed; it is not a production identity store. No production gate, fee policy, Data, Calendar, Provider, Core or SDK ABI changes. Commits 3e129fe, 8542bb5, 49f7e1b, f9ba020. Static source inspection only; repository-wide connector code search returned no indexed matches even for known symbols. Cargo/dual SDK and full acceptance remain unrun. E4 candidate, E5 partial; the remaining startup projection consolidation and test-only legacy retirement are not accepted or deleted by this change.

## E5-B — single startup report projection and legacy retirement evidence

Public three-query MassStatus and isolated native startup coverage now use the same borrowed-row compose_mass_rows implementation (b9b1ab8); scoped identity, actual trade quantity/price/time coverage, original fees, missing current-day history and the temporary gross-position representability guard are shared. The separate already-matched Core order/fill projection has been removed. NativeRouteSeed still independently checks exact native identity/terms and covered economic evidence before admitting isolated commands; no Core apply acknowledgement is inferred. A forward cancellation scenario compares both projections (b476265), and the unused intermediate validated-trade allocation is removed (c9fb83e). No additional report policy or production send permission. Static source changes only, not compiled or executed.

Legacy retirement review: actual tests/regression/run-native-command-fixture.py invokes nine legacy native scenarios and the standard LiveNode cases. Seven legacy scenario names have standard counterparts (success, insert-error, insert-rejected, insert-unknown-no-reply, insert-unknown-accepted, cancel-error, insert-accepted-no-response), but equivalent executed assertions remain to be proven. cancel-unknown and insert-conflicting-reply currently lack standard LiveNode counterparts. Keep the test-only legacy fixture and its native protocol evidence until the missing replacements are implemented and both SDK families pass; its obsolete disk-store unit assertions are not current production requirements. This is not a request to reintroduce a durable identity ledger. Current standalone startup native seed/collection remains needed for command association and is distinct from report projection. Full offline acceptance: git pull --ff-only origin main; bash test.sh --full (headers auto-discovered or explicit overrides). Record exact HEAD, top-level status.tsv, nested Trader/native results and Redis DEFERRED status. Repository-wide search/compilation were not available; no online broker contacted. E5 not yet accepted.

## E5-C — standard LiveNode uncertainty fixtures

Added standard LiveNode candidates for cancel-unknown and insert-conflicting-reply, reusing the same loopback SDK fixture (5994597, 9572771, 95bd0d4). The former waits for a distinct reported AccountState observed by the native handle after an ambiguous action, not an artificial sleep or assumed cancellation acknowledgement; it asserts PendingCancel, existing venue identity, no fill or terminal/rejection event. The latter waits for the invalidated CloseAvailability from the actual native routing fault, rather than stopping on pre-send Submitted; shutdown must preserve an unresolved Submitted order with no venue binding, acceptance, rejection or fill. Native entry counters increment before fixture guards (a93ad7b, 841e302); the standard runner requires exactly one insert and respectively one/zero action calls, as well as native release. Both scenarios are wired into the existing dual-SDK offline runner. All nine legacy native scenario names now have standard counterparts, not nine verified equivalences. The test-only file identity fixture and existing legacy assertions remain until the replacement tests actually pass and their remaining protocol-specific assertions are mapped or retained in native tests. No production behavior, fees, dependency pins or Core changes in E5-C. No Cargo, SDK, Redis or live runs performed; full local offline regression and final legacy deletion remain gated. Do not treat an EXIT_0 alone as production acceptance.

## E5-D — final static architecture review and local acceptance handoff

Reviewed the current public factory/config, ExecutionClient lifecycle and command/report entry points, worker/query/physical branches, report routing, native route seed, intent, account projection boundaries, locked Nautilus contract study and the repository's design principles. Public factory has no isolated DispatchProfile constructor; the offline constructor is cfg(test, unix). Core remains sole owner of standard account/order/position/persistence. No new business state machine or ledger. Retained native identity, bounded dedup witnesses and four physical buckets have actual protocol/availability consumers; their present capacity bounds and exact startup seed conditions are provisional limits, not general production semantics. Source fixes: remove the redundant CoverageRequest.initial flag and enforce isolated startup admission in the worker; verify current generation again before physical rebase (bb1ef46, 4a783aa); correct transient intent documentation (615e933). README (5953d3f) and authoritative implementation §13.23 (a7e23f2) now describe the current candidate and supersede stale historical descriptions.

Concentrated acceptance is the next gate, not additional speculative implementation: run git pull --ff-only origin main and bash test.sh --full locally; inspect actual dual ABI/no SDK/standard Core and native fixture results, nested Redis status, MD/Provider/Data/calendar/replay/performance evidence, then retire the test-only legacy identity module and its exclusive helpers after replacement coverage passes; rerun the same full suite on the cleanup revision. This static review was scoped to the accessible source paths, not a complete repository-wide compiler or dead-code proof. No Cargo/SDK/Redis tests or broker contact were performed, no upstream Core, data/calendar/provider, fee policy or production permission changed. E5-D source/document candidate is ready for local verification; E5 acceptance and legacy deletion remain open.

## E5-E — legacy fixture retirement and final regression gate (2026-12-12)

Owner reported all four focused CTP/OpenCTP trader-empty and trader-rates probes PASS after fd1ca18/dd78ca6, with successful startup, active route loss propagation, continuing MD and native release. Combined with the 97dd8d3 execution-account results, every one of the 17 executed cases has a successful observation; these are two revisions, not one full-run receipt. The nine standard command replacements and dual-SDK Redis Core persistence passed before retirement. Removed the test-only legacy_identity_fixture.rs and its tests (20f71e0, 92eacee), removed module declaration (26928c6), and retained independent SDK protocol diagnostics in execution/tests/native_protocol.rs (18c8900, 6192b77) with updated runner (3de9c9a). The nine direct protocol cases still check monotonic reference allocation, one send per initial diagnostic cut, callback correlation and ambiguity, raw cancellation selectors, private revision and exact batch retirement. Removed obsolete file locking, record persistence and binding tests; no synthetic economic ledger/cache in the diagnostic. Standard LiveNode and Redis tests remain unchanged. No on-disk deployment records deleted or migrated. Production send gate, runtime logic, Core, dependencies, Data, Calendar and Provider unchanged; only comments updated in native helpers. The eighteen historical deferred rows remain explicit unverified coverage, not green results. Final cleanup revision requires bash test.sh --full locally and review of performance tails, warnings and nested evidence before E5 acceptance. No Rust compiler or SDK execution in this connector session; reviewed accessible source references, not a repository-wide compiled dead-code proof.
