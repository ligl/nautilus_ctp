# CTP Rust adapter 设计与验收

实现基线是 NautilusTrader `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`。遵循该提交的 Rust adapter 指南。CTP 以独立 Cargo 包用公开 Rust 客户端、工厂和 `LiveNode` 接入。项目使用既有的 ctp2rs SDK 绑定。上游仓库和 Python 投影的接线属于不同交付范围。[锁定版指南](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/docs/developer_guide/adapters.md) · [独立 Rust 集成约束](official-adapter-integration.md)

本页记录当前实现及既有设计证据；后续重构以 [领域重构设计与验收](ctp-domain-refactoring.md) 和 [crate 开发原则](ctp-adapter-development.md) 为准。上游参考按业务语义选择，账户与路由优先研究 IB；客户端通用机制可参考 OKX；成交增量可对照 Betfair。当前代码及旧配置不代表目标架构。

新实现以[重构编码设计规范](ctp-refactoring-implementation.md)为统一编码入口。下文当前代码及历史验证不因目标方案更新而视为已实现。

## Crate 框架

`nautilus-ctp` 是仓库根部的单一 Cargo 包。宿主 Rust 程序通过 Nautilus 的工厂接口将行情和执行客户端注册到 `LiveNode`。数据、执行、风控、Portfolio 和核心缓存由宿主的 Nautilus 引擎管理。Adapter 提供 CTP 会话、数据转换及柜台状态解释，复用 ctp2rs 接入 MD 和 Trader SDK。

```mermaid
flowchart LR
    Host["Rust 宿主 / LiveNode"] --> Factories["配置与工厂"]
    Factories --> Data["CtpDataClient"]
    Factories --> Exec["CtpExecutionClient"]
    Data --> MD["CTP MD 会话"]
    Exec --> Trader["CTP Trader 会话"]
    MD <--> FrontMD["行情前置"]
    Trader <--> FrontTD["交易前置"]
    Data -->|DataEvent| Engines["Nautilus 引擎"]
    Exec -->|ExecutionEvent / 对账报告| Engines
```

客户端层对接 Nautilus 的命令与事件。协议层负责 SDK 请求、回调和查询批次，回调中的借用数据在这一层转为可交接的 Rust 值。合约转换层接收明确的字段和时间上下文，生成标准 `FuturesContract`。行情和执行分别消费各自的协议事件，使用宿主提供的时钟、任务管理及事件入口。

## 模块职责与依赖方向

| 模块 | 职责 | 状态与可见性 |
|---|---|---|
| `lib.rs` | 库入口，导出宿主注册所需的配置、工厂和共享类型。 | 原有 `exchange`、`instruments` 导入路径继续可用。SDK 类型、内部队列和运行状态保持私有。 |
| `config.rs` | 行情和执行各自的类型化配置，绑定环境、前置、账户和合约选择。 | 实现 Nautilus 的 `ClientConfig`，引用共享的凭据类型。 |
| `factories.rs` | 实现 Nautilus 的两个工厂，校验对应配置并构造客户端。 | 公开工厂，使用宿主注入的时钟与只读缓存视图。连接和恢复由客户端生命周期驱动。 |
| `data.rs` | 实现 `DataClient`，管理合约发布、行情订阅及数据输出。 | 持有订阅意图及数据流有效性。通过标准 `DataEvent` 交付合约、报价及已验收的数据类型。 |
| `execution.rs` | 实现 `ExecutionClient`，管理 Trader 会话、账户初始化及对账入口。 | 策略委托、仓位和账户的标准状态由 Nautilus 引擎维护。 |
| `execution/reconciliation.rs` | 验证 Trader 查询批次与缓存状态，构建 Nautilus 启动对账报告。 | 仅执行客户端使用。当前覆盖空状态和符合条件的零成交开仓挂单。 |
| `execution/session.rs` | 管理 Trader 会话代次、重连认证和只读账户恢复。 | 连接可在后台恢复。只有当前支持的空状态通过完整对账后，才重新发布可用状态。 |
| `common/credential.rs` | 行情与执行共用的登录及认证类型。 | 使用 Nautilus 的 `SecretString`。 |
| `common/enums.rs` | 将 CTP 交易所代码与 Nautilus `Venue` 双向转换。 | 公开 `CtpExchange`，统一行情和执行的交易所身份。 |
| `common/parse.rs` | CTP 合约字段、精度和日期到标准合约的转换。 | 行情与执行使用统一的合约定义。原有回放可继续使用 `nautilus_ctp::instruments`。 |
| `common/reconnect.rs` | 复用 Nautilus 指数退避，向引擎发布标准连接状态。 | MD 与 Trader 使用各自的退避状态和连接端点。 |
| `ctp_api/` | 集中封装 ctp2rs 的 MD 和 Trader 请求及 SPI 回调。 | 生产 crate 内唯一可直接访问原始 SDK 的目录。分别拥有原生句柄、命令与回调交接和会话代次。Trader 路径额外关联查询请求及结束标记。 |

工厂依赖配置与客户端，客户端依赖 SDK 封装和合约转换，SDK 层只处理 CTP 协议及资源生命周期。MD 和 Trader 客户端各自管理连接，由订阅就绪和交易就绪分别表达状态。同节点的行情和执行通过统一的 `InstrumentId` 与 Nautilus 的标准合约数据协作。首条链路以 Trader 查询取得的合约定义为权威来源，合约在消费首条报价或报单前必须可见。独立 MD 部署的合约加载方式留待单独设计。

### CTP API 封装边界

生产库的依赖方向是 `data / execution → crate::ctp_api → ctp2rs → CTP SDK`。`ctp2rs` 的导入、原生 API 和 SPI、`CThostFtdc*` 结构、原始句柄、SDK 版本差异以及 SDK 相关 FFI 操作都集中在 `src/ctp_api/`。目录内按 MD 和 Trader 的原生资源生命周期分工，通过 `ctp_api/mod.rs` 提供 crate 内可用的封装接口。

- **请求入口**。行情客户端调用封装后的连接、订阅及取消订阅操作，执行客户端调用封装后的登录、查询、报单和撤单操作。调用方传入自有 Rust 请求类型，由封装层构造原始 SDK 请求。
- **回报出口**。SDK 回调将借用字段复制为自有 Rust 值，再交给客户端或共享解析层。回报保留原始错误码、请求号、会话代次和查询结束标记等对账所需证据。封装接口、事件和返回值均使用自有 Rust 类型，原生类型、指针和句柄的生命周期止于目录内部。
- **业务与就绪**。封装层报告协议连接状态和请求结果。行情客户端判断订阅及接收数据的有效性，执行客户端判断对账完成和交易就绪。标准 Nautilus 事件与报告由客户端发布。

封装接口可在测试中注入自有请求和回报。生产代码审查核对 `src/ctp_api/` 以外的模块通过 `crate::ctp_api` 交互，库入口仅导出 Nautilus 接入所需的公共 API。独立 SDK 探针属于 `validation-probes/` 下的验证程序。

## 目录组织

