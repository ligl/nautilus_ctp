# CTP-PERSISTENCE-010 跨夜Bar持久化与恢复

2026-11-26，Asia/Shanghai。**限定子项 PASS。** 对应Δ06、R08、V05和BAR-P0-05。使用锁定的Nautilus `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`、Rust 1.99.1及本地Redis 8.8.0，运行于Linux x86_64。输入沿用009的六个人工场景，交易日由fixture的时段表给定。[先行规格和复现命令](../../../validation-probes/persistence-probe/README.md) · [独立OHLCV预期和行情输入](../fixtures/session-bars.json)

## 复验结果

修正后独立运行两次，每次18个子进程，所有断言均符合预期。009也已复跑，六个LiveNode场景、10组原生聚合配置和3项异常输入的裁定一致。

| 路径 | 实际结果 |
|---|---|
| ParquetDataCatalog → 独立进程 → DataEngine → 策略 | 六个场景共14根标准External Bar和14条注册后的原生Rust context逐字段读回。实际策略收到OHLCV、收线时间、TradingDay、短柱、聚合策略及有效交易时长。目录中故意少写一条context时返回 `MISSING_BAR_CONTEXT`。 |
| RedisCacheDatabaseAdapter | `add_bar` 和 `load_bars` 均返回该后端不支持市场数据。注册后，`add_custom_data` 写入的14条context由独立进程完整读回。未注册时直接JSON解码报 `Unknown Data type`，Redis API 实际返回成功和空列表，覆盖率检查拒绝将空结果用于恢复。 |
| 显式 `update_actor` / `load_actor` | 处理第5条快照后退出，保存的首根日线尚未收线，OHLC为100/104/99/104，累计量为8。新进程只处理余下5条快照，得到业务日20261112和20261113的两根日线，成交量12和5。恢复输出另存入目录，并由新LiveNode回读验证。完成态重启处理0条快照、输出0根Bar。 |
| LiveNode `save_state` / `load_state` | 三个独立节点均进入Running后正常停止，每次调用一次 `on_save`。两个恢复节点分别调用一次 `on_load`，载入状态逐字段等于上一进程保存的内容。两次重启输出分别为2根和0根，最终输入游标为10。 |
| 显式检查点异常 | 缺少检查点、JSON损坏、活动窗口状态丢失、日历不匹配均阻止恢复。 |

## 自动恢复超时的定位

旧探针在外部Tokio单线程运行时创建Redis连接。现有二进制复跑后，两次重启均在策略 `on_load` 前出现Redis读取超时，其他阶段符合预期。锁定源码显示同步读取把请求交给Nautilus运行时后阻塞调用线程，连接的异步I/O仍需要创建连接的运行时推进。修正后用公开 `get_runtime().block_on` 驱动探针的LiveNode，让Redis I/O可由Nautilus运行时的工作线程推进，并等待节点进入Running后再触发正常停止。[Redis连接创建](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/infrastructure/src/redis/cache.rs#L341) · [状态读取与同步等待](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/infrastructure/src/redis/cache.rs#L1439)

## 证据与范围

离线锁定构建、格式检查和依赖revision核对通过。复验原始记录保存在 `target/validation/persistence-verified.tV0IuX/`，单线程基线复现保存在 `target/validation/persistence-baseline.X8cflx/`。归档记录含独立输入、每阶段断言、恢复状态和出柱结果。[机器记录](session-bar-persistence.json)

Redis在客户端进程切换期间持续运行，RDB与AOF均关闭。结论限于人工日历和正常停机后的客户端恢复。强杀、Redis服务重启、Bar与context的跨存储提交原子性、实收CTP快照及BacktestEngine仍待验证。
