# ctp-md-store（CTP 行情数据仓库）

状态：设计已整理，等待编码授权。本页描述目标、拟定接口和验收条件。命令示例尚未实现。

`ctp-md-store` 盘中录制 CTP 行情，盘后使用独立来源校对并发布多周期 Bar。Live 和 Backtest 使用同一份 Nautilus Catalog，策略沿用 Nautilus 的标准历史请求、预热和实时订阅。合约、周期和数据目录均由配置给出。任何具体合约只出现在测试夹具或部署配置中。

## 1. 数据流和职责

```mermaid
flowchart LR
    CTP[CTP 行情] --> Standalone[独立录制会话]
    CTP --> Adapter[策略的 CTP DataClient]
    Standalone --> Record[后台录制任务]
    Adapter -->|已订阅快照，Core 入口前旁路| Record
    Record --> Raw[原始快照和覆盖记录]
    Raw --> Replay[盘后原生回放]
    Replay --> Reconcile[逐窗对账]
    Vendor[GM 等独立历史来源] --> Reconcile
    Reconcile --> Bars[多周期 Bar 和来源记录]
    Bars --> Store[同一份已发布 Nautilus Catalog]
    Store --> Request[Nautilus 历史 Bar 请求]
    Request --> Strategy[策略预热与实时衔接]
    Store --> Backtest[Nautilus BacktestNode]
    Adapter --> Strategy
```

两种录制模式复用现有 CTP `DataClient` 和同一套后台录制任务。盘后作业读取已封口的录制分段和第三方原始下载，向 Nautilus Catalog 发布标准 Bar 和回测所需的合约定义。第三方 SDK 只出现在盘后数据准备入口。Native MD 的投影规则、交易日历的解释和策略缓存继续由现有组件负责。第三方字段与时间对照依据见 [历史行情研究](ctp-historical-market-data.md)。

## 2. 盘中录制

**录制不得妨碍策略热路径。** 两种模式分别服务于全市场录制和策略实际订阅行情的留样。

- **独立录制。** `ctp-md-store record` 以只读行情进程运行，使用自己的会话，覆盖配置范围内柜台可订阅的全市场合约。录制进程订阅 `CtpTick`，复用现有 Adapter 的连接、订阅和恢复机制，可独立于策略启动和停止。
- **策略随录。** 复用策略的行情会话，范围限定为策略实际订阅并收到的行情。复用该会话的快照，在进入 Nautilus Core 前旁路投递给后台写盘任务。录制不发起额外订阅，不经过 Core 的逐帧录制 Actor 回调。Bar 聚合由现有路径执行一次。策略节点可显式启用此模式，启用前须通过延迟和故障隔离验收。

策略随录在热路径上只向有界队列尝试一次非阻塞投递。序列化、压缩、写盘和校验在后台执行。队列满时按录制缺口处理，写盘失败时标记录制失败或停止该录制任务，策略行情继续按原路径处理。录制故障不得引入等待、重试或同步文件 I/O。

两种模式均使用 Native 合约定义核对交易所、交割身份和生命周期。按合约、交易日和会话组织录制，夜盘归其业务交易日。快照保留源标签、接收时刻和原始顺序。断线、订阅失败、队列溢出、写盘失败和异常退出记录为已知缺口或未封口状态，供盘后作业判断。重启开启新分段，保留旧记录及其状态。原始分段按实际顺序读取，相同时间或内容的快照允许重复。录制文件存放于显式配置的持久目录，开发时可使用 Git 忽略的 `test_data/local/ctp-md-store/`。

后台任务优先复用 `nautilus-persistence` 的底层 streaming writer。实施时验证 `CtpTick` Arrow 编解码与 writer 恢复能保留源标签、接收时刻、记录顺序和重数。若采用 Feather 暂存，在确认 Catalog 提交成功后清理已提交的暂存文件，失败批次保留以便恢复。相同来源、合约及时段由配置选定一个录制方持久化，原始快照供盘后重放与快照级回测共用。策略随录保留 Adapter 侧非阻塞队列，底层 writer 由后台任务驱动。

## 3. 盘后对账和多周期 Bar

盘后作业按交易日读取封口分段、合约定义、交易日历和第三方历史文件。利用现有回放路径重建原生分钟 Bar，保留已知录制异常。将第三方的合约、单位、阶段和窗口标签校对后逐窗比较 OHLCV。保留对账异常、补齐所用的来源记录及校验信息。空窗须有未成交覆盖的证据，缺记录或两侧都无记录只表示覆盖未证实。第三方额外快照不用于构造原生 Tick 或接收时间。

