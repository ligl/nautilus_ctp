# 行情、历史与回放验收

验收对象是实际消费者收到的事件、历史响应与 Cache 状态。隔离 SDK 只能从受控回调开始验证；真实前置到 SDK 的数据覆盖、时间分布及交易所最终数据需要独立记录。不同版本或输入不得合并成一次验收。[当前运行](trader-checkpoint.md) · [旧 D01–D11、CB00–CB16 及实测日志](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/data-acceptance.md)

| 范围 | 验什么 | 证据边界 |
| --- | --- | --- |
| 合约、日历与 MD 会话 | 合约与实际交易所；业务日、会话及未知覆盖；多消费者订阅、主备切换、重建和释放 | [Provider 夹具](../../tests/regression/test-instrument-provider-native.py)、[MD 恢复](../../tests/regression/run-md-recovery-validation.sh)。同一上游的两个本地路由不能证明不同真实柜台间的连续性。 |
| 投影与回放 | 原始快照的身份、时钟、五档深度；Quote/Book 重建；累计量衍生 TradeTick；竞价、半秒、稀疏及收盘边界 | [Core 消费与回放](../../tests/regression/run-data-validation.sh)区分 SDK 回调、标准事件、Cache 与策略观察。快照导出的 TradeTick 不是交易所逐笔成交。 |
| 日常数据持久化 | 相同合约及周期的重数、发布时间、最后可见历史、异常退出与缺口；Live/Backtest 同源 | [存储契约](../design/ctp-md-store.md)；[独立用例](../../tools/ctp-md-store/tests)。CtpBar 能往返不代表所有投影的 Parquet 后端或目标历史源覆盖已经验证。 |
| 原生行情与性能 | 实际多品种、交易阶段、跨日及稀疏样本；独立边界和最终统计；部署负载与尾延迟 | [原始样本索引](history.md)。无输入或无独立基准即标延期；Debug 不与 Release 吞吐对比。 |

## Recorder 合约版本回归（2026-12-24）

锁定 Nautilus 0.71.0 的 Catalog 范围查询在精确时刻无版本时保留此前最新定义。Recorder 写入只允许精确 `InstrumentId + ts_init` 匹配参与幂等与冲突判定；此前回退版本不能阻止新快照。真实临时 Parquet Catalog 的五项回归覆盖：

- 首次与再次独立录制，未变市场属性仍保留新时点，属性变化保留新版本，历史 as-of 读取不变；
- 已保存的同时间戳冲突、外部 Catalog 多条同时间戳冲突；
- 同批相同版本幂等，同批冲突在任何写入前拒绝。

