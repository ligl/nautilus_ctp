# nautilus_ctp

面向 [NautilusTrader](https://github.com/nautechsystems/nautilus_trader) 原生 Rust 运行时的中国期货 CTP Adapter。

项目通过 [ctp2rs](https://github.com/pseudocodes/ctp2rs) 接入 CTP / OpenCTP，使用 NautilusTrader 的标准 DataClient、ExecutionClient、InstrumentProvider 及事件接口，实现符合国内期货市场业务规则的行情接入、历史回放与交易执行能力。项目独立于 NautilusTrader 上游，不修改 Core，不依赖 Python 运行时。

> **开发状态：** Data 模块已完成上一依赖基线下的开发验收；Execution 模块仍在开发，目前仅支持只读账户与有限对账。尚未开放真实报单、撤单或改单，不适用于生产交易。最新依赖升级后的完整回归尚待完成。

## Features

### Market Data

- 支持 SHFE（上期所）、INE（能源中心）、DCE（大商所）、CZCE（郑商所）、CFFEX（中金所）、GFEX（广期所）的已配置期货合约。
- 原生 MD 登录、订阅管理、多前置顺序故障切换与重连恢复。
- 合约定义查询与期货合约元数据映射，支持通过 InstrumentProvider 加载。
- 基于 CTP 行情快照的统一数据投影：

  | 数据类型 | 语义 |
  | --- | --- |
  | `CtpTick` | CTP 原生行情快照的 Rust 领域表示 |
  | `QuoteTick` | 最优买卖报价 |
  | `TradeTick` | 基于可信累计成交量差与 LastPrice 的快照衍生成交 |
  | `OrderBookDepth` | 有效盘口深度 |
  | `OrderBookDeltas` | 快照之间的盘口变化 |
  | `Bar` | 由 Adapter 按 CTP 交易规则聚合的 External Bar |

- 自有交易日历与 K 线聚合，处理夜盘、业务交易日、休市间隔、跨时段窗口及稀疏行情。
- Live 与 Replay 共享行情投影逻辑，历史回放使用虚拟时钟。

CTP 行情不是交易所逐笔成交流。因此衍生 TradeTick 不代表真实逐笔成交，Bar 也不能保证还原所有交易所逐笔价格路径。Native Client 不提供历史行情查询接口；历史数据通过 Replay 接入。

### Execution

| 能力 | 当前状态 |
| --- | --- |
| Trader 登录、身份认证、CNY 资金账户绑定 | 已实现 |
| 资金账户初始化、原生经济事实映射 | 已实现 |
| 保证金率、手续费率及柜台交易参数查询 | 已实现，可选 |
| 委托、成交、持仓查询及启动对账 | 限定范围内已实现 |
| Trader 断线重连与只读状态恢复 | 限定范围内已实现 |
| 完整今昨仓、冻结与风险门禁 | 开发中 |
| 报单、撤单、改单、在线成交处理 | 尚未开放 |
| 完整交易恢复及生产验收 | 尚未完成 |

现有对账对账户覆盖、原生订单和成交身份、费用与历史完整性有严格要求。支持符合契约的空账户、部分订单状态及有真实成交证据的持仓恢复；无法核对时拒绝恢复，而非合成成交或猜测手续费。

`AccountState.info` 保留 CTP 专用账户事实（`ctp_account`）和可选费率观测（`ctp_rates`）。费率是账户作用域内的经济事实，不覆盖公共 Instrument 定义；费率估算不等同于权威逐笔费用。

## Architecture

```text
                        NautilusTrader
              DataEngine / Cache / ExecutionEngine
                    /                   \
             DataClient           ExecutionClient
                 |                      |
      TradingCalendar / Projection   Account / Reconciliation
                 |                      |
      Native MD / Historical Replay   Native Trader
                 \                      /
                    ctp2rs / CTP SDK
```

主要设计原则：

- **领域正确性**：以 CTP 的真实业务语义为起点，不为适配统一接口而制造虚假事实。
- **职责边界**：Nautilus 管理标准市场数据、订单、持仓和账户；Adapter 管理原生协议、映射及无法由标准模型表达的必要 CTP 事实。
- **身份一致性**：合约使用真实交易所 Venue（如 `rb2701.SHFE`）；统一资金账户使用 CTP issuer，不为每个交易所复制资金账户。
- **可验证性**：使用独立语义实验、原生 SDK fixture、实际 Core 消费、历史回放和性能测试验证行为。

## Build

### Requirements

- Rust 1.100.1 或更高版本（Edition 2024）。
- 与编译 feature 匹配的 CTP SDK 动态库及 ctp2rs 所需构建环境。
- 对应交易所、品种及日期范围的交易日历。

| Cargo feature | SDK family | ABI |
| --- | --- | --- |
| `ctp`（默认） | 原厂 CTP | 6.7.13 |
| `openctp` | OpenCTP | 6.7.11 |
| 无默认 feature | 无原生 SDK 的公共模块 | — |

两个 SDK feature 互斥，不使用 `--all-features`。SDK family 与实际柜台环境是独立配置项，不代表交易权限。

当前 Manifest 固定 NautilusTrader [0.70.0 / 663695d](https://github.com/nautechsystems/nautilus_trader/commit/663695d39621a249858e2e05c64b1e2035d5b803) 与 ctp2rs [0.1.11 / f5d1e32](https://github.com/pseudocodes/ctp2rs/commit/f5d1e3244bb1e8831742e0efbe7a707780e39261)。主工程及独立验证工程使用一致 revision。

本次依赖升级尚需重新解析锁文件；详见[升级记录](docs/validation/design/dependency-upgrade-20261208.md)。完成锁文件更新后：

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

完整接入示例见 [node_data_tester.rs](examples/node_data_tester.rs)，包含客户端配置、显式交易所路由及策略订阅。

### Configuration

- `CtpFrontConfig`：SDK 库路径、前置地址、SDK production mode。
- `CtpDataClientConfig`：合约列表、行情凭据、可选合约查询配置、连接超时、数据源模式、交易日历。
- `CtpExecutionClientConfig`：Trader 配置、显式交易所路由、Nautilus AccountId、原生 investor / funds account 身份及可选费率和已核验历史证据。

MD 可配置同一逻辑行情服务的有序前置列表，运行中按故障证据切换，保留有效订阅意图；Trader 当前只支持单前置。Native 连接状态不等于行情新鲜度，也不等于可交易状态。

交易日历位于 [config/calendar](config/calendar/)，按交易所保存 schedule.toml 与年度 TOML 文件。接入前必须核对所需年度、品种和交易时段覆盖；不将未知日历覆盖默认为全天交易。格式见 [Trading Calendar](docs/trading-calendar-format.md)。

测试环境配置见 [config/test-environments](config/test-environments/)。真实凭据和 SDK 库应保存在本机，不提交至仓库。示例中的测试环境配置并非通用生产配置加载器。

## Project Structure

```text
src/
├── calendar/           # Trading calendar and session queries
├── common/             # Shared domain types and conversion
├── ctp_api/            # Native SDK boundary, sessions and callbacks
├── data.rs
├── data/               # Market data projections, Bars and Replay
├── execution.rs
├── execution/          # Account and execution reconciliation
├── config.rs          # Client configuration
├── factories.rs       # Nautilus client factories
├── market_data.rs     # CtpTick and native market data types
└── provider.rs        # Instrument provider

config/calendar/       # Exchange/product trading calendars
examples/              # Nautilus integration examples
tests/                 # Unit/integration acceptance coverage
validation-probes/     # Independent research and verification tools
docs/                  # Domain contracts, design and evidence
```

## Testing

锁文件与当前 Manifest 一致后执行：

```bash
bash test.sh
bash test.sh --no-default-features --features openctp
bash test.sh --no-default-features
```

`test.sh` 转发 Cargo/test 参数，默认将 Nautilus 日志设为 WARN。可通过 `NAUTILUS_LOG` 覆盖。

独立验证工程用于研究领域语义和提供可复现的验收证据，不等同于已经实现的生产功能。

| Probe | 职责 |
| --- | --- |
| `semantic-probe` | CTP 与 Nautilus Core 的领域语义验证 |
| `market-replay` | 历史行情、生产投影与真实 Core 消费 |
| `tts-probe` | Native SDK、柜台协议与原生数据采集 |
| `tts-node` | LiveNode 集成、订单及恢复研究 |
| `persistence-probe` | 数据持久化与恢复机制研究 |

详细命令及验收条件见对应模块文档。带真实模拟报撤单的独立实验必须明确授权执行，不能作为默认回归的一部分。

## Documentation

| 文档 | 内容 |
| --- | --- |
| [开发原则](docs/ctp-adapter-development.md) | 工程约束与上游参考原则 |
| [领域重构设计](docs/ctp-domain-refactoring.md) | CTP 领域边界与职责 |
| [编码设计规范](docs/ctp-refactoring-implementation.md) | 生产实现契约及不变量 |
| [交易日历](docs/trading-calendar-module.md) | Calendar 模块设计 |
| [Bar 聚合](docs/ctp-bar-aggregation.md) | K 线聚合语义 |
| [Data 验收](docs/validation/design/ctp-data-acceptance.md) | 行情能力、回归与证据边界 |
| [Execution 验收](docs/validation/design/ctp-execution-acceptance.md) | 执行模块工作包及当前验收状态 |
| [验证索引](docs/validation/index.md) | 历史实验与可复现证据 |
| [测试环境](docs/test-environments.md) | SimNow / TTS / LocalCTP 的适用范围 |

本项目的目标是构建符合 CTP 业务语义、可维护且可验证的 NautilusTrader Adapter。开发验收、模拟环境验证和正式生产验收是不同的证据层级。
