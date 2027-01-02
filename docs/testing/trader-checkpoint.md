# Adapter 当前验证记录

以实际执行的提交和输入为单位。本页记录可以复核的事实；[上线清单](production-readiness.md)给出它们不足以放行的部分。公开交易客户端只读。当前依赖为 Nautilus 0.72.0（git `02c03cc8630e66345cb778989a29cfbe3708e858`）、ctp2rs 0.2.0（git `c116be6813aded017e155e36daf77d3dda84b33a`），以 [Cargo.lock](../../Cargo.lock) 为准。

## 2027-01-02：原生客户端 Serde 部署配置

基线 `ea8962b2c141f4cdf9ea32b904c5bc6037fc1250`，锁定 Nautilus 0.72.0 / 02c03cc、ctp2rs c116be68、Rust 1.101.0，Cargo.lock 未变。新增 Adapter 文件层 Settings，保留原生 Config 和工厂不变；默认凭据环境变量名复用既有 CTP_* 约定，支持覆盖，不序列化真实凭据。实际交易日历仍由文件目录编译。另修复原有无 md-store feature 时 factory 的无效果 struct update 告警，行为等价。

| 实际执行项 | 结果 |
| --- | --- |
| 默认无存储、默认 md-store、高精 md-store：完整 Adapter 源码与新增测试体 metadata Clippy `-D warnings` | 3 PASS，未抑制告警 |
| 默认无存储：实际 Adapter 完整源码独立编译、链接并运行六个新增配置测试体的全部断言 | 6 PASS，包含 TOML/JSON 往返、真实文件日历、未知字段和枚举拒绝、凭据默认/覆盖/缺失/空值、保密、MD 与 Trader 两个真实 factory 离线构造；不存在的 SDK 路径未被加载，两客户端均未连接 |
| 额外公开 `resolve` 独立进程合成默认环境变量 | 1 PASS，未修改宿主真实环境、未连接柜台 |
| 新配置模块 rustfmt 与 Git diff check | PASS |

云端为避免与 Capitus 发行构建重复编译依赖，本批使用其已构建的同 revision 实际 Nautilus/CTP SDK 依赖产物；共有 23 个直接依赖的版本、来源、校验和一致，传递依赖及 feature 组合不完全等同 Adapter 独立 lock 解析。验证时在独立临时源码副本仅将新增测试体改为可执行入口，保留原始断言及真实工厂，未替换消费者或重写交易逻辑。未运行完整独立 `cargo test --locked`、根全回归或真实 SDK/柜台验收，以上均 DEFERRED；独立锁下复测入口为 `cargo test --locked --offline --lib config::settings::tests`。本批不改变生产只读边界、交易日历规则或任何执行语义。

## 2027-01-02：Hedging ReduceOnly 省略命令 PositionId

基线 `79737deb0519a4c3c48ce4162507229e1d38720a`，Nautilus 0.72.0 / 02c03cc、Rust 1.101.0、官方 CTP 6.7.13。Active 下已有精确 Core 订单仓位索引的 ReduceOnly 命令允许省略 PositionId，继续校验同账户、策略、合约、方向、原始订单关联及逻辑冻结。无索引的新订单即使当前只有唯一反向仓位仍 BLOCKED：Adapter 获得只读 CacheView，首次成交的 Core 回退无法保证提交至成交、重启期间的目标稳定。Reducing 仍要求明确命令 PositionId。该限制属于 Core 命令归属契约，不能作为 CTP 柜台能力结论。

| 实际执行项 | 结果 |
| --- | --- |
| `run-native-command-fixture.py --hedging-implicit-close` | 12 PASS、EXIT_0，六所各验证无关联的单笔及列表拒绝、显式关联的撤单与冻结释放，以及宿主已有 Core 订单仓位索引、命令省略 PositionId 的标准 RiskEngine / ExecutionEngine 单笔减仓、成交与现存关联恢复。 |
| 默认 `cargo test --locked --offline --lib execution::` | 114 PASS、0 失败、12 原定忽略 |
| `cargo test --locked --offline --features md-store,high-precision --lib execution::` | 114 PASS、0 失败、12 原定忽略 |
| 严格 workspace 全目标全 feature Clippy | EXIT_0 |

测试使用宿主拥有的标准 Cache 建立实际关联，Adapter 仅读取。拒绝命令无原生身份及成交；实际减仓核对真实成交数量、手续费、指定 Core 仓位及原生发送次数。Rust 使用 `RUSTFLAGS=-D warnings`。本批未重复根全量回归，未连接真实或模拟前置，生产发送保持关闭。

## 2027-01-02：Hedging 同批双向开平与可比较最终敞口

基线 `f0f2ded6a87bbc90c631a2b7f66404af359da71c`，Nautilus 0.72.0 / 02c03cc、Rust 1.101.0、官方 CTP 6.7.13。锁定 Core Hedging ReduceOnly 的唯一反向仓位选择仅考虑实际反向开放仓位。完整 MassStatus 内无既有仓位且相关经济单未物化时，按实际原生开平偏移识别多空方向，分别验证先行成交量、唯一目标、完整剩余量和生命周期。跨方向同秒实际成交互不改变各自目标选择，待减仓方向内同秒开平顺序不明仍拒绝。无平仓方向及最后减仓之后的纯开仓均可由 Core 正常应用。最终敞口仍须通过既有标准 Core 启动持仓比较。

| 实际执行项 | 结果 |
| --- | --- |
| `run-native-command-fixture.py --hedging-dual-roundtrip` | 26 PASS、EXIT_0。六所分别验证双向全平、最终长仓、最终短仓；SHFE 额外验证同方向同秒、多个候选、超量、双向残余、缺失方向、减仓后独立开仓、已认领 Hedging，以及 Netting 同秒反向开仓拒绝。 |
| SHFE 独立方向补测 | 2 PASS、EXIT_0：不同方向同秒开/平，以及一侧多个纯开仓与另一侧开平。已纳入回归驱动。 |
| 原有同批场景回归 | 4 PASS、EXIT_0：Hedging/Netting 同秒开平拒绝、Hedging 顺序开平及 Netting 多笔同向开仓。 |
| 默认 `cargo test --locked --offline --lib execution::` | 113 PASS、0 失败、12 原定忽略 |
| `cargo test --locked --offline --features md-store,high-precision --lib execution::` | 113 PASS、0 失败、12 原定忽略 |
| 严格 workspace 全目标全 feature Clippy | EXIT_0 |

成功场景核对全部真实订单/成交、原始费用、两个独立方向的 Core PositionId 及最终仓位；无法归属或最终双向持仓比较范围不足时保持拒绝，无新经济事件。六市场隔离验证均无报撤，生产柜台能力尚未由本次测试证明。最终双向开放 Hedging 汇总敞口的启动比较限制源于原生仓位身份与锁定 Core 消费契约；不能把此限制表述为 CTP 不支持双向仓位。实际柜台准入、原生字段未知及 Core 无法表达的边界分别记录。Rust 使用 `RUSTFLAGS=-D warnings`；本批未重复根全量回归，未连接真实或模拟交易前置，生产发送保持关闭。

## 2027-01-02：已认领 Netting 减仓的 EXTERNAL 标准回退

基线 `86605205804328c7c90c4ab8a46df2b2d9088dfb`，沿用 Nautilus 0.72.0 / 02c03cc、Rust 1.101.0、官方 CTP 6.7.13。按锁定 Core cached_fill_position_id 与 determine_netting_position_id，当订单已有真实仓位索引时优先使用；无索引的已认领 Netting ReduceOnly 若自己的标准仓位未开放，且同账户、合约、方向相反的 EXTERNAL Netting 仓位唯一足量，则可恢复至该实际仓位。该目标的完整当日原生成交覆盖跨策略核对全部未入账减仓，防止不同策略分别查询或同批报告重复使用相同可平量；真实现有归属、订单策略和缺省 venue_position_id 保留。竞争策略开仓可能改变回退目标时应用完整成交顺序条件，未证顺序拒绝。

| 实际执行项 | 结果 |
| --- | --- |
| `run-native-command-fixture.py --netting-external-fallback` | 18 PASS、EXIT_0。六市场各验证单独回退及三笔跨策略/EXTERNAL 共享回退；SHFE 额外六例验证共享超量、歧义、账户、缺目标、明确已有索引及竞争策略开仓。 |
| SHFE 成交顺序补测 | 2 PASS、EXIT_0。真实策略开仓先于平仓时使用自身目标，先恢复 EXTERNAL 平仓再开策略新仓时保持两条标准归属；两例已纳入回归驱动。 |
| 默认 `cargo test --locked --offline --lib execution::` | 113 PASS、0 失败、12 原定忽略 |
| `cargo test --locked --offline --features md-store,high-precision --lib execution::` | 113 PASS、0 失败、12 原定忽略 |
| 严格 workspace 全目标全 feature Clippy | EXIT_0 |

正向验证真实订单、成交、费用、既有仓位及订单策略，跨策略共享目标采用实际容量；另增独立成交查询参数用例，核对其他策略待入账成交与可能改变目标的先行开仓事实，并保留首次费用见证。SDK 隔离驱动核对无报撤。无合法目标、多个无法确定目标的候选仓位、跨账户、共享超量和未证竞争归属保持 BLOCKED。当前非原生发送权限，未连接真实或模拟前置。Rust 统一使用 `RUSTFLAGS=-D warnings`，本批未重复根全量回归，生产发送保持关闭。

## 2027-01-02：已有 Core 仓位与同批实际增减仓联合恢复

基线 `0a98691b964e58c93ef2283fb7c560517e2d1662`，沿用 Nautilus 0.72.0 / 02c03cc、Rust 1.101.0、官方 CTP 6.7.13。完整 MassStatus 内可使用已确定开放 Core 仓位的当前量及严格晚于其最后保留经济事件的真实同目标新增成交。已入账原生成交仍比对原始身份与费用后排除，Netting 使用标准仓位目标，Hedging 新增加仓仅接受实际一致的 Core 订单仓位索引；无索引减仓首次成交前若有竞争新开仓拒绝，已索引减仓可独立应用。按实际时间分组核对前序可平量及 Hedging 整笔剩余量，同批新开仓不得用于补足 CloseYesterday，既有逻辑量以被此前减仓消耗后的保守余额覆盖。混合开平同秒、早于既有经济事件及跨既有仓位生命周期不扩张恢复。独立成交查询保留原有当前可平量边界。

| 实际执行项 | 结果 |
| --- | --- |
| `run-native-command-fixture.py --joint-recovery` | 38 PASS、EXIT_0。六市场两种 OMS 的已有仓位联合增减仓及部分加仓撤单 24 例；SHFE 追加两种 OMS 的逆序、同秒、早于既有历史、超平昨、实际加仓量不足、合法今昨分开及两种 Hedging 竞争/索引场景 14 例。 |
| SHFE 补测 | 4 PASS、EXIT_0。两种 OMS 的 EXTERNAL 归属以及不同真实成交价格下实际 Core 均价、已实现盈亏验证。四例已纳入回归驱动。 |
| 默认 `cargo test --locked --offline --lib execution::` | 112 PASS、0 失败、12 原定忽略 |
| `cargo test --locked --offline --features md-store,high-precision --lib execution::` | 112 PASS、0 失败、12 原定忽略 |
| 严格 workspace 全目标全 feature Clippy | EXIT_0 |

首次隔离测试中的同日既有成交缺少标准 reconciliation 来源标记，纠正为由历史标准报告已入账的真实夹具事件，保留原始身份/费用断言。正向测试核对实际已有仓位、逐笔成交身份、数量及费用；不同成交价场景核对 3100/3120 实际开仓均价 3110、3130 平仓均价和按合约乘数及实际费用计算的已实现盈亏。原有认领与 EXTERNAL 独立查询单测增加其它未入账开仓不能用于单独减仓查询的断言。SDK 隔离驱动核对无报撤。目标柜台事实仍需独立证据，Rust 使用 `RUSTFLAGS=-D warnings`，本批未重复根全量回归，生产发送保持关闭。

## 2027-01-02：多笔与部分成交的完整同批开平恢复

基线 `8c8d18c491d0c5ad1b757166e7906d265a4fbcda`，Nautilus 0.72.0 / 02c03cc、Rust 1.101.0、官方 CTP 6.7.13。扩展无既有仓位且相关经济单未物化的完整 MassStatus，依据 Core 跨订单成交排序，按实际成交时间验证先行开仓覆盖；支持多个 Netting 同向开仓、多个平仓、部分成交及独立开平周期。Hedging 仅在每个周期唯一开仓目标明确时恢复，首次减仓同时验证整笔剩余量，同秒多减仓使用其它成交先应用时的最小可用量；拒绝关联跨周期、超量及同秒无法判序。仅以当次原生事实校验报告覆盖，仓位创建、订单关联、经济入账及费用均由 Core 实际应用标准报告。

| 实际执行项 | 结果 |
| --- | --- |
| `run-native-command-fixture.py --external-roundtrip` | 64 PASS、EXIT_0。六所各八例覆盖两个 OMS 的基本开平、多笔平仓、部分开仓撤单及部分平仓撤单；SHFE 额外 16 例包含原有边界、认领、Netting 多笔同向开仓及 Hedging 目标歧义、部分成交与完整剩余量差异，以及两个 OMS 的连续独立开平周期。 |
| SHFE 开平交错多笔实际成交补测 | 4 PASS、EXIT_0，两个 OMS 分别验证先行量足够的交错成交及仅实际成交量足够但 Hedging 首次剩余量不足的差异。四例已纳入回归驱动。 |
| 默认 `cargo test --locked --offline --lib execution::` | 112 PASS、0 失败、12 原定忽略 |
| `cargo test --locked --offline --features md-store,high-precision --lib execution::` | 112 PASS、0 失败、12 原定忽略 |
| 严格 workspace 全目标全 feature Clippy | EXIT_0 |

成功场景逐订单检查真实 TradeId、数量、费用、终态或部分撤单、实际 Core 仓位关联和剩余仓位；拒绝场景没有新物化的订单或仓位。官方头文件隔离驱动核对无报撤。已有仓位与同批新增真实开仓量的联合恢复，以及多已物化经济单的完整覆盖尚待专项验证；无法判定目标、冲突日期桶、超可平量及无法安全确定成交顺序继续 BLOCKED。Rust 统一使用 `RUSTFLAGS=-D warnings`，本批未重复根全量回归，未连接真实或模拟前置，生产发送保持关闭。

## 2027-01-02：完整同批日内真实开平恢复

