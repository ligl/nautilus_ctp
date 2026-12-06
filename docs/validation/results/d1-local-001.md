# D1-LOCAL-001 无 SDK 集中复验：实收证据审查

日期：2026-12-06。审查对象为用户提供的 d1-evidence.tar.gz（本地运行目录 d1-local.O6Pde1），不是重新运行实验。基线 87a3796ca77e37e2643df9079b5e848077fe07d6；environment.txt 首行与之匹配，git status --porcelain 无输出。rustc 1.100.1 (20ddd0171)，cargo 1.100.1，Linux x86_64，--locked，CARGO_BUILD_JOBS=2。Nautilus 仍锁定 4fe0e3c3b60f05b31f8682f24609d5914ddd4267。

原压缩包 SHA-256：f9fa2ff2018d13e39e07d8fefde7f4f322c9e20906d058353b98daf077bb6484。解包后 sha256sum -c SHA256SUMS 207/207 匹配；递归比对清单与实际普通文件（排除 SHA256SUMS 自身）均为207，无缺失/多余。只登记摘要，不将原始机器路径、运行缓存或全量日志提交仓库。哈希证明包内一致性而非独立复演或外部签名。

## 1. 执行层结果

| 组别 | 观察 |
|---|---|
| root-no-sdk | 37 passed，0 failed，1 ignored（compare_calendar_indices 性能测试） |
| provider-account 单测 | 6 passed |
| v3-evidence 单测 | 5 passed |
| ctp-close-reconstruction 单测 | 1 passed |
| 9个 Rust binary 构建 | 全部 exit=0 |
| 21个 provider-account 独立场景 | 全部 exit=0，11个 V1 verdict、10个 V4 matched=true |
| 8个其他探针 | 全部 exit=0；分别检查业务 JSON，不按退出码推定支持 |

合计42条执行命令成功退出，49项 Rust 测试通过，1项忽略。29份顶层结果 JSON 已读取；原始输出未显示编译失败。五个 DEFERRED 项保持原状态：session-backtest、persistence-probe、sdk-builds、v3-native-captures、v4-native-recovery。未运行 ignored 项。

## 2. 账户路由、权益、原生风控与启动（V1）

以下文件均位于原包顶层，对应 provider-<case>.json。

| case | 实际结果 | 裁定 |
|---|---|---|
| route | PASS_ROUTE；SHFE/DCE 均由 CTP-PROBE-EXEC/CTP-PROBE，两个订单 Accepted | 统一 provider、真实 venue 路由可复用 |
| inflight | PASS_RISK_CONTROL_AND_UNRESOLVED_SHUTDOWN；A Submitted；B Denied，实际原因 INITIAL_MARGIN_EXCEEDS_FREE_BALANCE: free=40000.00 CNY, margin=60000.00 CNY；关闭时未决 P-A 的精确 Err | A08 指定合成用例通过；未决关闭 Err 为预期，不是运行正常关闭 |
| accepted-stale | STALE_BALANCE_GAP_OBSERVED；A/B 两次各60000占用请求均到 transport 并 Accepted，reported free=100000 | A09 风险反例证实，非安全通过；保留最小发送门禁 |
| accepted-reflected | PASS_RISK_CONTROL；free40000、locked60000；B 被同一原生保证金原因拒绝 | 资金已反映的正对照 |
| equity | PASS_MIXED_MASS_EQUITY；账户底数100000、未实现3000、snapshot equity103000、无 stale/unpriced；provider/SHFE/DCE equity 100000/105000/98000 | A04 的双市场子场景成立；不可相加 venue equity |
| two-accounts / two-accounts-low | PASS_ACCOUNT_ISOLATION_AND_QUERY_ROUTING；A free40000，B free100000时显式 B client 接受；B free40000时拒绝；错账户 QueryAccount 由候选 client guard 拒绝、正确 client 接受；issuer ambiguous | 显式 client/account 与真实 venue 作用域分离可行；不能只依赖 issuer 自动选账户 |
| ambiguous-accounts | PASS_AMBIGUOUS_PROVIDER_REJECTED；构建拒绝多个 CTP client 无明确 route/default | 原生 builder 保护成立 |
| metadata-ready | PASS_UNSUBSCRIBED_INSTRUMENT_RECOVERY；两市场实际 TRADE-A/B 各100，未订阅 DCE 仍恢复；snapshot stale=true、unpriced I2.DCE，部分估值105000 | 定义覆盖与行情订阅独立；恢复持仓成功不等于完整权益 |
| late-definition | PASS_LATE_DEFINITION_BOUNDARY；普通数据入队未使必需定义在 mass 构建前可用；PROBE_REQUIRED_INSTRUMENT_NOT_APPLIED，策略未启动 | 预加载定义或经证实的原生公开加载路径；不等待固定延迟 |
| mass-none | MASS_NONE_STARTUP_CONTINUES_OBSERVED；策略启动 | None 不是成功空账户证明；必须显式限制交易门禁 |

