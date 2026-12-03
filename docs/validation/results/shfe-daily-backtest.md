# CTP-SESSION-BAR-055 完整交易日与跨日回放

验证从 2026-12-01 开始，时区 Asia/Shanghai。Nautilus 锁定 `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`。交易日语义由独立聚合候选生成，策略通过公开订阅收到标准 External Bar 和附带 TradingDay 的 CustomData。

| 验证 | 输入 | 结果 |
|---|---|---|
| 两个完整的螺纹钢交易日 | 按上期所时段构造的 20 条快照 | 两条引擎路径均得到 2 根日线，无休市柱，均在 15:00 收线。夜盘归入后续业务日，第二天按新累计量计算 |
| 跨午夜、周末和分钟、小时边界 | 009 的 6 个受控用例 | LiveNode 和 BacktestEngine 的 OHLCV、收线时间和上下文逐字段一致 |
| SimNow 第一套夜盘分钟线 | 20261201 的 rb2701 开盘 480 条、收盘 235 条实收快照 | 4 根开盘分钟线和 2 根收盘分钟线在两条引擎路径均与独立预期一致 |
| SimNow 第一套完整业务日 | 20261202 的 rb2701，从前一日晚集合竞价到次日 15:00 | 采集和墙钟 LiveNode 已启动。等待下午收盘及前置日线字段 |

