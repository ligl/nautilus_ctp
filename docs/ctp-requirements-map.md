# CTP 需求依据 → Nautilus 兼容性映射

日期：2026-11-11。状态：已建立结构性依据，并补充历史原作者指南和部分当前交易所指令资料；目标 SDK 包、完整市场 profile 及动态行为未核实。所有 Nautilus 满足性结论仍为尚未验证。

新增[业务依据](ctp-business-evidence.md)记录版本、原始文档校验值和适用边界；[语义规格](ctp-semantic-contracts.md)落实字段映射、费用/资金缺口及[九项独立算例](validation/fixtures/ctp-semantic-probes.json)。这些是输入与预期，不是运行结果。

后续[POS-RECOVERY-001](validation/results/position-recovery.md)直接验证了R02/R04/R06的Core子项：稳定多空身份及足够历史下数量、均价、成交去重和重复对账通过；有限历史冷恢复仍有平仓历史/盈亏缺口。该人工profile不证明完整市场映射、今昨冻结或真实柜台满足性，不将整项需求改为已支持。

[FUNDS-FEE-001](validation/results/funds-fees.md)执行16项R09消费者实验：一个限定口径下的资金投影同时满足权益与可用资金风控边界；未知费用原值可保留，但恢复报告与后续费用补齐未形成完整方案。R09总体保持未验证。

[ORDER-INTENT-004](validation/results/order-intent.md)及[CLOSE-BUCKETS-005](validation/results/close-buckets.md)另提供R01/R02/R03子项证据：标签链路/订单事件重建，以及单策略单活动平仓单的今昨冻结、成交撤余与重复成交。另有[ACCEPTED-RECOVERY-006](validation/results/accepted-recovery.md)验证正常退出后Accepted快照的公开持久后端恢复与继续成交撤余；真实冻结查询映射、并发和崩溃安全仍未验证，不将完整需求标为支持。

[RECOVERY-SUBMIT-GATE-007](validation/results/submit-gate.md)另验证单账户/单执行客户端普通SubmitOrder的恢复门禁：独立策略未READY时拒绝、核对成功后接受，关闭门禁对照会暴露报单。未知提交、崩溃安全、多客户端和多策略持仓归属仍未验。

## 证据来源与使用限制

CTP 需求必须先于 Nautilus 实验确定。先保留 CTP 字段和行为，再判断 Core 原生、公开配置、适配器或编排能否无损承载；不能从 Nautilus 现成 API 反推一套容易通过的 mock。

本次检查 `pseudocodes/ctp2rs@2bad971d48d30ee5923f75e82f39dd58b8fe0af9` 中标为 Linux CTP 6.7.13、20260225 的 SDK 副本。下表 SHA 是 Git blob ID，不是官方发布包 SHA-256，也不是连接器返回的 UTF-8 文本校验值。