基线 `31ece1f595921609d5cc50b3db2fd8ab0f8ee990`，Nautilus 0.72.0 / 02c03cc、Rust 1.101.0、官方 CTP 6.7.13。锁定 Core 的 sort_reconciliation_events 按实际成交时间排序跨订单事件。完整 MassStatus 中，若同账户、合约及策略没有既有仓位，且相关经济委托恰为一笔未物化全成开仓与一笔未物化全成平仓，开仓最后成交严格早于所有平仓成交、原生日期桶符合当日开仓、平仓量不超开仓量且 Core 目标身份无冲突，则允许实际 FillReport 共同进入标准应用。独立成交查询仍依赖已有合法仓位目标。无新增经济账本、合成成交或虚构仓位身份。

| 实际执行项 | 结果 |
| --- | --- |
| `run-native-command-fixture.py --external-roundtrip` | 22 PASS、EXIT_0。六市场各一例 EXTERNAL Hedging/Netting 日内开平；SHFE 两种 OMS 分别验证逆序、同秒、超量、多经济委托和 CloseYesterday 五种拒绝。 |
| 后续认领和缺目标补测 | 3 PASS、EXIT_0，SHFE 已认领的 Hedging、Netting 同批开平、缺少先行开仓的未认领成交拒绝。认领两例已加入回归驱动。 |
| 默认 `cargo test --locked --offline --lib execution::` | 112 PASS、0 失败、12 原定忽略 |
| `cargo test --locked --offline --features md-store,high-precision --lib execution::` | 112 PASS、0 失败、12 原定忽略 |
| 严格 workspace 全目标全 feature Clippy | EXIT_0 |

成功场景中两笔真实订单的成交身份、费用及同一 Core 仓位关联正确，仓位按真实开平关闭；拒绝场景未物化订单或仓位。隔离驱动验证无报撤。多委托及部分完成的同批开平待专项验证；同秒缺乏先后证据、历史仓位/身份冲突及不相容原生偏移保持 BLOCKED。Rust 使用 `RUSTFLAGS=-D warnings`，未重复根完整回归，生产发送保持关闭。

## 2027-01-02：标准 EXTERNAL 仓位的未认领外部平仓成交

基线 `b790dff8bec0a11f4cd958ba59af2bbd9e92d5ef`，沿用 Nautilus 0.72.0 / 02c03cc、Rust 1.101.0、官方 CTP 6.7.13。按 Core handle_external_order 的标准 EXTERNAL 归属，允许真实外部平仓成交恢复进已有合法 EXTERNAL 仓位。Hedging 维持同账户、合约、策略、方向及整笔剩余量的唯一反向回退，Netting 使用标准 Cache external_netting_position_id 账户作用域选择并识别合法旧版 ID。逐笔原生事实与当日全部未应用量校验继续适用，标准 EXTERNAL 目标不存在时不构造仓位或补成经济事实。宿主要求 filter_unclaimed_external=false。

| 实际执行项 | 结果 |
| --- | --- |
| `run-native-command-fixture.py --unclaimed-close` | 20 PASS、EXIT_0。六市场各一例 Hedging/Netting EXTERNAL 仓位恢复；SHFE 两种 OMS 的跨账户、歧义、超量六例，以及 Netting 合法旧版 ID 和缺少 EXTERNAL 目标两例。 |
| 默认 `cargo test --locked --offline --lib execution::` | 112 PASS、0 失败、12 原定忽略 |
| `cargo test --locked --offline --features md-store,high-precision --lib execution::` | 112 PASS、0 失败、12 原定忽略 |
| 严格 workspace 全目标全 feature Clippy | EXIT_0 |

标准 Cache-backed 独立成交查询的原有认领用例保留，并新增 EXTERNAL Netting 参数用例，验证原始费用、全当日未入账量、目标缺失拒绝及重复处理。SDK Header 隔离恢复均无报撤。无目标、歧义及超量保持 BLOCKED；真实柜台、双向汇总启动比较、无既有仓位且开平同批实际成交的恢复仍 DEFERRED 或 BLOCKED，待各自的标准 Core 契约和证据验证。Rust 统一使用 `RUSTFLAGS=-D warnings`，本批未重复根完整回归，生产发送持续关闭。

## 2027-01-02：Hedging 多仓位的已索引外部平仓恢复

基线 `3b9bcff59696e7553cc0b3c03ff1eddf7f67baa1`，锁定 Nautilus 0.72.0 / 02c03cc、Rust 1.101.0、官方 CTP 6.7.13。按锁定 Core cached_fill_position_id 优先使用真实订单仓位索引；仍校验账户、策略、合约、仓位方向、OMS、执行时间与已保留订单关联。每个实际目标独立核对当日未应用平仓，已有索引的其它目标不会消耗其容量；无索引竞争减仓仍须符合 Core 唯一回退。FillReport 不填造 venue_position_id。

| 实际执行项 | 结果 |
| --- | --- |
| `run-native-command-fixture.py --external-hedging-close` | 15 PASS、EXIT_0。原有八例、六市场各一例精确索引而另一同方向仓位保留、SHFE 两笔成交分别进入两个已索引仓位。 |
| SHFE 精确索引超量独立补测 | 1 PASS、EXIT_0。账户同方向总量足够，但目标仅一手而实际成交两手，拒绝并保留两个原仓位。此例已纳入回归驱动。 |
| 默认 `cargo test --locked --offline --lib execution::` | 111 PASS、0 失败、12 原定忽略 |
| `cargo test --locked --offline --features md-store,high-precision --lib execution::` | 111 PASS、0 失败、12 原定忽略 |
| 严格 workspace 全目标全 feature Clippy | EXIT_0 |

全部原厂头文件隔离用例核对无报撤，实际成交归属、数量、费用及未受影响仓位经 Core 验证。无索引的多目标歧义、超量及未认领经济成交仍 BLOCKED。Hedging 双向汇总启动比较仍有独立的 Core 契约限制。Rust 使用 `RUSTFLAGS=-D warnings`；本批未重复根全量回归，未连接真实或模拟交易前置，生产发送保持 BLOCKED。

## 2027-01-02：已认领 Hedging 外部平仓成交的唯一目标恢复

基线 `b2bc6a1c903b2480cb55a593716bf8fd00cf9e52`，沿用 Nautilus 0.72.0 / 02c03cc、Rust 1.101.0 与官方 CTP 6.7.13。锁定 Core 优先使用订单缓存仓位索引；对无索引 ReduceOnly 订单，按账户、策略、合约及反向开放仓位唯一性和整笔剩余量选择目标。Adapter 验证已有目标的作用域、OMS、实际执行时间及订单关系，并按完整当日原生成交计算未入账覆盖。无索引委托使用 Core 剩余量或经原生委托/成交一致性验证的原始数量；覆盖中所有无索引委托的剩余量与有索引委托的真实未入账量之和不超过该仓位，以免应用次序改变归属。使用标准 FillReport，venue_position_id 仍为空。

| 实际执行项 | 结果 |
| --- | --- |
| `run-native-command-fixture.py --external-hedging-close` | 8 PASS、EXIT_0。六市场分别验证真实平仓成交恢复进已有 Hedging 仓位；SHFE 两个负向场景验证多目标歧义与原始整单超可平量时拒绝。 |
| `run-native-command-fixture.py --external-close` 既有 Netting 矩阵 | 15 PASS、EXIT_0，六市场工作单撤销、冻结释放、成交恢复及 SHFE 三个附加场景 |
| 默认 `cargo test --locked --offline --lib execution::` | 111 PASS、0 失败、12 原定忽略 |
| `cargo test --locked --offline --features md-store,high-precision --lib execution::` | 111 PASS、0 失败、12 原定忽略 |
| 严格 workspace 全目标全 feature Clippy | EXIT_0 |

成功场景中 Core 既有仓位一次性关闭，真实成交身份、价格、费用及 ReduceOnly 保留；拒绝场景保持已有仓位和订单数量，原厂头文件隔离驱动确认均无原生报撤。多仓位下订单已有精确 Core 索引的恢复仍 DEFERRED，未认领经济成交及无法唯一归属、超量仍 BLOCKED。双向 Hedging 汇总持仓的启动比较和外部私有成交周期查询完整 LiveNode 链路另有各自的限制。使用 `RUSTFLAGS=-D warnings`；本批未重复根全量回归、无真实或模拟前置连接，生产发送保持 BLOCKED。

## 2027-01-02：六市场外部平仓委托与已认领 Netting 成交恢复

基线 `45dedaef36da1f45ad20e07b2bc4db75f3b6f01f`，锁定 Nautilus 0.72.0 / 02c03cc、Rust 1.101.0 及官方 CTP 6.7.13。允许已验证真实身份及条款的未成交外部平仓活动/已撤委托进入标准 Core 状态报告；由标准 external_order_claim 认领，使用真实选择器撤单，物理库存按原生查询验证冻结释放。真实未入账外部平仓成交仅在 Core 有可验证的 Netting 逻辑目标及完整当日查询覆盖时使用标准成交报告。逐笔真实成交与费用证据保留，无合成经济事件、原生报单重发、虚构仓位身份或 Core 修改。

| 实际执行项 | 结果 |
| --- | --- |
| `run-native-command-fixture.py --external-close` 首轮六所矩阵 | 14 PASS、EXIT_0，六市场各有已认领活动平仓单撤销/冻结释放及已认领真实成交恢复；SHFE 额外无成交终态、未认领成交拒绝 |
| 后续原生补测 | 3 PASS、EXIT_0：SHFE 无认领的零成交已撤状态、超量成交拒绝、GFEX 已认领成交恢复 |
| 完整当日成交量及身份边界后的原生补测 | 7 PASS、EXIT_0：六市场已认领真实成交，以及 SHFE 超量拒绝 |
| 默认 `cargo test --locked --offline --lib execution::` | 111 PASS、0 失败、12 原定忽略 |
| `cargo test --locked --offline --features md-store,high-precision --lib execution::` | 111 PASS、0 失败、12 原定忽略 |
| 严格 workspace 全目标全 feature Clippy | EXIT_0 |
| 既有 `--working-recovery` | 7 PASS、EXIT_0 |

实际隔离用例中，平仓工作单由 Core 物化并认领，六所各一次原生撤单及恰好一次冻结释放；已认领成交按真实 TradeId、确认的费用及 Netting 仓位一次入账。所有恢复均验证原生报单次数为零。真实私有外部平仓成交在工作线程缺少当前逻辑仓位证据时保留原生行及首次费用，独立成交查询使用当前 Cache 验证归属并返回标准 FillReport；测试保留原有首费、重复、见证容量、部分范围查询和缺失覆盖断言，增加未归属拒绝、确立归属后查询、同一认领的跨查询累计量限制。该私有路径取得 Rust 单测证据，实际 LiveNode 周期查询的完整链路和目标柜台实证仍 DEFERRED。Hedging 唯一反向仓位的标准回退尚须专项验证；无法确认逻辑归属或超可平的外部成交保持 BLOCKED。

Rust 均使用 `RUSTFLAGS=-D warnings`。本批未重复根全量回归、未连接真实或模拟柜台，生产发送继续 BLOCKED。详见[当前运行契约](../architecture/ctp-refactoring-implementation.md)。

## 2027-01-02：Core 本地仿真订单释放与 Redis 恢复限制

基线 `0c6923a38f27aca41700dfa02a0564c9767d127e`，Nautilus 0.72.0 / 02c03cc、Rust 1.101.0、官方 CTP 6.7.13。Adapter 按标准 Core 原始初始化、转换为 native Market/Limit 的第二初始化及紧随的 OrderReleased 校验实际原生指令，保留原有开平、身份、价格、数量、标签与风控。未释放订单、错误转换历史及未证原生类型保持拒绝；不增加原生条件或联动指令支持。

| 实际执行项 | 结果 |
| --- | --- |
| `run-native-command-fixture.py --emulated-release` 六市场实时隔离矩阵 | 15 PASS：六市场本地 StopLimit，DCE/CZCE/CFFEX/GFEX 本地 StopMarket，SHFE/DCE 释放 ReduceOnly 减仓，SHFE/INE 保护价拒绝与 SHFE HALTED 拒绝 |
| 同一驱动中标准 Core Redis 跨进程验证 | 首次 DAY Limit 发送、实际原生接受 **PASS**；恢复 **BLOCKED**，验证标准启动拒绝、无重发或撤单。驱动 EXIT_0 为正确识别这一失败契约。 |
| 默认 `cargo test --locked --offline --lib execution::` | 111 PASS、0 失败、12 原定忽略 |
| `cargo test --locked --offline --features md-store,high-precision --lib execution::` | 111 PASS、0 失败、12 原定忽略 |
| 严格 workspace 全目标全 feature Clippy | EXIT_0 |
| 既有 `--working-recovery` | 7 PASS、EXIT_0 |

实际 LiveNode 通过本地测试 QuoteTick 的标准数据入口驱动 OrderEmulator。首次夹具使用策略启动期间的回调触发下一行情，未取得回调导致实际超时；改为订阅标准 OrderEmulated 事件后，验证持有状态无 venue ID 再送入触发 Quote。隔离夹具未配置真实 DataClient，订阅出现明确找不到客户端的日志，已注入的 Quote 仍经 DataEngine 标准发布，因此本项验证的是释放/风控/原生执行，真实行情入场为独立验收。Redis 首次尝试暴露种子合约未持久化，通过标准 DataEngine 合约事件修正后，真实跨进程复测确定已恢复订单仍为 StopLimit，只有首初始化及 Release/Submitted/Accepted，真实柜台事实为 Limit；锁定 Redis 覆盖式存储丢失转换后的初始化。最终用例强断言启动拒绝、保留原 Accepted 委托、无交易或合成经济事实。SQL Cache 原子写入及回放源码可保留第二初始化，但无本机隔离 PostgreSQL 实测，保持 DEFERRED。详细依据见[Core 契约](../architecture/nautilus-adapter-contract-study.md)。

所有 Rust 专项使用 `RUSTFLAGS=-D warnings`；未重复根全量测试、未连接真实或模拟交易前置。正式发送仍 BLOCKED，任何持久化宿主必须先证明转换后的标准订单恢复完整性。

## 2027-01-01：六市场 Netting 双方向启动恢复

基线 `ce75a814181021c3e338a2dab6eea8b4818863ca`，仍锁定 Nautilus 0.72.0 / 02c03cc、Rust 1.101.0 和官方 SDK 6.7.13。启动 MassStatus 在现有开放仓位及未应用、已归属的原生成交均支持 Core Netting 时，保留实报 Long/Short 方向数量（含显式零）。Core 应用真实成交后比较方向数量与净量，Adapter 不要求先与 Core 数量相等；不补造缺失方向、仓位身份或价格。混合/Hedging、未归属及缺必要方向的双向恢复保持限制。宿主仍须使用 `generate_missing_orders=false` 与 `filter_position_reports=false`。

