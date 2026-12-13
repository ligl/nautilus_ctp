# CTP Instrument Provider 设计审查

状态：2026-12-08 I1 用户报告两 SDK feature 回归 test ok；I2 受控 fixture 候选待本地执行；不作为生产验收通过声明。
基线：nautilus_ctp 8003b934f2d6b6e8959939236efefcb37fca08e2；NautilusTrader 4fe0e3c3b60f05b31f8682f24609d5914ddd4267。

## 现行结构（2026-12-14）

`CtpInstrumentProvider` 实现 Nautilus InstrumentProvider / InstrumentStore，持有独立的临时原生查询 Slot，不绑定交易账户、不订阅 private/public topic；精确查询与受支持普通期货全量发现已经实施。全量查询具有独立有界队列、终止/唯一性及原生释放验证；不把 `load_ids` 当作全量初始化。Data 冷路径仅在 Core Cache 缺定义时查询，异步后重检并保留宿主定义。

549d3ce 把 `validate_definition`、`cached_future`、`same_market_definition` 迁入 `src/common/parse.rs`（公开 instruments 模块的内部实现），供 Provider、Live、Replay 和 Execution 共享，Provider 不再是合约规则的所有者。旧 §1–6 为早期设计快照与验收历史，使用实际锁定 Nautilus 663695d 和当前源码，不把当时未实现的全量查询或旧 QueryPacing 名称当作当前状态。此轮变更尚待本机编译与回归。

## 已确认身份契约（2026-12-11）

遵循[总领域契约](../architecture/ctp-domain-refactoring.md)：Provider 对 Live/Replay/Backtest 生成统一 Venue=CTP 的 InstrumentId；真实交易所保留为 exchange(MIC) 及必要原生 ExchangeID，raw_symbol 保留 SDK 原文。全量加载覆盖逻辑 CTP 服务受支持的六所合约，不按 Nautilus Venue 拆分；精确查询和反向映射依赖可信定义，不由 `.CTP` 猜实际交易所。InstrumentId 固定格式 `<NormalizedContract>-<ExchangeMIC>.CTP`，Symbol 固定为 `<NormalizedContract>-<ExchangeMIC>`；所有合约均携带实际市场 MIC，使用连字符而非内部点，不依赖是否发生重名。Venue=CTP，Exchange 为同一真实 MIC，RawSymbol 保留 SDK 原文。 合约年月标准化、MIC 映射及历史唯一性仍待核验；冲突拒绝，不合并不同合约。旧实现和下文历史验收保持原样，不表示迁移已通过。

## 1. 真实上游契约

- [common/providers.rs](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/providers.rs) 定义 `InstrumentProvider`（async_trait(?Send)）及 `InstrumentStore`（按 InstrumentId 索引、插入顺序、初始化标志）。load_ids 默认逐项 load，适配器可覆盖；load_all 必须代表加载 venue 可用的定义，而不是当前订阅集合。
- [Betfair provider.rs](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/betfair/src/provider.rs) 实现上述 trait；[data.rs](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/betfair/src/data.rs) 持有 Provider、connect 时 load_all 并通过 DataEvent 发布定义。Coinbase/IB 有独立 Provider 但不强制使用同一 trait。
- [client factories](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/factories/client.rs) 向 live data/execution factory 提供 CacheView 而非可写 Cache；无统一 Provider 注册入口。
- [LiveNode](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/node/mod.rs) 先连接 data clients、flush instrument events、再连接 exec clients。依赖此公开行为，不修改 Core。

## 2. 当前实现缺陷及须保持的能力

`src/data.rs::load_definitions` 同时执行 Cache 命中、Trader 查询、转换、校验；`pending_definitions` 在异步返回后重读 Cache，拒绝冲突并保留 Core 元数据。不得在重构中丢失后者。现有 `src/ctp_api/trader.rs::query_instruments` 用一个临时 TraderSession 顺序按 ID 查询（QueryPacing 1100ms，QueryGuard，逐查询超时，完成后 close）；collect_definition 核对 symbol、exchange、request、唯一结果和成功 last。当前未实现全量查询。TraderSession::open 无论用途均订阅 private/public topics；Provider 专项要审查是否可避免无关主题，不能未经两 SDK 验证直接删除。

