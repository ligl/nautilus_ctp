# Nautilus Core consumer regression

独立锁定的 Core 消费与账户事实离线分析包，保留原 Cargo package 名称、依赖和 lock，避免为目录迁移重新解析版本。只保留实际使用的 market-consumers 和 v3-evidence 两个 binary；其他历史语义探针已移出工作树。

- market-consumers：由 [Data 回归](../regression/run-data-validation.sh) 执行。
- v3-evidence：由 [离线账户证据工具](../regression/run-execution-evidence.sh) 显式执行，不等同生产对账。

历史原型见 [归档](../../docs/testing/history.md)。默认不连接真实账户。
