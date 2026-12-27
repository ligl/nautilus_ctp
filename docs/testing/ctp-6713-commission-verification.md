# SHFE 6.7.13 手续费离线证据验证（2026-12-12）

本专题按当时版本保留验证事实和命令；历史双 ABI 参数只用于对应固定源码复核。单 SDK 当前复跑入口见[测试规范](README.md)和[迁移场景](ctp-single-sdk-migration.md)，不直接执行旧命令。

参照 [J16](../architecture/ctp-protocol-and-domain-study.md#j16-费用外部实证复算与研究方向收敛2026-12-12)。只读工具不连接柜台、不确认结算、不发送订单、不修改原始文件、不扩大生产支持范围。

## 1. 首轮：自动盘点现有数据

```bash
python3 tests/regression/verify-ctp-6713-commission.py --self-test
python3 tests/regression/verify-ctp-6713-commission.py \
  --root test_data/local/evidence/captures > /tmp/ctp-6713-commission-inventory.json
```

只输出候选 run、Trader 登录日、合约、数量及 events 哈希；不输出原生交易号、结算正文或账户标识。原始数据保留 owner-local。历史 run 的 SDK 版本是 summary 声明，不等同 runtime ABI 认证；盘点不是验收。缺失或不合格 run 不列入候选；读取到但不合格的记录按原因计数。

### 2026-12-14：现有私有结算证据就绪度

无需连接柜台或重跑已验日内实验。执行：

```bash
python3 tests/regression/verify-ctp-6713-commission.py --self-test
python3 tests/regression/verify-ctp-6713-commission.py --settlement-readiness \
  > test_data/local/evidence/validation/m3-settlement-readiness.json
```

在原 inventory 的版本、只读及完整性门禁下，复用既有 statement integrity/availability、complete_query 和 rate_observation。输出完整 SHFE 成交查询、同日严格可选费率、显式日期结算正文候选；区分 BODY_BYTES_MATCH、COMPLETE_EMPTY、EMPTY_BODY_UNVERIFIED、BODY_MISSING、BLOCKED 等。只按日与合约列出候选，不自动匹配账户，不输出成交号、结算正文或私有身份。旧 read-only 非 query-only 的非空正文仍按原 byte checker 严格检查。仅 SCOPE_CANDIDATES_ONLY 不表示实际同一账户、正文包含相应合约/成交或已验证费率时间；下一步仍须按 §2 由操作者选择同账户原始文件。其他市场、普通 Close 及超出已有 statement parser 支持范围的样本不借用 SHFE 结论。缺失候选优先保持未验证，不发起新订单。此模式不改变既有 inventory/verify 的默认行为。

## 2. 显式选择同账户证据进行逐笔复算

从盘点结果选择真实同账户同柜台的 Trade query、Instrument + CommissionRate query，以及明确请求目标交易日的 SettlementInfo query。rate run 必须包含对应 Instrument 与唯一费率行；优先同日费率，不将跨日匹配作为有效时间证明。结算正文必须是该 settlement run 当时通过 CTP_SETTLEMENT_BODY_PATH 保存的原始字节文件；不要上传或提交它。工具按原始回调顺序逐片验证长度及 SHA256。仅支持已观察的 bilingual Transaction Record pipe-table 家族，严格匹配表头；成交号表头使用实际名称（默认 TradeID），不猜测未知格式。

```bash
python3 tests/regression/verify-ctp-6713-commission.py \
  --trade-run <trade-run-directory> \
  --rate-run <rate-run-directory> \
  --settlement-run <settlement-run-directory> \
  --body <private-original-statement> \
  --day 20261201 --instrument hc2701 \
  --trade-id-column TradeID --same-account
```

占位符需替换，且 --same-account 仅在操作者确认三份采集同账户同环境后使用。旧采集 account_alias=A 不具备跨 run 身份证明力。若原生交易日、成交号、自然成交日、方向、开平、价格、数量、投机属性或费率范围不匹配，拒绝复算；若历史结算格式与严格 parser 不同，报告 BLOCKED，先本机确认表头与格式，不放宽身份匹配。若现存采集缺失，不自动重跑交易。输出只有业务范围、统计、计算候选与证据哈希。

## 3. 解释

CANDIDATE_MATCH 表示选定样本中逐笔按额 half-up 至分再加按手费用命中；不表示生产放行。还比较 half-even、截断、逐手与整笔合计舍入，并提供逐委托与全样本累计取分总额；当同一委托含多个成交时，只有总额候选产生不同结果才能判别粒度（相同则无判别力）。multi_fill_orders 为包含两笔或以上成交的唯一委托数量。费率查询时间、账户绑定和结算作用域仍需结合原始证据审查；查询时间同日不等于全日有效。不同 SDK、其他市场、普通 Close、组合及不明确投资单元不在此验证范围。

本次未获取 owner-local 正文或执行新的柜台实验。工具自测仅是合成数据，需在本机执行；真实复算、locked Core 消费及生产柜台验收仍待完成。禁止把本工具当作生产结算 parser 或用结果解除未知费用 gate。

根目录缺失为 BLOCKED，存在但无候选也返回 2。默认正文可由 `CTP_CAPTURE_SETTLEMENT_BODY=1` 显式保存在对应 run 的 `settlement.body`。

## 2026-12-12：公开结算算例与 Core 消费回归

外部样本固定至 [futures-position-simulator-go@c1a9562](https://github.com/dream-until-dawn/futures-position-simulator-go/tree/c1a95625df7251e1ffb08073dc5464fc2a1075cf/testdata/refdata)。费率使用 20260915 声明快照；七张结算单共 108 条，取 86 条具备本合约费率、单一投资者范围且费用档位无歧义的记录（SHFE 39、其他市场 47；金额计费 63，按手/零费 23，多手金额计费 16）。排除 9 条缺少本合约费率及另外 13 条通用 Close 档位歧义记录；不借用同品种费率，不使用结算金额反选档位。乘数由成交额/(价格×手数) 推得且为整数，不能独立证明交易所合约定义；跨日费率有效性、实际账户一致性和 SDK 版本均未证明。CSV 仅保留计算所需公开数值与源行定位，不含账户或资金摘要。其他市场算例只检验算术，不扩展适配器支持。

研究候选仅在 Rust 测试内：金额计费逐成交 half-up 到分，固定费率须已为整分；混合费率、亚分固定费率、未知费率仍拒绝，不预先裁定。保留现有未舍入 RateTerms 估算和合成高精度消费测试。独立 settlement-cents LiveNode fixture 以 3.11/3.14 元作为 oracle，检验成交时点 reported balance 未重复扣减、Order 费用、Position 净盈亏及最终柜台报告；不宣称真实费率查询已验证，也不启用生产费用。

本机验证：

```bash
cargo test --locked --no-default-features --features ctp --lib settlement_candidate
python3 tests/regression/run-native-command-fixture.py --family ctp --settlement-cents
```

上述新增 Rust 和 SDK fixture 尚未运行；定点算术离线对照已完成。当前无原始本机采集，不重新发起真实交易。

Native fixture 默认从 Cargo.toml 的 ctp2rs pin 自动定位对应 SDK 头文件；可通过非空 `--headers` 或对应 `HEADERS_CTP` / `HEADERS_OPENCTP` 显式覆盖。路径为空时自动定位，缺失/不唯一时在编译前报告原因。

## 2026-12-12：本机标准 Core 消费验收

Owner 本机执行 `python3 tests/regression/run-native-command-fixture.py --family ctp --settlement-cents`，HEAD `30748e16f1be5b5df3f1932b3a039f8aad5f46cd`，自动定位锁定的 6.7.13 headers，隔离 SDK fixture、Nautilus 0.70.0、standard precision。1 passed / 0 failed / 433 filtered out，4.43s。实际开平价格均 3100，开仓费用 3.11、平今费用 3.14；PositionOpened realized -3.11，PositionClosed realized -6.25；成交时账户仍为最近已报告的 1000000.00 CNY，最终 authoritative AccountState total/free 999993.75、locked 0。Order 两笔费用及 Portfolio snapshot 断言通过。原生 Trader 正常释放。开仓 immediate return -1 为 [fixture 刻意注入](https://github.com/ligl/nautilus_ctp/blob/30748e16f1be5b5df3f1932b3a039f8aad5f46cd/tests/regression/ctp-session-fixture.cpp#L1030-L1034)，重复原生 trade/order 回调未重复发布经济事件；不是本次验收异常。

结论：在已验证的 Reported Margin Account 标准路径，成交手续费用于 Order/Position/Portfolio 费用与盈亏，不再次扣减已报告余额。不需要新增并行费用资金账本或修改 Core。此结果只覆盖合成费用 oracle，不证明原厂柜台手续费公式；公开算例 Rust 两项测试输出本次未收到，不记为已执行。真实 6.7.13 的费率与结算匹配、部分成交舍入粒度仍未验收。旧原始采集可能因 cargo clean 丢失，不再假设存在；下一轮先恢复本机 SDK/验证配置，再在柜台服务时段用只读采集确认现有样本，若不足再明确最小模拟订单实验。保留生产门禁。

## 2026-12-12：Rust 算术候选本机验收

Owner 执行 `cargo test --locked --no-default-features --features ctp --lib settlement_candidate`：`settlement_candidate_rounds_per_fill_and_rejects_unverified_scope` 与 `settlement_candidate_external_observations` 均通过；2 passed / 0 failed / 432 filtered out，0.01s。结合上一节已通过的标准 LiveNode 消费测试，本轮离线算术候选和合成已知费用 Core 消费验证完成。测试输出没有独立打印 checkout SHA；仅归属本轮已提交的测试，不额外推断其它回归通过。未开启生产费率计算，不将跨市场公开数据视为真实 6.7.13 柜台验收。

## 下一轮原厂实证的最小闭环

先恢复可信 SimNow 6.7.13 SDK 与本机 profile（test_data/local/sdk），仅使用现有只读采集器，确认 SDK 哈希/实际版本、账户、真实交易日、指定 SHFE 合约与六档费率、合约乘数、既有当日成交；有现成成交则优先使用，不为采集目的重复交易。原始记录保存在 test_data/local/evidence/captures。若没有足够既有成交，另行明确模拟环境下最小订单方案，采集成交前后费率及当日成交查询，随后在结算可查询时读取指定交易日的私有正文。禁止自动结算确认、未经授权的报撤单与真实账户实验。

验收区分：同账户/同柜台/同合约绑定、原生交易日及成交身份、费率档位与前后观察一致、逐成交金额及每日明细合计、舍入粒度是否具有判别力。前后费率一致仍不能证明中途未变化；同日费率也不代表有效时间已证明。若可用样本不足以区分逐委托、逐成交与逐手舍入，明确记为未判别，不额外扩大实验。结算正文只留本机，上传仅脱敏统计。周末不假设 SimNow 可登录，不把服务不可用判为 adapter 失败。生产启用与历史未知费用恢复另行裁定。

### 候选算法本机回归补验

Owner 随后执行 `cargo test --locked --no-default-features --features ctp --lib settlement_candidate`；两项 `settlement_candidate_rounds_per_fill_and_rejects_unverified_scope` 与 `settlement_candidate_external_observations` 均通过，2 passed / 0 failed / 432 filtered out，0.01s。至此公开算例和标准 Core 消费的本轮离线验证闭合。保留原厂 6.7.13 费率有效时间、结算正文关联、真实成交与委托舍入粒度的实证门禁，不将离线 fixture 当作柜台事实，不接入生产费用策略。

### 原厂采集工具准备

Owner 同步 281a633 后，`check-ctp-settlement.py --self-test`（2 matching / 15 rejected）与 `verify-ctp-6713-commission.py --self-test` 均通过；仅证明已覆盖的合成用例，不视为全部新字段契约已通过真实柜台验收。采集器增加显式 `CTP_CAPTURE_QUERY_ONLY=1`，只读查询不依赖行情 tick；仍要求 MD/Trader 登录，不能将其理解为全天可用。编译和 SDK smoke 待本机执行。柜台服务时段先查 `rb2701` 当日已有成交，使用 `CTP_SIMNOW_INSTRUMENT=rb2701 CTP_CAPTURE_FEE_RATE=1 CTP_CAPTURE_FEE_EXCHANGE=SHFE CTP_CAPTURE_QUERY_ONLY=1` 与原 `--read-only` profile；不自动发送订单。日终按实际 Trader TradingDay 查询结算，正文只留本机。若当日无成交则不判为手续费失败。

### SDK 恢复及原生 smoke 阻断

Owner 在 4b96a33 本机执行恢复脚本：HISTORICAL_ARCHIVE_HASH_MATCH，12 files，历史原包与库及构建头哈希匹配；锁定 ctp2rs 与 SimNow probe 编译通过（17.79s）；离线 smoke SIGSEGV，无栈。已证实 SDK 文件恢复，不等同原生 API 生命周期通过。采集器生命周期与生产 Adapter 存在差异，先对齐显式 Release 和保留动态库映射，增加边界诊断；直接崩溃位置仍未知，须本机补验。生产代码未修改。未连接柜台，原厂手续费实证继续 BLOCKED。

### 原厂 smoke SIGSEGV 定位（1dac490）

Owner 重编译成功，日志确认 MD/Trader Create、RegisterSpi、GetApiVersion 均成功。MD Release begin 后崩溃；GDB: CFtdcMdApiImpl::Release -> CThostFtdcUserApiImplBase::Release -> CThread::Join -> __pthread_clockjoin_ex(threadid=0)，当前测试未调用 Init。故直接故障发生于原厂库内线程 join 而非卸载库；旧未 Init smoke 的生命周期前提不成立。当前修订为本机 loopback Init、观察 TCP accept、Release，不连柜台且无业务请求。采集器 pre-Init 失败路径保留不完整资源至进程退出，标记失败。待本机验收；生产正常路径已有 Init，但生产异常生命周期另需审查，不据此宣布全面安全。保持手续费实证门禁。

### 原厂 SDK 生命周期实证通过（bbd7834）

Owner 本机输出显示 SDK hashes verified，MD/Trader Create、RegisterSpi、GetApiVersion 均成功（v6.7.13_20260225 14:16:30.12079）；Init 后两条独立 loopback TCP 连接被接受；MD/Trader Release 均正常返回、wrapper 与 caller SPI dropped；最终 PASS。run: test_data/local/evidence/captures/simnow/run-1797080426381160367-209799。与 1dac490 GDB 栈对照，未 Init 的 MD Release 进入 threadid=0 的 join 是已观察故障路径，新初始化路径未复现。原厂 SDK 恢复与本地生命周期准备完成；本机 TCP 无 CTP 协议响应，未连接真实 SimNow 前置、未登录/查询/报单，不能认定费用公式已实证。生产现有两个入口源码检查具备同步 Init 和 unwind 隔离，不改生产代码。后续在柜台服务时段执行只读费率/成交采集。

### 原厂在线只读采集通过；无成交样本（2026-12-12）

Owner 使用 bbd7834 构建的 SimNow probe（ab08bb7 仅文档更新），CTP_CAPTURE_QUERY_ONLY=1、rb2701、CTP_CAPTURE_FEE_RATE=1、CTP_CAPTURE_FEE_EXCHANGE=SHFE 完成只读采集。前置连接、登录及 account/position/order/trade 查询流完成，MD/Trader Release 均返回。脱敏 inventory：root_present=true，candidate_runs=1，skipped_counts={}，run=simnow/run-1797080621651294963-210209，Trader TradingDay=20261211，events_sha256=6005458e9c4fb8867c3e96971accb7afa0c455002668670660649d0e7e0ebb3e，rate_symbols=[rb2701]，multiplier_symbols=[rb2701]，trade_query_rows=0，private_trade_rows=0，settlement_fragments=0（未查询正文）。DMI/dev/mem/virbr0 警告未阻断此次查询；不建议为此提权。inventory 仅证明存在候选费率与定义，具体六项费率、scope、乘数及有效时间尚未从本轮脱敏输出核对。无成交不属于手续费算法失败，不证明当前允许交易，不解除生产门禁。优先从本次现存 events 提取六项费率与定义，不需重新采集。下一有效交易日若费率条件合适，另行执行经授权的 SimNow 最小模拟成交实验；不得把 20261211 观察值直接当作下一交易日适用费率。

### 20261211 原厂费率形态与最后一轮实验约束

Owner 从 run-1797080621651294963-210209（events SHA256 6005458e9c4fb8867c3e96971accb7afa0c455002668670660649d0e7e0ebb3e）提取原始字段：request 14 精确 rb2701 SHFE ProductClass=1 VolumeMultiple=10 PriceTick=1，另包含 34 个同前缀期权行（不得将整个查询流视为同合约）；request 16 filter 明确 rb2701/SHFE，唯一终止费率行 InvestorRange=3、InvestUnitID=""、ExchangeID=""、BizType=""，三档 ByMoney=0.0001、ByVolume=0。此观察不等同 BizType=Future 的原生回报，也不证明投资者身份与生效时点。实验当时 rates.rs 的 query 层允许空 BizType，estimate 层要求明确 Future。现行规则见实施契约 §13.9。离线研究 verifier 接受明确标记的 blank candidate，仅在同一请求 ID、先请求后响应、唯一 SHFE 期货定义及精确 symbol 成立时比较；错误 scope 不放行，结果继续 production_acceptance=false。

以当日观测费率为示例，raw=P*Q/1000。优先自然出现 P%20=5 的单手成交（half-up vs half-even/truncate），P%10=5 的两手单笔（逐手 vs 逐成交），同一 OrderSysID 下两笔各一手且均有 0.005 元取分余数（逐委托 vs 逐成交）。具体价格为算术条件而非交易指令；不强求成交或人为对敲，不把无判别样本记为通过。三档费率完全相同，不能判别档位选择；另选实际费率不同的 SHFE 普通期货才可研究该问题，不为此无条件增加订单。后续以真实 Trader TradingDay 为准，交易前后只读查询费率，日终采集指定日结算正文；不把 20261211 费率当作以后交易日的有效费率。用户可通过其已配置的 SimNow 模拟客户端产生经授权的最小成交样本，无需复用带其他业务副作用的旧 order experiment。研究工具新增候选 scope 及逐笔算法判别统计，待本机自测。生产实现不变。

### SimNow 两环境分工与日内费用实验（2026-12-12）

Owner 已报告 c390332 verifier self-test PASS。纠正此前把期货交易时段限制套用整个 SimNow 的错误：公开接入资料（[ek-ctp 0.12.6](https://docs.rs/crate/ek-ctp/0.12.6)、[SimNow 说明转载](https://ctp.madongdong.com/6.7.11_API/CTP_SIMNOW.html)）区分第一套 30001/30011 完整仿真与第二套 40001/40011 7×24 API 测试；后者不保证结算，维护及当前可成交性以实测为准。官网本轮不可访问。历史本机记录中存在结算分片，不据此宣称第二套完整结算；不得跨环境混配成交与费率/账单。12月12日在线只读成功，故可继续日内测试，不必等待正常交易日。

新增窄范围 `--commission-test` 复用现有 one_lot 原生回调与查询工具，仅允许固定第二套 SimNow 前置、rb2701、显式 CTP_CAPTURE_COMMISSION_TEST=1、独立 orders_enabled=true SDK profile；不自动确认结算。前置必须已平仓且无活动委托，按实际行情限价执行1手与2手各一次开平，最大常规敞口2手，无对敲、无目标价格强制成交。每个 leg 查询实际订单/成交/持仓/账户，若仍有活动委托仅取消当前 session 的本次委托并再次查询；若证据不足停止，不盲目重发。任何失败可能留下模拟仓位/委托，必须先只读核对并由操作者清理，不能直接重跑。费率查询46/48、起始账户44、各 leg 的 commission_leg_observation 标记最终账户/成交 request id。日内 Commission 差分是账户级观察，不是逐笔结算事实；只有独占账户、无其他成交、同交易日且完整查询时才进行候选比较。第二套测试成功不解除生产费用 gate；生产实现和原厂结算验证仍独立。未编译或在线执行本轮代码。

### 7×24 实验初始持仓阻断及修订

Owner 在 4fbbde0 的 run-1797081796020577154-211338 连接成功，summary FAIL、orders_submitted=0，未进入费率及实验报单。请求40返回三条 SHFE 投机昨仓：bu2701 long 1、rb2701 long 2、hc2701 short 1，TodayPosition=0、LongFrozen=ShortFrozen=0，Trader TradingDay=20261211。旧 one_lot 的全账户 flat gate 过严。仅针对 commission-test 改为原始 SHFE 非目标今仓桶的数量基线校验，保留现有昨仓；目标 rb2701 投机多头今仓初始为0，Open 后仅允许其实际新增量，CloseToday 后必须恢复全部基线。拒绝活动委托、冻结、重复桶、跨日、未识别新增成交，成交通过本轮订单的 session/OrderSysID 与新增 TradeID 关联。零仓行不以遗留 YdPosition 判断实际库存。每腿脱敏总结独立复核基线；原测试保持原有空仓契约。不关闭原有昨仓或其他合约，不放宽生产 gate。新增 Rust fixture 使用 Owner 观察形态（合成无身份字段）；待本机验证。本次不证明 SimNow 已可成交。

### 原厂结算确认门禁（2026-12-12）

Owner 报告 02bb2b4 的 run-1797082414801961457-211928 在 position 等待阶段返回 SDK ErrorID=42，随后原生 API 正常释放。锁定原厂 6.7.13 [error.xml](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/error.xml) 定义 SETTLEMENT_INFO_NOT_CONFIRMED=42。日志未给出具体 callback request_id 或 submitted count；不预断零报单，重跑前必须核查本次私有 summary 与 test_insert。新增独立 CTP_CAPTURE_COMMISSION_CONFIRM_SETTLEMENT=1，仅 --commission-test、固定第二套 SimNow 40001/40011、显式报单许可、原有 SDK 校验通过时允许复用既有 ReqSettlementInfoConfirm(19)，在任何实验查询及报单前等待成功响应，记录授权与回报。默认仍不确认；只读模式不得使用此授权开关。该操作是操作者主动授权模拟账户结算确认，不代表实际结算单内容已读取、核对或手续费已验证。脱敏摘要校验确认的授权与回报顺序，保留 settlement_verified=false。持仓基线约束不变。生产 Adapter 不改，本轮尚未本机编译/实测。

### Owner 原厂 6.7.13 日内费用实验通过（2026-12-12，Trader TradingDay=20261211）

Owner 本机先证实 run-1797082414801961457-211928 submitted=1；RequestID=200、OrderRef=2 的 OnRspOrderInsert 和 OnErrRtnOrderInsert 都返回 42，未观察到成交。此前终端的 during position 指等待阶段，不是 position 请求返回错误；collector 把异步的第二条报单错误带入持仓等待。API ReqOrderInsert 返回0仅表示本地请求受理。随后 ebacf4b 本机编译成功（1.21s），显式结算确认成功，1手与2手各一次开平，原有三条持仓基线全部恢复，MD/Trader Release 正常；脱敏摘要 INTRADAY_OBSERVATION_ONLY，run-1797083072824158453-212512，events SHA256=56a864ac4372a645c729c39ecfbb5035acfa584239d3d1b1e0a9027418076f7a，费率前后一致，四个 query cut 比较均 quiet。原始账户文件仍在 Owner 本机，未独立重放。

| Offset | Price | Lots (one fill) | Raw from declared rates | Account Commission delta (as serialized) | Raw + 0.005/lot candidate | Half-up per fill candidate |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Open | 3036 | 1 | 3.036 | 3.041 | 3.041 | 3.04 |
| CloseToday | 3035 | 1 | 3.035 | 3.0399999999999995 | 3.040 | 3.04 |
| Open | 3036 | 2 | 6.072 | 6.0820000000000005 | 6.082 | 6.07 |
| CloseToday | 3035 | 2 | 6.070 | 6.080000000000002 | 6.080 | 6.07 |

Raw total=18.213; account delta total=18.243000000000002; raw+0.005/lot=18.243; predicted per-fill half-up=18.22; predicted per-lot half-up=18.24. All four observations fit the prior external intraday rule within 2e-15 CNY, not the original rate-only raw formula; exact Decimal equality in earlier summarizer yields false negatives on wire f64 residuals, so add a separate diagnostic near-candidate comparison (absolute 1e-9 CNY, preserve raw values and exact matches; not a financial rounding tolerance). Source: pinned [external CTP/SimNow experiments #5/#19](https://github.com/dream-until-dawn/futures-position-simulator-go/blob/c1a95625df7251e1ffb08073dc5464fc2a1075cf/docs/cn-futures-rules.md) recorded intraday 0.005/lot and later different per-fill settlement calculation. That is separate evidence, not the actual settlement of this account. This trial does not distinguish half-up vs half-even (3035 has odd lower cent), per-fill vs per-order (each order one fill), or distinct offset tiers (equal rates); it does distinguish per-lot vs per-fill rounding on the two 2-lot fills if settlement rows become available. The reason for the half-cent is not established; do not claim a real surcharge, a mandatory broker policy, or a demonstrated pre-rounding implementation. No production behavior change. Next use same second-environment profile for a read-only settlement query for the exact day 20261211, preserving body locally and matching the four trades. If no current statement or no matching trades, record as unavailable/unmatched; do not combine different environment accounts or earlier statements. No additional orders are needed for this comparison. Original summary and new diagnostic are not independent actual settlement observations. The new Python diagnostic has not yet been run against owner-local files.

### 同环境再次登录的结算查询结果与实现收敛

Owner 2026-12-12 run-1797083353428799943-212635（events SHA256 0cd3b168ff140faf8c4af5c40d79985370bed49b305654c33a19f9a495f9c4e8），原厂 6.7.13 第二套环境、Trader TradingDay=20261211：只读连接及 account/position/order/trade 查询成功；四条 rb2701 成交行，费率及乘数仍可查询。该数量与之前四笔实验相符，但 inventory 未比较 TradeID/成交条款，故不称为已逐笔证明相同成交。指定日 20261211 结算请求有记录，0 个非空分片、0 字节正文；本地文件存在并不等于结算数据存在。只确认本次无可比较结算正文，不推论第二套永远不能结算或请求将来必然成功。实验阶段已完成，不再增加第二套报单；第一套结算实证须在同环境、同账户、同交易日取得匹配成交，不能混用本轮数据。

现有 Rust 86 行外部结算算例已通过；本轮将已有候选算术从测试辅助函数移入 RateTerms 并通过 RateFacts 原有 scope 校验接入私有离线 DispatchProfile，保留原 raw 路径及独立 oracle 路径；新增 settlement-rates 隔离 LiveNode case，合成 amount-only 开仓率0.0001002、平今率0.0001012，3100/乘数10/1手分别应为3.11/3.14元（非本轮原厂结算结果）。验证实际查询费率→候选计算→OrderFilled 来源及佣金→Core Position/Portfolio 与 reported account，预期合计6.25元，不双扣。当时拒绝混合及亚分固定费，估算要求明确 Future。无公开配置、生产启用权限或 Core 改动；0.005/手未写入结算公式。新增 fixture 尚未本机编译运行；不能据此声称已通过。原厂结算明细未获，不再将重复同环境采样作为实施前置条件，但生产门禁仍由更完整的交易准入与适用性验证决定。

### Owner 候选费用计算与 Core 消费闭环通过（2026-12-12，a332400）

Owner 本机 git pull 从 ebacf4b 到 a332400 成功；CTP feature 使用锁定 ctp2rs f5d1e32 的原厂 6.7.13 Linux headers，Nautilus crates 0.70.0、standard precision（64-bit, 9 dp）。

- `cargo test --locked --no-default-features --features ctp --lib settlement_candidate`：2 passed，0 failed，432 filtered，0.01s；86 条外部结算记录及候选舍入/拒绝未验证 scope 测试均通过。
- `python3 tests/regression/run-native-command-fixture.py --family ctp --settlement-cents`：settlement-cents（独立 oracle）及 settlement-rates（原生 fixture 费率查询后计算）分别 1 passed，0 failed，433 filtered，4.43s / 8.84s；均有 standard LiveNode execution: r1-fill PASS，原生 Release 正常。第二种用例日志有 broker params、margin、commission 三类查询完成，开仓及平今成交手续费 3.11/3.14 CNY，PositionClosed realized_pnl=-6.25 CNY，最终 reported account total/free=999993.75、locked=0，原先余额 1000000.00 在成交回报后仍保持至最终资金报告。两条路径使用标准 LiveNode，未修改 Core；测试夹具注入的 immediate insert -1 由后续委托/成交事实收敛。通过已有测试断言核验费用来源、Core 消费与资金不重复扣减。原始日志 Owner 提供，未在远端独立执行。

结论：候选算法与隔离 Adapter/Core 计算消费链路通过。本阶段不再增加重复 SimNow 7×24 报单或相同离线算术用例。原厂同账户结算正文为空，不能宣称本轮结算费已核实；费率生效时点及非 SHFE 通用 Close 费用分类仍未验证。私有 DispatchProfile 仍为离线使用，公开 ExecutionClient 交易准入不变。后续应在整体交易准入收敛时统一处理生产估算契约与未知历史费用，不建立额外资金账本、不按日内 0.005/手调整估算、不将同日费率冒充历史实际费用。

### 空 BizType 的估算规则（2026-12-12）

精确期货查询返回唯一且作用域匹配的费率行时，BizType 缺失不阻断计算。查询层将 NUL 和空格保留为 None，接受明确 Future，拒绝 Stock 及其他未知非空编码。原始估算和结算候选共用同一费率选择逻辑。隔离 LiveNode 的 settlement-rates 用例使用 NUL，保留合成费率及原有 3.11、3.14 元断言。此用例验证空字段的处理，未核验原厂实收。

### 公开 ExecutionClient 的实时估算（2026-12-12）

`python3 tests/regression/run-native-command-fixture.py --family ctp --settlement-cents` 和对应 openctp 命令均增加 public-rates。该场景使用公开 CtpExecutionClientFactory、配置 rate_instruments、标准启动对账和外部委托认领。原生夹具在策略启动后发送委托及两次完全相同的成交，未注入 DispatchProfile 或预设成交费用。测试复用 settlement-rates 的合成费率输入，公开路径执行未舍入公式。

成交价 3100、乘数 10、数量 1、按金额费率 0.0001002、按手费率 0、BizType 空。两套 SDK 均验证仅计算一次，策略收到 Core 的 OrderFilled，Order 及 Position 手续费 3.1062 CNY，Position 已实现盈亏 -3.1062，Portfolio 快照 -3.11，报告型账户总余额保持 1000000 CNY。原生报单、撤单入口均为零次。仅证明标准消费及本地翻译，未验证日内调费、实际结算、外部平仓及缺失历史恢复。来源日志与启动账户观测的关联尚未验证跨重启持久化。

### 公开客户端开平、查询与重放（2026-12-12，取代上一节的仅开仓范围）

每套 SDK 分别执行以下离线入口。费率为合成输入，测试使用公开 CtpExecutionClientFactory 和标准 LiveNode。外部成交由编译后的本地 SDK 夹具注入，公开场景的原生报单和撤单入口均为零次。

| 入口 | 核验内容 |
| --- | --- |
| `--settlement-cents` 中的 public-rates | 开仓和平今均走实时回报，各重复发送同一 Trade，Core 各入账一次。 |
| `--settlement-cents` 中的 public-mass | 费率观测之后发生开仓，启动时由订单、成交、持仓查询发现。Core 取得一手多头和原始估算。再从私有流重放该开仓并平今。 |
| `--persistence` 中的 public-mass → public-replay | 进程一仅完成启动开仓入账。进程二从隔离 Redis 加载 Core，原生查询返回相同交易日、成交号、价量和时间，合成开仓率改为 0.0002。原费用保留，私有流重放不再收费，仅为新增平今计算费用。 |

两个方向均为 rb2701，成交价 3100、乘数 10、数量 1。开仓费率 0.0001002，手续费 3.1062 元；平今费率 0.0001012，手续费 3.1372 元。Core 关闭同一 Position，手续费合计 6.2434 元，已实现盈亏 -6.2434 元，Portfolio 快照 -6.24 元，报告型账户余额保持 1000000 元。该结果与隔离候选算法分别取分至 3.11、3.14 元的用例口径不同。

初次 Redis 验证暴露了测试初始化顺序的问题。构建时预装的合约早于数据库绑定，第二进程找不到持仓对应的合约。现由首进程通过 DataEngine 发布合约后停止，第二进程使用标准 load_cache 恢复。没有手工写 Redis 或注入已成交订单。

显式平昨费率选择由单测验证。当前未验证多重反向持仓的归属、费率变更时点或实际结算。锁定 Core 的 FillReport 无逐笔来源字段，能恢复金额，无法仅从该报告恢复估算标记。未入账且没有适用费用依据的断线成交继续报错。

## 2026-12-12 六市场公开 ExecutionClient 与对账

两套 SDK 分别运行 `python3 tests/regression/run-native-command-fixture.py --family <family> --settlement-cents`。每套包含原有三个 SHFE 场景和六个 public-mass 场景。下表列出合成输入，合约乘数、价格和费率仅用于隔离验证。

| 交易所 | 原生合约 | 启动对账 | 实时成交 |
| --- | --- | --- | --- |
| SHFE | rb2701 | Open | CloseToday |
| INE | sc2701 | Open | CloseToday |
| DCE | jd2701 | Open | Close |
| CZCE | SR701 | Open | Close |
| CFFEX | IF2701 | Open | Close |
| GFEX | si2701 | Open | Close |

MassStatus 将新增开仓交给 Core。重放开仓、实时平仓并重复平仓后，开仓费用为 3.1062 元，平仓费用为 3.1372 元。Position 共计 6.2434 元，已实现盈亏为 -6.2434 元，Portfolio 显示 -6.24 元。柜台报告余额保持 1000000 元。公开场景未发送报撤单。

DCE、CZCE、CFFEX 的普通 Close 使用两档相同的合成费率。GFEX 夹具使用不同参数，平仓为 3100 × 10 × 0.0001 + 0.0372，平今为 3100 × 10 × 0.0001012，每手均为 3.1372 元。单测另验同市场不同交割月独立取费、仅舍入后相同、参数缺失、负值、明确零及按额与按手相加。这里没有验证各交易所真实今昨扣减顺序、合约规格或结算收费规则。持仓报告只验证数量表达，不扩展自动平仓或原生报单能力。
