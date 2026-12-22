# 依赖、SDK 家族与运行库

当前适配器用 [NautilusTrader 0.71.0 / 930aa1a2](https://github.com/nautechsystems/nautilus_trader/tree/930aa1a20ced4b7498718ba423657df951c94fa3) 和 [ctp2rs 0.2.0 / c116be68](https://github.com/pseudocodes/ctp2rs/tree/c116be6813aded017e155e36daf77d3dda84b33a)。[Cargo.toml](../../Cargo.toml) 选择 feature，[Cargo.lock](../../Cargo.lock) 固定来源。ctp2rs 本版以 Rust 生成绑定；构建与离线回归不要求接入柜台。

| Adapter 构建 | 对应 ABI | Linux 工厂参数（MD / Trader） |
|---|---|---|
| 默认 `ctp` | 原厂 6.7.13 | 4 / 2，均传 `production_mode` |
| `--no-default-features --features openctp` | OpenCTP TTS，CTP 6.7.2 头文件 | 3 / 1，无 `production_mode` 参数 |
| `--no-default-features` | 公共模块，不启用原生 SDK | 不适用 |

家族互斥，不用 `--all-features`。不能仅凭“6.7.2”、文件名或版本探测结果选择动态库：[ctp2rs 的原厂库](https://github.com/pseudocodes/ctp2rs/tree/c116be6813aded017e155e36daf77d3dda84b33a/ctp-dyn/api/ctp/v6.7.2)、[其示例 TTS 库](https://github.com/pseudocodes/ctp2rs/tree/c116be6813aded017e155e36daf77d3dda84b33a/examples/openctp/tts/v6_7_2/lin64)和 [OpenCTP 供方包](http://openctp.cn/TTS-CTPAPI.html) 是不同来源。[Adapter 版本门禁](../../src/ctp_api/native.rs) 区分原厂 `v6.7.13` 与 TTS `openctp-tts v6.7.2`，拒绝原厂 6.7.2、旧 TTS 6.7.11 和相近版本；门禁不能证明完整二进制兼容性。

**供方包已证实的范围：** Linux 6.7.2 下载包的库文件有预期版本字符串、导出符号；在记录的预处理条件下，供方与锁定头文件的 token 和宏相同。HTTP 下载包的实测摘要不是供方签名。检查未加载供方库，未建立前置连接，不证明登录、释放、成交或正式交付。原始哈希与方法见[固定证据](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#openctp-672-abi-与双-sdk-通用夹具对齐2026-12-23)。旧 6.7.11 的实测与回调静默期经验不能转给 6.7.2。

[环境及部署边界](test-environments.md) · [旧绑定候选比较](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/development/ctp-binding-selection.md)。
