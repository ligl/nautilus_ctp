# CTP Execution Module：开发基线与验收追踪

> **历史证据，非现行验收规范（2026-12-10）**：本文记录 C 阶段前旧执行架构的开发过程。已移除的恢复、库存与应用证明机制及其测试不代表当前能力。当前进度及验收边界见 [C/S checkpoint](ctp-trader-r1-checkpoint.md)，未来实现遵循最终 §13。

日期：2026-12-08。基线：main@44c5196974aa249b49024ef65d16d8c326b2bd3c；Data 生产基线 ef1becd。Nautilus 锁定 4fe0e3c3b60f05b31f8682f24609d5914ddd4267。

状态：DESIGN_AND_DEVELOPMENT；真实报单门禁关闭。本文是工作包实施与证据索引，不是第二份编码设计。领域原则见 [ctp-domain-refactoring](../../ctp-domain-refactoring.md)，编码设计仍以 [ctp-refactoring-implementation §7–9](../../ctp-refactoring-implementation.md#7-账户与执行d13a统一资金账户路由及资金投影) 为准；本轮明确当前源码与历史设计之间的差异。Data 已进入维护，禁止为执行开发改变其已验收契约；共享 SDK/provider/calendar 如确有必要修改，须说明影响并独立回归 Data。不修改 Core、ctp2rs，不引入第二套通用 OMS/账户/Portfolio。

## 1. 现有生产实现（静态源码审查）

| 边界 | 现状 | 缺口 |
| --- | --- | --- |
| CtpExecutionClientConfig / routing | 显式 investor_id/native_account_id；issuer=CTP；多真实交易所 route | 部署确保一真实资金账户一权威 owner；路由不是已支持交易能力 |
| TraderSession::open / bind_account | 独立原生资源、认证/登录、查询绑定、QUICK public/private topic；独立查询节流与终止检查 | 实盘授权、结算确认、真实私有流重放及跨进程恢复未闭合 |
| AccountSnapshot / parse_balance | 仅币种、Balance、Available、PositionProfit；total=Balance−PositionProfit、free=Available、locked=差；负 free 或 total<free 拒绝 | 原始保证金、冻结、结算口径缺失；候选资金公式未证，不得作为增险依据 |
| Trader callback / TraderHealth | OnRtnOrder、OnRtnTrade 设置 private_update，当前只读原型据此失效 | 真实私有回报不是异常；须保留完整身份及经济事实，正常消费；不能仅移除 dirty 标志 |
| ExecutionCoverage | 顺序查询 positions/orders/trades；验证会话和未发生已观察 private_update | 无交易所原子切面证明；资金查询不在同一批；须定义完整覆盖及未反映风险 |
| build_mass_status | 全账户查询，不按 route 过滤；SHFE 非空成交恢复受限于完整订单/成交、今昨、历史和逐笔费用 | 缺合约、未知费用、其他市场复杂库存明确阻断；本地/交易所 ID 关联、策略归属及非空连续恢复待建 |
| RecoveryBaseline / TraderWorker::reopen | 仅接受与原基线一致的报告或可证空状态；变更时不可用 | 不能处理断线期间新增成交/撤单；无 durable intent、实际 Core 应用 receipt |
| generate_mass_status / reopen | 报告构建或入队后即可更新 account status | 此状态不是 Core 已应用、风险已知或 TradingReady；替换为明确证据阶段，不能直接用作交易门禁 |
| submit/cancel/modify/query methods | 真实命令全部拒绝；账户/订单在线查询未支持 | 保持拒绝，直至各命令能力与发送边界安全验收 |

参考当前实际文件：src/execution.rs、src/execution/session.rs、src/execution/reconciliation.rs、src/execution/reconciliation/history.rs、src/ctp_api/trader.rs、src/ctp_api/trader/callback.rs、src/ctp_api/trader/snapshot.rs。原生 SDK 单地址限制不因 MD 支持 failover 自动取消。

## 2. 已有证据复用，禁止无意义重复实验

[ D1-LOCAL-001 ](../results/d1-local-001.md) 已独立复核原始证据（42 项退出成功、207 文件哈希、29 JSON）。详见编码规范 §10.1.23。已证明限定条件下的 provider route、账户级 snapshot equity、Core inflight reservation、权威成交重试、未知提交保留、显式 claim、报告与 emitter 接口；已确认 stale accepted/free 反例、venue equity 不可求和、报告过滤/关闭/None 可能正常启动却不完整、晚到费用不能自动修正原成交。现有合成 durable intent / close-buckets / submit gate 实验不是实际 Native 实现。无需重跑原 42 项；发生实际变更才针对性回归。

[SIMNOW-READ-ONLY-001](../results/simnow-read-only.md) 真实原厂只读证据包含成功空查询以及手续费率查询；TTS 对照存在终态订单与成交。实际资金身份、非空库存及逐笔费用、跨结算资金等仍须适用新采集契约的权威证据。不得把旧捕获自动当完整 V3。

## 3. 单一账户 owner 与事实边界

目标：每个真实资金账户一个 execution owner，Core 保持 Account/Order/Position/Portfolio 与通用风险生命周期所有权，Adapter 仅保留原生协议、身份关联、不可从 Core 重建的开平与今昨/冻结事实、未确定命令以及对账所需证据。账户 owner 接受命令与查询、Native callbacks，并为宿主提供标准事件/报告；宿主在公开线程入口只读核验 Core 应用情况，禁止跨线程持有 Cache 或直接写 Cache。

- 登录身份、账户绑定、权限、结算、完整原生事实、Core 应用事实、风险/费率证据及允许命令范围分别定义；MD 状态不是 Trader 就绪条件的替代。
- 订单是意图，SDK 请求返回不是订单确认；交易所订单键与本地订单键不等价。成交是权威经济事实，不能用累计成交量合成真实 fill。
- Offset/HedgeFlag/InvestUnit/TradingDay 维度须与原生事实一致；Core Position 是策略仓位，CTP inventory 是真实可交割库存，不复制通用仓位账本。
- Core 已接受订单并不证明 reported Available 已反映冻结。先利用既有 reservation，再以账户 owner 最小未反映风险门禁保护实际发送；不得靠 sleep、延迟真实事件或虚构余额。未知保证金、资金或未决命令阻断增险。
- 恢复必须区分 transport、原生事实覆盖、报告交付、Core 应用、核对通过；不以一个 connected/ready bool 覆盖多个事实。报告生成阶段不等待其后才可能发生的 Core 应用。核对失败仍可保存真实事实，禁止发单。

## 4. 依赖顺序与批量实施

| 批次 | 内容 | 关闭门禁 |
| --- | --- | --- |
| E1 Account / Risk Facts | 账户身份及资金源字段、保证金/费用率范围、结算与时效；核验真实捕获、Core 余额/PnL 与单账户资金安全 | A01–A12 适用用例，特别是 A05–A10；未证资金不放行增险 |
| E2 Native Order / Trade / Inventory | 原生 ID、指令属性、回报状态、唯一成交、今昨/冻结、策略归属；确认稳定映射与持久最小事实 | 无合成成交、无重复消耗、冲突显式拒绝；保留历史不可变 |
| E3 Command + Recovery | 真实 order/cancel lifecycle、未知提交、durable intent、私有流、在线/重启对账、Core 应用核验；先离线受控 ABI | 命令门禁、未知不重发、真实回报可重复消费，完整账户风险；不是仅靠队列 ACK |
| E4 Controlled Integration | 真实 LiveNode / RiskEngine / ExecutionEngine / Portfolio，双 ABI 受控故障与跨交易日 | 可证明实际应用、资金和库存守恒、资源安全；不得用探针退出零代替 verdict |
| E5 Authorized Simulation / Production Boundary | 经明确授权的模拟环境真实报撤及恢复；最终阶段审查、性能和实际柜台支持清单 | 每项能力独立通过，真实生产环境另行验收 |

首版候选交易范围仍为 §7.7 的 SHFE 普通投机单腿 Futures、限价 Day、明确 Open/CloseToday/CloseYesterday 与撤单。首版不自动拆单、反手、猜测桶或开放所有市场。此为研发优先序，并非删除其他市场真实风险事实。真实订单、撤单、结算确认不得由本阶段自动触发。

## 5. E1 初始证据入口

已有 tts-probe 只读采集及 semantic-probe 的 v3-evidence；本批增加本地多捕获目录的集中入口，不再新建探针模型。优先原厂 SimNow 与 OpenCTP TTS 适用现有记录；需包含 account / positions / orders / trades 及指定合约的 instrument、margin rate、trading params、fee rate，非空库存时补充 position detail。实际采集使用原 [tts-probe README](../../../validation-probes/tts-probe/README.md) 的 --read-only 和 CTP_CAPTURE_MARGIN_RATE / CTP_CAPTURE_TRADING_PARAMS / CTP_CAPTURE_FEE_RATE / CTP_CAPTURE_POSITION_DETAIL 配置。仅当现有采集不足才追加。新脚本不连接任何柜台，不处理凭据，不自动扫描未知目录。

```bash
bash validation-probes/run-execution-evidence.sh /path/to/run-1 /path/to/run-2
```

每个输入必须具有 events.jsonl、summary.json，验证器会检查采集结构及资金候选；保留每个输入哈希、日志、JSON、退出状态与版本。输入不足或拒绝同样保留证据。输出为本机私密证据，可能含账户信息；分享前脱敏，禁止上传原始账号或密码、未经授权的原始文件到仓库。JSON 中 projection_proven=false 的含义必须保留，不能据数值候选冻结真实资金公式。

E1 具体 Rust 类型及资金映射依据真实数据复核后冻结；当前未修改生产代码，没有开放命令，现有 Data 基线不变。后续集中提交可证明的生产实现和对应回归，而非逐个字段小批提交。


## 6. E1.1 原生资金事实迁移（实现候选）

实际审查 semantic-probe/v3-evidence 的 funds、native_balance、margin_observation、fee_observation，以及 tts-node/read_only::with_risk_cash。结合 [SIMNOW-POSITION-FUNDS-043](../results/simnow-position-funds.md) 有仓实际样本：Balance 21999970.747、PositionProfit -10、Available 约21995041.233，标记价与开仓成本对齐时 Balance-PositionProfit 的 Core 权益与柜台按分一致。保留原有生产 cash projection 和 Money::from_decimal_exact（既有精度测试直接保留 21995041.233000003），不把历史按分展示或 flat/scoped probe 的保守 cash 特例移植为生产公式。[UNKNOWN-SUBMIT-027](../results/tts-native-unknown-submit.md) 的 7%/16% 开仓保证金与实际一手核对支持有限费率计算，不证明账户级 initial/maintenance 映射。

本切片补齐 AccountSnapshot 的 TradingDay、本地 row receipt、PreBalance/PreMargin、Deposit/Withdraw、CloseProfit/CashIn、Commission、CurrMargin、FrozenMargin/Cash/Commission。保持 broker/account/day/currency 验证，TradingDay 单一来源。SDK double 经既有 sdk_decimal；不可表达或 sentinel 保留 None；SDK 返回的零保留零，不能证明字段有无赋值。使用 execution/account.rs 集中只读资金映射，AccountState.info 的 ctp_account v1 以十进制字符串/null 保留规范化原始金额及时间、交易日，显式标记 valuation_basis_verified=false、margin_projection=unmapped。info 不含原生账户身份或凭据，不代表附加标准风险余额。启动与重连同一路径；ts_event 改为原生账户行本机接收时间，而不是完成后续仓位/委托/成交查询后的发布时刻；并非柜台原子快照时间。依然发布空标准 margins（只读原型，不能当保证金已为零），资金/库存切面及安全放行未证。

新增 SPI 字段/无效 sentinel 检查及 metadata 精度/缺失/时间专项单测，保留既有余额用例。未修改报撤单、MD、Provider、Core 或依赖；本地双 ABI 编译回归待执行。下一批围绕 [CTP-FEE-SOURCE-038](../results/ctp-fee-sources.md)、[SIMNOW-MULTI-RESERVE-048](../results/simnow-multi-reserve.md)、[双进程接管](../results/tts-native-cold-takeover.md)、[查询竞态](../results/tts-query-race.md)、[双存储](../results/tts-dual-store.md) 提取正式费率/身份/库存及恢复契约，不重跑已有证明；真实权限及发送门禁关闭。

E1.1 本地批量入口：`bash validation-probes/run-execution-account-validation.sh "$HEADERS_CTP" "$HEADERS_OPENCTP"`。复用已存在的 native Trader empty / fills fixtures（本机合成 SDK，不连接实际柜台），双 ABI 全量 Rust 回归和 example 构建；首条策略报价检查已应用 Core AccountState 的 observation metadata、receipt、币种、标准字段与未映射标记，verifier 要求故障前确有此证据。未证明所有 Core 持久化后端或重连后各次 metadata 的完整消费；不重新执行 MD native fixture 与性能 A/B。


### E1.1 双 ABI 回归结果（2026-12-08）

用户本地报告 `target/validation/execution-account.8gwqdC`：verifier、ctp-unit、ctp-build、ctp-trader-empty、ctp-trader-fills、openctp-unit、openctp-build、openctp-trader-empty、openctp-trader-fills 共 9/9 EXIT_0。实现基线 871a650，按本轮执行上下文记录；未独立读取 environment.txt、完整日志及 SHA256SUMS。E1.1 切片回归门禁关闭：账户原生事实及接收时间映射、Core 已应用 metadata 检查、受控空账户及有成交账户恢复，两套 ABI 均无报告失败。不能据此认定真实资金估值、保证金、手续费、在线资金反映、交易放行或生产环境通过。

下一批将 E1.2/E1.3 合并实施：优先复用既有 margin rate / broker trading params / commission rate 原生采集及费率验证研究。原生查询作用域、来源、有效交易日和缺失字段先于任何计算；账户特定费率不能覆盖全局公共 Instrument；按额与按手项并存，不默认零或相对率已经是绝对率；逐笔费用估算与实收严格区分，不把账户累计手续费差额或估算冒充权威逐笔费用。资金反映门禁 E1.4 依赖后续真实订单、成交及权威账户查询的因果证据，不提前开放报单。无需重复 E1.1 批次，下一次有生产代码变更时合并回归。


### Adapter 字段命名契约（2026-12-08）

统一 Adapter 自有领域模型、序列化字段及对外 metadata 键为 snake_case，SDK/FFI 字段、原始回报采集和历史研究证据保留原生字段名称。映射在 SDK 边界明确完成；不为命名一致性重写第三方标准类型的字段或历史证据。

`AccountState.info.ctp_account` 从混合命名 v1 迁移为 snake_case v2。全部 14 个金额键与 AccountSnapshot 一致（尤其 CurrMargin → current_margin）；其余七个元数据键不变，schema_version 从 1 增至 2，以免已有持久化事件的 v1 和新契约使用同一版本号。不重复发布旧键，不改旧事件，不改资金算法、Decimal 字符串/null 语义、时间、账户身份或报单权限。现有旧记录仍是历史 v1 证据；外部自定义消费者若直接读取旧 metadata 需按版本适配。生产 Core 的标准 AccountBalance 不受影响。同步 node_data_tester 的消费断言，并增加完整键集合契约测试。待本地双 ABI 批量回归；可与 E1.2/E1.3 下一次代码回归合并。


## 7. E1.2/E1.3：原生保证金、交易参数与手续费率（实施候选）

复用 [UNKNOWN-SUBMIT-027](../results/tts-native-unknown-submit.md)、[CTP-FEE-SOURCE-038](../results/ctp-fee-sources.md) 与 semantic-probe/v3-evidence 的领域事实；实际核对 ctp2rs 锁定 2bad971 的 6.7.11/6.7.13 Linux 头文件，两套六种请求/响应结构相关字段一致。TraderSession 在现有绑定及 QueryPacing/QueryGuard 上增加 broker trading params、instrument margin/commission rate 三种查询，逐请求校验响应号、成功终止、单行及当前代。对缺失/重复/错误响应不造默认费率；超时/取消失效当代。

新增明确可选 bootstrap rate_instruments 列表，空列表不查询，路由外或重复/同名歧义拒绝。此选项用于明确需要观测费率的合约（不是行情订阅列表或实际报单授权）；不扫描全市场。与既有绑定账户同一 Trader session 查询，每批受 connect_timeout 约束，先验证同代唯一精确期货定义和乘数；允许 rate 回报 ExchangeID 为空但保留 exchange_reported=false，非空必须匹配。BrokerID、InvestorID、AccountID/币种（broker params 允许实际样本 RMB，空 AccountID 保留未回显标记）、InvestUnitID、InvestorRange、投机 hedge、期货 BizType 按各回报实际字段核验。All 允许空或当前 investor；Single 必须精确；Group 无成员证据拒绝。BizType 空仅表示未知。费率自身没有 TradingDay 或生效时刻字段，保留 login_trading_day 和各回报本机时间，effective_time_verified=false；绝不把查询日当历史成交费率生效证明。

AccountState.info 增加独立 ctp_rates v1，全部 snake_case，保留方向、按金额/按手项、相对模式、开/平/平今费率、原生参数代码及 scope/receipt；不存原生账号凭据，不改 ctp_account v2。已知零与不可解析 null 不同；relative/未知参数/缺失金额可被观测而不成为有效风险输入。RateTerms 的纯 Decimal 算术候选为 quantity × (price × multiplier × by_money + by_volume)，不取分、不推断未知为零；只供后续按正确价格基准/方向/offset/有效性校验后的估算使用，目前没有命令/成交消费，禁止把估算作为 settled fee 或自动替换 Core margin/commission。原有 AccountBalance/Instrument 保持不变，当前只读。

使用现有受控 C++ fixture 验证实际查询参数、两种返回结束形式、空 ExchangeID、全体/个人范围、缺失保证金项、RMB 参数及错误 investor 的拒绝；Core 策略检查首条已应用 ctp_rates。双 ABI 批量入口沿用 run-execution-account-validation.sh，新增 trader-rates / trader-rates-wrong-scope。真实柜台新增查询兼容性、费率生效/刷新、相对率转绝对、权威逐笔费、资金反映因果/实际命令安全仍未证。当前不开放任何交易命令；不修改 Data Module、Core 或依赖。

### E1.2/E1.3 首轮本地回归与拒绝诊断

用户本地报告 b47ea12 的 `target/validation/execution-account.QyTbeZ`：13 项中 11 EXIT_0，两套 ABI 的 trader-rates-wrong-scope 均 EXIT_1；unit/build/empty/fills/rates 及 verifier 成功。完整失败日志未取得，故不认定负向用例已通过。锁定 Nautilus `crates/execution/src/engine/mod.rs::connect` 聚合失败时只记录 connection failed，不保留客户端错误原因；Adapter 的 ContractRateRow::bind 已精确拒绝 Single investor mismatch，且 open_account 在发布前失败，但原脚本要求日志包含具体原因。补丁在 account bootstrap 失败路径记录错误链后关闭 session，保留原 Err，不改变准入条件或上游。负例要求实际 margin 查询、明确拒绝、之后 native release，且无 commission 查询、账户发布/对账/Trader connected 的日志证据；不能仅凭非零子进程退出判为成功。下一次仅重跑两套 ABI 的 wrong-scope fixture（需分别重建 binary），其余通过项保留。若仍失败，读取对应 native.log 与脚本 log 定位，不能放宽判据。

### E1.2/E1.3 双 ABI 专项复验（2026-12-08）

用户报告 269d7e0 两套 SDK 的 trader-rates-wrong-scope 均输出 refused startup，且 build 成功。与 b47ea12 已有 11 项 EXIT_0 组合，13 项验收门禁全部取得通过报告；并非同一提交的完整 13 项运行。完整 native.log 与哈希尚未独立复核。确认错误作用域负例的新增严格判据通过，关闭本轮费率观测切片回归门禁（不等于实盘费率有效性、风险模型、实收费用或交易安全已验证）。本次编译报告 SDK InvestorRange 混合大小写常量在 match pattern 的两项 non_upper_case_globals 警告；仅用 Rust 局部 import alias 修正，不更改常量值、分支、SDK、全局 lint 或经济语义。警告清除效果待下一轮本地编译合并验证。


## 8. E2.1/E2.2：只读执行事实及库存不变量（2026-12-09）

本批基线 d5dec38，Nautilus 0.70.0、ctp2rs 0.1.11。复用 §7.7–7.9、SIMNOW-MULTI-RESERVE-048、TTS-FREEZE-016，而非新增柜台交易。原有只读四态映射不扩大支持范围。

- OrderSnapshot 保留 FrontID、SessionID、OrderRef（LocalOrderIdentity）及原生 OrderStatus/OrderSubmitStatus；TradeSnapshot 保留 OrderRef。原生系统号及现有 Core ID 编码不变。当前查询已绑定账户及业务日，同一完整本地键不能关联两个交易所订单；交易与委托都回显 OrderRef 时须一致。缺失本地键仅容许既有只读、交易所号恢复，绝不作为可发送或可撤单依据。负 SessionID 保留；未验证跨账户/前置/日切身份唯一性，未实施持久绑定及私有流消费。
- 以真实成交时间按 (instrument, side, bucket) 进行数量守恒证明。Archive 提供已核验 opening；当前日同一秒的关闭总量必须不超过该秒开始前库存，随后增加本秒开仓量。即所有允许秒内顺序均不产生负库存。不用 TradeID 字符串假造实际先后；歧义保守拒绝。历史 Archive 只保留 Core reduce_only，因此同样检查历史 side 聚合前缀，不声称历史每个今昨桶或同秒成本/策略归属已证明。
- Resting/Partial 明确平今/平昨的原生余量按 side+bucket 汇总，不能超过已证当前桶；其合计必须有同持仓方向对应原生 LongFrozen（空仓买平）/ShortFrozen（多仓卖平）的跨桶下限证据。取消单的 remaining 不属于活动预留；开仓不占可平权利。由于 SimNow 同一 LongFrozen 可来自买开或买平，原生冻结只作必要条件，不将其等同已证同桶冻结，不自动发布可平量或据此授权命令。其他属性/市场仍由原有对账限制拒绝。最终 position_reports 继续逐桶核验。
- 单测覆盖先平后开、同秒不确定、合法承接、活动平今、错误桶/方向、超量、撤单余量与开仓冻结；已有受控双 ABI fixture 补实际本地键、成交 OrderRef，并有冲突反例。未证明柜台原子快照、position detail、实时私有流、跨会话持久意图、权威逐笔费用和资金反映。E1.4 必须等待真实订单/资金因果证据；继续保持全部命令关闭。现阶段不引入第二套 Core 状态机，不修改 MD 或上游。


### E2.1/E2.2 双 ABI 集中回归（2026-12-09）

用户报告实现基线 5a7244c 的 execution-account.XqhLpZ：verifier、ctp-unit、ctp-build、ctp-trader-empty、ctp-trader-fills、ctp-trader-rates、ctp-trader-rates-wrong-scope 及 OpenCTP 对应六项共 13/13 EXIT_0。关闭本切片已执行回归门禁；同时取得 Nautilus 0.70.0 / ctp2rs 0.1.11 的 Execution 集中回归通过报告。未独立复核本机 HEAD、完整日志、environment.txt 或 SHA256SUMS。通过范围限于实际执行的单测、构建、受控 native fixture 及 verifier；不证明全部 Data/Execution 行为、真实柜台持仓明细、冻结的完整因果归属、可交易资金或生产就绪。下一切片继续原生 position detail 查询与聚合仓位交叉核验，随后私有事件流；保持所有实际报撤单关闭。


## 9. E2.3/E2.4：持仓明细及私有回报传输（实施候选，2026-12-09）

核对 ctp2rs f5d1e32 的 CTP 6.7.11 / 6.7.13 Linux 头文件，InvestorPositionDetail 与查询字段一致。复用 close-reconstruction、TTS cold takeover、SimNow multi-reserve 的既有证据。全账户 execution_coverage 增加第四个串行 query，沿用同一 InvestorRow scope、QueryPacing、整体 timeout 和 QueryGuard；空成功终止和非空均经 native fixture。不能把跨查询当作柜台原子快照。

正余量 Volume 为当前仍持有的开仓明细，不用 YdPosition 或原开仓量代替。零余量历史明细仅不计入当前库存，负 Volume/CloseVolume 拒绝。SHFE 普通投机、非组合、TradeType=0，当前 TradingDay 一致，OpenDate 作为已观察业务开仓日期，不晚于当前交易日；每条正余量以 instrument/open date/TradeID 匹配已核验当前或归档真实开仓 fill，并核验方向、开仓价、剩余量不超开仓量。SpecPosiType=# 或已匹配普通开仓证据下的空字段；非普通拒绝。正余量键不得重复。按开仓日今昨分桶与成交守恒及汇总仓位三方一致。未证明每条 CloseVolume 跨日累计含义，不用它重构原始数量或 FIFO 分配；不增加策略归属或逐笔费用推断。

PrivateUpdate 无载荷事件替换为每次有行的 PrivateOrder/PrivateTrade（接收时间、与查询共用 owned scoped snapshot）。立即置原有 dirty 标志，沿用同一有界队列，保留重复和顺序，溢出失效代次；不在 SPI 回调内生成 Core 事件。只读 session 的 next_event 显式观察载荷，但仍不持久化或应用交易状态，查询 pacing 仍会消费已观察事件、失效代退役时可丢弃，不能称为 durable 私有流或完整在线 owner。后续 E3 将统一命令与事件处理，保留更多原生错误/请求属性、身份绑定、幂等及恢复；当前只证明传输边界不再压缩成首个布尔信号。

增加持仓明细相关完整 MassStatus 单测、SPI 多回报顺序及 owned copy 测试；native fixture 实际查询及重连 marker，新增 overnight、multi、detail mismatch、private-trade 进入双 ABI 集中回归，共 21 项（含 verifier）。未连接真实柜台或开放报单，待本地编译及 native 测试。E1.4 尚无实际命令/资金反映因果证明，维持门禁。

### E2.3/E2.4 首轮双 ABI 回归及共同构建缺陷（2026-12-09）

用户报告 173eba2 的 execution-account.xhxzI4 共 5/21 EXIT_0（verifier、两套 unit、两套 build），所有 16 个 native Trader fixture 均 EXIT_1，连不进入持仓明细查询的费率作用域负例也失败。完整本机 fixture 编译 stderr 和 native.log 未提供，不能确认唯一根因。审查共同 C++ fixture 发现新增 ReqQryInvestorPositionDetail 输出使用 std::cout/std::endl，却未包含 <iostream>。改为文件已有的 std::printf/std::fflush(stdout) 约定（已有 <cstdio>），保留原 marker、查询、回报和所有验收断言；不修改生产 Rust、SDK 或测试准入。该缺陷可解释共同 C++ 编译失败，待实际双 ABI fixture 复验确认。先分别构建并运行 trader-empty，再运行剩余 native 用例；已通过的 Rust unit/build 不必为仅 C++ 日志修复重复执行。

### E2.3/E2.4 多合约恢复及关闭竞态（2026-12-09）

6aac972 后用户报告 CTP empty/fills/overnight 通过；multi 子进程非零。实际日志末100行显示 Core 已恢复 hc -1/1 fill/3.18 CNY、rb +2/2 fills/6.03 CNY、bu +1/1 fill/4.40 CNY，并连续收到三合约 quote；最终失败为 Failed to disconnect execution clients: CTP。末段未提供重连开始/完成日志，无法独立确认本次停在哪个重连子阶段。源码确认 Execution drain 在任务组结束后只立即 ensure_idle；重连 future 被取消时 NativeFront Drop 会启动独立 release worker，故存在已 join 但 native slot 未释放的竞态，且 fixture 旧 11s 总观察时间包含多合约启动和第四项对账查询。沿用已在 MD 使用的 native_slot.wait_idle(2s) 完成通知及实际 lease 证明，不清除失败 slot，不放宽任何对账或退出判据；明确 Trader 关闭成功/失败诊断。测试改为有证重连、Core 对账完成及各合约后续报价（或预期拒绝后报价）驱动 SIGUSR1 停止，35s timer 仅 watchdog，未达到边界仍失败；新增 accepted-but-unanswered position detail query 中断重连用例，须见 pending→stop→release→shutdown confirmed，禁止再次发布 account/mass 或认作已重连。双 ABI runner 增至23项。此修复待本地编译及 native 回归；MD shutdown residual unsubscribe 诊断与生产 Data 契约另行研究，本次不改 MD 或 Core。

### E2.3/E2.4 双 ABI 集中回归通过（2026-12-09）

用户报告实现基线 7d06a59 的 `target/validation/execution-account.9nmWNe`：verifier、CTP/OpenCTP 各 11 项（unit、build、trader-empty、trader-fills、trader-fills-overnight、trader-fills-multi、trader-fills-detail-mismatch、trader-fills-private-trade、trader-fills-stop-during-recovery、trader-rates、trader-rates-wrong-scope），共 23/23 EXIT_0。关闭 E2.3/E2.4 当前切片的集中回归门禁；两套 ABI 的新增明细核验、正负向恢复及重连查询中途取消后的 native shutdown confirmation 均获得通过报告。未独立读取本机 HEAD、environment.txt、完整日志或 SHA256SUMS，不将报告扩大为全部生产验收。当前私有回报仅有界 owned-event 传输，尚无 durable journal、幂等应用、实际报撤单、权威逐笔费用和风险资金反映证明；不能据此授权交易。下一阶段 E3 与 E1.4 联合设计和实施，首先明确账户执行 owner、原生意图及持久身份、命令提交不确定性、Core 应用与柜台资金反映的因果契约。MD 关闭阶段 residual unsubscribe 诊断单独保留，不因本批 EXIT_0 宣告已解决。


## 10. E3.1：显式委托意图与提交前持久化（候选，2026-12-09）

以 d7bde77（E2 双 ABI 23/23 用户报告）为基线；复用 order-intent、durable-intent、TTS cold takeover/dual-store 原有实验。实际复核 663695d 的 SubmitOrder、OrderInitialized、FuturesContract 和 RiskEngine::Reservation::is_released：上游仍在 open/closed 时释放 reservation，不能把真实柜台资金已反映视为必然。E1.4 仍采取 §7.5 的单账户保守门禁优先，不复制 Core 风险引擎。

- `execution/intent.rs` 从标准 SubmitOrder 提取最小明确意图：Core trader/strategy/client order/instrument/position 身份、方向、offset、整数手数、限价。验证命令与 init 身份及 client route，明确配置的 SHFE 期货合约、Limit Day、价格/数量网格、原生 i32 手数范围，拒绝未支持属性及 ctp.* 扩展。沿用已研究的唯一 `ctp.offset=OPEN|CLOSE_TODAY|CLOSE_YESTERDAY` tag；平仓必须 reduce_only=true 且明确 PositionId，开仓不指定已有 PositionId。本候选不自动拆单、不推断开平；不认可尚未核对的策略归属、实时涨跌停、交易日历、资金或库存，不是完整发送许可。
- `execution/intent_store.rs` 是 Unix 本地文件系统的最小提交前记录候选，明确部署 namespace+broker+investor+funds account+Core account/client/trader，私有目录/文件，独占非阻塞 OS file lock，显式 initialize 与 open 分离；不自动新建丢失账本，不以 SDK flow 代替持久化，不记录密码。持有 lock 的单 owner 将当前业务日、原生本地键和意图以版本化 snake_case 文档 create_new 写入 pending，同步文件、用不覆盖已有目标的 hard_link 发布、删除 pending、同步目录。任何提交写入失败使 owner 不可继续 prepare；启动检测残留 pending、损坏文件、scope 不同均拒绝。合法 committed 即 unresolved，重开不重发；即使尚未调用 SDK 也不推断已发/未发，保守阻断后续命令。仅一个未决意图；没有删除或标记反映接口，更不发布 Submitted/Accepted。后续真实命令生命周期再引入可证的 resolution/history，不把本次一个记录文件宣称为完整日志。
- 选用已有 std/serde/tempfile，不增加依赖。共享既有 LocalOrderIdentity 和 Offset，不另建 Core 状态机。原生 OrderRef 分配、账户级唯一 owner 配置接入、venue key 全局碰撞边界、真实 submit/cancel、回报 durable consumer、Core apply receipt、反映证据均待下一切片；本批模块刻意不接入实际 submit_order（保持 read-only），也不启用自动报撤或创建生产文件。Unix 文件锁仅覆盖同一受控目录的合作进程，非柜台全局排他；不保证网络文件系统、恶意外部写入或断电语义。
- 双 ABI 单测候选验证显式意图组合及拒绝、独占、scope、重新打开、未决不重写、错误原生 ID、损坏/中断/失败保护。实际 crash-cut、SDK 命令及资金反映不是本批已证，必须在后续同一 owner 的集成试验验证。

## 11. E3.2a：原生 OrderRef 分配候选（2026-12-09）

E3.1 测试辅助函数可见性修复 7c3e2ef 后用户报告 `cargo test --locked` 通过；未提供完整输出、另一 ABI 或 native 回归结果，不宣称双 ABI 验收。

- 在 Trader 层增加独立的原生 OrderRef 分配候选，复用已有 TraderLogin 与 LocalOrderIdentity。仅支持非空 ASCII 十进制 MaxOrderRef（允许零、前导零），以其数值作为初始 high-water；同一 FrontID/SessionID 的已观察委托只抬高该值，业务日不符、非法同会话引用拒绝。负 SessionID 保留；输出单调递增的正十进制引用，12 位耗尽拒绝，不回绕、不复用。其他会话的本地键不等于本会话键；本候选不证明跨会话或账户级唯一性。
- 保持 read-only：不在登录或查询阶段自动创建 allocator，不接入 submit_order，不调用 SDK。真实 owner 必须在已绑定账户、当前 generation、完整且未失效 coverage、持久 store 门禁下恰好初始化一次；任何观察冲突必须阻断命令，重连必须重建并核对未决记录，不允许通过重建 allocator 复用引用。空白 MaxOrderRef 目前保守拒绝，不推断为零，实际柜台兼容性待证。
- 单测覆盖前导零、观察抬升、其他会话隔离、负 SessionID、非法值、日切冲突、起始零及上限耗尽。未执行本地 Rust 编译、双 ABI fixture 或真实柜台发送；订单身份 durable binding、venue key、私有回报和 E1.4 资金反映仍待实施。

## 12. E3.2b：持久意图与交易所身份绑定候选（2026-12-09）

E3.2a e7e65b9 用户报告 test ok；未独立核验完整测试输出。复用现有 reconciliation 的 InstrumentId、方向及 VenueOrderId 编码，不创建第二套 Core ID。

- 仅针对同一已绑定账户、当前有效 coverage、同一 TradingDay，使用完整 FrontID/SessionID/OrderRef 精确定位持久意图；核对合约、方向、offset、投机 Limit Day、原始手数及限价。拒绝重复本地键、数字别名、属性冲突及同一既有 VenueOrderId 对应多个本地键。其他会话相同引用不构成匹配；无匹配、空 OrderSysID 均不证明未发送或可重试；日切需历史恢复。
- 单 owner 将 scope、完整原意图与 OrderSysID 写入独立版本化 binding 文件，复用 create_new、fsync、hard_link、目录 fsync；不改写原意图。相同绑定幂等，冲突不覆盖，重启校验 scope/意图及 ID；残留 pending、孤立 binding 拒绝。绑定不是订单接受、终态、Core apply 或资金反映证据，仍阻断后续命令。调用方必须证明 coverage 与 store 对应同一账户，当前没有运行期接入；全局 venue key 碰撞边界、跨日历史证明、真正报撤单和回报应用仍待实施。
- 单测候选覆盖持久重开、幂等、冲突、缺失、跨日及中断/孤立记录。未执行 Rust 编译或双 ABI 验证，仍保持 read-only。

## 13. E3.3a：账户证据与 owner 生命周期边界（2026-12-09）

E3.2b 7e50c24 用户报告 test ok；未独立核验本机完整输出。

- 复核真实链路：CtpExecutionClient 启动并持有 native slot、generation 与 task group；TraderWorker 持有并替换具体 TraderSession。账户级持久 owner 不能随 TraderSession 重连而重建；应由单一 execution client 生命周期持有，在第一次可产生副作用前获取已显式初始化的 store，跨 generation 保留，停止时先撤销命令资格、完成 worker/native release，再释放 owner。Core cache、订单生命周期及 risk engine 仍归 Nautilus。当前不接入真实报单。
- 先消除 E3.2b 的隐式原生账户前提：ExecutionCoverage 由实际登录 BrokerID 与已完成资金账户核验的 AccountBinding（InvestorID、funds account）携带原生作用域；不是根据订单行猜测，空查询也携带。IntentStore 的身份绑定入口强制比对这三项并检查 session health；无身份、错 broker/investor/funds、已断开或私有事件改变后的 coverage 拒绝，即使其订单字段完全匹配。现有只读测试 constructor 仍可建立无账户证据的合成 coverage，但不能用于持久绑定。
- 原生三元组并不证明部署 namespace、Core account/client/trader、同柜台多客户端排他或当前 worker epoch；后续显式 owner 配置与运行期门禁仍需核验。不得从 endpoint、SDK family 或账户字符串推导全局唯一性。不能用本机锁证明柜台独占。暂不增加公共 config 字段，不改变现有连接行为，不自动创建生产账本。
- 增加错账户、缺身份、失效及私有更新后的拒绝测试；合法匹配仍可绑定。待本地 Rust/双 ABI 验证。

## 14. E3.3b：显式账户 owner 生命周期接入候选（2026-12-09）

E3.3a cfbc8f0 用户报告 test ok；未独立读取完整测试结果。增加可选 CtpExecutionClientConfig.intent_store（CtpIntentStoreConfig: namespace + 绝对 directory），由实际配置及 factory trader/client 身份构造完整 AccountScope。显式离线 initialize_intent_store，要求操作者核验部署账户身份，不自动初始化、覆盖、修复或迁移。None 保持现有 read-only 行为；非 Unix 配置拒绝。现有 struct literal 调用者需显式增加 intent_store: None，已更新已查明的仓库主 crate 调用点。

- CtpExecutionClient 在 native session connect 前打开已初始化 store，持有单一 owner 跨 worker reconnect；同步 stop/reset/dispose 只撤销连接资格和启动关闭，不提前释放 owner；显式 disconnect 完成 task drain 和 native slot release 后释放，失败保留。重复 acquire 不重复打开。缺失/损坏/错 scope/锁冲突/未决意图直接拒绝连接；无恢复 consumer 前，不将既有未决意图发布为 external order 或当成空账户。本切片未接入 allocator、持久 prepare 或 binding 的运行期消费，不允许真实报撤单。
- 客户端直接 Drop 与异步 native release 的严格所有权交接尚未实现；当前仍无 native command 副作用，进入真实报单前必须补齐 drop/cancel/shutdown 故障契约。OS lock 不是柜台全局排他；不同目录的重复配置仍须由部署禁止。暂不增加 Arc/Mutex 包装持久 store，worker 不持有该 store。
- 新增受控 unit test 验证未初始化不创建、显式初始化/重复拒绝、双 client 锁排他、同步 shutdown 不释放、成功 disconnect 后 peer 可获取。实际 SDK 重连/关闭故障与未决启动拒绝的 native fixture 待验证；当前没有执行本地 Rust 编译。

## 15. 持久化职责重新审查与设计约束（2026-12-09，用户确认）

以 Nautilus 为订单、成交、持仓、账户、策略归属、风险及其持久化的唯一系统内权威；柜台是外部实际执行事实来源。Adapter 仅承担原生协议、身份关联、回报转换及确实无法从 Core 和柜台重建的事实。不得复制 Core 状态机、风险引擎或完整持久化系统。优先采用原生可恢复身份，其次可验证的确定性映射，最后才是最小独立持久化。未决提交保留使用 Core 的 retain_unresolved_submissions 等标准契约。上述原则经用户确认。§10–14 保留为候选实现的历史证据，不等于已确定最终持久化架构；暂停继续扩大 IntentStore 与账户文件锁设计，直至本节研究完成。所有真实报撤单入口仍关闭。

### 上游参照

- Nautilus develop 4eea276dcf805d854f112839a7ffbb4ddaecff02：common/src/cache/database.rs、cache/view.rs，execution/src/engine/mod.rs handle_submit_order；Redis/Postgres writer 普通写入异步，不等于报单前 durable commit。Binance Futures new_client_order_id、Bybit order_link_id、IB order_ref、Betfair customerOrderRef 均利用原生回显与 Core Cache 重建身份；IB 同时核验 raw order id、PermId、OrderRef，Betfair 处理引用碰撞；Polymarket retain_unresolved_submissions。检查范围为代表性路径，不宣称全部官方 adapter 都没有独立持久化。正式实现需对项目锁定的 Nautilus revision 663695d39621a249858e2e05c64b1e2035d5b803 复核。
- ctp2rs 锁定 f5d1e3244bb1e8831742e0efbe7a707780e39261，Linux CTP 6.7.11 与 6.7.13 头文件均定义 TThostFtdcOrderMemoType[13]，InputOrderField、OrderField、InputOrderActionField、OrderActionField 等含 OrderMemo；TradeField 不含该字段。CTP 6.7.7 更新说明及 6.7.11 ReqOrderInsert 文档明确其终端订单标记及回显用途。参考 https://ctp.madongdong.com/6.7.11_API/6.7.7BBGXSM.html 、https://ctp.madongdong.com/6.7.11_API/JYJK/CTHOSTFTDCTRADERAPI/REQORDERINSERT.html 、https://ctp.madongdong.com/6.7.11_API/JYJK/CTHOSTFTDCTRADERSPI/ONRSPQRYORDER.html 。BusinessUnit 为内部用途，不挪用；InvestUnitID 为真实投资单元，不挪用。
- OrderMemo 的 C 字符串有效容量通常为 12 字节；锁定 Nautilus client_order_id generator 默认格式包含日期、时间、trader/strategy tag、计数（亦支持 UUID），不能无损通用地压缩到 12 字节。短 hash/token 仅是候选关联线索，不是无碰撞唯一标识；必须检查归属、碰撞和恢复覆盖完整性。不得为 adapter 强制改变 Core 通用 ID 契约。OrderRef 的 12 字符容量不等于柜台接受全部 12 位数值，实际数值上限另验。

### 研究门禁（先证据、后选择架构）

1. 在受控非生产环境独立验证双 ABI OrderMemo 写入与原样回显：OnRtnOrder、OnRspQryOrder、重登录、新 SDK handle/进程、委托撤销后的原标记、拒绝回报，以及交易日切后的可查询覆盖。检查空值、12 字节边界、不同标记、截断/覆盖、其他终端订单；不能用 stub 回显证明实际柜台能力。成交通过已核验订单关联，而非假定 TradeField 自带 memo。真实生产账户不得用于该实验。
2. 检查 Core Cache 恢复的完整订单及归属、通用持久化写入的时序和 crash 窗口；如果短标记仅能在已持久化 Core 订单集合中查找，必须明确 Core 记录缺失时只能保留未知、不能归属或重发。
3. 仅在原生回显/确定性映射不满足要求时，论证最小持久记录、同步边界、账户锁及生命周期；完整 SubmitIntent、单未决命令限制和独立 binding 文件均需重新证明必要性。原生身份匹配成功不代表 Accepted、终态或资金反映。
4. 验收要求包括身份一致性、冷启动、异常中断、重复/乱序回报、跨会话冲突、跨日覆盖、Core 记录缺失、外部委托与禁止无证据重发。当前只验证了文档与头文件层面的字段存在性；没有实际柜台回显或冷启动证据，本次仅更新设计文档，不改变实现。

### 15.1 同日 OrderMemo 原生证据采集候选

复用隔离 tts-probe 的固定 TTS/SimNow 模拟前置及一手清仓约束，增加 --order-memo-test 和明确的 CTP_CAPTURE_ORDER_MEMO=1。双 ABI 新增原生订单/插入错误回报备注 bytes（LocalCTP 6.7.2 不编译该字段）；默认其他模式无字段变化。两种非空标记、空清仓标记；独立 handle 换会话，撤单与清仓后由离线 verifier 验证，不将相同属性当作身份。未独立执行 Rust 编译或模拟账户操作；同日实验也不证明新进程、跨交易日或生产柜台行为。未修改生产 adapter 或账本。

### 15.2 TTS 6.7.11 实测反例（2026-12-09）

用户本机运行 3399193，证据目录 target/test-environment-state/tts-7x24/run-1796786728818936908-423736。用户报告两前置连接成功、一手开仓/活动平今/撤单/清仓核验成功。离线 verifier FAIL: private callback memo mismatch 50。进一步由用户输出按完整原生订单身份匹配的记录：

| 请求 | 发送标记 | 私有回报（含初始、已接受/终态） | 原会话查询 | 替换会话查询 | 总计 |
| --- | --- | --- | --- | --- | --- |
| 50 | OM-Open (7 bytes) | 3 空 | 2 空 | 3 空 | 8 空 |
| 70 | OM-Close1234 (12 bytes) | 3 空（含替换会话撤单） | 1 空 | 3 空 | 7 空 |
| 100 | 空（对照） | 3 空 | 0 | 1 空 | 4 空 |

两个非空标记共 15 条匹配记录均返回零长度字节数组，而非缺失 JSON 字段。该实验反证当前 TTS 端到端链路可依赖 OrderMemo，不定位丢失发生于 SDK、协议还是服务端；不能推广至全部 OpenCTP 实例、SimNow 或生产柜台。原生交易成功与身份回显失败须分别记录。证据为用户提供的结构化输出，未独立读取原始日志或实际线报文。

架构约束：不能将 OrderMemo 回显设为跨双 ABI/柜台的唯一基础恢复能力；仍需证明不依赖该字段的身份关联路径。下一步对原始 CTP 6.7.13 SimNow 受控模拟前置执行同一实验，保持输入、核验逻辑和合约一致。若 SimNow 回显成立，亦仅是该测试环境的能力证据，暂不采用依赖该字段的生产设计。未决命令、Core 记录缺失、跨进程/跨日、拒单回显、全局身份唯一性与最小持久化方案仍待研究。本次仅记录结果，无需重复 TTS 报单或修改运行代码。

### 15.3 SimNow 对照受阻及最小身份恢复研究（2026-12-09）

用户本机 evidence target/test-environment-state/simnow/run-1796787008668258346-424614：summary FAIL、orders_submitted=0、event_count=1（仅 test_private_flow_configuration）、settlement_confirmed=false；nc 对指定 182.254.243.31:40001/40011 均 Connection refused。分类 BLOCKED_TRANSPORT，OrderMemo NOT_RUN，而非字段失败。暂缓该前置实验，不修改连接超时、不推断整个 SimNow 或生产能力，不变更指定前置绕过原模拟实验门禁。待服务恢复再独立复验。

复核项目锁定 Nautilus 663695d39621a249858e2e05c64b1e2035d5b803 的 CacheView、CacheDatabaseAdapter、ExecutionEngine::handle_submit_order、ClientOrderIdGenerator 和 ExecutionClient::retain_unresolved_submissions：订单及执行客户端归属在 Core，adapter 只读 Cache；普通 Core 报单接口不提供逐单同步持久化完成凭证。标准 ClientOrderId 空间大于 CTP OrderRef 12 位十进制空间，且 FrontID/SessionID 由柜台分配。不能用截断、取模、hash 或订单属性相等来证明无碰撞身份；自定义短 ID 只可作为单独部署约束研究，不能成为通用 adapter 默认契约。

仓库已有实验证据：docs/validation/results/tts-native-unknown-submit.md（027）、tts-native-cold-takeover.md（028）记录同日真实 TTS 委托，Core 持久缓存仅 Submitted、未有系统号；探针同步落盘原生意图，新进程以旧 FrontID/SessionID/OrderRef 匹配柜台原单，经标准 reconciliation 恢复 Accepted、原策略归属、零重发；028 更验证双进程强杀及新策略撤原单、清仓。旧实验基于完整意图及指定文件 Cache 后端，不证明最小记录足够或任意 Core 后端具备 crash durability。order-intent.md（004）证明订单初始化 tags（含 ctp.offset）能经 Core 订单事件重建；accepted-recovery.md（006）证明订单/归属/位置索引缺失需独立阻断，不得从价格数量猜测。上述旧探针用旧上游 revision，不能直接作为当前生产实现验收。

候选最小模型：在显式账户作用域内记录 ClientOrderId ↔ (TradingDay, FrontID, SessionID, OrderRef)，原生引用分配后、首次可能产生柜台副作用前完成可靠保存；原生订单合约、方向、offset、手数、价格从已恢复 Core 初始事实与查询交叉核验，不默认重复持久化整个 SubmitIntent。若转换依赖未保存的 params、默认值、配置或非一对一拆单，需要额外不可推导事实，不能擅自省略。Core 订单缺失、身份冲突、查询覆盖不足或不确定提交均不能自动认领、重发或视为无副作用；保留原生关联证据，账户命令准入失败，等待权威恢复/操作员处置。已存在 Core VenueOrderId 也须核对原生身份；未证明 Core 已可靠保存可恢复身份前，不删除原关联。独立 binding 文件、单未决限制、账户锁、存储实现暂不定案。候选需以固定旧证据做最小化对照实验：仅身份映射+完整 Core 恢复；缺 Core 订单/索引；相同价格数量的不同委托；同 OrderRef 异会话；跨日/未知提交；冲突及重复回报。先验证信息充分性，再设计存储和生命周期，不扩大生产 IntentStore。当前仅更新设计文档。

### 15.4 原生客户端标识与 Core 持久化接口（2026-12-09）

用户明确要求深入研究客户端传入、柜台返回的身份机制。CTP ReqOrderInsert 文档规定 OrderRef 用户可维护、会话内唯一、数字递增；nRequestID 用户维护且无递增约束；SessionReqSeq 由 API 自动维护。ReqOrderAction 明确要求原样使用回报的 OrderRef；BusinessUnit 保留/内部用途，不挪用。双锁定 ABI InputOrderField 与 OrderField 均含 RequestID、OrderRef，TradeField 仅含 OrderRef 等原生关联字段而无 RequestID/OrderMemo。RequestID 结构体字段和 API nRequestID 不可混同；字段存在不证明其原样持久返回。参见 https://ctp.madongdong.com/6.7.11_API/JYJK/CTHOSTFTDCTRADERAPI/REQORDERINSERT.html 、https://ctp.madongdong.com/6.7.11_API/JYJK/CTHOSTFTDCTRADERSPI/ONRTNORDER.html 、https://ctp.madongdong.com/6.7.11_API/JYJK/CTHOSTFTDCTRADERSPI/ONRSPQRYORDER.html 。两套 vnpy 网关实际源码（vnpy/vnpy_ctp、vnpy/vnpy_tts 的 gateway 文件）均在报单时递增 OrderRef，构造上层 orderid=frontid_sessionid_order_ref，回报时直接重建，按 OrderSysID 建运行期映射。这利用了原生 ID 作为上层 ID，而 Nautilus ClientOrderId 在连接/报单前由策略产生，不能直接将二者等同。RequestID 可用于额外关联的假设待证；其 i32 空间也不支持任意 Core ID 无损编码，短 ID 方案须另证碰撞与归属。

新增隔离 --order-identity-test 模式及 inspect-order-identity.py：两非连续 OrderRef、区分 payload RequestID 与函数 nRequestID，采集回报/查询/替换会话/撤单后和成交引用。诊断字段不作为原交易清仓比较条件；只分析观测，不能推导跨日、全局唯一、拒单、断电。待本地编译及实际 TTS 实验；SimNow 仍 BLOCKED_TRANSPORT。

锁定 Nautilus 663695d 的 common/cache/database.rs 和 cache/mod.rs：通用 Cache::add(key, Bytes)、actor/strategy state、CacheDatabaseFactory 是可扩展基础设施，但 CacheView 只读，普通 Cache::add 持久化失败可仅记录日志；没有 adapter 可用的逐单 durable receipt。CacheDatabaseAdapter::flush 明确为清除持久数据（Redis flushdb，Postgres 删除 trader rows），绝非同步落盘，禁止用作报单前 barrier。不能绕过 Core 借用 mutable Cache、伪造订单事件或挪用策略 save/load。若证据最终要求最小独立映射，优先评估注入小型 identity persistence 接口、复用部署数据库连接/事务能力，而非必然维护独立 JSON 账本；暂未选定后端，不修改生产代码或 Core。

### 15.5 TTS OrderRef / RequestID 同日实测（2026-12-09）

用户本机运行 cee608b，证据 target/test-environment-state/tts-7x24/run-1796787646905836278-425258。原生实验 PASS，提交 3 笔，撤单及清仓成功。inspect-order-identity.py 用户输出：OrderRef=21/52/53（原始字节一致），对应 payload RequestID=100050/100070/100、API nRequestID=50/70/100。19 条委托观测均返回 payload RequestID，其中前两笔 15 条明确区分 INPUT 与 API；另外 8 条成交回报/查询观测均原样返回 OrderRef（共 27 条引用观测，含重复查询，并非 27 笔独立委托）。原会话、替换会话、终态及撤单后查询均一致。结论为当前 TTS 实测支持独立的结构体 RequestID 回显及同日新 handle 查询保留，不证明正式 CTP、唯一性、任意取值、跨进程或跨日契约。用户输出未独立核验完整原始日志。

下一步无须新报单：复用 --read-only + CTP_CAPTURE_ORDER_IDENTITY=1，以同一模拟账户、全新进程与独立 flow 目录进行委托查询，compare-order-identity-recovery.py 比对原始三笔 test_insert、旧最终 query 112 与新 query 12；核验完整原生身份、字节、payload RequestID、OrderSysID、终态，要求两次 PASS、相同 ABI/环境、零新报单、相同交易日及新 session，不根据新登录身份替换旧订单的原始身份。日志脱敏不能证明两次配置为同一真实账户，操作者必须保证。跨日或查询缺行不推导字段被清空，也不授权重发。

候选方向：OrderRef 是原生委托关联键，RequestID 是可验证的附加标记，不将其擅自作为全局唯一 ID。若采用完整 ClientOrderId 的确定性短指纹，须明确 i32 容量、碰撞、多策略/多终端作用域、外部委托及 Core 数据缺失；单一哈希匹配或有限候选集合唯一不证明真实归属。OrderRef 数字递增也限制其任意编码空间；不得把两字段的理论位宽简单等同可用无损编码空间。不默认更改 Nautilus 通用 ID 或承诺零独立持久化。先完成冷查询证据，再审查边界、重复值、真实柜台语义及最小映射方案。生产 adapter 不变。

### 15.6 同日冷进程查询通过与 RequestID 取值研究（2026-12-09）

用户本机运行 ce19e24 的 compare-order-identity-recovery.py：原 run-1796787646905836278-425258，新只读 run-1796787808110149692-425348，均位于 target/test-environment-state/tts-7x24。三笔原 OrderRef=21/52/53、payload RequestID=100050/100070/100、终态 0/5/0 原样匹配，新进程零报单、同日独立 Trader session 与 flow 目录，旧最终查询与新查询的原生身份及 OrderSysID 一致。用户确保使用同一模拟账户；未独立读取日志，未证明跨日、柜台重启、任意取值或正式 CTP 契约。结论：TTS 同日可从柜台冷查询恢复两个原始客户端字段。

CTP ReqOrderInsert 文档对 payload RequestID 仅定义请求编号、非必填；nRequestID 无递增规则的说明不能直接推广到 payload RequestID。下一样本在现有受控 --order-identity-test 下设置 CTP_IDENTITY_REQUEST_CASE=duplicate-max，前两笔使用相同 i32::MAX，API 参数保持不同，OrderRef 保持各自递增，清仓保持普通值；由实际回报、同日查询、替换 session、撤单后查询与独立只读冷查询验证。失败必须拆分重复与上限两个变量；负数、零另验。inspect-order-identity.py 现要求已观测的 payload RequestID 原样匹配才返回 0，不声称唯一性。未执行 Rust 编译或柜台实验。

锁定 Nautilus 663695d39621a249858e2e05c64b1e2035d5b803 crates/common/src/factories/order.rs 的 market/limit 等接口接受 Option<ClientOrderId>，允许部署层显式自定义 ID；并非默认生成器不可变。crates/model/src/identifiers/client_order_id.rs 为 Ustr 身份，默认生成器支持完整日期/时间/tag/计数或 UUID。因而两条路线应区分：通用 adapter 必须接受合法 Core ID 并保留身份，不能假定有限字段组合可无损编码所有合法值；受控部署可自愿采用具有可逆编码的有限 ID 域，但必须证明持久唯一性、递增约束、多策略及外部委托隔离，并明确不属于通用默认契约。对任意 Core ID 的短 hash 即使当前缓存仅找到一个候选也不构成来源证明，尤其不能把外部委托碰撞误认成策略原单。RequestID 不是天然唯一的订单键，原生标记可作辅助证据，尚不能据此取消所有独立持久化。生产代码不变。

### 15.7 TTS 最大正整数与重复 RequestID 实测（2026-12-09）

用户本机证据 target/test-environment-state/tts-7x24/run-1796788149054235168-425789，inspect-order-identity.py 输出原生实验 PASS、3 次提交，OrderRef 70/101/102 分别携带 payload RequestID 2147483647/2147483647/100，API nRequestID 50/70/100。19 条委托观测与 8 条成交观测（重复查询非独立订单）中 OrderRef 均原样返回；19 条委托 payload RequestID 全部匹配，前两笔 15 条证明最大正整数且不同委托可复用相同值。第三笔在 replacement session 使用较小值 100，证明本样本跨会话不要求全局递增，不单凭此证明同会话允许下降。新 handle 查询与撤单后保留最大值；该最大值样本尚未独立新进程查询。用户提供结构化输出，未独立读取原始日志。

下一样本 zero-min 在同一原始会话使用 0 与 i32::MIN，保留清仓正常值与 API 参数；失败时可用 zero-only/min-only 分离变量，避免将联合失败误归因。分析脚本增加 --expect-case 验证实际提交值，避免误读历史证据。尚未编译运行该新增样本。完成后用同一账户、同交易日的一次全新只读采集，分别对 duplicate-max 与 zero-min 原始证据比较；仍不等同跨日、正式 CTP 或完整 i32 值域认证。

RequestID 重复值实测说明其不能单独作为订单键。优先研究作为原生身份关联的辅助证据；一般 ClientOrderId 与有限回传字段间不存在任意无损编码。任何可选短 ID 约定都须显式约束生成域、持久唯一性及账户/策略/终端边界。现有 IntentStore 暂不扩展，生产代码不变。

### 15.8 TTS 零值/负整数实测及确定性身份关联边界（2026-12-09）

用户本机证据 target/test-environment-state/tts-7x24/run-1796788489422011462-426219；inspect-order-identity.py --expect-case zero-min 确认正确样本。原生实验 PASS、3 次提交、撤单及清仓完成，OrderRef 119/150/151，payload RequestID 0/-2147483648/100，API 参数 50/70/100。19 条委托观测的 RequestID、27 条委托与成交观测的 OrderRef 均匹配；前两笔同原始会话，证明该样本允许同会话下降及零/最小有符号整数原样回显。结合 15.7 的正整数上限、重复值与 15.6 的普通值冷查询，可将 RequestID 作为当前 TTS 经实测的附加标记候选；仍不保证所有 2^32 值、正式 CTP、跨日、柜台重启。用户提供结构化输出，未独立读取原始日志。边界值冷查询合并为一次新的同账户同日 --read-only + CTP_CAPTURE_ORDER_IDENTITY=1，分别对 15.7 和 15.8 两源目录调用 compare-order-identity-recovery.py，无需新报单或改代码。

重新核查锁定 Nautilus 663695d 的 Betfair 实现：crates/adapters/betfair/src/common/parse.rs:129 的 make_customer_order_ref 保留 <=32 字节字符串，否则取末 32 字节；legacy 取首 32 字节。execution.rs:323 起从 Core 缓存恢复 OCM，2377 起注册提交并在已追踪 ref 冲突时 Denied，1933 起按 customer ref 查询，5514 起避免将单个异合约候选误认成原单。这是有限外部 ID 与 Core 关联的可参考模式，并非任意截断无碰撞或柜台归属证明；CTP 的 i32 标记空间更小，且缺少同等完整字符串通道。引用 https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/betfair/src/common/parse.rs#L125-L152 与同 revision execution.rs。不能直接照搬截断策略。

设计研究应区分：(1) 已有 Core VenueOrderId 时使用经验证的原生交易所身份恢复，无需为了 RequestID 强制额外文件；(2) 未取得 VenueOrderId 时需要可靠关联原始提交，原生 OrderRef 仍须遵守单调分配，RequestID 可独立承载可重算标记，不能因短指纹命中即认领；(3) Core 缺失时，有限标记不能重建任意 ClientOrderId、StrategyId 等事实，保留未知且禁止重发。即便碰撞概率很低，另一个终端相同标记和同属性委托仍是确定性反例。候选算法必须分别证明已知集合内可判别性和原单来源；不将账户级锁、完整意图、单未决限制或独立存储直接定为必须，也不先承诺删除。若考虑受控可逆 ID，须另有明确上层约定，而非强制通用 adapter。研究阶段生产代码不变。

### 15.9 边界值冷查询通过；通用订单身份恢复的必要条件（2026-12-09）

用户报告新的同账户只读证据 target/test-environment-state/tts-7x24/run-1796788658310771488-426297，compare-order-identity-recovery.py 对两组原实验分别 PASS：70/101/102 对应 2147483647/2147483647/100，119/150/151 对应 0/-2147483648/100；两组终态均 0/5/0，原生身份、OrderSysID、OrderRef bytes 和 payload RequestID 匹配，零新报单。结合 15.6，累计 9 笔同日独立进程恢复成功。依据用户输出，未独立检查原始日志，同一账户由操作者保证。关闭 TTS 整数边界实验切片；SimNow 仍受前置阻塞，跨日/任意值/正式柜台/柜台重启未验证。

**锁定 Core 语义复核。** 663695d 的 crates/model/src/events/order/submitted.rs:49-69 仅提供 Core ID、account、事件与时间等字段，280-282 的 venue_order_id() 固定 None；accepted.rs:50-77 则有必需 VenueOrderId。不能提前伪造 Accepted、Updated 或修改 Core ID 以借用持久化；ExecutionClient::retain_unresolved_submissions（common/src/clients/execution.rs:116-122）仅使无权威证据的未确认订单不被本地超时关闭，并不产生可恢复映射。venue_order_ids() 是已证明的逻辑订单更换多交易所 ID 的历史接口，不是报单前写映射的扩展点。当前项目 reconciliation.rs:515 order_id 规范化 instrument:day:OrderSysID；order_report 以 client_order_id=None 生成柜台报告；ensure_cache_covered 当前对无 venue ID 的活动/在途 Core 订单直接失败。execution.rs generate_mass_status 在发布前调用该门禁，submit_order 仍 read-only。故现有 Core 路径可保留已证实的交易所 ID，但不能单靠现有接口解决首次 native send 与收到/持久化 Accepted 之间的缺口。不得绕过门禁。

**通用身份设计推导。** 反例：两个合法 Core ClientOrderId 映射同一 32 位 RequestID；或一个外部终端产生同 marker、同合约/方向/开平/数量/价格的订单。仅凭一次唯一候选查询无法区分原单已发与原单未发而外部单存在，且重新登录不能推导旧 FrontID/SessionID。即使在 OrderRef 中嵌入更多 hash 位，单调与容量约束仍使任意 ID 无法可逆编码，有限候选无碰撞不证明来源。通用 adapter 不默认采用 hash 认领，也不强制用户自定义 ID。独占部署、预先约定的可逆短 ID 域可作为另行验证的可选能力，而非通用契约。

**候选最小事实边界。** 账户作用域内不可变的 ClientOrderId ↔ (TradingDay, FrontID, SessionID, OrderRef)，首次可能产生外部副作用前须具备可恢复的可靠绑定；若选用 RequestID 标记，可由版本化确定性函数重算或只在它不能重算时保留该整数，默认仅交叉核验，不是权威归属。无需默认复制 StrategyId、PositionId、合约、价格、数量、offset 等已可由 Core 恢复的事实；若缺失这些必要事实必须阻断，不凭映射伪造 Core 原单。正常有已证实 VenueOrderId 时使用 Core + 原生查询。缺 VenueOrderId 时使用可靠预绑定 + Core 订单 + 同批权威柜台事实，验证后给标准 OrderStatusReport/FillReport 正确填入原 ClientOrderId；随后由 Core 执行 reconciliation。订单回报可携带 RequestID，成交无此字段，成交应经经验证的原生订单/交易所身份关联。缺映射、缺订单、冲突或查询覆盖不足，保持未决，不自动重发、不默认为外部单后解除门禁。无副作用或已终态的结论需要独立证据；不能仅以本地返回码或一次查无记录裁决。映射的保留/删除必须覆盖 Core 持久化确认和原生历史覆盖，目前无逐单 durable receipt，先不设计自动删除。并发身份记录与单未决门禁、账户锁是不同问题，不因最小记录就证明需单未决全账户串行，也不因存在标记就证明可取消锁。

下一切片以现有 027/028 冷恢复固定证据建立纯关联试验：将完整意图中的可重建字段从持久化候选移除，只保留 scope/client ID/local identity；真实 Core 恢复记录提供经济属性；分别验证匹配、错账户/交易日/会话、相同经济属性不同委托、相同 RequestID、Core 缺失、重复/冲突、原生无系统号与覆盖不足。须证明能为标准报告填入原 client ID，不能将纯 JSON 往返视为 Core 接管。先验证信息充分性及门禁，再选存储接口、原子性、生命周期、性能和并发策略。现有 IntentStore 暂保留作为候选，不追加完整账本；生产代码未修改。

### 15.10 最小映射充分性离线验证候选（2026-12-09）

审查 027/028 已提交摘要及原 native_strategy_crash.rs：摘要不包含完整 Core 缓存和查询行，必须使用用户本机保留的真实 checkpoint，不能用摘要伪造恢复数据。新增隔离 tts-node --tts-native-minimal-identity-prepare/restore 及 test-minimal-order-identity.py。准备阶段从旧完整 intent 投影 scope（本实验 Core account/client，实际柜台同账户沿用历史受控证据）、ClientOrderId、TradingDay/FrontID/SessionID/OrderRef；恢复工作区只有 identity、实际 Core order events/cache、fresh query 与 preflight account，不复制完整 intent/controller checkpoint/预期恢复报告。恢复读取 OrderAny::from_events，核对账户/client/position index、显式 offset tags、合约、方向、数量、精确 Decimal 价格与原生 key，再复用既有真实 LiveNode 标准 reconciliation 入口，生成带原 ClientOrderId 的 OrderStatusReport。旧 fixture collection 时间在最小模式取实际 Submitted 时间，仅为离线既有报告时间输入，不是柜台受理时间断言。正例对照原报告的订单/策略/系统号/开仓成交/仓位/冻结/零报单。12 负例覆盖错账户/日/会话、Core 订单/路由/位置索引缺失、同经济属性错引用、重复 local/system key、无系统号、价格冲突、缺查询；要求具体拒绝且不写恢复 Core 文件，不能把任意异常当通过。无 SDK 进程、无实际报单。旧 027/028 原始 checkpoint 未在仓库；需用户本机选择保留样本及原行情目录，若缺失或 Core revision 不兼容则 NOT VERIFIED。旧原生证据没有 RequestID，不伪造为真实回显；多活动订单、相同 RequestID 对抗、跨日及生产存储生命周期另验。未执行 Rust 编译、未运行本地真实证据；生产 adapter 与现有 IntentStore 不变。

### 15.11 最小映射 027 对照通过；独立样本及终态成交扩展（2026-12-09）

用户本机当前 Core 编译运行 e9db5ac：源 target/validation/tts-native-027-regression.9aBIyy，市场输入 target/test-environment-state/tts-7x24/run-1795860087024755607-3（原市场路径不明，选择时间相近且含完整合约及行情的替代输入）。工作目录 target/validation/minimal-identity.vX4uny；完整 intent baseline 恢复 CTP-STRATEGY-70 / CtpTts-001 / venue 7841 / ACCEPTED / opening trade 7819 / 1 手持仓、1 手冻结、0 新报单。最小 identity 正例及 12 个具体负例均 PASS（comparison）。用户输出未独立核验原始文件。证明此受控 027 样本在实际 Core cache、账户基线与原生查询可用的条件下，不必保存完整经济属性即可恢复原订单与策略归属；不证明独立存储实现、任意并发/账户/日、生产持久性。完整对照取旧 outbound collection 时间，最小路径取 Core Submitted 时间；未做事件时间逐字节等价声明。027 旧 snapshot 缺 position detail，不能借此认证完整成交事实。

下一切片：028 源 native-strategy-crash-9f55b349-4971-4140-b52f-1b98e04c7319（7925）；029 源从本地 FILLED checkpoint 选择（7977/7985 实测摘要），全部复用当前 Core 及共同市场输入做完整对照。Python runner 新增 --expect-status FILLED，核验实际 closing 结果（单笔成交、原仓位平至零、未知 per-fill commission、已知毛 PnL），五项追加负例：缺/重复 closing trade、错 offset、错 volume、非零冻结，总 18 项；活动单仍 13 项。该旧终态探针先经标准 reconciliation 确认原订单后使用真实原生 OrderFilled 经 Core process 完成成交，不能宣称生产 FillReport 或完整自动对账已通过。未实测新增 Python 路径；Rust/生产 adapter 不变。不以短 RequestID 匹配替代原生身份；已验证回显用于后续可选交叉证据，不是最小记录成立的必要条件。

### 15.12 最小身份充分性四样本验收及候选存储收缩（2026-12-09）

用户本机报告 cf9c533 后 028 target/validation/minimal-identity.RnxXRM：13/13，venue 7925、opening 7901、Accepted、持仓/冻结 1/1。029 两组 target/validation/minimal-identity.t3cGMP 与 minimal-identity.F3SpLB：各 18/18，venue 7985/7977，opening 7960/7952，closing trade 7961/7953、price 3081、quantity 1、每单仅一成交事件及原 position 两成交事件、平仓毛 PnL -10.00、逐笔 commission unknown，持仓/冻结 0/0，零新报单。加 027 共 4 正例+58 负例=62/62，四组完整 intent 对照均恢复。使用相同替代市场输入 run-1795860087024755607-3；原市场路径不明。用户输出未独立核查原始文件。活动/终态固定历史样本证明仅持久化身份而非经济属性的信息充分性；终态经旧探针 Core.process 应用真实成交，未证明生产 FillReport 自动恢复。

本次在尚未接入真实 submit/cancel 的 E3 候选实现中收缩 record：NativeOrderIdentity 只持有 ClientOrderId、TradingDay、LocalOrderIdentity，账户与路由由 AccountScope 定义；SubmitIntent 仍是瞬时命令翻译，不再可序列化。已有文件后端保留作可靠性候选，schema 2，拒绝旧 schema 1 且不自动迁移/覆盖（若旧候选库已初始化须人工保存与处理，不删除）。BindingRecord 暂保留原生映射和交易所身份（instrument_id + system_id，非完整经济属性），无删除/解除门禁。prepare 验证已验证瞬时意图与 client ID/trader 一致，原子提交机制不变；bind_from_coverage 直接由 Core Cache 的原始 Initialized 事件、Submitted 状态、account/client route、position index 与 contract 重新投影 SubmitIntent，复用同一个 command shape validator；不会根据持久化记录构造或补造 Core order。当前缺 Core、未处于 Submitted、缺 route/contract/必要 position index 等均拒绝。测试增加最小 record 字段检查、Core 订单/route/account 缺失及旧版本保护，原先 bind tests 改走实际 Core Cache fixture。尚未本地编译或运行。当前单未决、owner lock、文件后端只是候选，不能从 62 项证明其最终架构；没有生产真实报单、恢复门禁开放、跨日、Core durable receipt 或自动删除。下一步先本地单元回归，再研究多订单关联/持久化后端、生命周期及确定性恢复对 Core 报告的接入。

### 15.13 身份记录集合、恢复门禁及保留契约（2026-12-09）

4d3733c 的本地单元回归尚未收到结果，本切片仅设计审查，不继续叠加未编译生产修改。重新核查 intent_store.rs:172-174 的 Option<NativeOrderIdentity>/Option<BindingRecord>、prepare 的 has_no_pending_intent 门禁，以及 execution.rs:183-197 acquire_intent_owner 在 open_account 之前拒绝任何非空记录。它们是尚未有恢复消费者时的保守试验限制，不能作为通用领域契约。session.rs 的 TraderWorker 已按 generation 管理原生会话和查询，失效先清 generation；当前 reconnect 只有证明旧基线时才恢复账户。不得用删除未决记录或伪造基线使其通过。

**集合不变量。** 单笔身份记录的原子性与账户所有订单的串行生命周期无关。候选为按账户作用域持有多条不可变 ClientOrderId ↔ (TradingDay, FrontID, SessionID, OrderRef) 关联。两方向均须唯一，数值等价 OrderRef 拼写不产生新身份；同 ClientOrderId 不同原生 key 或同 key 不同 ClientOrderId 皆拒绝。重复完全相同记录的读取/确认可幂等，不赋予再次 SDK send 的权限。正常同一已验证 generation 的多个在途委托与断线后的未知提交应分离：允许多条身份同时待柜台确认不代表允许未验证资金/冻结下连续报单。账户资金、可平数量、Core apply 与柜台反映因果约束独立审查。当前单线程命令入口与原生 OrderRef allocator 可以顺序分配和写前绑定，不必等待每笔柜台确认。存储写失败、generation 失效或发现冲突时停止新增副作用，但保留查询/诊断能力；不能将普通在途数量直接作为账户恢复门禁。未决是恢复证据状态，不应成为永久持久化字段的同义词。

**连接与命令准入分离。** 对成功打开且结构完整的非空身份存储，未来需要允许安全登录、读取原生查询与 Core reconciliation，仍不准新增交易指令。当前 acquire_intent_owner 拒绝连接须在恢复消费者完成后改造，而非先解除。存储损坏、账户作用域不一致、重复键、锁失败仍须阻断本账户 owner 接管；只读诊断另行隔离。覆盖快照、Core 原订单、路由、原生 identity/attributes 与交易所 identity 全部成立后，在标准 report 中填入已验证 ClientOrderId；ensure_cache_covered 必须支持验证后的显式关联，而不是要求未知单预先已有 venue ID 或跳过所有 inflight。Core 持久化初始化/route 缺失及未持久化 Submitted 的崩溃窗口需保守处理；当前 from_recovered_order 只支持 Submitted，不能从持久化身份自动构造 Core order 或假定 Initialized 就已发送。保留 retain_unresolved_submissions，保持查询与未知状态直到权威证据；不能仅因快照没有匹配行就断言未发送。

**生命周期和第二份 binding。** 建立 identity 后即使得到 SDK return 0、OnRtnOrder、Core 内存 Accepted 或查询确认，均不构成 Core durable receipt。当前锁定 Core 没有对 adapter 的逐单持久化确认，flush 是删除数据而非同步屏障（15.4）。候选默认保留最小记录，已确认记录不再自动阻塞正常准入；不设计按天、按终态或按计数删除。若仅需同日可重查场景，第二份持久化 BindingRecord 可由原始映射与柜台查询重建，不能默认每笔必须第二次写盘；但跨日原始 key 无法查询、已证实 system ID 的长期证据及 Core 持久化未确认需要单独验证，故现有 BindingRecord 暂不删除。恢复时发现已持久化 Core VenueOrderId 与记录/权威柜台事实一致，应使用它而非再将订单按 Submitted 恢复。Core 缓存淘汰、历史覆盖不足、外部终端碰撞仍保留未知而非自动认领或重发。RequestID 不作为唯一键，也不为已验证最小集合强制增加编码、散列或字段。

**后端候选。** 最小数据契约为独立账户作用域下的 load/insert_new，成功返回必须是可恢复的持久提交，两方向唯一性在同一原子边界检查。当前仅候选本地可信文件后端，可用多个独立不可覆盖记录与原有目录/文件同步约束做首个实验；无需先新增通用数据库框架、异步 writer 或依赖。部署可后续注入具备事务与明确提交保证的数据库实现（例如同一数据库的独立命名空间），不复用 Cache::add 的无逐单确认语义。存储接口不接受完整 SubmitIntent，不提供 Core 订单状态更新或自动 resend。单 owner 的范围须覆盖 native send/release，现有文件锁只能证明同路径协作排他，不能证明账户全局唯一；未修复 Drop 与 native release 之间的缺口前不放开报单。后端性能目标应由实测 fsync/并发提交/恢复量决定，不提前选型。

下一切片（待 4d3733c 本地回归）：纯身份集合不变量 + 既有文件后端最小多记录实现，先不改变生产连接门禁/不发送订单。验收：两笔同属性不同 ClientOrderId/原生 key 可保存并冷恢复；同 ref 异 session 可区分；相同 RequestID 不影响关联；双向冲突、数值别名拒绝；重复 prepare 不授权再次发送；第二笔写失败不损坏第一笔且关闭当前写入准入；多记录 reopen 检测损坏；不同顺序查询正确关联，无 system ID、缺 Core 或缺查询覆盖不能解锁。随后标准 report 接入、状态门禁与资金反映单独验证；不将合成集合测试等同生产执行验收。

### 15.14 E3.4b 多身份集合候选（2026-12-09）

用户报告 4d3733c 回归 test ok（未提供完整双 ABI 日志）。此前 E0061 经取消 TTS header/target 环境覆盖后消失，不更改两 SDK ABI 调用。当前切片改造现有候选文件存储为多记录：HashMap 按 ClientOrderId 和 canonical (TradingDay, FrontID, SessionID, numeric OrderRef) 双向索引，原始字符串保留用于精确匹配；同数值别名不产生新键，异会话同 ref 可分别保存。绑定按 ClientOrderId 索引并以 VenueOrderId 反向拒绝跨批次冲突。每条不可覆盖记录使用规范原生键文件名（不使用任意 ClientOrderId 作路径），单同步 owner 复用固定 pending 文件，原有 sync/hardlink/dir sync 不变。open 在同一锁内验证全部记录/文件名/作用域/重复键，先加载 identity 再加载 binding；残留 pending、非法文件或孤立绑定阻断；schema 3 拒绝 1/2，不自动迁移。可信本地文件系统假设不变，不能检测人为删除所有证据或保证不同目录账户全局排他。正常多条记录的 prepare 不再依赖空存储，仅检查 poison 和唯一性，不允许重复 prepare；它仅表示身份持久化，不授权 native send。已有 execution connect 保守空存储门禁仅改名 is_empty_and_healthy，不放开实际恢复或交易；submit/cancel 仍 read-only。绑定单条从 Core 取经济事实，不改变状态，不释放门禁。

新增测试：同经济属性/同 ref 异 session 两单冷恢复及反序查询绑定；双向重复/数字别名；第二次写入失败保留第一笔并 poison；不同查询批次 venue 冲突；损坏/错名第二记录阻断。原有保护测试改为新文件名/按 client 查询。RequestID 不在现有 OrderSnapshot 中，本切片没有伪造字段或宣称重复 marker 专项测试；其不参与键和匹配，之前 TTS 证据保持有效。单同步文件后端仍是待性能验证候选，不新增数据库依赖；未建立真正 runtime 并发、资金准入、跨日覆盖、durable receipt 或自动清理。新增代码待本机编译/单元测试。

### 15.15 E3.4c-1 当前批次可信身份进入标准报告（2026-12-09）

用户报告 d89fd77 本地 test ok（未附完整日志）。源码复核：build_mass_status 由当前完整原生覆盖、结算逐笔费用、inventory、position detail、archive 构造标准报告；ensure_cache_covered 要求所有活动/在途 Core order 已有 VenueOrderId，且现有仓位及成交覆盖一致。不得因恢复身份而放宽原有经济事实门禁。Core ExecutionMassStatus 的 reports getter 返回副本，add_fill_reports 追加，不能取副本随意写回导致重复成交。

本切片将 store 原有 bind 分成只读 verify_binding 与可选持久化 binding，复用所有原生 scope/health/原始 Core facts/精确 local identity 检查，新增 Core venue 双向索引冲突检查。verified_submissions 在相同 Coverage 中要求每个保留记录都为可重建的 Submitted Core 订单、存在唯一当前原生 venue ID；返回本次批次的映射，缺任何一条或冲突则失败。不从历史 BindingRecord 单独认领、不要求第二次写盘。build_recovered_mass_status 是内部联合入口，只接收实际 store 与 coverage，不接受调用方任意传入映射；原 builder 内部给当前 order report 写 client ID，成交 report 经已核对的 order/venue identity 继承，不改 archive。原费用/成交总量/持仓/历史验证不变；ensure_cache_covered_inner 只允许已证明 Submitted 原单通过该关联满足 venue coverage，并校验 order/fill report client ID 一致；普通 ensure_cache_covered 不信任仅在 report 上填的 ID。最后再次检查 coverage freshness。未修改 Cache、未发事件、未接入 runtime connect/generate_mass_status，当前生产门禁不变。已确认/历史记录、Initialized 缺 Submitted、变化仓位的终态恢复（现有 position coverage 保守相等）、逐笔费用未知等仍未支持；不能将这次入口等同全生产对账。后续须审查 Core 的 report apply、position identity/strategy ownership、baseline 比较和连接门禁，再通过真实 Core 集成验证。

测试新增双 Submitted 同经济属性、逆序查询、无关委托不认领、标准报告写入原 client ID、Core 未变、无第二次 binding 写盘、普通 gate 拒绝仅带 ID 的报告、缺其中一条原生/Core 记录及有成交数量无实际成交拒绝。尚未本地编译/运行；当前仅候选集成路径。真实 FillReport positive、已知 venue 恢复及 Core apply 留下一切片。

### 15.16 E3.4c-2a 真实 Core manager 活动单接管及仓位语义审查（2026-12-09）

用户报告 1d6a91d 本地 test ok。复核锁定 Core 663695d：live/execution/manager.rs:761 reconcile_execution_mass_status 先发布原始报告，按 client ID/venue ID 找 Core order，生成并通过 ExecutionEngine::process 应用事件，重建 venue index；2015 的来源检查只警告，故 adapter 的 scope/identity 硬门禁不可移除。4816 起 reconcile_order_with_fills 通过原 order 创建 reconciliation 事件，5730 起 create_order_fill 使用原 order 的 trader/strategy/client ID，同时直接携带 FillReport.venue_position_id。3140-3180 targeted position fill prep 会拒绝显式 venue position 与 Core mapped position 冲突；execution/engine/mod.rs:3838 determine_position_id 首先考虑 Core index，再按 OMS 类型处理原生 position。当前 adapter 的 position_id(account,instrument,side) 是账户聚合库存的合成标识，不是 CTP 提供的策略仓位 ID；不可把它直接当任意原策略 PositionId，尤其多个策略共享同一合约同向库存时。订单身份恢复充分不等于仓位所有权恢复充分。下一步须独立验证 Core virtual position 与柜台库存分桶的对应关系、真实成交和 fee 证据；现有 position coverage 相等门禁保留，不用改 ID 或生成缺失订单强行通过。

新增 root 单测 recovered_working_orders_are_applied_by_actual_core_manager_once：实际 adapter identity store 冷开、实际 build_recovered_mass_status、实际 Core ExecutionManager + ExecutionEngine + upstream StubExecutionClient（仅模拟传输，无 SDK）。两笔同属性不同策略的 Submitted 订单在逆序 query 中恢复 Accepted，核验原 ID/strategy/route、双向 venue 索引、每单恰三事件、无关外部委托保持不认领（测试明确 filter_unclaimed_external=true / generate_missing_orders=false，并非生产配置默认）、无 submit。用新 manager 对同一报告再应用，要求零新增事件且原 cache 状态不变；此为 manager 再建，非新进程持久化验证。无生产路径改变；未本地编译/运行。正例仅 working order，不能视为真实成交去重/position recovery 或 runtime readiness 已通过。

### 15.17 E3.4c-2b-1 策略虚拟仓位开仓成交实验（2026-12-09）

用户报告 f4be628 本地 test ok。锁定 Core 663695d 复核：execution/engine/mod.rs:3764 OMS 由策略 override / 注册 client 决定；3838 determine_position_id 先用 Core index，Hedging 有显式 fill.position_id 时使用该值，没有时 4051 determine_hedging_position_id 生成或继承 Core 自有 ID；cached_fill_position_id 对冲突显式 ID 在 Hedging 下拒绝，validate_fill_for_position 主要检查合约，不能把它当策略所有权硬门禁。live/execution/manager.rs:1740 对带 venue_position_id 的 hedge position report 按该具体 ID 查 Cache，而非 CTP 账户同方向总库存。当前 CTP client 默认 Hedging；不能为了匹配聚合仓位切换成 Netting（策略可 override，且中国期货同时多空库存和今昨仓不能净额代替）。账户侧库存 (account,instrument,side,bucket) 与 Core PositionId 是不同对象。

新增真实 adapter report builder → 实际 Core ExecutionManager/ExecutionEngine 的受控实验。两策略相同合约方向价格各开 1 手，实际 identity store 冷开，合成柜台订单、成交、精确逐笔 fee 3.18、两笔 position detail、账户 2 手 Today Long，使用现有完整验证器，先生成原聚合报告。仅在测试中投影已明确归属且未分配仓位的开仓 order/fill reports，将 venue_position_id 置 None、聚合 PositionStatusReport 留作独立 oracle 不提交给 Core。关闭合成缺失订单/未认领外部单物化，使用 upstream StubExecutionClient (Hedging)，要求真实 Core 建立不同策略两个独立虚拟 PositionId、分别原 trade ID/fee/qty、总量等于原账户库存，fresh manager 重复报告无新增事件且无报单。此为合成数据上的 Core 接口机制实验，不是实际原生成交回报或生产恢复报告修改；stub 不声明 requires_authoritative_fills，验收靠明确原成交 ID、数量、费用与事件数，不以推断成交作为通过。没有改动生产报告，没有放开交易或忽略仓位门禁。尚未本地编译运行。后续需验证针对 Core index 明确的 close fill、部分平仓、策略双向及今昨桶总量、外部未归属成交、已存在仓位与跨日，特别是 Core position 事件不能单凭 CTP position detail 推断策略级今昨分配（柜台实际消耗开仓批次与策略虚拟配对可不同）。最终应以 Core order/fill/position 为内部权威，CTP aggregate/detail 为物理库存证明；是否采用二阶段报告与 post-apply verification 需进一步审查，禁止未经验证省略 position reports 后宣称账户恢复完成。

### 15.18 E3.4c-2b-2 指定策略平仓与物理批次不同归属实验（2026-12-09）

用户报告 ce08a8b 本地 test ok。沿用实际 Core manager/engine 开仓实验改为两个参数化 case：A 开 1 或 2 手，B 开 1 手；两笔均为同日同向同价格的独立策略仓位。开仓按原实验验证并重放。随后以原 Core position index 指定 A，创建独立 Submitted 卖平今 1 手，持久化新的最小身份，冷开文件 store；完整合成当日 query 含两开一平、精确逐笔 fee、物理库存和明细。故意让柜台明细中 B 的开仓批次 trade 74 remaining=0、closed=1，而 A 的批次仍全部存在；这只是逻辑/物理分离的合成反例，并非声称真实柜台采用某种批次消耗算法。实际 verify_binding 证明新单身份，普通 build_mass_status 核验完整物理事实；现有 production ensure_cache_covered 仍拒绝聚合/虚拟仓位不一致，不修改门禁。仅测试中将新平仓 order/fill 投影为已确认原 client ID 且无虚构 venue position ID，保留完整 native report 作 oracle，不把聚合 position report 或已应用历史 fills 再交给 Core。要求 A 完全/部分减仓、B 不变、正确 trade ID/fee、仓位与物理库存总量相等、fresh manager 重放不重复事件、无提交。该实验不是生产完整 mass report apply，也不证明跨日或真实柜台明细配对。已完成订单身份记录不能再通过 all-Submitted verifier 是已知限制，测试只验证新平仓单，不伪造历史状态。尚未本机编译运行，无生产代码改变。

下一切片：建立独立的账户方向库存核验与 Core position ownership gate（拒绝错策略、错方向、超量、无法归属），核验多空分别守恒而非净额。今昨桶为物理约束，不能把柜台 opening detail 剩余数量直接定义成某策略逻辑可平数量；策略层指定 offset 与逻辑 position 归属分别验证，若要支持按策略今昨仓分配，需定义额外业务政策并验证跨日事实，不可从柜台推断。后续评估完整历史/已确认身份消费、标准 report projection 和 post-apply 核验，再接 runtime。

### 15.19 E3.4c-2b-3 独立逻辑仓位归属和方向数量核验（2026-12-09）

用户报告 8ad81fb 本地 test ok，完全/部分策略平仓合成反例通过。新增 execution/virtual_positions.rs 两个无状态候选证明函数，暂未进入生产路径。verify_close_target 对已明确归属且有 Core index 的 close 校验 offset、client route、position index、Core position id/account/trader/strategy/instrument、非 EXTERNAL、open/Hedging、相反方向、足量；不根据物理 opening detail 决定逻辑归属。当前输入为完整尚未应用的 close 量，仅是单笔目标仓位证明，不是可平可用量、不扣其他在途单、不判断 funds/native bucket、不作为通用历史成交重放（已关闭目标不能用它重复证明历史成交）。verify_directional_inventory 对已独立验证的 SHFE physical mass report 与 Core 当前 open position 按 instrument+Long/Short 汇总正整数手数，检查报告账户/合约/符号/重复方向、Core 正确符号与数量、精确双向 map 相等；不需要匹配合成聚合 PositionId，也不净额抵消。它只证明数量，不证明所有权、费用、时间覆盖、Core apply 或恢复完成；不接受任意 report 作为原生权威，最终调用者必须维持同一有效 Coverage 和完整事实链。当前没有把函数接入 runtime，保留原 ensure_cache_covered 门禁。

测试在两个已通过的真实 Core 开平仓参数化实验加入：开仓及平仓后方向数量一致，fresh manager 重放后再核验；模拟柜台多+1/空+1（净值相同）及缺仓位报告，均拒绝；目标仓位正确则通过，错 account/client/strategy/position/side/超量及完全关闭后新平仓拒绝。均为受控合成事实和真实 Core，尚未编译运行。下一切片须对已确认/历史 identity 的生命周期及原 Core order/venue 双向索引进行一致性检查，构建完整归属投影而非仅挑选新成交；随后研究 Core post-apply 观察边界与已应用事件、余额及物理库存的核验。真实多空、今昨桶与跨日、外部未归属、在途预留均另行验收。禁止把两个无状态证明当完整交易准入或另建策略仓位账本。

### 15.20 E3.4c-3a 同日已确认订单身份恢复（2026-12-09）

用户报告 cebaa57 test ok，并报告三个编译 warning。删除 OrderSide 两枚举值已穷尽后的 unreachable wildcard；测试 IndexMap remove 改为显式 shift_remove，不改变其他行为。

当前切片扩展同日保留记录消费者：Submitted 必须无 venue identity/index；Accepted、PartiallyFilled、Filled、Canceled 必须有 Core order 自身 venue ID 及双向一致 index，且原 Initialized 的经济属性仍与当前 order 一致；不支持其他状态、改单、跨日或淘汰 Core order。已成交的开仓订单可以拥有 Core 生成的 position index，该 ID 不作为原始命令 close target；无成交的开仓必须未分配 position，close 仍保留原 index。新鲜原生 local key/原始属性/venue ID/已有 binding 一致性全部保留。Core 已成交数量不能超过柜台事实，已 Filled/Canceled 的终态及累计量必须一致；不以新 query 自动撤销终态或推断缺失成交。verified_submissions 改名 verified_orders，仍要求全部保留记录被当前同日证据覆盖；没有自动删除、跳过或认领缺失记录。报告构建入口使用新验证集合，原仓位覆盖门禁不变。

测试增加实际 Core working order 已 Accepted 后重建恢复报告、重复对账零事件、柜台 sysid 冲突拒绝；已有两策略平仓实验在第二批查询中同时核验两笔已 Filled 开仓及 Submitted 平仓的三条身份。仍使用旧测试投影消费平仓报告；未接入生产完整投影或运行时。已知终态身份匹配并不证明 Core 已持久化、完整 fill/position 事实一致或跨日安全。未本地编译，warning 清理亦待回归确认。下一步独立完整报告投影及 post-apply 证明。

### 15.21 E3.4c-3b 同日全归属虚拟仓位恢复投影候选（2026-12-09）

用户报告 a576ebc test ok，未提供完整 warning 输出。新增 reconciliation/virtual_recovery.rs，限定无跨日 archive、全账户同日订单均由保留身份及当前 Coverage 证明、Hedging 策略、SHFE 成交。构造完整已核验 physical report，保留账户聚合库存作独立证据；投影全体订单及成交（含已应用历史），去除并非柜台真实策略 PositionId 的合成字段，不把聚合仓位报告交给 Core。独立 VirtualRecovery::verify_applied 不以 manager 返回成功为准：核验每笔订单状态/数量/双向 venue index，已应用成交 ID/账户/合约/方向/数量/价格/佣金/事件时间和原策略、原 position index/position event，最后核验多空方向库存。前置检查拒绝外部未归属、Core 订单/历史缺失、既有成交差异、错归属，按目标仓位累加尚未应用的 close 数量拒绝超量；不重新计算策略 PnL 或物理批次分配。当前要求已存在目标仓位，不支持同一批从零恢复开仓再平仓，亦不支持跨日、Core purge、历史修正/flip、真实费用缺失或外部账户活动；在途可用量/资金/实际 Core 持久化、Coverage freshness across apply 尚未建立。此候选未接生产 connect/generate_mass_status，不删除旧 gate、不开放交易。将此前两组开/平实验从手工筛选改为完整报告投影，平仓批次同时含两笔既有开仓，应用前 verify_applied 失败，应用及新 manager 重放后要求通过；未本地编译运行。后续独立负例、完整恢复后观察边界与生命周期验证。

### 15.22 E3.4c-3c 恢复证据有效期及双向仓位历史审查（2026-12-09）

用户报告 b4d4e33 test ok。审查发现 VirtualRecovery 原仅在 build 末尾检查 Coverage freshness，此后丢弃原始 session/private update witness；即使 Core 完全符合旧快照，期间 native private update 或 disconnect 也可能使其过期。本切片保留原 ExecutionCoverage，report() 返回 Result 并重新检查 freshness，verify_applied 在实际 Core 事实核验前后检查同一 witness。不是新增计时器/轮询/状态账本；当前 TraderHealth 的 invalidation 单向性沿用。不能防止调用方保存已经取得的 report 后继续应用旧证据，也不保证最后检查之后无竞态；后续 runtime 必须结合实际 generation/命令准入原子边界，禁止以一次 verify 返回作为永久授权。没有把原生分批查询变成全局原子快照，仍以既有 Coverage 语义为前提。

补齐双向 Core position history 验证：不只 open position，也检查 closed position；每个 position event 必须对应当前已证实的 order fill，原 order/position/strategy/trader/index 一致，全账户同一 TradeId 不可重复出现在 position 历史；不能只凭 broker report 中存在同名 trade 即认为 Core order 已应用。此仍为完整同日、已归属、无 correction/flip/purge 的受限候选，并不验证完整的 PnL/资金计算，也不覆盖历史 position snapshots。新增两类负例：真实 Core 已成功应用 working report 后，分别标记 private update / session invalidation，原对象 report/verify_applied 以及重新 build 均拒绝；同经济属性不同 native key 外部委托不能进入 fully attributed virtual recovery。原开平仓测试改为 report().unwrap()。尚未本地编译/运行，生产路径不变。

### 15.23 E3.4d-1 只读运行时恢复入口及实际应用观察边界（2026-12-09）

用户报告 9d7f786 test ok。锁定 Core 663695d live/node/mod.rs:451-552 先等待 engines connected，再 perform_startup_reconciliation；:921-1019 调 generate_mass_status 并同步 reconcile_startup_mass_status，初始化 Portfolio；:1030-1095 检查 unresolved positions、注册 external orders。common/clients/execution.rs 的 ExecutionClient 没有对账成功通知；live/execution/client.rs 转发接口也无。不能令 is_connected 等待 Core apply，否则启动死锁；不能把 generate_mass_status 返回、emitter enqueue 或 Core startup delay 当 apply receipt。当前选择只读接入，命令边界最终必须 revalidate，不修改上游、不加 polling/sleep。

健康非空 identity store 不再阻断 owner acquisition，scope/lock/corrupt/poison 仍 fail closed。connect 仍按既有 native account bootstrap；非空 store 禁止 legacy empty recovery；generate_mass_status 在该分支走已验证 VirtualRecovery，保留本 Core 线程 RefCell<Option<(epoch,proof)>>，返回 projected report；不设置旧 RecoveryBaseline 或提前更新 account reconciliation status；显式拒绝 settled archive（当前同日候选）。verify_current_recovery 观察实际 Core Cache、原 Coverage 及当前 generation，前后检查，返回值只是瞬时事实，不是持久化 receipt 或 SDK permit；新 report 请求及 begin_shutdown 清除旧证据。所有 submit/modify/cancel 继续 read-only。身份模式断线后旧 worker 无 baseline 且不允许 empty recovery，仍可重连 transport 但 account 不可用，需明确的重新启动/恢复流程，暂不自动发布改变的账户恢复报告。Legacy 无身份记录的 read-only 路径不改变。此处没有可自动调用的 Core apply hook，verify_current_recovery 当前仅内部候选和测试，不能宣称 Node startup/Portfolio 或账户交易 readiness 已确认。

测试实际 CtpExecutionClient acquire + generate_mass_status (mock native query channel), 实际 manager/engine (stub transport) 消费后调用 verify_current_recovery，验证 report 前/生成后未 apply 拒绝、apply 后通过、报单前后始终拒绝、generation 变化/私有更新拒绝、shutdown 清证据保留 owner、explicit disconnect 释放。未连接真实 SDK，未完整 LiveNode 测试；未本机编译运行。后续需验证实际 LiveNode 的启动/停止/恢复回调边界及 reconnect full reconciliation；资金、在途预留、原生命令原子边界仍未建立。

### 15.24 E3.4d-2 LiveNode 启动/关闭边界实验（2026-12-09）

用户报告 6a2165b 本地 test ok。新增真实 LiveNodeBuilder/LiveNode::start/stop 生命周期实验，使用测试专用 ExecutionClientFactory 和 Transport 转发实际 CtpExecutionClient 的生命周期、报告、账户及报单方法；仅替代 native connect/login/query worker，以 task group + synthetic Coverage 和实际 account emitter 模拟柜台，生产代码不改。预置 Core Submitted order 与冷开 identity store，使用 Sandbox、明确无 lookback/无 synthetic missing orders，两种配置顺序执行：reconciliation=true 由 Node 自行发起一次 mass query/apply，进入 running 后检查原 order Accepted、venue id、三事件及实际 verify_current_recovery；false 不查询，Core 保留 Submitted、恢复证明不存在，即使 Node running 仍拒绝报单。两种均要求 owner 在连接期间排他、关闭后不可用且释放。关闭对账的场景允许 Core 因 retained Submitted 报 unresolved shutdown error，但仍要求 teardown，不能通过跳过对账开启交易。没有安装实际策略或验证 on_start 回调，观察点是 Node::start 返回后的 running 边界；未用实际 SDK、跨进程持久化或 reconnect。尚未本机编译运行。下一步审查 reconnect 的 queryability 与真实准入证据，不以 Node running 当交易许可。

### 15.25 E3.4d-3a 身份恢复模式重连查询边界（2026-12-09）

收到用户完整 3756 行双 ABI 日志：9d7f786 各 431 passed/0 failed/8 ignored，6a2165b 各 432/0/8，70a9ab7 各 433/0/8；每次每 ABI calendar 12、ctp_trade_matching 5、integration 26 passed，calendar_performance 1 ignored；最新双 ABI 合计 952 passed、0 failed、18 ignored，无编译 warning。live_node_identity_recovery_startup_boundary 两 ABI 均通过。此为本地自动测试验收，不等于生产交易。

非空身份模式 worker 之前在 reopen 中只能走 legacy baseline / empty recovery；两者均禁止时即使 native 重新登录也不会发布 generation，导致无法请求完整对账。新增内部 ReopenState 三种结果 Blocked / Queryable / LegacyReconciled，identity_recovery 为只读 worker 创建时固定属性（当前无报单，不会改变 identity 集合）。身份模式成功登录并绑定账户后仅发布 account state 事实，不发送未经 Core/identity 验证的 mass report、不建立旧 baseline。run 对 Queryable 发布新 health/epoch，恢复 queryability，account status 不标为 reconciled；监控 private invalidation，拒绝不可查询或过期 epoch 的请求。legacy 分支保持原有比较语义。实际 Core thread generate_mass_status 仍须重新获取 Coverage / 校验身份；此前 pending proof 不可跨 generation。没有修改上游，无新计时器或轮询；没有实现自动请求/应用新 mass report，LiveNode 的 periodic granular report 接口不能被假定等价于完整恢复。身份模式目前仅能在显式完整报告调用边界完成核验，所有报单撤单仍禁止。

扩展已通过的 CtpExecutionClient + actual manager/engine 测试：gen1 恢复后 native health 失效、gen0 拒绝；模拟 worker 发布 gen2，新连接可查询但旧 proof 拒绝；重新调用真实 adapter mass builder、Core 重复同一订单零事件、verify_current_recovery 通过；私有更新再次拒绝，owner 生命周期保持。该测试模拟 generation 交接而非实际 SDK worker reconnect；尚未本地编译运行。后续验证真实 worker/native 重连、runtime 完整对账触发路径、资金及在途约束。不得从 queryable 或成功返回 report 推导 trading ready。

### 15.26 E3.4d-3a 回归日志修复：真实 Portfolio 测试依赖（2026-12-09）

用户报告 584d701 test ok，但日志出现 TESTER-001 send_order_event: no registered endpoint 'Portfolio.update_order'。锁定上游 663695d crates/portfolio/src/portfolio.rs:310-324 Portfolio::new 注册 handlers，:436-458 注册真实 order event endpoint；crates/execution/src/engine/mod.rs:4340-4369 Accepted/Canceled 等事件正常向此 endpoint 派发，margin fill 亦有独立派发路径。仓库四处 standalone ExecutionEngine::new 测试没有 Portfolio；scope trader TESTER-001 与该日志一致。此为明确的 fixture 缺陷，不能把 Cache 断言通过解释为完整事件消费者通过；用户未提供该行对应的具体测试名，仍需复跑确认。实际 LiveNode 自行构建 Portfolio，不额外创建、不修改生产路由。

修复：增加锁定同一 revision 的 nautilus-portfolio dev-dependency（已有 transitive package，仅 Cargo.lock 根包 dependency 集合增一项）；四处 standalone manager/engine fixture 持有真实 Portfolio，共享 clock/cache，缺账户时添加与既有 fixture 一致的 venue-reported CNY MarginAccount，calculate_account_state=false。不注册空 handler、不降低日志级别、不改变 Core 或生产 Adapter。既有两策略开平仓参数化实验增加真实 Portfolio.net_position 断言（开仓后、重放后、平仓后及重放后），使 Portfolio 事件消费具备独立验收。未本地编译运行，尚不能确认日志消失或无其他 Portfolio 诊断。若仍报错，须捕获准确测试名及前后日志；继续 E3.4d-3b 前先消除测试环境缺陷。

### 15.27 E3.4d-3b-1 运行时报告消费路径及不支持查询契约（2026-12-09）

用户报告 900e269 test ok，未单独给出 ERROR grep 结果。上游固定 revision 审查：startup LiveNode::reconcile_startup_mass_status 使用 ExecutionManager；运行期间 LiveNode::process_exec_event (node/mod.rs:2125) 经 AsyncRunner::handle_exec_event/handle_exec_report (runner.rs:617-665) -> ExecEngine typed endpoint -> ExecutionEngine::reconcile_execution_report / reconcile_execution_mass_status (engine/mod.rs:1045/1979)，并不是启动的 manager 路径。后者按 order/fill bundle 处理，并做 order snapshot stale 检查，但不能将其等同于已通过的 manager 实验；没有 CTP generation/coverage witness 作为标准报告字段，也没有回传 apply receipt。SystemEvent 仅 SocketState，Socket reconnect registry 是 transport reconnect control；不能用它假装完整对账请求。当前不注册伪造的 endpoint、不借 data 响应通道传递 execution command、不在 SDK worker 操作 Core Cache，不直接自动发布旧证据或创建独立 manager。先证明 runtime 正常入口的语义；完整自动触发与证据在 dispatcher 边界的有效性尚待设计。

另发现 ExecutionClient 未实现的 granular order/fill/position 查询默认返回 Ok(None)/Ok(empty)，provides_bulk_position_coverage 默认 true；Core manager periodic checks 将成功空报告视为查询事实，错误结果则标记 failed client（manager.rs:2281/2863）。对当前仅支持完整 MassStatus 的 CTP，这种默认语义不正确。显式四项 granular override 返回不支持错误，并声明无 bulk position coverage；既有 targeted capability false、full MassStatus 实现保留。该修复独立于 identity recovery，避免以缺失实现声称空仓/空单，未实现实际 periodic query。测试在可查询模拟 session 调用真实 CTP trait 四种查询，要求错误、无 native request、随后原 full query 仍正常；两策略开平实验扩展到 startup manager 两 case 和 runtime AsyncRunner + registered actual ExecutionEngine endpoint 两 case，沿用完整报告、真实 Portfolio、Core order/fill/position、physical oracle、重复消费与无新报单断言。Runtime case 仍是同线程受控 dispatch，不含 LiveNode ingress 队列/manager tracking，注册 client 为 upstream stub（不声明 authoritative fill），不是实际 SDK。未本地编译运行；不改变真实报撤单 gate。下一步在实际 CTP authoritative client / LiveNode ingress 验证，并研究重连的 host-thread 自动触发、过期排队报告及 post-apply 观察边界。

### 15.28 E3.4d-3b-2 实际 CTP 能力契约及运行时缺失成交负例（2026-12-09）

用户报告 12c8015 test ok。审查发现 ExecutionClient::handles_order_venue 默认比较 venue() 与 instrument venue；CTP venue() 是账户 issuer CTP，而合约 venue 是各交易所。既有 config.routing() 只配置 engine 路由，不能代替 client 自身 capability 判定；上游 engine::requires_authoritative_fills 在缺 client index 时也按 account/handles_order_venue 查找能力，正常 submit 的 venue 校验和 manager position source 选择均依赖此接口。现 override 以 config.exchanges 中已配置的真实交易所为准；CTP 本身不是合约交易所，未知或未配置 venue 拒绝。保留 account issuer/配置 routing/只读 gate。factory 测试新增 SHFE/DCE 正例及 CFFEX/CTP/BINANCE 负例。

原四组 startup/runtime 两策略开平测试保留 Stub 路径，额外四组将真正 CtpExecutionClient 注册至真实 Core engine，验证 authoritative fills、retain unresolved、granular coverage false、正确 exchange route。此注册不连接 SDK、不模拟已连接状态、不转移 identity owner（原报告 builder 仍独立真实 store）。Runtime actual client 额外负控：刻意绕过 adapter builder 直接向 Core 正常 report ingress 提供只有 Filled order rows、无 FillReport 的不完整报告，要求只能确认 Accepted、无成交/position/Portfolio exposure、verify_applied 失败；随后完整原始报告仍须正确应用，原开平、重放、费用、库存、Portfolio 断言不变。Stub case 保留 submitted_order_ids 断言，actual case 只证明实际客户端明确拒绝 submit 且未连接 SDK，不宣称捕获所有 native sends。既有 LiveNode transport fixture 转发实际 handles_order_venue / provides_bulk_position_coverage，避免 wrapper 使用默认语义。

自动重连报告尚不接入生产：上游 DispatchSender::send 接收 domain message，无 adapter freshness predicate；SystemEvent 只表示 SocketState，不能触发全量 reconciliation；ExecutionReport::MassStatus ingress 是普通 engine consumer，没有 generation witness/显式 apply receipt，队列中的报告可能在消费前失效。需要独立证明 core-thread 触发和 dispatch-time 边界，不能以 worker enqueue 成功代替事实。当前无新增后台轮询、无 Core 修改。未本机编译运行；运行时负控预期基于 pinned upstream engine/mod.rs:1124-1194（authoritative 缺失时只确认接受并延迟 fill-dependent transition），实际完整路径是否适配须回归确认。下一步先验证实际 CTP 能力测试，再决定自动触发方式。

### 15.29 E3.4d-3b-3 同步恢复消费边界及自动触发限制（2026-12-09）

用户报告 2e35f30 test ok。锁定 upstream 663695d 审查：common/live/runtime.rs 提供全局多线程 runtime 和阻塞桥，不承诺任意 adapter 创建的 !Send future 在 LiveNode owner thread 驱动；live/task.rs TaskGroup 管理 worker lifetime，不是 host callback executor。common/live/sender.rs DispatchSender / common/live/dispatch.rs DispatchMessage 捕获 callback ancestry、传递 domain message，但不提供 adapter 自定义 pre-dispatch predicate。common/messages/execution/report.rs 定义 GenerateExecutionMassStatus DTO，但未在 TradingCommand 或 SystemCommand 提供对应 runtime dispatch；node/mod.rs startup 由 node 自身借 LiveExecutionClient 并 await generate_mass_status，run()/run_with_mode() 拥有 loop，exec_manager_mut 不是可从 adapter 调用的 handle。SystemEvent SocketState 只是通知。ExecutionEvent::Data(CustomData) 用于业务数据发布，不应伪装私有 execution command；data response marker 与 clock timer 也不提供完整恢复所有权/生命周期契约。不能假定自动 runtime recovery 可通过上述接口可靠完成；当前选择保持 explicit full reconciliation/controlled node restart，不修改 upstream，不引入跨线程 Cache、第二 manager、轮询或自定义数据/行情命令桥。此为当前 pinned upstream 及既有约束下的设计选择，不宣称所有 host integration 方案均不可能。

新增内部同步 apply_current_recovery 候选（未接 production caller）：take pending (epoch, proof) 后在真实消费前重新验证 native witness、全身份集合、当前 Core facts（verify_before_apply），确认 generation，释放 Cache/RefCell borrow 后同步调用 consumer；应用后校验 Core facts、库存和 native witness/generation，成功才保留 proof。调用方必须在 Core owner thread、无 engine/cache borrow、同步消费，不允许 callback 仅 enqueue；不具备类型层面强制 callback 同步应用能力，因此不得将其作为公共交易 permit。失败丢弃本次 proof；不能回滚已发生的 Core mutation。原 startup trait generate_mass_status 返回 clone 的路径不改变。仍存在 native callback 与实际 dispatch 之间的不可完全消除窗口，最终交易准入必须另有 command boundary；没有永久 readiness 标志。

扩展已有 runtime generation fixture：gen2 经同步 consumer 成功、随后 private update 使 proof 在分发前失效（consumer 不得执行）；gen3 有效 proof 同步消费期间 private update 导致 postcheck 拒绝，已执行 consumer 不回滚、proof 丢弃、报单仍拒绝；额外在真实 Core cache 切换 strategy OMS 为 Netting 后 verify_before_apply 拒绝，恢复 Hedging 后通过。测试未执行实际 SDK 或自动 LiveNode 重连，尚未本地编译。后续先完成当前受限恢复阶段验收，再研究 host 官方可支持的运行时恢复请求（必要时独立 upstream proposal，不修改本项目依赖源码）；不将自动重连交易作为本轮可用能力。


### 15.30 E3.4d 受限恢复回归检查点与 E3.5 私有流转入条件（2026-12-09）

用户报告 67e9d80 test ok；本次未取得完整双 ABI 日志、测试数量或 ERROR 诊断清单，按用户报告记录当前切片回归通过，不独立宣称完整 native/LiveNode 验收。E3.4d 受限同日、全归属、已存在目标策略仓位的恢复候选结束本轮单元/受控 Core 实验；实际 SDK worker reconnect、运行时自动触发、持久化后端重启及跨日/外部活动等保留为未关闭事项。apply_current_recovery 未接生产 caller，不能视作交易许可。生产 gate 继续关闭，不修改 Core、Data 或现有依赖。

下一阶段 E3.5 先研究私有流正常消费与事实有效期，而非直接开启报撤单。重新核对当前 src/ctp_api/trader/callback.rs:275–299（OnRtnOrder/OnRtnTrade 同时设置 private_update 并转移 owned row）、src/ctp_api/trader.rs:256–281（TraderHealth::is_current 将 session validity 与单向 private_update 合并）、src/execution/session.rs:171–198（serve 优先等待 invalidation，失败撤销 generation）与 :201–215（身份恢复只发布新账户事实、恢复 queryability）。现有任何非空私有回报都使该代恢复 witness 不再 current，在只读候选中是保守失效策略；正常交易回报则是经济事实而非 transport 故障。直接取消该失效检查、清零 dirty 标志、只把回报交给 Core 或反复重连，均无法证明完整性。

下一切片设计先区分三类事实：transport generation（断线/终止/回调丢失时不可信）、private stream observation（同代有序接收、重复/冲突与明确缺口）、recovery coverage witness（相对于一次查询/应用边界的有效性）。这不是三个并行状态账本，也不假定 native 多查询原子性。先审查现有 bounded callback ingress、查询等待期间的私有事件处理及溢出/停止路径；以受控原生 SDK fixture 验证正常私有回报无需使 transport generation 失效、查询期间回报不丢弃、重复经济事实不重复应用、不可证缺口或陈旧 witness 阻断准入。具体序号/缓冲和应用机制必须依照现有实现与上游消费边界选择，尚未冻结。恢复证明过期与 transport 失效不可再混用；未知身份、费用、资金反映、在途预留仍各自 fail closed。继续不发送真实报撤单、不引入轮询/sleep、不增加第二套 OMS/Portfolio 或跨线程 Core Cache。


### 15.31 后续批量实施与验收方式（2026-12-09，用户确认）

用户认可后续路线并明确要求改变此前逐小切片确认的方式：按完整领域工作包批量推进，降低交互、提交及本地编译频率，质量门禁不降低。技术研究、内部设计、实现、单元/集成测试、源码复审、文档同步在批内自主完成；仅在重大架构或既有约束冲突、不可推导的领域决策、需要本机集中验证、真实柜台操作授权时中断。已认可范围不重复征求同意。批内可有必要的原子提交，但不逐提交要求用户验收；相关测试合并为一次本地验证入口，失败时定向修复并集中复验。不能运行的测试显式标记未执行，不能用退出码代替领域验收。

后续工作包（编号是实施规划，不代表已实现或生产就绪）：

| 批次 | 范围 | 主要验收目标 |
| --- | --- | --- |
| Batch 1 / E3.5 | 私有回报流 | 分离 transport、private facts 和 coverage witness；正常私有回报消费、查询竞态、重复/冲突/缺口及故障边界 |
| Batch 2 / E3.6 | 订单生命周期 | 原生指令与 Core order event 映射；身份、报撤、拒绝、未知提交；受控 SDK 验证 |
| Batch 3 / E3.7 | 成交及库存 | 权威成交、费用、今昨/冻结、策略仓位与真实方向库存、跨交易日 |
| Batch 4 / E3.8 | 资金与风险 | 复用 E1 及 Core 风险生命周期；在途未反映风险、费率/资金证据、最终 Native admission |
| Batch 5 / E3.9 | 完整恢复 | 同进程/跨进程、断线新增事实、跨日、外部活动、Core 持久化及恢复准入 |
| Batch 6 / E3.10 | Execution 整体审查 | 正确性、所有权、资源、并发、性能、过度设计及文档清理 |
| Batch 7 / E4 | 受控完整集成 | 双 ABI、LiveNode、Data/Execution、故障注入、多策略/多合约/多交易所及稳定性/性能 |
| Batch 8 / E5 | 授权模拟交易 | SimNow/OpenCTP 实际模拟报撤、资金库存对账、故障及跨日 |
| Batch 9 / E6 | 正式生产验收及发布 | 正式柜台配置、只读验证、另行授权的小规模真实交易、支持矩阵及发布 |

依赖交叉的工作可合并设计、实施或调整顺序；不可把前一批的候选验收当作后一批真实交易授权。E6 将原 E5 中生产边界单独列为阶段。首版真实命令范围仍以既有 §4 与编码设计为准，其他市场/指令列入研究或支持矩阵，不默认扩大实际准入。自动运行时完整对账、真实费用、资金反映和跨日等未闭合项必须明确保留。禁止修改 Nautilus Core、复制通用 OMS/Portfolio/Account、跨线程访问 Core Cache，或破坏已验收 Data 契约；不使用 sleep/轮询掩盖协议语义。真实报撤单门禁继续关闭，直到适用能力及授权条件满足。

当前下一批为 Batch 1 / E3.5，按 §15.30 的研究门禁与完整工作包推进。


### 15.32 Batch 1 / E3.5 私有事实入站及证据失效边界（实施候选，2026-12-09）

基线 db2dad6。审查发现原 query::next_event 返回完整 PrivateOrder/Trade，QueryPacing::send 却在流控等待直接丢弃返回值，collect_query 的 response extractor 同样丢弃非查询回报，idle worker 又把正常私有回报当连接失效。此次统一 TraderEvents 消费入口：保留原始 owned 私有观察（含 receipt 和账户 scope），对查询调用方只返回 PrivateActivity；无新增线程、第二条原生队列或等待。保留重复和冲突候选原始观察，不在传输层擅自推断同一经济事实。4096 条未处理观察为暂定明确上界；达到上界后的下一条显式失效当代并报错，不静默覆盖历史。空私有回调为显式 gap，先失效证据再通过正常 callback queue 报错；正常回报不使 NativeSessionValidity 失效。SDK callback queue 原有 overflow/断线/关闭门禁保留。

TraderHealth::is_transport_valid 与 is_current 分离；CtpExecutionClient::is_connected 观察 generation 与 transport，get_account、完整报告请求及其发布仍要求当前账户证据。worker idle activity 和查询期间收到私有事实只撤销 account status，继续保持正常 transport；原有查询失败、gap、overflow 仍按不可信 generation 处理。遗留恢复分支在私有回报发生期间仍不能发布陈旧报告。该设计不重置 private_update，因尚无权威私有经济事实应用与确认机制，不能令新报告自动恢复当前性。保留 session 内观察，不宣称跨断线/停止持久化；释放时记录未处理数量，实际完整恢复依赖后续工作。真实命令仍全部拒绝。

测试候选覆盖真实 SPI 回调、查询 pacing 和 response collection 中的到达顺序及重复保留、证据在 dequeue 前失效、容量溢出、null gap、Core client 的连接/账户证据分离；现有双 ABI native recovery private-trade、stop-during-recovery 等回归继续复用。没有真正 Core 私有订单/成交应用，经济身份去重/冲突裁决和资金库存更新尚需与 E3.6/E3.7 联合完成；正常运行 SDK 私有回报至 Worker/Core 的完整 native 端到端证据未取得。不能把此候选标为整个 E3.5 完成。下一次本地集中验收沿用 run-execution-account-validation.sh；未在当前环境编译、执行。


Batch 1 同一批交付补充 native live fixture：ctp-session-fixture 增加独立私有回报触发文件，在 Core 已恢复原一手 hc2701、已收到首条 quote 后，以实际 OnRtnTrade 发送与查询完全相同的原成交行（复用 row builder），不触发断线。双 ABI 脚本新增 trader-fills-private-live：要求 private callback 后 account status 失效、停止前 front 与 logical Trader 不断线，后续 quote 上原 Core order/position/trade/fee 完全保持，未发布新的 mass/account 事实，正常停止且释放原两个 Trader handle，退休时明确记录一条未处理私有观察。该用例是正常私有回报入站及保守阻断验收，不是新成交应用验收；后者仍须 E3.6/E3.7 的权威身份/费用/事件映射。原 pacing 单测同时保留同 TradeID 冲突数量，不以原始字段猜测经济唯一性。新 native fixture 未实际编译运行。

### 15.33 Batch 1 双 ABI 集中回归（2026-12-09）

用户提供 main@88721c6 的完整 status.tsv 输出：target/validation/execution-account.EE8MAN，25/25 EXIT_0（verifier 1，CTP/OpenCTP 各 12）。两套 ABI 的 trader-fills-private-live、private-trade、stop-during-recovery 均通过严格脚本断言。按用户输出确认本轮私有回报入站、保守证据失效及原有恢复回归通过；未独立读取 native.log、完整单元测试日志与 SHA256SUMS，不从 EXIT_0 推导生产可交易。E3.5 剩余权威经济事实应用、去重/冲突及跨会话恢复与后续批次联合闭合。

### 15.34 Batch 2 / E3.6 原生命令协议边界（实施候选，2026-12-09）

按 §7.7–7.8 及已有 one_lot 探针复用当前 SubmitIntent / OrderRefAllocator / IntentStore，不重建持久 OMS。实际核对 Cargo.toml 当前 ctp2rs=f5d1e32 两套 Linux SDK ThostFtdcUserApiStruct.h：InputOrderField、InputOrderActionField、OrderActionField 涉及字段一致；四种 Rust SPI callback 签名沿用已存在 tts-probe/src/lib.rs。

新增 trader/commands.rs：纯 wire encoder，SHFE 单腿投机 Limit/GFD、显式三种 offset，原生 login user 与绑定 investor/account 分别填写，手数/正价格、Decimal 到 SDK double 可逆、native reference/会话/交易所/字段容量检查；撤单沿用原始本地键（允许同日之前 session）、可选原始 OrderSysID 拼写，不从 Core venue ID 构造柜台号。该构造器不自行证明目标归属、真实资金、持久 intent、库存及 settlement；也不意味着实际柜台接受显式 AccountID/CurrencyID 或仅 local-key 撤单。真实命令仍不开放。批内候选类型暂未接 SDK send；不把同步 return=0 或 action response=0 解释为交易所接受、撤单成功。后续需结合 native admission 与已证 raw key 绑定接入。

新增实际 SPI OnRspOrderInsert/OnErrRtnOrderInsert/OnRspOrderAction/OnErrRtnOrderAction 捕获：保留 callback argument request ID、payload RequestID、终止标志、原生 ErrorID/字节消息（缺失 != 零）、原始关联与关键指令字段；走统一 TraderEvents、有界 private observations 与证据失效路径，不把未关联回报送 Core、不重试、不合成 Rejected/Canceled/Filled。一般 OnRspError 与命令请求的 correlation 尚须实际 command owner 接管。单元测试覆盖六组方向/offset 映射、异常价格/数量/路由/会话、跨 session 撤单及 raw padding、四类 SPI 响应跨 pacing 保存、不同 request IDs 与空 payload/缺失 info。无新依赖、线程、Core/Data 改动。尚未本地编译或 Native command fixture 验证，不能宣称 E3.6 订单生命周期闭环。

Batch 2 协议边界追加双 ABI Native Fixture trader-fills-command-replies（不调用 ReqOrderInsert/ReqOrderAction，不连接实际柜台）：在已完成恢复的 LiveNode 中注入四种未关联的原生 SPI reply，要求其由真实 Rust Callback/TraderEvents 顺序保留、error id 缺失与 31 分别可见、账户证据失效而连接正常、后续行情和 Core 原仓位/费用不变，停止时恰有四条未处理观察、无额外 handle/重连或新 account/mass report。该场景使用 Debug 日志在 session 成功保留后才发出见证，脚本以四条观察、账户状态和后续报价作为停止条件，不依靠固定延迟；仅新场景提高日志级别。现有双 ABI 集中入口新增此 case，预计 27 个命令结果。原生回调确实与已发送命令匹配、订单状态生命周期及实际 sends 尚未验证。未本地运行。

### 15.35 Batch 2 / E3.6 私有订单到 Core 事件的候选边界（2026-12-09）

复用原有 IntentStore 的 day/front/session/numeric OrderRef 索引，同时检查 exact spelling、原始 Core 初始化事实、账户 scope、持久/当前 Core venue ID 索引、native 状态/量价/时间。订单 scope 保留原始 OrderSysID 与 normalized correlation ID 两种语义；raw padding 不是新经济身份，也不从复合 Core ID 反推原生请求。查询路径原有验证不改变。锁定 Nautilus 663695d 的 OrderStatus::transition 允许重复 Accepted 改变 PartiallyFilled/PendingCancel；候选禁止对已接受订单重发 Accepted。每次最多产生一个标准 OrderAccepted 或 OrderCanceled，使用真实 row 的已验证事件时间；其余为 AwaitingIdentity / AwaitingTrades / Unchanged 或明确失败。VolumeTraded 不能合成 OrderFilled。Core pending cancel 的已确认 venue ID 可用于 live projection，不扩展既有 recovery 状态范围。对累计量回退、终态冲突、未知身份和断线保守拒绝；不能据此裁决历史回报真实顺序。当前候选没有跨线程 worker handoff、持久 private binding/应用确认、已关联 command reply 拒绝映射或权威成交消费；调用者必须证明观察和 health 属同一 generation，并先处理保留观察间冲突。测试直接使用锁定 Core ExecutionEngine::process 与真实 Portfolio，非第二套 FSM，独立验证 Accepted/Canceled 应用、同回报幂等、缺成交不合成、身份/账户冲突及终态约束。尚未编译或实际运行。真实 send gate 不变。

Batch 2 指令响应候选增加严格 same-generation original request echo correlation：API callback argument 与 payload RequestID 独立核验；insert 校验已保留全部关键字段，cancel 校验原始 scope、local identity、raw system ID、action ref 与动作字段。异步 error 不假定存在 API argument；缺失 info、error callback error=0、非终态 response 只给 Incomplete。合法 response=0 只给 ResponseOk，合法非零 ErrorID 只给 ReportedError，不从协议证据直接生成 Core terminal event。严格匹配是保守首版候选，真实 SDK 若合法省略/改变字段须基于历史或 native 实验证据确定支持规则；未宣称适用所有柜台回报。测试覆盖两个 RequestID 不同、错误码、缺失/非终态、量、action ref、session、raw ID padding 冲突。SDK send 与回报 owner 仍未接入，未运行。

### 15.36 Batch 2 / E3.6 同代私有事实交付与受控应用边界（2026-12-09）

锁定上游 AsyncRunner::handle_exec_event 对 Order 事件发送到 Core 路径，但 EventSender/ExecutionEventEmitter 成功仅证明交付，不证明 Core 已应用；不创建伪 SystemEvent、轮询、跨线程 Cache 或第二套 engine。把原 private_update latch 改为每 native 私有 callback 在复制前递增的 monotonic revision（不清零；回调溢出仍显式失效）。TraderEvents::private_batch 在 transport valid、同一 NativeSessionValidity 且 retained count 等于 revision 时复制有界事实的 Arc 引用，不复制 owned payload、不转移或删除观察；后续 callback/断线使 snapshot 陈旧，区别于 remote private sequence 完整性证明。原 is_current 仍要求 revision=0，旧账户证据不会恢复。Worker 原单槽查询通道改为 WorkerRequest（Coverage/PrivateSnapshot）；snapshot 失败不当作连接故障。Core 请求和受控同步应用入口核验 epoch 和 native health 实例，首次只接受单一 order 观察、拒绝多事实与 trade/command，复用 IntentStore projection，释放 Cache borrow 后 dispatch；核验真实 order history event ID、状态及双向 venue 索引，应用失败不能 rollback。无自动 runner hook；未删除 private buffer，无权威经济事实消费或资金准入。该候选不能被称为生产 worker-to-Core 自动应用。单元测试验证 queued/inflight facts、后续 revision、异代与断线拒绝；Core 受控应用另加测试。未本地编译执行。

补充受控 host application test：实际 CtpExecutionClient 使用原单槽 WorkerRequest 请求与响应（仅 test responder 替代 SDK worker），同代 PrivateBatch 经真实 IntentStore 与 Core ExecutionEngine/Portfolio 应用；错误 epoch 不 dispatch，no-op dispatch 不产生 receipt，正常应用后同观察不重复发送，应用期间新增 private revision 后返回失败但如实保留已经应用的 Core 状态。上述测试不等于真实 SDK worker 自动驱动 Core，未执行。修正所有旧 CoverageRequest fixture 对新 WorkerRequest 枚举的消费方式。

### 15.37 Batch 2 集中验证边界：实际 SDK 指令 fixture（2026-12-09）

修复上一轮 revision 重构遗漏：ExecutionCoverage 改用 TraderHealth::is_current。QueryPacing 统一 request ID 分配，测试专用 TraderSession prepare/send 使用真实 SDK req_order_insert/req_order_action（仅 cfg(test)，生产命令入口仍拒绝）。fixture 程序由仓库 C++ 代码及指定两套 SDK headers 编译，固定 loopback 与虚构凭据，清除继承的 CTP_* 环境变量，绝不连接真实柜台。原生 API 参数由 fixture 核验；query/command ID 无复用，登录 MaxOrderRef + 当前覆盖生成新 OrderRef，实际 IntentStore 在 SDK 调用前持久化并重新打开检查，Core 已 Submitted；原生同步回报经过真实 SPI 和 TraderEvents，校验原始 request echo、scope、订单身份及 raw system ID 后在真实 ExecutionEngine/Portfolio 应用 Accepted/Canceled。五个独立进程场景：success、insert-error、insert-unknown-no-reply、insert-unknown-accepted、cancel-unknown。-1 不推导 Rejected/Canceled、不重发；异步错误只验证 ReportedError，不声称已解决拒单终态。断言原生发送次数、真实释放、无合成成交和持久身份不能重用。该测试使用受控同步 host，不是 Worker 自动发送/消费；test-only allocator 在单次准备中使用，非生产连续分配策略；没有建立第二套 OMS。新增每 ABI native-commands 集中验证项，共预期 29 项命令结果（其中 native-commands 各含 5 个子场景）。本环境无 Rust compiler，未执行。下一次集中本地编译验证覆盖自 88721c6 后全部 Batch 2 候选。完整实时拒单、撤单拒绝、批量撤单、权威成交、资金/库存准入、自动 host 事件消费与恢复仍未闭合；不得宣称 E3.6 完成或开放真实交易。

本次集中验收候选在上述五个子场景基础上增加 insert-rejected 与 cancel-error（每 ABI 七个子场景，命令结果仍为 29 项）。私有订单只有明确 native OrderStatus=Canceled + OrderSubmitStatus=InsertRejected、无 venue id/成交、同持久意图及合法数量时才可投影 OrderRejected（本地实际接收时间，非捏造交易所时间），同回报幂等；单独 error reply 不满足该条件。取消实验先通过真实 Core OrderPendingCancel 应用，重复接受回报不可退回 Accepted；成功只依真实取消 row，未知返回保持 PendingCancel；cancel-error 在 fixture 已证一条精确关联、无竞争事实的条件下测试 Core OrderCancelRejected 恢复 Accepted，生产拒撤投影尚未接入。Generic OnRspError 同样作为 owned private fact（保存 request id、last、缺失/实际错误信息），非当前 query 不再丢弃；当前 query/id=0 的 generic error 明确失败。补充单元测试。未修改 Core/Data、无实际柜台操作。由于自 88721c6 起累计多批 Rust 改动未曾编译、已查到前一 revision 修改遗留编译问题，当前必须进行一次集中双 ABI 验证再继续扩大执行范围；此为编译/受控原生命令验收边界，不是重复征询设计授权。自动生产发送及消费、权威成交/竞态、资金和库存门禁、跨代恢复保留未闭合，不能宣布 Batch 2 完整验收。

### 15.38 Batch 2 集中验证与命令回报 fixture 诊断（2026-12-09）

用户报告 main@3e37267 本地双 ABI 集中结果：target/validation/execution-account.ULsGb1，27/29 EXIT_0；ctp/openctp unit、build、native-commands（各七个子场景）及其余账户/恢复用例均通过；两套 ABI 的 trader-fills-command-replies 均 EXIT_1。该轮尚未整体通过，未独立读取失败 native.log 或完整测试日志，不从命令结果推导生产可交易。

源码核对定位一个确定的 observation configuration 缺陷：tts-front-faults.py command-replies 设置 NAUTILUS_LOG=stdout=Debug;is_colored=false，依赖 TraderEvents 成功保留后发出的四条 debug witness；node_data_tester 仅用 LiveNodeConfig::default，锁定上游 663695d 的 LoggerConfig 默认 Info，kernel 从 config.logging 初始化而非隐式读取 NAUTILUS_LOG。修复示例显式使用 LoggerConfig::from_env（仅当环境变量存在），不提高生产日志等级，不移除或放宽原有四条来源/错误码/顺序、Core 仓位、连接、资源释放断言。失败信息补充已观察 command_sources 与 blocked 状态；clean_environment 清除新增 send-fixture 环境项，避免测试相互污染。该缺陷可以解释两套 ABI 同场景失败，但因未取得原失败 traceback，尚不能确认唯一原因。先集中复验两项失败场景；此前通过的 native 命令证据仍按原基线记录，不视为新 commit 全量回归。无生产 Rust 执行逻辑、Core、Data、依赖或真实柜台变更。

### 15.39 Batch 2 定向复验与 Core 应用见证修正（2026-12-09）

用户报告 main@f98ad14 两 ABI node_data_tester build 与 trader-fills-command-replies 定向复验通过。前次 3e37267 的 27 项通过 + 当前两项定向通过，所有 29 个计划命令均已有通过记录；不是同一 commit 全量 29/29。两 build 均报告 AtomicU64::fetch_update deprecated，改用兼容的 checked_add + compare_exchange_weak 循环，仍在 SPI 复制前递增、溢出显式失效，不要求引入新 Rust API 或修改 MSRV。

重新审视锁定 Nautilus 663695d，发现前述“无应用确认接口”的结论需收窄：ExecutionEngine::apply_order_event 普通非 fill 分支 update_cached_order 成功后才 publish_order_event；publish_order_event 先向 events.order.<strategy> 发布原 event；fill 还有 events.order_fill_declined.<instrument> 否定通知。无需改 Core，正常单订单事件可以订阅既有 typed MessageBus 作为 application witness，但不等于所有报告的完整恢复 receipt。新增局部 OrderApplication handler（单 event、原 bus、oneshot、RAII 取消订阅）并接入受控同步 apply_private_order_batch，在原 Cache history/venue 索引校验前额外要求真实发布。未发送实际 event 的 dispatch 不能获得见证。后续异步路径应在 dispatch 之前订阅，将 receipt 作为事实应用确认，不在 Worker 读取 Cache 或复制 OMS。当前尚无通用 runtime trigger，不将发布冒充持久化/经济事实完整性证明。

私有订单绑定复用 IntentStore 持久化 BindingRecord 与文件事务，在原生 fixture 明确关联 acceptance 之后、Core apply 前持久化，检查重新打开后 venue 绑定仍在；失败/未知无权威 venue identity 不生成 binding。新的 binding 可能已 fsync 后才发现 generation 变化，保留事实并拒绝继续应用；不允许回滚/重发。当前绑定由受控 fixture 调用，自动生产路径尚未接入。所有变更未执行本地测试。

将同一订单 prepare/bind 和应用后验证提取为共享入口，受控同步与标准 ExecutionEventEmitter 异步入队均使用。异步路径先注册单事件 publication witness，再通过 Core 原有事件通道 try_send_order_event；仅在真实发布及 Cache 历史/状态/双向索引和持久 binding 一致、同代观察仍 current 时确认。等待有 deadline，超时代表应用未知，不能自动重发。扩展既有 host fixture：实际 AsyncRunner::bind_senders/take_channels、ExecutionEngine::register_msgbus_handlers、真实 exec_evt_rx 和 dispatch_exec_event，分别覆盖同步/queued 与应用期间新回报两种组合；显式断言 enqueue 后、dispatch 前 Core 仍 Submitted，dispatch 后 Accepted。此 future 必须与 runner 同线程并发驱动，不能在 Core engine callback 内阻塞 runner；尚未接入自动生产生命周期。不释放私有事实或恢复账户证据，不开放 native command。未执行编译和测试。

增加异步订单应用 uncertainty fence：入队尝试前记录 event UUID，只有真实 publication、Cache/持久绑定与同代观察均验证后清除。timeout、future cancel、陈旧 witness 均不允许立即新建 event 重发；受控 fixture 增加真实 queue timeout/迟到应用且无第二 event 的场景。未闭合的 fence 留待完整恢复，不用 Core 状态回滚。增加本地 resolved_revision frontier，private_revision 仍永不清零；TraderEvents 快照覆盖 retained=revision-resolved，WorkerRequest::RetirePrivateOrder 仅在 host 已验证 Applied/Unchanged 后经原 bounded request channel 送达，核对 generation、两个 revision、确切 Arc payload；只允许孤立 order observation，不删除 command/trade/mixed observations，后续 callback 不被前一 ack 清除。过期 ack 保持缓冲。账户证据仍过期。测试覆盖已退休快照不可重复使用、异代、后续新增和 mixed 拒绝。consume_isolated_private_order 为显式同线程 host future，尚未被 LiveNode 自动触发；完整 command/trade 联合解析、生产 send admission 仍开放工作项。此机制是有限验证候选，不宣称所有 private stream 已闭合。未本地运行。

### 15.40 Batch 2 显式 host 私有订单消费链路集中候选（2026-12-09）

WorkerRequest::PrivateSnapshot 增 wait_for_activity，Worker 保留单一 oneshot waiter，在真实 idle callback 或 query 消费后尝试交付完整非空快照；没有 host polling/sleep，等待有 timeout，掉线/停止使请求失效，不阻塞其它查询请求。不保证连续多事实场景 liveness；若新增回报使快照陈旧，保留待解析事实。native-commands 每 ABI 追加第八个子场景 native_fixture_private_worker_handoff（原命令数仍 29）：真实 CtpExecutionClient::connect/TraderWorker/本地 C++ SDK callback 线程触发原持久 orderref=27 的孤立 accepted、重复 accepted、canceled；使用真实 AsyncRunner exec channel/ExecutionEngine/Portfolio，显式同线程 host future await application receipt + durable binding 后向实际 Worker 发送 retire ack，验证每次缓冲归零、事件历史仅增加 2、重复不 dispatch、native handle 只释放一次、store reopen 持久 venue 绑定、账户证据不恢复及 production submit 拒绝。fixture 不发送任何订单或连接真实柜台。测试脚本检查原生 callback 次数及无 req_order_insert/action。此前七个场景仍实际 SDK sends（cfg(test) only）。这是有限的可闭合消费链路，尚非 LiveNode 自动任务；Worker 与 Core 应用的标准接口已证明有候选路径，后续应将 immutable admission context 与 Core publication receipts 联合，实现不跨线程访问 Cache 的常态 command/trade consumer。完整 mixed stream、真实资金库存准入及恢复仍未通过，不宣布 Batch 2 生产完结。当前累计修改需本地双 ABI 集中验证；未在当前环境编译或执行。

### 15.41 同基线集中验收与私有订单完整解决约束（2026-12-09）

用户提交 main@695c863 完整集中状态：target/validation/execution-account.U78J6A，29/29 EXIT_0（verifier 1，两 ABI 各 14），native-commands 每 ABI 八子场景通过。包括 Worker/真实 SDK SPI/标准 AsyncRunner/Core 应用见证/持久 binding/retire ack。没有独立读取完整编译日志，不能以终端摘要断言零 Warning。

复审发现已通过孤立订单用例不足以覆盖 first terminal row：原 consume_isolated_private_order 对第一条 Canceled/Filled 且 Core Submitted 的观察产生 Accepted 后立即 ack，可能丢掉取消/待成交事实。修正为同一 observation 在每次真实 Core application 后重新 projection，至 Unchanged 才允许 retire；AwaitingIdentity/AwaitingTrades 返回且保留观察。限制三次投影（支持 Accepted、Canceled/Rejected、最终 Unchanged），超过显式失败。不从累计成交生成 fill。新增实际 Worker first-canceled 场景（无先前 acceptance），验证同一 native row 导致 Core 两个事件 Accepted/Canceled 后才 ack，native-commands 每 ABI 九个子场景，命令数仍 29。

扩展同一事实的成批重复处理：InvestorRow/OrderSnapshot 全部已保留投影字段精确相等（包含 scope 与 raw system ID），使用首条 receipt；retire 核对同代快照和所有原始 Arc/receipt，不按经济键静默去重或丢弃不同 row。不同订单/不同状态/不同成交量/command/trade 等混合组仍需联合解析，明确保留。单元测试覆盖双重复、数量冲突，已保留旧 mixed/stale/异代约束。ack 等待加 deadline，timeout 不推导未应用或重发。未改变 production send gate、Core、Data、依赖。当前新增候选尚未本地执行，完整混合消费与自动 host integration 仍未闭合。

集中脚本新增 -Dwarnings（保留调用者 CARGO_ENCODED_RUSTFLAGS/RUSTFLAGS），Cargo 关闭彩色输出，unit/build/native-commands 日志额外扫描 Cargo/build-script/C++ warning 格式，实际 command rc 原样保留；warning-only 状态 WARNINGS 令验收失败，不将 runtime WARN 当编译警告。首次严格 flags 可能重新编译依赖。未实际运行脚本及 Rust 构建。

### 15.42 有序订单事实联合解析候选（2026-12-09）

扩展重复回报至同一已建立交易所身份的单调状态序列，严格比对原始 account scope、local/raw/normalized venue identity、交易日/合约/方向/offset/数量/价格/原始时间与投机限价条件；仅允许 Accepted submit status 下 Resting→Partial/Filled/Canceled、Partial→更大累计量的 Partial/Filled/Canceled，以及完全相同的重复。终态后不同 row、累计量回退、身份变化、command/trade 混合保守拒绝。对所有不同 predecessor 复用 order_report 量价时间等静态校验后才投影 latest；不借 receipt 顺序推断远端顺序或伪造成交。retire 仍对完整原始 Arc 序列确认，不新增 OMS。新增 callback sequence 和 identity conflict 测试。此前 86b79fb 未本地编译，当前候选亦未执行。

### 15.43 私有 Order/Trade 联合消费候选（2026-12-09）

将 recovery 的单笔 TradeSnapshot→FillReport 经济映射提取为共享 trade_report，保留真实 per-trade settled fee、量价/限价/时间/offset/身份校验，回收路径仍独立验证 inventory journal、累计成交及 position details。私有 consumer 支持同一订单单调状态及同 scope/交易日/系统号/OrderRef/方向/offset 的 trade 混合；命令回报、不同订单、身份冲突保留。首版只允许 SHFE opening、Hedging、已配置权威结算费用，不支持 pending cancel 交叉 fill 或 close bucket；缺费用返回 AwaitingFees，缺少相匹配的累计成交返回 AwaitingTrades，不生成估算/合成成交。相同 TradeID 仅在全部保留字段相同可合并；Core 历史核验已应用成交、其他订单身份冲突、累计量；实际 OrderFilled 经过原 AsyncRunner/Engine，由 Core 分配策略 PositionId，应用见证允许仅原未指定 position_id 由 Core 补足，核验实际订单和仓位历史、持久 binding。完整消费至最终 Unchanged 才向 Worker 确认确切观察序列；不恢复账户证据。新增真实 Core/Portfolio 的 queued mixed fill 单元测试：重复成交仅一手且费用 3.18、缺 fee 不 dispatch、同 TradeID 冲突不 dispatch。当前仍是显式 host consumer 和测试候选，并非实际 LiveNode 自动交易。未在当前环境编译测试；此前通过基线仍为 695c863，后续需集中双 ABI + 严格 warnings 验收。

### 15.44 私有混合回报实际 Native Worker 验收候选（2026-12-09）

区分 snapshot completeness 与确切 retained observation/application receipt：新增 callback 使旧 snapshot 不可继续 projection/retire，但若原 event 的真实 publication、Core history 与 durable binding 已核对，且 generation/retired frontier 未变，应清除 pending_order_application fence，再拒绝旧 snapshot。断线、已退休、无应用见证仍不确认。Worker 单 waiter 支持 after_revision，只有真实新 callback 已保留且快照非空才交付，不轮询，不重复返回同一未决 batch；跨代由 host epoch 拒绝。新 Native fixture private-worker-fill 使用真实 TraderWorker 和 SDK 先发独立 trade、确认 trade-only 快照，再发 filled order，按新 revision 等待完整 batch，走同一 Core emitter/runner/持久绑定/position history 验证及 retire ack；原生实际一手、权威 fee 3.18、仅两个 Core 事件、真实策略 position、缓冲归零、账户不可交易。无报单发送。native-commands 每 ABI 十个子场景，命令数仍 29；另有 duplicate/missing fee/conflict 单元测试。当前 strict -Dwarnings 与全部新增候选尚未执行本地编译/运行。命令回报仍需原始 request owner，真实实时手续费来源、pending cancel/close 库存竞态、多订单联合、自动 LiveNode 集成尚未完成；真实 send gate 继续关闭。

最终交叉复审：trade-only snapshot 在 host 明确返回 AwaitingIdentity（保留、不 dispatch）；等待新 revision 必须同时携带原 generation，拒绝跨代复用计数。允许此前实际 SimNow 已观察的 SHFE AllTraded + InsertSubmitted 作为单调序列终态例外，仍由权威成交总量/费用契约控制经济应用。跨 Core order 的 TradeID 冲突检查涵盖本批所有已验证 trade（包括已应用的重复），不只新成交。上述均未取得新增基线编译证据。

### 15.45 同基线严格验收及命令联合消费（2026-12-09）

用户报告 main@737399c 完整集中验收 target/validation/execution-account.LQjgPq，29/29 EXIT_0，含两 ABI 各十个 Native 子场景；首次 strict -Dwarnings/编译日志 warning gate 通过。没有独立读取证据目录，按用户报告记录，不作生产可用声明。

命令回复联合消费候选：同代 TraderEvents 保存原始 owned request echo + day/local/request id，SDK 前登记（现仅 cfg(test) fixture 调用，生产门禁仍关闭）。PrivateBatch 只复制本次回复引用的同代 attempt Arc；验证 API envelope 与 payload 全字段，不以 request ID 独立认定；再与同一原生订单 identity、scope、经济字段/原始系统号及实际终态核对。成功 insert 回复仅在已知订单身份或明确拒单证据下可解决，成功 cancel 回复须有 Canceled row；错误 insert 仅明确原生拒单可解决；cancel error、不完整/缺失/冲突回复不作为终态或 ack。仅在全部 Core 投影解决后允许精确退休原始命令/订单/成交序列，并清除已验证 attempt；迟到孤立命令仍保留，不能据此重发。现有真实 SDK fixture 成功/明确拒单场景追加命令关联及缓冲退休断言，取消未知/错误保持未决。此为受控候选，尚未执行本地测试。真实自动发送、迟到命令的恢复及完整取消竞态仍未闭合。

撤单/成交竞态：核对上游 663695d orders/mod.rs 的 PendingCancel + Filled 及 update_fill_status/record_event，部分成交保留 PendingCancel，全部成交进入 Filled 并清除 Core pending command。移除本地对 PendingCancel 权威 opening fill 的一律阻断；在同一可验证 native order/trade/fee 总量下，按 Core 自己的 FSM 应用，不提前生成 Canceled。已精确关联但尚未闭合的命令回复只阻止最终 retire，不掩盖权威经济事实；未知/冲突身份仍 fail closed。已匹配 cancel error 或 success 与完整 Filled 终态可在实际全部 fills 已核验后退休，不对已 Filled 发合成 CancelRejected；cancel error + Canceled 仍保留。扩展实际 Core 队列测试，覆盖一手 full fill overtakes pending cancel，以及两手委托一手成交后仍 PendingCancel、再 Canceled；核验实际 position/fee/history。未本地编译验证。
补充验证：实际 native SDK fixture insert-conflicting-reply 故意返回不同 API argument request ID、相同原始 payload 和原生接受 row，要求关联拒绝、retire 拒绝、两条观察保留、Core Submitted、无 binding/重发。native-commands 每 ABI 十一个子场景。新增 matched cancel outcome 组合单测（resting/canceled/filled × success/error/incomplete），不把命令回复当作经济事实。OrderSnapshot 普通投机限价语义增加 IsSwapOrder=0，与已有 insert wire profile 对齐。以上未本地运行；当前仍仅受控 send，未实现生产自动发送或真实资金库存准入。

补足无普通命令响应的正常路径：同代 attempt 既可由实际回复引用，也可由原始 day/local order identity 引用，查询快照仅复制匹配 Arc；没有 OnRspOrderInsert 时，明确原生订单事实经 scope/economics 及实际 Core application 证明后可解决原 attempt，不能以 SDK=0 替代。撤单无回复仅由 Canceled/Filled 终态解决，未决 attempt 不隐式删除；session drop 明确记录尚未解决的命令计数。添加 native insert-accepted-no-response（实际只发送 OnRtnOrder）场景，核验 Core Accepted、持久 binding、观察和命令表均归零；unknown-no-reply 保留 attempt。每 ABI 十二个 Native 子场景，命令数仍 29。迟到的已退休 attempt 回复仍保留未决，需在后续恢复/持续运行设计解决，未宣称正常任意迟到均可退休。未执行本地编译或测试。

### 15.46 多订单私有事实分组候选（2026-12-09）

PrivateBatch 按同一 native day/front/session/numeric OrderRef 分组，严格 spelling 在组内校验；venue identity 冲突、跨组相同 TradeID 经济冲突和回复双 ID 关联冲突在任何组应用前拒绝。只按精确 venue key 关联 trade，按原始 attempt 关联 command；无订单身份的事实保留原缓冲。分组是临时索引，无新增 OMS。Worker ack 必须重新从当前完整快照计算组，核对原始 Arc/timestamp/attempt 集合，不允许任意挑选子集。resolved_revision 从全量退休边界泛化为已解决观察数量，增量与实际删除数一致，其它组及并发新增事实保留；所有旧快照失效，账户证据不恢复。新增双订单分组、独立退休、旧快照、venue 冲突测试。仍未本地编译；后续接入 host 多组消费，不改变生产门禁。

Host consumer 迭代当前完整 snapshot 的 independent group，正常 AwaitingIdentity/Trades/Fees/Command 只保留该组，尝试其他组；任何真实应用或关联错误仍停止，不静默忽略。每个已解决组 ack 后必须重新取得当前快照（非轮询，受原始观察数限制），不能重用已失效组；无可退休组即结束，不循环等待。新增真实 SDK Worker 多订单 scenario：先发 A=Filled（缺 trade），B=Accepted；A 只允许先 Accepted，B 独立应用并释放；再发 A 的真实 trade，核对费用和 Core，最终两组分别持久绑定、缓冲归零。复用实际 Runner/Portfolio、无报单发送。每 ABI 十三个 Native 子场景，仍 29 个命令。调整既有退休单元测试为合法可分组 OrderRef/ExchangeID，不弱化 stale/mixed/conflict 断言。当前候选未本地编译。

### 15.47 已解决命令迟到响应的有限见证（2026-12-09）

Worker 在实际事件/查询循环边界处理迟到回复。只有原始 attempt 经完整 Core 应用/组 ack 后才建立 immutable protocol receipt（原 request echo、已解决 outcome 与已有 reply evidence），FIFO 上限 4096；未决 attempt 另有原有容量约束，已解决见证被淘汰不等于删除未决事实。后续 reply 必须严格匹配原始 envelope/payload、结果兼容、与已保留回复一致；同批一个 attempt 有任何冲突则均保留；无 receipt、缺字段、不完整或错误保持未决，不产生 Core event，不恢复 account freshness。精确增加 resolved observation count，旧 snapshot 失效。另修正快照命令 attempt 引用同时考虑独立 API ID 与 payload ID（不能因 payload 不匹配而忽略可归属的错误）。新增原生 SPI 单元测试：无普通回复的 accepted 先解决；迟到正确 reply 可退休且不恢复账户证据；同批正确+错误 API ID 均保留。尚未执行 Rust 编译，真实自动发送和完整跨代恢复仍关闭。

集中复审避免每次 Worker loop 在没有已解决迟到响应时复制全部缓冲；仅对实际已验证的迟到回复按精确 count 原地 retain。多组退休测试改为 A/B/A 交错序列，验证非连续组精确释放且其他组保留。此次候选尚未本地运行，上一完整通过基线仍为 737399c；集中验证包含 8777e34 后及本轮全部提交，两 ABI 各十三 Native 子场景，strict warnings 保持。

### 15.48 Batch 2 同基线集中验收（2026-12-09）

用户本地报告 main@1d59b526e92e4864a036f30e680b9083ba106dec，证据目录 target/validation/execution-account.3W9rx0：verifier 及 CTP/OpenCTP 各 14 项，共 29/29 EXIT_0；按本基线验收脚本及 §15.47，含每 ABI 十三个 Native 子场景和严格编译 warning 门禁。未独立读取 environment.txt、完整日志及 SHA256SUMS；按用户报告记录，不把命令退出码作为独立领域 verdict 或生产可用声明。替代 737399c 作为当前完整通过的集中回归基线。受控订单生命周期切片的本轮回归门禁通过；自动 LiveNode 消费、真实发送、权威实时费用、close bucket、完整跨代恢复和资金准入仍未闭合。

后续按 §15.31 转入 Batch 3 / E3.7 成交及库存，优先复审现有 recovery inventory journal、Core 虚拟仓位归属与实时 private fill 的共有领域契约，区分真实物理库存与策略仓位，明确平今/平昨、冻结及成交/撤单竞态，不从累计成交量或估算费用生成权威事实。自动 runtime 与实际发送门禁仍关闭，保持 Data、Core 与依赖不变；不重复执行已通过基线。

### 16. Batch 3 / E3.7：成交与库存（2026-12-09）

复核现有 reconciliation/inventory.rs 的 InventoryJournal、verify_close_reservations、position_reports、position_detail::verify，及 virtual_recovery::verify_core。已有查询切面可按明确今昨桶重放物理成交、检查活动平仓的原生数量和方向冻结；不能将 LongFrozen/ShortFrozen 直接当精确桶冻结或可交易额度。Core 策略仓位不等同于物理开仓明细归属。发现逻辑仓位检查原先只累计尚未应用的平仓成交，不包含活动平仓剩余委托。账户物理库存足够时，多个委托仍可能超占同一个策略仓位。

本切片在既有完整归属同日恢复 proof 中按 PositionId 累计未应用的 native fills + 已验证活动委托 leaves，已经应用的 fills 不重复扣减，终态取消不再占用 leaves，全部成交不再占用 leaves。报告应用前和应用后均校验，复用 verify_close_target；不维护第二套订单/仓位状态，不推导新订单准入。扩展真实 Core 两策略仓位 fixture：A 持有 1 手、B 持有 1 手，两笔各 1 手平今委托都指定 A，物理库存与冻结充足但必须拒绝；A 持有 2 手的边界正例必须接受恢复报告。现有已成交与部分/完整策略平仓用例保留。未在当前环境编译运行；下一轮集中验证前继续审查实时 close、权威费用、取消竞态及跨日证据；不开放真实发送，不改变 Data/Core/依赖。

### 16.1 实时已发生的平仓事实与准入分离（2026-12-09）

重新审视 project_private_trades 的 Open-only 限制：交易所已执行的明确 offset 成交是经济事实，不是下一次报单前的物理库存可用性证明。要求此前查询 snapshot 在私有回报后依然 current 才允许消费会造成因果循环。受控 host consumer 复用同一个 trade_report（SHFE、投机、限价、明确 CloseToday/CloseYesterday、精确原始 order identity、权威 fee、累计量及 Core 历史）；仅对所有本批尚未应用的平仓成交总量调用 verify_close_target，验证目标、方向、归属、数量，全部通过才开始事件投影。已应用的重复成交仍按实际历史验证；全平后目标已关闭不妨碍精确重复回放退休。逻辑冲突保留事实、不 dispatch、不反手、不改归属；原有 application receipt、uncertainty fence、Core/Worker ack 与账户 freshness 保持。没有新增 physical inventory projection 或授权逻辑。

扩展实际 Core AsyncRunner/Engine/Portfolio 的混合私有回报测试，先经真实 Core opening events 建立策略仓位，覆盖平今/平昨全平、平仓成交超越 pending cancel、部分平仓后撤单、缺 fee、目标反向拒绝及重复终态。平昨用例只证明明确 native offset 的消费/逻辑仓位映射，不证明实际历史跨日库存；物理库存仍需独立完整查询/历史证据及后续 admission。尚未编译运行；保留真实发送、自动 host integration、真实费用来源及跨日恢复门禁。此前 6603ac4 的恢复逻辑累计约束也尚未取得本地编译证据。

### 16.2 费用证据复核与跨日归档经济约束（2026-12-09）

复用真实柜台 [CTP-FEE-SOURCE-038](../results/ctp-fee-sources.md) 和 [CTP-FEE-FIRST-PUBLICATION-037](../results/fee-first-publication.md)：标准 Trade/PositionDetail 无逐笔手续费金额；账户累计及费率复算不能唯一确定每笔分摊；SimNow 第一套已有按成交号匹配的结算正文（非实时），第二套/TTS 存在空正文。复核当前锁定 Nautilus 663695d 的 crates/model/src/events/order/filled.rs（commission: Option<Money>）、position.rs（1126–1137，None 的净损益计算使用零）、execution/src/engine/mod.rs（4176–4212 duplicate fill 检查；4751–4755 明确拒绝 commission-only position correction）。不能把 OrderFillVoided 当仅补手续费事件，或把估算当实收；原权威 fee 门禁仍保留。即时成交与迟到真实费用的兼容机制仍待独立验证，先继续不依赖该问题的库存工作。

跨日归档 history::read 复审发现仅核对历史累计数量与方向库存不足以验证历史经济事实。复用 checked_price 校验历史委托和成交 tick/限价；要求历史成交不晚于终态时间，订单必须为受支持限价 Day 且终态数量一致，使用 checked_add 累计历史成交。扩展原有真实恢复报告的变异负例：Filled 的委托数量与成交不符、卖出成交低于限价、成交晚于终态，均须在归档库存可用前被拒绝。保留既有跨日昨仓与清仓正例。此为 caller-supplied 历史报告的额外一致性证明，不声称历史确切今昨分配、归档真实性或实际跨代恢复已经证明。尚未本地编译及运行；仍集中验收，不修改 Core/Data/依赖、不开放交易。

### 16.3 物理库存查询切面候选容量（2026-12-09）

复用真实 TTS-FREEZE-016 单手平今挂单/撤单证据及 CLOSE-AVAILABILITY-013 的人工双桶样本。原 verify_close_reservations 只证明已观察活动平仓余量不超过对应桶和方向冻结下界；允许多余冻结用于只读恢复，不可直接作为下一次发送的可平额度。抽取同一计算，在已完整核对 history/position/detail 的 VirtualRecovery 原始 coverage 上按需计算 observed_close_capacity，不保留第二套库存状态。候选仅在目标合约不存在活动 opening（冻结来源可能混杂）、目标方向原生冻结总额等于全部已知活动 close leaves 时，返回该桶 quantity−leaves；方向/桶不可互借。额外冻结不猜归属、缺冻结拒绝、终态取消不因旧 remaining 字段占用；私有回报/断线令 coverage 过期即拒绝。完整 Core 策略逻辑约束、在途未知发送、外部活动和实际资金门禁仍独立；该接口仅是观察切面候选，不声称真实各市场/双侧冻结语义已充分验收，禁止直接据此发送。新增双桶、额外/缺少冻结、opening ambiguity、cancel 和快照失效单测，并在实际 Core 两策略恢复正例核对剩余今仓1、昨仓0。未本地编译运行。

### 16.4 容量候选逐桶冻结及实际跨日差异复核（2026-12-09）

参考 CLOSE-RECONSTRUCTION-014 独立算例，方向总冻结正确但实际逐桶错配不能作为可平证明。加强 16.3 observed_close_capacity：两桶各自的已知活动平仓 leaves 必须与相应持仓行的方向冻结严格一致，即使总额相等也拒绝错桶。原只读 recovery 的方向冻结下界保持，不把未经证明的归属用于报单。新增今冻结2/昨冻结0、两桶分别挂1手的负例。该规则是保守候选，只支持原始行确实表达对应桶的 profile；若柜台按另一种口径汇总，需独立证据而非放宽检查。

复用 [MULTI-ROLLOVER-047](../results/multi-product-rollover.md) 及 [FOLLOWUP-054](../results/ctp-final-followup.md#ctp-followup-054-夜盘跨日与结算续验) 已有真实 TTS 和 SimNow 的跨日两品种证据：两者旧日 Day 委托在新日不可见、冻结归零、原开仓成交保留为昨仓；TTS 请求 CloseYesterday(4) 的委托和成交均回报 Close(1)，SimNow 保留4。LocalCTP 对照曾出现旧单仍活动而冻结已归零。不得据 SDK family、自然日或旧单状态推断统一滚动规则，不把普通 Close 全局转换成 CloseYesterday。当前生产映射仍拒绝缺少明确桶的普通 Close，TTS 归一化和平昨的完整持久归属恢复仍待目标 profile 与独立证据，不能宣称双 ABI 均已支持实际平昨。后续跨代恢复必须处理旧日活动单及身份和归档覆盖，不将旧日仓位当成新 Core Position。无需重复已有在线实验。

### 16.5 Batch 3 集中回归基线（2026-12-09）

用户本地报告 main@cc047d9e2cf31507893564188e1d7d341d4f0f68，证据目录 target/validation/execution-account.eJWjZj：verifier 1/1、CTP 14/14、OpenCTP 14/14，合计29/29 EXIT_0。覆盖 6603ac4、f69fd93、d8e386c、566c6c8、cc047d9 五个累计代码提交；两 ABI 全量单元测试、十三 Native Commands 子场景及严格编译 warning 门禁。未独立取得 environment.txt、完整日志和 SHA256SUMS；按用户报告登记，不将退出码扩展为未运行的原生市场行为或生产验收结论。替代 1d59b52 为当前集中回归基线。§16–16.4 的候选实现取得本地测试证据；实时费用、在途准入、自动 LiveNode 消费、TTS Close 归一化及完整跨代恢复仍开放。继续按 §15.31 自主批量推进，不要求重复本基线测试。

### 16.6 在途身份变更使恢复证明失效（2026-12-09）

复审 verify_current_recovery 发现仅检查 owner 健康、Core 状态及 native freshness；若完成持久 prepare 后尚未发生 SDK 调用或 Core order 记录，旧完整覆盖仍可能被接受。提取 VirtualRecovery::verify_identities，复用 verified_orders 的完整身份集合与原查询事实校验，在实际 dispatch 前、dispatch 后及每次当前恢复验证均核对。新增真实 Core recovery fixture 分支：成功应用并确认原报告后，仅持久写入另一委托身份（无 SDK 调用/新 callback/Core order），native account evidence 仍 current，但旧恢复证明和再 dispatch 均必须拒绝。未知发送不因无回报而当无占用；此为在途保护的必要约束，不是 check-and-send permit，不新增账本或释放机制，尚未编译运行。生产发送仍关闭。

### 16.7 联合平仓容量与实际 Core 初始化边界（2026-12-09）

复核锁定 Nautilus 663695d ExecutionEngine::handle_submit_order（2556–2656）、add_order_from_init（2832–2857）及 Cache::add_order：标准 submit_order 调用前 Core 已建立 Initialized order、目标 PositionId index 并 claim client；尚未发布 Submitted，account_id 可以为空。不能要求新单先成为柜台已覆盖订单，也不能将所有未归属已发送订单作为新单例外。受控候选 verify_new_close 仅在 cfg(test) 启用，使用真实 Core 初始化及完整 command，要求单一精确 Initialized event、无 account/venue、无已有 durable intent；复用 verify_identities、verify_core 的 pending_close 结果、directional inventory、verify_close_target 和 observed_close_capacity。新平仓量 + 已验证逻辑活动余量不得超过指定策略仓位，且新量不超过指定物理桶可平。两者同时成立仅证明当前观察切面，不提供发送许可。复用实际 Core 两策略正例：A两手均被活动单占用，物理仍有一手（B），A新平今拒绝、B新平今通过、B平昨拒绝；持久化 B 新意图后同一证明不得用于任何下一单。未引入 lint 豁免、第二套预留账本、SDK send 或真实柜台操作。待编译回归；实际 host→Worker 原子发送边界及资金证据仍开放。

### 16.8 初始发送证据的一次性消耗与原生引用分配（2026-12-09）

复审现有真实 SDK fixture prepare/send 边界：每次准备重新从 MaxOrderRef 创建分配器会复用已分配但未发送的引用；SDK 即时返回未知且无回报时，原 health.is_current 仍可为真。fixture 使用 session 内唯一 allocator（cfg(test)），分配从不回退，复用原始查询行提高水位。TraderHealth 增独立 command_attempted witness，与同代 Arc 一起传递，首次 SDK attempt 前以原子 compare_exchange 消耗初始查询证据；与 private_revision/resolved_revision 完全分离，不伪造回调计数。即使注册失败、SDK 非零或无回报，旧 coverage 不恢复；SDK 前再次检查 transport 与真实 private revision。仍只证明本地已观察边界，不声称与远端事件原子。实际 native fixture 增第二次准备引用102（原101），第一次 attempt 后旧 coverage 和第二 prepared send 均拒绝，原 SDK insert count 仍1；增加无回报情况下 witness 消耗而 callback count 不变的单测。现有取消 fixture 仍仅为受控测试，不开放生产 send 或资金准入。此保守 latch 整代不重置，连续交易必须后续以权威新查询切面重建证据，不能清零旧回报计数。未编译执行，不增加 lint 豁免、不修改 Core/Data/依赖。

补充 Core dispatch 边界：锁定 Cache::mark_orders_dispatched/is_order_dispatched（6496–6512）记录标准 ExecutionEngine::handle_submit_order 在 client.submit_order 返回 Ok 后的事实，即使 Submitted 尚未应用，Initialized 本身也不证明未发送。联合 close candidate 显式拒绝已标记 dispatched 的 Core 订单，测试在原容量正例 B 注入该标记后必须拒绝，仅在受控测试清除此标记恢复原对照；生产不得以清标记重试未知发送。仍待集中双 ABI 编译验证。

### 16.9 Batch 3 集中回归及非增量验收（2026-12-09）

用户报告 f3f16d8 开发基线首次验收 target/validation/execution-account.aU1rOT：16/29 EXIT_0，openctp-unit/openctp-build 两项 WARNINGS（实际命令 rc=0），其余11项 DEFERRED_BUILD_FAILED。用户提供两份 warnings，均为 rustc corrupt incremental compilation artifact（dep-graph.bin）与汇总 warning；不得据 rc=0 判整体验收通过，不增加 lint 豁免。清除 target/debug/incremental 并以 CARGO_INCREMENTAL=0 重跑后，用户报告 target/validation/execution-account.mrPmgO 全部29/29 EXIT_0。覆盖 §16.6–16.8 与 Core dispatched 边界，替代 cc047d9 为当前集中通过基线；未独立检查该目录 HEAD、完整日志及 SHA256SUMS，按对话中的基线与用户报告登记。损坏根因未确定，清理与关闭增量同时进行，不声称单因素因果已证实。集中脚本固定 CARGO_INCREMENTAL=0 并记录至 environment.txt，保留 -Dwarnings 及额外编译日志扫描；空 SDK header 路径直接给出用法错误，不自动删除用户缓存，不修改开发 Cargo profile。脚本改动本身尚未运行完整回归；其非增量模式已由本次用户运行验证。仍无真实交易放行，未闭合的 host→Worker handoff、连续证据更新、费用与资金准入继续推进。

### 16.10 连续证据更新：本地 quiescent query cut 候选（2026-12-09）

区分初始 account freshness 与新完整执行查询切面。原 command_attempted 改为单代单调 command_revision：初次 insert 仍 CAS 0→1，受控 cancel 在实际 SDK 前 checked increment，不以 callback counter 代替命令尝试；旧初始 gate 仍要求两个计数为0。受控 CoverageCut 在开始四类查询前捕获已全部 resolved 的 private_revision 与 command_revision，且 Worker consumer 无 retained observations、无未决 attempt；成功查询后重新核对完全同一切面。新回报、命令尝试、未退休事实、未知发送无回报、断线均不能获得或继续使用该证明。新 cut 不清零计数、不恢复旧 coverage、不恢复 legacy account health，不把查询时间一致性当作远端原子快照。成功查询但切面变化不单独 retire transport；实际查询失败仍按 QueryGuard 处理。

候选刷新路径仅 cfg(test)，不改生产 generate_mass_status 和发送门禁。真实 Native Commands fixture 的 insert-unknown-no-reply（零 callbacks、有未决 attempt）拒绝刷新；insert-accepted-no-response（真实 Core acceptance、持久绑定、完整 ack 后）重新执行四类 SDK 查询，能够取得局部新切面，但 fixture 返回空 order set，verified_orders 必须拒绝缺失原身份，证明 quiescence 不等于完整权威恢复。额外单测验证旧 cut、新私有回报、已确认退休、新命令与断线。当前未编译运行，需继续加入查询中途回报与真实一致刷新正例；后续独立处理完整资金查询切面、跨代与 fees，不启用生产 send、不新增 lint 豁免或第二账本。

### 16.11 连续切面真实 Native fixture 正反验收候选（2026-12-09）

扩展现有 insert-unknown-accepted（SDK立即返回-1但原生接受）场景：实际 Core acceptance、持久 binding、原 attempt 和回报完整 ack 后，C++ fixture 新一轮四类查询返回原 active order；要求 VirtualRecovery::build/verify_applied 通过而旧 coverage 与 legacy health 仍失效。第二轮在 ReqQryOrder row 与 terminal response 之间插入原生重复 OnRtnOrder，虽经济字段完全相同仍使旧 proof 及新 cut 失效，保留 callback、transport 不退役；经 Core 原历史确认 Unchanged 后精确 ack，再进行第三轮完整查询可构建新的有效 proof。原 no-response 空 order set 负例及未知无回报拒绝刷新保留。不增加真实 SDK send 次数，仍每 ABI 十三个 Native 子场景、29个集中命令，不将此测试用切面当成资金授权或正式连续交易。未在当前环境编译/运行。

### 16.12 同一切面的一次性 native prepare/send 交接候选（2026-12-09）

将初次 SDK CAS 泛化为 CoverageCut::claim：严格核对同代已解决 private count 和 command revision，CAS 原版本到下一版本，注册 attempt 后 SDK 前核对 claimed cut。prepared fixture 绑定原 cut、唯一 request ID 和不可修改的 native local/day/wire，不能用新 cut 替代旧准备；初始与刷新切面使用同一消耗契约。VirtualRecovery 以 Arc 共享原只读 ExecutionCoverage 给 Worker，不共享 Core Cache、报告和策略状态。受控 WorkerRequest 增 refresh/prepare explicit close/send，核对 generation，实际 SDK前仍检查 original cut 和未决 attempt；已丢弃 receiver 的待发送请求不调用 SDK，不能自动清除持久意图。该路径仍 cfg(test)，后续以真实 SDK+Core close fixture 闭合 host 持久化及刷新验证；当前仅为未编译候选，不开放生产发送或资金准入。

### 16.13 双次真实 Native Worker 平仓闭环候选（2026-12-09）

新增同代连续两次受控平今场景：原始两手开仓通过四类 native 查询、持久身份及 Core recovery 获得正确的策略 PositionId；Host 用完整联合容量证明发起 Worker prepare（只读原 cut+不可变 facts），收到 native prepared 后重新检查 Core 与 owner，持久化精确身份，应用真实 Submitted 并核对；Worker 核对同代 cut、CAS 消耗、登记 attempt、实际 ReqOrderInsert。C++ fixture 每次返回-1并通过真实 SPI 发出 Filled order 与独立 trade；通过既有 AsyncRunner/Core/Portfolio/持久 binding/ack 完成每笔成交，旧 proof 在 host 消耗，不能重复提交；刷新四类完整查询并验证原开仓及全部平仓历史、物理明细2→1→0、Core 同一策略仓位2→1→0，再使用同一 session 新 cut 进行下一次平仓。断线/回报/未知命令/存储错误不导致自动重发。测试结束重开 store 校验两笔原生引用101、102与各自 binding。每 ABI Native Commands 增至十四子场景，仍29个集中命令。此为 test-only 显式 host future，尚非同步 ExecutionClient::submit_order/LiveNode 自动任务，也不提供实时费用或资金授权；无真实柜台交易，无新增 lint 豁免，未编译运行。

### 16.14 发送前 Core 发布边界再次验证（2026-12-09）

Submitted 真实发布可同步触发策略回调，不能仅核对新单状态或 native cut。复用 OrderApplication witness 确认真实事件发布；在其后再次验证完整旧订单/成交/仓位/逻辑占用/物理容量、全部持久身份，只允许精确已持久化、无 venue binding、原查询不存在、Core 仅两事件且 Submitted、未 dispatched 的本次新 close 作为单一临时例外。正常 recovery 调用永不排除身份或 Core order。若其他 Core 订单出现、目标变化或任何 cut 失效，拒绝 SDK send，保留不可重发持久意图。新增同样真实 Worker/Core/C++ fixture 的 private-worker-close-core-conflict：真实 Submitted 发布期间加入另一无 native 覆盖 Core Submitted，要求拒绝，原仓位2手、原切面不能再获得完整恢复、重开 store 保留第一新意图无 venue binding，实际 SDK insert count=0。每 ABI Native Commands 十五子场景；未编译运行。

### 16.15 累计候选最终边界复审（2026-12-09）

上游 Cache::mark_orders_dispatched 明确可早于首个状态转换；Initialized/Emulated/Released 属 active-local，不在 Submitted/inflight account index 中。完整 Core recovery 使用既有 orders_active_local_refs 索引，若已派发且属本 CTP client/account 或国内期货归属不明，则必须具有原 query attribution；不能忽略无 AccountId 的已派发 Initialized。新增第三个 close worker 分支 private-worker-close-dispatched-conflict：Submitted publication 后加入另一个 Initialized、已 claimed client 且 mark_orders_dispatched 的订单（未绑定账户），必须拒绝 native send，持久意图保留。Worker prepare/send 另核对外部公布 generation 仍等于自身 epoch；不宣称本地检查与远端交易所状态原子。每 ABI 十六 Native 子场景，仍29个集中命令。累计自 f3f16d8 的新 code 尚未执行 Rust/双 SDK fixture 编译，本环境无 cargo/rustc，须取得集中回归证据再继续扩展生产调用链；实时权威费用、资金及跨日未宣称闭合。禁止通过 suppress warning 或重置 revision 推进验收。

### 16.16 跨交易日的完整身份恢复候选（2026-12-09）

原 Batch 3 未闭合项继续追踪。复用已验证的 settled history 物理结转及真实 Core virtual recovery，移除有身份 owner 的 mass status 一律拒绝 settled history 的限制。当前日仍由同代 native 查询核对； prior-day durable intent 必须有精确持久 venue binding、原始 Core order 及 terminal archive row，且同账户/client/instrument/方向/原限价/数量/归属/终态及已成交数量一致。未知旧委托、旧活动单、未来日、缺 binding、缺历史或缺 Core 均拒绝。历史报告必须通过现有经济验证与完整库存/明细验证，历史订单及成交 client ID 只能来自已核实 identity map，已有归属冲突拒绝；合并后 verify_core 核对原始成交与策略 PositionId，历史未应用的终态不能以新仓位替代。每次重新使用 proof 核对同一完整身份集合（直接复用已验证 physical report 中历史，不保留第二份 archive），包括单一受控 prepared exception。保持原 V3 store、配置历史证据及旧 legacy 路径；不声称解决归档生成、未知旧单或历史清理、实际结算 rollover。未编译，下一步补两策略实际 Core 跨日正反例。

### 16.17 双策略真实 Core 跨日平昨验收候选（2026-12-09）

扩展 core_virtual_positions_preserve_two_strategy_open_fills 的 startup 全平与 runtime 部分平两条原有实际 Core 路径：先恢复两策略原开仓，真实应用后独立核对并持久化原 native binding；新交易日不再返回旧订单和成交，仅返回原开仓明细及全部昨仓，完整 settled history 接入同一 virtual proof。验证今可平0、昨等于原方向总仓、原 PositionId 及历史不变；缺持久 binding、缺 archive、错误今昨桶、历史 client ownership 冲突均拒绝。再以新交易日显式 CloseYesterday 委托及成交，物理耗用 B 的原始开仓明细，Core 仅减 A 指定逻辑仓位，原两个策略身份与费用保留，原样报告重复应用不得重发成交。保持 legacy history 规则及非增量严格 warning 验收。受控数据并非新增真实柜台跨日证据；仍不支持旧未终结意图、purged Core、完整归档自动生成或 TTS normalized offset。尚未编译运行。

### 16.18 TTS 终态平昨的无歧义查询解释候选（2026-12-09）

复用实收 TTS-ROLLOVER-046、MULTI-ROLLOVER-047、FOLLOWUP-054：不能从 SDK family、环境名、单个 raw Close 或原策略 tags 单独推导实际桶。先实现无需全局 profile 假设的窄域 read-only 解释：有原持久身份和原明确 CloseYesterday 意图，原 order/trade raw offset 必须相等（均 Close）；原生订单必须是有实际成交的 terminal Filled/Canceled；完整当天目标合约及被平方向无开仓成交/有成交开仓委托、无 Today 持仓暴露；已独立验证 prior-day archive 及 direction/date-bucket inventory journal 能覆盖全部实际平昨，最终原持仓及开仓明细一致。仅此情况下以有效 offset CloseYesterday 进行库存/成交投影，原 row 未修改，不能由不同 raw order/trade 码相互补齐。普通 legacy 无 identity/settled history、活动 Close、今昨混仓、当天同方向曾开仓、零成交终态归一化均继续阻断；private callback/SDK command reply 的 strict 原 offset 规则不改。后续需独立验证 TTS live alias 与混仓归因，不能将这一终态解释称为全部 TTS 支持。未编译运行。

### 16.19 TTS raw Close 与显式 CloseYesterday 对照测试（2026-12-09）

在 §16.17 双策略实际 Core 跨日完整/部分平昨场景增加两个原始回报码均为 Close 的对照，原 Core tags 仍为 CloseYesterday，raw rows 在验证过程中保持不变，必须与明确 4 的对照保持同一物理/逻辑数量、费用、原 PositionId、成交时间和身份。额外拒绝历史缺失、同方向当日开仓成交（即便最终 Today=0）、当前 Today 暴露、活动 Partial、未经完整归档解释的普通实时 trade_report。显式 offset 回归仍走原共享 trade_report。未编译执行；live mixed-bucket profile、归一化 command reply、归档来源和后续持久 binding 仍为独立待验收项。

### 16.20 成交经济事实与权威费用分离（2026-12-09）

复审 private trade projection：原缺 fee 时在 trade_report 验证前 continue，可能将错误的原生量价/时间/重复身份/超逻辑平仓误标 AwaitingFees。抽取临时 TradeEconomics（不拥有长期账本、不伪造 FillReport 的 mandatory Money）统一恢复与实时路径的成交事实校验，独立 settled_commission 验证原成交键/价格/数量及精确 CNY。实时即使缺任何 fee 仍核对所有原始身份、经济字段、已应用 Core 历史、累计量与逻辑 close target；只对经济事实无冲突但费用缺失的完整批次返回 AwaitingFees。迟到实收费与既有 Core fill 的费用不一致时显式要求权威 correction，禁止重新投影同 TradeID。保持当前首次发布 strict gate，未把未知改成零/估算，也未擅自启用 None 首发。锁定 663695d Position::apply_adjustment_state（1477–1522）只调整 quantity/cost/PnL、记 adjustment/replay，不修改原 OrderFilled.commission 或逐笔手续费；Engine::publish_position_events（4394起）仅发布已建立的事件，不能据此假定 Adapter 有逐笔补费入口。纯 fee void 仍受 4751–4755 拒绝。待增加 missing fee+经济冲突负例及锁定版本 None 首发受控对照；该数据源/核心语义约束仍开放，不能宣称实时逐笔权威费可取得。未编译运行。

### 16.21 锁定 Core 首次未知费用的正反对照及缺费错误检测（2026-12-09）

新增 missing_fee_wrong_price/quantity/time/close_target：缺 fee 不能掩盖可拒绝经济冲突。新增 unknown_open_then_authoritative_fee、unknown_close_then_authoritative_fee：先确认现有 strict host 拒绝缺权威 fee；受控测试以同一已验证真实原生经济 facts、原 identity 和公开 Core Accepted/Filled(None) 应用，核对一笔真实 fill、原 position history，开仓数量1或平仓数量0、commission=None；随后传入独立人工权威 fee，adapter 拒绝作为普通重复；直接受控测试 Core 同 TradeID+新 UUID 的补费重报，期望原成交仍一次、数量与费用不变。与历史 FEE-FIRST-PUBLICATION-037 相比，增加当前 pin、实际 adapter economics、真实平仓对照，不将测试输入费用当柜台来源。未修改默认运行策略或真实交易许可。修复 Money::from_decimal_exact 返回 CorrectnessResult 与 anyhow Result 的适配。当前环境无 cargo/rustc/SDK headers，以上仍为未执行候选。

### 16.22 Batch 3 原始领域范围追踪及下一次集中验收（2026-12-09）

不得以最近代码切片替代 §15.31 原始 Batch 定义。上次用户集中通过 f3f16d8（29/29）；连续 cut/Worker handoff 的 27e6934、b0fa7ad、5d08eff、9adb0ca、a78b9ae、3117ab7，及本轮 1983ba1、f9fab36、8c19a13、c0d163e、f60b27a、a0e0862，合计十二个代码提交尚未获得新本地 Rust/SDK 证据。两 ABI 集中仍29个命令，每 ABI native-commands 各16子场景，新增跨日及费用 Core 单元对照。需集中运行后按失败证据修复，不重复已通过旧基线、不取消严格 warning 门禁。

| E3.7 原始范围 | 当前可核验裁定 | 尚未关闭 |
|---|---|---|
| 权威成交与策略仓位 | f3f16d8 已验证同日明确 offset、已知权威费用；连续 cut/Worker 新链路待验收 | 生产自动事件消费和未知手续费首次发布策略 |
| 今昨、冻结与平仓 | 同日联合容量候选已验证；§16.16–16.19 已实现终态旧日归属和排他库存解释候选 | TTS 实时回报/混仓归因、profile 专项冻结证明 |
| 跨交易日 | 利用已有完整 settled history、原持久 binding 与原 Core terminal state 的恢复候选 | 权威归档生成/加载、未决旧日委托、跨日账户资金及真实切换自动运行 |
| 权威逐笔手续费 | 原来源限制及旧 pin 重复补费实验有实际证据；当前 pin 经济与 fee 分离、None 首发正反对照待验证 | 目标柜台实时逐笔金额来源、Core 原位费用修正、动态 fee evidence、未知期间策略/PnL/risk 语义 |

费用真实领域约束：标准实时 Trade 无逐笔费用金额，已实测累计取分与逐笔取分可不同；没有新的权威来源就不能同时承诺即时成交和首次精确逐笔净损益。现有 strict AwaitingFees 是保护性候选，永久推迟实际成交不符合完整生产目标。优先研究真实 fill(None) 即时可见、按原 Core fill history 明确 fee completeness，账户权威事实独立投影，风险相关新命令不以未完整净损益证明放行。必须明确 Core 当前 realized PnL 不是已扣除未知费用的净损益；迟到 fee 不重发/不 void 真实 fill/不直接修改 Cache。若选择估算费用首发，必须显式区分 estimate 与实收，且 Core 无已证明的逐笔纠正路径仍是限制。不能由 adapter 单方承诺完整手续费纠正。实际首次发布与恢复策略裁定须以本轮锁定 Core 正反对照结果及用户明确的经济语义取舍为依据；在此之前不改默认 strict 门禁，不把缺证标为完成。Batch 3 整体未关闭，实际生产命令仍拒绝。

### 16.23 集中回归编译阻断修复（2026-12-09）

用户报告 023c303 集中验收 evidence execution-account.hiAFfd：25/29 EXIT_0，双 ABI unit EXIT_101、native-commands EXIT_1；正常 build 及两侧各11 Trader 集成命令均 EXIT_0。CTP 两个失败日志确认 test build 因 -Dwarnings 阻断：trader.rs record_followup_command 使用已弃用 fetch_update，按实际 rustc 建议替换 try_update（保持 AcqRel/Acquire、checked_add 及失败语义）；virtual_recovery.rs verify_new_close 重构遗留未使用 account 局部变量，直接移除。无 lint 豁免、无断言放宽、无业务策略变化。Native Commands 首场 success 仍未执行其断言；不能从 rc 推断运行期失败。OpenCTP 失败分布相同，具体日志未独立核验。修复后须集中重跑；f3f16d8 仍是最近通过基线，Batch 3 尚未关闭，生产发送仍关闭。

### 16.24 累计集中回归通过（2026-12-09）

用户报告 git pull 023c303→10a8e0c 后执行双 ABI run-execution-account-validation.sh，target/validation/execution-account.aFLRw5 全部29/29 EXIT_0；无 WARNINGS、DEFERRED、非零项。按脚本契约覆盖双侧严格编译、Native Commands（每 ABI 16 子场景）、Trader 各11集成命令及 verifier。确认 §16.10–16.23 累计候选在锁定环境的现有测试通过，包括连续 cut/Host→Worker、双次平今、两策略跨日显式与 normalized terminal 平昨、缺费经济校验及 None 首发/重复迟到费拒绝的 Core 对照。登记 10a8e0c 为新最近集中通过代码基线；证据依据用户提供终端输出，未独立检查完整日志及 SHA256SUMS。当前 pin 的受控未知费用首发可正确改变真实开/平仓数量，但已应用原 TradeID 的迟到权威费不能通过重报修正原成交。仍未验证实际柜台实时逐笔费用或生产事件消费。§16.22 开放事项保持原范围，不将受控候选通过等同 Batch 3 或生产放行。后续先推进可独立证明的权威历史归档与归属；手续费涉及消费者/风险语义取舍时保留明确决策边界，不擅自改变默认 strict gate。

### 16.25 权威历史显式导入及按原生业务日加载候选（2026-12-09）

交易日内 terminal 全量查询及 Core apply 不等于柜台日终最终性；不自动生成“权威结算”标记。增加显式 offline import_settled_execution_history：外部已确认的完整日终证据为输入，要求 account/client/namespace 原有 owner lock、所有 retained durable identities 的精确 venue binding、原 terminal Core 订单、全部真实 fills 与方向仓位一致；不允许导入覆盖新交易日意图或 purged Core。复用原私有目录的 create_new/fsync/hard_link/dir sync 协议，独立 HISTORY_VERSION=1，不改 identity schema，history.YYYYMMDD.json 按适用交易日唯一不可覆写；相同内容重放幂等，冲突、错误作用域、不完整/有 lookback/option delivery、残留 history.pending 失败闭合。实际恢复按 native login day 加载当前报告，静态配置兼容但与同日持久报告冲突则拒绝；不猜日历、不创建新交易账本、不修改已应用 Core。旧归档 read 补 report map key、signed qty、position time/scope。当前未编译、未提供自动柜台结算最终性 oracle；下一步以真实 Core 双策略对照生成待确认候选、持久化及重开验证。

### 16.26 连续三业务日归档候选与持久回归（2026-12-09）

受控 archive_candidate 从同一完整 Native query cut、真实 Core apply、无 native freeze 及全 terminal history 生成待外部确认的报告，目标业务日由外部明确给出且晚于实际观测日。先校验完整历史经济及 Core 状态，再持久化当前 day 经原 proof 关联的 binding；包括已经完整解析并验证的 normalized terminal Close，仍不绕过 private strict offset。生成候选本身不写 history file，不宣称结算完成；独立显式 import 后才产生不可变 scope-bound 文件。扩展现有实际双策略 Core rollover 4 个对照，覆盖缺绑定拒绝、非推进日、bounded archive、幂等、同日冲突、路径非法、账号 owner lock、关闭重开并反序列化、配置/磁盘冲突、T+1 平昨后生成 T+2 完整累计历史（含 normalized close 的 durable binding）、T+2 原策略 PositionId 与原成交继续一致、旧报告不能覆盖后来意图、残留 history.pending 拒绝重开。候选生成/绑定仍 cfg(test)，导入和按真实 native login day 加载为实际 read-only path。未获得本地编译证据，无自动日终最终性、资金或真实交易放行。

### 16.27 今昨混仓的终态归一化守恒证明（2026-12-09）

替代 §16.18 “被平方向全天无开仓”的过严充分条件：以完整当日相同合约/方向/投机成交及日期桶，Today_end = explicit_Open - explicit_CloseToday - ambiguous_Close_from_Today。所有实际成交量为正；若 Today_end 精确等于显式净流量且完整 query/order/trade 匹配成立，则所有 ambiguous Close 的 Today 消耗合计必为0，因此每笔只能是 Yesterday。还须原明确 CloseYesterday durable intent、已验证 carried history、逐时点不负库存、原 order/trade raw 一致、terminal 有成交、原持仓和开仓 detail 双重匹配。该证明不依赖 TTS/ABI 全局假设，保留 raw offset，允许有同日开仓的混仓终态；不适用于活动委托、冻结别名、部分观察、缺历史、实时 command reply。新增真实物理 builder 对照：原昨空1、当日开空1、raw Close 买平1，最终总仓均1；保留当日 lot 成立，保留昨 lot（实际平今）拒绝，缺开仓明细拒绝；同日显式和双策略原 Core tests 保持。未编译运行。

### 16.28 归档持久化与实际 host 加载复审（2026-12-09）

防止 history file 存在但 durable identities 全部丢失时误入 legacy empty recovery：空 owner 不导入无意义历史，含归档却无身份的 owner 在 open 时失败闭合。提交前从已 fsync pending 反序列化并逐字段核对 schema/scope/day/report，防止序列化精度变化发布为正式归档。扩展三日实际 Core 对照：T+2 使用公开 config.import_settled_execution_history（验证原 owner lock 必须释放）、无静态 history/fee 配置的实际 CtpExecutionClient::generate_mass_status，受控 Native coverage request 提供实际登录日，必须从磁盘加载完整历史、verify_current_recovery，通过后原策略 PositionId/成交均不变且无 synthetic position；仍为只读及受控 query channel，不宣称真实柜台日切自动运行。空身份/归档冲突单测新增。未编译，严格 warning 不变。

### 16.29 历史归档及混仓终态累计回归通过（2026-12-09）

用户报告 git pull 10a8e0c→fb79b76 后执行 run-execution-account-validation.sh，证据目录 target/validation/execution-account.AM4nAk，全部29/29 EXIT_0，双 ABI unit、native commands、build、各11 Trader 集成命令及 verifier 均通过，无 WARNINGS/DEFERRED。登记 fb79b76 为最近集中通过基线，覆盖 §16.25–16.28：显式 settled history import、同账户 owner 下不可变持久化与反序列化验证、三业务日累计归档及实际只读 host 按登录日加载、缺身份/中断/冲突保护、混仓终态日期桶守恒正反例。依据用户终端输出登记，未独立核对全部日志、environment.txt 和 SHA256SUMS。受控查询通道与外部确认归档不是实际柜台自动日终最终性；普通 Close 的实时回报/活动委托及冻结解释、动态权威费用、未知费用首次发布策略与生产事件消费/执行调用链仍未闭合。保持 §16.22 的原始范围、严格警告门禁和真实交易关闭，不因29/29而宣称 Batch 3 完成。

### 16.30 动态权威逐笔费用证据持久化候选（2026-12-09）

在现有 account owner 私有目录中新增逐笔 fee record（独立版本、scope、外部来源引用、原 CtpSettledTradeFee），不改变 V3 identity schema、不引入手续费估算或第二账本。以原 instrument:TradingDay:TradeID 无损编码文件名，复用 create_new/fsync/readback/hard_link/dir sync 与 owner poison；同成交相同金额与经济字段幂等，冲突或中断保留证据并拒绝，不覆盖历史，不自动纠正已发布 fill。显式 offline config.import_settled_trade_fee 要求同一账户 owner 停止，外部来源引用并非 broker 身份认证；消费仍独立验证原 trade 全部经济字段。owned host 查询/受控 refresh/私有消费按实际业务日合并 legacy config 与 committed rows，跨来源相同折叠、不同拒绝。无 owner 的 legacy path 不变。当前仅是结构/持久化候选，尚需实际 Native Worker AwaitingFees→外部证据输入→同批次首次真实 fill→ACK→fresh query 测试，以及历史/全查询费用冲突复审。未编译运行、不开放交易、不改变 unknown fee 首发策略。

### 16.31 动态费用与真实 Native Worker 消费联合候选（2026-12-09）

原双次实际 SDK fixture close 不再预配置两笔平仓手续费，只保留 seed 开仓费；各次 Native Filled order + Trade 先触发 AwaitingFees，原 Core Submitted/仓位保持、原 private group retained。受控 Host 导入逐笔权威 fixture fee，先校验原组/原 trade economics，错数量/TradeID 拒绝，幂等和金额冲突验证；不产生新 private revision，由同一 retained group 经真实 AsyncRunner/Engine 应用一次 fill、ACK，后续完整 refresh 从持久证据加载，再进入第二次命令；重开 owner 验证两笔费和日作用域。测试费非实际柜台实时来源。完整 proof/重用 proof/归档验证检查应覆盖业务日已提交 fee evidence 必须存在唯一原 FillReport 且量价金额一致，缺失/冲突拒绝。默认 strict gate 不变、无新 warning 豁免、无真实柜台操作；未编译运行。

### 16.32 动态费用离线导入与证明重用复审（2026-12-09）

补真实公开 config offline import/账户锁/关闭重开、无业务日 identity、负费、空来源、静态配置相同/冲突/重复、已提交原费不可改写、完整报告缺原 trade/金额冲突/精确匹配、历史跨日覆盖范围、删除 identity、残留 fee.pending 的集中单元对照。Prepared close 发布后第二次完整验证也核对 committed fees；open 时用临时交易日集合避免逐费扫描全部 intent 的二次复杂度。费用来源仍为外部已确认输入；标准实时 Trade 缺金额、Core 不支持原位逐笔补录的事实不变。现有 alias strict 不能直接放宽：CommandAttempt::resolved_by 及 PrivateBatch retirement 都拒 raw Close，且 quiescent refresh 要求 retained=0，不能通过提前 ACK 制造一致性。下一切片需要区分只读 observation cut（允许保留已核对 private group、不可 claim/发送）与 admission cut，再以完整查询守恒和 exact raw group/attempt 证明核对后应用，或经实际柜台 profile 证据另建专门规则；当前活动别名和混仓实时冻结仍缺权威样本。禁止根据 SDK family 或原请求猜实际桶。当前待验证基线包含三次 fee 代码提交；无 Rust/SDK 本地环境，需集中回归，未关闭 Batch 3。

### 16.33 动态权威费用证据累计回归通过（2026-12-09）

用户报告 git pull fb79b76→1e606f8 后执行双 ABI run-execution-account-validation.sh，证据目录 target/validation/execution-account.FxQ0uW，29/29 EXIT_0，无 WARNINGS/DEFERRED。登记 1e606f8 为最近集中通过代码基线，覆盖 §16.30–16.32：账户作用域的不可变 fee records、外部动态费用输入、原双次 Native close fixture 在缺费等待后按原 private group 重新消费、Core 唯一应用与 ACK、完整查询切面恢复、owner 重开、归档及发送前证明一致性。依据用户终端输出登记，未独立核对完整日志、environment.txt 或 SHA256SUMS。fixture fee 为外部受控权威输入，不证明标准实时柜台提供逐笔金额；默认 strict gate 不变。Batch 3 原始范围继续开放：只读 Observation Cut、实时 normalized close 与活动委托冻结、自动日终最终性及归档、未知费用即时成交语义、生产事件消费与发送调用链。禁止以本次通过替代上述领域验收，不开放真实交易。

### 16.34 Observation Cut 与 Admission Cut 独立候选（2026-12-09）

按用户明确要求，不擅自选择手续费未知首发、估算或补偿，保持 §16.33 已验收契约。新受控 ObservationCut 固定 ingress/resolved/command 三版本、同代 transport、完整 retained count；首切片只接受一个完整 order group，所有 attempts 必须由该组精确覆盖。四类实际 query 前后重新核对版本及原 raw event/attempt equality，实际 query failure 仍按 QueryGuard；成功查询但切面变化只拒绝证明，不假定 transport 失败。ObservationCoverage 独立拥有原 query 和 group，仅借用 inspect，核对最新原始 order 与 query 唯一一致、原始 trade 完全集合匹配（重复 callback 可保留、duplicate query row 拒绝）、scope/day，不做 ACK、不修改 raw offset。ExecutionCoverage::ensure_admission 显式拒绝 observation view，普通 mass status/owned virtual recovery/empty baseline/capacity/SDK prepare 均使用该门禁，旧 quiescent cut 不改变。Worker 新只读 FixtureObserve、Host 同代检查；经济验证复用完整账户归属/fee/inventory/逻辑仓位验证但只返回 Result<()>，不产生普通 VirtualRecovery 或 projected report。扩展实际双次 native close：未 ACK 时普通 refresh 失败、Observation query 成功，缺费时经济验证拒绝，原已验证动态费用导入后同切面经济验证成功，Core 与 pending_recovery 不变；实际应用及 ACK 后旧 observation 失效，才允许新 quiescent query。未编译运行，不改变任何 fee 政策、未放宽 normalized command/private ACK。

### 16.35 Observation 并发与 normalized terminal 经济证据对照（2026-12-09）

扩展真实 native insert-unknown-accepted：第二次 ordinary refresh、第三次 observation query 分别在 ReqQryOrder row/terminal 间注入同一 raw duplicate；均拒绝切面且 transport 仍有效，原 retained batch 失效，重新获取两条原始回报后 observation query 可成功；借用 view 明确拒绝实际 SDK prepare，原 Core 应用/完整 ack 后 observation 不再有效。unknown-no-reply 仅有 attempt 无回报时拒绝 observation，不吞掉 attempt。原双策略跨日 normalized terminal 两对照增加完整 retained raw Order+Trade 和同代 observation query，遗漏/变更 order/重复 query trade 拒绝，错误今昨桶即使 raw 匹配仍拒绝经济解释；正确原归档及 Core facts 允许只读完整经济验证，原 private strict projection 仍拒绝 Close，未生成绑定/成交/发送许可；回报版本变化立即使 proof 失效。此为真实 Native observation 边界与受控跨日经济组合测试，并非已实现实时 alias application/ACK。所有手续费策略保持原值，不新增估算、None 首发或补偿。未编译运行。

### 16.36 Observation 只读边界最终复审（2026-12-09）

移除 ObservationCoverage 与内部 ExecutionCoverage 重复持有的 cut，唯一 immutable 版本见证；构造拒绝已有其他 cut 的 coverage。只读 view 还显式拒绝 bind_from_coverage/persist_archive_bindings（保留纯 verify_binding/verified_orders_with_history 给经济解释），normalized 组合测试确认不会写入新 binding。查询的 scope 验证发生在 SDK collector，当前订单/成交比较是领域快照精确相等，private group 是原始 retained Arc/receipt/attempt 精确相等；不宣称比较未投影 SDK 字段、query OrderSysID 原始 padding 或真实远端原子性。已累计五个代码提交，尚需双 ABI 集中回归；实时 normalized terminal 的 Core publication 与 command attempt/ACK 仍未实现，活动委托冻结及自动日终仍待证据，手续费领域策略按用户要求保持 §16.33，不自行裁定。Batch 3 未关闭。

### 16.37 Observation Cut 累计回归通过（2026-12-09）

用户报告 git pull 1e606f8→fd51c9b 后执行双 ABI run-execution-account-validation.sh，证据目录 target/validation/execution-account.eBOGEa，全部29/29 EXIT_0（verifier、双侧各14命令），登记 fd51c9b 为最近集中通过代码基线。覆盖 §16.34–16.36 已纳入验证矩阵的 Observation/Admission 独立边界、retained group 与 query 一致性、并发失效、只读经济验证、禁止持久绑定及发送、ACK 后重新取得 admission cut，以及 normalized terminal 的受控经济解释。依据用户终端输出登记，未独立核对完整子场景日志、environment.txt、SHA256SUMS；不宣称真实远端原子性或实时 alias application 已通过。下一切片优先审查 normalized terminal 从只读经济证明到精确 command attempt retirement、真实 Core publication/application 核验及 private group ACK 的安全转换；不得提前 ACK 或将 observation view 直接提升为 admission。活动委托及实时冻结、自动日终最终性、生产事件消费仍待验；未知手续费策略严格保持原值，未经用户裁定不改为估算、None 首发或补偿。Batch 3 未关闭，真实交易发送门禁保持关闭。