当前同一 DataClient NativeFrontSlot 串行保护 query 和 MD；Execution 独立 Slot。Provider 不能简单拆一个 Slot 后遗漏取消/Release 未确认保护。

## 3. 目标边界（第一阶段）

实现公开 `CtpInstrumentProvider`，使用 Nautilus 原生 trait/store，Provider 拥有查询配置、timeout、查询 Session 的资源 Slot。只读查询，不绑定交易账户，不执行订单；不持有 MD Session 或 ExecutionClient，不依赖已登录 Execution Trader。Provider 调用 Native Query，使用已有 `parse_future`，校验结果，成功后提交 Store；不要把 Native SDK 类型公开。

DataClientFactory 按配置构建可选 Provider，DataClient 在冷路径使用 Provider；允许无 Provider 的 Cache-only 模式。第一阶段保持 CtpDataClientConfig.instrument_query 的兼容语义；后续是否改为明确 Provider config 需按调用方迁移审查，不建立两套同时生效的配置。配置保留不代表 Native MD 依赖 Trader。查询失败/超时/取消不得破坏已有效的 Cache 或已完成 Store。查询完成及 Release 确认后才能使用返回结果建立 MD；取消后的重试/关闭必须确认 Provider Slot，不能出现旧查询 native 仍活跃而下一次 bootstrap 误报成功。MD Slot 独立保护 MD 代际。关闭/重连不隐式触发合约查询；已有定义继续使用。

Provider Store 是加载结果及初始化状态，Core Cache 是节点运行时事实权威，MD 的既有 definitions/worker copies 是运行期投影所需只读快照。不再额外设计共享表、全局实例或锁。Provider 不直接写 Cache，不长期持有 Cache 借用，不把 Store 当作 Core 的替代；发布通过标准 DataEvent。DataClient 负责订阅范围与日历覆盖，Provider 不依赖 TradingCalendar。不改变 execution reconcile 业务逻辑。

## 4. 加载契约

- load(id)：精确获取一个完整受支持期货定义；缺失、重复、交易所冲突、错误、超时均失败。
- load_ids(ids)：覆盖 trait 默认实现，先校验唯一、合法 IDs；非空批次一条临时查询会话，复用现有顺序查询及 pacing；整批完整、转换成功、native Release 确认才提交 Store，不留部分成功。空集合无 IO。明确区分加载（显式查询）与 store.find（本地读）。
- load_all：语义为当前逻辑 CTP 服务返回的全部受支持的普通期货定义（当前六所、ProductClass Futures），不等于 configured instrument_ids；全量返回包含期权/组合等非支持类型，须明确分类，不能当期货转换。合法受支持期货出现非法字段不得静默跳过。全量查询不是第一阶段必要条件：现有 callback queue=128，未知全量突发、前置范围、时限、两个 SDK 行为；先明确返回 unsupported，绝不把 load_ids 冒充 load_all。待专门原生验收后实现全量，并据此确定 initialized 的含义。单次 load/load_ids 不声称全市场已初始化。非空 filters 第一阶段明确拒绝，不静默忽略；后续研究明确受支持过滤字段。不得猜造产品/合约列表。
- Core Cache 已有且合法定义无需在线加载。异步查询期间若 Core 已有同 ID，比较 market facts（身份、产品、精度、最小跳动、乘数、期限等），冲突拒绝；一致保留 Core 的 authoritative 非市场字段（如 margin），不覆盖。只发布真正缺失定义；DataClient 按配置 instrument_ids 选取 MD universe，不以 Provider Store 的所有定义隐式订阅。

## 5. Execution 与历史模式