## 3. 行情消费者（V2）

market-consumers.json 的五个独立结果 matched=true，verdict CORE_CONSUMER_COUNTEREXAMPLES_CONFIRMED。quote-last：外部 LAST Bar 不形成 Cache LAST；单边零 ask 导致 MID 污染；不发报价保留旧侧；新 Quote 不刷新旧 LAST。trade-bars：三笔3099/3101/3100与单条3100×3，即使量、末价和价量积一致，前者形成1根3-TICK且OHLC不同，后者无3-TICK；相异价量积15504/15500时只有前者形成15504-VALUE。aggressor：未知方向5手不触发1-TICK_IMBALANCE，随后买1手形成含6手的棒。book-status-retention：删除一侧、CLEAR及实际 Market Close 后旧 Quote/LAST 保留；新双边恢复报价但 LAST 仍旧。dispatcher-boundary：Bar10、拒绝Bar9、marker1实际仅看到1根/close3100；Bar11、重复/废弃 marker 后 marker2看到2根/close3200，两个 handler 完成且无重复应用凭证。

root-no-sdk.log 另有5项 ctp_trade_matching 测试通过：折叠成交量影响L1撮合；snapshot LastPrice 能触发 LAST stop；旧 LAST、零 bid 及抑制单侧 Quote 留旧价均能释放本地条件单。**反例是消费边界证据而非修复。** 不修改 Core、不用伪造 TradeTick/Quote/MarkPrice 清除旧价；外部时间 Bar 不依赖 native tick aggregator，不能以这些测试代替真实交易时段/WH6/源端连续性验证。根测试同时包含10项 Calendar/CLI 相关验证、22项 instrument 验证；本报告不将现有实现通过推导为重构后生产契约已经通过。

## 4. 资金、库存、费用（V3）

v3-evidence 5项 Rust 单测通过：原生 signed balance/clamp、请求终止/身份/顺序、费率候选及取整反例、NaN、private replay 重复/冲突/身份及 cutoff。没有 V3 新 SDK capture 输入；单测不是柜台字段、费率、结算或私有流验证。

close-reconstruction.json：12/12 matched，SHFE 单腿多头3今2昨，同桶冻结2时平今可用1/2、平昨可用3/0；同总冻结错桶、终止缺失、错误响应、明细冲突、无一致切面、模糊 Close、跨投资单元、委托余量不一致、无系统号、重复桶均拒绝。native order links 单测1/1通过；尚无新 --v3-cut 实收。

funds-fees.json：16个用例，harness_errors=0。不是16个安全通过。exact_frozen_with_available 构造拒绝；equity_as_total 使用 Balance=1000 作为 total 导致 reference_equity=false；cash_component_as_total 用950、free800、locked150，在人工 PositionProfit=50 与 Core PnL 同口径时全部5项断言成立；frozen_sum_derived_free 得950、info-only 得1000，两者均非实际800且高额订单未拒。不得以冻结和反推 Available，也不得只把柜台字段写入 info 期望 RiskEngine 理解；不把有限样本 Balance−PositionProfit 冻结为普适真实公式。实际结算基准、组合保证金、负 Available 和费率需原生样本。

费用已知0和2.5在 live/recovery 正对照均正确；未知费用的 OrderFilled.commission=null 保留，Core 数值 PnL 却仍可呈现 snapshot_is_stale=false。账户级费用更新不能补成逐笔权威费用；随后同键报告/成交不能修正既有记录。恢复时省略真实 fill + generate_missing_orders 只能重建敞口、缺原始 TradeID，关闭 generate 则阻断启动；null FillReport 不能直接构造。fee-correction.json：8项、harness_errors=0；6/6运行期晚到费用场景 LATER_KNOWN_FEE_NOT_APPLIED（原始报告确实抵达 Core，但原 order/position fee 未修正），包括重复与已知零→2.5；2/2启动已知费用正对照通过。fee-history.json：8个独立进程，源未知保留，持久 ledger/authority 字节不变；no_claim 保留 EXTERNAL，两个独立 claim 重建人工权威2.5均为 KNOWN_FEE_CORE_SUBCASE_PASS，未知费/错误绑定/历史不完整/所有权歧义4个保护拒绝启动。仅证明完整历史且权威费用可得时的候选重建，不证明运行期补费或真实 CTP 费用源。E11/R10/X08仍有实质性能力缺口，不伪造零、重复成交或 FillVoided 修正费用。

## 5. 持久化与恢复（V4）

