# ctp-md-store（CTP 行情数据仓库）

状态：已实现独立录制、可选的客户端行情录制、Live 和 Backtest 标准历史查询，以及盘后 Tick 对照和原生 Bar 重算。store 接受 Adapter 生成的 `1m`、`5m`、`15m`、`30m`、`60m`、`1d`。实样对照资格和日线最终性按验收证据判定。

`ctp-md-store` 盘中录制 CTP 行情并提供已收线且已落盘的历史 Bar，盘后用独立来源核对实采 Tick 并生成最终 Tick 文件。独立聚合作业读取该文件，用 Adapter 一次生成指定的多个 Bar 周期。Live 和 Backtest 通过 Adapter 的标准入口消费同一份历史数据。合约、周期和数据目录均由配置给出。任何具体合约只出现在测试夹具或部署配置中。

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
    Raw --> Reconcile[盘后 Tick 对账]
    Vendor[GM 等第三方 Tick] --> Reconcile
    Reconcile --> FinalTicks[对账完成的 Tick 文件]
    Reconcile --> TickAudit[Tick 对账日志]
    FinalTicks --> Replay[Adapter 单次回放与多周期聚合]
    Replay --> Catalog
    Strategy[Live 策略] -->|标准历史请求| Adapter
    Backtest[Nautilus Backtest] --> ReplayAdapter[CTP 回放适配入口]
    Adapter -->|委托历史查询| History[store 历史查询接口]
    ReplayAdapter --> History
    History --> Catalog
    Adapter --> Strategy
