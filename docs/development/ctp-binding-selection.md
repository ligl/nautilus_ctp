# 依赖、官方 CTP SDK 与运行库

当前适配器用 [NautilusTrader 0.71.0 / a9acb694](https://github.com/nautechsystems/nautilus_trader/tree/a9acb69496241fb96051cbfdc0b40ffe04cdb16c) 和 [ctp2rs 0.2.0 / c116be68](https://github.com/pseudocodes/ctp2rs/tree/c116be6813aded017e155e36daf77d3dda84b33a)。[Cargo.toml](../../Cargo.toml) 选择 feature，[Cargo.lock](../../Cargo.lock) 固定来源。ctp2rs 本版以 Rust 生成绑定；构建与离线回归不要求接入柜台。

| 根 Adapter 构建方式 | 可用能力 | 不包含的能力 |
| --- | --- | --- |
| `--no-default-features` | 交易日历及窗口规划、合约身份解析、纯平仓额度分配、CtpTick/CtpBar 领域记录、JSON 与标准 Bar 转换、宿主预热/历史源接口 | 原生 CTP 会话、实时订阅、Provider/Trader、Adapter Replay、Catalog Store |
| `--no-default-features --features md-store` | 上述能力；读取已持久化的标准 Bar、CtpBar、已记录的 CtpTick 快照及元数据；以低层 Recording 接口写入宿主提供的事实、本地存储恢复 | 原生 SDK 回调解码、连接柜台、Native Replay、原生行情录制、报撤单、record/reconcile/aggregate CLI 执行 |
| 默认 `ctp` | 公共能力；官方 CTP ABI、原生行情订阅及聚合、Provider、只读 Trader、Adapter Replay，支持宿主提供历史源 | 内建 StoreHistory、Catalog 持久化及独立录制/对账/聚合工具 |
| `--features md-store`（默认 ctp + md-store） | 公共、原生及存储能力；内建 Catalog 历史源、受控随录、独立 record/reconcile/aggregate | 不自动获得真实柜台连接、确认结算、报撤单权限 |

无 SDK 模式并非另一套 SDK 实现。它允许宿主消费已有数据研究和回测，例如将 CtpBar 转换为 Nautilus 回测输入；这不同于 Adapter 自身对原生快照的逐 Tick Replay。启用 md-store 后，`Store::bars` / `Store::ctp_bars` 按 ts_event 选窗口、按 available_at（ts_init）限制可见性；`Store::snapshots` 按记录的接收时间（ts_init）读取快照，保留接收序号，不保证原始行情覆盖完整。独立 `arrow` feature 还可只使用 CtpBar Arrow/Catalog codec 和查询，不启用 Store/Recording 或 SDK。

启用 `ctp` 时，Linux 工厂使用锁定原厂 6.7.13 的 MD 四参数、Trader 二参数 ABI，均传 `production_mode`。是否建立柜台连接取决于实际调用入口，而非是否编译该 feature。无 SDK 构建不需要原生头文件和动态库；独立存储工具的 record/reconcile/aggregate 子命令均明确拒绝未启用 ctp 的构建。详见[存储契约](../design/ctp-md-store.md#无-sdk-历史读取与计划窗口)。

原生层仅支持锁定的官方 CTP SDK 6.7.13。动态库必须来自经审核的官方发行包并匹配构建 ABI；文件名、版本前缀或静态导出符号本身不能证明完整二进制兼容性。[Adapter 版本门禁](../../src/ctp_api/native.rs) 要求对应官方版本。保留正常释放和资源所有权，不为第三方兼容实现引入特殊等待或工厂分支。真实 SDK 加载/Init/Release 以及 SimNow 与正式柜台分别验证。

旧版的第三方 SDK、双 ABI 夹具及版本准入历程见[迁移证据边界](../testing/ctp-single-sdk-migration.md)和[退役前 SDK 指南](https://github.com/ligl/nautilus_ctp/blob/614b3c19ae28e87b32ab8fd5610d5f038002d9ab/docs/development/ctp-binding-selection.md)。该记录保留供方包静态核对和旧在线证据；不是现行支持契约。

<a id="nautilus-precision"></a>
## Nautilus 定点精度

`high-precision` 是宿主在构建时选择的模式，不是 SDK ABI 或运行时配置。Nautilus `PriceRaw` / `QuantityRaw` 的标准定点刻度为 9 位小数（`i64` / `u64`），高精度为 16 位（`i128` / `u128`）；同一依赖图内的 Adapter 和宿主使用同一套模型类型，不在 Adapter 内另存更宽的固定价格或数量。切换不改变 CTP 原生字段、报价步长或持仓量的整数手约束，也不能从 SDK 的 `double` 恢复源数据没有的有效位数。

同一 Cargo 正常依赖图中的同一 `nautilus-model` 包（同一来源与版本）合并 features：任一宿主启用 `nautilus-model/high-precision`，Adapter 实际也使用该高精度模型；Adapter 未显式启用自己的转发 feature 并不强制低精度。不存在 Adapter 单独的低精度数值实现或自动升降精度转换。分别构建的不同精度二进制不可直接共享 Price/Quantity 原始内存结构；持久化数据遵循下述精确十进制契约。

根包、`ctp-md-store`、`market-replay` 和 `tests/core-consumers` 各自提供默认关闭的同名 feature。精度的唯一来源为锁定的 `nautilus-model/high-precision`；同一依赖图通过 Cargo feature 合并选择同一模型，锁定版生产序列化/持久化和消费者按实际模型精度转换。不额外打开无关的上游可选依赖。单独构建工具时，在该工具的 Cargo 命令中显式启用；只读取原生 SDK 的 `ctp-capture` 不使用 Nautilus 模型，无需选择精度。

两个模式都将 CtpBar 的价格、成交量及持仓量写为 `Decimal128(38,16)`。高精度构建可直接读取标准模式的历史，无需迁移。反向读取仅限每个值都在标准模式的范围内、能以 9 位小数精确表示且声明精度不超过 9 的记录；不可表示即报错，不做舍入。见 [CtpBar 编解码](../../src/market_data/bar/arrow.rs) 与[锁定的上游 Arrow 实现](https://github.com/nautechsystems/nautilus_trader/blob/a9acb69496241fb96051cbfdc0b40ffe04cdb16c/crates/serialization/src/arrow/mod.rs)。

日常开发采用默认精度；关键节点在原厂 CTP 启用 `md-store` 分别验证默认及高精度，同时保留无 SDK 与独立存储构建。历史双 SDK 精度专项记录中，四组锁定离线库测试均通过（各 530 通过、21 原定忽略），包括最大整手持仓量与双精度 Catalog 断言；独立高精度 store 3 项、配对 CtpBar 回放及 Core 消费探针亦通过。此为精度专项，不替代全仓原生夹具回归或真实柜台验收；后续 Recorder 专项及最新执行范围见[当前验收记录](../testing/trader-checkpoint.md)。

[环境及部署边界](test-environments.md) · [旧绑定候选比较](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/development/ctp-binding-selection.md)。
