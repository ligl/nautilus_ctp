# CTP Adapter 重构编码设计规范

**当前 Trader 覆盖性裁定（2026-12-10，最新 develop 复审）：** R0 静态终审完成，§13.13 为最新裁定；[§13 Trader 重构最终编码规范](#13-trader-重构最终编码规范2026-12-10r0-设计收敛) 是 Trader 后续实现唯一现行编码入口，取代旧 E/Batch、独立经济恢复及通用证明等相冲突候选；历史研究及证据保留。Data/Calendar/Provider 规范不变，真实交易门禁仍关闭。R0 后已完成旧架构清理 C（46376d7 本地回归通过），现处于 S 全工程收敛阶段；S 退出后才进入 §13.13 的 R1a。依赖未升级，真实交易门禁保持关闭。当前状态见 [C/S checkpoint](validation/design/ctp-trader-r1-checkpoint.md)。

日期：2026-12-07；修订：MD 源时间语义收敛

**当前覆盖性裁定（2026-12-07）：** [P4.3 后续 MD 源时间设计](validation/design/ctp-bar-publication-refactoring.md#27-source-freshness-and-transport-status-separation) 取代本文件历史阶段中保留 5s Source Freshness 门槛、逐合约 ctp-md-data / ctp-md-calendar Socket 状态的旧决定。保留历史研究证据，不把旧候选契约当作当前实现。HistoricalTest 仅保留原生实时 Bar 订阅禁入，不影响公共投影；实际消费者的时效性与执行风险契约独立。

**当前覆盖性裁定（2026-12-07，交易日历）：** Trading Calendar 为标准行情客户端的必选依赖，Live 与 Replay 的公共观察必须识别交易阶段，删除无日历兼容路径及 MAX_TRADE_SNAPSHOT_GAP。缺失交易所/品种拒绝配置或连接，Live 验证当前自然日，HistoricalTest/Replay 验证源时间。历史章节中无日历兼容及 TradeTick 60s 限制均已被取代；不改 Bar 独立覆盖、收线预算与旧合成测试专用 fixture。见 [§28](validation/design/ctp-bar-publication-refactoring.md#28-mandatory-trading-calendar-and-trade-projection)。

**当前覆盖性裁定（2026-12-07，回调队列）：** 删除 MAX_CALLBACK_QUEUE_AGE 5s 强制重连门槛。回调处理延迟不构成数据缺口；保留真实溢出、原生会话失效、Egress 容量及确认屏障、单调订阅边界与 Bar 截止。历史章节关于队列年龄触发失效的决定已被取代。见 [§29](validation/design/ctp-bar-publication-refactoring.md#29-callback-queue-latency-is-not-a-feed-gap)。

**当前覆盖性裁定（2026-12-07，源时间状态）：** 统一由 MarketObservationState::observe 完成时间域验证及水位提交；未通过时不得推进水位或交付标准行情。倒序旧帧无状态副作用；未来异常或日历域失败中断可信计量和各投影，不将无法归属的增量补发。已知休市与未知覆盖仍区分，独立价格/数量字段验证不影响已确认时间坐标。2s 未来偏差暂保留，不宣称其值已验证。见 [§30](validation/design/ctp-bar-publication-refactoring.md#30-validate-time-domain-before-committing-the-watermark)。

**当前覆盖性裁定（2026-12-07，源时钟与运行时钟）：** 删除 MAX_FUTURE_SKEW 公共准入门槛；取代上述暂定 2s 及未来偏差中断语义。保留源序水位与合约/日历域验证、原始时间字段、已证实的域错误中断。源序水位不是源真实性证明；运行时钟正确性是实时 Bar 定时前提，Bar 收线截止、FIFO 屏障和不可重开不变。见 [§32](validation/design/ctp-bar-publication-refactoring.md#32-source-order-and-runtime-clock-are-independent).

**当前覆盖性裁定（2026-12-07，Bar 跨阶段覆盖）：** 删除生产路径 MAX_SNAPSHOT_GAP 60s。压缩交易时间的端点衔接约束已经蕴含小于 2s 的差值；跨阶段正差仍须确切左收盘及既有竞价/相邻规则。零量差但金额未知在相邻阶段开盘可提供当前端点，不能证明跨休市父窗覆盖。旧非日历测试的 60s oracle 独立命名并仅测试编译。1s 端点 profile、Bar 收线及不可重开规则不在本次修改范围内。见 [§33](validation/design/ctp-bar-publication-refactoring.md#33-remove-the-production-snapshot-gap-budget)。

**当前覆盖性裁定（2026-12-07，左阶段端点）：** 取消生产 MAX_PHASE_EDGE_DISTANCE 1s 近尾替代；跨阶段同窗无可信零量额桥时须有精确左收盘坐标、既有右开盘 profile 与压缩交易时间衔接。后续竞价正差的左连续阶段 fallback 同样采用精确收盘坐标而非近尾时长，保留成交额验证。此为采样端点契约而非完整逐笔证明；同阶段最终窗口收线不要求末秒快照。右开盘首秒规则独立待审。历史非日历尾部 oracle 仅测试。见 [§34](validation/design/ctp-bar-publication-refactoring.md#34-close-coordinate-is-not-near-close-proximity)。

**当前覆盖性裁定（2026-12-07，无竞价相邻阶段正差）：** 精确左收盘、直接可信累计差、同业务日相邻连续阶段且无中间竞价时，不再以开盘首秒限制正差。各 Bar 订阅以自身已接纳的左端点及目标窗口覆盖右阶段起点为条件；跨窗口正差不可分配，已覆盖的跨休市父窗可接受其完整右前缀。保留未知金额零差、竞价、首次订阅及发布时间规则。见 [§35](validation/design/ctp-bar-publication-refactoring.md#35-positive-reopen-increments-belong-to-a-window-not-a-second)。

**当前覆盖性裁定（2026-12-07，已验证竞价后的零差）：** 已验证首场竞价成交且后续直接累计量额零差时，竞价 carry-in 与连续前缀覆盖不受开盘首秒限制。各 Bar 窗口只能接纳属于自身的竞价量；若首个连续观察落在后续窗口，不补发此前窗口，明确记入失效量，后续窗口可使用已证实的静默前缀。正增量转换和未知金额零差不放宽。见 [§36](validation/design/ctp-bar-publication-refactoring.md#36-verified-auction-zero-prefix)。

**当前覆盖性裁定（2026-12-07，已验证首场竞价后的正差）：** 直接可信正差与已验证竞价可由包含整个开盘前缀的 Bar 采样归属，不再以首秒限制该 Bar；不能推导正差在竞价与连续交易之间的真实分割。若落入后续窗口，竞价量记失效、正差记不可分配且当前窗失效。开盘前缀不能替代更早的日历窗口覆盖。TradeTick 原首秒 profile、后续竞价与未知金额零差不变。见 [§37](validation/design/ctp-bar-publication-refactoring.md#37-positive-auction-prefix-and-bar-attribution)。

**当前成交投影裁定（2026-12-07，TradeTick 相邻竞价/连续阶段）：** Snapshot-derived TradeTick 采样的是可信正差而非真实逐笔或阶段分割。直接相邻且同业务日的撮合/连续阶段不再受开盘首秒限制；仍要求直接可信计数、有效 LastPrice 和订阅基线。撮合本身的成交额验证、跨休市和跨日保护及所有 Bar 规则不变。见 [§38](validation/design/ctp-bar-publication-refactoring.md#38-tradetick-adjacent-auction-continuous-delta)。

**当前覆盖性裁定（2026-12-07，直接无竞价休市零差）：** 累计量为主计数，成交额缺失并非计数矛盾。保留已提供但被校验拒绝的金额端点标记；同业务日、直接可信零量差、相邻连续阶段且无中间竞价时，若两端无已识别金额矛盾，可证明静默并跨休市覆盖。已拒绝金额不可冒充缺失金额。竞价、跨休市非交易观察链、提前发布及其他窗口规则暂保持。见 [§39](validation/design/ctp-bar-publication-refactoring.md#39-missing-turnover-is-not-a-counter-conflict)。

**当前覆盖性裁定（2026-12-07，休市零差链）：** 最近有效成交额仅作为同业务日金额校验锚点，缺失或拒绝的金额不抹去该锚点；直接金额差仍只由相邻有效金额计算。相邻无竞价连续阶段之间的休市观察链，每段须为可信零量差且两端无已识别金额矛盾；缺失金额本身不打断链，正量、矛盾或断连则不可由后续零差修复。提前收线仍保留原直接零量零额触发与时钟宽限，覆盖证据不是交易所终结性保证。见 [§40](validation/design/ctp-bar-publication-refactoring.md#40-zero-chain-and-publication-evidence)。

**当前覆盖性裁定（2026-12-07，Bar 窗口起点）：** 首次订阅/断线恢复的 Rebase 仍使当前窗失效，不能以精确开盘或首秒内时间代替缺失前缀。其他无覆盖证据的新窗仅可使用计划映射的窗口起点（含既有半秒边界映射），同窗跨阶段无覆盖证据的端点兜底要求精确左右阶段坐标及压缩时间衔接；已验证连续、零差、竞价和正差桥保持。投影层剩余竞价/未知金额零差首秒规则独立待审。见 [§41](validation/design/ctp-bar-publication-refactoring.md#41-opening-coordinate-is-not-first-second-coverage)。

**当前开盘前缀裁定（2026-12-07）：** 区分已证实首场开盘前缀与正竞价成交 carry-in；首场撮合累计量为零也可建立前缀，无须虚构零量竞价成交。直接后续可信正差由包含整个前缀的窗采样，跨窗正差不可分配；无矛盾零量差可证明后续静默，金额缺失不等于矛盾。计划投影剩余开盘首秒兜底改精确开盘，旧非日历测试 profile 保留；后续竞价正量归属不放宽。见 [§42](validation/design/ctp-bar-publication-refactoring.md#42-empty-auction-prefix-and-exact-opening-fallback)。

**订阅准入修正（2026-12-07）：** 4cb06b9 的本地回归暴露空竞价前缀被错误当作订阅前正成交 carry-in；恢复仅对实际正竞价 carry-in 使用 skip_opening_auction。空撮合零量基线可建立本订阅自己的前缀，后续直接可信正差不应被 Rebase 丢弃。保持实际正量 carry-in 保护与首次连续帧 Rebase 不变。见 [§43](validation/design/ctp-bar-publication-refactoring.md#43-zero-matching-baseline-subscription-admission)。

**归属规则审查（2026-12-07）：** 保留单一原生 SHFE 半秒映射及阶段收盘例外，作为原生样本支持的归属约定，不宣称为交易所规定。精确 :59.500 后可能出现 :59.800 的映射窗口倒退；先通过研究探针统计实际毫秒坐标及窗口回退，不修改生产行为或扩展第三方 profile。见 [§44](validation/design/ctp-bar-publication-refactoring.md#44-native-half-second-mapping-is-an-attribution-convention)。

**半秒归属审查结论（2026-12-07）：** 三组原生 RB2701 样本共 5262 帧均为 0/500ms，普通末秒观察 84 帧，五个周期映射倒退均为零。保留已验证单一映射及默认收线策略；在观察到的半秒坐标域与分钟对齐交易阶段条件下建立单调性回归测试。一般毫秒坐标、其他品种/市场及精确收盘正量仍未证实，不新增拒绝门槛。见 [§45](validation/design/ctp-bar-publication-refactoring.md#45-native-half-second-audit-disposition)。

**竞价准入整体审查（2026-12-07）：** 首次可信撮合基线为零量时不设 skip_opening_auction；后续已验证撮合增量属于本订阅，允许与后续连续增量共同形成开盘 Bar。正量首次撮合基线仍排除历史 carry-in；无有效计数不建立订阅基线。见 [§46](validation/design/ctp-bar-publication-refactoring.md#46-matching-admission-is-a-quantity-baseline-not-a-phase-ban)。

**Bar 诊断数量审查（2026-12-07）：** 已建立订阅基线后，连续投影/准入转为 Rebase 时，直接可信 Delta 的数量必须计入 invalidated_quantity；Rebase 本身不携带连续量，窗口中既有量及竞价 carry-in 仍由既有窗口失效逻辑独立计数。不将首次基线之前的历史量、断续差或未投影的竞价累计量混入该步骤。见 [§47](validation/design/ctp-bar-publication-refactoring.md#47-account-for-direct-quantity-rejected-by-rebase)。

**跨阶段异常量审查（2026-12-07）：** 同业务日直接正差跨越非相邻连续阶段时，即使左端为精确收盘，也必须 Unallocated，不能降为无范围的 Rebase。右端拒绝不免除已接纳的异常量对未退休受影响窗口的失效义务；Unallocated 仅计一次，受影响的现有 progress 保持 sticky invalidity，已退休 Bar 不修改。见 [§48](validation/design/ctp-bar-publication-refactoring.md#48-unallocated-interval-evidence-survives-right-endpoint-rejection)。

**实际阶段收线裁定（2026-12-07）：** 休市零量/零额差只证明已观察区间，不证明后续不会出现影响待发布收盘窗的异常正差；取消实际阶段结束的休市零差提前收线，保留配置的阶段收线预算与 FIFO 截止。普通同阶段后窗进度触发不变。取代 §16/§40 中实际阶段提前收线候选。见 [§49](validation/design/ctp-bar-publication-refactoring.md#49-phase-ending-windows-retain-the-clock-deadline)。

**共享 Bar 计划生命周期（2026-12-07）：** 编译日历为固定市场配置，BarObservations 按业务日缓存计划成功/失败的单一结果。失败取代上一日成功计划并清除 Bar 局部覆盖证据，禁止旧计划回退及逐帧重复构造；源计数、Quote/TradeTick 和无关待发布窗口保持独立。下一个业务日重新编译。见 [§50](validation/design/ctp-bar-publication-refactoring.md#50-cache-the-shared-bar-plan-outcome)。

**P2/P3 当前聚合审查基线（2026-12-07）：** b9b24e8 用户报告 Rust 测试通过，固定 RB2701 1m 原生回放 Default/Hybrid 均 50/50，Zero 40/50（对照实验）。以 [§52 当前契约与验收边界](validation/design/ctp-bar-publication-refactoring.md#52-bounded-implementation-review-disposition) 作为本轮收敛结论；其中覆盖 §51 的休市正差普通待发布窗失效裁定，取代历史候选规则。保留单一原生生产路径、现有状态所有权、默认截止和历史测试专用入口，不扩大支持范围。仅关闭本轮限定实现审查；P3 全量实收、正式生产环境、其他品种/周期、性能及全源计量证据仍开放，原37项关闭矩阵不自动变更。下一工作包审查 P4 统一账户、权威资金与只读对账，不因此开放交易。

**当前阶段调整（2026-12-07，用户明确）：** 暂停 P4/P5 Trader/Execution 功能验证；只推进 Data 模块完整链路、领域正确性、语义正确性和性能验收。下一阶段以 [Data 模块独立验收计划](validation/design/ctp-data-acceptance.md) 为准，不将上文 P4 下一步作为当前任务。仅使用现有合约定义记录作为必要行情输入，不登录 Trader 前置或启动真实交易。

## 0. 文档组织与设计门禁

- [领域重构设计与验收](ctp-domain-refactoring.md)定义用户已确认的领域原则与工程边界；[开发原则](ctp-adapter-development.md)定义通用工程约束，属于规范性引用。
- 本文将领域事实逐步推导为可执行的模块职责、接口、数据结构、状态转换、错误与测试契约。专题文档仅在确有独立职责时作为规范性引用；不重复维护同一规则。既有[当前实现与证据](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/ctp-rust-adapter-design.md)及验证记录是研究资料，不自动成为新代码的标准。
- 状态：**确定**表示已确认领域原则或由其直接推出的设计约束；**候选**表示待设计审查的工程选择；**待证**表示须通过上游源码或可执行独立探针证明；**冻结**表示具体编码契约已审查、足以实施。不得把候选或待证当生产接口。
- 每个编码章节最终包含适用范围、职责和非职责、状态所有者、Rust API/类型、输入输出、状态机、错误与回溯、跨模块协作、独立测试及迁移清理。保留未决事项，不以 TODO 式猜测实现填补。
- 开放生产编码前，D0 整体设计与 D1 各专项契约完成审查；上游可行性及语义阻断项须关闭，未支持能力须有明确范围和门禁。独立验证探针不等于生产实现，也不计作开放报单。编码期间发现新冲突，先修订本规范，再调整实现。
- 只保留一份持续更新的编码设计，不另设按次补丁方案。原审查报告 37 项用第 12 节追踪；原历史问题、反例和证据不得抹去。

## 1. 领域模型（确定）

CTP 是接入边界，Account 是资金边界，Exchange 是市场规则边界，Instrument 是交易对象边界。Nautilus 经 CTP Adapter 调用 CTP 柜台 API，不直接连接柜台接入的交易所。交易所对接入连接和资金组织是隐式的，但对市场身份与交易规则必须显式。

| 对象/事实 | 作用域 | 生命周期 |
|---|---|---|
| 接入环境/Provider | 实际 SDK 环境、前置与登录配置 | 配置至客户端关闭 |
| MD session | 真实行情接入 | 登录、订阅、断线及重连；不依赖执行就绪 |
| Trader session | 真实交易接入与账户 | 认证、登录、查询、执行及恢复 |
| 资金账户 | 权威实际资金账户 | 跨 session、交易日与进程；不能由 venue 派生 |
| 合约 | InstrumentId = 原生合约身份 + 真实交易所 | 上市至到期，按实际合约定义 |
| 市场观察状态 | InstrumentId、输入流连续性 | 原生订阅有效期间，连续性丢失需重定基 |
| 订单/成交身份 | 账户命名空间及实际原生身份作用域 | 跨重连和重启，不能依赖内存地址或新 UUID |
| 柜台库存 | 账户×合约×方向×必要的套保/投资单元属性及今昨桶 | 实际库存变化和交易日结转 |
| 策略仓位 | Nautilus 原生策略/订单归属 | Core 生命周期；不能与柜台原开仓明细机械等同 |

同一真实资金账户的资金、保证金、冻结和风险不能因市场拆分或重复；其他实际账户须隔离。登录用户、InvestorID、AccountID、BrokerID、环境等是否足以唯一确定真实资金账户必须由柜台证据验证，不能假定等价。真实账户的所有委托、成交、持仓及风险均在对账范围内，未支持市场不能被过滤后声明完整。真实交易所规则的支持程度不改变账户边界。

## 2. Nautilus 接入模式（目标确定，映射待证）

锁定版已有官方 IB 实现先例：
- [IB factory](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/interactive_brokers/src/factories.rs#L160-L210)：broker venue 与账户命名；不要求每个真实市场具有独立资金账户。
- [IB execution/core.rs](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/interactive_brokers/src/execution/core.rs#L965-L993)：明确 broker venue 对应 exchange-MIC instrument；覆盖 handles_order_venue。
- [IB mass status](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/interactive_brokers/src/execution/core.rs#L1426-L1486)：以 core.venue/account_id 生成账户级报告，附带各合约的委托、成交及持仓，明确报告窗口。
- [LiveNodeBuilder](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/node/builder.rs#L720-L751) 支持显式多 venue 路由；[RiskEngine](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/risk/src/engine/mod.rs#L1311-L1342) 可经路由选账户；[Portfolio](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/portfolio/src/portfolio.rs#L3485-L3502) 部分路径明确支持 provider account，其他按 venue 查账户的路径仍需验证。

候选实现：provider venue 采用 CTP；AccountId 采用 provider issuer 与稳定账户身份（如 CTP-001，仅示例）；ClientId 识别实际客户端实例而非市场；InstrumentId.venue 保留 SHFE、INE、DCE、CZCE、CFFEX、GFEX。一个实际资金账户由一个执行客户端作为权威发布者，通过显式 route 服务多个市场；多个真实账户分别组织，不能默认把同市场的订单任意交给其中一个。handles_order_venue 应反映已支持的市场身份及命令约束，不能因能识别合约即允许发送。优先测试 provider venue 的 ExecutionMassStatus，报告行携带真实 InstrumentId；其字段、时间和覆盖含义须按 Core 契约处理。

兼容性验证先使用公开接口和真实 LiveNode 的受控输入，不要求真实报单：
- C01：两个交易所合约加载后都路由到同一执行客户端/账户，Cache 只有一个对应资金账户；QueryAccount、撤单和批量命令选择正确。
- C02：跨市场分别发出资金占用需求，按权威共享可用资金及保证金模型验证合计风险；显式 account_id、未指定 account_id、Portfolio 查询/估值和保证金事件均不重复资金。实际资金公式须另验。
- C03：账户级 MassStatus 含不同市场的订单、成交和持仓；验证 startup、运行中报告、外部订单源、空/非空覆盖、归属、幂等及缺失市场阻断。Core 不得因 provider venue 而漏查实际合约。报告 ts_init 是收集开始前的时间而不是事后构造时间（上游 mass_status.rs 说明）；不把未知历史伪装 complete。
- C04：同市场两个真实账户、错误路由及错误账户身份；隔离并且命令不误送。多账户配置方式若公开接口有限，明确限制而不是复制资金或改 Core。

以上尚未运行。IB 是可借鉴的工程模式，不证明 CTP 的所有资金、清算与恢复行为已经支持。

## 3. 整体架构与依赖（职责和交互契约确定，具体映射待证）

```mermaid
flowchart LR
    Core["Nautilus LiveNode / Core"] -->|标准订阅命令| Data["DataClient"]
    Core -->|标准交易命令| Exec["ExecutionClient"]
    Data -->|协议请求| MD["MD 会话 / SDK"]
    Exec -->|协议请求| Trader["Trader 会话 / SDK"]
    MD -->|原始快照| Obs["按合约观察事实"]
    Calendar["计划交易日历"] --> Obs
    Obs --> Proj["Quote / Book / TradeTick 投影"]
    Obs --> Bars["Bar 窗口与覆盖"]
    Calendar --> Bars
    Proj -->|标准事件| Core
    Bars -->|External Bar| Core
    Trader -->|私有回报及查询| Account["按账户的权威执行事实"]
    Account --> Recon["执行关联 / 库存 / 对账"]
    Recon -->|标准事件与报告| Core
    Core -.->|只读 CacheView 核验| Recon
```

| 责任 | 所有者 | 非职责 |
|---|---|---|
| SDK 与 ABI | ctp_api | 不生成策略状态、不判断 Core 对账完成 |
| 配置、工厂 | config / factories | 不按交易所创建虚假账户，不持有行情或交易事实 |
| 合约定义解析 | common/parse | 不承担订阅、库存、Bar 逻辑 |
| 计划交易阶段 | calendar | 不推断真实连接状态、行情是否连续、可交易资格或 Bar 是否完整 |
| 订阅与市场事实 | data 的按合约状态 | 不维护多套成交累计量事实 |
| 标准行情投影 | data | 不凭 LastPrice 虚构逐笔事件、盘口或主动方向 |
| Bar | data/bars 及必要分窗逻辑 | 不独立重新解释原始累计计数，不修改已发布 Bar |
| 执行 | execution | 不重新实现 Nautilus 通用订单/策略持仓状态机 |
| 权威柜台库存和身份 | execution 内相应状态所有者 | 不把真实今昨冻结等同于策略持仓，也不建立重复资金池 |
| 恢复/对账 | execution 内统一查询与收敛职责 | 不以消息入队作为 Core 成功，不直接写 Core Cache |
| 通用引擎状态 | Nautilus | Adapter 只能通过公开接口发布事实、观察结果 |

表中是职责而非强制文件树；优先按状态所有权选择最自然的拆分。单 Cargo 包、Rust、ctp_api 私有、Core 不修改。共享只读日历按生命周期注入；异步与原生回调只在必要边界跨线程，不预设全局单例、Arc 或额外总线。对于确实跨线程共享的不可变对象/状态，依 Rust 所有权与运行时实际约束选择机制。避免用新的 Manager、Service、View 或分层包装重复现有职责。

### 3.1 从宿主使用流程确定边界

锁定版 [LiveNode::start](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/node/mod.rs#L481-L555) 先连接数据客户端、flush instrument events，再连接执行客户端、等待所有客户端 is_connected()，然后启动对账及 Trader。由此确定以下职责，不得用等待下游完成的状态定义上游就绪而形成循环依赖。

**正常启动**：宿主构造配置/工厂及路由 → 数据客户端加载并发布所需合约 → Core 处理合约 → 执行客户端建立会话并取得可核验账户身份 → Core 请求权威对账 → 应用并核对结果 → 允许已验收交易命令。启动和在线恢复分别走 Core 原有公开机制。数据客户端不依赖执行客户端已 Ready，执行客户端不通过调用数据客户端内部对象启动或恢复。两者在领域层通过稳定的 InstrumentId、已验证定义和标准事件协作，不引入全局 ClientManager。

**连接与就绪分离（确定）**：

| 事实 | 所有者/消费 | 契约 |
|---|---|---|
| 协议连接 | SDK session | 当前代前置/认证/登录及有效通信 |
| Client Connected | DataClient / ExecutionClient → Core 生命周期 | 客户端具备启动所需的基础通信能力；不要求启动对账已完成或策略先订阅 |
| 原生订阅有效 | MD worker | 当前代的合约订阅得到确认；不等于任何数据消费者已得到完整数据 |
| 消费者数据有效 | 合约观察事实及各投影 | 对应流的有效性、连续性与覆盖满足契约；不能由一帧 fresh 统一证明 |
| 交易放行 | 执行域 | 当前会话有效、权威账户事实及风险完整、Core 已应用并收敛、命令和市场能力已验收 |

这是五类可观察事实，不要求建立五个独立对象、多个布尔锁或机械线性状态机。is_connected() 必须满足 Core 启动协议，不能直接等同 TradingReady：否则 LiveNode 等待连接与 Adapter 等待对账相互阻塞。反向亦不成立，Connected 不能授权交易。所有发送到柜台的交易命令必须按其风险及语义检查对应放行条件，并在实际发送边界再次核验会话代次及执行状态；允许撤单等风险降低能力的例外须单独验收，不能未经验证一律放行。恢复时允许连接已建立而交易仍关闭；查询/对账入口不得要求 TradingReady 才能运行。断线/私有事实失效应及时关闭相关交易能力，不用周期性检查代替失效传播。

**行情订阅流程**：策略通过 Core 标准订阅命令请求合约/数据类型 → DataClient 校验能力并更新订阅意图 → MD worker 按合约合并原生订阅 → 回调进入当前会话 → 按合约推进唯一观察事实 → 仅向订阅的标准投影/Bar 交付 → Core 消费。订阅层共享基础事实但各投影生命周期独立；正常停订不影响其他消费者。原生 MD 订阅接口不携带交易所（当前 new_multi 检查重复 wire symbol），因此合约与 wire symbol 的可逆唯一性是订阅前置条件，不能按名称猜测交易所；确有重名时拒绝有歧义的原生订阅，不能虚构不同 wire symbol。连接恢复不由单个消费者直接操作 SDK。数据订阅、对账所需元数据、真实风险覆盖是三个独立集合，不得从订阅列表推断资金账户没有其他敞口。

**交易命令流程**：Core 标准命令及已知订单归属 → ExecutionClient 校验账户、合约和市场支持，提取必须的已验证命令上下文 → 执行所有者校验当前账户事实/会话/库存和命令能力、记录原始身份关联及必要预留 → SDK → 原生回报/查询 → 按身份和权威字段产生 Nautilus 事件。通用风险判断、标准订单与策略状态仍由 Core 维护，Adapter 不建立另一套通用交易引擎。账户级命令使用账户身份而非行情主合约的交易所，明确指定 ClientId 的命令仍必须校验正确账户和实际市场，不把 default route 当作授权。

### 3.2 合约元数据与账户覆盖

当前 data.rs::connect 通过临时 Trader 查询配置的合约，发布定义再启动 MD；reconciliation.rs::contract 从 Cache 读取合约。账户存在未订阅的合约、外部委托、历史成交或持仓时，仅加载行情配置的合约可能不足以构造/应用完整报告。不能靠扩大所有行情订阅、过滤其他市场、捏造合约或直接写 Cache 解决。

确定契约：合约定义统一由 CTP 权威定义解析契约生成；Nautilus Cache 是标准定义的核心持有者。Adapter 可以为线程隔离和热路径持有必要的不可变定义或最小值，但不建立第二套可独立修改的权威合约注册中心。合约定义先于任何依赖其的行情、报单及对账报告在相应消费者中可见。校验身份、价格/数量网格、有效期及真实市场规则。

待证的加载机制：优先利用 Core 已有 instrument 请求/发布与启动缓存加载；需要额外账户合约时，按完整账户证据发现所需 InstrumentId，获取真实定义并经标准数据路径交付。在生成或应用 MassStatus 前证明 Core 已有该定义；锁定版 LiveNode 启动先 flush 数据再对账，并未因此证明任何后来入队的定义一定及时应用。不得在宿主同步等待一个只有宿主继续事件循环才能送达的 ACK。若公开机制不能在当前启动阶段加载额外合约，则以已核验的账户所需合约预加载为首版明确部署前置条件，缺定义时阻断对账与交易，报告明确原因。该限制不意味着只对配置合约对账。在线新增合约同样需验证有序交付。独立探针 C05：配置仅含市场 A 行情，账户在市场 B 或 A 的未订阅合约有持仓/挂单；完整证据不被过滤，Core 定义先于报告应用，否则 fail closed。C06：启动、断线重连、对账失败和无行情订阅场景中不发生等待循环；账户门禁独立于行情活性。

### 3.3 执行线程与状态所有权

锁定版 [CacheView](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/cache/view.rs#L27-L67) 内部为 Rc<RefCell<Cache>>；[TaskGroup::spawn](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/task.rs#L230-L239) 要求 Future + Send + 'static。IB [account_state_sender](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/interactive_brokers/src/execution/core.rs#L2211-L2244) 在宿主捕获发送器，再由 worker 交付账户事件。这些为必须遵守的运行时边界，不能从 Capitus 单线程策略模型推断 CTP SDK 或 Tokio worker 也单线程。

| 状态 | 单一逻辑所有者 | 跨边界方式 |
|---|---|---|
| Core Cache、标准订单、策略持仓、账户投影 | 宿主 Core | 公开事件/报告写入；客户端只读 CacheView |
| 标准订阅意图 | 客户端命令入口 | 传递给 MD worker 的有序变化或带版本完整意图，最终方案在 §5 |
| 原生 MD、合约观察事实、Bar 窗口和投影发布状态 | MD worker | 原始 SDK 回报进入；标准 DataEvent 输出 |
| 原生 Trader、当前会话、账户权威事实、请求关联、库存和在途预留 | 账户执行域单一串行所有者（候选为 Trader worker） | 已拥有的请求/回报/查询结果，经有界通道 |
| Core 对账应用结果 | Core | 公开可核验接口及宿主侧 CacheView；必要时回传同代核验结果 |
| 原生回调的断线及队列失效信号 | SDK 边界 | 及时失效通知；原子信号仅表达真实跨线程健康事实，不复制全部业务状态 |

单一事实来源不等于不允许传递必要值、只读定义或暂时快照。禁止 worker 持有 Rc<RefCell<Cache>> 或跨 await 持有 cache borrow/同步锁；宿主提取 owned 输入、捕获标准事件发送器，再跨线程交接。禁止 worker 直接修改 Core 缓存、访问未注入的线程本地 bus；对账输入与 Core 核验时须校验代次和事实版本，不能拿旧核验结果开启新会话。串行所有者候选不要求 Actor 框架或全局单例；按真实异步边界确定消息、所有权及最少同步。现有 TraderWorker 分散的 Arc/Mutex/Atomic 与旧 RecoveryBaseline 不作为必须保留的结构；D1 重新推导哪些跨线程信号确有必要，而非把所有字段改为共享锁。Native Release 独立生命周期仍由 §9 审查。

**跨模块结论**：行情模块不依赖执行状态，Calendar 只提供计划事实，订单/库存/恢复不使用 Bar 或行情缓存替代柜台权威证据。交易可能消费 Core 行情做标准风控，但不把行情活性当账户对账完成。共享模块仅提取稳定、真实共同的合约/市场语义，不建立大而全的领域服务。以上职责、无循环依赖、事实所有权及完整账户范围作为后续 D1 的架构约束；具体消息、类型、线程安排和加载/核验接口待冻结。

## 4. Config / Factory 与生命周期（D1.5a 静态设计）

### 4.1 最小配置与实际使用流程

合并 CtpDataClientConfig/CtpMultiDataClientConfig 为唯一 CtpDataClientConfig，instrument_ids: Vec<InstrumentId>；集合大小为一不改变客户端身份或构造路径。删除旧重复 config/factory 分支及 new_multi 兼容层，迁移仓库内所有调用者、示例、探针和文档。首版以显式合约集合为可预测的部署范围；不预设全市场自动发现。该集合仅表达行情/合约加载需求，不表达账户风险范围；额外对账合约按 §3.2 单独核验加载。DataClient::venue() 目标候选固定 None + 显式真实市场 routes（不再按合约数量自动返回交易所）；这是多市场 DataClient 关联方式，不等于否定 provider CTP 身份。锁定 [LiveNodeBuilder](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/node/builder.rs#L650-L754) 将 DataClient venue 与显式 routing 分别注册；C01/C05/C06 验证 None、多市场以及与其他 Adapter 共存，若不满足公开契约须先修订设计。

ExecutionClient::venue()=CTP，AccountId 稳定绑定真实资金账户，删除 exchange 作为账户身份的现有字段与 issuer=交易所约束。命令允许市场是能力与路由范围，不能限制真实账户查询。按 §7 确认原生账户身份、币种、环境、合法交易权限；ClientId 标识宿主实例，不能把配置名当作真实账户唯一标识。

配置按语义分组而非为每个字段建新 type：
- SDK/front：动态库路径、连接地址、SDK profile 与生产模式；MD/Trader 的实际接入依赖分离。保留确有共用的 CtpFronts/CtpCredentials 语义，MD 不因配置形状被迫建立长期 Trader；合约查询确需 Trader 时短期会话需明确生命周期和节流范围。MD 与 Trader 凭据是否相同由部署决定，不预设 user_id==InvestorID。保留 SecretString、脱敏 Debug、SDK 临时密码清理；不写入日志或 journal。
- 行情：明确合约集合、必要日历、经证实的采样/投影政策；无 Bar 需求不强制 Calendar；真实支持范围与配置校验一致。重复 InstrumentId、相同 wire symbol 不同 venue、非法市场时间解释、无可用定义须明确错误。当前静态单合约/多合约路径重复删除。
- 执行：稳定 AccountId 与账户绑定证据、真实权限/能力、必要原生恢复存储位置及部署安全约束。settled_trade_fees、settled_execution_history 是动态证据而非长期静态配置；迁移至可校验加载/持久化输入，沿用历史样本作为研究证据，不删除真实记录。
- 超时与限流：依 §9.1 区分职责；仅暴露具有部署差异的必要配置。默认保守、已验收范围明确，不预设额外 enable bool 组合。当前读执行能力与未来已验收报单能力必须显式隔离；不以 production_mode 直接控制安全放行。

Factory 只做类型检查、构造、配置校验与真实依赖注入，复用 Nautilus DataClientFactory/ExecutionClientFactory、CacheView、Clock、ExecutionClientCore 等公共机制；不负责登录、查询、恢复或长期持有会话。锁定 Factory 不接收实际 RoutingConfig，宿主 builder 单独设置路由，因此不能声称 Factory 已验证路由一致性。以合约集合/明确能力集合派生 routing()（或等价调用方式），不维护第二份互相冲突的配置；宿主集成需使用同一来源注册，实际命令入口核验账户与市场。显式覆盖/default/多真实账户同 venue 规则按 §7，错误路由不得靠猜测纠正。Factory name/config_type 与唯一具体类型相符。现有兼容 smoke 和真实 LiveNode 用例必须更新。

### 4.1.1 正式柜台的最小配置与接入职责（2026-12-06 复审）

现有 [config.rs](../src/config.rs)、[factories.rs](../src/factories.rs)、[credential.rs](../src/common/credential.rs)、[md.rs](../src/ctp_api/md.rs) 和 [trader.rs](../src/ctp_api/trader.rs) 显示：CtpFronts 强制同时给 MD/Trader 动态库与地址；行情 connect 无条件通过 query_instruments 新建 Trader 并使用行情配置内同一 credentials；Factory 接受两个 DataConfig 具体类型而 config_type 只声明一个；DataClient venue 随合约数变化，ExecutionClient venue 仍取单一 exchange。上述是现状缺陷/限制，不是目标兼容要求。

目标配置仅按真实独立会话和业务职责组织，以下表达字段归属，不冻结额外公共包装类型或序列化格式：

| 配置职责 | 必须明确的事实 | 不应携带 |
|---|---|---|
| MD 接入 | MD 动态库、前置、SDK 模式、实际 MD 登录凭据/柜台要求的登录参数 | 强制 Trader 库、交易权限、结算历史 |
| Trader 接入 | Trader 动态库、前置、SDK 模式、独立登录凭据及认证/适用终端信息 | 行情订阅集合、Bar 状态 |
| DataClient | 唯一 instrument_ids、MD 接入、必要 Calendar；只有需要通过 Trader 获取定义时才提供明确的 Trader bootstrap 接入 | 强制长期 Trader 或默认使用 MD 凭据登录 Trader |
| ExecutionClient | Trader 接入、Nautilus AccountId、真实账户绑定（Broker/Investor/资金 AccountID 与币种，按已验收身份范围）、明确命令能力/路由与必要持久化路径 | 单一 exchange 作为账户身份，运行期 settled_trade_fees/history 静态注入 |

允许 MD/Trader 复用相同接入配置中的实际凭据或模式值，但不得由一个字段推断另一个身份。一个 MD-only Client 不要求具备交易权限；一个 ExecutionClient 不因配置形状要求加载 MD SDK。合约定义可采用宿主已具备且可验证的定义或已验收的预加载输入；缺必需定义且有明确 Trader bootstrap 时才建立临时会话，完成查询后关闭。缺定义又无可用获取路径则明确失败，不从行情价格猜合约属性，不让 metadata 查询阻断不相关的已具备定义路径。通过 CacheView/真实定义的公开访问与合法交付核验上游 startup 边界（V1d）；不得直接写 Core Cache，也不得等待只能在后续 Core loop 应用的消息。执行恢复定义覆盖独立于行情订阅范围。是否需要新定义来源类型由 P1/P4 实际调用流程决定，不预先创建通用 provider registry。

Factory 使用唯一配置类型、统一构造流程和真实公开依赖注入；只进行静态可校验项（必需字段、已支持市场/合约、账户绑定格式、路径配置、能力及路由派生），不在 create 登录/认证/查询或打开原生会话。不能在本地构造阶段宣称真实账户、动态库 ABI 或远端能力已验证。MD/Trader session owner 在真正 connect 时才执行原生检查与登录；只读临时 bootstrap 与执行 owner 若涉及同一真实账户/柜台共享限额，按实测约束避免冲突，不创建全局会话池。明确参数验证与远端证据的区别。

### 4.2 生命周期与配置边界验收

start 初始化当前宿主事件发送器/运行时能力，不在 factory 绑定不可更新的线程本地 sender；connect 执行必要 bootstrap、会话建立与元数据交付；Connected 不依赖 TradingReady 或订阅完成。disconnect/stop/reset/dispose 关闭准入、使相关状态失效、取消任务并按 §9 排空；同步 stop 只发起关闭，不声称原生资源终止；只有可证明完成的异步关闭才允许重新打开。connect 重入、正在连接/正在关闭、重连 owner 已存在时的行为必须区分，不把命令通道未关闭当已连接。无重复 worker、无重叠原生会话。参数精确 Rust 字段、profile、存储及路由实际适用性待独立探针冻结。

## 5. Market Data（D1.1：观察模型与投影契约第一版）

状态：基础领域语义、状态归属、正常/异常转换和消费者边界已设计；Rust 表达为候选，时间/交易日/柜台字段口径和 Core 消费门禁仍待验证。不是生产编码授权。

### 5.1 原始事实与规范化

CTP DepthMarketData 是合约市场状态快照，不是逐笔成交。累计 Volume/Turnover、LastPrice、日极值、盘口各有不同语义。只有经身份、时间、字段与计数作用域验证的快照才可推进对应规范化状态。读取并规范化一次，再供各订阅投影使用。原始 CtpTick 保留原字段、有限 sentinel 和解析时间可选值；非有限值无法以 JSON 数字表示则明确缺失，不虚构交易所时间。CustomDataTrait 的非可选 ts_event 可以使用接收时间作为传输时间回退，但 exchange_timestamp 必须为 None，策略不能误认为真实市场事件时间。原始流仍需正确合约身份、订阅及会话隔离；不将错误归属帧发布为某个合约的 CtpTick。原始时间合法但超时或字段有误的快照可交付原始诊断消费者，不推进不满足契约的标准投影。

当前 src/ctp_api/md.rs::QuoteSnapshot 同时保存标准化 Decimal 与可选 Box<CtpTick>，回调按订阅 map 建立原始快照。目标采用一个 owned 回调输入，按实际消费需要将字段规范化为 Nautilus Price/Quantity、整数累计量或 Decimal，按需构造公开 CtpTick，不要求生产每帧两份完整快照，也不为省拷贝把 SDK 借用跨出回调。是否提前转 Decimal 由 ABI 边界、成本和独立解析验收决定；不能将 sentinel 和转换失败混同为合法零。必要的当前观察值和基线是最小状态，不是原始历史缓存。

| 字段 | 原始事实 | 规范化原则 |
|---|---|---|
| InstrumentID / ExchangeID | 柜台合约身份 | 同原生订阅唯一映射及已验证定义；空 ExchangeID 仅在唯一映射时补足；未知/冲突不得猜测 |
| ActionDay / UpdateTime / UpdateMillisec | 原始时间标签 | 按已验收前置/交易所口径解释为上海市场绝对时间；毫秒范围 0..999，夜盘、节前、跨日反例必须验证；禁止直接用 TradingDay 代替自然日 |
| TradingDay | 柜台报告的业务日标签 | 严格解析；与已知日历冲突时拒绝成交计量归属，未知覆盖与已知休市不同；原始 SDK 采集可独立保留源标签，标准行情客户端必须配置日历 |
| Volume | 累计计数（实际单位须核实） | 非负整数量，验证一侧计数与日重置口径；不得将缺失/回退转为 0 |
| Turnover | 累计成交额 | Decimal，按产品/柜台核实单位、乘数、精度、累计舍入及重置；不可用时数量事实不因此消失 |
| LastPrice | 最新成交价格观察 | 合约价格网格及有效域；不表示快照发生了一笔成交，不表示增量内每笔价格 |
| Highest/LowestPrice | 业务日累计极值 | 独立有效性，须与已知价域相容；不是当前增量或任意分钟的极值 |
| Bid/AskPrice/Volume | 各层显示盘口 | 区分真实空层、有效层与非法层；核验 sentinel、零量、排序、网格及交叉 |
| received/ts_init | 接收与实例化时间 | 绝对时间用于记录和合理性比较；进程超时用单调时钟，不依赖系统时钟跳变 |

正价约束可用于已验收国内期货范围，不推广为所有市场通用真理；报价、成交价与合约有效域的具体验证共享单一合约契约，不在各投影复制解析。

### 5.2 每个合约唯一观察状态

以 InstrumentId 为作用域，以原生连续订阅为生命周期；只要原生订阅保持有效且输入连续，新增或撤销 Quote/Book/Trade/Bar/Raw 消费者不重置公共基线。原生退订确认、连接断开、callback 队列丢失、身份/计数冲突等按实际影响使连续性失效。无新的原生订阅消费需求时允许释放状态，下一次建立新基线。不能仅凭订阅意图变化就推断 SDK 已经停订，亦不能把 coalesced watch 值当全部生命周期事实。

经 §6.2 联合审查，统一为以下最小内部 Rust 语义结构（不是对外公共 API，字段名可在最终编码评审中精简；计量口径尚待实证）：

```rust
struct MarketObservationState {
    watermark: Option<UnixNanos>,
    counter: CounterState,
}
#[derive(Clone, Copy)]
struct CounterSample {
    trading_day: Date,
    ts_event: UnixNanos,
    volume: u64,
    turnover: Option<Decimal>,
}
enum CounterState {
    Empty,
    Anchored(CounterSample),
    Interrupted {
        last_trusted: CounterSample,
        reason: CounterIssue,
    },
}
struct CounterDelta {
    previous: CounterSample,
    quantity: u64,
    turnover: Option<Decimal>,
}
enum CounterChange {
    Baseline,
    Delta(CounterDelta),
    Unavailable(CounterIssue),
    Discontinuous {
        known_delta: Option<CounterDelta>,
        reason: CounterIssue,
    },
}
```

CounterState::Interrupted 必须有可信旧端点；无端点时保持 Empty，当前错误由本次结果或连接诊断表达，不创造 Interrupted(None)。CounterIssue 至少能区分非法计数、同日回退、输入连续性中断、日标签/计量作用域不可信；不为所有日志内容建立额外持久状态。Delta 含零且表示两个连续可信计量端点的差，不自动证明可归属、市场活跃或窗口完整；当前端点从本次观察取得，不重复保存整帧。Discontinuous 是跨失效边界的结果，不是另一条计量管线。只有两端可证明同计量作用域且计数有效、未发生不可解释回退时，才给出 known_delta；否则 None。未知实际计数重置时不计算差。恢复首帧仅重定基，不发普通 TradeTick；已知缺口差可交给 Bar 做范围归属及覆盖评估，不直接转为普通 TradeTick。异常回退保持原高水位，直到可信恢复；不能凭高水位重新达到就证明未重置，回退段差默认未知。Turnover 只与相邻可用端点比较，缺失或回退不得跨过非法金额端点拼出伪差。初次绑定、会话切换及日标签冲突的作用域判断由合约处理路径提供，CounterState 不再持有会话代次。长采样间隔是否打断观测覆盖按外部 profile 判断，不必重置仍可信的累计量；当前结果携带观察区间供各消费者使用。

公共时间水位与成交计数基线职责不同：接受合法时间但成交字段坏的快照时，报价/时间水位可推进；成交计量须失效或重定基，不能把坏 Volume 写入基线。报价字段坏不应阻止可信累计量推进。水位保存已接受源事件时间，计数基线保存已知同作用域端点；不要将同一时间戳的不同快照当作乱序，也不要为每个投影再保存一套成交水位。必要的投影去重/差分状态由消费者拥有。

### 5.3 观察状态转换与时间边界

输入先验证会话和合约身份；再验证事件时间（语法、合理性、源时间排序）；按源交易日、计数有效性和已知阶段推进计量；最后投影。未来异常不得推进时间水位或任何消费者状态。明确实时运行与离线重放时钟：回放使用注入的历史时钟/记录接收时间，不以当前墙钟拒绝历史数据。不能将 connect_timeout、回调排队容忍、未来偏差、数据活性、计量归属最大跨度及 Bar 发布宽限复用为同一阈值。具体阈值以柜台采样证据、消费者语义与确定性测试冻结，现有 60s/2s 不直接继承为正确标准。

| 情况 | 公共状态转换 | 对投影的影响 |
|---|---|---|
| 首个有效快照 | 建立基线；不认领既有累计量 | 有效 Quote/Book 可发；普通 TradeTick 无；Bar 不凭空补起点 |
| 同业务日，计数相同 | 接受端点，ΔV=0；Turnover 异常单独标记 | 无新增成交事件；Quote/Book 可变；Bar 仅在覆盖成立时用零量证据 |
| 同业务日，计数增加 | ΔV 为新旧差，累额可用时独立计算 | 按可归属证据决定投影；LastPrice 无效不丢数量事实，但不能发假价格 |
| 同时间、不同快照 | 按可信回调顺序处理合法变化 | 同时戳的正量增量仍有可能合法；不以时间唯一作成交 ID |
| 完全重复 | 不重复计量；按实际接收语义可更新传输活性 | 无重复投影；重新订阅需要初始有效盘口的例外属于投影状态 |
| 源时间回退/异常未来 | 不推进水位/基线；按证据判断源是否失效 | 不污染标准消费者；旧会话帧拒绝 |
| Volume 缺失/负数 | 不写入非法值；失效计量连续性 | Quote/Book 可独立有效；下一可信端点重定基，缺口不认作零 |
| 同日 Volume 回退 | 保留最后可信高水位，标记 Broken，记录原因 | 不发负量或从低值重算重复量；重新达到/超过可信基线时首个合法端点重定基，不发布跨异常差；真正同日重置须独立权威证据，不能靠时间推测 |
| Turnover 缺失/回退 | 不制造金额差；标记金额证据不可用，独立校验；数量可继续 | 不能以错误金额证明价格归属；同量金额变化保留异常证据 |
| 业务日推进 | 重新验证日标签/作用域，建立新基线 | 不默认首帧全部为新增成交；竞价零起点认领需 §6 证据 |
| 业务日回退/已知日历冲突 | 不推进不可信计量域，保留原因 | 禁止基于错误日标签的成交/Bar；盘口是否可用按源身份时间有效性验收 |
| 断线/队列丢失/原生退订 | 立即失效对应连续性，隔离旧会话/订阅代次 | 新端点重定基；Book 全量重建；受影响 Bar 缺口标记；不得声称前端缓存已自动清除 |
| 正常休市或未知阶段 | 计划休市不同于故障；保留已知计量端点和阶段证据 | 跨阶段差值不自动分配至下一窗口；未知日历不能静默视为连续交易 |

对同日回退隔离期间的再次非法或时间回退，不能降低高水位。交易日改变与会话更换是两种独立事件；新代不能自动接受旧日或错误未来数据。新代时间水位是否沿用以及实际柜台合法时钟重置的恢复条件须有明确证据，默认 fail closed。无有效后续端点不得声称已经恢复连续性。连续观察是“在声明采样契约内未发现缺口”，不是证明每笔成交均被观察；仅凭两端时间差不能证明全部行情回调无丢失。已知零增量只有在计数作用域/端点可信时成立，未收到帧不是零增量。

### 5.4 TradeTick：有损兼容投影

锁定版 [TradeTick](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/data/trade.rs#L33-L93) 表达价格、正成交量、venue trade ID 和成交事件时间。CTP 原始 MD 不提供完整逐笔价格、时间、方向及成交身份。Betfair 按价格累计量差与 CTP 全合约累计量差不同，不能照搬价格分配。

保留快照兼容 TradeTick 能力的设计方向，但禁止将其称为真实逐笔成交。候选普通连续交易投影为：已验证正的累计增量且当前 LastPrice 有效、归属区间满足已验收连续性/阶段契约、消费订阅在整个认领区间有效时，构造 size=ΔV、price=LastPrice、aggressor=NoAggressor、ts_event=观察时间、ts_init=接收时间（或明确的构造时间契约）、synthetic TradeId。不同价格的成交合并在 LastPrice 是有损映射，并非价格证明；Turnover 差可提供一致性或反证，但即便 ΔTurnover=ΔV×LastPrice×multiplier，仍可能存在均值相同的异价成交。不能因此认定真实单笔。真实集合竞价同价归属需已知交易阶段及柜台证据；具体 §6 冻结。跨未知阶段、断线、回退、未覆盖期间不将累计量强行归属于新价格或新窗口。标准行情客户端禁止无日历兼容模式；未知覆盖、已知休市与日历冲突必须区分，TradeTick 不能认领未知阶段，Bar 必须遵守独立覆盖契约。

synthetic TradeId 应确定性区分同时间不同正增量，且同一已认领端点重放不产生新 ID；候选身份为已验证交易日+累计量终点，在 InstrumentId 作用域内唯一；若 Core 或存储要求更宽作用域、字段长度限制、重置例外，验证后再冻结编码。禁止依赖每次新 UUID、接收时刻或重连代次冒充原始成交身份。订阅中途开始时不发布开始之前累计变化；公共基线保留，投影可在新订阅首个观察之后认领，不得重置其他消费者。合法兼容投影不得补发负量、零量、基线累计量或无价格的量。观察结果失效或输出队列不可确认时不得继续声称连续投影。

[Cache::price(Last)](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/cache/mod.rs#L6963-L6970) 只读最新 TradeTick；[OrderEmulator](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/order_emulator/emulator.rs#L1023-L1055) 分别更新 bid/ask 和 last。首次或重连无可信增量时，CtpTick.LastPrice 可存在而 Core LAST 仍空/旧；不通过虚构成交填充，也不把 LastPrice 改名 MarkPrice。须验证缓存陈旧识别、LAST 触发及策略/Risk/Portfolio 行为；未证明可安全使用的依赖 LAST 能力保持限制。使用兼容 tick 的回测撮合、逐笔方向、成交笔数和逐价量分析不能宣称原生逐笔准确；明确启用范围及配置。V2b 裁定正常支持标准 SubscribeTrades（包括 Core 自动订阅），默认不要求额外 opt-in；无订阅不无条件广播，实际有效订阅和计量条件仍需证明，见 §10.1.7。现有 tests/ctp_trade_matching.rs 的逐笔与合并反例作为起点，重新独立验证填量差异及 trade_execution=false 的实际适用范围。

### 5.5 QuoteTick 与 OrderBook：同一盘口事实

先解析一次五档 MBP 盘口，再从同一已验证盘口状态生成 top-of-book / depth / delta。每侧有效非空、真实空侧、非法/未知侧必须区分；例如 price sentinel 且正 volume 是矛盾输入而非真实空档（最终空档字段组合以 SDK/实收证据冻结）。空侧不复用上次价格，不用另一侧填充；无效正量价格不能被静默跳过后把低档伪装为合法 best。有效档排序、严格单侧价位唯一、量为正、网格正确；双侧检查价格关系及市场阶段政策。缺档后出现非空、空价格与正量、非法深度等显式验收。

上游 [QuoteTick::extract_price](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/data/quote.rs#L190-L210) 和 [Cache::price(Mid)](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/cache/mod.rs#L6907-L6962) 直接求买卖中值，不排除合法零值；OrderEmulator 直接 set_bid_raw/set_ask_raw。虽然上游匹配引擎 depth_quote_price/depth_quote_size 用零表达缺失侧、QuoteTick 可以构造零值，不能据此推出单边 Quote 对所有 Core 消费者安全。例如 bid=3100、ask=0 的算术 MID 为1550，而不存在真实双侧 MID。必须实证空侧价格/量、MID 指标、Portfolio 估值、Risk、仿真 L1 book、emulated BID_ASK stop 与 last quote 缓存。若无法保证消费者契约，明确该 Quote 能力限制及陈旧缓存风险，保持有效单边 OrderBook/原始 CtpTick 能力；不能默默制造虚假 MID，也不能把不发布当清除旧双侧 Quote。单边 Quote 的具体标准表示和默认策略尚未冻结。

OrderBookDepth 与 OrderBookDeltas 是不同输出契约，可维护各自必要的上次发布状态但不重复解析市场事实；需要 depth 不同则从同一全档规范化结果截取。首次/重新订阅/重连输出完整 snapshot；delta 先移除消失价格再增改，原子批次含 MBP 和快照/末尾标记；无法可靠交付时失效并重建。无真实 L3 order ID、订单数量或 exchange sequence 时不伪造，使用已核验的未知值/内部序列契约。L1/L2 的深度支持范围显式声明；超限请求拒绝或按上游明确允许的 best-effort 行为处理，不能静默宣称满足请求深度。无可见变化时可省略空 delta，但仍保留观察活性与真实覆盖。Quote 先于同帧 Trade 的现有意图是令成交消费者看到对应盘口；Quote/Book 具体发布顺序及 Core 派生 quote 去重须通过实际 DataEngine 路径验证，不将两类互相冲突的 book 订阅当已支持。

### 5.6 Bar 输入边界（与 D1.2 联合）

Bar 不再维护另一套原始 Volume/Turnover 基线。它消费已规范化的观察端点、累计增量/不可用结果、连续性/阶段信息及当前可用 LastPrice/日极值。BarSeries 独立持有窗口状态、覆盖证据、已归属量价及必要的竞价暂存；不能回写公共观察状态。普通 TradeTick 的 LastPrice×ΔV 有损投影不直接作为严格 External Bar 唯一输入。不同消费者的可发布量可不同，必须能够解释未归属量、缺口与有损口径，不要求人为补量令它们相等。日历仅提供计划阶段；当前观察事实不得为了 Bar 的半秒/收盘归属而篡改真实事件时间。具体分窗、竞价及结束覆盖由 §6 冻结。

### 5.7 订阅与交付

宿主 DataClient 接受标准订阅意图；MD worker 是原生会话及当前生效状态的所有者。每合约多个消费者共同决定是否需要原生订阅；每个生效转换必须能识别所处代次/实例。不能因为 TradeTick 或 Bar 取消而使仍有效 Quote/Raw 的市场观察重新建立基线。Watch coalescing 可以表达最终 desired，但不能丢失会影响重新初始化的消费实例转换；候选为版本化意图或有序命令，以实际 Core 订阅去重和快速转换测试决定，不预设两套通道同时维护。原生确认的请求/符号/会话匹配、退订失败、过时回报和重新订阅初始盘口必须独立验证。初始投影只认领订阅有效后的观察，不对已经发生的成交追溯发事件。订阅失败/不可支持的能力不得被 transport Connected 掩盖。

生产输出按确定性单一顺序交付；无法完整交付的批次不继续以已发布状态推进，触发对应流失效与有证据的恢复。终端响应 ACK 只证明经过实际验证的 dispatcher 屏障，不能把队列 ACK 当策略或 Core 状态成功。原始回调丢失、Egress 丢失、消费者不订阅是三个不同事实。明确 snapshot received、queue latency、source age、stream liveness 和 consumer coverage 指标，异常诊断按有限类别聚合，不复制完整行情历史或在热路径每帧记录高基数日志。

### 5.8 独立验收矩阵与剩余门禁

| ID | 输入/对照 | 独立预期 |
|---|---|---|
| M01 | 首帧 V=100，下一帧 V=105、Last=3102，再下一帧 V=108 | 基线不发量，随后差5和3；不宣称价格分布或成交笔数 |
| M02 | 同时间 V=105→108，再重复 V=108 | 新增3一次；同时间非重复不能丢失，重复不能重复计量 |
| M03 | 合法 V=100 → 同日回退90 →95→105→108 | 高水位不降低；到105重定基不认领异常段；下一可信差3 |
| M04 | V=100→非法 Volume→110→112；另一个对照仅 LastPrice 非法 | 非法量后重定基，随后差2；价格非法但可信计数增加不能丢失量事实或伪造价格 |
| M05 | 时间未来异常、旧代/旧日、合法后续帧 | 异常不污染后续时间和计数；已知冲突拒绝对应投影 |
| M06 | 同日断线后 V=100→110→112；跨日首帧 V=20 | 无跨缺口 TradeTick10，无首帧20；有证据时记录未归属量；重定基后差2 |
| M07 | Quote 持续订阅，Trade/Bar 快速启停与重复订阅 | 公共计量不重置，不回认订阅前量；原生订阅数量、投影初始化及实例正确 |
| M08 | 合法单边、双空、双侧恢复、正量 sentinel、乱序档位 | 不凭空补侧，Book 清除正确；验证 Quote/Cache MID、stop、估值与仿真消费者，失败则保留能力门禁 |
| M09 | 5手跨不同价格与5手合并 Last，另同均值的异价组合 | 独立逐价真实分布与兼容投影区别明确；不能用等额证明逐笔；实际匹配差异可解释 |
| M10 | 缺失日历、未知覆盖、已知休市、竞价及业务日冲突 | 缺失日历拒绝配置；不能静默归属不明增量；Bar 需已证明阶段覆盖 |
| M11 | 仅 Raw、仅 Quote、仅 Trade、仅 Bar、混合订阅；回调队列溢出 | 同一基础事实语义、对应能力失效、无过期事件继续发布；Raw 时间来源明确 |
| M12 | 同帧 Quote/Book/Trade、派生 quote、快照/增量、输出失败 | Core 实际消费顺序、去重、差分还原及断流重建可验证 |
| M13 | 启动及重连后只有 LastPrice 无成交增量；已有旧 LAST | 原始 Last 可读；不虚构成交；Core Cache/Risk/Portfolio/触发行为及限制有证据 |
| M14 | 正常夜盘/节前后、不同交易所/前置、时钟跳变及历史回放 | 时间与计数口径经独立源证实；真实时间与归属时间不混淆，单调超时不受墙钟跳变影响 |

本版确定：基础观察与投影分离、单合约计量所有权、异常处理方向、订阅生命周期分离，以及明确的消费者门禁。尚需 D1.1 终审：实际时间与累计量/额口径、未来/延迟阈值、最小 Rust 类型和调用签名、统一观察与 Calendar 的接口、TradeTick 默认/启用政策及 synthetic ID 作用域、单边 Quote 的可安全消费契约、depth 与序列字段、订阅命令和 Egress 的实际 Core 行为。M01–M14 尚未执行。不能将本版候选视为已冻结生产接口；§6 接口联合审查后统一定型。取消旧 TradeTicks/TradeSnapshots 重复计量，清理依赖旧活动类型的实现与自证测试；保留可验证的正确算法和原始样本，不保留并行旧管线作为长期兼容层。

## 6. Calendar / Bar（D1.2a：观察接口及窗口完整性设计）

状态：Calendar 主体职责与已有公共查询契约继续有效；确定观察、归属、分窗、覆盖的职责关系。Bar 的 Rust 表达、采样覆盖 profile 和实际数据验收尚未冻结。WH6 是既定首要兼容基准，不更换基准。既有 [Calendar 设计](trading-calendar-module.md)、[文件格式](trading-calendar-format.md) 是 Calendar 规范性引用；[Bar 聚合规则](ctp-bar-aggregation.md) 保存已有分窗、终端样本及历史证据，与本文目标规则冲突之处以本文为准，不将历史证据改写成已完成重构。

### 6.1 Calendar 的职责与接口

保留现有不可变编译与查询模型，不因 Bar 重构引入新 Calendar 框架或全局单例。Calendar 只持有计划交易事实，公共 session_at(product, timestamp) -> Result<Option<&TradingSession>, CalendarQueryError> 的三个结果分别是已知阶段、已知休市和未知覆盖/错误；sessions(product, trading_day) 返回已知交易日的完整计划阶段，已知非交易日为空。未配置 Calendar 是另外一种输入条件，不等于已配置但未知。previous_session/next_session 不跨未知覆盖；不得通过 .ok().flatten() 抹去错误。TradingSession 仍是 [start,end)；收盘快照的左侧归属是行情消费者政策而非 Calendar 改变端点语义。用已证实的 snapshot profile 在精确边界检查左右候选，遇冲突或无证据则不认领；不以“查询左侧成功”掩盖所有当前时间未知，更不将 timestamp-1ns 写回事件时间。

Calendar 通用编译允许不重叠的合法阶段排列；Bar 支持契约另行检查竞价到连续交易的对应、日内时段、覆盖及合约有效期。若计划合法但消费算法不支持该排列，应拒绝对应 Bar 能力而非让 Calendar 误报文件非法。现有 sessions.rs::TradingDay::session_for_phase 要求 AuctionMatching.end == Continuous.start，Calendar 并无这一不变量；不能静默跳过不满足该关系的竞价。实际阶段与计划可能不同，日历查询成功不证明真实市场开盘、交易或网络健康。

上海时间约束：当前 CTP ActionDay 等解析固定 Asia/Shanghai，Calendar 格式接受其他 timezone。CTP 配置装载/使用必须核验与实际 CTP 市场时间解释一致；优先在 Adapter 入口校验，不将通用 Calendar 历史时区支持无理由删掉。交易日期、自然日期与市场事件时间分别处理。夜盘跨午夜、周五归属后续交易日、节前取消、跨年及覆盖边界沿用已确认日历事实。年度缺失不得假造未来开市/休市。首版继续已验收产品与年份门禁，不因 Calendar 能加载六所就宣称所有 Bar 支持。

### 6.2 观察与归属的最小协作接口（与 §5 联合修订）

观察层仅维护合约的输入水位及累计计量基线，不保存任何 BarType、BarPeriod、TradingDay 聚合计划、开盘竞价分配记录或迟到窗口截止。交易日历是只读依赖，必要时在单次观察上下文中查询，不复制计划事实。当前 TradeSnapshots 内 plan/source_day/auction 与独立 TradeTicks 基线同时存在；重构时撤销重复计量及观察层对 Bar 生命周期的反向依赖。

关键语义拆分：
- CounterSample 是可信累计计量端点，不是每次收到的完整快照；事件时间水位在时间有效、计量字段非法时也可能前进。必须独立。
- 计量连续性与观测覆盖不能混同。一次断线、计数回退、非法量或超长采样间隔都可能打断观察覆盖，但并不都意味着业务日计数作用域已经变化。区分计数差可知与连续性未知；正差不可归属不等于丢弃该数量事实。
- §5.2 已合并 counter/continuity 的结构。Interrupted 仅保留实际存在的可信端点，Empty 表达没有计量基线；会话失效、订阅代次由 worker 所有。Discontinuous 的已知差值可供 Bar 检查范围与覆盖，不认作连续成交。
- CounterChange::Delta 与 Discontinuous 语义不同，两者均必须结合阶段及 profile 才可判定归属；已知数量不自动证明覆盖。借用当前规范化输入及 Copy 的计量端点，不复制原始快照、不存持久 Observation 集合。
- Calendar 上下文在合约处理路径提供已知阶段/休市/未知/未配置，以及必要边界证据；只有 Bar 聚合层建立按交易日的连续交易坐标。Raw/Quote/Book 不应因未配置 Calendar 而被迫查日历；若 TradeTick/Bar 需要阶段判断，可共享当前查询结果。不得为性能提前建立第二套 Calendar 索引；按实际 profile 测量是否需要缓存上一次阶段。
- 成交增量可归属性由通用 CTP 观察/阶段证据及消费者政策共同判断。通用层保留原始观察区间，Bar 层决定可归属窗口；TradeTick 不受任意 Bar 的截止、周期或订阅状态影响。竞价量价事实若在多个消费者间共享，只解释一次，不让各 BarType 重复从原始累计值计算；具体入窗是 Bar 自己的规则。

内部消费接口（职责与输入输出确定，精确 Rust 签名及 profile 类型待实际编码验收；以下为调用关系而非新增公共层）：

```rust
// One accepted normalized input; no BarType or publication deadline.
let observation = market.observe(&snapshot, source_context)?;
quote_and_book.consume(&observation);
trade_ticks.consume(&observation, trade_subscription);
for series in active_bars.values_mut() {
    series.ingest(&observation, &bar_day_plan);
}
```

不要求所有方法或层次实际创建；同一合约无 Bar 订阅时不构建 Bar 计划；原始 CtpTick 的发布仍按 §5.1 独立契约。Bar 对同一观察的拒绝或迟到不会回滚公共计量。消费者之间不能用成功/失败互相改变事实，也不能因为某 Bar 不完整而停止有效 Quote。

### 6.3 分窗：保留已验证 WH6 交易时间机制

以业务日全部 Continuous 阶段构建累计有效交易时间坐标 u(t)，其含义是当日从首个连续交易阶段开始至该点所经过的计划连续交易时长；休市期间坐标不推进。竞价不是额外连续交易时长，按独立归属规则计入相应窗口。Bar day plan 可以由当前计划 phases 派生并在有 Bar 订阅时按合约/业务日共享；不是 MarketObservation 的字段，不将每个周期重新复制整份日历。当前 sessions.rs::TradingDay 及 periods.rs 的可验证部分可复用；无需先发明通用 PeriodManager。

日内周期 k（已验证的分钟/小时范围）：以业务日第一段连续交易起点为零，按 k 划分有效交易时间；同一业务日内部休息不强制收线；最终尾窗在最后有效交易阶段结束收线，即便不足 k；下一业务日重新锚定。将有效坐标窗反解为一个或多个绝对连续交易区间，窗口结束是最后区间的真实结束，不是简单 start + duration。比如日盘 09:00 锚定的 30m 窗口 10:00–10:15 加 10:30–10:45，收线 10:45；若业务日已有夜盘，按整个业务日累积坐标计算，不能默认 09:00 重锚。WH6 历史同源样本验证 1m→30m 3030/3030、1m→1h 样本及多市场跨段规则（详见原证据）；同源一致只证明分窗及口径等价，不证明 CTP 实收覆盖。不能因为某测试 fixture 用每段开盘重锚而改变目标标准。

保持实际原始事件时间 t、聚合归属坐标 u_alloc、接收时间、发布时间分离。普通分钟边界前 59.500 的下一分钟归属是 RB2701/WH6 实收对照支持的特定采样政策，收盘半秒除外；保留该 profile 的已有证据，不推广所有前置/市场，不移动真实 ts_event。对多个日内周期采用同一个已验证归属规则，再映射至目标窗，避免每个周期独立平移导致不一致。现有迟到策略按 raw minute 截止，不应自动改成目标 Bar 截止或重新回溯；终审需对比实时与回放、迟到但量可知、普通整分/收盘、跨休市及双窗口在途后确定同一政策。不能通过放宽截止使结果看似与终端一致。

日线：按一个业务日全阶段归属，ts_event=该日实际计划最后交易窗口结束；日线极值可使用可信最终日累计极值，而非只取样本 LastPrice 极值。周线：按业务日的自然周归属，周五夜盘若属于下周一则进入下周。已验证日线→周线优先作为同口径周线验收；周线只在所有组成交易日覆盖完整时发布，不能用缺失日冒充休市。多日、多周周期以既有日计数上市锚点和周锚点为候选，上市/到期的业务日与自然日约束需独立证据，尤其首/末夜盘不能机械按 civil midnight 裁掉；跨未知年度不能推算多日锚点。当前 CalendarWindow 维护各段和有效时长是计划派生值而非市场事实；是否复用完整日结果给多日/周级消费者以实际使用需求裁定，禁止为此另建完整日线历史缓存或强制外部发布未订阅的日线。更大周期可独立聚合同一观察，也可消费完整日级统计；输出必须满足同一价格/数量/覆盖契约。日线未完整时不能因为高周期窗口已结束而标记完整。

### 6.4 成交量归属：先证明区间，再归属窗口

同一计量作用域的端点 (t0,V0) 和 (t1,V1) 仅给出该观察区间的累计变化 ΔV=V1−V0；对于同时间不同帧，端点顺序是已验证源回调顺序，不能要求 t0<t1 才认可差值。普通快照采样模式允许在已验收 profile 内依据 LastPrice 与时间标签做约定的有损 OHLCV 归属，须明确这不是还原真实逐笔分布。

对于非正常间隔，先确定在可信日历和观察证据下该正增量可能发生的交易阶段及窗口集合（包括必要竞价归属），而非仅依据当前快照的窗口：
- 若存在多个可能窗口且缺证据分割数量：不得把全部数量计入最后窗口，不按时长比例分摊，不制造精确分配。
- 若全部可能交易时间在同一目标窗口且累计计数作用域可信：数量可归属该窗口，但价格/观察覆盖仍需独立证明；数量已知不能直接使 Bar 完整。
- 若 ΔV=0 且两个可信端点证明同一计数作用域内无新增成交，可以为该区间提供零成交证据，即便未收到中间帧；它不证明连接健康、盘口有效或无计数重置。此零量证据能否满足特定 Bar profile 的覆盖仍需明确；未知计数域或缺终点不得视为零。
- 若连总量都不可确定，记录不可对账区间，不虚构未归属量数值。
- 例如休市前 10:14:05 V1000 到复市 10:30:00.500 V1020。20 手可能发生在休市前末分钟或复市初始；不能全记到 10:30 的 1m Bar。若两处皆位于 10:00–10:45 的同一 30m 窗口，20 手可作为该窗数量事实；仍缺少价格路径/覆盖证据，不得单凭此发布完整 30m。正常无交易的计划休市本身不算观测缺口，但相邻连续段的尾/首端证据都需检查。

每个周期独立进行量守恒：可信累计差 = 已归属量 + 已知未归属量（同一对账作用域及区间，不含未知量）。不同时周期是同一量的不同投影，不跨周期求和。未发布但已归属窗口的量仍属于该窗对账事实，不能因丢弃 incomplete Bar 就认作零或再分配给未来窗口。是否需长期保存缺口明细按下游实际需求裁定，本版不要求每个 tick 持久化账本。累加使用 checked arithmetic，数量/精度转换失败使对应窗无效而非截断/溢出。

### 6.5 集合竞价与零成交

竞价是独立的实际交易阶段，不能一律只当基线或全部归入下一普通 tick。业务日首场竞价可能有可信零起点证据（柜台业务日累计口径、竞价开始/结束快照、有效量价及明确的单价撮合规则）；没有证据的首帧累计量不能认领。已观察到竞价前零基线到匹配时正量，或日内后续竞价前后可信差，可进入候选成交事实。等额检验是量价一致性的必要证据之一，不单独证明成交全部同价；真实集合竞价规则及该撮合阶段内的覆盖须证实。已有 RB2701 夜盘 7207 手、3071×7207×10 的实收对照保留，日盘二次竞价证据仍缺。每场竞价遵守同一计量/身份/一次认领契约，只有 Bar 归属按明确市场 profile 分配给对应第一窗；TradeTick 可按观测时间独立投影。不能既按竞价独立量认领又把同量从连续交易差中重复计入。不因竞价连接中断、首帧或下一段相邻而自动假设完整。非撮合阶段出现新增量时须验证它实际属于哪个阶段，不能静默丢弃或当作普通连续成交。

零成交 Bar：只有已验证完整窗口内可信累计变化为零，且存在同一业务日有效参考成交价时才发布 OHLC=reference、volume=0（沿既有 WH6 候选政策）；没有收到行情或无有效参考价不能填零棒。合法 LastPrice 在零量观察中的参考价语义需按实际前置验证；不能用前结算或前收盘替代当日成交价。参考价属于 Bar 价格政策，可按同一业务日合约共享必要已验证事实，不为每个 BarType 重复推导或把无证据当日价写入公共模型。休市区间不单独生成零成交 Bar。

### 6.6 窗口完整性：设计以证据为中心

当前 bars.rs::close 的 last_observation >= end−60s 无法证明 1m 收盘尾部完整；first_window 的一秒起点判断及 calendar_progress 的 60s 连续阈值也只属于旧启发式，不能作为新契约。当前 unchecked_day 在规划成功之前写入并阻止当日重试，可能把规划失败变成后续静默 Ok；重构须确保计划建立成功后才记有效状态，失败保留明确不可用原因，日历不可变且错误不可恢复时无需热路径重复重试。

窗口完整是相对于声明并验收的 CTP 采样与聚合契约，而非完整逐笔市场。发布需要全部满足：
1. Planned：完整可验证的计划交易阶段及窗口边界，合约适用范围和该 profile 已验收。
2. Start：有效的计量起点及订阅/观察覆盖，从窗口起点或可证明等价的前置端点起覆盖；首帧位于窗内不自然证明起点。
3. Coverage：所有要求的连续交易区间及竞价归属均有证据，正常计划休市不要求连续报价；端点跨越或采样缺口按 6.4 分别判定数量和价格覆盖。明确断线/队列溢出及异常采样的影响范围。
4. Quantity/Price：所有需归属的成交量可核对，价格满足该窗口声明口径且参考价有效；没有未解决的相关计量/价格证据缺口。日极值只能补日级极值事实，不能自动补缺失开收或分钟归属。
5. End：观测端点或经验证的等价收盘证据覆盖最后交易区间尾部；定时器到期不是行情完整证据。尾部标准由实际前置采样规律与收盘快照 profile 验证，不能采用“一分钟内有一条就够”的规则。窗口结束前已知为零也必须证明剩余区间无新增量。
6. Finalize：声明的迟到截止/发布宽限到期，队列与接收时间边界按同一实时/回放策略处理，所有证据已评估；最终确定发布或记录不可用/缺口并推进关闭水位，不能等待任意未来数据而无限挂起。迟到量可影响公共后续计量，但不得写入已关闭窗或错投下一窗；修订/补录必须另走明确历史契约。

可用单个窗口状态持有计划边界、累计 OHLCV、已覆盖交易时间前沿、边界证据及失效原因。覆盖不必保存每一帧或所有时间段的集合；按有序流推进，前缀缺口不可被后续一帧抹去；若合同允许某已验证零量区间补足，则需明确证明后恢复，而不是布尔标志随意复位。对跨窗口增量和迟到宽限最多保留实际有必要的尚未终结窗口；不提前指定全量 BTreeMap/历史缓存或为每周期复制所有 observation。不同窗口是否可恢复/不可用由同一证据规则决定，缺口必须能影响所有相关周期（例如缺一分钟不自然意味着所有 30m 都缺量，但仍需其价格证据）。日历覆盖失败、已知断线及时间回退不能被掩盖成无行情。已发布标准 Bar 不静默修改；ts_event 为窗结束、ts_init 为实际生成（重放用声明时钟）。本版未决定新 Rust 窗口状态类型或最终阈值，先用独立测试确定最小必要状态。

### 6.7 独立验收与迁移范围

| ID | 输入/对照 | 独立预期 |
|---|---|---|
| B01 | Calendar 已知阶段/休市/未知/未配置；阶段恰好结束/下一阶段开始 | 保留半开查询，归属边界仅经 profile，未知不变休市 |
| B02 | 上海市场与不相容 calendar timezone、夜盘跨午夜、周五/节前/跨年 | 校验时间解释，按真实业务日归属；覆盖不足不猜 |
| B03 | 合法 Calendar 阶段间存在 gap 的竞价/连续排列 | Calendar 合法；Bar 支持与归属显式检查，不静默吞竞价 |
| B04 | 09:00 锚定的30m跨10:15休市；有夜盘、午休、收盘短窗 | 按累计交易时间与 WH6 证据，非逐段重锚；实际尾窗 |
| B05 | 正常59.500边界、精确收盘、临近休市、晚到且 V 增加 | 原始时间不变、归属与迟到规则一致；不跨窗补量 |
| B06 | 10:14:05 V1000→10:30:00.500 V1020 | 1m 不虚分20手；同一30m可知总量但不能自动完整 |
| B07 | 只在1m起点收到一帧；末尾无证据，或错过起点后有末帧 | 不发布完整 Bar；定时器到期不补足覆盖 |
| B08 | 正常休市、真实无成交、无帧、缺参考价、同日可信零端点 | 按已验收证据区分零量和未知；休市无独立棒 |
| B09 | 首场竞价已证零基线、后续竞价同日正差、竞价未知/跨断线 | 每场一次认领，无证据不分配；与连续增量守恒 |
| B10 | 日极值不曾作为分钟 LastPrice，日级晚到修正，缺开收/缺尾 | 日/分钟不同口径可解释；日极值不能修补其他覆盖缺口 |
| B11 | 正常周、节假日缩短周、周五夜盘、缺一天、xD/xW跨未知年 | 仅完整日和已知覆盖进入周/多日契约；缺失日不是休市 |
| B12 | 多周期直接聚合、完整同口径1m/日线再聚合 | 在窗口和口径等价条件下逐项一致；非等价差异说明 |
| B13 | 同一回调流实时及确定性回放、订阅中途、回调/输出失败 | 归属、完整性及已关闭窗规则一致；无重复发布和假完整 |
| B14 | 规划失败、后续同日输入、未知 coverage 与明确失败 | 不写入伪成功计划；可恢复条件明确，诊断可见 |
| B15 | 全日/全周原始 CTP 与 WH6 同一合约实收记录；RB/HC/BU 后其他市场 | 独立对账开高低收量、未归属量、竞价、首尾、跨段、零量和缺口；未通过的范围不开放 |

上列 B01–B15 是原设计验收用例；截至 P3.6c 的本地回归映射及尚未闭合范围见 §10.1.88，不将局部测试覆盖标记为完整验收通过。原始数据同源 WH6 分窗、RB2701 50 根夜盘回放以及日极值反例是已有文档证据，不等于新算法测试通过；需完整日盘/二次竞价、全日周、各支持前置/品种及边界采样。以同一合约和交易日、原始快照、接收时间及 WH6 版本/标签/分窗设置作为对照，独立 oracle 不复用生产归属代码。源数据不足时保持门禁，不借补丁让旧断言通过。

迁移：删除观察层 TradingDay 聚合 plan 与重复计数路径，替换旧 Activity::Trade 语义为可信累计差加上下文；BarSeries 使用同一观察输入与共享计划派生值，保留已独立验证的分窗及尾窗算法，重新设计覆盖/关闭；清理 legacy fixture 的冲突分窗与弱尾部测试，保留原始样本和独立回归。Calendar 仅修改实际违反集成契约或已证缺陷的部分，避免对合理主体做无意义重写。§5/6 下一轮联合终审：最小 Rust 输入/状态/调用签名、计数与采样 profile、竞价及边界归属、关闭规则、Quote/Trade 兼容门禁；不得预先冻结未经实证的参数或生产能力。

### 6.8 最小实现边界与事件入口

不新增 MarketObservationManager、BarManager、TimerManager、跨模块独立事件总线或每合约任务。保留现有 MD worker 单一串行处理循环。内部结构以 ActiveMarket 为合约处理入口，观察基线、盘口投影及 BarSeries 各自持有必要状态；Calendar 只读借用，按有 Bar 消费需求派生当前业务日 plan；不持有完整快照历史。建议按已有 data 模块自然拆分，trade_snapshots.rs 重构为 observation.rs（候选文件名），删除 TradeTicks/TradeSnapshots 两份计量实现，book.rs 负责盘口解析/投影，bars.rs 负责聚合与结算，sessions.rs/periods.rs 仅保留有独立职责的时间坐标/周期窗口算法；无必要不扩展公开 API。Raw CtpTick 由规范化入口按原始流契约交付，不必须经过计量结果。TradeTick 投影只持有认领起点/必要去重信息，不持有第二累计量基线。

内部处理入口分为 observe(input)、invalidate(reason)、finalize_due(now, boundary) 三类语义；它们不必是同一个对象的方法。输入事件、连接/订阅失效事件与定时事件按单一所有者顺序处理。观察函数不得 async sleep、读取任意当前墙钟或自行创建 timer；时间、日历及会话上下文由调用者提供。BarSeries 在 ingest 时维护窗口及证据，next_deadline 返回需要结算的最早窗口截止；finalize_due 只根据已接受观察、覆盖和截止判断，产出可发布或不可用的终结结果，不通过等待补齐 OHLCV。若到达截止前已有可信终结证据，允许按最终 profile 的发布政策提早完成；无终结证据时下一帧本身也不必然证明完整。若无需求不引入公开 BarResult 类型或新自定义行情消息；不可用窗至少有诊断及关闭水位，后续历史修复为独立能力。生产入口复用同一领域转换，测试直接提供已记录事件及显式时间推进，无实际 sleep。

调度使用 §9.1 的绝对窗口截止、可取消的单调等待与有界输入切面。不能持有 CacheView borrow 或同步锁跨等待，不依赖任务被唤醒的相对顺序来保证时间边界。Bar 结算不得阻塞其他合约和正常 Quote/Trade 处理；到期处理有限批次，持续来流不能无限推迟结算。断线/溢出与截止同刻时，按已明确的输入切面及同代有效性评估，不靠 select 分支偶然优先级。已失效或尚未排空的必要输入不得视为完整，故障可导致不发布而非强行按时发。

静态终审裁定：结构职责及最小状态表达足以进入下一专项设计；暂不冻结实际采样阈值、交易日/累计额口径、竞价及收盘边界、TradeTick 默认政策、单边 Quote、订阅代次/ACK 实际交付。它们是生产编码放行前需运行或实收证明的门禁，而非继续添加抽象的理由。

## 7. 账户与执行（D1.3a：统一资金账户、路由及资金投影）

状态：领域账户边界已确定；锁定上游具备 provider account、多市场路由、账户级 margin 及资金预留机制。具体账户字段、保证金口径、资金时序与 Core 运行兼容仍须独立验收。本版不授权生产报单。

### 7.1 账户身份与所有权

一个实际资金账户在同一宿主只由一个 ExecutionClient 权威发布标准 AccountState，交易所不是资金账户边界。候选 provider venue=CTP；AccountType::Margin、base_currency=CNY 为当前国内期货范围的映射；AccountId issuer 与 provider 对应，稳定 identifier 由真实资金账户的身份映射决定，不用会话号、Exchange、登录前置地址或每次随机 ID 派生。实际 BrokerID、InvestorID、AccountID、CurrencyID、业务类型/环境等是否构成唯一账户标识按柜台证据核验。不同前置若访问同一实际资金账户，不能据此复制资金；不同真实账户不能因 InvestorID 文本相同合并。登录 user_id 与 InvestorID 不预设等价。

现状 src/ctp_api/trader.rs::AccountSnapshot 仅保存 CurrencyID/Balance/Available/PositionProfit，query_account 以 credentials.user_id 填 InvestorID，并只判断同一 CNY 行不重复；不足以证明返回资金账户身份。重构 ABI 输入保留实际身份、日期及必要资金/保证金字段，先验证请求与权威回报，再绑定配置的稳定 AccountId。错误身份、未证账户归属、重复/冲突、缺失必需字段及不支持的其他账户类型不得作为有效资金。真实多币种/其他业务类型若存在，明确首版范围并核验其风险是否影响该资金池，不静默丢弃后声明账户完整。凭据不是账户状态字段，敏感标识按日志边界脱敏。无需新增账户注册中心。

Nautilus 是标准 Account、订单、策略仓位及通用风险所有者。Adapter 账户执行域只持有当代权威 CTP 观察及标准投影所需状态；不得建立第二套通用账户余额/策略仓位模型。Reported margin account 优先：柜台报告余额和保证金，Core 不从成交、订单或持仓自行改写这些权威余额；采用上游公开构造/注册机制，实际 calculate_account_state=false 与更新路径须验证。Portfolio 的 PnL/风险估值依然由 Core 执行，和柜台资金估值分别标识。账户查询响应按完整请求号/终止回报/会话验证，超时不是成功。初始/在线/重连使用同一字段映射及一致性检查。

### 7.2 Provider 路由与消费边界

依据 §2，删除当前 CtpExecutionClientConfig.exchange 作为账户身份及 issuer==真实交易所的限制，真实 venue 仍保留在 InstrumentId、原生报单、交易规则与原生身份中。ClientId 标识实例；AccountId 标识真实资金账户；支持交易所列表是实际路由/命令能力，不是账户资金分区。优先使用 LiveNodeBuilder 的公开 RoutingConfig 显式注册真实交易所；配置与 Core 路由的能力源一致，不再维护两份可能冲突的交易所身份。具体 factory 接口、命名与 route 构建在 §4 终审。账户级查询与恢复覆盖实际全部市场，即便首版只开放 SHFE 命令，也不能过滤其他市场的已有委托、成交或持仓。

锁定 [RiskEngine::order_account_id](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/risk/src/engine/mod.rs#L1311-L1342) 优先 order.account_id，其次显式注册 client 对应账户或 venue route/default，再按 venue 查唯一账户；并不要求 AccountId issuer 等于 InstrumentId.venue。ExecutionEngine 还独立解析命令路由和 handles_order_venue。必须验证两边选择一致；已绑定账户与显式 client 不一致、未注册 client、外部 client 或无默认路由不能在 Adapter 静默改投其他账户。多账户同 venue 应显式 client/account 选择；同一 venue 的默认路由只有确定唯一的默认接收者才可配置，禁止轮询或复制账户。所有实际发送再次校验账户归属、市场及能力。DataClient 可独立多市场，不因执行账户个数复制行情连接。

Portfolio 的消费有不同作用域，不能直接把 venue 当账户：[resolve_account_for_instrument](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/portfolio/src/portfolio.rs#L3485-L3502) 有 IB 式 position-owner fallback；[aggregate_unrealized_pnl_by_account](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/portfolio/src/portfolio.rs#L2378-L2418) 在无持仓、未指定 account 时仍依赖 venue account，可能返回 Invalid。不得制造 per-venue 资金解决无持仓查询。

重要区别：[Portfolio::equity(venue, account_id)](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/portfolio/src/portfolio.rs#L840-L902) 取该账户全额 balance，再调用 [accumulate_margin_equity](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/portfolio/src/portfolio.rs#L1347-L1416) 按 venue 筛持仓。故指定 provider venue=CTP 并不必然汇总 SHFE/DCE 持仓，逐 exchange equity 又可能每次含完整资金底数，禁止求和充当总权益。优先使用 [Portfolio::build_snapshot(account_id)](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/portfolio/src/portfolio.rs#L909-L966) 按 account 全范围收集实际持仓及相关 venue 的原生账户级路径；需验证其余额仅计一次、已平市场 realized PnL 及未定价诊断，并与同一口径的柜台实收对账。策略使用显式账户参数和合适查询接口；不承诺所有 venue-only API 在 provider account 下语义等价。

### 7.3 资金字段及投影

现有 parse_balance 计算 total=Balance−PositionProfit、free=Available、locked=total−free，并拒绝 free<0 或 total<free。锁定 [AccountBalance::new_checked](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/types/balance.rs#L46-L98) 主要约束 currency 一致及 total=locked+free，并不证明字段经济语义。from_total_and_free 辅助构造在 total 非负时会 clamp free 到 [0,total]；不能未经审查用于 CTP，避免掩盖负可用资金、盈利可用及口径冲突。

| CTP 原始字段候选 | 含义需核验 | 目标使用 |
|---|---|---|
| Balance | 柜台权益/余额计量口径 | 保留权威值，不能直接当 Core cash total |
| Available | 柜台可用资金，含柜台冻结/信用/盈利可用规则 | 风控可用资金的权威输入，禁止以零/假值代替未知 |
| PositionProfit | 柜台持仓盈亏，结算价/逐日盯市口径待核实 | 分离权益与 Core PnL 计量 |
| PreBalance、Deposit、Withdraw、CloseProfit、Commission 等 | 结算、出入金、平仓盈亏、费用口径 | 资金恒等式与结算转换核验，非全部强制新字段 |
| CurrMargin、FrozenMargin、FrozenCash、FrozenCommission | 权威已占用/冻结，注意冻结与持仓保证金不是同义 | 解释资金变化及在途反映，不凭差值虚构项目 |
| TradingDay、账户身份、币种 | 权威作用域与版本 | 阻断错误账户、跨日及旧代更新 |

资金投影必须分别满足：柜台原始事实可追溯、Nautilus 余额恒等式、RiskEngine 使用的可用金额不高估、Portfolio 权益/PnL 不重复加减。当前 total=Balance−PositionProfit 是待证候选，不直接废弃也不直接冻结。Core 对 reported margin account 的 equity 会在 balances_total 上加自身未实现 PnL；如果 Balance 已含同一 PnL，直接 total=Balance 可能重复计算。反之，柜台 PositionProfit 若采用昨结基准而 Core 持仓使用原始开仓成本，两者不等价，机械扣除仍产生误差。必须以跨结算、隔夜仓、平今/平昨、部分成交、当日出入金与费用为独立 oracle 核验；同一时点价格基准、币种精度、费用、结算后的仓位成本及历史归属明确。没有统一公式证据时保留原始字段并明确不可支持的估值/交易，不能猜测参数。

Balance−PositionProfit < Available、Available<0、权益负值、金额精度超界等可能是合法风险事实或字段错误。分开识别；不得截为零后声称真实可用。可以在公开 AccountBalance 契约支持的情况下保留签名金额，但负 locked 的经济含义及 Core 消费必须验收；若无法同时忠实表达资金与安全性则报告缺口并阻断增险，不能因旧 parse_balance 拒绝负值就丢弃真实亏损。以确定的舍入政策一次转换到 Money，并在固定精度推导余额恒等式；不以截断/默认零处理未知。

[MarginBalance](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/types/balance.rs#L458-L515) 支持 instrument_id=None 的账户级 initial/maintenance；IB 已使用该机制合并 account summary（[IB account.rs](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/interactive_brokers/src/execution/account.rs#L437-L476)）。CTP CurrMargin 不自动等于 initial 或 maintenance，更不等于 FrozenMargin；先验证经济语义及消费者，再决定映射。禁止把同一总保证金复制到每个合约、同时重复汇总账户级与合约级金额或填无证零值。AccountState.info 可参考 IB 保留未能映射的柜台原始数值/版本；它仅是补充事实，不代替标准可用资金、保证金字段或风控。MarginAccount::apply 会用完整新 margins 替换旧集合（[源码](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/accounts/margin.rs#L603-L615)），不可将局部未知更新当完整清零。

### 7.4 保证金需求是独立前置条件

当前 common/parse.rs::parse_future 构造 FuturesContract 未设置 margin_init/margin_maint；锁定 [FuturesContract](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/instruments/futures_contract.rs#L123-L163) 缺省为零，风险引擎计算 initial margin 使用 instrument 的保证金模型（[RiskEngine](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/risk/src/engine/mod.rs#L2632-L2729)；[StandardMarginModel](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/accounts/margin_model.rs#L258-L293)）。故即使 AccountState.free 正确，也不能推导订单保证金检查正确。当前只读状态未实际发生报单事故；这是开放执行之前的门禁。

国内期货保证金按真实 broker/account、产品/合约、方向、套保/投机、按金额/按手及动态调整等实际口径核验。先研究 CTP 可获得的合约定义和账户级保证金率查询字段，明确适用范围、时效和来源；不能将交易所公开最低率当实际账户率。优先用 Nautilus 原生 instrument margin 及公开 margin model 表达真实或已证明保守的开仓资金要求。一个合约的公共元数据不能为不同账户反复写入互相覆盖的 account-specific margin rate；若方向/固定额/账户差异不能准确映射，研究锁定公开账户级模型或最小 CTP 发送边界约束，不改 Core，不先发明通用保证金引擎。零值只在真实规则允许且经证据验证时有效；未知保证金要求阻断增险。仓位减少、组合优惠、净额与今昨逻辑不得以通用 position reduction 自动替代 CTP offset/库存校验。实际强平、追保与期权复杂保证金不在首版自动交易能力。

### 7.5 在途资金与柜台状态反映

锁定 RiskEngine 已有 [record_reservations / unreflected_reservations](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/risk/src/engine/mod.rs#L1227-L1310)，按 AccountId 聚合，且 [balance_free](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/risk/src/engine/mod.rs#L2133-L2176) 扣除其他在途预留（修改订单有单独规则）。优先复用，不实现第二套通用资金预留。关键假设：[Reservation::is_released](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/risk/src/engine/mod.rs#L2034-L2058) 在 order.is_open 或 is_closed 时释放（wallet 另含 inflight），注释假设账户已反映 open orders。Reported CTP 余额不由 Portfolio 自动按 open order 更新；真实资金查询与订单回报可不同步，因此可能出现订单已 open、Core reservation 已释放、最新 AccountState 仍是冻结前的窗口。这是静态条件风险，需真实节点/柜台时序证明；不得延迟真实 Accepted/Filled 来伪造状态同步，不以 sleep 后当资金已冻结。

例：Available=100000，A 市场订单需要60000，B 市场订单需要60000。若 A 尚 in-flight，RiskEngine 应扣60000，B 不应通过；若 A Accepted 已进入 open 而柜台新余额尚未应用，原生 reservation 可能释放，B 再通过旧100000 检查。Core risk deny 与柜台最终拒单是不同层；即使柜台拒绝也不证明 Adapter 本地风险正确。完整测试覆盖回报领先/滞后、直接成交、部分成交、撤单、拒单、未确定提交、外部订单及多策略；确认底层保证金率不是零造成测试假通过。

设计优先级：V1b 已实际复现原生 reservation 在 reported account 资金滞后情况下的缺口（§10.1.3）。继续使用原生 reservation，必须利用真实账户更新和可确认资金反映的证据限定发送能力，不能无证重排订单回报；若该证据不能保证在每次实际发送前成立，必须在单一账户执行 owner 的 SDK 发送边界使用最小 CTP 特定未反映风险约束。首版可采用同账户增险命令串行放行、前一命令影响未知时阻断后续增险的保守门禁，直到权威账户事实已更新且该影响可证已反映；不是每个订单固定等待，也不是保证金引擎。若需更高并行度，必须先证明在途金额、反映版本/请求切面与释放条件，再选择最小 reservation 数据。无明确反映证据时不能仅用“收到一个更晚 AccountState”或余额差猜测已冻结，亦不能同时扣除已被权威 Available 扣除的金额。订单取消/终结不自动证明可用资金已经恢复。未知发送不重试。真实外部会话可能竞争资金，Adapter 无法证明全球排他性；柜台仍是最终权威，风险范围必须披露。

以上方案不要求等待时间、增加全局资金管理器或复制 Core Account；账户状态版本、命令预留/反映关系与恢复将在 D1.4 按同一状态 owner 联合设计。未证明资金口径或时序前保持只读/对应风险能力门禁。

### 7.6 独立账户与路由验收

| ID | 输入/对照 | 独立预期 |
|---|---|---|
| A01 | 同一真实账户的不同交易所、不同前置；不同真实账户同文本 ID | 单权威资金映射；不同真实账户隔离；身份未证拒绝 |
| A02 | A/B 真实 venue 显式/default route、显式 client/account 冲突 | RiskEngine 和 ExecutionEngine 选择一致；实际发送不误路由 |
| A03 | 无持仓与已有跨 venue 持仓，显式/隐式 account 查询 | 识别 venue-only 缺口；不虚构账户；按 account 查询正确 |
| A04 | 同账户两市场持仓与已平市场，账户级 snapshot/venue equity | 资金只计一次；全账户 PnL 聚合及未定价诊断；不得求和 venue equity |
| A05 | 柜台完整资金样本含浮盈亏、出入金、费用、负 Available、跨结算 | 字段与 Money 精度/余额恒等式、实际权益与 Core PnL 口径一致；未知不归零 |
| A06 | CurrMargin、FrozenMargin/Commission、部分字段缺失、账户级及合约级报告 | 不双计，不将未知 initial/maintenance 伪造为零；完整/局部更新正确 |
| A07 | 保证金率未设置、按金额/按手、不同方向/账户及动态调整 | 未知阻断增险；已知模型安全，公共 Instrument 不被账户率相互覆盖 |
| A08 | 同账户可用100000、两个市场各需60000，第一单 inflight | 原生跨市场 reservation 生效；后者不能超用 |
| A09 | 第一单 open/fill 领先资金冻结/AccountState 应用，随后第二单 | 不以过时 free 放行超额；证明原生机制或最小保守门禁有效 |
| A10 | 冻结已反映、部分成交、撤单/拒绝、未知提交、资金恢复 | 不重复扣除已冻结或提前释放；不以延迟作为证据 |
| A11 | 外部委托/持仓或账户包含未开放市场与未订阅合约 | 权威全账户范围保留；无法表达则阻断，不声称完整 |
| A12 | 启动/在线资金更新/跨日/重连、错误身份与旧代响应 | 同一资金投影规则；Core 应用核验与就绪一致；不重复报账 |

A01–A12 尚未运行；与 §2 C01–C06、§8 恢复及 §9 时间门禁共同验收。首版具体账户 ID、实收公式、margin model、可用资金反映和公开接口适用性未冻结。源数据不足不得替换为猜测，也不在本轮实现生产代码。

### 7.7 订单命令与原生执行事实（D1.4a）

首版候选能力：SHFE 普通投机单腿 Futures、限价 Day、开仓、显式平今/平昨、撤单、查询与权威原始成交。其他市场、指令、套保/投资单元、组合单分别验证；不支持发送不等于允许忽略已有风险。优先明确合法能力而不是用通用默认值映射未知。整个账户恢复、资金与库存门禁按 §7.1–7.6，不因首版只支持 SHFE 而创建 SHFE 独立账户。上轮 Portfolio 裁定：Provider Venue=CTP（客户端身份），Instrument Venue=真实交易所，AccountId=真实资金所有权；全账户权益使用 build_snapshot(account_id)，equity(venue, account_id) 仍按 venue 过滤持仓，不能用 provider venue 代替市场集合。锁定及 develop 的该行为一致。

**输入与意图。** Core 标准 SubmitOrder 等命令是通用订单来源；CTP 的 Offset/HedgeFlag/InvestUnit 等专用字段在 Adapter 解析且保留明确意图。参考锁定 [IB 专用 tags](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/interactive_brokers/src/execution/transform/tags.rs#L30-L53)，以及已有 [CTP 策略可平量探针](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/close-availability.md)，候选继续使用公开订单 tags 表达 ctp.offset 等明确属性；缺省/冲突/重复属性须有唯一规则。reduce_only 不能推导平今、平昨或自动开平；Sell 不等于平多，Buy 不等于平空。首版不自动拆单、切换桶、反手或根据 Core 净仓猜测 offset。订单明确平仓时同时核验标准策略 PositionId/归属与柜台实际库存；禁止用另一策略或套保属性的可用数量掩盖归属冲突。外部平仓对策略持仓的影响按 §8 证据处理。

| 原生方向 | Offset | 柜台库存变化 |
|---|---|---|
| Buy | Open | 多头今仓增加 |
| Sell | Open | 空头今仓增加 |
| Sell | CloseToday / CloseYesterday | 多头对应桶减少 |
| Buy | CloseToday / CloseYesterday | 空头对应桶减少 |

Close 通用标志如何分配今昨依交易所已验收规则；不能将 SHFE 候选规则推广六所。价格、手数、有效期、订单类型、方向、开平、属性、资金和库存必须在实际发送边界验证。校验失败采用标准合法拒绝事件/返回契约；不创建不存在的柜台委托。

**身份不是单一 OrderSysID。** 当前 OrderSnapshot/TradeSnapshot 缺 FrontID/SessionID/OrderRef 等必要关联字段，订单状态仅支持少数查询终态；实时 on_rtn_order/on_rtn_trade 只置 PrivateUpdate。新 ABI 边界须完整保留发送所需原始关联、OrderStatus/OrderSubmitStatus、原生错误及真实事件；查询与私有流复用 owned row 解析，不把有业务含义的回报压缩为布尔脏标记。原生回调只交付，不进行 Core 状态转换。

| 身份 | 用途 |
|---|---|
| ClientOrderId | Nautilus 策略订单身份，持久稳定 |
| 本地原生键（FrontID, SessionID, OrderRef 加真实作用域） | 提交前后的关联、未获交易所号时查询/撤单 |
| 交易所原生键（ExchangeID, OrderSysID 加已证业务日/账户/合约作用域） | 交易所确认后查询、撤单与成交关联 |
| TradeID 加真实作用域 | 真实成交幂等与历史恢复 |
| RequestID + 当前会话代次 | 一次协议请求/回报关联，不能作为长期订单身份 |

本地键与交易所键绑定到同一逻辑订单，不能收到 OrderSysID 就创建第二个订单，也不能用随机临时 venue ID 后任意替换。原生 OrderRef 递增/登录 MaxOrderRef、键实际唯一范围、空白规范、跨日/跨前置复用及撤单字段需以实际 SDK/回报证明。现有 instrument:day:system_id 与 instrument:day:trade_id 编码是候选，不自动满足 Core 全局 VenueOrderId 索引及多真实账户隔离；需验证 AccountId/环境命名空间及字符串长度上限。若需要更宽编码必须确定性可恢复、无碰撞，并保留原始字段用于柜台请求；不可把恢复代次写入真实历史身份导致重复。相同成交键、相同权威内容仅应用一次；同键不同量价/方向/offset/账户为冲突，不按新 UUID 重发。Core [FillKey](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/manager.rs#L5279-L5355) 使用 account/instrument/trade_id 进行恢复去重，Adapter 仍需验证原生内容及真实作用域。

### 7.8 实时执行与状态所有权

一个实际账户的串行执行 owner 处理命令、请求提交结果、私有订单/成交回报、查询、会话失效和对账结果。宿主 Core 保持标准订单状态机；Adapter 仅持有原生关联、尚未确定的命令意图、库存/冻结与未反映风险的必要状态。不能重复存储一套可独立变更的 Core 订单及仓位。候选内部类型 NativeOrderKey / VenueOrderKey / NativeOrderLink / CloseIntent 按职责收敛，不规定必须全部独立类型；持久化格式、落盘原子性与源序列在联合终审确定。

正常链路：标准命令 → 校验账户/合约/能力/库存及风险 → 记录持久可恢复的原生身份与意图、必要预留 → 原生请求发送 → 合法 Submitted/Accepted 等标准事件 → 真实 OnRtnTrade → OrderFilled → 真实订单余量/终态 → 权威资金及冻结更新。提交前记录是为了进程在发送边界崩溃后能查明是否已送达，并非提前声称柜台接受。参考 [IB submit](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/interactive_brokers/src/execution/commands.rs#L38-L104) 的 preparation/Submitted/SDK submit 流程；具体事件语义按 CTP 返回码及 Core FSM 验证，不机械复制 IB。同步 SDK 成功返回只证明请求已被接受提交处理，不代表交易所已接受；明确未发送的失败与可能已发送但结果未知必须分开。后者不得生成无证 Rejected、释放全部风险或重新发送同一意图。撤单请求成功不代表已撤；成交与撤单交叉时按真实成交及终态核对。OrderStatus 与 OrderSubmitStatus 联合解释，保留未知/非排队/拒单/部分成交等原生状态，当前只读四态 enum 不作为新生产状态标准。

事件边界：
- 正式成交只从已验证真实 Trade 回报/查询生成，不从 VolumeTraded 增量、平均价、持仓差额虚构真实 TradeID、时间或费用。订单累计量是交叉验证及发现漏回报的事实。
- 锁定 [ExecutionClient::requires_authoritative_fills](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/clients/execution.rs#L158-L163) 明确允许禁止 order status 推断成交；CTP 目标覆盖为 true，验证 startup、在线及 targeted reconciliation 都遵循。该钩子**不限制 position-only synthetic corrections**，§8 必须单独设置和验证生成缺失订单及持仓校正边界，不能因 hook=true 就宣称无合成成交。
- 回报可能乱序、重复、缺少先前订单回报；按原生关联和合法 Core 事件顺序处理。成交已到而订单关联尚缺，保存真实成交证据并请求关联；不得丢弃、任意创建策略或等待固定时间就认作完成。无需为正常路径引入无界缓存；未解析事件达到边界时失效并恢复。原生时间只有秒精度且相同时间合法，不能按 TradeID 字符串人为定义成交先后。
- 订单量、真实成交量与合法状态相容。限价成交不得违反限价；总成交不能超委托，原生明确更改需独立支持；撤单后仍可能迟到已发生的成交，判断基于实际成交时序而非本地接收时序。终结订单之后不自动忽略权威新成交冲突。跨自然日 CancelTime 使用真实日期或唯一可证的日历/时序约束，不能默认 InsertDate 或任意加一天。
- Core OrderFilled 的 commission 是 Option<Money>（[源码](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/events/order/filled.rs#L74-L91)），FillReport.commission 却是必填 Money（[源码](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/reports/fill.rs#L39-L69)）。必须区分未知、估计、实收及晚到修正。IB 以 execution_id 关联分离的佣金回报（[源码](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/interactive_brokers/src/execution/updates.rs#L1238-L1320)），不能直接照搬其缺失费用策略。CTP 不因结算费用未到而否认真实成交或库存已变；实时 None 是否安全、估计费用及迟到实收是否可通过公开机制更正、必填 FillReport 如何处理尚待验收。无证零不能宣称实际费用；若无法安全完成恢复，保留真实成交并关闭相应恢复/交易能力，不伪造费用。
- 发送前及发送后故障：验证 durable intent 的提交顺序、事件交付失败、Core 拒绝应用与进程恢复；发送回报成功不等于 Core 应用成功。直接发送 CTP 命令前必须检查当前代、账户门禁及 Core 命令对应性。禁止 sleep 实现订单先后或资金反映。

### 7.9 柜台库存、冻结及策略持仓

CTP 库存是实际账户内的可平权利与市场规则事实；Nautilus Position 是订单/成交归属及策略生命周期，两者不等价。柜台库存候选键 = 账户(隐含在 owner)×InstrumentId×Long/Short×HedgeFlag×InvestUnitID（按已验证真实维度）；Today/Yesterday 是该键下数量桶，而非新 Core PositionId。首版只开放已验收普通投机/投资单元范围，但保留其它属性的风险事实。不可将不同属性的仓位自动合并为同一可平库存。当前 position_reports 按 side 聚合、只检查冻结非负、与净成交量相等；不足以证明同桶冻结及历史路径可行。

候选最小类型语义（字段与 exact integer 选型随实际量域冻结）：
```rust
struct BucketBalance {
    quantity: u64,
    frozen: u64,
}
struct InventoryBalance {
    today: BucketBalance,
    yesterday: BucketBalance,
}
```
这里 frozen 是经权威持仓/活动委托核验后同桶冻结，不是直接把 LongFrozen/ShortFrozen 字段无条件抄入。必要的本地未反映预留由实际订单关联记录表达；不额外复制一份 available 字段。可平量 = quantity − authoritative_frozen − unreflected_close_reservation，所有项同账户/合约/方向/属性/桶，均须证明非负且和不超库存（异常时标记不一致，不靠 saturating_sub 抹掉证据）。新平仓命令在同一串行 owner 内检查并预留，再实际发送，防止同桶并发超用；已反映冻结的委托不重复扣。释放依据已证拒绝、真实成交/撤单终态与实际反映关系，不能按固定延迟或累计净量猜测。无法判断冻结归属时阻断对应平仓能力，而不是借用另一桶库存。

开仓成交增加今仓；平仓成交减少明确桶及对应未成交冻结/在途；撤单只释放经证实取消的剩余占用，不改变已有仓位；日切由柜台明确业务日与结算事实触发，在旧日活动单、冻结、成交、权威 carry 得到一致证据后将合法今仓迁移为昨仓。不得按自然日午夜机械结转，不改变策略 PositionId 来假装库存迁移。市场支持的普通 Close、历史仓成本及其他特殊属性需独立 profile。对账中的持仓明细、活动单余量、冻结及成交应相互印证；不能仅凭最终净量相等认可曾出现负库存的历史路径。同秒顺序无权威证据时，只能证明该批次在所有允许/已证因果约束下可行；若不同合法顺序导致不同归属或不能排除不合法路径，不声称精确恢复。

已有 [CTP-FIELD-DIFF](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/ctp-position-offset-differences.md)、[close availability](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/close-availability.md) 与 [TTS close freeze](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-close-freeze.md) 是现有证据：人工探针真实 LiveNode 公开收到 CtpCloseAvailability，使用 ctp.offset 和原 PositionId 提交；TTS 单手多头平今挂单使 ShortFrozen 增1，撤单减1。该结果只证明对应 profile，不能推广空 SpecPosiType/昨仓/平昨/全部市场。优先复用已验证 CustomData 策略读取方式：账户、合约、方向/属性、今昨、冻结、可平、版本及有效性可核验；只在真实使用需求处定义公开类型，变化时发布、不为每次查询创建通用库存总线。无可信库存或状态失效不得发布为可用；消费者可能保留旧值，实际报单仍由 owner 再校验。

OMS 选择不等于库存桶选择。CTP 同一合约可以同时有多空实际库存，Netting 可能丢失方向权利；Hedging 是优先研究候选，但 [ExecutionEngine::determine_position_id](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/engine/mod.rs#L3691-L3725) 优先已有订单 PositionId，Hedging 可接受 fill.position_id，Netting 走自身规则；[cached_hedging_position_id](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/engine/mod.rs#L3935-L3973) 在 reduce_only 条件下查找该策略相反方向的唯一仓位。故不能把 account×instrument×side 柜台聚合键直接作为所有策略成交的 Core PositionId，否则可能错误合并策略。真实策略/订单归属优先；权威外部成交只能在已验证外部订单/持仓恢复路径表达，不凭相同方向把它划给某策略。账户聚合库存与 Core 所有相关持仓之和必须按方向及已证属性对齐，而非逐一等同 ID。原生聚合 position report 到多策略仓位的适用路径需 CTP 专项探针；不得靠虚构 PositionId 解决匹配。

### 7.10 执行验收矩阵

| ID | 场景 | 预期 |
|---|---|---|
| E01 | Buy/Sell × Open/CloseToday/CloseYesterday；冲突 reduce_only/offset | 方向与桶明确，错误组合不发 SDK |
| E02 | 本地键存在、交易所系统号晚到、重连/重启与账户同号 | 同一订单稳定关联，真实不同身份不碰撞 |
| E03 | 未发送、发送可能成功但断线、响应迟到 | 明确未知，保留意图与风险，查询不盲重发 |
| E04 | 订单确认、真实成交、部分成交、撤余、重复及乱序 | Core 合法状态机；真实成交一次；余量/终态一致 |
| E05 | 订单状态累计成交领先真实 Trade、同键冲突 | requires_authoritative_fills 生效；不造成交，冲突阻断 |
| E06 | 同秒成交、跨午夜撤单、交易日变更、限价反例 | 不猜时间/排序；合法路径及量价证据 |
| E07 | 今3昨2，平今2成交1撤余；平昨对照 | 同桶冻结/数量/可平准确；另一桶不受影响 |
| E08 | 并发平今、权威冻结延迟、外部活动单、跨桶与属性 | 不超用或双扣，不借其它属性/策略库存 |
| E09 | 同合约两策略、双向持仓、外部订单/成交 | Core PositionId/策略独立且合计匹配实际柜台 |
| E10 | 夜盘日切、旧日挂单冻结、今昨迁移 | 依业务日结算证据；不制造新 Core 仓位 |
| E11 | 费用未知、实际晚到、历史结算行冲突 | 真实成交不丢，费用语义不伪造，公开更正路径或门禁 |
| E12 | 策略公开读取 CtpCloseAvailability 后库存变化/失效 | 版本及实际状态可区分；发送时复核 |
| E13 | 账户增险与在途资金反映、撤单失败/不确定 | §7.5 风险门禁生效，不依赖 sleep 或第二套通用资金引擎 |
| E14 | 仅已支持 SHFE 报单，其他真实市场有持仓/未结委托 | 全账户风险覆盖；不支持命令拒绝、不隐匿风险 |

E01–E14 是新设计验收，未运行。已有探针不替代重构后的真实 Core+SDK 运行验收；实收昨仓、跨日、活动委托重连、部分成交及多属性均为待证。

## 8. 恢复与对账（D1.4a：收敛边界第一轮）

恢复是当前实际账户事实、Adapter 原生关联/库存及 Core 标准状态的收敛，不是连接建立或旧报告与新报告完全相等。Connected 与 TradingReady 按 §3.1 分离；查询在交易门禁关闭时可运行。现有 RecoveryBaseline 比较旧/新报告相等只适合无变化快路径；发生合法新成交、撤单、外部委托、结算等不得长期停留在“连接但不可恢复”的死状态。旧事实可用作历史证据，但不能替代本代权威事实。

### 8.1 恢复输入与切面

账户执行 owner 单一管理当前 session generation、未决命令、私有流与查询收集。恢复先关闭增险门禁，验证账户、登录业务日及会话，收集全账户资金、合约定义、订单、成交、持仓与必要明细/结算证据。每个查询必须关联请求号、合法结束标志、有效身份和业务日；成功空集与无响应/错误不同。顺序调用多次查询不是原子账户快照；记录收集开始/结束、期间私有变化及各查询作用域，不能用最后时间统一伪造同一时点。私有更新应保存真实回报而非只置 PrivateUpdate 再丢弃。若期间发生相关变化，候选重新收集受影响的切面，或按已验证原生回放/查询边界重建；没有足够排序/版本证据时阻断。即使期间未见回报也不证明柜台无变化，需确认私有流订阅/回放的完整性及外部活动影响。禁止 sleep 静默等待作为快照原子性。历史档案必须含原始身份、开平属性、成交费用及所宣称的完整窗口；通用 MassStatus 不是可重建今昨与原意图的唯一存储格式。

跨会话/进程恢复：对可能已发命令按持久意图和原生键查询，不因新会话换 OrderRef 即重发。日切对账以旧日 carry、真实结算、当日历史及当前权威库存核验，不从旧 baseline 相等推导。历史校验包含每笔时间、限价、网格、数量、订单关联及费用、合法逐时库存路径；拒绝把终态数量相等作为唯一依据。无法恢复全量历史时不能伪造 opening trade 及策略归属，原始未解析敞口仍需保留并阻断相应能力。§7.9 的库存重建和 §7.3 权威资金映射使用同一恢复批次，未决事件不能被“重查”覆盖掉。

### 8.2 发布与 Core 核验

验证完毕后从已收集事实生成标准 AccountState、ExecutionMassStatus/必要独立报告及合法实时事件，使用 provider venue + account 作为报告范围，行的 InstrumentId 保留真实交易所。报告 ts_init/覆盖窗口按实际收集起点与上游契约，不把未取得历史称作完整。合约须在 Core 消费前可见。通过标准 emitter/ExecutionEvent 和公开 LiveNode 对账机制交付，禁止直接写 Core Cache 或自行执行通用订单 FSM。requires_authoritative_fills=true 不保护 position-only synthetic corrections；核查 startup/online/targeted 的 generate_missing_orders、外部订单及差异恢复行为，已证真实外部订单创建与无证据合成成交必须分别对待。若同一公开选项无法兼顾，选择保守支持范围或部署约束，禁止通过假报告使 Core 误认为已收敛。不能假定 Core 接受某 synthetic 修正就是实际 CTP 真实成交。缺少费用/归属等证据时保留失败及原始风险，不把空 MassStatus 当成功。

Core 应用结果通过宿主已有公开回调/只读 CacheView 核对，不能由 worker 跨线程读 Rc<RefCell<Cache>>。消息入队、报告 topic 或日志完成不是应用成功；初始 LiveNode 在启动对账时可能尚未正常消费全部事件，必须验证无等待循环。核对当前账户与 report 版本、订单原生映射、合法订单状态及累计成交、真实 TradeID 已应用与内容、持仓方向/归属/量价、风险范围及资金版本；对未成交、未知费用、未定价、未解析外部风险与 unresolved_positions 明确限制。不能仅比较 report_id、净量或是否存在记录。已确认输入切面之后的新私有事实需依序应用；当前代或权威版本变化使过时核验结果失效。Core 可以按标准机制恢复订单/持仓，不由 Adapter 任意修改它来匹配柜台。

### 8.3 最小恢复状态与门禁

语义状态顺序（非强制七个 enum variant）：Disconnected → Connected → collecting/validating → applying → reconciled → ready。连接成功允许查询；只有当前代权威事实有效、Core 确认应用、未决发送已处理、库存与资金风险范围完整且命令能力已验收才允许交易。对账或核验失败保留可观察原因，按真实恢复条件推进，不忙循环或固定延时宣称成功。若缺失的是某市场/命令能力，可只开放已证明不受影响的能力；全账户风险未知时增险不得开放。撤单/风险降低的例外需要真实身份及专项验收。旧代回调、旧 query 或旧核验结果不可开启新代；真实历史成交若经权威查询再次出现按稳定身份幂等处理，不因旧代过滤永久丢失。

最小状态候选由 owner 的 session validity、query batch/未决命令、validated account revision 与 Core applied revision 构成，不新增 RecoveryManager、跨域全量 Cache 副本或另一套仓位引擎。是否需持久化 command journal / 原始事实档案的边界取决于可恢复性，不要求永久保存全部正常回调。精确 Rust 类型、durable storage 机制、Core 核验入口、私有流回放切面及恢复触发方式为 D1.4b 待证/终审项。保留正确的旧回归证据，替换 RecoveryBaseline 唯一恢复条件与只读 PrivateUpdate 丢失内容的做法。

| ID | 场景 | 预期 |
|---|---|---|
| R01 | 完整空账户、非空历史、查询缺终止/错误身份 | 空集与失败区分；真实全账户覆盖 |
| R02 | 查询间成交/撤单、外部委托、私有流重放交叉 | 不构造伪原子切面；真实事件不丢；有证据收敛或阻断 |
| R03 | 断线前未知提交，重新登录收到原委托/成交 | 原意图稳定关联、查明状态、不重发 |
| R04 | 合法变化导致新旧报告不同，跨结算日/历史缺口 | 不局限旧报告相等；合法重建，缺证据明确失败 |
| R05 | Core 接受报告入队但订单/成交/持仓应用失败 | 不进入 Ready；核验真实应用而非 ACK/日志 |
| R06 | requires_authoritative_fills 与 position-only 修正、外部订单 | 真实成交与合成修正明确；禁止无证据修正掩盖缺失 |
| R07 | 同账户不同市场、未订阅合约、两策略/外部仓位 | 全范围定义、身份/归属与风险一致；不复制资金 |
| R08 | 旧代查询/核验迟到、恢复后真实新成交 | 旧状态不放行；真实成交经新权威证据幂等应用 |
| R09 | 原始历史最终净量相同但中途库存负值/量价冲突 | 独立路径及生命周期校验拒绝，不按 TradeID 伪造顺序 |
| R10 | 重启恢复身份、缺实收费用、Core 已存在同键不同内容 | 不重复应用、不编造费用，冲突及能力门禁明确 |

R01–R10 未运行。D1.4a 完成身份、命令、实时事实、库存及恢复职责第一轮设计；D1.4b 须对最小状态、持久化、事件应用和恢复切面进行联合终审，特别验证原生 OMS/position report、费用补齐、资金反映、公开 Core 核验能力。未通过验证维持当前只读执行能力。

### 8.4 原生机制复用及最小持久化边界（D1.4b）

本节静态终审确定以下接口与职责方向；不把尚未通过实收、编译或 Core 运行验证的候选称为冻结接口。与 §7/§8.1–8.3 冲突处以本节明确裁定为准。

**未决提交。** 锁定 [ExecutionClient::retain_unresolved_submissions](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/clients/execution.rs#L121-L163) 目标覆盖为 true，与 requires_authoritative_fills=true 一起使用。前者让 LiveNode 自动登记该客户端的未确认提交保留要求；[SubmissionRecoveryPolicy](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/submission.rs#L20-L86) 说明查询预算耗尽后停止自动逐单查询、保留未决状态，后续真实报告仍可解决。不能假设 Core 永远重试或替 Adapter 恢复未知原生关联。已 Accepted/PartiallyFilled 的订单不等于未确认提交；[resolve_missing_order](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/manager.rs#L3656-L3730) 仍可能在缺失查询预算后推断拒单/撤单。对缺覆盖、错误或不可判定的查询返回错误，不以成功空集暗示确证不存在；但也不能认为返回错误一定抑制所有上游缺失处理，需探针验证。首版对自动 open/position consistency check 优先使用经过证明的配置；未证明安全则限制该轮询能力（公开 open_check_interval_secs/position_check_interval_secs 可选项，见 [LiveExecEngineConfig](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/node/config.rs#L433-L499)），保留 Adapter 权威查询与恢复，不靠关闭检查假装一致。真实订单闭合仍须权威证据。

**Core 持久化优先。** 标准 Account、Order、Position、事件、订单到客户端/仓位索引由 Nautilus 持有及按宿主配置持久化。使用已有 ClientOrderId、VenueOrderId、TradeId、OrderInitialized.tags 和公开 CacheView 查阅，不能在 Adapter 再维护全量 Core 状态或持久化其镜像。CacheDatabaseAdapter 具备相关 load/add/update 接口，但存在可选数据库与实现差异；[Cache::add](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/cache/mod.rs#L2475-L2500) 明确一般持久化失败可能仅记录日志。Cache 通用 bytes 存取不是可证明的交易发送前耐久提交，且 Adapter 禁止直接写 Core Cache。因此不能用该接口成功返回充当 durable ACK。先验宿主 Core 持久化/恢复能力；不因 Core 有数据库就假定所有 CTP 原生字段和发送意图都可恢复。

仅对不能从权威查询和已持久化 Core 事实无歧义恢复、且跨进程仍有业务价值的 CTP 数据持久化：
1. 发送前原生订单/撤单意图、稳定 ClientOrderId 与本地原生键、账户/合约/开平属性及必要命令证据。
2. 后续确认的原生交易所键关联、真实成交身份及尚未由已验收历史存储覆盖的原生属性/费用证据。
3. 尚不能由实际完整历史重建的结算/carry 与未决结果所需证据（不预设全量保存每次账户查询和回报）。
候选为单账户小型 durable journal/store，逻辑接口只需 load/recover、commit_intent、commit_evidence、checkpoint/compact（仅确证不再需要的记录可清理）；不引入通用事件溯源框架。具体存储后端不冻结，优先现有依赖、可证明事务和 durable flush；不能将 SDK flow 目录或 OS buffered write 等同耐久性。持久化失败阻断对应新发送，真实已发生回报不能丢弃；恢复需核对 Core 已应用状态。实际账户稳定 namespace 隔离环境、真实资金账户，禁止两个 writer 同时向同一命令空间分配原生键。若跨进程独占无法证明则首版单实例部署约束。

崩溃切面：提交意图 durable 之前绝不发 SDK；durable 后到原生确定响应之前的进程崩溃一律保守视为可能发送，恢复通过真实键/完整查询证明结果，不能重发。即便记录尚未标记 Sent 也可能在 SDK 返回前崩溃；本地已记录意图不证明报单成功。真实成交回报与 Core 应用分别核验；若先持久化回报后未应用，重放必须能补应用；若 Core 已应用后 Adapter checkpoint 未完成，必须识别已应用内容并不得重复成交。禁止把任意跨系统写入称为原子事务或 exactly-once 传输，目标为可恢复、幂等的业务效果。无可靠负证据时保持未知状态及风险门禁，不靠超时清理。

**最小内存状态。** 保留一个账户 owner；命令关联/未决状态、权威账户/库存观察、未反映的风险以及恢复切面是四类必要事实，而非四个 manager。候选 NativeOrderLink 持有稳定原生键、可选交易所键与 ClientOrderId、不可从 Core/查询恢复的 offset/属性、发送结果证据；不持有通用 FSM、完整 OrderAny、重复 filled_qty/position/available。原生累计量若用于核对可作为原生证据，不能替代 Core 成交量。库存继续用 §7.9 的同桶 quantity/frozen，预留关联实际未决订单，按需派生可平；已证明 Core 资金保护足够时不增加第二套资金预留。恢复状态集中表达当前代及经核验权威切面、正在收集/待应用/已验证的事实；拒绝用多个可互相冲突的 ready bool。revision 只标识可验证事实批次及变更，不是柜台全局序列，不得以本地递增号冒充源端原子性。日切与重连状态变化继续使用真实回报和证据驱动。内部类型与模块按所有权拆分，候选 execution/{session,orders,inventory,reconciliation,history}，持久化放原生关联实际 owner 邻近模块，不建独立全局 services；文件名非冻结要求。

**外部委托与 OMS。** [ExecutionClient::register_external_order](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/clients/execution.rs#L464-L483) 是官方已提供的外部订单身份回填入口；优先在真实 Core 创建外部订单后以该入口建立 native link，而非 Adapter 自造 EXTERNAL 策略订单。其参数不含 offset/原生本地键，须关联已有权威原始行；并非所有事件应用的 ACK。[LiveExecutionManager::handle_external_order](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/manager.rs#L4759-L4807) 可按 instrument claim 归属策略，未认领用 EXTERNAL，配置还可过滤。CTP 不按同合约猜测策略；外部 claim 必须显式符合部署意图，不能过滤真实风险。Hedging 优先候选保留多空权利与策略仓位独立，实际聚合 position report 对多策略的收敛仍待证。Core 的 venue_order_ids 历史扩展针对经证明的逻辑订单旧/新 venue IDs，不应将未分配的本地 OrderRef 伪装成真实 VenueOrderId 以使用该钩子。

**费用。** OrderFilled commission=None 仅表达暂缺，不能证明所有 PnL 消费者均正确显示未知；FillReport 仍须明确 Money。锁定 [OrderFillVoided](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/events/order/fill_voided.rs#L33-L79) 表达原成交数量经济效力撤销及相应费用冲回，不是普通手续费补录接口。未发现足以直接用于 CTP 纯手续费修正的公开接口证据，不宣称不存在；不得 void 真成交再重发或复用 TradeId 作为费用更新。首版研究可证明账户/品种/offset/价格量计费规则，区分估算与实收；若费用未知时实时事件可合法交付，保留真实成交及库存并标识费用未决，账户权威余额可独立更新但不冒充每笔交易 PnL 已校正。恢复所需实收费用缺失则保持相关门禁。费用修正消费和历史证据须专项测试，不能以数值零或永久拖延成交替代。

### 8.5 报告收集、Core 应用及放行

锁定 [ExecutionReportTask](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/clients/execution.rs#L49-L92) 是原生 owned worker collection + core-thread continuation；公开 generate_*_report_task 适用于单订单、批量订单、成交及持仓报告。其 finish 只有在 worker 正常结束后调用，不能在 collection 访问 live cache，两个阶段均不能应用执行事件。优先使用该入口传递自有查询结果并在宿主只读 CacheView 完成身份/报告核验。实际 native query 仍由单账户 Trader owner 处理，不为每个报告任务开新柜台会话；报告任务等待 request receipt，不持有 cache borrow 跨 await。[ExecutionClientAdapter](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/client.rs#L219-L265) 管理任务占用、结束和取消；finish 不是 Core 对账完成。锁定 generate_mass_status 仍单独 inline lifecycle 路径（[源码](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/client.rs#L568-L584)），不得宣称存在通用 mass report task hook；startup 由客户端异步等待 owner 收集后宿主完成，不等待只有后续 startup 步骤才能完成的事件应用。

[LiveNode startup](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/node/mod.rs#L914-L1058) 对 Some(mass) 调用 manager、检查 unresolved_positions 并登记 external orders；Ok(None) 只警告，Err 才返回失败。CTP 需要完整报告的启动失败必须返回 Err，不以 Ok(None) 代表对账成功或真实空账户；确证空账户返回实际完整空 mass。注意 startup reconciliation 可由宿主关闭，TradingReady 不能因此自动成立。在线 Core [position fill reconciliation](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/node/reconciliation.rs#L430-L485) 已核对 position activity revision 与真实 fill 是否应用，优先权威成交，再考虑 synthetic fallback；利用原生路径，不在 Adapter 复制内部 manager。该检查是 Core 内部机制，不是公开 Adapter completion callback。

原生 ExecutionEventEmitter 优先使用标准事件构造及 try_send/try_emit 返回失败接口，不能用仅 log warning 的发送结果作为交付成功。真正 Core 核验候选：宿主在正常可执行的公开回调/命令入口，通过只读 CacheView 对比当前代的预期证据与已应用标准状态；将核验 receipt 附事实批次传回账户 owner，在实际 SDK 发送前再次校验当前代、原生新增事件和账户风险版本。不能在 worker await 宿主 CacheView，也不能在 startup generate_mass_status 等待 Core 尚未执行的对账。不预设新增 Core callback；若无公开安全的自动 readiness 入口，首版在真实命令入口进行惰性核验并在证明前关闭交易，必要时由部署明确验证/启动限制。惰性核验能否完整涵盖外部归属、Core report filters、缺失订单自动处理、资金事件与仓位应用仍须真实节点探针；不能只检查最后 event_id、数量或 queue ACK。持续一致性检查配置必须保证不产生未经权威证据的补单或终态推断；若 generate_missing_orders=false 同时影响真实外部恢复，则先验证合法恢复路径而非一刀切。配置为宿主公开契约，Adapter 不私自改全局参数影响其他客户端。

| ID | 专项验证 | 预期 |
|---|---|---|
| X01 | retain_unresolved_submissions=true；提交查询预算耗尽、迟到真实回报 | 保留未知提交并由真实回报解决；已确认挂单缺失另行验证 |
| X02 | query error/不完整、成功空、open/position consistency check 与 generate_missing_orders | 不生成无权威证据的终态/成交；真实外部恢复仍可行或明确限制 |
| X03 | 意图落盘前/后、SDK 调用前/后崩溃；Core 持久化关闭/失败 | 未证意图不发；未知不重发；不以 Cache::add 或 SDK flow 当 durable ACK |
| X04 | 回报持久化前后、Core 应用前后崩溃，重复真实成交 | 恢复缺失应用且不重复扣库存/成交；冲突可见 |
| X05 | ExecutionReportTask collection/finish 失败、取消、旧代、并发请求 | owner 唯一，宿主只读核验，无跨线程 Cache 或假 ACK |
| X06 | startup Some(empty)/None/Err、reconciliation disabled、Core 应用滞后 | 完整空与失败区别；无等待循环，未收敛不交易 |
| X07 | register_external_order、显式 claim、多策略双向持仓、过滤选项 | 原生身份关联正确、归属可追溯、不漏真实风险 |
| X08 | None/估算/实收费用，迟到费用与真实 fill void 对照 | 不虚构零手续费、不撤销真实成交冒充费用修正，门禁明确 |

X01–X08 是补充独立验收，未运行。D1.4 静态职责、原生接口选择和最小状态边界审查完成；具体持久化后端、ID 编码、OMS、费用/保证金、柜台查询切面、Core 核验入口及安全配置仍需实证。不得把本节作为生产编码授权。下一阶段 D1.5 聚焦 config/factory、SDK 生命周期与任务、集成验收及全部门禁分层；后续须完成可运行的独立探针与必要实收，再冻结生产实现。

## 9. SDK、任务及故障边界（D1.5a 静态设计）

保留 ctp_api 私有 ABI 封装，验证资源、SPI、flow 目录直到原生 Release 完成的生命周期；原生回调只复制借用字段并交接，禁止外部直接使用 SDK 指针。回调队列有界且溢出可见；丢失数据时按行情连续性或执行就绪语义处理，不静默忽略。查询节流按真实柜台约束确定作用域，未知发送结果转查询而非无条件重试。任务使用 Nautilus 的运行时和时钟，采用可取消、可排空的关闭与重连；异常 Drop、Release 超时、线程创建失败、旧回调迟到等不得导致新旧句柄错误重叠。仅在必要处使用并发同步，避免对每条行情增加阻塞或重复解析。

§9.2–9.4 确定生命周期及故障处理的静态契约；具体原生资源状态、阈值、队列与 egress 交付、限额及特性矩阵须通过独立验证冻结。锁定依赖升级单独验证。

### 9.1 时间与事件驱动契约

用户确认（2026-12-06）：时间经过不能代替事实成立；禁止用任意固定延迟解决数据顺序、状态同步及正确性。Timer 触发业务、Timeout 确认超时、Rate Limit/Backoff 控制频率，协议事件与可核验证据决定事实和成功。全 crate 约束以[开发原则](ctp-adapter-development.md)为准。

锁定及 develop 源码证据：
- [Nautilus TimeBarAggregator（锁定）](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/data/src/aggregation.rs#L1610-L1695) 通过 Clock 的 set_time_alert_ns/set_timer_ns 与 bar_build_delay 注册边界；不是收到行情后暂停处理。其聚合输入/完整性契约不等于 CTP。
- [IB HistoricalBarCompletion（锁定）](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/interactive_brokers/src/data/streams.rs#L679-L752) 结合服务端 Bar 的下一更新或2秒宽限终结，重连丢弃未完成 Bar 并请求历史。不能把服务端已聚合 Bar 的完成启发式作为 CTP 快照完整性证明。
- [OKX SnapshotGate（develop）](https://github.com/nautechsystems/nautilus_trader/blob/c09af0cc46a627ebab1f16725307c98640ce32c9/crates/adapters/okx/src/data.rs#L490-L536) 等待有效快照、超时恢复；[Betfair 数据处理（develop）](https://github.com/nautechsystems/nautilus_trader/blob/c09af0cc46a627ebab1f16725307c98640ce32c9/crates/adapters/betfair/src/data.rs#L348-L590) 使用明确消息边界与发布顺序，而非等待时间保证顺序。
- [Nautilus DST（锁定）](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/live/dst.rs#L20-L74) 的 time 提供 Instant/sleep/sleep_until/timeout；simulation feature 加 cfg(madsim) 才切换确定性调度，Unix epoch/wall time 是单独 seam。原生 SDK 不因启用 DST 自动可确定性模拟。宿主 Clock 是 Rc<RefCell>；不跨线程传给 Send worker。宿主时间事件或 worker DST 定时均可使用，优先以 owner 的生命周期和测试 seam 决定，不要求所有 Bar 在 Core Clock 上运行。

| 参数语义 | 时钟/事实 | 作用 |
|---|---|---|
| Connect / Request / Ack timeout | 单调时间 | 等待真实登录、请求完成或确认的上限 |
| Query pacing / Retry backoff | 单调时间 | 限流、仅在明确可重试的失败上重新请求 |
| Callback queue latency | 接收时点至处理时点（单调时钟可用时优先） | 检测积压，不改变市场事件归属 |
| Source age / Future skew | 可信绝对接收与源事件时间 | 分别识别陈旧和异常未来数据 |
| Stream liveness | 单调时间、有效输入及计划阶段 | 发现不活跃，不证明零成交 |
| Sampling / coverage profile | 源观察端点及真实阶段、异常信号 | 判定采样区间的证据质量与量价归属 |
| Bar arrival cutoff / publication grace | 绝对窗口或归属截止 + 已验收宽限 | 决定何时结算与接纳哪些迟到输入，不证明完整 |
| SDK release limit / version-specific quiet period | 单调时间及实际释放结果 | 限定退出等待与特殊兼容行为，不能代替真实资源终止 |

各语义独立命名；不要求每项均成为外部可配置字段，固定协议参数保留适当私有常量。旧 CLOSE_DELAY 同时控制 future skew、raw-minute late cutoff 与 Bar grace，应拆除共享语义；MAX_SNAPSHOT_GAP / MAX_TRADE_SNAPSHOT_GAP 不能因同为60秒而视作覆盖正确性证明。值的最终选择基于实际前置/profile 与独立测试，不能直接移植 IB 2s。连接超时不再隐式决定 stale_after。

**截止与回调队列切面**：当前 data.rs::run_md_session 在定时分支读取 session.queued_callbacks()（receiver.len()），再处理这一数量的回调后结算；它限制 drain 工作量，但只说明读取时队列长度，不证明所有在截止前进入 SDK callback 的事件都已成功入队。received 在 on_rtn_depth_market_data 中先取时，随后的字段转换、raw map 读取和 try_send 仍可能跨越截止。当前 CallbackStream 检查 overflow 前后也是局部失效检查，不能将长度快照或时间宽限称为 upstream watermark。

重构采用明确的本地交付切面：记录并约定可接纳事件的接收/入队事实及截止比较（精确相等政策），在结算时捕获有限 FIFO 已接受输入边界，保证该边界内事件完成处理且会话/队列有效后再评估覆盖；切面外的迟到输入按已关闭窗口政策处理，不能冒充实时完整。若需要证明 callback 开始时刻之前的所有帧已入队，必须有相应 SDK 或同步协议支持，不能用 len()、sleep 或软件序号伪造上游保证。首选在现有队列和单一 worker 内设计，不默认新增全局序列、额外 ACK 往返或每个事件锁；如 len/FIFO 切面可证明满足明确的本地 admission 契约即可复用，实际竞争条件未通过则重设队列边界。截止不等待无限流入；溢出、断开、延迟或边界未能证明时失效/拒绝相关窗口。Egress 的 terminal envelope 是本地下游 dispatcher 确认，不是源端 watermark；仅在实际 FIFO/handler 及失败路径验证后作为交付证据。既不证明策略已处理全部数据，也不证明行情完整。

**时间行为**：领域计算不自行 sleep；事件循环调度 next_deadline，定时唤醒只触发状态评估。超时、取消、重连使用 DST time/TaskGroup 等锁定公共机制，墙钟跳变不能改变已接受事件的源时间或放宽覆盖；绝对截止到单调 timer 的转换与再次校验必须确定。真实 wall-time 产生 ts_init，测试/历史重放使用显式注入的时间及原始记录，按同一接纳/结算顺序运行。TTS 250ms quiet period 仅是特定版本的经验性兼容措施，等待无回调不证明原生线程结束；继续独立研究 Release 结果、资源所有权和关闭失败，不能开放新旧句柄错误重叠。连接/订单/对账绝不可用固定 sleep 替代真实回报或 Core 应用核验。

| ID | 测试场景 | 预期 |
|---|---|---|
| T01 | 无收盘证据，仅 grace 到期；与具有真实尾部证据的对照 | 前者不发布完整 Bar，后者按政策结算，时间不产生覆盖 |
| T02 | 截止时回调正在转换、入队竞争、持续新帧、恰好截止 | 明确本地 admission 切面和有限 drain，迟到不跨窗认领；不把本地 cut 当上游完整证明 |
| T03 | 截止同刻断线/溢出、旧代消息、Egress ACK 失败 | 对应连续性失效，窗口/盘口不假完整或假就绪 |
| T04 | 宿主虚拟 Clock 与 worker DST 时钟推进、历史回放、墙钟跳变 | 领域转换一致、单调超时独立、无真实等待或随机调度依赖 |
| T05 | 登录/订阅/查询/对账 ACK 缺失、迟到、重复；重试和限流 | 只有合法确认推进成功，timeout 仅失败/恢复，未知发送不盲重发 |
| T06 | TTS 原生 quiet period 到期但 Release 未结束 | 不视为释放成功、不复用未安全终止的资源 |

T01–T06 为新增独立验收，未运行。现有等待按语义保留或重构，而非机械删除 sleep。准确截止切面及实收参数为生产编码前验证项。

### 9.2 原生 SDK 所有权与关闭

现状 [NativeFront](../src/ctp_api/mod.rs) 将 API、SPI、flow TempDir 和 callback quiet 状态一起移交 Release 线程，使用 oneshot 等待 2 秒。正确部分：SPI 与 flow 目录至少存活到 Release 返回；动态库 keep_sdk_loaded 按 canonical path 进程级保留，避免原生后台清理使用已卸载代码。保留这些安全边界，不为移除全局业务状态而机械删除原生动态库 lifetime pin。锁定 ctp2rs [builder.rs](https://github.com/pseudocodes/ctp2rs/blob/2bad971d48d30ee5923f75e82f39dd58b8fe0af9/ctp-dyn/src/v1alpha1/builder.rs#L193-L230) Drop 使用 released guard；实际生成 API 方法、不同 SDK 版本的 Release 返回及后台线程契约仍需用构建产物/头文件与运行探针确认。Rust catch_unwind 不防止 C/C++ ABI 失配、segfault 或 native abort。

静态缺口：close() 先 take resources 再等待，超时后后台线程可能仍持有旧资源；其 Receiver 被丢弃后，后续 close/Drop 无 resources 不代表已释放。线程 spawn 失败回退同步 Release，可能使 Tokio worker 阻塞且绕过后续 timeout。锁定 [TaskGroup](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/task.rs#L180-L335) 保证异步任务代次排空，不追踪被分离的 SDK Release 线程。故 TaskGroup drained != NativeFront released。现有 Worker 在部分 Release timeout 直接退出的正确保护要保留，但还需跨后续 connect/reset/recreate 的准入证据；不能仅用当前对象资源 Option 判断。

目标最小生命周期语义：未创建 → 活动（连接过程也占用原生资源）→ 关闭中（资源与完成凭证由明确 owner 持有）→ 已确认关闭；若原生结果未知则进入不可安全重开的隔离状态。不是要求四个 manager 或跨 crate 全局状态。原生资源只 Release 一次，关闭前立即失效当前代并停止新命令；原生 worker 退出、Release 完成和允许重开分别核验。保留可观察的完成凭证直到确证终止；Drop 仅发起保护性清理，不能声称成功。若无法保存/验证跨对象的原生隔离证据，首版在同一生命周期范围失败后要求进程退出/重新启动，不允许对象销毁后绕过保护。实际隔离范围依 SDK 是否存在共享全局资源验证；不要凭空要求独立 MD/Trader 之间互斥。线程创建失败不得在异步事件循环中执行可能无界的同步 Release；优先研究资源建立时预先确保关闭执行能力，或保留资源并进入不可重开失败状态；没有安全完成路径时明确进程级失败。禁止强行释放活跃 SPI、卸载 SDK、无界重试。TTS quiet period 保留为版本专属实证兼容措施而非终止证明。所有 unsafe 生命周期要有局部安全注释及真实版本依据。

### 9.3 回调、请求、流恢复与节流

SDK SPI 只做有界 owned 复制与交付，单一 owner 处理领域语义。现有 MD 1024、Trader 128 的容量是旧工程值，不是正确性证明。保留有界队列与 overflow 显式信号，测试空闲等待、最后一条消息丢失、发送边界与失效竞争；关键健康失效应能唤醒 owner 并及时关闭准入，不等下一次偶然回调。Trader 丢私有事件使账户权威连续性失效；MD 丢帧使对应观察/Bar/盘口失效；不得只记录日志继续。Receiver 已关闭时区分预期关闭和意外故障。热路径不跨 callback 等待 Core 或持有复杂业务锁；仅必要原生生命周期及 raw 订阅快照使用同步。现有 QueryPacing 在一个 TraderSession 内串行 request_id、间隔及 -2/-3 即时流控重试，正确方向保留；真实流控作用域、回报码语义、跨短期合约查询与实际账户会话、超时后的请求占用与 late response 要验证。不能从单 session 已限速推出同账户/前置/进程全部满足柜台限制。仅在实证存在共同限额时引入最小共享限流，不建立全局 QueryManager。查询过程中实时私有回报必须进入同一 owner；不能在等待查询结束/节流时把真实成交作为无关消息丢弃。单请求完成由 request id、error、last 与实际作用域确定，时间仅限等待。重试只针对确定未送达的可重试操作，不推广至未知报单。

当前 TraderSession::open 使用临时 flow 路径及 THOST_TERT_QUICK 私有/公有流订阅；不同 SDK 的 subscribe_private_topic ABI 不同。QUICK 不能作为历史回放覆盖证明，TempDir 也不提供跨进程流恢复持久性。不能直接切换 RESUME/RESTART 就宣称恢复正确：需验证每个 SDK/profile 的流模式、版本、回放边界、重复及漏回报、业务日与 flow 文件语义。若采用持久 flow，路径须按实际接入身份隔离、权限受控、避免并行写者；flow 是 SDK 协议游标数据，不是 §8.4 durable intent store。优先以完整权威查询、可核验私有流/历史证据建立收敛；根据实证选择最小 flow 策略。启动/在线恢复期间新私有回报不丢弃，未知覆盖阻断执行。保持 MD 与 Trader 独立连接/任务所有权。官方 TaskGroup/DST/backoff、ExecutionEventEmitter、标准 data/event sender 优先，按实际签名复用；不创建新的通用 runtime。

### 9.3.1 正式柜台认证、身份与交易准入（2026-12-06 复审）

依据锁定 ctp2rs 所附原厂 [Trader API 6.7.13 头文件](https://github.com/pseudocodes/ctp2rs/blob/2bad971d48d30ee5923f75e82f39dd58b8fe0af9/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcTraderApi.h) 及 [Struct 定义](https://github.com/pseudocodes/ctp2rs/blob/2bad971d48d30ee5923f75e82f39dd58b8fe0af9/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcUserApiStruct.h)：ReqAuthenticate 含 BrokerID/UserID/UserProductInfo/AuthCode/AppID，响应含身份及 App 信息；ReqUserLogin 另有产品信息、协议、终端地址、动态密码等字段。RegisterUserSystemInfo 明确为中继服务器多连接模式，认证后登录前；SubmitUserSystemInfo 为中继服务器操作员登录模式，操作员登录后上报。不因“穿透式监管”一词就给所有直连客户端强制调用中继接口，也不得伪造终端信息。生产首版以真实直连客户端为主，具体期货公司要求的终端采集组件、产品标识、认证与登录参数依其正式接入资料核实；若必须支持未实现的模式，则该部署不可就绪。没有真实证据时不声称免认证适用于实盘。

现有 trader.rs::Callbacks 忽略认证 response payload；Login 只保留 TradingDay；session_valid 初始 true；账户快照丢弃 BrokerID/AccountID/交易日；查询直接用 credentials.user_id 填 InvestorID。MD login 亦需回查正确会话身份。目标最小契约：
- SDK/ABI 已验证后创建唯一会话，注册 SPI/前置与流模式再 Init；等待本代连接事件。需要认证的 Trader 必须先取得本代、对应 request_id、无错误、终止且身份/应用字段匹配的认证回报，再按部署契约完成确实需要的终端步骤。未成功不得登录；无认证仅限明确获准的配置，不在认证失败后降级。
- 登录成功必须保留并核验响应中真实 BrokerID/UserID、合法 TradingDay、Trader FrontID/SessionID/MaxOrderRef 等原生会话事实；不由本地 wall clock 或旧会话猜业务日，不把 MaxOrderRef 当跨账户全局 ID。认证/登录缺 payload、错误身份、迟到旧代、断开、回调丢失均不得建立有效会话。MD 只保留其实际响应及业务所需字段；无需将 Trader 特有身份强加给 MD。
- UserID 是登录身份，InvestorID 是交易查询主体，AccountID 是资金账号；Nautilus AccountId 是稳定宿主标识。首版只支持明确的一对一账户绑定，值可相同但必须由部署资料及查询回报证实；请求根据 InvestorID 等实际字段填充，回包按真实身份/交易日/币种核验，不以相同字符串推导权限。全账户覆盖与账户绑定按 §7。
- Trader 连接/登录只建立会话，不代表结算完成或可交易。原厂头文件提供 ReqSettlementInfoConfirm；先查询本业务日适用的实际结算确认状态，按期货公司要求和用户已授权策略处理确认，不能将只读启动变成自动确认结算的写操作；缺确认/权限/账户风险/恢复证据时保持只读或拒绝执行。不将 TTS 模拟结算行为当正式柜台授权。明确结算确认日期/编号等真实证据及跨日重新核验规则，具体是否需确认与步骤由柜台正式资料冻结。
- 不把所有上述事实包装成新的公共通用 FSM。原生 session owner 保存必要登录事实，账户 owner 保存独立交易准入事实；复用 Nautilus 生命周期、已有回调关联和错误处理。原生 connected、logged-in、account bound、settlement allowed、reconciled/可发送是不同谓词，不是一个初始 true 的 bool。超时/失败不产生成功事实。

### 9.4 SDK 使用契约与正式柜台验收

项目交付对象是期货公司正式 CTP 柜台。TTS、SimNow、LocalCTP 是验证环境，不决定 Adapter 的生产接口。原有根包默认无 SDK、按测试环境命名 feature 的做法已在 P1.1 实现候选中替换，见 §10.1.29；仍待本地编译验证。

锁定 Nautilus 4fe0e3c…、ctp2rs 2bad971d…；不修改两者。**nautilus_ctp 是 ctp2rs 的调用者，不是绑定生成器或 SDK 管理器。** 按其公开 Cargo feature 与 Rust API 使用匹配的原厂或兼容 SDK；头文件选择、绑定生成、C++ ABI、符号解析和原生库加载实现归 ctp2rs。Adapter 不重复实现这些职责。若公开接口存在真实缺陷，记录可复现问题，优先上游修复或评估依赖选型；不默认在 Adapter 内新增补偿框架。

目标根包 default=["ctp"] 映射原厂 ctp2rs/ctp_v6_7_13；openctp 是显式兼容 feature（--no-default-features），无 SDK 路径继续用于纯 Rust 模块回归。两个根 SDK feature 互斥；独立消费者使用匹配的 feature，按正常 Cargo 依赖解析确认无混版。不建立运行时多版本选择器。6.7.13 为现有首版候选，实际期货公司认可版本仍需确认；需要其他版本时按实际使用需求扩展。

运行时只需对应动态库路径、前置、凭据、认证参数和 SDK production_mode。MD/Trader 按实际所需分别接入；正式柜台与原厂仿真/测评可使用同一 ABI 相容构建。production_mode 传给 SDK，不代表交易准入。正式接入按期货公司要求取得认证、账户绑定、结算与交易权限证据；模拟成功不证明正式可交易。

使用 ctp2rs 的公开 Builder、API、SPI、请求与回调；连接时处理构造失败、空 API、登录错误和实际会话生命周期。保留 §9.2 的 API/SPI/flow 资源所有权及已有实证 native 生命周期保护，避免未确认 Release 就重开；这属于 Adapter 作为调用者的资源管理义务，不扩展为通用 loader。已有兼容 workaround 按真实版本和故障证据审查，不机械删除也不普遍施加。不得把 catch_unwind 当作 native 安全证明。

部署使用来源可信且与编译版本匹配的 SDK，按依赖公开说明准备环境；记录常规版本、构建命令和运行证据即可。已有历史 SDK 指纹保留为实验溯源资料，不转化为公共配置、运行时哈希准入或重复 ABI 测试。删除旧 §9.4.1 自定义头文件/符号/ABI 预检方案；不新增 SHA-256 依赖、SDKManager、额外构建器或绑定校验器。

验收只针对 Adapter 的实际使用能力：原厂默认构建、显式 OpenCTP 构建、无 SDK 回归、互斥配置、真实 API 构造/连接/认证/登录/查询/关闭，以及后续交易与恢复。按已知匹配 SDK、真实账户权限和环境分别验证；先只读，再独立授权的交易验证。不要求证明 ctp2rs 所有内部实现正确，也不将模拟柜台测试等同生产交付。

| ID | 输入/对照 | 独立预期 |
|---|---|---|
| S01 | 单合约/多合约、跨 venue、同 wire symbol、其他 Adapter 共存 | 唯一配置类型与稳定关联，错误配置拒绝，不误路由 |
| S02 | 数据 bootstrap 临时 Trader、额外账户合约、实际两个账户 | 会话职责和完整账户风险独立，限额与元数据交付可证 |
| S03 | 构造/登录/订阅失败、重复 connect、stop/reset/dispose、重连 | 无重复 owner，准入与连接/就绪分离，错误可见 |
| S04 | Release 超时、Drop、线程 spawn 失败、旧 callback/重新 create | 原生资源不提前释放；不阻塞事件循环；未知终止不重开 |
| S05 | MD/Trader 队列溢出、最后事件丢失、关闭竞争、Egress failure | 及时失效；不再发布假完整/假就绪；真实回报可恢复 |
| S06 | query 流控/late response、超时/取消、期间私有成交 | 明确 request 生命周期及限速作用域，不丢实际成交，不盲重发 |
| S07 | QUICK/RESUME/RESTART、临时/持久 flow、重连/重启/日切 | 实收覆盖、重复与历史证据可核验，不把 flow 当意图存储 |
| S08 | 默认原厂构建、无 SDK、显式 OpenCTP、冲突 feature、匹配 SDK 的实际接入 | 默认提供生产 Adapter 接口；公开接口可用，构造及连接错误可见；正式柜台认证/只读与模拟证据独立验收，不自动开放交易 |

S01–S08 未执行；生成绑定和真实 native Release/流模式仍待验证。至此配置和 SDK 静态职责设计完成，但实际接入和原生生命周期安全门禁未关闭。

## 10. 实施顺序、验证依赖及文档维护

D0.1/0.2 领域与整体架构、D1.1 行情、D1.2 Calendar/Bar、D1.3 Account/Routing、D1.4 Execution/Recovery、D1.5 Config/SDK 的静态设计已覆盖全部模块。**静态审查完成不等于冻结或生产编码开放。** 当前进入 D1 验证收敛阶段。第 0 节生产编码门禁不变；区分前置可行性证据与重构后验收，避免要求未实现的生产代码先通过自身测试形成循环。已有研究探针可复用，扩展独立验证不等于修改生产实现。确实需真实 SDK、市场样本、账户或本地编译的证据在有相应环境时完成，不猜测。

### 10.1 前置可行性验证（D1-V）

| 批次 | 必须证明的事实 | 关联验证 | 依赖 |
|---|---|---|---|
| V0 | 锁定依赖可复现、Adapter 与探针可构建，实际 SDK 公开接口及 Release 资源生命周期 | S03/S04/S08、T06、ENG-01/03 | 本地 Rust、两套 SDK、故障注入 |
| V1 | provider account 与真实市场路由、Core 账户级权益/风险、额外合约交付、公开执行/报告接口 | C01–C06、A02–A04、X01/X02/X05/X06/X07、S01/S02 | V0 Rust 基线；独立真实 LiveNode 人工输入，不需真实报单 |
| V2 | CTP 原始时间、累计量额/盘口、业务日、竞价、收盘和 WH6 实收口径；Core Quote/Trade 消费 | M08–M14、B01–B15、T01–T04 | V0 SDK；真实同源记录与已验证 Calendar；Core 消费探针可与 V1 并行 |
| V3 | 真实账户身份、资金/保证金/费用、同桶冻结、原生订单键和真实查询/私有流切面 | A01/A05–A12、E01–E14、R01/R02/R03/R04/R09、S06/S07 | V0/V1；非空真实模拟柜台样本与结算证据；明确允许的模拟操作 |
| V4 | 耐久原生意图、Core 应用确认、合法 OMS/外部归属、未知提交/重启与恢复失败边界 | R03–R10、X01–X08、T05、S04–S07 | V1/V3 语义；独立故障注入及真实节点探针 |

表中用例为相关需求映射，不声称全部用例可在 D1 原样运行；先通过最小探针证明上游机制、源字段和关键不变量，明确限制后冻结设计；D2 再执行真实新生产实现的完整验收。人工 fixture 不能替代柜台事实，历史研究记录不能冒充当前测试。无实收证据的能力保持禁用。涉及真实账户、外部交易动作的验证不得因设计授权自动执行；首选模拟环境/已记录数据。

### 10.1.1 V0 基线核验记录（2026-12-06）

基线 main@75ee2c2f00f6a719fb3bab384b88aafb58c51d3e。本次通过 GitHub 读取真实 Git tree 和文件，逐一检查根工程与四个独立探针的全部 5 份 Cargo.toml、5 份 Cargo.lock 中 Nautilus 与 ctp2rs Git source/revision，10 份均无版本混用（静态 PASS，仅限此断言）。Nautilus=4fe0e3c3b60f05b31f8682f24609d5914ddd4267，ctp2rs=2bad971d48d30ee5923f75e82f39dd58b8fe0af9。tts-node 间接依赖 tts-probe 的默认 tts feature；根工程的 SDK feature 与独立探针 feature 不是同一命名。未修改 Cargo 或升级任何依赖。

| 工程 | 锁定版本检查 | 实际验证用途 |
|---|---|---|
| 根工程 | 两种依赖一致 | 公共注册、Calendar、撮合反例、实际 Adapter 两套 feature |
| semantic-probe | Nautilus 一致，无 ctp2rs | 无 SDK/账号的真实 LiveNode 人工语义算例；session-backtest feature 另验回放 |
| persistence-probe | Nautilus 一致，无 ctp2rs | Core 事件与 Bar 持久化/恢复；按独立 README 核验服务依赖 |
| tts-node | Nautilus/间接 ctp2rs 一致 | 真实节点生命周期、原生回报离线恢复、模拟交易探针（有单独安全门禁） |
| tts-probe | ctp2rs 一致，无 Nautilus | SDK 版本、加载、连接、只读字段、模拟协议实验；tts/simnow/localctp 分别构建 |

当前工具环境：Git 可用，cargo/rustc 不在 PATH，GitHub git ls-remote 失败（DNS），已检查的 /mnt/data、/opt 范围内未发现项目或 thost SDK 动态库，既有实收样本 target/test-environment-state 与 target/validation 未挂载。GitHub API 可读取源码，不等同本地可构建环境。V0 Rust 构建、ABI/Release/故障注入均 BLOCKED/NOT_RUN；V0 不通过，不开放生产编码。没有读取凭据、连接柜台或发送订单。本轮只同步基线与复用计划。

**复用现有验证资产，不重建通用 probe 框架。**

| 后续批次 | 现有资产 | 新增重点 |
|---|---|---|
| V0 | [环境准备](validation/results/environment-preparation.md)、[SDK version probe](../validation-probes/ctp-sdk-version.rs)、[tts-node](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/validation-probes/tts-node/README.md) lifecycle、[tts-probe](../validation-probes/tts-probe/README.md) SDK smoke | 真实两版本构建、Release 完成/超时/Drop/spawn fail 的独立故障证据；旧 smoke 正常退出不证明异常安全 |
| V1 | [semantic-probe](../validation-probes/semantic-probe/README.md)、tests/integration/venue_routing.rs、funds-fees、order-intent、submit-gate、close-buckets | 一个 provider account 跨真实 venue 路由、共享资金、原生报告与 Core 核验；原单交易所 probe 不等价 |
| V2 | tests/calendar.rs、tests/ctp_trade_matching.rs、session-bars、compare-rb2701-calendar-bars.py、[已有恢复故障](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/ctp-recovery-faults.md) | 观察连续性、单边 Quote/LAST 消费、缺口与独立 WH6 对照、截止竞争 |
| V3 | tts-probe 只读字段与保证金/手续费率采集、[最终跟进记录](validation/results/ctp-final-followup.md)、[字段差异](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/ctp-position-offset-differences.md) | 多市场资金/身份、实际费率与结算、同桶冻结及流模式/查询边界，按证据限定能力 |
| V4 | persistence-probe、accepted-recovery、close-reconstruction、tts-node native cold recovery / query race、verify_account_recovery.py | durable intent 崩溃切面、真实应用 receipt、未知提交保护与原生关联；既有局部成功不能替代新架构验证 |

现有人工 fixture 与 results JSON/Markdown 属于可追溯的历史证据；多数原始 SDK 记录仅保存在本地 target，未在本轮重新取得。不能将合成 fixture 当实收记录、旧探针 PASS 当新架构 PASS。补充真实样本时记录来源、SHA-256、实际 SDK/profile、业务日、采样/请求范围、原始数据访问边界及脱敏规则。

本地验证起始命令（在仓库根目录；先恢复依赖缓存或允许网络，SDK 头文件和库按各自环境准备；命令尚未执行）：

```bash
git rev-parse HEAD
rustc -Vv
cargo -V
cargo test --locked --no-default-features
cargo build --locked --manifest-path validation-probes/semantic-probe/Cargo.toml
cargo build --locked --manifest-path validation-probes/semantic-probe/Cargo.toml --features session-backtest
```

SDK 构建分别使用各自 CTP_API_INCLUDE_DIR 与独立 CARGO_TARGET_DIR，依 [环境准备](validation/results/environment-preparation.md) 和 [tts-probe README](../validation-probes/tts-probe/README.md) 选择匹配 LIBCLANG_PATH、SDK 文件和哈希。根工程分别运行 cargo test --locked --no-default-features --features ctp-tts 与 ctp-simnow；不使用 --all-features，不执行 ignored 在线测试，不从设计授权推导模拟/实盘报单授权。tts-node 构建用 TTS 6.7.11 头文件；tts-probe 的 simnow/localctp 需 --no-default-features 和各自 feature，不与默认 tts 混合。persistence-probe 按其 README 的独立目标目录和服务准备。已存在缓存时可加 --offline，但不能以 --offline 失败直接判定代码错误。下一次记录实际命令、Git SHA、rustc/cargo、SDK/头文件版本、日志和退出码；没有实际执行的项目保持 NOT_RUN。

在 V0 环境阻断解除前可继续准备 V1 的无 SDK 原生公开接口探针和独立预期，但不宣称 V1 运行通过；优先复用 semantic-probe，避免增添生产代码或重复验证工程。V0 原生资源异常安全仍需独立证据。

### 10.1.2 V1 无 SDK 多市场资金探针

新增独立 semantic-probe binary [provider-account.rs](../validation-probes/semantic-probe/src/bin/provider-account.rs)，不改生产代码或依赖。合成 I1.SHFE/I2.DCE，DataClient venue=None，ExecutionClient venue=CTP，AccountId=CTP-PROBE，两个显式真实 venue 路由；完整空 mass startup、reported CNY 100000、合约 multiplier=1、初始保证金率=1、限价1000、A=60手，B=60手（route control=30）。原生 Core 负责路由/风险，synthetic client 仅记录抵达 transport 的命令及发合法模拟回报，不额外实现资金 gate。策略从 A 的 Submitted/Accepted 事件触发 B，不靠 sleep。五个独立进程分别运行（equity 使用非空双市场权威订单/成交/持仓报告，不发策略订单）：

```bash
cargo build --locked --manifest-path validation-probes/semantic-probe/Cargo.toml --bin provider-account
mkdir -p target/validation/provider-account
for case in route inflight accepted-stale accepted-reflected equity; do
  validation-probes/semantic-probe/target/debug/provider-account "$case" "target/validation/provider-account/$case.json"
done
```

如设置 CARGO_TARGET_DIR，调整二进制路径。使用 trace 核对真实 venue 路由、account 绑定、Core 看到的 free、A 的状态触发点、B 到达 transport 与否、实际 denied reason。route 是可到达正对照；inflight 与 accepted-reflected 预期 B 被拒绝，且拒绝原因需独立核对为资金而非错误路由；accepted-stale 若放行则记录原生资金缺口（不是系统安全 PASS），若拒绝须核对真实原因，不能由预期倒推结果。equity 独立正对照：两个市场各100手，开仓950/1020、标记1000，账户底数100000；全账户未实现盈亏3000、snapshot equity=103000，provider/SHFE/DCE equity 分别100000/105000/98000；要求实际 Core 应用恰好 TRADE-A/B、方向及数量正确、无 synthetic 多余成交、无未定价或陈旧估值。generate_missing_orders=false，用完整真实形状的合成订单/成交报告验证正常外部恢复路径。若无法恢复或值不同，记录失败及原因，不改期望迎合实现。此 probe 只覆盖 C01/C02/C03、A02/A04/A08/A09 的一部分；尚需两个账户、取消/查询、额外 instrument 覆盖、原生任务及全面启动应用核验。V1a 首次编译与运行由用户本地完成，结果见 §10.1.3；在线环境仍不运行 Rust，更新后的探针待本地复验。

### 10.1.3 V1b 本地运行证据与裁定（2026-12-06 记录）

用户提交本地终端日志，UTC 2026-12-05 17:26:51（Asia/Taipei 2026-12-06 01:26:51）；原始 UTF-8 文件 SHA-256=62d894ea9fb6f4576eb70e79e18551c9f74df284681e50ab116e1a1775692fcb。日志对应 V1a 五用例的命令及代码行为，预期基线 c1a85f1；用户未附 git rev-parse HEAD 或 JSON 结果，本次仅记录日志可证明内容，不声称已独立核验本地完整 SHA/输出文件。Nautilus 0.69.0，rustc 1.100.1，Ubuntu 24.04，standard precision，build --locked 成功（11.49s，unused LiveNode import）。真实 LiveNode + 合成数据；未接真实 CTP 柜台。原日志含环境标识，不复制完整日志到仓库。

| 用例 | 本地日志观察 | 裁定 |
|---|---|---|
| route | PASS_ROUTE；SHFE/DCE 共用 CTP-PROBE；60+30手均 Accepted | C01/A02 的该正对照通过；其他命令/账户/市场组合未证 |
| inflight | A Submitted；B 被 RiskEngine 以 INITIAL_MARGIN_EXCEEDS_FREE_BALANCE free=40000 margin=60000 拒绝；HARNESS_FAILURE | A08 所测原生资金拒绝行为已观察；探针整体未通过。推导最可能原因是保留未决提交引发 shutdown Err，待 JSON 或修正后复验 |
| accepted-stale | A Accepted 后 reported free=100000；B 60手仍获 Accepted；STALE_BALANCE_GAP_OBSERVED | A09/C02 条件风险已复现，原生 reservation 不足以覆盖 reported account 资金滞后；不是安全通过 |
| accepted-reflected | AccountState locked=60000/free=40000 先于 A Accepted；B margin=60000 被拒；PASS_RISK_CONTROL | A09 对照通过；不证明实际柜台总能按此时序更新 |
| equity | 收到2 order/2 fill/2 position；生成外部订单、两市场净仓各100、初始化2 open positions；有 Generated inferred fill 日志；无最终 verdict | C03 非空报告启动路径已观察，A04 完整 equity/真实 TradeID/无额外合成事件断言须核对 JSON；不因日志认定已应用推断成交，也不直接计通过 |

探针修正：锁定 LiveNode [finalize_stop](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/node/mod.rs#L2557-L2613) 在关闭边界仍有未决提交时返回错误，保留所有其他错误。inflight 原断言要求 Ok(Ok(()))，与故意保留 A 未决且 retain_unresolved_submissions=true 的用例冲突。修正后该场景仅接受精确的 A 单未决关闭错误且 A Submitted/B Denied，其他 timeout、报告、断线错误仍失败；保留资金拒绝原因与路由等断言，并输出状态及 shutdown 结果。未降低业务断言。equity 原实现成功分支写 JSON 但没有 println，补充明确 verdict，不改变数学预期及真实 TradeID 断言。删除 unused import。未复编译/复运行。

inferred fill 日志复核：[handle_external_order](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/manager.rs#L4886-L5106) 先准备真实 FillReport，计算 residual inferred_qty，再调用通用状态事件构造函数（该函数可能输出 Generated inferred fill 日志）；当 replace_inferred_fill=true 时，弹出暂存的 Filled 事件，再 push 已准备的真实 fills。requires_authoritative_fills=true 时有未覆盖量则 defer_terminal，不补推断残量。故该日志不是已应用推断成交证据；必须核验最终事件 TradeID、数量、费用及持仓。position-only synthetic 路径仍独立受限。equity 用例 on_start 请求 stop 触发 abort_started_trader 正常关闭路径，不能仅从该日志判定失败，也不是持续在线运行证明。

**资金裁定（依据实际 Core 反例）**：统一账户路由无需修改 Core；继续复用 reported account 及原生 reservation，但不能依赖其单独保证 CTP 的实际发送安全。首次支持增险执行时，必须具有真实资金反映证据，或在唯一账户 owner 的 SDK 发送边界保持保守的未反映风险门禁。优先采用一个尚未证实资金影响的增险意图时不允许下一增险请求实际发出；若拒绝后续命令，使用合法标准拒绝事件；不能通过延迟 Accepted、虚构 AccountState/free 或固定 sleep 将 Core 状态假装同步。权威资金查询时序/因果边界以及拒绝、撤单、部分成交、外部活动仍需 V3/V4 验证；不能只比较余额或本地 revision。未证明时保持门禁，不预设全量通用资金管理器。A09 风险事实已确认，不等于修复完成；AC-01 等原审查问题未关闭。

### 10.1.4 V1c 多账户路由与隔离（候选，未复编译）

锁定 [LiveNodeBuilder](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/node/builder.rs#L720-L783) 对多个同 provider venue 客户端要求显式 provider route 或 default；[register_venue_routing](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/engine/mod.rs#L618-L640) 不允许同 venue 重复指向不同客户端。[find_client_for_command](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/engine/mod.rs#L2431-L2498) 优先已注册的显式 ClientId，其次账户 issuer 对应 client/route，再 instrument venue，最后 default；同 issuer 多账户不能靠 account_id 单独路由。RiskEngine 对已有 order.account_id 优先，对未绑定订单按显式 client/venue route/default 选资金，[Cache::account_for_venue](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/cache/mod.rs#L7794-L7823) 在 issuer 多账户时返回 None。不得为使 issuer 单值而制造虚拟资金账户。

据此裁定多账户部署：保留统一 CTP provider 及不同真实 AccountId/ClientId；明确默认路线唯一或显式 provider route，其他真实账户使用明确 ClientId。对所有 SDK 命令，尤其 QueryAccount、QueryOrder、CancelOrder、批量命令，核验账户、原生关联、命令目标与客户端一致，错配拒绝、不改投；查询错误不能伪装空结果。不要假设 Core 已完成所有归属校验（handle_query_account/cancel_order 只是调用选定 client，见 engine/mod.rs 2846–2863、3039–3062）。MassStatus 源验证亦有兼容性 warning 路径，Adapter 必须先验证实际账户与原生身份（§8）。明确 ClientId 是多账户调用方契约，不新增通用 Router。

在已本地编译成功的 provider-account binary 基础上新增三场景。两个不同账户均为 CTP issuer，支持相同 SHFE/DCE；A 有显式 market routes 及 default，B 不重复注册 venue。A 60手、账户权威 free 更新为40000，B 对同一 I1.SHFE 显式选择其 ClientId 再提交60手。每场景真实 Core 路由、账户资金与状态以 Cache/trace 观测；人工执行端只记录命令和注入事实，非实际柜台。

| 用例 | 独立预期 |
|---|---|
| two-accounts | B 有独立100000可用，A 的60000占用不影响 B；两单分别绑定真实账户与 client；仅指定 B AccountId 的查询落到 A 时被拒绝，显式 B ClientId 的查询进入正确人工 transport |
| two-accounts-low | B 独立40000资金，同样60手订单被真实 RiskEngine 资金不足拒绝，不到 transport；A 的余额不能借给 B；查询同上 |
| ambiguous-accounts | 同 provider 多客户端、无 provider route/default，builder 因明确 CTP 歧义错误拒绝，不启动 |

C04、A02/A03 部分验收，拒绝错误查询的 guard 仅是独立探针示范，不是生产实现。实际 cancel/list/query_order 路由、同 native ID 跨账户恢复冲突、其他 Adapter 共存、C05/C06 额外合约与应用核验仍待验证。新代码未编译/运行；此前 V1b 修正未复验，V0 SDK 门禁未关闭。为减少本地往返，统一执行本 binary 的八场景并保留每个 JSON、实际 exit status（不能只看末项），在具备本地环境时再执行：

```bash
export CARGO_TARGET_DIR="$PWD/target"
cargo build --locked --manifest-path validation-probes/semantic-probe/Cargo.toml --bin provider-account
mkdir -p target/validation/provider-account
for case in route inflight accepted-stale accepted-reflected equity two-accounts two-accounts-low ambiguous-accounts; do
  target/debug/provider-account "$case" "target/validation/provider-account/$case.json"
  printf '%s exit=%s\n' "$case" "$?"
done
```

### 10.1.5 V1d 启动元数据与报告应用边界（候选，未复编译）

锁定 LiveNode [startup reconciliation](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/node/mod.rs#L914-L1058) await generate_mass_status 后直接对账；普通 DataEvent 入队到该方法返回之间没有 Core 数据消费步骤。不能在该方法内等待只能由后续宿主事件循环完成的 instrument ACK。已确定首版安全路径为预先加载真实全账户所需定义（包括未订阅/未开放报单市场），在构造 mass 前用宿主只读 CacheView 检查齐全；新增合约仅通过经证明的公开入口及明确应用阶段补齐，不直接写 Cache。若仅支持静态定义装载则按实际账户暴露建立部署约束，缺定义返回 Err 阻止启动，而非过滤报告或等待固定延迟。未证实时加载机制不作为 D2 首版必要条件。实际动态账户变化仍须恢复，不能假设初始范围永远完整。

新增独立用例（同 provider-account，无 SDK）：
- metadata-ready：定义 I2.DCE 已随启动 bootstrap 加载，但没有 QuoteTick 或策略订阅；完整非空 mixed mass 仍须恢复两市场订单/真实成交/持仓，不能依赖行情订阅；无价格时不强制得到与 equity 用例相同估值。
- late-definition：I2 定义直到 generate_mass_status 才由普通 DataEvent sender 入队；记录发送前及一次 scheduler yield 后 CacheView 观察。若仍缺定义则主动返回明确 Err，要求策略未启动。该 probe 验证普通队列边界与安全拒绝，不证明所有公开加载方式均不可能。
- mass-none：人工客户端返回 Ok(None)，观察策略仍启动（不得将该结果当账户恢复通过），与其他用例的完整空 mass 和 late-definition 的 Err 对照。

真实外部订单回填 hook 在 equity/metadata-ready 记录实际 Cache 中订单状态、账户、venue ID、instrument 和来源 client；要求两个 Filled 订单关联均已应用、最终成交身份和量价精确、无额外成交。该 hook 只证明特定外部订单应用观察，不能作为所有资金/持仓/报告应用的通用 ACK。对整体收敛的 receipt 仍须 V4 实证。保留原 equity 数学断言；新增元数据用例不放宽旧用例标准。

上述三个新用例、V1c 三场景及 V1b 修正统一待本地验证。当前 binary 共11种场景，不连接柜台。执行命令为 §10.1.4 的 build，将 for case 列表扩展为 route inflight accepted-stale accepted-reflected equity two-accounts two-accounts-low ambiguous-accounts metadata-ready late-definition mass-none。所有 JSON/退出状态及 git rev-parse HEAD 保留。前置 V0 SDK、V2 市场实收、V3 原生资金/订单、V4 耐久与恢复仍未完成；不开放生产重构。

### 10.1.6 V2a 原生行情消费者反例（候选，未编译运行）

复用 semantic-probe，新增 [market-consumers.rs](../validation-probes/semantic-probe/src/bin/market-consumers.rs)，直接调用锁定 Nautilus Cache 与公开 BarAggregator（不修改 live Core Cache，不依赖 SDK、无需新依赖）。验证的是标准类型及消费者行为，不是 DataEngine 事件交付、Adapter 的实现正确性或真实 CTP 字段口径。

| 独立场景 | 输入与预期 |
|---|---|
| quote-last | 双边3100/3102先建立MID3101、LAST缺失；增加外部LAST Bar不产生Cache LAST；停止发布Quote保留旧报价；单边3100/0，20/0，Cache ASK=0、MID=1550且MID tick bar受污染；真实形状TradeTick LAST3100之后新报价3200/3202不刷新LAST |
| trade-bars，等额反例 | 三个独立成交3099×1、3101×1、3100×1与折叠3100×3均量3、价量积9300、末价3100；3-TICK真实输入形成1根、折叠0根；3-VOLUME及9300-VALUE两者都形成1根，但真实OHLC=3099/3101/3099/3100、折叠全3100 |
| trade-bars，不等额反例 | 3101×4、3100×1与3100×5，量5相同、价量积15504与15500；15504-VALUE仅前者触发Bar；价量积为Core算法的price×size，不宣称为CTP实际Turnover（还需乘数及原生口径实证） |
| aggressor | NoAggressor 5手本身不触发1-TICK_IMBALANCE，随后真实形状Buy 1手触发且聚合量包含之前未知方向5手；未知方向不能解释为零成交，也不是有效主动成交方向 |

源码：[QuoteTick](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/data/quote.rs#L70-L100)、[Cache::price](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/cache/mod.rs#L6907-L6974)、[BarAggregator](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/data/src/aggregation.rs#L65-L111)、[TickImbalance](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/data/src/aggregation.rs#L565-L605)、[ValueBar](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/data/src/aggregation.rs#L990-L1050)。[Portfolio::get_price](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/portfolio/src/portfolio.rs#L3238-L3292) 有零价/size及合约价格域保护与LAST/Bar fallback，而 [OrderEmulator](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/order_emulator/emulator.rs#L1023-L1054) 直接写入报价和LAST。不能将某消费者保护推广到全部消费者。

**可直接裁定的领域约束**：Snapshot-derived TradeTick 不是逐笔成交；即使量、末价、累计成交额一致，仍不证明区间成交路径、逐笔次数、主动方向或可成交流动性一致。普通 TradeTick 兼容投影只能在明确订阅、经证实的计量与归属契约下提供；不作为精确 tick/value/imbalance bars 或真实成交驱动撮合的保证。V2b 修订：默认正常响应标准 TradeTick 订阅，不额外设置默认关闭开关；不因 LAST 消费需求虚构首帧、零量或跨缺口成交。实际默认订阅行为与 Core 自动订阅/回测配置仍需端到端核验后冻结。单边 book/raw 优先；双边 Quote 的空侧用零不满足 MID 语义，停止 Quote 更新也不是清除 Cache。禁止以假价格、假 MarkPrice 或直接改 Cache 解决。真实 stop/emulator、Portfolio fallback、L1 撮合与新旧订阅状态仍需独立探针。原 [ctp_trade_matching.rs](../tests/ctp_trade_matching.rs) 已有1/5/0手撮合反例，复用，不重写测试引擎。

本地与 V1 一起执行（从根目录、设置 CARGO_TARGET_DIR）：

```bash
export CARGO_TARGET_DIR="$PWD/target"
cargo build --locked --manifest-path validation-probes/semantic-probe/Cargo.toml --bin market-consumers
mkdir -p target/validation/market-consumers
target/debug/market-consumers target/validation/market-consumers/result.json
cargo test --locked --no-default-features --test ctp_trade_matching
```

成功 verdict 表示消费反例得到确认，不等于行情安全通过。若 API/断言不符先诊断探针或更新有证据的设计。此轮未编译/运行；V1b/d 尚待本地复验。后续 V2b 聚焦单边盘口在实际 matching/emulator、DataEngine/Egress 的消费与失效，以及原始样本、日历/Bar 证据矩阵；不把合成反例当实收 WH6 证明。

### 10.1.7 V2b TradeTick 发布方向及执行消费者（候选验证）

上一轮研究范围收敛：CTP 时间 Bar 由 Adapter 按业务日/交易时间、统一观察与覆盖证据独立聚合，使用标准 LAST-EXTERNAL Bar；不使用原生 TimeBarAggregator 或 BarBuilder 构造生产 Bar（BarBuilder::new 要求 INTERNAL 且持有自身空棒及时间状态）。[已有 session-bars 实验](validation/results/session-bars.md) 的10组原生配置3组匹配人工黄金预期，7组差异；不是聚合器一般正确率。[WH6 同源验证](ctp-bar-aggregation.md) 跨六所15个合约的30m 3030/3030、1h 1547/1547，支持既定分窗而非真实逐笔还原。原生 tick/value/imbalance Bar 反例仅保留为数据语义/非承诺能力证据，不作为正常发布 TradeTick 的阻断，也不扩展为 CTP 当前功能验收。

**发布契约裁定**：正常支持 Nautilus SubscribeTrades，包括 OrderEmulator 的自动订阅；无需另行 opt-in 才让标准消费者工作。不无条件广播，遵守有效订阅实例、当前代、已验证正累计增量、有效 LastPrice、计量作用域及连续性；NoAggressor、synthetic ID、真实观察时间。首帧、恢复重定基、无可信正差、缺口不得伪造成交。Bar 不依赖 TradeTick。未订阅期间旧 Cache LAST 不自动更新；首帧真实 LastPrice 可用不代表存在合法 TradeTick。不能为 LAST 伪造零量/1手，不以 MarkPrice 冒充。正常提供与保证任意消费者安全是两件事。

锁定源码的消费语义：
- [RiskEngine::market_order_price](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/risk/src/engine/mod.rs#L1622-L1661) 先选对应方向 Cache price，再 LAST，再外部 Bar；报价优先，且此函数未检查 zero/size/freshness。不能把 Portfolio 的零价保护推广到 RiskEngine，不能依赖 LAST 自动覆盖陈旧 Quote。首版已限定限价 Day 等指令；市价单、依赖市场价格的 trailing 等能力独立验收。
- [OrderEmulator](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/order_emulator/emulator.rs#L606-L638) LAST_PRICE 自动订阅 TradeTick；on_trade_tick 只更新 last 后迭代，不消费 size/aggressor。初次提交/恢复会 seed cached trigger price（1878–1892），不检查报价或成交年龄；on_quote_tick 写入原始 bid/ask 并迭代（1023–1053）。[OrderMatchingCore](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/matching.rs#L421-L439) 对已存在价格直接比较，缺侧零可错误满足 Sell stop。静默不发不撤销旧 cached/core price。实盘触发是生成本地释放命令，不是市场成交；有效 sampled LastPrice 对应触发点，不保证快照间遗漏的触发机会。仅在当前市场数据有效性、触发及释放路径得到证明时开放原生 emulated stop/trailing。不能通过 SDK 报单 gate 反向宣称阻止了已发生的本地 Released；即使 gate 拒绝，条件单状态仍可能已改变。故首版未验收 emulated order 能力以部署/策略使用契约限制，不修改 Core，不重造通用 emulator。
- [MatchingEngine::process_trade_tick](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/matching_engine/mod.rs#L2458-L2486) 在 trade_execution=false 时仍 set_last_raw，然后调用 [process_non_executable_trade_tick](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/matching_engine/mod.rs#L2543-L2558)：L1_MBP 更新 book 对应价格但该分支不 iterate；非L1执行 LAST stop triggers mode。不能承诺仅关闭 trade_execution 就保留全部 LAST stop 行为。trade_execution=true 时 NoAggressor 将两侧临时设为 trade.price（2561–2607），使用 trade.size 驱动匹配，因此量价折叠影响回测成交。实际 CTP live 柜台成交是独立 execution callback，与行情 TradeTick 无关。模拟使用真实单边 book/quote 驱动的优先方向仍需核验 L1/L2、bar_execution、queue、stop、缺侧和断流，不把关闭 trade_execution 当成全套回测真实性保证。

在已有 [ctp_trade_matching.rs](../tests/ctp_trade_matching.rs) 新增真实 OrderEmulator 独立反例，复用根工程依赖及 FuturesContract；人工 Risk endpoint 仅记录释放命令（不模拟通过风控或成交）。调用原生 handle/execute 与 tick 接口，不修改 live Core。四个用例分别核验：LAST_PRICE 自动订阅、quote 跨阈值不触发、正量 NoAggressor 的实际价格跨阈值触发；旧 cached LAST 可能立即释放新条件单；缺侧 bid=0 可能误释放 Sell stop；抑制单边 Quote 后旧 bid 仍可能释放新条件单。记录精确预期 Released 状态及真实 SubmitOrder 命令；若锁定版实际不同则分析真实原因，不降低标准。上述预期是待运行的源码推导；其中风险反例成立不代表安全通过。后续只在实际数据交付/失效和回测消费机制上补充必要探针，不重写已存在的原生 Bar 试验。V2b 未编译、运行；本地统一使用 cargo test --locked --no-default-features --test ctp_trade_matching（包括原有 1/5/0 撮合对照）。当前不开放生产编码。

### 10.1.8 V2c 行情有效性与失效边界（静态裁定，独立验证候选）

锁定版公开接口核查：
- [DataEngine::disconnect](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/data/src/engine/mod.rs#L717-L743) 断开客户端，不清空对应 Cache 价格；普通退订不撤销历史价格。CacheView 只读，Cache::purge_instrument 会同时移除定义、盘口、行情、Bar 等，且受非终态订单/仓位约束（cache/mod.rs 2255–2310），不是行情失效 API。禁止 purge/reset 或直接修改 Cache 来解决断流。
- [InstrumentStatus](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/data/status.rs#L25-L88) 表达实际市场状态；[DataEngine](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/data/src/engine/dispatch.rs#L194-L219) 缓存/发布状态、特定情况移除 option chain 成员，不使 Quote/Trade 或 OrderEmulator 价格失效。不能把本地接入断开伪装成交易所休市/停牌。
- [BookUpdater](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/data/src/engine/book.rs#L934-L1030) 清空/删除盘口并在双边均存在且 size 非零时派生 Quote；一侧消失不发布新 Quote，也不撤销旧 Quote。派生 Quote 对相同价量去重，不保证每次源端重新观察都更新时间。OrderEmulator 的 on_order_book_deltas（emulator.rs 991–1021）只更新 Some 的一侧，缺侧保留旧值。清空盘口不是所有价格消费者的失效事件。
- 官方 [OKX reconnect](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/okx/src/data.rs#L1163-L1182) 清理 Adapter 内部 quote/funding cache、重置 book sequence 并等待 snapshot；相应测试防止跨代拼 BBO。IB depth 流在原生 reset 后清除盘口（streams.rs 1945–1953）。复用其分代/快照原则；不把内部清理解释为 Core Quote/LAST 已清除。当前查阅的锁定公开路径未见通用逐合约行情失效事件，未声称未来所有版本不存在。

**裁定：历史观察与当前可用性分离，而不是修改历史。** Core Cache 的最后价格是最近已交付的历史观察；Adapter 对自己原生输入及投影负责，不重新实现 Core cache。正常市场空侧是可信盘口事实，可用 Book DELETE 或完整 snapshot 表达；断流/未订阅/非法字段是未知，不发布伪造零价、伪造空市场或伪造 TradeTick。断流后不继续增量拼旧盘口；新会话/重新生效订阅的第一份可信完整 book 用已有 CLEAR+ADD/F_SNAPSHOT/F_LAST 机制替换旧状态（可合法全空/单边，区别于未知）。首次可信 Quote 即使价量等于旧代亦须重新交付当前观察；若原生 DataEngine 派生报价去重，则不能将该路径视为 fresh proof。TradeTick 首帧仍只建基线，下一可信正差方可更新 LAST，不因刷新需求违反成交契约。已收线历史 Bar 不因断线改写；未闭合窗口按 §6 覆盖处理。

**复用已有 FrontStatus 和 SystemEvent（MD 当前裁定）。** [FrontStatus](../src/common/reconnect.rs) 通过 Nautilus SystemEvent 发布真实 MD 前置连接状态 ctp-md；不再创建逐合约数据/日历伪 Socket 端点。上游 [SocketState](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/messages/system/socket.rs) 明确定义 transport availability。真实连接、订阅、时间水位、投影有效性、Bar 计划覆盖是不同事实。合法有序的延迟帧不因固定源年龄被拒绝或重定基；日历检查、异常诊断及实际连续性保护保留。策略可订阅真实 socket 事件，但不能把事件当作缓存时效证明或应用 ACK；SystemEvent 与 Data 分属不同队列，不能据此保证原子交易门禁。执行侧状态与跨 MD/执行风险依赖仍需独立证明，不改 Core、不建全局 HealthManager。

**实际交易边界**：首版已限定显式限价/开平/撤单等已验收能力，独立区分账户/执行可用性和所需行情有效性。风险增加命令须满足 §7 的真实账户、资金、库存和命令所需价格证据；不因为行情断开无条件禁止已知真实订单撤单、也不把所有合法显式限价单都定义为依赖 LAST/双边 Quote。依赖即时有效市场价格的市价/trailing/本地 emulated stop 在未证明完整触发/失效契约时不得宣称支持；已存在本地条件单需由宿主使用公开取消/停止及明确部署政策处理，不能仅靠最后 SDK gate 阻止发送就宣称保护了订单状态。禁止以新通用 RiskEngine、OrderEmulator 或跨 crate 全局缓存弥补上游语义；不修改 Core。Backtest/Sandbox 按 §10.1.7 验证真实盘口/撮合模型，不自动复用实盘价格有效性结论。

**Egress**：复用现有有界批次设计方向；[Egress](../src/data/egress.rs) 目前通过同数据队列 ResponseEnvelope marker 与 msgbus response handler 观察 dispatcher 进度。已有测试人工取出 marker 后直接调用 send_response_envelope，只能证明本地计数；不能证明真实 runner/Cache/策略消费。对 generation、唯一 marker、回收 handler、实际 dispatcher FIFO/停止/错误及已排队旧事件建立独立验证，未过门禁不宣称可应用确认。旧代停止产生新事件不等于已发事件被撤回；同队列恢复屏障可证明前序 dispatch 结束的范围，不能证明所有消费者都成功应用，更不能给跨队列 system status 排序。不能把健康通知、订阅 ACK、队列 ACK、价格有效性混成一个 bool。

新增 market-consumers 的 book-status-retention 独立场景（原生 BookUpdater 与 DataEngine，不是 live 节点）：先双边 book 派生 Quote 与正常 TradeTick，删除 ask，CLEAR，真实形状市场 Close，再重建双边 book。预期 book 一侧/空本身正确，旧 Quote/LAST 仍在 Cache，InstrumentStatus 已应用但不清价，重新双边时仅 Quote 恢复、LAST 仍旧。复用此前 market-consumers 命令，输出独立 checks/JSON。此为上游消费边界反例，不是实际断线或端到端安全测试。尚未编译运行。M04/M05/M07/M08/M13/M14、T02/T03、S05 保持原验收要求；实际 runner egress ACK、重订阅与源端 sample/WH6 验证留在 V2 后续，不扩充新架构。当前无生产代码变更。

### 10.1.9 V2d 原生行情交付屏障与重订阅收敛（静态裁定，探针未运行）

现有 Egress 每256个 Data 事件插入同队列 terminal ResponseEnvelope，以 awaiting_ack 和一个复用 correlation 限制队列积压；实际上允许两批共512个 Data 加1个 marker。应保留有界交付目标，不再额外建立第二个 dispatcher。锁定 [AsyncRunner::flush_pending_data](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/runner.rs#L379-L409) 对 data_evt_rx 顺序 dispatch；[handle_data_event](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/runner.rs#L545-L558) 将 marker 交 DataEngine；[process_response_envelope](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/data/src/engine/mod.rs#L1977-L2059) 空 terminal 最终通过 msgbus 发送。[send_response_envelope](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/msgbus/api.rs#L1360-L1380) 先取走 terminal handler 再执行回调；[take_response_handler](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/msgbus/core.rs#L785-L790) 可显式移除。

**屏障语义仅为 dispatcher 进度，不是业务应用 ACK。** DataEngine 的 [Bar sequence validation](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/data/src/engine/dispatch.rs#L451-L502) 可在先前一根 Bar 之后拒绝乱序 Bar；Quote/Trade cache 插入失败亦可能仅记录错误后继续发布（dispatch.rs 124–151）。后续空 marker 仍可正常完成。不得据此认定前序每条行情已应用、已持久化、策略已成功处理，亦不证明其他队列事件完成。已排队的旧代数据不会因为 Adapter generation 改变而被撤回。必须在 owner 投影入口保证正确时间顺序；Cache::add_quote/add_trade 使用 push_front（cache/mod.rs 2694–2710、2754–2770），不可依赖 Core 自动丢弃旧行情。Bar timestamp 验证也不是交易时间/完整性验证。

现有复用同 correlation 并在回调内立即重新注册的方式，仅在当前严格单 marker、无重复且关闭清理成功时能区分 outstanding；重复旧 marker 或 teardown 的 handler 生命周期缺口不应被扩展为已验证的真实故障。重构候选：保留单 owner 的有界批次机制；每次需要独立恢复屏障时使用唯一 correlation，host 线程注册/清理 handler，worker 只持有 owned receipt；普通稳态批次继续使用经证明的最小机制，不强制每帧注册新 handler。若必须跨线程发起 marker 注册，先证明公开宿主入口，不从 worker 操作 thread-local msgbus。禁止用 sleep 等待 Cache 可见；等待仅限真实完成凭证或明确超时。现有 CtpDataClient begin_shutdown 已尝试 take_response_handler，但 try_borrow_mut 失败即跳过，且弱引用与 owner 关闭不能单独证明 handler 回收。所有关闭路径须可复验地清理或明确隔离，不能无界积累。

恢复顺序：停止旧代产生新投影，记录明确 gap；等待旧代已排队数据的必要分发边界（未证明则不把新代宣称为已应用），恢复实际订阅意图并核验当前 SDK ACK；当前代可信快照重新建立量基线、完整 book 和必要 Quote；Bar 未完成窗口按覆盖契约处理。旧代最后行情允许作为历史留存但不认证当前可用；正常退订只撤销对应投影意图，最后一个原生订阅引用释放时才解除 SDK subscription；实际 ACK 不能等同首份有效数据。单合约正常无成交不能靠伪造 TradeTick 恢复 LAST。首版在无公开端到端应用 ACK 时限制依赖新鲜 Core 价格的命令能力，不以全局交易禁止替代独立账户/订单语义。真实 Node live loop、停止/重连、队列溢出、数据与 system 通知跨队列竞争为后续实现验收；不新建通用协议或修改 Core。

新增 market-consumers 的 dispatcher-boundary 场景，使用真实 standalone AsyncRunner、DataEngine、Cache 与注册的 terminal handler，经公开 flush_pending_data 排空同一队列。先发有效 Bar(ts=10)、乱序 Bar(ts=9)、marker A，再发有效 Bar(ts=11)、重复 A、已移除 handler 的 marker、marker B。独立预期 A 回调观察1根而非2根、B观察2根、重复/已移除 marker 无额外回调、全部 handler 回收；该实验只验证原生单次 handler 及启动 drain，不是现有 Egress 实现或持续 live loop 的通过证明。无需 SDK/依赖变更。执行沿用 §10.1.6 的 market-consumers 命令，输出 dispatcher-boundary 独立 JSON；尚未编译运行。后续 V2 只剩真实样本/WH6 和涉及现有实现的故障验收，不能再用人工反例替代源事实；转入 V3 权威资金、冻结和查询切面证据准备。原验收矩阵不增加重复项。

### 10.1.10 V3a 原生资金与结算证据采集（未编译运行）

复用 tts-probe 原生回调采集器，提交 62cbafae1c2b0c78a06fcda08c1b71a46e526cb7。资金行新增 PreBalance、PreMargin、Deposit、Withdraw、CashIn、SettlementID；持仓行新增 PreSettlementPrice、SettlementPrice、PositionProfit、CloseProfit、UseMargin、SettlementID。保留原始字符串及原有脱敏方式，不修改生产映射、不新增依赖。账户身份仍需单独核验，固定 account_alias 不构成身份凭证。

本地按 tts-probe README 分别构建 TTS/SimNow/LocalCTP，先执行只读采集；保留原始 events.jsonl、summary.json、SDK/profile 与哈希。空仓只能验证字段采集，不能证明成本公式。复用已有跨日实验及非空样本，核对结算前后同账户、币种、交易日、结算编号、持仓方向及日期桶；比较资金、成本、保证金、手续费与实际成交。缺字段、无效值、混合批次或无法确认估值基准不得标记公式通过。不得自动报单。A01/A05–A12、E/R/S 原验收项保持未关闭；后续补充身份及查询切面断言。当前无 Rust/SDK/原始记录，NOT_RUN。

### 10.1.11 V3b 原生账户身份与只读证据核验（未运行）

提交 88e58167b7093b82744d1b70fb12e284cc5ad34d、3744a0602d587c4af184f86f2736e13db52a0623 将固定 account_alias 与实际身份观测分离。回调在内存中对照本次登录配置的 BrokerID/UserID，仅输出 MATCH/DIFFERENT/EMPTY/UNVERIFIED，不输出原始账号，不持久化凭据。Trader 登录比对 UserID，资金行比对 AccountID，持仓/明细/订单/成交及私有执行回报比对 InvestorID；AccountID/InvestorID 与 UserID 相同仅是待验证的常见 profile，不能将不同身份一律视为柜台错误。旧记录及未配置身份的路径不能提供此项证明。LocalCTP 独立入口未扩大身份覆盖。

身份及查询证据核验统一迁移至 semantic-probe 的 Rust 二进制 v3-evidence（§10.1.13）。检查单次只读会话的 summary、连接标签、请求 ID、结束序列、人民币资金单行、交易日及身份关系；空行和未观察字段保留覆盖缺口。MATCHED 仅为采集结构满足断言，不证明服务器原子快照或私有流完整性。原临时 Python 核验入口由 Rust 替代，不作为正式验收工具。Rust 回调、单元测试及 SDK 实收均 NOT_RUN；原验收项不关闭。

### 10.1.12 V3c 原生查询切面与连接来源证据（未运行）

提交 4978c378f1cf7e89dbb1ef9af82670b571a0be87、4fc12f404d9fa6cf07f5ad461d20e635d1b13f53、f2e860ee60d9451954f7317a183c3aebb6168d6b 复用 tts-probe/one_lot 的既有 cancel/fill retry 竞态验证。共享队列的回调增加 connection=primary/replacement（进程内连接标签，不是柜台订单 SessionID 或持久身份）；replacement connect/login 与 query_rows 关联活动连接，避免将旧连接同请求号回报当新查询响应。现有全局 execution ingress revision 保持保守语义，旧连接执行变更仍可使切面不可信；不声称已隔离所有私有回报或完成重连代次协议。

五流 complete_snapshot 增加 test_query_cut_begin/end 记录：连接标签、登录交易日、执行版本、是否保持同连接同日、队列与版本检查、各流行数。刻意制造的脏切面仍交原反例断言，marker 不表示可发布或原子快照。版本未变只约束已接收回调，不能证明服务器端未发生变化。原取消/成交竞态的拒绝/重试断言保留；将 replacement 库存比较限制为库存键、数量、冻结、原始及持仓成本，避免 V3a 新增估值字段随行情变化导致误报；保持行多重性且不依赖行排序，新增合成测试。

本地沿用 tts-probe README 的既有 --working-close-query-retry / --working-close-fill-retry 验证路径与安全门禁（仅明确允许的模拟订单）；预期第一批 base=130 的原生竞态被拒绝、第二批 base=140 满足既有库存/订单/成交与 execution revision 断言，并保留新切面记录。若新旧连接回报混杂，按实际 source 核验，不用 sleep 证明应用完成。既有查询节流与 checkpoint 等待机制本轮未改。Rust/SDK/合成测试均未运行；R01/R02/R03/R04/R09 等验收未关闭。后续准备 V3d 资金及费率证据断言。

### 10.1.13 V3d-Rust 账户、资金、保证金与手续费证据（未运行）

按项目 Rust 技术约束，统一使用现有 [semantic-probe/src/bin/v3-evidence.rs](../validation-probes/semantic-probe/src/bin/v3-evidence.rs)，提交 94e4cadde70f3b53cda0feb560d3c6ded8f52558、6de576601ff6ec84b00bc657d4295fdee706e0cc。复用 serde_json、rust_decimal 和锁定 Nautilus model，不新增工程或依赖。原生 SDK 采集仍由 tts-probe 负责；真实 Portfolio/RiskEngine 消费继续使用 funds-fees，不把离线算术当成真实节点验收。

同一 Rust 入口验证 V3b 账户/查询结构、可选费率流，并使用 Decimal checked arithmetic 和 Nautilus Money/AccountBalance::new_checked、from_total_and_free 对比严格投影、原生辅助构造 clamp 及币种转换差异。数值超界或不支持的原始格式记录为覆盖缺口；不采用 Python 128 位额外精度替代实际 Rust 表达。旧 Balance−PositionProfit、简化权益、Available 冻结残差、CurrMargin/UseMargin、单合约投机绝对开仓价保证金费率及两种手续费取分均只作候选观察，不等于资金公式证明。保证金和手续费费率时效/范围仍未证；重复成交、模糊 Close 等不复算。脚本不输出账号或原始回报，原始文件 SHA-256 通过外部只读命令保存证据，不新增哈希 crate。

前次 Python 自检 PASS 已因缺乏可追溯执行证据撤销（9a28110）。本次 Rust 测试未编译、未运行，不宣称 PASS。现有历史 Python 研究工具不属于本次迁移范围；仅替换本轮新增两个临时入口。合成单元测试覆盖身份不一致、非人民币、空行/错误终止、负 locked/负 free 的原生 clamp、手续费取整、重复成交、模糊 offset、保证金候选及不支持相对费率等。

本地先按 tts-probe README 采集新只读会话（包含 position detail、fee rate、margin rate、trading params），在仓库根目录：

```bash
cargo test --locked --manifest-path validation-probes/semantic-probe/Cargo.toml --bin v3-evidence
sha256sum "$run_dir/events.jsonl" "$run_dir/summary.json"
cargo run --locked --manifest-path validation-probes/semantic-probe/Cargo.toml --bin v3-evidence -- "$run_dir" target/validation/v3-evidence.json
```

退出非零表示证据结构拒绝/缺口或算术输入不支持；输出结构 MATCHED 及退出零均不是生产投影证明。真实跨日、逐笔结算、出入金、同桶冻结与原生 Core 消费仍待验证。A05–A12 未关闭；生产门禁关闭。下一步 V3e 原生库存、冻结及订单键验证。

### 10.1.14 V3e 原生库存冻结与订单键（未运行）

复用已存在的 ctp-close-reconstruction Rust 探针及 014/016/018 历史证据，不新建库存账本。提交 16a95d08cfccf2d7b06027d1e1198cca3928ba5a、fd38f0e56c303eabba48a2df6afc7aacd2c607ef、d52aacff6059b9046d25cc75b094070761a965f0。V3c 原生五流切面记录补充登录 FrontID/SessionID，新增 --v3-cut <run_dir> <base> <result.json> 读取唯一成对 marker、登录身份、连接、交易日、执行版本及队列有效性，核验请求号、顺序、终止回报、行数、账户身份及人民币资金行。已观察到执行变化的切面输出 DIRTY_CUT_REJECTED；没有变化并不证明柜台原子快照。结构断言错误由命令失败报告。

在同一账户、交易日记录中，检查本地 (day,front,session,ref) 与交易所 (day,exchange,instrument,system_id) 两个候选键的唯一性及成交关联；保留两者区别，系统号缺失不自动创建新订单。检测重复键、成交重复、累计成交量超出、方向/套保冲突；未匹配成交、历史不全或 order/trade offset 不同保留 INCOMPLETE，不以固定规则覆盖实收原值。原生键 trim 只用于本探针候选比较，未证明所有柜台字符规范、全局唯一范围、跨账户 Core 编码或持久绑定。新增合成测试覆盖跨会话 OrderRef 复用、系统号空白/冲突、重复成交、超量、缺关联和 offset 差异。未运行。

库存仍复用旧 reconstruct_at 的 SHFE 单腿多头/同属性候选：按 PositionDate 分今昨，明细与当前量核对，按活动单余量与同桶冻结核对，终态未成交余量不计冻结。TTS 6.7.11 空 SpecPosiType 仅在已有普通投机开仓成交关联且空投资单元的窄范围尝试；其他 profile/多合约/空头/属性不符合则记录缺口，未扩大生产支持。V3 模式只输出 inventory_candidate 的数量和可平量，不输出可供交易的权威状态，publishable_inventory=false、production_acceptance=false 固定；旧候选内部 coherent_cut 参数仅用于启用诊断计算，不是新的原子切面证明。空仓不作为非空冻结证据。

本地先执行无 SDK 测试及原 fixture，再使用新 V3c/V3e 原生记录（既有模拟实验必须满足安全门禁，不自动报单）：

```bash
cargo test --locked --manifest-path validation-probes/semantic-probe/Cargo.toml --bin ctp-close-reconstruction
mkdir -p target/validation
cargo run --locked --manifest-path validation-probes/semantic-probe/Cargo.toml --bin ctp-close-reconstruction -- docs/validation/fixtures/close-reconstruction.json target/validation/close-reconstruction.json
sha256sum "$run_dir/events.jsonl" "$run_dir/summary.json"
cargo run --locked --manifest-path validation-probes/semantic-probe/Cargo.toml --bin ctp-close-reconstruction -- --v3-cut "$run_dir" 130 target/validation/v3-cut-130.json
cargo run --locked --manifest-path validation-probes/semantic-probe/Cargo.toml --bin ctp-close-reconstruction -- --v3-cut "$run_dir" 140 target/validation/v3-cut-140.json
```

130/140 仅对应既有 cancel/fill retry 场景，其他模式按实际唯一 marker base；DIRTY_CUT_REJECTED 为预期负例，不代表运行失败或整个 V3 通过。第二批若已清仓则库存非空证据缺失，须独立补充非空样本。实际部分成交、空头、多属性、多市场、外部单、跨账户及真实 SDK 复验仍待证。V3 的代码准备暂告一段落，前置可行性未通过；继续 V4 耐久意图及 Core 应用边界准备。E/R/A/S 原验收项不关闭；无生产代码或依赖变更。

### 10.1.15 V4a 耐久意图发布及进程崩溃切面（未运行）

历史 [027](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-native-unknown-submit.md) 已验证 Core SUBMITTED 后强杀并用原生键查回原挂单；[028](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-native-cold-takeover.md) 已验证 Core/SDK 同时强杀后的新策略接管、零旧单重发；029 覆盖原单在恢复时已全成。既有结果仅在当时实测范围有效，不再重造相同测试；未覆盖落盘动作之间的中断、存储故障及实际生产 durable intent。

提交 d7b1365b51bba38205d3e6c4159cf4ad3fb6b846、afe6afedaf98b70b900e8f0f98129708cc08136a、dd932b4713e77de32f86017c883ba3d4ffe59554 将 tts-probe/one_lot 的原文件发布步骤提取至验证专用 checkpoint.rs，保留 create_new pending → serialize → file sync_all → rename → directory sync_all；增加单写者新目录的已发布文件拒绝，非多写者锁/生产日志。原 SDK 调用仍在 checkpoint 成功返回后。新增 semantic-probe 的 durable-intent，无 SDK/账号/新依赖，父进程经 stdout 精确边界凭证后终止子进程并 wait；不以 sleep 推断持久化完成。子进程使用同一发布函数，模拟发送事实是明确 synthetic 文件，不是 SDK 应用或 Core receipt。

| 中断位置 | pending | committed intent | 模拟外部发送 | 恢复预期 |
|---|---|---|---|---|
| before_intent | 否 | 否 | 否 | 无已提交意图 |
| written / file_synced | 是 | 否 | 否 | 未提交 checkpoint，不重发 |
| renamed / directory_synced | 否 | 是 | 否 | 查询核验 required，不猜未发 |
| after_send | 否 | 是 | 是 | 查询核验 required，不重发 |
| after_result | 否 | 是 | 是 | 本地返回不是柜台确认/Core 应用 |

父进程只读恢复分类，不从模拟外部文件推导真实 SDK 状态，所有场景自动重发均禁止。另验证已有 committed 文件不覆盖、残留 pending 阻断重新发布、损坏 committed 记录拒绝读取。过程只覆盖当前运行 OS 上的进程终止，不证明 rename 前后断电或存储设备写入耐久性；合成传输不能证明真实柜台接受、应用确认、实际生产日志或恢复后执行门禁。后续 V4b 聚焦真实 Core 的应用观察与失败边界，V4c 继续未决提交及私有回报恢复。X03/X04/R03 等验收不关闭。

```bash
mkdir -p target/validation
probe_root=$(mktemp -d target/validation/durable-intent.XXXXXX)
timeout 60s cargo run --locked --manifest-path validation-probes/semantic-probe/Cargo.toml --bin durable-intent -- "$probe_root/run" "$probe_root/result.json"
```

Rust 尚未编译运行，所有新增断言 NOT_RUN。无生产代码或依赖变更，不自动连接柜台或报单。

### 10.1.16 V4b Core 实际应用与启动报告过滤对照（未运行）

锁定 [LiveNode startup reconciliation](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/node/mod.rs#L964-L1018) 在 generate_mass_status 返回后调用 manager，检查 client 存在、unresolved_positions 为空等；不等价于 Adapter 已知完整权威事实均已应用。[LiveExecutionManager::reconcile_execution_mass_status](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/manager.rs#L751-L855) 在状态修改前发布 raw order/fill/position reports；[should_reconcile_instrument](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/manager.rs#L3570-L3607) 按配置过滤，不能以 raw 回报数量或 startup 正常结束代替业务应用确认。配置类型来自 crates/live/src/node/config.rs 的 reconciliation_instrument_ids: Option<Vec<String>>，只在探针宿主显式配置，不更改生产 Adapter 或宿主默认值。

提交 f90ee4bc5dbb4068615c0c3fc5bcfb99c50f734b、8c3ed1cff720682cec571c07c655ca850ef4e7a0 复用 provider-account 真实 LiveNode、既有两市场完整人工 mass report 和 reported account。增加三独立进程模式。使用既有公开 TypedHandler/msgbus 原始报告观测接口，策略 on_start 通过只读 CacheApi 获取实际 account/order/fill/position；独立核对两个市场各一 Filled 订单、venue order id、真实形状的唯一成交 ID/量价、账户归属、多头100手，以及 reported free=100000；只有完整覆盖才得到 ready_candidate=true。该 observation 不是真实生产 receipt，不向 owner 发送许可，不进行实际 SDK 调用；production_ready=false 固定，且三模式都禁止模拟发送。费用为人工已知零，本轮不宣称真实费用已验证。

| 模式 | 原始 order/fill/position 报告数 | 预期宿主观察 |
|---|---|---|
| application-complete | 2/2/2 | 两市场完整应用；候选匹配 |
| application-filtered | 2/2/2 | 宿主配置只核对 SHFE，DCE 缺订单/成交/持仓；候选不 Ready，即使启动成功 |
| application-disabled | 0/0/0 | 启动配置不执行 mass status 查询；候选不 Ready，即使账户已加载、节点启动 |

三种结果是预先声明的验证假设，未运行；实际结果偏离须保留 JSON/日志、研究原因，不降低判据。V1 的 mass-none/late-definition/metadata-ready 仍独立保留。V4b 仅验证启动收敛观察和配置过滤边界；未验证运行期事件交付成功但 apply 拒绝、generation/revision receipt 过期、worker task 取消或 SDK 发送前二次检查。R05/R06/R07/R08、X05/X06/X07 不关闭。下一步扩展运行期执行事件应用反例及恢复门禁，不将 raw report 或 register_external_order 当通用 ACK。

```bash
cargo build --locked --manifest-path validation-probes/semantic-probe/Cargo.toml --bin provider-account
mkdir -p target/validation
for case in application-complete application-filtered application-disabled; do
  timeout 40s target/debug/provider-account "$case" "target/validation/$case.json"
done
```

Rust 编译、真实 LiveNode 及 SDK 均 NOT_RUN；无新依赖、生产代码变更或报单。

### 10.1.17 V4c 运行期执行事件交付、拒绝应用与成交重试（未运行）

锁定 [ExecutionEngine](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/execution/src/engine/mod.rs#L3180-L3250) 在 apply_position 且 Filled/FillVoided 未实际应用时，经 get_order_fill_declined_topic 发布负向确认。不是所有 OrderEvent、AccountState 或报告的通用 ACK。LiveNode 的 dispatch_exec_event_and_commit_fill 在实际 dispatch 后才调用 commit_recent_fill_if_applied，未应用成交不应占用 recent fill 去重键。优先复用上述原生机制，不发明第二套通用执行确认协议。

复用 provider-account 的真实公开执行命令和事件队列，新增 runtime-declined、runtime-fill-retry。先建立实际策略订单 A（60 手人工输入），在同一执行队列发送无法关联订单的 1 手成交，再发送合法成交或相同成交 ID 的权威 FillReport（后者具有正确 venue order 关联）。两种对照预期：第一次 send 成功但收到一次 fill_declined；第二次才应用 1 手、订单 PartiallyFilled、策略只收到一次成交，未知订单不出现。第二次策略回调为进度观察，最终只读核验实际订单事件与持仓，不用延时作为应用凭证。提交 32edd1bed722c1f92f6f0c8940632975405a4ef2、d7b774f9d5b63422f3204fb4cb5499e13071198a。费用已知零仅为人工输入；不将 probe 的 FillReport 路径推广为真实 CTP 未知手续费。R05/X04/R10 原验收未关闭。

### 10.1.18 V4d 未决提交及私有流观察（未运行）

锁定 [check_inflight_orders / retention](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/manager.rs#L1920-L2075) 允许 client.retain_unresolved_submissions 保留未确认提交，耗尽诊断不是柜台拒单。新增 retained-submission：真实 LiveNode 原生 inflight check 预算设2（20ms 仅为测试检查配置，不是业务先后/拒单推断），模拟一次 SubmitOrder 的 Submitted，无接受证据，query_order 不伪造终态；订阅原生 SubmissionRecoveryExhausted，核对 Cache 仍为 Submitted、原身份、retry_count=2，才注入迟到的原单 Accepted。预期仅一次模拟发送、无拒单、无成交或仓位变化，原单被接受且无重发。提交 32edd1b、b59d8fad8d261d64fd1dcfd66645c3127339ba8d。原生预算含义仍按上游定义，不把 retry_count 当 wire request 次数。

历史 027/028/029 真实模拟柜台强杀后挂单/全成恢复及 021 查询/通知重复成交证据继续保留；尚不能推导所有持久回报切面及生产去重正确。提交 efea3244bc36d58f2761342016633505640e101d 在 tts-probe 原有只读 CTP_PRIVATE_REPLAY=1 (RESTART) 与默认 QUICK 路径记录实际选择、public QUICK、SimNow sequence 参数及独立新建 flow 目录，不改变订阅调用。提交 b66414c38aee01794a295c9d21f349ee06b9cb3f、e314451a625139470f0b7c69609d2ac3ca8a46a6 为现有 Rust v3-evidence 增加 --private-flow。仅比较同一单连接只读 run、已核验登录及成交身份、同交易日的 trade 查询与 trade_update，以候选 (day,exchange,instrument,trade_id) 键和原系统号/方向/offset/hedge/量价进行比较；区分同键重复、冲突、仅单侧出现和非空两侧匹配。不删除原始事件；匹配只是 SAMPLE_MATCHED，不证明历史完整性、原子切面、回报顺序或已证明 RESUME。重复/冲突/缺覆盖/身份错误合成反例待运行。无 RESUME 持久 flow 实测，不改变生产 QUICK，S06/S07/R02/R03/R08/X01/X04 未关闭。实际 RESUME、断线中外部事件及独立 SDK Release/队列故障仍依赖真实本地环境；不得为了探针自行共享生产 flow 或报单。

### 10.1.19 V4e 外部归属、过期恢复凭证与报告任务（未运行）

在同一 provider-account 的两市场完整人工报告上新增 application-claim：通过公开 StrategyConfig 和策略 trait 显式认领 SHFE，DCE 不认领；核对真实订单与持仓的 strategy_id（本策略与 EXTERNAL），不由合约相同推导真实所有权。其他 application/gate 用例无认领；仍检查两市场实际订单、成交及账户。依据上游 [handle_external_order](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/execution/manager.rs#L4759-L4807)。提交 cedc047b5847eb4babc6ab1dbd5cb434fc9124cd、1afe616f16012ee7818c28e5fde49f0004474dd8。真实多策略/外部归属的 050/054 和 FEE-HISTORY-003 既有有限证据不重复实现；没有真实归属事实不得自动认领共享合约。

提交 b59d8fad8d261d64fd1dcfd66645c3127339ba8d 增加 gate-current / gate-old-generation / gate-old-revision：宿主 on_start 先通过真实 Cache 只读核验两市场，捕获候选 generation/revision，再注入人工代次或执行版本变化；正常策略命令穿过真实 RiskEngine/ExecutionEngine，探针执行客户端在模拟发送边界再次比较凭证。当前版本预期 Accepted、一次模拟发送；旧代/旧版本预期合法 Rejected、发送零。使用人工版本事实及同线程 Cell 仅用于反例，不是生产并发 owner/receipt 实现；无跨线程传输证明，也不声称单 SubmitOrder 覆盖批量/改单/算法、真实风险反映与外部活动。既有 submit-gate 独立策略对照继续作为回归证据。

提交 a5f186a59386c2d9cc55ae9c99fae78366d1bc36 增加 5 项 Rust 单元测试，直接调用原生 [ExecutionReportTask::new](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/clients/execution.rs#L49-L92)，核对异线程 owned collection / 宿主 finish、collection 错误、未完成、取消、丢弃已完成 continuation 及旧代/版本 finish 拒绝。不在 worker 访问 Cache，不应用事件；人工版本核验不等于原生 facade 已验证全部并发。锁定 LiveExecutionClient 的 reserve_report_task/cancel_report_task 为 crate-private（crates/live/src/execution/client.rs），本轮没有绕开可见性、没有修改 Core；实际宿主 facade 并发/取消/instrument flush 需真实节点后续实测。X05/X07/R07/R08/S04/S05 仍待验。

额外提交 e293f2e147f974f30ba77849fd1ddeb0d085a5a6 直接验证公开 ExecutionEventEmitter::try_send_account_state：未初始化 sender、receiver 已关闭均须返回错误；替换 sender 后旧 emitter clone 应可将事件交付新队列，核验账户身份与单次接收。仅使用原生公开 emitter 与 Tokio channel，不访问 Core，成功接收不是应用 ACK；未执行真实 SDK 回调拥塞/丢失/关闭竞争。S05 仍待验。

### 10.1.20 V4 收敛与统一本地复验（准备已提交，验收未通过）

V4a–V4e 新增代码全部按 Rust 现有探针路径组织。本轮可追溯工具环境检查无 rustc/cargo；新 Rust 二进制及单元测试均 NOT_RUN。所有预期必须由本地真实执行核对，不允许从静态源码推导 PASS。V4 继续受 V0/V1/V3 前置约束，未开放生产编码。下列是分批复验入口，不自动执行原生交易实验。

| 追踪 | 已有/本轮候选证据 | 尚待验收 |
|---|---|---|
| R03 / X01 | 历史027/028/029；retained-submission | 新 probe 运行、实际未知发送/外部竞态及查询缺失保护 |
| R04 / R09 | 旧跨日、重建、历史反例；V3e | 真实多市场/多属性、历史顺序和结算完整性 |
| R05 / X04 | V4b/c；原生 fill_declined 和同键重试 | 新 LiveNode 对照、真实回报持久化与应用前后中断 |
| R06 / R10 / X08 | 既有 funds-fees、fee-history、fee-correction、029 | 权威逐笔费用与实际 Core 兼容，未知不得当零 |
| R07 / X07 | 历史050/054；application-claim；V1多账户 | 真实全账户覆盖、过滤/外部归属/OMS 多策略回归 |
| R08 / X05 | V4e 人工代次/版本 gate 及原生 task 单测 | 宿主 facade 并发/取消、真实 owner 异步交付和当前代二次检查 |
| X02 / X06 | V1 mass-none、late-definition；V4b 对照 | 成功空/错误/缺失和过滤配置完整真实回归 |
| X03 | V4a 七崩溃切面及三个异常；历史真实027/028 | 新 probe 执行，真实 SDK 前后故障、存储断电/写入失败 |
| T05 / S04–S05 | V0资源约束、V2分发边界、V4c/e、原生 emitter 失败单测 | SDK Release 及线程启动失败、实际队列溢出/关闭竞争/发送失败传播实测 |
| S06–S07 | V3c/e、021；QUICK/RESTART 样本比较 | 实际 SDK 各 profile 流控、回放覆盖、RESUME 与持久 flow 验证 |

本地统一运行（仓库根，固定 HEAD、保存 stderr/JSON；所有新增用例独立进程）：

```bash
export CARGO_TARGET_DIR="$PWD/target"
mkdir -p target/validation
git rev-parse HEAD
cargo test --locked --manifest-path validation-probes/semantic-probe/Cargo.toml --bin provider-account --bin v3-evidence
cargo build --locked --manifest-path validation-probes/semantic-probe/Cargo.toml --bin provider-account --bin durable-intent --bin v3-evidence
probe_root=$(mktemp -d "$PWD/target/validation/v4.XXXXXX")
timeout 60s target/debug/durable-intent "$probe_root/intent" "$probe_root/intent.json"
for case in application-complete application-filtered application-disabled runtime-declined runtime-fill-retry retained-submission application-claim gate-current gate-old-generation gate-old-revision; do
  timeout 40s target/debug/provider-account "$case" "$probe_root/$case.json" > "$probe_root/$case.log" 2>&1
  printf '%s exit=%s\n' "$case" "$?" >> "$probe_root/exit-status.txt"
done
# 新只读 SDK capture，分别默认 QUICK 与 CTP_PRIVATE_REPLAY=1
# 按 tts-probe README 保持相同已知账户范围及交易日；不自动报单
sha256sum "$run_dir/events.jsonl" "$run_dir/summary.json"
target/debug/v3-evidence --private-flow "$run_dir" "$probe_root/private-flow.json"
```

既有 accepted-recovery、submit-gate、fee-history、funds-fees/fee-correction 及原生 027/028/029/050/054 回归仍按原 README 和安全约束运行；不能用新合成探针替代。所有新增结果须保留原始失败和证据限制。V4 准备收敛并不表示 R/X/S 等验收完成；D1 最终门禁等待本地证据，当前所有 37 原审查问题及 87+6 验收追踪保持原状态，不新增生产切片。

### 10.1.21 D1 最终收敛静态复审与本地集中复验（未运行）

以 e57ce548d96a311491afcd951da1c8dc7b211440 为本轮复审基线，继续使用 Nautilus 4fe0e3c3b60f05b31f8682f24609d5914ddd4267 与 ctp2rs 2bad971d48d30ee5923f75e82f39dd58b8fe0af9。逐项核对新增探针的公开 API、采集字段与消费入口、请求序列和本地命令；本轮没有声称完成编译器级全量检查或发现所有缺陷。当前容器实际检查 command -v rustc / cargo 均无结果，未编译 Rust、未运行 SDK、未访问柜台。以下修正均为验证工具，不改变业务验收或生产实现。

| 修正 | 依据及边界 | 提交 |
|---|---|---|
| V2d sender import | get_data_event_sender 实际定义于 common::live::runner，live::runner 提供 AsyncRunner，不将其当成 sender re-export。已核对锁定文件。 | 3635dfc3a548429d8e92ae3ea8e6536982e52542 |
| V3e 脏切面判定 | 缺字段、标记不一致、缺登录/查询终止/身份/币种均不能被当成预期 DIRTY_CUT_REJECTED；先验证记录结构，再判定观察到的切面失效。 | aed54ae9790af9efa73cb14f16b16d4bb2cec643 |
| V4d 采集尾部 | 原只读模式在最后 wait 条件满足后 Drop API，可能遗漏已排队尾部；Drop 返回后读取现有排队回调并记录本地 capture_end，保留尾部行及队列失败判据；不证明 SDK 已正确结束全部回调或柜台重放完整。 | 62771beee13d2b940f0f2eea01e689406f4ee48f |
| V3b/V4d 核验顺序 | 可选查询实际顺序 params(20) → instrument(14) → margin(18) → commission(16)，按真实顺序核验而非 request ID 排序；private-flow 比较要求唯一最后 capture_end，旧样本需重新采集。 | 92ddac17b95d4da97faf9cf630b6bbea77d7cd22 |

还核对了 Money/AccountBalance 的精确 Decimal 构造、checked_sub、辅助 clamp，BookUpdater/Cache/BarAggregator 的公开签名、V4 真实 LiveNode 的原生 report/decline/exhaustion/claim 路径，以及三个 SDK 独立 feature 清单；没有 Rust 编译证据，剩余 API/借用/特性/断言问题须以实际诊断处理。此前关于 Python 合成自检的 PASS 已撤销，不重新引入。

新增 [run-d1-local.sh](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/validation-probes/run-d1-local.sh)（f16301e4ea53615e06b20675703ef772e166f612、1f972918457ed5d2b68c98f619bbb832414dc500）。仅作 Bash 调度，实际验证全部为现有 Rust 测试或探针。仓库根执行：

```bash
bash validation-probes/run-d1-local.sh
# 仅在已准备好缓存时选择离线：
D1_OFFLINE=1 bash validation-probes/run-d1-local.sh
```

先检查工具、记录 HEAD/工作区状态、版本、参数；拒绝 tracked 工作树与 HEAD 不一致。每个目标独立构建/运行，复用 target；构建失败只跳过其依赖用例，不运行旧二进制，独立目标继续。根 no-default-features 测试已包含 ctp_trade_matching，不重复运行。覆盖 21 个 provider-account 用例（V1+V4）、market-consumers、close-reconstruction fixture、durable-intent、funds-fees/fee-correction、accepted-recovery、submit-gate、fee-history 及三组针对性单元测试与 v3-evidence 构建。退出码、原始日志/JSON、SHA256SUMS 保留在 target/validation/d1-local.XXXXXX。EXIT_0 只表示命令退出成功，尤其历史 funds-fees 等必须另外解读各 fixture 判据及观察结果，反例确认不是安全验收。脚本本轮未在本地实际运行。

明确独立延后：session-backtest 特性构建及既有回放、persistence-probe 外部服务、各 SDK/根 feature 构建、V3 原生采集/结算及 V4 授权模拟恢复。按 §10.1.1、§10.1.13–10.1.20 和历史 README 单独执行，不将无 SDK 集中脚本变成自动连接/报单入口。D1 验收前必须逐项核对 87+6 追踪判据与原37问题；对现有历史有限 PASS 保留适用条件，新测试全部 NOT_RUN。当前可独立开展的集中复验准备完成，尚不能关闭实际验证或进入生产切片。

### 10.1.22 D1 本地集中复验退出证据（2026-12-06）

用户提供 bash validation-probes/run-d1-local.sh 的完整终端退出摘要，证据目录名 d1-local.O6Pde1。远端 main 在登记前为 87a3796ca77e37e2643df9079b5e848077fe07d6；本地实际 HEAD、rustc/cargo 版本、完整 status.tsv、JSON、日志及 SHA256SUMS 尚未提交，不假设两者 SHA 相同，也不把用户提供摘要称为独立复核原始证据。

| 组别 | 命令数 | 用户报告 |
|---|---:|---|
| 根工程无 SDK 测试及三个单元测试目标 | 4 | 全部 exit=0 |
| 独立 Rust binary build | 9 | 全部 exit=0 |
| provider-account 场景（V1 11、V4 10） | 21 | 全部 exit=0 |
| market-consumers、close-reconstruction、durable-intent、funds-fees、fee-correction、accepted-recovery、submit-gate、fee-history | 8 | 全部 exit=0 |
| 合计 | 42 | 42/42，未报告非零退出 |

状态由未运行更新为 USER_REPORTED_EXIT_0（以上实际执行范围），待原始证据复核。对于以 ensure! 等约束退出的用例，该输出支持其测试执行成功；仍需读取实际 JSON/log 对照独立 oracle、实际状态和适用范围，尤其原生资金滞后风险、报告过滤、缺元数据、费用修正及历史探针的退出语义，不能一律登记为安全通过。尚未执行的 SDK、原生采集、持久化服务、session-backtest 等独立入口仍按之前状态管理。87+6 正式验收及原37问题关闭矩阵不因该退出摘要变更。下一步收取本次目录顶层 environment.txt/status.tsv/SHA256SUMS/JSON/log，逐项核对并冻结可复用的 Core 机制和限制，然后安排仍需要原生输入的验证。生产编码门禁仍关闭。

### 10.1.23 D1-LOCAL-001 完整证据复核（无 SDK 子阶段完成）

详细审查及87+6追踪状态见 [D1-LOCAL-001](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/d1-local-001.md)。已收到用户原始压缩包，SHA-256=f9fa2ff2018d13e39e07d8fefde7f4f322c9e20906d058353b98daf077bb6484；207/207文件哈希匹配、无清单外普通文件；environment HEAD=87a3796ca77e37e2643df9079b5e848077fe07d6，工作区状态空，rustc/cargo 1.100.1。42/42实际命令exit=0、49项Rust测试通过、1项既有性能测试ignored，29份顶层JSON已审查。本次不重复执行同一实验；仅据原始结果裁定限定用例，未独立复演。

已实证可复用：单账户跨真实市场路由、原生 inflight reservation（A08指定用例）、账户级 snapshot equity、显式多账户路由、完整非空与未订阅合约恢复、原生 fill_declined 及未应用成交同键重试、保留未知提交至迟到确认、显式独占合约 claim、原生报告任务与 emitter 失败接口。已实证边界：Accepted 时 reported free 未反映仍能放行第二单（A09反例）；venue equity不可求和；metadata-ready可有未定价；None/过滤/disabled 可正常启动而不完整应用；本地价格/盘口失效不自动撤销Core LAST或Quote；原生运行期晚到权威费用6/6不修正既有成交。候选 guard/intent/库存/receipt/独立策略门禁在限定合成输入通过；不当作实际 SDK/存储断电/并发生产能力。

**结论：** 无 SDK 专项验证子阶段已完成，新增无 SDK 探针从 NOT_RUN/USER_REPORTED_EXIT_0 更新为原始证据复核后的限定通过、反例确认或不支持。V0 SDK feature/ABI、V2 真实市场/WH6覆盖、V3新原生资金/查询切面、V4真实回报/持久 flow/Release等仍有独立未决项；session-backtest与persistence-probe延后项亦未执行。正式93项与37原问题仍按完整验收判据管理，不把原生可行性替代生产实现。详细证据表与剩余最小复验顺序在上述报告；优先执行无连接SDK构建及独立回放/持久化测试，再按真实可用的模拟环境采集只读证据。无授权自动报单、不修改 Core、不新增合成探针、不重复本次42条命令。生产编码门禁保持关闭。

### 10.1.24 正式生产接入契约缺失的修正（设计，尚未实施）

用户明确要求重新设计现有 SDK feature / 正式环境交付契约。重新审查根 Cargo.toml、lib.rs、ctp_api、config 与锁定 ctp2rs 真实源码，确定 §9.4 目标构建与运行边界。之前将 SimNow 原厂复验视作最终环境证据不足以证明正式生产接入。先完成原厂 SDK 默认路径、公开 SDK 使用及生产/测评配置契约的设计冻结，再进入 P1 编码；新增正式柜台接入和认证证据要求。未取得期货公司实际 SDK 包、正式前置及授权资料，不声称现有6.7.13可直接用于任何正式柜台，不要求提供密码到聊天或仓库。本轮只修订设计，不改 Cargo、lib.rs、生产实现或锁定依赖，不做真实柜台操作。§10.1.1–10.1.23 的旧 feature 名及命令仅用于旧基线，不作为目标生产交付说明。

### 10.1.25 生产 Config、Factory 与登录契约复审

§4.1.1、§9.3.1 的职责修正继续有效：MD/Trader 独立配置、唯一 DataConfig、实际认证及会话身份、资金账户绑定与结算准入。原生构造与释放通过 ctp2rs 公开接口，不能把捕获 Rust panic 当成原生安全证明。实际期货公司接入说明、认证和结算仍待核实。

### 10.1.26 SDK 职责修正

撤销 beac17c 所引入的自定义编译 ABI、头文件检查、动态库哈希与符号预检候选方案。该方案越过 ctp2rs 的职责，未实施、未运行，无需作为生产验收前置。有效的 SDK 使用边界以当前 §9.4 为准。

### 10.1.27 P1 精确编码设计：公共配置、Factory 与 SDK 私有边界（候选，未编码）

基线 beac17cbfb0ca289e2d51187e9a8fb67e4215a31。读取根 Cargo.toml、lib.rs、common/mod.rs、config.rs、credential.rs、factories.rs、data.rs、execution.rs、examples/node_data_tester.rs 与四个独立 probe manifest；对照锁定 Nautilus LiveNodeBuilder、CacheView、OKX factory。发现 tts-node 的 nautilus-ctp 路径依赖当前未关闭 default features，同时依赖默认 TTS 的 tts-probe；若直接启用根原厂默认会使 ctp2rs 的 6.7.13/6.7.11 合并。因此默认 SDK 切换必须同步迁移消费者，不能只改根 feature。

#### 构建边界

目标 Cargo（依赖列表沿用根现有可选依赖，不新增通用 sdk feature）：

```toml
[features]
default = ["ctp"]
ctp = ["dep:async-trait", "dep:ctp2rs", "dep:libloading", "dep:log", "dep:nautilus-network", "dep:tokio", "ctp2rs/ctp_v6_7_13"]
openctp = ["dep:async-trait", "dep:ctp2rs", "dep:libloading", "dep:log", "dep:nautilus-network", "dep:tokio", "ctp2rs/openctp", "ctp2rs/ctp_v6_7_11"]
```

ctp2rs 保持 default-features=false、v1alpha1 和原 rev。lib.rs、common/mod.rs、原生模块、例子及 feature-gated 测试统一替换旧 cfg；两者同时启用仍 compile_error。tts-node 仅使用根纯 Rust 模块的调用路径明确 default-features=false；如某调用者实际需要根 Adapter，则显式选择 openctp，与其真实 native 依赖匹配。tts-probe 的独立 tts/simnow/localctp feature 保留为实验环境选择，不当作生产公共 API。semantic/persistence 不引入根原生 SDK。迁移前本地以 git grep 核对整个 Git tree（包括 Cargo、cfg、README、examples、tests）；当前远端已读文件不是全树搜索，不宣称清点完整。更新运行说明及受影响 lockfile，保留历史报告原命令及 SHA；不为兼容旧错误 feature 留 alias。按 §9.4 使用公开 Cargo feature 并验证 Adapter 实际构建。

#### 公共配置候选

以下是具体 Rust 字段/签名草案，不是当前可编译代码。最小分组依据是独立会话与共享事实，而不是一字段一类型。SDK 编译 profile 不在配置中重复声明；不以环境名字生成不同客户端。首版 CNY 账户、Hedging、国内期货规则是经设计限定的领域事实，不为固定值增加用户选项。

```rust
pub struct CtpFrontConfig {
    pub library: PathBuf,
    pub address: String,
    pub production_mode: bool,
}

pub struct CtpCredentials {
    pub broker_id: String,
    pub user_id: String,
    pub password: SecretString,
}

pub struct CtpAuthentication {
    pub app_id: String,
    pub auth_code: SecretString,
}

pub struct CtpTraderConfig {
    pub front: CtpFrontConfig,
    pub credentials: CtpCredentials,
    pub authentication: Option<CtpAuthentication>,
}

pub struct CtpDataClientConfig {
    pub front: CtpFrontConfig,
    pub credentials: CtpCredentials,
    pub instrument_ids: Vec<InstrumentId>,
    pub instrument_query: Option<CtpTraderConfig>,
    pub connect_timeout: Duration,
    pub calendar: Option<Arc<TradingCalendar>>,
}

pub struct CtpExecutionClientConfig {
    pub trader: CtpTraderConfig,
    pub account_id: AccountId,
    pub investor_id: String,
    pub native_account_id: String,
    pub exchanges: Vec<CtpExchange>,
    pub connect_timeout: Duration,
    // P2/P3 冻结后才加入必需持久化路径及已验收交易权限字段。
}
```

CtpFrontConfig 只表示一个物理 SDK 接入角色，可由 MD 或 Trader 复用，不同时持有两个库。动态库由部署选择与编译 SDK 版本匹配的可信库；不在 Config 重复声明 SDK 版本或摘要，不新建全局 registry。一个 address 是现有首版入口；经纪商多前置确有需求时在同一类型扩展实际注册语义，不提前发明连接池。production_mode 保留原厂 API 参数，不代表准入。部署环境（正式/测评/模拟）须在部署资料明确记录；不增加仅重复地址和账户的无行为枚举。认证分离于通用登录凭据，MD 不持有 AppID/AuthCode；Trader instrument_query 与执行接入可复用实际相同的配置，也允许不同 credentials。UserProductInfo、动态密码或终端采集等字段按真实期货公司接入资料补齐，不能以任意空值或默认值宣称正式兼容。

CtpExecutionClientConfig::exchanges 是允许的命令市场与路由集合，而非账户查询范围；空、重复、未知或未验收能力拒绝/禁止发送。账户绑定由 trader.credentials.broker_id、user_id、investor_id、native_account_id、Nautilus account_id 及已核验 CNY 回包形成，必要时用户/投资者/资金编号相同也显式核验。AccountId issuer=CTP，真实 Exchange 仍在 InstrumentId。账号与凭据 Debug 脱敏；CtpExecutionClientConfig 不因 derive Debug 泄露原生 InvestorID/资金账号；不强制把敏感信息序列化到日志。无 SDK 时纯 common credential 可保留，公开生产 Config 随原生功能构建。

不要在 P1 强行冻结 P2/P3 的 durable intent/flow/settled history 路径或交易权限类型；P1 保持只读能力、原有保护断言与历史回归。settled_trade_fees/history 从长期配置移出必须在相应恢复切片提供等价或更强的经验证输入后一次迁移，不能先删字段导致当前已支持恢复退化，也不能为保留旧配置新增兼容层。上述草案是目标稳定配置，不是要求 P1 一次删除尚有使用者的历史输入。

#### 使用流程与构造签名

DataClient::venue() 固定 None；CtpDataClientConfig::routing() 从 instrument_ids 的真实交易所派生，ExecutionClient::venue() 固定 CTP；CtpExecutionClientConfig::routing() 从 exchanges 派生，均复用 Nautilus RoutingConfig，default 维持 false，宿主显式决定多 client 的默认路由。实际 builder 使用 add_data_client_with_routing / add_exec_client_with_routing；Factory 无 RoutingConfig 参数，不声称可证明宿主实际注册正确；命令 owner 按真实 account 与市场校验。删除 DataConfig 单/多分支、new_multi；只保留两个标准 factory，config_type 与具体类型一致。

候选内部构造：

```rust
CtpDataClient::new(client_id: ClientId, cache: CacheView,
    clock: Rc<RefCell<dyn Clock>>, config: CtpDataClientConfig) -> Result<Self>
CtpExecutionClient::new(trader_id: TraderId, client_id: ClientId,
    cache: CacheView, config: CtpExecutionClientConfig) -> Result<Self>
```

Factory 单次 downcast、克隆配置后构造；静态校验在唯一构造路径完成，不在 factory 与 client 重复实现。复用 CacheView 解决已加载定义的只读访问，拒绝借用跨 await：在宿主同步获取所需 owned 定义/缺失 ID，必要时才通过 instrument_query 建立短期 Trader；现有定义需核对标识/类型/必要字段/有效性，不把 cache 命中自动解释为可信；无已证定义且无查询接入时明确失败。已有定义与新查询结果冲突拒绝，不覆盖权威定义。新定义走标准 DataEvent 发布及公开 startup 交付，不能等待后续 Core loop 才会处理的事件。账户恢复额外定义按 §3.2/V1d 独立处理。复用原生 ExecutionClientCore/Emitter 以实际公共 API 和职责为准，不为形式一致重写可复用实现；sender 由 start/已确认宿主生命周期绑定，Factory 不持久拥有原生会话。

#### ctp_api 私有接口及不变量

MdSession::connect 只接收 MD front、登录凭据与 timeout（以及实际使用的原生会话参数），不接受整份 DataClientConfig；TraderSession::connect 只接收 Trader config 与 timeout，不接收行情/执行客户端的业务配置。query_instruments 接收明确 Trader config 与待查 InstrumentId 列表；请求行归属与实际合约 identity 校验后返回 owned InstrumentDefinition。Trader 查询方法使用已登录的会话身份和明确 InvestorID/资金查询主体，不把 CtpCredentials 当作账户绑定。原生 session owner 只保存本代已核验的登录事实（BrokerID/UserID/TradingDay，Trader 另有 FrontID/SessionID/MaxOrderRef），先验证回调后建立事实；状态初始不有效，断开/溢出失效。不把策略状态、持仓或恢复门禁装入原生层。

MD/Trader 通过 ctp2rs 公开 Builder 创建 API，直接使用配置中的 library/address/production_mode；保留必要路径校验及构造错误处理。不建立额外 SDK 加载函数、预检器或符号解析层。继续审查 NativeFront 的 API/SPI/flow 所有权及真实关闭行为；release 超时不得重开同 owner。仅在已有实证需要时保留原生库生命周期保护，不为版本验证额外加载库。

#### 迁移切片与门禁

| 切片 | 修改范围 | 必须核验 |
|---|---|---|
| P1.1 | Cargo、cfg、实际 consumers/例子 | 默认原厂、无 SDK、显式 OpenCTP、根 feature 互斥及依赖使用一致；无自动连接 |
| P1.2 | config/credential/factories、data/execution 唯一构造 | MD-only、Trader-only、单/多合约、provider CTP、静态拒绝、真实 LiveNode 注册 |
| P1.3 | ctp_api 请求/回报、登录与会话资源 | 公开 API 构造与连接、身份、认证错误、Release/关闭、不伪造结算准入 |
| P1.4 | metadata bootstrap、账户绑定及现有只读回归 | 有定义不建 Trader、缺定义失败/合法查询、全账户范围、V1/V4 对照不回退 |

切片是实施顺序，不是四套临时接口；涉及构造者与调用者的变更在可编译事务内一起迁移。P1.1 之后不得使用历史 --features ctp-tts 命令混入默认原厂；旧 SHA 的实测证据保持有效，不重跑无影响实验。准确的 P1 代码尚未提交，生产 gate 仍关闭；实际本地 SDK 构建及正式接入资料仍缺。使用正常 Cargo 命令与已有公开接口实验取得 V0 证据；不再扩展 ctp2rs 内部验证。

### 10.1.28 V0 验证范围纠偏（当前有效）

删除未运行的 run-v0-sdk-local.sh；不遍历 Cargo checkout、不检查生成绑定、头文件哈希或原生符号，不为此建立替代脚本。复用既有构建与实际接入探针，历史 ENV-PREP-001 及 D1-LOCAL-001 证据保留，不重复运行已通过的无 SDK 42 条命令。

在现有代码基线上，按已准备的原厂 SDK 环境与 ctp2rs 使用说明执行正常构建和 Rust 测试（不运行 ignored 在线测试）：

```bash
cargo test --locked --no-default-features --features ctp-simnow
```

这里 ctp-simnow 只是迁移前的旧名称；P1.1 实施后用默认 cargo test --locked。兼容路径按既有 TTS 环境与公开文档执行 cargo test --locked --no-default-features --features ctp-tts，迁移后改 openctp-v6_7_11。SDK 版本及编译环境按现有配置说明，不另造内部检查标准。保留本地实际日志及退出状态；真实柜台只读和交易能力另验。

P1.1 是必要的独立构建契约修正，不是开放生产交易能力；可在明确的设计/实施授权与本地编译条件下单独推进，不因上游内部审查而阻塞。P1.2–P1.4 及后续交易、恢复切片遵守既定领域验收门禁。当前只修订规范、删除越界脚本，不修改生产实现/依赖；在线 Rust 构建仍未取得证据。

### 10.1.29 P1.1 默认 SDK 构建契约迁移（实现候选）

用户报告迁移前原厂 SDK 本地测试通过（test ok；未收到原始日志，不扩大为正式柜台验收）。本次独立变更根 Cargo 默认 feature、相关 cfg、示例及测试入口，原厂 ctp-v6_7_13 默认启用，OpenCTP openctp-v6_7_11 显式启用且关闭默认 feature；tts-node 对根纯 Rust 依赖明确关闭默认 features，避免与独立 TTS probe 混版。不增加依赖，不改变 SDK 调用逻辑或交易业务。旧命令仅对应历史基线。迁移后需本地验证默认 cargo test --locked、无 SDK cargo test --locked --no-default-features、TTS cargo test --locked --no-default-features --features openctp-v6_7_11（使用匹配环境），以及互斥拒绝和 tts-node 独立构建。在线未执行 Cargo；此变更不代表生产接入或交易门禁开放。P1.2 以后仍按既定领域验收推进。

### 10.1.30 P1.2a 唯一行情配置与显式路由（实现候选）

用户报告 P1.1 默认原厂 SDK 的 cargo test --locked 通过（test ok，未收原始日志）；不推定其他 feature 或正式柜台已通过。本次合并 CtpDataClientConfig / CtpMultiDataClientConfig，唯一 instrument_ids 集合、唯一 new、唯一 Factory downcast；删除 new_multi 与旧配置，不保留别名。DataClient::venue() 固定 None，显式 routing() 对单/多合约一致。原生 MD front 状态不再随合约数量派生单一 venue，各合约真实市场身份仍保留。示例与现有路由/Bar 测试同步迁移；补空集合拒绝断言，保留重复 wire symbol 保护。执行 Config、Trader/MD 独立连接参数、账户绑定、metadata bootstrap、恢复输入本次不改，防止跨切片引入退化。在线未编译；需本地 cargo test --locked（包括实际 integration 测试入口及示例构建）。后续 P1.2b 再按 §4.1.1 分离配置和实际账户绑定，不开放交易。

### 10.1.31 P1.2b MD/Trader 配置及原生调用边界分离（实现候选）

用户报告 P1.2a 本地 cargo test --locked 通过（test ok，无原始日志）。删除 CtpFronts；CtpFrontConfig 表达单一前置的 library/address/production_mode。CtpCredentials 仅持有登录信息；CtpTraderConfig 另持有 Trader authentication。DataClientConfig 使用独立 MD front/credentials 与可选 instrument_query；ExecutionClientConfig 仅需 trader 配置。MdSession::connect(front, credentials, timeout)、TraderSession::connect(trader, timeout)、query_instruments(trader, instrument_ids, timeout) 不再依赖完整业务配置。静态 front 校验复用；调用方、示例、现有测试同步迁移，不增加 SDK 管理或依赖。

当前合约定义仍通过 Trader 查询，instrument_query=None 允许构造但 connect 明确拒绝（在 sender 访问及原生会话创建前），待 P1.4 复用已验证 CacheView 定义后才真正支持 MD-only connect。示例保持已知相同凭据的旧用法，仅由使用者显式复用，不把相等关系写入 Adapter。执行原有 exchange/account issuer、InvestorID 查询、settled_trade_fees/history 暂保留，后续单独迁移，未改变现有账户恢复、认证/回报、行情算法或权限。新增缺查询配置的无连接负例。在线未编译；等待本地 cargo test --locked。

### 10.1.32 P1.3a Trader 认证、登录事实与会话有效性（实现候选）

用户报告 P1.2b 本地 cargo test --locked 通过（test ok，无原始日志）。本次仅实现 Trader 会话的认证和登录契约：回调保留 BrokerID/UserID/AppID 和登录 BrokerID/UserID/TradingDay/FrontID/SessionID/MaxOrderRef；匹配本次请求 ID、成功状态、终止回报及真实身份，缺终止 payload、错误身份、无效交易日均拒绝。不把 session ID 的正负或 MaxOrderRef 数值擅自作为合法性判据；保留原始语义供后续委托恢复使用。认证可选仍由配置决定，认证失败不降级。正式柜台实际回报兼容性、UserProductInfo、终端采集及结算仍待真实接入验收；不能从本地合成测试推导正式认证成功。

TraderSessionValidity 是每个原生 handle 的小型原子有效性契约，不是业务 FSM：WAITING→CONNECTED→LOGGED_IN，任何断开、重复连接、关闭或队列溢出使本代失效，登录确认 CAS 不允许覆盖已失效状态。复用现有 callback overflow 标记，TraderHealth 和 ExecutionCoverage 共享同一个有效性事实，原有 private_update 独立表达私有数据变更。查询入口/返回检查本代有效性，后续原有对账仍检查同一个事实。新 handle 才建立新会话；不实现原生 SDK 内部管理、不新增依赖。新增原生回调事实与不可逆失效 Rust 测试，迁移既有对账反例测试。未改 MD 认证/登录、账户字段映射、结算、实际订单能力；MD 登录另一个最小切片。在线未编译，待本地 cargo test --locked 后再继续。

### 10.1.33 P1.3b MD 登录与原生会话有效性（实现候选）

用户报告 P1.3a 本地 cargo test --locked 通过（test ok，无原始日志）。将原 TraderSessionValidity 移至 ctp_api 公共私有边界，命名 NativeSessionValidity；MD 与 Trader 复用同一不可逆原生会话失效契约，不引入第二套状态机。MD 登录回报由 bool 改为 owned BrokerID/UserID/TradingDay，匹配唯一 pending 请求、成功终止回报、实际身份；保留原厂6.7.13已有 request_id=0 兼容路径，仅限本代唯一 pending 登录。非空日期须有效，空日期不作为 MD 启动失败条件，也不得用作行情日期推导。实际柜台是否提供完整身份及日期需独立实测，拒绝错误或空身份，不自动放宽。

MD 连接/断开回调同步更新同一 handle 有效性；登录前不交付行情，失效后拒绝原生订阅、消费旧回调及定时 Bar 发布（在处理边界检查，不声称与异步 native callback 原子化整个业务处理）；已排队的 Nautilus 消息仍受现有 egress 机制约束。重连继续释放旧 handle 后重新建立。新增直接 SPI 回调和 pending 规则测试，保留原 Trader 有效性与恢复测试。未修改 SDK 依赖、行情归属算法、账户及交易能力；未证明正式柜台登录兼容性。在线未编译，待本地 cargo test --locked。后续 P1.4 合约定义及账户绑定。

### 10.1.34 P1.4a 行情合约定义加载（实现候选）

用户报告 P1.3b 本地 cargo test --locked 通过（test ok，未取得原始日志）。复用锁定 Nautilus Factory 的 CacheView 注入及 Cache::instrument 公开访问；连接时同步读取宿主定义，释放借用后才 await Trader。仅缺失 ID 才需 instrument_query 并查询；已有定义全部有效时无需 Trader 配置、库或连接。缓存命中须为符合当前支持范围的 FuturesContract：原始合约/交易所、CNY、固定正 tick、整数手数/乘数及日期范围等基本事实有效。不以缓存命中证明来源权威、现时柜台可交易或真实保证金。由宿主负责已加载数据来源与有效期，Adapter 不自行刷新或覆盖已有定义。

查询只覆盖缺失 ID，验证结果数及标识；MD 登录后、发布前重新读取宿主 Cache，已有定义市场事实冲突或消失则拒绝启动，已出现且一致的定义沿用宿主副本（保留其非行情元数据），仅仍缺失的定义走标准 DataEvent。无需写入 Core Cache 或等待 Core 事件应用；LiveNode 原生启动流程负责行情连接后、执行连接前 drain 合约消息。该复查只能看已应用 Cache，不能证明其他客户端尚未应用的事件无冲突，也不提供实时 metadata 刷新或跨客户端并发权威保证。既有本地定义副本用于运行期行情处理，不新增缓存管理器或 provider。新增 Cache 命中无需 Trader、无需重复发布、缺失无配置、同 ID 市场字段冲突及无效定义单元测试；已有 Factory 缺查询配置负例继续有效。执行恢复的额外合约定义范围及账户绑定另行处理。本次不修改 Nautilus Core、ctp2rs 或依赖，未运行本地编译或实际 MD-only 柜台连接。

### 10.1.35 P1.4b-1 原生资金账户与查询主体绑定（实现候选）

用户报告 P1.4a 本地 cargo test --locked 通过（test ok，无原始日志）。执行配置新增必需 investor_id/native_account_id，登录 UserID 不再充当查询 InvestorID；Debug 不输出原生账号或结算历史。使用已验证登录 BrokerID 与明确 InvestorID/AccountID/CNY 查询资金，保留并核验返回 BrokerID/AccountID/TradingDay/CurrencyID，唯一成功终止查询后本代会话保存配置绑定。后续查询从会话事实取 BrokerID 与已绑定 InvestorID，不再传入凭据；不按交易所缩小原生查询范围。订单/成交/持仓行保留原生 BrokerID/InvestorID/InvestUnitID，在业务投影前核验，订单若提供 AccountID/CurrencyID 也核验；未支持的非空投资单元拒绝，不将空可选字段解释为独立账户证明。资金行自身不含 InvestorID，查询成功不能单独证明柜台侧 InvestorID 与 AccountID 的唯一对应；实际绑定依赖经纪商资料与账户级查询实测。未增加真实账户权限或自动结算。

新增 Rust SPI 身份回报正反例与静态空身份拒绝测试。现有示例启用执行时必须提供 CTP_INVESTOR_ID/CTP_NATIVE_ACCOUNT_ID；同步迁移既有受控 native 夹具和其运行环境，使用不同的固定 login/investor/funds 值，补此前缺失的 MD/Trader 登录、认证与账户身份回报；不是新增 Python 探针。真实环境必须提供实际身份，不自动填充。此切片保留旧 exchange/账户 issuer/历史归档及恢复映射限制；下一切片统一迁移 provider CTP、显式交易所路由、账户级 Cache 过滤、全账户报告及历史验收，不能仅替换 venue()。不修改 Nautilus Core、ctp2rs 或依赖。在线未编译，未运行夹具、真实柜台或下单；用户本地测试后继续。

### 10.1.36 P1.4b-2 CTP provider 账户、真实市场路由与全账户恢复（实现候选）

用户报告 P1.4b-1 本地 cargo test --locked 通过（test ok，无原始日志）。CtpExecutionClientConfig.exchange 替换为 exchanges: Vec<CtpExchange>，拒绝空/重复路由，routing() 返回标准 Nautilus RoutingConfig；AccountId issuer 必须 CTP，ExecutionClient::venue()、ExecutionMassStatus.venue 及前置状态采用 CTP。真实 InstrumentId.venue、native order/trade identity 的市场部分保持交易所。示例按配置合约的实际市场派生显式命令路由，使用 add_exec_client_with_routing。当前所有交易命令仍拒绝；不因路由配置推定实际市场交易能力。

恢复报告按整个已绑定 InvestorID 的查询范围生成，不依据 exchanges 过滤；取消 instrument venue=account issuer 的错误判定。Cache 活跃订单、在途订单、持仓按 AccountId（不按 provider venue 或路由市场）检查；另拒绝本 client 尚无正确账户绑定的活动委托以及无法确认其他账户归属的国内期货未绑定订单。其他明确账户的业务不纳入本账户覆盖。报告与账户 issuer 一致性明确检查。已知 SHFE 成交/仓位/历史恢复限制仍保留；非 SHFE 不支持的回报导致整批拒绝，非路由市场的合法未成交订单仍必须纳入报告，缺定义则拒绝，不假装完整。SHFE 历史报告外层 venue=CTP，内层真实市场仍 SHFE，不将历史恢复能力扩展到其他市场。同步迁移现有验证夹具的 CTP-RECOVERY 账户标签和历史报告外层 venue；真实旧账户标识/历史/持仓不自动重写，已存在旧 exchange issuer 的持久化数据须在迁移前离线核对并明确迁移或隔离，不得直接用新空账户重启。账户与 client 的唯一真实归属仍需宿主部署保证；本切片不新增全局账户 registry。

新增同账户两交易所订单（含非配置 route 的 SHFE 订单、相同原生 OrderSysID 仍不冲突）、其他账户隔离与跨市场 Cache 覆盖、静态路由拒绝/实际 builder 注册测试。保留已有费用、库存及历史验证。额外合约定义若不在 Cache 仍阻止恢复，后续研究如何用现有公共入口在启动前加载完整账户合约，不修改 Core。P1.4b-2 未实际编译/运行，尚不能宣称 P1 实际验收结束。未改变资金投影算法、结算权限、交易实现或依赖；生产门禁保持关闭。

### 10.1.37 P1 整体组合审查与关闭路径修正

用户报告 P1.4b-2 在 e56651e 基线本地 cargo test --locked 通过（test ok，无原始日志）。此前各 P1.1–P1.4 切片同样有用户报告测试通过；这是默认原厂路径的本地测试反馈，不推定原厂实际柜台、显式 OpenCTP、无 SDK、冲突构建或原生故障测试通过。

直接审查 config.rs、factories.rs、data.rs、execution.rs、execution/session.rs、execution/reconciliation.rs、ctp_api/mod.rs、md.rs、trader.rs 与既有 P1 实现契约。生产默认 feature、唯一 Factory 构造、独立 MD/Trader、原生登录有效性、按需合约查询、账户身份与真实市场路由的基本职责已统一。没有 SDKManager、全局账户注册器或另建合约缓存管理器；不修改 ctp2rs/Nautilus Core。以下未闭合事项不由测试数量掩盖：

| 事项 | 当前证据与处理 |
|---|---|
| P1 SDK 构建矩阵 | 默认原厂由用户报告通过；OpenCTP、无 SDK、互斥及独立调用方在最新 HEAD 未复验；复用普通 Cargo，不新增 SDK 内部探针 |
| 真实柜台登录及账户绑定 | 尚未取得真实生产资质、身份/认证/结算资料及只读接入证据；不能自动从 UserID 推导 InvestorID 或资金账号 |
| 原生释放 | Trader reopen 查询/投影发送错误经 ? 直接返回，可能仅后台 Drop 后再次创建会话；MD bootstrap 数据发送/Egress 构造错误同样缺显式 close；本切片修正这些正常错误返回路径，并把原 NativeReleaseTimeout 扩展为 NativeReleaseError(Timeout/Failed)，重试循环遇到任一释放未确认错误即退出，不把普通错误重试用于未知释放。新增 Rust release 失败类型测试，不新增管理器 |
| 原生取消 | connect/reopen 外部 future 被取消、TaskGroup 强制终止、显式再次 connect 等路径仍需验证是否存在后台释放与新 handle 重叠；本次没有证明此类路径安全，ENG-01/S05 保留 |
| 合约完整性 | MD 已有定义可复用，执行全账户报告缺任何必要定义仍拒绝；P4 必须解决启动前定义交付与已应用证据，不能等待宿主将来才处理的事件 |
| 账户覆盖及旧身份 | 新 issuer=CTP，旧 exchange issuer 的持久化记录不自动重写；多 client 实际唯一账户归属由宿主明确配置并在 P4 验证；未配置市场不从对账过滤 |
| 资金与 Ready | 当前 reported balance 仍为原有投影，generate_mass_status/reopen 发出报告后不等价于 Core 已应用；P4/P5 修正账户权威、对账完成、未决发送及恢复门禁。所有交易命令仍 read-only |
| 行情与 Bar | P1 只调整原生会话及定义接入，不改变现有有损 TradeTick、订阅、盘口、时间、Bar 算法；P2/P3 按 §5/6 与既有 V2 反例继续 |

本轮新增的关闭错误路径修正尚未本地编译。P1 主要实施完成、整体验收仍开放；先验证本次改动，后续补实际生命周期验收，再按 §10.2 推进 P2。正式柜台/原生故障证据不能由普通单元测试替代。37 原问题仍不在本阶段批量标记关闭；历史 D1 证据继续有效。

### 10.1.38 P1 原生资源跨代隔离（实现候选）

用户报告 ae4b413 本地测试通过（test ok，未取得原始日志）。在现有 NativeFront 边界新增每逻辑客户端的 NativeFrontSlot；MD 与其临时 Trader 合约查询共享一个槽，执行客户端拥有独立槽。槽在原生构造前独占获取，随 NativeFront 及其后台释放闭包转移；仅在 Release 正常返回、API/SPI/flow 已清理后释放。Future 取消、Drop、TaskGroup abort 和 Release 超时不能提前解锁；后台正常完成后允许同一客户端重新 connect。未确认的构造失败（包括 SDK builder 错误、panic 或空指针）及 Release 失败保守阻断本客户端后续创建，不假定 native 已清理。此策略不跨不同客户端实例提供全局排他，不解决 native Release 本身的内部正确性；真实 SDK 回调静默及异常终止仍需专项证据。

客户端 drain 在 TaskGroup 完成后检查槽，不把 Rust task 停止当成原生释放确认；初始 connect 与所有 reconnect/合约查询使用同一槽。Trader 初始账户发布与状态构造失败显式关闭会话；MD Drop 同样使有效性失效。新增受控 Rust 测试：取消 close 时阻止重新获取，完成后允许；Drop 后确认释放；释放失败持续阻断。未新增全局 manager 或 SDK 依赖，未修改 ctp2rs/Nautilus Core；生产交易门禁不变。在线未编译、未运行原生夹具及实际柜台。下一步本地 cargo test --locked，随后核对 SDK 构建矩阵与 native 生命周期验收，P2 不依赖真实交易放行。

### 10.1.39 ctp_api 职责与私有接口审查（组织及封装候选）

用户报告 9a457d9 本地测试通过（test ok，无原始日志）。在 P2 前直接审查 ctp_api 全部源码及 data/book、execution/session/reconciliation 调用者。保留 MD/Trader 两条原生会话主线、单一 SDK 边界、每客户端 NativeFrontSlot。原 mod.rs 混合资源、回调、协议，重组为入口及 native.rs（SDK/资源/有效性）、callback.rs（有界队列）、protocol.rs（原生字段与返回码）；MD/Trader 的 SPI 回调放入各自 callback.rs，Trader 独立 query.rs 管理既有请求序列、流控与回报路由，测试与生产文件分开。没有抽象统一 MD/Trader 登录或引入 manager；两者协议差异保留。

收紧接口：NativeSessionValidity、SDK API、回调、请求 ID、原子状态不再暴露给客户端；TraderHealth 只提供 is_current，ExecutionCoverage 通过 ensure_current 检查原有两项证据，生产调用者不能直接构造或替换 health。外部测试使用受控测试构造/失效方法；MD next 只用于内部登录，next_callback 保留单回调推进契约供 Bar 截止水位。Trader account 重命名 bind_account，wait_for_disconnect 改为 wait_for_invalidation（还可能因为私有状态变化结束）。盘口层数常量由 market_data 直接提供。其余行情映射、真实账户资金、请求节奏、OpenCTP 释放兼容逻辑、SDK 依赖和交易门禁未改变。

后续审查：原生构造/注册 SPI 后至 NativeFront 接管的同步 panic 窗口、释放失败时资源保留、OpenCTP 静默等待的真实契约、查询返回失败后会话复用及私有状态连续性。P2 再统一 MD 原始行情与派生投影，不在本轮提前改变语义；P4/P5 完善 Trader 身份/账户/执行事实接口，不预造未来 OrderManager。候选未在线编译/运行，待本地 cargo test --locked；不宣称真实柜台验收完成。

### 10.1.40 NativeFront 原生所有权与异常安全（实现候选）

用户报告 1dbe2198 本地测试通过（test ok，无原始日志）。审查 native.rs、MD/Trader open/connect：原 SPI 注册、front 注册与 Init 在 NativeFront 接管前执行；Rust unwind 会提前丢弃回调及 flow。Release unwind 原闭包同样会提前析构资源；创建释放线程失败时同步 Release 可能无限阻塞 Nautilus 事件循环。调整为先构造 callback/队列，再创建 API，由 NativeFront 接管 API/SPI/flow/lease 后统一 initialize；未知部分初始化的 Rust unwind 保守保留整代资源（不假定可安全 Release），返回 Unconfirmed，槽保持占用。Release 闭包在移交线程前以 ManuallyDrop 保留资源，正常 Release 返回后才显式析构并完成 lease；释放 panic 或线程创建失败时不提前销毁 API/SPI/flow、不在调用线程执行 Release。日志明确报错，仍禁止同客户端后续新建。保守保留是异常路径资源泄漏与可用性取舍，不能自动解除，需进程级处置；不声称捕获 native abort/segfault、SDK 内部异常或证明 SDK 真实静默。原 OpenCTP 兼容等待仍保留，需后续专项验收。

新增合成测试检查初始化 panic 和未执行的 Release 闭包销毁后 SPI/flow 保留及槽阻断，强化 Release panic 测试验证 SPI/flow 不析构；原取消与正常清理测试保留。未变更 ctp2rs、Nautilus Core、依赖或 P2/P4 算法。尚未编译运行；本地 cargo test --locked 后继续 callback/protocol 接口审查。

### 10.1.41 Callback/Protocol 完整性与接口审查（实现候选）

用户报告 382b992 本地测试通过（test ok，无原始日志）。Callback 原先 Full 后设置独立 AtomicBool，消费者可能在该标志发布前排空队列并再次挂起，无后续回调时无法被唤醒。保留有界 MPSC，统一单代 NativeSessionValidity 原子状态（WAITING/CONNECTED/LOGGED_IN/INVALID/OVERFLOW），队列创建时产生唯一共享有效性；OVERFLOW 为不可逆终态，普通 invalidate 不覆盖溢出原因。Full 后发布状态并 Notify 单一消费者（保留 permit），next 前后检查有效性中的溢出状态；两端 Drop 及 Closed 使本代失效。CallbackSink 不再公开 overflow/Release 字段，仅通过 validity/release_guard/mark_callback 传递实际需要的能力；不引入全局队列或新的业务状态机。仍不声称整个回调处理和外部发布与溢出原子化，已出队事件可能先于溢出观察交付，P2 仍需端到端完整性边界。

Protocol 保留立即提交返回码与异步回报的区分、request_id/last 原始事实；None rsp_info 的已有兼容规则不改，不视为请求匹配或业务成功。显式拒绝正负 DBL_MAX 哨兵的 Decimal 转换，保持公开 raw CtpTick 映射原样；增加字段终止、非法输入不部分写入、返回码及回报区分测试。无新依赖、不改 SDK/Core、查询节奏或行情/执行算法。新增确定性模拟溢出发布晚于排空的唤醒测试、端点 Drop 失效测试；既有测试迁移至唯一有效性。未在线编译运行，待本地 cargo test --locked；后续审查 Trader 查询请求失败/取消及会话复用、OpenCTP 兼容释放证据。

### 10.1.42 Trader 查询事务与会话复用审查（实现候选）

用户报告 aa696c6 本地测试通过（test ok，无原始日志）。Trader 查询仍为独占 &mut self 串行进行，QueryPacing 单代管理请求 ID 和每次提交间距，保留 -2/-3 有界重试；不创建并发请求表。此前超时、Future 取消、回报验证失败依赖外层 worker 关闭会话，ctp_api 自身并不保证旧会话不可复用。新增私有 QueryGuard（仅作用域失效保护，不是请求 manager），在 instrument lookup、bind_account 与 execution_coverage 三个逻辑查询边界持有单代有效性引用，成功且当前代仍有效才 complete；错误、取消、panic unwind 通过 Drop 立即使代失效。execution_coverage 是三次串行查询的整体边界；不把部分结果当作完整覆盖。保守策略连没有实际发出的查询失败也可能退休会话，不声称 SDK 请求被取消。旧 TraderHealth/ExecutionCoverage 随之失效。QueryPacing 在等待前及实际提交前检查共享有效性；避免等待流控期间已经观察到失效的会话继续发送，不能消除检查与 SDK 调用之间的真实断开竞态。wait_for_invalidation 入口同样检查 native 有效性。原 worker 重连、账户身份和请求 ID 匹配机制不变；未来真实交易私有回报持续性和 SDK 回报类型/序列契约待 P4/P5 及原生夹具验收。

新增查询作用域成功/失败、超时取消影响已发 health、流控期间失效阻止提交测试；既有 pacing 测试建立真实登录状态。未修改依赖或 Core/ctp2rs，未在线编译运行，待本地 cargo test --locked；后续审查 MD 会话与接口、整体收敛。

### 10.1.43 MD 订阅协议所有权与回调接口审查（实现候选）

用户报告 8dffb2a 本地测试通过（test ok，无原始日志）。审查 MD Session、SPI、run_md_session、QuoteSubscription 及行情消费者。原生订阅在途状态原先分散在 worker 全局 pending 和每品种 pending；MdSession 丢弃非末尾成功回报，非末尾错误提前解除在途，且终端无 symbol 回报可能错误关联。现在 MdSession 持有唯一 PendingSubscription（symbol、方向、deadline、已观察错误），request_subscription 显式发起单品种变更，直到 last 才允许下一请求；每行检查方向和可用 symbol，保留非末尾错误；未知在途或不匹配回报 fail-closed；成功/拒绝终端回报带已关联的确定 symbol。MD callback 处理错误立即失效，超时由 worker 的既有 select 定时器驱动并调用 expire_subscription 失效；不在 MdSession 中另起 timer/task。DataClient 只持有品种 desired/active/rejected 及既有 quote watermark，删除两份在途状态。保留单回调消费、水位、重连、拒绝处理、raw capture 与行情映射算法。

此策略依赖每次 native 单品种订阅正常提供终端响应；对缺失终端或无在途回报保守重连，不能区分 SDK 未提供 caller-assigned ID 时跨请求的相同方向/相同 symbol 迟到重复回报，需真实 SDK 夹具验证。新增三个协议测试覆盖无 symbol 终端、方向/品种不匹配、非末尾错误等待终端；调整既有订阅意图测试。QuoteSnapshot 与 CtpTick 重复字段转换、capture_raw 跨线程锁、unknown exchange 原始事实保留及统一数据观测属于 P2 行情语义重构，当前不提前改变其契约。未改 SDK/Core 或依赖，未在线编译运行，待本地 cargo test --locked。

### 10.1.44 MD 订阅领域接口与超时封装（实现候选）

根据用户对 §10.1.43 接口自然性的质疑，恢复 MdSession::subscribe(symbol) / unsubscribe(symbol)，内部统一 request_subscription，连接时保存既有 timeout 作为订阅超时（不新增配置）。删除公开 subscription_deadline / expire_subscription，DataClient 只通过 is_subscription_pending 判断是否允许下一次串行变更。PendingSubscription 保存绝对 deadline，next_callback 内部在单次回调接收与超时之间选择，超时/回调处理错误仍统一失效；取消一次接收 Future 不改变 deadline、在途请求或已匹配状态。ensure_valid 也检查在途 deadline，覆盖外部 biased select 持续选择其他分支及 Bar 截止前校验；未引入后台定时器或额外任务。单次成功接收至多消费一个队列事件，非末尾回报仍可返回 None，保持既有 Bar 队列水位语义。三个新增暂停时钟测试覆盖接收取消不重置截止时间、单次消费、过期拒绝消费缓存确认。未改变订阅回报匹配与 P2 行情语义。231eeea 未收到明确本地测试结果，本候选包含其变更且仍需本地测试与 SDK 实证。

### 10.1.45 MD 原生订阅完整归属及意图驱动（实现候选）

根据用户指出 is_subscription_pending 仍泄漏原生协议细节，将原生订阅 desired/active/rejected/pending 全部归属 MdSession 私有 MdSubscriptions。subscribe/unsubscribe 表达目标而非立即完成原生操作；重复意图幂等，未提交的相反意图直接合并，next_callback 每次至多提交一条可推导变更（先退订后订阅），在 await 前保存在途请求，随后消费至多一个原生回调；不新增任务、请求队列或 manager。回报关联、失败、超时契约延续 §10.1.43–44。MD 只向上层交付仍 desired 且已 active 的行情，取消意图立即停止交付，SDK 未确认的退订不宣称完成。拒绝订阅不影响其他品种，重复意图不重试，撤回再订阅或新代重新提交；退订失败仍使会话失效。

DataClient 不再持有 QuoteSubscription 或任何原生在途/确认/拒绝状态；保留业务 Subscriptions 及独立 last_quote 发布水位（跨重连保留），每次 watch 意图变化将各品种需求汇总成原生订阅意图传递；新代重放当前需求。唯一额外领域查询 is_unsubscribed 用于原有 best-effort 断开前退订完成判断（目标空、确认空、无潜在在途），而非 pending getter；原有 shutdown 的一秒等待及跨任务通知机制不变，不保证断开前全部退订已被 SDK 确认。三个新增状态测试覆盖意图合并、在途反转及完整退订、拒绝局部性与重放、退订失败不误判；移除 DataClient 原生状态测试并保留行情水位测试。未改 P2 行情映射、依赖或 SDK/Core。59efa41、231eeea 尚无明确用户测试报告，本候选包含其修改并待本地编译测试与真实 SDK 验收。

### 10.1.46 ctp_api 整体静态收敛审查（实现候选）

用户报告 327abcb 本地测试通过（test ok，无原始日志），包含 §10.1.43–45 的 MD 订阅协议、领域接口与意图驱动。整体按实际 DataClient / ExecutionClient / SDK 调用边界复核：保留 private facade、native（原生资源与跨代隔离）、callback（有界跨线程传输）、protocol（协议转换）、md（行情会话与原生订阅）、trader（认证、身份、串行查询及快照）；内部 callback/query/snapshot/test 分离以职责为界，不按行数继续拆分，不引入统一 Session trait、Manager 或请求注册表。NativeFrontSlot 及 NativeReleaseError 仅用于客户端任务生命周期与隔离；MD 不再暴露 pending/deadline，is_unsubscribed 仅用于尽力退订；TraderHealth 与 ExecutionCoverage 保留独立快照时效契约，非全局状态。

发现 MD/Trader Callbacks 与各自 CallbackSink 冗余持有 NativeSessionValidity Arc，生产路径虽传同一实例，部分测试实际构造不同实例；删除 SPI 冗余字段，连接/断开经 sink 的领域操作更新队列唯一代状态，session/health 仍读取同一 Arc。新增连接、溢出、断开与重连不可复活的共享代测试。没有新增依赖、不改 SDK/Core，不改变行情投影、请求或执行算法。

收敛边界：P1 ctp_api 静态审查及实施切片完成候选，不等于生产门禁通过。原厂/兼容 SDK 实证仍需确认构造失败可释放性（当前未知失败保守占槽）、Release 与 SPI/flow 生命周期、OpenCTP 静默等待仅兼容启发式、订阅 terminal/重复回报（缺 caller-assigned ID）、Trader 流控与真实回报完整性；取消/有效性检查不使 SDK 原子化，shutdown 退订仅尽力，不证明已退订。P2 继续处理 QuoteSnapshot/CtpTick 重复事实和 capture_raw 锁、未知交易所原始事实保留、投影一致性及队列/egress 端到端契约；P4/P5 处理账户与真实交易私有回报、交易门禁。此轮候选待本地 cargo test --locked，测试通过后可进入 P2，不以无 SDK 单元测试宣称原生生产验收。

### 10.1.47 Native 资源抽象减法（实现候选）

根据用户最终审查确认，保留 NativeFront 泛型所有权与跨代 Slot/Lease；将匿名五元组改为私有具名 NativeResources（API/SPI/flow/quiet/lease），不增加独立行为层。Release worker 直接获得 ManuallyDrop 保护的闭包，移除已无同步回退用途的 Arc<Mutex<Option<closure>>>，线程创建失败继续 fail-closed。将 FrontRelease 明确为 OpenCtpCallbackQuiet，只有 OpenCTP 6.7.11 配置持有共享 Arc<Mutex<Option<Instant>>>；默认原厂配置为零尺寸，不为兼容启发式创建共享分配。保留原厂/兼容原有释放时序、进程级库保活、错误隔离与既有异常/取消测试，不把静默启发式当成 native 生命周期证明。构造失败可否安全解除槽须 SDK 证据，暂不改变。此轮未获 6f59cff 单独测试报告，候选包含其修改；未在线编译，待本地 cargo test --locked 与兼容 SDK 构建验证。后续继续 MD 初始化/订阅职责及 Trader 查询结果不变量收敛。

### 10.1.48 MD 初始化与运行期职责收敛（实现候选）

用户报告 9d7c246 本地测试通过（test ok，无原始日志），包含 §10.1.46–47。MD 仅一代一次登录，connect 内按连接→提交固定 LOGIN_ID→验证终端回报→确认有效性顺序执行；删除长期 next_request_id/login_pending/login 字段及 PendingLogin 对象，保留 broker/user/可选日期验证、6.7.13 id=0 兼容、last 必须有结果及总 bootstrap timeout。连接/断开是私有 Event，MdEvent 仅含运行期行情/订阅结果/未知交易所；运行期连接变化直接返回失效错误，不重置后复用原 Session。登录等待收到意外订阅响应 fail-closed。NativeSessionValidity 是登录后唯一会话有效性事实。

PendingSubscription 仅持有请求事实并检查回报方向/品种、累积错误；MdSubscriptions 独占 pending 的取出及目标/确认/拒绝集合更新，构造终端事件；MdSession 内部 receive_callback 负责绝对截止时间与单回调消费，不新增行为对象。原意图合并、幂等性、拒绝隔离、超时/取消与 Bar 水位契约保持。测试迁移至正确的领域所有者，补充非末尾登录回报不能完成登录断言。未改行情映射或依赖，不修改 SDK/Core；无在线编译运行，待本地 cargo test --locked；下一步收敛 Trader TradingDay 不变量与最终接口复核。

### 10.1.49 Trader 查询日不变量与 ctp_api 收敛终点（实现候选）

用户报告 3377c69 本地测试通过（test ok，无原始日志），包含 MD 初始化/运行期及订阅职责减法。ExecutionCoverage 的成功构造以有效 Trader 登录及账户绑定为前提，登录 TradingDay 已验证；删除 login_trading_day 的 Option，在查询开始从 query_identity 获取并保存该代必有的交易日，完整批次成功后返回。下游 ensure_single_trading_day 直接以登录日为唯一基准，所有订单/成交/有暴露持仓必须同日；空批次仍具备登录日，不从回报行猜测日期。history::read 接收必有 &str，删除重复缺失判断；测试数据同步，新增空批次与非法日期断言。保留 String 表达既有日期格式，不引入新日期类型或新层。查询批次不是原子快照；账户/执行事实与 TraderHealth 时效语义仍留 P4/P5。

最终静态收敛复核：原生资源具名、单一代有效性、共享有界回调传输、私有协议转换、MD 一次性登录及目标订阅差异驱动、Trader 独占串行查询均具备明确现有职责；不再新增管理器、统一 Session trait、请求注册表或无用途包装。必要边界泄漏（MD queued_callbacks/next_callback 的 Bar 截止水位、capture_raw 和 QuoteSnapshot/CtpTick）、Trader 只读 freshness/订单事实投影及兼容 SDK 启发式已明确后续归属，不以形式简洁破坏现有正确性。P1 ctp_api 静态收敛任务候选完成；未在线编译，待本地 cargo test --locked 后进入 P2。原生构造失败安全分类、SDK 真实回报与 Release 契约仍缺实证，保留隔离，不开放正式交易。未改 Core/ctp2rs/依赖。

### 10.1.50 SDK family feature 命名稳定化（实现候选）

用户报告 c3c9ff6 本地测试通过（test ok，无原始日志），P1 ctp_api 静态收敛实施已通过本地测试。进入 P2 前按用户要求将根包 SDK feature 从 `ctp-v6_7_13` / `openctp-v6_7_11` 改为 `ctp` / `openctp`。默认 ctp、互斥约束、无 SDK 纯 Rust 路径均不变；实际 ABI 版本仍由 Cargo.toml 内部 ctp2rs/ctp_v6_7_13、ctp2rs/openctp + ctp2rs/ctp_v6_7_11 指定，依赖 rev 和锁文件不变。根代码 cfg、示例、集成测试和现行构建文档同步；历史实验记录、历史迁移章节及独立验证工具自身的 ctp2rs SDK feature 保持原样。旧根 feature 名称不留 alias。SDK 家族不是运行环境选择，也不改变生产/模拟模式配置。未来同家族 ABI 升级需独立验证头文件、动态库及接口差异，不改变公共 feature 名称。待本地验证默认、无 SDK、OpenCTP（匹配 SDK 环境）及互斥拒绝。无在线编译运行，不修改 Core/ctp2rs 或业务算法。

### 10.1.51 SDK feature 迁移遗漏修正

用户本地报告 490f17d 默认 cargo test 编译失败（E0432，common::reconnect 被旧 feature cfg 排除）。修正 src/common/mod.rs 遗漏的条件编译，并补查上一轮未覆盖的 common、calendar、calendar bin 及相关测试源码；不改变任何功能、SDK 版本或依赖。待本地重新编译验证。

### 10.1.52 SDK 兼容收口及 P2.1 原始行情所有权迁移（实现候选）

用户报告运行期 SDK family/ABI 版本前缀检查 af8518d 本地测试通过（test ok，无原始日志）。P1 静态审查暂告结束；真实 SDK 及生产准入门禁不关闭。P2 按 §5、§6、§9 与 V2/M01–M14 推进，不另立审查体系。P2.1 将 MD 回调唯一 owned 原始输入改为 RawMarketData，原始标量/字符串与接收时间保留，未知交易所也进入有界队列后由 Data worker 进行身份验证，不能按错误身份发布。删除 capture_raw、RawSubscriptions 和回调侧 RwLock；CtpTick 公开结构、JSON 和时间回退契约不变，仅在订阅时由原始输入移动字段构造。旧 QuoteSnapshot 与 BookLevel 移入 Data 作为短生命周期规范化输入，保持旧投影算法、量价及 Bar 行为；这不是最终统一观察模型，仍有必要的临时字段复制与旧盘口空档解释，留 P2.2/P2.3 消除或修正。SDK 数字转换共用 common::parse::sdk_decimal，保留 Trader 原语义。未知/冲突身份拒绝发布，不误路由。新增一个真实 SPI 形状的队列所有权测试和两个 Data 转换测试，覆盖原生行复用后数据保留、未知/缺失/冲突交易所及非法时间、原始 sentinel 保留。此切片不关闭 M 矩阵，不宣称性能收益；完整原始队列元素大小、转换开销与实际 SDK 样本待测。未在线编译，待本地默认、openctp 和无 SDK 测试；后续统一观察水位、累计量及连续性，再按原验收矩阵推进。

P2.1 本地反馈：用户报告 cc6c92b 的 `cargo test --locked` 通过，但测试中复用 SDK 行的两次赋值触发 unused_assignments。修订为实际复用同一 SDK 行触发第二次回调，分别核验两条 owned 行情的原始值及 FIFO/队列数量；仅修改测试，生产逻辑不变。修订后的本地测试待复验；未据此认定 OpenCTP、无 SDK 或实收验收通过。


### 10.1.53 P2.2 统一市场观察的迁移前审查（设计候选，未编码）

用户报告 3b13bc0 本地测试通过（test ok，无原始日志），P2.1 进入下一切片。当前 TradeTicks::ingest 与 TradeSnapshots::ingest_located 分别维护时间/交易日/累计量；前者可接受非撮合期端点，后者先按 Calendar 定位，且竞价时将无价或零量改为不可用计数；前者的首场竞价桥接要求前置零量或可信前一业务日端点，后者可凭首场竞价的累计金额等式认领首帧；旧 Bar 截止也混在计量路径。不能机械选其一为公共基线。上述差异分别是计量、时间/阶段证据、订阅及消费者归属问题，不是 SDK family 差异。

按 §5.2/5.3/6.2 收敛所有权：ActiveMarket 持有唯一公共观察状态（不绑定 BarType 或 TradeTick 订阅）；每个合约有效输入在投影之前推进一次。时间水位与可信计量端点独立；同时间不同量可前进，非法未来/乱序不推进水位；合法时间但价格或金额坏不否定有效量。严格解析 TradingDay，已知交易阶段与日标签冲突时不认领计量；未配置 Calendar、未知覆盖、已知休市不得混同。闭市时的可信计量端点不自动证明成交归属；非撮合阶段正差需要单独解释，不能默认为普通交易增量。零 Volume 不将未提供或不一致的 Turnover 人工改写为零。数量与金额差分别核验；金额缺失、负值或回退时不跨坏端点拼差。

保留 §5.2 的 CounterSample / CounterState / CounterChange 候选语义；仅按实际使用确定 Rust 字段。首帧 Empty→Anchored，返回 Baseline；连续同日有效端点返回 Delta（包括零）；非法量/同日回退保留可信高水位并中断，低值不覆盖高水位，恢复首个合法端点不认领异常段差；会话丢失可保留可信旧端点，若已证同作用域且差可知仅返回 Discontinuous 的 known_delta，不发布普通 TradeTick；业务日推进建立新端点，不跨日相减。订阅变化仅重置相应消费者的认领资格；所有原生需求撤回且状态不再连续时可释放公共观察状态，后续重新建立基线。原生确认与 watch 合并时序仍须 M07 验证。TradeTick 的订阅首帧不认领订阅前区间；Bar 新实例同样不得认领生效前的未覆盖成交。价格去重/盘口重建状态是消费者状态，不是公共成交累计量。

迁移要求：第一步建立并独立测试实际公共观察接口，以同一输入连接 TradeTick 与 Bar 的适配路径，生产切换时删除两套原始累计计量，不长期保留双管线；Bar 临时消费公共计量结果与其现有计划/阶段/迟到策略，P3 再重做覆盖与归属。具体切片以能够独立编译且不误发布为前提。对旧测试 opening_auction_requires_verified_turnover_and_the_first_trading_phase 的首帧累计量认领以及 minute_bar_excludes_auction_prints_from_the_first_continuous_window 等 legacy fixture，必须区分独立源事实与旧算法预期；不能直接以旧输出要求保留未证明的竞价语义，也不能在本次设计审查中擅改 fixture。SimNow 实收零端点→7207 手竞价→连续增量 60 的证据仍保留。竞价跨阶段、缺口归属、窗口完整性及半秒规则适用域按 §6/P3 复核。事件时间合理性、采样覆盖、Source age、Bar grace 的阈值按 §9.1 分离，旧 2s/60s 仅为历史参数，不在本阶段凭空冻结新阈值。

P2.2 下一编码目标为单一观察入口、统一计量结果及独立消费资格，先以 M01–M07/M10/M14 的独立输入输出反例验收，随后结合真实投影和完整 P2 验收。当前仅静态迁移审查，未改生产代码、未执行测试，不关闭 M/B 门禁。


### 10.1.54 P2.2a 公共观察状态与 TradeTick 迁移（实现候选）

新增 data/observation.rs，由 ActiveMarket 持有 MarketObservationState，时间水位与 CounterState 分离；每个合约所有时间有效输入（含仅 Raw/Quote）先推进一次计量，TradeTicks 仅持有消费首帧资格，不再持有 TickBaseline 或独立计数。严格日标签、已知阶段冲突、未知 Calendar 覆盖拒绝认领计量；已知休市可保留计量端点，不直接发 TradeTick；无 Calendar 继续既有兼容模式。普通 TradeTick 消费同日正差及有效 LastPrice；复用历史采样间隔和竞价候选政策，保留真实时间、NoAggressor 和 synthetic ID。零量不自动制造零金额，金额差缺失/回退不抹去有效数量。异常未来/乱序不推进公共水位，未来偏差暂沿旧 Bar 的 2s 值独立命名，不作为最终实证阈值。断线、原生退订/拒绝、撤销全部需求或身份/时间解析错误使公共计量连续性中断；跨中断仅保留已知差，不认领普通 TradeTick。原始流仍先于标准时间校验发布。

此为可独立编译验证的迁移切片，不宣称 P2.2 整体完成：旧 TradeSnapshots 暂保留 Bar 的原计量和阶段/归属算法，P2.2b 将其迁入同一观察结果并删除重复基线；不新增第三套计数。旧 Bar 仍独立处理自己的窗口截止及计划，公共时间入口已统一。M01–M07 等独立状态反例补充，既有 TradeTick 实收形状测试迁移到测试 fixture（公共状态+投影），新增订阅前量不可认领测试。旧 Bar 测试不提前改预期。金额负值、回退、零量非零累计额及同量金额变化将金额端点标为不可用，下个合法金额端点先建立基线，不跨坏端点拼差；不宣称同日金额作用域完整；长间隔与跨阶段归属仍待 P2.2b/P3。未改 Core/SDK/依赖；当前环境无 cargo/rustc，待本地编译及两种 SDK 回归。

### 10.1.55 P2.2b Bar 公共计量迁移（实现候选）

用户报告 b58bc89 本地测试通过（无原始日志，未据此关闭 SDK 实收门禁）。旧 TradeSnapshots 被 BarObservations 替换，删除 last_seen/source_day/counter_rebase/Sample.volume 等独立计量字段；仅保留共享业务日 Bar plan、已定位端点时间/阶段和已认领的待归属首场竞价量价。ActiveMarket 只调用一次公共 MarketObservationState，TradeTick 和 Bar 消费同一 CounterObservation。Bar 用前置端点时间/业务日与自身已定位观察核验归属，不能把休市或未定位阶段的公共差值直接搬入后续窗口；断线及异常恢复不认领 Discontinuous。竞价量价由 auction_trade 一次判定，两种消费者独立归属；重复匹配零差不重复认领，首帧正累计量无前置证据不能认领，已认领竞价的价格冲突/金额异常/后续未证正差不继续作为完整首场竞价候选。仍沿用既有首场竞价候选政策、60s 采样、半秒分窗和 Bar 迟到/收线规则，不认定其已证明覆盖；P3 再处理每场竞价、未知/未归属量以及完整窗口首尾证明。单 BarSeries 增加订阅首帧资格，禁止新实例认领订阅前区间或此前共享的 opening_auction。

新增同一计量事实驱动两类消费者/重复竞价/不同订阅代次、首帧不足证据及休市异常量回退测试；旧测试 fixture 仍可使用旧会话定位，但计量由公共状态执行，不保留另一份算法。原先首场竞价测试补充显式合成零量/零额前置端点，非真实数据；原休市测试把休市无证正量改为合法不变端点，另独立验证休市异常高水位恢复，避免将旧忽略闭市端点的预期作为正确性要求。忽略的历史 replay/WH6 样本仍待复验。生产 Bar 的完整性仍有旧启发式缺口（包括未知竞价首窗及尾部），不宣称 P3 验收通过；不修改 Core、SDK 或依赖。本切片待本地编译/回归。

### 10.1.56 P2.3 公共盘口事实（实现候选）

用户报告 de76906 本地测试通过（无原始日志，未据此关闭 SDK/回放门禁）。远端 main 的 MD 测试已包含 3b13bc0 双回调修复，先前重复的 unused_assignments 日志不对应当前源码。P2.3 将五档 MBP 验证收敛到 data/book.rs::ValidatedBook，单次校验后投影 QuoteTick、Depth、Deltas；各输出保留必要的发布状态，不再重复解析。零量暂按空档解释（价格不作有效价使用）；负量、正量缺价/sentinel/零价、非网格、缺档后非空、重复/乱序价位或 crossed 全档拒绝，不从低档伪造 best；locked 双侧沿原政策暂允许。单边和双空为合法 Book，不发布伪造 Quote。无效快照不清空 Core 中的旧 book，而要求下一有效帧完整重建；本地 Quote 去重在单边/非法后清除，使恢复时可再发。此操作不是清除 Core Quote Cache，MID/stop/估值仍须 M08/M12 门禁，暂不宣称能力就绪。L1=1/L2<=5，明确拒绝超限，不静默截断；原测试的10档及跳过缺档预期改为拒绝，合法连续档及单边重建测试保留。暂不改 Quote/Book/Trade 发布顺序、订阅实例机制或 Egress，独立的盘口 liveness/失效传播及真实空档协议证据仍待后续验证。不修改 Core/SDK/依赖，未在线编译。

### 10.1.57 P2.4 TradeTick 兼容投影（实现候选）

用户报告 22b5948 本地测试通过，无原始日志。复核锁定 Nautilus Cache::price(Last)、OrderEmulator::on_trade_tick 及 TradeId 36字符契约；沿用 §5.4、§10.1.7 已有实际 Core 探针（tests/ctp_trade_matching.rs），不重复制造模拟器。TradeTick 仅是快照兼容投影，不改变正常 SubscribeTrades 或 Bar 独立聚合方向，不用基线/零量/虚假成交初始化 LAST。公共 CounterSample 保存已解析的前端点交易阶段（不是另一个计量所有者），普通投影在配置日历时要求同一连续阶段，或匹配期与紧邻连续期的已知连接且首秒内；原60s采样限制继续适用，闭市/报单/撤单阶段端点不得仅因相隔时间短就将差归属到新价。无日历保留兼容模式，不宣称阶段已验证；未知覆盖和日冲突沿公共观察拒绝。集合竞价候选归属仍按 P3 核验，不在本切片声称关闭覆盖缺口。保留现有 CTP-时间hex-累计量hex synthetic ID 编码，避免破坏已有消费者和重放标识；在合约及有效观察作用域内相同端点同ID，同时间不同量不同ID，不宣称 venue trade identity 或跨合约唯一。新增闭市→开市短间隔、同时间不同量与独立重放ID、等额异价反例。LAST 缓存可能空/旧、emulated stop 与报价陈旧问题仍按 §10.1.7/8 与 M13 限制；本次未开放相应交易能力，未修改 Core、SDK 或依赖。未在线执行测试，待本地复验。

### 10.1.58 P2.5a 订阅实例与原生意图（实现候选）

用户报告 f7b2e26 本地测试通过（无原始日志）。继续使用单一 watch 最新意图，不添加第二条命令队列。合约内统一单调 instance 分配；Quote/Raw/Trade 记录独立实例，Depth/Deltas 记录 depth+instance，Bar 保持 period+instance；重复相同订阅幂等，快速退订再订阅及深度改变获得新实例，保留未变消费者和公共计量。全部需求从无到有才分配 native_instance，不因添加消费者重复原生 subscribe。ActiveMarket 在 Quote 实例变化/重连清本地去重，Book 实例变化请求完整快照。原生 MdSubscriptions 的 desired/rejected 按 native instance 标识，PendingSubscription 捕获发起实例；旧实例拒绝不抑制新意图，当前实例拒绝仍不无条件重试；成功且物理订阅仍有效时不重复订阅。已提交的原生退订等待终态期间禁止旧行情进入重新产生的需求。已有单请求、终态确认、超时与错误边界不变。新测试覆盖合并后的实例身份、旧拒绝与当前拒绝、退订中再订阅。当前切片不宣称解决消费实例变更时队列已积压帧的精确边界、Native ACK 后源行情可用性或 shutdown busy 竞争；P2.5b/P2.6继续验收，不把 worker 采用新意图等同于已收到原生确认。未改 SDK/Core/依赖，未在线编译。

### 10.1.59 P2.5b 消费生效切面与关闭确认（实现候选）

用户报告 554b638 本地测试通过（无原始日志）。保持单一 watch；worker 在采用新意图时记录 FIFO 当前可见回调数与已消费游标，形成新实例的有界 admission fence。只隔离新实例，持续消费者及公共计量仍处理积压帧；取消时删除该实例 fence，重复意图不延长 fence。Trade/Bar 首个获准端点仍受原有 prime 规则。该切面是 worker 采用意图时已入队的回调，不是交易所时间/调用方请求时刻/尚在 SPI 构造中的回调的全序证明，也不是跨 Nautilus dispatcher 的应用确认。重连清除旧代 fence（旧队列随会话释放），以新会话确认及新观察重新建立消费资格。关闭由 watch 的 None 表达独立 shutdown 请求；专用 ACK 初始 false，仅 worker 采用 shutdown 且 native desired/active/pending 均空时确认，不能拿普通 busy=false 作为关闭确认；超时/失效走既有关闭释放路径，不宣称原生退订成功。补充 fence 隔离与显式 ACK 测试；未编译，不关闭 M07/M12 门禁。

### 10.1.60 P2.6a 单调时间与订阅切面收敛（实现候选）

P2.5b FIFO 可见数量切面无法覆盖正在 SPI 内复制、尚未入队的帧；P2.6a 利用本就需要的内部单调接收时间替换而非叠加 cursor/fence。RawMarketData 在复制原始字段前记录 std::time::Instant，CtpTick 公开结构、ts_init 与 JSON 不变。worker 采用意图时记录 adopted_at，按当前消费实例保留一个边界，严格 received_at > adopted_at 方可消费；旧帧即使延迟进入 FIFO 也不误认，连续消费者不移动边界。重连重建边界。不声称交易所/宿主命令全序。队列年龄使用单调 elapsed，不受墙钟跳变影响；队列年龄、源时间 freshness、活性等待三个私有常量分别暂取5s，不再由 connect_timeout 派生；未来偏差、60s 归属及 Bar grace 另保留原有候选值。源时间不新鲜立即撤销 ctp-md-data 当前观察信号；该信号只代表时间观察，不是所有消费者有效，更不是 Core Cache 失效。TTS 7x24 循环历史行情与实时源不能由 SDK family 或 production_mode 推断，当前历史兼容投影仍保留，尚未关闭生产 stale-source 标准输出门禁；必须先冻结显式实时/测试回放契约，不能仅凭历史时钟差断言源行情错误，也不能宣称旧价格已安全。补充独立时间预算与单调消费边界测试，未本地编译。

### 10.1.61 P2.7a 恢复前 Egress 尾批屏障（实现候选，可独立推进）

§10.1.9 的既有锁定源码证据维持：marker 只证明同 FIFO dispatcher 进度，不保证每条数据进入 Cache/策略/持久化；system 与 data 队列非原子。旧 Egress::ready 仅等待前一批 marker（或尾批未满直接允许恢复），不能证明未标记的尾批通过 dispatcher。保持原单 owner、有界256/512批次和复用 correlation（单 outstanding，未声称抗重复 marker）；在恢复前停止生产，等待已有 marker，若存在尾批则发送其 terminal marker，再等待 ACK。receipt 持有 AtomicBool + Notify，host handler 重新注册成功后释放并唤醒，检查 predicate 防丢失唤醒；不在 worker 注册 thread-local handler，不用 sleep 推断进度。恢复等待独立5s候选超时、可由 shutdown 取消；失败停止 worker 而不宣布已恢复。下一次 connect 的显式清理、handler 借用失败以及实际 live-loop/M12 应用级门禁仍待验证。新增真实 msgbus handler + FIFO 尾批反例（不是完整 LiveNode 实验）。此切片可独立于未决的源时间 live/replay 契约，不意味着 P2.6 已关闭。未本地编译，不修改 Core/SDK/依赖。

### 10.1.62 P2.6b 显式行情源时间契约（实现候选）

用户报告 5d79775 本地测试通过（未提供原始日志，不据此关闭实收门禁）。实时标准投影不得继续接受任意历史时间；引入独立 CtpMarketDataMode::Live / HistoricalTest 配置（枚举默认 Live，直接 struct literal 须显式设置，属于公开配置迁移）。它表达实际源时间契约，不表达 SDK family/柜台权限。Live 在公共时间水位和累计端点之前拒绝超过独立 source age 候选预算的旧帧；Raw 仍可诊断，未来/乱序沿原独立检查。HistoricalTest 是显式测试兼容路径，保留源时间与顺序检查，不宣称实时就绪、不接受 live Bar 订阅（其收线依赖实时墙钟），不等于支持循环重放或历史回测撮合正确性。示例默认 Live、TTS 历史测试探针明确设置历史模式；SimNow 不按 feature 推断。旧测试脚本仍需实际复验。源年龄预算暂5s、待证，不作为最终市场覆盖标准。当前旧帧引发明确计量中断及投影重建；未完成 Bar 的统一中断处理将随后收敛。未本地编译，不改 Core/SDK/依赖。

### 10.1.63 P2.6c 明确缺口后的投影一致性（实现候选）

收敛 ActiveMarket::interrupt_streams：明确断线/原生退订或拒绝、无法解释的身份/时间、时间有序但超龄的实时快照，使共享计量连续性中断、Quote 本地去重清除、Book 完整快照重建、Trade 首帧重定基、Bar 待归属状态清除。BarSeries::interrupt 保留既有实例和 closed_through，将已打开或已知不完整窗口截止全部退休（不发布），清除 pending/window reference/prime，避免重连重新发布已关闭或已丢失窗口；不因墙钟显示休市就证明此前窗口完整。Calendar/计量无有效端点同样中断 Bar 覆盖，不将盘口价格错误等同于数量错误。异常未来/乱序不得推进水位；早于可信水位的超龄旧帧不重置当前流。单纯活性等待超时仅撤销 freshness 信号，不凭无行情断言源已丢帧；P3 独立证明首尾覆盖及计划休市桥接。保守退休可能少发不完整 Bar，不能外推为最终 WH6 通过。新增跨 gap 旧窗口不可重新打开的独立测试，更新原日线缺口测试；未在线编译，不改 Core/SDK/依赖。

### 10.1.64 P2.7b dispatcher handler 生命周期（实现候选）

旧 begin_shutdown 在 try_borrow_mut 之前 take correlation，借用失败即丢失唯一清理凭据。现将宿主线程清理收敛为 egress::remove_handler，成功取走 handler（或已不存在）才释放本地 ID；借用冲突/总线不存在返回错误并保留 ID。async drain 等 TaskGroup 停止后清理；stop/reset/dispose 先发取消再尝试清理并传播失败；新 connect 若前代 ID 残留必须先完成 drain/清理，不覆盖旧凭据。spawn 失败仍尝试清理并保留失败凭据。新增真实 msgbus 借用冲突测试，证明可重试与幂等。弱 receipt 仍不等于绝对回收证明（宿主若在清理失败后直接丢弃对象，handler 生命周期仍需宿主验证），不声称解决跨 dispatcher 的应用确认或重复 marker；P2.7/M12 继续保留实际 live-loop 验收。未本地编译，不改 Core/SDK/依赖。

### 10.1.65 P2.8a 组合入口审查与合约生命周期边界（实现候选）

用户报告 04fc239 本地测试通过（无原始日志，不据此关闭实收、性能及完整 M 矩阵）。审查当前 ActiveMarket::process，发现 instrument activation/expiration 原先只在 CounterObservation 内判断，已过期或未上市输入仍可能推进标准时间水位、发布 Quote/Book。将有效期检查提前到 Raw 诊断之后、任何标准水位/计量/盘口之前；异常未来合约时间不污染后续有效源事件。保持计量独立防御检查与公开 CtpTick 原字段。修正旧 QuoteSnapshot 注释，不把保留的短生命周期 Decimal 值误称另一份持久市场缓存。新增两个直接驱动生产 worker 入口与 Egress 的组合测试（不是原生 SDK/真实 Core 消费验收）：Raw/Quote/Deltas 持续、Trade 新实例与积压帧隔离、无效 Last/盘口分别不抹去有效数量事实、缺口重新定基/盘口重建；合约外时间仅 Raw，后续合法时间未被污染。未在线编译。

P2.8 静态对照 §9 验收矩阵：以下是代码与已有测试覆盖定位，不是新执行的 PASS 或完整验收。

| 矩阵 | 当前实现/回归定位 | 剩余门禁 |
|---|---|---|
| M01 | observation.rs counter_recovery、trade_ticks_publish_only_observed_forward_volume | 实收累计量单位与作用域 |
| M02 | 同时戳状态机、snapshot_trade_identity、book 同时戳变化 | 多前置重复/时间精度 |
| M03 | counter_recovery_preserves_high_water | 实收回退/重置口径 |
| M04 | missing_or_regressed_amount、worker_preserves_counter_facts | 原生非法字段与真实单位 |
| M05 | source_time_rejects_future、worker_rejects_out_of_lifetime | 旧代实收、日期与时钟跳变 |
| M06 | disconnect_preserves_known_difference、worker 恢复 | 实际 SDK 断线、Bar 缺口归属 |
| M07 | coalesced_consumer、native retry、monotonic boundary、worker 组合 | LiveNode/原生 ACK 交错、退订后 Core 已排队事件 |
| M08 | ValidatedBook、book_deltas_reconcile、既有 Core 反例 | 真正空档口径、Core 旧 Quote/MID/stop/估值门禁 |
| M09 | snapshot_trade_identity、tests/ctp_trade_matching.rs | 真实逐价分布、Core 模拟撮合适用域 |
| M10 | 交易阶段、闭市增量、首场竞价测试 | 无日历 vs 未知覆盖配置边界、每场竞价及 P3 |
| M11 | raw callback ownership、worker mixed、native callback overflow | 各订阅组合真实节点和溢出后交付 |
| M12 | Egress 尾批、handler 清理、§10.1.9 探针 | 实际 live loop、派生 quote、dispatcher 非应用 ACK |
| M13 | Trade 首帧/重连不造量、既有 Core LAST 探针 | Core Cache/Risk/Portfolio/触发限制 |
| M14 | 时间解析、单调接收、显式 live/historical mode | 各交易所实收、跨节、虚拟时钟、WH6 回放 |

P2 不新增重复计量管线、管理器或历史缓存。尚需收口共同价格网格契约、配置日历缺少交易所时不得静默退化、按订阅实际消费减少规范化开销。完整 raw 队列大小、Decimal 转换及 Egress 批次的性能不能从静态结构推断，保留基线对照实测。P3 的截止、窗口首尾、竞价及 WH6 仍独立；Core 的陈旧价格、应用交付门禁不因 P2 本地测试通过而关闭。

### 10.1.66 P2.8b 共同价域与日历配置边界（实现候选）

将 LastPrice、正量盘口及日极值的正价、tick 网格、精度检查收敛为 data.rs::validated_price，坏字段不构造虚假 Price；盘口连续档与排序、日极值范围等各自规则仍独立。使用 checked_rem 并先检查正 tick，避免异常定义下模零。显式配置 TradingCalendar 但缺少目标交易所时，拒绝该批 TradeTick 订阅（先验证再变更 watch），不静默采用无日历兼容成交模式；Raw/Quote/Book 不因此禁止，完全未配置 Calendar 仍为既有兼容模式，运行期对应产品/日期覆盖继续由公共观察检查。该选择不要求一次加载所有交易所日历，不额外引入开关。新增共同价域及部分日历批量订阅原子性测试。尚未本地编译；性能、真实 Core 与 SDK 门禁仍保持开放。原始队列与当前规范化值的内存/转换成本尚无独立测量，不在本切片为推测的性能收益改变公开结构或增加抽象。

### 10.1.67 P2.8c 按需规范化与 P2 实现收口（实现候选）

用户报告 c166eb9 本地测试通过（无原始日志）。ActiveMarket 使用已有消费生效判断决定是否需要 raw/book/trade/bar 字段；没有实际 Raw 发布需求时，从 owned RawMarketData move 四个 String allocation 至短生命周期 QuoteSnapshot，而不是 clone；Raw 发布时保留原值、原字段及顺序。盘口无获准消费者时不做十档 Decimal 转换；无成交或 Bar 消费需求时不做 LastPrice 和竞价投影；日极值仅在存在 BarSeries 时转换；统一计量 Volume/Turnover 始终保留，不随消费类型启停。Bar 共享观察仍需处理全部公共事实，不能仅因新 Bar 尚未生效就跳过其计划/竞价状态。未引入惰性缓存、另一份行情对象所有者或公开 API。新增标签 allocation 移动及 Raw 保持/计量独立性测试。减少的是确定的复制/转换操作，未测量端到端性能，不宣称吞吐、延迟或内存收益数值。M01–M14 的实收及 Core 门禁沿 §10.1.65 开放；P2 生产实现切片进入 P3 接续，不等于 V2/M 验收完结。未在线编译。

### 10.1.68 P3.1a Calendar/Bar 计划与错误边界（实现候选）

P2 主体接续 P3，不关闭 M/V2 门禁。保留 Calendar 通用时区编译，在 ExchangeCalendar 保存原声明时区，CTP DataClient 对已配置合约对应的日历要求 Asia/Shanghai（精确声明名，暂不认定别名等价），使固定 ActionDay 解释与日历一致；其他 Calendar 使用者仍可编译任意合法时区。公共观察的精确连续收盘候选原拟仅在当前查询为已知休市时检查左侧 1ns；经本地反例发现该限制过严，按 §10.1.69 收敛未知右侧的精确收盘例外。Calendar 半开查询及源时间不变。Bar TradingDay::new 返回 Result，检查所有 AuctionMatching 必须直接连接同业务日 Continuous、至少一个正时长连续阶段及累计时长 checked_add；日历合法但 Bar profile 不支持的排列明确拒绝，不把通用日历编译收紧。旧 unchecked_day 被明确的同日 failed_plan 取代：缓存不可变计划构建失败原因，每次返回 Err，成功才记录有效窗口；worker 仅在错误变化时报告，重复失败不能假就绪。新增不相邻竞价和同日重复失败反例，既有分窗/WH6 归属与 Bar 截止暂不改动。尚未实测边界、多交易所/前置和非上海配置，P3.1/P3 后续继续补独立反例及范围验收；未在线编译，未修改 Core/SDK/依赖。

### 10.1.69 P3.1a 精确收盘跨覆盖边界修正（实现候选）

用户本地报告 07e2f6c：152 passed、1 failed、3 ignored；失败为 closing_tick_at_uncovered_midnight_uses_the_covered_phase_on_its_left，outside known calendar coverage。原 P3.1a 将当前 civil date 未知与已知左侧阶段的精确收盘归属混同。保留原反例期望，不降低 Calendar 查询正确性：仅当前错误为 OutOfCoverage 且左侧 1ns 查询得到已知 Continuous、其 end 恰等于原始事件时间、已 Anchored 的可信计量前置端点属于同一阶段与同一 TradingDay 时，允许观察层按左侧收盘归属；其他错误及未知右侧非精确收盘仍返回错误。未建立基线、已中断、日标签冲突均不享受该例外；不将未知右侧解释为休市，不移动真实时间，不凭此证明采样覆盖或 Bar 完整。补充原测试中的无基线、中断与错误业务日反例。未在线编译，待本地回归。

### 10.1.70 P3.2a 跨休市正差的归属边界（实现候选）

用户报告 de49536 本地测试通过（无原始日志）。原 BarObservations 对相邻 continuous 段允许前段末60s至后段首秒的正差全部按复市 LastPrice 归属。此不足以证明前段尾部成交为零。保留已知同日正差、前置阶段和时间为短生命周期 Activity::Unallocated（非新计量状态）；若前置可信已定位连续端点不在精确收盘，且跨同一业务日不同连续阶段，不将正差归入复市。BarSeries 对日内周期映射两端窗口，撤销仍待发布的可能受影响窗口；同一个大周期或日历周期内虽然总量可知，仍不能证明价格与覆盖，拒绝该窗完整输出。已发布窗不回写；其在复市前即可能错误发布的问题仍由 P3.4 尾证据门禁解决。公共累计基线继续推进，复市之后新有效增量不重复认领这段量。前置精确收盘、原连续阶段正常采样、零差及 WH6 半秒映射暂保持既有候选规则；本切片不宣称精确收盘是所有前置的唯一有效尾端证据，不更改旧无计划 legacy fixture。增加 B06 独立反例 10:14:05 V1000→10:30:00.500 V1020，验证已知20手、拒绝两个1m受影响窗及同一30m窗、后续增量恢复。未持久化历史缺口账本；同窗已知量与不可发布窗的长期对账接口仍待实际需求。未在线编译，不修改 Core/SDK/依赖。

### 10.1.71 P3.2b 分窗输入与数量算术契约（实现候选）

TradingDay::window 拒绝零宽度、阶段范围外 timestamp，累计坐标/收盘偏移使用 checked arithmetic；保留精确收盘、普通59.500及已验证分窗映射，不把异常输入截断成有效窗口。Ohlcv::add_trade 在改变 OHLC 前检查 u64 累加；普通或竞价数量累加超限则移除窗口并标记 incomplete，同窗后续输入不能恢复发布。截止与尾部差值使用 saturating arithmetic 避免边界整数回绕（不改变实际合约日期规则）。新增非法坐标和内部极端数量反例；该 u64 用例是独立数值契约测试，不是 native i32 Volume 的实收范围。已知量但不可归属的短生命周期结果沿 §10.1.70，未持久化历史账本，P3.3/P3.4 仍需处理竞价、采样、尾证据。未在线编译，不改 Core/SDK/依赖。

### 10.1.72 P3.3a 竞价候选证据与已认领量冲突（实现候选）

用户报告 7651adf 本地测试通过（无原始日志；该提交仅修正 P3.2 测试字符串生命周期）。公共 auction_trade 的短间隔分支不再仅凭 <=60s：要求前端点为同一 matching phase 或紧邻该 matching 的同业务日报单/撤单阶段；后续竞价的既有收盘候选要求前端点确实属于该 prior continuous phase，保留已记录的末1s 候选预算而不宣称实收覆盖。首场零基线/前业务日候选及等额校验仍保留。已认领的首场竞价若后续候选不同价、正量无法认领、累计额异常的零差、迟到或溢出使归属被撤销，Bar 不得继续发布仅含连续增量的假完整开盘窗；保留该次竞价冲突标志，下一连续观察 Rebase，后续有效窗可恢复。新增短间隔无阶段证据的直接候选反例及同场价格冲突/零量金额冲突的窗口测试。初始未知竞价与未观测竞价的完整性、二次竞价是否纳入 WH6 首窗、所有竞价量守恒及尾证据仍在 P3.3b/P3.4；现存真实 WH6 证据仅支持 RB2701 夜盘首场，不能把合成二次竞价测试当作已验收市场口径。暂不改变原首场 Bar 归属政策，不改 Core/SDK/依赖。未在线编译。

### 10.1.73 P3.3b 未知竞价与 Bar 发布资格（实现候选）

用户报告 bc4d6a8 本地测试通过（无原始日志）。删除 P3.3a 临时 auction_conflict 双重状态，统一以 auction_incomplete 表示本次已观察竞价不能完整归属；已有候选被否定与初始未知不再有不同的完整发布资格。首场匹配的正增量若前置同日累计非零且未观察到本场已有归属，不以该差值证明累计前缀；首次撮合快照正累计无前置证据、额不符/缺失、迟到、冲突继续为 incomplete。二次竞价存在可信正差时 TradeTick 仍可按候选规则发布，但因 WH6 正量归属没有实收证据，相关 Bar 暂拒绝完整输出，而非静默遗漏竞价量；已知零差不因缺乏正量归属政策而失效。计量继续推进，不在后续补记。暂保留无 Calendar legacy 测试 fixture 的连续增量兼容行为，它不证明生产 Bar。原有三个用于验证连续增量/分窗的合成正量起点调整为零量起点（保持全部测试目标增量）；开盘测试中未知/不支持竞价由连续增量 Bar 改为拒绝，明确改变旧不正确契约，不删除反例。新增同日夜盘→日盘零/正竞价量对照。仍未证明完全未收到匹配帧的阶段覆盖、同一日内零量跨段端点及实际收盘尾部；P3.3c/P3.4继续处理。该保守策略会减少发布数量，不宣称 WH6 已一致。未在线编译，不修改 Core/SDK/依赖。

### 10.1.74 P3.3c 缺失撮合与参考价格边界（实现候选）

用户报告 cb79fc9 本地测试通过（无原始日志）。TradingDay 的已有连续段保存一个从 Calendar 相邻撮合阶段派生的 opening_auction 标志，不另建竞价计划；若未收到撮合帧，前一连续阶段精确收盘到后续有竞价的连续开盘间正差仍不可直接归属连续交易，使用既有 Unallocated 否定受影响窗口；可信零差沿原连续性候选，不虚构正量。此处仅处理有前一已定位端点的直接跨阶段反例，非完整竞价覆盖证明。日历周期的日极值候选除生产者的原始 LastPrice 范围验证外，还须与该实例的同业务日可信参考成交价相容；无证据的零差快照不能用不同的 LastPrice 建立/替换成交参考或接受排除该参考价的日极值；先前有效候选保留，最终日级极值及覆盖仍待验收。新增缺撮合快照正/零差、无参考不造零棒/零差不重定价测试及已有 RB/HC/BU 日极值反例。保持现行零成交政策和日内价域，未改变 P3.4 窗口首尾/迟到宽限；历史极值候选不等于最终可信极值，无实收不外推。未在线编译，不改 Core/SDK/依赖。

### 10.1.75 P3.4a 独立窗口尾部证据（实现候选）

用户报告 2e5e79e 本地测试通过（无原始日志）。旧 close 使用 MAX_SNAPSHOT_GAP=60s 判断尾部，使 1m 起点唯一帧即可发布。生产 BarSeries::close 将尾部预算独立为 MAX_TAIL_DISTANCE=1s（沿既有 WH6 日周对账收盘前最后1s候选口径，尚未证明所有分钟、产品及前置）；最后有效窗口观察必须位于 end 前最后1s或精确 end，截止时间仍 end+2s，既不因 timer 到期自动完整，也不修改时间标签/59.500归属。若普通半秒已分到下一窗口且上一窗口无独立尾观察，目前保守拒绝，跨窗可信零差或其他等价尾证据待 P3.4 后续证明，不把新窗正量倒填上一窗。收线成功或拒绝均推进关闭水位，不重开旧窗。旧无 Calendar fixture 的 close 显式独立为 cfg(test) close_legacy_fixture，保持其历史行为但不作为生产覆盖证据；生产/真实 Calendar 测试使用新规则。新增 B07 0/30/58/59s 对照与退休后不重开测试；原合成正向分窗/竞价/日周/零量测试补入明确零差尾观察，不增加成交量，不改变原 OHLCV 目标。仍未证明起点、跨各连续段和组成交易日尾证据、队列迟到切面及零量跨窗完整性；不能以此关闭 P3.4 或 WH6 实收门禁。未在线编译，不改 Core/SDK/依赖。

### 10.1.76 P3.4b 所有窗口的起点及独立观察前沿（实现候选）

用户报告 86cd37d 本地测试通过（无原始日志）。去除 started、calendar_progress、Ohlcv.last_elapsed 的重复进度归属，统一为 BarSeries.progress=(最近目标窗截止,实际累计交易坐标)，与是否存在 OHLCV/参考成交价无关；日内及日历周期共用同一检查，不改变 Window 映射及 public API。每个新计划窗口（不是仅订阅后的第一窗）要求首次有效观察在 start 前半秒映射或 start 后不足1s 的现有候选起点范围；同窗后续要求坐标不回退、差不超过现有60s候选。已有覆盖的零前缀即使不能种下 OHLCV 也保留进度，首笔可信成交可设置开盘；不把缺参考价认作缺观察。明确中断仍退休全部相关窗并重置进度；已关闭或旧窗口不再改写进度/参考。无 Calendar legacy fixture 保留其既有起点策略，仅测试使用。新增连续三窗反例（无参考的零起点→中途首笔可成柱、下一窗错过起点即使有尾也拒绝、第三窗恢复）。原迟到反例保留 21:01:03 的真实1手差断言，但该窗无合格起点，改为下一完整窗恢复，不把不完整发布当兼容要求。1s 起点/60s中间/1s尾部仍是保守采样候选，未证明跨窗正差精确分配、跨阶段首尾/跨业务日、迟到回调屏障及可信零量跨窗等价补足；P3.4c/d继续。未在线编译，不修改 Core/SDK/依赖。

### 10.1.77 P3.4c 跨连续阶段的独立边界证据（实现候选）

用户报告 2fc3c63 本地测试通过（无原始日志；未确认各 feature 分别运行）。累计交易坐标消除计划休市，但不能替代每个组成连续阶段的尾/首观察。BarSeries.progress 增加最近观察的 Session 和实际 timestamp；同一目标窗跨 Session 时，在既有累计坐标连续性检查之外，要求旧段末 1s 内（含精确收盘）与新段起点后不足 1s 各自存在观察，并检查两段计划连接处累计坐标相等（不得跳过完整阶段）。日内和日历窗口共用；不新增全局状态，不改变时间分窗或累计计量。新增 30m 跨 10:15/10:30 休市的四组正反例，在同样的 60s 累计间隔预算内分别验证边界满足/缺失。暂不把跨休市零差当作等价覆盖，后续需单独证明；仍待真实行情验证起尾预算、正差跨边界归属及迟到回调屏障。未在线编译，不修改 Core/SDK/依赖。

### 10.1.78 P3.4d 冻结回调前缀及可关闭截止范围（实现候选）

用户报告 c28a8af 本地测试通过（无原始日志）。旧 len() 不计正在复制、尚未入队的行情回调；接收时间已取而未入队时可能被收线屏障漏掉。CallbackSink::emit_with 在 MD 取接收时间/复制原生字段前 try_reserve 有界 FIFO 槽位，CallbackStream::outstanding 通过 max_capacity-capacity 计入保留槽位；沿单一 SPI producer 顺序契约，截止时取有界前缀并逐一消费（含无投影事件），不因持续到达而延长。无阻塞锁、无新任务、无额外队列；保留溢出及代失效语义。屏障同时冻结 cutoff，BarSeries::close_at 以 cutoff 判断是否可关闭、实际 now 作为 ts_init；排空时新到期窗口必须重新取屏障；即使原窗口被移除，已捕获屏障仍可完成并清除。新增保留槽位计数/后续事件不进入固定前缀以及排空跨下一截止的独立测试。该屏障仅覆盖 Adapter 已保留槽位的本地回调，不证明交易所/SDK 内未交付行情，也不证明所有真实时间源、原生回调排序及分钟归属正确；单生产者、复制正常完成、native 代有效性为前提。后续仍需真实 SDK 回放与迟到正量/零量、跨窗分配独立验收；不关闭 WH6 门禁。未在线编译，不修改 Core/ctp2rs/依赖。

### 10.1.79 P3.4e 直接零差证据补足前窗尾部（实现候选）

用户报告 30226c2 本地测试通过（无原始日志）。BarObservations 仅在普通及时 NoTrade、同一连续阶段、前置已定位端点与公共 CounterDelta 前端点相等、量差及已验证金额差均为零且无竞价认领时携带 ZeroDeltaEvidence（前端点实际时间和当前接收时间）；订阅重定基撤销该证据。BarSeries 只允许相邻未关闭目标窗、同 Session、独立覆盖前沿及前窗已存在 OHLCV 的最后覆盖点均匹配该直接前端点、间隔在既有候选预算内、新窗起点范围及前窗严格接收截止内的证据补足前窗尾覆盖；不分配价格/数量、不创建无价前窗、不修复缺失起点或已失效/已退休窗口、不跨休市/业务日/断线、不跨跳过的窗口。Ohlcv.last_observation 改为 covered_through，表示经证据覆盖的前沿，最多推进至前窗结束，并非篡改源 ts_event。新增真实公共计量/投影链路的整分/59.500 零差正例，以及正差、金额缺失、恰好前窗截止的反例；验证前后两窗的量、收盘价及关闭资格。保留既有 WH6 半秒归属及 raw-minute 迟到政策，不将正差当作前窗证据，也不宣称跨普通边界的正差具备逐笔精确归属。该更严格的等价零差证据仍待真实采样/全日周 WH6 对账；未在线编译，不改 Core/SDK/依赖。

### 10.1.80 P3.4f 普通正差的目标窗口归属与周期独立性（实现候选）

用户报告 074c4e9 本地测试通过（无原始日志）。前一切片只允许直接可信零差补足前窗尾，但正差从较早前端点跨窗时仍可能全部分配给新窗（如 09:00:30→09:01:00）。将 ZeroDeltaEvidence 收敛为 ContinuousDeltaEvidence：同阶段且直接匹配可信前端点的及时普通正差保留前端点时间；零差仍须已验证零金额；共享 Activity/计量不变，不新增计数或重复计划。每个日内 BarSeries 以自身已有分窗映射两端，正差跨目标窗时仅保留相邻且前端点在旧窗末 1s、新端点在新窗起点候选范围内的既有 SHFE 采样政策，其他跨窗正差转为该实例的 Unallocated，拒绝相关尚未关闭窗，不倒填或拆分数量、不回写公共计量或其他周期。两端同在较大目标窗时不因较小周期归属失败而拒绝，仍须该周期自身覆盖/价格等条件。此规则是保守采样候选而非逐笔精确归属证明，59.500 及精确收盘映射不变。新增同一公共输入的 1m/5m 正差反例与近边界正例，后者完整子窗 OHLCV 与直接聚合一致；前者只有后续三个完整分钟及独立完整 5m，不把缺失分钟当零量。原 P3.4e 正差反例同时拒绝新窗；竞价冲突、休市正差和快照缺口恢复 fixture 补明确零差末端观察，使后续恢复仍独立成立，不改变测试目标成交量。日周累计极值与分钟再聚合并非无条件等价；真实全日/周、多前置、其他品种及半秒采样边界仍待独立对账。未在线编译，不修改 Core/SDK/依赖。

### 10.1.81 P3.5a 当前窗口失效状态归属（实现候选）

用户报告 a2b5076 本地测试通过（该提交修正 P3.4f 休市回归 fixture 的累计量重复断言；无原始日志）。BarSeries 原 incomplete: Option<u64> 与 progress.end 重复持有当前目标窗身份，移入 CoverageProgress.incomplete；同窗推进必须继承失效标志，切换新窗才重新判定资格，零前缀无 OHLCV 仍保留覆盖进度。统一 invalidate_current 负责标记当前进度并删除对应待发布 OHLCV，覆盖缺失/未归属及数量溢出共用；跨窗 Unallocated 仍移除可能含未知量的较早待发布窗，当前窗通过 ingest_window 失效。interrupt 仅依据 progress.end 与尚存 windows 最大截止推进 closed_through，不能把失效的无 OHLCV 窗口重新打开。将 ingest_window 参数 calendar_window 改为 planned，避免误以为只适用日周（实际日内计划同样使用）。待发布 OHLCV 的 covered_through 必须独立保留（当前进度可已切到下一窗），closed_through 与原始成交参考也有独立生命周期，不强行压缩为单一状态。新增前窗尚待发布/当前窗无 OHLCV 失效/同窗后续拒绝/中断与无中断两种恢复反例；不改分窗、竞价、量价归属、截止、公开接口或依赖。未在线编译；真实 WH6 与 SDK 验证门禁保持。

### 10.1.82 P3.5b 直接计量证据与日内窗口定位收敛（实现候选）

用户报告 3288d1b 本地测试通过（无原始日志）。BarObservations 对同一已定位前端点及公共 CounterDelta 的时间/业务日匹配只执行一次，复用 direct pair 判断跨阶段 Unallocated、连续差分及 ContinuousDeltaEvidence，不改变竞价、迟到和计量归属规则。日内 BarSeries 仅当直接同阶段正差的前置源时间早于当前目标窗起点时才查询其映射窗口；此前置端点可能是已映射到新窗的 59.500，仍须经原分窗算法判断，不能用墙钟时间直接否定。判定不可归属时复用已查出的 prior.end，不再定位同一前窗。TradingDay::window 对起止边界落在已定位段内直接使用该段的累计坐标，跨段边界继续原查找及半开起点/右闭终点谓词。新增普通整分、59.500、精确收盘及跨休市 30m/15m 七组独立边界测试；沿用既有公共计量、多周期及跨窗正负例。TradingDay 为合约/业务日共享计划，CalendarWindow 为各日周周期的合约生命周期裁剪计划，二者范围及语义不同，不为去重强行合并；无新增缓存、持久状态或公开接口。仅能静态确认减少查找路径/重复核验，不宣称实测性能提升；未在线编译，不修改 Core/SDK/依赖，真实 SDK/WH6 验收保持。

### 10.1.83 P3.5c 按实际日周订阅转换日极值（实现候选）

用户报告 42390c3 本地测试通过（无原始日志）。原 QuoteSnapshot::from_raw 的 needs_bar 对任意 Bar 均转换 HighestPrice/LowestPrice，而唯一消费方为 Calendar-period BarSeries。Subscriptions::needs_day_extrema 直接检查当前日周订阅及原有接收时间 admission，无新增缓存/状态；仅此需求存在才转换两项，BarObservations 先检查两项均存在再执行价格网格验证，避免单侧缺失时做无用转换。仍保留原始回调完整字段、raw subscriber 原值、同一公共 Volume/Turnover 计量和 LastPrice 转换条件，未改变订阅首帧、开盘竞价或 Bar 覆盖逻辑。新增日内分钟/小时、尚未 admission 日线、已 admission 日线/周线六组需求及归一化反例，验证 raw 与公共计量独立。尚未实测性能；不为消除 TradeTick/Bar 可能的重复 LastPrice 网格验证引入跨帧缓存或改变消费者接口，本切片限于已证无消费的字段。未在线编译，不改 Core/SDK/依赖；真实 SDK/WH6 门禁仍保留。

### 10.1.84 P3.5d 单帧 LastPrice 验证复用（实现候选）

用户报告 8367a5c 本地测试通过（无原始日志）。TimedSnapshot 构造绑定同一 FuturesContract 借用，使用标准库非同步 OnceCell<Option<Price>> 在已有单帧对象内惰性保存 LastPrice 价格网格/精度验证结果（含 None），auction_trade、TradeTicks、BarObservations 统一调用无 instrument 参数的 trade_price()。不再允许首次调用用某合约价格定义、后续调用另一个价格定义获得错误缓存；不提前验证仅 Raw/Quote 或无实际价格需求的输入，不跨帧继承值，不代替 BarSeries.reference，不改变公开接口、公共计量或各消费者的认领条件。新增初始未计算、合法值/非法值结果复用、独立下一帧恢复的单帧验证测试；既有竞价/TradeTick/Bar 共用计量、无效价格及日极值测试继续覆盖语义。无新增依赖、同步锁、任务或持久缓存；仅静态确认每帧最多一次 LastPrice 网格验证，尚未做性能基准/在线编译，不改 Core/SDK；实收门禁保持。

### 10.1.85 P3.5e 有序待发布窗口与单次 OHLCV 更新（实现候选）

用户报告 e372845 本地测试通过（无原始日志）。BarSeries 以 progress.end 拒绝旧目标窗，以 closed_through 拒绝已退休窗，因此待发布窗口按 end 严格递增，仅队尾可接纳当前观测；可信跨窗零差补足的也只能是切换前的队尾。替换 BTreeMap 为 VecDeque<(u64,Ohlcv)>：队首截止/关闭、队尾当前失效/更新、跨窗未归属仍按影响范围 retain，保持其他待发布窗。未设固定两个窗口上限，有限回调前缀排空或测试回放可能积累更多窗。OHLCV 更新先按既有竞价/成交/同日参考价顺序取得必要种子，再使用单一队尾可变引用处理竞价、成交、覆盖和日极值，无价零前缀仍仅保留 progress。新增三窗积压→跨窗失效→恢复第五窗的回归，验证未受影响前缀、严格截止、发布顺序、量价与恢复；既有零差、溢出、日周、断线和截止测试保留。没有改变窗口映射、发布政策、共享计量或 public API，无新增依赖或持久状态。静态减少树查找及节点分配，不宣称实测性能；未在线编译，不改 Core/SDK，真实 SDK/WH6 门禁保持。

### 10.1.86 P3.6a 实收回放与历史夹具的验收边界（实现候选）

用户报告 a58c4e0 本地测试通过（无原始日志）。终审发现两个 ignored SimNow 历史对照仍使用 ReplayBars/legacy session 与宽松尾预算，且以源时间代替接收时间、缺少真实订阅/竞价前缀证据；保留原历史 oracle 和测试名称（兼容既有本地命令），明确标记 legacy fixture，不计作生产验收。WH6 实收导出使用真实 received_ns 和生产 CalendarWindow，但原 TestBarObservations::ingest_with_calendar→ingest_planned 绕过每订阅 admit_source 及无效累计端点后的窗口退休。新增测试内 ingest_recorded_bar_frame 直接串联生产 accept_time/observe/auction_trade/consume/admit_source/ingest_planned，失效累计端点按 worker 同样 interrupt；错误仍 fail-fast，不静默跳过对账输入。假定所有导出周期在首个入选记录之前已订阅，未重建真实动态订阅命令；使用记录接收时间驱动既有 drain-before-input 截止，不能重建未录制的原生 callback reservation/队列、连接代次及 wall-clock 调度，尤其截止同刻和积压竞争不宣称完全等价。新增常规回放无首窗前缀→下一窗恢复→无效计量退休的合成回归。无生产代码变更；不修改历史 expected 来制造通过。真实新算法 WH6 对账、原生 SDK、日周/二次竞价/多品种仍待验收，未在线编译。

### 10.1.87 P3.6b 多周期守恒与零量价格语义（终审切片）

用户报告 b0a33e5 本地测试通过（无原始日志）。复核公共 CounterState 的同日高水位/业务日重置/断续差分、竞价候选的单次认领、BarSeries 当前窗失效粘性/关闭水位/独立周期归属；既有反例覆盖这些局部契约，不将静态审查或合成测试称为真实市场证明。发现 B12 的跨周期 OHLC 等价必须额外区分零量参考棒：同一目标父窗的 1m 子窗均有效且量价归属一致时，V 求和仍成立；若父窗含正量，直接聚合 OHLC 只来自正量子窗的成交价（首个正量 open、正量 high/low、末个正量 close），零量子窗的同日参考价不能参与该价格域。全零量父窗只能在有效同日参考价和覆盖条件下输出平价零棒；无参考不能补造子棒。此关系仅适用日内同口径完整嵌套窗口，不对采用累计日极值的日周、缺失子窗、独立失效的窗口或未验证的真实逐笔价格作承诺。新增生产计划下两个合成回归（完整前5m建立100参考；后一5m含零量前缀与110/112正量，或全零量），对照普通 OHLC 再聚合的反例与正量感知再聚合；不修改生产算法或历史 oracle。剩余真实 SDK/WH6、回放截止边界及全日周验收仍开放；本切片未在线编译。

### 10.1.88 P3.6c 本地覆盖矩阵与 P3 实收退出条件

用户报告 e4b8b45 本地测试通过（无原始日志）。下表为实际源码测试名映射，不是测试结果清单；本次新增 worker/recorded replay 对照尚待本地测试。以 src/data.rs 的 tests 为默认位置，其他模块注明。历史 legacy fixture 不作为生产验收证据。

| ID | 代表性现有回归（精确函数名） | 仍须验证 |
|---|---|---|
| B01 | closing_tick_at_uncovered_midnight_uses_the_covered_phase_on_its_left; partial_calendar_does_not_silently_enable_unverified_trade_subscriptions | 实际前置精确收盘/未知右侧 |
| B02 | calendar_resolves_the_night_session_before_accepting_the_ctp_trading_day; closing_tick_at_uncovered_midnight_uses_the_covered_phase_on_its_left | 实收跨夜/节假日及交易日字段；timezone 负例完整性 |
| B03 | bar_day_plan_rejects_unmatched_auction_without_rewriting_calendar_semantics | 不同真实阶段排列 |
| B04 | calendar_bars_keep_volume_across_recesses_and_on_the_closing_tail; located_segment_window_keeps_exact_recess_and_half_second_boundaries | 全日实际 WH6 时间标签和尾窗 |
| B05 | shfe_bar_attribution_moves_the_last_half_second_at_an_interior_minute; late_bar_frame_advances_counter_without_attributing_its_trades_to_next_window | 半秒/迟到实收，尤其回调竞争 |
| B06 | recess_increment_without_close_endpoint_is_not_allocated_to_the_reopen; positive_cross_window_increment_is_assessed_per_period | 真实休市/普通跨窗归属 |
| B07 | planned_bar_deadline_requires_independent_tail_evidence; every_planned_window_requires_its_own_start_evidence; bar_spanning_a_recess_requires_independent_phase_edges | 首尾1s/中间60s候选采样预算 |
| B08 | zero_volume_does_not_create_a_reference_or_reprice_a_zero_bar; calendar_bars_distinguish_confirmed_empty_minutes_from_snapshot_gaps; only_direct_timely_zero_delta_can_complete_the_previous_window | 无成交与源静默的实收区分 |
| B09 | bar_and_trade_tick_share_auction_and_continuous_counter_facts; conflicting_auction_observations_cannot_publish_a_partial_opening_bar; later_auction_zero_or_positive_quantity_respects_unverified_bar_profile; missing_later_matching_snapshot_does_not_allocate_positive_volume_to_continuous_open | 首场/二次竞价、跨断线及 WH6 归属 |
| B10 | calendar_bar_uses_captured_day_extrema_without_repricing_the_minute; a_front_gap_during_continuous_trading_discards_the_open_calendar_bar | 全日真实最终日极值及迟到修正 |
| B11 | calendar_bars_close_at_the_last_trading_session; calendar_bars_reject_missing_market_days_and_unverified_calendar_ranges; calendar_week_starts_with_the_friday_night_of_the_following_business_week; calendar_day_groups_end_at_the_last_session_before_contract_expiry | 完整实收周、多日/多周跨年与缺日 |
| B12 | positive_cross_window_increment_is_assessed_per_period; direct_bar_ohlc_excludes_carried_prices_when_the_window_has_trades | 全周期同口径对账，日周累计极值区别 |
| B13 | recorded_bar_replay_does_not_claim_an_unobserved_subscription_prefix; worker_and_recorded_replay_agree_on_bar_admission_and_counter_interruption（本次新增）; incomplete_progress_is_sticky_until_a_new_window | 原生代次/动态订阅/队列及 Core 消费，不能以领域回放替代 |
| B14 | failed_calendar_plan_remains_a_failure_on_the_same_day; calendar_bars_reject_missing_market_days_and_unverified_calendar_ranges | 真实配置覆盖及诊断 |
| B15 | export_rb2701_wh6_replay（ignored，实收工具非独立 oracle） | 当前版本全日/周同源原始证据，RB/HC/BU 逐一验证；未支持市场不外推 |
| T01 | planned_bar_deadline_requires_independent_tail_evidence | 实收尾证据 |
| T02 | ctp_api/callback.rs: cutoff_counts_reserved_callbacks_before_payload_copy_finishes; draining_a_cutoff_cannot_close_a_window_that_became_due_later | 原生回调并发、截止同刻 |
| T03 | ctp_api/callback.rs: callback_overflow_invalidates_buffered_events; data/egress.rs: dispatcher_stall_limits_queued_events_and_ack_allows_progress; a_gap_retires_pending_intraday_windows_without_reopening_closed_bars | 同刻故障联动及真实宿主 ACK |
| T04 | delayed_ordered_native_snapshots_preserve_all_projections; standard_bar_commands_track_each_subscription_independently; draining_a_cutoff_cannot_close_a_window_that_became_due_later | 完整虚拟时钟/原生调度与墙钟跳变 |

新增同一帧序列进入 ActiveMarket::process 和 recorded replay 的无 SDK 对照：首窗无订阅前缀、第二窗正常建立后负累计失效、第三窗重定基拒绝、第四窗独立恢复；比较截止、OHLCV、时间标签，不把测试直接调用 close_at 视为真实调度或 Core 发布验证。未改生产代码。下一阶段只准备/执行 P3.7 独立实收验收，不继续无证据微调候选阈值。最小顺序：固定提交及三 feature 构建/测试；以已存原始 RB2701 同源记录及 WH6 导出复验当前算法；保留缺失/额外/差异行与采样证据，不改变 oracle；补完整交易日、第二次竞价、周及 HC/BU 后再决定支持范围。若本地记录不足须明确缺口，P3 生产退出仍未满足。P4 可按 §10.2 独立前置条件推进，不能因 P3 代码审查结束自动开放生产报单。未在线编译。

### 10.1.89 P3.7a 历史实收片段复验准备

用户报告 e2accf6 本地测试通过（未提供原始日志或各 feature 独立结果）。P3.6 本地代码审查结束，P3.7/B15 仍开放。核对旧 Bar 文档和日周独立比较工具：历史 50/50 为旧算法限定夜盘证据。当前仓库接口无法读取文档所指本地 target/validation/simnow-058-rb2701-20261203/events.jsonl 或 test_data/wh6/2026-12-05/SHFE/rb2701/rb2701_day.csv（404），不推断本地文件不存在；未运行实际回放。新增独立 1m 对账脚本，以预先固定的 44 根收线范围逐分钟核对原始 WH6 起点标签与 Adapter 终点标签，Decimal 精确比较、缺项失败、拒绝重复、不覆盖输出；不重用生产分窗算法、不按已发布结果缩小样本。旧文档两个 ctp-tts feature 回放命令修正为当前默认 ctp。详见 ctp-bar-aggregation.md P3.7 当前实现复验。仅有本地原始记录才可执行真实复验；此提交未修改 Rust 代码、未在线执行 Rust 或真实 Python 对账；不关闭 B15、V2 或生产门禁。

### 10.1.90 P3.7b 普通连续边界正差归属实收修正

用户本地 bd8e5dd 回放成功，44 根独立 WH6 分钟对账 36/44 完全一致、8 根未发布、无已发布差异。四对缺失收线为 22:23/24、22:27/28、22:38/39、22:43/44。用户提供原始边界和累计量对账：36 个一致窗的累计基准均 67950；四个边界 WH6 累计分别为 70174、71279、72962、73625，均等于半秒归属边界前最后 CTP 累计，后端正差分别 10、1、2、1 手全部归后窗。相对收线的前/后源时间分别 -1.5/-0.5s、-1.5/-0.5s、-2/+0.5s、-2/-0.5s；后端接收延迟 254.4、247.2、1342.8、1928.6ms，均早于前窗 cutoff。

证据支持普通同连续阶段相邻目标窗的短跨界正差采样归属，不支持真实逐笔还原或任意缺口。新增 ordinary_boundary_trade 候选约束：前端距边界不超过2s，后端在[-0.5s,+1s)且间隔不超过2.5s，沿既有半秒映射且必须为相邻窗、直接同阶段差分。保留跨窗不确定区间失效。仅当仍待发布前窗的 progress 和 covered_through 与直接前端完全匹配且后帧接收严格早于该窗截止时，允许同一归属证据补足前窗尾部；不向前窗转移量价，不恢复失效或已关闭窗。独立1s尾部、跨休市/实际收盘、起点、连续60s及2s宽限不变；长零差仍沿原有已证量额零规则。新增四个实收相对时间合成测试及超范围、晚到截止反例。此候选阈值是样本边界的有限推广（非市场通用事实），尚待本地测试及原44根复验，不改变 oracle，不关闭 B15/V2 或扩大支持品种。

### 10.1.91 P3.7c 当前实现 RB2701 夜盘中段 44/44 限定复验

用户提供本地实际命令输出：修正测试生命周期后的 154a10b 候选，默认 feature 的 ignored export_rb2701_wh6_replay 1 passed、210 filtered out，0.47s；独立 compare-rb2701-minute-bars.py 固定 2026-12-02 22:15 至 22:58（北京时间收线，业务日20261203），44/44 checks passed，比较文件 /tmp/ctp-p3-replay.5RY3U5/comparison.csv。旧候选 36/44 的四对缺失已在相同范围消除，无 OHLCV 差异；接受该片段的逐根对账结论。仅有用户粘贴的命令日志，未独立复核 HEAD、输入哈希、完整CSV 或全量 cargo test；不将 ignored 单项通过当作全量测试通过，不宣称已经完成 B15/V2。剩余旧记录：2026-11-30 夜盘开盘4根（业务日20261201、候选收线21:01–21:04）、收盘2根（候选22:59–23:00）；先核对原始捕获路径、前置竞价/累计量基线与实际时间范围，固定历史 oracle 后按当前规则分别回放，不为通过而补造前置快照。完整日盘、二次竞价、日周及 HC/BU 实收仍待验证。该记录仅更新文档，生产算法保持不变。

### 10.1.92 P3.7d 已有实收样本复验闭合，冻结候选算法

用户报告 7060366 全量本地测试通过，并提供 2026-11-30 夜盘、业务日20261201 的原始首尾摘要和当前 ignored replay/独立 WH6 比较输出。开盘文件 target/validation/simnow-054-night-bars.AVhWWD/events.jsonl：505帧，19:53:17.500 V=0/Turnover=0，20:59:00 V=7207/Last=3071/Turnover=221326970，至21:04:11；固定收线21:01–21:04，4/4通过。收盘文件 target/validation/simnow-054-close-bars.PM0HYP/events.jsonl：324帧，22:57:15.500至23:00:00 V=162186；固定收线22:59–23:00，2/2通过。另一份 Pr4NLJ 首尾/数量一致，未混合或重复计入。原始对照 WH6 rb2701_min1.csv；开盘、收盘比较差异输出仅表头。结合 §10.1.91 当前版本44/44，历史三段50/50 OHLCV全部一致，保留原始时间范围，未调整 oracle。证据为用户粘贴的命令结果和摘要，未独立复核完整CSV、哈希、精确HEAD或各feature独立日志。P3算法候选冻结：仅新反例或实收证据驱动修正；B15/V2/T02–T04的未验收范围仍开放，包括整日、日盘二次竞价、周、HC/BU、原生实时调度与故障，不宣称P3生产放行。按§10.2启动独立P4，不修改行情生产代码。

### 10.1.93 P4.0 账户现状复核与实施顺序

基于 7060366 真实源码（src/execution.rs、execution/session.rs、ctp_api/trader.rs、ctp_api/trader/callback.rs）复核 §7，而非重复 P1 已实现工作。已具备 CTP issuer、显式 investor_id/native_account_id、多个真实 exchange route、Margin/CNY emitter；bind_account 按 BrokerID/InvestorID/AccountID/CurrencyID 请求，回复检查 broker/account/trading_day/CNY、拒绝重复、等待终止响应，成功后绑定。仍需柜台证实实际身份及业务类型口径，不重造注册中心。现有资金链：on_rsp_qry_trading_account -> AccountReply（身份/交易日）+ AccountSnapshot（currency_id/Balance/Available/PositionProfit）-> bind_account -> open_account -> parse_balance -> 初始 connect 或 reopen 的 reported AccountState。当前身份及交易日已验证但随后不进入资金观察；保证金/冻结/费用字段未保留。parse_balance 的 total=Balance-PositionProfit、free=Available、locked=total-free，Money::from_decimal_exact；负free、total<free直接拒绝。两次发布均空 margins、info=None。此处仍是只读候选映射，不能据以放开增险。query_account 标准命令及在线更新机制需继续审查；原生 order/trade callback 现仅 PrivateUpdate 标志，不以此声称资金已反映。上游公开契约保持锁定4fe0e3c，不修改Core/ctp2rs。

P4实施切片：P4.1先保留权威账户事实（已验证身份/业务日、实际资金/保证金/冻结字段，未知不归零），检查现有原始账户探针/实收字段及锁定SDK ABI；P4.2核验 Money/AccountBalance 与 Core reported account 的资金和PnL消费，形成明确投影及不可表达的负可用/跨结算反例，不先猜公式；P4.3统一初始、在线、重连的同一账户更新路径与代次、完整性及应用确认；P4.4核验实际账户保证金率的可获得性、Core margin model 及未知增险门禁；P4.5独立多市场账户消费及资金反映测试，与P5发送边界明确依赖。优先重用 Nautilus AccountState/AccountBalance/MarginBalance，避免额外通用账户模型。未获得资金实收与Core消费证据前，不将 CurrMargin 强填为两类保证金或用默认零/负值截断掩盖事实。此次仅完成现状审查和计划，无账户生产代码变更或在线编译。

### 10.1.94 P3.8a 低活跃行情静默契约研究（P4暂缓）

用户要求在P4前研究低活跃合约长时间无Tick。原50/50仅证明活跃RB2701三个样本，不代表静默兼容性。上期所《第二代行情发布平台接口规范》v1.21（2020/01，§2.2，https://www.shfe.cn/services/technology/technical_download/202007/P020240320687787646086.pdf）说明未更新合约不进入主题增量，主题/合约编号可描述增量连续性；这是交易所原生协议，不证明CTP柜台对客户端的静默交付、完整性或最大补发延迟。500ms采样不是每合约固定500ms回调保证。

源码复核：data.rs 的 STREAM_IDLE_BUDGET=5s 仅 mark_unready（清last_frame及ready=false），不直接断开连接/interrupt_streams；与真实回调积压、源时间延迟及明确断线区分。trade_snapshots.rs 同连续阶段的 direct CounterChange::Delta 在间隔>60s时丢失可用delta并降为Rebase（包括量额均零）；bars.rs 同窗elapsed gap>60s失效、首次缺前缀、独立1s尾证据、2s发布截止、短跨窗正差归属及不可重开等各自独立。长静默会误拒某些可能可证明完整的大周期窗，静默不是量额事实。需区分：同日有效单调累计量额端点证明已闭合区间无成交；正差仅知区间总量及快照末价，不知内部成交时间/极值；已断线/溢出/跨业务日/未知前缀不能据静默宣布完整；后验零量不等于实时截止时可知。已关闭Bar不可直接补发或改写；无成交不能伪造TradeTick/QuoteTick；同日无有效成交参考价不任意造价。高周期可独立评估其覆盖，不因低周期缺失自动失效或反过来宣称低周期完整。

P3.8实施顺序：a 已有WH6缓存和CTP记录候选调查；b 同柜台同时订阅活跃控制与远月低活跃合约，至少覆盖连续交易、休市、开闭边界，保留原始快照/receipt、订阅确认、连接与中断事件、原始WH6同合约1m及更高周期；c 明确无成交/无盘口变化/无回调/源故障、实时可证明性、Bar空窗策略及行情就绪消费契约；d 按证据最小修正并复验既有50根和新增静默/断线/跨日/正差/零差反例。不得直接增大或取消全部阈值，亦不得将其他合约的活跃作为本合约未丢成交的充分证明。当前不修改生产代码、不扩品种、不开报单；低活跃实收尚缺，P4暂停。附加工具 inspect-sparse-market-samples.py 仅报告候选零量连续段、缓存内部缺标签、已有采集内同业务日相邻快照长间隔（含可能休市）；不根据这些统计直接认定静默成交完整性。

### 10.1.95 P3.8b 同一MD连接的低活跃采样准备

用户本地 P3.8a 结果：WH6 bu2701/rb2701各6000条、零量均0、label_gaps各69（可能休市）；SimNow记录唯一报告>=5s的RB间隔为19:53:17.500至20:59竞价、20:59至21:00连续开盘，均非盘中静默。未获得低活跃oracle。现有原始SDK MD-only probe原先仅订阅单合约；扩展其既有 CTP_SIMNOW_INSTRUMENT 为仅MD-only模式可接收逗号分隔实际合约列表，一次订阅、确认每个请求合约及终止回报；拒绝未知/重复/缺失确认及异常回调，统一receipt/event日志，结束报告各合约采集计数（确认前的快照仍记录但不计入该统计）。既有单合约命令和非MD-only路径保留；不修改Adapter生产代码或SDK。活跃控制合约与远月低活跃候选同一连接、同一时间采集；rb2709仅作为已有配置中出现的待确认候选，不保证可订阅或低活跃。收集同合约WH6原始1m/5m/15m及完整日志；其他合约活跃仅排除部分整体中断可能，不证明静默合约完整性。原始SDK探针编译、现场订阅、样本取得均待用户本地验证；P4仍暂停。

### 10.1.96 P3.8b 低活跃研究合约选择

用户已本地导出 RB2709、Y2709、JD2709 的 WH6 样本。当前 main b978c48 已提供 tools/wh6/wh6.py 独立原始缓存导出及说明；导出可使用平铺路径，日期过滤不能代替实际合约上市/槽位有效性检查。RB2709 为当前 SHFE rb profile 内的主要验收候选，Y2709/JD2709 为 DCE 跨市场静默现象研究对照，不扩大 Adapter 生产支持。调查脚本新增显式 --symbols 研究筛选、递归查找实际导出文件、逐文件首尾日期、缺文件提示，可指定单个实际 events.jsonl 或其所在目录；默认 SHFE筛选保留。不合并不同文件或把休市标签间隔当缺失，实际日期/未收盘末条仍需检查。未读取用户本地CSV，未在线运行脚本或现场采集。

### 10.1.97 P3.8b WH6 低活跃样本内部缺标签调查

用户本地 e16b448 输出：RB2709 5192根、零量0、标签间隔2327、2026-08-07 14:39至12-04 22:59；Y2709 600根、零量0、标签间隔58、12-03 09:29至12-04 22:59；JD2709 600根、零量0、标签间隔165、12-01 09:22至12-04 14:59。均为2026年北京时间自然日期；用户确认原始1m/5m/15m/30m/1h/1d/1w已导出。暂无三合约CTP原始静默记录。零量0且缺标签提示WH6可能省略无成交窗口，尚不能区分缓存缺失。新增 compare-wh6-sparse-windows.py 独立研究工具：仅同自然日实际分钟前后夹住的连续交易阶段内部缺标签，排除休市、缓存边缘、跨阶段及收盘短窗口；按已验证WH6累计交易时间定位5/15/30/60分钟原始高周期窗口（120分钟夜盘对四周期无相位偏移），分类比较存在的分钟线正量OHLC及总量与原始高周期，区分整窗无分钟且原始高周期缺席/零量/正量、部分缺分钟等；高周期缓存范围外不算证据。DCE常规阶段依据交易时段资料（https://www.bocifco.com/newsinfo.aspx?cid=4&id=42065 和 https://github.com/akfamily/akshare/blob/main/docs/data/futures/futures.md），仅研究观测夹住的阶段，不构造DCE交易日历；不改生产支持。原始日周需要真实业务日完整性另行核验，不纳入此脚本。结果若量价闭合且整空窗缺席，可支持WH6同源稀疏表达，而不能证明CTP实时无丢失。用户本地执行待确认，P4仍暂停。

### 10.1.98 P3.8c WH6 稀疏表达实证及实时契约待证

基于用户已提交的原始数据固定 commit 87ea207444ee529d3beea160589d109d07458bf3，直接读取三合约21个原始周期CSV并独立计算。额外以 <I8f> 原始 DAT 解码核对三合约 min1 时间与OHLCV：RB2709 5192/5192、Y2709 600/600、JD2709 600/600；原始零量均0。DAT blob分别99a91d08f3e36e7fb042b0f3ba1f9306607acd10、09f72638b3505c71880227413dcaa54bb11445c3、4444325cc2514882beb03c6883d792aca7eba5de。导出程序仅日期/尾部筛选、不按成交量过滤。21个周期CSV均无零量。严格同阶段内部前后夹住的缺席分钟：RB2046段/13235分钟/最长84分钟（9月28日21:19到22:44间），Y51段/61分钟/最长4，JD154段/273分钟/最长11。5/15/30m 稀疏有量 OHLCV完全一致分别RB1495/587/257、Y41/16/10、JD111/33/16；全空且高周期缺席RB1578/221/44、Y0/0/0、JD3/0/0。合计2566稀疏有量全部匹配、1846全空缺席、351完整窗口全部匹配；无反例。严格同阶段夹住法无1h有效窗口，不能据此声称1h通过。

进一步用仓库 SHFE 2026 实际日历（夜盘按业务日、累计交易时间、收盘短窗）在RB2709分钟缓存首尾内选择79个完整范围业务日（2026-08-10至12-04；范围完整不证明源完整）。原始5/15/30/60m有量稀疏匹配1963/1104/712/409，完整匹配267/27/8/3，全空缺席3173/670/220/58；合计4493有量OHLCV匹配、4121全空缺席，无差异。此口径与前述同阶段样本重叠，不相加。日线1m直接合成74/79匹配，1个全空且原始日线缺席（9月14日），4个差异：8月10日量8748/8749、8月18日高3000/3002、8月24日量9791/10120、8月25日量5530/9933。完整范围17周，1m直接合成15/17匹配；原始日线合成17/17匹配。排除12月4日夜盘未收盘日周。分析采用独立JS计算真实仓库文件，新增 Python --shfe-calendar 复现路径（待本地执行核对）；不得宣称运行该Python或Rust测试。DCE未配置生产日历，未进行DCE完整日周验收。

候选输出契约更新：WH6 profile采用时间窗口固定、仅有正成交量的已完整窗口才发布的稀疏序列，缺席不压缩交易时间，不生成平价零量柱。原始缓存证据足以支持WH6历史输出目标，不证明CTP回调静默期间的实时完整性；不能由空窗或其他合约活跃推断本合约无成交。不自动改变Nautilus通用Bar语义，不修改Core。需单独验证生产实时正量窗发布资格、端点零量证明、高周期独立覆盖、断线及未知前缀。若无成交参考价，不造价；无论静默正常与否，均不将无成交Bar作为TradeTick。现有生产零量发布规则暂不改，先冻结此研究结论，P3.8d仍需低活跃实收CTP及合成反例验证；既有50根活跃oracle保留，P4暂缓。

### 10.1.99 P3.8d1 稀疏 Bar 输出契约实施

基于 §10.1.98 的 WH6 原始缓存证据，独立落实已确定的输出规则，不先放宽未证实时覆盖。BarSeries::ingest_window 保留原 coverage progress（含 NoTrade 与无价前缀）及用于 calendar day_extrema 验证的同日已观测成交参考；仅 admitted Trade 或 opening_auction 可创建 pending OHLCV，NoTrade 不再以此前参考价填充新窗。已有正量窗仍以 NoTrade 推进 covered_through；close_with_tail_budget 防御性拒绝零量，已创建窗的截止与不可重开契约不变。固定时间分窗、5s freshness、60s gap、1s尾部、2s截止、跨界及跨休市归属、回溯和断线保护均未改变。修订四项已有测试：zero-delta bridge 前窗保持原判定、后窗零量不发布；直接5m与稀疏1m两根正量子窗 OHLCV一致且父窗仍在固定截止收线（末子窗早于父截止），全空父子均缺席；零量前后无发布且零差 LastPrice 不改正量OHLC；零量缺席与未知正差拒绝仍分别保留。原始 WH6 50根活跃 oracle 必须复验。未在线编译，未取得低活跃实时证据；本切片不解决长静默正量窗覆盖、不将无待发布对象当作已证明空窗，不开启其他品种。下一切片审查同一窗口内直接量额零差的长间隔证明及前后覆盖不变量，P4仍暂停。

### 10.1.100 P3.8d2 量额零差长静默证据

直接同业务日同连续阶段 CounterChange::Delta、quantity=0 且 turnover=Some(0) 不依赖60s采样密度即可证明两个可信端点之间没有成交。仅日历生产 Bar projection 允许该长零差成为 NoTrade/ContinuousDeltaEvidence；legacy fixture、TradeTicks 正差、未知/矛盾金额及正差的60s限制保持。BarSeries进一步要求该订阅自己已采纳的前端progress与证据时间/阶段严格一致、时间坐标单调且无竞价：同一窗可越过长零差而不失效；跨到新窗时若零差覆盖其起点，允许建立零量前缀而不要求起点后一秒有回调；跳过的空窗不创建对象。前窗已拒绝/已发布不可恢复；仅相邻仍pending前窗可按已有近边界、覆盖端点和严格receipt cutoff规则用长零差补尾，不改变任何量价。不同连续阶段的证据、跨日、订阅首帧、断线/溢出/回归及未知正差不放宽。新增9个参数化反例/正例：同5m内长零差、未知/矛盾金额、正差、断线，跨多分钟零量前缀与未知金额，及时/截止到达的父窗尾部。未在线编译。尚无实收证明的正差静默跨窗归属、截止时无后端证据、跨阶段长静默不猜测；需低活跃实际回调与 WH6 同区间对账。

### 10.1.101 P3.8d3 长间隔单手正差的有限可证归属

同业务日同连续阶段、direct CounterChange::Delta 增量恰为1手且成交额差严格等于经验证LastPrice*合约乘数，可确定该单手价格，不需要假设多笔价格轨迹。仅计划Bar projection在原60s预算之外接受此特例，TradeTicks与legacy fixture不变；必须是已采纳前端、非竞价、有效价格和已知金额。BarSeries按其自身窗口定位，若前后映射端点属于同窗且progress精确匹配，则不以间隔长使该窗失效；跨窗仍沿既有短边界规则，长正差跨窗标Unallocated并拒绝受影响窗口，不用于补零前缀/尾部。超过1手时，即使均价恰等于LastPrice，也不能证明全路径，保持原限制。新增参数化精确金额/错误/未知金额的1m与5m同源测试；长单手增量跨1m但位于同一5m时仅5m可有效；短期拒绝高周期复原低周期缺席。调整d2正差反例为多手与单手错额，后续金额一致。仅合成证据与数学推导，尚无低活跃CTP实收、未在线编译；不修改实时截止或现有50根验收范围。

### 10.1.102 P3.8d4 同业务日跨休市零差证据

可信累计量额零差的物理区间可横跨同一业务日的计划休市，或静默的连续交易阶段；不需要从采样密度假设无成交。仅计划 Bar 接受 direct CounterChange::Delta 零量且已知零额、前后均非竞价的同业务日端点；ContinuousDeltaEvidence增加previous_session供订阅自身progress精确匹配，正差证据仍限同阶段。零差且交易时间坐标单调时可补高周期同窗覆盖与新窗已证前缀，不要求两个阶段的独立近端点；前窗尾补证仍要求同阶段及原严格cutoff，不跨休市补录已关闭窗。未获零差证据的旧跨休市检查、正差不明归属、跨业务日reset、未知竞价、已知中断均保持。新增30m 10:00–10:45含小休场景，两个阶段中间静默25分钟、量额零差可保持父窗，未知金额及正差拒绝。依据累积计数语义的限定推导，未在线编译、未实收验证。

### 10.1.103 P3.8d5 稀疏实收回放准备及WH6复现修正

保留历史 export_rb2701_wh6_replay 名称、RB2701默认输入和50根对账口径，新增显式 CTP_WH6_INSTRUMENT=rb2709；必须提供 CTP_WH6_INSTRUMENT_CAPTURE 指向真实已完成、匹配SHFE/RB的Trader instrument查询事件，读取真实OpenDate/ExpireDate/VolumeMultiple/PriceTick等构造FuturesContract，不套用RB2701元数据。输出追加5m/15m独立聚合；回放原始LastPrice以Decimal/None映射、保留零差帧，实际receipt不变，验证非空ExchangeID。现有回放仍假定所有订阅在首帧之前采纳，且不重放原生断线调度，必须选择完整单次采集并另核验连接事件；不称为实时SDK验收。仓库WH6 manifest显示RB2709/Y2709日周最后一条为22:59:xx未收盘，修正 compare-wh6-sparse-windows.py 的calendar加载显式跳过非15:00原始日周标签，与已实际独立计算的closed-row范围一致，避免未收盘秒级标签导致复现失败。不修改历史源文件。未在线编译/执行Rust，尚缺低活跃原始CTP及合约定义；P3.8实时验收仍开放。

### 10.1.104 P3.8d6 实收稀疏对账门禁与探针兼容修复

独立 compare-sparse-rb-bars.py 依据SHFE实际业务日日历，使用事前固定、严格位于同连续阶段内的分钟对齐范围，按累计交易时间的1/5/15/30/60m计划分窗；排除竞价/实际收盘/跨休市验收（这些仍另行验证）。要求同一次已确认订阅、无显式MD错误/断开、单次连接、同业务日可信顺序/非回归的原始快照覆盖该固定范围；比较原始WH6起点/Adapter终点的Decimal OHLCV，原始缓存必须包住每个候选标签。双缺席不自动通过：使用固定半秒分配边界前严格左端点和右端点，要求区间全部观测累计量额一致，区分timely（右端receipt<end+2s）、posthoc及unproved；未证或量价差异失败，至少有正量匹配，不以全空伪造通过。posthoc仅证明历史无成交，不证明实时截止前可知。此工具仍需核对现场采集成功日志，不证明原生传输没有隐性丢失、所有OHLC逐笔真实或实时SDK调度。修正现有simnow MD-only probe 对当前 Sink connection/expected_identity 和 make_connections 新签名的编译契约（保持read-only身份None，primary连接），不修改其他路径。未在线编译或执行真实对账，需本地批量验证d1–d6；剩余真实低活跃CTP记录与原始WH6同步区间不可从已提交历史Bar推导。

### 10.1.105 P3.8d7 本地测试反馈与新鲜度职责闭合

用户报告 2b791de 累计修改本地 test ok；未提供逐测试日志、独立探针check输出或历史50根复验报告，不据此宣称这些已独立验证。复核实际 ActiveMarket、worker stale timer 与状态发布：ctp-md 是前置连接状态；ctp-md-data/<symbol> 是快照新鲜度（SOURCE_FRESHNESS_BUDGET/STREAM_IDLE_BUDGET各固定5s），正常静默只 mark_unready 清last_frame/ready，不中断观察状态或Bar；interrupt_streams才清累计连续性、各投影与未完成窗。ctp-md-calendar是计划可用性，非完整Bar证明。保留新鲜度保护，不因低活跃自动延长/撤销，也不将其解释为行情丢失。修正主设计文档的旧“连接超时与5秒取较大值”表述。新增真实worker入口两参数回归：同一5m内先成交后长零差，模拟mark_unready保留deadline并正确续聚合、明确interrupt_streams则拒绝；不sleep，不验证真实定时器/SDK调度。新增测试尚未本地运行，生产逻辑未改。当前只剩批量历史回归与低活跃实时验收（真实柜台合约定义、同连接实收、同区间原始WH6及可观察实时发布时机）。不能用WH6历史缓存断言实时无Tick截止时的完整性；保守拒绝保持，P4尚暂停。

### 10.1.106 P3.8d8 移除合约静默定时器

用户确认由行情消费者判断缓存时效，取消Adapter统一5s合约静默判定，替代§10.1.105的保留策略。删除STREAM_IDLE_BUDGET、ActiveMarket.last_frame、mark_unready及worker stale_at扫描/sleep_until分支；无Tick不产生合约陈旧状态或warn，不改变累计计量及Bar。保留ctp-md-data/<symbol>名称与首次接纳及时实时快照的状态事件，明确仅表示当前流代次已观察到有效时间的实时快照，不承诺当前缓存新鲜、盘口有效或完整成交。既有退订、流中断和历史测试撤销状态路径保留；未增加状态、参数、定时器或管理器。收到的实时源年龄校验、callback queue age、时间水位及明确中断保留；不修改Bar分窗、证据/截止、TradeTick或订单路径。上一切片的worker合成测试更新为长间隔无人工状态迁移 vs 明确interrupt两种情况（无等待、非原生SDK实时调度）。同步主设计与Bar规范；历史过程记录不改。最新Rust未在线编译，需本地cargo test --locked；低活跃实收和原50根回归仍未独立完成。保留状态名是为兼容已有消费者，但消费者若把该状态当作持续缓存新鲜度，须迁移到时间戳及自身风险规则。P4仍暂停。

### 10.2 生产重构顺序（分切片实施，真实交易未开放）

生产编码按完整职责切片，不按原 37 项逐一打补丁，不长期并行维护旧/新业务管线。P1 已按 §10.1.29–10.1.37 分切片推进；各后续阶段须核对自身前置证据后实施；每个切片保留前置约束，独立提交并验证，不使不支持能力意外开放。

| 切片 | 内容及依赖 | 退出验收 |
|---|---|---|
| P1 | 生产优先 SDK 契约、配置、Factory、统一 provider 路由/账户绑定及私有 SDK 基础；依赖 V0/V1 和 §9.4 | S01–S05/S08、C01–C06、T05/T06；默认原厂、显式 OpenCTP、无 SDK、冲突构建及正式柜台准入证据 |
| P2 | 单合约观察、统一计数、原始/Quote/Book/Trade 投影、订阅及 egress；依赖 P1/V2 | M01–M14；真实消费者、断流/恢复，删除旧重复计量 |
| P3 | Calendar 集成与 WH6 Bar 聚合、竞价/覆盖/截止；依赖 P2/V2 | B01–B15、T01–T04；独立回放对照，缺口不假完整 |
| P4 | 统一 reported account、保证金/资金投影、只读完整对账；依赖 P1/V1/V3 | A01–A12、C01–C06；未开放报单时不得将 mock 结果称为实盘能力 |
| P5 | 原生订单关联、durable intent、今昨库存、实际回报、未决发送及恢复；依赖 P4/V3/V4 | E01–E14、R01–R10、X01–X08；S06/S07 与故障注入；仅验收范围可放行 |
| P6 | 全链路集成、文档/旧 API 清理、独立回归、性能与真实模拟验收 | 全部适用 C/M/B/T/A/E/R/X/S；37 项原问题逐项有实际证据与 commit |

P2/P3 与 P4/P5 可按已冻结依赖独立推进，不为了并行创建两套 SDK/会话。P1 不引入空 manager 等待后续填充；只建立实际共享契约。每阶段明确不支持功能与错误返回，不能删除旧有正确行为而无等价验收。确切编译命令、现有探针 target/fixture、数据取得方式与环境证据在 V0 建立；不宣称当前已经执行 cargo。性能以原始样本/相同环境对照，观察热路径分配、延迟、队列高水位及关闭时长；不预设未经测量的优化。审查、设计、独立验证与生产实现证据分别记录。每次更新同一本文、当前状态、独立验收及原问题追踪，历史用 Git 追溯；仅已运行且有可复核证据的项标记通过。

## 11. 设计状态与阻断

| 章节 | 状态 | 冻结前关键证据 |
|---|---|---|
| §1 领域模型 | 确定 | 真实账户唯一身份 §7 |
| §2/3 接入与架构 | 静态职责确定 | C01–C06、V1 |
| §4 Config/Factory | 静态职责与统一配置完成 | S01–S03、实际 route、字段及 profile |
| §5 Market Data | 静态最小状态完成 | M01–M14、时间计数/投影兼容 V2 |
| §6 Calendar/Bar | 静态接口与结算完成 | B01–B15、T01–T04、采样/竞价/尾部 V2 |
| §7 Account/Execution | 静态职责与状态完成 | A01–A12、E01–E14、资金/费用/OMS V1/V3/V4 |
| §8 Recovery | 静态收敛与原生接口完成 | R01–R10、X01–X08、查询/耐久/Core 应用 V4 |
| §9 SDK/工程 | 静态职责及生命周期契约完成 | S01–S08、T01–T06、公开 SDK 接入/Release/流恢复 V0/V3 |
| §10 实施顺序 | 候选依赖顺序已确定 | V0–V4 证据收敛后冻结 D2 切片 |

D1.5a 整体静态设计审查已完成。D1 无 SDK 证据以 §10.1.23 及 [D1-LOCAL-001](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/d1-local-001.md) 为准：用户本地固定HEAD无SDK集中复验的原始证据已复核，42/42命令exit=0、49项Rust测试通过，1项性能测试忽略，207/207文件哈希匹配；限定原生子项、反例及候选保护已分别裁定。87项专项和6项兼容性验收仍为完整设计追踪，不是通过数，37项原审查问题仍未据生产实现关闭。当前必须完成独立 SDK 构建与实际接入、真实市场和账户/执行事实、持久化与流恢复等剩余证据，并冻结首版支持范围；不重复本轮无SDK试验。历史§10.1.1–10.1.22的未运行描述仅代表当时状态。最新 P1 实施及组合审查状态以 §10.1.51 为准；P1 ctp_api 最终收敛已有用户报告测试通过，SDK family feature 迁移遗漏已修正、待复测，正式接入与交易门禁仍未开放。禁止修改 Nautilus Core。

## 12. 审查问题与编码关闭矩阵（37/37，均未在本版关闭）

下表仅建立追踪关系，保留原报告 S/R/D/G 证据区别与分级；不将条件风险或功能缺口一律称为缺陷。最终每项追加独立测试编号、结果和 commit。

| 原问题 ID | 编码章节 | 关闭标准 |
|---|---|---|
| MD-01 | §5 | 有损投影契约与 Core 消费反例 |
| MD-02 | §5 | 单合约基础计量唯一、订阅不重复计量 |
| MD-03 | §5 | 异常时间不污染水位 |
| MD-04 | §5 | 单边/双空/双边及恢复端到端 |
| MD-05 | §5 | LAST 初始化与重连不虚构成交 |
| MD-06 | §5/6 | 无日历、未知、休市及已知阶段区分 |
| MD-07 | §9 | Egress FIFO/确认/失败/清理实证 |
| MD-08 | §5 | 活性与消费完整性区分 |
| MD-09 | §6 | 无尾部证据不发布完整 Bar |
| MD-10 | §6 | 跨休市未归属增量不误分配 |
| MD-11 | §6 | 各场竞价有证据和归属规则 |
| MD-12 | §6 | 原始时间、归属和迟到截止裁定 |
| MD-13 | §5/9 | 活性、连续性、超时阈值职责 |
| MD-14 | §4/5 | 快速退订重订阅及会话代次 |
| MD-15 | §5 | depth/L3 能力与真实请求语义 |
| MD-16 | §6 | 按品种/周期已验收能力门禁 |
| CAL-01 | §6 | 日历阶段与 Bar 支持范围匹配 |
| CAL-02 | §6 | 时间解释一致 |
| CAL-03 | §6 | 年末及未知覆盖检查 |
| BAR-01 | §6 | 日周/分钟量价口径实证 |
| BAR-02 | §6 | 缺口/迟到/已发布窗处理 |
| AC-01 | §2/7 | 统一账户资金跨市场不重复 |
| AC-02 | §7 | 权威资金与保证金/PnL 消费核对 |
| EX-01 | §7 | 最小真实执行链路验收 |
| EX-02 | §2/7/8 | 全账户风险和报告覆盖 |
| EX-03 | §7 | 今昨、冻结、预留及可平量 |
| EX-04 | §7 | 跨自然日撤单时序正确 |
| EX-05 | §7/8 | 原身份、意图、策略归属与费用 |
| RC-01 | §7/8 | 历史量价、生命周期及库存验证 |
| RC-02 | §8 | 变化、跨日和缺证后的收敛或明确阻断 |
| RC-03 | §8 | Core 应用成功且收敛才 Ready |
| RC-04 | §8 | 同键幂等、冲突/权威修正验证 |
| ENG-01 | §9 | 释放、异常和新旧资源隔离 |
| ENG-02 | §9 | 实际柜台查询流控作用域 |
| ENG-03 | §9 | 公开 SDK 使用、锁定依赖及升级契约 |
| QA-01 | §5–10 | 独立 oracle 与反例 |
| QA-02 | §5–10 | 真实日周、竞价、部分成交、跨市场/账户验收 |


## 13. Trader 重构最终编码规范（2026-12-10，R0 设计收敛）

**状态：R0 已按当前 pin 与最新 develop 完成静态终审（§13.13），可进入隔离 R1a 编码和验证；非生产执行授权。** 本节统一收束 [Trader 重新设计研究](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/ctp-trader-redesign.md) §1–21 的已确认原则与候选，取代本文件旧 Trader/Execution/Recovery 编码目标及相冲突的旧 E/Batch 实施顺序。历史代码、实验及验收记录不更改，Data/Calendar/Provider 已有契约和验收范围不改变。领域权威仍为 [领域重构设计](ctp-domain-refactoring.md)。实施锁定 Nautilus `663695d39621a249858e2e05c64b1e2035d5b803`；此前研究与历史实验引用 `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`，仅 §13.12 所列接口已按实际版本重新核实。**不修改 Nautilus Core 或 ctp2rs，不建立平行 OMS/Portfolio/Reconciliation。** 未经过独立运行证据的兼容性、费用、市场规则不得宣称支持。

### 13.1 设计目标与范围

用户确认：一个真实资金账户对应一个标准 Account、一个 CtpExecutionClient，CTP 为 provider，交易所为合约市场属性/规则边界，参考 IB；自动平仓和实时可用量属于最终必需功能；所有恢复、对账优先使用 Nautilus 提供的机制；未知手续费不得擅自裁定。

上游优先是实施约束：任何新增通用机制先给出 Core/官方 Adapter 的真实源码、标准接口尝试及未覆盖反例。已存在机制直接复用，不因局部失败重建整套交易系统。以事件驱动、状态所有权、错误契约及独立可复现证据为主，不以类型/模块数量或代码行数为目标。

目标能力：标准 Order 命令和事件、账户资金和持仓、原生查询及报告、实时原生今昨可平量、自动选择 Offset、必要多订单提交、未知提交与断线/重启恢复。最终覆盖支持的普通期货市场；首个纵向实现仍限 SHFE 普通投机单腿期货 Limit/Day，明确开平仓和撤单，已知经济事实的 fixture/test profile。扩展 SHFE/INE 自动平仓及其他交易所普通 Close 必须逐市场验证。未支持组合、套保、投资单元、多币种及订单类型等不默认开放；账户其他真实敞口不得过滤掉后称完整。

### 13.2 最小架构与所有权

```text
Strategy / UI / Capitus
      | standard Orders / OrderList; CTP close allocation helper + read-only availability
Nautilus RiskEngine / ExecutionEngine / ExecutionManager / Portfolio / Cache
      | standard Commands / Events / Reports, standard event subscriptions
CtpExecutionClient
      | command/event translation, identity, account/position report projection
      | CTP-specific native quantities and minimal unsynchronized facts
TraderSession (native API owner)
      | login, request correlation, callback routing, query pacing, resource lifecycle
ctp2rs / CTP or OpenCTP
```

Core 独占 Order/Position/Account/StrategyId/PositionId 生命周期、资金及策略 PnL 模型、订单状态机、风险检查、通用对账调度及状态恢复；Adapter 不直接更新这些模型或伪造事件。Core Cache 及持久化优先承载其通用状态。Adapter 持有不可从 Core 表达的原生身份、Offset、真实今昨数量、原生回报及暂未收敛事实；不保存第二份策略账本。TraderSession 不依赖 Core/StrategyId/PositionId/Portfolio，只处理原生协议。用 Core 所属线程读取 Cache，异步任务用标准 OrderIdentity/OrderContext 和 owned 原生参数，不跨线程访问 Rc/RefCell。

候选模块按已有工程组织：ctp_api/trader（原生协议）；execution.rs（ExecutionClient 和生命周期）；必要时拆分 commands/events/identity/positions/reconciliation/account，先复用现有正确函数，不要求机械创建每个文件。Offset 分配是纯函数/轻量公共辅助接口，不是 Actor、全局单例或隐藏执行管理器。只新增真实消费者需要的类型。

### 13.3 原生协议层

保留 NativeFront/ABI 检查、资源 lease、回调队列及 overflow/失效唤醒、RequestID、OrderRefAllocator、原生编码与 scope 校验、查询流控和真实 release 防护。两个 ABI 使用现有 feature `ctp`/`openctp`；环境配置不与 ABI 概念混淆。不要因 Trader 重构修改共享 Data 底层的既有 SDK 防护。现有 250ms OpenCTP release quiet period 属专项兼容措施，除非实验证明无须保留，不添加业务等待 sleep。

原生 owner 序列化 SDK 调用并持续消费回调。connect/auth/login/必要结算确认 -> LoginFacts；allocate_order_ref -> 带日/会话作用域编号；insert/cancel -> 原生 dispatch fact（非 Accepted/Canceled）；独立 query_account/orders/trades/positions/details/rates -> typed complete rows 或明确错误；NativeEvent 持续传递 order/trade/insert/action response/error/connection facts。不要让查询在途阻断私有回报交付。回调只拥有数据复制及入队，不能静默丢失或 panic 穿越 FFI。原生编号/请求号不跨代重用；回报关联在调用 SDK 前可用，兼容重入。

查询按 SDK 实际约束串行，保留已验证流控/timeout（现有 1100ms、有限明确流控 retry 是保守起点非生产通用定值）。bIsLast+正确 request id+无错误才是单次查询完成，不等于多个查询原子一致。超时后不得假定 SDK 已取消，需隔离迟到结果或退役代次；明确业务错误和传输/关联失效分开，证据不足保守关闭。交易命令不得使用查询自动 retry。私有流 QUICK/RESUME/RESTART、结算确认、跨日与生产柜台连接行为需专项验证，不未经证据切换当前模式。

### 13.4 Account、OMS 与市场属性

一个 provider AccountId（实际 broker/investor/environment scope 明确）和 client 路由覆盖可交易 venues；InstrumentId.venue 保留真实交易所。AccountType Margin、报告型账户为候选标准模式（历史 funds-fees probe 已验证 calculate_account_state=false）。默认 Hedging，尊重 Core strategy OMS override；真实双向敞口与策略逻辑 OMS 不是同一概念。Netting 不能以反向 Open 产生真实双向仓再让 Core 净额抵消；只支持语义匹配的明确操作，不自动反手。多个逻辑 Position 可共享账户原生方向库存，禁止凭柜台方向或今昨桶捏造逻辑 ID/策略归属。

资金使用标准 AccountState（Balance/Available/PositionProfit、保证金与费用等原始事实保留在 info，缺失为未知），不建立 AccountLedger。已有 SimNow 043 有仓样本证明在 Balance 含 PositionProfit 且 Core 标记价复现柜台浮亏时：total=Balance-PositionProfit，free=Available，locked=total-free 与 Portfolio 权益及风险可用资金相符；直接把 Balance 当 cash total 会重复计算浮盈。采用此公式仅限已验证口径，不能在未知账户模式或负可用/余额不变量不满足时强制截断；失败明确报告。标准 MarginAccount 可保留 per-instrument 与 per-currency margins，但 CTP CurrMargin/FrozenMargin 不自动等价 maintenance/initial；原始字段、费率、精度及账户级/合约级保证金范围先核实。旧 account.rs projection 可复用为受限候选，正式资金能力门禁需真实非零浮盈/浮亏、开平、撤单、跨日及多市场消费测试。

Portfolio::equity(venue, account_id) 仍具有 venue 估值范围，不能对多个 venue 的 equity 直接求和（现金会重复）。上游 Portfolio::build_snapshot(account_id) 已按账户汇总跨 venue 未实现/已实现；优先使用标准账户级快照，验证其消费者与实际柜台口径。账户查询、资金更新经标准 query_account/AccountState；根据实际回报及时更新，不阻塞每笔交易等待全账户查询。费率按真实 scope/version 查询和解释，不推断手续费权威性。

### 13.5 原生订单身份与最小持久化

使用 Core ClientOrderId / VenueOrderId / OrderInitialized tags / Cache order-position & order-client 索引；稳定 venue id 必须包含实际唯一作用域，系统号原始格式用于撤单，不能把交易日/会话不明的 OrderRef 当作全局身份。最小不可重建关系为 account/env scope + ClientOrderId ↔ TradingDay/FrontID/SessionID/OrderRef，并在可知时绑定 ExchangeID/OrderSysID 与稳定 VenueOrderId；原始请求必要属性由 Core OrderContext、已持久化 tags 和 native wire facts核对，不复制完整订单/策略/成交/资金历史。

已核实：Cache::add 先写内存；RedisCacheDatabaseAdapter::add 仅发送后台命令（redis/cache.rs L515–523、1828–1831），PostgresCacheDatabase::add 同样 tx.send（sql/cache.rs L1180–1185）。所以不能将成功返回当作报单前 durable ack。EventStore capture submit 与 durable high_watermark/anchor 是不同阶段；锁定 writer 的异步路径 submit 先入队，anchor 才等待已提交前缀的 durable ack，未证明可在当前 ExecutionClient dispatch 边界无损复用。优先使用标准 Core persistence/event-store 恢复逻辑状态；若无标准公开机制保证原生关联在报单前耐久，则保留现有已实测的最小同步身份持久化能力（TTS 027/028），不扩展为 IntentStore 全历史经济验证。需同时证明 Core 原订单及 PositionId 可恢复；仅原生身份落盘不保证 Core Order 已落盘。不能恢复原策略归属时禁止重发/擅自认领，保留明确未知和人工/上游标准恢复边界。

耐久关联先于任何 SDK 可能发送；持久化失败不发送；未知提交不重发；已确认不存在与无法确认不同。接受后绑定稳定 ID，记录必要事实直到可安全恢复。最小记录形式和清理/版本/锁策略优先复用既有正确实现，按 crash-window tests 裁定。禁止新建完整历史归档/fee ledger，现有证据不删除；先替换并验收再移除过时实现。

### 13.6 标准命令与事件

首期实现 submit_order、cancel_order、query_order、query_account 以及第13.8节报告接口；标准 list/batch/cancel-all 作为后续明确能力，modify/不支持类型明确拒绝。读取 Core Order，验证 instrument/route/account/策略 PositionId、价格数量、TIF、支持的 Offset 和 reduce_only 一致性。首期保留 `ctp.offset=OPEN|CLOSE_TODAY|CLOSE_YESTERDAY` tags；普通 Close 在对应市场规则已验证后支持。命令接管前的确定未发送错误才同步 Err；Core 会将 Err 视为 Denied。接管后通过标准事件反映确定失败或保留未知，不同步 Err 否定可能真实存在的订单。

Submitted 表示本地开始对外提交，非交易所受理；ReqOrderInsert 0 仅 SDK 调用事实。OrderStatus 与 OrderSubmitStatus 联合原生关联证据判断 Accepted/Rejected/Canceled；OnRsp/OnErrRtn 不等于终态，cancel reject 不等于 order reject。真实 Trade 才能生成 Filled；累计 VolumeTraded 仅检测缺失，不能差量合成。TradeId 按真实唯一作用域稳定转换，重复和冲突区分；TradeDate/TradeTime/TradingDay 使用正确时间语义，保留源精度，接收时间不冒充成交时间。

先成交后订单：可唯一关联时使用标准事件路径，必要时真实受理证据补 Accepted；不能唯一关联时按原生订单 selector 局部暂存并查询标准报告，参考 IB held fills，不查全账户。禁止将已知本地未决单错误导入外部。Core 负责部分成交、PendingCancel、迟到成交等状态机。撤单本地拒绝 CancelDenied，明确柜台拒绝 CancelRejected，只有真实终态才 Canceled。终态已存在的迟到回报不得复活；不提前释放有未处理真实成交的数量。

自动分配生成的每笔 Order 对应一笔 CTP 委托、独立 ClientOrderId/VenueOrderId，允许相同 PositionId；不在 Adapter 内隐藏母子拆单。先单笔，后普通 OrderList。列表完全未接管且预检失败可 Err；接管后逐笔标准事件，不原子承诺、不自动撤销已受理单/补单；同一批及并发命令不得超出具体逻辑 Position 或物理桶可平量。ExecutionAlgorithm 仅真正动态执行需求使用。Core RiskEngine/Cache/dispatch tracking 优先保护逻辑约束，不重复其通用风险保留；实证缺口再局部补充。

### 13.7 实时可用量与自动平仓

最终必须支持。CTP query 受流控且 OnRtnTrade 不携带完整新持仓；明确采用**最小原生数量投影**作为实现起点，而非复制策略 Position 或完整原生 OMS。普通投机单腿按账户、合约、方向、交易日区分今昨；先持有四个非负整手数量（今多、昨多、今空、昨空）及必要有效性/交易日。若实证可从 Core gross totals 推导某个分量才减少存储；Core 逻辑仓可能受外部成交、费 gate、历史修复影响，不预设等同。今昨数量不保存均价、PnL、策略 ID，不另持久化历史账本。

初始/重连/跨交易日从权威原生持仓查询；标准 position report 与原生属性复用同一批 rows；同代可信实时 trade 增量更新对应桶，外部真实成交亦计入；实际交易日变化不按本地午夜猜测，需新日事实。SHFE/INE 依据已核实 PositionDate/Position 等字段，禁止把 YdPosition 或 LongFrozen/ShortFrozen 名称直接当当前可平量。其他市场普通 Close 的扣桶及费用规则分别验证。只允许真实原生成交更新物理量，Core synthetic/declined fill 不改写真实库存。重复回报按稳定原生成交键避免重复作用；无可信基准不得发布伪精确实时值。

查询与成交重叠：标准 ExecutionManager 已处理 Core 活动 revision/stale report；原生今昨属性的局部基准覆盖仍不可从报告入队证明。只在已证实快照/增量覆盖关系下初始化或替换相关桶；利用原生 request scope、交易日、同代连续回报与实际样本验证。初期查询活动交错且无法判定覆盖时，仅标记受影响合约/侧 unknown，等待下一次标准查询/必要局部查询，不盲目把快照加所有成交，也不设置固定 sleep 或通用全账户 ObservationCut。完整查询无活动不自动证明未送达远端成交不存在；柜台最终校验始终有效。查询校准复用标准报告调度优先，无独立周期库存对账引擎。具体覆盖判据由 R2/R3 的原生竞态实证决定，未验证不开放相关实时自动平仓。

占用优先由 Cache 的 open/inflight/dispatched、OrderContext、offset tags、明确 native identity 按需推导；去重 ClientOrderId，account_id 尚未存在时按已确认 route/scope 关联，排除未接管/纯本地条件单。原生外部委托即使被 Core 过滤仍占用真实库存；OrderStatusReport 无 offset，需保留最小原生属性。正常同步不保存第二份活动订单集合；仅补充已接管未反映、外部订单、原生成交与 Core 事件错序等必要事实。用同一物理数量基准计算：活动/未知订单占用 Q-F；确证终态占用 C-F（Q 原数量，F 已计入物理基准成交，C 终态确认累计成交）。已知未发/拒绝且无成交占用0。available=position-sum(reservations)，不另维护 frozen/available 两套可变计数；矛盾/负值标 unknown，禁止截断掩盖。若 Cache 合并开销或复杂度经实证不合理，允许薄原生数量上下文，但须说明具体缺口、边界及回收策略，不能变成第二套 OMS。

在单一序列化接管路径检查并登记本次实际占用；逻辑 Position 剩余与原生桶可用量为独立约束。正常成交后占用与物理量等量减少，可用不重复扣减；确认撤销只释放已证实未成交部分；未知发送保留。可利用 Polymarket 的标准 order/position/fill_declined 事件订阅观察 Core 同步，优先标准 Cache，不强制每笔 ACK，不将事件通知当 durable proof；作用域、去重、订阅生命周期和重入需测试。

策略消费者使用标准公开 CustomData（已有 close-availability probe 5 个 LiveNode 人工场景通过），提供账户/合约/方向今昨数量、有效占用、可用量、交易日及有效性/时间，不能把账户桶标成某一策略独占。只读数据在相关变化时发布，非每 tick 全量广播；初始订阅应能获得当前有效视图（需验证标准数据订阅/cache 入口），失效显式通知。不要把账户私有交易数据混入公共行情或跨账户泄露。Core 线程公共纯函数 allocate_close(request, logical_available, native_available, explicit_priority) -> 1–2 个 (Offset, Quantity) 或明确失败；用户策略/UI 生成标准 Order/OrderList，共享 PositionId；Adapter 实际接管时复核。显式 TodayOnly/YesterdayOnly 不替换；TodayFirst/YesterdayFirst 自动分配，单桶数量足够用单笔，跨桶最多两笔。默认优先级由调用者/配置显式提供，未裁定不擅选；不自动撤其他单/反手/锁仓/按费用优化。数据展示和发送授权分开，不能承诺本地快照保证柜台受理。

### 13.8 标准 Reconciliation 与连接恢复

必须实现标准 generate_order_status_report(s)、generate_fill_reports、generate_position_status_reports、generate_mass_status、register_external_order；用 ExecutionReportTask 的 worker-safe collection + core-thread finish，两个阶段均不得 apply execution events。原生 rows 同源转换今昨属性与标准 position reports，不额外独立 recovery scheduler。MassStatus 组合粒度报告；默认 helper try_join 未设置实际历史窗口，CTP 可以小型 override 按 SDK pacing 串行并设置真实 set_report_window。实际覆盖不足不能称完整；失败返回 Err，不以 Ok(None) 规避 startup（仅 warn）。provides_bulk_position_coverage 仅在成功完整查询的缺行确实表 flat 时承诺。真实账户所有风险范围不得静默过滤。标准 report 对外部订单按 register_external_order 关联，缺失原生 offset 由原生事实保留，不虚构归属。

优先 requires_authoritative_fills=true；验收配置 generate_missing_orders=false（禁止缺仓合成路径，不等于禁用全部历史调整）。LiveNode/ExecutionManager 处理启动 mass、运行期 inflight/open/position 检查、activity revisions、fill 查询与应用检查、重试和去重。断线停止新发送，保留未知身份，正常 release 旧代/重连/核对账户交易日，使用标准 reports（参考 Betfair post-reconnect mass emitter）；传输在线、report 入队、Core 已收敛不是一回事，验证标准公开就绪边界，失败限制相关能力。不建 RecoveryBaseline、全账户 ObservationCut/AdmissionCut、PrivateBatch ACK 或 VirtualRecovery。原生断线导致的局部数量未知要反映给消费者；正常成交不是会话失效。

关键兼容性门禁：无真实 venue_position_id 的 CTP gross 双向聚合与锁定 Core startup 逐报告净额比较不兼容（多5空2、多个 Hedging PositionId，即使真实一致亦可能失败；允许合成时还可能产生错误新增仓）。旧 52 例真实 LiveNode 人工实验的 24 个无稳定身份分支被阻止，稳定身份18例保留真实历史正确、4例仅暴露恢复、6例阻止；不能推广为任意多策略场景通过。标准真实 report 保留方向、数量与真实可比价格，不伪造账户方向 ID 为策略 ID，不强制 Netting/过滤报告/调整 tolerance/伪造历史绕过。运行期同时 Long/Short 报告触发 gross compare；完整查询明确缺侧为0时验证 zero-quantity directional reports（OKX flat 补报为参考），不把它当 startup 修复。测试明确空仓但 Cache 非空。若标准接口仍无法承载某一场景，在支持矩阵声明不支持，保持相应启动/命令门禁，提出上游缺口而非修改 Core 或另建策略恢复。仅依靠报告成功、净量一致或暴露恢复不足以认定正确恢复。完整丢失策略历史无法从聚合账户快照恢复原始策略归属和 PnL，此信息边界接受为限制，不设计虚构重建。

### 13.9 费用未决边界

用户要求不知道如何处理时不擅自决定。现有真实 Trade 无逐笔费用；汇总佣金、费率、结算单的时点/精度/覆盖不同，历史样本存在逐笔/累计取整差异。OrderFilled 可 None 但数字 PnL 不体现未知完整性；FillReport 要求 Money，同 TradeId 事后补送已验证不能自动修正费用。不得擅自首发 None/0、按费率估算、分摊汇总、补偿或替换成交，不将原生数量投影依赖未知费用发布。首期只用真实已知经济事实的 fixtures 完成标准闭环；真实生产成交交付与恢复门禁在费用方案获得授权并验证前保持关闭。不在本轮扩大费率/结算归档机制。未来裁定必须基于实收来源与 Nautilus 标准能力，单独提交用户决定。

### 13.10 实施顺序与可执行验收

每一阶段均在锁定依赖、双 ABI 原生 fixture、真实 Core 公共接口下开发，保留旧证据；不直接写 Core 业务 Cache，不以 fixture-only 专用命令代替生产入口。不把静态推演、测试进程 EXIT_0、报告入队当业务通过。对原有 37 项关闭矩阵保留历史，新增证据按适用范围对应；不重新宣称已关闭。

| 阶段 | 交付 | 独立退出判据 |
| --- | --- | --- |
| R1a | 原生 session/命令/事件最小路径，标准 ExecutionClient | 双 ABI 编译、真实 LiveNode public submit/cancel、真实已知费开/平；未发/立即拒绝/未知/重入/先成交/重复/部分成交撤余/迟到拒绝；不复制 Core 状态机；旧 Data/Calendar 回归 |
| R1b | 账户标准映射与最小原生身份耐久 | Core Account/Portfolio/Risk 消费，provider 跨 venue 路由；报单前持久身份、Core Order 恢复及各 crash window；未证实资金口径/恢复不得放开 |
| R2 | 实时可用量与自动平仓辅助 | 原生持仓/成交/订单同基准守恒，外部 open/close、错序与终态缺成交、未知发送、快照交错、跨日、重复、未发布费用；公共策略收到可用/失效视图，显式/自动平今平昨，两个策略与同一 Position 并发不越界；独立订单/OrderList 部分拒绝不否定已发单 |
| R3 | 标准查询/报告/启动/运行期对账 | 真实 LiveNode 启动及运行期，不用自定义恢复；单侧多策略、双向多 Hedging ID、空仓/失败/缺侧、缺真实成交、retained cache/冷缓存、外部/无归属成交、有限历史、费用已知；匹配 gross 与策略归属/历史盈亏；不能通过则明确支持范围并阻断 |
| R4 | 连接/故障/交易日扩展 | 双进程强杀、旧连接 release、断线中成交、private stream 覆盖、重新登录/结算/跨日、unknown submit 零盲重发；标准查询收敛及实时库存失效恢复；逐市场规则与真实账户 scope |
| R5 | 最终验收与清理 | 已授权仿真柜台的真实标准命令消费、已批准费用策略、资金/保证金完整性、故障注入、长时压力、资源/内存/延迟、跨市场回归及独立工程审查；有证据才移除旧依赖并开放明确生产 profile |

R1 与 R3 的最小报告能力可交叉实施，以真实 Core 路径测试；上述顺序是交付门禁，不要求先完成全部 session 细节再跑最小闭环。首个实施切片：在旧基线保持未授权生产发送保护，复用 native wire encoding/session/identity 正确部分，接通标准 SubmitOrder、CancelOrder 与真实已知 fee fixture 的事件交付；以真实 LiveNode 断言 Order/Position、重复/撤单/未知行为。不要从重写 IntentStore/VirtualRecovery 开始。每个切片提交前运行相应 tests、记录独立断言和可复现命令。用户本地 Rust/SDK 环境执行真实验证，未返回结果不标通过。最终设计不要求先编写所有模块或永久冻结内部结构；必要调整必须沿上游优先原则，不增加未经证明的通用机制。

### 13.11 设计收敛裁定及剩余门禁

已确定：架构所有权、provider/venue、标准命令事件及报告、原生层边界、最小身份、原生数量投影、实时可用量公共消费、自动平仓标准独立 Order/OrderList、标准 Reconciliation、费用未裁定、分阶段测试与失败语义。R0 架构设计和静态终审已完成（§13.13）；R1–R5 尚未开始。不可证明的事项不当成待继续无限架构研究，直接作为下阶段运行验证/能力门禁：

- Core 双向聚合且多个逻辑 Hedging ID 的启动与持续对账；标准零方向报告及有限历史/冷恢复。
- 原生持仓 query 与私有 trade 的精确覆盖、跨日、市场规则，实时自动平仓可用量。
- Core 原订单/PositionId 与最小原生身份的崩溃耐久；标准 event-store 公开能力是否能替换身份同步记录。
- 正式柜台账户/保证金/私有流/结算范围，双 ABI 标准执行能力。
- 用户单独裁定手续费策略，以及默认平仓优先级（不设默认，明确参数可先验证）。实际授权仿真交易与生产 gate 仍未开放。

旧架构保留证据而非保留普遍机制：以新标准路径替代旧 IntentStore（只保留不可重建身份）、InventoryJournal（只保留必要物理数量和占用约束）、VirtualPositions/VirtualRecovery、RecoveryBaseline、ObservationCut/AdmissionCut、PrivateBatch/ApplicationProof、SettledHistory 的通用经济历史职责；不得直接删除仍承担有效故障保护的代码，必须有对应替代验收。旧生产只读门禁在重构中持续有效。

主要源码与证据：[完整 Trader 研究 §1–21](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/ctp-trader-redesign.md)、[双向恢复](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/position-recovery.md)、[可平量策略消费](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/close-availability.md)、[真实未知提交](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-native-unknown-submit.md)、[双进程接管](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-native-cold-takeover.md)、[查询竞态](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-query-race.md)、[资金费用](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/funds-fees.md)、[SimNow 有仓资金](validation/results/simnow-position-funds.md)、[费用来源](validation/results/ctp-fee-sources.md)、[既有执行验收](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/design/ctp-execution-acceptance.md)。补充上游锁定证据：[Redis insert](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/infrastructure/src/redis/cache.rs#L515-L523)、[Redis add](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/infrastructure/src/redis/cache.rs#L1828-L1831)、[Postgres add](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/infrastructure/src/sql/cache.rs#L1180-L1185)、[event-store capture](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/event_store/src/capture/adapter.rs#L225-L266)、[durable watermark/anchor](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/event_store/src/writer/mod.rs#L270-L329)、[Portfolio equity & account snapshot](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/portfolio/src/portfolio.rs#L851-L952)。本次为静态源码、既有运行证据和规范收敛；未运行新编译/柜台试验、未修改生产代码，不声称所有门禁解决。


### 13.12 R0 编码前终审（2026-12-10）

**审查裁定：架构原则通过；R1 暂缓。** 原 §13 的旧版本研究依据不等于当前构建版本；先完成一次有限的基线复核和 R1 契约收敛，不重开全套架构研究。审查仓库基线 main@39216dd373c08cda62122d3149ba58778f4661a7。根 Cargo.toml 与 semantic-probe/Cargo.toml 实际锁定 Nautilus `663695d39621a249858e2e05c64b1e2035d5b803`（2026-12-08 升级提交 507f81a），不是此前研究版本 `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`。上游 compare 为 ahead 472、behind 0。历史实验保留各自版本；禁止只替换链接 SHA 就宣称全部已复核。当前实际 ABI feature 与 ctp2rs revision f5d1e3244bb1e8831742e0efbe7a707780e39261 保持不变。

#### 终审发现与裁定

| ID | 等级 | 问题 | 修订/门禁 |
| --- | --- | --- | --- |
| TA-01 | P0 | 设计源码基线错误 | 当前 pin 为唯一实施依据。已重新核实本文列出的关键接口；其他引用仍是历史依据。R1 前有限复核当前 Order/Position event、emitter、标准启动/恢复、IB/OKX 对应入口和实际 fixture 版本，建立当前版最小测试清单；不升级依赖、不修改 Core |
| TA-02 | P0 | 启动与生产能力门禁未区分清晰 | R1a 只能用隔离 fixture 的明确已知费、标准 AccountState、完整空仓或受控真实种子报告和真实 LiveNode startup/command/event 路径；不能关闭 reconciliation 或虚构 mass status 使测试通过。真实 SDK 发送继续被原有门禁阻止。没有合法资金/库存/费用和恢复能力不得开放 |
| TA-03 | P1 | 已确认未知提交被旧版本通用逻辑重新设计 | 当前 retain_unresolved_submissions=true 已由 LiveNode/manager 自动登记；保留现有 true，非候选。当前 Core validate_submission 阻止已 dispatch/非 INITIALIZED 或 RELEASED 的重复提交，Adapter 只保证原生身份耐久、无盲重发和实际 SDK 发送结果；不再建设通用提交注册表 |
| TA-04 | P1 | 标准报告查询契约过于粗略 | 按当前 adapter guide：open_only 含 open/inflight，时间窗只过滤闭合单；活跃订单完整覆盖强制；查无订单 Ok(None) 与失败 Err 区分，历史不全与缺失权威费用不同（后者 required fill request Err，不以 incomplete 掩盖）。未实现的默认 empty/Ok(None) 不能当成功；根据实际能力声明 supports_order_status_query / provides_bulk_position_coverage |
| TA-05 | P1 | 逻辑持仓与物理今昨库存混淆风险 | 自动分配在上层、一个 Order 一笔原生委托。原生实时量是基于已观察事实的可用候选而非远端瞬时权威；不得在快照覆盖未确定时开放自动平仓。物理数量正确不证明策略 PnL、跨日结算或具体 lot 归属正确 |
| TA-06 | P1 | 原生身份存储可能过早固定 | 当前 Cache::add 仍异步且普通持久化错误只记录日志；仍需必要耐久关联。当前 flush_db/CacheDatabaseAdapter::flush 是删除持久数据，绝不能用作 fsync/barrier。先验证真实标准耐久接口，否则保留现有最小身份写入；Core Order/PositionId 耐久另验 |
| TA-07 | P1 | 双向聚合对账缺口仍存在 | 当前 manager 的无 ID/Hedging startup 分支仍按逐报告净量比较；gross side compare 仍要求 Long/Short 两侧。不得强制 Netting、伪造 ID、过滤报告绕过。显式零方向只在真实覆盖证明且标准实验通过后采用；必须验证空仓但 retained cache 非空。R3 实际能力门禁，不用 Adapter 恢复引擎规避 |
| TA-08 | P1 | 撤单 Err 与未支持命令默认返回语义 | 当前 Engine handle_cancel_order 对 Err 仅 log，并非自动生成 CancelDenied；必须走正确标准事件及 causation_id，保留未知状态。未支持 list/modify/batch 等入口明确拒绝且验证 Core 消费，不依赖 trait 默认 log/Ok |
| TA-09 | P1 | 期货合约到期语义尚未纳入 | 当前 ExecutionClient::settles_contract_expirations 钩子（默认 false）关系 Core InstrumentClose settlement。需验证 CTP 实际交割/到期柜台行为与标准 hook，禁止既由交易所结算又由 Core 合成一次；未验证到期交割不开放该能力，不新建到期引擎 |
| TA-10 | P2 | R1/R2/R3 顺序可能导致 fixture-only 或提前冻结库存模型 | 按纵向最小切片：先标准 LiveNode 配置与最小报告/账户入口、已知费显式 Order；再正常执行/取消/身份；R2 原生数量与公共消费者，R3 扩展标准查询和恢复。R1 不依赖 R2 全量库存投影，仍检查明确逻辑目标；R1 的 fixture 不作真实柜台授权。只有实际反例才新增数据结构 |
| TA-11 | P2 | 标准公共 CustomData 是已验证候选但不应成为额外消息系统 | 复用现有 probe/标准订阅，定义私有账户作用域、初始快照、失效和更新顺序；不承诺所有策略可见账户数据、不跨账户广播、不另建发布调度器 |
| TA-12 | P2 | 旧规范历史条款与现行条款冲突 | §13 与本节仅覆盖 Trader；旧 E/Batch 与旧通用证明不作为现行实施目标，历史验收保留。领域原则不变，Data/Calendar/Provider 不变 |

#### 当前源码复核的具体结果

- [ExecutionClient hooks](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/clients/execution.rs#L107-L197)：retain_unresolved_submissions、requires_authoritative_fills、handles_order_venue、supports_order_status_query、provides_bulk_position_coverage、settles_contract_expirations 均存在。authoritative fills 不阻止 position-only synthetic。retain 由 [manager](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L2199-L2238) 自动登记。
- [Engine submission eligibility](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/engine/mod.rs#L2346-L2405)、[submit](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/engine/mod.rs#L2556-L2656)、[list](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/engine/mod.rs#L2658-L2810)、[cancel](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/execution/src/engine/mod.rs#L2895-L2912)：同步 submit Err -> Denied、成功后 dispatch 标记；list Err 会否决列表；cancel Err 仅日志。Core 现有重复保护不能代替跨进程身份耐久。
- [Startup](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/mod.rs#L927-L1075)：Ok(None) 只警告，Err 中止；callbacks drain/检查新增保护；unresolved positions 阻断启动。 [Startup gross gap](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L1689-L1810) 与 [runtime comparison](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L4006-L4050) 已核实；[runtime activity and coverage](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L3336-L3479) 仍存在；[no-ID repair](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/manager.rs#L4386-L4412) 已引入 source_client/OMS 解析，但净量比较缺口未消失（L4567 起）。
- [官方 Adapter 报告契约](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L1244-L1299)、[费用与 bounded history](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L1326-L1438) 作为当前标准接口优先依据。该文档的费用失败处理不授权 CTP 新费用计算政策。
- [OrderContext](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/execution/context.rs#L23-L92)、[ExecutionReportTask](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/clients/execution.rs#L60-L98) 仍存在，后者禁止 collection/finish 应用 execution events；[Portfolio::build_snapshot](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/portfolio/src/portfolio.rs#L968-L1005) 仍按账户汇总。
- [Cache add/flush](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/cache/mod.rs#L2805-L2853)、[普通 persistence error](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/cache/mod.rs#L8993-L9006)、[Redis insert](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/infrastructure/src/redis/cache.rs#L565-L579)、[SQL write_general](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/infrastructure/src/sql/cache.rs#L512-L516)、[flush 删除契约](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/cache/database.rs#L155-L166)。

终审另行明确：原生 RequestID/OrderRef 的唯一性以原生事实所需作用域为准，不能将本地 generation 代替柜台原始交易日/前置/会话，也不能要求不同 generation 永不重复数字；必须隔离旧代事件且不混淆 identity。交易日历/时段是计划规则，不代表柜台已结算或当下所有命令可接受；不新增交易时钟或 blanket cancel prohibition。保证金/结算/PnL、默认平仓优先级和手续费的未决门禁保持不变。

**R0 终审退出条件：** 当前 pin 的 R1 关键 source/event/emitter/official adapter 接口逐项复核、真实标准 fixture/test 清单（明确启动与账户输入、拒绝/未知/真实成交/取消、双 ABI/no production send）、文档基线一致，之后再进入 R1。R2–R5 的实际兼容性和生产门禁不提前宣布通过。此次仅静态审查与文档修订；未完整审计 472 个上游提交、未执行编译或新柜台测试、未修改生产代码。


### 13.13 最新 develop 复审及 R0 退出裁定（2026-12-10）

复审依据：GitHub develop HEAD `9e0595419fdf9287423d304f73a85bdd5369bb3a`，commit committer 时间 2026-12-09 10:02:08 UTC。实际工程 pin 仍为 `663695d39621a249858e2e05c64b1e2035d5b803`；[compare](https://github.com/nautechsystems/nautilus_trader/compare/663695d39621a249858e2e05c64b1e2035d5b803...9e0595419fdf9287423d304f73a85bdd5369bb3a) ahead 19 / behind 0。**最新源码审查基线不等于构建基线，不修改 Cargo.toml、Cargo.lock 或依赖。** 若后续用户要求升级，应先同步根工程及 semantic-probe 的统一 pin 与 lockfile 并运行兼容回归，不顺带升级 ctp2rs 或改动 Data。

#### 最新变化与裁定

- 88034776b：LiveExecutionClient::collect_report_or_inline 统一四种粒度报告的 worker 选择及 inline admission，reserve_report_task 防止同 client 重叠采集；worker 结束才取得 CollectedReport 的 finish。Core 同时封装 missing_order_query_clients 对覆盖/失败的判断，project_order_fills 先按 ts_event 排序并对 working Order 应用、去重，再交付标准事件。保留标准 ExecutionReportTask；无需 Adapter 复制通用 report worker、采集 admission、缺单调度或成交回放排序。CTP 原生查询串行、RequestID、pacing 和真实数据覆盖仍属 SDK 适配，不能与 Core report admission 混为一谈。默认 generate_mass_status 仍 try_join 且未 set_report_window，CTP 可薄组合粒度查询。
- 34c0259f3：新增 test_emitted_command_failure_resolves_only_matching_inflight_commands 验证 modify/cancel denied/rejected 精确按 causation_id 解析，新增 mapped hedge leg 归属测试及单边时间窗测试。CTP 直接使用 ExecutionEventEmitter::emit_order_cancel_denied/rejected 并传对应 command_id；不自建 Core 撤单命令状态机。保留必要 RequestID/ActionRef/原生目标对应关系。
- 50cd35e85：LiveNode config 校验 timeout_reconciliation deadline 溢出；37bf8838f：构造、启动及 dispatch/shutdown 重构。复用标准 node 生命周期与 timeout，不另设通用恢复时钟；SDK 自身超时/退役属于原生通信。
- aa327f4bb、f89d1fb9e 分别处理 Architect AX replacement ID 与 Lighter nonce supersession，属于各市场身份/协议差异，不能直接移植 CTP。
- 对当前 pin 与最新 HEAD 文件实际比较：ExecutionEngine、ExecutionEventEmitter、Portfolio、IB execution/core.rs 与 updates.rs、OKX execution.rs、Polymarket lifecycle.rs blob 相同；ExecutionClient trait、Order 状态实现、Cache mod.rs、live node/reconciliation.rs 文本去空白后相同。仅将此视为相关文件比较，不宣称全部上游代码无语义变化。已重新读取最新 Order transition 与 filled（Submitted/PendingCancel/Canceled 允许真实迟到成交）、emitter cancel、IB submit、OKX submit、LiveExecutionClient report collection、startup 与 gross 比较源码；原 §13/13.12 架构裁定继续成立。
- 最新 startup unresolved 仍对无 venue_position_id 的非全 Netting 仓位按单条报告比较 signed sum；runtime gross compare 仍要求同时 Long/Short。双向聚合缺口未消失；不能以最新 commit 自动宣称支持。保留 R3 的标准接口反例及明确失败边界。
- Cache add / flush_db 语义、账户级 PortfolioSnapshot、retain_unresolved_submissions、requires_authoritative_fills、settles_contract_expirations、OrderContext 及标准报告接口仍沿用 §13.12。无证据支持新增通用 OMS/recovery/ACK。费用未裁定，真实发送仍关闭。TA-01 的版本混淆已修正；TA-02 的实施条件明确如下，不再要求 R0 预先完成 R1 运行测试。

#### R1a 最小纵向实施及独立验收清单（适用于当前 pin；如升级先回归）

| 检验 | 通过条件 |
| --- | --- |
| 固定依赖 | 根工程/semantic-probe 同一 Nautilus rev；cargo --locked，分别 ctp 与 openctp；不混合 SDK feature |
| 受控启动 | 标准 LiveNode + 正常配置 reconciliation=true、generate_missing_orders=false，受控原生 fixture 的 AccountState 和完整真实 scope 报告，空账户可为空报告但必须来自成功 fixture 查询；种子非空账户用真实标准事件/持久化输入和相应报告；无直接改 Core 业务 Cache、无伪造空 mass；错误及覆盖未知明确失败 |
| 发送边界 | fixture transport/受控原生 SDK fixture 与真实生产前置隔离，验证生产门禁仍关闭；先登记必要原生关联；一条 standard SubmitOrder 对应一条 native insert；重复 command 无第二次 insert |
| 开仓/明确平仓 | SHFE 投机单腿 limit Day、明确 offset，真实已知费的 fixture trades；检查 Core Order、PositionId、数量、成交次数、费用及标准账户消费者；不要求先完成 R2 自动平仓算法 |
| 异步回报 | 确定未发/已发拒绝/未知三类，标准 Denied/Rejected/保留未决；先成交后委托、重复、累计超前、部分成交及迟到 trade；无虚构 fill；真实事实不被终态旧回报覆盖 |
| 撤单 | standard CancelOrder 经原生 action，确定本地拒绝与柜台拒绝使用对应 emitter 并保留 causation_id；成功 action 响应不等同 Canceled；部分成交后撤余/逆序、未知、迟到 error；不重复释放 |
| 查询 | 标准 query_order 与 generate_order_status_report 区分，order absence 与 error 不同；open/inflight filter、完整活跃覆盖、真实 bounded window、必需成交费用失败 Err；不使用未实现 trait 默认返回充数 |
| 回归与证据 | 现有 Data/Calendar/Provider baseline 不变；用户本地双 ABI 编译/测试，保留 native capture 与 Core 断言及命令结果；无实际运行不得标记通过 |

**最终复审结论：R0 静态架构和实施契约审查完成，可进入隔离的 R1a 编码与本地验证。** 不需要再次扩展文档设计；R1–R5 的运行门禁不因此关闭。当前构建依赖保持实际 pin；最新 HEAD 的研究用于确认设计方向而非自动批准升级。若发现真实反例，依上游优先原则最小调整。未执行新 Rust/SDK/真实柜台测试、未完整审计所有最新上游改动、未修改生产代码或用户未裁定政策。

最新源码：[report collection](https://github.com/nautechsystems/nautilus_trader/blob/9e0595419fdf9287423d304f73a85bdd5369bb3a/crates/live/src/execution/client.rs#L103-L211)、[missing-order coverage](https://github.com/nautechsystems/nautilus_trader/blob/9e0595419fdf9287423d304f73a85bdd5369bb3a/crates/live/src/execution/manager.rs#L2676-L2740)、[fill projection](https://github.com/nautechsystems/nautilus_trader/blob/9e0595419fdf9287423d304f73a85bdd5369bb3a/crates/live/src/execution/manager.rs#L4969-L5000)、[startup gross gap](https://github.com/nautechsystems/nautilus_trader/blob/9e0595419fdf9287423d304f73a85bdd5369bb3a/crates/live/src/execution/manager.rs#L1689-L1810)、[runtime gross](https://github.com/nautechsystems/nautilus_trader/blob/9e0595419fdf9287423d304f73a85bdd5369bb3a/crates/live/src/execution/manager.rs#L4025-L4069)、[startup](https://github.com/nautechsystems/nautilus_trader/blob/9e0595419fdf9287423d304f73a85bdd5369bb3a/crates/live/src/node/mod.rs#L933-L1084)、[Order transitions](https://github.com/nautechsystems/nautilus_trader/blob/9e0595419fdf9287423d304f73a85bdd5369bb3a/crates/model/src/orders/mod.rs#L242-L307)、[cancel emitter](https://github.com/nautechsystems/nautilus_trader/blob/9e0595419fdf9287423d304f73a85bdd5369bb3a/crates/live/src/execution/emitter.rs#L267-L305)、[IB submit](https://github.com/nautechsystems/nautilus_trader/blob/9e0595419fdf9287423d304f73a85bdd5369bb3a/crates/adapters/interactive_brokers/src/execution/core.rs#L1115-L1168)、[OKX submit](https://github.com/nautechsystems/nautilus_trader/blob/9e0595419fdf9287423d304f73a85bdd5369bb3a/crates/adapters/okx/src/execution.rs#L2420-L2474)。
