# Nautilus CTP — CtpBar 最终实施任务

> 交给本地 Codex 的执行任务。目标是完成 CtpBar 从原生事实、统一聚合、Nautilus 消费、历史请求、回放到数据持久化的工程闭环，而不是重新研究 CustomData 是否可行。
>
> 设计基准：2026-12-17，`ligl/nautilus_ctp` main `bb82f4af415a1f7c4fd36cb00400732f86754ee3`；仓库锁定 NautilusTrader `663695d39621a249858e2e05c64b1e2035d5b803`。执行时以实际 checkout、Cargo.lock 和 AGENTS.md 为准。若 HEAD 已推进，先审查差异，不回退、不覆盖其他工作。
>
> 最终设计：2026-12-17。综合 SDK 事实审计、BinanceBar 实际发布/订阅机制、Nautilus Cache 与指标契约、策略历史请求、单双输出性能讨论。以下为统一执行契约，替代此前任务书中的旧矩阵和可选历史请求方案。
>
> 本文件是实施任务与验收契约，不是已实施或已验证的报告。尚未执行 Rust 编译、原生行情审计及性能测量。

## 最终裁决摘要（不得再作为开放设计问题重复研究）

| 项目 | 实施契约 |
|---|---|
| 数据模型 | SDK 无关、平铺的 Rust CtpBar；必填 open_interest: Quantity，真实零合法；原始/中间态可选 |
| 聚合 | 同 BarType 唯一 series/窗口/调度；OI 为最后被合法接纳观察的存量（LAST） |
| 发布 | 有任意 Bar/CtpBar 需求，合格标准 Bar 就发布一次；存在 CtpBar 需求且 OI 合法才另发 CustomData，先标准后扩展；无效 OI 不阻断标准 Bar |
| 订阅 | CtpBar 独立订阅能启动同一底层聚合；显式 client_id；标准订阅无需扩展分配 |
| Cache | 原生 Bar 按 BarType，CtpBar 按 DataType；两套原生 Cache 槽位，不改 Core、不再造 Cache |
| 指标 | Bar 订阅使用原生自动更新；仅 CtpBar 的策略手动以 bar() 喂入原生指标；历史路径同理，禁止重复更新 |
| 历史 | 本地 approved 数据上的 request_bars/request_data 是必须交付的策略消费能力，1m/1d 优先；不从 SDK 查询不存在的历史、不接入在线供应商 |
| 存储/回测 | 非空 OI schema；完整 CtpBar 可派生同源标准 Bar，不默认双份持久化；历史标准独有行仍保留；回测 exactly one 原生 Bar 驱动撮合 |
| 性能 | A/B/C/D 对照原实现、仅标准、仅 CtpBar、双订阅；零新增每 Tick 堆分配/异步工作，不重复聚合或构造 DataType；实测而非推断 |
| 边界 | 不改 Nautilus Core/ctp2rs、锁定 revision、日历/半秒/覆盖/日线最终性契约或支持范围；真实缺失如实报告 |

## 0. 执行方式与硬约束

请在现有 nautilus_ctp 仓库内工作，读 AGENTS.md、README、docs/design/ctp-bar-publication-refactoring.md §52、ctp-bar-aggregation.md、ctp-historical-market-data.md、docs/testing/data-acceptance.md、docs/architecture/nautilus-adapter-contract-study.md 以及相关实现。确认工作树与上游同步状态，保护用户未提交的修改。遵守仓库计划/授权规则；本任务不授权推送或联系任何交易/行情前置。

先执行 CB0 事实审计，再一次推进 CB1–CB5 的可执行部分；缺失真实源证据不阻止可独立验证的编码与合成测试。只在不可替代证据、依赖缺失、真实领域冲突或仓库授权门禁处停下，集中报告阻塞，不把可推导工作拆成多轮确认。

- NautilusTrader 是目标模型和消费者；CTP/Goldminer/WH6 是外部市场事实来源。
- 不修改 Nautilus Core、ctp2rs；不升级现有 Nautilus git revision；不引入第二套 DataEngine、聚合器、Cache、历史存储框架。
- `ctp`、`openctp` 互斥，公共数据类型及 codec 无 SDK 也可用。已有 no-SDK 构建保持通过。
- 保留已验收的交易日历、夜盘归下一交易日、稀疏 Bar、原生半秒归属、FIFO cutoff、超时/关闭与断线准入规则。不得修改日线最终性声明来使测试通过。
- 维持 `-D warnings`、`--locked --offline`；使用现有 allocator、无额外热路径异步请求或 sleep；不扩展支持交易所/合约范围。
- 本地离线测试、replay、合成证据优先；不连接任何真实或仿真行情/交易前置；不提交 SDK、凭据、私有原始数据。新依赖缺本地缓存时报告 BLOCKED，不擅自联网升级。
- 不自动 push。若用户允许本地 commit，按 AGENTS.md 报告 commit、`git status -sb` 及未推送 commits；否则只保留本地修改并列出 diff。
- 不凭推断声称 PASS；编译、fixture、native replay、Core 接入、实际持久化、撮合、数据源一致性是不同验收层次。

## 1. 已核实的上游事实（直接复用，不重复探索）

| 事实 | 锁定源码 |
|---|---|
| BinanceBar 是独立平铺 OHLCV + 扩展字段结构，实现 HasTsInit/CustomDataTrait；bar() 返回原生 Bar | crates/adapters/binance/src/common/bar.rs:44–236 |
| Spot/Futures 已收盘 Kline 构造一次 BinanceBar，先发 Data::Bar，再发 Data::Custom | crates/adapters/binance/src/spot/data.rs:766–782；futures/data.rs:988–1000 |
| BinanceBar 实时依赖普通 Bar 订阅启动 Kline 源；不是独立 custom subscribe 的正例 | spot/data.rs:1317–1359；futures/data.rs:1631–1734 |
| BinanceBar 历史扩展字段用 RequestCustomData/CustomDataResponse；普通请求仍返回标准 Bar | spot/data.rs:1792–1850；futures/data.rs:2508 起 |
| DataType 由类型名、metadata、独立 identifier 构造；topic 包含 identifier 且参与 Eq/Hash | crates/model/src/data/data_type.rs:329–369,584–607 |
| Rust CustomData 使用 Arc，支持 JSON 注册和 downcast | crates/model/src/data/custom.rs:281–418 |
| DataActor::subscribe_data 无 client_id 时仅注册 topic；有 client_id 才发送 DataClient 命令 | crates/common/src/actor/data_actor.rs:4832–4875 |
| 实时 DataEngine 将 CustomData 写入 Cache 再 publish；Cache add_custom_data 本身仅更新内存、按加入顺序维护有界历史 | crates/data/src/engine/dispatch.rs:270,431–440；crates/common/src/cache/mod.rs:3257–3270,8182–8197 |
| Cache 的 bars 是 BarType → 标准 Bar，custom_data 是 DataType → CustomData；分别受 bar_capacity、data_capacity 限制 | crates/common/src/cache/mod.rs:151–152,3174+,3261+,7934–7951,8169–8194 |
| 自动 Bar 指标更新在 DataActor::handle_bar / handle_bars_response；handle_data / handle_data_response 不自动更新 Bar 指标；单纯注册指标不是订阅 | crates/common/src/actor/data_actor.rs:907+,1087+,1501+,1601+,2010+,4457+ |
| request_data / request_bars 返回 UUID4；历史 CustomData 批次走 on_historical_data(&dyn Any)，终止状态走 on_data_response；payload 先于 completion 回调 | crates/common/src/actor/data_actor.rs:693–701,1345–1408,1501–1512,2958+,3209+ |
| 历史 DataResponse::Data 在 Core handle_response_payload 中不自动填充实时 CustomData Cache 或 Bar Cache；标准 Bars 走单独处理；DataRequestFailed、DataResponseEnvelope 支持显式失败/完成 | crates/data/src/engine/mod.rs:1925–1964,2168–2216；crates/common/src/messages/data/mod.rs:1071–1147,1182+ |
| Arrow 注册、schema/编解码与 Catalog roundtrip 有现成可复用 BinanceBar 用例 | crates/adapters/binance/src/arrow/bar.rs；common/bar.rs:318–末尾；data_types.rs:439–468；crates/serialization/src/arrow/custom.rs:66–110,487–517 |
| BacktestEngine 接收 CustomData，但模拟交易所跳过 Custom；Data::Bar 才调用 process_bar；一行数据先路由模拟交易所再进入 DataEngine | crates/backtest/src/engine.rs:449–465,572–610,1100–1144,1993–2045 |