| 实际执行项 | 结果 |
| --- | --- |
| `run-native-command-fixture.py --netting-gross-startup` | 21 PASS、EXIT_0。六市场各 3 项：两个不同策略的多空 Netting 一致、净量相等但两侧数量不一致、真实未入账成交恢复。SHFE 额外显式双零、缺方向及混合 OMS 三项。 |
| 最终订单仓位关联及精确方向报告形状约束后原生补测 | SHFE 未入账成交、GFEX 两侧数量差异各 1 PASS，EXIT_0 |
| 默认 `cargo test --locked --offline --lib execution::` | 110 PASS、0 失败、12 原定忽略 |
| `cargo test --locked --offline --features md-store,high-precision --lib execution::` | 110 PASS、0 失败、12 原定忽略 |
| 严格 workspace 全目标全 feature Clippy | EXIT_0 |
| `run-native-command-fixture.py --startup-scope` | 7 PASS、EXIT_0，覆盖原启动范围、单向/Flat 差异、费用缺失与原生分配器不可用 |

实测一致场景启动后保持原两个策略仓位、订单、TradeId、数量和费用。缺失成交场景仅通过原生查询恢复真实成交、由 Core 建立第二个净仓并完成启动；同净量不同方向数量及双零差异由 Core 拒绝启动，缺方向与混合 OMS 在报告覆盖边界拒绝。六市场矩阵及补测均验证零原生报撤单调用和一次 SDK 释放。Rust 使用 `RUSTFLAGS=-D warnings`，本批未重复根全量回归。目标柜台历史完整性、费用、实际库存与生产发送保持 DEFERRED/BLOCKED。详见[当前运行契约](../architecture/ctp-refactoring-implementation.md)。

## 2027-01-01：订单语义与 md-store 分支合并验收

合并父提交为本地 `7e8c2f7e1be712b55c3fe8a5d3e0a77b3876a3c3` 与远端 `3d832614371aebdcceb480b0bef7ae6b4e0568d5`，唯一文档冲突保留双方完整验证记录。合并工作树未更改依赖或发送门禁，实际严格离线复验如下。

| 实际执行项 | 结果 |
| --- | --- |
| 默认及 `--features md-store,high-precision` 的 `cargo test --locked --offline --lib execution::` | 各 110 PASS、12 原定忽略 |
| `cargo test --locked --offline --features md-store --lib md_store::` 及 `--features md-store,high-precision` 同专项 | 各 13 PASS，含新增有界游标的六项测试 |
| `cargo test --locked --offline -p ctp-md-store` | 10 PASS、2 原定忽略 |
| 严格 workspace 全目标全 feature Clippy | EXIT_0 |
| 默认、md-store、md-store 高精度及独立 history 测试二进制动态链接检查 | 未链接 CTP 厂商库，离线专项读取成功 |

本次未重跑根全量测试或连接实际交易前置；长区间 Release 性能仍 DEFERRED。

## 2027-01-01：六市场 Hedging / Netting 生命周期

基线 `96c08ed`，锁定 Nautilus 0.72.0 / 02c03cc、Rust 1.101.0、官方 CTP 6.7.13。按实际 Core OMS 与仓位关联选择原生单腿 Open/Close 意图，允许反向非 ReduceOnly 完整减仓、已关闭仓位重开。Netting 从 Core Cache 的唯一策略/合约仓位确认目标，拒绝跨零仓、冻结重叠和无法唯一归属的订单。标准报告保留已确认本地订单原始 ReduceOnly，实际原生 offset 独立用于费用、成交、恢复和 gross 覆盖。未引入经济账本或更改 Core。

| 实际执行项 | 结果 |
| --- | --- |
| `run-native-command-fixture.py --position-lifecycle` | 24 PASS、EXIT_0，六市场各有 Hedging、Netting 的完整生命周期及已确认工作单恢复各一例。 |
| `run-native-command-fixture.py --working-recovery` | 7 PASS、EXIT_0，既有工作单、恢复成交、offset 冲突、跨日观察及物理刷新。 |
| 默认 `cargo test --locked --offline --lib execution::` | 110 PASS、0 失败、12 原定忽略 |
| `cargo test --locked --offline --lib close::` | 12 PASS、0 失败 |
| `cargo test --locked --offline --lib common::exchange_rules::` | 13 PASS、0 失败 |
| `cargo test --locked --offline --features md-store,high-precision --lib execution::` | 110 PASS、0 失败、12 原定忽略 |
| 严格 workspace 全目标、全 feature Clippy | EXIT_0 |

首次 Netting 夹具在实际成交成功后错误地要求独立订单仓位索引；锁定 Core 更新可仅在订单事件中保留 PositionId，改为检查实际订单身份并检查存在的索引，Hedging 的原有索引强断言不变。旧 offset 冲突用例首先暴露报告与柜台命令准入被混淆；已恢复标准状态报告的可读性，原生精确 offset 与成交校验继续适用。新增单测核对平仓报告原始非 ReduceOnly 标记、实际成交对 gross 的影响和空仓未决反向开仓拒绝。Rust 均使用 `RUSTFLAGS=-D warnings`；本批未重复根全量回归。跨零仓、Netting 跨策略双向启动、实际柜台生产发送仍按各自 DEFERRED/BLOCKED 范围处理。

## 2027-01-01：已证即时 Market 与独立 OrderList

基线 `f6cff35687bd7d7c66923fa4a98951cbce9c8dc4`，锁定 Nautilus 0.72.0 / 02c03cc、Rust 1.101.0 和官方 CTP 6.7.13。已有 AnyPrice/BestPrice/FiveLevelPrice 原生转换与报告经相同订单执行机制进入隔离发送路径。市场开仓手续费准入验证当日已绑定的非负两项费率，无需构造虚假委托价；实际价和量来自原生成交。根据原生类型分别比较观察到的 Limit/Market 数量边界。独立列表复用单订单预检和实际成员身份，累计减仓不得超过已知逻辑可平量；同 Venue 跨合约共享 PositionId 拒绝。无原子报单承诺、隐式拆单、重复发送或 Core 修改。

| 实际执行项 | 结果 |
| --- | --- |
| `run-native-command-fixture.py --market-and-list`（官方头文件；加跨合约样本前的完整专项） | 27 PASS、EXIT_0：六市场各 2 个独立列表；SHFE 列表第二成员拒绝；DCE/GFEX IOC/FOK、CZCE IOC、CFFEX 一档/五档 IOC 的七个开仓/加仓/平仓生命周期；六个即时部分/空成交，另含一个无行情风控拒绝 |
| 补测 `e5-list-mixed`、`r2-availability`、`e3-split-reducing`、`e4-limit-fok` | 4 PASS、EXIT_0，分别验证 SHFE/DCE 同列表成员、原有列表、Reducing 逐腿及原有 FOK |
| 默认 `cargo test --locked --offline --lib execution::` | 109 PASS、0 失败、12 原定忽略 |
| `cargo test --locked --offline --lib ctp_api::trader::` | 56 PASS、0 失败、2 原定忽略 |
| `cargo test --locked --offline --lib common::parse::` | 2 PASS、0 失败 |
| `cargo test --locked --offline --features md-store,high-precision --lib execution::` | 109 PASS、0 失败、12 原定忽略 |
| 严格 workspace 全目标、全 feature Clippy | EXIT_0 |

