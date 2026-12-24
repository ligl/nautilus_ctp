# 依赖、SDK 家族与运行库

当前适配器用 [NautilusTrader 0.71.0 / 930aa1a2](https://github.com/nautechsystems/nautilus_trader/tree/930aa1a20ced4b7498718ba423657df951c94fa3) 和 [ctp2rs 0.2.0 / c116be68](https://github.com/pseudocodes/ctp2rs/tree/c116be6813aded017e155e36daf77d3dda84b33a)。[Cargo.toml](../../Cargo.toml) 选择 feature，[Cargo.lock](../../Cargo.lock) 固定来源。ctp2rs 本版以 Rust 生成绑定；构建与离线回归不要求接入柜台。

| Adapter 构建 | 对应 ABI | Linux 工厂参数（MD / Trader） |
|---|---|---|
| 默认 `ctp` | 原厂 6.7.13 | 4 / 2，均传 `production_mode` |
| `--no-default-features --features openctp` | OpenCTP TTS，CTP 6.7.2 头文件 | 3 / 1，无 `production_mode` 参数 |
| `--no-default-features` | 公共模块，不启用原生 SDK | 不适用 |

`md-store` 可与任一 SDK 家族组合，也可单独启用（`--no-default-features --features md-store`）以使用无 SDK 的 Catalog 读写和公共日历规划。Live/Replay、独立录制与盘后 CLI 实现需相应 SDK feature；是否建立柜台连接取决于运行入口而非是否编译该 feature。详见[存储契约](../design/ctp-md-store.md#无-sdk-历史读取与计划窗口)。

家族互斥，不用 `--all-features`。不能仅凭“6.7.2”、文件名或版本探测结果选择动态库：[ctp2rs 的原厂库](https://github.com/pseudocodes/ctp2rs/tree/c116be6813aded017e155e36daf77d3dda84b33a/ctp-dyn/api/ctp/v6.7.2)、[其示例 TTS 库](https://github.com/pseudocodes/ctp2rs/tree/c116be6813aded017e155e36daf77d3dda84b33a/examples/openctp/tts/v6_7_2/lin64)和 [OpenCTP 供方包](http://openctp.cn/TTS-CTPAPI.html) 是不同来源。[Adapter 版本门禁](../../src/ctp_api/native.rs) 区分原厂 `v6.7.13` 与 TTS `openctp-tts v6.7.2`，拒绝原厂 6.7.2、旧 TTS 6.7.11 和相近版本；门禁不能证明完整二进制兼容性。

**供方包已证实的范围：** Linux 6.7.2 下载包的库文件有预期版本字符串、导出符号；在记录的预处理条件下，供方与锁定头文件的 token 和宏相同。HTTP 下载包的实测摘要不是供方签名。检查未加载供方库，未建立前置连接，不证明登录、释放、成交或正式交付。原始哈希与方法见[固定证据](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#openctp-672-abi-与双-sdk-通用夹具对齐2026-12-23)。旧 6.7.11 的实测与回调静默期经验不能转给 6.7.2。

<a id="nautilus-precision"></a>
## Nautilus 定点精度

`high-precision` 是宿主在构建时选择的模式，不是 SDK 家族或运行时配置。Nautilus `PriceRaw` / `QuantityRaw` 的标准定点刻度为 9 位小数（`i64` / `u64`），高精度为 16 位（`i128` / `u128`）；同一依赖图内的 Adapter 和宿主使用同一套模型类型，不在 Adapter 内另存更宽的固定价格或数量。切换不改变 CTP 原生字段、报价步长或持仓量的整数手约束，也不能从 SDK 的 `double` 恢复源数据没有的有效位数。

根包、`ctp-md-store`、`market-replay` 和 `tests/core-consumers` 各自提供默认关闭的同名 feature。精度的唯一来源为锁定的 `nautilus-model/high-precision`；同一依赖图通过 Cargo feature 合并选择同一模型，锁定版生产序列化/持久化和消费者按实际模型精度转换。不额外打开无关的上游可选依赖。单独构建工具时，在该工具的 Cargo 命令中显式启用；只读取原生 SDK 的 `ctp-capture` 不使用 Nautilus 模型，无需选择精度。

两个模式都将 CtpBar 的价格、成交量及持仓量写为 `Decimal128(38,16)`。高精度构建可直接读取标准模式的历史，无需迁移。反向读取仅限每个值都在标准模式的范围内、能以 9 位小数精确表示且声明精度不超过 9 的记录；不可表示即报错，不做舍入。见 [CtpBar 编解码](../../src/market_data/bar/arrow.rs) 与[锁定的上游 Arrow 实现](https://github.com/nautechsystems/nautilus_trader/blob/930aa1a20ced4b7498718ba423657df951c94fa3/crates/serialization/src/arrow/mod.rs)。

日常开发采用默认精度；关键节点在两套 SDK 各自启用 `md-store` 分别验证默认及高精度。此前精度专项记录中，四组锁定离线库测试均通过（各 530 通过、21 原定忽略），包括最大整手持仓量与双精度 Catalog 断言；独立高精度 store 3 项、配对 CtpBar 回放及 Core 消费探针亦通过。此为精度专项，不替代全仓原生夹具回归或真实柜台验收；后续 Recorder 专项及最新执行范围见[当前验收记录](../testing/trader-checkpoint.md)。

[环境及部署边界](test-environments.md) · [旧绑定候选比较](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/development/ctp-binding-selection.md)。
