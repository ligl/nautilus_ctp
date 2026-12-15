# CTP ExchangeRules 详细设计草案

2026-12-13，基线 Adapter `a298ba8750a9135016837885c7fc49618361a712`、Nautilus `663695d39621a249858e2e05c64b1e2035d5b803`、CTP 6.7.13。依据 [领域研究 §§1–14](../architecture/exchange-rules-study.md)、[总规范 §13.7/13.9](../architecture/ctp-refactoring-implementation.md)、[Execution 重建设计](ctp-execution-core-rebuild.md) 与实际源码。以下是待审查的接口及迁移方案，不覆盖既有已批准契约，不表示编码、柜台或生产验收。普通单腿投机期货范围；预收、日终调整及费用修正不纳入。不改 Core、ctp2rs 或依赖。

## 1. 最小模块边界

候选 src/common/exchange_rules.rs（无 SDK feature 依赖），复用 common::enums::{CtpExchange, Offset}。ExchangeRules 是仅含 CtpExchange 的轻量 Copy 值，不是一个服务、每合约实例表、Actor、单例、六种 trait 或状态容器。必要时从已验证 InstrumentId 的市场属性构造；实际产品/合约的原生属性、费率和数量由调用者传入。不要维护与 CtpExchange 重复的市场身份枚举。公共使用面仍从 src/close.rs 开始，内部规则无需全量公开；如果下游确有直接计算需求再审查可见性。

| 模块 | 职责 |
|---|---|
| common/exchange_rules.rs | 纯规则及计算：合法分配、物理消耗、计费分配与金额；已知数量限制的应用 |
| close.rs | 公开账户作用域可平观察、CustomData、策略分配入口；委托调用共同分配算法 |
| ctp_api/trader/rates.rs | 原生字段解析、查询、账户/合约/日期绑定、原始费率及观测时间；不选择计费档位 |
| execution/inventory.rs | 唯一物理量及有效占用，应用规则返回的扣减，输出覆盖状态 |
| Execution 已有串行原生事实处理 owner | 当日计费额度、已有身份去重及覆盖；协调计算与交付，不建经济账本 |
| Provider / Core | 合约参考事实；标准逻辑持仓、订单、风险及 reconciliation。一个 Core order 一原生 order |

先前已批准的 close::allocate_close 并非待实现功能：src/close.rs:113–163 已有 SDK-independent 显式桶分配，ClosePriority 无默认值，逻辑/物理数量独立校验，返回 1–2 条腿。保留原公开签名及行为，把现有算法提取为同一私有纯函数供旧入口和新规则入口使用；不新增重复实现。保留 close::Offset 和 ClosePriority 的 import path（若移动定义则 re-export）。Data/Calendar/Provider 的无关接口不变。

## 2. 候选 Rust 接口

以下代码是设计签名，不是提交的 Rust 实现；Visibility 与类型具体位置在实现前核对消费方。Quantity 沿用 Nautilus 公共接口，内部计量用经验证的整手和 checked 算术；原生单笔数量 u32，累计额度 u64（不受单笔数量上限），金额 Decimal。

```rust
struct ExchangeRules {
    exchange: CtpExchange,
}

enum CloseCapacity {
    Dated { today: Quantity, yesterday: Quantity },
    Undated { total: Quantity },
}

struct PositionConsumption {
    today: u32,
    yesterday: u32,
}

enum CommissionAllocation {
    Open(u32),
    Close { ordinary: u32, today: u32 },
    UnallocatedClose(u32),
}

struct CommissionPlan {
    allocation: CommissionAllocation,
    quota_after: Option<u64>,
}

impl ExchangeRules {
    fn new(exchange: CtpExchange) -> Self;

    fn allocate_close(
        &self,
        request: Quantity,
        logical_available: Quantity,
        native_available: Option<CloseCapacity>,
        priority: Option<ClosePriority>,
    ) -> Result<Vec<(Offset, Quantity)>>;

    fn consume_position(
        &self,
        offset: Offset,
        qty: u32,
        today: u64,
        yesterday: u64,
    ) -> Result<PositionConsumption>;

    fn allocate_commission(
        &self,
        offset: Offset,
        qty: u32,
        quota_before: Option<u64>,
    ) -> Result<CommissionPlan>;

    fn calculate_commission(
        plan: &CommissionPlan,
        price: Decimal,
        multiplier: i32,
        rates: &CommissionRate,
    ) -> Result<Decimal>;
}
```

calculate_commission 是关联函数而非持有状态的计算器；计划已包含选中的计费档位，计算不再需要交易所、物理仓或原生会话。CommissionPlan 不是需要持久化的新账本，仅为一次纯计算结果；quota_after 在有额度模型的市场中表示已知新值或 unknown，非额度市场不使用该值。UnallocatedClose 是明确未知的档位分配而不是虚构的 ordinary 档；只在原生 Close 合法且实际费用两档等值时可算金额。无有效 offset、零数量等输入错误不能利用该分支绕过。若未来可证部分分配，优先复用现有类型而非增加泛用策略框架。

订单数量方法的契约为 validate_order_quantity(order_type, offset, qty, observed_limits[, proven_offset_limit])；当前 CtpOrderQuantityLimits::check_limit_quantity 已承担已观察 Limit 类型的检查。开平差异的原生表达和适用时点未证，不预建 offset 限制表、市场公告数据库或空的实现；等有实际参数及 Core consumer 再落实统一签名。合法历史成交绝不受当前报单限制反向校验。

## 3. 自动平仓及物理消耗

Dated 容量（SHFE/INE 候选）要求显式 priority，复用 TodayOnly/YesterdayOnly/TodayFirst/YesterdayFirst：严格优先、无默认、无静默缩量或换档、逻辑量与物理量均校验；不为低费用预设选择策略。返回与请求合计相等的非零腿。Undated 容量（其余四所候选）只接受普通 Close 语义，priority=None 表示无日期选择而非默认优先级，明确日期请求不能静默改写成普通 Close；调用方明确选择合法意图。市场与容量种类不匹配时返回错误。None 容量是未知，不是零；总量不足失败。规则输出仅计划，不负责下单、撤单、订单合并/拆分身份或并发占用。

物理消耗只作用在有效原生平仓：CloseToday -> (Q,0)；CloseYesterday -> (0,Q)；已证普通 Close 先昨 -> y=min(Y,Q),t=Q-y。检查 Q>0、t<=T、y<=Y、整手守恒、checked arithmetic。SHFE/INE 普通 Close 作为昨仓语义的支持按实证单独验证，不直接因 fee 等值就准入普通命令。Open 时增加对应方向今仓，沿用 inventory，无需包装恒等算法。买开/卖开分别增加多/空今仓；卖平/买平分别减少多/空仓。未证原生语义或基准未知 -> 局部投影不可确定；不能据此拒绝合法事实本身。

PhysicalInventory 当前 [PhysicalBucket;4]（src/execution/inventory.rs:23–145）只表达显式分桶。未来普通市场可按方向维护同一事实的 today、yesterday、总 reservation，显式市场保留两个 bucket 的 reservation。保持 reservation 定义（有效承诺，含未反映本地请求），不再额外扣 native Frozen；按订单实际覆盖变更释放。外部成交未必消耗本地订单预约；只有已归属且未被基准覆盖的实际平仓扣其对应 reservation；否则重建/失效受影响局部，不伪造关联。对显式模型 P_t>=R_t、P_y>=R_y；对总量模型 T+Y>=R。Open/close 原生事实有效、报告可表示、物理投影、费计算与新命令准入分开。

### 3.1 公共策略观察兼容性

目前 CloseInventory 只有 today/yesterday 两个 CloseBucket，CloseAvailability::available 返回 Option<(Quantity,Quantity)>。这个 API 不能真实表达只知道总 reservation 的普通市场；不能为了兼容把总冻结硬分给某桶或发布虚假可平今昨。现阶段保持已有公开合同，不在无 SDK 纯规则切片内改变序列化格式。普通市场集成切片中审查实际 Capitus/其他消费者，再选择以一个同源 enum 表示分桶/总量（候选 Dated {today: CloseBucket,yesterday: CloseBucket} / Undated {today: Quantity,yesterday: Quantity,reserved: Quantity}），统一派生 CloseCapacity；旧分桶访问对总量返回不可表示，而非猜测。任何 public struct 字段/CustomData JSON 变更必须明确迁移、旧记录兼容、DataType 及消费者测试；尚未选定公共 API 版本方案。不另发一套平仓行情、不扩展 Core Cache。

## 4. 手续费计算与额度

复用 rates.rs:34–75 的 RateTerms 以及 CommissionRate 的六费率值，不创建第二份收费表。候选将 SDK-independent RateTerms/CommissionRate 类型及未舍入 estimate 移到 common 内，原 serde 字段和值表示保持一致；from_sdk、BizType 和 scope 检查、receipt time 与 RateFacts::bound_contract 保留 SDK 查询边界。既有 fixture settlement_candidate 仍为隔离历史验证，不纳入 ExchangeRules 生产规则。RateFacts 提供适用只读费率及观测时间；调用方仍建立实际适用时间、合约乘数、账号、交易日等证据，不因提取类型降低门禁。费用计算不依赖 PhysicalInventory。

| 原生事实 | 计费分配（按已证能力） | 额度变化 |
|---|---|---|
| Open | Open(Q) | 额度市场 A'=A+Q；未知仍未知 |
| 显式 CloseToday | Close {ordinary:0,today:Q} | 显式市场不维护额度 |
| 显式 CloseYesterday | Close {ordinary:Q,today:0} | 同上 |
| 普通 Close，已证额度 | Close {ordinary:Q-min(A,Q),today:min(A,Q)} | A'=A-min(A,Q) |
| 普通 Close，分配无法确定 | UnallocatedClose(Q) | unknown，不推断为0 |

DCE/CZCE 已有单一外部柜台实证支持额度算法作为离线候选；CFFEX 公开规则转载为支持；GFEX 仍待证，不默认按额度或 ordinary 费率。显式平今/平昨出现在普通市场的原生成交中的语义须独立证明，不能仅由客户端发送标签推断额度消耗；未证分配不更新成假已知额度。明确可证的原生 Open 费用可独立于额度是否完整计算。只对有效、唯一、已覆盖事实推进额度；开仓/平仓不依赖费率等值与否。已知的数量状态应先提交给事实 owner，即使后续费用缺失或金额无法表达也不回滚真实成交；不允许把相同 Trade 再次推进。CommissionPlan 和 CommissionAllocation 仅内部使用：前者用于在费率计算失败时仍保留已证额度变化，后者避免把未知分配冒充已知普通档。不要另建 FeeEngine、FeeCalculator、RateProvider trait 或公开计算计划构造器。

计算阶段对非零档复用 checked Q*(P*M*r_money+r_volume)，两项有效且非负，精确 Decimal，不舍入；累计相加同样 checked。已知零有效，缺失不是零；零手档不要求其费率。UnallocatedClose 只有两档在实际成交价下每手原始金额相同（非仅舍入后相同）且两费率完整有效，才返回等值总额；仍保持未知分配。该数值独立性不授权原生交易或证明额度模型。Money::from_decimal_exact、CNY、实际时间验证及费率观察来源保持标准报告边界。Open、显式 close 的正常 fee 交付不得变为 None；未知情况不能造0，原始事实应可恢复。已提交历史费用不重算；预收/结算/退补费不实施。

## 5. 唯一状态更新点与恢复

本次核对 session.rs:394–400：有 Dispatch 时 observe_routed；无 Dispatch 时 ReportRoutes::deliver_live。dispatch.rs:946–1008 还有 recovered/held 处理；1425–1469 当前 local fill 先应用库存，后计算费及交付；routing.rs:464–545 external/held 有独立 witness 与费路径；reconciliation.rs:217–300 按请求窗口筛选及排序生成 reports。不能只在 local OrderFilled 或 report 发送时扣额度，否则漏外部成交、重放或 held 二次扣除；也不能让两条路各持一份额度。

目标为已有 Trader worker 的一次原生经济事实处理步骤（不是新增服务）：在已验证账户/合约/日/投保/方向、稳定 TradeId、正数量且归属/覆盖确认后、local/external/held 路径最终发事件前，复用已有 witness/去重判据确定唯一新成交；从同一额度取得 CommissionPlan，更新该键额度一次，更新可确定物理量，尝试确定费用，再走原标准交付路径。对 trade-before-order，已能证明经济身份/覆盖且顺序时即处理额度并保留已算 fee/计划供后续关联，不能按 Order 到达次序重排交易经济顺序；若不能证明，局部额度 unknown，保留事实。现有两路径分散 witness 的精确归并点需实现切片验证；不以新增第三份去重/订单账本掩盖。明确区分已观察、已应用投影、已入队、Core 已应用，投影更新与交付失败不得互相伪装。现有两处批量 drain 风险：TraderSession::take_private_events（trader.rs:1351–1359）先 take_private，再 map scope/collect Result，单行错误可使整个批次不可返回；session.rs:394–400 逐条处理使用 ?，中途失败可能丢余下事件。必须在接入新额度之前闭合事实保留/错误隔离与恢复契约，禁止仅将 None 改 Err 后停止 worker。未知费用是合法事实的经济表达限制，不应和原生身份冲突等协议错误采用完全相同的处理；未经验证不改变当前安全门禁。不能要求独立仓位报告通过费用前置检查。

额度键：已有 worker 的账户/交易日边界内按 InstrumentId 与被影响方向（目前仅 speculation）保存 u64/unknown；未来支持其他投保属性时必须独立键。当前日额度的生命周期由 TradingDay 和有效覆盖决定，撤单、无活动单、逻辑净仓归零不能重置额度；未覆盖合约的缺行不等于初始0。对已证先昨消耗+额度计费、无其他调整事件的同一物理键，可归纳证明 0<=A<=T（T为实际今仓），故完整覆盖且物理今仓确证为0时当前额度必为0；可用作后续恢复起点，不必无条件从交易日开始重放，也不要求额外保存已知零值（仍需保留作用域覆盖语义）。不能由未知库存、Core 净仓或任意快照推导；不恢复此前每笔费用，不推广到未证市场或其他 Offset。若基准真实已知 A，后续仅需完整有序且未重复的成交。可以先通过完整原生当日序列重建临时 projection，再原子安装已证基准。Query fill report 的范围过滤不允许截断用于恢复额度的历史前缀；覆盖、排序、query/private 交接及重复身份必须独立证实。局部顺序无歧义判据见研究 §13.3；排序不可由 arbitrary TradeID 代替。SequenceNo 如保留，需验证 query/private 语义及去重比较，不作为新 identity 或 watermark。已入 Core 的原 fee 用于报告，原始 trade 仍参与一次历史额度重放，不重算原 fee。查询不应每笔刷新或改变 active owner 的状态；对账选择窗口不等于完整额度基准。当前不可证明覆盖时限制相应费用和命令能力，不设计全账户原子水位或 durable cursor。

## 6. 实施顺序与最小测试

| 切片 | 目标 | 验收范围 |
|---|---|---|
| ER1 | 提取 SDK-independent 纯计算，复用 Offset、RateTerms 和已有 close 分配 | 无 SDK 既有 close 测试不变；零/未知、整手、逻辑与物理不足、显式两腿、普通总量候选；不变原公开 API |
| ER2 | 纯计费和扣仓规则 | DCE/CZCE 参考原始数据固定夹具：三次 Close、跨额度单笔 Close2、方向隔离；已知等价、不同档未知、零手、混合按额按手、overflow；已知 SHFE 显式费路径不变 |
| ER3 | 单一事实 owner 与费率绑定接入 | local/external/held/query/原已入账 replay；部分成交、撤单、发送失败、重复与冲突、同日恢复、跨日、无费用原生事实保留、无新经济账本；双 SDK 离线 |
| ER4 | 普通市场物理可平与真实规则覆盖 | 原生总量与订单 leaves 校验、并发、开/平数量限制、GFEX 分配、排序和覆盖；明确 public consumer 迁移及多腿非原子性 |

ER1/ER2 可先验证纯函数，不以全六所原生证据为前提；fixture 证明算法表达/回归而不是生产支持。ER3/ER4 只有在对应原生证据和真实 Core 消费者验证成立后才扩大能力。ER1/ER2 优先复用现有测试及输入输出，不在无 SDK 切片提前加入所有市场的 production rule selection、未使用公共方法或空壳接口。保留现有受限 profile、reported account、无 SDK/ctp/openctp 的 feature 约束。未选择平仓默认优先级；无意改变原 §13.9 费用契约。用户确认设计后开始编码，最终使用原工程 cargo --locked / 双 SDK / bash test.sh --full 离线测试；本轮仅设计与源码审查，无编译或实盘测试。

## 7. 整体复审及收敛（2026-12-13）

复审基线 0518d7d，对照 AGENTS.md、总规范 §13.7/13.9 及 R2 已批准契约、close.rs、rates.rs、session.rs、dispatch.rs、routing.rs、reconciliation.rs。结论如下：

- 保留仅含 CtpExchange 的 ExchangeRules 值类型、common 内部模块；不再添加 per-exchange trait、全局注册表、独立状态服务或同义规则枚举。若最终所有方法仅需 exchange 选择且直接 enum 方法更简洁，可在实现审查时等价收敛，不能额外制造多层包装。SDK-independent 只表示纯计算无 SDK 依赖，非已实现 Backtest execution adapter。
- 现有 ClosePriority 与 CloseCapacity 已足够表达规则输入；Option<ClosePriority> 的组合由入口校验，无需另造 CloseIntent。close::allocate_close 旧契约不要求市场参数，仍只支持显式日期桶；抽取其内部算法，而非在旧入口假装某交易所。普通总量入口仅在实际 consumer 需要时公开。对照 Capitus develop `3777e0e222e8d7410019f9aab9749db76211fe57` 的 workspace、node、strategy Cargo.toml，目前未直接依赖 nautilus_ctp；不因潜在回测用途提前修改公共 CloseInventory/CustomData 或 Capitus。未做全源消费者检索，第三方使用仍未知。
- CommissionPlan 的两步计算有实质必要性：先确定数量状态的独立变化，再尝试金额；无需第三个手续费组件。Option<u64> 在已选额度市场表示 Known/Unknown，显式市场忽略，不将 None 解读为0；如实际 owner 发现不同适用性混淆，再考虑类型增强。CommissionAllocation 构造内部封装，保证正数量与分配守恒；没有足够证据选择具体档位时仅允许原始金额等价路径，不能以市场候选规则绕开已有 report 条件。SHFE/INE 普通 Close 的命令、原生扣仓及直接普通档三者分别验证，保持已有等价费率报告范围，不擅自扩大。
- 不另造六费率 DTO。RateTerms 现有 Serialize（Decimal 转字符串）与计算复用；若迁至 common，SDK 原始转换和业务类型验证继续留在 rates.rs；避免把 ctp2rs 依赖泄漏入 common。MarginRate 共用 RateTerms；保持 observed schema、scope、timestamp、现有隔离 settlement_candidate 测试。对历史入账、明确 fee oracle 与新估算分流不改变；新纯函数无须包含日、账户、Core ID，边界调用者检查。
- 数量计算接口保持一处：Quantity 是公开单位，内部 u32 单笔、u64 聚合仅在受控转换后使用。不存在为所有场景统一成浮点的理由。报单数量限制先使用现有 CtpOrderQuantityLimits；公告差异是待证的命令规则，不为一个未来字段建立策略框架。费用舍入按原有 Money 表示边界，不新增自行量化、截断或虚假零。
- 额度恢复补充：在适用的先昨消耗模型，Open Q 使 A/T 都加 Q，Close Q 使 A'=max(A-Q,0)，T'=T-max(Q-Y,0)，由 A<=T 和 Y>=0 推出 A'<=T'（在有效 Q<=T+Y 下）。所以物理今仓确证为0是当前额度为0的充分条件，与缺行/未知不同；即便昨仓仍在也成立。只在可信基准与后续覆盖成立时省略更早成交重放；历史报告仍须使用原费用或可证历史事实。该不变量用于验证和必要恢复，不让费用计算依赖 inventory，不引入区间或额外账本。
- 实施顺序细化：ER1 提取现有代码且不扩大行为；ER2 先无 SDK 纯计算与固定外部样本测试（不默认接入未证市场）；ER3a 先消除既有批次/未关联事实丢失风险、验证重复及覆盖，不为额外状态先扩展 admission；ER3b 才接入唯一额度更新点及统一 fee 计算；ER4 按实际原生证据和 Core consumer 扩展。query/mass report 的临时重建与 worker 增量状态区分，不在每次独立查询改变活跃额度。

设计复审结束，当前可进入 ER1/ER2 的有界纯计算实现；剩余分支为明确的能力门禁，不再重复领域研究。ER3 的确切 witness 归并及 ER4 的公开观察迁移尚未冻结，不阻塞前两切片。无 SDK 测试之外仍需用户本机完整离线回归；本次未编码、未编译、未联系柜台、未改变生产权限。保留已确认的手续费研究范围和 R2 无默认优先级。

## 8. ER1/ER2 有界实现