首次新增无行情拒绝场景的断言使用自然语言查找原因而失败，Core 实际已返回 `MARKET_PRICE_UNAVAILABLE` 且无 native send；改为精确比较锁定版 `OrderDeniedReason::MarketPriceUnavailable` 后专项通过。列表拒绝、部分/空成交、真实 Core 仓位和费用、重复回报、独立身份及原生调用计数均保留强断言。本批使用 `RUSTFLAGS=-D warnings`，不重复根全量回归。MarketToLimit、SHFE/INE 原生保护价、CZCE/CFFEX FOK 与联动列表仍 DEFERRED/BLOCKED；生产实际资金、保证金、柜台准入及发送门禁未开放。详见[六市场运行契约](../architecture/ctp-refactoring-implementation.md#六市场订单语义复审2027-01-01)。

## 2027-01-01：md-store 长区间有界历史读接口

以 Adapter main `5d7bd7cb193e198364f9962915aa8331860ec958` 为基线，Nautilus 0.72.0 / `02c03cc` 与官方 SDK 绑定及 Cargo.lock 保持不变。新增 `Store::bar_batches`、`Store::ctp_bar_batches`、`Store::snapshot_batches`，按照 canonical 本地分区一次扫描，用 Arrow 批解码与临时有序归并保留旧读取的时间、精度、可用性及重复语义；完整扫描及检查期间持有共享 publication 读取锁。旧向量读取及客户端 API 不变，未改变采集、交易执行或日历路径。

| 实际执行项 | 结果 |
| --- | --- |
| 在升级到同一 Nautilus revision 的 Capitus 依赖图以本 Adapter 路径检查（`cargo check`） | Adapter crate 通过类型检查，随后进入 Data/Strategy/Prism；Capitus 的其他测试编译问题不计为本接口通过 |
| 从实际新增实现提取的独立 Rust 排序核心专项（逆序 2,001 行、多层归并、重复窗口拒绝、原始重数、临时输出截断） | 2/2 PASS；不是 Adapter 完整 cargo test |
| Adapter 原生 Parquet 三项专项（迟发布窗口和标准投影、跨文件重复及可见性、相同接收时刻快照），文件遍历/游标锁释放 | 新增可运行断言，DEFERRED：避免与 Capitus 集中升级重复冷编；需后续实际执行 |
| 默认/高精度独立 Adapter 完整测试、实际柜台接入及长区间性能 | DEFERRED；未宣称通过 |

独立 Adapter `cargo check --locked --offline --features md-store --lib` 在依赖下载后因独立 lock 的 registry 版本不同触发冷编，主动停止以免阻塞 Capitus 测试，未计入通过。本批仅更改离线历史读接口，不改变生产准入；接口说明见 [存储契约](../design/ctp-md-store.md#无-sdk-历史读取与计划窗口)。

## 2027-01-01：Nautilus 0.72.0 / 02c03cc 升级

起点 `46d17fc327ad83ea2eece527f896fecfcb444239`，锁定上游 develop 经远端确认的 `02c03cc8630e66345cb778989a29cfbe3708e858`。按新版依赖最低版本约束更新统一 lock（Arrow/Parquet 60.3、DataFusion 56.1、Tokio 1.55.1 等），ctp2rs 维持原 revision。全局 Rust stable 已从 1.100.1 升至 1.101.0。首次严格 Clippy 揭示新增的可选 causation_id 与策略 OrderApi builder API，调整现有事件、命令及测试调用并保留已有因果关联。再次执行 `RUSTFLAGS='-D warnings' cargo clippy --locked --offline --workspace --all-targets --all-features -- -D warnings` EXIT_0；layout PASS。真实交易发送 BLOCKED。

集中离线回归在干净提交 `5d7bd7cb193e198364f9962915aa8331860ec958` 上执行一次。Linux x86_64、Rust 1.101.0、官方 6.7.13 头文件、`CARGO_NET_OFFLINE=true CARGO_BUILD_JOBS=4 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 RUSTFLAGS='-D warnings' bash test.sh --full` 实际 EXIT_0。证据目录 `test_data/local/evidence/validation/project.Upj2C6`，根执行项 11/11 EXIT_0：

- layout、ab-verifier、Execution/Account、MD 恢复、MD 历史重叠、Provider build/lifecycle/discovery、Data closeout、md-store unit 与独立 tool 全部通过。
- 默认库 588 PASS、0 失败、21 原定忽略；默认集成测试及只读 LiveNode 成功。Native command 79 项通过，另含六市场 Limit 24 项、日切库存、启动范围、迟到成交、双向和零仓周期对账、Core Redis 持久化跨进程恢复。
- `cargo test --locked --offline --features md-store,high-precision --lib`（严格 `-D warnings`）600 PASS、0 失败、22 原定忽略；md-store 专项 7 PASS，独立 package 10 PASS、2 原定忽略，Arrow/Catalog、离线跨进程读取及数据消费者通过。
- Release 性能及原生目标柜台实证保持 DEFERRED，启动双向无原生仓位身份、生产交易保持 BLOCKED。未连接真实或模拟交易前置。此次升级无需修改 Core、ctp2rs、Data、Calendar 或 Provider 实现。

详见[当前契约复核](../architecture/nautilus-adapter-contract-study.md#0-当前依赖072002c03cc)。

## 2027-01-01：六市场 Limit 生命周期与订单语义差距

基线为累计验收提交 `b869b0d504ee1929c1402ad721f7e8eb1f9b601d`。删除此前 SHFE-only 隔离命令白名单，继续按配置交易所、标准对账 scope、会话身份、精确合约、费用事实和库存约束执行。独立新仓与现有同方向 Core PositionId 加仓均映射 Open。普通 Close 的混合今昨仓部分成交仅能确定总消耗，未经原生刷新不再按候选顺序分配物理日期桶；已确认成交仍按标准途径交付 Core。开仓预留不要求已有物理仓位；非 SHFE 缺失方向行仍不作为零仓证据。

专项回归使用官方 6.7.13 头文件构建离线 Trader fixture，实际调用锁定 Nautilus LiveNode、RiskEngine、ExecutionEngine、Cache 和 Portfolio。合约为 SHFE rb2701、INE sc2701、DCE jd2701、CZCE SR701、CFFEX IF2701、GFEX si2701。每个市场 Day/IOC/FOK 的序列包含独立新仓、同 PositionId 加仓、Day ReduceOnly 工作单撤销及最终足量 ReduceOnly，验证原生请求数、身份、数量、有效期、重复回报、Core 费用及仓位。隔离夹具先在 DCE 合约选择不一致处失败，修正夹具使用实际选定符号后 18 项通过。额外恢复场景以已有 Core 订单和原生快照核对实际工作单，要求冻结释放恰好一次、原生撤单一次、无报单重发。

| 实际执行项 | 结果 |
| --- | --- |
| `run-native-command-fixture.py --six-market-limit`（官方 6.7.13 头文件） | 24 PASS（18 个 Limit 生命周期、6 个已确认活动单恢复及撤单），EXIT_0 |
| 默认 `cargo test --locked --offline --lib execution::` | 108 PASS、0 失败、12 原定忽略 |
| `cargo test --locked --offline --lib ctp_api::trader::commands::` | 10 PASS、0 失败 |
| `cargo test --locked --offline --features md-store,high-precision --lib execution::` | 108 PASS、0 失败、12 原定忽略 |
| `cargo clippy --locked --offline --workspace --all-targets --all-features -- -D warnings` | EXIT_0 |

所有 Rust 专项使用 `RUSTFLAGS=-D warnings`，本批不重复根全量回归。真实柜台规则、全天候及生产资金/手续费证据 DEFERRED，生产发送 BLOCKED。当前六市场支持边界及 Market、OrderList、MarketToLimit 的具体未对齐原因见[运行契约六市场复审](../architecture/ctp-refactoring-implementation.md#六市场订单语义复审2027-01-01)。

## 2027-01-01：E1—E3.2d 累计离线验收

交接基线 `b75f80cf278e46a51fc478d898b5c344310990dd`。Linux x86_64、Rust 1.100.1，锁定原厂 CTP 6.7.13，Debug 无调试符号及增量，`RUSTFLAGS=-D warnings`。首次默认单测编译暴露 `NativeOrder.price` 可选化后费用预检仍要求 Decimal 的类型错误；修复为仅使用已取得的限价，缺价沿用原拒绝路径。

- 默认 `cargo test --locked --offline -p nautilus-ctp --lib` PASS，588 通过、0 失败、21 原定忽略。
- `cargo clippy --locked --offline --workspace --all-targets --all-features -- -D warnings` PASS，退出 0。
- 使用锁定头文件编译本地 Trader fixture，执行实际 LiveNode 的 `e2-split-reducing`、`e3-split-reducing`、`e3-ioc-full/partial/empty`、`e3-fok-full/empty`、`r1-fill`、`r2-availability`、`r4-rollover`，10 项 PASS。此处为专项 Rust 断言，完整 Python 驱动及其原生调用计数仍待总回归。
- 真实柜台、保护价原生转换及 Market 发送仍未验收，生产发送 BLOCKED。未连接交易前置。

累计回归在提交 `b28a9e0a48fc1f9e10b76595e5364ae0c54602ca` 启动一次，`bash test.sh --full` 收到 SIGTERM，实际退出 143，外层 `layout`/`ab-verifier`、执行子驱动的 verifier、默认 Cargo 测试、只读 LiveNode 均 EXIT_0；native-commands 留下 76 个单项测试成功（其中 53 个标准 LiveNode 场景 PASS），在 GFEX public-mass 途中中断，根和子驱动均无完整通过标记。证据 `test_data/local/evidence/validation/project.hju51A`。后续只补测未执行项及变更相关路径，不重复启动根全量驱动。

复审补齐 E3.2c 运行期 `QueryOrder` 的原始档位比对及已知原生见证的活动查询档位校验。标准查询复用精确命中的原生行。针对报告测试 15 PASS、路由测试 13 PASS / 1 原定忽略，严格 workspace 全目标全 feature Clippy EXIT_0。原厂库本地 `--sdk-smoke` EXIT_0，两库哈希匹配 SDK profile，实际版本均为 `v6.7.13_20260225 14:16:30.12079`，回环 Create/RegisterSpi/Init/Release 成功；无需柜台协议回复、登录、交易或结算确认。独立原厂运行库证明与 SDK fixture 分别记录。

在查询修复提交 `472a729f185dc1661657f5177238850854bb7ff3` 上补测，避免重复全量运行。下表为实际调用及结果，分项恢复覆盖与同一 SHA 的完整根驱动结果分别记录。

| 实际执行项 | 结果 |
| --- | --- |
| `cargo test --locked --offline --features md-store,high-precision --lib` | 600 PASS、0 失败、22 原定忽略 |
| `cargo test --locked --offline -p ctp-md-store` | 10 PASS、0 失败、2 原定忽略 |
| `cargo test --locked --offline --features md-store --lib md_store::` | 7 PASS、0 失败 |
| `cargo clippy --locked --offline --workspace --all-targets --all-features -- -D warnings` | EXIT_0 |
| 中断的标准 LiveNode 场景及受查询修复影响的场景 | GFEX public-mass、commission-bootstrap-empty、unknown fee r1-partial 补测 3 PASS；r1-query、r1-query-canceled、r3-close-working 复测 3 PASS。合并中断前 53 个标准场景，56 个原驱动场景均取得用例级成功证据。 |
| `run-native-command-fixture.py` 剩余隔离模式 | dated-inventory 2、startup-scope 7、canceled-fill-recovery 5、runtime-canceled-fill 8、periodic-canceled-fill 1、periodic-gross-position 1、periodic-zero-position 1、persistence 12 个单项测试成功，八个驱动均 EXIT_0。 |
| 默认构建及原生 fixture | node_data_tester、instrument_provider_fixture 构建通过；Trader empty/rates/rates-wrong-scope/nonempty-rejected、MD login-timeout/projection-recovery、Provider lifecycle/discovery、MD history overlap 全部 EXIT_0。 |
| `run-data-closeout.sh` | EXIT_0，外层 3 项通过、5 项 DEFERRED；Data 子驱动 22 项通过、10 项 DEFERRED（含 Arrow 独立 feature 的 Catalog roundtrip PASS）；Release 性能、真实行情、独立端及原始样本等延期按各自状态保留。 |
| 锁定依赖及离线访问 | `cargo tree` 确认唯一 ctp2rs `c116be68` 及 `v1alpha1/ctp_v6_7_13/dynlib/union`；默认、md-store 高精度、独立 md-store 历史测试的 Linux 动态链接列表均无 CTP 厂商库，离线 Catalog 查询测试成功。Cargo.toml、Cargo.lock 未改变。 |

**判定：** E1—E3.2d 的已实现离线语义和对应 fixture 范围 PASS。根驱动实际 EXIT_143，后续剩余执行项分组补验成功，完整根驱动单次退出 0 仍为 DEFERRED。P0 实际身份、费用、冻结、重启日切、结算及首发准入仍未取得目标柜台证据。分项日志保存在 `test_data/local/evidence/validation/order-semantics.PV3FZg`，Data 日志保存在 `data-closeout.Y619xO`。旧阶段记录保留其当时的验证状态，当前结论以本节为准。

## E3.3：MarketToLimit（DEFERRED，2027-01-01）

独立核查锁定 Core 的 MarketToLimit 初始化、价格更新、实际撮合、报告对账及外部物化路径。`OrderUpdated.price` 可更新 MarketToLimit 的价格，但 `should_reconciliation_update` 对纯价格漂移未包含该类型；外部 `MarketToLimitOrder::try_from(OrderInitialized)` 也不消费初始化 price。即使已知本地订单有真实原生转价，直接 typed 更新无法覆盖标准启动和外部恢复。交易所转价规则与 Core 首笔成交价语义有可判别差异。具体依据见[契约研究](../architecture/nautilus-adapter-contract-study.md#market-to-limit-审查2027-01-01)。当前未发现安全、完整的标准契约路径，代码不扩展 E3.3。市场转价及原生回报待独立证据；生产发送 BLOCKED。

## E3.2d：广期所即时市价语义（待验收）

基线 `3d70097b75042dc7f58dfc3c8d00ef0d52c479ff`。GFEX 期货独立 Market IOC/FOK 复用已有通用 AnyPrice/IOC/AV 或 CV 转换和规范报告、成交校验、原始初始化恢复，LimitPrice=0 是协议占位而非真实委托价。不开辟交易所专属转换路径、无新增标签/状态/持久化、无 Core 修改，保持非零 AnyPrice、深度/保护价标签、Market Day/GTC 及转限价拒绝；Market 发送门禁仍关闭。

**规则与接口证据：** [广期所交易管理办法（2025 年转载）](https://www.hongtaqh.com/tzzjy/zcfg/zlgz/202511/20251117_11203.html) 定义市价按方向涨跌停价参与撮合，第四十五条允许附加 FAK/FOK；[无限易交易术语](https://infinitrader.quantdo.com.cn/docs/explanation.html) 区分 GFEX 的市价 FAK/FOK 及剩余转限价；[CTP 6.7.11 ReqOrderInsert 文档](https://ctp.madongdong.com/6.7.11_API/JYJK/CTHOSTFTDCTRADERAPI/REQORDERINSERT.html) 和 [CTP 开发指南 §4.7.3](https://www.eastmoneyfutures.com/software/9809db08-c8cb-4cc4-b631-8a16f0c2dfb9/0f757a06-10a5-48c2-817e-362b42202b51/f3ec4355-a448-45d7-bd51-3124d046092a/CTPcdg_ch.pdf) 支持通用原生字段解释。上述资料合在一起支持结构映射，但不是原厂 6.7.13 GFEX 实盘字段/回报实证；只解析符合明确字段条件的已观察订单，不推断非零价格或剩余转限价。产品准入和实际回报一致性仍需独立验收。

验收增量：既有六市场、四 TIF、双方向和开平 wire 矩阵覆盖 GFEX IOC/FOK（含零/部分/全部真实成交及非法组合拒绝）；Core Market 初始化、减仓、恢复及实际成交/撤销报告测试扩充 GFEX。FOK 异常但已确认的部分成交仍不得丢弃。实际执行：静态 diff 检查通过，官方 CTP 6.7.13 头文件的 AnyPrice、IOC、AV/CV 常量及请求/回报结构字段针对性编译和执行断言通过；Rust/Cargo 不可用，Rust 编译、单测、全量离线回归及严格 Clippy 均 **DEFERRED**。按阶段集中验收，不重复构建未变更 C++ fixture，不连接真实/模拟柜台。

## E3.2c：中金所深度市价语义（待验收）

基线 `ffee7271a5755498ca7752b4adcd27cb21f6dad3`。在标准 Market IOC 的原始初始化 tags 接受唯一的 `ctp.market_depth=1` 或 `ctp.market_depth=5`，仅限 CFFEX。分别转换 BestPrice/IOC/AV 与 FiveLevelPrice/IOC/AV；零 LimitPrice 为协议占位。保留无保护 Market、SHFE/INE 保护价与 Limit 原有边界；无默认档位、行情模拟、转限价或 FOK 替代。

**规则及接口证据：** [中金所交易细则第三十三条](https://www.e-cffex.com.cn/u/cms/www/202001/17095720qdt5.pdf#page=7) 区分一档、五档即时成交剩余撤销及剩余转限价；[CTP 开发指南 §4.7.3](https://www.eastmoneyfutures.com/software/9809db08-c8cb-4cc4-b631-8a16f0c2dfb9/0f757a06-10a5-48c2-817e-362b42202b51/f3ec4355-a448-45d7-bd51-3124d046092a/CTPcdg_ch.pdf) 与[协议对照](https://forum.shinnytech.com/blog/ctp-insert-order-field/) 提供明确 wire 组合。历史材料与原厂头文件只证明规则/结构，不证明任意品种、合约、数量或交易时段的当前柜台准入。

锁定 Core 的 MarketOrder 保留初始化标签，OrderStatusReport 无法标准化表达档位；无损恢复本地意图依赖原始标签，原生订单见证保留档位并拒绝重复事实的档位冲突。已确认本地身份的标准查询/批量对账核对原始深度；外部订单以标准 Market IOC 报告经济结果，不虚构原始 tag，已对账物化的外部订单不能从标准报告独立恢复档位。未新增 OMS 或持久化。保留 SHFE 隔离发送范围，所有 Market native dispatch 仍拒绝。

新增待验收：六市场、四 TIF、双方向、开平及两种档位编码/解码正反矩阵；缺失/非法/重复标签及保护价/限价冲突；原生非排队终态、全部/部分/零成交、真实成交价格与原有 Limit 约束；Core 初始化与事件重放、已知身份的深度冲突及外部报告信息边界。实际执行：官方 CTP 6.7.13 头文件编译并运行 BestPrice/FiveLevelPrice、IOC/AV 常量及请求/回报字段断言通过；隔离 C++ trader fixture 编译、Python 驱动语法和静态 diff 检查通过。环境无 Rust/Cargo，Rust 编译、单测、LiveNode、完整离线回归及严格 Clippy 均 **DEFERRED**。未连接真实/模拟交易前置，未验证当前产品准入及实际柜台回报字段。

## E3.2b：保护价意图与恢复（待验收）

基线 `43cdc33b2510d1a225a9b36bbd59737b27fd1ce4`。仅实现 SHFE/INE 独立 Market IOC/FOK 的可持久化原始保护价意图：标准 MarketOrder tags 中明确 `ctp.protection_price=3100`（示例价格，不是默认值），原生限价字段仍为空。严格拒绝缺失、重复、非正数、非法小数、非最小变动价位、其他市场/订单类型，以及 Market 初始化 price 冒充保护价；保留既有 ctp.offset 和未知 ctp.* 拒绝规则。恢复重读原始初始化标签、匹配 Core tags 和后续所有保护价更新见证，不使用当前行情重选。原始意图可解析不等同 native_order 可转换；发送、活动恢复和保护价报告仍拒绝，不修改依赖及其他市场。

**锁定 Core 证据：** [MarketOrder](https://github.com/nautechsystems/nautilus_trader/blob/a9acb69496241fb96051cbfdc0b40ffe04cdb16c/crates/model/src/orders/market.rs#L551-L582) 的 TryFrom 初始化不使用 event.price 构建保护价，而 [OrderUpdated](https://github.com/nautechsystems/nautilus_trader/blob/a9acb69496241fb96051cbfdc0b40ffe04cdb16c/crates/model/src/events/order/updated.rs) 有独立 protection_price；[OrderInitialized](https://github.com/nautechsystems/nautilus_trader/blob/a9acb69496241fb96051cbfdc0b40ffe04cdb16c/crates/model/src/events/order/initialized.rs) 有持久化 tags。[外部报告物化](https://github.com/nautechsystems/nautilus_trader/blob/a9acb69496241fb96051cbfdc0b40ffe04cdb16c/crates/live/src/execution/manager.rs#L5868-L5922) 通过 report.price 初始化，标准 OrderStatusReport 没有独立 protection_price；不能用同名 price 或合成标签隐式恢复外部保护价。已知本地订单的后续真实原生保护价应经标准 OrderUpdated 表达；不能在原生证据之前提前生成。无上游修改或影子订单账本。

**交易所与 SDK 边界：** [上期所交易指令问答](https://np-newsimg.dfcfw.com/download/A2_cms_f_20260618184034207692?abc12.pdf=&direct=1) 确认保护价必须在当日价格界限内、位于价格网格，IOC/FOK 终止剩余而普通市价可转限价；期货一般市价最大 60 手，品种/合约可调整，不作为固定通用常量。原厂 6.7.13 头文件有 OrderPriceType、LimitPrice 和行情 Upper/LowerLimitPrice；仅字段存在不证明保护价实际填充、回报/查询保持或变更规则。[交易所 API 2.0 文档](https://www.shfe.com.cn/services/technology/technical_download/202509/P020250912633421697476.pdf) 与 CTP 柜台 API 不是同一接口；[社区 issue](https://github.com/vnpy/vnpy/issues/3825) 提供 AnyPrice + LimitPrice 线索但不是原厂 6.7.13 已验报单/回报。当前 CtpTick 保留上下限观测，Execution 尚无同合约、同交易日、可证明新鲜度的原生价格界限消费契约；不能用 Core FuturesContract 的静态 min/max 替代动态涨跌停，也不能用过期快照或涨跌停价填充原始保护意图。

待验收：双市场、双方向、IOC/FOK 的真实 Core MarketOrder 初始化与事件重放恢复；精确价格格点和同 tag 更新/冲突检测、无标签及非法组合拒绝、ReduceOnly 日期桶结构、原生转换和非零 AnyPrice 回报明确拒绝。下一步须补充原厂 6.7.13 控制环境中有效保护价、越界/非网格、数量不同边界、终态和查询一致性证据（联网/报撤须另行授权），并建立可证实时价格界限消费及外部标准对账方案。当前实际执行静态 diff 检查、原有 SDK 常量断言与 C++ trader fixture 编译、Python 驱动语法检查通过；环境无 Rust/Cargo，Rust 编译、单测、LiveNode、全量离线回归及 Clippy 均 **DEFERRED**。未连接真实/模拟交易前置。

## E3.2a：即时市价单结构和报告（待验收）

基线 `157d05a193af6f145f77d4566dce9798c62920e7`。以锁定 [MarketOrder](https://github.com/nautechsystems/nautilus_trader/blob/a9acb69496241fb96051cbfdc0b40ffe04cdb16c/crates/model/src/orders/market.rs)、[OrderContext](https://github.com/nautechsystems/nautilus_trader/blob/a9acb69496241fb96051cbfdc0b40ffe04cdb16c/crates/live/src/execution/context.rs) 与标准 ExecutionClient/ExecutionEngine 为目标：Market 初始化价格 None，模型虽有 protection_price，但它由后续 OrderUpdated 设置，不作为该标准提交初始化字段。本次只实现已有明确 wire 证据的原生无保护即时市价结构、报告和恢复，保持原生发送拒绝，无上游修改。

| 交易所 | 当前结构适配与剩余边界 |
| --- | --- |
| DCE | AnyPrice/IOC/AV 或 CV；DCE 的普通市价剩余可转限价，不等同即时 Market，不适配普通市价。 |
| CZCE | AnyPrice/IOC/AV；不推断期货 FOK 支持，不将 GFD 冒充 IOC。 |
| SHFE / INE | 2026-07-06 起支持新市价指令，必须给出交易所保护价；未附加即时属性还可能转限价。不得将任意涨跌停价用作保护价。需要标准命令可持久化的保护价来源、当日价格界限证据、原生 6.7.13 回报与数量约束实证。 |
| CFFEX | 现有一档/五档市价属于深度限定选择，需明确调用者选择和当前协议/品种证据，不能隐式扩大或缩小普通 Market 的成交范围。 |
| GFEX | 交易管理办法有市价及 FAK/FOK 语义；当前未取得足够的精确 CTP 6.7.13 编码及回报证据，不外推 DCE 编码。 |

证据：[CTP 客户端开发指南 §4.7.3](https://www.eastmoneyfutures.com/software/9809db08-c8cb-4cc4-b631-8a16f0c2dfb9/0f757a06-10a5-48c2-817e-362b42202b51/f3ec4355-a448-45d7-bd51-3124d046092a/CTPcdg_ch.pdf)、[CTP 市场指令对照](https://forum.shinnytech.com/blog/ctp-insert-order-field/)、[上期所交易指令问答](https://np-newsimg.dfcfw.com/download/A2_cms_f_20260618184034207692?abc12.pdf=&direct=1)、[上期所上线说明](https://edu.shfe.com.cn/IndustrialService/DeepPlowProgram/lists/800.html)、[广期所交易管理办法转载](https://www.hongtaqh.com/tzzjy/zcfg/zlgz/202511/20251117_11203.html)。历史协议材料仅用于明确的结构翻译，不是当前柜台准入证明。

新增待验收：六市场、四种 TIF、双方向及开/平的正负 wire 矩阵；使用实际 Core MarketOrder 初始化、无价恢复、独立 ReduceOnly 结构、外部 Market 报告及成交与原有 Limit 价格边界冲突，拒绝非零占位、转限价和未支持组合。活动冻结仍保持已验 Limit 范围、实际 Market 发送保持关闭。下一阶段先研究 SHFE/INE 保护价的标准可持久化来源与当前 6.7.13 原生证据，不能用无价命令自动覆盖风险选择。

实际执行：静态 diff 检查、已核对的 6.7.13 SDK C++ 常量断言、原生 trader fixture 编译及 Python 驱动语法检查通过。当前环境无 Rust/Cargo，Rust 编译/单测、LiveNode、完整离线回归及严格 Clippy 均 **DEFERRED**；Market 未被发送，未连接真实/模拟交易前置。

## E3.1：标准 Limit IOC/FOK（待验收）

基线 `d4f5e8b37ceba8f1a1fee1111d71af5183fa7f2a`。独立 Day/IOC/FOK 限价单有效期贯穿标准命令、原生编码、订单及成交报告、恢复身份和物理库存冻结；列表仍仅 Day。对即时单缺失 CancelTime 的已接受终态采用已有观察截止时间，不虚构交易所时刻。Market、GTC、上游依赖、隔离发送范围和正式发送门禁不变。

实际执行：使用锁定 ctp2rs revision 内官方 CTP 6.7.13 Linux SDK 头文件编译隔离 C++ trader fixture，通过；静态 diff 检查、Python 驱动语法检查通过。Rust/Cargo 未安装，Rust 编译、单测、隔离 LiveNode 运行、完整回归及严格 Clippy 均 **DEFERRED**，未连接真实或模拟交易前置。

待验收：六市场原生条款编解码、非排队终态数量一致性、Day/IOC/FOK 标准开仓与日期桶 ReduceOnly 意图、有效期恢复和身份冲突、迟到成交及终态观察时间边界。隔离 LiveNode 新增 `e3-ioc-full`、`e3-ioc-partial`、`e3-ioc-empty`、`e3-fok-full`、`e3-fok-empty`、`e3-split-reducing`；检查真实成交、费用、终态、重复事实，以及 Core Reducing 下不同有效期的独立平今/平昨单，保留所有原有 Day 回归。六市场原生编码检查不代表柜台准入。

## E2.3：跨日期桶的独立标准订单规划（待验收）

基线 `86fa1e308b36989d9b45570ee9e06ae85db6a2e5`。新增只读 `close::plan_position_close`，按精确逻辑仓位与对应账户级物理快照规划；复用命令预检的 Core 逻辑可平量计算。计划本身无预留、无下单、无原子保证；独立标准 ReduceOnly 单各自进入 RiskEngine，保持现有 Adapter 准入。未变更上游依赖或扩大生产发送门禁。

新增待验收断言：逻辑已交接/活动/撤销量与计划共用、双桶优先顺序、无配置歧义/唯一桶、物理快照错账户或未知覆盖；`e2-split-reducing` 隔离 LiveNode：前日/当日各一手历史成交归同一逻辑多仓，实际 Core RiskEngine Reducing，两笔独立标准订单及 SDK 平今、平昨各一次、不同委托/成交身份、同一仓位归零、无列表身份。保留既有 E2.2 列表和 native 夹具，继续完整离线回归。当前仅执行源码核对、`git diff --check`、Python 测试驱动语法检查；无 Rust/Cargo/SDK 编译环境，Rust 编译、C++ 夹具编译、单测、LiveNode 及完整回归均 **DEFERRED**，未连接真实或模拟交易前置。

## E2.2：可配置的严格平仓优先策略（待验收）

基线 `467d44625edd61b10bbe323f72d927aae5eec5fe`。增加账户/执行客户端可选 `close_priority`，None 保留 E2.1。配置只用于无显式 Offset 的日期桶平仓，复用既有四种 ClosePriority 计算；Worker 的单腿选择与公开分配 helper 共用固定两槽计算，单腿选择不需要 Vec。两个非零腿、指定桶不足或未知物理覆盖仍拒绝，不改变显式指令、原始订单身份、恢复 Offset 或隔离发送范围。公共配置结构体字面量需提供此字段，仓库内所有调用点已同步。

待验收：四种优先于 SHFE/INE 共 1800 组容量/数量矩阵及独立边界断言；两方向物理库存预留和释放后的优先选择；LiveNode `r4-rollover` 配置平昨优先、`r2-availability` 显式平今列表覆盖自动仅平昨、`r2-close-yesterday-empty` 显式平昨不足不回退至自动平今，保留 `r1-fill` 无配置单桶；仓库内所有配置字面量及默认/高精度/可选 feature 完整离线回归。当前环境未安装 Rust/Cargo，编译、Rust 测试、隔离夹具及完整回归均 **DEFERRED**，未连接真实或模拟交易前置。

## E2.1：唯一单桶自动平仓（待验收）

基线 `3e8e37e20e2aa6dc4fe5c6aa7139c4baffeaebc5`。无标签日期桶平仓只在 Worker 读取覆盖有效的同日物理库存后选择唯一完整可用桶；现有逻辑数量检查及原生预留仍独立生效。未分配意图不能直接送 SDK；双桶歧义、跨桶、未知/不足拒绝，不设优先级，不扩展隔离发送范围。确认身份的活动单恢复依据原生 offset 及已保留成交见证，不重选、不重发。显式 OrderList 边界保持。

待执行：SHFE/INE 小规模穷举桶分配（含无可用量、混合量、双桶歧义及数量不足）、无标签命令及恢复的单元测试、真实库存投影上的冻结/连续预留/部分成交/撤单释放/日切重建组合单测，现有 LiveNode `r1-fill`（平今）、`r4-rollover`（平昨）、`r3-close-working` 与 `r3-recovered-close-fill`（已确认委托恢复），保留 `r3-close-offset-conflict` 显式冲突、物理库存冻结/刷新、并发和撤单的既有回归。本环境无 Rust/Cargo，编译、上述夹具及完整离线回归均 **DEFERRED**。没有真实或模拟交易连接；生产门禁未放宽。

## E1：标准订单意图适配（待验收）

基线 `a9d6d469311de466e4c02f20f77938a70b9b91b7`。本次变更提供六市场无标签开仓/单腿平仓结构矩阵、Hedging/Netting 覆盖校验、显式标签冲突，以及现有 LiveNode 夹具中无标签部分成交、持久化种子和已知委托恢复。正式构建发送门禁、隔离发送范围、订单类型及物理库存约束未放宽。

当前环境已核对锁定源码、静态 diff 及变更应用，未安装 Rust/Cargo，未执行 Rust 单元测试、LiveNode 夹具或完整回归。以上新增覆盖均为待执行，**DEFERRED，不是 PASS**。应在完整工作树以 `cargo test --locked --offline -p nautilus-ctp` 及 `bash test.sh --full` 检查，并执行默认/高精度、md-store、Arrow、独立存储及严格 Clippy；保留全部既有断言及正式构建禁止原生报撤单的证据。

## 单 SDK 迁移验收边界

当前工程仅支持官方 CTP，绑定始终编译；离线数据访问不加载 SDK 动态库。见[迁移场景覆盖与证据边界](ctp-single-sdk-migration.md)及[当前测试入口](README.md)。以下按各次实际执行的提交保留无 SDK、双 SDK、TTS、LocalCTP 及其他历史结果和原始命令；这些不能外推为当前源码的通过数。旧命令需在各自归属提交复现。

## 2026-12-27：官方 SDK 绑定固定编译

基线 [c59d69b](https://github.com/ligl/nautilus_ctp/commit/c59d69b52de05c0cd1cb99318813b9aa49e15e28)。取消无 SDK 编译模式及 `ctp` feature，保留官方 CTP 6.7.13、`md-store`、`arrow`、高低精度及原有业务语义。Linux x86_64，Rust 1.100.1，Debug 关闭调试符号和增量，`RUSTFLAGS=-Dwarnings`，不连接真实或仿真柜台。

| 实际命令（锁定离线） | 结果 |
| --- | --- |
| `cargo test --locked --offline -p nautilus-ctp` | 583 通过、0 失败、22 原定忽略 |
| `cargo test --locked --offline --workspace --features md-store` | 610 通过、0 失败、25 原定忽略 |
| `cargo test --locked --offline --workspace --features md-store,high-precision` | 610 通过、0 失败、25 原定忽略 |
| `cargo test --locked --offline --features arrow --lib arrow_and_catalog_preserve_canonical_partitions` | 1 通过、0 失败 |
| `cargo test --locked --offline -p ctp-md-store` | 10 通过、0 失败、2 原定忽略 |
| `cargo clippy --locked --offline --workspace --all-targets --all-features -- -D warnings` | EXIT_0 |
| `python3 tests/regression/run-native-command-fixture.py --dated-inventory` | 日切前后两份隔离 SDK 夹具均通过 |
| `python3 tests/regression/run-native-command-fixture.py --read-only-example` | 全部通过：前置切换、历史不足拒绝、账户默认值、工厂 production_mode、配置与地址校验，且无原生报撤单及结算确认 |

逐用例名比对上一阶段日志：75 个无 SDK、84 个无 SDK + Store、605 个 CTP + Store 的通过用例及高精度对应 605 个通过用例全部仍在本轮对应成功测试中，没有独立业务用例损失。旧无 SDK 模式的编译边界不再验证。锁文件未变；Cargo metadata 确认唯一 ctp2rs 版本及 `v1alpha1/ctp_v6_7_13/dynlib/union`，三种 Rust 测试二进制的 Linux 动态链接列表均不含 CTP 厂商库。Python 69 个确定性单元测试、脚本语法、布局检查及 diff 检查通过。21 个修改的 Rust 文件 rustfmt diff hunk 数前后均为 122，未新增格式漂移；既有全仓格式问题未做无关改写。

本轮未重跑完整 Release/性能、全部 Native Fixture、Redis 或真实原厂 SDK ABI smoke；以旧验收记录为历史证据。云端最小 AF_UNIX SOCK_DGRAM 仍返回 EPERM，历史并发夹具需 qcore 补验。Windows/macOS 的完整构建、在线 SimNow 与正式柜台验收仍未验证。

<a id="ctp-single-sdk-validation"></a>

## 2026-12-27：官方 CTP 单 SDK 收敛验证

源基线 `614b3c19ae28e87b32ab8fd5610d5f038002d9ab`（含新增未决提交恢复），收敛实施本地提交 `0e2145b5dce60c3780d2012e02f3649c88dca333`。Rust 1.100.1，Linux x86_64 云端，锁定 Nautilus a9acb694 / ctp2rs c116be68；同一原厂 6.7.13 头文件。Release 为优化构建，Debug 验收关闭 debug 信息与增量依赖图以控制云端磁盘；编译警告作为错误。历史 TTS、LocalCTP 和 OpenCTP 证据仅属于原执行提交，不继承为原厂通过。

| 独立验证 | 实际结果 |
| --- | --- |
| 原厂 CTP 常规精度 Debug / Release，各自根包测试 | 各 583 通过、0 失败、22 忽略；忽略的原生 fixture/性能路径由独立驱动选择，未运行项不计通过。 |
| 无 SDK | 75 通过、0 失败、1 忽略。 |
| 无 SDK + md-store，根包及存储工具 | 84 通过、0 失败、2 忽略；独立高精度存储工具 2 通过、0 失败、1 忽略。 |
| CTP + md-store，根包及存储工具 | 默认精度与 high-precision 各 605 通过、0 失败、25 忽略。 |
| 独立 ctp-capture 工作区 | 24 通过、0 失败、0 忽略；含原先仅 TTS 启用的 ingress/query race 单测；严格 Clippy 通过。 |
| 原厂 SDK 版本/ABI | 两动态库 SHA-256 与 SimNow 模板一致，实际 GetApiVersion 均为 `v6.7.13_20260225 14:16:30.12079`；官方工厂 MD 四参/Trader 二参导出；真实 library hash 检查 + Create + RegisterSpi + 本地隔离 TCP Init/Release 通过。无柜台协议回复、登录、订单或结算。 |
| 完整 offline driver `bash test.sh --full` | 外层 10 项执行：9 EXIT_0、1 EXIT_1；另 9 DEFERRED、2 BLOCKED。唯一失败为历史并发夹具的云端 UnixDatagram socket EPERM；单独最小 socket 创建也 EPERM，隔离补验仍拒绝。未跳过、未改夹具断言，不计通过。 |
| Execution/Account | 17 项命令 EXIT_0，包括 72 个全命令 native 实例、两份日期库存原厂 ABI 查询快照（16 种今昨仓/方向组合与双合约冻结释放）、启动/迟到成交、周期对账、Trader 查询，以及 6 个 Redis 两进程恢复组（含两个未决提交场景和 raw ID 复用）；9 个已退役历史协议场景仍 DEFERRED。 |
| MD Recovery / Provider | MD 子驱动 6/6 EXIT_0，登录超时、投影、Live Recovery、两轮实际本地交付时序夹具均通过；Provider build/lifecycle/discovery 3/3 EXIT_0。Python MD verifier 20/20。历史并发的本机 socket 限制见上述。 |
| Data Closeout | 3/3 EXIT_0（另 5 DEFERRED）；内部 Data Regression 24/24 EXIT_0、10 DEFERRED，保留标准消费者、Market Replay、同一 Catalog Bar/CtpBar、JSON、原生 projection 和高精度配对 CtpBar 回放（实际模拟成交 1）。 |
| Release 日历与 Soak | 日历性能测试 1/1；两项标准/扩展行情 soak 各 864,240 帧、跨 20 个交易日，max_pending_per_series=2；订阅生命周期 240 轮、960 帧、14 次模拟会话中断，max_pending_per_series=1，三项均通过。 |
| 热路径分配 | 官方 CTP 46 个 workload key，各 3 轮；基线/候选所有 median_per_op 与 max_per_op_average 十个字段完全相同，6 个零分配约束保留。不是 SDK 或所有线程的内存测量。 |
| M5 Release 同机对照 | 首轮同 CPU pin、3 轮完整契约测量通过但编译负载期间尾部波动明显。再次在无并发构建的同机 CPU0 交替执行两个已编译 Release 二进制（AB/BA，5 轮；28 个 execution + 4 个 Data profile），跨 32 组的 p50/p95/p99 相对变化的中位数分别 -0.81%/-1.50%/-0.78%；p50 最大上升 2.3%、p95 最大 5.0%，个别 p99（report_fill/4096）+21.2% 但两侧五轮观测范围重叠（2461–32456 ns / 2132–3350 ns）。4 个 Data 吞吐量变化 -4.6% 至 +5.1%。未观察到系统性退化；不能承诺目标实盘尾延迟。 |
| 静态检查及整理 | 根包原厂全目标严格 check；workspace all-targets/all-features Clippy `-D warnings` 经修复 4 个旧 probe/示例机械 lint、移除未被任何源码或命令使用的私有 semantic-probe session-backtest feature 及两项本地锁定依赖后退出 0、无诊断；最终实际核心消费者、配对/全部投影 Replay、instrument_capture 3/3、日期库存 2/2 复测通过。没有版本升级或 warning 抑制。全仓 rustfmt 的既有格式漂移仍存在（源基线 2224 个差异块，候选 2222，无文件新增格式漂移）；新增测试范围及修改的采集工具 Rustfmt 检查完成，避免混入全仓无关格式重排。 |
| 下游 | Capitus 仍固定旧 Adapter 12cb1bcc，本次未修改 Capitus 或 Debugger。升版前单独处理 feature 转发、fixture 入口及锁文件。 |

原厂库校验 SHA-256：MD `204ad48dd082b2282422c5826b3d006d7e865833ae91556d6cf7c6aea8c56a18`；Trader `8f919d0f75f407b0d7960358acee5f55864744be589f16cb545a91ab8cb80403`。所有离线验证只用本地夹具、记录和历史输入；正式柜台生产发送仍阻塞，SimNow 实际日切、结算、费用及工作单跨日身份均待独立授权与证据。

### 独立补验命令

在 qcore 的仓库根目录与已安装锁定官方头文件环境下，只有历史/实时并发的原函数路径因云端限制待验；保留严格测试原样：

```bash
unset CTP_API_INCLUDE_DIR
CARGO_NET_OFFLINE=true RUSTFLAGS="-Dwarnings" CARGO_BUILD_JOBS=2 \
  python3 tests/regression/run-native-command-fixture.py --md-history-overlap
```

如需整体复跑，执行 `bash test.sh --full`；独立精度/存储、Release、SDK smoke 与性能对照见 [当前测试入口](README.md)；[迁移验收及证据](ctp-single-sdk-migration.md) 保留该次实际执行命令。当前 **不能宣称完整工程门禁全部 PASS**：上面的 UnixDatagram 环境补验、既有全仓格式漂移以及线上/生产门槛明确保留。

<a id="2026-12-27完整离线项目回归"></a>

## 2026-12-27：完整离线项目回归（迁移前）

验证提交 `33799d6c0fedc0fa3e9b188d7a204ed8cefe728c`，qcore、锁定 Nautilus a9acb694、默认精度 Debug。`CARGO_NET_OFFLINE=true RUSTFLAGS='-D warnings' CARGO_BUILD_JOBS=4 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 bash test.sh --full` 退出 0；工作区在整个运行期间保持干净，HEAD 一致。

| 范围 | 实际结果 |
| --- | --- |
| 外层项目驱动 | 14/14 命令退出 0，0 失败，另有 9 项 DEFERRED、2 项 BLOCKED |
| 无 SDK Rust 测试 | 75 通过、1 忽略 |
| CTP / OpenCTP Rust 测试 | 各 583 通过、21 忽略（库、集成及文档统计） |
| Execution/Account 子驱动 | 31 项命令通过，18 项旧协议 DEFERRED；两 ABI 全命令夹具各 72 个测试实例通过，另含启动范围、取消成交恢复、周期双向/零仓、Trader 断线及两进程持久化 |
| MD Recovery 子驱动 | 11/11；双 ABI 登录超时、投影及 Live Recovery 通过 |
| 历史并发和 Provider | 两 ABI 各自的历史并发、Provider 构建、生命周期、发现 8/8 |
| Data Closeout | 3 项命令通过、5 项 DEFERRED；内部 Data Regression 27 项通过、10 项 DEFERRED；额外本地原生交付时延夹具通过 |

证据目录 `test_data/local/evidence/validation/project.LDImbd`，根 `SHA256SUMS` 的 122 项全部校验通过。此次完整回归覆盖此前正常构建 Clone 缺失修复、私有成交缺费停发与标准重放、范围解耦和启动仓位差异，补齐当前提交的完整离线默认精度验证。此前被中止的 `project.0l6FVj` 保留为失败证据。Release、高精度及真实/模拟前置未验，本轮无实际交易或结算确认；生产发送、无仓位身份的双向启动、逐笔原始费用与跨会话身份等上线限制仍见[清单](production-readiness.md)。

## 2026-12-27：原生覆盖快照正常构建补验

`ffc863a` 启动 `bash test.sh --full`，布局、无 SDK（75 通过、1 忽略）及 A/B verifier 通过；Execution/Account 的 CTP 非测试库构建退出 101，`ExecutionCoverage` 新增 Clone 依赖测试专用的 `PositionSnapshot: Clone`（E0277）。中止该轮（130），其余未完成路径不计为通过。原始证据 `test_data/local/evidence/validation/project.0l6FVj`。

`PositionSnapshot` 的 Clone derive 改为正常构建可用，源码 diff SHA-256 `edc33725224e33a618098d7bb841c8d677ea8a2f816f2ff0457a69d07cc5c7c0`。`cargo build --locked --offline --no-default-features --features <family> --lib` 分别在 CTP、OpenCTP 退出 0（qcore、Debug，`RUSTFLAGS=-D warnings`）。日志见 `test_data/local/evidence/validation/native-coverage-build.lSBqRf`，SHA256SUMS 全部通过。保留原生快照字段、报告范围和会话验证逻辑，完整回归待重新运行。

## 2026-12-27：私有成交费用失败及标准恢复

基线 `9f55338`；验证源码及测试 diff SHA-256 `680ec847d798dcf8fa2bfccb98e61dd11a371ef38c1dc566947f4760512a3b59`。qcore、锁定 Nautilus a9acb694、默认精度 Debug、`CARGO_BUILD_JOBS=4`、`CARGO_PROFILE_DEV_DEBUG=0`、`CARGO_INCREMENTAL=0`、`RUSTFLAGS=-D warnings`、离线。

- 锁定 Core `reconcile_fill_report` 对已有 TradeID 去重，Position 只累计实际给出的手续费，故移除 `commission=None` 的本地首次交付例外。两 ABI 原生 `r1-partial/unknown` 夹具产生真实部分成交、重复回报及未能证明早于成交的费率。Worker 退出并释放模拟 SDK，Core 保留 `PendingCancel`（真实原生报撤各一次），累计成交 0、无 TradeID、无持仓，LiveNode 在停机时返回执行客户端断开失败。该错误为原生代次失效的预期结果。
- 实际 ExecutionEngine 消费测试中，缺费标准报告没有 Fill 或已交付去重键；独立原始费用 2 CNY 的夹具证据修复后，Core 重复应用只保留一笔真实成交、1 手仓位和 2 CNY 费用。另验证 public/隔离/范围外三种 worker 路径，费用失败维持有效报告会话，隔离路径限制受影响合约和新增资金暴露，范围外缺费不使已覆盖物理投影失效；后续有成交前费率证据的重放只交付一次。
- 前两轮 CTP 专项运行分别因测试观察者在 Core 启动阶段借用冲突、将预期断开错误当成成功返回而失败；已修正测试观测与断言，保留真实命令、成交和 Core 状态判据。早期日志 `commission-recovery.a3JV69`、`commission-recovery.Mw43rW` 分别保存。

| 离线命令 | CTP | OpenCTP |
| --- | --- | --- |
| `cargo test --locked --offline --no-default-features --features <family>,md-store --lib` | 551 通过、21 忽略 | 551 通过、21 忽略 |
| `python3 tests/regression/run-native-command-fixture.py --family <family> --settlement-cents` | 11/11 | 11/11 |
| 同入口 `--startup-scope` | 7/7 | 7/7 |
| 同入口 `--canceled-fill-recovery` | 5/5 | 5/5 |
| 同入口 `--working-recovery` | 7/7 | 7/7 |

最终十项命令全部退出 0。日志及状态表 `test_data/local/evidence/validation/commission-recovery.NITm3p`，SHA256SUMS 全部核对通过，执行前后源码及测试 diff 一致。缺费用的标准报告可重试；本地 typed 缺费仍需停止本代次、由宿主重建并标准对账。真实原始逐笔费用来源、历史已入账 None 的修正契约与结算仍需证据。未连接真实或模拟柜台，公开发送门禁关闭，本次专项未覆盖全量、高精度和 Release。

## 2026-12-27：标准报告与隔离原生命令准入

基线 `8d29ad4`；实际验证源码及测试 diff SHA-256 `a1a80517f2d0b83e509bff0fc3920e4250ba2b007425f08711311790d5837aa8`，qcore、锁定 Nautilus a9acb694、默认精度 Debug、`CARGO_BUILD_JOBS=4`、`CARGO_PROFILE_DEV_DEBUG=0`、`CARGO_INCREMENTAL=0`、`RUSTFLAGS=-D warnings`、离线。

- 两套 ABI 的实际 LiveNode 夹具均验证启动范围仅选 RB，范围外 HC 历史成交缺费用，完整原生快照保留该会话 OrderRef 105。RB 隔离开平单使用 106、107，成交、账户和持仓断言通过。另一个场景中范围外当前会话引用 `BAD` 不可用于数字分配，RB 启动报告可用，提交在实际发送前拒绝，原生报撤调用均为零。
- 工作单恢复中，原生平仓 offset 与 Core 意图冲突、前一交易日活动单覆盖冲突分别保留标准报告，受影响合约撤单拒绝且没有原生报撤调用。命令范围与恢复阻塞在当前代次内有效；物理投影对未确定的持仓/冻结仍保持保守约束，共享资金的未知费用仍限制开仓。

| 离线命令 | CTP | OpenCTP |
| --- | --- | --- |
| `cargo test --locked --offline --no-default-features --features <family>,md-store --lib` | 550 通过、21 忽略 | 550 通过、21 忽略 |
| `python3 tests/regression/run-native-command-fixture.py --family <family> --startup-scope` | 7/7 | 7/7 |
| 同入口 `--working-recovery` | 7/7 | 7/7 |
| 同入口 `--canceled-fill-recovery` | 5/5 | 5/5 |
| 同入口 `--persistence` | 4/4 两进程场景 | 4/4 两进程场景 |

最终十项命令均退出 0；日志及状态表见本机 `test_data/local/evidence/validation/native-admission-scope.e7BNZC`，SHA256SUMS 全部核对通过，源码及测试 diff 与执行前一致。较早的 CTP 验证 `native-admission-scope.vR6wJw` 仅包含新增引用异常用例前的结果。本轮未执行无 SDK、完整项目驱动、Release、高精度和实际前置验证。公开客户端发送门禁仍关闭；跨市场生产准入、未知费用的标准恢复、真实结算、物理冻结覆盖和容量仍待验证。

## 2026-12-26：启动仓位报告契约收敛

基线 `b72e151`；实际验证源码及测试 diff SHA-256 `9bd7c085bac2335ce9e39a087427841b405e3a79e900acbf0b63c6eaddc92be1`，qcore、Rust 1.100.1、锁定 Nautilus a9acb694、默认精度 Debug、`CARGO_BUILD_JOBS=4`、`CARGO_PROFILE_DEV_DEBUG=0`、`CARGO_INCREMENTAL=0`、`RUSTFLAGS=-D warnings`、离线。非测试发送门禁保持关闭。

- 首先在原 guard 添加实际 Core 消费测试，复现 `CTP physical and Core gross positions differ`（退出 101）。显式 2 手/Flat 现在生成标准报告，Core 在禁止合成纠正时确认未解决仓位，并保留已记入的订单、成交及经济数据。保留遗漏非零敞口、负方向预计敞口及净量一致但双向 gross 无法表达的限制。
- 两套 ABI 新增真实 LiveNode 启动范围夹具：原生实际开仓 1 手与手续费 3.1062 CNY，持仓快照分别为 2 手和显式零仓。Core 各入账一笔真实成交及原始费估算、保留 1 手仓位，随后因 `Unresolved positions during startup reconciliation` 拒绝启动策略；无原生报撤或虚构纠正。原范围外未知费用、范围内缺费用拒绝及迟到成交恢复判据仍通过。
- 首轮双 SDK 库各 549 通过、1 失败、21 忽略；失败均为 2027 年日历扩展后旧 Data 测试把 2026-12-31 当作未知覆盖。负例改用现有固定测试日历，保持失败断言，无 Data 运行逻辑改动。

| 离线命令 | CTP | OpenCTP |
| --- | --- | --- |
| `cargo test --locked --offline --no-default-features --features <family>,md-store --lib` | 550 通过、21 忽略 | 550 通过、21 忽略 |
| `python3 tests/regression/run-native-command-fixture.py --family <family> --startup-scope` | 5/5 | 5/5 |
| 同入口 `--canceled-fill-recovery` | 5/5 | 5/5 |
| 同入口 `--persistence` | 4/4 两进程场景 | 4/4 两进程场景 |
| `cargo test --locked --offline --no-default-features` | 75 通过、1 忽略（无 SDK） | — |

最终九项命令均退出 0。原基线和首轮证据 `test_data/local/evidence/validation/startup-position-scope.ijPhyi` 单独保留；最终日志 `test_data/local/evidence/validation/startup-position-scope.MQnUQc`，SHA256SUMS 逐项通过，源码及测试 diff 与执行前一致。宿主须显式 `generate_missing_orders=false`、`filter_position_reports=false`；公开 Core factory API 不暴露该全局配置，不能由 Adapter 强制。未运行完整项目驱动、Release、高精度或真实前置，经济事实及生产发送准入仍未验收。

## 2026-12-26：Execution 生产就绪复审

源码 `2f4041e18d1a3859ac377fd09668f8c8a0d801e7`，锁定 Nautilus a9acb694，qcore、Rust 1.100.1、Debug、默认精度、`--locked --offline`、`RUSTFLAGS=-D warnings`，无实际柜台连接。

| 命令（分别使用 `ctp,md-store` 和 `openctp,md-store`） | CTP | OpenCTP |
| --- | --- | --- |
| `cargo test --locked --offline --no-default-features --features <family>,md-store --lib execution::` | 95 通过、11 忽略 | 95 通过、11 忽略 |
| 同配置 `--lib factories::tests::execution_factory_requires_unresolved_order_retention` | 1/1 | 1/1 |

证据存于本机 `test_data/local/evidence/validation/execution-readiness.MGbsw9`，状态表及 SHA256SUMS 均核对通过。静态复核锁定 Adapter Guide、ExecutionClient、factory builder、ExecutionEngine、LiveNode、ExecutionManager 及 TC-E84–E89 的分工和错误路径；[上游契约](../architecture/nautilus-adapter-contract-study.md) 和[上线清单](production-readiness.md)已补充报告有效性与 Core 应用、隔离命令 scope、未知费用及恢复的具体实施判据。库回归保留现有边界，未运行 ignored Native 命令场景，未改变生产发送、经济投影或对账行为。

## 2026-12-26：GM 2027 年计划交易日历

- GM 3.0.193 年度采集首次终端连接失败（1001），重试成功；SHFE 267、INE 69、DCE 255、CZCE 274、CFFEX 32、GFEX 59 个年度重叠合约，INE.ec2702 单查为空，其他 EC 合约提供同品种时段；无 pending 品种。
- 六所各 243 个交易日；SHFE、INE、DCE、CZCE 各 236 个夜盘锚点，CFFEX、GFEX 无夜盘。逐日核对年度休市安排和节前夜盘锚点通过。保留 2026 年模板及归属，追加 2027 年有效区间。CFFEX 股指/国债覆盖分别至 9 月 17 日/9 月 10 日，GFEX PD/PT 至 12 月 14 日，INE EC 至 12 月 27 日；DCE L-F、PP-F、V-F 缺失年度归属。2027 年末自然日夜盘覆盖仍需 2028 年事实。
- 本地原始归档（Git 忽略）`test_data/local/evidence/validation/calendar/run-20261226-2027/gm-calendar.tar.gz`，SHA-256 `78e469995cea0aca6cc63cc78988ff2ff16de90907cf3f1538d1b17c63d030dd`；同一归档离线重生成的 12 份 TOML 和报告逐字节一致。
- Python 生成器测试 29/29；现有本机 `target/debug/ctp-calendar` 对独立候选和合并配置均加载通过，SHFE RB `2026-12-31` 至 `2027-12-30` 覆盖通过，`2026-12-31T21:00:00+08:00` 返回 closed。`cargo test --locked --offline --no-default-features --test calendar` 退出 101，本机缺锁定 Nautilus a9acb694 checkout，未重新编译 Rust 消费端；跨年覆盖断言已同步更新，随后 qcore 补验 12/12 通过，见下节。后续临时调整、品种新挂牌及缺失覆盖仍需验证；未连接 CTP 前置。

## 2026-12-26：Nautilus a9acb694 依赖升级离线回归

执行源码 [12cb1bcc](https://github.com/ligl/nautilus_ctp/commit/12cb1bccae698ce4fdce132c0007ed3a226313d1)，Nautilus 0.71.0 / a9acb694，与 Capitus develop [6520e04e](https://github.com/ligl/capitus/commit/6520e04e362b12d786f30d70200d83f8d9bcfb12) 使用同一实际 Git 来源。Linux x86-64 云环境、Rust 1.100.1、Debug、锁定依赖、无实际柜台连接。

| 执行命令 / 范围 | 实际结果 |
| --- | --- |
| `CARGO_NET_OFFLINE=true bash test.sh --full` | 外层 12 个命令通过、2 个失败、11 个预定延期或生产准入阻塞。无 SDK Rust 75 项通过、1 忽略；CTP / OpenCTP 默认精度各 582 项通过、21 忽略。Execution/Account 31 项命令通过（含本轮 Redis 跨进程恢复），MD Recovery 11 项通过，双 SDK Provider 构建及生命周期/发现均通过，Data 子驱动 27 项通过、0 失败。 |
| `cargo test --locked --offline --features md-store,high-precision --no-fail-fast` | 594 项通过、0 失败、22 个原定忽略。 |
| `cargo test --locked --offline --no-default-features --features openctp,md-store,high-precision --no-fail-fast` | 594 项通过、0 失败、22 个原定忽略。 |

全量驱动退出码为 1；原厂 CTP 与 OpenCTP 的 `native_two_contracts_during_history_requests` 均在云端报 `Operation not permitted (os error 1)`，未完成历史并发证明。随后在 qcore 以包含新年度日历、Adapter 和夹具源码相同的提交补验，见下节。之前版本的 qcore 成功记录不能替代本轮。高精度是 Rust 测试矩阵，不是高精度完整原生夹具或 Release 性能验收。没有修改上游 Core、没有绕过测试、没有接入真实或模拟交易柜台。生产准入边界保持不变。

## qcore 补验：b3afb42（2026-12-26，上海时间）

本机 Ubuntu 26.04 / Rust 1.100.1 / 默认精度 Debug，`--locked --offline`，`CARGO_BUILD_JOBS=4`、`CARGO_PROFILE_DEV_DEBUG=0`、`CARGO_INCREMENTAL=0`、`RUSTFLAGS=-D warnings`。开始时 `HEAD=b3afb42e70a7a524eeda60b659251dd045c68eaf`，相比 `12cb1bc` 无 Adapter 源码、Cargo 清单/锁或回归夹具变更，新增年度日历和相应断言；运行期间仅提交行情审计文档。

| 命令 | 结果 |
| --- | --- |
| `cargo test --locked --offline --no-default-features --features ctp,md-store --lib --no-run` | EXIT_0 |
| `python3 tests/regression/run-native-command-fixture.py --family ctp --md-history-overlap` | PASS，1 项通过，0 失败 |
| `cargo test --locked --offline --no-default-features --features openctp,md-store --lib --no-run` | EXIT_0 |
| `python3 tests/regression/run-native-command-fixture.py --family openctp --md-history-overlap` | PASS，1 项通过，0 失败 |
| `cargo test --locked --offline --no-default-features --test calendar` | 12/12，0 失败，含跨年覆盖断言 |

两 ABI 均观察到 `Fixture MD delivered four callbacks during pending history requests` 和 `CTP history overlap PASS`，补齐本次 Nautilus 升级云端两项 EPERM 验证缺口。和原全量驱动结果分别记录，其他延期和生产阻塞未发生变化。本地证据 `test_data/local/evidence/validation/qcore-latest.Di5yEz`，`SHA256SUMS` 全部核对通过；前一轮 `qcore-latest.be4eO1` 未形成完成结果，未计入通过。未接入真实 SDK 前置，未执行 Release 性能验收。

## CtpBar 消费会话：2026-12-26 定向验证

默认原厂 CTP 6.7.13、默认精度、Debug，启用 `md-store`，无柜台连接。以下是本次阶段验证，不代替双 SDK 或高精度全量回归。

| 离线命令 | 结果与边界 |
| --- | --- |
| `cargo test --locked --offline --features md-store --lib warmup::` | 8/8。真实 DataEngine、CTP Replay 客户端、Parquet Store 和 4 个原生消费者共用行情：预热者去重交付，普通消费者不受影响，提前关闭者不被迟到响应重新打开，历史不完整者收到 2 条部分载荷但交付 0 条；部分历史及运行期缺口失败立即释放其订阅，不影响普通消费者。另验证历史合约可见时刻、多周期、缺口与休市、错误身份、溢出和冲突重复。 |
| `cargo test --locked --offline --features md-store --lib history_source::contract::` | 4/4。只选最近可见版本；同一初始化时刻定义冲突拒绝，跨时刻非行情属性可变，行情事实及定点精度不能漂移。 |

此阶段在隔离构建副本中使用锁定 revision 的 Nautilus / ctp2rs 源码，registry 的 437 个包名称、版本、来源和校验和均与仓库锁一致。仓库清单与锁未改。未测试实盘、OpenCTP、高精度或完整矩阵。

## 最近离线专项回归：2026-12-24

以下按实际源码提交分别记录，不与旧全量回归累加。Rust 1.100.1 / Linux x86-64，锁定依赖离线，未连接柜台。

| 提交及范围 | 实际结果 | 证据限制 |
| --- | --- | --- |
| `09665975`：Data、Execution、Native、工具联合重构源码 | 裸无 SDK 26；md-store 无 SDK 常规/高精度各 33；CTP/OpenCTP 库各 538（各 21 忽略）；独立 Store 两族各 10（各 2 忽略）；CTP 高精度 reconcile/history 7（1 忽略）；两族 quote-event 定向各 2 通过 | 557 个原库测试实例（含忽略）按 130 个测试组路径映射逐项核对无遗漏；新增录制队列职责与 MD 布局测试。常规 Debug，不将其视为 Release 性能或实际 SDK/柜台验收。 |
| `a7424c45`：SDK 无关 Bar 计划模块归属 | 裸无 SDK 26 项；无 SDK md-store 常规/高精度各 33 项；CTP/OpenCTP 库各 536 项（各 21 忽略）；CTP/OpenCTP/CTP 高精度 reconcile 各 4 项，均通过 | 4 个跨目录 path 声明移除；规划器函数、字段和测试主体经逐字节核对仅改变导入及可见性。无 SDK 裸/常规/高精度严格 Clippy 通过；双 SDK 仍有此前 17 条结构诊断，未新增或豁免。 |
| `a0ee577a` 局部 Clippy 清理 | 无 SDK 常规/高精度各 33 项；CTP/OpenCTP 各 536 项（各 21 忽略）；三组 reconcile 各 4 项通过；无 SDK 双精度严格 Clippy 通过 | 34 条局部诊断消除，剩余 17 条结构诊断纳入后续阶段；没有新诊断、没有 lint 豁免，依赖及锁不变。 |
| `212e723c`（基线 `aca7ea08`）Recorder / Aggregate 共用合约版本写入 | 基线新增聚合测试复现 `Conflicting futures definition for rb2701-XSGE.CTP`；修复后无 SDK 常规/高精度各 33、CTP/OpenCTP 库各 536（各 21 项原定忽略）、CTP/OpenCTP/CTP 高精度 `ctp-md-store --test reconcile` 各 4 项通过，零失败 | 临时真实 Parquet：旧版本保留、新版本入库、重复写文件字节不变、冲突不发布 Bar、并发的同版本冲突中仅一方成功。Debug，`--locked --offline`，`RUSTFLAGS=-D warnings`；无柜台、完整原生夹具或 Release 验证。 |
| [`9aacd66b`](https://github.com/ligl/nautilus_ctp/commit/9aacd66bdba394198ebbb099cf4c7b99e7fdecbf) SDK 无关历史窗口规划及 CtpBar 消费接入 | 原厂 CTP / OpenCTP 各 531 项库测试通过，21 项原定忽略 | 库回归，不是全量项目驱动；计划覆盖不等于已发生的行情。 |
| [`b36768c4`](https://github.com/ligl/nautilus_ctp/commit/b36768c48ac2b4efbd4afcd1c243a696c3634cd5) Recorder 合约版本 | 无 SDK `md-store` 库 33 项通过，0 忽略；CTP / OpenCTP 各 536 项库测试通过，21 项原定忽略；Recorder 高精度新增回归 5/5 | 临时真实 Parquet Catalog 的独立录制/重启、幂等和冲突回归；未重跑完整原生夹具、历史并发或 Release 性能。 |
| Capitus [`71a75ed6`](https://github.com/ligl/capitus/commit/71a75ed6dda14fc2d0fc610fe41e9afcfe7a16a2) / [`edb92ef9`](https://github.com/ligl/capitus/commit/edb92ef9f6c3c4c3ae741cc21b57f45550836658) | 前者 Data 标准精度 38、高精度 39 项通过（CTP 1m/日线临时 Catalog 到 SQLite v2）；后者仅同步 Adapter revision 和锁，Data、Strategy、Node 两套 SDK 编译通过 | 消费方离线合成样本与编译，不证明实际期货数据覆盖、柜台结算或生产放行。 |

联合重构源码 `09665975` 的 Python 离线回归：Goldminer 97、日历生成器 29、采集统计 11 项通过；独立 Capture 的 TTS / SimNow / LocalCTP 库各 11 / 23 / 6 项通过，三族 bin 编译、严格 Clippy 通过。根包裸无 SDK、md-store 无 SDK 双精度严格 Clippy 通过。原 51 条去重诊断中的 49 条已修正；其余两条为同一 MD 内联载荷的体积诊断，经明确批准在 `e64a596a` 以带原因的精确 `#[expect(clippy::large_enum_variant)]` 声明设计例外，未修改队列或引入 Box。该提交双 SDK Adapter 库与测试、独立 Store 双 SDK 及 CTP 高精度 `--all-targets` 严格 Clippy 均通过，没有其他新增豁免。Rust 1.100.1 x86-64 两族 `RawMarketData/MdEvent/Event` 各 880 字节，两个 wrapper 的构造无额外分配；定向测试不包含队列分块分配、FFI 或 SDK。Cargo 清单、两份 Cargo.lock 未改，布局检查通过。

提交 `212e723c` 的严格 Clippy **未通过**：无 SDK 库测试 9 条、CTP/OpenCTP 库测试各 50 条，独立 reconcile 的 Clippy 在 Adapter 生产库的 30 条诊断处停止；无 SDK 高精度在生产库 5 条诊断处停止。单独在基线 `aca7ea08` 复跑无 SDK 和 CTP 的 Clippy，诊断文件及类别的集合和次数均相同（未新增已报告的诊断）。合计 51 条去重存量诊断、22 个文件，包含 34 条局部清理项及 17 条类型/参数/表示结构问题，未豁免或降低门禁。该提交所有修改的 Rust 文件格式校验通过，整仓格式仍有 64 个未触及文件的既有差异；根锁和依赖清单未修改。

Recorder 测试细节及复跑命令见[行情验收](data-acceptance.md#recorder-合约版本回归2026-12-24)。未连接柜台；全量回归另见下节。

## 最新全量离线回归：234ebf62（2026-12-24）

- 实际运行本地提交 `fdb11d524e0693f66f9b653123ded1b4de2b2d26`，发布对应的 [`234ebf62`](https://github.com/ligl/nautilus_ctp/commit/234ebf62cd4ea5fdb2c869058aa62501769284e8)；二者树完全一致（`1ca29857bc55613d65d809b6f8c0729e1a77ce45`）。其后仅加入经批准的两个 MD Clippy 注解和验证文档，不改变运行逻辑。Rust 1.100.1 / Linux x86-64，`CARGO_NET_OFFLINE=true bash test.sh --full`，Debug、锁定依赖、4 个编译作业、`RUSTFLAGS=-D warnings`，无真实或仿真柜台连接。
- **顶层退出码 1：14 个实际执行项中 12 个 EXIT_0、2 个 EXIT_1。** 两项 CTP/OpenCTP 历史并发夹具均在 `UnixDatagram::bind` 处报 `EPERM`（Operation not permitted），独立 Unix datagram socket 探针复现同一环境限制。该云端运行未验证这两项历史并发，不计为通过；随后 qcore 补验结果见下节。另有 9 个 DEFERRED、2 个 BLOCKED，生产准入仍关闭。
- Execution / Account：29 个实际分项通过；两族普通 Rust 测试各 572 项（各 21 项原定忽略），Native 命令场景各 72/72；两族 read-only、启动范围、迟到成交、周期双向及显式零仓、原生费率 scope 均通过。2 项跨进程 Core 持久化因该环境缺少 redis-server 延期，18 项旧入口按原计划延期。
- MD Recovery 11/11、Provider 6/6、Data Regression 27/27、Data Closeout 3/3 实际分项通过。未启用 Release 性能/Soak，未提供外部实采样本；这些延期不计作通过。实际 CTP/OpenCTP SDK 和真实资金、结算及生产发单证据仍缺失。
- 证据归档 `nautilus-ctp-maintenance-validation.zip`（581,853 字节；SHA-256 `0b442ba64d69f9c43ef1ddac7900942705837bde720817cf4e6b730a2905f240`），顶层 `SHA256SUMS` 逐项核验通过；包含全量及独立验证记录，原始日志不入 Git。

## qcore 补充离线验收：083021c（2026-12-25，上海时间）

本机 Ubuntu 26.04 / Rust 1.100.1 / 默认精度 Debug，锁定依赖离线，`RUSTFLAGS=-D warnings`；首轮终端输出显示 `HEAD=083021c`，最后一项在同一工作目录单独复跑（编译并发降为 1，未再次打印 HEAD）。

| 云端未完成项 | CTP | OpenCTP |
| --- | --- | --- |
| 两合约历史查询与实时行情并发（`--md-history-overlap`） | PASS | PASS |
| 隔离 Redis 跨进程 Core 恢复（`--persistence`） | PASS | PASS |

- 两族历史并发各 1 项 Rust 测试通过；隔离 MD 夹具在历史请求待完成时交付四个回调，完整覆盖与故意缺失覆盖的终止均通过既定断言。
- 两族 Redis 恢复分别有四组明确 PASS（public-replay、r3-covered、两组 r4-rollover），每族八次 Rust 子测试通过。第一次 OpenCTP Redis 日志停于启动，未计通过；第二次单独复跑获得完整四组 PASS。
- **合并覆盖结论：四项云端环境阻塞/延期均由 qcore 补验通过。** 保留原云端全量驱动 12/14、退出码 1 的事实；不把两次运行合并为一次 EXIT_0，也不计入其他 DEFERRED / BLOCKED。Redis 运行时内存 overcommit 告警仍存在，但本次夹具通过；不因该告警推导验收失败。
- 输入为用户提供的两份终端输出；原始日志不入 Git。上述只是本地隔离 SDK 夹具及 Core 恢复证据，不代表真实 SDK、柜台经济事实或生产发送准入。

<a id="当前离线回归bc473ee"></a>

## 更早全量离线回归：bc473ee

- 提交 `bc473eeaeefeaa74f0244020a194b413362616c0`；Linux x86-64，Rust/Cargo 1.100.1，锁定依赖离线执行 `bash test.sh --full`，使用 Debug 断言、不生成调试符号、关闭增量，两个编译作业；未连接交易前置。
- 本次云端证据目录：`test_data/local/evidence/validation/project.sOw2br`，归档名 `nautilus-ctp-bc473ee-cloud-debug-evidence.zip`（含状态表、日志、环境及校验摘要，原始日志不入 Git）。执行与账户子报告：31 项实际执行，全部成功；另有 18 项旧入口延期。两套 SDK 各通过 570 项普通 Rust 测试（21 项原定忽略），各通过 72 个 Native 命令场景；只读 LiveNode、启动范围、迟到成交、双向及显式零仓的周期查询、Redis 跨进程恢复均通过。行情恢复子报告 11/11，Provider 构建、生命周期、合约发现 6/6，Data Regression 27/27，Data Closeout 最后实时恢复用例亦通过。
- CTP、OpenCTP 的 MD 历史并发用例本次均为 `EXIT_1`。云环境禁止创建 Unix 数据报套接字（`EPERM`），夹具在 `UnixDatagram::bind` 阶段失败；此环境无法验证该场景，不能计入通过。它不是已证实的 Adapter 数据错误。两套 Provider 夹具已通过。
- **整批状态：退出码 1。** 顶层 14 项实际执行中 12 项 `EXIT_0`、2 项 `EXIT_1`（上述云环境历史并发限制）；另有 9 项 `DEFERRED`、2 项 `BLOCKED`，未执行的生产及原生证据门槛保持不变。工作树与锁文件未变更，根证据校验摘要核对通过。不把 Debug 结果当作 Release 性能证据，独立 store workspace 未执行普通测试矩阵。
- 独立格式检查 `cargo fmt --all -- --check` 退出 1，57 个文件、2,176 个格式差异块。该次 ABI 提交唯一修改的 Rust 文件在修改前后原有格式差异相同。本轮无 SDK 测试退出 0，但清单仍报告未使用依赖 `nautilus-live` 与 `tempfile` 两条警告。C++ 的 `-Werror`、Python 的 `-Werror` 只覆盖下述夹具，不等于全仓 Rust 无警告。

此前完整 Release 对应 **另一提交、另一 OpenCTP ABI**：`e2e706f` 顶层实际 14 项成功、9 项延期、2 项阻塞；原厂 6.7.13 和当时 OpenCTP 6.7.11 的库测试各 527 通过、21 忽略，[证据记录](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1376-L1382)。不可与本轮累加。

<a id="当前-sdk-边界"></a>

## SDK 边界（迁移前历史证据）

| 家族 | 工厂签名（Linux） | 版本见证 |
| --- | --- | --- |
| 原厂 CTP 6.7.13 | MD 四参、Trader 二参，最后一参接受 `production_mode` | 与原厂版本前缀匹配；夹具分别验证 true/false。 |
| OpenCTP TTS 6.7.2 | MD 三参、Trader 单参，没有该布尔参数 | 匹配 `openctp-tts v6.7.2`；原厂 `v6.7.2`、旧 TTS 6.7.11、相似版本不算。测试库标记 `openctp-tts v6.7.2_fixture`。 |

[供方 TTS 6.7.2 下载包](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1564-L1577)经 HTTP 获取，以下 SHA-256 标识实测字节，不是供方签名：

| 产物 | SHA-256 |
| --- | --- |
| ZIP | `2e03acaf1c608e10ae6a2ed339f884d3be3a77fb98fcd99ba50bdf4fbe2276dd` |
| Linux x86-64 MD 库 | `3bad22baec4c179b66e98e59bb1c2c881f94ffc7230ba54f4fd1a7c2ed683e3c` |
| Linux x86-64 Trader 库 | `d941a86d5c5126dc52766e30f8a89822f198569c9d955dc67cf6cd5bd0f1af5b` |

重新下载同一 ZIP 后包摘要一致，按包内 Linux 库重算了完整摘要；旧记录中的 Trader 摘要不完整，以上表为准。两库静态符号及版本字符串符合上表。供方与锁定头文件原始文本不同；同条件预处理后 MD 的 22,343 个 token、Trader 的 26,446 个 token 及宏定义一致。两族各四个原编码头文件核对 Git blob，四个 session/provider 夹具以 GCC 14.2 和 `-Werror` 编译通过，导出工厂不串 ABI，Python 验证 18/18。**均非供方二进制动态加载证据**；6.7.11 回调静默期记录不能替代 6.7.2 实际 Release/回调时序验证。

## 原生事实与未闭合的经济问题

| 已观察 | 不能由此推出 |
| --- | --- |
| 原厂 SimNow 六所各一组单手挂平、撤单与冻结释放，6/6；CFFEX 样本的申报费用可在未成交时单独发生。[记录](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L834-L844) | 不能把冻结手续费当最终实收，也不能推断所有多笔、部分成交及混仓场景。 |
| 2026-12-15 原厂仿真环境只读调查：六所 849 合约；189 个精确费率请求有 187 个有效响应，分层矩阵 37/72 格观察到费率，35 格无样本。前一日结算两次正文相同，但分片序号全零，严格完整性核验阻塞；确认记录的账户和币种作用域未证。[记录](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1186-L1203) | 费率观察不等于逐笔及最终费用，收到结算正文不等于确认完成。 |
| 同次阶段的 SimNow `m2701` 留样最后一次只读核对：实际 Trader day 20261215，今多 2、昨 0、无活动单和冻结。TTS 的另一留样观察到次日两合约变昨仓，但明细投资单元不一致，随后 RESTART 退出 139。[SimNow](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1197-L1203) · [TTS](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1162-L1174) | 不代表当前账户仍具同一持仓；不能据此重下单、清仓、放宽投资单元范围或认定 Core 跨日恢复成功。 |

详见[原生身份与覆盖复核](ctp-6713-native-evidence-review.md)及[费用证据](ctp-6713-commission-verification.md)。缺真实费用、原始身份或窗口覆盖时仍按未知处理。

## 六所行情语义审计工具（2026-12-26）

- 扩展 RB 专用离线原生分窗审计为六所合约限定、原生定义与业务日历驱动的诊断工具，新增量额单位候选、竞价/跨阶段观测、分窗回退及输入 SHA 记录。现有生产 Bar 准入与聚合语义未改。
- `python3 tests/regression/test-research-native-boundary-latency.py` 10/10；依赖其入口的 `python3 tests/regression/test-research-native-close-policies.py` 6/6，均通过。合成夹具不替代真实行情。本机六所日盘采集补验结果见下节；该工具变更阶段未连接柜台、未运行 Rust 或完整回归。

### qcore 六所实际行情审计补验（2026-12-26）

源码 `b3afb42`，使用既有九合约原厂 SimNow 下午采集及独立成功结束的原生 Instrument 查询，9/9 退出 0（`DIAGNOSTIC_ONLY`），共 59,551 帧；首轮未提供 Instrument 证据的 9 项退出 2，随后补入真实查询复跑。两种分窗候选在五周期均未观察到映射回退，CZCE MA 与 INE SC 的量额候选存在显著不匹配，未观察竞价/夜盘，真实市场 Bar 最终性仍待验。详见[行情分项及证据](data-acceptance.md#qcore-实际离线审计2026-12-26)。未改变生产聚合策略或连接外部柜台。

## 既有里程碑索引

### Nautilus 0.71.0 升级（2026-12-18）

[锁定来源、消费者和 EMA 历史/实时接缝](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1286-L1292)。该次还不是当前 OpenCTP 6.7.2 的 SDK 验收。

### ctp-md-store 阶段 0：基线与接口验证

[Catalog 分区、同时间快照重数和恢复接口](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1428-L1442)。

### ctp-md-store 阶段 1：独立录制和盘中分钟 Bar

[录制与封口、断线和恢复](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1444-L1457)。 后续 [Recorder 合约版本回归](data-acceptance.md#recorder-合约版本回归2026-12-24) 验证跨次录制保留独立初始化时刻的合约定义及同版本冲突检查。

### ctp-md-store 阶段 2：Live 预热和 Backtest

[同库查询与历史可见性](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1459-L1472)。现行实现已统一持久化 CtpBar，标准 Bar 是同分区的 OHLCV 投影；详见[存储设计](../design/ctp-md-store.md)、[行情验收](data-acceptance.md)及[双 SDK CtpBar 定向记录](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1554-L1562)。

[历史索引](history.md)保留阶段原文、输入身份与原始日志去向；不得据旧候选恢复已退役的发送门禁或生产设计。
