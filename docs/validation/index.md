# 当前验证入口

状态：C 阶段在 `46376d7` 本地双 ABI 回归通过；S 工程收敛进行中；标准执行/对账尚未实现。所有 EXIT_0 仅表示实际执行的命令通过，DEFERRED 不计入通过，不得由历史实验推导生产可用性。

| 验证范围 | 当前入口 | 证据边界 |
| --- | --- | --- |
| 主工程与公共接口 | `bash test.sh`（ctp / openctp / no-default-features 分别执行） | Rust 单元、集成、构建 |
| Data / Calendar / Provider | [run-data-validation.sh](../../validation-probes/run-data-validation.sh) | 生产投影、真实 Core 消费、回放、性能/soak；依赖真实输入的项目另记 |
| MD 原生生命周期 | [run-md-recovery-validation.sh](../../validation-probes/run-md-recovery-validation.sh) | 双 ABI SDK fixture，不登录真实账户 |
| Trader 清理后的只读边界 | [run-execution-account-validation.sh](../../validation-probes/run-execution-account-validation.sh) | 双 ABI、原生命令、空账户/费率、非空拒绝与恢复门禁；不是标准交易执行 |
| 数据综合验收 | [run-data-closeout.sh](../../validation-probes/run-data-closeout.sh) | 已有输入、性能与本地 SDK fixture |
| 原始账户事实离线分析 | [run-execution-evidence.sh](../../validation-probes/run-execution-evidence.sh) | 已有真实记录，结构与候选算术；不是经济映射或 fee policy |

原生 SDK 原始采集见 [tts-probe](../../validation-probes/tts-probe/README.md)。独立 Core/字段实验见 [semantic-probe](../../validation-probes/semantic-probe/README.md)，生产数据回放见 [market-replay](../../validation-probes/market-replay/Cargo.toml)。真实模拟报撤单或在线采集不属于默认离线回归；执行需独立授权和明确环境。

## 当前规范与证据

- [Data 验收](design/ctp-data-acceptance.md) 与 [Bar 发布契约](design/ctp-bar-publication-refactoring.md)
- [Trader C/S 记录](design/ctp-trader-r1-checkpoint.md) 与 [R0 最终设计 §13](../ctp-refactoring-implementation.md#13-trader-重构最终编码规范2026-12-10r0-设计收敛)
- [依赖升级记录](design/dependency-upgrade-20261208.md)
- [保留的研究结果](results/)（历史证据，不是当前验收）
- [已退役实验与历史索引](history.md)

验证应记录源码 commit、锁文件、ABI/环境、实际输入、执行退出码、语义判据及延期能力。禁止删除或降低有效的安全断言以获得绿色结果。历史报告不替代现行生产代码的实测。
