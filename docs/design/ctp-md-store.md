# ctp-md-store（CTP 行情数据仓库）

状态：已实现阶段 1 的独立录制、分钟 Bar 落盘和库内查询。其余阶段见开发计划。

`ctp-md-store` 盘中录制 CTP 行情并提供已收线且已落盘的历史 Bar，盘后使用独立来源校对、补齐和修正。Live 和 Backtest 通过 Adapter 的标准入口消费同一份历史数据。合约、周期和数据目录均由配置给出。任何具体合约只出现在测试夹具或部署配置中。

## 1. 数据流和职责

```mermaid
flowchart LR
    CTP[CTP 行情] --> Standalone[独立录制会话]
    CTP --> Adapter[策略的 CTP DataClient]
    Standalone --> Record[后台录制任务]
    Adapter -->|已订阅快照，Core 入口前旁路| Record
    Record --> Raw[原始快照和覆盖记录]
    Raw --> Intraday[盘中收线与落盘]
    Intraday --> Catalog[唯一的 Nautilus Catalog]
    Raw --> Replay[盘后原生回放]
    Replay --> Reconcile[逐窗对账]
    Vendor[GM 等独立历史来源] --> Reconcile
    Reconcile -->|补齐或修正受影响记录| Catalog
    Reconcile --> Diffs[可逆对账差异]
    Strategy[Live 策略] -->|标准历史请求| Adapter
    Backtest[Nautilus Backtest] --> ReplayAdapter[CTP 回放适配入口]
    Adapter -->|委托历史查询| History[store 历史查询接口]
    ReplayAdapter --> History
    History --> Catalog
    Adapter --> Strategy
```

两种录制模式复用现有 CTP `DataClient` 和同一套后台录制任务。store 维护历史 Bar 和合约定义，并提供历史查询接口。CTP Adapter 负责 Nautilus 的标准请求和响应，Nautilus Catalog 是 store 内部的持久化实现。第三方 SDK 只出现在盘后数据准备入口。Native MD 的投影规则、交易日历的解释和策略缓存继续由现有组件负责。第三方字段与时间对照依据见 [历史行情研究](ctp-historical-market-data.md)。

## 2. 盘中录制

**录制不得妨碍策略热路径。** 两种模式分别服务于全市场录制和策略实际订阅行情的留样。

- **独立录制。** `ctp-md-store record` 以只读行情进程运行，使用自己的会话，覆盖配置范围内柜台可订阅的全市场合约。录制进程订阅 `CtpTick`，复用现有 Adapter 的连接、订阅和恢复机制，可独立于策略启动和停止。
- **策略随录。** 复用策略的行情会话，范围限定为策略实际订阅并收到的行情。复用该会话的快照，在进入 Nautilus Core 前旁路投递给后台写盘任务。录制不发起额外订阅，不经过 Core 的逐帧录制 Actor 回调。Bar 聚合由现有路径执行一次。策略节点可显式启用此模式，启用前须通过延迟和故障隔离验收。

策略随录在热路径上只向有界队列尝试一次非阻塞投递。序列化、压缩、写盘和校验在后台执行。队列满时按录制缺口处理，写盘失败时标记录制失败或停止该录制任务，策略行情继续按原路径处理。录制故障不得引入等待、重试或同步文件 I/O。

两种模式均使用 Native 合约定义核对交易所、交割身份和生命周期。数据按合约和交易日使用，夜盘归其业务交易日。落盘沿用 Nautilus 的合约分区和时间索引，快照保留交易日、源标签、接收时刻和原始顺序。行情连接的断线和重连记录在事件日志中，用于定位受影响的时间段。同一交易日内重连前后的数据仍按原合约和交易日读取。队列溢出、写盘失败和异常退出保留未封口状态，原生订阅拒绝沿用 Adapter 日志。

独立录制使用 `nautilus-persistence` 的底层 Parquet streaming writer。后台 writer 使用 Feather 暂存，按周期或退出时向 Catalog 提交，成功后清理暂存。录制编号标识一次进程运行，用于恢复它的暂存文件，并与接收序号一起复原同时间戳快照的顺序，内容相同的快照允许重复。异常退出时，下次启动先复用 Nautilus 恢复并提交旧暂存中可读的批次，再开启新录制。已恢复的批次保留原来的未封口状态。相同来源、合约及时段由配置选定一个录制方持久化，原始快照供盘后重放与快照级回测共用。

已有效收线的 Bar 落盘后即进入历史查询，包括本交易日的 Bar。盘中产物遵循现有收线与数据校验规则，其生成和持久化不得给策略热路径增加一套重复聚合。断线只影响相应窗口，断线前已有的有效 Bar 与恢复后满足收线条件的 Bar 仍可查询。跨越缺口且证据不足的部分聚合不得作为完整 Bar 提供。