Execution 当前 reconciliation::contract 对所有实际出现合约从 Cache 查找，缺失失败。MD 的行情订阅集合不等于账户对账所需集合；绝不可因不订阅某合约而过滤其真实风险。Execution-only、外部手工持仓、未订阅合约的 metadata readiness 是独立待验收边界。不能假定先启动 DataClient 就覆盖所有账户合约。第一阶段只保留现状、不扩大 Trader 业务范围；在 Execution 专项设计中研究 host 预加载或 Provider 按实际报告补齐，并验证发布/Cache readiness 顺序，不强行让 MD 代办账户合约查询。

Backtest/Sandbox 使用历史有效定义由 host 注入；Native MD-only 使用已验证合约 Cache，不要求在线 Trader，不把测试 JSONL 解析作为生产 Provider 接口。现场加载时限、到期、刷新策略及同一逻辑服务来源由专门规则约束，不把缓存命中等同于最新定义。

## 6. 实施及门禁

I1：提取 Provider 与合约校验，保留已建立的 Cache 权威/冲突检查、错误分类和 ID 精确查询；不动投影 hot path、MD failover 或 execution 业务。
I2：Provider 资源生命周期与原生查询验收：load/ids、缓存命中无 Trader IO、缺失无 Provider、转换失败不提交、取消/超时不解锁、Release 后重试，openctp/ctp feature；审查 query-only topics，不能因未订阅而破坏登录。
I3：load_all / filters 专项：确认两 SDK header/query 回包、合约类型过滤、流控、队列溢出、完整性及内存；必要时专门 bounded query transport，不更改行情 callback hot path。空全量结果需证明服务响应完整，不能据此发布半份 universe。
I4：DataClientFactory/LiveNode integration；cache-only/online partial/complete/conflict、Core publication、MD-only capture；既有全量 data validation、projection A/B 复验；SimNow 原厂证据保持 BLOCKED 直至服务可用。
I5：Execution metadata readiness 另立专项；真实账户未订阅合约覆盖，不依赖 MD 活动连接。Native 完整投影恢复验收在 Provider 重构后继续。

当前仅形成审查候选，不声称上述实现或测试已完成。


### I1 实施记录

新增 `src/provider.rs`：公开 CtpInstrumentProvider、原生 InstrumentProvider/InstrumentStore，独立 NativeFrontSlot、Query config、Clock；复用既有 query_instruments/parse_future，整批转换完成后提交 Store。DataClient 冷路径构造可选 Provider，已有 Cache 命中不查询，原 pending_definitions 冲突检查和发布顺序保持；Provider 取消后的独立 slot 在 connect/drain 确认，未确认不允许下一次 bootstrap。配置字段 instrument_query 保留。实现明确拒绝 load_all 和非空 filters；不将 targeted load 标记为全量 initialized。新增合成检查和有配置但无 SDK 的 Cache 命中用例。无投影、MD 恢复及 Execution 业务改动；I2/I3/I4/I5 未关闭，待本地编译验证。


### I2：受控 Native Provider 生命周期

用户在 c0beb35 报告 test ok，I1 回归阶段接受。新增独立 query-only C++ fixture，分别用绑定版本对应 Linux 6.7.13/6.7.11 headers 构建；不加载真实 SDK、无需前置及账户、不发订单。通过公开 InstrumentProvider 加载单合约、批量第二项转换失败、无终止回报 timeout、明确外部信号取消、阻塞 Native Release 后重试；要求原 Store 不被部分提交，下一代 Native open 严格在 Release 后，最终 flow 目录清理。fixture stdin 仅测试 release gate，生产路径无新增等待或开销。证据记录 binary/fixture/header/log SHA256。真实 TTS/SimNow query-only topics 行为及在线 load_ids 仍待验收；fixture 不证明真实 SDK ABI 或柜台行为。待本地执行。


### I2：fixture 实测及查询 Session 职责收敛

用户报告 4389e4e 默认 ctp / openctp 两个受控 fixture PASS：单合约、整批失败、超时、信号取消、release 阻塞与重试均成功，最终 flow 目录检查通过。两条 shell header 查找命令出现 EOF 警告；实际编译和 fixture family 签名检查成功，精确 header 来源尚需对已有 JSON SHA256 复核，不能据此宣称真实 SDK ABI 已通过。

