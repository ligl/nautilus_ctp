# CTP Adapter 重写范围复审与路线评估（2026-12-12）

审查基线 `7c17656dcda35ba7f673a2ed17b1bb95d14a0397`，Nautilus pin `663695d39621a249858e2e05c64b1e2035d5b803`。在四轮 [Nautilus 契约研读](nautilus-adapter-contract-study.md) 后，重新核对当前模块、入口、依赖、实际代码及 Data/Trader 历史验收记录。本文为建议的重构范围和实施门槛，非已批准的具体编码设计、运行验收或生产开放声明；不替代 AGENTS、领域原则与现行 §13.22。此次静态审查没有执行 Cargo、SDK、Redis 或真实柜台测试。

## 1. 结论：保留项目基础，对 Execution 核心实施模块级替换

不建议全仓重写；也不建议 NC-01–10 按原有架构逐项补丁。现有 Execution 核心中，报告、全量 native coverage、物理库存、历史 tracked 与 startup gate 形成同一个错误的依赖闭环。以统一的标准消费者契约重新设计这些模块，在原 crate、原公开 factory/config、原依赖 pin 下按纵向能力切换实现。必要公共接口变更必须单独论证，不另建 v2 crate、第二套长期 runtime 或 OMS。旧实现仅用于证据和短期迁移；切换后删除无消费者路径，不保留 permanent legacy fallback。

## 2. 路线比较

| 方案 | 收益 | 代价/风险 | 裁定 |
| --- | --- | --- | --- |
| 全仓重写 | 统一从零设计 | 丢弃已验证的 ABI/FFI、native callback/release、Data/Calendar、回放和性能证据；重新引入真实市场边界错误；验收面无关扩大 | 不采用 |
| 原架构增量修补 | 初期 diff 小，容易保留既有 fixture | 全量 coverage 和 matched-state gate 仍为中心，新增报告/外部回报/重连会产生更多条件；可能通过旧测试而未实现 Core 差异处理 | 不采用为主线；独立已证小缺陷可直接修 |
| 核心模块替换 | 将标准报告、私有事件路由、native constraint、session 分开；保留已验证底座与公开消费边界 | 需要同时重做部分相互依赖的执行接口与 fixture，不能保证一次 cargo test 即通过 | 建议采用 |

选择基于职责与证据，不以文件体积或代码行数为重写标准。当前 public factory 仍构造只读 execution；大部分新恢复/send 路径只在隔离 profile 中可达。这给核心替换提供了较低的对外行为迁移风险，但不意味着可放松原生身份、费用、风控和资源安全。

## 3. 当前边界与保留裁定