上游根链接：[锁定 NautilusTrader 源码](https://github.com/nautechsystems/nautilus_trader/tree/663695d39621a249858e2e05c64b1e2035d5b803)。
关键直接链接：
- [BinanceBar 数据类型](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/binance/src/common/bar.rs)
- [BinanceBar Arrow](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/binance/src/arrow/bar.rs)
- [CustomData 机制](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/concepts/custom_data.md)
- [Adapter Developer Guide](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md)
- [BacktestEngine](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/backtest/src/engine.rs)

补充直接链接：[Binance 官方双发布/历史文档](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/integrations/binance.md#L953-L963)、[Futures 发布源码](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/adapters/binance/src/futures/data.rs#L988-L1000)、[DataActor](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/actor/data_actor.rs)、[Cache](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/cache/mod.rs)、[DataResponseEnvelope](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/common/src/messages/data/mod.rs#L1071-L1147)、[历史响应分发](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/data/src/engine/mod.rs#L2168-L2216)。

### 1.1 CTP SDK 的持仓量契约与实施前事实审计

已核对当前项目锁定的 ctp2rs revision `f5d1e3244bb1e8831742e0efbe7a707780e39261` 所附 SDK 头文件：

| SDK 事实 | 证据 |
|---|---|
| CTP 6.7.13 的 `CThostFtdcDepthMarketDataField.OpenInterest` 是固定数值成员，类型 `TThostFtdcLargeVolumeType`，底层为 double | [Struct.h:904–932](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcUserApiStruct.h#L904-L932)、[DataType.h:1214](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcUserApiDataType.h#L1214) |
| CTP 6.7.11 所附头文件同样为固定 double 成员；执行时复核 OpenCTP 实际选用的绑定 | [Struct.h:930](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.11/v6.7.11_20250617_api_traderapi_se_linux64/ThostFtdcUserApiStruct.h#L930)、[DataType.h:1206](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.11/v6.7.11_20250617_api_traderapi_se_linux64/ThostFtdcUserApiDataType.h#L1206) |
| SHFE 行情发布协议定义 double 通用无效值为 DBL_MAX，并将 OpenInterest 定义为当前市场持仓量 | [上期所行情发布协议 p.9](https://www.shfe.com.cn/upload/20190220/1550653663710.pdf#page=9)、[p.20](https://www.shfe.com.cn/upload/20190220/1550653663710.pdf#page=20) |

**证据边界**：SDK 固定数值成员说明行情结构中该字段存在，不证明所有交易所、合约、阶段、异常帧中的 OI 都有效。SHFE 交易所行情协议不能直接视为 CTP SDK 对 OpenInterest 专属的无效值契约。当前未找到足以证明 OI 永远有效的 SDK 明文保证，也没有在本任务中实测 OI 无效值确实发生。不能因 double 或通用哨兵说明就将公共 CtpBar 设为可选字段。

**领域裁决**：CtpBar 表达完整 OHLCVI（OHLCV + Open Interest），公共持仓量为 `Quantity`，必须有效；原始 CtpTick/归一化/窗口中间态可继续表达缺失。真实的 0 是合法持仓量。最终候选 OI 无效时不能构造 CtpBar，也不能篡改合法标准 Bar。此为实施目标与明确的容错契约，不是断言外部源永远有合法值。

**CB0 事实审计（CB1–CB5 前置，离线，不连接前置）**：
- 复核实际 Cargo.lock、SDK headers/bindings、capture/record 序列化与现有 finite 转换。列出可访问的本地原始 CTP/OpenCTP 记录和已有 replay 样本；区分 native、SimNow、TTS、历史供应商记录以及实际 SDK family/version。
- 对有原始证据的 SHFE、DCE、CZCE、INE、CFFEX、GFEX，按交易所/合约/交易日/时段（竞价、连续、休市及收盘等）统计总帧、合法整数手数、真实 0、DBL_MAX/已知哨兵、其他非有限值、负数、小数、超范围、字段缺失等。未知口径单列，不把归一化后的 None 当作已证实的特定原始值。记录输入路径、时间覆盖、样本数与可复跑命令；缺少样本的市场明确 DEFERRED。
- 分别报告全部原始帧、被既有 Bar 规则接纳的观察及可正常生成标准 OHLCV 的 1m/1d 窗口；重点统计最终观察 OI 不合法/缺失而导致 CtpBar 不可发布的窗口、原因和源证据。不要只审计过滤后的正常帧。与已有 GM/WH6 真实 Bar 的 OI 字段、单位和缺失性对照，覆盖和一致性独立记录（详见 CB5）。
- 未获得充分实证之前不得宣称所有支持合约的 OI 恒有效；可继续实施强类型与确定性非法输入测试，但真实源完整 OHLCVI 验收不得标 PASS。若实际证据显示生产支持范围内存在常态缺失、非整数有效 OI 或单位冲突，应报告影响与原始证据，暂停相关数据完整性验收并提交用户裁决；不得自行改回公共 `Option<Quantity>`、扩大支持范围或猜测换算规则。

## 2. CB1：公共数据类型、所有权与身份

目标：定义 SDK 无关的原生 Rust CtpBar，参考 BinanceBar 的领域表达，但仅扩展持仓量。公开于现有 `src/market_data.rs` 模块，与 CtpTick 同层；如果现有文件规模确需拆分，保留 `nautilus_ctp::market_data::CtpBar` 公共路径。不要添加不必要的 CtpBarManager、BarExtension trait 等层次。

目标形状（示意代码，以锁定类型签名实现）：

```rust
pub struct CtpBar {
    pub bar_type: BarType,
    pub open: Price,
    pub high: Price,
    pub low: Price,
    pub close: Price,
    pub volume: Quantity,
    pub open_interest: Quantity,
    pub ts_event: UnixNanos,
    pub ts_init: UnixNanos,
}
```

- 提供从一个经过校验的 Bar 和有效的 Quantity 构造 CtpBar 的方法；拒绝不满足 OI 契约的外部输入，不接受可选 OI、不为缺失 OI 实现默认零值；`bar(&self) -> Bar` 无损投影标准 Bar。公共结构与 BinanceBar 同样平铺；不可因为另建 Bar 结构而重复聚合。
- 实现 HasTsInit、CustomDataTrait、Clone、Debug、PartialEq、Serialize、Deserialize。type_name/type_name_static 恒为 "CtpBar"，通过 as_any downcast，CustomDataTrait 的时间与结构字段一致。
- JSON `from_json` 参考 BinanceBar 的 `serde_json::to_string` → `from_str` 路径：锁定版 Price/Quantity 可能需要借用字符串反序列化，不能盲目改成 `from_value`。
- 对涉及外部载入的 payload 验证 Bar 的价格/数量/时间契约及 OI 非负、整数手、正确精度和范围；JSON 中 open_interest 缺失或为 null 必须拒绝，而合法 0 精确往返；不要依赖 panic 作为输入检验。不要为了这些规则改变现有 Bar 的时间/价格语义。
- CtpBar::data_type(bar_type) 是唯一 canonical 工厂。使用完整 Nautilus BarType 字符串与 bar_type.instrument_id()：
  - type_name = "CtpBar"
  - metadata = {"bar_type": "<完整 BarType>", "instrument_id": "<完整 InstrumentId>"}
  - identifier = Some(bar_type.to_string())，独立于 metadata；禁止写进 metadata 的保留 key identifier。
- 实现解析时拒绝未知类型、缺失/错误 bar_type、instrument_id 不匹配、identifier 不匹配、非 CTP 配置合约或不支持 BarType。使用已有 period/bar_calendar 等门禁。Rust 调用统一使用 canonical helper，避免 topic 等价性随意变化。
- 实盘和 CtpReplayDataClient 初始化时注册 JSON 类型，参考已有 CtpTick 注册；单独的历史/离线读者也必须能通过公开入口或 Nautilus 注册 API 注册 CtpBar，不依赖实例化 SDK DataClient。
- 不引入 Python/PyO3 支持；目前 Capitus Rust 优先。

验收：不带 SDK 的 CtpBar/JSON 单测；精确 OHLCV、OI 的合法 0/正整数值（缺失/null、非法值拒绝）及 ts_event、ts_init；JSON envelope 重建 DataType 与原对象严格一致；错误类型、跨合约、跨周期错误不能串流。

## 3. CB2：持仓量原生事实与聚合

### 现有链路和改动点

```text
CTP DepthMarketData.OpenInterest
  -> ctp_api/md/callback.rs (现有 finite)
  -> RawMarketData.open_interest / CtpTick.open_interest (已有 Option<f64>)
  -> MarketSnapshot (src/data.rs, 当前缺失)
  -> BarObservation (src/data/bar_observation.rs, 当前缺失)
  -> BarSeries / Ohlcv (src/data/bars.rs, 当前缺失)
  -> 单个内部聚合结果（有效标准 Bar + 可选的已校验末 OI）
  -> 有任意 Bar/CtpBar 需求：发布有效标准 Data::Bar（始终先发）
  -> 有 CtpBar 需求且末 OI 有效：构造并发布 Data::Custom(CtpBar)
```

原始 CtpTick 的契约保持不变：有限的 SDK 哨兵值按旧规则原样保留；非有限值按旧规则表示缺失。只有面向领域数据的 OI 投影需要额外验证。不要替换原始值或修改 SDK capture。

### 3.1 OI 的类型与语义

- 当前 CTP 合约校验（src/common/parse.rs:198–220）要求 size_precision=0、size_increment=1、lot_size=1。CtpBar.open_interest 使用必填 `Quantity`（precision=0），数量单位保持被证实的原始手数口径；Option 只属于原始事实或内部候选状态。
- 只有源值有限、非负、可精确表示的整数手数，并且满足 Quantity 可表示范围时才可进入内部 Some。真实 0 保留 Some(0)，负数、小数、NaN、±Inf、有限哨兵、溢出等应成为 None；不得舍入、饱和截断或填零。Quantity::from_decimal_dp 本身可能舍入，转换前必须判定精确性。严谨处理 f64 与整数边界，不能依赖 saturating float-to-int cast；可用现有 sdk_decimal 辅助，但不要引入字符串转换或堆分配。
- 内部状态可用 Option<u64> 保存经过验证的整数手数，在收线时转 Quantity；也可直接使用 Option<Quantity>，以正确性、热路径实测和现有代码风格选择。不能因未经证明的某交易所双边/单边口径进行 /2、*2 或乘合约乘数。原始与供应商 OI 口径按合约/市场/交易日分别实证。
- OI 是市场存量，不是成交量，不是账户持仓、自身可平量、昨仓或净仓。不要求单调，不由累计成交量逆推。仅更新最后一个符合现有窗口输入与准入规则的 OI。
- **缺失策略**：LAST 指窗口内最后一次被该聚合接受的观察（含合法的 NoTrade）；如果最后一次观察的 OI 无效，内部末 OI 为 None，而非回退到更早的有效值。中间无效、随后有效可恢复。末 OI 缺失时，若原有 OHLCV/覆盖门禁通过且有任意标准或扩展订阅，则仍发标准 Bar；不发 CtpBar，并记录对应 BarType/窗口、原因、缺失计数及可追溯证据。禁止用 0、前值、后一窗口或其他来源静默填充。缺失 OI 本身不丢弃有效标准 Bar、不触发 counter rebase、不修改 OHLCV、不删除原始快照。诊断沿用轻量有界计数/现有记录机制，不新增每 tick 日志或堆分配；扩展订阅缺口必须可辨识。
- Bar 存在性由原有 OHLCV + 覆盖规则决定；无成交 window 不因 OI 改变而创建，这保持 WH6 稀疏语义。禁止新增零成交占位 Bar。
- 未纳入交易窗口的盘后/非交易阶段观察不会仅因 OI 更新而改写已收线 Bar；每日终值另行研究。

### 3.2 归一化、窗口状态与发布

1. 在 MarketSnapshot::from_raw 传入是否存在 Bar 聚合的需求（或沿用已有明确的数据需求表达），从 RawMarketData.open_interest 做 OI 校验，避免额外 raw clone。没有 Bar 需求时无 OI 聚合工作。存在普通 Bar 聚合但无扩展订阅时，也建议以轻量、无分配方式维护 OI，以免第二输出中途加入后欠缺已运行窗口的最后观察；仅在确有 CustomData 输出需求时构造包装。
2. 在 BarObservationState 构造符合现有 phase/time/counter 条件的 BarObservation 时附加 OI。不要引入另一个时间/累计计数器，不要改变 BarActivity 的 Rebase/NoTrade/Trade/Unallocated 语义。
3. BarSeries::ingest_window 在现有 late/retired、missing_start、lost_coverage、overflow 等校验通过后更新当前窗口。注意 Ohlcv::add_trade 首笔交易可能重建 Ohlcv；应在交易价量更新成功后写入该次观察的 OI，防止重置丢字段。
4. 已经建立且完整的窗口收到合法 NoTrade 时更新 OI，不改 OHLCV；NoTrade 一个空窗口时仍不创建 Bar。先前窗口在新窗口观察进来后只可按自身证据收线，不能被新窗口 OI 污染。保留 OI 在每个 pending window 上，而非 instrument 全局最后值。
5. 半秒普通边界、准确阶段收盘、竞价 carry-in、跨休市、夜盘交易日、时间戳回退、late/retired、断线重连、溢出等沿用既有 Bar 窗口归属及准入。现有 :59.500 特例按计划的具体规则，而不是所有最后 500ms 无条件平移。
6. `BarSeries::close_at` 最终仍由 Nautilus Bar::new_checked 验证标准部分，只构造一次聚合结果（建议 `Result<Option<(Bar, Option<Quantity>)>>` 或一个最小内部结果；外层 Option 沿用窗口存在性，内层 Option 仅表示末 OI 的候选有效性），`ts_event=end`、`ts_init=now` 不变；不是拿最后 OI 时间替代 Bar 时间。标准结果独立于末 OI；任意聚合需求下发布合格标准 Bar，有扩展需求且末 OI 有效才构造 CtpBar。diagnostics.published_quantity 保持既有逻辑窗口的 OHLCV 计量契约，不因双输出重复计量；分别诊断标准/扩展实际发布与扩展 OI 缺口，不能因标准已发布就把末 OI 无效的窗口计作扩展成功。不要给每 tick 增加虚函数或 Arc。
7. 现有测试使用 close()/close_at() 的结果时适配真实新返回类型或 test-only helper；保留原有全部断言和 golden，不降低已有覆盖判断。

### 3.3 多周期

- 用户以 1m 与 1d 作为基础周期；现有普通 Bar 对其他已支持周期的能力不得被本项破坏。CtpBar 可共享现有 supported period 门禁，不新增支持范围。优先验收 1m 和 1d。由 1m 派生高周期的标准算法：FIRST/MAX/MIN/LAST/SUM + OI LAST；按既有日历/稀疏覆盖确定实际末子 Bar，必须从其有效 CtpBar 取 OI。如果该末子窗口仅有标准 Bar 而无合格 CtpBar，则父周期末 OI 未知，只能在标准聚合门禁允许时输出标准 Bar，不发父 CtpBar；禁止从较早一根可用 CtpBar 取值或仅凭扩展流缺行推断无成交。
- 不在本阶段强行把现有高周期直接 Tick 聚合重写为 1m 级联。稀疏分钟不输出 Bar，因此若空窗中 OI 确实发生变化，直接 Tick 父周期末 OI 可能与最后已输出子 Bar OI 不同。必须把这个边界做成反例/诊断，不声称普遍等价，不凭空引入 OI-only 流来补。
- 1d 是独立基础数据，不保证从分钟成交量/末 OI 就能还原交易所盘后终值。既有 B4 NOT_ESTABLISHED / B6 覆盖门禁保持不变；DCE 盘后实测反例必须保留。

## 4. CB3：双输出订阅与统一 Live/Replay

### 4.1 机制

当前 Subscriptions.bars 按 BarType 管理 BarSubscription {period, instance}，InstrumentData.bars 管理每 period 的 BarSeries，admitted_after 用原生 Instant 或 replay 序号隔离源接收。CtpTick 已实现 CustomData 订阅。保持这个所有权体系。

实现一个共享 series 的两类逻辑订阅需求，推荐的最小表达是 steady aggregate instance/generation + standard/custom 需求标记；标准输出不是仅由标准订阅开关控制，而是 standard || custom；扩展输出受 custom 与末 OI 有效性控制；命名依实际现有风格，勿提前抽象出通用订阅框架。一个 BarType 只有一个聚合器、一套诊断、一个关闭 deadline。DataType 只在扩展订阅建立或配置时构造/缓存，不在每个 Tick 或每个 Bar 格式化。

以下矩阵以原有标准 OHLCV/覆盖门禁通过的窗口为前提；OI 缺失不会阻止标准输出。

| 标准订阅 | 扩展订阅 | Data::Bar | Data::Custom(CtpBar) | Series |
|---|---|---|---|---|
| 无 | 无 | 否 | 否 | 0 |
| 有 | 无 | 是 | 否 | 1 |
| 无 | 有 | 是 | 仅末 OI 有效时 | 1 |
| 有 | 有 | 是 | 仅末 OI 有效时 | 1 |

- DataClient::subscribe / unsubscribe 对 CtpTick 的行为保持不变；CtpBar 使用 canonical DataType，解析 BarType，走与 subscribe_bars 相同的配置合约、calendar、period、staging、有效生命周期校验。CtpBar 独立订阅即可激活原生市场数据（此项与 Binance 不同）。Binance 原版只通过标准 Bar 订阅启动 Kline，且无条件双发；本项目保留独立扩展启动能力，同时只在扩展订阅存在时构造和发布 CtpBar。
- Aggregate 的 0→1 输出需求创建新的 instance，原有首次帧基线与 auction/rebase 限制不变。1→2 或 2→1 只改变输出需求，不重新创建 series、不重置 observer/volume 累计、不重复 Native subscribe、不影响另一个输出的 pending 窗口。最后一个输出取消才销毁 series，并遵循现有 retired diagnostics 和 native reference intent。
- **第二种输出的中途加入语义（实现裁决）**：它附着的是已经合法运行的同一条聚合流，而不是另开一份独立的行情历史。生效后允许接收该流后续新收线的完整 Bar，即使同一窗口的一部分来自已有系列在加入前的合法观察；不重放此前已发布的 Bar、不为新订阅回补不存在的原生观察、不重新采集或改变已运行聚合的量价。没有前存合法 series 的首次订阅仍严格遵守原准入。这样不需要两套 per-view continuity state，也不产生重复聚合。如果现有文档/消费者明确要求每一逻辑输出都从其自身时点严格重建覆盖，不能静默违反：优先实现有界的独立输出 eligibility（只过滤发布，不另建 OHLCV），并用测试证明；如无法同时满足这两个契约，应明确报告设计冲突而不是重置另一流。
- 取消/重复订阅/重新订阅、disconnect/reconnect、stop/reset 均需通过现有源接收 admission fence；已复制但在新 adoption 后入队的旧帧不得为首次新 aggregate 随意导入历史。
- 只要共享 series 有订阅需求，合格标准 Bar 都发布一次（包括 custom-only）。两个输出均合格时固定顺序先 Data::Bar 后 Data::Custom，完全相同 BarType、OHLCV、ts_event、ts_init；仅扩展需求且末 OI 缺失时仍发合格标准 Bar，不制造扩展事件，保留诊断；标准发布进入 Core 消息总线和 Cache 不代表未订阅标准 topic 的 actor 会收到 on_bar；使用 `CustomData::new(Arc::new(ctp_bar), canonical_type)`，避免普通订阅构造 Arc。事件不同步成功不得声称原子事务；closed receiver 按现有 publish Result<bool> 退出，不重试伪造。
- 独立扩展订阅在 live 与 replay 都应有效。CtpReplayDataClient 的 subscription state、change、set_bars、retired diagnostics 和 CtpReplayFeed 复用同一实现，不复制 CtpBar 聚合算法。ReplayDriver::publish 复用现有 DataEngine 路径，不擅自扩大撮合职责。

### 4.2 真实 Core 接入验证

用 Nautilus DataActor/DataEngine 路径实际执行：
- actor.subscribe_bars 与 actor.subscribe_data(CtpBar::data_type(...), Some(CTP client_id), ...)；
- on_bar 与 on_data 分别接收，on_data downcast 成 CtpBar；
- 真实 Cache 契约：`cache.bar(&bar_type)` / `cache.bars(&bar_type)` 只读标准 Bar（bar_capacity）；`cache.custom_data(&CtpBar::data_type(bar_type))` / `custom_data_history` 只读扩展（data_capacity），通过 downcast 获得 OI。实时扩展历史按插入顺序最新优先，不保证按时间排序；Cache 是内存历史，不能代替 durable Catalog。断言不同合约/周期不串流、容量限制、消费顺序/次数与发布一致。
- 对三种非空订阅组合用真实 DataEngine/Actor 断言：标准-only 新增标准缓存，无扩展缓存写入；custom-only 新增标准缓存及有效扩展缓存，但仅订阅 custom topic 的 actor 不自动收到 on_bar；双订阅两种回调各一次。末 OI 无效时三种组合均保留标准市场数据/cache，扩展缺口明确；不能因另有其他 actor 的订阅或已有缓存而错误判断增量。
- 指标：以至少一个原生支持 Bar 的指标（如 EMA）验证标准 on_bar 自动更新和标准历史响应自动预热；仅订阅 CtpBar 的 actor 即使已注册 Bar 指标也不会自动更新，必须在 on_data/on_historical_data 中以 bar() 投影手动调用指标 handle_bar。若同时订阅并注册自动更新，扩展回调不得再次更新同一指标。以相同时间序列比较指标计数/状态/结果，证明无重复更新；不修改指标框架或 Core。对不支持 handle_bar 的指标仍按其原生数据类型契约使用。
- 策略优先推荐仅订阅 CtpBar、以同一领域处理路径手动更新指标和结构计算（实时交易前先完成历史预热）；需要原生自动更新时订阅标准 Bar。禁止要求策略通过两个事件查找拼接才能获得 OI。
- 至少一个真实 Core 集成测试，不只 Mock publish vector。

### 4.3 提供可运行的 Rust 策略消费示例

复用 examples/node_data_tester.rs 或 tests/core-consumers 下真实 actor 基座，代码至少覆盖下列调用契约（下方是方法体示意，字段和 helper 以可编译例子为准）：

```rust
// on_start: 单一 CtpBar 订阅，必须显式指定 CTP client_id
self.subscribe_data(CtpBar::data_type(bar_type), Some(client_id), None);

// on_data(&CustomData)
if let Some(bar) = data.data.as_any().downcast_ref::<CtpBar>() {
    // 唯一策略行情入口，保存/使用 bar.open_interest
    // 对支持 Bar 的原生指标：indicator.handle_bar(&bar.bar());
}

// on_stop: 取消同一 canonical DataType 的订阅
self.unsubscribe_data(CtpBar::data_type(bar_type), Some(client_id), None);
```

标准自动指标路径使用 subscribe_bars + register_indicator_for_bars + on_bar，扩展 on_data 仅作 OI 消费，不重复更新已注册指标。使用 `client_id=None` 的自定义订阅只是 topic 监听，并非本设计中的独立行情源订阅。

示例还必须覆盖 §5.2 的 request_data、request_bars、on_historical_data、on_historical_bars、on_data_response（至少选择一种完整 CtpBar 预热路径，以及标准请求/自动指标路径的独立测试）；给出真实可运行命令。不要用看似完整但没编译过的示例替换验收。

## 5. CB4：历史数据、JSON、Arrow/Parquet、回测

### 5.1 JSON 和 Arrow 持久化

- CtpBar 的 JSON envelope 用 Nautilus JSON 注册表保存/恢复；在独立 reader 进程先注册类型，再读写往返。不得将标准 Bar codec 当成能自动恢复 OI，也不把内存 Cache 当作持久化。
- 参考 BinanceBar 实现 ArrowSchemaProvider、EncodeToRecordBatch、DecodeDataFromRecordBatch，并使用 Nautilus 的原生固定精度/时间类型 helper。Parquet schema 在已验证标准价格数量精度及 metadata 上增加非空（nullable=false）open_interest 列，编码采用锁定版 Quantity 固定精度契约；保存完整 canonical DataType（metadata + identifier），不靠仅 type_name 的默认 wrapper 恢复。解码时拒绝缺列、实际 null、非法 OI 或不兼容 schema（包括旧可空 schema，若需迁移须显式校验/转换）；真实零精确往返。不得以空值行或填零表示缺失窗口；跨合约/周期/精度混批不得静默错解。
- 验证实际官方 ParquetDataCatalog write_custom_data_batch / query_custom_data_dynamic；路径按完整 BarType，两个不同 BarType 的同名 CtpBar 分区不碰撞。验证 JSON、native Arrow 和 Catalog 分别严格 equality、字段精度、时间以及身份恢复，而不只测试 encode。存储一份完整 CtpBar 后可以无损派生标准 Bar，不默认要求双份持久化。若现有标准 Bar 历史仍独立存在，回测加载层明确去重/选择。标准历史可以比完整 OHLCVI 历史更广；保持合法标准 Bar 与可追溯的扩展缺口，匹配到真实 CtpBar 时才形成配对，不为标准独有行合成虚假 CtpBar。
- 当前 main Cargo.lock 已核查未包含 arrow、nautilus-serialization、nautilus-persistence 包。实现需要新增依赖，**不得把尚未引入的库当已可离线编译**。可在当前 Nautilus revision 上添加可选 arrow feature（若本地 provider 使用 Catalog 则将同 revision persistence 作为该 feature/历史 feature 的可选生产依赖；仅用于测试时使用 dev 依赖）；核对上游 workspace Arrow 版本与精度 features，保持 SDK 无关，不默认增加重依赖；不得更改既有 git revision、随意升级 lock 中无关包或手工编辑 lock。仅为新增声明 offline 解决 lock（若需要更新锁文件，执行一次实际目标的 `cargo check --offline --no-default-features --features arrow`，让 Cargo 解析并审查全部 lock diff，禁止整体刷新 lock；如实际 feature 名不同，用实际名称）；之后所有验收测试用 --locked --offline。缺缓存/解析不可用时记录准确缺失包、所需版本与 BLOCKED，CB1–CB3 与已具备依赖的验证继续完成，不跳过后伪称 CB4 完成。

### 5.2 历史请求与策略预热（必做，不再作为可选后续项）

BinanceBar 历史请求复用了有真实历史 Kline 请求 API 的 Binance provider。CTP SDK 没有同等历史 Bar 请求；基准版本 CtpDataClient/CtpReplayDataClient 尚无 request_bars/request_data 的实现。最终目标必须经 Nautilus 原生请求链取得已验收的本地 1m/1d 历史，不只交付 codec/直接文件读取。

**本地历史 provider 与边界**：
- 先审查实际 checkout 的历史数据模块、已有配置、Catalog、回放加载设施和覆盖证据。有合格 provider 就复用；没有时在本任务实施最小只读本地 provider，通过同 revision Nautilus Catalog 或已有 approved 本地读取入口查询。复用同一数据访问逻辑服务 Live/Replay，不再造数据库、通用存储框架、在线采集或 Python bridge。配置采用现有风格/可选 feature，生产默认行为不自动读取未配置目录，不默认增加重依赖。若必须依赖 CB4 的 Arrow/Catalog feature，明确启用该 feature 的提供历史的条件；无 feature/无配置应按原生错误契约完成失败。缺必要本地依赖上报 BLOCKED，仍继续无依赖的其余阶段。
- 历史源首选由已验收原生采集/replay 产生的完整 OHLCVI，合格 GM/WH6 产物可以作为独立 approved 历史输入；绝不把未验收供应商数据、诊断候选、假 Tick 或研究输出不经验证标为生产历史。用合成受控 fixture 验证查询机制，不声称生产覆盖已就绪。首次上线使用真实用户数据仍需实际源验收。
- `DataClient::request_data(RequestCustomData)` 按 canonical CtpBar DataType 解析/验证合约、周期、支持门禁、查询覆盖；返回 `DataResponse::Data(CustomDataResponse)`，payload 为 `Vec<CustomData>`，每项的 DataType、BarType、对象 OI、时间和精度正确。标准 `request_bars(RequestBars)` 返回原生 BarsResponse，利用同一已验收历史，必要时从 CtpBar 投影，也保留 approved 标准独有行；对重合行严格验证身份/字段、冲突失败，不重复 Bar。标准请求允许更宽的已验收 OHLCV 覆盖，但不能掩盖 CtpBar 缺行。按实际锁定 Core 对 multi-BarType/请求分拆能力处理或明确失败；不得只取第一项并报成功。
- 保留 request_id → correlation_id、client_id/venue、原 DataType、start/end/limit、params；复核锁定 Core 的 start/end 类型、时间边界（含 ts_init 与 ts_event）、限量和裁剪规则及实际调用，不能自行偷换时间口径。明确指定区间内的排序、去重、闭合窗口查询、只给 end/limit 的最近 N 根收盘记录、给定 start/end 的范围查询与 limit 的确定行为；验证真实 Core 去重/分拆及时钟约束，不使用 sleep 等待。历史可见性以已闭合且截至请求/回测虚拟时钟真实可见为门禁，禁止未收盘/未来数据、用下载时刻篡改事件时间、任意填补历史或返回虚假完整性。
- **覆盖与请求完成**：以已有日历、交易日/时段、独立覆盖证据、数据源完整性/资格判定 sparse 空窗和缺数据；没有证据不能仅因 Catalog 无行就判断无成交。缺完整 OI 的已观察标准窗口是扩展缺口，不能用合法零/前值补齐或让请求正常完成掩盖缺口。对于已证明无成交的合法范围，可返回明确的空成功；对于未覆盖、请求超范围、坏 schema/错误 identity、缺配置、读取失败或部分数据，使用锁定版原生错误/终止机制（DataRequestFailed 或 DataResponseEnvelope 带 failure_reason/partial payload 的适用路径），确保 pending request 清理且保留原 correlation_id。不得只 log 错误后挂起请求。若 Core 查询参数处理限制相关功能，在实际集成测试明确举证，而非修改 Core。
- 历史读路径不能阻塞行情热路径；复用现有任务/运行时和消息发送错误处理（若 I/O 需要 blocking pool，用现有机制，在请求边界而非每 Tick/Bar 调度）；有界读取、limit 与结果分批策略按实际 Catalog API 实现，不无界扫描全库或复制数据。只读请求不得隐式触发覆盖/历史回补或网络请求。

**锁定 DataActor 签名与策略契约**（示意，以编译测试为准）：

```rust
// 历史 CtpBar；cutoff: jiff::Timestamp，必须已可见且不包含未来窗口
let request_id = self.request_data(
    CtpBar::data_type(bar_type),
    client_id,                // 非 Option
    start,                    // Option<Timestamp>
    Some(cutoff),
    std::num::NonZeroUsize::new(500),
    None,
)?;

// 标准路径（两条路径分别测试，实际策略选其需要的路径）
let bars_request_id = self.request_bars(
    bar_type, start, Some(cutoff),
    std::num::NonZeroUsize::new(500),
    Some(client_id), None,
)?;
```

- `on_historical_data(&dyn Any)` downcast 为 `Vec<CustomData>` 批次，再逐项 downcast CtpBar；走同一结构/指标计算函数，只做预热，不下单。收到 payload 不是请求成功：`on_data_response(&DataResponseEnvelope)` 对应 request_id，检查 completed()/failure_reason() 并完成实际覆盖、数量、完整性、必要指标 initialized 检查；失败即保留未 Ready，避免部分成功悄悄进入交易。标准历史则通过 on_historical_bars 并已触发其自动指标处理，不能手动再喂一遍。
- **已确认的 Cache 限制**：锁定 Core 的历史 DataResponse::Data 分发不调用实时 handle_custom_data，也不构造标准 Bar；历史 CtpBar 不自动填充两种实时 Cache 或自动更新 Bar 指标。预热应直接消费历史批次并维护策略必要状态；不得为填 Cache 把历史结果重新发布为实时 Data（会触发策略、撮合、排序和重复指标问题）。标准历史响应沿 Core 的标准历史处理路径；明确验证当前保存/排序行为，不自行旁路写 Core。
- 在示例中先建立实时订阅并定义历史截止/去重边界，缓存预热期间的实时事件（有界，溢出失败/诊断），发起历史请求，等待所有需要的完成响应并验证覆盖（异步事件驱动、无 sleep）。按完整 BarType+窗口标识和已确认时间排序规则将历史与缓冲实时合并去重；冲突、缺口或源截止不能衔接时不进入 Ready；策略应从最后已预热窗口连续接续，只更新一次指标，不发历史交易指令。仅扩展输出缺口不能解释为无成交；标准流仍可用，影响依赖 OI 的策略 Ready/coverage。若只有 CtpBar topic 的策略无法判别扩展缺行究竟是稀疏还是缺失，使用现有覆盖/诊断证据或标准流辅助确认；不得承诺仅依靠 CtpBar 事件本身识别全部实时缺口，不强制增加 OI-only 事件。
- 1m、1d 两种基础周期分别请求/验收；高周期以策略分钟合成为主，遵守 §3.3 与既有日线覆盖；不扩大生产支持范围。

**历史接入验收**：真实 DataActor → DataEngine → CtpDataClient/CtpReplayDataClient → approved 本地 provider → Core → 类型化回调/终止回调。至少验证受控本地 Catalog/已批准 fixture 查询 1m/1d、时间范围/limit/最近 N、两个 DataType 不串流、标准投影与真实 CtpBar、单条/批次/已证实空窗、缺失 OI/坏输入/无配置/未覆盖/部分读取失败、错误终止、取消/stop 行为、无未来可见性、历史/实时接缝与原生指标预热一致性。无实际本地证据的生产覆盖明确 DEFERRED；未实现或未通过 Core 历史请求闭环则 CB4 未完成，不得仅凭 codec 标 PASS。

### 5.3 BacktestEngine 撮合（不可遗漏）

锁定版 BacktestEngine::route_data_to_exchange 对 DataRef::Custom 直接 return，标准 DataRef::Bar 才 process_bar。因此历史 CtpBar 若用于 Bar 驱动的回测：
- 加载/转换边界从同一 CtpBar 派生 exactly one 标准 Bar，并准备 CustomData；若已有同一逻辑窗口的标准 Bar，严格核对字段/身份并去重，标准独有窗口继续使用标准 Bar（不造扩展事件）；不得将自定义 Bar 当作第二份可撮合行情，避免重复撮合。
- 确保完整数据进入 BacktestEngine 的市场数据迭代器（不是仅调用 DataEngine process_data）。本阶段提供最小可复用转换/示例，根据已有 loader 的职责判断放置位置，不在 Adapter 中复制 Core 的交易所撮合流程。
- 双数据采用同一 ts_init，标准 Bar 先、CtpBar 后作为目标顺序。上游 add_data 的 sort_by_key 是按 ts_init，跨流合并在同时间戳的顺序仍需实际验证；同时间戳不是事务。模拟撮合以原生 Bar 驱动，并证实策略 CustomData 实际收到。
- 用真实 BacktestEngine 离线合成案例证明：仅 CustomData 不提供 Bar 撮合输入；配对后确实可见标准市场更新/模拟订单撮合、CustomData 回调、二者字段一致、不会双重撮合，并验证 cutoff 及 ts_init 防止未来数据提前可见。如需既有 examples/test probe，优先 tests/core-consumers 的现有可选 session-backtest 设施或等价最小集成测试；不新增生产 backtest 依赖。
- **独立发现，需验证而非假设**：当前 src/data/replay/driver.rs:142–160 直接将生成 Data 送 DataEngine；BacktestEngine 的迭代器先 route_data_to_exchange 再 process_data_ref。现有 Tick replay 派生的 Bar 可能绕过本应发生的撮合路由。先查现有 test fixtures 的真实路径、记录验证结果；如确实不进入撮合，清楚记录这个已有体系的限制，并提出通过 Core 已有公共机制接入的最小方案。不要把 CtpBar 功能范围扩大成未经批准的整个回测重构。

## 6. CB5：真实数据验证与对照工具

- 研究/验收源码：tools/goldminer/history_bars.py 当前 ohlcv() 和 FIELDS 只比较 OHLCV；tools/goldminer/goldminer_tool.py 的 Tick 转换已观察 cum_position；tools/wh6/wh6.py 的 COLUMNS 已包含 open_interest。先检查真实历史 GM 1m/1d 行的字段名与单位，不自行把 Tick 的 cum_position 字段名套到 Bar。
- 增量扩展现有对照工具，不建立第二套工具：按合约、实际 Bar 窗口、交易日与原始标签对齐，独立比较 OHLCV 和 OI；区分源缺失值、不可比较、合法 0、精度/单位不一致、时间归属未证实；禁止按 OI 匹配倒推半秒修正、挑选口径、填补缺值，禁止用匹配率声明覆盖完整。
- 利用用户已有本地 rb2701 样本与 WH6/Goldminer 导出；不重新连接前置/下载新数据。要求 1m 和日线分别报告 total、matched、different、missing/uncomparable、明确每个差异的 source label / window / native OI / reference OI。完整覆盖与值一致分开。
- 完成并报告 §1.1 CB0 的真实 OI 审计及其对最终可发布 CtpBar 的影响；至少加入多市场样本（SHFE、DCE、CZCE、INE、CFFEX、GFEX 中存在实际可用记录者）做源字段、单位、缺失性审计；不能把未知交易所聚合支持扩大为 PASS。当前 Bar 原生能力 gate 仍是 SHFE RB/HC/BU；不能把 GM/WH6 某合约的数据对比当生产支持证据。
- 当前证据：docs/design/ctp-bar-aggregation.md 的 2026-12-17 B4 数据，DCE m2701/y2709 在首条有效收盘/结算价之后 OI 仍变化；RB2701 与 GM 同日样本末帧 OI 一致，但不证明通用日线最终性；相应原生日线最终性/覆盖仍未关闭。
- 如果某数据源、日期、合约或分钟没有可核验原文件，标记 DEFERRED 并给出确切本机采证/复跑命令或输入文件要求，禁止把 synthetic test 或仓库文档里的过去样本统计当新验收结果。

## 7. 验收矩阵（新增测试与全部原有回归）

| 编号 | 测试场景 | 必须断言 |
|---|---|---|
| CB00 | SDK/真实源事实审计 | 复核锁定 SDK 与原始记录，报告逐市场/时段 OI 有效性、末值缺口和未覆盖样本；不以字段存在证明值有效 |
| CB01 | SDK 无关类型/API | 可编译、强类型 Quantity 必填、JSON 注册/独立进程回读、缺失/null 拒绝、合法零、canonical identity、精确时间与 OHLCV |
| CB02 | OI 合法值与非法输入边界 | 上升/下降/不变/真实零；None、NaN、Inf、负数、小数、有限哨兵、溢出；不舍入/不造值 |
| CB03 | Trade/NoTrade 窗口末值 | OI LAST；在已有窗口无成交的快照更新 OI 但 OHLCV 保持；最后内部 None 不回填、不发 CtpBar、标准 Bar 不受影响；中间 None 后有效可恢复 |
| CB04 | 无成交/稀疏与新窗口 | 不制造空窗 Bar；不把下一窗口 OI 写入前窗；跨 pending FIFO 不串值 |
| CB05 | 现有边界与故障 | :59.500、普通/实际 phase close、竞价及复市、跨午夜营业日、未覆盖窗口、迟到/退役、断线重连、覆盖失败/溢出；既有结果逐字段不变 |
| CB06 | 订阅状态矩阵 | 四种需求、两种加入/退出顺序、重复命令、不同 actor 共用同一 BarType 订阅与独立退订（遵照实际 Core 引用/路由契约）、共享 series identity/原生订阅、最后退订、post-adoption 与旧 FIFO 隔离、无意外重置 |
| CB07 | 双输出 | standard-only 仅标准；custom-only 和双订阅合格时各发一个标准和一个扩展；同源 OHLCV/BarType/ts_event/ts_init 完全相等，计量一次、顺序固定；末 OI 无效三种组合均保留标准 Bar、不发扩展；诊断扩展缺口；receiver close 语义不变 |
| CB08 | 实盘/Replay 模式 | 同样输入、准入及 cutoff 下得到等价输出；计数和 OI 不分叉；stop/reset/restart 语义 |
| CB09 | Core 消费/指标 | 真实 DataActor/DataEngine、on_bar/on_data 与 downcast、两类 Cache 的身份/容量及 custom-only 标准缓存、三种订阅组合；仅 CtpBar 手动指标与标准自动路径一致、无重复更新；独立订阅与解除 |
| CB10 | 持久化 | JSON/Arrow/Parquet 分别 roundtrip、分区、完整 DataType、合法 0、非空 schema 与缺列/null/非法 OI 拒绝、精度、新/旧/错误 schema fail 可定位；标准独有窗口不造扩展 |
| CB11 | Backtest | Custom-only 与标准 Bar 配对的实际模拟交易所表现、事件顺序、无重复撮合；已有 ReplayDriver 路由独立核验结果 |
| CB12 | 1m/1d 与父周期 | LAST 非 SUM；末子窗口标准 Bar 有效但扩展缺失时父 CtpBar 不发布；稀疏窗反例；直接日线与分钟派生日线的最终性限制；不破坏原有高周期测例 |
| CB13 | 历史数据对照 | WH6/GM 真实 OI 字段与时间/单位验证；覆盖与数值逐条分离；已有 RB native Bar oracle 不回归 |
| CB14 | 性能 | A 原实现、B 新实现标准-only、C CtpBar-only、D 双订阅，同输入/配置/allocator；allocation、吞吐、P50/P99、收线/发布、pending/cache/soak；无每 Tick 额外分配/异步操作，标准-only 无扩展分配，扩展 Arc 最多每合格发布一个；如实报告差异 |
| CB15 | 策略历史请求 | 实际 DataActor → DataEngine → 本地 provider → typed callbacks + terminal；标准/扩展、1m/1d、start/end/limit、身份、时间、覆盖/失败/部分、无伪造或空成功、无未来数据；真实标准历史/扩展回调及 pending 清理 |
| CB16 | 预热/实盘衔接 | 先订阅并有界缓冲，再历史请求、完成/覆盖检查、历史与实时排序去重、有缺口不 Ready；指标手动/自动路径与等价连续历史一致，预热不产生交易，正常接缝逐根只更新一次 |

### 7.0 性能验收（CB14 细化）

保持已有 allocator 和 release 测试配置，使用相同 SDK family、输入、合约/周期、覆盖、订阅时机、缓存容量、日志级别、硬件及构建 profile。A 采用实际基准 checkout 或已有同条件可复跑基准，不回退用户当前修改；若不能获取可比的 A 明确报告缺证据。

| 组 | 输出预期 |
|---|---|
| A | 修改前标准 Bar 基准 |
| B | 修改后仅标准 Bar；标准行为不变；不构造 CtpBar/Arc、不写 custom Cache |
| C | 修改后仅 CtpBar 订阅；合法标准 Bar + 合格 CtpBar 同源双发 |
| D | 修改后双订阅；与 C 同源双发数量相同，不重复 series/计算/调度 |

至少分别测聚合 hot path（无 Core 消费干扰）和完整 DataEngine/Cache 发布消费路径；包括满负载原生录制 replay、长时间多合约/多窗口、同时收线 burst、稀疏及末 OI 无效。报告 frames/s、每帧/每窗分配次数与字节、处理与收线/发布 P50/P99（记录时钟与测量方法）、pending/storage、Cache 条数/容量/内存和 soak RSS；历史查询单独测请求耗时、多条/limit、峰值内存及其与行情并行时的影响。避免测量本身引入每帧日志或隐式分配，采用现有 allocation harness；多次重复报告变异、基线/新值/百分比差异、输入与环境，区分聚合、Arc/总线、Cache 双存的成本。

硬性架构验收：不新增每 Tick 堆分配、异步任务或虚调用；无 Bar 需求时不进行 OI 聚合；无扩展订阅时无 CtpBar/扩展 Arc/扩展 Cache 成本；OI 无字符串转换；canonical DataType 在订阅或配置时构造缓存，允许必要的每次输出引用/clone 但不重复格式化和重新构造身份；每逻辑闭合窗口一个聚合和 deadline，最多一个扩展 Arc 与一次扩展事件；有界 pending、Cache 与历史预热缓冲。发布/Cache 的额外成本按实际扩展输出计算，不声称零开销。没有已批准性能回归绝对阈值时不要凭空设 PASS 门槛；量化可比结果，调查可重复的显著回归并优化或明确报告。真实基准缺失不得用理论推算代替。

复用现有测试基座：src/data/tests.rs、src/data/replay.rs、tests/core-consumers、examples/node_data_tester.rs；关注已有测试名 `standard_bar_commands_track_each_subscription_independently`、`replay_client_subscriptions_and_feed_drive_production_bar`、`worker_and_recorded_replay_agree_on_bar_admission_and_counter_interruption`、`shfe_bar_attribution_moves_the_last_half_second_at_an_interior_minute`、`planned_sparse_bars_sample_positive_quantity_without_filling_empty_windows`、`pending_bar_admits_reserved_prefix_until_retired` 等。保留其原断言，使用真实新类型适配接口。

### 7.1 本机执行命令（按已有工具链和仓库实际状态执行）

先检查当前复用脚本、环境和 Cargo.lock；不执行 git pull 自动合并、不连接在线环境。Arrow 若已实施并声明 feature，追加相应矩阵，若未声明则不运行虚构命令。

```bash
(
    set -euo pipefail

    git status -sb
    git rev-parse HEAD
    rustc -Vv
    cargo -V

    unset CTP_API_INCLUDE_DIR
    export CARGO_BUILD_JOBS=2
    export LIBCLANG_PATH=/usr/lib/llvm-18/lib
    export NAUTILUS_LOG="stdout=Warn;is_colored=false"
    export RUSTFLAGS="${RUSTFLAGS:-} -D warnings"

    cargo test --locked --offline --no-default-features --lib
    for family in ctp openctp; do
        cargo test --locked --offline --no-default-features --features "$family" --lib data::
    done

    bash test.sh --full
)

```

Arrow feature 与 release 验收分别作为独立后续命令组（不要在上一组失败时自动继续），以实际声明和缓存为前提：

```bash
(
    set -euo pipefail
    export CARGO_BUILD_JOBS=2
    export LIBCLANG_PATH=/usr/lib/llvm-18/lib
    export NAUTILUS_LOG="stdout=Warn;is_colored=false"
    export RUSTFLAGS="${RUSTFLAGS:-} -D warnings"

    cargo test --locked --offline --no-default-features --features arrow --lib
    for family in ctp openctp; do
        cargo test --locked --offline --no-default-features --features "$family,arrow" --lib
    done
)
```

```bash
python3 tests/regression/run-hotpath-alloc.py --help
bash test.sh --full --release
```

在 Agent 生成最终可复制本机验证脚本前，核验新增测试 target、core-consumers manifest 的 feature、固定记录回放脚本参数、必要 headers 和原始样本路径；给出实际存在的命令而非猜测路径。不要在 bash 交互脚本中使用 exit；避免继续执行后续步骤掩盖失败。资源紧张时按两个 SDK 顺序执行，不同步并行编译重负载；release 和真实记录回放单列，不因未能运行而写 PASS。

## 8. 交付内容与完成定义

实际修改建议, 以 checkout 为准：
- src/market_data.rs（公共结构/codec）、src/data.rs（snapshot/订阅/发布）、src/data/bar_observation.rs（窗口输入）、src/data/bars.rs（窗口 OI/close）、src/data/replay.rs（共享订阅与回放），必要时 examples/测试、Arrow codec 模块和 Cargo.toml/Cargo.lock（同 revision 可选 feature）。
- 既有 tests/regression、tests/core-consumers、tools/goldminer、tools/wh6 测试/对照工具仅作本需求相关扩展；不要搬动不相关目录或全仓格式化。
- 在 docs/design/ctp-bar-publication-refactoring.md 的当前契约（或适当独立 CtpBar 小节）、docs/testing/data-acceptance.md 与相关文档索引/README 记录数据结构、订阅/按需双发布、必填 OI Quantity、内部 LAST/缺失抑制扩展发布与诊断、真实源审计及稀疏/日线门禁、两类 Cache 与原生指标手动/自动兼容、历史请求/终止与预热衔接、持久化、回测证明、性能实测、已知限制、命令和实际证据。旧历史研究不应被误当最终设计。按仓库要求更新 checkpoint。
- 最终统一报告：基准/最终 SHA，修改文件及重要接口，CB0–CB5/CB00–CB16 逐项 PASS/FAIL/DEFERRED/BLOCKED（含真实执行命令、退出码、日志证据），现有测试统计与 A/B/C/D，无法执行的具体事实/输入缺失、后续最小工作。若未完成某一项就明确未完成；不得把已编译、已在 synthetic 样本通过、已对照真实数据、已进实际模拟撮合混为一谈。
- 重点复审：是否遵从锁定 Nautilus consumer 契约，是否存在第二聚合、重复状态、隐式分配、额外异步任务、过度抽象、跨期/跨合约污染、测试专用逻辑误入生产、未经证明补值或日线终值。

**验收终点**：独立 CtpBar 订阅、仅标准 Bar 订阅、双订阅均正常；任意订阅需求下标准 Bar 按旧规则发布一次，只有扩展需求与末 OI 合格时额外发布 CtpBar，缺口有诊断；1m/1d OHLCVI 必填精确手数、身份/时间和同源标准投影，Cache/原生指标契约真实可验证；历史通过 Nautilus 原生请求从本地 approved provider 返回并完成策略预热/实时衔接，失败与覆盖不足可观察；JSON/Arrow/Catalog、真实 Core 消费与模拟撮合、回归及 A/B/C/D 性能实测均分别有真实证据。必做项未验证/阻塞则明确列出，不标整个任务完成；保持现有标准行情及其他投影行为，不修改上游核心。实际生产支持范围和日线最终性门禁不因合成测试成功而自动放开。

## 9. 交给本地 Codex 的执行提示语

将本文件下载到 nautilus_ctp 仓库或提供其真实绝对路径，以下提示语可直接粘贴（若文件不在当前目录，只改文件路径）：

```text
在当前 nautilus_ctp 仓库中，完整读取 AGENTS.md 和 ctpbar-implementation-task.md。
以该文件的最终裁决、源码基准、CB0–CB5 实施要求与 CB00–CB16 验收矩阵为任务契约，
不要只输出设计或重复研究；审查实际 checkout、现有未提交修改和锁定依赖后开始编码。
一次完成所有可执行阶段，包括必填 OI Quantity、共享聚合、按需双发布、
Live/Replay、Nautilus Cache/内置指标、真实历史请求与策略预热衔接、持久化、
回测、数据审计、回归和 A/B/C/D 性能验收；最后集中报告。
严格遵守 AGENTS.md；不改 Nautilus Core/ctp2rs 或锁定 revision，
不联网升级依赖、不连接行情/交易前置、不擅自 push，不覆盖已有工作。
使用本机现有工具和证据，按仓库规范 --locked --offline、-D warnings；
不得造数据、假设覆盖、改变日历/半秒/日线终值或生产支持门禁。
仅在不可替代证据/依赖、真实设计冲突或必要权限处报告具体阻塞，
并继续所有互不依赖的部分；不能执行的验证如实记 BLOCKED/DEFERRED，
为我提供准确可复跑命令与所需输入。
最终交付实际代码 diff、更新的设计/验收文档、真实测试及性能报告，
逐项列出 PASS/FAIL/BLOCKED/DEFERRED、执行命令/退出码/证据、后续最小工作。
只有在真实验收满足时才声明完成，严禁因编译通过或合成 fixture 通过宣称全部通过。
```
