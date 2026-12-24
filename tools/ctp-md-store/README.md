# ctp-md-store 使用指南

独立 Rust Cargo package，属于根 workspace，共享根 Nautilus 依赖与 Cargo.lock，复用 Adapter 的存储实现。下列命令均从仓库根目录执行。领域语义、时间和原子发布契约见 [存储设计](../../docs/design/ctp-md-store.md)，验证证据见 [Data 验收](../../docs/testing/data-acceptance.md)。

## 构建与入口

```bash
cargo build --locked --offline --manifest-path tools/ctp-md-store/Cargo.toml
cargo build --locked --offline --manifest-path tools/ctp-md-store/Cargo.toml --no-default-features --features openctp
cargo test --locked --offline --manifest-path tools/ctp-md-store/Cargo.toml --no-default-features
```

默认 `ctp`，另选 `openctp`；两族互斥。`high-precision` 由宿主/工具明确选择。无 SDK 构建仍通过间接依赖启用 Adapter 的 `md-store`，提供共用存储读写接口，不支持 CLI 的 `record`、`reconcile`、`aggregate`；后两者虽需 SDK feature 编译，但正常运行处理本地证据和回放，不连接柜台。记录命令需要明确的原生连接授权。详见 [SDK 与精度](../../docs/development/ctp-binding-selection.md)。

<a id="52-独立运行"></a>

## 独立运行

`record` 会连接真实行情与合约查询前置，只可在独立明确授权的环境使用。离线历史读取、对账与合成回放不需要连接前置。

独立录制通过一个只注册行情客户端的 LiveNode 运行。启动时复用 CTP Provider 只读查询合约定义，因此需要配置 Trader SDK 和查询前置。将下面的字段填入本机的 `test_data/local/ctp-md-store.local.toml`。路径相对于启动目录。私有配置权限设为 `0600`，不提交 Git；`instruments` 填写需要录制原始行情的 Nautilus 合约 ID，`minute_bars` 从中选择由现有 Adapter 支持生成分钟 Bar 的合约。仅录制快照时可省略 `minute_bars`。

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
cargo run --locked --offline --manifest-path tools/ctp-md-store/Cargo.toml -- \
  record --config test_data/local/ctp-md-store.local.toml
```

默认构建原厂 CTP。使用 OpenCTP 时在 `--` 前加 `--no-default-features --features openctp`，[SDK 证据边界](../../docs/development/ctp-binding-selection.md)区分静态检查、夹具与柜台实测。运行中可用 Ctrl-C 请求正常停止并等待后台写盘完成。

`catalog/data/` 由 Nautilus 管理，一套文件存储合约定义、`CtpBar` 和按合约分区的原始快照。`ctp-md-store/staging/live/` 是原始快照提交前的暂存区。`ctp-md-store/runs/<录制编号>/events.jsonl` 记录录制范围、启动/停止、观察到的 socket 状态和恢复。开始、断线和重连记录只证明实际观察到的状态，完整覆盖仍要结合交易时段及行情证据判定。同一路径由单个写入进程持有录制锁。

`bars` 填入完整 Nautilus BarType，例如 `rb2701-XSGE.CTP-5-MINUTE-LAST-EXTERNAL`。`minute_bars` 仍接受合约 ID 并订阅该合约的 `1m`，同一序列只配置一次。`Store::bars` 可在录制进行时按窗口结束时间和可见时间读取已经落盘的 Bar。同时收线的多个 Bar 保留相同的 `ts_init`。如发布时间与已有文件重叠，写入侧原子替换相应文件。

<a id="53-盘后运行"></a>

## 盘后运行

`reconcile` 在最后连续阶段收盘后运行。可用 `--delay-after-close` 按秒推迟，或用带时区的 `--not-before` 指定最早时点。省略 `--trading-day` 时采用上海日期对应的交易日。可用 `--session-start` 和 `--session-end` 成对限定核对范围。

```bash
cargo run --locked --offline --manifest-path tools/ctp-md-store/Cargo.toml -- \
  reconcile --store "$STORE_DIR" --calendar config/calendar \
  --reference "$TICK_REFERENCE" --output "$FINAL_TICKS" --trading-day "$TRADING_DAY"
```

参考 JSON 提供 `source`、`evidence`、`instrument`、`trading_day`、覆盖范围 `start` 与 `end`、覆盖声明 `complete` 及 `ticks`。时间使用 Unix 纳秒。每条对照 Tick 包含 `timestamp`、累计 `volume`、`last_price`、累计 `turnover` 和以整数手计的 `open_interest`。未决对账返回非零退出码并保留 Tick 报告。重跑可以为最终 Tick 文件指定新路径。

```bash
cargo run --locked --offline --manifest-path tools/ctp-md-store/Cargo.toml -- \
  aggregate --store "$STORE_DIR" --calendar config/calendar --ticks "$FINAL_TICKS" \
  --bar-type "$MINUTE_BAR_TYPE" --bar-type "$HOURLY_BAR_TYPE"
```

`aggregate` 可以重复指定 `--bar-type`。完整 BarType 必须对应 Tick 文件内的合约。目标 Catalog 可以是原有录制 Catalog，也可以是独立目录。

<a id="54-live-与-backtest-历史接入"></a>

## Live 与 Backtest 历史接入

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

<a id="55-客户端行情录制"></a>

## 客户端行情录制

宿主为 `nautilus-ctp` 启用 `md-store` Cargo feature，然后在 `LiveNode` 注册 CTP DataClient 时使用以下工厂。录制沿用该客户端的交易日历和订阅。

```rust
let factory = CtpDataClientFactory::enable_recording();
// 在现有 CTP 注册点使用 Box::new(factory)。
```

同时使用历史源时，调用 `CtpDataClientFactory::with_history_source(source).enable_recording()`。

行情使用 Nautilus 的 `$NAUTILUS_PATH/catalog/`。CTP 的运行日志和暂存放在旁边的 `$NAUTILUS_PATH/ctp-md-store/`。未设置 `NAUTILUS_PATH` 时，两者都位于当前目录。`ClientId` 记录在运行日志中，变更客户端 ID 后行情仍使用同一个 Catalog。后台队列固定为 8192 条。MD worker 启动时打开录制，结束时排空并关闭，正常停止会封口。前置切换沿用同一次录制。打开目录或写盘失败会记录错误，行情客户端继续服务。运行中的写盘失败和队列缺口可从 `ctp-md-store/runs/<录制编号>/events.jsonl` 核对。

## 无 SDK 读取历史

在依赖 `nautilus-ctp` 时关闭默认 feature，仅开启 `md-store`（必要时另开 `high-precision`）。使用 `Store::open(root)`，传入包含 `catalog/` 的数据根目录，不是 Catalog 子目录。`Store::bars` / `Store::ctp_bars` 查询显式时间范围；`history_source::bar_window_ends` 计算计划窗口结束标签。实际覆盖、元数据可见性和所需输入范围由消费方检验。见 [历史读取契约](../../docs/design/ctp-md-store.md#无-sdk-历史读取与计划窗口)。
