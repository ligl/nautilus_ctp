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

客户端后台队列固定 8192 条，MD worker 启动时打开录制，结束时排空并关闭；前置切换沿用同一次录制。两种模式都采用单写入进程持有录制锁。客户端对每个已接纳的原生快照和收线且持仓量有效的 `CtpBar` 至多尝试一次非阻塞投递。有 `CtpTick` 订阅时共用已有快照，其他订阅使用原生字段在后台构造持久化快照。队列首次溢出时记录缺口并关闭录制入口，写完已接纳的前缀。运行中的写盘失败记入日志并留下未封口的运行，行情继续沿原路径交付。

两种模式均使用 Native 合约定义核对交易所、交割身份和生命周期。数据按合约和交易日使用，夜盘归其业务交易日。落盘沿用 Nautilus 的合约分区和时间索引，快照保留交易日、源标签、接收时刻和原始顺序。行情连接的断线和重连记录在事件日志中，用于定位受影响的时间段。同一交易日内重连前后的数据仍按原合约和交易日读取。队列溢出、写盘失败和异常退出保留未封口状态，原生订阅拒绝沿用 Adapter 日志。

合约定义按精确 `InstrumentId + ts_init` 区分版本。Recorder 和 Aggregate 共用版本写入逻辑：即使市场属性不变，新的初始化时刻仍保留独立快照；同一版本的全部已有记录和同批待写记录内容完全一致则幂等，任一冲突在写入前明确报错。Nautilus 的时间范围查询在该时点没有定义时可能返回此前最新版本，此回退用于历史读取，而不构成写入时的同版本冲突。两条写入路径均持有现有 `bar-write.lock` 完成精确版本预检及写入，避免并发写入绕过冲突判断；仅在合约定义写入时加锁，不改变 Tick 投影热路径。合约 Parquet 的文件区间和写入限制仍由 Nautilus Catalog 执行。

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

### CtpBar 的消费会话

标准 Bar 继续使用 Nautilus 的 `request_bars` / `update_subscriptions`。该机制不缓存 CustomData。需要持仓量的原生 DataActor 或 Strategy 在自己的 [CtpBarSession](../../src/data/warmup.rs) 中声明同一客户端的 BarType、已选合约、历史起止收线标签和缓冲上限，并把启动、CustomData、响应信封及停止四个 hook 委托给 `CtpBarConsumer`。会话通过 Core 的 `subscribe_data` 和 `request_data` 工作；消费者只处理 `on_ctp_bar` 放行的原始 CtpBar，不重复处理 `on_historical_data` 的部分载荷。

一个会话可订阅多个周期，各周期的历史都完整且历史/实时重叠一致才统一放行。历史行按交易日历检验，`ts_init` 不晚于启动截止时刻；完全相同的重叠只交付一次，失败响应即使带有部分行也不启动消费。启动之后只接受下一实际计划窗口；休市不补 Bar，窗口缺失、重复冲突或缓冲溢出都停止本次交付，并立即经 Core 释放本会话取得的订阅；失败通知只发送一次。未收到下一根时无法仅以沉默认定缺口，等待超时属于宿主。会话在自己的 actor 上关闭，不中断使用相同订阅的其他消费者，也不回灌标准 Bar 或共享 Cache。有限观察何时达标由宿主判断，不是预热的完成条件。

历史窗口覆盖使用请求可见时刻的合约定义，不能借用未来版本；同一初始化时刻的不同定义拒绝。不同时间仅非行情属性变化时，可选最近可见版本。此选择与实时启动时的行情属性比对均复用 [history_source](../../src/history_source/contract.rs)。

<a id="无-sdk-历史读取与计划窗口"></a>

## 离线历史读取与计划窗口

启用 `md-store` 即可使用 `md_store::Store`、`market_data::CtpBar`、`calendar` 和 `history_source` 的公共计划窗口函数。`history_source` 的计划功能本身不依赖 `md-store`。`StoreHistory`、`record`、`reconcile`、`aggregate` 实现需启用 `md-store`；Live/Replay 工厂为根包基本能力。官方 CTP 绑定始终编译，但历史读取及本地对账/聚合不加载 SDK 动态库，不建立原生会话。