| 模块 | 实际依据 | 建议 |
| --- | --- | --- |
| common / calendar | lib.rs 在无 SDK 下提供 calendar/common/close；真实市场窗口服务数据归属 | 原样保留，除已证缺陷；不做结算 scheduler |
| ctp_api/native.rs、callback.rs、protocol.rs、md.rs | native release lease、ABI 双 feature、callback queue、SDK 连接/订阅职责明确；§10 研读确认与 TaskGroup 不重复 | 主体保留，不从零实现 FFI |
| ctp_api/trader/query.rs、snapshot.rs、commands.rs、order_ref.rs、rates.rs | [src/ctp_api/trader.rs:1230](https://github.com/ligl/nautilus_ctp/blob/7c17656dcda35ba7f673a2ed17b1bb95d14a0397/src/ctp_api/trader.rs#L1230) 统一原生 collector，scope/request/last；[src/ctp_api/trader/commands.rs:60](https://github.com/ligl/nautilus_ctp/blob/7c17656dcda35ba7f673a2ed17b1bb95d14a0397/src/ctp_api/trader/commands.rs#L60) 明确 wire encoding；原始 OrderSysID/FrontID/SessionID 属外部事实 | 复用原生原语；调整跨域聚合 API、保留 scoped rows。现有限制（SHFE、LIMIT/DAY、offset、费用）不能直接推广到所有市场 |
| provider.rs / data.rs / data/* | [src/data.rs:308](https://github.com/ligl/nautilus_ctp/blob/7c17656dcda35ba7f673a2ed17b1bb95d14a0397/src/data.rs#L308) bootstrap，[src/data.rs:106](https://github.com/ligl/nautilus_ctp/blob/7c17656dcda35ba7f673a2ed17b1bb95d14a0397/src/data.rs#L106) 合并多标准需求为一个 native subscription，[src/data/bars.rs:722](https://github.com/ligl/nautilus_ctp/blob/7c17656dcda35ba7f673a2ed17b1bb95d14a0397/src/data/bars.rs#L722) publication cutoff/ts_init，replay 复用 ActiveMarket | 保留数据语义与热路径；修复 repeated connect readiness 等实证契约缺陷，不因 Trader 改造重写数据模块 |
| execution/account.rs | [src/execution/account.rs:70](https://github.com/ligl/nautilus_ctp/blob/7c17656dcda35ba7f673a2ed17b1bb95d14a0397/src/execution/account.rs#L70) free/locked/total 映射；transient projection，不是账户 ledger | 保留 approved reported account 映射与 raw facts；账户刷新/重连交付与 Dispatch 解耦；资金口径继续按已批准证据边界 |
| close.rs | [src/close.rs:52](https://github.com/ligl/nautilus_ctp/blob/7c17656dcda35ba7f673a2ed17b1bb95d14a0397/src/close.rs#L52) account+instrument scope、unknown 与 zero 不同；纯 allocate_close，不建立子订单 OMS | 保留公开契约与 pure allocation；逻辑/物理可平量来源需在 Core 消费测试中验证 |
| execution/intent.rs | [src/execution/intent.rs:32](https://github.com/ligl/nautilus_ctp/blob/7c17656dcda35ba7f673a2ed17b1bb95d14a0397/src/execution/intent.rs#L32) explicit offset，原始 Core order/route/lot checks | 保留可复用的原生指令转换、约束检查；剥离为匹配式历史 recovery 而设的 admission coupling；逻辑 scope 与标准 order 支持范围按实际 Core 风险路径重审 |
| execution.rs / session.rs | 见 §4 | 重新组织标准 port 与 native worker lifecycle，保留 TaskGroup、bounded handoff、native owner、明确未发/未知结果 |
| reconciliation.rs / dispatch.rs | 见 §4 | 重新设计并模块级替换，而非在全历史 matched baseline 上继续扩展 |
| inventory.rs | [src/execution/inventory.rs:175](https://github.com/ligl/nautilus_ctp/blob/7c17656dcda35ba7f673a2ed17b1bb95d14a0397/src/execution/inventory.rs#L175) 全四流一致性验证和投影；四个物理 bucket 有真实需求 | 保留最小数量守恒和 checked arithmetic，重做 evidence/更新与有效性边界；不承担标准 PositionReport 或 Core 持仓恢复 |

历史证据：data-acceptance.md:265–283 记载 `ef1becd` 双 ABI MD recovery 11/11 EXIT_0，DEVELOPMENT_ACCEPTED 非 PRODUCTION_CERTIFIED；此前 WH6/JoinQuant/回放/soak 与 S 性能审查具有独立价值。真实独立前置、多产品及部署延迟仍开放。trader-checkpoint.md:270–276 记载旧 revision 双 SDK 各469 passed/9 ignored、no SDK 46 passed/1 ignored；后续非空恢复和 Redis fixture 未完成本机运行。不能将当前 HEAD 视为这些历史命令已通过；新架构必须重新验证保留模块边界。

## 4. 为什么不是继续修补

- [src/execution.rs:188](https://github.com/ligl/nautilus_ctp/blob/7c17656dcda35ba7f673a2ed17b1bb95d14a0397/src/execution.rs#L188) bulk reports 使用 ExecutionReportTask 的正确线程边界，却统一采集 Coverage、构造 MassStatus 后筛选。[src/ctp_api/trader.rs:1111](https://github.com/ligl/nautilus_ctp/blob/7c17656dcda35ba7f673a2ed17b1bb95d14a0397/src/ctp_api/trader.rs#L1111) 每次无条件串行采集 positions/orders/trades/details。标准 report 本身被不相关原生事实阻塞。
- [src/execution/reconciliation.rs:51](https://github.com/ligl/nautilus_ctp/blob/7c17656dcda35ba7f673a2ed17b1bb95d14a0397/src/execution/reconciliation.rs#L51) project_mass_status 同时产出 mass 和 physical baseline；已知 Order 必须 filled_qty 相等，历史 fill 必须在 Core，未知外部订单只能无成交 accepted open；[src/execution/reconciliation.rs:371](https://github.com/ligl/nautilus_ctp/blob/7c17656dcda35ba7f673a2ed17b1bb95d14a0397/src/execution/reconciliation.rs#L371) 要求 Core gross 和 active order 已覆盖。Core 明明随后才对账（[crates/live/src/node/mod.rs:1029](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/mod.rs#L1029)）。此流程是一致性断言，不是允许真实差异进入 Reconciliation 的通用 report producer。
- [src/execution.rs:526](https://github.com/ligl/nautilus_ctp/blob/7c17656dcda35ba7f673a2ed17b1bb95d14a0397/src/execution.rs#L526) 在返回 mass 前准备/install baseline；[src/execution/dispatch.rs:255](https://github.com/ligl/nautilus_ctp/blob/7c17656dcda35ba7f673a2ed17b1bb95d14a0397/src/execution/dispatch.rs#L255) 将所有 query order 重新转换为已归属 Core history，[src/execution/dispatch.rs:402](https://github.com/ligl/nautilus_ctp/blob/7c17656dcda35ba7f673a2ed17b1bb95d14a0397/src/execution/dispatch.rs#L402) 安装全部 native indexes 和物理库存。当前没有通用 upstream post-reconciliation ACK，不能用自行设计的 install 协议补一个想象的 Core hook。
- [src/execution/dispatch.rs:347](https://github.com/ligl/nautilus_ctp/blob/7c17656dcda35ba7f673a2ed17b1bb95d14a0397/src/execution/dispatch.rs#L347) active OrderContext、native correlation 和累积量有必要用途，但历史全部长期保留（4096 orders cap），[src/execution/dispatch.rs:638](https://github.com/ligl/nautilus_ctp/blob/7c17656dcda35ba7f673a2ed17b1bb95d14a0397/src/execution/dispatch.rs#L638) 未绑定私有 order 直接失败，缺 external/recovered route。[docs/developer_guide/adapters.md:1529](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L1529) 的 active tracked / external / recovered / suppressed 契约才是设计起点。
- [src/execution/inventory.rs:175](https://github.com/ligl/nautilus_ctp/blob/7c17656dcda35ba7f673a2ed17b1bb95d14a0397/src/execution/inventory.rs#L175) 四流重建同时约束 standard position report；应让当前实际持仓事实直接映射 report，物理 close quantity、effective commitment 和未知 reservation 仅供其实际消费者。
- [src/execution/session.rs:252](https://github.com/ligl/nautilus_ctp/blob/7c17656dcda35ba7f673a2ed17b1bb95d14a0397/src/execution/session.rs#L252) 报告、命令、账户刷新、baseline/ready 与私有回报相互绑定；[src/execution/session.rs:458](https://github.com/ligl/nautilus_ctp/blob/7c17656dcda35ba7f673a2ed17b1bb95d14a0397/src/execution/session.rs#L458) reconnect account observation 被丢弃。readiness 是标准 lifecycle 契约而非完整业务恢复。
- [src/factories.rs:58](https://github.com/ligl/nautilus_ctp/blob/7c17656dcda35ba7f673a2ed17b1bb95d14a0397/src/factories.rs#L58) 缺 factory retention hook（[crates/common/src/factories/client.rs:103](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/factories/client.rs#L103)）；[src/data.rs:564](https://github.com/ligl/nautilus_ctp/blob/7c17656dcda35ba7f673a2ed17b1bb95d14a0397/src/data.rs#L564) MD 重复 connect 的 channel-liveness 同样非 readiness。独立修复这些缺陷无需重写全工程。

## 5. 新设计的依赖方向（概念边界，不先规定文件数量）

Nautilus requests/commands → ExecutionClient → 原生串行 session/query/command primitives → scoped native facts。

scoped facts → 独立标准 OrderStatusReport / FillReport / PositionStatusReport / AccountState 或 tracked typed events → Core；mass 是 standard reports 的组合，必要时 SDK pacing 要求串行，不以 mass 作为 granular report 前提。只用物理证据投影今昨/冻结及未反映承诺 → CloseAvailability 与相关 command admission。Core Cache/OrderContext、标准 register_external_order 为 native attribution 提供已有所有权；不以全量历史已匹配作为所有请求的前置条件。

Report producer 验证 facts/scope/representability，Core 决定 reconciliation 应用；native owner 负责真实命令相关性、资源生命周期、约束。物理库存可用性、账户报告、报告可用性、transport connected 分别判断。共享采集可以优化，但不重新绑定不相关失败。不要预设新增抽象、通用事件系统或第二份持久化状态；新状态必须有具体 consumer 及退出条件。

保留风险边界：未知历史 fee 无法构造必需 Money、双向 gross 与 no venue_position_id 的 Core 限制、实际查询 window、native 身份缺失、未决发送和 late fill 不能凭推断绕过；不承诺全 CTP 业务能力。必要时先交付明确可支持的纵向能力，不伪造 facts 或放开不安全交易。

## 6. 实施顺序与切换门禁（建议）

0. 基线：保留当前 Git revision 与历史测试原始证据，确认最新实现编译/测试尚未运行；无需新分支或备份代码目录。先冻结需要保留的外部 contracts 与测试含义，不要求先修齐所有即将删除的 legacy 候选。
1. 报告纵向切片：从实际 trait/caller 导出 query/projection boundary，拆 native order/trade/position collection，按需要使用辅助查询；分开 scope/coverage、fee/identity representability 与 Core application。用标准单笔/批量/窗口请求、无关 query failure、真实 order status difference、可表达缺 fill 和明确 PositionStatusReport 测试。先证明只读标准能力，保留当前 production gate。
2. 私有事件及命令切片：以 OrderContext 与标准 emitter、CommandFailure、external registration、tracked/external/recovered/suppressed 路由替换 Dispatch 核心；保留真实原生 command attempts/IDs、scope 和迟到/重复处理。对未知费用和历史不可表达明确限制，不能用状态清理掩盖重复经济事件。补 factory timeout retention，测试 admission/unknown outcomes、真实 typed events 和 reports。仅隔离 SDK fixture 执行。
3. 物理约束切片：证明 Core logical close/risk reservation 的具体缺口；最小 Native quantity/commitment projection 与 CloseAvailability/explicit allocation；验证多逻辑 Position 共用物理量、冻结不双扣、部分成交/撤单、跨通道 freshness。标准 report 不依赖此切片 readiness。可在设计阶段同时确定 1–3 的契约，按可编译验证的纵向切片切换，不把旧 baseline 作为长期兼容层。
4. 生命周期：统一 MD/Trader readiness、native session invalidation/reconnect、account observability、query cancellation/drain、shutdown unresolved。复用 TaskGroup 与 NativeFrontSlot。用同日/跨日/进程 restart/断线测试同一契约，不新增跨日业务恢复算法。
5. 清理与验收：删除旧 Coverage→Mass→filter、matched-history gate、DispatchBaseline 整历史安装等失去消费者的生产路径；是否保留 legacy fixture 仅按独立原生证据价值。旧匹配测试归为幂等/限制，不要求它们继续阻止正确差异处理。统一 test.sh --full，双 SDK/no SDK、标准 Core/DataTester/ExecTester 对应契约、真实运行证据和性能；真实柜台动作必须另获授权。文档明确支持范围、FAIL/DEFERRED/UNSUPPORTED，不提前宣称生产通过。

本次仅提交审查及范围建议，未修改生产代码、测试、依赖、公开接口或权限。具体设计须基于上述边界复核实际锁定上游及 native 事实，而不是从本文件概念模块名直接编码。