durable-intent.json：七个实际子进程 kill 切面 matched=true；duplicate_checkpoint_rejected/interrupted_pending_rejected/corrupt_committed_rejected 全 true。rename 之前无正式意图，之后全部 RECONCILIATION_REQUIRED；模拟 send/result 不改变禁止自动重发。process_crash_only，SDK 发送与 Core 应用 NOT_RUN、断电 UNPROVEN。

provider-application-{complete,filtered,disabled,claim}.json：完整对账 raw 2/2/2且两个市场均实际订单/成交/持仓；filtered 同样 raw 2/2/2、run Ok，DCE 业务记录全0、ready_candidate=false；disabled mass_calls=0、账户仍加载、run Ok、无两市场业务记录；claim SHFE 订单和持仓均 Probe-001，DCE 均 EXTERNAL。没有生产 Ready。

provider-runtime-declined / runtime-fill-retry：各一次模拟发送，先收到原生 fill_declined，随后仅一份实际成交，订单 PARTIALLY_FILLED、仓1、未知订单未出现。重试使用同 TradeID RUNTIME-DECLINED 的正确权威报告，实际成交恰一次，证明未应用成交不占用已应用去重键；费用人工零。provider-retained-submission：原生 SubmissionRecoveryExhausted source=Inflight retry_count=2，Cache 在迟到确认前 SUBMITTED，随后原 P-A Accepted/LATE-ORIGINAL，唯一模拟发送、无 fill/position；不能把 retry_count 当作 wire request 次数，实际 trace 一次 unknown_query。

gate-current 实际 transport_count=1、Accepted；gate-old-generation/old-revision 均0、Rejected、owner receipt check false。版本为人工同线程状态；不是生产多线程原子门禁。6项 provider-account 单测覆盖实际原生 ExecutionReportTask/ExecutionEventEmitter，包括 worker/host、取消、失败、未完成/丢弃、旧版本及 sender 缺失/关闭/替换；不证明完整 LiveNode facade 并发、SDK 队列与 Release。

accepted-recovery.json：13个结果 expectations_matched=true、source unchanged；正常源一次 Accepted 带今仓冻结2，两个独立 resume 以及另一个持久状态正对照的实际判据见各 assessment；恢复正例原订单不重发、成交1撤余1，仓5→4、冻2→1→0、realized5。标签/索引丢失、冻文件缺失/损坏/冲突、未知 stage、查询失败/不完整/缺原单等保护结果均按各自断言。submit-gate.json：6/6 matched，7个独立子进程，unguarded 场景确认另一策略在Ready前可实际抵达模拟发送，ready 正例前拒后发一次，四个异常对照两次都拒绝、保持冻结。该门禁是候选 Adapter 机制，不是 Core 自动提供。

## 6. 正式追踪状态更新（非生产关闭矩阵）

符号：NATIVE-SUBCASE = 锁定 Core 的指定实测子场景；COUNTEREXAMPLE = 已复现能力/安全反例；CANDIDATE = 合成候选/保护或现有根实现部分证据；DEFERRED = 此包不含对应直接验证。每组覆盖列中的所有 ID，但非逐项完整通过；历史真实记录继续按原报告范围保留。A08 指定测试通过、X01 保留未决的原生子场景通过，不把整项生产能力或剩余条件提前关闭。