- `Store::open(root)` 接受含 `catalog/` 的数据根目录。`bars(kind, start, end, available_at)` / `ctp_bars(kind, start, end, available_at)` 按闭区间 `ts_event` 选择已提交的有效记录，并以 `ts_init <= available_at` 限定可见性；保持时间正序，拒绝同一窗口重复记录。这是读取接口，不保证覆盖，也不采用客户端 `StoreHistory` 的 4096 根响应容量限制。
- 长区间研究使用 `Store::bar_batches(kind, start, end, available_at, batch_rows)`、`Store::ctp_bar_batches(kind, start, end, available_at, batch_rows)`，其中 `batch_rows: NonZeroUsize`；原始快照使用 `Store::snapshot_batches(instrument, start, end, batch_rows)`。返回可独立于 Store 使用的 `HistoryBatches<T>`（`Iterator<Item = anyhow::Result<Vec<T>>>`）。每批最多指定行数；Bar 仍按 `ts_event` 闭区间选择、按 `ts_init` 可见时刻过滤、按窗口正序输出且拒绝重复，标准 Bar 不读取 OI 列。快照按 `ts_init` 闭区间选择，保留原始 `(ts_init, run_id, sequence)` 排序和重数。相同时间戳可能跨输出批次，执行端需自行合并同一时点。文件遍历只读取本地 canonical 分区，按锁定 Nautilus path/filename 约定筛选，以有界 Arrow 批解码一次；晚发布/修正的旧窗口可能使物理文件顺序不同于业务顺序，采用有界磁盘有序归并，不把全量记录或文件列表放入内存。共享 publication 读取锁保持至选定快照扫描和重复检查完成；之后游标只依赖已准备的自有记录，释放锁并在 drop 清理临时文件。长区间会产生临时磁盘 I/O，调用方需要完整消费游标并传播错误，不可将失败前已读取的前缀当作完整研究历史。原客户端请求及 4096 根响应上限不变。
- `history_source::bar_windows_for_day(exchange_calendar, futures_contract, kind, business_day)` 返回业务日计划的起止窗口；首窗可含相邻集合竞价阶段。`bar_window_ends(exchange_calendar, futures_contract, kind, start, end)` 返回闭区间内的计划结束标签；夜盘、休市间隔、缩短末窗和日线标签沿用生产分窗逻辑，而非按自然日或固定时钟步长另算。未知日历覆盖不可假装休市。
- 计划窗口仅给出应核对的标签；不会生成行情或证明成交、持仓量、数据覆盖、交易所日终最终性。调用者须使用正确实际合约、有效定义与日历，比较返回数据、可见时点和所需窗口；研究中按观察时点选用合约定义，不能用未来元数据替代。`StoreHistory` 的客户端覆盖检查使用已记录合约的最新定义；原始 `Store` 读取与严格 as-of 研究元数据选择是不同职责。
- `CtpBar::into_backtest_data` 生成标准 Bar 在前、扩展自定义数据在后的配对输入；若只需扩展数据，沿用消费者的显式注册及分发契约，不重复投递标准 Bar。精度要求见 [SDK 与精度](../development/ctp-binding-selection.md#nautilus-precision)。

[计划窗口源码](../../src/history_source.rs) · [Store 源码](../../src/md_store/mod.rs) · [CtpBar](../../src/market_data/bar.rs) · [操作指南](../../tools/ctp-md-store/README.md)。

## 5. 代码组织与使用方法

### 5.1 Crate 边界和依赖

`ctp-md-store` 在 `tools/ctp-md-store/` 下作为独立 Cargo crate，同时提供 `lib` 和 `bin`。`lib` 重新导出 Adapter 的存储接口（含写盘、恢复和低层 Catalog 查询）。`bin` 提供 `record`、`reconcile` 和 `aggregate`，其中只有 `record` 建立原生会话。

编译依赖方向为 `ctp-md-store → nautilus_ctp`。Adapter 的 `md-store` Cargo feature 提供共用的存储库，CLI 复用同一份录制、查询、对账和聚合实现。独立录制使用原有行情客户端，聚合作业使用原有 Adapter 回放。宿主启用客户端录制时，使用 `md-store` feature。

| 位置 | 职责 |
| --- | --- |
| `tools/ctp-md-store/src/lib.rs` | 重新导出 Adapter 的存储接口，供现有 Rust 调用方使用 |
| `tools/ctp-md-store/src/main.rs` | `record`、`reconcile`、`aggregate` 命令及配置读取 |
| `src/md_store/record.rs` | 独立录制宿主和 DataClient 后台写盘生命周期；两种输入各自保留队列载荷，复用刷新与收尾规则 |
| `src/md_store/snapshot.rs` | 原始快照的 Nautilus 自定义持久化类型和 Arrow 编解码 |
| `src/md_store/batches.rs` | 长区间有界历史批游标、精确排序及临时归并 |
| `src/md_store/writer.rs` | 两种模式共用后台录制任务，驱动 Nautilus 底层 writer 并记录已知录制异常 |
| `src/md_store/instrument_versions.rs` | Recorder 与 Aggregate 共用精确版本写入检查 |
| [CTP 行情处理路径](../../src/data/projection.rs) | DataClient 在 Core 入口前的非阻塞录制投递 |
| `src/md_store/reconcile.rs` | 盘后 Tick 对照、补齐、最终 Tick 文件与 Tick 日志 |
| `src/md_store/aggregate.rs` | 从最终 Tick 文件回放一次并生成多个周期的 `CtpBar` |
| `src/md_store/publish.rs` | Nautilus Bar 分区的原子发布和异常恢复 |
| `tools/ctp-md-store/tests/` | 多合约录制、盘中查询、缺口、对账差异恢复和标准 Adapter 消费验证 |
| [Goldminer](../../tools/goldminer/README.md) | 盘后第三方下载、字段解析和验证依据 |

### 5.2 独立运行

见 [使用指南](../../tools/ctp-md-store/README.md#52-独立运行)。

### 5.3 盘后运行

见 [使用指南](../../tools/ctp-md-store/README.md#53-盘后运行)。

### 5.4 Live 与 Backtest 历史接入

见 [使用指南](../../tools/ctp-md-store/README.md#54-live-与-backtest-历史接入)。

### 5.5 客户端行情录制

见 [使用指南](../../tools/ctp-md-store/README.md#55-客户端行情录制)。

<a id="6-开发计划与阶段验收"></a>

## 验证与未证范围

标准和扩展读取必须对同一 BarType、窗口时间和可见时刻给出相容结果。已知闭市可以正常返回空；期间缺口、记录不足、无有效持仓量或读取错误不能伪装成完整历史。独立进程回放、录制与查询的测试入口见 [store tests](../../tools/ctp-md-store/tests)，精确条件和证据见[阶段记录](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md)。单日收线不证明结算最终性，周线仍不在当前入库范围。