| 来源 ID | 原始文件及不可变链接 | Git blob ID |
|---|---|---|
| H-MD | [ThostFtdcMdApi.h](https://github.com/pseudocodes/ctp2rs/blob/2bad971d48d30ee5923f75e82f39dd58b8fe0af9/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcMdApi.h) | `0d8536675a24432fbc6de494024c48f18b31549a` |
| H-TD | [ThostFtdcTraderApi.h](https://github.com/pseudocodes/ctp2rs/blob/2bad971d48d30ee5923f75e82f39dd58b8fe0af9/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcTraderApi.h) | `c1e3d996ecacd9f069d243baa8e971c77803e7bf` |
| H-TYPE | [ThostFtdcUserApiDataType.h](https://github.com/pseudocodes/ctp2rs/blob/2bad971d48d30ee5923f75e82f39dd58b8fe0af9/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcUserApiDataType.h) | `d18652ad881fdae88fc0515a7a0286a61e33456a` |
| H-STRUCT | [ThostFtdcUserApiStruct.h](https://github.com/pseudocodes/ctp2rs/blob/2bad971d48d30ee5923f75e82f39dd58b8fe0af9/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcUserApiStruct.h) | `9cc2bfee8b3d78b25ad5f4825247f7a6f6e1d51a` |

头文件能证明字段、常量和接口签名存在，不能单独证明市场允许某指令、字段跨市场计算规则、回报顺序、查询快照原子性或 ID 唯一范围。故以下分别记录“观察事实”和“待验证的要求/推断”。2026-11-11 访问 [SimNow 官方下载入口](https://www.simnow.com.cn/static/apiDownload.action)超时，尚未拿到官方包校验值。不得将副本审查升级为官方包已核实。

Nautilus 侧统一采用 [锁定基线](validation-baseline.md)中的 4fe0e3c3，不使用相邻其他版本。候选路径均须经真实 Core 流程实验，不因接口/字段存在直接判为满足。

## 需求与验证矩阵

| ID | CTP 结构观察 | 业务要求及候选承载路径 | 实验 / 待补证据 |
|---|---|---|---|
| R01 | H-STRUCT InputOrderField 有 Direction、CombOffsetFlag、CombHedgeFlag；TradeField 有 OffsetFlag/HedgeFlag | 买卖不等于开平，明确意图需到达请求、回报及恢复；候选 tags + 持久账本，单订单单报单 | G1-04，V06；各市场合法组合及其他强平类 offset 待补 |
| R02 | InvestorPositionField 有 PosiDirection、HedgeFlag、PositionDate、Position、YdPosition、TodayPosition、LongFrozen/ShortFrozen、InvestUnitID | 必须保留多空、今昨、属性及冻结，再映射 Core side 暴露；不能仅净额化 | G1-02/04，V06/V08；各市场查询行聚合、冻结含义、投资单元粒度待补 |
| R03 | OrderField 同时有 OrderStatus/OrderSubmitStatus、VolumeTraded/VolumeTotal；TradeField 有实际 Price/Volume/TradeID | 状态与成交事实分开，覆盖部分成交及拒绝/撤单竞态；Nautilus 事件与订单最终一致 | G1-05/06、P06/P19；真实回报乱序、重复和错误通道 fixtures 待补 |
| R04 | 登录回报有 FrontID/SessionID/MaxOrderRef；OrderField 有 OrderRef/OrderSysID/TradingDay/ExchangeID；TradeField 不含 FrontID/SessionID | 需多阶段关联，不能要求 Trade 携带它没有的字段；ID 持久恢复及跨日复用不得碰撞 | G1-05，V09；去重键及唯一性以官方文档/样本核实，当前实验键不视为最终键 |
| R05 | H-TD 的请求返回 int；OnRspOrderInsert、OnErrRtnOrderInsert、OnRtnOrder/Trade 为不同回调 | 分别处理同步请求结果、异步错误及事实回报；超时/缺记录不能作为确定拒绝 | G1-05，V07/V09；返回码含义、未知结果处置需官方说明和故障样本 |
| R06 | OnRspQryOrder/Trade/InvestorPosition 含 Field*、RspInfo*、nRequestID、bIsLast | 空指针、错误、流结束分别表达；完整成功查询才能声明覆盖，不能漏一页当作空仓 | G1-03/05，V08；跨查询快照一致性和实时回报交错待补，bIsLast 不自动证明一致快照 |
| R07 | H-MD 为 DepthMarketData 回调；结构含 bid/ask 1–5、LastPrice、Volume、Turnover、OpenInterest | 字段可表示深度快照，不证明各档在所有前置有效；Quote/深度按真实能力发布，不能捏造逐笔成交 | G1-06、BAR-P0-07，V04；量差重置、缺档、无效价格及实收样本待补 |
| R08 | DepthMarketData 有 TradingDay/ActionDay/UpdateTime/UpdateMillisec；TradeField 有 TradeDate/TradeTime/TradingDay | 交易日和事件日期分别保存，时区与 session 日历有来源；外部 Bar 候选路径 | V05；G1-06 只证实外部 Bar 消费，不能通过完整时间/K 线需求 |
| R09 | TradingAccountField 有 Balance、Available、CurrMargin、FrozenMargin/Cash/Commission、Commission、Profit 等；TradeField 未提供 commission 字段 | 不从成交字段虚构逐笔费用；保留权威资金口径，再明确 Account/Portfolio/risk 如何消费 | [16项Core子项](validation/results/funds-fees.md)已运行，未知费用恢复及完整保证金未解；V10仍需官方资金公式/查询时点及实际账单，Balance-Available不能默认为某单一冻结项 |
| R10 | H-TYPE 中订单条件、套保、开平包含比首轮四种 offset 更多的取值 | 精确声明支持集合；遇未支持枚举必须明确拒绝/记录，不能被默认转换吞掉 | G1-04 负例、V12；完整业务清点及市场合法性待补 |
| R11 | H-MD/H-TD 为独立 API/SPI；6.7.13 create 签名含 bIsProductionMode；私有流订阅含 resume/seq 参数 | MD/Trader 状态独立，环境模式与流恢复参数明确；binding 配置不代替业务恢复 | G1-01/05，SESSION-P0；SDK 线程、模式、认证及流恢复文档/实测待补 |
| R12 | 输入及回报有定长字符数组、数字代码、保留字段与多种身份字段 | 在进入 Core 前保留所需原值，校验长度/编码和未知值；不能截断身份后静默碰撞 | V03/V13；生成结构布局、回调复制、原始字节及转换往返测试待补 |

这些是待满足要求，尚无一项凭结构审查标成兼容 PASS。R02 已有历史汇总口径依据，但当前各市场应用仍需确认；R08/R09 的完整规则仍为 OPEN，不能根据字段英文名给所有市场套用同一公式。R09 还需解决 FillReport 必填 commission 与 CTP Trade 缺该字段的差异，不能用零值掩盖未知。

## 已确认的常量区别及 fixture 约束

H-TYPE 的字符值为 ASCII 代码：Direction 的 Buy/Sell 分别为 `'0'`/`'1'`；PosiDirection 的 Long/Short 分别为 `'2'`/`'3'`，不能直接复用枚举转换。Offset 的 Open/Close/CloseToday/CloseYesterday 分别为 `'0'`/`'1'`/`'3'`/`'4'`；这些值与市场是否合法使用是两回事。

CombOffsetFlag/CombHedgeFlag 是组合字段，不能在组合业务中一律只取第一位。当前 G1 单腿可以采用第一腿，但必须显式记录单腿限定。其他 offset、hedge、有效期与成交量条件均保持原码并进入能力清点，未知值不能被转成 Open 或普通投机。

## 原始回报层与测试修订要求

后续 fixture 至少包含 source/SDK revision、API 域（MD/Trader）、会话代次、接收序号与时刻、请求 ID（仅原回调有时）、is_last（仅原回调有时）、data/rsp_info 的空值状态和字段值。脱敏时保持身份等价关系，不保留真实登录凭据。

回调内借用必须在返回前复制成拥有型记录。先形成可回放原始回调序列，再规范化给适配器；原始字段、推断字段、适配器计算字段分别标记来源。成交先于订单、查询结束空回调、未知枚举和缺历史属于单独场景；未经官方行为说明或真实样本确认的序列只能标为故障注入假设。

G1-01/06 中节点/事件链路属于基础设施前提；G1-02–05 只有连上 R01–R06 的来源和独立预期后，才可逐步形成 CTP 满足性证据。纯模拟账户快照及 commission=0 是实验输入，不能作为 R09 真实资金/费用映射证据。

## 后续资料门槛

1. 取得实际目标官方 SDK 包及 API 开发说明，确认与本副本的一致性，记录原始包和运行库 SHA-256；据此前置选择 binding 精确版本/features。
2. 逐市场补齐 R01/R02/R08/R09 的规则及生效日期，优先平今平昨、查询行分组、今昨转换和权威资金口径。
3. 用真实或官方示例回报建立 fixtures，并与本表逐项关联；缺失场景采用明确标记的故障注入，不伪称柜台实际行为。
4. 经过真实 Nautilus 命令/事件/恢复路径比较 CTP 预期与实际状态，记录可保真、需外部状态、受限或无解；不将 binding 完备误判为 Core 满足 CTP。