## 3. 盘后对账和多周期 Bar

盘后对账按交易日核验已经落盘的 Bar。作业读取录制分段、合约定义、交易日历和第三方历史文件，必要时用现有回放路径复核原生分钟 Bar。按合约、单位、阶段和窗口标签逐窗比较 OHLCV。对账未完成或第三方未响应时，已有有效 Bar 继续可查。空窗须有未成交覆盖的证据，缺记录或两侧都无记录只表示覆盖未证实。第三方额外快照不用于构造原生 Tick 或接收时间。

首版对账和聚合规则如下。

- 对照一致时保留原记录。发现差异时记录来源和原因，有可靠证据才补齐或修正。尚未解决的差异不否定其他已有的有效 Bar。
- GM 等来源有而原生缺失时保留补齐候选。来源在相应市场、合约和阶段的字段、标签、覆盖和可见时刻满足已验策略后，才将历史 Bar 写入 Catalog，并标记其第三方来源。
- 记录已知缺口及影响的窗口。缺少依据的窗口及依赖它的上级周期不作为完整 Bar 写入。
- 使用交易日历和已验证的窗口规则，从合格分钟数据生成配置所需的日内周期。首批验收 `1m`、`5m`、`15m`、`30m`、`60m`、`1d`。日线需独立核对日终统计和最终性，周线只使用已最终确认且覆盖完整交易周的日线。更高周期按配置和相同覆盖约束生成。

标准 `Bar` 与合约定义使用官方 `ParquetDataCatalog` 写入，Live 和 Backtest 共用同一套 Parquet 文件。每个 `BarType` 和窗口结束时间只对应一条当前正式 Bar。盘中写入和盘后修正作用于同一份数据。若后续持久化持仓量等扩展字段，只单独保存新增字段和关联标识，保证标准消费者可以独立读取 `Bar`。

Catalog 文件名描述文件时间边界。store 查询时根据交易日历、已有记录和录制异常判断所请求的覆盖。文件索引由 Nautilus 管理，store 私有元数据记录来源和已知异常，供查询、盘后处理和运维使用。

每次对账记录结果及本次可逆差异。日志记录 `BarType`、窗口结束时间、来源、实际生效时刻以及反向操作所需的数据。

| 操作 | 对账差异 | 恢复方式 |
| --- | --- | --- |
| 修改 | 变动字段的旧值和新值，包括实际变动的时间字段 | 恢复旧值 |
| 补齐 | 新增记录的标识和完整值 | 移除此条新增记录 |
| 移除错误记录 | 被移除记录的标识和完整旧值 | 恢复该记录 |

修正只原子替换受影响的 Parquet 分区。差异日志与目录更新使用可恢复的提交过程，重启后能判断批次是否生效并安全重试，避免已更新数据缺少对应差异，或一次修正被重复应用。从当前数据逆序撤销后来已生效的差异，即可恢复指定对账前的数据。持久化保留一套当前 Catalog 和差异日志。策略查询无需选择版本，已交付的实时 Bar 保持原状。

## 4. Live 预热和 Backtest

**消费者沿用 Nautilus 和 CTP Adapter 的使用方式。** Live 策略通过 `request_bars` 向现有 CTP DataClient 请求历史，并沿用 `update_subscriptions` 衔接实时订阅。Adapter 将查询交给 store，再按 Nautilus 的请求 ID 和响应契约返回。Backtest 通过相应的 CTP 回放适配入口复用同一历史查询能力，标准使用方式以锁定版真实回测消费者验收为准。策略及回测程序无需直接访问 Catalog、解析私有日志或传入 store 专用参数。

Adapter 已有的本地 JSON 历史入口用于现有调用方。store 接入验收后迁移标准 Bar 的生产历史来源，保留标准请求入口。现有回放和扩展 Bar 调用方按各自的消费契约验证迁移。

store 查询截至请求时已经可用的 Bar。对于明确指定的时间区间，只在该区间内返回实际可用记录，根据标准请求响应语义表达缺口或不足。`ts_event` 表示窗口结束，`ts_init` 表示记录的可见时刻。需要按当时可见数据重现回测时，由 store 使用差异日志恢复对应结果，盘后修正不得提前进入盘中回测。此过程不持久化第二套历史。

## 5. 拟定代码组织与使用方法

### 5.1 Crate 边界和依赖

`ctp-md-store` 在 `tools/ctp-md-store/` 下作为独立 Cargo crate，同时提供 `lib` 和 `bin`。`lib` 提供写盘、恢复和 Catalog 查询。`bin` 已提供 `record`，盘后对账和检查命令随相应阶段交付。

