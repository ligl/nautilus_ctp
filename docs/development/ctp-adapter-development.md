# nautilus-ctp 开发原则

仓库根部是 Cargo workspace 和默认包 `nautilus-ctp`；Nautilus 依赖的来源、revision 和默认 feature 集中在根 `[workspace.dependencies]`，所有成员（包括根包）用 `workspace = true` 继承，按各自需要指定 features / optional。生产库在 `src/`，测试和实收样本在 `tests/` 和 `test_data/`。真实工厂的注册和 LiveNode 构建由[路由集成测试](../../tests/integration/venue_routing.rs)覆盖。正式离线回归位于 `tests/regression/`，Core 消费验证与 ctp-md-store 作为独立 Cargo package 共享根 workspace 及 Cargo.lock；Adapter 到 BacktestEngine 的端到端回归归入 [data_end_to_end](../../tests/data_end_to_end.rs)，不再提供独立回放工具包；原生 SDK-only 采集工具保留独立 workspace 和锁。模块布局、公共 API、运行时和测试以锁定提交的 Nautilus 指南为准。现行模块划分及入口见 [README](../../README.md#project-structure)，早期设计见 [历史归档](../testing/history.md)。[锁定版 Adapter 指南](https://github.com/nautechsystems/nautilus_trader/blob/a9acb69496241fb96051cbfdc0b40ffe04cdb16c/docs/developer_guide/adapters.md) · [锁定版 Rust 规范](https://github.com/nautechsystems/nautilus_trader/blob/a9acb69496241fb96051cbfdc0b40ffe04cdb16c/docs/developer_guide/rust.md)

## 最高设计原则：Nautilus-centric（2026-12-12 重申）

**Adapter 的第一服务对象是 NautilusTrader，而不是 CTP SDK。** 本项目是 Nautilus 原生 Rust Adapter，不是以 CTP SDK 为中心的通用封装。Nautilus 决定目标领域语义、接口契约与消费行为；CTP SDK 提供外部数据、执行能力与协议约束；国内期货市场规则提供不可违背的业务事实。Adapter 负责弥合两者的语义差异。

**Nautilus-centric, domain-driven, native-first, minimal adaptation.** 此原则具有最高优先级。禁止将“完整 CTP 业务适配”作为目标，禁止从柜台概念反推 Nautilus 应该增加的领域对象。有效外部事实与 Core 状态的差异通常是标准对账的输入，不是拒绝生成报告的理由。不得将当前实现的安全门禁反向解释为永久目标契约。

设计、重构及审查统一采用以下顺序：

1. 阅读锁定版 Adapter 开发指南及相关原生接口，明确职责边界。
2. 阅读实际 Core 源码及消费者，明确目标语义、不变量、所有权、生命周期及事件顺序。
3. 按领域相似性审查官方 Adapter，学习已经存在的转换机制与工程实践，而非机械复制。
4. 核对 CTP SDK 文档、接口及市场事实，明确数据来源、能力边界与约束。
5. 设计满足 Nautilus 契约的最小必要适配；允许组合、聚合、拆分、推导和转换，不要求字段、对象或事件一一对应。不得为了满足接口制造虚假事实。
6. 以原生消费者的端到端正确性、市场经济结果及可复现证据验收，而非只检查字段映射或现有测试是否通过。

优先使用原生对象、接口、状态管理及计算机制。外部业务规则首先考虑作为原生状态的生成或转换规则；只有明确证据证明原生机制不能表达必要语义时，才增加 Adapter 内部的最小必要状态或机制。不得修改 Core、绕开引擎、重复维护标准领域状态，或仅因 CTP 存在某个概念就增加对应对象。已有实现不是新设计的约束，可按正确领域契约重构。

该原则适用于 InstrumentProvider、Data、Execution、OMS/Position、Account、Commission、Margin、Reconciliation、Calendar 和 Backtest 等全部领域。例如，逐日盯市和浮盈使用规则首先研究如何生成符合 Nautilus 消费契约的 AccountState（包括 AccountBalance、MarginBalance），而非先设计独立账户、结算或 Buying Power 对象；Live 优先采用柜台权威结果，Backtest 优先复用原生计算并仅补足必要的市场规则。交易日归属与真实事件时间保持独立。具体余额映射、保证金映射、估值和回测机制仍需验证，不因本原则确认而视为已冻结设计或生产验收。

### 实施时的最小适配审查

每个新增状态、类型、接口和任务先回答：哪个 Nautilus 原生消费者需要它？现有机制为何不能表达？若无真实消费需求或可证语义缺口，不实现。已存在但不符合该条件的机制直接删除或收敛，而非保持旧框架再叠加新状态。SocketState 只表达实际传输端点，不将账户新鲜度或执行就绪伪装成 socket。若权威证据缺失导致某能力无法实现，沿用标准失败/未决语义，明确能力边界，不以构造替代事实或独立持久化为默认补救。R1–R5 是交付与验证组织方式，不是独立业务模型。已批准的身份、费用、资金及市场正确性约束保留；与最高原则冲突的实施候选和测试前提必须重新审查、收敛或删除。

## 领域模型与重构原则

**已确认领域契约（2026-12-11，取代2026-12-05的真实交易所 Venue 规定）**：Nautilus 通过 Adapter 与 CTP 柜台交互。CTP 是统一 Nautilus Venue 和接入边界，Account 是资金边界，Exchange 是合约实际市场及规则属性，Instrument 是交易对象。Live、Replay、Backtest 使用同一套 InstrumentId（Venue=CTP），实际交易所保留于 Instrument.exchange（MIC）、必要原生 ExchangeID 和原始订单/成交身份；RawSymbol 保留 SDK 原文。每个真实资金账户独立，同一账户跨市场共享资金、保证金及风险，不复制或人为拆分。单一原生模拟 CTP Venue 对应一个模拟资金账户，不新增跨 Venue 资金共享机制或双 Venue 兼容模式。账户风险与恢复覆盖真实全范围，未知市场不得静默排除。InstrumentId 固定格式 `<NormalizedContract>-<ExchangeMIC>.CTP`，Symbol 固定为 `<NormalizedContract>-<ExchangeMIC>`；所有合约均携带实际市场 MIC，使用连字符而非内部点，不依赖是否发生重名。Venue=CTP，Exchange 为同一真实 MIC，RawSymbol 保留 SDK 原文。 具体合约年月规范化、MIC 映射及定义核验见[Provider 契约](../design/ctp-instrument-provider-design.md)和[现行实现契约](../architecture/ctp-refactoring-implementation.md)。当前统一合约身份格式已实现；历史数据的适用性与生产运行验收仍以[上线清单](../testing/production-readiness.md)及实际证据为准。

以 [领域重构设计与验收](../architecture/ctp-domain-refactoring.md) 为后续重构基线。审查报告用于发现根因和追踪验收，不作为逐项补丁清单。先从 Nautilus 真实消费者确定已有领域模型、不变量、所有权和生命周期；再识别外部约束造成的最小语义缺口，设计必要的转换与错误处理。现有实现、目录、类型、字段、接口和测试不构成新设计必须保持的约束；正确实现和有效证据继续复用，不合理实现直接替换并清理失效逻辑。不以减少 diff、维持旧接口或既有测试通过为目标，也不为重构引入无需求的框架、单例、重复缓存及过渡兼容层。仅通过公开 Rust 接口接入，禁止修改 Nautilus Core 或直接写 Core Cache 绕开引擎。

最终编码以[重构编码设计规范](../architecture/ctp-refactoring-implementation.md)的已冻结章节及其规范性引用为准。未决事项保留在同一文件，不能通过临时兼容分支、任意默认值或直接修改生产代码规避设计门禁。

## 实现参考顺序

公共机制以 Nautilus 的共享 API、真实源码和开发指南为准。按领域相似性选择官方 adapter，不再要求所有设计首先模仿 OKX。目录、工厂、任务、限频及回报流可参考 OKX；接入服务与交易所分离、统一资金账户和多市场路由优先研究 Interactive Brokers；快照成交增量可对照 Betfair，标准逐笔成交对照 OKX/Binance。首先核对锁定版本行为，同时主动研究 develop 的工程实践；只有经过版本兼容性与验收后才采用。[锁定版 OKX adapter](https://github.com/nautechsystems/nautilus_trader/tree/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/adapters/okx) · [OKX 与 CTP 的目录映射](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/ctp-rust-adapter-design.md#目录组织)

选择参照时记录真实领域相似点、差异、锁定源码位置和独立验收预期。官方实现提供机制与工程参考；Nautilus 契约决定目标语义，CTP 市场事实约束适配结果。

## 实现约束

| 范围 | 开发原则 |
|---|---|
| **依赖与公共设施** | 先查锁定版本的 Nautilus API，再选择 Rust 标准库或仓库已有依赖。应用到整个 crate，包括校验、配置、日志、时间、任务、重试、消息、测试和持久化接口。存在语义缺口时，按正确的领域边界重新设计 CTP 职责，不通过分散的调用处补丁维持错误模型。只有重复且稳定的 CTP 需求才提取 crate 内共享代码。Cargo 依赖由根包管理，Nautilus 统一锁定同一提交，功能按实际用到的 feature 启用。 |
| **模块和公共 API** | 用官方客户端、工厂和配置命名，按需落在 `data.rs`、`execution.rs`、`factories.rs`、`config.rs`。CTP SDK、SPI、查询和连接状态放在内部协议模块。公共 API 只暴露构建、接入和外部调用所需的类型，优先采用 Nautilus 模型。模块按生命周期和状态所有权拆分，验证工具调用生产接口。 |
| **运行时和状态** | 由宿主 `LiveNode` 管理应用生命周期。Adapter 复用 Nautilus 的时钟、DST、任务组、事件发送和只读缓存视图。同步 trait 方法将异步工作交给共享运行时，原生回调只复制字段并交接控制权。关闭和重连按会话代次取消与排空。Nautilus 引擎维护其标准领域状态；Adapter 仅维护 SDK、协议及实际消费者需要但 Nautilus 无法表达的最小外部事实和短期关联；不独立拥有 CTP 业务状态。 |
| **配置、错误和日志** | 使用类型化客户端配置和 Nautilus `SecretString`。可恢复或需分类的协议失败用类型化错误，编排入口可用 `anyhow::Result` 补充上下文。外部数据使用可失败的解析和校验。日志复用宿主的 `log`，连接、恢复和对账摘要用 INFO，逐消息细节用 DEBUG。凭据及柜台敏感字段在诊断边界脱敏，错误由所属边界报告。 |
| **SDK 和 FFI** | 生产 crate 仅在 `src/ctp_api/` 使用 ctp2rs 的公开 Rust API，只按锁定的官方 CTP SDK 版本及部署配置调用。ctp2rs 负责绑定生成、FFI 与 SDK 加载实现；本项目不重复管理头文件、检查虚表/符号、构建 ABI 校验器或 SDKManager。其他模块通过私有原生层的 Rust 请求、回报和错误类型交互。Adapter 负责自身 API/SPI/flow 的生命周期、会话身份、事件交付及 Nautilus 接口所必需的 CTP 事实转换；已证版本特定生命周期缺陷按最小必要措施处理，优先向上游报告，不扩展为通用 SDK 管理。 |
| **验证和交付** | 普通测试离线运行，实收样本放在 `test_data/` 并注明来源。使用 `rstest`、公开客户端集成测试和 Nautilus 确定性入口。按能力补 `DataTester`、`ExecTester` 和受控柜台验收。公开 API、配置、例子和能力说明随实现更新。 |

## 时间、事件与正确性（已确认）

禁止通过任意固定延迟解决事件顺序、状态同步或数据正确性。优先采用协议回调、请求关联、ACK、序列/批次边界、明确状态转换及领域证据。Timer 仅触发时间相关业务；Timeout 只能确定超时，不能产生成功事实；Rate limit/Backoff 仅控制请求或重试频率。允许有独立语义、实际证据及明确截止政策的 Bar 发布宽限，但时间经过不证明数据完整。不同语义的时间参数独立命名与校验，不因数值相同而共享常量。优先复用 Nautilus Clock、Timer、DST 与 TaskGroup，遵守宿主/worker 所有权边界，不机械要求所有定时任务移入 Core 或消除 sleep。实时与确定性回放使用同一业务转换规则；原生会话释放必须以实际完成事实及明确所有权为准，不引入为第三方兼容实现服务的等待或生命周期分支。详细执行契约见[编码设计规范 §9.1](https://github.com/ligl/nautilus_ctp/blob/46c9e5c4a147585b48922dec8b357eb091de4722/docs/ctp-refactoring-implementation.md#91-时间与事件驱动契约)。

## 审查与本地验证

新增通用能力时，在改动说明里指出采用的 Nautilus API。采用 crate 内实现时，说明现有 API 的具体差距、CTP 边界以及验证该差异的测试。对新增依赖、公共类型和异步任务也采用这条原则。

```bash
cargo fmt -p nautilus-ctp --check
cargo clippy --locked --offline -p nautilus-ctp --all-targets -- -D warnings
cargo test --locked --offline -p nautilus-ctp
```