```

独立录制和宿主启用的客户端录制均复用现有 CTP `DataClient` 和同一套后台录制任务。store 维护历史 Bar 和合约定义，并提供历史查询接口。CTP Adapter 负责 Nautilus 的标准请求和响应，Nautilus Catalog 是 store 内部的持久化实现。第三方 SDK 只出现在盘后数据准备入口。Native MD 的投影规则、交易日历的解释和策略缓存继续由现有组件负责。第三方字段与时间对照依据见 [历史行情研究](ctp-historical-market-data.md)。

## 2. 盘中录制

**录制不得妨碍策略热路径。** 独立录制由命令配置订阅范围。客户端录制随宿主现有的行情订阅运行。

- **独立录制。** `ctp-md-store record` 以只读行情进程运行，使用自己的会话，覆盖配置范围内柜台可订阅的全市场合约。录制进程订阅 `CtpTick`，复用现有 Adapter 的连接、订阅和恢复机制，可独立于策略启动和停止。
- **客户端录制。** 宿主可在创建 CTP DataClient 时启用。录制范围由该客户端的实际订阅决定，多位消费者可以共享同一条行情流。Adapter 在进入 Nautilus Core 前非阻塞投递给后台写盘任务，Bar 聚合由现有路径执行一次。

客户端对每个已接纳的原生快照和收线且持仓量有效的 `CtpBar` 至多尝试一次非阻塞投递。有 `CtpTick` 订阅时共用已有快照，其他订阅使用原生字段在后台构造持久化快照。队列首次溢出时记录缺口并关闭录制入口，写完已接纳的前缀。运行中的写盘失败记入日志并留下未封口的运行，行情继续沿原路径交付。

两种模式均使用 Native 合约定义核对交易所、交割身份和生命周期。数据按合约和交易日使用，夜盘归其业务交易日。落盘沿用 Nautilus 的合约分区和时间索引，快照保留交易日、源标签、接收时刻和原始顺序。行情连接的断线和重连记录在事件日志中，用于定位受影响的时间段。同一交易日内重连前后的数据仍按原合约和交易日读取。队列溢出、写盘失败和异常退出保留未封口状态，原生订阅拒绝沿用 Adapter 日志。

合约定义按精确 `InstrumentId + ts_init` 区分版本。重复录制时，即使市场属性不变，新的初始化时刻仍保留独立快照；同一版本内容完全一致则幂等，内容冲突明确报错。同一批次也使用该约束。Nautilus 的时间范围查询在该时点没有定义时可能返回此前最新版本，此回退用于历史读取，而不构成写入时的同版本冲突。

独立录制使用 `nautilus-persistence` 的底层 Parquet streaming writer。后台 writer 使用 Feather 暂存，按周期或退出时向 Catalog 提交，成功后清理暂存。录制编号标识一次进程运行，用于恢复它的暂存文件，并与接收序号一起复原同时间戳快照的顺序，内容相同的快照允许重复。异常退出时，下次启动先复用 Nautilus 恢复并提交旧暂存中可读的批次，再开启新录制。已恢复的批次保留原来的未封口状态。相同来源、合约及时段由配置选定一个录制方持久化，原始快照供盘后重放与快照级回测共用。

已有效收线的 Bar 落盘后即进入历史查询，包括本交易日的 Bar。盘中产物遵循现有收线与数据校验规则，其生成和持久化不得给策略热路径增加一套重复聚合。断线只影响相应窗口，断线前已有的有效 Bar 与恢复后满足收线条件的 Bar 仍可查询。跨越缺口且证据不足的部分聚合不得作为完整 Bar 提供。

## 3. 盘后 Tick 对账与独立 Bar 聚合

### 3.1 Tick 对账

对账按合约、业务交易日及指定时段比较实采 CTP Tick 和第三方 Tick。双方使用已验证的标签映射和共同字段，并保留同一源时间的顺序和重数。第三方 Tick 必须提供已归一化的 `open_interest`，补齐记录直接使用该字段的已验证实值。默认范围是相关业务交易日。夜盘归日历给出的业务交易日。

对已有相邻实采锚点、同一连续阶段且顺序唯一的缺行，使用参考源补齐已知字段。`ts_event` 取归一化源时间。`ts_init` 在两条实采接收时刻之间按源时间插值；锚点源时间相同时，按已确认的记录顺序插值。超出 Adapter 毫秒精度、累计量额回退或位置不唯一的缺行保持未决。已采集记录保留源时间和接收时间。持仓量是独立观察量，允许升降，补齐时不插值。

作业在范围内的 Tick 内容、顺序和重数一致时，写出独立 JSON Tick 文件，包含合约定义、业务交易日、核对范围，以及按接收顺序排列的实采和补齐记录。核对范围之前的实采记录随文件保留，用于建立回放基线。若差异未解决或封口和连续性证据不足，作业记录未决结果。原始录制文件保留。

对账日志只记录 Tick 差异、推导结果和实采锚点。执行时间用于记录作业结果。日志放在 `ctp-md-store/reconciliation/tick-journal/<交易日>/`，每次调用记录一份报告。

### 3.2 Bar 聚合

聚合作业读取完成的 Tick 文件、交易日历和一组指定的 BarType。一次 Adapter 回放同时驱动全部周期。每个周期按自身的交易窗口和收线规则生成 `CtpBar`。可以重复使用该 Tick 文件，为新增周期或另一个 Catalog 生成 Bar。

作业写入核对范围覆盖整个窗口、且 Adapter 已收线并有有效持仓量的 `CtpBar`。成交量和持仓量都是必填字段。缺窗列入结果，已存在的有效 Bar 继续保留。跨休市窗口沿用 Adapter 的累计交易时长。日线收线与结算最终性各有独立证据，周线入库仍待完整交易周证据。

聚合和盘中录制只写 Nautilus Catalog 的 `data/custom/CtpBar/<BarType>/` 分区。聚合作业按序列原子发布分区，复用未涉及的 Parquet 文件。写入侧在 `ctp-md-store/bar-publication/` 管理暂存和恢复。中断后，读者可以查询切换前或切换后的完整分区。替换已有分区需要底层文件系统支持原子目录交换。

## 4. Live 预热和 Backtest

Live 策略通过 `request_bars` 向现有 CTP DataClient 请求历史，使用 `update_subscriptions` 衔接预热和实时数据。Live 和 Backtest 客户端通过 `BarHistorySource` 调用 store 的 `StoreHistory`，由 store 读取 Catalog。Live 在后台查询并保留请求标识，Backtest 按虚拟时钟交付响应。两种宿主都把历史源接到现有 CTP 路由，策略继续使用 Nautilus 标准接口。

`request_bars` 和 `request_data` 都从 store 查询。启用 `md-store` 后，Live 和 Replay 默认使用 `$NAUTILUS_PATH/catalog/`，宿主可显式注入其他 `StoreHistory`。store 提供上述周期的外部 LAST Bar，`60m` 使用 Nautilus 的 `1-HOUR` 规格，单次最多返回 4096 根。

明确指定区间时，仅返回窗口结束时间落在该区间的可用 Bar。附带 `limit` 时取区间内最早的记录，上限为 `limit`。仅使用 `limit` 时，从请求截止时取最近的记录，再按时间正序返回。store 根据现有收线规则和交易日历检查预期窗口，覆盖未证实或最近记录数量不足时，用 Nautilus 的失败响应交付已找到的 Bar。交易日历确认闭市的区间可正常返回空结果。`ts_event` 决定窗口标签，`ts_init` 表示 Bar 的可用时间。查询始终读取已发布的 Catalog，无需先运行对账。标准 Live Bar 在持仓量无效时仍可正常发布，但该窗口不会作为 CtpBar 写入，不保证在标准历史请求中可见。失败响应可携带部分数据，不应将收到它当成完整预热。

锁定版 Nautilus Core 用响应的时间范围筛选 `ts_init`。若已选中的收线 Bar 在窗口结束后才发布，Adapter 将响应的上界调整到这些记录的实际发布时间。实际选取仍受原请求窗口和请求时点约束，Bar 的两个时间字段保持原值。

## 5. 代码组织与使用方法

### 5.1 Crate 边界和依赖

`ctp-md-store` 在 `tools/ctp-md-store/` 下作为独立 Cargo crate，同时提供 `lib` 和 `bin`。`lib` 提供写盘、恢复和 Catalog 查询。`bin` 提供 `record`、`reconcile` 和 `aggregate`。

编译依赖方向为 `ctp-md-store → nautilus_ctp`。Adapter 的 `md-store` Cargo feature 提供共用的存储库，CLI 复用同一份录制、查询、对账和聚合实现。独立录制使用原有行情客户端，聚合作业使用原有 Adapter 回放。宿主启用客户端录制时，使用 `md-store` 和对应的 SDK feature。

| 位置 | 职责 |
| --- | --- |
| `tools/ctp-md-store/src/lib.rs` | 重新导出 Adapter 的存储接口，供现有 Rust 调用方使用 |
| `tools/ctp-md-store/src/main.rs` | `record`、`reconcile`、`aggregate` 命令及配置读取 |
| `src/md_store/record.rs` | 独立录制宿主和 DataClient 后台写盘生命周期 |
| `src/md_store/snapshot.rs` | 原始快照的 Nautilus 自定义持久化类型和 Arrow 编解码 |
| `src/md_store/writer.rs` | 两种模式共用后台录制任务，驱动 Nautilus 底层 writer 并记录已知录制异常 |
| [CTP 行情处理路径](../../src/data.rs) | DataClient 在 Core 入口前的非阻塞录制投递 |
| `src/md_store/reconcile.rs` | 盘后 Tick 对照、补齐、最终 Tick 文件与 Tick 日志 |
| `src/md_store/aggregate.rs` | 从最终 Tick 文件回放一次并生成多个周期的 `CtpBar` |
| `src/md_store/publish.rs` | Nautilus Bar 分区的原子发布和异常恢复 |
| `tools/ctp-md-store/tests/` | 多合约录制、盘中查询、缺口、对账差异恢复和标准 Adapter 消费验证 |
| [Goldminer](../../tools/goldminer/README.md) | 盘后第三方下载、字段解析和验证依据 |

### 5.2 独立运行

`record` 会连接真实行情与合约查询前置，只可在独立明确授权的环境使用。离线历史读取、对账与合成回放不需要连接前置。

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
bars = []
```

