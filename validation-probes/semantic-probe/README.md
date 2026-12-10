# 独立 Core 与原生证据实验

本 Cargo 包用于观察固定 Nautilus revision 的公开机制或处理原生采集记录，不是生产 Adapter。独立实验与根工程验收分开。采用同一依赖 pin，不修改 Core；人工输入不能冒充原生事实。默认只在已授权的离线环境运行明确指定的 target。

| Target | 用途 |
| --- | --- |
| `market-consumers` | 实际 Core 行情消费者，现行 Data 回归调用 |
| `v3-evidence` | 已有原生记录的结构及候选资金/费率算术；不证明实际经济映射 |
| `ctp-field-differences` | CTP 字段与标准报告的信息损失反例 |
| `provider-account` | 历史 Core 可行性研究；含已退役门禁实验，不能作为现行执行验收 |
| `session-bars` / `replay-runtime` | 历史时段与 Backtest 公共扩展边界实验；生产数据以 market-replay 为准 |

```bash
cargo run --locked --manifest-path validation-probes/semantic-probe/Cargo.toml --bin market-consumers -- target/validation/market-consumers.json
cargo test --locked --manifest-path validation-probes/semantic-probe/Cargo.toml --bin v3-evidence
cargo run --locked --manifest-path validation-probes/semantic-probe/Cargo.toml --bin v3-evidence -- "$run_dir" target/validation/v3-evidence.json
```

详见 [字段差异](CTP-FIELD-DIFFERENCES.md)、[时段实验](SESSION-BARS.md)、[当前验证索引](../../docs/validation/README.md)。旧经济账本、历史恢复及自建提交门禁实验已整体退役，原始源码、fixture 与结果见 [历史归档](../../docs/validation/history.md)，不在当前树继续维护。
