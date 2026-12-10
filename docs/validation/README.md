# 当前验证入口

状态：C 阶段在 `46376d7` 本地双 ABI 回归通过；S 统一离线回归在 58bada0 顶层 12 项 EXIT_0，[性能审查](results/s-performance-review-20261210.md)已通过 S 清理范围，文档重组后的本地布局检查也已通过。S 正式关闭，R1 开始实施，标准执行/对账尚未验收。所有 EXIT_0 仅表示实际执行的命令通过，DEFERRED 不计入通过，不得由历史实验推导生产可用性。

| 验证范围 | 当前入口 | 证据边界 |
| --- | --- | --- |
| **S 阶段统一离线验收** | [run-project-validation.sh](../../validation-probes/run-project-validation.sh) | 布局检查、无 SDK、双 ABI、Provider、数据回归与性能；汇总证据 |
| 主工程与公共接口 | `bash test.sh`（透传 Cargo test 参数；双 ABI 与无 SDK 由统一入口分别执行） | Rust 单元、集成、构建 |
| Data / Calendar / Provider | [run-data-validation.sh](../../validation-probes/run-data-validation.sh) | 生产投影、真实 Core 消费、回放、性能/soak；依赖真实输入的项目另记 |
| MD 原生生命周期 | [run-md-recovery-validation.sh](../../validation-probes/run-md-recovery-validation.sh) | 双 ABI SDK fixture，不登录真实账户 |
| Trader 与 R1 隔离执行 | [run-execution-account-validation.sh](../../validation-probes/run-execution-account-validation.sh) | 双 ABI、本地 SDK 协议及 LiveNode 标准命令、已知费用、账户与冷启动拒绝。真实交易与完整对账不计入 |
| 数据综合验收 | [run-data-closeout.sh](../../validation-probes/run-data-closeout.sh) | 已有输入、性能与本地 SDK fixture |
| 原始账户事实离线分析 | [run-execution-evidence.sh](../../validation-probes/run-execution-evidence.sh) | 已有真实记录，结构与候选算术；不是经济映射或 fee policy |

原生 SDK 原始采集见 [tts-probe](../../validation-probes/tts-probe/README.md)。独立 Core/字段实验见 [semantic-probe](../../validation-probes/semantic-probe/README.md)，生产数据回放见 [market-replay](../../validation-probes/market-replay/Cargo.toml)。真实模拟报撤单或在线采集不属于默认离线回归；执行需独立授权和明确环境。

统一执行（仓库根目录）：

```bash
bash validation-probes/run-project-validation.sh
```

默认从 `CARGO_HOME`（未设置时为 `~/.cargo`）中定位与根 `Cargo.toml` 锁定 ctp2rs commit 一致的 Linux SDK headers（CTP 6.7.13 / OpenCTP 6.7.11），无需设置环境变量。若缓存尚未下载或无法唯一定位，脚本明确失败；仍可使用 `HEADERS_CTP` / `HEADERS_OPENCTP` 环境变量或前两个位置参数覆盖。第三、第四参数可选：已有 instrument capture 文件、CPU 编号（无 capture 时用空字符串占位）。汇总目录下保留各子套件的原始 status.tsv、日志和校验值。当前性能 A/B 以加入 R1 Redis 测试依赖的 `41ee4e2` 为同依赖基线，校验根 manifest/lock 与 benchmark 函数一致。历史 S 性能仍采用 C 基线。退出 0 仅代表测量完成，需审查报告。独立历史实验及在线 SDK 采集不计入本次生产回归。

## 分类导航

[验收计划与阶段记录](plans/README.md) · [固定输入](fixtures/README.md) · [运行证据](results/README.md) · [资料研究](research/README.md) · [验证记录模板](validation-record-template.md) · [文档总索引](../README.md)

## 当前规范与证据

- [Data 验收](plans/ctp-data-acceptance.md) 与 [Bar 发布契约](../design/ctp-bar-publication-refactoring.md)
- [Trader C/S 记录](plans/ctp-trader-r1-checkpoint.md) 与 [R0 最终设计 §13](../architecture/ctp-refactoring-implementation.md#13-trader-重构最终编码规范2026-12-10r0-设计收敛)
- [依赖升级记录](../development/dependency-upgrade-20261208.md)
- [保留的研究结果](results/README.md)（历史证据，不是当前验收）
- [已退役实验与历史索引](history.md)

验证应记录源码 commit、锁文件、ABI/环境、实际输入、执行退出码、语义判据及延期能力。禁止删除或降低有效的安全断言以获得绿色结果。历史报告不替代现行生产代码的实测。