```bash
cargo run --locked --manifest-path tools/ctp-md-store/Cargo.toml -- \
  record --config test_data/local/ctp-md-store.local.toml
```

默认构建原厂 CTP。使用 OpenCTP 时在 `--` 前加 `--no-default-features --features openctp`，[SDK 证据边界](../development/ctp-binding-selection.md)区分静态检查、夹具与柜台实测。运行中可用 Ctrl-C 请求正常停止并等待后台写盘完成。

`catalog/data/` 由 Nautilus 管理，一套文件存储合约定义、`CtpBar` 和按合约分区的原始快照。`ctp-md-store/staging/live/` 是原始快照提交前的暂存区。`ctp-md-store/runs/<录制编号>/events.jsonl` 记录录制范围、启动/停止、观察到的 socket 状态和恢复。开始、断线和重连记录只证明实际观察到的状态，完整覆盖仍要结合交易时段及行情证据判定。同一路径由单个写入进程持有录制锁。

`bars` 填入完整 Nautilus BarType，例如 `rb2701-XSGE.CTP-5-MINUTE-LAST-EXTERNAL`。`minute_bars` 仍接受合约 ID 并订阅该合约的 `1m`，同一序列只配置一次。`Store::bars` 可在录制进行时按窗口结束时间和可见时间读取已经落盘的 Bar。同时收线的多个 Bar 保留相同的 `ts_init`。如发布时间与已有文件重叠，写入侧原子替换相应文件。

### 5.3 盘后运行

`reconcile` 在最后连续阶段收盘后运行。可用 `--delay-after-close` 按秒推迟，或用带时区的 `--not-before` 指定最早时点。省略 `--trading-day` 时采用上海日期对应的交易日。可用 `--session-start` 和 `--session-end` 成对限定核对范围。

