# nautilus_ctp

[NautilusTrader](https://github.com/nautechsystems/nautilus_trader) 的原生 Rust Adapter，为 Nautilus 提供中国期货市场的行情和交易接口。通过 [ctp2rs](https://github.com/pseudocodes/ctp2rs) 接入上期技术官方 CTP SDK，不修改上游 Core，也不依赖 Python 运行时。

**当前状态：** 行情投影、交易日历、合约查询、CtpBar 历史存储及标准历史请求已实现；Trader 公开接入保持只读，报撤单仅在隔离 SDK 测试中启用。独立回放、原厂 ABI 隔离验证、真实柜台经济事实与生产验收是不同的证据层级。具体结果、未决限制见 [当前验收记录](docs/testing/trader-checkpoint.md) 与 [上线清单](docs/testing/production-readiness.md)。

完整文档入口：[docs/README.md](docs/README.md)。

## 功能

### 行情与合约

- 支持 SHFE、INE、DCE、CZCE、CFFEX、GFEX 已配置的期货合约，使用 `CtpInstrumentProvider` 查询并加载合约定义。
- 原生 MD 登录、订阅、有序多前置故障切换与恢复；Live 和 Replay 共用投影逻辑，Replay 使用虚拟时钟。
- 自有交易日历和 Bar 聚合，处理夜盘、业务交易日、休市间隔、跨时段窗口及稀疏行情。

| 数据类型 | 语义 |
| --- | --- |
| `CtpTick` | CTP 原生快照的 Rust 领域表示 |
| `QuoteTick` | 最优买卖报价 |
| `TradeTick` | 基于可信累计成交量差与 LastPrice 的快照衍生成交 |
| `OrderBookDepth` | 有效盘口深度 |
| `OrderBookDeltas` | 快照之间的盘口变化 |
| `Bar` | 按 CTP 交易时段规则聚合的 Nautilus External Bar |
| `CtpBar` | 同源标准 Bar 加有效的整数手持仓量 |

CTP 快照不是交易所逐笔成交流，衍生 TradeTick 不等同于逐笔成交；Bar 不能保证还原交易所的全部逐笔价格路径。标准 Bar 可以发布而相应持仓量不满足 CtpBar 条件，此时不发布或记录该 CtpBar。

### 历史与实时录制

CTP SDK 不提供历史 Bar 请求。启用 `md-store` 后，Live / Replay 默认由 Nautilus Catalog 响应历史查询：规范持久化数据只有 CtpBar，标准 `request_bars` 从其 OHLCV 和时间列构造 `Bar`，`request_data(CtpBar::data_type(...))` 读取完整的 CtpBar。按 `ts_event` 选择时间窗口，以 `ts_init` 限制可用性；缺失 CtpBar 不以零持仓或虚构 Bar 补齐。

独立 [`ctp-md-store` 工具](tools/ctp-md-store/README.md)负责有界录制、Tick 对账与聚合入库。策略宿主也可启用受控随录；回测和实时预热读取同一 Catalog。第三方 Tick 补齐需要可核验的原生锚点及事实，结算最终性不由盘中收线推断。

仅做历史研究的 Rust 消费者启用 `features = ["md-store"]`，短区间可读取 `Store::bars` / `Store::ctp_bars`，长区间采用有界 `Store::bar_batches` / `Store::ctp_bar_batches`；原始快照使用 `Store::snapshot_batches`。用 `history_source::bar_window_ends` 核对计划窗口。依赖始终编译官方 CTP 绑定；这些离线接口不加载 SDK 动态库、不连接柜台。读取成功不等于交易窗口完整。详见[存储契约](docs/design/ctp-md-store.md#4-live-预热和-backtest)。

### Trader / Execution

| 能力 | 当前边界 |
| --- | --- |
| 登录、认证、CNY 账户及账户观测 | 采集并映射已验证的原生身份、余额和账户事实；以柜台报告为准 |
| 合约费率 | 启动预取指定合约的精确手续费率；独立采集工具查询保证金率、柜台参数；真实费率有效性和结算实收仍须实证 |
| 委托/成交/持仓查询及标准报告 | 使用 Nautilus 标准报告与对账；缺失原生身份、未证明的历史费用或不可表达的 gross 仓位不能虚构填充 |
| Trader 断线恢复 | 启动前重连验证账户，活动会话失联后由宿主显式重连并重新对账；不自动恢复发送 |
| 今昨仓、平仓分配、成交手续费 | 按已证实的原生字段和交易所规则转换必要事实；不独立维护完整 OMS/经济账本 |
| 报单、撤单、恢复、批量撤单 | 隔离 SDK fixture 验证；非测试构建固定禁止原生发送，不提供配置开关 |
| 改单 | 明确拒绝，不发送原生请求 |

`AccountState.info` 保留 `ctp_account` 和可选 `ctp_rates`。费率属于账户作用域，不覆盖公共合约定义。`rate_instruments` 为空时不预取；缺少适用费率的隔离开仓请求在本地拒绝，不在报单热路径临时查询。私有成交与对账使用同一连接的观测事实；已由 Core 入账的费用不重估。普通 Close 的平今/平昨未舍入每手费用相同才可不依赖分配估算，无法确定时不得虚构手续费。详见 [实现契约](docs/architecture/ctp-refactoring-implementation.md) 与 [交易所规则](docs/design/ctp-exchange-rules-design.md)。

## 架构

```text
                       NautilusTrader
             DataEngine / Cache / ExecutionEngine
                    /                     \
               DataClient            ExecutionClient
                   |                       |
      Calendar / Projection       Account / Report Mapping
                   |                       |
        Native MD / Replay            Native Trader
                    \                     /
                     ctp2rs / CTP SDK
```

- 以锁定 Nautilus 的真实消费者和标准领域契约为设计起点。CTP 提供外部事实与执行约束；Adapter 不另建交易系统。
- Live、Replay、Backtest 统一 Venue=`CTP`。实际交易所为合约属性；期货合约采用 `<NormalizedContract>-<ExchangeMIC>.CTP`（如 `rb2701-XSGE.CTP`），资金账户不按交易所复制。
- 有效的原生事实与 Core 状态不一致属于对账输入，不把差异本身判为外部事实无效；无法安全表达的情况明确受限。
- 独立语义实验、隔离 SDK、实际 Core 消费、历史回放与真实柜台证据各有适用范围。

## 构建

根 `Cargo.toml` 同时是 Adapter 包和 Rust workspace，统一 Nautilus Git revision 与默认 feature；根 `Cargo.lock` 锁定 Adapter、`ctp-md-store` 和 `tests/core-consumers`。成员只继承根的依赖声明，并启用实际需要的 features。根命令默认只构建 Adapter，其他包可用 `-p` 或原有 `--manifest-path` 单独选择。仅使用原生 SDK、不依赖 Nautilus 的 `tools/ctp-capture` 保留独立 workspace 和锁文件。原生接入始终编译锁定的上期技术官方 CTP SDK 绑定；独立 md-store package 不要求运行时原生会话。

- Rust 1.101.0（Edition 2024，与锁定 Nautilus 版本一致）。
- ctp2rs 0.2.0 使用纯 Rust 解析随源码提供的原厂头文件并生成绑定；构建原生依赖与 SDK 测试夹具需要适用的 C/C++ 编译工具。真实连接需要与锁定原厂 ABI 匹配的可信 SDK 动态库和覆盖目标时期的交易日历。

| 根 Adapter 构建方式 | 可用能力 | 不包含的能力 |
| --- | --- | --- |
| 默认（无额外 feature） | 交易日历及窗口规划、领域记录、宿主预热/历史源；官方 CTP ABI、原生行情订阅及聚合、Provider、只读 Trader、Adapter Replay | 内建 StoreHistory、Catalog 持久化及受控随录 |
| `--features arrow` | 上述能力；CtpBar Arrow/Catalog 编解码及查询 | 内建 StoreHistory、Store/Recording |
| `--features md-store` | 公共、原生及存储能力；内建 Catalog 历史源、受控随录，独立存储工具的公共实现 | 不自动获得真实柜台连接、确认结算、报撤单权限 |

官方 CTP 绑定始终编译，不再提供单独的 `ctp` feature 或无 SDK 构建模式。**编译绑定不等于运行时加载 SDK 动态库或连接柜台。** SDK 动态库仅在实际建立原生会话时加载；历史研究、计划窗口计算、本地对账、录制快照回放均不需要加载真实 SDK 动态库或连接柜台。启用 `md-store` 后，`Store::bars` / `Store::ctp_bars` 按 ts_event 选窗口、按 available_at（ts_init）限制可见性；`Store::snapshots` 按记录的接收时间（ts_init）读取快照，保留接收序号，不保证原始行情覆盖完整。将 CtpBar 转换为 Nautilus 回测输入与 Adapter 对原生快照的逐 Tick Replay 属于不同消费路径。

`high-precision` 默认关闭，独立于存储功能及 SDK ABI。宿主需要 16 位小数的 Nautilus 定点表示时启用它；标准模式为 9 位。它不改变 CTP 接口或柜台行情精度。见[精度与历史兼容性](docs/development/ctp-binding-selection.md#nautilus-precision)。

当前锁定 NautilusTrader [0.72.0 / 02c03cc](https://github.com/nautechsystems/nautilus_trader/commit/02c03cc8630e66345cb778989a29cfbe3708e858)、ctp2rs [0.2.0 / c116be6](https://github.com/pseudocodes/ctp2rs/commit/c116be6813aded017e155e36daf77d3dda84b33a)。原厂 CTP 使用 6.7.13 工厂 ABI（MD 四参、Trader 二参），必须核实官方运行库来源、版本与准入证据。第三方兼容 SDK 不在当前支持范围；旧平台的源码及证据保留在[历史索引](docs/testing/history.md)，不能继承为当前验收。详见 [SDK 选择](docs/development/ctp-binding-selection.md)。

```bash
cargo build --locked --offline
cargo build --locked --offline --features high-precision
cargo test --locked --offline --features md-store --lib
cargo test --locked --offline --features md-store,high-precision --lib
```

## 接入

通过 Nautilus Rust factory 接入 `LiveNode`，无需变更 Core：

| 公共接口 | 用途 |
| --- | --- |
| `CtpDataClientConfig` / `CtpDataClientFactory` | 实时行情 |
| `CtpExecutionClientConfig` / `CtpExecutionClientFactory` | 只读 Trader |
| `CtpDataClientSettings` / `CtpExecutionClientSettings` | Serde 部署配置与原生 Config 构造 |
| `CtpInstrumentProvider` | 合约定义 |
| `TradingCalendar` | 业务交易日与交易时段 |
| `CtpReplayDataClient` / `CtpReplayDriver` | 历史快照回放 |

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

`CtpDataClientConfig` 包含 Native MD 配置、凭据、选定合约、可选合约查询配置、超时、市场数据模式和交易日历；不包含历史文件字段。启用 `md-store` 后默认使用 Catalog；宿主可经 `CtpDataClientFactory::with_history_source` 或 Replay 的 `with_history_source` 注入标准 Bar 历史源，经 `CtpDataClientFactory::enable_recording` 启用随录。

`CtpExecutionClientConfig` 包含 Trader 配置、显式命令交易所路由、Nautilus AccountId、investor / native funds account、费率范围及可选资金观测周期。`account_refresh_interval=None` 保留活动触发，`Some(Duration)` 合并周期查询；显式 QueryAccount 独立，不保证严格实时，也不消除正在执行的原生查询阻塞。

**宿主配置：** CTP-only LiveNode 保留 `reconciliation: true`，设置 `generate_missing_orders: false`、`filter_position_reports: false`、`reconciliation_lookback_mins: None`、`submission_recovery_policy: RetainUnresolved`；定期 open check 使用 `open_check_lookback_mins: None`。`reconciliation_instrument_ids` 可限制启动对账范围，空范围使用全账户。宿主全局策略由调用方确定；Hosted 模式设置有限的 `timeout_reconciliation`，不要假设 stop 能立即取消启动报告等待。参见 [宿主配置依据](docs/testing/system-integration-review-20261214.md#21-宿主-livenode-的权威成交配置静态复审补充)。

### Serde 部署配置

应用宿主无需自行转换 CTP 字段。使用 `nautilus_ctp::config::{CtpDataClientSettings, CtpExecutionClientSettings}` 分别解析行情、执行配置，再调用 `resolve(base_dir)` 得到现有 factory 接受的原生 `CtpDataClientConfig` / `CtpExecutionClientConfig`。程序化构造原生 Config 的接口不变。文件层支持 Serde 的 Serialize / Deserialize（例如 TOML 读取、JSON 双向转换），严格拒绝未知字段；不为已解析凭据或运行时交易日历提供序列化接口。

行情设置示意（地址和环境变量名仅为占位，不是可用交易连接）：

```toml
instrument_ids = ["rb2701-XSGE.CTP"]
connect_timeout = { secs = 5, nanos = 0 }
market_data_mode = "live"
calendar = "config/calendar"

[front]
library = "sdk/libthostmduserapi_se.so"
addresses = ["tcp://127.0.0.1:1"]
production_mode = false

[credentials]
broker_id_env = "CTP_BROKER_ID"
user_id_env = "CTP_USER_ID"
password_env = "CTP_PASSWORD"
```

执行设置示意（账户身份必须逐一明确，不推定登录 UserID 等于真实资金账户）：

```toml
exchanges = ["SHFE", "DCE"]
account_id = "CTP-001"
investor_id = "example-investor"
native_account_id = "example-funds"
connect_timeout = { secs = 10, nanos = 0 }
rate_instruments = ["rb2701-XSGE.CTP"]

[trader.front]
library = "sdk/libthosttraderapi_se.so"
addresses = ["tcp://127.0.0.1:2"]
production_mode = false

[trader.credentials]
broker_id_env = "CTP_BROKER_ID"
user_id_env = "CTP_USER_ID"
password_env = "CTP_PASSWORD"

[trader.authentication]
app_id_env = "CTP_APP_ID"
auth_code_env = "CTP_AUTH_CODE"
```

行情可选 `instrument_query` 使用与上述 `trader` 相同的嵌套结构；省略整个 `credentials` 表或其中单个引用字段时，默认使用本项目既有的 `CTP_BROKER_ID`、`CTP_USER_ID`、`CTP_PASSWORD` 环境变量名，独立账户可覆盖任一名称。无认证时省略整个 `authentication` 表；显式提供空的认证表则采用 `CTP_APP_ID` 与 `CTP_AUTH_CODE`，不因环境中碰巧存在认证变量而自动启用。未配置 `market_data_mode` 使用原生枚举的 Live 默认值；`historical_test` 仍仅用于已验证的诊断前置。超时采用原生 Duration 的 `secs` / `nanos`；执行设置中省略 `rate_instruments` 不预取，`account_refresh_interval` 省略保持活动触发，`close_priority` 省略保留原有唯一桶准入语义，可选 `today_only`、`yesterday_only`、`today_first`、`yesterday_first`。这些设置不改变公开执行的只读边界。

```rust
use nautilus_ctp::config::CtpDataClientSettings;

let settings: CtpDataClientSettings = toml::from_str(&config_text)?;
let data_config = settings.resolve(config_dir)?;
// 使用前文的原生 factory / routing 装配。
```

`config_dir` 为宿主选定的部署配置目录，SDK 文件和交易日历的相对路径都以它为基准，绝对路径保留。日历仍通过 `TradingCalendar::load` 读取原有年度文件，不嵌入编译后的日历。凭据表只保存环境变量名；`resolve` 阶段读取完整身份与认证字段，未设置、空值或非 Unicode 值明确失败，不回退到其他凭据。实际变量值由私有进程环境/部署秘密设施注入，不写 TOML/JSON 或日志；执行设置仍包含账户绑定身份，配置也应保存为私有文件而非公开日志，宿主不得将包含原文片段的 TOML 解析错误原样写入公开诊断。解析/转换及原生工厂构造均不连接柜台，`resolve` 成功不代表 SDK 加载、账户认证或启动对账通过。

仅验证配置编解码、日历和工厂离线构造可使用：

```bash
cargo test --locked --offline --lib config::settings::tests
```

### 只读 LiveNode 示例

[ctp_livenode.rs](examples/ctp_livenode.rs) 加载合约和账户，完成启动对账，由 DataActor 请求 Catalog 的标准历史 Bar，接收第一根晚于历史截止时间的实时 Bar 后正常退出；历史与实时交接使用 Nautilus 的 `update_subscriptions`。可在本地隔离夹具上运行，不连接外部前置：

```bash
CARGO_NET_OFFLINE=true python3 tests/regression/run-native-command-fixture.py --read-only-example
```

正式柜台只读配置模板：[ctp-production.example.toml](config/test-environments/ctp-production.example.toml)。首次创建私有文件时禁止覆盖已有文件：

```bash
(umask 077; set -C; cat config/test-environments/ctp-production.example.toml \
  > config/test-environments/ctp-production.local.toml)
```

使用期货公司认可的 SDK、行情与 Trader 前置和真实身份配置。`environment` 交给 Nautilus；`production_mode` 按目标环境由原厂 SDK 工厂消费，两者均不决定报撤单权限。`md_fronts` 是同一逻辑行情服务的有序地址；`trader_front` 当前只支持一个地址。示例接受 `主机:端口`（IPv6 为 `[IPv6]:端口`），补 `tcp://`。`app_id` 与 `auth_code` 成对填写；`investor_id`、`native_account_id` 缺省使用 `user_id`，`account_id` 缺省生成 `CTP-<user_id>`。私有配置权限为 `0600`，不得提交真实凭据。

使用覆盖合约和交易日的日历，准备 `$NAUTILUS_PATH/catalog/` 内有效的历史 CtpBar，按 Unix 秒填写一分钟外部 LAST Bar 的预热时间范围。**取得正式柜台只读连接授权后**才运行：

```bash
cargo run --locked --offline --features md-store --example ctp_livenode
```

其他官方 CTP 环境使用 `-- --config <私有路径>`；在实际 SDK、环境及账户获得独立验收和授权前不连接。Native 连接状态不是行情新鲜度或交易就绪证明。详见 [测试环境](docs/development/test-environments.md) 和 [配置说明](config/test-environments/README.md)。

交易日历的格式与覆盖见 [Trading Calendar](docs/design/trading-calendar-format.md)。未知覆盖不默认为休市或全天交易；当前仓库年度文件覆盖 2026、2027 年；品种时段覆盖依各自有效区间确定，使用其他年度前生成并验证。

## 测试

```bash
bash test.sh --offline
bash test.sh --offline --features md-store
CARGO_NET_OFFLINE=true bash test.sh --full
```

常规使用 Debug；仅关键性能节点显式 `--full --release`。全量离线回归自动定位锁定版本的官方 SDK 头文件，输出日志、状态和校验摘要；store workspace 成员的独立测试见 [测试规范](docs/testing/README.md)。`EXIT_0` 不是生产许可，`DEFERRED` / `BLOCKED` 不是通过。不得未经明确授权连接真实或模拟柜台、报撤单或确认结算。

<a id="project-structure"></a>
## 文档与目录

源码入口：`src/calendar/`、`src/bar_plan/`（SDK 无关窗口规划）、`src/history_source.rs`（历史消费契约）、`src/ctp_api/`、`src/data/`、`src/md_store/`、`src/execution/`、`src/provider.rs`；`config/calendar/` 为交易日历，`examples/` 为 Nautilus 接入示例，`tests/` 为回归，`tools/` 为录制、回放、日历与采集工具。

| 文档 | 用途 |
| --- | --- |
| [工程原则](docs/development/ctp-adapter-development.md) | 上游契约与工程约束 |
| [领域与架构](docs/architecture/README.md) | 责任边界与总实施契约 |
| [设计索引](docs/design/README.md) | 当前各领域契约及源码入口 |
| [验收索引](docs/testing/README.md) | 验证入口、证据和上线路径 |
| [历史索引](docs/testing/history.md) | 已替代决策及实证的固定 Git 引用 |
| [ctp-md-store 使用手册](tools/ctp-md-store/README.md) | 录制、盘后工具、历史读取与宿主接入 |

**关联项目：** [Capitus](https://github.com/ligl/capitus) 是独立的 Rust 交易研究与策略宿主，使用本 Adapter 的 CTP 行情、日历和历史 Catalog。两个仓库独立维护；集成时以各自 Cargo 锁定来源和精度为准，不要求共享 SDK 会话，也不把下游离线编译当作实盘就绪。
