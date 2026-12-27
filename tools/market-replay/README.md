# Market replay

生产 Adapter 回放与 Nautilus Core 消费工具，使用根包 CtpReplayDriver/CtpReplayDataClient，作为 workspace 成员共享根 Nautilus 依赖和 Cargo.lock。始终编译原厂 CTP 绑定，回放不加载 SDK 动态库、不连接柜台；`high-precision` 独立。入口包括合成、all-projections、multi-load、recorded、storage-write/read。

从仓库根目录执行：

```bash
cargo run --locked --manifest-path tools/market-replay/Cargo.toml
cargo run --locked --manifest-path tools/market-replay/Cargo.toml -- all-projections
cargo run --locked --release --manifest-path tools/market-replay/Cargo.toml -- multi-load 12
```

生产数据端到端回归见 [测试规范](../../docs/testing/README.md)；原始样本见 [test_data](../../test_data/README.md)。该工具不是真实逐笔成交还原或生产验收。

`recorded` 可选 `--daily`，在原日内周期之外输出 1D（CSV `period_minutes=1440`）；默认行为不变。掘金研究入口见 [Goldminer](../goldminer/README.md)。