锁定版指南将共享解析与标识放在 `common/`，按实际传输组织协议层，使用 `data.rs`、`execution.rs` 承载标准客户端。**CTP 的目录以锁定版 OKX 为主要参考**。OKX 用根级行情与执行客户端承载多类合约，通过配置选择合约类型，并把 HTTP 与 WebSocket 分别放在协议模块。期货版 CTP 首版也适合由一组客户端统一承载，通过内部 SDK 模块隔离 MD 和 Trader。具体实现的查阅顺序见开发原则。[官方目录指南](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/docs/developer_guide/adapters.md#structure-of-an-adapter) · [锁定版 OKX 源码目录](https://github.com/nautechsystems/nautilus_trader/tree/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/okx/src) · [OKX 产品支持](https://nautilustrader.io/docs/latest/integrations/okx/#product-support)

| OKX 实际位置 | CTP 对应位置 | 依据 |
|---|---|---|
| `src/lib.rs`、`src/config.rs`、`src/factories.rs` | 同名文件 | 沿用库入口、配置与客户端工厂的分层。 |
| `src/common/credential.rs`、`src/common/enums.rs`、`src/common/parse.rs` | 同名文件 | 认证和交易所标识跨客户端复用，合约转换使用共享解析层。 |
| `src/data.rs`、`src/execution.rs` | 同名文件 | 保留一组行情与执行客户端。以后同一前置上的期权、组合可按能力扩展客户端。 |
| `src/http/`、`src/websocket/` | 私有 `src/ctp_api/`，下分 `md.rs`、`trader.rs` | 沿用协议与客户端分层，CTP 按 MD/Trader 的 SDK 与回调边界组织。 |
| `src/execution/stream.rs` | `src/execution/reconciliation.rs` | 沿用保留标准客户端入口、按职责拆分执行子模块的方式。CTP 首个子模块处理启动对账。 |
| `tests/integration/`、`test_data/`、`examples/`、`bin/` | 同名目录 | 公共接口测试、已采集样本、原生节点示例和工厂注册检查各有固定入口。 |

`（拟）` 表示随对应能力引入的目标文件，不代表已经实现。

```text
nautilus_ctp/
├── Cargo.toml
├── src/
│   ├── lib.rs
│   ├── common/
│   │   ├── mod.rs
│   │   ├── credential.rs
│   │   ├── enums.rs
│   │   ├── parse.rs
│   │   └── reconnect.rs
│   ├── config.rs
│   ├── factories.rs
│   ├── data.rs
│   ├── data/
│   │   ├── sessions.rs
│   │   ├── trade_snapshots.rs
│   │   └── bars.rs
│   ├── execution.rs
│   ├── execution/
│   │   ├── reconciliation.rs
│   │   └── session.rs
│   └── ctp_api/
│       ├── mod.rs
│       ├── md.rs
│       └── trader.rs
├── tests/integration/
│   ├── main.rs
│   ├── instruments.rs
│   └── venue_routing.rs
├── test_data/
├── examples/
│   ├── node_data_tester.rs
│   └── node_exec_tester.rs      （拟）在线执行验收
├── bin/
│   └── compat_smoke.rs         公共工厂接口注册检查
├── validation-probes/           独立构建的临时验证程序
└── docs/                        设计、开发约束和验证记录
```

账户初始化归执行客户端，启动报告归执行对账模块，行情窗口归行情客户端。SDK 会话状态放在各自协议模块。新增持久化、费用对账、Bar 聚合或日历时，按独立职责拆分。当前的 `node_data_tester` 同时提供可选的只读账户和启动对账验收。验证工具通过库的公共入口运行，实收样本和故障注入放在测试侧。

### 产品范围与目录拆分

首版沿用根级 `data.rs`、`execution.rs` 和共享 `ctp_api/`。期货版 CTP 通过一套 MD/Trader 协议访问多家交易所。目录按实际的客户端、协议和恢复边界拆分。[OKX 源码目录](https://github.com/nautechsystems/nautilus_trader/tree/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/okx/src) · [官方目录指南](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/docs/developer_guide/adapters.md#structure-of-an-adapter)

- **期货版 CTP 也包含期权及组合相关接口。** 已使用的 6.7.13 SDK 在同一 Trader API 定义普通报单、期权执行宣告、期权费率查询和组合申请。已有 SimNow 合约查询识别出 SHFE 期权代码。普通期权买卖、行权或放弃、套利组合报单、已有持仓的组合保证金申请，需要各自验证语义。[上期所期权合约](https://www.shfe.com.cn/services/indexopt/contractrules/) · [上期所交易指令](https://www.shfe.cn/specialtopic/investor/trade/) · [已有验证](validation-plan.md#060-五项架构放行复验)
- **CTP 个股期权属于另外的产品接入。** 上期技术把个股期权系统作为独立产品列出。期货版 SDK 的产品枚举或合约查询结果只证明对应字段可表达，实际可交易范围还取决于前置、账户权限和验收结果。[上期技术产品清单](https://www.shfe.com.cn/sfit/memberbusiness/productandservice/202503/t20250305_824692.html)

扩展同一前置下的期权和组合时，先复用 SDK 会话、普通委托路由和恢复。差异集中在合约模型、资金及持仓规则、专用命令和回报时，在相应模块增补该部分。出现独立 SDK、前置、认证或恢复生命周期时，再评估建立独立产品模块。

### 交易所身份与规则

**已确认领域契约（2026-12-05）**：Nautilus 通过 Adapter 与 CTP 柜台交互，不直接连接柜台所接入的交易所。CTP 是接入边界，Account 是资金边界，Exchange 是市场规则边界，Instrument 是交易对象边界。同一真实资金账户在获准交易的多个交易所间共享资金、保证金及风险；禁止按交易所复制、虚构或人为拆分账户。交易所身份保留在 InstrumentId.venue、市场规则及原始订单/成交身份中。账户查询、恢复与风险事实覆盖真实账户全范围，不能因某市场尚未实现而忽略其风险敞口。具体 Nautilus provider account、多 venue 路由及报告映射尚待公开接口实证。

`CtpExchange` 枚举识别期货版 CTP 的六个交易所代码 `SHFE`、`INE`、`DCE`、`CZCE`、`CFFEX` 和 `GFEX`。交易所代码与 Nautilus `Venue` 一一对应，合约标识保留柜台原始大小写。合约查询要求合约和交易所均匹配。有明确交易所的行情必须与已加载定义一致。行情缺交易所时，只有该代码在合约查询里唯一对应配置市场才用已加载定义。期货合约按品种映射为商品、指数或债券，未知中金所期货品种需明确分类后接入。[中国证券业协会交易所代码表](https://www.csisc.cn/zbscbzw/c100468/202509/aeb0c6015e0a4ec1a7e77300e49f6288/files/%E3%80%8A%E6%9C%9F%E8%B4%A7%E5%85%AC%E5%8F%B8%E6%9F%9C%E5%8F%B0%E7%B3%BB%E7%BB%9F%E7%AE%A1%E7%90%86%E6%8E%A5%E5%8F%A3%E6%A0%87%E5%87%86%20%E7%AC%AC1%E9%83%A8%E5%88%86%EF%BC%9A%E5%87%BA%E5%85%A5%E9%87%91%E6%8E%A5%E5%8F%A3%E6%A0%87%E5%87%86%E3%80%8B%E5%8F%91%E5%B8%83%E7%A8%BF.pdf#page=23) · [上期能源集运指数期货合约](https://www.shfe.com.cn/products/futures/index_f/ec_f/standard_ec_f/202601/t20260121_830168.html)

同一行情前置、SDK 环境和登录配置下，`CtpDataClientConfig::instrument_ids` 可以跨交易所配置，全部合约共用一个原生 MD 会话。用 `config.routing()` 生成 Nautilus 路由，并通过 `LiveNodeBuilder::add_data_client_with_routing` 注册，策略即可按交易所订阅。单合约与多合约均使用同一配置和显式路由；DataClient::venue() 固定 None。**现有实现限制（非目标契约）**：当前只读执行客户端的交易所由配置指定，并要求 Nautilus 账户发行方一致。该映射与统一资金账户的领域边界冲突，禁止扩展为每交易所独立资金账户，必须在重构中替换。目标按真实资金账户组织执行和恢复，交易所仅用于市场身份、路由选择与规则验收；一个 provider account 和执行客户端承载多 venue 是优先验证候选。下撤单、开平今昨、冻结、交易日历和结算的市场特有规则逐所验收，统一账户对账不得按市场拆散。SHFE 的已验证执行规则只适用于其证据范围。

当前配置使用有序非空 `CtpFrontConfig.addresses`、通用 CtpCredentials 和含认证的 CtpTraderConfig；行情与执行的连接参数独立。MD 支持多个同一逻辑服务的候选前置，TD（含合约查询）当前严格要求一个地址。行情优先读取 Nautilus CacheView 中符合当前 CTP 期货定义约束的合约，只有缺失时需要 instrument_query 提供 Trader 查询；执行不再要求 MD 参数。当前实现候选待本地编译及实际 MD-only 接入验收。旧 CtpFronts 已删除。

Instrument Provider 专项审查：现状仍为 DataClient 内嵌临时 Trader 查询；目标及分阶段契约见 [CTP Instrument Provider 设计审查](ctp-instrument-provider-design.md)。此链接描述尚未实施的重构，不能当作当前能力。

## 首版能力

| 能力 | 范围与验收 |
|---|---|
| 合约与行情 | 六所期货，以实际 Trader 合约定义为准。同一行情前置的跨交易所合约共享 MD 会话，支持标准 `QuoteTick` 和基于快照成交增量的 `TradeTick`。市场阶段、交易日上下文和 External Bar 分别验收。 |
| 执行 | 以统一真实资金账户初始化，先验证 provider account、多市场路由和全账户风控/恢复。交易纵向链路先验 SHFE 的限价 Day、开仓、显式平今和平昨、单笔撤单及双策略与手工单归属。其他交易所的交易规则逐所验收。部分成交、排队余量和撤余需要真实柜台样本。 |
| 环境 | LocalCTP 用于受控 SDK 测试，TTS 与 SimNow 用于分别验收模拟前置。SDK 版本延续分构建的约束。各前置的平昨回报码、交易日、回放和结算资料可查性单独记录。 |
| 对账与费用 | 启动及恢复覆盖委托、成交、持仓、账户。实收费用按交易身份匹配。晚到费用的 Nautilus 原生汇总修正保持开放。其他交易所、多账户、期权、组合及附加订单类型继续按能力目录追踪。 |

## 接口与状态归属

1. **SDK 边界**。MD SPI 和 Trader SPI 分别拥有各自的生命周期。回调复制借用数据后进入有界队列，由运行时任务处理映射与发布。执行队列无法可靠交付时撤销交易就绪并重新对账。行情丢失触发明确的连续性中断与恢复。任务按会话代次取消及排空，旧回报不能改变新查询批次。
2. **合约与行情**。SDK 边界把价格转成精确十进制。合约发布先于该合约行情。行情连接只在命令通道可用后恢复订阅，MD 的连接恢复与 Trader 的交易资格分别维护。合约日期用上海本地日历边界表示，实际收盘和报单资格由交易时段控制。
3. **执行与恢复**。工厂构造对应客户端，执行端使用只读 `CacheView`。先提供统一账户的初始 `AccountState` 和完整对账报告，核验 Core 已应用且与权威事实收敛，再开放已验收的新单能力。已跟踪策略单走订单状态机，外部单保留柜台身份并交由引擎报告路径处理。适配器持有原请求关联、柜台委托和成交身份、累计成交及今昨可平信息。断线立即关闭新单入口。未确认发送沿用原关联查询。复用 Nautilus 的命令结果分类、订单上下文、去重与任务生命周期机制，并测试适用边界。
4. **费用**。用十进制计算，并区分估算、未知和实收。只有可逐笔归属的费用可以用于实收对账。核心状态经引擎事件和报告更新。直接写缓存的仓位调整探针仅记录账务效果。没有支持的引擎修正入口时，保留对账记录，并将完整原生费用闭环留在验收项。

## Nautilus 机制与 CTP 实现边界

公共功能优先使用锁定版本的 Nautilus API。以下为开发和代码审查的基线。新增本地实现前，先定位现成 API，核对它的行为与 CTP 输入是否匹配。若只能覆盖一部分，复用公共部分，在 CTP 边界补足差异，并用最小对照说明缺口。需改变核心状态的能力以公开引擎入口和原生消费者结果为验收条件。[官方共享机制](https://nautilustrader.io/docs/latest/developer_guide/adapters/#shared-baseline) · [核心缓存归属](https://nautilustrader.io/docs/latest/developer_guide/adapters/#factory-inputs-and-cache-ownership)

| 功能 | 优先复用的 Nautilus 机制 | CTP adapter 负责的部分 |
|---|---|---|
| 节点、客户端、路由 | `LiveNode`、`DataClient`、`ExecutionClient`、`ClientConfig`、对应工厂、`CacheView`、标准事件发送入口。 | 构建两个客户端，解析前置和柜台账户配置，实现各项标准命令到 SDK 的映射。 |
| 时钟、时间、数值与凭据 | 工厂注入的 `Clock`、`nautilus_common::live::dst` 的时间和任务入口、`UnixNanos`、`get_timezone`、`try_datetime_to_unix_nanos`、`Price`、`Quantity`、`Money`、`SecretString`。 | 解码 CTP 日期、时间及哨兵值，按合约和前置解释 `TradingDay`、`ActionDay`。SDK 凭据和浮点字段在协议边界转换。 |
| 任务、连接、重试 | `TaskGroup` 管理后台任务的取消与排空，`TaskHandles` 可用于仅需保管句柄的场景。`RetryManager` 用于可安全重试操作的超时、退避和预算。 | 用 ctp2rs 做 MD/Trader 生命周期、SPI 回调队列、登录与结算确认、订阅确认和恢复。CTP 负责判断前置返回码、查询流控及哪些请求可安全重试。未知结果的报单转查询和对账。HTTP/WebSocket 客户端及其握手工具适用于相应协议。 |
| 委托与成交 | `ExecutionEngine` 的订单状态机、`ExecutionEventEmitter`、`OrderIdentity`、`OrderContext`、`CommandFailure` 和 `OrderDeniedReason`。`FifoCache`/`FifoCacheMap` 用于有界近期回报去重。 | 维护 `FrontID/SessionID/OrderRef`、交易所系统委托号和原成交号的关联，选择跟踪单与外部单交付路径。处理 CTP 回报乱序、身份作用域和跨进程恢复。跨重启去重依赖可恢复的原始身份，近期 FIFO 仅覆盖在线窗口。 |
| 对账、风控与持久化 | LiveNode 的对账流程，标准 `OrderStatusReport`、`FillReport`、`PositionStatusReport`、`ExecutionMassStatus`。风险检查、核心缓存、账户和仓位由原生引擎维护。核心持久化沿现有 Nautilus 接口和经验证的后端。 | 发起 CTP 查询，核对 Query RequestID、结束标记、错误和会话代次；管理恢复期新单门槛。按实际需要保存核心报告无法表达的 CTP 原委托关联、结算依据及场所状态。 |
| 持仓、开平和清仓 | Nautilus `Order`、`Position`、HEDGING OMS、`RiskEngine` 和标准委托入口承载策略命令及策略仓位。 | 维护多空 × 今昨 × 冻结的柜台可平量，映射显式开平、检查价位网格及涨跌停。账户级清仓需要按 CTP 可平量拆为标准子单；通用 `close_all_positions()` 无法给出平今/平昨桶。 |
| 资金与费用 | `AccountState`、`AccountBalance`、`MarginBalance`、`Portfolio` 和 `OrderFilled.commission`。按公开对账契约评估 `requires_authoritative_fills` 和 `calculate_commission`，分别控制推断成交与费用计算。 | 解释资金、浮盈亏及冻结字段，处理费率套用、估算与实收、结算明细匹配。晚到修正须有引擎消费入口或已验证的重建路径。 |
| 行情、竞价与 K 线 | `FuturesContract`、`QuoteTick`、`TradeTick`、`InstrumentStatus`、`Bar`、`DataEngine`、标准订阅和请求。输入语义满足条件时优先用原生 aggregator。定时使用 Nautilus 时钟和对齐机制，`CalendarSchedule` 提供通用日历间隔。 | 维护交易所业务日、夜盘、节假日、休市和集合竞价规则。快照累计量的重定基、缺口及成交口径窗口由 CTP 边界处理。成交增量通过标准 `TradeTick` 发布，严格成交 K 线继续使用标准 External Bar。 |
| 测试与回放 | `DataTester`、`ExecTester`、`LiveNode`、`BacktestEngine` 和确定性时钟、任务入口。 | 提供脱敏原始回报、CTP 故障注入、柜台状态断言及业务日独立预期。 |

## 开发顺序与证据

以下阶段及既有证据作为历史纵向链路参考，后续实施次序、模块重构和放行以 [领域重构设计与验收](ctp-domain-refactoring.md) 为准。不得为了兼容旧阶段实现而保留错误账户边界或重复行情状态。

在线委托前先验收会话基础能力。OKX 的限频、重连和订阅恢复可作为组织参考。CTP 前置连接由原生 MD 和 Trader SDK 管理，适配器通过 SPI 接收连接状态，复用 Nautilus 的单调时钟、超时和任务管理。[锁定版 OKX WebSocket 实现](https://github.com/nautechsystems/nautilus_trader/tree/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/okx/src/websocket)

| 基础能力 | 当前实现与验收 |
|---|---|
| Trader 查询限频 | 每个会话的合约、资金、持仓、委托和成交查询走同一入口，相邻发送尝试至少间隔 1.1 秒。收到即时流控返回 `-2` 或 `-3` 时，按同一间隔最多重试一次，并分配新请求号。异步报错、超时和断线使查询失败，交易命令的限额另行验收。1.1 秒沿用已有前置实测配置，各柜台及跨会话总限额仍需分别确认。 |
| MD 重连 | 断线发布 Nautilus `SocketStateChanged`，保留最新订阅意图。使用新 SDK 句柄登录，重订阅确认后才发布报价。保留断线前最后一条报价用于拦截旧快照和完全重复快照。同一时间戳的盘口变化仍可发布。行情缺口保留。 |
| Trader 重连 | 断线撤销连接状态，作废在途查询及已完成但未应用的查询批次。使用新句柄、新回调队列重新认证、登录并查询账户、持仓、委托和成交。支持的空状态经 Nautilus 账户事件和标准执行报告恢复。存在未支持的成交、持仓、委托或本地未恢复状态时，保持不可用。 |
| 超时和退出 | 登录、MD 订阅确认、Trader 查询均有超时。主动关闭 MD 时最多等一秒确认退订，然后取消工作任务。取消会结束连接、重试和在途查询。TTS 6.7.11 在 SDK 断线回调后仍会发起内部重连。接管重连前确认旧句柄释放及 Egress FIFO 边界，释放时保留 SPI 到 SDK 调用返回；运行期在连接轮次间退避。 |

MD 多前置契约：初次从索引 0 开始，已确认的前置断线（含 OpenCTP TTS 实测 reason=0）或 Bootstrap 超时（连接/登录响应）才选择下一地址，每轮最多尝试候选数量；本地/未知故障保持当前索引，明确不可恢复错误停止。单地址失败亦退避；初始连接只尝试一轮，`connect_timeout` 为单地址登录预算。运行期前置不主动切回主地址；退避仅在已登录 Session 无已发现故障存续至少 30s 后于结束边界重置。正常静默不构成故障。真实 SDK 多前置行为及恢复时间待验。

连接质量观测只在 Bootstrap、会话结束、Release 和 Recovery 边界采样本地单调时钟，日志按 ClientId 与零基配置索引标识物理前置。逻辑 endpoint 保持 `ctp-md`。记录 attempt、login confirmed/failed、release 及 recovery；`front_wait_ms` 从 Native 初始化完成到 Worker 处理连接确认，`login_wait_ms` 从该确认到登录完成，均非纯网络 RTT。日志可离线聚合，不持有逐行情样本；行情源年龄、队列/投影延迟、动态排名不在本轮实施范围。

| 阶段 | 实现内容 | 阶段验收 |
|---|---|---|
| 1. 只读纵向链路 | 在 `ctp_api/` 封装 Trader 登录及合约查询、MD 登录及订阅。复用已验证的 SHFE 合约转换。用类型化配置和工厂将 `CtpDataClient` 接入 `LiveNode`。 | 用一个真实 SHFE 合约走同一入口。策略先看到标准 `FuturesContract`，再收到 `QuoteTick`。确定性测试覆盖查询分片、缺失合约、订阅取消、重连、关闭及旧会话回报。LocalCTP 再验证真实 SDK 边界。 |
| 2. 执行初始化与对账 | 加入 `CtpExecutionClient` 和工厂。先接账户、持仓、委托及成交查询与私有回报，走 Nautilus 标准 `AccountState` 和执行报告。等待完整同会话查询与私有流衔接，以引擎可见的状态决定新单是否就绪。 | 锁定的查询结果、柜台快照和引擎所见一致。缺字段、查询失败、会话过期、历史不全和对账期间收到新回报都有确定的处理结果。受影响的执行链路保持关闭，直到取得可用报告。 |
| 3. 最小可交易链路 | 执行账户可用后实现限价 Day、单笔撤单与显式开仓、平今、平昨。发送前保留客户端委托与 CTP 请求身份的可恢复关联。标准订单状态机接策略单，外部报告接手工单。Nautilus 和 CTP 各自维护本层负责的持仓事实。 | 策略经标准入口完成开仓、撤单和显式平仓。逐笔核对原成交号、成交量、余量、冻结、今昨库存和账户。用两个策略及独立手工会话核对成交归属。普通正反例先走确定性环境，再在目标前置取真实部分成交与撤余样本。 |
| 4. 运行中恢复 | 在同一个 `LiveNode` 验证真实 Trader 断线。新会话对账期间保留可关联的私有回报，按会话代次隔离旧查询。可能已送达的原单沿原身份查询。MD 独立恢复订阅并处理行情缺口。 | 断线到重新对账成功期间，新单均不送达柜台。查询期间新增成交、再次断线及进程重启都要核对原身份、零重发、零重复计量，以及柜台和引擎最后状态一致。 |
| 5. 专项验收与交付 | 用 `DataTester`、`ExecTester` 和 CTP 专项测试补齐首版能力表。并行验证结算费用、完整交易日 K 线和恢复反例。完成配置及限制说明，并按指南验证适用的性能和解析健壮性。 | 真实部分成交、费用与 K 线各自核对独立预期。用 LocalCTP 做受控边界测试，TTS 与 SimNow 分别验证兼容场景和原厂语义。每项结论记录实际环境、范围及证据。 |

### 正式下单前的费用与归属契约

首次成交按原身份发布，逐笔费用记录区分估算、未知和结算实收。锁定版 `FillReport` 要求费用值，因此第 2 阶段必须用真实柜台回报验证费用缺失时的恢复行为。对已取得的逐笔实收和有明确依据的费用估算分别验收。无法取得报告所需金额时，明确暴露缺口，禁止用零填补或从账户合计反推单笔。需要晚到费用对齐原生汇总时，以引擎支持的修正或权威历史重建作为独立放行条件。归属无法核实的外部平仓保留柜台事实，并将策略归属标记为待核对。[费用与历史验证](validation-plan.md#061-同等事实下的原生费用基线)

新实现按 OKX 的配置、工厂、数据及执行入口组织，复用 Nautilus 的任务、事件、状态机和对账机制。CTP 原生调用只进入 `ctp_api/`。OKX 缺少适用参考的环节再查其他官方实现。每阶段加的测试通过正式入口运行，已有探针和实收日志用作对照。

普通测试使用可追溯的脱敏实收 fixture，负例明确标记为故障注入。适用的官方测试项以可重复结果验收。模拟柜台联测同时检查策略事件及实际柜台订单和持仓，结果关联 [验证总计划](validation-plan.md)。[行情测试规范](https://nautilustrader.io/docs/latest/developer_guide/spec_data_testing/) · [执行测试规范](https://nautilustrader.io/docs/latest/developer_guide/spec_exec_testing/)

确定性测试从首个 SDK 入口开始。Nautilus 任务和时钟沿用其模拟接缝，回调顺序与会话故障由 CTP 测试输入驱动，真实 SDK 边界另用 LocalCTP 验证。同一输入应重现同一领域事件序列。官方维护级 DST 还包括静态及模拟运行检查，完整覆盖状态须另行记录。[官方确定性模拟要求](https://nautilustrader.io/docs/latest/developer_guide/adapters/#deterministic-simulation)

## 当前实现

根包已经实现只读 SDK 会话、合约查询、行情订阅、标准客户端工厂，以及执行客户端的 CNY 账户初始化。适配器在 `ctp_api/` 内访问绑定。行情与执行通过 `LiveNode` 交付标准事件。TTS 和 SimNow 第一套实测均验证策略收到 `rb2701.SHFE` 报价前已看到合约，且 Nautilus 缓存可读取已初始化的账户。

策略可从 `ctp-md` 观察真实 MD 前置连接状态；不再发布逐合约 `ctp-md-data/<合约代码>` 或 `ctp-md-calendar/<合约代码>` 伪 Socket 状态。删除统一源年龄 5 秒过滤及其触发的 Quote 去重重置、TradeTick 重定基、Book 重建；合法有序的迟到源观察按各投影契约处理，保留 ts_event/ts_init。订阅实例、计量连续性、Bar 截止和不可重开规则独立保留。时间水位在时间解析、合约有效期、源序及日历业务时间域验证后才推进；旧序帧不改状态，已知日历域错误仅保留 Raw 诊断，标准行情拒绝并中断计量和各投影的连续性。正常休市（已知无阶段）仍可更新有效盘口，不认领普通成交。有效时间上的独立字段错误不回退时间水位。删除统一 2s 未来偏差门槛，不用本地接收时间否定合法有序的源时间。水位保证已接受序列非递减，不证明源时间真实性；无法识别的源时间异常仍可能推进水位。实盘 Bar 的源时间归属和本地定时截止独立保留，正确的 UTC 系统时钟与行情源时间基准属于运行前提，不由逐帧过滤修复。日历订阅前检查及运行时错误诊断保留；不将可用计划等同于完整 Bar。删除回调队列年龄 5 秒重连门槛；正常 FIFO 积压不等于计量中断。保留 MD 1024 槽有界回调队列、原生会话有效性与真实溢出失效/唤醒规则，及订阅的单调接收边界；明确连接/流中断或交付失败才执行相应中断与恢复。Bar 依据原始接收时间、窗口与冻结 FIFO 前缀，而非 Worker 处理延迟，判断归属及截止。每个行情客户端在 Nautilus 数据分发队列中最多保留两批合计 512 条实时事件及一条内部确认；积压越限按现有缺口恢复契约处理。缓存时效及交易许可由使用价格的消费者根据当前时钟、时间戳、交易时段和自身风险契约判断；旧缓存不会因 Adapter 过滤或状态通知自动失效。

MD 订阅请求使用合约代码。客户端要求同一会话内每个代码唯一，并通过 Trader 合约查询校验其交易所。收到行情后，若快照携带交易所则再次核对。行情、交易日历、成交基线和盘口分别使用合约自身所属交易所。前置通过订阅回报拒绝个别合约时，已有订阅继续提供行情。被拒合约可在退订后重新订阅，也会在会话重连时重新尝试。

旧版本 TTS 原生断线探针（当前 DCE 正式日历仍未配置）验证了 `rb2701.SHFE` 和 `m2701.DCE` 通过同一个客户端按交易所订阅。两路报价在切断前均到达，重新登录后分别收到订阅确认并恢复，合约内的报价时间保持非递减。

`ctp-trader-front` 表示原生会话在线，`ctp-trader-account` 表示账户快照已完成适配器侧核验。外部委托、成交或断线会使旧快照失效。重连仍须通过账户及执行报告校验。若执行状态已变化且缺少完整对账证据，账户保持不可用。SDK 释放在独立线程执行，正常关闭和重连等待释放结果，超过两秒会停止该会话的恢复流程。原生共享库内部崩溃仍属于进程级故障。

### TradeTick

`subscribe_trades` 和 `unsubscribe_trades` 独立控制。成交、报价、盘口、原始快照和 K 线共用该合约的一个原生 CTP 行情订阅。Trading Calendar 为行情客户端必选依赖；缺失交易所或品种定义不能启动标准行情客户端，实盘连接前验证当前自然日覆盖，历史测试及 Replay 在源事件时间检查覆盖。TradeTick 依靠可信同业务日累计量差及已知交易阶段，普通正差采样 LastPrice；同连续阶段不以固定 60 秒拒绝，真实中断、跨阶段和跨业务日归属保护保留。集合竞价采用既有阶段与成交额验证，不再使用统一采样间隔过滤。未知/休市不能按普通成交处理。ts_event 为快照时间，ts_init 为接收时间；NoAggressor、合成 TradeId 及非真实逐笔语义不变。Bar 的独立窗口覆盖与收线策略保留。生产 Bar 不再依赖统一 60 秒 Snapshot 间隔：同连续阶段可信增量按源坐标采样；跨阶段正差需要确切左收盘及既有竞价/相邻阶段归属；可信量额零差可证明跨阶段静默。同业务日直接可信零量差、相邻连续阶段且无中间竞价时，金额缺失不否定静默；两端不得存在已识别金额矛盾，可为跨休市父窗提供覆盖。保留被计数校验拒绝的已提供金额端点标记，并保留最近有效金额作为同业务日校验锚点（不得用于构造跨缺失金额差）。跨休市观察链每一段须为可信零量差且无已识别金额矛盾，缺失金额不打断链；矛盾、正量或中断不可通过后续零差修复。提前发布仍要求原有直接零量零额证据；其他未知金额零差规则仍保守处理。跨阶段父级覆盖无可信量额零差证据时要求已观察的精确左收盘、现有右开盘 profile 和压缩时间衔接；不能以收盘前 1 秒的快照冒充收盘端点。后续集合竞价正差的左连续阶段 fallback 同样要求精确收盘及原成交额验证；精确坐标不证明源快照为交易所最终快照，只是当前采样端点契约。单一连续阶段内的时钟截止与静默规则不变；无竞价的相邻连续阶段正差不再受右开盘首秒限制：直接可信差且确切左收盘时，由每个 Bar 订阅验证自身左端点与目标窗口是否包含完整右前缀；否则拒绝分配。首场已验证竞价成交后直接可信累计量额零差可跨越开盘首秒；竞价量仅属于包含阶段起点的窗口，若错过该窗口不补发且记录失效量，后续窗口可利用已证实的连续静默前缀。已验证首场竞价之后的直接可信正差也可由包含开盘前缀的 Bar 采样，不能据此推导真实竞价/连续成交分割；跨窗正差不可分配，竞价量不移至后窗。开盘前缀不能替代更早日历窗口覆盖。TradeTick 对同业务日直接相邻的撮合/连续阶段可信正差，按当前 LastPrice 和源坐标采样，不再限制开盘首秒；这不是实际竞价/连续成交分割。撮合本身的成交额验证、跨休市与跨日保护及 Bar 窗口规则不变。首次订阅/重连 Rebase 仍使当前窗口失效；无其他前缀证据时，新窗口要求计划映射的窗口起点而非首秒内快照，同窗跨阶段无桥证据的端点兜底要求精确左右端点及压缩时间衔接。投影层首场已验证开盘前缀与正竞价 carry-in 独立；首场撮合累计量零亦可建立前缀（即使这是本 Bar 订阅的首次撮合基线，也没有历史正量需排除；skip_opening_auction 仅保护实际正量 carry-in），直接后续正差须由包含整个前缀的窗口采样，无矛盾零差可证明后续静默。计划投影无前缀证据的开盘首秒兜底改精确开盘；后续竞价正量归属不放宽。历史非日历测试专用 1/60 秒尾部 oracle 不属于生产契约。

- 首次订阅、重新订阅和断线恢复后的首个有效计数建立基线，即使已提供有效的 `LastPrice`。`TradingDay` 前进时，常规计量建立新业务日基线。同一已验证连续交易阶段内的正常静默不导致重定基或过滤。旧交易日及倒序时间戳忽略。同一时间戳上的不同正增量可分别发布。
- 同一交易日累计量回退时保留已接受的最高计数。首次达到或跨过该计数的帧重新建立基线，之后的正增量恢复发布。若正增量所在帧缺少有效 `LastPrice`，仍推进累计量基线，该增量不由后续价格补发。这个处理可能少计成交量，避免重发历史成交或将缺口成交归到恢复时的单个价格。
- 日历覆盖当前时段时，可区分集合竞价撮合、委托和仅撤单阶段。委托和仅撤单阶段只更新基线。撮合阶段须有可用的前置计数，并且 `Turnover` 增量等于 `LastPrice × Volume 增量 × 合约乘数`，通过才以撮合快照时间发布。首场撮合可用已观察的零计数或连接持续时的上一交易日作为起点。跨休市识别后续竞价须见到休市前最后一秒内的连续交易快照。撮合首帧只有累计值且缺少前置观察时只建立基线。未知覆盖或无法证明的阶段不认领普通或竞价成交。

`node_data_tester` 可用 `CTP_TEST_TRADE=1` 在标准 `on_trade` 回调观察主合约。默认加载 `config/calendar`，通过 `CTP_CALENDAR_DIR` 可替换日历目录。SimNow `rb2701.SHFE` 的一个实收夜盘样本中，盘前首帧 `LastPrice` 为 3073，累计量为零，20:59 撮合帧可核对为 3071 元、7,207 手，21:00 随后发布 60 手。实收盘中样本也有首帧价格有效而累计量非零的情况。

TTS 7×24 模拟前置的 `rb2701.SHFE` 只读断线试验中，首次订阅和重新订阅的首帧均返回 `LastPrice=3088`、累计量 33,659 手，重连首帧重复了原快照。观察期间累计量保持不变，策略未收到 `TradeTick`。另一次原始快照联测的重连首帧时间前进了 500 毫秒，价格 3087 和累计量 33,663 手均与首次订阅相同。受控回放另覆盖重连首帧价格有效及无效后，新增成交恢复发布的情况。其他前置和品种的首帧价格可用性仍需取样。

通过同一 `OrderMatchingEngine` 做 L1 回归时，挂在 3100 的买单面对 `3101 × 4` 和 `3100 × 1` 只成交 1 手，把总量作为 `3100 × 5` 输入会成交 5 手。两种输入都用 `NoAggressor`。`trade_execution=false` 时该用例不会成交，但它并不关闭全部 `LastPrice` 相关行为。需要评估逐笔成交驱动的成交量和成交次序时，使用具有逐笔语义的数据验证。见 [`tests/ctp_trade_matching.rs`](../tests/ctp_trade_matching.rs)。

### 原始 CTP 快照

通过 Nautilus `subscribe_data` 订阅 `nautilus_ctp::market_data::CtpTick::data_type(instrument_id)`，从 `on_data` 读取同名 `CustomData`。每条 `CtpTick` 对应一帧 CTP 深度行情回调，包含 SDK 的日期与时间字段、交易日累计成交量和成交额、持仓、价格统计及五档盘口。数据类型元数据包含合约 ID，订阅按配置的合约校验身份。有限浮点值保留 SDK 精度，包括 `f64::MAX` 等占位值，非有限值转为 JSON `null`。无法解析交易所时间时 `exchange_timestamp` 为空，Nautilus 事件时间回退为接收时间。

`node_data_tester` 可用 `CTP_TEST_RAW=1` 检查交付。受控 `LiveNode` 在当时已删除的无日历兼容模式下收到 17 条原始快照和 16 条标准 `TradeTick`，首帧的 `DBL_MAX` 保留在原始数据中，后续成交增量各为 3 手。

### 盘口与 K 线

`subscribe_book_depth` 和 `unsubscribe_book_depth` 对应标准 `OrderBookDepth`，与报价、成交增量和 K 线共用同一个原生行情订阅。行情客户端始终配置交易日历；盘口投影的字段合法性不以处于连续交易阶段为条件。`L1_MBP` 最多返回一档，`L2_MBP` 最多返回 CTP 推送的五档，实际深度由前置提供的有效档位和请求深度共同决定。空档省略，单边和全空快照可用于清空托管盘口。CTP 快照未提供逐委托 ID、订单数或交易所序号，相应字段使用零值。`managed=true` 由 Nautilus 更新缓存中的订单簿。重连后首份有效快照重新发布，同一时间戳上的档位变化继续发布。

`subscribe_book_deltas` 将相邻 CTP 快照之间观察到的价档变化发布为 `OrderBookDeltas`。首次订阅或重连后的首帧以 `Clear` 开始，再加入当前有效档位。后续只发送新增、消失及数量变化的价档。Nautilus 的 `subscribe_book_at_interval` 使用这条流维护盘口，再通过 `on_book` 发布定时快照。对于同一合约，托管订单簿可由深度流或增量流其中之一更新。

同一 CTP 帧按原生双边报价、盘口、成交增量的顺序投递。若节点启用从盘口派生报价，Nautilus 可按缓存中已收到的同价同量报价去重。策略同时订阅报价和托管盘口时，成交回调可以读取该帧已通过校验并更新的盘口与报价。

`node_data_tester` 可设置 `CTP_TEST_BOOK_DEPTH=5` 观察主合约盘口。`CTP_TEST_BOOK_MANAGED=1` 核对深度回调和托管缓存，`CTP_TEST_BOOK_INTERVAL_MS=250` 改用周期盘口。`CTP_TEST_BOOK_ONCE=1` 在首帧后退订。`CTP_TEST_DERIVED_QUOTES=1` 可同时开启引擎派生报价来检查去重。

SHFE 螺纹钢、热轧卷板和石油沥青支持标准 `LAST-EXTERNAL` 订阅。周期由 Nautilus `BarSpecification` 的单位与步长计算。当前接受 `MINUTE`、`HOUR`、`DAY` 和 `WEEK` 周期。三者的常规夜盘均为 21:00–23:00，日盘采用同一组连续交易时段。交易时段、累计量增量和窗口聚合分别维护。所有已订阅 Bar 周期消费同一份经交易日历校验的成交增量。各周期独立订阅和退订，与报价和成交增量共用原生 MD 订阅。[上期所交易时间](https://www.shfe.com.cn/services/calenderandholidays/tradinghours/)

K 线订阅依赖已发布的交易日历。日内窗口按业务日累计实际交易时间，休市后接着累计，实际收盘时保留不足一个周期的最后一根。窗口结束后预留 2 秒收线缓冲，Bar 事件时间为窗口结束时刻。普通边界增量归下一根，交易段结束时刻的已归属快照计入前一段的最后窗口。竞价成交暂留在连续交易序列之外，合格的竞价快照可提供开盘累计量基线。覆盖不完整的窗口暂不发布。旧的逐连续段聚合仅用于历史样本回归。秒级周期和独立竞价柱仍待实现。[CTP K 线聚合规则](ctp-bar-aggregation.md)

Bar 订阅检查品种的当前自然日覆盖，日线及周线还检查当前计划窗口。运行时保留有界日历/计量错误诊断，不使用 SocketStateChanged 表达日历覆盖。收线先处理当时已在 SDK 回调队列中的帧。迟到快照可以推进累计量基线，其量不会补进下一根柱。计数回退保留同交易日高水位，回到高水位的首个间隔标记为不完整。发布新日历文件后按发布流程重启节点，并用 `status` 检查覆盖到期时间。[日历维护](../tools/calendar/README.md)

旧版本 TTS 的六所样本均通过 Trader 查询合约，经 MD 接收报价，由策略确认标准 `QuoteTick` 的完整合约身份。测试合约为 `rb2701.SHFE`、`ec2701.INE`、`m2701.DCE`、`SR701.CZCE`、`IF2612.CFFEX`、`si2701.GFEX`。同一个 `LiveNode` 还通过 Nautilus 的交易所路由订阅并收到了 SHFE 和 DCE 两路报价。将 `rb2701` 配成 DCE 时，实测在加载合约阶段拒绝启动。另以 DCE 账户标签实测 CNY 账户初始化。证据见 `target/validation/ctp-tts-venue-matrix-final.json`、`ctp-tts-two-venues.log`、`ctp-tts-wrong-exchange.log` 和 `ctp-tts-venue-dce-account.log`。

广期所样本有一次在已收到报价后、节点断开客户端期间因 SIGSEGV 退出，多次原样复测正常退出，断开稳定性仍待定位。首次异常保留在 `target/validation/ctp-tts-venue-si2701.GFEX.log`。SimNow 第一套的 DCE 复测在启动连接时失败，独立的连接探针也超时，本次未取得 SimNow 非 SHFE 的行情证据。

启动对账从同一 Trader 会话读取持仓、委托和成交，收到各请求的终止回报后构建 `ExecutionMassStatus`。支持空报告和零成交的受理挂单。SHFE 还支持投机限价 Day 委托的部分成交、全成与撤单，以及能从逐笔成交重建的多空持仓。订单与成交身份包含合约和交易日，并分别使用 `OrderSysID` 和 `TradeID`。事件时间按上海时区和柜台自然日解析。报告以外部订单导入。

逐笔手续费取自调用方为该账户核验的 CNY 结算明细，并与查询中的合约、交易日、成交号、委托号、数量和价格核对。昨仓需要能验证其来源的结算历史。查询缺项、成交与持仓不一致、断线或收到并发私有更新时，适配器拒绝整份报告。Trader 重连后重新查询并与启动报告核对。断线期间的执行状态变化需要完整对账，当前会使执行连接保持不可用。

对账优先采用 Trader 登录回报中的交易日，并要求委托、成交和非零持仓查询的交易日与之相符。登录回报省略交易日时可从非空查询确定日期。新交易日的查询全部为空时，登录日可用于校验已平仓的历史报告。适配器拒绝标记为不完整的历史报告。

TTS 和 SimNow 构建均使用各自 ABI 的受控 Trader 样本，在 `LiveNode` 中恢复一笔外部委托、一笔成交和净空 1 手，仓位费用为 3.18 元。重连复放保持同一成交和费用。移除逐笔费用后，两套构建均拒绝启动。确定性测试还覆盖了用历史开仓验证平昨。原生柜台的非空账户完整对账仍待验收。

SimNow 第一套的 2026-11-30 原生查询中，SHFE 两笔全成委托的 `OrderStatus` 和 `OrderSubmitStatus` 均为 `0`。适配器接受这一全成组合，并继续核对柜台委托号、全部逐笔成交与累计成交量。12 月 3 日对 TTS、SimNow 第一套和第二套的原生只读复查均完成启动对账，三次查询均为空。历史非空回报保留了成交身份和实收费用，旧采集缺少委托时间与部分委托条件。只读探针现已采集这些字段，供下一次非空查询复放。对应日志为 `target/validation/ctp-nonempty-native-*-readonly.log`。[原始持仓和委托记录说明](validation/results/simnow-multi-reserve.md) · [逐笔结算费用证据](validation/results/ctp-final-followup.md#ctp-followup-054-夜盘跨日与结算续验)

### 运行只读验收

`cargo test --locked --offline --no-default-features --features openctp` 和默认 `cargo test --locked --offline` 分别构建 OpenCTP 与原厂 SDK 路径。已有三环境实收合约回放复用同一解析函数，见 [CTP-INSTRUMENT-ORDER-057](validation/results/ctp-instrument-order-validation.md)。

```sh
cargo run --locked --offline --no-default-features --features openctp --example node_data_tester
```

**行情日历配置：** `CtpDataClientConfig.calendar: Arc<TradingCalendar>` 必填。示例 `node_data_tester` 默认加载 `config/calendar`，可通过 `CTP_CALENDAR_DIR` 显式替换；不创建虚构 7×24 交易日历，不按 SDK 环境推导。当前正式日历仅覆盖 SHFE RB/HC/BU；其他品种必须提供经验证的日历。原生 SDK 采集探针可独立运行。

**行情源时钟契约：** `CtpDataClientConfig.market_data_mode` 保留 `CtpMarketDataMode::Live`（默认）和显式 `HistoricalTest`。两者使用相同合法有序行情投影，不以源年龄拒绝标准行情。TTS 7×24 历史兼容验证可显式设置 `CTP_TEST_MARKET_DATA_MODE=historical-test`，禁止实时 Bar 订阅（实时墙钟无法驱动历史源窗口），不是历史回放引擎，不证明可交易；应使用独立测试节点及 CtpReplayDataClient/CtpReplayFeed 实现历史虚拟时钟回放。SDK family 和原生 production_mode 不决定该配置。

原厂 SDK 使用默认 feature `ctp`。示例接受 `CTP_MD_LIBRARY`、`CTP_TRADER_LIBRARY`、`CTP_MD_FRONT`、`CTP_TRADER_FRONT`、`CTP_PRODUCTION_MODE`、`CTP_BROKER_ID`、`CTP_USER_ID`、`CTP_PASSWORD`、`CTP_INSTRUMENT`，认证需要时同时设置 `CTP_APP_ID` 和 `CTP_AUTH_CODE`。可选 `CTP_PEER_INSTRUMENT` 指定另一交易所的一只合约，验证同节点行情路由。可选 `CTP_TEST_ACCOUNT_ID` 启用统一 CTP 只读账户验收，取 issuer=CTP 的 Nautilus 内部账号标签（例如 CTP-RECOVERY）；示例将配置合约的实际交易所作为显式 execution routes，账户对账不按该集合过滤；启用时必须明确设置实际 `CTP_INVESTOR_ID` 与 `CTP_NATIVE_ACCOUNT_ID`，不从 `CTP_USER_ID` 推导。两者仅用于账户/查询主体核验，不作为正式交易权限。使用现有真实前置故障/关闭探针时也须提供这两个实际环境变量；受控夹具使用独立固定测试值。再设 `CTP_TEST_RECONCILE=1` 验证启动对账。可通过 `CTP_TEST_SETTLED_FEES` 传入逐笔费用 JSON 文件。每条记录的字符串字段为 `instrument_id`、`trading_day`、`trade_id`、`order_system_id`、`quantity`、`price`、`commission_cny`。可通过 `CTP_TEST_SETTLED_HISTORY` 传入带 `for_trading_day` 和 `report` 的 JSON 文件，其中 `report` 为 Nautilus 的 `ExecutionMassStatus`。示例只发送读请求和行情订阅。

可用逗号分隔的 `CTP_EXTRA_INSTRUMENTS` 为 `node_data_tester` 加载共享行情前置的额外合约。设置 `CTP_TEST_OBSERVE_SECS` 可在同一节点持续观察报价和连接状态。原生断线与超时可用 [前置故障探针](../validation-probes/tts-front-faults.py) 重现。先构建匹配环境的 `node_data_tester`，再使用默认 TTS 配置或指定 `--environment simnow`。`md` 场景可用 `--peer-instrument m2701.DCE` 让大商所合约与上期所合约共用一条行情会话，并核对断线后两路订阅都恢复。原生断线探针通过本机中继断开或暂停透传。`trader-empty` 和 `trader-fills` 系列场景使用受控 Trader，通过 `--headers` 指定所选 SDK 的 Linux 头文件目录。

在连续交易时段设置 `CTP_TEST_BAR=1` 和 `CTP_CALENDAR_DIR` 后运行示例，策略经标准订阅打印主合约的收线时间和 OHLCV。测试前置使用独立目录下的仿真日历 TOML。设置 `CTP_TEST_BAR=all` 可观察配置中的全部受支持合约，例如主合约为 `rb2701.SHFE`，额外合约为 `hc2701.SHFE,bu2701.SHFE`。可用 `CTP_TEST_BAR_PERIODS=1-MINUTE,3-MINUTE,15-MINUTE,1-HOUR,2-DAY,1-WEEK` 同时订阅多个周期，默认只订阅 1 分钟。下列命令重放旧口径的 SimNow 实收样本。

```sh
CTP_BAR_REPLAY=target/validation/ctp-060-strict-full-tail-spec.json \
  CTP_BAR_OPEN_REPLAY=target/validation/simnow-054-night-bars.AVhWWD/spec.json \
  cargo test --locked --offline data::tests -- --include-ignored
```

实收夜盘回放核对了 43 根完整分钟线，跳过接入时尚无独立累计量基线的第一根。SimNow 第一套原生行情链路下，策略收到 11:03 和 11:04 收线的两根分钟线，分别为 `3089/3089/3087/3088/272` 和 `3088/3089/3088/3089/119`，与同一时段另一会话独立采集计算的 OHLCV 一致。本机证据为 `target/validation/shfe-minute-adapter-comparison.json`。

SimNow 螺纹钢夜盘开盘实收回放从 20:59 原始竞价快照取得 7,207 手基线。21:00 首根连续交易分钟线的量为 14,505 手，后续三根连同首根的 OHLCV 均与独立预期一致。08:59 开盘边界以及热卷、沥青的合约隔离用受控样本验证。热卷、沥青各自的完整实收分钟验收仍待进行。

| 会话验收 | 证据 |
|---|---|
| MD 原生断线 | TTS 6.7.11 与 SimNow 6.7.13 均经本机中继断开。策略收到连接状态变化。重新登录、订阅确认、恢复报价依次出现，报价时间戳保持非递减。旧快照、完全重复快照和同时间戳盘口变化由确定性测试分别覆盖。 |
| Trader 原生断线 | 查询期间断线导致启动对账失败。同一运行中的节点还验证了 Trader 断线时 MD 可继续行情。TTS 带 5 笔委托和 4 笔成交时保持不可用，空状态下 TTS 与 SimNow 均恢复账户并发布连接状态。 |
| Trader 迟到回报 | 受控 6.7.11 Trader ABI 样本执行重新认证、登录和对账。故障句柄释放时回送旧查询及私有成交，新会话仍能恢复。三个 Trader 句柄均完成释放。 |
| 非空账户启动与重连 | 受控样本复跑日志见 `target/validation/ctp-nonempty-tts-trader-fills-verified.log` 和 `target/validation/ctp-nonempty-simnow-trader-fills-verified.log`。两套构建的缺费用对照均返回启动错误。 |
| 非空账户恢复被拒绝 | TTS 和 SimNow 的受控 Trader 分别在重连后返回一笔新增挂单，以及在查询过程中推送一条与快照相同的私有成交回报。两个场景均保持执行连接不可用，Nautilus 未收到新的账户状态或对账报告。行情继续，策略从缓存仍读到原委托、原成交、净空 1 手和 3.18 元费用。日志为 `target/validation/ctp-recovery-*-trader-fills-*.log`。 |
| 跨交易日对账 | 确定性测试覆盖当日无委托和成交时恢复昨仓、平昨后在空交易日恢复两笔历史成交，以及拒绝标记为不完整的历史。受控 Trader 场景 `trader-fills-stale-day` 验证登录日与查询交易日不一致时拒绝启动。 |
| 昨仓启动与重连 | `trader-fills-overnight` 使用合成的前日结算历史，受控 Trader 在翌日只返回昨空 1 手。TTS 和 SimNow 的策略在启动及重连后核对同一委托号和成交号、成交价 3179 元与手续费 3.18 元。移除历史或历史成交的费用字段均导致启动失败。日志为 `target/validation/ctp-*-trader-fills-overnight*.log`。SimNow 第一套的原生只读复查仍为空账户。 |
| 多合约执行恢复 | `trader-fills-multi` 使用本地受控 MD 与 Trader，通过 TTS 和 SimNow 各自的 SDK ABI 回放三个 SHFE 合约、四笔成交。启动及重连后逐笔核对柜台委托号、成交号、价格、数量和费用。螺纹钢的两笔成交均保留，多 2 手、费用合计 6.03 元。移除沥青成交的单笔手续费后，`trader-fills-multi-no-fee` 验证整份启动对账被拒绝。日志为 `target/validation/ctp-*-trader-fills-multi*-offline.log`。 |
| 超时与退出 | 持续流控和超时取消使用虚拟时间验证。原生测试覆盖重连登录超时、MD 订阅确认超时、启动查询回报超时及节点停止。SimNow 6.7.13 连续 20 次正常启停。 |

OpenCTP 6.7.11 的原生故障栈曾出现在断线后的 `CServerConnector::AsyncConnect` 和 Trader 的 Boost.Asio `scheduler_operation::destroy`。当前实现先退避，再释放旧句柄。释放前尽量留出 250 毫秒的无回调时间，等待上限为 500 毫秒。该保护只用于 TTS 构建。短周期启停压力测试仍在连续 31 次正常后观察到一次原生 SIGSEGV，发生在 `LiveNode` 记录事件循环停止之后。完整退出稳定性尚未通过，兼容措施不能作为在线执行的放行依据。可用 `tts-front-faults.py shutdown-loop` 重复该场景。

本机原生证据为 `target/validation/ctp-adapter-tts-account.log`、`ctp-adapter-simnow-first-account.log` 和 `ctp-adapter-tts-reconcile.log`。