首版发布规则如下。

- 原生窗口有足够覆盖且对照一致时采用原生 Bar。
- GM 等来源有而原生缺失时保留补齐候选。只有该来源在相应市场、合约和阶段的字段、标签、覆盖和可见时刻满足已验发布策略，才可作为历史 Bar 纳入，以第三方来源标记。
- 冲突或缺口标记受影响的窗口。缺少依据的窗口及依赖它的上级周期不发布。
- 使用交易日历和已验证的窗口规则，从合格分钟数据生成配置所需的日内周期。首批验收 `1m`、`5m`、`15m`、`30m`、`60m`、`1d`。日线需独立核对日终统计和最终性，周线只使用已最终确认且覆盖完整交易周的日线。更高周期按配置和相同覆盖约束生成。

标准 `Bar` 与合约定义使用官方 `ParquetDataCatalog` 写入，Live 和 Backtest 共用同一批 Parquet 文件。复用 Nautilus 的编解码、分区和区间查询。不另存策略专用的 `history.json` 或第二份标准 Bar。若后续发布持仓量等扩展字段，只单独保存新增字段和关联标识，设计时验证标准消费者可以独立读取 `Bar`。

Catalog 的文件时间范围描述已写文件的边界，无法证明范围内部每个计划窗口都有有效数据。store 在发布前用交易日历、录制异常和对账结果核验拟发布范围。已知缺口保留在发布范围之外，避免写出横跨未核验缺口的文件区间。若原生 Catalog 无法可靠表达受影响范围，就暂缓发布该范围。store 私有元数据只记录来源、已知录制或对账异常及发布决定，供盘后处理和运维使用。文件索引由 Nautilus 管理，正常窗口无需再写一份覆盖索引。

批次验证通过后原子切换当前版本指针。失败或中途中断保留上一版本。修订生成新版本，未改动的 Parquet 分区由版本共享，只写受影响的分区。相同输入和策略重复运行应得到相同 Bar 和发布决定。盘后新版本供之后的查询使用，已交付的实时 Bar 保持原状。

## 4. Live 预热和 Backtest

**消费者沿用 Nautilus 的使用方式。** Live 宿主通过 `LiveNodeConfig.catalogs` 配置已发布 Catalog，策略继续使用 `request_bars`，沿用 `update_subscriptions` 衔接实时订阅。Backtest 使用 `BacktestDataConfig` 指向同一份 Catalog，以标准 `BarType` 选择合约和周期。策略及回测程序无需解析 store 私有清单、调用 store 接口或传入 store 专用参数。选择启用随录的宿主仍按 §5.3 接入录制队列，历史消费者不需要启用随录。相关原生配置见 [锁定版 Nautilus Catalog 文档](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/docs/concepts/data/catalog.md)。

`ts_event` 表示窗口结束，`ts_init` 表示记录可供策略消费的时刻。盘后修订保留其可见时间，按当时可见数据回测时不能提前消费修订值。回测固定所用的已发布 Catalog 版本。首版使用已发布的历史版本，当日已收线 Bar 的盘中发布需单独验证覆盖和可见性。

## 5. 拟定代码组织与使用方法

### 5.1 Crate 边界和依赖

`ctp-md-store` 在 `tools/ctp-md-store/` 下作为独立 Cargo crate，同时提供 `lib` 和 `bin`。`lib` 实现后台写盘、分段、缺口记录及恢复，供独立录制和策略随录共用。`bin` 使用同一 `lib` 启动独立录制，并提供盘后对账、发布和检查入口。

编译依赖方向为 `ctp-md-store → nautilus_ctp`。独立录制复用 `nautilus_ctp` 的行情客户端，盘后作业复用其回放和 Bar 聚合。`nautilus_ctp` 可单独构建。构建 `ctp-md-store` 时，Cargo 构建或复用所需的 `nautilus_ctp`。录制队列的接入接口由 `nautilus_ctp` 提供，写盘端由 `ctp-md-store` 的 `lib` 实现。两库由策略宿主在构建 `LiveNode` 时连接，共用同一个 CTP DataClient 和同一套 CTP SDK feature。接入无需更改 Nautilus Core 或 ctp2rs。