锁定 ctp2rs 2bad971d 的 6.7.11 和 6.7.13 Trader header 均明确不调用 SubscribePrivateTopic/SubscribePublicTopic 即不接收对应流。新增内部 TraderSessionPurpose，InstrumentQuery 不订阅两流，Execution 默认 connect 原有订阅行为不变。query-only fixture 对任一 topic 调用直接 abort，新增 header_path 证据。此候选待两 feature fixture 回归与实际 TTS 合约查询验收；SimNow 暂停，生产行为不能仅由 header 推断。无 MD Hot Path 改动，无执行业务改动。


### I2 实测关闭（原厂在线例外）与 I3 研究入口

b465422 用户报告默认 ctp / openctp query-only fixture PASS；真实 TTS rb2701 在线 Provider 初始化及 MD runtime failover PASS（2 ACK，33 quotes，raw/quote/book baseline/resumed，66.302s，child exit 0，same upstream relay，log SHA256 6e7f0ff4e075ae9513ecb2f090ab24618aa555e4ea5431f28042c851f47f0b74）。两条 topic 订阅已去除且 fixture 断言未调用；原厂实际在线仍 BLOCKED，不能由 fixture 外推。

I3：两套锁定 SDK QryInstrumentField 均支持 ExchangeID、InstrumentID、ExchangeInstID、ProductID，无 ProductClass filter；ProductClass 1/2/3/4/5/6/7/I 分别为 Futures/Options/Combination/Spot/EFP/SpotOption/TAS/MI。新增 ignored native research probe，仅测试构建的 InstrumentDiscoveryProbe 使用 65536 容量及 65536 response limit，生产 queue=128 不变。请求为空字段或指定一个 ExchangeID，捕捉实际终止、类别/交易所分布、重复、未知交易所、过滤外回包、接收侧观察延迟和队列深度下界；时间是 consumer observation 不是 callback 精确间隔，未保存完整合约定义，不能证明远端 universe 完整。60s deadline、Native Release 后输出唯一 JSON。研究容量不是生产默认；生产 load_all 尚未实现。根据实际返回研究专用有界 query transport、过滤语义、完整性门禁及原厂验收，不修改 MD/execution 热路径。


### I3 第一轮 TTS 实测（6915f5d）

无过滤 ReqQryInstrument 终止成功，28,904 条：六所已识别 27,464（普通期货 880、期权 26,584），未知 ExchangeID 1,440（原回调先解析交易所，无法确定类别）；已识别 ID 重复 0。首条 394ms，末条 23,915ms，消费观测积压峰值下界50。SHFE 过滤 6,326 条（期货238、期权6,088），未知/范围外/重复均0，末条6,884ms，峰值下界27。数量一致不等于完整字段一致。两次测试都成功，尚不证明生产128队列可靠，也不证明所有880期货能转换。

第二轮研究：未知交易所错误保留原始 ExchangeID/InstrumentID/ProductID/ProductClass，不改变精确查询拒绝未知交易所的契约；测试按原始交易所和类别汇总、采样，使用现有 checked_batch 逐条验证所有受支持期货，并输出按交易所的期货定义指纹（同一 Rust 构建内比较，非加密哈希）。继续保持生产 load_all 未实现。优先选择六个明确交易所过滤查询或单次全量查询并严格分类，需要依据未知交易所语义、字段转换结果及完整性判断；不可静默跳过未知普通期货。生产专用回包机制应避免为大量不支持期权分配完整 Event，不放大普通 Trader 队列；测试数据不足以直接确定容量及 deadline。


### I3 第二轮实测及正式实现候选（2026-12-08）

fe0eec3 TTS 全量28,904：六所880期货全部通过转换、26,584期权；其余1,440为SSE/SZSE期权1,424、五个证券市场股票15、TTS/TEST期货1。SHFE独立238期货，指纹451fe3096237196f与全量一致；全量21.608s，SHFE4.023s，队列观测峰值下界76/37。不是远端全集证明。