编译依赖方向为 `ctp-md-store → nautilus_ctp`。独立录制复用 `nautilus_ctp` 的行情客户端，盘后作业复用其回放和 Bar 聚合。`nautilus_ctp` 可单独构建。构建 `ctp-md-store` 时，Cargo 构建或复用所需的 `nautilus_ctp`。录制队列的接入接口由 `nautilus_ctp` 提供，写盘端由 `ctp-md-store` 的 `lib` 实现。两库由策略宿主在构建 `LiveNode` 时连接，共用同一个 CTP DataClient 和同一套 CTP SDK feature。接入无需更改 Nautilus Core 或 ctp2rs。

| 位置 | 职责 |
| --- | --- |
| `tools/ctp-md-store/src/lib.rs` | 历史查询和后台录制的库入口，供 Adapter 接入和 CLI 使用 |
| `tools/ctp-md-store/src/main.rs` | `record`、`reconcile`、`inspect` 命令及配置读取 |
| `tools/ctp-md-store/src/record.rs` | 独立模式订阅 `CtpTick`，接入共用录制写盘任务 |
| `tools/ctp-md-store/src/snapshot.rs` | 原始快照的 Nautilus 自定义持久化类型和 Arrow 编解码 |
| `tools/ctp-md-store/src/writer.rs` | 两种模式共用后台录制任务，驱动 Nautilus 底层 writer 并记录已知录制异常 |
| [CTP 行情处理路径](../../src/data.rs) | 策略随录在 Core 入口前的非阻塞旁路 |
| `tools/ctp-md-store/src/reconcile.rs` | 调用回放、独立对账、逐窗选择及多周期聚合 |
| `tools/ctp-md-store/src/publish.rs` | Nautilus Catalog 写入、对账差异提交和异常恢复 |
| `tools/ctp-md-store/tests/` | 多合约录制、盘中查询、缺口、对账差异恢复和标准 Adapter 消费验证 |
| [Goldminer](../../tools/goldminer/README.md) | 盘后第三方下载、字段解析和验证依据 |

### 5.2 独立运行

独立录制通过一个只注册行情客户端的 LiveNode 运行。启动时复用 CTP Provider 只读查询合约定义，因此需要配置 Trader SDK 和查询前置。将下面的字段填入本机的 `test_data/local/ctp-md-store.local.toml`。路径相对于启动目录。 `instruments` 填写需要录制原始行情的 Nautilus 合约 ID，`minute_bars` 从中选择由现有 Adapter 支持生成分钟 Bar 的合约。仅录制快照时可省略 `minute_bars`。

```toml
environment = "Sandbox"
production_mode = false
md_library = ""
md_fronts = []
trader_library = ""
trader_front = ""
broker_id = ""
user_id = ""
password = ""
# 如果前置要求认证，填写 app_id 与 auth_code。
calendar = "config/calendar"
store = "test_data/local/ctp-md-store"
instruments = []
minute_bars = []
```

```bash
cargo run --locked --manifest-path tools/ctp-md-store/Cargo.toml -- \
  record --config test_data/local/ctp-md-store.local.toml
```

默认构建原厂 CTP。使用 OpenCTP 时在 `--` 前加 `--no-default-features --features openctp`，当前原生 ABI 验收状态见 checkpoint。运行中可用 Ctrl-C 请求正常停止并等待后台写盘完成。

`catalog/data/` 由 Nautilus 管理，一套文件存储合约定义、标准 Bar 和按合约分区的原始快照。`staging/live/` 是原始快照提交前的暂存区。`runs/<录制编号>/events.jsonl` 记录录制范围、启动/停止、观察到的 socket 状态和恢复。开始、断线和重连记录只证明实际观察到的状态，完整覆盖仍要结合交易时段及行情证据判定。同一路径由单个写入进程持有录制锁。

`Store::bars` 可在录制进行时按窗口结束时间和可见时间读取已经落盘的分钟 Bar。库返回区间内实际记录，缺失的窗口保留为空。同一序列连续收线而发布时间相同时，写入的 `ts_init` 在前一根的基础上递增 1 纳秒，使各个待查询的 Parquet 文件时间区间互不重叠。窗口结束时间和 OHLCV 仍由 Adapter 产生。阶段 2 将 store 查询接入标准历史请求，并按 Nautilus 响应契约表达覆盖状态。盘后命令的输入由调度者按合约交易日准备。

### 5.3 策略宿主接入随录