ER1/ER2 已编码：common/exchange_rules.rs 提取原有分桶平仓算法及 RateTerms::estimate；close.rs 旧入口/序列化不变；rates.rs 复用同一金额计算与 CommissionAllocation，原 observed-offset 规则仍为 generic Close 两档实际每手等价才可估算，显式档和隔离结算候选行为不变。CommissionRate 的原生 BizType 与作用域仍留在 rates.rs，不复制六费率 DTO。ER2 的 ExchangeRules/CloseCapacity/PositionConsumption/CommissionPlan 目前仅编入测试，以避免未使用的生产接口或提前启用未经实证的市场模型；ER3 实际消费者接入时解除相应 cfg(test) 并审查最终签名。固定参考截面缩减测试覆盖 DCE/CZCE 连续平仓、单笔混合量、方向隔离；另覆盖等价费用、unknown/zero、整手和物理限制、非负、溢出及小状态穷举 A<=T。未改动态状态、Provider、Core、SDK、公开 CustomData、权限或依赖。Rust 测试尚待 owner 本地执行，不宣称通过。ER3a 先处理原生事实保留/去重/失败边界，不抢先接入额度。

## 9. ER3a 第一切片：原生交付失败边界

统一 TraderEvents::consume_private 代替生产 take_private + collect/for 循环：正常 worker、资金查询、四流查询及 pacing 内私有事件使用同一前缀退休契约。scope 或下游 consumer 返回 Err 时，仅已成功接受的前缀移除，失败项和未处理后缀仍在原有 bounded session-local buffer，session validity 立即失效，不重试可能已经产生部分副作用的事件。原生 Trade-before-Order 的本地 held 批次同样仅退休成功前缀；外部 held 路径原先已逐条移除成功项，保持不变。未增加任何新账本、序号或持久化机制。

这里的接受是当前下游处理成功（可能只是暂存 held 或事件入队），不是 Core 应用确认。失败会沿现有 generation 退休/标准 reconciliation 契约停止执行；原始 session-local buffer 在 SDK release 后随 generation 销毁，不能保证跨进程保留、远端历史完整性或恢复成功。不在错误后继续按不明顺序推进库存/额度，也不重送已可能交付的 fill。新增三个离线测试覆盖首/中/末行消费失败、scope 冲突与后续有效事件保留、pacing 失败不发送下一请求；原成功 pacing 测试改用新接口。尚未编译执行。ER3a 仍需闭合未知费用的合法事实表达及 query/reconciliation 恢复证据、统一已有 witness 的经济更新点；本切片不宣称全部解决或扩大生产准入。

### 9.1 统一原生成交基础验证（ER3a 第二切片）

复用 reconciliation::ValidatedTrade，增加唯一 validated_trade 构造及 trade_id 编码辅助。local trade_fact、external deliver_trade 与 independent_fill_reports 共用合约、原生身份、方向、offset、数量、价格、时间和当前已支持投保范围的检查。保留各自 native order 关联、当前登录日、查询过滤、历史费优先、交付去重及 Core 报告条件；未把有效原生事实的表达能力扩展到当前不支持的 scope，也不把该构造误称为全市场事实合法性判断。重复 report 仍先以原 witness 检查冲突并禁止重新计费。新增 focused test 验证基础事实与费用/订单归属无关及异常输入。

OrderFilled 可表达未知费用而 FillReport 必须 Money；当前隔离本地异常仍保留 None 和 exposure gate，正常已证费用路径不变；报告路径无可证费用仍返回 Err，经 §9 退休当前 generation，不虚构零或用 typed event 伪装 report。不能仅靠共享构造就推进额度：当前 local held、external held、query recovery 的经济覆盖和时序仍未统一。ER3a 第二切片仅消除重复验证，不建立第三个 witness 表，不宣称未知费用可恢复、全部事实跨进程保留或唯一经济更新点已完成。未执行 Rust 测试。

### 9.2 本地延迟关联的首次费用观测

本地 held 记录携带原生成交、首次接收时间与不可变 CommissionObservation（可知 Money / unknown、来源、费率观察时间）；从已知合约定义及原生 Offset 计算，不通过 OrderRef 推断唯一订单。直接关联与 held 首次观测复用 DispatchProfile::observe_commission；后续订单关联验证真实原生条款，释放已观测值，不按关联时间重新计价。原有外部 held 已保存 Money，不改变其报告语义。已存在 held 事实的重复回调不再触发交付，保留冲突检查；直接隔离 observe 也不重复入 held。仍由既有订单路径交付并维护物理量，不提前改变 reservation 或让 pending observation 产生虚假 Core 订单；held 时现行命令门禁保持。全部运行时原生 TradeID 构造迁移至共享 helper。新增聚焦测试通过变更隔离 fee oracle 验证 held 去重及首次费用不重算；尚未编译执行。

这一步为未来在首次接收时推进额度提供接入点，但尚未接入动态 quota。当前 fixture 静态费率/独立 oracle 不证明原生 private stream 的经济顺序；完整 query/private 基准、同秒排序及正常 report 未知费用仍有限制。不得因为 held 已保存 fee 就宣称完成统一经济事实 owner。继续用标准 reconciliation，未新增独立经济账本或扩大准入。

## 10. ER3b 第一切片：额度恢复及费率绑定

实现纯计算 recover_quota（当前仅离线候选）：调用方提供同一作用域已证初始额度及完整唯一成交的有序组 (opened,closed)。已证单笔顺序可表示为一项为0的组；同秒内部顺序不明时按 §13.3 的上下界传播，末端收敛才给出 Some，否则 None。未知起点不假装0，GFEX/显式市场不使用此模型，不把历史每笔费用等同最终额度。已知零物理今仓可以在适用规则和可信覆盖成立时作为初始0，但当前运行时不自动推导。两个纯函数测试覆盖相同总量不同顺序、歧义后收敛、未知/溢出以及恢复后混合费用不可计算仍可推进额度。

RateFacts::estimate_commission 委托给内部 estimate_allocation，后者使用唯一绑定合约的六费率、乘数、日期与观测时间计算一个金额；正常 observed-offset 交付仍使用原映射（generic Close 两档不等仍失败）。新增测试检查已提供分配时单笔混合金额、错误合约/日期/乘数及原 generic Close 门禁。不把候选规则用于当前已存在的报告或改写已入账手续费。

证据获取：现有 ctp-capture 在 native diagnostics 时已经采集 Trade.SequenceNo。扩展 extract-ctp-6713-evidence.py，保留选定脱敏截面的 SequenceNo/TradeSource 与 BrokerOrderSeq alias；对所有 inventory hash 验证成功的 run 统计 query/private 各自正序号覆盖和同秒同合约/投保/被影响方向的混合开平候选组。跨连接不合并；不将正序号互异当作因果顺序证明，不做覆盖断言或新 identity，不暴露原交易/账户号。缺字段仍未知；只使用本机已有记录。当前 SDK QUICK、四流非原子覆盖与 query/private 交接没有证实额度基准，禁止向生产路径接入 known quota 或另建补偿账本。ER3b 的动态 owner 接入仍需证据或独立已证 fixture，不宣称完成。Rust 与实际本机采集数据均未验证，不改变生产准入。

### 10.1 ER3b report-route integration (bounded fixture)

Native command admission is presently SHFE-only. The existing ReportRoutes generation owner now holds only certified current quota values, keyed by instrument, business day and affected held side (account and speculative scope are already bound). No second trade index or economic ledger. All real activations start with an empty quota map; absence is unknown, not zero. A controlled test can directly supply a verified initial basis and complete ordered callbacks. First valid report-route observation takes a known quota, calculates one allocation and binds it to the existing RateFacts; pending/covered duplicate paths do not recalculate or advance. The next known quota is installed only after the fact is retained by the existing held witness or the standard fill is enqueued. If fee calculation or delivery fails, the taken value is no longer certified; the current worker's private consumer retains the raw failure and retires the generation. This is deliberately not a recovery or Core-application acknowledgement. Explicit dated offsets in quota markets abandon the known basis and preserve existing observed-offset report behavior. The independent query path remains observed-offset-only; it has no certified chronological basis and cannot mutate this runtime map.

Added focused test using DCE synthetic definition, separate long/short zero bases, opening 2 then closing 3 (2 today + 1 ordinary => 13 CNY), held duplicates, reverse order association, replay after delivery, and failure invalidating the basis. This test proves neither actual broker ordering nor coverage; no real seed or changed command permission, no simulation of precharge/settlement. Future expansion of native commands beyond SHFE must first bring the same quota owner into those local paths, not duplicate the map. Production initialization/ordered stream validation and all-market coverage remain blocked by missing evidence; do not treat fixture initialization as a configuration option. Rust tests not compiled/run in this session.

## 11. ER4 — physical inventory representation

Replaced flat four-bucket storage with one PhysicalPosition per held direction, retaining the exact two dated buckets in the existing SHFE production path. PhysicalInventory::mutate checks and commits a complete direction change once, so failure cannot partially change quantity/reservation. Candidate Undated {today,yesterday,reserved} uses a single covered total close reservation and the shared ExchangeRules position consumption, with a synthetic baseline requiring frozen == covered working leaves and frozen <= today+yesterday. This variant is compiled only in unit tests; native freeze mapping, ordinary-market command admission and public observation migration remain unverified. No independent second inventory, no arbitrary dated allocation. Existing CloseInventory/CloseAvailability/CustomData and strategy API remain unchanged. Added a concrete scope correction: recovered non-SHFE order definitions no longer cause dated-zero inventory publication or implicit zero bucket access; only the current SHFE covered projection may default absent buckets to zero. Dated baselines remain SHFE-only. No change to native position reports or broker facts.

Tests: total availability with mixed holdings, two commitments, cross-bucket consumption, failed mutation preservation, partial fill and release, direction isolation, incompatible offsets, mismatch/overflow, and unsupported market no fabricated zero. Synthetic assumptions are not native evidence; do not interpret the shared aggregate reservation as permission to consume another order's reservation. Existing serialized caller must establish ownership and exactly-once coverage. Prior external and historical report paths unchanged. No runtime ordinary-market baseline or public payload schema introduced; future activation requires real native freeze/working order evidence, supported ordinary commands and compatible strategy consumer migration. Open/close-dependent instrument limits and GFEX fee model remain evidence-blocked. Rust compile/test not executed here.

## 12. 全六所目标范围与临时验证边界（2026-12-13，用户明确）

SHFE 是当前受控 native command 验证样本，不是 CTP adapter 的领域边界。目标覆盖 SHFE、INE、DCE、CZCE、CFFEX、GFEX；设计、规则分类、原生身份/编码、回报语义、库存、手续费和恢复须按六所统一检查。不能将未验收等同于不属于领域。所有适用普通单腿投机合约使用同一 Nautilus Venue=CTP；真实交易所仍为 Instrument 的 native route 属性。

| 市场 | canonical close command | 持仓与 reservation 目标 | 手续费目标/证据边界 |
|---|---|---|---|
| SHFE | CloseToday/CloseYesterday | dated / 每桶占用 | 显式档；原生冻结已有窄范围实证 |
| INE | CloseToday/CloseYesterday | dated / 每桶占用 | 显式档；不可把 SHFE 冻结实证直接声称为 INE 验收 |
| DCE | Close | ordinary / 方向总量占用 | quota，外部混合计费样本已复核；目标柜台覆盖待证 |
| CZCE | Close | ordinary / 方向总量占用 | quota，同上；其他 hedge/SpecFirst 不在普通投机范围 |
| CFFEX | Close | ordinary / 方向总量占用 | quota 候选，官方原文/柜台证据未闭合 |
| GFEX | Close | ordinary / 方向总量占用 | 不同档匹配待证；不擅自按普通费率或复制 DCE |

此表定义 adapter 选择的 canonical command offsets，不否定交易所可能接受其他原生 offset 拼写；未知/未证原生事实不静默改写为 canonical 命令。命令意图与历史报告独立。Open 六所都可表达；普通 Close 必须 reduce_only 且与逻辑 PositionId 一致，显式今昨同样受约束。共享 ExchangeRules::accepts_order_offset 用于 SubmitIntent 与 wire encoding。实际 SDK insert/cancel 编码取 InstrumentId 中的真实市场与调用方已验证 RawSymbol（CZCE 示例 MA2701 -> MA701），不能硬编码 SHFE。原生回报匹配支持普通 Close 的 SDK flag 1。跨市场相同品种代码不会合并。

实际实现：移除纯 intent 和 SDK request encoder 中的 SHFE-only 域限制，六所统一命令结构检查及双方向/四档组合与撤单 wire tests；单一 isolated dispatch profile 的实际 send 和 working-local recovery 门禁仍明确保留在消费者边界，未授权或未验证其他市场不发单，标准 read-only report 路径不新增门禁。旧 SHFE-only wire 负例改为非 CTP identity；原 SHFE generic Close 负例保留。此变更没有自动开启生产交易。剩余执行计划不能再以 SHFE 为默认：先把 public CloseAvailability 做同源 dated/total 表达与兼容迁移，再将原生冻结解析按 scope/capability 核实后接入两种库存状态；按六所逐一完成实际 native limits、命令/回报、混合 fee、序列/恢复、Core consumer 及两 SDK 离线测试。现有 test-only ordinary 状态、真实 quota 初始基准、GFEX fee 与开平不同限制仍未完成，不以合成 fixture 或规则表冒充验收。没有运行 SDK 或 Rust 测试。

## 13. 六所统一可平量及原生投影

CloseInventory 改为 instrument_id/side + ClosePosition（Dated 两个 CloseBucket，Undated 两个 gross Quantity 和单一 reserved）。Serde untagged/flatten 保留原 dated JSON 的 today/yesterday 字段；普通总量使用 today_quantity/yesterday_quantity/reserved，不伪造旧格式。CloseAvailability 的 DataType、账户作用域、订阅及 Cache 机制不变；新 capacity() 返回 Dated/Undated 或 unknown；旧 available() 只返回可表达的分桶量。公开 Rust struct 字段迁移为 position；旧源码直接访问 today/yesterday 的消费者使用 dated_buckets()，不是源码完全兼容变更。旧 allocate_close 仍保留，新增 allocate_close_for_market 使用统一 market/priority/capacity 校验，所有六所均无 SDK 可计算分配。没有第二种消息类型或库存账本。

PhysicalInventory 接入两种运行时表示及 available(offset)，按已有覆盖证据建立方向状态。非 SHFE 缺行不构造已知零，重建丢失的已发布 contract scope 发布 None。原生 project_close_rows 使用六所相同位置/订单作用域与有效 leaves 核对：SHFE/INE 逐桶；其他四所单方向合计 Position、TodayPosition、Position-TodayPosition 与总有效 Close leaves；双向和重复行分别验证，不把总占用拆到日期。普通总冻结与有效 working leaves 一致才建立增量基准；同向冻结非零仅保持已有 SHFE 窄实证豁免，其他市场拒绝未知组合。未映射零行不建立基准。物理普通先昨候选与计费 quota 模型分离，GFEX 物理扣仓不再依赖 GFEX fee 能力。实际 native submit/cancel/recovery 仍受 §12 的隔离门禁；六所合成原生字段 cross-check 不等同真实柜台证据，不因此开启非 SHFE 交易或声称所有冻结组合已确认。标准仓位报告独立，现有全账户库存投影失败范围仍待进一步按 scope 收敛。

新增六所 public capacity、分配、JSON/CustomData round-trip 与六所 native position/working-order 投影、部分成交及释放测试；已有 SHFE consumer 和测试迁移到新字段接口。未运行 Rust 或柜台测试。实际普通市场 freeze、原生覆盖、GFEX 费用、offset 数量限制仍为独立验证任务。

## 14. 六所统一执行中的费率所有权与交付路径

实际发现：connect bootstrap 把 AccountProjection.rate_facts 通过 take 移入 Dispatch 后，TraderWorker.report_rates 变成 None；同时 Dispatch 的非本地成交路由只提供隔离 oracle，不提供 observed rates，独立查询和外部成交无法复用已取得费率。现改为一份 Arc<RateFacts> 只读事实，由 Dispatch、worker/report query 共用；非本地新私有成交进入原有 ReportRoutes 时带同一 rate 引用，已知原始费用（隔离 oracle）优先，缺原始费用时才按严格早于成交的费率观察及 exact Money 表达估算，通用 Close 仍需有证额度或实际金额等价。延迟订单关联与重复回报使用已保存金额，不重计。未知/无效费用不冒充零；原 terminal historical recovery 仍要求原费用而不从当前费率猜测。隔离 settlement cents 不推广到外部报告；生产工厂/原生 send gate 不改变。账户重连仅限未开通命令/报告 owner 的只读状态，原有逻辑为新 generation 取新 rate facts，无旧代 Arc 复用。

新增六所同一标准 external FillReport 路径的合成测试（开仓费、过晚费率、held/replay 保持及原费用优先），验证不依赖 SHFE 本地订单。该测试直接调用隔离路由，不等同 worker 失效后重试授权或实际 Core application。Rust 未编译执行。仍待证：真实六所初始/增量 quota coverage、按实际市场规则的冻结及 offset 量限制、非 SHFE native dispatch 和恢复、真实 LiveNode 全生命周期。当前未解除隔离发送限制或改变历史费用。

## 15. 终态订单迟到私有成交的费用证据

复审 e0b8b14：Dispatch::observe_routed 对终态本地订单的新 Trade 走 deliver_recovered_trade；原实现将 live_rates 固定为 None，导致与普通外部私有成交的已批准费率门禁不一致。此路径是运行中收到的私有事实，不等同于独立历史查询。统一传递既有 RateFacts 引用，保留 original fee 优先、合约/交易日/乘数约束及成交秒严格晚于费率观测的要求。已存在 held/已交付 witness 不重新计算；缺少充分费用证据仍失败，保持现有 generation 退休与库存失效边界。历史 query 不变，不启用隔离 settlement 估算作为 fallback。无新的市场报单权限或真实额度基准。增加六所相同终态订单/迟到成交合成测试：过晚费率拒绝、已证早期费率生成标准 FillReport、重复抑制；原原始费用测试保留。未编译执行，不宣称已完成六所实际生命周期验证。

## 16. 数量限制的 Offset 维度与 Core 边界（2026-12-13）