正式 load_all 使用一次无字段 ReqQryInstrument，范围是六家已支持国内期货交易所 ProductClass Futures；明确非本范围的非空 ASCII 字母数字 ExchangeID 排除，不特判 TTS，空/非法 ExchangeID 保留并验证；国内已知非支持类别2/3/4/5/6/7/I排除，国内未知类别保留并在转换时失败。Native discovery 独立 purpose，回调先按范围过滤，保留所有错误与终止响应；既有 overflow fail-closed。普通精确查询与 Execution 仍用128队列；全量专用4096队列（安全裕量，不是实测最大），16,384期货总数上限，超过拒绝。使用调用方 timeout（全量建议60s以上），不隐式改变配置。成功要求终止、有效 generation、非空、ID唯一、全部转换、Release确认；原子替换整个 Store 并 set_initialized，旧合约不会留存。失败/取消保留先前 Store，initialized 表示曾完成全量快照而非持续实时同步。非空 filters 仍明确拒绝，按 ID 查找不变，DataClient 不隐式全量加载；尚待 fixture及实际 TTS验收，SimNow在线保留BLOCKED。

I3 验收入口：fixture --discovery 执行512期货+10000期权+末条TTS外部产品的同步突发，验证旧Store替换；后续四次全量重复ID、被排除期权携带错误、4097期货队列溢出、空结果均失败并保留旧Store，检查每次Release及最终flow清理。真实 TTS 入口 research-instrument-discovery.py --provider 使用公开 load_all，验证初始化、合约模型及六所分布，不使用研究专用65536队列。待两feature本地执行。


### I3 正式加载实测（60418b1）及 I4 入口

用户报告 ctp/openctp --discovery fixture 均 PASS：512期货/10000期权/范围外末条过滤，重复/错误/溢出/空结果回滚，Native Release和flow清理。真实TTS通过正式 Provider load_all：initialized=true，880期货，CFFEX28/CZCE247/DCE250/GFEX54/INE63/SHFE238，23.252s，与研究样本数量一致。I3受控和TTS在线门禁通过；原厂在线仍BLOCKED；本次未提供两feature全量cargo test日志，不将其标为本轮全量回归通过。

I4：增加混合Cache/查询结果的发布前校验测试：只返回缺失HC为pending，不写Core；模拟异步期间外部同定义写入，保留host ts_init且不重复发布；同ID市场事实冲突失败、Core保持不变。这是选择结果/发布计划的单元语义测试，不冒充实际混合Native连接。run-data-validation.sh 加入两feature Provider、Trader query及instrument capture单元门禁（ignored在线探针保持不运行）。继续使用真实TTS MD-only录制启动路径，移除Trader SDK/前置配置，确认预加载、MD订阅/故障恢复。完整Data回归及A/B仍待执行；原厂SimNow在线保持独立BLOCKED。无生产代码改动。

### 原生报单数量约束（2026-12-12，联合研究 J2 后的候选实现）

InstrumentField 的四个报单数量字段进入 Core FuturesContract.info.ctp_order_quantity_limits（原生字段名，缺失为 null；非正数保留原样，不判定为无限或禁用）。即使市价/限价两类型的正数上下限相同，也不能证明开平 Offset 维度相同，因此当前全部原生字段只保存原始 metadata，不自动提升为 Core 通用 min_quantity/max_quantity。保留独立由 host 明确提供的通用约束和原有隔离命令 profile 的保守原生字段比较；一般命令意图不推断未提供的 Offset 约束，不以当前上限追溯否定旧订单。详见 [ExchangeRules §16](ctp-exchange-rules-design.md)。历史旧版合约定义可能含错误提升的上下限，更新时应从可信原始合约定义重新构建并通过 host 标准生命周期加载，不能静默清除 host 自设 bounds 或订单/持仓历史。Provider 原有 Cache 优先及并发定义比较现在包含通用数量 bounds 与专有数量证据；不同事实不得被静默覆盖。旧 capture 缺少字段不补造，新采集保存实际字段，回放与预加载复用同一映射。无额外查询或生产能力扩展，未证实的零值/动态额度不作假设。相关单元与原生 fixture 测试已编写、尚未运行，见当前 checkpoint。