1. 策略宿主依赖 `nautilus_ctp` 和 `ctp-md-store` 的 `lib`，通过库启动后台写盘任务并持有其生命周期句柄。
2. 构建 `LiveNode` 时，将 store 的历史查询入口接到现有 CTP DataClient。启用随录时再接入录制队列的发送端。节点只注册一个 CTP DataClient，实际录制范围由策略订阅决定。
3. 运行期间，Adapter 在 §2 所述边界非阻塞投递快照，后台任务消费并写盘。宿主停止时负责关闭录制入口和后台收尾。

策略历史预热仍走 Nautilus `request_bars`。例如，请求某个配置合约最近 200 根已发布的 5 分钟 Bar，收到完整应答后启用依赖该指标的策略逻辑。Rust 接口签名、CLI 选项、配置字段、队列容量、分段大小和写盘批次等细节在实施阶段确定，录制性能参数以实际负载下的验收结果为依据。

## 6. 开发计划与阶段验收

每阶段单独验证、记录并提交，完成后停在该阶段。实际结果见 [阶段 0 checkpoint](../testing/trader-checkpoint.md#ctp-md-store-阶段-0基线与接口验证)和 [阶段 1 checkpoint](../testing/trader-checkpoint.md#ctp-md-store-阶段-1独立录制和盘中分钟-bar)。

| 阶段 | 交付 | 验收 |
| --- | --- | --- |
| 0 基线与接口 | 核对锁定版 Nautilus 的 writer、Catalog、标准历史请求和回放入口，复跑已有回归并验证原始快照往返 | 无 SDK 的 Arrow/Catalog 验证、双 SDK 的历史预热和回放定向验证、官方 writer 快照往返。标明既有回归阻塞及仍待实测的路径 |
| 1 独立录制与盘中分钟 Bar | 新建 store crate 的库和独立录制命令，复用现有行情会话与聚合，录制快照并把已收线的标准 `1m` Bar 写入 Catalog，提供 store 内部查询 | 用至少两个配置合约验证跨自然日夜盘、重数与顺序、分段封口及异常恢复。验证当日收线落盘即查、断线前后可用窗口可查，跨缺口的部分聚合不冒充完整 Bar |
| 2 Live 预热与 Backtest | 将 store 的历史查询接入 CTP DataClient 与回放适配入口 | LiveNode 和实际 Nautilus 回测消费者通过标准请求读取同一份 Catalog。验证指定区间、历史不足、部分覆盖、首根实时 Bar 和无重复交付。保留现有本地历史来源的调用兼容性 |
| 3 盘后分钟对账 | 支持离线第三方输入、逐窗对账、同一 Catalog 分区更新和可逆差异日志 | 覆盖修改、补齐及移除。注入提交中断，验证分区和日志可一起恢复、重试不重复应用、逆序撤销能还原盘中可见结果，对账中其他可用历史仍能查 |
| 4 多周期与第三方实样 | 由合格分钟数据生成配置内周期，验证第三方来源及日线和周线最终性 | 验证 `1m`、`5m`、`15m`、`30m`、`60m`、`1d` 的时段边界、缺口传递和标准预热。通过真实来源核对日终统计，周线以完整且已确认的交易周为准 |
| 5 策略随录 | 在 Core 入站前为实际订阅的行情接入有界非阻塞队列，共用独立录制的后台 writer | 固定输入、订阅及策略配置，对比开关前后的策略收件延迟、尾延迟和分配。验证聚合只执行一次，队列饱和、慢盘和写失败时策略仍按原路径接收行情，录制缺口可核查 |

### 6.1 锁定版接口结论

- 原始快照的录制类型使用显式的合约分区标识。保留 `CtpTick` 的原始字段和接收时间，并在一次录制进程运行内另记接收序号供跨合约还原。现有策略订阅标识继续由 Adapter 管理。
- 采用官方 Parquet streaming writer。配置提交成功后清理 Feather 暂存。进程异常终止后的可读边界取决于实际写入的批次，分段恢复和重复写入防护在阶段 1 做故障验证。
- 标准历史请求由 Nautilus Core 按原 ClientId 路由。Adapter 保留请求 ID、参数和原区间，后台执行 store 查询。查询按 Bar 的 `ts_event` 核对窗口，按 `ts_init` 约束可见性。Catalog 的文件索引和查询时间边界基于 `ts_init`，store 需以此为读盘条件再应用窗口语义。
- 锁定版 `DataRequestFailed` 支持携带部分 `DataResponse`。覆盖已确认时返回标准响应，覆盖有缺口时可携带区间内已有的 Bar 并报告失败，读取失败或不可用时报告失败。已有回放的虚拟时钟响应机制可供复用。部分响应仍需在阶段 2 端到端验证。

先完成离线闭环。连接柜台及第三方在线下载按实际环境和已授权范围执行。真实行情容量、第三方补齐资格和日线最终性各自依据实际结果验收。