源码提交 [`b36768c4`](https://github.com/ligl/nautilus_ctp/commit/b36768c48ac2b4efbd4afcd1c243a696c3634cd5)，Linux x86-64 / Rust 1.100.1，`cargo test --locked --offline --no-default-features --features md-store --lib`：33 项通过、0 失败、0 忽略。该提交两套 SDK 库回归各 536 通过、21 忽略，新增 Recorder 高精度回归 5/5；均不连接柜台，也不验证新的实际行情覆盖。详见[总检查点](trader-checkpoint.md#最近离线专项回归2026-12-24)。

## SDK 无关计划窗口与历史消费（2026-12-24）

源码提交 [`9aacd66b`](https://github.com/ligl/nautilus_ctp/commit/9aacd66bdba394198ebbb099cf4c7b99e7fdecbf) 将生产日历的 Bar 计划提取为不依赖 SDK 的公共历史入口。回归覆盖同一业务日的分钟和日线计划、夜盘与交易间隔；CTP/OpenCTP 各 531 项库测试通过、21 项原定忽略。下游 Capitus 用实际临时 Parquet 的 1m / 1d CtpBar 验证窗口、数据可见性、OI 及 SQLite v2 输出；这不是完整交易日的真实市场采集证明。

无 SDK 读取与计划窗口的契约、客户端 `StoreHistory` 的区别及容量边界见[存储设计](../design/ctp-md-store.md#无-sdk-历史读取与计划窗口)，下游验证对应提交见[总检查点](trader-checkpoint.md#最近离线专项回归2026-12-24)。

## CtpBar 离线实施与验收

- 同一窗口分别验证标准 `Bar` 的 OHLCV 及 `CtpBar` 的持仓量。合法零不是缺数；末条已接纳观察缺有效持仓量时，不能伪造扩展 Bar。标准订阅和自定义订阅共享底层订阅，但 Cache 与消费主题不同。
- `md-store` 持久化已收线的 CtpBar。标准 `request_bars` 从同一 Parquet 分区读取 OHLCV 和时间列；自定义请求返回含 OI 的完整 CtpBar。按 `ts_event` 选窗口、按 `ts_init` 过滤尚未可见的数据。验证部分窗口、数量不足、预热与第一根实时 Bar 的接缝、Live/Backtest 的一致性。单独 JSON 编解码测试不代表生产仍有 JSON 历史回退。
- 上游 0.71.0 的两套 SDK 定向实测已验证内置 EMA 在历史预热与实时接缝上的等价性，**CB09/CB16 当时的指标阻塞已解除**。下方双合约试验覆盖 CB14 的并发正确性，不等于真实负载验收。[EMA 记录](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1286-L1292) · [Catalog 双 SDK 实测](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1554-L1562)
- 原生 RB 新样本已有 90 根分钟 Bar 对照；固定旧 50 行 oracle 缺原始采集，完整产品/阶段、直接日线 OI、全日覆盖和日线最终性仍不能外推。历史 A/B/Soak 使用明确版本和输入；市场范围及交易部署仍按[上线清单](production-readiness.md)验证。[旧输入与判据](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/data-acceptance.md#L657-L681)

### CtpBar 双合约行情与历史请求并发（2026-12-18）

当时两套 SDK 各 1 案：五个并行请求，四个成功、一个越界失败；两个合约各收一对同源标准/扩展实时 Bar，量分别 2、4 手，OI 为 1002、2002。真实 LiveNode 使用本地 SDK 夹具，收盘时核对请求 ID、顺序和 Cache。该短场景耗时包含夹具等待，不是生产延迟。[原始记录和命令](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/data-acceptance.md#L789-L802)

`bc473ee` 这次全量双 SDK 云端复跑该夹具因环境拒绝创建 Unix 数据报套接字（`EPERM`）在准备阶段退出 1，不能确认本次历史并发行为。其他 Data Regression 27/27 和 MD Recovery 11/11 通过。[当次全量回归](trader-checkpoint.md#上次全量离线回归bc473ee)。后续库专项通过没有重验该场景。

## 外部证据：按窗口解释

### 2026-12-17 B4/B6 原生盘后与 H3 夜盘采集复核

原厂仿真环境同一份夜盘记录含六个合约、61,889 帧；业务日 20261217、自然日 20261216。采集最终因断连而失败，SC 样本未覆盖跨午夜，不能作为完整交易日的证明。[原 capture、SHA 及分层判据](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/data-acceptance.md#L504-L513)

### 2026-12-17 上期所官方日统计与 GM 夜盘实证

RB2701、RB2709 当日官方终值与所查帧各八项一致；原生 MD 的交易所字段为空，严格身份仍未证。另一个历史 Bar 样本仅取得 344/345 根计划分钟，合成 OHLCV 一致不补足缺窗。[官方原文件及 GM 对比](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/data-acceptance.md#L514-L525)

### 2026-12-17 RB 夜盘负半秒复核

原生与 GM 在明确窗口按负半秒对齐：RB2701 有 10,858 组相等、2 组仅 GM；RB2709 有 10,114 组相等、50 组字段不同、1 组仅 GM。严格匹配均未通过，不能把偏移当作全市场固定规则，也不能据此自动修补原生记录。[逐组结果和 SHA](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/data-acceptance.md#L526-L531) · [WH6 逐键与官方日期独立复核](goldminer-rb2701-20261215.md)

## 复跑入口

```bash
export CARGO_NET_OFFLINE=true
bash test.sh --full
# 独立仓库读写与历史用例，不连接柜台：
cargo test --locked --offline --manifest-path tools/ctp-md-store/Cargo.toml
cargo test --locked --offline --manifest-path tools/ctp-md-store/Cargo.toml --no-default-features --features openctp
cargo test --locked --offline --manifest-path tools/ctp-md-store/Cargo.toml --no-default-features
```

独立 crate 的普通测试不会直接运行标为 `ignored` 的真实 LiveNode + 本地 SDK 夹具用例；该项需要单独搭建并执行，不计入普通 Cargo 结果。

仅在需要性能与持续性证据时使用 `bash test.sh --full --release`。合约与输入不变的重复运行不构成新的独立市场样本。