| 位置 | 职责 |
| --- | --- |
| `tools/ctp-md-store/src/lib.rs` | 后台录制和写盘能力的库入口，供 CLI 与策略宿主调用 |
| `tools/ctp-md-store/src/main.rs` | `record`、`reconcile`、`inspect` 命令及配置读取 |
| `tools/ctp-md-store/src/record.rs` | 独立模式订阅 `CtpTick`，接入共用录制写盘任务 |
| `tools/ctp-md-store/src/writer.rs` | 两种模式共用后台录制任务，驱动 Nautilus 底层 writer 并记录已知录制异常 |
| [CTP 行情处理路径](../../src/data.rs) | 策略随录在 Core 入口前的非阻塞旁路 |
| `tools/ctp-md-store/src/reconcile.rs` | 调用回放、独立对账、逐窗选择及多周期聚合 |
| `tools/ctp-md-store/src/publish.rs` | 发布范围校验、Nautilus Catalog 写入和当前版本切换 |
| `tools/ctp-md-store/tests/` | 多合约录制、缺口、盘后重跑及同一 Catalog 的 Live 预热与 Backtest 验证 |
| [Goldminer](../../tools/goldminer/README.md) | 盘后第三方下载、字段解析和验证依据 |

### 5.2 独立运行

本地 TOML 提供只读行情配置、合约列表、周期、数据根目录及日历路径。盘后命令接收已取得的第三方文件，调度者按相应合约交易日运行。以下命令用于说明调用方式，选项名称和具体配置字段在实施时确定。

```bash
ctp-md-store record --config config/ctp-md-store.local.toml

ctp-md-store reconcile --config config/ctp-md-store.local.toml \
  --trading-day "$TRADING_DAY" \
  --reference-dir "$VENDOR_DATA_DIR"

ctp-md-store inspect --config config/ctp-md-store.local.toml
```

`inspect` 展示当前版本、各合约各周期的覆盖、来源和未处理差异。

### 5.3 策略宿主接入随录

1. 策略宿主依赖 `nautilus_ctp` 和 `ctp-md-store` 的 `lib`，通过库启动后台写盘任务并持有其生命周期句柄。
2. 构建 `LiveNode` 时，把录制队列的发送端接到现有 CTP DataClient。节点只注册一个 CTP DataClient，实际录制范围由策略订阅决定。
3. 运行期间，Adapter 在 §2 所述边界非阻塞投递快照，后台任务消费并写盘。宿主停止时负责关闭录制入口和后台收尾。

策略历史预热仍走 Nautilus `request_bars`。例如，请求某个配置合约最近 200 根已发布的 5 分钟 Bar，收到完整应答后启用依赖该指标的策略逻辑。Rust 接口签名、CLI 选项、配置字段、队列容量、分段大小和写盘批次等细节在实施阶段确定，录制性能参数以实际负载下的验收结果为依据。

## 6. 实施顺序与验收

1. **独立录制与恢复。** 使用双 SDK 本地夹具和至少两个测试合约。验证跨自然日的夜盘分组、快照顺序、封口、断线缺口和崩溃后的分段恢复。人工构造的测试合约和真实合约样本都只作为输入。
2. **对账与发布。** 用已留存的独立行情对照及合成反例验证分钟匹配、重复、缺口、跨阶段及多周期边界；核对 OHLCV 和成交量守恒。验证重复执行、发布中断和失败重跑只在完整批次后切换版本。日线和周线的真实验收以日终证据为准。
3. **同一 Catalog 的标准消费。** 使用同一批 Parquet 文件，以 Nautilus 原有配置完成一次 LiveNode 多周期预热和一次 BacktestNode 回测。验证历史不足、已知内部缺口、盘后修订的可见时刻、预热后的首根实时 Bar 及无重复交付。验收中无需二次导出行情文件，消费者使用标准 Nautilus 配置和调用。分别记录本地夹具和真实来源的结果。
4. **策略随录的性能与故障隔离。** 固定行情输入、订阅范围和策略配置，在同一负载下对比录制开关前后的策略收件延迟与尾延迟。确认原有聚合只执行一次，策略接收的行情和 Bar 无漏发、重复或乱序。注入队列饱和、慢盘和写盘失败，确认策略行情继续处理、录制缺口可核查。记录实际对照结果，验收通过后启用策略随录。

先完成离线闭环。连接柜台及第三方在线下载按实际环境和已授权范围执行。实盘录制容量、真实行情覆盖、第三方补齐发布资格和日线最终性仍需取得对应证据。
