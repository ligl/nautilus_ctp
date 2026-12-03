# nautilus-ctp 开发原则

仓库根部是单一 Cargo 包 `nautilus-ctp`。生产库在 `src/`，测试和实收样本在 `tests/` 和 `test_data/`。已有注册检查是同一包内的二进制目标，`validation-probes/` 下的临时验证程序以独立 Cargo 包运行。模块布局、公共 API、运行时和测试以锁定提交的 Nautilus 指南为准。框架、模块划分和目标目录见 [CTP Rust adapter 设计与验收](ctp-rust-adapter-design.md#crate-框架)。[锁定版 Adapter 指南](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/docs/developer_guide/adapters.md) · [锁定版 Rust 规范](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/docs/developer_guide/rust.md)

## 实现参考顺序

公共机制以 Nautilus 的共享 API 和开发指南为准。**目录和具体实现都首先参考同一锁定提交的 OKX adapter**。配置与工厂看 `config.rs` 和 `factories.rs`，行情与执行看 `data.rs` 和 `execution.rs`，合约解析看 `common/parse.rs`，回报流看 `execution/stream.rs`。协议边界和恢复测试也先查 OKX，再结合 CTP SDK、SPI 和柜台语义确定实现。[锁定版 OKX adapter](https://github.com/nautechsystems/nautilus_trader/tree/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/okx) · [OKX 与 CTP 的目录映射](ctp-rust-adapter-design.md#目录组织)

只有 OKX 缺少对应能力，或语义与 CTP 的场景差异使其做法无法借鉴时，才查 Binance 或其他官方 adapter。采用补充参考时，在设计或改动说明中记录 OKX 的具体缺口及选用的上游实现。

## 实现约束

| 范围 | 开发原则 |
|---|---|
| **依赖与公共设施** | 先查锁定版本的 Nautilus API，再选择 Rust 标准库或仓库已有依赖。应用到整个 crate，包括校验、配置、日志、时间、任务、重试、消息、测试和持久化接口。存在语义缺口时，在调用处补足 CTP 差异。只有重复且稳定的 CTP 需求才提取 crate 内共享代码。Cargo 依赖由根包管理，Nautilus 统一锁定同一提交，功能按实际用到的 feature 启用。 |
| **模块和公共 API** | 用官方客户端、工厂和配置命名，按需落在 `data.rs`、`execution.rs`、`factories.rs`、`config.rs`。CTP SDK、SPI、查询和连接状态放在内部协议模块。公共 API 只暴露构建、接入和外部调用所需的类型，优先采用 Nautilus 模型。模块按生命周期和状态所有权拆分，验证工具调用生产接口。 |
| **运行时和状态** | 由宿主 `LiveNode` 管理应用生命周期。Adapter 复用 Nautilus 的时钟、DST、任务组、事件发送和只读缓存视图。同步 trait 方法将异步工作交给共享运行时，原生回调只复制字段并交接控制权。关闭和重连按会话代次取消与排空。Nautilus 引擎维护领域状态，adapter 维护 SDK 与协议状态。 |
| **配置、错误和日志** | 使用类型化客户端配置和 Nautilus `SecretString`。可恢复或需分类的协议失败用类型化错误，编排入口可用 `anyhow::Result` 补充上下文。外部数据使用可失败的解析和校验。日志复用宿主的 `log`，连接、恢复和对账摘要用 INFO，逐消息细节用 DEBUG。凭据及柜台敏感字段在诊断边界脱敏，错误由所属边界报告。 |
| **SDK 和 FFI** | 生产 crate 仅在 `src/ctp_api/` 直接使用 ctp2rs 和原始 CTP SDK。其他模块通过 `crate::ctp_api` 的自有 Rust 请求、回报和错误类型交互。SDK 版本差异、原生句柄、SPI 和借用生命周期归封装层，目录内管理资源释放与回调注销。SDK 相关 FFI 按上游 Rust 规范审查。[CTP API 封装边界](ctp-rust-adapter-design.md#ctp-api-封装边界) |
| **验证和交付** | 普通测试离线运行，实收样本放在 `test_data/` 并注明来源。使用 `rstest`、公开客户端集成测试和 Nautilus 确定性入口。按能力补 `DataTester`、`ExecTester` 和受控柜台验收。公开 API、配置、例子和能力说明随实现更新。 |

## 审查与本地验证

新增通用能力时，在改动说明里指出采用的 Nautilus API。采用 crate 内实现时，说明现有 API 的具体差距、CTP 边界以及验证该差异的测试。对新增依赖、公共类型和异步任务也采用这条原则。

```bash
cargo fmt -p nautilus-ctp --check
cargo clippy --locked --offline -p nautilus-ctp --all-targets -- -D warnings
cargo test --locked --offline -p nautilus-ctp
```
