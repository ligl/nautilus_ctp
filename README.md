# nautilus_ctp

[NautilusTrader](https://github.com/nautechsystems/nautilus_trader) 的原生 Rust Adapter，为 Nautilus 提供中国期货市场的数据与交易能力。它不是 CTP 柜台的完整业务适配器或独立交易系统。

项目通过 [ctp2rs](https://github.com/pseudocodes/ctp2rs) 接入 CTP / OpenCTP，以 NautilusTrader 的标准 DataClient、ExecutionClient、InstrumentProvider、命令、事件及报告契约为目标，将 CTP 提供的外部事实与能力转换为符合 Nautilus 语义、且遵守市场约束的行情与交易接口。项目独立于 NautilusTrader 上游，不修改 Core，不依赖 Python 运行时。

> **开发状态（2026-12-14）：** `eb42ca2` 双 SDK 各 479 个单元测试通过（0 failed / 13 ignored），全量离线回归实际执行项 12/12 EXIT_0，Data 六组配对 A/B、独立 M5 和 Allocation 已采集并审查。集中 Hot Path 优化结束；M4 补充离线专项在 873a1ce、050b3a7、ae89308、57427f0 累计双 SDK 18/18 PASS，计划内离线范围收尾。保留 Data、Calendar、Provider 的已验证边界。生产交易仍关闭；最近全量回归的 9 项 deferred、2 项 blocked 不自动改判，隔离 SDK fixture 不等同于生产权限。详见[当前验收记录](docs/testing/trader-checkpoint.md)。

完整文档导航：[docs/README.md](docs/README.md)。

## Features

### Market Data

- 支持 SHFE（上期所）、INE（能源中心）、DCE（大商所）、CZCE（郑商所）、CFFEX（中金所）、GFEX（广期所）的已配置期货合约。
- 原生 MD 登录、订阅管理、多前置顺序故障切换与重连恢复。
- 合约定义查询与期货合约元数据映射，支持通过 InstrumentProvider 加载。
- 基于 CTP 行情快照的统一数据投影：

  | 数据类型 | 语义 |
  | --- | --- |
  | `CtpTick` | CTP 原生行情快照的 Rust 领域表示 |
  | `CtpBar` | 同源标准 Bar 加最后被接纳的整数手持仓量，按需双发布 |
  | `QuoteTick` | 最优买卖报价 |
  | `TradeTick` | 基于可信累计成交量差与 LastPrice 的快照衍生成交 |
  | `OrderBookDepth` | 有效盘口深度 |
  | `OrderBookDeltas` | 快照之间的盘口变化 |
  | `Bar` | 由 Adapter 按 CTP 交易规则聚合的 External Bar |

- 自有交易日历与 K 线聚合，处理夜盘、业务交易日、休市间隔、跨时段窗口及稀疏行情。
- Live 与 Replay 共享行情投影逻辑，历史回放使用虚拟时钟。

CTP 行情不是交易所逐笔成交流。因此衍生 TradeTick 不代表真实逐笔成交，Bar 也不能保证还原所有交易所逐笔价格路径。CTP SDK 无历史 Bar 查询接口。启用 `md-store` 后，Live 和 Replay 从 Nautilus Catalog 响应标准 Bar 和 CtpBar 历史请求。详见 [CtpBar 验收](docs/testing/data-acceptance.md#ctpbar-离线实施与验收)。

### Execution

| 能力 | 当前状态 |
| --- | --- |
| Trader 登录、身份认证、CNY 资金账户绑定 | 已实现 |
| 资金账户初始化、原生经济事实映射 | 已实现 |
| 保证金率、手续费率及柜台交易参数查询 | 启动预取与隔离按需使用同一精确手续费查询；保证金率/柜台参数保留独立采集工具，不作为手续费前提；获取机制双 SDK 46/46 已验；真实作用域和有效期未闭合 |
| 原生委托、成交、持仓查询 | 标准报告使用这三类原生事实；持仓明细仅为独立研究采集，不再属于运行期查询链路 |
| 启动与按需对账 | 公开只读客户端可按需重复生成无时间窗口的 MassStatus，同一连接只安装一次私有回报路由。支持已确认身份的订单状态差异，历史费用和双向持仓仍受限 |
| Trader 断线重连 | 公开只读启动前重连刷新账户、隔离旧代。活动路由失联后由宿主显式重连并重新对账。已用双 SDK 验证同日离线撤单，不自动恢复交易 |
| 今昨仓、实时可平量与自动平仓 | 六所 dated/undated 表达、分配及原生字段合成投影；SHFE 隔离 LiveNode 取得有限执行证据，真实六所冻结与生产准入未验收 |
| 成交手续费 | 六所普通投机期货的可表达费用事实可经标准 FillReport 交给 Core；真实费率作用域/时点、混合计费依据、历史缺费及 GFEX 规则未闭合，不等于六所生产执行支持 |
| 报单、撤单 | 仅隔离 SDK fixture，公开配置不开放发送；恢复历史归属标准报告，原生成交证据共用 ExecutionRoutes；标准费用规则与发送准入分离，M2 双 SDK 回归 270/270 已验（`5e729d6`） |
| 委托、成交、持仓报告 | 独立标准 ExecutionReportTask；当前登录交易日、真实作用域及可表达事实，已取得有限场景离线证据 |
| 单笔委托查询 | 标准 ExecutionReportTask 与 QueryOrder；已知柜台身份，隔离 fixture 还覆盖同代未决原生选择器，双 SDK 隔离验证通过 |
| 改单、全部撤单及批量撤单 | 单笔及批量改单明确拒绝（不发送）；全部撤单及批量撤单已获双 SDK 隔离验证，生产不开放；标准 OrderList 仅有隔离显式平仓候选 |
| Nautilus 标准对账及执行能力验收 | 有限真实差异与已覆盖历史通过集中离线验证；清理修订全量离线回归完成，生产验收尚未完成 |

当前 MassStatus 仍受历史费用来源、缺行覆盖及 Core 双向 gross/经济修正的表达限制；这些是待验证能力边界，不是标准报告的目标契约。不支持缺失历史、未知成交或未确认订单身份恢复，不生成虚假空仓报告，也不虚构逐笔手续费。已确认身份优先使用 Core 订单索引；未确认且缺少权威关联的订单保持未决。生产路径不维护独立身份文件；旧历史及逐笔费用导入配置与接口已移除，现存历史文件不会被自动删除。标准 Reconciliation 使用 Nautilus 的公开机制，不能将此前已删除的恢复实现及其试验结果计入当前验收。旧文件身份账本及其专用持久化测试已删除；独立原生协议诊断保留，Core 持久化和执行行为由标准 LiveNode/Redis 测试覆盖。

`AccountState.info` 保留 CTP 专用账户事实（`ctp_account`）和可选费率观测（`ctp_rates`）。费率是账户作用域内的经济事实，不覆盖公共 Instrument 定义；费率估算不等同于权威逐笔费用。

**当前主线（2026-12-14）：** 已完成[总规范 §13.57–13.73](docs/architecture/ctp-refactoring-implementation.md) 的规划静态审查范围与后续集中 Hot Path 候选验收（见 [checkpoint](docs/testing/trader-checkpoint.md)）。冻结 `eb42ca2` 为已测本地实现基线；M4 计划内离线恢复、停机、查询连续性和 receipt/fill 交接专项已收尾，保留未知历史费用、缺失身份、历史窗口、gross position 和上游停机/经济修正限制。恢复 M3 原生经济事实主线：已有六所日内费率/单手冻结与非空 QUICK/RESTART 实证不重复；优先实际跨交易日混仓、结算实收和费率有效性，SimNow 仿真环境 跨日种子此前因连接超时未建立。在线验证须独立授权，真实事实不足时保持门禁。M5 正式比较器输出、两个独立 allocation 断言和尾延迟根因隔离仍未补齐，不因已完成局部优化解除生产门禁。

在 `CtpExecutionClientConfig.rate_instruments` 中列出启动时预取手续费率的合约（例如 `rb2701-XSGE.CTP`）。空列表关闭预取；隔离开仓报单必须具备当前会话已验证的适用费率，否则本地拒绝，不在报单路径临时查询合约或费率。`ctp_rates` 使用既有 schema 2，`broker_params` 和每合约 `margin` 为 null，表示没有执行这些诊断查询；如需实际保证金率和柜台参数，使用独立 ctp-capture 工具。完整空手续费响应不添加费率、不妨碍已验证的资金报告；协议或作用域失败仍按会话失效契约处理。新成交的费用按原始费率计算，保留 Nautilus Money 可精确表达的金额。策略通过 Core 的 OrderFilled、Order、Position 和 Portfolio 消费，账户余额仍以柜台报告为准。

- 私有成交回报与对账查询共用同一连接的观测费率。只估算同一登录交易日、成交秒起点晚于费率观测的已配置投机期货成交。显式 Open、CloseToday、CloseYesterday 分别取开仓、平今、平仓档。普通 Close 分别用合约的平仓和平今费率按成交价计算每手费用。两档参数均有效且未舍入金额相等时即可估算。金额不同时，缺少今昨分配依据就无法确定费用。
- Core 已入账的成交按原费用重放。独立成交查询要求已确认的委托身份，并支持当前会话内带起止时间的查询。MassStatus 可凭完整原生委托及成交信息报告新增外部开仓。外部平仓的逻辑持仓归属交给 Core，未证明归属的历史平仓仍受限。
- 估算不能证明柜台日内未调费或结算实收。缺少必要费用时，标准 FillReport 无法表示未知金额，相关查询返回错误，私有回报处理失败会中止该会话。没有原费用的断线缺口不能用重连后的费率回填。

## Architecture

```text
                        NautilusTrader
              DataEngine / Cache / ExecutionEngine
                    /                   \
             DataClient           ExecutionClient
                 |                      |
      TradingCalendar / Projection   Account / Report Mapping
                 |                      |
      Native MD / Historical Replay   Native Trader
                 \                      /
                    ctp2rs / CTP SDK
```

主要设计原则：

- **Nautilus-centric**：Adapter 的第一服务对象是 Nautilus；以官方 Adapter 开发指南、原生领域契约、真实源码及官方实现为设计起点。CTP SDK 是外部数据来源、执行通道及约束，不是服务对象。
- **领域正确性与最小适配**：在遵守 CTP 市场事实的前提下，通过必要的组合、计算和语义转换满足 Nautilus 契约，不要求一一映射，不制造虚假事实，优先复用原生机制，不引入无必要的对象或重复状态。详见[最高设计原则](docs/development/ctp-adapter-development.md#最高设计原则nautilus-centric2026-12-12重申)。
- **职责边界**：Nautilus 决定标准市场数据、订单、持仓、账户、对账及生命周期；CTP 提供外部事实、执行能力与约束。Adapter 仅负责必要采集、映射和标准机制不能表达的最小附加事实。有效的柜台报告不因与 Core 不一致而成为无效报告；由标准 Reconciliation 处理可表达的差异。
- **身份一致性（2026-12-11 已确认目标契约）**：Live、Replay、Backtest 统一 Venue=CTP；真实交易所为合约属性，统一资金账户使用 CTP issuer，不为各交易所复制资金账户或另建多 Venue 兼容模式。InstrumentId 固定为 `<NormalizedContract>-<ExchangeMIC>.CTP`（如 `SR2701-XZCE.CTP`）；合约年月规范化细节、MIC 映射与迁移仍待验证；身份迁移已在代码中实施并取得集中回归证据，最终清理修订 `4cc020c` 全量离线回归通过。
- **可验证性**：使用独立语义实验、原生 SDK fixture、实际 Core 消费、历史回放和性能测试验证行为。

## Build

### Requirements

- Rust 1.100.1 或更高版本（Edition 2024）。
- 与编译 feature 匹配的 CTP SDK 动态库。ctp2rs 0.2.0 的绑定生成使用纯 Rust，不再需要 libclang。
- 对应交易所、品种及日期范围的交易日历。

| Cargo feature | SDK family | ABI |
| --- | --- | --- |
| `ctp`（默认） | 原厂 CTP | 6.7.13 |
| `openctp` | OpenCTP | 6.7.2 |
| 无默认 feature | 无原生 SDK 的公共模块 | — |

两个 SDK feature 互斥，不使用 `--all-features`。SDK family 与实际柜台环境是独立配置项，不代表交易权限。

当前 Manifest 固定 NautilusTrader [0.71.0 / 930aa1a2](https://github.com/nautechsystems/nautilus_trader/commit/930aa1a20ced4b7498718ba423657df951c94fa3) 与 ctp2rs [0.2.0 / c116be6](https://github.com/pseudocodes/ctp2rs/commit/c116be6813aded017e155e36daf77d3dda84b33a)。ctp2rs 0.2.0 移除了 CTP 6.7.11 feature；OpenCTP 构建改用上游支持的 6.7.2 绑定。此前基于 6.7.11 的证据不自动适用于新绑定。本地 6.7.2 库取自 ctp2rs 上游，但不是已核验的 TTS 发行包；SDK 版本探测和离线构建不代表前置兼容性。主工程及直接依赖 ctp2rs 的独立工具使用一致 revision。

当前锁定版的双 SDK、独立消费者和全量回归证据见 [Trader 检查点](docs/testing/trader-checkpoint.md#nautilus-0710-升级2026-12-18)。旧版 58bada0 的全量回归和[性能报告](docs/testing/s-performance-review-20261210.md)保留对应版本的验收记录。

```bash
# Original CTP
cargo build --locked

# OpenCTP
cargo build --locked --no-default-features --features openctp

# SDK-independent modules
cargo test --locked --no-default-features
```

## Integration

Adapter 通过公开的 Nautilus Rust factory 接入 `LiveNode`，无需修改上游代码。

| 公共接口 | 用途 |
| --- | --- |
| `CtpDataClientConfig` / `CtpDataClientFactory` | 实时行情接入 |
| `CtpExecutionClientConfig` / `CtpExecutionClientFactory` | 只读 Trader 接入 |
| `CtpInstrumentProvider` | 合约定义加载 |
| `TradingCalendar` | 业务交易日与交易时段查询 |
| `CtpReplayDataClient` / `CtpReplayDriver` | 历史快照回放 |

以已配置的 `CtpDataClientConfig` 和 `LiveNodeBuilder` 为例：

```rust
use nautilus_ctp::factories::CtpDataClientFactory;

let routing = data_config.routing();
let builder = builder.add_data_client_with_routing(
    None,
    Box::new(CtpDataClientFactory),
    Box::new(data_config),
    routing,
)?;
```

只读端到端示例用 `LiveNode` 加载期货合约和账户，完成启动对账，由 `DataActor` 请求已批准的历史 Bar，再消费第一根晚于历史截止时间的实时 Bar 并正常退出。历史与实时交接使用 Nautilus 的 `update_subscriptions`。 [ctp_livenode.rs](examples/ctp_livenode.rs)

以下命令分别用本地 SDK 夹具运行同一个示例。夹具生成临时配置、交易日历及历史输入。

```bash
python3 tests/regression/run-native-command-fixture.py --family ctp --read-only-example
python3 tests/regression/run-native-command-fixture.py --family openctp --read-only-example
```

正式柜台只读接入使用默认的 `ctp` feature。首次配置时，从模板复制一份私有的 `config/test-environments/ctp-production.local.toml`，再填入期货公司认可的 SDK 路径、MD/Trader 前置、账户与认证参数。模板预填 `environment = "Live"` 和 `production_mode = true`。`environment` 交给 Nautilus，`production_mode` 交给两种原生 API 的构造器，后者按期货公司提供的接入参数填写。 [正式柜台配置模板](config/test-environments/ctp-production.example.toml)

在 `md_fronts` 中按优先顺序列出同一行情服务的主备前置，Adapter 会在连接失败或会话可恢复地失效后尝试备用地址。`trader_front` 填一个交易前置，多前置自动切换列为待实现。两者均填写 `主机:端口`，IPv6 使用 `[IPv6]:端口`。示例调用 SDK 前补上 `tcp://`，已有 `tcp://` 前缀和旧的 `md_front` 单地址字段仍可读取。 [Adapter 上线清单](docs/testing/production-readiness.md)

```bash
(umask 077; set -C; cat config/test-environments/ctp-production.example.toml \
  > config/test-environments/ctp-production.local.toml)
```

将登录 `password` 和认证 `auth_code` 一并填入私有 TOML。`app_id` 与 `auth_code` 成对填写，文件权限设为 `0600`。`investor_id` 和 `native_account_id` 各自缺省或留空时使用 `user_id`，`account_id` 缺省或留空时生成 `CTP-<user_id>`。如果柜台使用独立的投资者或资金账号，填写对应字段；已有 Nautilus 账户记录时可保留原 `account_id`。

使用覆盖目标合约和交易日的日历，并在 `$NAUTILUS_PATH/catalog/` 准备 `CtpBar` 历史。预热目标使用一分钟外部 LAST Bar，历史窗口起止时间填写 Unix 秒。取得正式柜台只读连接授权后，从仓库根目录运行：

```bash
cargo run --locked --features md-store --example ctp_livenode
```

程序默认读取上述私有文件，缺少时直接报错。运行其他环境时可用 `-- --config <路径>` 指定对应的本地 TOML。OpenCTP 构建使用 `--no-default-features --features openctp,md-store`，并填对应环境的 SDK 和连接参数。示例接收预热后的第一根实时 Bar 即关闭，生产报撤单继续由 Adapter 的执行门禁控制。 [本地夹具的配置与历史示例](tests/regression/run-native-command-fixture.py)

行情、盘口和订阅诊断另见 [node_data_tester.rs](examples/node_data_tester.rs)。

**Trader 宿主配置（当前锁定 Nautilus 版本）：** CTP-only LiveNode 应保留 `reconciliation: true`，显式设置 `generate_missing_orders: false`、`reconciliation_lookback_mins: None`；若开启定期 open check，使用 `open_check_lookback_mins: None`。`reconciliation_instrument_ids` 可限定公开客户端的启动对账投影，空范围使用全账户。Core 默认允许生成缺失订单，`requires_authoritative_fills` 并不能全面阻止 position-only 合成成交。此为宿主全局策略，不由 Adapter 静默设置，多 Adapter 部署须评估其他 venue 的需求。详见[系统集成复审 §2.1](docs/testing/system-integration-review-20261214.md#21-宿主-livenode-的权威成交配置静态复审补充)。锁定 Core 的 Hosted 模式 `handle.stop()` 不唤醒启动对账中的等待，宿主须设置有限 `timeout_reconciliation`；Owned 模式的 SIGTERM 可以中断该等待。Running 阶段的报告等待取消与原生查询自身超时不同，已取得双 SDK 隔离验证。生产发送仍关闭。

### Configuration

- `CtpFrontConfig`：SDK 库路径、前置地址、SDK production mode。
- `CtpDataClientConfig`：合约列表、行情凭据、可选合约查询配置、连接超时、数据源模式、交易日历、可选的已批准本地 Bar 历史。
- `CtpExecutionClientConfig`：Trader 配置、显式交易所路由、Nautilus AccountId、原生 investor / funds account 身份及可选原生费率查询范围。不提供旧历史/费用导入配置。

MD 可配置同一逻辑行情服务的有序前置列表，运行中按故障证据切换，保留有效订阅意图；Trader 当前只支持单前置。Native 连接状态不等于行情新鲜度，也不等于可交易状态。Trader 的 SocketState 仅报告真实 front（ctp-trader-front），账户状态和交易就绪不使用虚拟 socket。

交易日历位于 [config/calendar](config/calendar)，按交易所保存 schedule.toml 与年度 TOML 文件。接入前必须核对所需年度、品种和交易时段覆盖；不将未知日历覆盖默认为全天交易。格式见 [Trading Calendar](docs/design/trading-calendar-format.md)。

测试环境配置见 [config/test-environments](config/test-environments)。真实凭据和 SDK 库应保存在本机，不提交至仓库。示例中的测试环境配置并非通用生产配置加载器。

## Project Structure

```text
src/
├── calendar/           # Trading calendar and session queries
├── common/             # Shared domain types and conversion
├── ctp_api/            # Native SDK boundary, sessions and callbacks
├── data.rs
├── data/               # Market data projections, Bars and Replay
├── execution.rs
├── execution/          # Account, native facts, standard reports and execution delivery
├── config.rs          # Client configuration
├── factories.rs       # Nautilus client factories
├── market_data.rs     # CtpTick and native market data types
└── provider.rs        # Instrument provider

config/calendar/       # Exchange/product trading calendars
examples/              # Nautilus integration examples
tests/                 # Unit/integration acceptance coverage
tools/                 # Market replay, native capture and developer tools
docs/                  # Domain contracts, design and evidence
```

## Testing

基础回归：

```bash
bash test.sh
bash test.sh --no-default-features --features openctp
bash test.sh --no-default-features
```

`test.sh` 转发 Cargo/test 参数，终端 Nautilus 日志保留 WARN/ERROR；默认使用 Debug（Cargo dev/test profile）。

完整离线回归：

```bash
bash test.sh --full            # Debug 正确性回归，不编译 Release
bash test.sh --full --release  # 额外启用 Release 性能基准和 Soak
```

默认全量回归保留多合约回放及已有录制数据的正确性测试；Release 专用性能/Soak 标记为 `DEFERRED_RELEASE_OPT_IN`，不视为通过。

默认自动定位锁定版本的双 ABI SDK headers，实时输出测试进度并保存日志。正式测试位于 `tests/regression/` 与 `tests/core-consumers/`；生产回放位于 `tools/market-replay/`。原生采集工具独立于默认测试。详见 [测试规范](docs/testing/README.md) 与 [历史归档](docs/testing/history.md)。EXIT_0 不等同生产可用，DEFERRED 不计通过。未经明确授权不得执行真实模拟或生产报撤单。

## Documentation

| 文档 | 内容 |
| --- | --- |
| [开发原则](docs/development/ctp-adapter-development.md) | 工程约束与上游参考原则 |
| [领域重构设计](docs/architecture/ctp-domain-refactoring.md) | CTP 领域边界与职责 |
| [编码设计规范](docs/architecture/ctp-refactoring-implementation.md) | 生产实现契约及不变量 |
| [交易日历](docs/design/trading-calendar-module.md) | Calendar 模块设计 |
| [Bar 聚合](docs/design/ctp-bar-aggregation.md) | K 线聚合语义 |
| [Data 验收](docs/testing/data-acceptance.md) | 行情能力、回归与证据边界 |
| [Trader 最终设计](docs/architecture/ctp-refactoring-implementation.md#13-trader-重构最终编码规范2026-12-10r0-设计收敛) | R0 目标契约与 R1 实施依据 |
| [当前清理与验收记录](docs/testing/trader-checkpoint.md) | C/S 阶段结果与 R1 验收门禁 |
| [验证索引](docs/testing/README.md) | 历史实验与可复现证据 |
| [测试环境](docs/development/test-environments.md) | SimNow / TTS / LocalCTP 的适用范围 |

本项目的目标是构建符合 CTP 业务语义、可维护且可验证的 NautilusTrader Adapter。开发验收、模拟环境验证和正式生产验收是不同的证据层级。

### 账户观测配置

`CtpExecutionClientConfig.account_refresh_interval` 为可选自动资金观测周期。`None` 保留活动触发和显式 QueryAccount；`Some(Duration)` 将活动合并至固定周期（从上次刷新结束计算，仍受 native pacing、命令优先及 SDK RTT 约束），不因订单/成交活动提前发自动查询。显式 QueryAccount 不受该周期限制。该配置影响资金时效与命令排队，不能保证严格实时，也不能消除正在执行的查询对后续命令的阻塞。配置示例中的 struct literal 须包含该字段。2026-12-14 调度修改尚待本机双 SDK 验证，旧版 `4a2639e` 的结果不作为当前实现验收。
