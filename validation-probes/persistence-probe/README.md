# CTP-PERSISTENCE-010：session Bar、交易日元数据与聚合状态

已执行，见[验证结果](../../docs/validation/results/session-bar-persistence.md)。沿用009的六个人工场景，验证跨时段Bar、业务交易日元数据和未收线聚合状态的跨进程恢复。

## 判据

1. 用锁定官方ParquetDataCatalog保存六个场景的标准External Bar及原字段等价的原生Rust CtpSessionBarContext。实现并注册JSON/Arrow编解码，读回必须在新进程，不能复用写入对象或内存数据。标准Bar、交易日、partial、policy、有效交易时长及自然时间戳逐字段一致。
2. 新进程读回后经真实LiveNode的数据客户端/DataEngine送给普通公开订阅策略；验证Bar/context关联及009黄金结果。缺少一条context的实际目录必须被识别为不完整，不能根据Bar的自然日期猜TradingDay。
3. 使用临时本地Redis及锁定原生RedisCacheDatabaseAdapter。确认add_bar/load_bars返回不支持。用原生add_custom_data/load_custom_data保存并跨进程恢复交易日context。未注册类型时直接JSON解码须报错，Redis读取须无法取得可用记录（错误或空列表）。注册后须完整读回。
4. 半根跨夜日线场景采用two_trading_days，在首个业务日09:00（第5条快照）保存真实运行状态：OHLCV、活动窗口、TradingDay累计量、输入游标、已完成窗口游标、日历/聚合定义。通过原生update_actor/load_actor状态存取路径落到Redis，源进程退出后新进程只处理剩余快照。结果两根日线及元数据须等于独立黄金，累计量12/5，不丢前缀，不回放前缀重新伪造恢复。
5. 再次从完成态重启，同一已完成输入没有剩余快照，追加Bar为0；缺少/损坏状态、日历不一致须阻断，不默默重新开始。该正常退出路径不代表强杀/事务原子性成立。

Redis由测试程序在临时目录及loopback随机端口启动，关闭AOF/RDB，不连接默认6379，不使用现有数据，不调用共享实例FLUSHDB。跨进程测试覆盖客户端进程重启，Redis服务本身在测试期间保持运行；不据此声称Redis服务断电持久性。

自动恢复由三个独立LiveNode运行。启用原生save_state/load_state，通过策略on_save/on_load保存和恢复同一半根CTP日线。节点在公开的Nautilus多线程运行时上运行，进入Running后正常停止。断言每次保存、跨进程载入上一阶段的状态、最终游标以及两次重启的输出。

## 复现

在仓库根目录执行。运行需要 `redis-server`、`redis-cli` 和本机环回 TCP。

```bash
CARGO_TARGET_DIR="$PWD/target/persistence" CARGO_BUILD_JOBS=2 cargo build --locked --offline --manifest-path validation-probes/persistence-probe/Cargo.toml
mkdir -p target/validation
probe_dir=$(mktemp -d target/validation/persistence.XXXXXX)
timeout 100s target/persistence/debug/nautilus-ctp-persistence-probe docs/validation/fixtures/session-bars.json "$probe_dir/run" "$probe_dir/result.json"
```

结果 JSON 包含各子进程的断言，`run/` 保留子进程日志。