```bash
cargo run --locked --manifest-path tools/ctp-md-store/Cargo.toml -- \
  reconcile --store "$STORE_DIR" --calendar config/calendar \
  --reference "$TICK_REFERENCE" --output "$FINAL_TICKS" --trading-day "$TRADING_DAY"
```

参考 JSON 提供 `source`、`evidence`、`instrument`、`trading_day`、覆盖范围 `start` 与 `end`、覆盖声明 `complete` 及 `ticks`。时间使用 Unix 纳秒。每条对照 Tick 包含 `timestamp`、累计 `volume`、`last_price`、累计 `turnover` 和以整数手计的 `open_interest`。未决对账返回非零退出码并保留 Tick 报告。重跑可以为最终 Tick 文件指定新路径。

```bash
cargo run --locked --manifest-path tools/ctp-md-store/Cargo.toml -- \
  aggregate --store "$STORE_DIR" --calendar config/calendar --ticks "$FINAL_TICKS" \
  --bar-type "$MINUTE_BAR_TYPE" --bar-type "$HOURLY_BAR_TYPE"
```

`aggregate` 可以重复指定 `--bar-type`。完整 BarType 必须对应 Tick 文件内的合约。目标 Catalog 可以是原有录制 Catalog，也可以是独立目录。

### 5.4 Live 与 Backtest 历史接入

宿主将同一数据根目录和交易日历传给 `StoreHistory`。客户端默认录制的根目录是 `$NAUTILUS_PATH`，该目录下的 `catalog/` 可以直接交给 Nautilus Catalog。宿主在 LiveNode 已有的 `add_data_client_with_routing` 调用中传入下列工厂。

```rust
let source = Arc::new(StoreHistory::new(store_dir, calendar.clone()));
let factory = CtpDataClientFactory::with_history_source(source.clone());
// 在现有 CTP 注册点使用 Box::new(factory)。
```

Backtest 在标准 DataEngine 注册已有回放客户端之前附上同一历史源。

```rust
let (client, feed) = CtpReplayDataClient::new(client_id, instruments, calendar, clock)?;
let client = client.with_history_source(source);
// 注册 client，并沿用原有回放入口驱动 feed。
```

回测宿主可从 `Store::bars` 读取回放期间的行情，并交给标准 `BacktestEngine::add_data`。预热仍由策略向已注册的 CTP 回放客户端发出历史请求。

策略使用标准 `request_bars` 时，store 从 `CtpBar` Parquet 分区直接读取 OHLCV 和两个时间列，构造标准 `Bar`。请求完整 `CtpBar` 使用 `request_data(CtpBar::data_type(bar_type), client_id, start, end, limit, params)`。两条请求使用同一份 Catalog 数据，沿用标准历史响应。`request_bars` 可使用既有 `update_subscriptions`。例如，指定截止时点并请求最近 200 根分钟 Bar，收到完成响应后按是否存在失败原因决定是否启用依赖预热的策略逻辑。

### 5.5 客户端行情录制

宿主为 `nautilus-ctp` 启用 `md-store` Cargo feature，然后在 `LiveNode` 注册 CTP DataClient 时使用以下工厂。录制沿用该客户端的交易日历和订阅。

```rust
let factory = CtpDataClientFactory::enable_recording();
// 在现有 CTP 注册点使用 Box::new(factory)。
```

同时使用历史源时，调用 `CtpDataClientFactory::with_history_source(source).enable_recording()`。

行情使用 Nautilus 的 `$NAUTILUS_PATH/catalog/`。CTP 的运行日志和暂存放在旁边的 `$NAUTILUS_PATH/ctp-md-store/`。未设置 `NAUTILUS_PATH` 时，两者都位于当前目录。`ClientId` 记录在运行日志中，变更客户端 ID 后行情仍使用同一个 Catalog。后台队列固定为 8192 条。MD worker 启动时打开录制，结束时排空并关闭，正常停止会封口。前置切换沿用同一次录制。打开目录或写盘失败会记录错误，行情客户端继续服务。运行中的写盘失败和队列缺口可从 `ctp-md-store/runs/<录制编号>/events.jsonl` 核对。

<a id="6-开发计划与阶段验收"></a>

## 验证与未证范围

标准和扩展读取必须对同一 BarType、窗口时间和可见时刻给出相容结果。已知闭市可以正常返回空；期间缺口、记录不足、无有效持仓量或读取错误不能伪装成完整历史。独立进程回放、录制与查询的测试入口见 [store tests](../../tools/ctp-md-store/tests)，精确条件和证据见[阶段记录](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md)。单日收线不证明结算最终性，周线仍不在当前入库范围。
