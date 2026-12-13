# CTP 6.7.13 原生实证复审及验证收敛

2026-12-12，研究基线仅 CTP 6.7.13 Linux x86_64；现行 Adapter 已验离线代码 4a2639e，验收记录 936fbb3。旧 ABI 测试、TTS/LocalCTP、旧 CTP 指南及其原生行为不进入本研究结论。历史 SimNow 6.7.13 报告中的旧 ctp2rs binding revision 不等于旧 CTP SDK，保留原记录身份；不视为当前 f5d1e32 构建验收。以 [联合研究](../architecture/ctp-protocol-and-domain-study.md) J9/J10 及 [工程原则](../../AGENTS.md) 为契约。当前任务不是重写 Adapter、解锁生产发送或复制柜台引擎。

证据级别：H=锁定原始头文件；O-report=历史原厂 6.7.13 柜台观察的已归档报告（部分有原始 SHA-256，原始私有文件本轮未读取）；F=当前已验隔离 SDK/Core 逻辑；O-raw=当前可重新核对的原始柜台记录；U=未证。O-report 不升级为 O-raw，也不代表真实期货公司生产行为。完整同版本官方业务说明未取得，不引用历史指南补足。仓库当前树无历史私有 events.jsonl/summary.json；test_data 是 WH6/JoinQuant 行情和两个 SimNow 脱敏小样，不含完整交易回报。已检查历史仓库、当前 capture 及 V3 evidence 源码，未连接任何前置或读取本机凭据。Library 查找未返回所需原始采集文件。

## V1 原生身份和作用域

