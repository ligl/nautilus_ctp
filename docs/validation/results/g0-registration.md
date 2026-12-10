# G0-REG-001：独立 Rust 工厂注册

日期：2026-11-11；Linux x86_64；Rust/Cargo 1.99.1。Nautilus revision `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`。根 manifest/lockfile 沿用[基线](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation-baseline.md)，没有改动上游源码。

执行命令及结果：

```bash
CARGO_BUILD_JOBS=2 cargo check --locked
CARGO_BUILD_JOBS=2 cargo run --locked --offline
```

两条命令均退出 0；第一次离线 check 因缺少缓存依赖未能执行，补齐公开依赖后上述 check 通过。运行实际输出：

```text
External Rust data/execution factories accepted by LiveNodeBuilder
```

本机完整日志：`target/validation/g0/cargo-check.log`、`target/validation/g0/cargo-run.log`，属于可重新生成的忽略产物。

结论：外部 Rust crate 能编译并向公开 LiveNodeBuilder 注册两个工厂。工厂 create 仍主动返回错误，程序没有调用节点 build/start/run，因此 G0 整体及 G1-01 仍未通过。没有使用 CTP SDK、连接账户或提交订单；R01–R12 状态不变。
