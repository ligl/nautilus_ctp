# 测试与验收

从干净工作树运行。常规回归用 Debug；只有性能、Soak 或明确的发行验收才加 `--release`。先准备 workspace 根锁与独立 SDK 采集工具锁的依赖，然后在离线环境测试：

```bash
export CARGO_NET_OFFLINE=true
bash test.sh --full
```

只测一类改动时，`bash test.sh --lib` 测默认原厂 CTP；需单独检查 Calendar 或其他公共模块时使用 Cargo test 的测试目标/名称过滤。需要 Catalog 时使用 `cargo test --locked --offline --features md-store --lib`，高精度使用 `--features md-store,high-precision`；未启用 `md-store` 的普通测试不覆盖 Parquet 录制/历史读写。SDK 绑定始终编译，离线测试无需加载真实 SDK 动态库。这些均不是全量回归。生产与仿真前置不在默认测试范围，真实连接、结算确认和报撤需单独授权。

| 要验证什么 | 入口和边界 |
| --- | --- |
| 全仓 Debug | [根入口](../../test.sh)构建官方 CTP ABI，保留公共模块测试与存储/回放子驱动。[总驱动](../../tests/regression/run-project-validation.sh)自动定位锁定的 CTP 6.7.13 头文件；如指定 `HEADERS_CTP`，必须提供相应官方 ABI。无需真实 SDK 动态库或柜台账户。 |
| 标准执行、账户、恢复 | [执行与账户](../../tests/regression/run-execution-account-validation.sh)使用本地 SDK 夹具、实际 LiveNode 和标准对账；独立进程持久化另需本地 Redis，缺失时按延期记录。新增迁移场景可定向运行 `python3 tests/regression/run-native-command-fixture.py --dated-inventory`。 |
| 行情、Provider、历史与回放 | [MD 恢复](../../tests/regression/run-md-recovery-validation.sh)、[Data 验收](data-acceptance.md)和[数据回归](../../tests/regression/run-data-validation.sh)。通用 [故障注入工具](../../tests/regression/ctp-front-faults.py) 的离线 fixture 与在线 SimNow 模式分别选择；在线动作必须显式授权及选择对应环境。[Core 消费者](../../tests/core-consumers/Cargo.toml)共享根 workspace 和 Cargo.lock；[数据端到端集成测试](../../tests/data_end_to_end.rs)属于 Adapter 的 dev-only 回归，不是产品工具。 |
| 录制与盘后补数 | [ctp-md-store](../../tools/ctp-md-store/README.md)（[workspace 成员 Cargo 包](../../tools/ctp-md-store/Cargo.toml)）的仓库操作、历史查询和恢复用例单独执行。根回归中启用 store 的场景不等于该独立 crate 的全套测试。 |
| 性能与持续运行 | `bash test.sh --full --release` 额外启用数据投影、日历基准和 Soak；[Data A/B](../../tests/regression/run-data-closeout.sh)还需可比的 allocator 基线。独立的 [M5 局部基准](../../tests/regression/run-m5-baseline.py)不包含在根入口内，不测柜台往返或 Core 端到端延迟。 |
| 实际经济与行情证据 | [SimNow 取证工具](../../tools/ctp-capture/README.md)、[原厂账单与费用验证](ctp-6713-commission-verification.md)、[Goldminer/WH6 样本](goldminer-rb2701-20261215.md)。历史外部样本仅支持其环境、窗口和字段。 |

目录 `test_data/local/evidence/validation/project.*` 保存 `environment.txt`、分层 `status.tsv`、分项日志和 `SHA256SUMS`。每次报告注明 SHA、锁、SDK 版本与 ABI、输入、编译配置、执行计数和未验项；调试输出、日志警告、断言失败和依赖缺失分别记录。退出码 0 只说明执行项成功，不能把 `DEFERRED`、`BLOCKED` 或 Rust 的 `ignored` 计为通过。

[单 SDK 场景迁移与证据边界](ctp-single-sdk-migration.md) · [最新验证记录](trader-checkpoint.md) · [生产放行条件](production-readiness.md) · [私有证据存储](evidence-storage.md) · [记录模板](record-template.md) · [历史索引](history.md)


## 数据回放独立工具退休

原 [market-replay 工具及历史研究命令](https://github.com/ligl/nautilus_ctp/tree/dcd35a6a588e79da9eee6785e7b23bc54b84034e/tools/market-replay) 已退休；相同旧提交可复现历史实验，原始本机证据不改动。

| 原验收语义 | 现行入口 |
| --- | --- |
| 合成 Bar 收线、Cache、数量守恒 | data_end_to_end::synthetic_bar |
| Raw/Quote/Trade/Depth/Delta/Bar、Cache order book | data_end_to_end::all_projections |
| 12 合约、5 周期、相同接收时间和共享消费者退订 | data_end_to_end::multiple_instrument_subscriptions |
| 六投影与 CtpBar JSON 跨进程读回、损坏拒绝 | data_end_to_end::{all_projection_json_cross_process,ctpbar_json_cross_process} |
| Custom-only、标准与扩展成对、Driver 投影及模拟撮合 | data_end_to_end::{ctpbar_custom_only,ctpbar_paired,ctpbar_driver} |
| 原生 RB2701 固定 50 根/三个收盘口径 | [accept-native-rb2701.py](../../tests/regression/accept-native-rb2701.py) 显式调用 ignored fixture；无原录制即延期 |

`cargo test --locked --test data_end_to_end` 执行八项确定性端到端测试。每个场景使用隔离测试子进程；JSON 写和读使用不同进程。原生固定样本只由验收脚本按指定录制调用，不能作为通用历史数据导入。多合约测试默认 Debug，阶段测量才用 Release；两个精度在各自验证节点运行。原生产 replay API、md-store、Nautilus 版本及准入不变。