新证据：[广期所公告〔2026〕80号原文链接](https://www.gfex.com.cn/gfex/tzts/202612/1eda07364d79425ab1a7ad0589bc75b0.shtml)（官网抓取未成功；[中信期货完整转载](https://www.citicsf.com/e-futures/content/000509/827430) 与 [东方财富交易所来源转载](https://finance.eastmoney.com/a/202612103952330844.html) 交叉核对）2026-12-10：PS2712 最小开/平分别5/1，LC2712 2/1。[郑商所2026年第137号公告管理办法转载](https://www.guosenqh.com.cn/article/128559/index.html) 亦区分开平最小和最大下单量。以上证明 Offset 维度不能省略，并非证明 SDK 的 MinLimitOrderVolume 等字段究竟对应哪个 Offset，且不作为当前合约全量规则数据库。

修复 common/parse.rs：保留四个 raw 字段与原有冲突校验，不再仅凭 limit/market 同值自动写 Core 通用 min/max。保留 host 独立设置的通用 bounds、价格/整手/正数/native i32 等不变量。SubmitIntent 对六所只检查已明确的 generic bounds 及 raw metadata 形状；旧 isolated native prepare 仍比较原 raw bounds，确保当前实际验证门禁不放宽。当前未实现可信的每合约、订单类型、Offset、有效时间数量规则来源，不能声称一手开仓/平仓已被柜台允许。后续真正六所命令准入应消费适用的 per-offset 证据（如已核实柜台返回或有效公告），不硬编码本节历史数值、维护平行全市场政策数据库或把缺证据当零。单日开仓限额是另一约束，未实现。

旧版缓存定义可能已经含有从 raw 字段错误提升的通用 bounds；不猜测或自动清除 host 设置，使用标准合约加载流程从原始事实重新构建新定义，保留 Core 历史。Provider 单元、native fixture、六所意图及 host bound/recovery 测试已迁移，尚未编译执行。无新真实报撤单权限。

## 17. 当前日额度基准与连续性证据（2026-12-13）

复审两条真实启动路径：TraderSession execution_coverage 的零 activity_revision、public read-only mass 的三流 revision barrier、validate_order_trade_rows 的逐委托累计成交一致性、Core 已知历史全覆盖检查，以及 ReportRoutes 的 activate 锁交接，均提供有用但不同的局部证据。QUICK 不重播登录前私有历史；bIsLast 只证明本次请求响应终止；本地 revision 不证明远端三流原子截面或后续 economic stream 顺序。禁止据此直接将 day-start=0 回放的结果、物理今仓=0 或缺行当成当前运行时已证基准。已有 recover_quota、物理 A<=T 和同秒组界限只在对应计费模型与覆盖成立时使用；SHFE/INE 无需额度，DCE/CZCE/CFFEX 候选，GFEX 模型待证。

修复实际的 repeat mass 连续性检查：之前只检查返回的行是否与已有 witness 冲突，遗漏已知原生订单/成交不报错。现在账户全量 repeat snapshot 核对已保留的订单、已交付成交、held 成交全部出现且身份唯一；保留原 terminal/cancel witness 检查。缺失、重复或冲突使 snapshot 拒绝并清除本代次已证额度；新出现的 query trade（即使后续可通过标准 Core reconciliation 交付）不补做私有增量更新，也清除额度。held exact replay 不重复应用。保守清除当前账户代次所有额度，避免给无充分时序证据的其他 scope 留下虚假连续性；不清除原始 witness，不改已交付费用，不改变标准报告归属。不保证发现所有静默丢包/未知历史。已有受控 DCE fixture 扩充完整重查、遗漏订单/成交、新发现成交、held 重查不重算测试；真实 quota 仍未初始化。

利用既有 owner-local extract-ctp-6713-evidence.py 增加 aggregate quota_recovery_candidates_by_run。每连接仅接受一个成功 login、每类唯一成功 query 请求，终止及 payload 正常，观测到的三流 response 区间无私有更新/断线，账户/日/投保 scope 一致，trade/order identity 唯一、每委托 cumulative fills 与 trade 数量匹配。普通额度候选按交易所、合约、交易日、被影响方向及 civil second 分组，计算条件 day-start 0 的上下界并与明确的 TodayPosition 比较；缺行不置零，GFEX 不使用该费模型。只输出计数，不输出原始订单、成交、账户、价格或具体 quota。该筛选不能确认查询请求实际覆盖全日或无远端竞态，不允许作为生产种子。新增合成自检覆盖同秒歧义、零今仓条件收敛、缺行/不完整累计、脱敏。以现有本机 inventory/hash 和已保存 captures 执行即可，无需连接柜台。实际普通市场样本缺失时，需要有授权的判别性证据，而不是继续重复纯算法设计。Rust 和本机数据测试未执行；不扩大原生报撤权限。


### 17.1 Owner-local quota evidence intake (2026-12-13)

Owner supplied the aggregate ctp-6713-quota-evidence.json after reporting extractor self-test PASS. Exactly three run entries / three connections, two locally cross-checked and one unusable; all market dictionaries contain model labels only, no candidate scope counts for DCE/CZCE/CFFEX. GFEX remains model-unproven; SHFE/INE require no dynamic quota. All entries report remote coverage and handoff UNPROVEN and seed NONE (the diagnostic never certifies these). No formula contradiction is observed, but no quota computation on real eligible scopes has been validated. The aggregate does not explain the rejected connection or establish absence of trades in the underlying captures. Earlier owner-local inventory covered a different/larger set; do not infer why only three runs entered this extract. Disposition: EVIDENCE_INSUFFICIENT, not PASS or FAIL for real quota recovery. No native gate expansion or new runtime seed. Move to consolidated offline compile/regression before further experiments; do not repeat the same extraction unless new eligible captures or a changed capture root are identified. Any actual simulated order experiment requires separate explicit authorization. No raw account, trade IDs, rates or private capture data added to repository.


## 18. 查询报告复用首次私有成交费用（2026-12-13）

当前查询费用路径此前只读取 Core 已入账 OrderFilled 或重新使用 rate facts。私有流已记录 held/已入队 FillReport 而 Core 尚未应用时，查询可能拒绝已知费用（新 rate 观察晚于成交），或者为混合额度成交重新按原生 Offset 计算。费用不可重定价，Core 应用 ACK 与原生观察是不同事实。

本轮在 ReportRoutes 现有 witness 上提供只读 query_commission：限定 generation、无 route fault、完整 native TradeSnapshot 和 venue identity 相等，已交付 report 还检查 account。held 范围继承单账户代次绑定。independent_fill_reports 在 scope/time/identity/native validation 后取得首次费用，并继续执行原有 Core 归属、订单条件及数量检查；Core 已有成交保持其原始 commission，若与 witness 矛盾拒绝报告，不修改任何历史；新报告优先复用 witness，再走原有严格 rate 估算。granular fill query 与 public mass 均接入，startup isolated 路径不变。读取不建立 quota、不改变 held 状态、不宣称 Core 已应用、不抑制后续私有回报、不扩大外部 close 或实际 SDK 报单范围。六所外部私有成交合成测试增加 held/已交付但未入账的查询重用、缺失或晚到 rate、冲突及 generation 检查。尚未执行本机 Rust 测试。

边界：仅覆盖已有 report-route 原生 witness 的查询复用，不是所有经济路径的最终单一所有者。首次来自查询而未由 Core 应用或私有流见证的成交、isolated Dispatch 的本地费用见证、quota 的真实初始化与 handoff 仍需收敛；不得将查询直接插入“已交付” witness 以抑制合法 callback。GFEX 混合费用模型仍待证。现有外部经济订单的 mass admission 条件和 SHFE isolated command gate 不变。


## 19. 查询首次发现成交与私有流交付分离（2026-12-13）

Public report route 已有 TradeWitness 增加 delivery_covered：startup mass 覆盖或成功私有 FillReport 入队为 true；活跃 public route 中首次由查询确定费用为 false。仍为同一 bounded native witness map，不建立 fee/position/order 账本。账户 identity 固定于 activation，查询/私有成交检查 generation 与 account。查询投影继续使用原有 native identity/terms/Core ownership/quantity/rate evidence 检查；整组选定 fill 投影成功后，锁内复核已有费用与原生事实、容量，再保留首次费用。若私有观察先于锁内复核则必须一致，否则查询失败；失败的多行 fill projection 不留下部分新费用。该费用 witness 是已验证成交的费用观察，不是整个 mass 成功、查询已返回、Core 已应用或私有流 ACK；后续 position/mass validation 或 activity barrier 失败不撤销已经成立的费用事实。

发现此前未见的有效 query trade 即清除 public route 已认证额度，即使后续缺 rate 或 projection 失败；不依据查询增量推进额度。重复查询复用首次费用，之后私有 callback 仍进行正常 native order/owner validation 并交付；无 order 时转移至现有 held 状态，释放后变 delivery_covered=true；仅后者可抑制相同私有回报。不得依赖 adapter 内部状态假定 Core 已经入账，query 与 private report 都走标准 Core reconciliation/dedup 机制。查询/私有竞态中冲突不得用后一次金额覆盖前一次。

此阶段仅对 public report-owned route 保留新 query-only witness；isolated Dispatch 路径（restore_known=false）仍不记录新 query-only witness，避免冒领本地 typed lifecycle 成交。原有 report-route witness 查询复用保持。启动时 active route 不存在，仍由原 activation 接收完整 mass witness；不扩大外部 close report、生产报单权限，不安装动态额度 seed。六所 fixture 扩展 query-first、无 rate 重查、错账户、重复行不部分提交、private-before-order 正常交付及 dedup；DCE fixture 检查 query discovery 即使 rate 不合格也清空额度。尚未执行 Rust 测试。下一步是明确 isolated Dispatch 费用与 public route 的共同决策边界，不新增独立所有者；实际动态额度初始化仍需原生覆盖证据。


## 20. 成交费用决策统一（2026-12-13）

Dispatch 的 isolated typed 路径和 ReportRoutes / Reconciliation 的标准报告路径之前共用 RateFacts 绑定与底层算术，但独立处理 original fee 优先级、Money 精确转换、费率证据及失败。新增 execution/commission.rs 作为无状态费用决策边界，CommissionObservation 从 Dispatch 移入该模块。resolve 保留有效 original fee（包括已知零）；若原始值非 CNY 或负数，视作冲突，不再像原 isolated 路径那样悄悄回退到新费率。标准 report_fee 要求确定金额；RateEvidence::PriorTo 要求成交原生时间严格晚于费率观察（时间必要条件，不证明柜台有效期），金额为非负、可精确表示的 CNY Money。isolated fixture 的稳定费率和结算分位实验通过显式独立证据模式进入同一金额验证；结算候选不能通过 raw allocation API 伪装为普通算术，不能成为标准报告 fallback。原有 source 字符串及计算费率日志保留。开仓前 rate applicability 预检、ExchangeRules allocation、RateFacts 绑定职责不变；隔离 typed 测试的 unknown fee 仍使新 exposure 受限，标准 FillReport 不允许 None。

本轮是费用决策函数统一，不是动态经济状态所有权的最终统一。Dispatch / ReportRoutes 仍按既有原生成交归属保存各自首个见证，Core 持有订单/持仓。无新账本，无新生产准入，无真实 quota seed。后续重点：isolated typed 已交付首个费用对查询的可见性与本地 query-first 竞态；不应为了 test-only scope 引入第二套经济状态或改 Core。新增纯决策测试覆盖已知零、无效 original 禁止 fallback、严格时间、负数、不可精确表示以及 fixture 与标准路径的共同金额语义；未执行 Rust 编译与测试。§18–19 新增测试亦待合并回归。


## 21. 本地 typed 成交的首次费用可见性（2026-12-13）

现有 bounded TradeWitness 不再保存完整 FillReport，而是保存 native row、venue、Option<Money> 与明确的 Query/Report/Local 归属。Report 表示 startup coverage 或标准报告已入队，Query 仅表示首次费用已观察，Local 表示 isolated Dispatch 已验证原生事实并首次确定费用（可为 unknown）；Local 不等于 Core apply ACK，也不抑制 typed callback。Dispatch 在 held 首次观察及关联后 typed fill 交付前，向同一 ReportRoutes generation/account witness map 保留首次费用；重复保留必须完全一致，不改变 native protocol ownership。标准 report delivery 拒绝 Local 身份，local route 的 unclaimed 检查允许 Local 但拒绝 Query/Report 及 report-held，原 Dispatch 身份、数量及重复检查保持。Core 已有历史或本地首次费用可以被查询复用，unknown 不允许以新费率修复或变零。独立查询在 isolated route 无 Core 历史且无首次 native witness 时拒绝新定价（不能证明是否与 local typed lifecycle 竞争）；public route 的 query-first 行为不变。隔离 startup 仍由既有 Core 原始历史覆盖，未将全部旧 native row 再复制到共享 witness。查询整批结束时复核已有 witness（包括 isolated），不为 isolated 创建新 query-only claims。

这是首次费用的共享可见性，不是将订单状态交给 ReportRoutes；没有另设账本。Local 与 Report 使用同一 16384 witness 容量约束，超限 fail closed，不是生产容量设计。保留原有 held native 协议见证及 source metadata。扩展 local-held 测试通过真实 routed 入口，检查 query-before-observation 拒绝、held/typed delivery 前后查询复用、duplicate 与 unknown immutable；尚未运行。未扩大生产报单或修改 Core。下一阶段应转向真实 quota 证据、初始化与恢复，而非再加费用包装；isolated gate 不可用假设打开。


## 22. 动态额度初始化的原生证据边界（2026-12-13）

复审实际 Trader startup/query/activation：生产 commission_quotas 仍为空，QUICK、查询终止、activity_revision、Core 已知成交覆盖都不能证明完整当日历史或远端原子截面。RESTART/OnRtnPrivateSeqNo 也没有已验证的 replay-complete / economic-order ACK。无需再引入额度接口或第二个状态所有者，下一步需要实证而非默认 seed=0。SHFE/INE 显式平仓不依赖额度；DCE/CZCE/CFFEX 的候选模型需要验证按持有方向的当前额度与手续费；GFEX 混合模型尚未确认。

复用 6.7.13 capture，新增 CTP_CAPTURE_QUOTA_EVIDENCE=1（必须 SimNow --read-only、CTP_CAPTURE_QUERY_ONLY=1、CTP_CAPTURE_NATIVE_DIAGNOSTICS=1、有登录配置）。同一新会话两轮完整 position/order/trade 查询，request IDs 11–13、111–113；每轮开始（请求 pacing 之前）和结束记录本地 ingress 计数及时间。仍使用既有可选 CTP_PRIVATE_REPLAY=1 对照 RESTART 与默认 QUICK，保留 API drop 后队列尾部。采集器 ingress 仅观察本地回调进入 emit 的时点，不是远端序号或正在构造 payload 的 reservation；边界不是原子截面。无需新增报撤单、结算确认、持久化游标。

离线 extractor 对每轮使用已有 coverage/同秒边界诊断，额外比较位置数量/订单/成交经济事实（不比较浮动估值），核查四个 ingress 水位与边界时间内的实际活动；比较本次查询和私有成交的相同、缺失、冲突与重复计数，区分 LOCALLY_STABLE / LOCALLY_CHANGED_OR_CONFLICT / UNUSABLE。即使两轮稳定、RESTART 完全匹配，也不直接设定 production seed。--quota-only 输出仅 aggregate，不含原始标识和所选详细 excerpts。合成测试覆盖稳定、计数变化、缺结束边界、回放匹配/冲突、两轮位置变化及迟写入回调；未在本机执行。

验收顺序：先本地编译及离线自测；对已有当日真实成交的 SimNow 账户采集 QUICK/RESTART 只读对照，不制造交易。若只有 SHFE 或空账户，则不足以支持普通市场额度，需另行授权最小仿真交易实验（DCE/CZCE/CFFEX 各自真实隔夜持仓+当日开仓+多笔普通平仓，记录每次前后仓/费率/成交/账户费用；GFEX 先验证费档归属）。同秒混合的个别成交费用不能仅用最终额度确定。恢复基准需覆盖真实交易日、作用域、全部必要成交、顺序或唯一约束，并有可证的后续连续性，否则保持 unknown；不修改生产准入。不得将对照实验结果外推为所有交易所、柜台或生产覆盖。


## 23. 由持仓累计量约束计费额度（2026-12-13）

核对当前绑定 pin f5d1e3244bb1e8831742e0efbe7a707780e39261 的原厂 6.7.13 (20260225 Linux) ThostFtdcUserApiStruct.h：InvestorPositionField 提供 OpenVolume/CloseVolume、YdPosition/Position/TodayPosition、CombPosition/TasPosition；同 pin 6.7.11 与 legacy capture 6.7.2 头文件均存在这四个新增采集字段。InvestorPositionDetailField 的 TimeFirstVolume 注释为先开先平剩余数量，不能直接解释为计费额度。头文件不保证开平累计字段对全部业务/柜台的当日覆盖。旧版 CTP 客户端指南 §4.2.4（https://github.com/ctp-api/CTP-Quantitative-Trading/blob/main/CTP%20Client%20Development%20Guide.md）仅作语义线索，不作为 6.7.13 新行为验证。

在已研究的普通平仓 FIFO + 日内额度模型成立、单合约单方向普通投机期货无组合/TAS 等特殊变化、且同日开平累计完整的条件下，记 Y0 为昨收仓、O/C 为今日累计开/平数量、P/T 为当前总仓/今仓、A 为剩余计费额度。P=Y0+O-C，P-T=max(Y0-C,0)，0<=T<=O，max(O-C,0)<=A<=min(O,T)。下界相当于所有开仓先发生，上界受物理可行性和今仓约束；只有上下界相同才可从持仓数量直接确定当前额度的条件候选。例：Y0=2,O=2,C=2,P=T=2，A 可为0、1、2；仅知道当前仓位及开平累计仍不能决定费用。C=0 时 A=O，T=0 时 A=0（在上述前提下）。当前额度唯一也不代表历史各笔费用唯一。独立穷举 Y0=0..4、O=0..5、C=0..Y0+O 的 165 个有效数量组合及所有不超物理仓位的单位开平序列，75 个唯一、90 个区间，全部实际可达值集合符合上下界。仅为模型数学验证，不是柜台验证。

本轮新增原生 OpenVolume/CloseVolume/CombPosition/TasPosition 采集及 inventory 字段统计。离线 position_counter_quota_bounds 与原有成交序列候选独立：缺字段不置零、无效字段或非零特殊仓不使用公式、数量/FIFO 矛盾单独计数；与实际成交汇总 O/C 比较，报告匹配或冲突；双轮位置比较同时覆盖这些字段。输出仅聚合诊断，不输出具体账户/合约额度；不能将匹配计数或条件唯一直接用于生产 seed。未证明适用的期货类别、柜台累计重置、三流切面和后续连续性，仍需真实证据。GFEX 继续独立待证，SHFE/INE 不采用该额度候选。生产 PositionSnapshot、PhysicalInventory、ReportRoutes 及报单 gate 不变。新增 Python 自检未在本机执行，Rust 未编译。


## 24. 合并累计量与回放约束；额度区间与费用可判定性（2026-12-13）

对 §23 的持仓累计量区间 [L_p,H_p] 与 §10 的有序组回放区间 [L_r,H_r]，只有同作用域的有效累计量与查询全部唯一成交开平汇总一致时才合并为 [max(L_p,L_r),min(H_p,H_r)]；以 YdPosition 为条件初始物理仓，按 civil second 组检查累计平仓不超过进入该组的总仓+组内开仓，并检查最终 P/T。无交集或物理路径不可行标记 joint_conflict；缺字段、特殊仓或累计不匹配不建立联合候选。不同秒先后依赖原生时间语义，同秒未证顺序不任意排序；按组数量推导可能是实际不可拆分多手成交的保守外包络，不承诺区间每个整数都由真实成交排列可达。现有单独条件诊断保留，不得把它们和联合候选混为一谈。

进一步，已证额度不必唯一才能确定下一笔普通平仓的费用分配。若 A∈[L,H]，平仓 q>0：计平今数量区间 [min(L,q),min(H,q)]，更新后 A'∈[max(L-q,0),max(H-q,0)]；开仓 q 后区间为 [L+q,H+q]。两个端点分配相同则该笔分配唯一；否则仍只在完整费率于成交价下等值时确定金额（沿用 UnallocatedClose）。q<=L 可确定全按平今，q>=H 必然令后续额度为零，但本次费用未必唯一。例 [2,5] 平1 → 全平今且 [1,4]；随后平4 → 本次费档不唯一但 [0,0]；再开2 → [2,2]。这些关系以连续、唯一且已证明顺序的单笔经济事实为前提；恢复后的费用可判定不修正之前未知费用。

候选 Rust allocate_commission_bounds 仅 cfg(test)，复用现有精确分配函数的两个端点而非新增状态容器；三所 2430 组合单元测试覆盖区间内全部精确额度、收敛、错误和溢出，尚未运行 Rust。另以独立穷举 2875 组初始 Y/T/A 与组内 O/C 的合法单位成交顺序，验证分组范围 [max(A+O-C,0),min(max(A-C,0)+O,T_after)]，仅为数学结果。离线 extractor 增加 joint_conditional_exact/range、joint_conflict、joint_not_established、joint_at_least_one_today_fee_lot 聚合诊断；测试构造累计匹配但时间路径不可行、累计不匹配、顺序消歧等，并修正原双轮合成测试缺失 PositionDate 和 login received_ns 的问题。Python 自检仍待本地运行。未修改生产额度、Core、原生交易门禁。

**研究收敛点**：现有候选算法足以处理精确/不精确初始化及下一笔费用，后续应先获取真实原生数据验证模型和连续性，不再无证据扩展额度算法。只读对照使用 §22–23 采集命令；需要普通平仓实证时仅在明确授权的仿真环境执行，若无数据则记录阻塞，不能宣告六所生产完成。


## 25. 研究顺序纠正：柜台事实优先（2026-12-13）

用户明确指出：正确计算与逻辑完整是不同问题。首先查明为什么未取得柜台费率/计费状态，不能把缺失直接当作外部接口限制，再以推导绕过。此节修正 §§22–24 的后续工作优先级；既有数学结果仅为条件候选，不是生产设计决策。

本轮源码核对（a034245）：CtpExecutionClientConfig.rate_instruments 是显式启动查询列表，空列表禁用查询；execution/session.rs::open_account 在 bind_account 后仅查询该列表，RateFacts::query_rate_facts 先查 broker params，再逐合约 lookup、margin、commission，单请求仅接受一行；RateFacts 按 login TradingDay/合约/乘数绑定，effective_time_verified=false；同代次 Arc 共享，不是已经完整实现的按需费率获取及有效期维护。未配置合约、查询无行、返回作用域不适用、数值无效、时点不适用应分别诊断；这些问题不能一概归因于 SDK 不提供费率。应先审查请求 selector（BrokerID/InvestorID/InstrumentID/ExchangeID/InvestUnitID）、合法返回行、产品与合约层级、InvestorRange、有效性及 native query pacing/生命周期，按 Nautilus 实际消费需求确定获取/刷新契约，而非先扩大估算适用范围。不要任意缓存旧日费率或添加猜测加收。

锁定原厂 SDK 6.7.13 TraderApi/UserApiStruct 核对：普通期货 ReqQryInstrumentCommissionRate 提供六档费率字段；ReqQryInstrumentOrderCommRate、MM/option 费率是不同业务，不能混用。ReqQryInvestorPosition 提供开平累计、今昨仓与累计费用；ReqQryInvestorPositionDetail 提供开仓明细和 TimeFirstVolume；ReqQryTrade/OnRtnTrade 无逐笔 Commission 或显式平今计费手数。ReqQryBrokerTradingAlgos 提供持仓、保证金查找、资金处理算法编号，ReqQryBrokerTradingParams 提供相关参数，不直接返回已证明的剩余计费额度。当前已审查接口中未找到专用剩余计费额度字段/查询；这只是公开 SDK 结构的否定性观察，不证明柜台内部采用何种状态、不证明无法由其他原生事实直接得到适用计费档位。需继续验证原生接口语义、字段使用与真实返回；“quota”暂为解释部分外部观察的候选概念，不能预设为柜台实际维护的独立状态。

后续按顺序执行：1. 建立手续费所需原生事实、对应接口与现有实现覆盖清单；2. 修正 Adapter 自己造成的获取缺口，证实可获取事实的范围、时间与生命周期；3. 查明每个交易所/账户真正的计费依据及无法直接获取的必要状态，并区分未查询、未验证、确实不暴露；4. 只有确认必要事实不能直接取得后，才评估最小本地推导/维护及恢复契约；5. 验证标准 Nautilus 成交处理与柜台约束。此前用户排除复现预收/日终调整、自建经济账本及修改 Core 的约束保持。停止继续扩展额度区间算法、生产 seed 或报单门禁。实际原生证据及 Rust/Python 回归仍未完成。


## 26. 原生费率查询能力与获取生命周期（2026-12-13）

来源层级：H = 项目锁定 6.7.13 原始 TraderApi/UserApiStruct/UserApiDataType 头文件（ctp2rs f5d1e3244bb1e8831742e0efbe7a707780e39261，20260225 Linux）；D = [6.7.11 版本更新说明 §1.2 镜像](https://ctpdoc.jedore.top/6.7.11/6.7.11BBGXSM/)（非本次 6.7.13 运行证据）；O-report = [本项目历史 SimNow 费率记录](../testing/ctp-6713-native-evidence-review.md#v4-费用保证金资金)；I = 待验证的设计推论。研究基准仍为 6.7.13，不退回旧 SDK，也不把旧版产品查询 FAQ 的返回规则作为 6.7.13 行为。

D：6.7.11 已改进精确合约查询的响应 InstrumentID 为合约代码，并允许以产品代码查询品种费率及该品种不同于品种设置的合约费率。保证金查询也有相似改进。H：6.7.13 ReqQryInstrumentCommissionRate 仍以 BrokerID、InvestorID、InstrumentID、ExchangeID、InvestUnitID 为 selector；响应含六费率、InvestorRange、BizType、同作用域字段，无生效日期/版本号。6.7.13 InvestorRange 枚举包含 All='1'、Group='2'、Single='3'；InvestorField 有 InvestorGroupID/CommModelID。仅有模板编号不能推出实际费率或动态收费状态，不为此默认采集 InvestorField 中的个人资料。公开 TraderApi 未发现普通期货费率变更主动通知；不因此断言柜台不会在日内改变费率。O-report：既有 rb2701 单合约返回 Single、六费率完整、ExchangeID 为空（请求已指定 SHFE）。不得把缺 ExchangeID 直接解释为无效费率，亦不能跨任意交易所绑定。

### 已定位的 Adapter 获取缺口

| 源码事实（f34302c） | 影响 |
|---|---|
| config.rate_instruments 显式列表，execution.rs 限定配置路由 | 查询覆盖被人工静态列表限制，不能代表全账户成交作用域 |
| session::open_account 调用 query_rate_facts | 仅 bootstrap/reopen 获取；空列表完全不请求 |
| query_rate_facts 串行 broker params、lookup、margin、commission | 与手续费无关的查询失败也可能阻断费率获取；reported funds 的有效性不应等同某合约 fee readiness |
| query_commission_rate + collect_single_rate + bind | 只接受单合约单行；合法品种多行与 Group 目前未支持 |
| RateFacts login day、contract multiplier、receipt time | 观测不是 effective interval，effective_time_verified=false；当前共享 Arc 没有同日刷新 |
| session worker report/typed callback 与 ReportBatch 读取既有 rates | 新合约、未配置合约、外部成交不会主动补充；普通 account refresh 不刷新费率 |

因此不能把 Missing bound CTP commission rate 等错误笼统归为柜台缺少数据。区分未请求、native send 失败、响应错误、完整空响应、返回范围不匹配、数值未知、尚无生效时点依据以及已取得但算法不适用。当前收集器对范围不确定的严格拒绝保留，不能直接扩大 All/Group 或把产品行复制为所有合约费率。

### 下一步获取契约（I，待实际响应验证后实现）

1. 原生手续费率请求独立于保证金/资金查询；账户 reported funds 仍由自身事实决定，手续费就绪由实际合约、账户与适用证据决定。复用同一 Trader query owner、既有 pacing/timeout/private callback handling；不新增独立 Trader session 或静态预收模型。
2. 以实际请求和响应作用域决定缓存：优先验证 6.7.13 单合约精确结果；若品种批量和特殊合约覆盖实证成立，可采用品种默认 + 合约 override。品种归属来自原生 Instrument.ProductID、ExchangeID，不截取数字推断；先证明覆盖与优先级，不能用无行或失败代表缺省。Group 作用域待证原生返回与投资者身份语义；不主动扩大接受范围。
3. 初始化覆盖真实交易/持仓/待处理成交所需合约；本地新合约在发送前完成必要费率准备，禁止用成交后取得的当前费率倒填此前未知的费用。已有历史费用保持原值；外部已成交的原生事实不能因缺费率而消失，是否能生成标准有效费用报告须单独判定。不要为获取费率阻塞/丢弃 private stream。
4. 同一账户/交易日的费率需有明确的观察、刷新、失效及变更契约；交易日切换与新 generation 重新取得适用事实。当前没有已证日内费率通知/生效水位，不能规定“查一次全日有效”，也不能用任意 TTL 声称有效期。先验证柜台变化语义及实际消费需求再确定刷新策略。
5. 保留 Reported Account、标准 Nautilus 订单/成交/恢复及 Core 费用不重定价约束。费率取得完整不等于计费规则/金额已完整，继续原生状态审查，待确实确认必要事实不暴露后才决定最小本地维护。

### 本轮最小直接验证入口

复用现有只读采集器，增加 CTP_CAPTURE_FEE_PRODUCT 显式开关（SimNow 6.7.13，query-only、指定真实合约及交易所、开启 fee rate）；同会话先精确合约（16）、品种（116）、再精确合约（216），保留现有 instrument metadata 和实际 response rows、请求 selector、InvestorRange/BizType/投资单元/身份关系及六费率。身份仅记录关系，不写入 BrokerID/InvestorID；需核对 ProductID 与显式品种 selector。保留空响应、错误和多行原始事实，重复查询一致仅说明观测一致，不证明生效期间。该最小对照不发送报撤单，不确认结算，不改变生产请求路径，不新增数学模型。已确认 SDK 请求字段存在；尚未取得 6.7.13 此对照的实际响应、未编译运行；当前不能承诺品种批量或 Group 支持。下一轮首先根据原生结果决定 acquisition 实现，不继续扩展 quota。


## 27. 独立手续费率获取：先完成已证精确查询路径（2026-12-13）

原生资料补充：[ReqQryInstrumentCommissionRate 文档镜像](https://ctp.madongdong.com/6.7.11_API/JYJK/CTHOSTFTDCTRADERAPI/REQQRYINSTRUMENTCOMMISSIONRATE.html)明确返回投资者费率，空 InstrumentID 据该页说明返回持仓相关费率而非全部合约；该页旧品种响应说明与 [6.7.11 更新说明](https://ctpdoc.jedore.top/6.7.11/6.7.11BBGXSM/)存在口径差异，6.7.13 原生实际回报仍为验证标准。ExchangeID/InvestUnitID 选择器不应仅凭字段存在当成已证服务器过滤。另 [OnRspQryTradingAccount FAQ](https://ctp.madongdong.com/6.7.11_API/JYJK/CTHOSTFTDCTRADERSPI/ONRSPQRYTRADINGACCOUNT.html) 的历史三手昨仓/一手当日开仓/平三手示例明确区分物理扣仓与收费档，是既有候选规则的独立文档线索，但不是现行六所、所有柜台统一规则证明，也未证明柜台存在独立可查询的 quota 对象。TimeFirstVolume 的 [DCE 组合保证金说明](https://ctp.madongdong.com/6.7.11_API/QTYWGZ/DCEZB.html) 明确属 FIFO 持仓/盈亏口径，并非手续费余额。后续仍应验证原生可取状态，不把数学候选提升为原生事实。

直接修复已定位的获取缺口之一：新增同一已绑定 TraderSession 的 query_missing_commission，精确合约 lookup + commission 请求，不依赖 broker params 或 margin 请求。不新建连接、不构造本地费率；复用 QueryGuard、request ID、pacing、callback queue，扩展 lookup 和 commission response collection 使其在 pacing/collection 期间调用同一原有 private consumer。旧 bootstrap query_rate_facts 与现有 ctp_rates schema 1 完整诊断保持兼容。新增费率观察只允许同一日、同一 worker 所持旧 snapshot 未覆盖的合约；append_commission 生成新 snapshot（schema 2，未查询的 margin/broker_params 为 null），已观测行及原时点不修改。当前同一 worker 保证 account/generation ownership，非独立跨账户 rate cache。Scope binding、single-row、BizType、All/Single 验证保持；Group、产品批量、空 selector 不未经实证启用。

接入实际已有的 isolated observed-rate Dispatch 开仓路径：不要求 rate_instruments 预配置该合约；在原有基础准入条件成立且该合约未覆盖时，先主动查询，再执行原 submit_inner 的完整准入验证。查询期间仍按原先 rate snapshot 处理回调，不使用正在获取的费率对已消费的成交重定价；成功后同一 Arc 同时更新 Dispatch 和 worker report_rates；若 route/transport 失效或查询失败，未发送的订单明确 denied，现有 QueryGuard 失效/标准恢复契约保留。无独立账本，不改变公开 report-only/native-send gate；关闭/平仓的既有保护处理不改，不强制因新费率查询延迟风险退出。已获取但无效的费率、同日费率刷新/生效版本、历史外部成交及真实生产 command admission 仍待设计验证。isolated stable rate 证据仍是 fixture 专用，不能推到生产时点；尚未独立证明跨查询边界的柜台费率有效期。后续动态快照尚未重新发布到 AccountState.info；既有首次费用见证与 report 使用的 snapshot 不变。

回归：新增 RateFacts 纯测试检查新合约 append、已观测行和时间不变、缺失诊断明确、跨日及重复拒绝；native command fixture 新增 rates-on-demand case（配置空 rate_instruments，实际 opening 前精确查询一次，C++ mock 拒绝保证金/参数查询，正常开平与费用/资金断言复用），默认 full 包含，并提供 --on-demand-rates 单独运行。先验证此获取链路，再研究其适用范围和刷新；不是宣布完整生命周期已完成。未运行 Rust 或 native fixture，本轮无真实柜台连接或交易，不改 Core 或额度算法。


## 28. 独立手续费查询的空终结响应（2026-12-13）

精确手续费查询在同一 request ID 收到 ErrorID=0、bIsLast=true 且全程无 row 时，返回 Ok(None)，完成 QueryGuard；不产生 RateFacts、不缓存缺失为零、不发送当前订单，原有费率快照不变，且仍须验证 route/generation 有效。独立开仓路径明确 Denied；下一独立订单可以重新查询。现有 bootstrap 全量诊断保持严格要求有 row；instrument lookup、重复或错域响应、业务错误、未完成响应、超时及通用 OnRspError 的保守失效契约不变。

新增 native fixture commission-empty：两个不同 Core client order IDs，均收到完整空费率响应，均 Denied；断言一次认证、两次查询、零报撤单、无成交/持仓/费用。纳入两 SDK 的 --on-demand-rates 和默认 full；尚未编译运行，不证明真实柜台在何种条件下返回空记录。不改变生产 gate、Core、费率公式或额度算法。


### §28 本地回归证据（2026-12-13）

用户在 qcore 基于 101eaa26e7a3aa8c3eb68a5c2d9cbfbd83f0c8c1 执行两 SDK 的 --on-demand-rates；CTP 6.7.13 / OpenCTP 6.7.11 各 r1-fill、commission-empty 均 PASS（4/4，Rust 每场景 1 passed / 0 failed）。成功路径先精确合约再独立费率查询、两次报单及最终资金报告；空响应路径各一次认证、两次独立查询与 OrderDenied、零报撤单，正常释放 Trader。r1_fill_insert 在发出实际 SPI 成交与订单回报及重复回报后刻意 return first ? -1 : 0，因此 O-OPEN immediate insert result -1 warning 为预设故障注入，不是实际柜台异常。此次验证仅是隔离 native fixture，未验证真实柜台费率可获得范围、适用时点、错误码及生产准入，不代表完整手续费生命周期已验收。


## 29. 原生费率选择器证据闭合工具（2026-12-13）

既有 16/116/216 对照采集缺口：即时返回码没有结构化记录，现有 settlement verifier 要求单次费率查询，不能分析多请求或 FAIL capture。本轮记录 commission_rate_submission，保留完整请求/响应关系；显式 CTP_CAPTURE_FEE_EMPTY=1 时追加 316 空 InstrumentID/ExchangeID 查询，仍受 SimNow query-only read-only product 比较约束。业务错误/流控/超时仍停止当前采集，未推断真实会话可恢复性。新增 --rate-scope-run 仅接受带原生 6.7.13 provenance 的只读 query-only capture；逐请求输出提交码、终结、业务错误、空/多行、费率原始数值及脱敏作用域关系；报告 FAIL capture 已观察部分，不认定完整覆盖；不输出投资单元原文、账户身份或错误文本。不改变生产代码。真实品种/空选择器/Group/生效时间仍待柜台证据。


## 30. M1：启动预取与按需手续费取得统一（2026-12-13）

基线 730384c。实际运行时对 MarginRate/BrokerParams 的唯一消费是将观测附加 AccountState.info.ctp_rates；没有发现标准 Nautilus reported account、风控或成交费用依赖这两个查询的消费者。原生 ctp-capture 已独立提供 ReqQryBrokerTradingParams / ReqQryInstrumentMarginRate。故不新增第二个配置列表或运行时诊断层：保留 rate_instruments 字段，明确为启动精确手续费率预取；不再启动组合诊断查询。移除失去运行时消费者的旧 collector、对应事件和 callback，采集工具及真实原生资金字段保持不变。兼容性：ctp_rates 使用已有 schema 2，保留 broker_params / contract.margin JSON null 键，不再提供旧 schema 1 组合诊断的实值；需要实值的诊断消费者使用独立采集工具。历史记录不重写。

query_commission_facts 与 query_missing_commission 共享 collect_commission_contract，保留精确 lookup、原生 selector、scope binding、乘数、接收时点、同代 ownership、QueryGuard 和整体 timeout。启动完整空终结仅记录无费率，不建立零费率，不阻断资金事实；返回成功的 schema 2 snapshot 可以无 contracts。超时、业务错误、错域或失效会话仍按原契约失败（不是已实现所有费率/资金生命周期隔离）。启动预取保持原来私有活动/健康检查；按需路径继续处理私有回报。无新任务、连接、状态所有者、数学模型、生产权限或有效期声明。

验证：既有 --settlement-cents 的公共六所 mass/private fees 与 isolated settled-cent 路径，C++ 明确拒绝任何 margin/broker query；新增公共 factory commission-bootstrap-empty 检查 Core reported funds、空 schema2 合约表及零原生报撤单。--on-demand-rates 维持原有两个路径。单位 scope 测试转用实际仍使用的 commission 原生 row，保留无效/缺失费率与 investor/exchange 校验。尚未执行本机 Rust/C++，真实 6.7.13 selector 对照仍 BLOCKED，未增加真实柜台调用。

## 31. M3 原生事实缺口及验证收敛（2026-12-13）

基线 `5831656`，§13.36 M3、§13.42 M2 均为当前范围。再次读取 common/exchange_rules.rs、common/parse.rs、execution/commission.rs、execution/routing.rs、execution/dispatch.rs、execution/intent.rs、execution/inventory.rs、ctp_api/trader/rates.rs 与 tools/ctp-capture/src/lib.rs。以已记录的 pinned 6.7.13 头文件研究为原生接口依据，不回退旧 SDK；本轮没有重新取得厂商原始运行记录。规则研究结论按事实、估算、物理约束、标准报告、实际准入分别判定。

| 项目 | 已可直接取得/现有消费者 | 为什么当前不足、最小下一证据 |
|---|---|---|
| 六费率 | 精确 ReqQryInstrumentCommissionRate；独立预取/按需、AccountState.info、RateFacts、CommissionPolicy | 缺失可能是未配置/未请求、空响应、错域/Group、值无效或时间不适用；不是 SDK 没有费率。复用 §26/29 精确/品种/重复/可选空选择器对照；观察时点不证明有效期间 |
| 逐笔费及计费分配 | 既有 Trade/Order、InvestorPosition.Commission、结算明细对照；Core first-fee witness | 6.7.13 已审查 Trade 无逐笔 Commission/明确计费手数；未找到专用剩余额度字段不等于证明柜台没有独立状态。DCE/CZCE 外部混仓证据与 CFFEX 候选不能复制为 GFEX；普通 Close 不同档仍须实证适用依据，费档实际金额等价才能在无分配时估算 |
| 当前物理仓及冻结 | ReqQryInvestorPosition 的 PositionDate/Position/TodayPosition/LongFrozen/ShortFrozen、working Order leaves；PhysicalInventory 现有投影 | 直接数量事实可读，不应要求历史成交作为独立物理事实的前提。六所合成匹配不是原生混仓、双向/同向开仓冻结和多笔平仓占用实证；不从总冻结推定今昨分摊 |
| 开平累计与顺序 | OpenVolume/CloseVolume、CombPosition/TasPosition、Trade.SequenceNo、PositionDetail.TimeFirstVolume；现有本地两轮 QUICK/RESTART 诊断 | 是否同日完整、同秒因果顺序、私有交接、计费模型是否成立未证明。不从 TimeFirstVolume 猜费额度；不新增区间模型或 seed |
| 下单数量 | InstrumentField Min/MaxLimitOrderVolume、Min/MaxMarketOrderVolume；保留原始 Instrument metadata，Core generic bounds 与实际 offset 准入分离 | 四字段没有 offset 维度；广期所公告〔2026〕80号（[中信期货2026-12-10转载](https://www.citicsf.com/e-futures/content/000509/827430)，[交易所原文](https://www.gfex.com.cn/gfex/tzts/202612/1eda07364d79425ab1a7ad0589bc75b0.shtml)本次抓取失败）显示 PS2712、LC2712 开仓最小量分别5、2，平仓均1；PS2712 平今与普通费率不同。需目标合约原生查询及对应有效公告，不能据四字段直接构造通用上下限或全市场政策库。单日开仓限额另属柜台/交易所约束 |

市场分组保持：SHFE/INE 显式今昨档；DCE/CZCE/CFFEX 普通 Close（条件额度，前两所外部差档样本已有，CFFEX 仍待目标证据）；GFEX 普通 Close，混合费档匹配独立未证。[申银万国2026-07-03费率说明](https://funds.sywgqh.com.cn/Pc/Customer_Service/Help_center/jsjg/124301.html) 与广期所80号转载只能补证区分收费档和限制，不证明 GFEX 的普通 Close 混合分配，也不能验证客户费率的有效期。CFFEX FAQ 和广期所官方原文本次直接抓取失败。没有新增市场级结论，不使用交易所名称代替客户费率或原生资格。

实现边界：生产 ReportRoutes::commission_quotas 仍无已证 seed；不扩展候选数学、修改 first fee、放开公开 native_send、query-first 或 SHFE 隔离 gate。M2 已消除重复成交 witness，本阶段不再重构 OMS。新增 offline extractor native_constraint_evidence，只复用既有 capture 的原生字段：单一完整 position/order query pair 或两轮各独立截面、账户/日/方向/投机 scope、working leaves、显式或总量冻结比较（不要求成交历史），观察相同作用域下 mixed/nonzero/zero、multiple/partial、同向冻结、缺字段、冲突；receipt timestamp、原 ingress marker（存在时）用于排除已观察活动，不证明远端原子切面。数量字段按真实值分布统计，不证明 Offset 作用域。既有 --quota-only 行为保留，新增 --m3-only 输出 aggregate-only，包括既有 quota 诊断、原生约束与每 run SDK provenance；历史标签与 runtime reported hash 区别不抹掉。缺失特殊仓字段/未知工作单/身份/查询覆盖不升级成证据。原始账户、订单、成交身份及结算正文不输出。

优先执行既有本机证据 inventory 和 --m3-only，集中判断六所实际覆盖，而非重复无判别力 fixture。若不存在有目标特征的 native samples，则 M3 阻塞于外部事实：按 README 已有授权只读模式获取实际可用合约的精确/品种/空对照和已有 position/order/trade 两轮；若需要新的混合成交/冻结变化才能判别，必须明确授权仿真交易，不能仅凭空仓只读查询宣称实证完成。阶段目标不是使所有市场测试显示绿色；只有已证明的原生规则可以进入生产适用路径。此轮未执行 Python self-test、真实采集、Rust 或柜台实验；生产源码和发送权限不变。

## 32. M1/M3 六所原厂只读实证及下一判别实验（2026-12-13）

Owner 在 `797946b` 报告两个 evidence Python self-test PASS。随后在 SimNow 第二套 API 测试环境，8 次串行 --read-only/query-only 全部 exit=0，原生 API 正常 Release；11 个历史及新增 inventory hash 校验通过，无 rejected run。柜台登录交易日为 20261211（不是将本次自然日作为费率有效日）。下表为本次各精确合约的原生观察，非生产费率表或当前交易所公告。按金额列为比率，按量列为元/手；同一档未列出的另一分量为零。

| 市场 / 合约 | Open | Close | CloseToday | Limit min/max | Market min/max | run ID |
|---|---:|---:|---:|---|---|---|
| SHFE rb2701 | 0.0001 | 0.0001 | 0.0001 | 1/500 | 1/30 | 1797153267449720094-351408 |
| INE sc2701 | 20/手 | 20/手 | 0/手 | 1/500 | 1/30 | 1797153279767909445-351439 |
| DCE m2701 | 0.2/手 | 0.2/手 | 0.1/手 | 1/1000 | 1/1000 | 1797153290662987390-351464 |
| CZCE MA701 | 2/手 | 2/手 | 6/手 | 1/1000 | 0/0 | 1797153301966941726-351489 |
| CFFEX IF2701 | 0.000023 | 0.000023 | 0.000345 | 1/20 | 1/10 | 1797153313195092600-351527 |
| GFEX si2701 | 0.0001 | 0.0001 | 0.0001 | 1/1000 | 1/1000 | 1797153323879546502-351553 |

19/19 请求有完整非空终结、即时返回0、无业务 error：6 次精确、6 次品种、6 次重复精确、1 次双空 selector。六所 exact repeat same rows=true；各品种回报 InstrumentID 是品种代码本身、六费率与本次对应合约相同，不证明品种下其他合约同费率。全部观察行 InvestorRange='3'、Broker/subject identity MATCH、ExchangeID/BizType/InvestUnitID 空；空 selector 返回 bu2701/hc2701/rb2701 三条，与先前观察持仓集合相同，但不证明 selector 覆盖规则。保留精确 contract lookup + account-bound single row；现有 rates.rs ContractRateRow::bind 和 CommissionRate::validate_futures_scope 已允许该空字段形态且不伪造响应交易所，不需要增加品种 fallback 或修改采集机制。费率生效时点、经纪商生产环境适用性、实际成交收费均未由此证明。

数量字段确实随市场/合约/订单类型不同；CZCE 0/0 不解释成无限量或单凭该值禁止市价，不从四字段得出 offset 限制。新8次采集有10个本地可比较 position/order 截面、30次 SHFE 方向 scope 观察均为零 close freeze 与零 leaves 匹配（同一账户重复观察而非30个独立 scope）；无非 SHFE、混仓、非零冻结、部分成交样本。QUICK run-1797153334891353712-351578 / RESTART run-1797153345536701111-351600 各两轮 position/order/trade 相等，quiet local ingress；两者 query/private unique trades=0，sequence notifications=0。远端日覆盖、原子性及交接均 UNPROVEN，production quota seed NONE。

下一判别实验（设计，未执行/未授权交易）：先保留以上有效查询，不重复空截面。DCE m2701、CZCE MA701、CFFEX IF2701 可用普通 Close 的纯今仓开平观测区分费档；INE sc2701 显式 CloseToday 可检验零费档（零费不是缺失）。GFEX si2701 档相同，不能识别混合分配，先取得实际存在且普通/平今金额不同的 GFEX 合约定义及精确客户费率，再选择样本；SHFE rb2701 已有日内证据不重复。纯今仓样本不能识别混仓分配，需同一合约有可验证昨仓与当日新增仓（必要时第一套仿真或真实跨交易日，7x24 不保证滚动或结算）。针对普通 Close 比较实际物理仓变化、原生 offset、同一方向开平累计、分笔成交及同日独占账户费用差；先有挂单再撤、部分成交则比较原生冻结与 working leaves 并追踪变化。仅以明确可控模拟账户授权、真实最小合法数量、独立账户活动基线和现有仓保护进行，停止条件/清理由操作者确认；不强制成交、不触碰既有 SHFE 仓、不自动确认结算。账户 Commission 或 position Commission 差分只是日内观测，最终结算仍独立，不能将隔离仿真证据直接推广为真实经纪商规则。现有 --commission-test 固定 SHFE rb2701，不得通过修改环境变量越过其门禁；下一步先设计/实现专用隔离采集路径及验证，非公开 ExecutionClient 发送放行。

## 33. M3 纯今仓判别工具（2026-12-13）

基于 §32 四个已观察差档合约新增隔离 `--m3-commission-test`，不扩展原 SHFE commission-test 或生产发送。仅一手目标全空到纯今仓再回原基线；INE 显式 CloseToday，DCE/CZCE/CFFEX 普通 Close。固定 SimNow 7x24 前置、显式许可、独立 profile，无自动结算确认。精确原生合约及当前差档费率、正乘数、合法候选最小限价量、同日/账户/无活动单/冻结/特殊仓、非目标实际数量保护、完整本地稳定查询、native session/order/trade 身份、已证实际新增成交、费率前后对照。新入口复用已有原生 command/query/cancel，公共 helper 仅使用 Test.exchange（原路径默认 SHFE）。限价用实际对手最优价，不盲重发；工作单只允许取消本轮已归属订单，失败需人工检查。日内 Commission 的 Decimal 差分及 raw ordinary/today 候选、残差和 0.005/手诊断由私有 capture 的 aggregate-only exporter 给出；不宣称后者为必然费率。非零冻结仅在自然发生工作单时采集，未设计故意挂单的覆盖保证。纯今样本不能推导混仓额度、真实结算或私有流完整性。GFEX 等档样本不发送；M3 仍 EVIDENCE BLOCKED。未执行本机 Rust 或在线交易，待 Owner 自测/授权运行；不改生产 Rust、Core、SDK pin 或其他 crate。

## 34. M3 结算确认前置补证（2026-12-13）

e7d199c 原生 sc2701 首轮 error 42、1 次 SDK insert、无 cancel；详见 trader-checkpoint。保留默认不确认和失败停止。已有 SHFE 专用显式结算确认路径扩展到同样受固定 SimNow 第二套前置、独立 orders profile、目标 allowlist、显式实验许可约束的 M3；不增加新生产接口，不将确认当作费率/结算实证。脚本 --execute --confirm-settlement 是明确操作授权，先只读检查四目标/全账户活动单及冻结，再允许确认与实验；不是失败后自动重试。每个 session 的确认必须有请求19的成功终结才进入交易实验。verifier 检查授权、响应及报单先后；实际日内费用与真实结算仍独立。此前编译和自测已通过，本修订待本机验证。

## 35. M3 INE 原生差档实证与 post-command 截面重取（2026-12-13）

Owner 本机 8c5fd13 编译/自测 PASS，read-only preflight run-1797154147563016433-353023：四目标空仓、全账户活动单/冻结/特殊仓为0，trade rows=0，登录交易日20261211。INE sc2701 run-1797154153697587796-353052（events SHA256 01c2a87ef0172b511c5d1ee171687e3ff79e1f8b7c0446eded5d47f1c2b75326）：显式结算确认成功，乘数1000，Open 569.7 一手、CloseToday 569.5 一手，账户 Commission 增量20/0 CNY，分别等于原生 raw 20/0；普通 Close 候选20 与观测不符。目标归零、原有仓位数量基线恢复，无错误/撤单。本样本不符合普遍 +0.005/手假设；不是逐笔最终结算、不证明有效期间、生产准入或 INE 其他合约。DCE m2701 run-1797154177796953757-353079（events SHA256 adb2a4e7a6dfb3b9f3c3a155e139096501dd32803b879e9cb479887cdc4583c1）：结算确认成功，1次 SDK insert、0 cancel、0 SDK error，post-command query cut 因 execution epoch 变化拒绝，未取得原始回报细节，实际成交/残仓未确认，CZCE/CFFEX 未执行。

实际 Sink::emit 只对 Trader order_update/trade_update/front_disconnected 增加 epoch。wait_order terminal 并不保证后续 Trade 已入队。post-command 遇 dirty cut 不使用该五流结果，最多3次完整只读查询、使用不同 request IDs，保留原有回调错误/断连/队列故障停止；初始 baseline dirty 仍停止。不开新仓、不重发或自动清理旧订单；仍以当前 native session/order identity、精确一手新成交、前后库存、其余全部订单行/历史成交未变、费率一致及最终 epoch 校验为前提。日志记录每次 discarded/accepted cut；exporter 输出无私有身份的 epoch/回报统计（仅已消费的回报）。这不是证明远端原子切面，不能据 dirty cut 判断可平量。新增 --preflight-only 与 --remaining（明确跳过已验 INE），四目标仍须全空；如旧 DCE 实验留仓或活动单，先人工核实本次归属并清理，禁止自动补单。仅工具修订，待本机编译/测试/新原生采集。M3 仍未关闭。

## 36. DCE 中断试验的同日续测（2026-12-13）

Owner 本机 f5854c0：Python self-test PASS、M3 2 passed/0 failed、probe build PASS。原 run-1797154177796953757-353079 重新分析确认 cut100 epoch=0→0，cut202 epoch=3→4，期间 drain 一次 TradeUpdate、零 OrderUpdate/Disconnect；全 run 3 次 OrderUpdate、1 次 TradeUpdate。preflight run-1797154413207292835-353722（events SHA256 71eb3e4f5e223116633a613df919f921a2b2be7053fab0a5d08898366921d841）交易日20261211，m2701=1，其他三目标0，活动单/冻结/特殊仓均0，query trade rows=3，正确阻断重复开仓；尚未仅凭数量认定该手归属。

不为重复开仓而机械清仓。新增研究工具显式 --remaining --resume-dce RUN SHA256，仅固定第二套 SimNow、原 M3 opt-in、m2701 单手纯今多仓、操作者指定同一账户/同日旧 run；验证旧原始 events hash、SDK/模式/单 insert、未 cancel/无错误、原始 pre-command quiet cut100、精确费率及乘数、旧 intent session/orderref、唯一新增 TradeID/OrderSysID 与原私有成交一致、其余订单/成交/库存保持，使用本次新稳定完整查询。不得采用旧 dirty cut202 的仓量或资金；账户身份脱敏别名不构成独立跨账户身份凭证，须为同一隔离模拟账户，且原生订单/成交关联必须成功。预检仅允许一个 DCE 纯今投机多头残仓，不能替代实际恢复验证。恢复验证通过才允许只发一手普通 Close，当前日内 open delta 由旧初始资金与本次稳定资金差分，close delta 由本次前后资金差分；恢复原有仓位基线后输出旧证据 hash 和本次 fee marker。若原生事实改变或条件缺失，停止，不自动重发开仓、不推算逐笔实际结算。其他两市场仍走原完整一手实验，普通入口仍要求全空。此为采集工具中断续测，不引入生产 OMS/经济账本或修改 Core；待本机编译/实证。

## 37. DCE/CZCE/CFFEX 纯今仓差档原生实证（2026-12-13）

Owner 本机 aacd042 自测 PASS、M3 2/2、build PASS。preflight run-1797154599322827396-354343（e8983d346c6217e778a48691b0edb3aec008afe82522755d180ea59e5163c1bd），Trader TradingDay=20261211；续测 m2701 一手，其余目标0，无活动单/冻结/特殊仓。以下同为第二套 SimNow 6.7.13 日内账户 Commission 差分，均恢复基线、无 error/cancel，非实际结算。

| 合约 | Open 成交价/乘数 | Close 成交价 | 原生 Open/Close/CloseToday 费率 | Open raw/观测 | Close ordinary raw/today raw/观测 |
| --- | --- | --- | --- | --- | --- |
| m2701 DCE | 3159/10 | 3157 | 0.2/0.2/0.1 元每手 | 0.2/0.2 | 0.2/0.1/0.1 |
| MA701 CZCE | 3310/10 | 3309 | 2/2/6 元每手 | 2/2 | 2/6/6 |
| IF2701 CFFEX | 3946.2/300 | 3946.4 | 0.000023/0.000023/0.000345 按额 | 27.22878/28.23378 | 27.23016/408.4524/409.4573999999999 |

三者均原生成交 OffsetFlag=1（Close），请求亦为1。DCE/CZCE 纯今费用精确匹配 CloseToday；CFFEX 两腿分别残差1.005/1.0049999999999，支持今仓档加未知额外项的候选解释，不能证明额外项或混仓规则。INE 上轮20/0，SHFE 上轮半分差异，不存在已证普适附加费。DCE resume 仅1次 close insert，原失败 open hash adb2a4e7a6dfb3b9f3c3a155e139096501dd32803b879e9cb479887cdc4583c1；本次 run-1797154605265791874-354372 hash cafd01584a1c10f11feb5d7b8d9d57f5e6bc209be51e8a20401c2ca1719d05c5，2 accepted cut。CZCE run-1797154622289968672-354398 hash 3f66577141be31680cc470ee51b3350f3e2a0bb3fef32556f191ff509c2c9633，3 accepted cut。CFFEX run-1797154645301153379-354436 hash 512a3e796166e5e17d42863b87e58fcb3fce873f27e4129774fe7ca098c82e88，202/242 两个 dirty cut 丢弃，12025/12425 重取接受，总3 accepted cut；两次 insert，未重复命令。证明本地查询竞态收敛，不证明远端原子性。

### CFFEX 差额和 GFEX 下一步只读证据

旧股指每笔1元申报费规则不可直接使用：[中金所2026-04-30通知](http://www.cffex.com.cn/cn/jystz/20260430/47723.html)（[五矿期货转载](https://www.wkjyqh.com/main/a/20260507/82113.shtml)）自2026-06-01起实施梯度申报费，1–2000笔免收，按日结算；[中信期货2026-05-28通知](https://www.citicsf.com/e-futures/content/000204/823129)说明盘中申报费前端扣除可以体现在手续费、结算按实际出入金处理。不能把 SimNow 单手+1.005认作生产规则。锁定 SDK [6.7.13 UserApiStruct](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcUserApiStruct.h) 的独立 ReqQryInstrumentOrderCommRate 查询仅 BrokerID/InvestorID/InstrumentID，响应包含 OrderCommByVolume/OrderActionCommByVolume/OrderCommByTrade/OrderActionCommByTrade，另有 HedgeFlag/InvestorRange/ExchangeID/InvestUnitID。先原样采集四字段、作用域及完成/错误/空响应，不把报撤单费混入成交佣金。即使观测到1也仍需区分盘中与结算、报单/按手/成交语义及其生效条件。GFEX [国元期货转载2026-07-09调整通知](https://www.guoyuanqh.com/notice/details_616_30879.html) 提供 PS2701、LC2701 差档候选，但不代表当前 SimNow 费率或生产有效值；先查询两合约实际费率和 native quantity fields，不自动报单，尤其不能将 generic MinLimitOrderVolume 当成 offset-specific 开仓下限。新增只读采集与脱敏导出，待本机编译实测。M3 尚未关闭；混仓、非零冻结、真实结算、RESTART有成交覆盖和GFEX仍缺，不修改生产规则。

## 38. CFFEX 独立报撤单费率返回及 GFEX 差档候选（2026-12-13）

Owner 本机 7fe44a4 build/self-test PASS，IF2701/ps2701/lc2701 probe=tee=0，三次交易日均20261211，普通费率各3次请求（contract/product/contract repeat）全部完成、重复一致，均未确认有效时间。IF2701 run-1797154987334300829-354917 events SHA256 d4d6f0f5273d4718e6bb2dd507506a77767bee8084351e95654c2806522af425：原生独立 ReqQryInstrumentOrderCommRate 请求26 code0、成功终结、无 error，三条 IF 产品级记录，ExchangeID 空，InvestorRange=1（锁定 SDK THOST_FTDC_IR_All），HedgeFlag=1/3/2（投机/套保/套利），InvestUnitID 空，broker MATCH、subject_vs_login_user DIFFERENT。All 范围与 Single 范围身份判断不同；不能将 DIFFERENT 当作单独拒绝依据或自动授权产品 fallback。四项 OrderCommByVolume/OrderActionCommByVolume/OrderCommByTrade/OrderActionCommByTrade 均 0/0/1/1。与 §37 的 1.005 两腿残差相比，1元是有原生费率依据的候选项，剩余约0.005仍未解释；不证明收费次数、触发点、账户字段归属、预收/结算或生产有效规则。不改变成交佣金公式。已有 IF 成交捕获可从 accepted cuts 追加读取账户与目标 Position.Commission/FrozenCommission（空仓行消失不视为累计费用归零）；仅辅助区分字段口径，不另发报单。

GFEX ps2701 run-1797154999672986680-354946 events SHA256 ca59e5979243cedfecf5b92a8087fc716a6f589c9f5feaa1315f02e12f75e56c：Open/Close 按额0.0001、CloseToday=0，两档按手均0，乘数3，native min/max limit 1/1000、market 1/1000。lc2701 run-1797155010683356706-354972 events SHA256 6d8020f025fff01ddf21b685cf76f717152d97aa74dd329d037519c9a6de9852：三档按额均0.00008、按手0，乘数1，其余四个数量字段同 ps。选择 ps2701，lc 不交易。仅在已有固定 SimNow 第二套端点、隔离账户、显式 orders/settlement 授权、五目标空仓/全账户无活动单冻结、精确合约费率及最小数量字段重验的条件下，用既有一手 Open + 普通 Close 实验判别 GFEX 纯今仓；任何拒绝/不成交或 scope 异常停止，不增加手数或尝试其他 offset。generic MinLimitOrderVolume=1 不代表真实交易所 offset-specific 约束，实验仅为模拟柜台行为。新增 --gfex-only，不重跑四所；现有 default/remaining 批次不变，预检新增 ps 目标。GFEX 实现仍 UnallocatedClose，纯今观测尚未完成，混仓/跨日/非零冻结/最终结算仍未证，M3/生产准入不变。此修订待本机编译/验证。

## 39. GFEX 日内样本完成、账户与仓位费用分离及混仓验证（2026-12-13）

Owner 本机 69ba673 Python self-test PASS、M3 2/2、probe build PASS。IF 旧 run §37 的 accepted cuts 100/12025/12425，Account.Commission=28.3/56.53378/465.9911799999999，IF Position.Commission=无行/27.23378/435.6911799999999；打开后仓位累计27.23378（非独立观察到零基线），平仓仓位差408.4573999999999，account 两腿差28.23378/409.4573999999999。开仓账户差与目标仓位累计差1元，平仓账户与仓位增量差1元；Position 费用口径对比 raw 各约+0.005。与 §38 报单费候选1元相符；没有证明实际结算、首次仓位缺行不是观测零或真实申报费触发规则，不把账户差直接作为 FillReport commission。

preflight run-1797155257096414198-355601 hash f6ea6b21742cd39efa1b8e2dcabd426a33fbfa8fa9d405a23002000c26b7ba3b，TradingDay 20261211、五目标平、无冻结/活动单、8条 query trades。GFEX ps2701 run-1797155263664441579-355630 hash 2df50fd6b83212e3b9b12f91949f53ec6f87d1ba898ef34a45e4f865707bb2fd，Open 33075x3x1，普通 Close/实际 offset1 33060x3x1，raw Open 9.9225、Close ordinary 9.918、CloseToday 0，账户增量9.9275/0.005；仓位累计9.927500000000002/9.932500000000001。3 accepted cut、2 inserts、0 errors/cancel，原基线恢复；支持 pure today +0.005 候选而非普通档，半分差额不能通用化。六所日内样本阶段完成，混仓模型仍未闭合。

### 混仓判别协议（第一套 SimNow，候选工具）

7x24 当前为20261211，不能以重连伪造交易日。先利用当前10笔预期日内成交进行现有 QUICK/RESTART 两轮只读对照（实际数量以原生查询为准），不扩大生产准入。混仓另用固定第一套前置，操作者显式选择隔离模拟账户及一个普通 Close 差档合约 m2701/MA701/IF2701/ps2701；同日 seed 目标全空且未交易，查询精确费率、合约、库存、稳定截面、fresh Trader-day quote 后仅一手 Open，故意保留一手模拟仓到下一真实 Trader day。只用真实 capture，不建独立订单账本。resume 必须 supplied original run hash、PASS seed、旧 native terminal order/trade identity、当前唯一相符 PositionDetail.OpenDate/TradeID 和1手纯昨仓、新日目标未交易、其他原生保护成立。当天再开1手，得到 [today=1,yesterday=1]；普通 Close 1手并观察余仓（允许[1,0]或[0,1]）、再 Close 1手直至0；每腿各自稳定完整截面，保存账户费用、仓位费用、OpenVolume/CloseVolume 与 PositionDetail.TimeFirstVolume 原值，不把后者推定为额度。候选 raw 及 residual，不预设先昨/计费先今；费率差档当日重新核实，若不同则按本日真实值。各腿原生归属及非目标仓/其他订单成交不变，dirty cut 整体重取不重发命令；任何异常停止人工核实。新日必须大于 seed Trader day，不使用系统日期代替。故意留仓需明确操作者授权，跨日不是立即可完成验证；GFEX 一手不被允许则停止不加量。现仅工具/离线候选，未本机编译、未连接第一套或实证，不修改生产算法。冻结/真实结算/远端覆盖仍独立未证。

## 40. RESTART 历史错误回报隔离及混仓入口诊断（2026-12-13）

Owner e941f9a self-test PASS、M3 2/2、build PASS。第二套 SimNow QUICK run-1797155863561224491-356386 两轮 position/order/trade 及 detail 完成；RESTART run-1797155874934056863-356414 在 wait MD login 期间 SDK error42 停止，尚未取得原始 error callback 类型/作用域，不能断言是 MD login 或已证明历史 insert rejection。Collector wait_for 原先无条件检查任意回调 error_id，可能把其他业务的错误错归当前 phase。新增仅 SimNow read-only query-only RESTART 的 typed Trader primary insert_response/insert_error/cancel_response/cancel_error 非零错误观察分支：此会话不发送报撤单，保留 raw callback 和脱敏分类 marker，继续等待实际登录/查询响应；不宣称历史身份/日覆盖，通用 error、MD、login、query、断连和 queue failure 仍停止，不重发/确认结算。增加 unit test 覆盖分类边界，错误日志明确 domain/kind/request_id。生产路径不变。脚本可复用已完成 QUICK，RESTART 即使失败也导出独立 capture 状态及错误回调统计，不丢弃 QUICK；局部比较不提升 production seed。旧 RESTART callback 须通过本机原始文件脱敏核实。

混仓脚本本次仅输出 Usage，probe 已构建，可能是示例 first profile 不存在（仍需本机路径确认）。新增独立 binary/profile 缺失诊断；不自动复制凭据、更换前置或报单。第一套正常交易前置不可用时不执行 seed。真实混仓和回放证据尚未闭合，候选修订未本机编译运行。

## 41. 非空成交 QUICK/RESTART 原生对照通过（2026-12-13）

Owner 本机 f88c35e：replay_rejection 单测1/1、probe build PASS。复用 QUICK run-1797155863561224491-356386 (events SHA256 4f71f9fff09431f1a5730adaa504b7f1fb0e0b301adcb4f95e23a4a68314be26)，新增 RESTART run-1797156297041545592-357221 (06f416b122c3bc6710b71b951bde934f04dc30c7c4714152a976c6f16cb7d99d)，均 capture PASS、inventory_rejected=false、两轮 position/order/trade 相等、quiet_local_ingress=true、LOCALLY_STABLE。QUICK query/private/matching=10/0/0；RESTART=10/10/10，query_only/private_only/conflicts/duplicate_callbacks 均0，private_sequence_notifications=43（QUICK=0）。RESTART 收到 Trader insert_error、payload request_id=200、ErrorID=42 一次并记录一次 read_only_command_error_observations；只读未报单，证明该会话确实收到非本次命令的拒绝回报，支持 §40 对前次失败的解释；未直接核查前次原始回调，不能证明两次同一拒绝身份。

DCE/CZCE/CFFEX 各一个当日 scope，两轮均 position counter matches trade totals / conditional replay exact / joint conditional exact / explicit zero today / conditional current quota exact=1。均为已平仓日内样本，不是混仓分配验证。六所每会话两个可比较 position/order pair，SHFE 6、其余各2个零冻结方向 scope 观察，共16/会话、32/两会话（重复观测而非32独立 scope），无非零冻结证据。GFEX fee model 仍未闭合。43个通知不是43条连续消息或 replay-complete ACK；两轮稳定、10笔集合一致不证明远端全日覆盖、因果顺序、后续私有流交接或生产额度。不得因此初始化 commission_quotas。

复查当前生产源码：src/ctp_api/trader.rs Execution purpose 仍显式 QUICK（ctp 带 sequence 参数1，openctp 单参数），InstrumentProvider 非 execution 不订阅；callback.rs 对 InsertError 保存 typed observation，API request ID 缺失与 payload ID 区分；commands.rs 保存原始 echo，Dispatch 按已登记 attempt 校验，非依据等待 phase。现有验证结果不构成切换生产 RESTART 的理由，也不授权忽略生产 command error；M4 若研究 RESTART 接入须独立验证历史错误与当前 generation 的归属。本子阶段结束，不重复空仓回放。下一必要外部事实是第一套 SimNow 真实跨日 mixed seed/resume，以及非零冻结/结算证据。此修订仅记录 owner evidence，不修改源码或生产门禁。

## 42. 非零冻结与结算可获得性实验（2026-12-13）

不重复 §41 的非空回放及六所纯今费用研究。现缺少实际 working close 非零冻结、混仓真实计费和结算。新增隔离 --m3-freeze-test，仅固定第二套 SimNow 前置、显式授权、native diagnostics、全账户无活动单/冻结/特殊仓、目标平仓及一手候选合法数量。六所各一合约（SHFE rb2709 避免既有 rb2701 仓，其余 sc2701/m2701/MA701/IF2701/ps2701）。先核实精确定义和存在可区分被动价的报价，开一手，使用当次报价 UpperLimitPrice 且严格高于 bid/ask 发送一手卖出平仓（SHFE/INE CloseToday、普通所 Close）。该价格仅是研究挂单价，无法保证不成交。查询唯一工作单与完整本地截面，保存 Position/TodayPosition/PositionDate/LongFrozen/ShortFrozen/FrozenCommission 与原生 leaves，不强制冻结量等于 leaves 才采集；非目标实际数量、原订单/成交集合必须不变。只撤本实验的已证唯一订单，重取截面、确认零成交撤销及冻结释放后才最后平一手。若被动单已成交或撤单过程中已实际成交并能严格确认归属及空仓，不再发送平仓；无工作样本或无法观察释放不能标为非零冻结通过。任何未确认状态、非目标变化、拒绝、断连停止，不重报。新增脱敏 exporter --freeze，输出 working/cancel/release 原值及候选量而非生产规则。仅最小一手投机多仓，不能证实短仓、同向开仓冻结、混仓、多单/部分成交或 offset-specific 最小量。

另新增只读明确交易日 settlement availability 检查（第二套已知 20261211 可尝试）。复用已有 ReqQrySettlementInfo 和 private body/hash checker；区分 COMPLETE_EMPTY、INCOMPLETE_OBSERVATION、BODY_BYTES_MATCH，后者仅证明字节与原生回调完整相符，非逐笔费率结算验证；不输出正文、账户、原生订单/成交 ID，不确认结算。若返回真实非空结算正文，再针对实际格式及同日真实成交逐笔对齐，现有 SHFE-only parser 不推广至六所。混仓 exporter 增加同 scope 唯一仓位行 Commission 差分和账户差，缺行仍 unknown；物理库存、计费分配和报撤单费用仍独立。第一套真实跨日仍需要可用交易时段和 owner 执行。仅候选工具和诊断，不变更生产 Rust/费用/准入，未在本机编译、未报单或查询柜台。

## 43. 六所非零冻结及 CFFEX 未成交收费实证（2026-12-13）

Owner fc49ef1：两个 Python self-test PASS，SimNow lib 15/15 PASS，probe build PASS。第二套 SimNow 6.7.13，Trader day 20261211，六所各 3 insert / 1 cancel / 2 private trade updates，5 accepted query cuts；合计18/6/12、30 accepted / 4 discarded，无 SDK errors，六目标最终平仓且非目标仓保持。原生单手投机多仓的卖平工作单均 OrderStatus=3、OrderSubmitStatus=3、VolumeTraded=0、VolumeTotal=1，Position=TodayPosition=1、LongFrozen=0、ShortFrozen=1；撤单后 status=5、VolumeTotal 仍1，ShortFrozen=0、FrozenCommission=0，Position 仍1；最终平仓 Position=0。支持按工作状态过滤 leaves、反向冻结的现有 PhysicalInventory 契约；非零冻结样本只覆盖单手多仓、单一今仓和单工作单，不推广为短仓/混仓/部分成交实证。

| 交易所/合约 | run | events SHA256 | working FrozenCommission | Account.Commission 变化（挂单/撤单/最终平仓，CNY，约） |
| --- | --- | --- | --- | --- |
| DCE m2701 | run-1797156803036445603-357989 | aa487b5bcb1301703556690305b317237f888d4a6e568cf4d90c99fa88f14d6d | 0.2 | 0/0/0.1 |
| CZCE MA701 | run-1797156842454867869-358020 | 9796478f8f477f3254495f07c1b04f8eb9792318c0fa812b63827bbdb58362d6 | 2 | 0/0/6 |
| CFFEX IF2701 | run-1797156881242199369-358062 | d410d4b01a98b41f4b9a376ef543cf520d64dcfaeb58f0d788b63ff45d1ef2ed | 30.1994 | 1/1/409.6851 |
| GFEX ps2701 | run-1797156917575874619-358102 | d0a362bb16df5f6d98630f205e1de48bf2b26341c1bf6c134fea6d0025867050 | 10.629500000000002 | 0/0/0.005 |
| INE sc2701 | run-1797156960960128340-358129 | 69ded0594486954a559f5f48d3f7b8de6c39192722151f6042ed81598dd46643 | 20 | 0/0/0 |
| SHFE rb2709 | run-1797156994952020984-358168 | 9d7bffad78ad656e1e631b83958efd1b9cf65762d5349c5008062b88b1fab96c | 3.176 | 0/0/2.991 |

冻结手续费不是最终成交佣金；DCE 0.2 vs 0.1、CZCE 2 vs 6、INE 显式平今仍冻结20而成交费用0。挂单价与成交价不同，金额档不可仅由差额推断冻结算法。CFFEX 账户在无成交挂单和撤单各增1 CNY，与 §38 独立报撤单费率吻合，实证支持盘中独立费用而非 Fill commission；最终平仓增量仍含其他费用候选，真实结算未证。Reported account 承接账户报告，不把独立报撤单费虚构成成交或将累计账户费用分摊到 FillReport。半分残差仍未证。当前不引入新账户账本或收费公式。

显式日结算 run-1797156784536126791-357951，events SHA256 6fa02462fad3b702ce0f4fa4b67877ea7a438d5c2607a14099e509e54d81f5df，requested/login day 均20261211，capture PASS、terminal true、errors=[]、fragments=0、body_bytes=0，COMPLETE_EMPTY。不是结算失败，也不是实际费用结算验证；同一第二套固定日不再重复请求，待真实交易日及结算正文。

复查 project_close_rows 已只累计 Resting/Partial，终态即使 remaining>0 也不占用；dated/undated 分别对冻结与 working leaves 做完整交叉校验。扩展现有 six_market_native_projection_cross_checks_working_leaves 测试，用此次原生一手形状覆盖可平候选1→0→1，终态 leaves=1 仍存在且旧冻结未释放时拒绝投影。生产算法无需修改；新 Rust 回归待本机验证。下一必要外部事实为第一套 SimNow 跨日混仓，非零冻结基本子阶段不再重跑；不开放生产门禁。

## 44. 双 SDK 库存验收及单次跨日 A/B/C/D 组合实验（2026-12-13）

Owner e250627 在 CTP 6.7.13 / OpenCTP 6.7.11 分别运行 six_market_native_projection_cross_checks_working_leaves，均1/1 PASS；首次 OpenCTP E0061 由 SimNow 6.7.13 header override 混用导致，更换 6.7.11 头并隔离 CARGO_TARGET_DIR 后通过。基本非零冻结子阶段闭合，不重复。生产算法不变。

新增独立 --m3-path-seed/resume/finish，不改变原先一手 mixed 模式。四个普通 Close 差档合约每次只选择一个，第一套固定 SimNow 前置，隔离账户、明确两手隔夜及结算许可。A: D1 从空仓未交易目标依次两次单手 Open，记录稳定原生查询与原始成交身份，故意保留2手；D2 必须实际 Trader day 增加、两手昨仓及两条原始 trade 匹配的 position details、当日目标未成交。B: D2 Open1→Close1 (观察物理日期变化与实际费用)→Close2 (将两个候选额度均消耗为0)。C: 再 Open1，形成当日累计 Open=2、Close=2；累计差候选额度0、按顺序饱和递推候选1。此刻总持仓2，实际今昨结构不预设；如果物理先昨则两手都为今仓，仍可区分候选，不声称此刻一定混仓。D: 关闭订单会话，保存 hash-bound checkpoint；同一交易日两独立 read-only QUICK/RESTART，对照两轮目标 position/order/trade 与 checkpoint、private 回放集合。再建立独立 QUICK order session，严格核实 prior cut、原订单/成交集合、全账户数量、Commission、目标累计字段及精确费率相同，才依次 Close3/Close4，每手测费用，恢复目标平仓。若回放不同，保留诊断，不宣称覆盖；新命令只依赖重新确认的原生事实，非 replay-complete。任何证据无效或命令状态不确定，停止、人工核查；禁止自动重报或补量。实际交易日跨度及费用生效/结算仍以真实证据为准。

原生观察记录每腿物理数量、持仓/账户费用差及候选原始费率残差；不使用半分钱或一元常数选定费档，不引入生产 quota。组合序列提供路径判别而非证明一般公式，也不能单凭两个快照匹配证明未来私有流覆盖。新候选代码未本机验证，未实际下单。

## 45. 组合实验本机验证与外部连接阻塞（2026-12-13）

Owner 69bb6e7：verify-m3-path.py --self-test PASS，SimNow capture lib 15/15 PASS，probe build PASS。第一套本地 profile 起初缺失，已由 owner 配置；只读 run-1797158167635432888-364873 与 path seed run-1797158208569341518-364900 均 Timeout during connect。后者 events SHA256 d9a1f6313089fca4b56cb3ed0681bc3a00f57f856b4be75cd0d5aec0faa33a06，capture FAIL/INCOMPLETE_OBSERVATION，settlement confirmation authorized=false/confirmed=false，insert/cancel attempts=0，private order/trade updates=0，query cuts=0，error_ids=[]。未取得登录或交易日证据，未建立实验隔夜仓。2026-12-13 为周日；休市关闭仅可能原因，不证明前置地址、账号或 SDK 有误。停止当前重试，不修改生产代码，不以第二套固定日重连替代真实日切。第一套可登录且目标正常交易时再明确启动 seed；原始失败证据不作为 resume source。M3 跨日及结算实证仍 BLOCKED_EXTERNAL_ENVIRONMENT；不依赖此证据的 M4/M5 可独立推进，不宣告 M3 完成。

## 46. 研究额度与运行期职责分离（2026-12-14）

b170606：既有 ActiveRoutes.commission_quotas 没有可信生产初始化入口；候选额度计算及恢复研究移至 ExchangeRules 测试模块，生产不再维护或尝试推进空额度表。真实混仓分配未知的普通 Close 仍仅允许既有原始费用或两档实际未舍入金额相同的已证费率估算；缺证失败，不虚构零，不改 M3 外部实证要求。既有纯额度算法/边界研究保留；标准 report 的待关联、重复、首次费保持及未知档位拒绝由实际可达路径测试覆盖。本轮尚未本机编译或验证，不解除准入。

## 47. M3 只读可用性与当前规则复核（2026-12-14）

e9d9b8d owner readiness self-test PASS，17 候选采集与此前一致，20261211 rb2701 的两次第二套结算均 COMPLETE_EMPTY；实际结算仍缺证，详见 trader-checkpoint。第一套原连接失败发生在周日，当前不从 TCP 可达推断 CTP 登录、真实交易日或结算能力。

c6df718 为现有 run-m3-path.sh 增加独立 `--preflight SYMBOL FIRST_LOCAL`，仅复用原厂 probe 的 read-only/query-only/native diagnostics 及现有 verify-m3-simnow-trial.py --preflight；校验第一套固定端点，清除遗留实验和结算确认开关，不生成 orders-enabled profile，不发报撤单，不确认结算，不自动进入 seed。成功只证明当次连接与既有 preflight 条件（五目标合约空仓、无工作委托/冻结/特殊持仓、查询范围和交易日明确），不是费用有效性、目标可成交、跨日成功或准入。失败保留本机日志，不自动重试。仅用于新 seed 前，不能拿已持有 seed 的账户要求空仓；resume/finish 原契约保持。新 shell 入口尚未本机运行。

复核 §38/§43：原有设计已经记录中金所 2026-06-01 梯度申报费变更；[华西期货等转载原通知](https://www.hxqh.com/htmls/notice/20260506/ab66ade7913a47f38700103fd9a82d27.html) 与 [渤海期货完整表](https://www.bhfcc.com/customer-center-ques-details.html?id=15667) 再次支持按日、信息量、OTR、跨会员/实控关系合并、结算时扣划的语义。原官网本轮访问失败，依据为期货公司转发，非新原厂采集。2026-06-01 前旧固定1元不能当成现行规则。更重要的是已有 §43 第二套 SimNow 无成交挂单与撤单各使 Account.Commission 增1元，加上 §38 独立原生 0/0/1/1 费率和仓位费用差，足以支持该仿真环境盘中独立申报费用观察，不应降格成仅由成交残差猜测；仍不能证明生产期货公司最终收费、计费时间或半分残差。继续将独立费用与 FillReport commission 分开，不构造交易所级申报费账本。

GFEX 真实普通 Close 计费分配未裁定；即使公开费率通知区分平今/普通档，也不能推断柜台物理扣减顺序或动态计费额度。多晶硅曾有按合约/日期调整最小开仓量的规则（[2026-04-02 转载](https://www.gjqh.com.cn/ws-2003417-c0002_54-cn/news_92740.shtml)）；历史公告不当成当前 PS2701 有效参数，不能将 SimNow 单手测试或 generic MinLimitOrderVolume 推广为实盘 offset-specific 许可。保持 §46 运行期不维护未证 quota，不为获得样本修改生产代码。

下一次仅运行第一套只读 preflight；owner 独立授权后方可建立新 seed（现有方案 m2701 优先作为最早独立判别样本，不把单一市场结果推广至其他交易所）。无可匹配结算正文前不解除 M3 外部证据门禁。未执行 SDK、未访问账户、未修改 Core 或 Rust 生产实现。

## 48. M3 以真实交易日为预算的原厂验收矩阵与冗余计划（2026-12-14）

Owner 要求一次日切覆盖尽量完整的实际经济事实，不能每次只设计一条最小路径、遇问题再等一日。主线 SimNow 原厂6.7.13，TTS 挂起；禁止把模拟行为当生产交易所规则，禁止未经明确授权操作账户。

### A. 同一交易日并行准备、柜台命令串行隔离

- 已有 DCE m2701 两手 long seed，20261215，capture simnow/run-1797255438262304668-520552，SHA256 713ab95c1b36e6829b6f30a16f3e61e7775367b319ee084a5c41c1b023ac7093。保留原样，绝不再次 seed。
- 在 20261215 实际交易日结束之前，争取在第一套隔离账户另外建立 CZCE MA701、CFFEX IF2701、GFEX ps2701 各两手 long 的独立 path seed。三个是不同交易所证据，不是可相互替代的同所备份；每个独立 capture/hash、前后 fee 与库存、实际可成交时段、单手限制、非目标仓/原有成交完整保留。MA701 可尝试夜盘可用时段；IF/ps 在其实际日盘可用时段。以 fresh quote/真实柜台为准，不为赶窗口改交易日或跨合约替代。原厂 path 已支持上述四合约和其他非目标仓的稳定截面；不要再用要求五目标空仓的初次 preflight。逐个显式授权、先查看成功摘要再做下一项，非并发 SDK session。额外最大6手、合计8手；高价合约需独立核对模拟保证金/可用资金及权限，不能因模拟账户就跳过资金限制。没有明确授权不执行。任一未知提交、残仓/冻结或异常立即停止所有命令，保留其他已成功 seed；仅已证零 insert/无状态变化的局部拒绝，另经独立只读证据可转下一目标。不上自动补单、不擅自放大手数。
- 真正同所备用：另选可交易、差档、独立合约（非原样本），须先取得实际 instrument/fee、品种及合约适用性、保证金、报价与订单权限证据，再扩展工具白名单；当前尚无这些真实柜台证据，不列为已通过备用。后续 D 节补充候选入口。重复同一合约 seed 会污染原成交身份及额度，不允许。现有四路最大8手是最小多市场覆盖，不宣称已实现同所冗余。若资源充足，增加第二个差档合约作为备份、并为短仓对照专门独立账户/合约设计，不在原 long seed 上混开破坏隔离。
- SHFE/INE 显式今昨是另一类，需独立 dated inventory（纯今/纯昨/混仓、买平/卖平、显式3/4、错档/超可用拒绝、多单及部分成交）。现有多品种 rollover 仅 SHFE，要求账户不含其他仓且包含工作委托，与当前四路路径的全账户无冻结门禁不相容；不在第一套现有 seed 账户混用，不能把 TTS 样本当原厂通过。优先独立授权的可真实切日模拟账户；若无，记录外部条件，后续一轮集中补齐，非每日新增单例。

### B. D2 经济与生命周期独立并共享原始证据

每个 seed 新日只读 observe，验证其独立原始 trade identities、2 昨仓、无当前目标成交/活动/冻结、原厂 hash；跨会话账户绑定未证须保留限制。新日采集原日结算正文与确认状态、当日账户/持仓/明细、精确 fee 与 instrument，费率差档不再成立则不提交。按原 path：Open1→Close1→Close2→Open1，累计开2平2但递推剩1。不要预设物理先今或先昨，分开比较 actual buckets、offset、position/account commission、报撤单收费与候选额度。保存最后 accepted cut（原始完整 query、费用、order/trade、detail、hash）。同一真实 Trader day Finish Close3→Close4 回到 flat；累计模型、递推模型、物理扣减模型均计算残差，不用单个匹配自动选规则。CFFEX 报撤单费用独立，GFEX 可能存在 offset 最小量/差档与残差，不因失败改量。
同日 QUICK/RESTART 两轮对照优先；若独立只读 replay 崩溃/失败，不应浪费已取得的经济 checkpoint。d6d4add 新的显式 --finish-economic-only --confirm-settlement ... 仅在已核实正常 --finish 停止于只读阶段、零 final insert 时，由 owner 选择；原 native finish 同日 source hash、稳定截面、订单成交集合、非目标量、账户及仓位费用与费率重验均不改，不盲目重试。单独标记 replay evidence deferred；如果原 final command 已进入 SDK 或状态未知，禁止此入口。只读验证不等于 replay-complete。任何命令结果未知或 source/hash/day 不匹配继续阻塞，保留证据、只读重查；不自动恢复或清理。原 finish 仍严格要求两轮独立 capture 成功。
cf494c3 settlement 脚本新增显式第一套 local profile 参数（固定两套合法端点之一），不再默认错取第二套固定日账户的结算作为本次 seed 证据；按实际 seed day、resume day 分别取得下一日结算（正文空只记录 COMPLETE_EMPTY；必要时另查确认状态、查询时点；不重复确认、不发订单）。同账户关联、逐笔 TradeID/OrderSysID、开仓日期、数量、价格、交易所、实际费率观测时点、原生结算行及报撤单费分别校验；没有逐笔结算/有效时点证据不得虚构历史 Fill commission。原始文件留本机。

### C. 覆盖与余量

六所日内纯今、单手多仓冻结/释放及非空回放已观察，不重复作为主任务；仍需方向镜像（空仓买平）、多手/分批、多个同时工作平仓、部分成交后的 leaves、混仓平仓、组合数量与额度重置。短仓及多手对照需要新测试能力，不能借现有仅支持 long/每腿1手的脚本宣称完成。CFFEX/GFEX 若行情或数量限制阻止，独立记录并使用事先核实的备用合约/不同交易日；DCE/CZCE 的结论不推广。测试矩阵采用等价类+边界，而非全笛卡尔积。时间预算优先 seed/源数据与下一日同日不可再现的经济路径，回放/离线判别、归档、Core fixture 可随后处理。原厂实际 Core 标准消费者另用真实经济可表达的报告/持久化，当前 native probe 不是 Core；首次接入历史持仓与 Core restart 分开。生产发送关闭，依赖 pin 不改；所有候选脚本尚待本机验证，暂无新增在线采集或交易。未闭合项不计 PASS。

### D. 本轮新增的同所备用与只读预筛

39abf00/e61b38c/1a20d2a 增加 path-only 明确候选 m2705/MA705/IF2703/ps2705，对应 DCE/CZCE/CFFEX/GFEX；现有普通单手和旧 preflight 范围不扩大。候选名称不代表实际挂牌或可交易。f445158/bb2eb17/64679f5 新增 --screen SYMBOL FIRST_LOCAL，实际只读合约/精确费率/账户和持仓委托成交 query，验证完整终结、身份、无目标已有成交或持仓、全账户无活动单/冻结/特殊仓、单手数量元数据、两档费率差异与可用资金正值；输出 SCREEN_ELIGIBLE 只是筛选，非保证金充足、行情可成交、结算或准入证据。筛选可串行执行且任一失败继续其他只读样本，不自动 seed。备份仍需独立实际 seed 及下一日 source/hash；保留最多每所2个合约各2手，按实际资金与明确授权选择（8个合约全部建立时总16手含原DCE2手，不默认执行全部）。同所备用与不同交易所覆盖分开。screen synthetic 自测包含有效差档、同档、最小量2及跨合约 rate 拒绝；Rust 白名单单测确认两候选独立。所有新候选待本机编译和实证。旧 M3 seed 已存在，不重复。由于 finish rechecks 全账户订单/成交集合及费用，D2 **必须逐合约完成 Resume→同日 replay→Finish 后再执行其他合约的交易**；可预先批量只读 observe 所有 source。若某一 case 状态不明，停止该账户所有命令，不能以其他合约名义绕过。只有独立账户或经只读证明清楚的非命令局部失败才有继续空间。SHFE/INE 与短仓、多手/部分成交的专用能力仍待实现和独立隔离账户；不把这轮八个 long 候选当完整六所覆盖。

## 49. 六交易所独立费用覆盖矩阵（2026-12-14）

Owner 指出 §48 仍把费用类型作为全市场共用覆盖项，不能据此得出每所完整验收。修正：交易所是规则来源之一，合约/品种/交易日、客户实际费率及期货公司政策是适用范围；CTP 返回的账户费率不等同交易所公告，SimNow 盘中实际差分不等同客户最终结算。每所独立建立费用 coverage，不以其他所的成功样本填补。此节优先于 §48 中单纯按四市场主/备合约推进的计划；同品种不同月份是可执行性/样本冗余，不必然是计费模式冗余。

### A. 当前已知缺口（仅仓库既有样本，非全市场费率普查）

| Exchange | 金额 A>0,B=0 | 按手 A=0,B>0 | 同档混合 A>0,B>0 | 显式零 A=B=0 | 非成交报撤/申报费 |
| --- | --- | --- | --- | --- | --- |
| SHFE | rb2701 已观察 | 待查/补证 | 待查/补证 | 待查/补证 | 待查/补证 |
| INE | 待查/补证 | sc2701 已观察 | 待查/补证 | sc2701 平今盘中零已观察 | 待查/补证 |
| DCE | 待查/补证 | m2701 已观察 | 待查/补证 | 待查/补证 | 待查/补证 |
| CZCE | 待查/补证 | MA701 已观察 | 待查/补证 | 待查/补证 | 待查/补证 |
| CFFEX | IF2701 已观察 | 待查/补证 | 待查/补证 | 待查/补证 | IF2701 无成交报/撤各1元盘中观察，最终结算待证 |
| GFEX | si2701/ps2701/lc2701 已有费率观察 | 待查/补证 | 待查/补证 | ps2701 平今费率字段为零，盘中存在0.005残差，实际零未证 | 待查/补证 |

上表“已观察”不是最终结算通过或该所所有品种有效，准确口径与来源见 §32、§35–38、§43 及 trader-checkpoint。所有未覆盖格都须显式关闭或标注缺证；禁止以“未找到”替代“不适用”。

### B. 费用类型与正交边界

A 是 RatioByMoney，B 是 RatioByVolume，按同一个真实 offset fee tier 分类，raw=成交价格×合约乘数×成交手数×A + 成交手数×B。开仓、普通平/平昨、平今分别分类；同一合约不同档分别按额、按手，与同一档 A/B 同时非零是两种不同测试。“混合”也不等同今昨仓分配或成交费+申报费。显式零费率是有效完整零值；空响应、字段缺失、无效值、适用期未知、结算残差不能用零代替。费率相同的 Close/CloseToday 不区分额度模型，但仍可作为同档费用与物理分配对照。每所同时覆盖费用方向对称性、价格/乘数/数量变化、单笔多手 vs 多笔一手、部分成交、Money 表达与分位/累计差异、费率更新/交易日切换、重复回报只计一次、旧费率与历史成交恢复。按明确支持的合约/投机范围与生效条件设计，不自动扩大套保/做市/期权/交割等未承诺范围。

独立报撤/申报费不是成交费的第五个 RateTerms 算术模式，而是独立经济事件维度。每所核对现行申报费规则及适用合约、实际计费事件/信息量、豁免/门槛/比率/梯度、盘中预收与最终结算、普通订单/撤单（含零成交）、部分成交后撤单、拒绝、重复回报、不收费对照；不将盘中 Account.Commission 残差硬编码成 Fill commission。SHFE 有申报收费合约及规则（https://www.shfe.com.cn/publicnotice/notice/202407/t20240719_802019.html），INE 规则列有申报费与撤单费（https://www.ine.cn/regulation/ineregulation/rules/202610/t20261012_833676.html）；两者已足以否定“只有 CFFEX 需要研究申报费”。既有 §38 中金所梯度规则与仿真1元差异保留。逐所核对生效公告，不把旧公告当当前合约费率表；大额/高频梯度边界通过离线 fixture 验证，禁止为达到阈值制造大量实际报撤单。

### C. 验收状态必须分层

每个 Exchange × fee type × 适用档的证据记录独立包含：规则来源/生效日、原生 SDK 精确查询及作用域、实际成交/报撤及稳定截面、最终结算行/对账、Nautilus 标准报告/Cache/Portfolio/重复恢复的离线或真实消费者测试。状态区分 RULE_VERIFIED、RATE_OBSERVED、INTRADAY_OBSERVED、SETTLEMENT_VERIFIED、CORE_FIXTURE_PASS、CORE_ONLINE_OBSERVED；这些不是可互相替代的总分。若有适用规则及真实可用样本，取得对应证据；若规则明确不适用，记录具体依据、品种/账户/交易日范围为 NOT_APPLICABLE；若无实际费率样本或仿真不实现，则 NO_SAMPLE/SIM_UNSUPPORTED（必须有相应依据）或 UNPROVEN，不得标 PASS。所有可表达的数值模式（含双非零、显式零、缺失、越界及计费分配）均需六所独立离线回归，synthetic 不能冒充实证。现有 production rate facts/ExchangeRules/commission/standard Core consumer 仍为验证对象，不新增并行费用账本。

### D. 修订执行顺序与余量

首先做六所费率样本覆盖清单：按实际挂牌品种挑选不同品种及必要的不同合约月份，使用现有精确只读查询保存六费率字段、定义、日、范围、SDK hash；按三个档逐一分类，选每种有证的主样本+至少一个独立可用备样本（若客观可得）。不得用同一品种的远月默认覆盖新费率类型；候选名称非实际有效费率。交易所申报费查询不能沿用当前 IF2701-only gate 作为全市场通过；需按 6.7.13 接口及六所作用域补齐独立只读采集/离线诊断并先验收。批量筛选不报单，原 m2701 20261215 两手 seed 保留。

把可在同日完成的数值收费/零费/挂撤单、部分成交与量价对照优先安排在非留样目标、隔离账户上，可沿用已确认的日内原始数据，不为每一种费率重复隔夜。必须依赖昨仓及费用分配/日切重置的才预先建立跨日主备样本；在同一日切前同时安排普通 Close 和 SHFE/INE 显式今昨适用类、长短方向、需要结算的样本。区分已支持的 long/单手 path 与仍需实现的短仓、多手、显式 dated inventory；现有八候选不构成全部覆盖。准备与读取可批量，实际命令严格串行且账户级隔离、资金/最小量/报价检查、授权与未知命令停止门禁保持。下一日优先实际经济序列与结算可获取性，失败只读回放单独保留，不阻断有明确原生状态的经济路径。暂不基于猜测挑定全市场合约表或自动发单。本节仅修正测试设计和验收标准，尚未补齐全部采集器/fixture、未重新查询/交易、未改生产源码。完成各所覆盖清单并验证采集能力后，再明确集中留样计划；不能继续沿用八个普通 Close 多仓合约宣称全面完成。

## 50. 六所费用普查第一批候选、规则证据及补充入口（2026-12-14）

### A. 公开规则证据与样本选择

本轮复查所得为规则/费率模式存在性的依据，不作当前全部合约费率表。交易所原文与期货公司转载/客户标准分开；实际日、具体合约、账户的有效收费仍以适用公告、原生费率及结算核对为准。

| 市场 | 规则证据 | 新增候选方向 |
| --- | --- | --- |
| SHFE | 2026-11-27 瓦楞原纸上市通知（https://www.shfe.com.cn/publicnotice/notice/202611/t20261127_834270.html）明确金额档、平今免收及申报费；2025-04-23 黄金合约调整通知（https://www.shfe.com.cn/publicnotice/notice/202504/t20250423_827618.html）明确指定合约按手，不能推广到当前其他月份 | rb/hc 与 au/ag/al/sp，不同品种及月份 |
| INE | 交易规则（https://www.ine.cn/regulation/ineregulation/rules/202610/t20261012_833676.html）、结算细则（https://www.shfe.com.cn/regulation/ineregulation/businessmethods/settlement/202606/t20260622_832188.html）、2024申报费调整（https://www.shfe.com.cn/publicnotice/notice/202405/t20240522_801754.html）；历史 sc 单手开/显式平今零样本见 §35 | sc/nr/lu/bc/ec；金额档待实际查询 |
| DCE | 大商所发〔2024〕241号转载（https://www.bhfcc.com/customer-center-ques-details.html?id=9675）、2024-10-25 扩大申报费范围转载（https://www.bhfcc.com/customer-center-ques-details.html?id=10750）；期货公司历史费率公示（https://www.sywgqh.com.cn/Pc/Aboutus/Public_Info/history_fee/130029.html）含 a 按手及指定 jm 金额档，非当前交易所费率 | m/c/a/y/i/jm/j/p/jd |
| CZCE | 2026-06-05 夜盘规则转引（https://www.hongtaqh.com/wsyyt/sxftz/202606/20260603_11973.html）FG 按手、SA 按金额、PR 平今免收；郑商函〔2024〕302号及该期货公司 CTP 盘中预收、盘后重计说明（https://futures.hnchasing.com/newspage/20240522141722002704） | MA/SA/FG/RM/SR/PR/AP |
| CFFEX | 既有 §38 2026-04-30 梯度申报费通知（原链接本次重开失败，不声称重新核对官方全文）；期货公司 2026-11-26 客户标准（https://cfc108.com/zxjtqh/kfzx/rszn/gssxfgs/index.shtml）股指金额、国债按手；2026-11-11 申报费汇总（https://jrapp.jrqh.com.cn/detail/6317）包含股指和国债分档 | IF/IC/IM/T/TF/TS/TL |
| GFEX | 广期所公告〔2026〕71号转引（https://www.hsqh.net/col237/23603）氢氧化锂金额档、平今免收和申报费用规则；申报费业务指南的期货公司汇总佐证（https://www.hicend.com.cn/h5/CommonArticleDetail/9722），另见 §38 | ps/si/lc/pt/pd/li；尚无有效按手期货样本，不把期权按手费率作为期货覆盖 |

六所均有申报费研究需求；部分来源为历史或转载，具体适用合约和交易日仍待逐条核实。未取得同一档 A/B 同时非零的六所实际客户期货样本，不以“按手或按金额皆存在”代替混合，不以查无样本推导规则不适用。GFEX 按手尤其待证。交易所及期货公司规则需与实际 SimNow 行为分开，不将盘中固定金额或累计残差解释为真实规则。

### B. 批量只读普查

e7aa212 修补 §48 备选合约在 simnow.rs 外层 order_experiment gate 未同步的问题（仅 path_trial 扩展，不改变旧 mixed）；b8bac49 扩展既有 SDK 原生独立 order commission 查询至六所明确合法交易所+精确候选，仍限制 SimNow 6.7.13 --read-only/query-only、已登录、普通费率查询同时开启，无生产修改。

691497e/5fe1e07 新增 tests/regression/run-m3-fee-survey.py。候选数 SHFE8、INE7、DCE10、CZCE9、CFFEX8、GFEX8，共50；每所2个独立申报费 probe，共12。逐次独立只读进程、明确第一套端点和 orders_enabled=false、清除继承 CTP_ 开关；不确认结算、无交易。检查 SDK pin、summary 和完整 native query、实际 Trader 日、精确 futures 定义、InvestorID 关系、scope、提交 marker、六费率字段和四个独立 order rate 字段；每次保留本机日志与 capture/hash、更新私有 survey.json。按每所/实际日/offset 分类 MONEY/VOLUME/MIXED/ZERO 并列出不同 product/contract；空响应不是零也不是不适用。申报费 probe 与普通费率 probe 独立，前者失败不能否定另一已验 capture。两次连续缺登录即停止，保留部分结果；可 --exchange/--kind/--only 明确补缺，不自动重试；--review DIRECTORY ... 离线重读原始证据、核对已记录 hash 并按真实日合并，不连接。缺失/异常数据按 UNPROVEN 或 NO_COMPLETE_CAPTURE 保留，不宣称全挂牌清单或费率有效期；两会话账户关联仍非密码学证明。六所 synthetic self-test 包含四数值类型、无效数值、跨合约拒绝、完整空回包及正 order fee，非 Core fixture 亦非实证。上述候选尚待本机编译、自测、实际采集。当前仅第一批50候选，不能宣称全品种普查完成。

原 m2701 两手 seed 继续保留，实际日 20261215 后续 observe/resume/finish 不因新普查而取消。其他新样本必须先根据实际普查结果选择不同 fee mode/offset/主备，并考虑资金、流动性、隔离账户与实际日切窗口。明确 SHFE/INE dated/长短、多手、真实结算和 Core 费用模式验收仍缺实现/实证；不自动 seed，不开放生产发送。

## 51. 六所分层复核与采样排程（2026-12-15）

### 51.1 规则台账

以下每行限期货和列明品种。RULE_VERIFIED 只用于能核到原文的特定历史条款。转载、汇总和参数页用于发现冲突，仍需原件、后续修订链、账户类别和客户费率通知。不得按网页发布日期切换客户费率。六所当日完整规则链、实际客户协议均 UNPROVEN。

| 所 | 成交费条款与冲突 | 独立申报事件与适用范围 |
|---|---|---|
| SHFE | [上期发〔2024〕186号](https://www.shfe.com.cn/publicnotice/notice/202405/t20240529_801782.html) 的历史适用条件 RULE_VERIFIED。5 月 31 日起 rb/hc 除 1、5、10 月外普通及平今按万分之 0.2，交割月前第二月首交易日起万分之一。不能据此推 rb2701。 | [177号转发](https://www.glqh.com/jygg/45975.jhtml) 6 月 3 日交易日起调整，[后续公告](https://www.shfe.com.cn/publicnotice/notice/202407/t20240719_802019.html) 按合约核对。 |
| INE | SC 依次查 [29号](https://www.shfe.com.cn/publicnotice/notice/202603/t20260309_830635.html)、[61号](https://www.shfe.cn/publicnotice/notice/202605/t20260515_831715.html)、[79号](https://www.shfe.cn/publicnotice/notice/202606/t20260623_832255.html)，2026-03-11、05-19、06-25 起的各次调整。最后一项含 SC2701、02 平今免收，历史条款 RULE_VERIFIED。[12 月参数线索](https://chinaexchangecirculars.com/zh/parameters/ine/sc/) 平今 10 与仿真 0 冲突。 | [2024-06-03 起申报费](https://www.shfe.com.cn/publicnotice/notice/202405/t20240522_801754.html)，[规则](https://www.ine.cn/regulation/ineregulation/rules/202610/t20261012_833676.html) 区分申报和撤单。 |
| DCE | [豆粕参数线索](https://www.9qihuo.com/shouxufei/m) m2705 每手 1.5，缺 m2701 当日原始通知。 | [大商所发〔2024〕241号转载](https://www.jyqh.com.cn/uploads/202405/23/240523051102562.pdf)，2024-06-03 起分合约按日分档，m 须核最新表及客户范围。 |
| CZCE | [郑商函526号转发](https://www.yhqh.com.cn/col420/11119.html) 2023-07-19 夜盘 MA 两档万分之一，[MA701 参数](https://chinaexchangecirculars.com/zh/parameters/czce/ma/) 与仿真按手差档不一致。 | [调整通知转载](https://www.jtqh.cn/index.php/qtnr/xwggxq/249.html) 2024-05-31 夜盘起，MA 不借用 m 的档价。 |
| CFFEX | [中金所发〔2023〕16号转载](https://www.ccbfutures.com/main/a/20230317/60122.shtml) 2023-03-20 起 IF/IH/IC/IM 平今万分之 2.3，仿真 IF 万分之 3.45。 | [2026年23号转载](https://www.hxqh.com/htmls/notice/20260506/ab66ade7913a47f38700103fd9a82d27.html)，6 月 1 日起按合约日汇总报撤（含市价、FAK、FOK），跨会员和实控合并，信息量除以有成交的报单数再减一，无成交分母取一，结算收取。 |
| GFEX | [调整报道](https://news.smm.cn/news/103992555) 2026-07-09 起 PS2607 至 2706 普通/平今万分之 1/2.5，LC 万分之 1.6/3.2，与仿真不符。 | [PS 上市通知转发](https://www.hicend.com.cn/Pc/CustomerService/CompanyAnnouncement/12779) 2024-12-26 起按日，无成交走高比率档，可次日收取。 |

[2026-09-01 六所辅表](https://www.scqh.com.cn/upload/files/base/j/t/714.pdf) 只作为 test-m3-declaration-fees.py 的离线假设。各档按增量条数计，以下金额对依次为申报成交比 ≤2 和 >2 的元/条。

| 合约族 | 免费条数 | 后续各档上限与金额对 |
|---|---:|---|
| rb | 4000 | 8000 1.5/3，40000 7.5/15，以上 25/50 |
| sc | 4000 | 8000 1.5/3，40000 7.5/15，以上 25/50 |
| m | 4000 | 8000 0/3，以上 6/15 |
| MA | 4000 | 8000 0/3，以上 7.5/15 |
| IF | 2000 | 4000 0/2，8000 4/6，以上 6/8 |
| ps | 4000 | 8000 0/1，以上 2/5 |

逐所均须再核客户合并、套保/做市豁免、撤余量、柜台拒绝与交易所拒绝是否纳入、计费日及收取日。不能把本地拒绝计成交易所信息量。严禁冲击真实门槛。6.7.13 ReqQryInstrumentOrderCommRate 只有 BrokerID、InvestorID、InstrumentID 选择器。返回另看交易所、投资单元、投资者范围、套保标志和 OrderCommByVolume、OrderActionCommByVolume、OrderCommByTrade、OrderActionCommByTrade。§38 IF2701 返回 IF 全体、空所、投机行 0/0/1/1，保留产品级事实。其适用关系、事件单位和与梯度的对应均未证。其他五所该查询 NO_SAMPLE。

### 51.2 成交费 72 格与实际费用证据

每格第一层 R 为 RATE_OBSERVED，N 为 NO_SAMPLE。第二层 I 为 INTRADAY_OBSERVED，指观察到账户差分，星号表示有残差，问号表示无法区分等价档。无 I 的格子盘中归因 UNPROVEN。普通市场平今列 I 指纯今仓 offset 1 与该候选比较，不能推广成交易所接受 offset 3。平昨无第四组原生费率，显式 4 以 Close 档作离线候选，实证另列。每格分别继承 §51.1 的规则和客户证据限制、第一套普查 BLOCKED（未授权）、最终结算 BLOCKED（缺对应正文）、实际标准消费者 UNPROVEN。离线层见 §51.4。不因缺样本标 NOT_APPLICABLE 或 SIM_UNSUPPORTED。

| 所 | 档 | 按额 | 按手 | 同档双正 | 双零 |
|---|---|---|---|---|---|
| SHFE | Open | RI* | N | N | N |
| SHFE | Close | R | N | N | N |
| SHFE | CloseToday | RI*? | N | N | N |
| INE | Open | N | RI | N | N |
| INE | Close | N | R | N | N |
| INE | CloseToday | N | N | N | RI |
| DCE | Open | N | RI | N | N |
| DCE | Close | N | R | N | N |
| DCE | CloseToday | N | RI | N | N |
| CZCE | Open | N | RI | N | N |
| CZCE | Close | N | R | N | N |
| CZCE | CloseToday | N | RI | N | N |
| CFFEX | Open | RI* | N | N | N |
| CFFEX | Close | R | N | N | N |
| CFFEX | CloseToday | RI* | N | N | N |
| GFEX | Open | RI* | N | N | N |
| GFEX | Close | R | N | N | N |
| GFEX | CloseToday | R | N | N | RI* |

可复算来源为 run-m3-fee-survey.py --historical，第二套 20261211 请求 16 的 9 个有效观察，8 个合约，19 格，余 53 格无样本。以下 events SHA256 前缀只定位费率，同合约成交另见 §32、35–39、43。

| 合约 | Open / Close / CloseToday | 前缀 |
|---|---|---|
| rb2701 | 额 0.0001 同档 | 3bdbfa593a8c |
| sc2701 | 手 20/20/0 | aba1cfaf10b4 |
| m2701 | 手 0.2/0.2/0.1 | 13b5c0ebfcd3 |
| MA701 | 手 2/2/6 | 2af866f301ee |
| IF2701 | 额 0.000023/0.000023/0.000345 | 701d7d2f0995、d4d6f0f5273d |
| si2701 | 额 0.0001 同档 | b792216092ef |
| ps2701 | 额 0.0001/0.0001/0 | ca59e5979243 |
| lc2701 | 额 0.00008 同档 | 6d8020f025ff |

### 51.3 实物、委托与恢复

I 同上，按行限已有合约。日内均有投机多仓、一手、纯今，工作单为单笔无成交、冻结非零、撤后释放。最后列是对应报单和撤单两段账户差，零也不能排除结算收费。

| 所 | 开/实际平 | 账户差 CNY | 单工作单冻结/释放 | 报/撤 |
|---|---|---|---|---|
| SHFE | I 0/3 | rb2701 一手 3.041/约3.040，两手 6.082/约6.080 | I rb2709 | 0/0 |
| INE | I 0/3 | 20/0 | I sc2701 | 0/0 |
| DCE | I 0/1 | 0.2/0.1 | I m2701 | 0/0 |
| CZCE | I 0/1 | 2/6 | I MA701 | 0/0 |
| CFFEX | I 0/1 | 28.23378/约409.4574 | I IF2701 | 1/1 |
| GFEX | I 0/1 | 9.9275/0.005 | I ps2701 | 0/0 |

SHFE 另核 56a864ac4372，20261211，rb2701 买开 3036、卖平今 3035，一手与两手各一轮，两手单各有一条两手成交，金额与按额候选相差约每手 0.005。该样本已覆盖单笔多手，未覆盖分批成交。其余五所同类单笔多手 NO_SAMPLE。

六行各自未闭合的列如下，离线覆盖不能改写实证列。

- NO_SAMPLE 为持空头的同组实验、单笔多手分批成交、多个同时工作、部分成交撤余、超可平量柜台拒绝和拒单收费。DCE 另有两次一手建仓，不能充当一单两手。IF 平仓仓位差约 408.4574，账户多约 1。ps 平今原生零与盘中半分并存，两者不作固定加收解释。
- UNPROVEN 为纯昨、混仓、SHFE/INE 显式 4、其他四所普通平的扣减顺序及计费额度、同日重连逐合约一致性。旧 QUICK/RESTART 只证明相应流样本。其他市场的显式 3/4 和沪能普通 1 只做离线准入反例，不主动制造拒单。
- BLOCKED 为实际跨交易日恢复、进程重启后历史金额、最终结算和真实 Cache 恢复链。日切只认 Trader TradingDay。第一套 m2701 两笔一手 3117、累计 0.4，最近观察仍 20261215，明细匹配、今 2 昨 0，保留原样。TTS 不动。

### 51.4 标准消费者边界

锁定 Nautilus 663695d 的 common/clients/execution.rs、live 的 execution manager 与 execution/reconciliation/orders.rs 中 reconcile_fill_report 是验收入口。原生 Trade 没有逐笔 Commission，Position 与 Account 为不同口径累计数。不能从两次登录的费率相同推出期间恒定。缺原费用时不能用当前费率回填，无法构造可信的必填 Money 时保留报告覆盖缺口。独立申报费也不能写进 FillReport。Reported Account 可保留柜台快照，但其余额变化不提供独立费用事件的归属。

- 六所每格均有 CORE_FIXTURE_PASS，限 six_market_fee_matrix_projects_standard_fill_reports 在两套 ABI 下各 192 组，逐格离线范围为双方向、两手、四种金额模式、按原生费率字段投影到标准 FillReport。每组先断言缺费率不可构造新报告，再经 reconcile_fill_report、Cache.update_order，撤去费率后按原成交重建，复报无新事件、累计成交两手、仅一条交易 ID、佣金与原值一致。普通平在无法证明额度时只测同档可表达情形，显式平昨用 Close 档，显式平今用 CloseToday 档。不同档的普通混平、未知原费用、新旧费率交界不在这项结论内。
- OrderStatusReport 表达订单状态和量，PositionStatusReport 表达方向与量，均不能独立恢复逐笔费用和今昨计费额度。物理可平和委托冻结按 src/execution/inventory.rs 的双向测试独立验收。用已有标准 LiveNode、Reported Account、Portfolio 和持久化场景验证相应接口，不能把专项计数填入 72 格。未在线跑标准 ExecutionClient，实际跨日重启、Portfolio 差分和同笔重放的最终结算仍需另证。
- 对账以原交易日完整成交查询、原订单/成交身份和当日已存费用为基线。先保留 Cache，重启后比较订单累计成交、仓位方向与数量、账户报告及 Portfolio，再重复同一批回报，检查数量、Money、交易 ID 集合不变。跨日同号先验交易所、合约、账户、原始交易日和归属。流覆盖、查询稳定、历史身份、金额和 Core 应用分别出结论。不得为绕过差异重写 Core 或另存一套经济账。

### 51.5 第一套实验排程（未授权）

[申万期货 2026-07-03 口径](https://funds.sywgqh.com.cn/Pc/Customer_Service/Help_center/jsjg/124301.html) 区分沪能可选今昨、大连同编码同合约先开后平、郑广分档，不能导出全部扣减算法。结合[外部切片及规则研究](../architecture/exchange-rules-study.md)，DCE/CZCE 的昨今今扣减与今今昨收费是待复现的分离反例。以下假说独立验算，每项主备互换前均核实合约、持仓和资金，不能把同品种两个月当作两种收费规则。

| 所 | 主 / 独立月备选 | 隔夜目标与判别 |
|---|---|---|
| SHFE | rb2701 / rb2705 | 选一空 2，隔日再空 1，显式 3、4 各自核桶。等价费用不区分档，另筛差档品种。 |
| INE | sc2702 / sc2701 | 选一空 2，隔日再空 1，先 4 后 3，分别验证普通费与平今免收候选。 |
| DCE | m2701 / m2705 | 已有多 2 锁定，只做原路径观察、续测和收尾。备选留给空仓多手、差档与昨优先对照。 |
| CZCE | MA701 / MA705 | 多 2，区别先开先平与当日开仓计费额度。 |
| CFFEX | IF2701 / IF2703 | 多 2，分别比较先开先平、两种额度模型和独立报撤影响。保证金不足则保留缺口。 |
| GFEX | ps2701 / ps2705 | 多 2，比较按物理扣减与计费额度，平今候选零和半分残差分列。 |

按本仓库 config/calendar 六所 schedule.toml，日盘连续交易交集为北京时间 09:30–10:15、10:30–11:30、13:30–15:00。计划留出开收盘及故障核实时间，09:35–10:00 先处理留样，10:35–11:15 验证普通平，13:35–14:30 显式平仓和检查余量。不得跨休市盲跑。结合[螺纹钢标准合约](https://tsite.shfe.com.cn/jrysp/46/19.pdf)、[原油合约](https://www.ine.cn/products/futures/energyandchemical/sc_f/)、[甲醇细则](https://www.czce.com.cn/cn/uploadfile/2024/02/07/20240207154824122.pdf)、[多晶硅手册](https://www.gfex.com.cn/gfex/djgcpjt/202412/8d772a1c60c7412fa9de15ed228db70c/files/52ded080cb7640d8bc2a969f17ee7dbd.pdf#page=27) 核条款。sc2701 最后交易日 2026-12-31，先筛 02。郑商所[2026 年第 171 号适用条款](https://www.czce.com.cn/cn/content_file/flfg/zcjywgz/pzxz/2026/11/c82b1ca79d25459bb3536cf5693c6a22.pdf) 自 2711 及以后，不能倒套 MA701。

1. 只读许可后先核第一套登录日、结算确认状态、留样与未完成订单，再分所抓目录及深度，优先差档、成交活跃、可兼容原生限价量的主备。用精确成交费率、独立报撤行、保证金、交易状态、双边价量、涨跌停与过期日复筛。交易窗口只用已核实的品种交易日历及实际连续交易阶段，优先六所日盘交集，夜盘不假设 IF 参与。无有效报价、临交割限制或最小量超上限均换独立备选。非白名单品种只读。
2. 仅在独占账户、授权范围和资金预算明确后制定下单清单。默认一所一主，含留样最多隔夜 12 手。若需主备同时留样，另列预算，最多 12 个合约各 2 手，串行混仓峰值另加 2 手。手数不能代替金额。每合约每方向按核实的保证金基价上界 × 乘数 × 绝对金额率 + 按手保证金，再乘该阶段最大持仓及未成交开仓量。对所有合约求和，不计组合抵扣，另预留手续费、申报费、价格变动及操作安全余量。相对费率须先取得基准。按既有占用与可用资金核增量，禁止重复扣减已冻结资金。缺任一上界或资金授权则金额预算 BLOCKED，不能下单。
3. 日内先在不留仓的独立月份测反向开平和多手成交。只记录自然部分成交，撤余量后复核释放。每一条命令前重做只读基线。留仓日先保存各腿成交、明细、账户和稳定查询，原生一单多手保留每个 TradeID。隔夜前复查全账户，无归属不明委托。若 m2701 已日切，先按原计划独立处理，不为集齐其余目标而重复建仓或擅自延长。
4. 日切后先对全部样本只读核身、核昨仓及重置量，取前日结算。普通路径逐合约完成 resume（开、平、平、开）→ QUICK/RESTART → finish（平、平），每步一手。比较累计与递推可计今额度，最后两腿区分。每个合约闭合后才开始下一个。显式路径和短仓路径用独立单步实验，混仓前先证原仓身份。平仓后核余量与原始预期，再取全日完整成交快照，下一结算可用时核正文。最终结算可能晚于本次日切。
5. 发单状态不明、非目标变化、归属或资金不明立即停写，先独立查询，不重发、不自动清理。回放失败时只有在证明未发后续单且状态仍符合原检查点、另有明确许可时才可选经济路径。无正文照常保留其他分层证据。所有采集保留原始字节、SHA256、请求/终结、SDK/绑定身份、Trader 日和会话、精确选择器、前后费率、逐笔、私有流与稳定/丢弃截面。明细、凭据、SDK、正文和账户数据只存私有目录。

## 52. 第一套 SimNow 原厂只读普查（Trader 20261215）

本节更新 §51 的原生观测和第一套样本准备。§51.2 保留第二套 20261211 历史矩阵。第一套本次仅获只读许可，未生成新订单、成交、撤单或结算确认。以下事实限原厂 SDK 6.7.13、所列日和选择器。登录身份与响应字段相符不能证明跨会话客户协议、生效时间或最终计费。

### 52.1 原始证据与范围

- m2701 观察 run-1797305197397910737-10，events SHA256 b2656a77b0c02fa74a0a35a332ff9ddf26bdf012d957203e1d0b143128291745。与 713ab95c1b36 的两次一手成交及明细匹配，今 2 昨 0，活动单、冻结、特殊仓数量均 0，WAITING_FOR_NEW_TRADER_DAY。下次仍先 observe，禁止重复 seed。
- 目录逐所 ReqQryInstrument，InstrumentID 留空，ExchangeID 明确。SHFE 第一轮仅收 5406 行、未终结，保留为失败。仅为目录和全所深度查询延长硬期限至 165 秒，重查完成 6450 行。其他五所沿用第一轮。仅 ProductClass=1 纳入本表。六所合计 849 个期货合约，按所区分 87 个品种。ReqQryDepthMarketData 以相同交易所和期货类别请求，成交量覆盖 849 个同日合约。快照分时获取、非原子，成交量不代表可成交报价。
- 每品种取当日成交量前两个符合元数据条件的月份，共 174 个，再并入原 50 项中实际取得目录和行情的 48 个，去重为 189 个。ec2702、li2706 本次目录无对应合约，不能据此判断品种不适用。成交费与申报费分批，单次登录至多 8 个合约，逐个查精确合约定义和费率。精确费率只用一次成功终结的唯一客户作用域行，保留原始六字段。
- ReqQryInstrumentOrderCommRate 12 次成功终结。SHFE rb2701、au2702，INE sc2701、nr2701，DCE m2701、jm2701，CZCE MA701、SA701，CFFEX T2703，GFEX ps2701、lc2701 均为空响应。CFFEX IF2701 返回 IF 产品三行，InvestorRange=1，投机行按 §51.1 字段顺序为 0/0/1/1。与第二套产品级观察同值。12 项客户适用性均 UNPROVEN，报撤事件及结算归属不由此推断。
- 只读确认状态 events 90261851ea26，ConfirmDate=20261215，BrokerID、InvestorID 与登录匹配，AccountID、CurrencyID 为空。保留日期事实，账户币种范围 UNPROVEN。前一交易日 20261214 结算查询 events 883e866e0f5d，15 个非空片段、7473 字节。全部 SequenceNo=0，原生 TradingDay、AccountID、CurrencyID 空。逐段内容哈希、接收顺序拼接、字节长度和终结均能核对。严格序列检查仍失败，BLOCKED，不能证明服务器片段顺序、完整性和最终费用。查询日早于 m2701 留样，不会用来核对 20261215 成交。
- 显式 AccountID=登录用户、CurrencyID=CNY 对照，events 98b0c6ee61a8，返回正文 SHA256 与默认查询相同，响应的交易日、账户和币种仍空，序号仍全零。未降低严格检查标准。

### 52.2 本日 72 格

三列各按 **按额 / 按手 / 同档双正 / 双零** 给出有效合约数。正数格为 RATE_OBSERVED，0 格为 NO_SAMPLE。空响应从四类都排除。目录列为原生回调行数中选出的期货数量，品种按同所 ProductID 去重。SHA256 前缀依次定位目录与行情原始 events。

| 所 | 期货/行数 | 品种 | 精确查询/有效 | Open | Close | CloseToday | 覆盖 | 目录 / 行情 |
|---|---:|---:|---:|---|---|---|---:|---|
| SHFE | 238/6450 | 20 | 42/42 | 27/15/0/0 | 23/15/0/4 | 8/0/0/34 | 7/12 | f95bf49ec200 / a99f2315d188 |
| INE | 63/695 | 5 | 13/13 | 4/9/0/0 | 4/9/0/0 | 0/7/0/6 | 6/12 | fa8d7cb845a1 / ee1128971cc1 |
| DCE | 232/2958 | 23 | 46/46 | 16/30/0/0 | 16/30/0/0 | 14/24/0/8 | 7/12 | 03f5348f3d31 / d0e91611f2d7 |
| CZCE | 243/1981 | 26 | 56/54 | 8/46/0/0 | 8/46/0/0 | 8/30/0/16 | 7/12 | e096f41b8081 / 832a9a08ed99 |
| CFFEX | 28/792 | 8 | 19/19 | 11/8/0/0 | 11/8/0/0 | 11/0/0/8 | 6/12 | a5bf44596ef0 / 516b9db70fc7 |
| GFEX | 45/4333 | 5 | 13/13 | 13/0/0/0 | 13/0/0/0 | 4/0/0/9 | 4/12 | dca349075aad / de644e65b52b |

合计 26 个费率会话，187 个合约有效、86 个品种有值、37/72 格，余 35 格 NO_SAMPLE。RI701、RI703 在目录和行情中均有行，成交量为 0，手续费响应空。SHFE ad2702、ad2703、op2702、op2703 则为普通平与平今均有明确双零字段。GFEX pt、pd、ps 的样本平今为双零，si、lc 为按额。六所本次均未见同档双正或开仓双零。覆盖不推广至未查月份、不同交易日或账户。

各格规则仍限 §51.1 的出处和期限，客户政策与生效时间 UNPROVEN，盘中实证只沿用 §51 的具体合约和方向。第一套只读没有新增盘中扣费实证。SETTLEMENT_VERIFIED 和 CORE_ONLINE_OBSERVED 均无新增。CORE_FIXTURE_PASS 限 §51.4 的合成输入和标准消费者路径。

### 52.3 只读选样与保证金情景

单独查询 27 个合约，均取得 IsRelative=0、精确合约投机保证金率。下表主备按现有实验入口筛选，先保留已有仓，再看日成交量、费率差异和临交割限制。成交量取 11:29 附近不同时间的累计值。每手情景金额取当日 UpperLimitPrice × VolumeMultiple × 原生绝对金额率 + 原生按手保证金，以下多空相同且按手部分为 0。价格只用于敏感性估算。

| 所 | 主 / 备 | 成交量 主 / 备 | 绝对率 | 每手情景 CNY 主 / 备 | 费率 / 保证金 events 前缀 |
|---|---|---:|---:|---:|---|
| SHFE | rb2705 / rb2701 | 460303 / 47917 | 16% | 4955.20 / 5081.60 | 021825d7ba / 9e2c9d59c4 |
| INE | sc2702 / sc2701 | 65819 / 22283 | 17% | 105553 / 111962 | 61321f5153 / 55ab6c4e37 |
| DCE | m2701 / m2705 | 284194 / 710810 | 14% | 4664.80 / 4295.20 | 283134a0b2 / 0b5317b5de |
| CZCE | MA701 / MA705 | 385845 / 258166 | 16% | 5571.20 / 4776 | dc7cec410a / b32942424a |
| CFFEX | IF2703 / IF2701 | 15410 / 6352 | 15% | 193275 / 195930 | 10c795fd05 / 006a9c46df |
| GFEX | ps2701 / ps2705 | 27376 / 3213 | 9% | 10010.25 / 9478.35 | a2ca6a8933 / b9c356bc13 |

六对主备同品种两月各自的三档费率均与 §51.2 对应品种相同，最小限价量均为 1。rb 两档相同只作显式物理桶对照。差档备选优先另看 ag2702 按额、ru2705 按手，两者平今字段均零。ad2702 可观察普通平与平今双零。INE ec2701 可增加按额模式。DCE lh2703 按额差档，p2705 按手差档，v2701 平今零。CZCE MA703 为高成交量同品种备选，CF705 平今零，SA701 按额同档。CFFEX IM2703 为独立股指对照，T2703 为按手及平今零。GFEX ps2704 比 ps2705 活跃，si2702、lc2705 可作按额非零对照。上述 15 项仅为已查保证金的备选，未扩写操作白名单。

按 §51.5 的单账户串行方案，每个主样本各两手，含已有 m2701，12 手隔夜总情景 648058.90 元。允许一个目标另增两手时，按最贵的 IF2703 再加两手保守估为 1034608.90 元。若主备全留，24 手隔夜总情景 1311105.20 元，再加最贵合约两手为 1702965.20 元。两次第一套只读快照可用资金均高于上述总情景，未使用组合抵扣。以上没有预测跨日保证金率、次日价格边界、经纪商计价方式、手续费、其他仓位浮亏和安全余量，不能作为实际最大资金需求或报单许可。每次写操作前仍须重核当日条件。本次不新增留仓。

### 52.4 复核路径

本机 test_data/local/evidence/validation 下 m3-fee-survey 目录后缀分别为 x03wzzjp（初始目录，含一次 SHFE 超时）、miwvklgk（SHFE 补查）、jc_6senw（深度）、crz6mfxl（成交费率）、ok3mc5xu（申报费）、9u6dqn07（保证金）。向 run-m3-fee-survey.py --review 传这六个完整目录可重新读取原始记录。合并诊断保存在最后一个目录的 merged-review.json，未跟踪。全部 55 个第一套会话的 summary 和 events 均复核为只读、同一 Trader 日、无报撤或结算确认；54 个采集正常结束、1 个目录超时。结算严格校验失败与采集进程状态分别记录。采集数据、账户资料和结算正文均不入库。
