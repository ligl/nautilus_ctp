# Nautilus Core consumer regression

Core 消费与账户事实离线分析包，作为根 workspace 成员共享根 Nautilus 依赖来源和 Cargo.lock，保留原 Cargo package 名称和测试入口。只保留实际使用的 market-consumers 和 v3-evidence 两个 binary；其他历史语义探针已移出工作树。

- market-consumers：由 [Data 回归](../regression/run-data-validation.sh) 执行。
- v3-evidence：由 [离线账户证据工具](../regression/run-execution-evidence.sh) 显式执行，不等同生产对账。

历史原型见 [归档](../../docs/testing/history.md)。默认不连接真实账户。