O-report：[048 多品种留样](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/simnow-multi-reserve.md) 独立会话查回同交易日两个 SHFE 合约原委托、成交及明细；[054 多策略在线与冷恢复](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/ctp-final-followup.md#simnow-多策略在线归属与冷恢复) 保留原成交和账户级 gross，多策略接收自身成交，独立进程保留原归属且零重发，错误原成交号拒绝。后者使用旧实现，不能证明当前 Core 标准启动对账的无原生 PositionId gross 自动恢复。已确认原生身份在这些同账户同交易日实例可匹配，不能推出全市场全账户全历史唯一性；无实际 6.7.13 OrderMemo 成功回显/持久化保证、SessionReqSeq 唯一性或跨中心证据，旧版 counterexample 不用于本阶段裁决。

决策：KEEP Core venue index + 原生实际 selector；未决无证不重发/不猜归属。当前 native ID 组合的全域唯一性仍 U；跨会话 query/private 对照、同合约对侧成交、投资单元和实际原始 ID padding 为剩余判据。新 diagnostics 记录原始 ID 字节和 SessionReqSeq，memo/OrderRef 仍显式开关；离线 inventory 只报告同候选 trade key 的不同事实数，包含来源或时间范围差异的可能性，不自动改键或宣称 collision。无实证不引入 memo/tag 合同或 ledger。

## V2 实际订单状态、时间与查询覆盖

O-report：[031 平昨反例](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-simnow-yesterday-offset.md) SimNow 分别尝试普通平仓和显式平昨，仅有今仓时同步返回 0、异步错误 51，两次请求均未出现在委托/成交查询；随后平今成功，独立复查零仓。该文档的 TTS 部分与旧指南引用排除。 [001 只读](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/simnow-read-only.md) 空持仓/委托/成交终止 data/RspInfo 均空，明确 bIsLast；指定 rb2701 合约仍返回 35 条不同记录。 [054](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/ctp-final-followup.md#ctp-followup-054-夜盘跨日与结算续验) 外部单从 unknown 到全成，未观察到部分成交在队列正例；被动平今挂单可撤。前一交易日四笔委托在切日后完整查询中不见。这些是实际场景，未证明全部历史范围/状态组合；现行 J12 report-only 两轴扩展 F 通过，不等于这些新增组合在真实柜台均已观察。

决策：KEEP standard report/event 区分，不能用同步受理或空查询推导订单成功/不存在。U：NoTrade/PartTradedNotQueueing，撤单中/拒绝的实际组合、接受时刻与 InsertTime，跨午夜 CancelTime 自然日期、跨中心历史。新的记录补采 ActiveTime/UpdateTime 与序号，仅作观察；已验保守取消日期算法不扩展。需原始发生时刻证据和已授权实验，不能用本机日期填补。

## V3 今昨仓、物理冻结与自动平仓

O-report：[048](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/simnow-multi-reserve.md)：SHFE rb2701 今多 1 + 买开挂单，LongFrozen=1/ShortFrozen=0；hc2701 今空 1 + 买平今挂单，同样 LongFrozen=1/ShortFrozen=0。二者不是同一可平量语义。[054](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/ctp-final-followup.md#ctp-followup-054-夜盘跨日与结算续验) Trader 日 20261130 -> 20261201，原成交转昨，旧订单查询不见且冻结清零；各新开一手，rb、hc 分别执行平今/平昨，SimNow 请求及委托/成交原始 flag 为 3/4，正确扣减各自 bucket，独立复查零仓/零冻结/零活动单。031 反例证明仅有今仓时普通 Close 和 CloseYesterday 拒绝；不由此断定所有市场的 Close 规则。

发现实际候选缺口：[inventory.rs](../../src/execution/inventory.rs) 现行 project_close_rows 对多仓要求 LongFrozen==0、对空仓要求 ShortFrozen==0。上述 SHFE 开仓挂单样本说明同向冻结非零可以是合法开仓占用，现行门禁可能错误地使整个物理准入不可用。下一批必须以原始 048/054 回报重建 fixture，比较该侧真正平仓冻结与活动平仓承诺；仅当已证明无关字段归属后缩小过度拒绝，不能把任意非零字段忽略，也不为此维护完整开仓资金状态。数量 report 与物理 admission 仍独立。当前没有原始 048/054 回报可重新检验，不在此 commit 放宽 safety gate。其他交易所、套保、组合、gross startup 无足够 O-raw；不虚构 PositionId。MaxVolume 仍只读候选验证，不逐单同步 query。

## V4 费用、保证金、资金

O-report：[043 有仓账户](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/simnow-position-funds.md) 及 [机器记录](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/simnow-position-funds.json)：rb2701 多 1，开 3079，乘数 10；挂平今时浮亏 10 元，CurrMargin=4926.40，冻结手续费 3.114，撤单后可用约增加 3.114。旧 probe 将 Balance 直接作 Core cash，权益重复计入浮亏；Balance-PositionProfit 在该受控标记价下与柜台权益按分一致。该试验使用旧 Core 及特定资金投影，不能替换当前 Available+actual locks 的受限标准投影；需要在当前 locked Core consumer 对照相同原始账户事实。可用、可取、柜台 Balance 与 Core Portfolio.equity 不是同义。

O-report：[001 费率](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/simnow-read-only.md#2026-11-28-只读复查与费率范围) rb2701 开/平/平今按金额 0.0001、按手 0，InvestorRange=Single，返回 ExchangeID 为空，即使指定 SHFE；空交易所不自动证明归属。 [054](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/ctp-final-followup.md#simnow-权威逐笔费用) 同账号查询 20261130 结算，第一套 Trader 日 20261201 返回 19 片 9297 bytes；第二套 Trader 日 20261127 返回空。第一套正文按日/市场/成交号/合约/方向/开平/价格/量匹配两笔费用 3.07、3.19。 [062](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/ctp-fee-sources.md#062-换品种复算) hc2701 20261201 三笔结算各 3.18，合计 9.54；用 20261203 查到的费率估计 3.179/3.182/3.183，未舍入合计 9.544，逐笔取分与累计取分同为 9.54；不能证明历史有效率或通用取整规则。

决策：修正“没有逐笔费用来源”的过宽说法：实时 Trade 无 commission，但特定原厂环境结算后可得到权威逐笔费用。保留实时未知 Option、原始已持久化费用和 historical FillReport gate。可研究把已验证的结算明细作为恢复的权威输入，前提是原始格式、匹配唯一性、权限、完整性和 Core 消费契约明确；不自动确认结算、不默认解析任意正文、不强行覆盖已存在 Fill 或把费率估算当实收。不提交账单原文。U：日内费率生效、报撤费、资金投影范围及新 idle refresh 实际时效。GetFrontInfo 未证明单位前不改变 cadence。

## V5 私有流与跨交易日恢复

O-report：054 已证明新 Trader 会话可查原开仓昨仓而旧委托缺失、同日已关联成交可再次查回；不等于 private sequence 无缺口或 SDK/Adapter/Core 持久化原子。H：OnRtnPrivateSeqNo 在处理前；RESTART/RESUME_FROM_SEQ_NO 接口存在，不是 commit ACK。F：4a2639e 双 SDK Redis 持久化 fixture、generation fence、生命周期、idle funds 通过。U：真实断连重连、回放截止、同序号多条回调、跨日/跨中心序号范围及持久化关系。保留 QUICK+standard reconciliation 与 false coverage hooks；不按序号自动重报或建 durable cursor。

现有 V3 verifier [源文件](../../tests/core-consumers/src/bin/v3-evidence.rs) 支持对只读 capture 验证查询结构、资金算术、private trade 样本匹配；其结果是候选验证而非当前生产投影。private flow 观察需使用显式 RESTART 模式的既有授权样本，不能因匹配样本认为完全覆盖。本轮新诊断记录序号但不改变订阅模式。默认只读不启用重放。

## V6 原生流控

H：GetFrontInfo 登录后给 QryFreq/FTDPkgFreq；尚无历史 6.7.13 实收值、单位/窗口/共享范围证据。7e1dbcf 修正采集器 revision、保留运行库实际版本/哈希，新增 opt-in 诊断调用（仅 SimNow read-only 登录后），不记录实际 FrontAddr，只记录是否非空。静态检查生成器为 &mut Struct、回调 int->i32，未运行 wrapper 编译。KEEP 当前 1100ms 保守查询调度；不做真实超限实验、自动加速或全局 limiter。

## V7 Trader 长期运行和资源回收

F：当前 4a2639e 原生 lifecycle、断开释放、旧回调隔离和长期 Data soak 通过；没有实际长期 Trader benchmark。历史 6.7.13 记录只覆盖有限次独立会话、跨交易日留样和行情时段，不证明长时间 Trader 活跃/空闲资源上限；Data soak 不能替代 Trader soak。U：真实连续账户/委托查询、订阅回报、正常柜台休市与重启、长期 witness 退休。针对当前已支持范围：在授权仿真账户记录多时段的连接代数/登录日/成功查询/账户更新时间/错误数/RSS/FD/原生释放及队列峰值；无实际交易时仅验只读长会话，不要求制造订单或柜台故障；高负荷和晚回报用隔离 fixture。长会话须明确开始结束、实际运行时长、连接中断和分段统计，不能用若干短测试累计当连续运行。未取得原始数据或授权，未执行。

## 一次性本机证据收集（不连接柜台）

新增 [inventory-ctp-6713-evidence.py](../../tests/regression/inventory-ctp-6713-evidence.py) 清点 19 个已归档的关键路径，其中 9 个有报告直接公布的 events SHA-256，同时发现本机 simnow*/run-* 其他采集。输出仅为路径、哈希、汇总状态、事件/字段计数、原生二维状态组合及候选成交键冲突数，不输出账户、原始订单/成交 ID、价格、资金、memo、结算正文或登录凭据；路径本身亦可审阅后再共享。缺文件、错误、其他版本、无 summary、版本标签或 hash 不匹配均不升级为通过。INVENTORIED 仅表示本地文件结构/摘要计数吻合，runtime provenance 也仅为本机报告的版本及哈希字段，非独立认证；候选冲突需按实际作用域和内容再核对，零冲突不证明唯一性。V3 verifier 候选仅限明确只读且未确认结算/发送的完整采集；历史实验模式保留观察，但不送入 read-only verifier。

仓库根目录执行（完全离线，不需要 SDK 连接）：

```bash
git pull --ff-only origin main
umask 077
mkdir -p test_data/local/evidence/validation
python3 tests/regression/inventory-ctp-6713-evidence.py --self-test
python3 tests/regression/inventory-ctp-6713-evidence.py > test_data/local/evidence/validation/ctp-6713-inventory.json
```

若需现有 V3 结构/资金复核，针对 inventory 中 read_only_verifier_candidate=true 的具体目录执行原 [run-execution-evidence.sh](../../tests/regression/run-execution-evidence.sh)；输出含私有经济事实，仅本机保管。不要自动把全体 captures 都当通过或提交私有数据。新 Python 脚本的合成自检在本次工作容器执行 PASS（重复成交候选、输出脱敏、旧版本排除、计数冲突、缺失文件），空根对照 19 MISSING_EVENTS；这不是用户本机样本扫描。

## 仅在后续明确授权后执行的补充取样

优先使用已有原始数据，避免重复产生交易。新的只读诊断先使用当前 pin 的工具单元/SDK smoke（不 Init），确认头/库/ABI、profile hash；示例配置的旧 PASS 仅指历史证据，build_status 已改为 PENDING_CURRENT_PIN_REVALIDATION。构建参数参见 [capture README](../../tools/ctp-capture/README.md#simnow-6713-探针)。6.7.13 仿真只读、明确前置和账号，限定行情/合约/日期，可设 CTP_CAPTURE_NATIVE_DIAGNOSTICS=1、CTP_CAPTURE_ORDER_IDENTITY=1、CTP_CAPTURE_ORDER_MEMO=1 观察既有字段；按需选择现有费率、明细、结算查询开关。只读不确认结算、不启用历史 order-experiment，不自动激活 replay。若实际缺少发生过的命令结果/平仓/跨日/报撤费用样本，再单独审批最小仿真实验；不自动重跑旧交易实验或生产连接。

## 阶段裁决

七个实证专题的现有证据复审及采集准备完成；V1/V2/V3/V4/V5 有范围明确的 O-report，V6/V7 尚无足够真实运行证据。历史报告、原始路径、现有本地工具、新增诊断与每项必要门禁已收敛，不重复研究或无证扩大支持。不能从远程仓库获得 owner-local 原始私有数据，也没有本次在线授权/环境；因此不宣称全部实证通过，不解除 gross/历史/生产门禁。首要本地操作为一次性 inventory，不要求重跑 4a2639e 全量回归。新 capture 工具未编译、未运行 SDK smoke 或任何原生连接；Python self-test 仅合成。运行时代码、Core、依赖 pin、生产权限保持不变。


## Owner-local inventory intake — 2026-12-12

Owner provided `ctp-6713-inventory.json`, SHA-256 a1dd2607ec47efebb995659d04cae0d7eb94c05f1255bd777924417cdf1f87e7. Parsed full JSON. 120 runs, 69 INVENTORIED, 51 INCOMPLETE_OR_CONFLICT (33 empty, 18 nonempty); 22,882 event records, zero malformed rows. All 19 referenced captures INVENTORIED; nine published hashes MATCH, ten without published hashes. 54 read-only verifier candidates. 110 HISTORICAL_LABEL_ONLY, ten UNATTESTED_OR_OTHER_VERSION; no newly attested runtime version+hash captures. Zero within-run candidate trade-key conflicts (320 per-run observed keys summed across 69 complete runs, 52 across incomplete runs; not unique across runs). Four order status/submit pairs in complete captures: 0/0 649 rows, a/0 89, 5/3 45, 3/3 15. Counts include repeats/query and callback, not distinct orders. 0/0 corresponds to already-supported SHFE exception only when other native identity/fill checks hold; inventory does not classify by exchange. No positive partial/queued cancel-submitted/cancel-rejected pair. 117 settlement callbacks, 104 rows with content hash and SequenceNo; this is settlement fragmentation, not private replay sequencing. No front_info/private_sequence or new raw ID byte fields. No basis to widen command admission.

Key 048 independent read-only run `simnow-first/run-1796016631944448946-137`: historical hash MATCH, 16 events, four order rows, two position rows and two trade rows. Original active opening/closing capture also MATCH. 054 rollover/independent closeout, settlement, and ownership/cold-recovery runs are structurally present. 043 funds sample MATCH. All raw owner-local data remain off-repository. This inventory establishes availability and hash checks, not actual position field values/fee attribution or cross-session identity semantics. Remaining V1–V5 source review is deliberately targeted: new `extract-ctp-6713-evidence.py` rechecks all complete inventory-labeled hashes, reports state counts by actual exchange and query/private source, excerpts 15 preselected raw captures with request/terminal/callback chronology, quantities and direction/offset, per-invocation HMAC aliases for native order/trade/local identities, account lock residuals (not balances), and settlement fragment metadata (not body). It does not parse settlement text, prove identity or replay coverage, or mutate the original input. It is a diagnostic extraction, not a replacement for V3 verification or current Core tests. Review output before sharing; trading dates, contract IDs and quantities are still business facts. Newly added Python script not yet executed in owner environment or against the actual raw data; no new Rust/runtime change. One local batch:

```bash
git pull --ff-only origin main
umask 077
python3 tests/regression/extract-ctp-6713-evidence.py --self-test
python3 tests/regression/extract-ctp-6713-evidence.py > test_data/local/evidence/validation/ctp-6713-domain-evidence.json
```

No new online experiments or full offline runtime regression required for this evidence-only intake.


## Owner-local targeted excerpts — 2026-12-12

Input `ctp-6713-domain-evidence.json`, SHA-256 2443c92049498a84f81b71ac7d42b9d564efc1ebf204dc6a48833b325916053b. Parsed the full 976776-byte JSON. 69/69 inventoried hashes verified by the owner-local extractor, no rejected runs, 15/15 selected excerpts, 1002 Trader events; five of the selected runs have historical published hash MATCH. Evidence is an owner-generated derived excerpt of historical 6.7.13-labelled captures (not an independently authenticated SDK trace); no private source records copied to Git. All statistics count observations unless explicitly grouped. Aliases only within this export, not globally unique account/order IDs.

V1/V2: all 798 order state observations across 69 inventoried runs are SHFE; query/private counts: 0/0=607/42, 3/3=7/8, 5/3=42/3, a/0=0/89. Existing SHFE terminal exception justified; no other market or newly proposed cancel-pending/rejected/partial combinations observed. Across the 15 excerpts, 270 nonempty trade query/private observations group into 40 candidate keys (environment, exchange, instrument, TradingDay, TradeID alias); 32 seen in queries across separate captures, 20 both private and query; zero differing associated order, direction, offset, hedge, volume, TradeDate/Time or price alias within a key. 320 nonempty venue-ID order observations group into 45 candidate order keys, 36 across captures, no conflicts in original local selectors, direction/offset/hedge/quantity; all 40 filled order keys have matching deduplicated trade volume. Environment is not a verified account key, original ID padding/normalization not proved, no global identity claim. 048 shows an unknown submission first without, then with OrderSysID, before final fill; thus venue identity alone is not acceptance. Preserve identity gates and authoritative fills. All 343 nonempty order rows have missing InsertDate/InsertTime/CancelTime and original order type/time-condition fields in the excerpt; cannot establish timestamp convention or all order terms. TradeDate differs from TradingDay in 260/270 trade observations, including 18/20 private callbacks. Six private callbacks have receipt vs raw civil time differences about 172331s; historical simulation clocks cannot be treated as a transport latency measurement. Preserve separate event/business dates; do not use receipt time as true exchange timestamp. No further status or timestamp widening.

V3: 101 nonempty position rows, all SHFE; 69 Today and 32 History; all satisfy TodayPosition == Position for Today and == 0 for History; 22 history rows retain YdPosition=1 with Position=0. Five nonzero freeze rows include two duplicate observations of the 048 rb/hc pair and one rb closing freeze in 043. Hash-matched 048 run 1796016613241141993-113 raw lines 74/79, 84/85, 97/98, and independent run 1796016631944448946-137 lines 7/8, 10/11: rb today long 1, LongFrozen=1, ShortFrozen=0, buy-open leaves 1; hc today short 1, identical frozen fields, buy-close-today leaves 1. Independently retrieved same local/venue identities and same quantities. Therefore earlier unconditional same-side-zero physical admission gate is too broad. Commit 3d8db43 implements narrowly scoped correction: on positive same-side freeze require single-sided SHFE today exposure, matching explicit current-day supported speculative working opening orders (same instrument, direction, valid positive leaves, venue identity and exact aggregate quantity), no unexplained gross scope; only opposite-direction frozen quantity remains reserved for closing, still exactly cross-checked against working close commitments. Nonzero unexplained, duplicate, missing, wrong-side/date/terms, history or gross ambiguity fail closed. No additional durable state or accounting. Temporary opening counts are scoped to baseline projection only; opening side symmetric check is a constrained inference, not proof of an observed short-opening freeze sample. New reduced synthetic test reconstructs these observed quantities with synthetic IDs and supported order terms; original terms missing in excerpt, so not an exact raw replay. Does not imply all same-side freezes are opening orders, or that other markets are supported. Existing Core report semantics, admission, generation and production gates remain. See [inventory.rs](../../src/execution/inventory.rs).

V4: 37 nonempty CNY account rows (17 with nonzero PositionProfit). With T=Available+CurrMargin+FrozenMargin+FrozenCash+FrozenCommission, using absolute residual <=0.005 CNY as a reporting comparison tolerance, 29/37 satisfy Balance-T approximately 0; 28/37 satisfy Balance-PositionProfit-T approximately 0; 20 satisfy both, eight only the latter, nine only the former. Thus neither Balance nor Balance-PositionProfit is a universal T formula for these observations. KEEP actual reported free/locks, total=free+locked and raw fields, no inference that Core equity equals broker or that every component is universally independent. No inferred broker policy from residuals. 66 nonempty settlement fragments (19+19+28) each have a content hash, one additional null terminal in the other environment. All 66 nonempty fragments have empty TradingDay in this excerpt, so request context and actual body remain necessary; no fee values in excerpt, no new per-trade fee match or historical fill permission. Existing historical report of authoritative settlement fee remains a bounded observation only. Do not parse arbitrary settlement text or fabricate a TradingDay. No change to fee/account code.

V5–V7: cross-session facts supported in V1 and day-bucket observations in V3, but no private sequence or front info observations; no remote completeness, replay watermark or actual long-session Trader resource metrics. Do not treat settlement SequenceNo as private cursor or receipt-minus-trade-time in simulator as real latency. Leave QUICK, query pacing, unsupported markets, gross startup, historic fee/identity and production gates unchanged. New capture diagnostics remain uncompiled. No new online experiments.

Phase disposition: all supplied historical evidence and the targeted excerpts have been analyzed; one directly supported physical-constraint correction implemented. Further changes in V1/V2/V4–V7 depend on missing original terms/fees, real cabinet behavior or a genuine Core consumer requirement, not on repeating the same historical inventory. No need for another excerpt request. New code not compiled in this connector session. Owner next runs focused offline inventory unit test with existing project feature conventions or full offline `bash test.sh --full` once; the latter is the preferred integrated acceptance after runtime changes. Do not contact a front or place/cancel an actual order. Current production gate unchanged.


## 历史手续费来源与结算正文离线复核（2026-12-12）

本次从锁定 ctp2rs `2bad971` 的 Linux 头文件核查了 CTP 6.7.13 与 OpenCTP 6.7.11 的 Trader 查询接口及结构字段。两者在以下边界一致。

| 来源 | 能证明的事实 | 不能从中推出的事实 |
|---|---|---|
| Trade、InvestorPositionDetail | 成交号、成交或开仓明细，Trade 还带 OrderSysID | 无逐笔手续费金额 |
| TradingAccount、InvestorPosition 的 Commission | 账户或持仓分组的累计值 | 没有 TradeID，无法唯一分摊 |
| InstrumentCommissionRate | 查询时观测到的费率 | 未证明过去成交时有效、取整方式或实际收取额 |
| SettlementInfo.Content | 特定柜台返回的结算正文可能列出逐笔费用 | SDK 不保证正文格式、查询可见性、日期或逐笔对应关系 |
| 已入账的 Core OrderFilled | 原先入账的金额，重放时保留其原有来源 | 已入账的费率估算不因此成为实收，也不能补另一笔成交 |

复查[历史费用记录 038、054、062](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/ctp-fee-sources.md)。TTS 的 19 笔样本按两种顺序取分合计相差 0.01 元。SimNow 第一套曾由结算正文按成交号匹配两笔开仓费用，另一日 hc2701 三笔匹配开仓、平今和平昨；同账号另一套曾返回空正文。这些是历史报告，当前工作区未持有原始账单。既有摘录的 66 个非空分片均没有填写 TradingDay。登录日、请求日和结算正文涵盖日期须分别验证。

### 本机私有文件校验

[离线工具](../../tests/regression/check-ctp-settlement.py) 只读已有 ctp-capture 文件。将 EVENTS 指向对应 events.jsonl，BODY 指向采集时 CTP_SETTLEMENT_BODY_PATH 保存的原始字节文件，EVENTS_SHA256 取自此前独立留存的 inventory 对应记录。无需连接柜台或确认结算，不上传原文件。

```bash
python3 tests/regression/check-ctp-settlement.py --self-test
python3 tests/regression/check-ctp-settlement.py --events "$EVENTS" --body "$BODY" --events-sha256 "$EVENTS_SHA256"
```

工具仅接受现有采集器的单次请求 17。按回调顺序检查请求、连接及分片范围、序号连续性、错误和终止标记、每片长度及 SHA-256、完整事件文件摘要和正文末尾。允许末片直接结束或空行结束。序号检查只用作本工具的保守筛查，不假定首个序号或跨请求连续性。空正文或不支持的形态返回 UNVERIFIED。BYTES_MATCH 仅说明本地文件与记录一致，不证明柜台发送完整、账户身份、账单日期或手续费归属；固定别名 A 也无法关联跨次采集的实际账户。

后续需要在本机核对账单格式、实际账户、日期、币种和费用列语义，再用交易所、合约、成交号及方向、开平、数量、价格检验唯一对应。仅有汇总、歧义、缺行或来源不明时不生成费用。当前历史查询限登录交易日，次日取得的结算正文不能补齐断线当日实时对账。即使证明历史费用，仍需验证跨日成交覆盖、Core 身份和来源可追溯性。不得自动重写已入账事件。

### Quota recovery targeted evidence (2026-12-13)

Existing extractor output adds `quota_recovery_candidates_by_run`: one login and successful position/order/trade query per connection, locally observed quiet response interval, identity/cumulative checks, second-group bounds and explicit physical today comparison, summarized by six markets. Output does not certify full remote query coverage, callback causal order or handoff; no seed is installed. Run against previously inventoried captures, no new SDK connections:
```bash
python3 tests/regression/extract-ctp-6713-evidence.py --self-test
python3 tests/regression/extract-ctp-6713-evidence.py > test_data/local/evidence/validation/ctp-6713-domain-evidence.json
```
Only `quota_recovery_candidates_by_run` aggregate portion is needed for quota analysis. Existing full file includes historical excerpts; keep raw captures local and review before sharing. If DCE/CZCE/CFFEX scopes remain absent, this is a coverage limitation, not a failed formula. GFEX fee rule is still unproven; SHFE/INE do not need quota. No Rust or actual capture execution in connector session.