| 正式 ID | 本次状态 | 剩余证据 |
|---|---|---|
| C01/C02/C03/C04 | NATIVE-SUBCASE + COUNTEREXAMPLE（route、funds、mass、two accounts） | cancel/list、其他路由、真实账户及风险/全报告范围 |
| C05/C06 | CANDIDATE（现有单/多市场定义与路由） | 真实多 adapter 共存及完整配置组合 |
| M01–M07 | DEFERRED | 统一计量、真实时序/重订阅、断线 |
| M08/M09/M12/M13 | COUNTEREXAMPLE / NATIVE-SUBCASE | 源端有效性、消费者限制及真实 Adapter egress/重建 |
| M10/M14 | CANDIDATE（根 calendar 测试） | 原生交易时间、异常及跨 profile |
| M11 | DEFERRED | 实际混合订阅及溢出 |
| B01/B02/B03 | CANDIDATE（根 calendar 测试） | 真实 Bar 阶段归属及覆盖 |
| B04–B15 | DEFERRED | 独立 session-backtest / WH6 与真实样本，不因历史通过扩大范围 |
| T01–T04 | DEFERRED | 截止、竞争、时钟/回放 |
| T05 | CANDIDATE（原生任务、未知提交、marker） | 实际登录/订阅/查询流控 |
| T06 | DEFERRED | Release 结束证据 |
| A01/A02/A03/A04/A11 | NATIVE-SUBCASE + COUNTEREXAMPLE | 真实账户身份、其他命令/市场/已平仓与风险覆盖 |
| A05/A06/A07 | CANDIDATE + COUNTEREXAMPLE | 柜台资金/保证金率/结算及真实估值 |
| A08 | NATIVE-SUBCASE 指定测试通过 | 实际生产共享账户绑定 |
| A09 | COUNTEREXAMPLE + 已反映对照 | 唯一真实 SDK 发送边界的保守门禁 |
| A10/A12 | CANDIDATE | 实际资金/冻结应用、生命周期、旧代及跨日 |
| E01/E02/E03/E04/E07 | CANDIDATE + NATIVE-SUBCASE | 原生方向/身份/部分成交及跨日、生产耐久关联 |
| E05 | COUNTEREXAMPLE / CANDIDATE（authoritative fills 对照） | 实收乱序、同键冲突 |
| E06/E08/E09/E10 | CANDIDATE（历史及同桶/claim/独立策略有限对照） | 实际时间、外部/多策略、结算及并发库存 |
| E11 | COUNTEREXAMPLE | 权威逐笔费用及更正/能力门禁 |
| E12/E13/E14 | CANDIDATE + COUNTEREXAMPLE | 生产读接口/版本、SDK 发送前门禁、完整风险范围 |
| R01/R02/R03/R04 | CANDIDATE + NATIVE-SUBCASE | 实收完整性、竞态、查询及未知恢复、跨日 |
| R05/R06/R07/R08 | COUNTEREXAMPLE + NATIVE-SUBCASE | 实际恢复边界、生产 generation/revision owner、全账户范围 |
| R09/R10 | CANDIDATE + COUNTEREXAMPLE | 真实历史顺序、完整性、权威费用及同键冲突 |
| X01 | NATIVE-SUBCASE（未决预算耗尽与迟到确认） | 已确认挂单缺失、真实未知送达 |
| X02/X06/X07 | COUNTEREXAMPLE + NATIVE-SUBCASE | 真实全账户报告、归属、错误/过滤下发送保护 |
| X03/X04 | CANDIDATE + NATIVE-SUBCASE | SDK真实崩溃切面、回报落盘与应用边界、存储失败 |
| X05 | NATIVE-SUBCASE + CANDIDATE | 实际 facade 并发/取消与 owner 二次检查 |
| X08 | COUNTEREXAMPLE | 逐笔费用权威与真实 FillVoided 区别 |
| S01/S02/S03 | CANDIDATE（根映射、路由和 builder） | 原生会话/配置与生命周期 |
| S04/S05 | CANDIDATE（emitter/marker 子项） | 实际 SDK Release/队列溢出/回调关闭 |
| S06/S07 | CANDIDATE（只读核验及 replay 单测） | 实际流控、QUICK/RESTART/RESUME |
| S08 | CANDIDATE（no-default-features 根测试、锁定构建） | 两个根 feature、三探针 SDK ABI 与错误版本 |

原37问题的关闭标准维持不变。本次证据直接支持 AC-01/AC-02、MD-01/04/05/07/08、EX-02/03/05、RC-01/02/03/04、QA-01 等设计裁定的部分或反例，不关闭生产实现。不能将已通过的 Core 子场景扩大为修复后的 Adapter 已通过。

## 7. 下一步最小复验顺序

1. 不重复本次42条无 SDK 命令。对锁定版本先完成根 ctp-tts/ctp-simnow feature 与 tts-probe 三个独立 SDK 构建/单测，tts-node 依 TTS 6.7.11 独立构建。按 [SDK 环境](environment-preparation.md) 与 [原生探针 README](../../../validation-probes/tts-probe/README.md) 配置实际头文件、库/哈希；禁止 all-features。先不连接柜台。
2. 分别运行既有 session-backtest 特性及 persistence-probe（本地 Redis）回归，使用其已有文档/fixture。记录实际退出、JSON、版本，不重造探针。
3. 新 TTS/SimNow 只读记录：有已知当日非空成交/持仓的模拟账户，采集 account/position/order/trade/detail、指定合约 instrument/margin/fee/trading_params，必要结算单；默认 QUICK 及 RESTART 用独立 fresh flow。使用 v3-evidence 及 --private-flow 对照。只读空样本/不可得费率只记缺口，不为制造证据自动发单。周末无法得到有效交易样本时等待正常可用的模拟环境，不用人工记录替代。
4. 在实际模拟实验授权与安全条件成立后，仅针对仍缺证的 V3e 五流切面、持久 flow/RESUME、SDK Release/回调队列异常、部分成交/原订单恢复等复验；已有 021/027/028/029/050/054 等历史证据按其范围复用。真实跨日估值与逐笔权威手续费仍单独核验。
5. 依据取得的证据冻结首版支持范围与生产切片入口。没有真正可用的费用修正/真实权威费用时，不将完整净 PnL 或普适历史恢复列为已支持；允许能力范围须单独设计裁定。不得修改 Nautilus Core。

D1 无 SDK 证据审查完成，真实 SDK/原生事实/持久化服务等仍未通过；不启动生产重构。