螺纹钢连续交易安排包括前一交易日 21:00–23:00，以及 09:00–10:15、10:30–11:30、13:30–15:00。受控 fixture 另包含在 SimNow 观察到的 20:59 集合竞价成交快照，共覆盖两次开盘及结算日切换。[上期所交易时间](https://www.shfe.com.cn/services/calenderandholidays/tradinghours/) · [独立预期](../fixtures/shfe-daily-backtest.json)

| TradingDay | 开 | 高 | 低 | 收 | 量 | 收线 |
|---|---:|---:|---:|---:|---:|---|
| 20261201 | 100 | 107 | 98 | 104 | 45 | 12 月 1 日 15:00 |
| 20261202 | 110 | 115 | 100 | 112 | 50 | 12 月 2 日 15:00 |

两条路径从相同原始快照独立运行聚合。LiveNode 的确定性注入沿用适配器输入链路。BacktestEngine 通过公开 CustomData 输入原始快照，用引擎时钟注册收线定时器，发布 Bar 和上下文，再由公开策略和缓存校验。最后一根由无行情载荷的时钟记录推进。BacktestEngine 在同时间戳先派发行情，再执行定时器。对 `[start,end)` 规则，探针在定时器收完前一根柱后再应用同刻的输入。包含边界快照的旧用例已复跑。

完整实收验收有三项。先检查集合竞价、夜盘和日盘三个时段及其中的数据间隙。再用前置收盘快照里的 OpenPrice、HighestPrice、LowestPrice、ClosePrice 和 Volume 独立对账。最后比较墙钟 LiveNode 当天产出的日线与 BacktestEngine 回放结果，核对实际策略接收时间。墙钟探针在 15:00 后留 2 秒接收回调，这段时间不改变 Bar 的事件时间。样本按 `[start,end)` 计入。若 15:00 的终值与窗口内末笔存在差异，保留原始证据和对账差异。聚合观察到的是行情快照，实际日内极值是否完整由当天的前置字段检验。

12 月 1 日开盘和收盘实收片段之间有缺口，且全天采集启动时上午已结束。该交易日的可用证据仅计两段夜盘和采集后的日盘进度。墙钟进程已订阅外部日线，已确认行情日志在 12 月 1 日 13:30 恢复递增。采集截止 12 月 2 日 15:02，后续自动在捕获结束时运行独立对账。期间若行情前置中断，采集有重试，墙钟比较仍要求同一条在线日志覆盖整个业务日。

## 复现与证据

```bash
CARGO_TARGET_DIR="$PWD/target" cargo build --locked --offline \
  --manifest-path validation-probes/semantic-probe/Cargo.toml \
  --features session-backtest --bin session-bars
target/debug/session-bars --compare-backtest \
  docs/validation/fixtures/shfe-daily-backtest.json \
  target/validation/shfe-daily-compare target/validation/shfe-daily-compare.json
```

本轮结果在 `target/validation/session-055-shfe-003.json`、`target/validation/session-055-prior-003.json`、`target/validation/session-055-simnow-minutes-002.json`。实时日志为 `target/validation/simnow-055-full-day/wall-node.log`，收盘后同目录的 `audit/coverage.json` 记录实收覆盖和前置时点字段。复核工具见 [check-shfe-rb-day.py](../../../validation-probes/semantic-probe/scripts/check-shfe-rb-day.py)。

## 058 夜盘缺采定位与日盘补验

12 月 1 日晚，第一套 SimNow 双前置采集在连接阶段超时，20261202 夜盘没有可用实收。独立行情入口在 23:14 后复查，第一套行情前置单独连接仍超时。第二套行情前置登录、订阅均成功，收到 8 条回放快照，其 TradingDay 为 `20261130`、ActionDay 为 `20261129`，不能计入本轮。同机其他采集也没有 20261202 的夜盘快照。断点已定位到第一套的 MD 连接阶段，原因仍待服务端确认。

第一套此前留下 12 月 1 日 13:30–15:00 的 10,528 条快照。90 根分钟线经真实 LiveNode 和 BacktestEngine 对照全部通过。首根使用 11:30 的累计量 284,724 作基线，下午量净增 77,982 手。14:59:59.500 与 15:00:00 的最新价均为 3078、累计量均为 362,706。15:00 前置第一次返回有效 ClosePrice 3078，同时快照给出全天 OHLCV 为 3071 / 3082 / 3058 / 3078 / 362,706。由于当日缺连续夜盘中段及早盘，全天 Open/High/Low/Volume 仍需要完整的独立重建对账。

新一轮改用仅行情采集，直接登录并订阅 MD，无 Trader 初始化。计划覆盖 12 月 2 日 20:45 到 12 月 3 日 15:02。任一前置的同业务日、同时段行情满足时间检查后锁定来源，过期回放保留于原始采集目录。夜盘或日盘连接间隙分别记入覆盖对账，接受完整连续竞价时段后才比较日线。08:59 按上期所现行日盘集合竞价时段纳入，并单独报告有无快照。[上期所交易时间](https://www.shfe.com.cn/services/calenderandholidays/tradinghours/)

机器证据为 `target/validation/simnow-058-afternoon-result.json`，MD-only 两套复查在 `target/validation/simnow-058-md-first-smoke.log`、`target/validation/simnow-058-md-second-smoke.log`。下一轮日志为 `target/validation/simnow-058-rb2701-20261203.log`，完成后由采集脚本触发覆盖、前置字段及墙钟实时／回测三方核对。[采集及复核脚本](../../../validation-probes/semantic-probe/scripts/run-simnow-rb-day.py)

## 059 当前交易日行情恢复

12 月 2 日晚，第一套 SimNow 的 MD-only 登录及订阅成功。首条实收为自然日 20261202 的 22:13:24.500，TradingDay 为 20261203。原定 20:45 的任务实际晚于开盘才启动，墙钟日线因此拒绝启动。现有日志无法确定调度延迟的原因。该交易日已经缺失晚间集合竞价和夜盘开头，后续采集保留为分时证据。

22:14–22:25 的 1,226 条实收快照生成 11 根完整分钟线。LiveNode 与 BacktestEngine 的 OHLCV、收线和 TradingDay 均匹配。结果见 `target/validation/simnow-059-night-replay-final/comparison.json`，原采集继续写入 `target/validation/simnow-058-rb2701-20261203/events.jsonl`。

其中 22:24–22:25 的 106 条快照从正在写入的日志进入墙钟 LiveNode，期初累计量从紧邻窗口的同交易日快照取得。策略于 22:25:02.044 收到事件时间为 22:25:00 的分钟线，OHLCV 为 3079 / 3080 / 3079 / 3080 / 760，与 BacktestEngine 及独立算例一致。采集日志留给 SDK 回调的 2 秒缓冲包含在实测延迟内。结果见 `target/validation/simnow-059-current-wall/`，复现入口为 [check-simnow-minutes.py](../../../validation-probes/semantic-probe/scripts/check-simnow-minutes.py)。受控跨日及断线缺口回归同样通过。

另已登记 20261204 交易日的采集，从 12 月 3 日 20:45 开始。新采集程序会记录实际启动时间。若已错过集合竞价，直接标记为补充采集并保留覆盖数据。调度日志在 `target/validation/simnow-059-rb2701-20261204.log`。
