# Data 模块独立验收计划

状态：2026-12-07，用户明确要求暂停 Trader/Execution 功能验证。P4/P5 不推进。本计划覆盖 DataClient、原生 MD、Calendar、Replay、Nautilus 数据消费及数据性能；已存在的只读合约定义记录作为输入，不启动 Trader 前置，不验证资金/报单/撤单/持仓/对账。不修改 Nautilus Core。

基线：b9b24e8 用户报告 Rust 测试通过，固定 RB2701 1m Default/Hybrid 50/50、Zero 40/50。详见 [§52](../design/ctp-bar-publication-refactoring.md#52-bounded-implementation-review-disposition)。同一 oracle 的重复运行不是独立市场证据。

[CtpBar 验收](#ctpbar-离线实施与验收) 记录 CB00–CB16 的离线实测、覆盖缺口和本机复跑命令。

## 验收矩阵

| ID | 范围 | 必须验证 | 证据/入口 | 状态 |
| --- | --- | --- | --- | --- |
| D01 | 配置、合约、Calendar | 身份/实际交易所、tick size、有效期、交易日/自然日、夜盘和未知覆盖、SDK family | data:: 单测、calendar 独立测试、后续原生 MD | 待新基线 |
| D02 | MD 生命周期 | 登录、订退订、同合约多消费者、代次、确认、断线/重连、关闭、错误/队列溢出 | data::、egress、原生独立 MD 探针 | 部分合成，原生待验 |
| D03 | CtpTick | 原始字段、无损可用精度、NaN/sentinel 契约、source/receipt、过滤失败的原始观察 | 单测 + 真正消费者 + 记录回读 | 待验 |
| D04 | Quote/Book | 双边/单边/空/锁板、无虚构价格、深度截断、delta 应用与全快照一致、重建 | data::、market-consumers、后续生产 Replay 与 Live 的 Core 消费 | 部分合成 |
| D05 | TradeTick | 可信累计正差、基线/重连、NoAggressor、LastPrice 采样、非逐笔与 Core LAST 语义 | data::、market-consumers、原生快照独立对账 | 部分合成 |
| D06 | Bar | 窗口、OHLCV、成交量、竞价、跨阶段、稀疏、高周期、日周、截止、已退休不可变 | data::、market-replay、固定原生 RB oracle、独立实收 | RB 1m 已报告通过；其余待验 |
| D07 | 端到端 | 标准订阅 -> 生产投影 -> DataEngine/Cache -> DataActor/Strategy，输入/输出/Cache 与实际消费一致 | market-replay 合成/实收已有 Bar 路径，扩展所有投影及 Live MD-only | 待扩展 |
| D08 | Replay | receipt 顺序、timer、相等边界、重置/断续、同源输入一致、无未来观察 | data::、实际生产回放、独立重放记录 | 待完整验收 |
| D09 | 持久化 | CtpTick、标准 Bar 等目标类型序列化/反序列化、时间与精度不丢失、可重复回放 | 独立 data-only roundtrip；不涉及订单持久化 | 待验 |
| D10 | 性能 | 延迟分布、吞吐、内存、分配、队列高水位、压力故障及稳定性 | release 共享热路径基准、Calendar 基准；后续原生和 Core 端到端负载 | 待测 |
| D11 | 实际市场 | 原厂 SimNow、OpenCTP/TTS 区分；按支持范围实收，跨产品/周期和低活跃；真实生产仅授权只读 MD | 原生 MD + 独立 oracle | 待收集 |

测试分为领域不变量、合成故障注入、独立 Core 语义探针、生产 Replay、原生 Live MD、性能与长时运行。合成输入不能替代实收。market-consumers 的 Core 反例不是 Adapter 的实际端到端通过证据。固定 50 根只覆盖指定 RB2701 分钟切片。数据投影中的 LastPrice 与累计差不等于逐笔成交；Bar 也不能保证交换所真实逐笔 OHLCV。禁止为匹配历史厂商结果而扭曲原生输入。

## 第一轮：收集可重复的本地基线

```bash
bash tests/regression/run-data-validation.sh \
  target/test-environment-state/simnow/run-1795876578845917616-25/events.jsonl
```

脚本只运行 data:: 过滤的 Rust 单测、Calendar、market-consumers、market-replay 合成、研究脚本单测、release 热路径与 Calendar 基准，以及可选已有合约记录的固定原生回放。独立包均使用已锁定依赖，原生固定回放沿用既有脚本（其内部 Cargo 调用未带 --locked；锁文件变动将使 source-integrity 检查失败）。不运行 D1 全量账户/执行测试，不调用在线交易接口。原始输入文件相对仓库根目录，证据目录含 HEAD、环境、逐命令日志、退出状态及 SHA256SUMS；保留 deferred，不将未运行标记通过。

新增 release 微基准覆盖 raw、quote+depth+deltas+trade、五个 Bar 周期、全部投影四种订阅负载。预生成一小时 3600 帧整秒合成行情，固定价、逐帧正量、五档盘口变化，首个空撮合基线，验证输出计数与各周期数量守恒，执行一次 warm-up 和三次测量，输出 frames/s、单帧服务时间 p50/p95/p99/max。测量包含共享 ActiveMarket 投影、deadline 检查/收线和轻量计数 sink，以及 per-frame Instant 计时开销；不包含 SDK、回调复制、队列、Egress、DataEngine、实际网络延迟或进程内存，不作为实盘 SLA 或峰值性能证明。不设无依据的绝对性能阈值。下一阶段根据本地测量完善多合约负载、稀疏/活跃/突发分布和真实 MD->Core 路径测量。

## 关闭条件

各验收项须具备明确领域契约、独立期望值、可复核输入/输出、可追溯代码版本、异常反例及实际执行证据。未得到证据的能力维持待验，不因现有局部测试通过而扩大生产支持范围。性能基线必须区分 source clock、receipt clock、monotonic service time、queue wait、publication latency，不能将虚拟时间或跨时钟偏差当作测量结果。Trader/Execution 后续工作待用户另行决定。


## 第一轮实测基线（用户报告，3888aed）

证据目录 target/validation/data-validation.WI4IyT：12 项实际执行 exit=0，四项 DEFERRED（live-md-core、native-multi-product-periods、native-faults-and-latency、storage-roundtrip）。原生固定 1m 对账 Default/Hybrid 50/50、Zero 40/50。以下取 round 1–3 各指标的中位数（不合并原始延迟样本），max 为正式三轮最大值：

| Profile | frames/s | P50 ns | P95 ns | P99 ns | max ns |
| --- | ---: | ---: | ---: | ---: | ---: |
| raw | 687868 | 1297 | 1360 | 2751 | 13681 |
| quote-book-trade | 193232 | 5051 | 5158 | 7150 | 34262 |
| bars-5-periods | 492925 | 1853 | 1914 | 3576 | 14743 |
| all-projections | 155669 | 6235 | 6587 | 9625 | 30581 |

全投影吞吐范围 146960–155706 frames/s；第二轮 P95/P99 11947/14286ns，显示短轮次尾延迟波动。四种负载输出断言均通过。每轮仅 3600 帧，非持续负载或 SDK/Core 延迟；Raw profile 并非无校验空路径；不同组合差值不等于单一投影成本。尚未收到 environment.txt 和 SHA256SUMS，不声称独立验证机器配置或证据完整性。

Calendar 比较（direct/binary，ns/query，sequential/random/alternating products）：

| 规模 | 编译 ms | sequential | random | alternating |
| --- | ---: | --- | --- | --- |
| 1y/20 | 1.058 | 60/92 | 59/85 | 69/96 |
| 5y/50 | 4.913 | 48/89 | 61/114 | 74/175 |
| 10y/100 | 16.277 | 47/95 | 65/142 | 85/249 |
| 30y/100 | 51.741 | 47/108 | 73/214 | 126/426 |

查询结果已逐项对比独立预验证二分索引，现有 direct 查询在本机样本上全部更快，保留结构，不做猜测式优化。D10 共享投影与 Calendar 初步基线通过；内存、分配、长时、多合约、原生队列及 Core 延迟仍待验证。

## 第二轮：六种行情类型的生产 Replay 消费

新增独立 market-replay all-projections 子命令，沿用锁定 Nautilus BacktestEngine、CtpReplayDriver、CtpReplayDataClient、DataEngine、真实 DataActor 订阅接口与 Cache；不连接原生 Trader/MD。设置 Core book-derived quotes 为 false，避免把合成报价混入 Adapter QuoteTick oracle，启用 sequence validation；由 delta subscription 管理 Cache book，depth 独立消费。六帧固定输入：空撮合基线、四次单手正差、最后零差；正常五档、单边、正量非法价格 sentinel、恢复、无变化。source/receipt 相差100ms。独立期望 raw=6、quote=4、trade=4、depth=5、delta batches=4、5m bar=1/4手；验证完整 raw 字段、quote/trade/深度字段和时间、delta reset/F_LAST、独立 L2 重建及 managed Cache book top、LAST 与 Bar、诊断。坏盘口不应影响正量 TradeTick 与 Bar。实际 Rust/probe 执行待本地验证；若失败须分析真实 Core 或 Adapter 契约，不能放宽 oracle 以迁就结果。此场景仍是合成而非原生 Live 验收。

```bash
cargo run --locked --manifest-path tools/market-replay/Cargo.toml -- all-projections
```

集中脚本新增该命令。保持原固定 Bar replay 的入口及行为不变。本轮只加探针与文档，不修改生产算法。


## 第二轮实测结果及第三轮（多合约、共享订阅）

用户报告 8b2c4b6 all-projections 通过：真实 DataActor 订阅六类行情，PASS raw=6 quotes=4 trades=4 depth=5 delta_batches=4 bars=1 volume=4。独立盘口重建、字段/时间与 Cache 断言通过。原日志 on_stop 未覆盖警告，Dispose 发出退订命令；此并非持续运行中共享订阅退订验证。BacktestEngine 自带模拟 Trader/Execution 生命周期，总订单/持仓均为零，未使用 CTP Trader。

第三轮新增 multi-load N（1–24 个合成 RB 身份；非实际同时上市清单），一小时 3600 个整秒正差及空撮合基线，同一时刻 N 个合约共享 receipt（源时间+100ms），每个合约独立价格、增量、五档大小变化。真实 BacktestEngine / DataEngine / CtpReplayDriver / Adapter / Actor / Cache，所有投影和 1/5/15/30/60m；每帧字段、时间、数量、逐周期 OHLCV、独立诊断及末尾 Cache 检查。主 Actor 只保留每合约计数和失败证据；第二 Actor 同时订阅首合约 TradeTick、1m Bar，09:30:00.250 主动退订，预期 1801 trades、30 bars、退订后无事件且主 Actor 完整接收，不应重复生成数据或重定基。输入预生成并一次性装入 BacktestEngine，计时仅 engine.run（含启动/停止、虚拟时钟、Core 和 oracle sink），bypass_logging=true；非真实 SDK/队列吞吐、非端到端实时延迟或稳态内存验证。默认集中脚本运行 12 合约（43212 frames，948 Bars）；可分别运行 1/12/24 观察规模变化。待本地编译和执行，不修改生产算法或 Trader。

```bash
cargo run --locked --release --manifest-path tools/market-replay/Cargo.toml -- multi-load 12
```


## 第三轮实测及第四轮（持续状态与内存）

用户报告 72aea47 multi-load 12 成功：43212 frames、948 Bars、shared_trades=1801、shared_bars=30、elapsed_ns=671716668、64331 frames/s。60 个 BarSeries、六类投影、主 Actor 完整接收、第二 Actor 主动退订，独立逐帧/逐窗、Cache 与诊断断言通过。单次 release run 含 BacktestEngine/Core、计时/断言/初始化与停止；与单合约微基准不同，不归因差值于 Core，不宣称原生容量或实时延迟。

第四轮新增 ignored release streaming soak：12 合成合约持续保留同一 ActiveMarket/订阅实例，20 个合成工作日（非真实交易日历），每天 1h 连续阶段和零撮合基线，864240 Snapshot，五个 Bar 周期、全部投影；不预载输入、不累积输出、不含 Core Cache。逐日校验输出数量、各合约独立成交价及增量、OHLCV、五周期累计诊断，检查订阅准入表固定10项、60 个 BarSeries、及时输入下 pending 窗口数每系列不超过2、每日截止全部清空、同一负载下 VecDeque 总容量不超过首日（当前断言等于首日）。每个 checkpoint 报告 /proc/self/status 的 VmRSS/VmHWM（KiB, Option；非 Linux 可缺失）、pending capacity、累计帧数和运行耗时；RSS 包含 allocator 保留、测试进程等，只是辅助证据，不以任意 RSS 阈值判定泄漏，不等价于活跃堆分配统计或长期实盘 SLA。输入按帧生成，计时包含输入构造和 oracle；下一阶段独立分配/原生/队列与 Core 长时测试仍开放。新增测试专用 storage accessor；没有生产逻辑变更。待本地验证。

```bash
cargo test --locked --release --lib 'data::tests::soak_data_projection_state' -- --ignored --nocapture --test-threads=1
```


### MD 多前置专项验收（待执行）

- 配置与选择：空/重复/非法地址拒绝，TD 多地址拒绝；初始 A 失败转 B，成功保持 B，全部失败有限扫轮；本地错误不轮转，fatal 停止。执行 config 与 data 单元测试。
- Native 生命周期：在同一逻辑服务使用两个有效 MD 前置及一个确定不可达端点，分别验证原厂 CTP 和 OpenCTP；受控切断活动连接，确认先释放再连接、逻辑 endpoint 不变、订阅恢复、无主动 failback；模拟连续快速断线、全部不可用、关闭/取消、Release 未确认。不得混用柜台环境。单元测试不是 native 验收证据。
- 连续性：断线前后核查 Quote/Trade/Book/Bar，缺口不补造，累计量重定基、Book Clear 重建、已发布 Bar 不重开，动态订阅仍正确。既有 replay/soak 回归、新增 `soak_data_subscription_lifecycle`（合成会话边界与消费者反复变更）加真实切换证据。
- 性能：同机器、同 release profile、同输入、多次对照 P1 基线 `ec241be` 与实施版本。覆盖 raw、quote/book/trade、bar 和 all-projections 及长期内存有界；不得以日志统计替代性能测量。源码约束：逐行情不新增时钟、分配、锁、原子操作、统计更新、日志或消息复制。无可测量退化方可接受 P4。
- 基础观测：INFO 下核对前置索引、attempt/成功/失败、bootstrap、front_wait/login_wait、uptime/release/recovery 时长；WARN 下故障仍可诊断。首个有效行情受交易时段与品种活跃度影响，不用作网络故障判据。Source Age、分位数及动态排名留待非侵入式消费者/离线研究。


Native MD failover 入口（仅行情，Trader 仅用于合约定义查询）：

```bash
cargo build --locked --example node_data_tester --no-default-features --features openctp
python3 tests/regression/tts-front-faults.py md-failover-startup target/md-failover-tts-startup.log --environment tts
python3 tests/regression/tts-front-faults.py md-failover-runtime target/md-failover-tts-runtime.log --environment tts

cargo build --locked --example node_data_tester
python3 tests/regression/tts-front-faults.py md-failover-startup target/md-failover-simnow-startup.log --environment simnow
python3 tests/regression/tts-front-faults.py md-failover-runtime target/md-failover-simnow-runtime.log --environment simnow
```

默认使用两个独立本地 TCP relay 连接同一测试柜台；显式提供 `--backup-md-front` 才测试另一个经核对属于同一逻辑服务的实际远端地址。启动场景主 relay 绑定但不监听，另有 `md-failover-login-timeout` 场景，主 relay 接受 TCP 但不返回协议响应，验证登录超时切换；运行场景等待主路 raw/quote/book 后切断；备用登录、订阅及数据恢复后重新启用主 relay，观察无主动 failback、正常关闭及 Release 证据。测试需要有可用行情及本地测试凭据，使用独立日志和成功 JSON 证据，不记录网络负载或凭据；同上游 relay 仅证明 SDK/Adapter 路径切换，不证明真实双远端冗余。TTS 历史测试不作实时 Bar 验收；交易增量、Bar 及完整盘口重建仍需独立实际样本或合成证据。若服务窗口/行情不满足，保留日志，不认定通过。


2026-12-08 TTS 6.7.11 首轮证据（`fb5e956`，用户本地）：启动不可达场景通过；运行期切断主 relay 后，Native 回调 reason=0，Release 250ms，原分类 RetryCurrent 导致 4 次登录响应超时且备用前置从未尝试。本次修订将 OpenCTP reason=0 与 Bootstrap 超时纳入 TryNextFront，明确登录拒绝及 Native Release 安全门禁不变。修订后需重新执行三个场景；不将首轮运行期失败标为通过。


### 2026-12-08 补充验收

用户报告 `cbd0185` OpenCTP TTS 6.7.11：runtime PASS（34 Quote、2 subscription ACK、主备均确认 Release）、login-timeout PASS（24 Quote、1 ACK、备用 Release）；同上游双 relay。首轮 startup PASS 在 `fb5e956`，仍需同版补跑。SimNow 7×24 配置 40011/40001，TCP 均 Connection refused，独立 MD-only 探针 connect timeout；原厂验收 BLOCKED，非实现 FAIL，不变更现有配置。

新增全前置故障场景：
- `md-failover-all-down-startup`：两个本地地址绑定但不监听，初始扫轮恰好两次尝试、两次失败，无行情/订阅，节点应拒绝启动（被测进程 exit=1 是预期，验收器 exit=0）。
- `md-failover-all-down-recover`：主路正常，备用静默；切断主路后 B、A 均登录超时，收到完整失败扫轮证据后恢复 B；要求扫轮之间至少 1s、成功恢复、无主动切回、正常关闭。观察建议 `--observe-secs 100`。仅网络路径及有限扫轮验证，不是长期泄漏证明。
- 后续还需持续不可用期间关闭/取消与多轮 Native 资源验收；不以本场景推导这些结论。

A/B：`python3 tests/regression/data-projection-ab.py`，默认基线 ec241be、候选 HEAD、6 个配对交替执行。同一机、同锁文件/feature/release、同 benchmark 主体；隔离工作树与单独保存编译完成的测试二进制，原始逐轮日志、配对变化及 Soak 记录写入 target/validation；无 SDK 联机。默认不设任意允许退化阈值，人工审查 paired median/range 及重复性；不以脚本 exit=0 等价无退化证明。比较范围为共享行情投影，不包含 SDK callback/队列/Egress/Core。支持 `--cpu`（Linux taskset）固定同一逻辑核，默认不改变用户 CPU affinity。未实际运行前不得标为通过。


2026-12-08 用户实测 `44034a8`：A/B 6 对、两个 Soak 均完成；paired regression 中位数（吞吐/P50/P95/P99, %）raw -2.29/-1.63/-10.89/-2.84；quote-book-trade +0.12/-0.67/+1.00/+2.07；bars +2.76/+1.55/+5.89/+71.25；all +1.76/-0.66/+9.52/+9.45。Bars P99 配对范围 -6.24% 至 +176.60%，性能门禁保持 OPEN，固定同一逻辑 CPU 复测；不可据此断言性能退化原因。原报告目录 data-projection-ab.xgwhps0m（用户本机）。all-down-startup PASS：两次尝试两次失败，零订阅/报价，child_exit=1，25.562s；all-down-recover 到达最终 verifier，ANSI SGR 包裹 ISO 时间戳导致 ValueError，修复解析后可离线检查原日志，完整验收仍需有效结果。原始日志不改写。


### Shutdown 专项与性能复验（2026-12-08）

用户报告 CPU4 固定、12 对 A/B（ec241be/44034a8）：paired regression 中位数（吞吐/P50/P95/P99，%）raw -0.83/-0.57/-12.14/+4.71；quote-book-trade -0.48/+0.31/-3.00/+1.48；bars +0.17/-0.33/-2.89/+5.68；all +1.42/+0.50/+9.27/-2.67。Bars P99 初次 +71.25% 未复现；源码差异未发现新增投影热路径操作。共享投影阶段性能接受，保留 all P95 信号及 SMT/测量噪声限制，不外推至原生链路。原报告 data-projection-ab.o9h46_w_，用户本机。全前置失效恢复在线断言后，修正 ANSI 解析并离线验收通过：4 attempt、2 ACK、9 quote、完整扫轮间隔 2.165594s。

Shutdown 修正：MD worker 取消等待 bootstrap 后，NativeFront Drop 启动 Release worker，TaskGroup join 不等于 native cleanup。MD drain 在关闭 admission、完成 task join 及 egress 注销后，以 NativeFrontSlot 的 Release 完成通知有界等待（2s），而非立即失败；超时仍报 NativeReleaseError::Unconfirmed，绝不强制解锁。原子状态仍为权威，通知只用于冷路径；Release、SPI/API/flow 销毁后才能释放 slot。TD 仍使用既有 shutdown 契约。补充事件驱动的合成 native owner cancellation 和超时锁定测试；原生 Release 超时/异常不能假装成功。

新增 Linux/Unix 只读 probe：
- md-failover-shutdown-backoff：进入 reconnect backoff 的日志触发 SIGUSR1，经测试例程 LiveNodeHandle.stop 正常关闭，不开始备用尝试。
- md-failover-shutdown-connect：主路失效，备用 relay 接受 TCP 但不返回协议响应，accept 事件触发 SIGUSR1；不得等待完整登录 deadline，不得继续连接其他前置或发布恢复状态；必须观察 task join 后 native shutdown confirmed、正常退出。信号只在示例显式启用，不修改 Adapter 信号处理。
- 以上为单次生命周期测试，不证明长时间多次 Native 释放无资源增长；仍需重复切换与真实投影恢复。SimNow 保持 BLOCKED，未改柜台配置。


### Native Session Soak（2026-12-08）

用户报告 `dfc3c38`：Python 8 项通过；OpenCTP backoff Shutdown PASS（3.071s、备用 TCP=0）；connect Shutdown PASS（4.09s、备用 TCP=1、forwarded=0）；两者 native_shutdown_confirmed=true，child_exit=0。Rust 全套执行数量未由所贴末尾摘要独立核实。

新增同一 LiveNode 反复故障切换的 Linux probe：`md-failover-soak`，默认 12 次切断（13 个 MD Session），使用实际 login/recovered/ACK 和 raw/quote/depth 消费证据触发下一次切断。旧路只在 native release 确认后恢复可用，新一代必须严格 A/B 交替；检查完整 lifecycle、逻辑 socket 状态、ACK、Quote 水位、独立 relay 转发计数及正常 Shutdown。在每代健康检查点记录 /proc/PID/status Threads/VmRSS/VmHWM 和 /proc/PID/fd 数量、socket fd、独立 TMPDIR 中 MD flow dirs；每代恰有一个不同目录，正常退出后不得留有 MD flow dir。采样非原子且可能与 SDK 线程清理交错，RSS 包含 allocator/日志/Core 等，不以任意阈值判断泄漏；线程/FD/RSS 趋势需审查。仅真实 SDK 双 relay 路径、单合约，不证明旧 SPI 回调逐条隔离或真实双柜台冗余。TTS 稀疏行情可能无法完成指定代数，应保存证据而非放宽断言。无生产代码改动。

```bash
cargo build --locked --example node_data_tester --no-default-features --features openctp
python3 tests/regression/tts-front-faults.py md-failover-soak target/md-failover-tts-soak.log --environment tts --cycles 12 --observe-secs 600
```

待本地执行。短次通过后再提高代数；不将测试进程正常退出等价于所有资源无泄漏。MD-only instrument bootstrap 解耦及 Native 完整投影恢复仍开放。

补充 Soak oracle：每一已确认 generation 在 Release 前必须恰有一个有效订阅 ACK；每代检查点记录累计 ACK 和实际 strategy quote_event_ns，要求较上一代切断前观察到的 Quote 水位严格推进，并核对检查点时间戳确实存在于策略输出。避免仅总计 ACK 或重复旧 Quote 导致假阳性。保留初始/终止 socket 通知可在策略生命周期外的契约；并发日志仍不是逐帧代际证明。无生产变更。


2026-12-08 TTS Soak（110c9e7，用户本地）第0代通过，Front0 Release 251ms，Front1 bootstrap 93ms，recovery 1494ms、ACK 及 raw/quote/book 均恢复，600s 后正常关闭；两代收到完全相同的 event_ns=1796614200500000000、volume=116443、last=3076 历史快照，严格源时间推进 gate 未满足。修订 Soak：保持 Quote source watermark 非递减，源时间推进次数独立观测；示例 opt-in 输出已有 ts_init；以当前 relay 建立转发连接前本机 realtime 为下界，结合前代 receipt、exact lifecycle/ACK/forwarded 数量，要求三个投影同 (ts_event, ts_init) 且 receipt 跨代严格递增。避免旧日志尾部或不同快照拼成检查点。先收集 receipt，再校验 lifecycle/ACK，避免日志与 stdout 到达顺序差异。测试假定同一主机 realtime 无回拨；不证明行情新鲜度，不改生产逻辑。原始失败日志保留，新文件重跑。


### Native Session Soak 实测及 MD-only bootstrap

用户报告修订后 OpenCTP 12 cuts / 13 generations 全部完成，246.352s 至末代健康检查点。ACK 13、源时间相等2次/推进10次、严格跨代 receipt、raw/quote/book 同源快照；A/B 转发7/6，最终正常 Shutdown、flow dirs 清理通过。健康采样 threads=12、fds=17、socket_fds=5 全部不变；RSS/HWM 47468→48128 KiB（+660 KiB），前6次+608、后6次+52。未见明显持续资源累积，阶段接受，不等于长期泄漏证明。用户报告 Python 10项通过。

新增示例 `CTP_TEST_INSTRUMENT_CAPTURE` / failover & soak `--instrument-capture PATH`。从原生 Trader instrument JSONL 读取所需完整定义，核对合约/交易所、请求 ID/连接、唯一成功终止回报、字段和 receipt；使用既有 parse_future 转换。在 LiveNode build 后、run 前通过锁定 Nautilus DataEngine typed endpoint 发布 InstrumentAny，由 Core 管理 Cache；DataClient instrument_query=None，缓存缺失失败而非查询回退。显式禁止结合 execution 账户；不要求 Trader library/front 或在线 Trader 登录；原模式不变。记录 capture SHA256。此为测试端元数据输入，不新增生产配置/Cache 写权限，不证明历史定义当前仍有效；操作员须选择真实、适用合约及同一逻辑服务的查询记录。待本地编译验证及原始 SDK 测试。SimNow 网络可用性独立。


### Instrument Provider 架构门禁

Data 模块最终验收暂停于合约定义来源与职责重构，见 [CTP Instrument Provider 设计审查](../design/ctp-instrument-provider-design.md)。已有 Native/Data/性能证据保留于原 commit；待重构后进行 metadata bootstrap 与 Data 回归。MD-only 录制入口仍待本地验证；SimNow 保持独立 BLOCKED。不得将尚未实现的 Provider 或全量查询标为通过。


I1 `c0beb35` 用户报告 test ok（此前要求两 SDK feature 回归）。I2 新增独立 Provider fixture 生命周期工具，待本地执行，参见 [Provider 设计](../design/ctp-instrument-provider-design.md)。

I2 4389e4e 用户报告双 feature fixture PASS，header provenance 待 SHA256 复核。查询 Session 不订阅私有/公共流的新候选须重新执行 fixture 和真实 TTS；原厂在线 SimNow 仍 BLOCKED。

I2 b465422 双 feature fixture PASS、TTS online query-only bootstrap + MD runtime failover PASS；原厂在线仍 BLOCKED。I3 新增 ignored 全量 discovery 研究入口，生产 load_all 不变，待真实 TTS 统计。


I3 60418b1 双feature discovery fixture PASS，TTS正式load_all PASS（880期货/23.252s/initialized=true）。I4新增混合Cache发布前一致性测试及双feature Provider/Trader/capture回归命令；MD-only真实TTS及Data全量回归待执行。原厂在线仍BLOCKED。


### MD 恢复联合验收（2026-12-08，用户报告与待执行项）

已报告：原厂 CTP / OpenCTP 真实 SDK MD-only failover、12 次连续切换及有限资源检查；原厂 CTP ABI login-timeout fixture `ca7af98` PASS；`1cecf8b` 双 SDK 回归报告通过（30s reset 边界为确定性测试）；`e8794ba` 稀疏 Bar 恢复完整回归报告通过；`422742a` 跨市场边界及 1/5/15m、1D 独立退休测试报告通过。`c63f1b6` 原厂 CTP ABI Native Projection Fixture PASS：raw [100,105,110,108,130,133,138,138]、quotes/depth=6、trade sizes [5,5,3,5]，20 手断线增量未投影。binary SHA256 f687fbeaeb223f84a65f0f0c271269f17ae88576e3e20eecfd7f9afb73973c39，fixture SHA256 46b88125dbf3941377a2b502eebc7f2608b90ef71015d50179a63387833634e3，log SHA256 2a48cc5269862bd3152f6035e3027bfe0d0505ee5199b4ccecdde60bedbfca6a。以上为用户提供的结果，未独立重验原始日志。

本轮新增 delta-managed Cache 对照、独立 L2 重建、首代及每次恢复 Clear/Snapshot、F_LAST 与精确盘口 oracle；新增实时墙钟 Native Fixture，使用临时合成 SHFE 日历（两分钟连续阶段，非真实交易所时段），不绕过 Live Bar 订阅契约。空撮合基线、断线前真实投影、旧源时间、20 手缺口、稀疏恢复、新分钟 2 手、1/5/15m/1D 订阅，预期只发布一根 1m；恢复后超过 30s 再断线，要求两次 backoff 均在 1000–1250ms，证明已累积状态实际 reset。第三代只发送同交易日的非交易阶段快照，确认恢复与退出。所有新增 Native 场景尚待双 ABI 本地执行，不视为通过；测试合成日历不覆盖真实市场时段、源端独立前置、真实 SDK 丢包或全量生产验收。D09 storage roundtrip、实际多产品/周期独立实收、真实独立 MD 前置、native latency 与性能 A/B 仍保留未关闭项；不开展 Trader/Execution 验证。

统一入口（无账户、无网络前置）：

```bash
bash tests/regression/run-md-recovery-validation.sh "$HEADERS_CTP" "$HEADERS_OPENCTP"
```


### 双 ABI 恢复实测与收尾验收批次

用户报告 `1f0d947`，证据目录 `target/validation/md-recovery.COJaTn`：11/11 EXIT_0，包含 verifier、CTP/OpenCTP 完整单测、example build、login-timeout、projection-recovery、live-recovery。受控双 ABI 六类数据、managed book、真实墙钟合成日历 Bar 与 backoff reset 验收通过；未独立复核完整日志或文件哈希，不扩大为真实交易所/独立上游验收。

本轮收尾入口复用已有 data-only 回归和 paired A/B 工具；候选和 `ec241be` 的 Cargo.toml/Cargo.lock 及 benchmark 函数相同，A/B 仍需实际测量与审查，不设任意绝对性能门槛。新增 storage-write/storage-read 两个独立进程：生产 Replay 的六类输出写入实际 JSON 文件，CtpTick 使用 Nautilus CustomData envelope 及注册表，标准类型用官方 serde；reader 以存储 raw 重新运行相同生产路径并复核独立黄金和完整序列化字段。额外 raw-only 记录验证有限 sentinel、缺失源时间、相邻 binary64 和 signed zero。此为文件/codec/replay 验收，不是 Parquet catalog、Redis、数据库事务或聚合运行态 crash recovery；不引入新存储后端。现有旧 session-bar persistence probe 不作为当前 CtpTick 能力证明。

Live fixture 可选 Strategy callback delivery 观测：source event、Adapter ts_init、actor 入口系统时间；Bar 的 ts_init 是 publication time，不是 native receipt；负值原样记录，source-to-init 包含合成注入、时钟差与等待；init-to-actor 包含排队/处理/调度并带探针开销，不等价于纯 SDK callback、exchange wire latency 或独立实盘 SLA。仅固定小样本描述性统计。新增测试待本地执行。

剩余真实市场证据：独立上游切换、多标的多周期实际行情与独立 oracle、真实 Native 延迟分布及目标存储后端（如确有需求）。受控数据验收通过不自动宣告生产可用。


### 收尾证据复核及 A/B 证据拒绝（2026-12-08）

实际读取用户上传 data-closeout-evidence.tar.gz，两轮 I7kOfG / BsdsSo，122 个文件，四份 SHA256SUMS 所列 176 项（含嵌套重复）全部匹配。两轮 data-regression 各 25 项 EXIT_0（含 storage-write/read），固定 native RB capture 未提供；storage-read 六投影、生产回放及损坏数据检查 PASS；multi-load 43212 frames/948 bars、66125/66180 frames/s；独立 data-projection-soak 864240 frames、pending<=2、capacity=240、RSS 7372→7680 / 7596→7848 KiB；subscription soak 240 cycles/960 frames/14 interruptions、pending<=1。RSS 仅辅助证据。CTP live fixture 两轮各 11 raw/9 quote/9 depth/9 deltas/6 trade/1 bar、3 clears/3 ACK、退避 [1080,1048] / [1017,1240] ms；Bar 截止后超额等待 2.019177 / 0.666530 ms，实际事件到发布时间约 2s。init-to-actor 各类观察值最大不超过 2.924ms；小样本合成时钟与探针开销，不作为部署 SLA。

A/B 两轮 **INVALID_ARTIFACT_REUSE**：baseline-build.jsonl 为 fresh=false，candidate-build.jsonl 为 fresh=true；相同 executable 路径且四个二进制摘要均为 efe038470dfafdaca7091abad739fabbce3e8ea66cb1b919c77f737f16217a93。两个版本的实际对照未建立，不能用 12 对结果判断退化，也不能将其 A/B soak 标为候选版本证据。独立 regression 的 soak 与 native fixture 证据不受该 A/B 拒绝直接影响。修正 A/B：每版本新建隔离 Cargo target/build dir，记录并强制 fresh=false、正确 manifest/src path、release profile、artifact 路径归属及不同 binary SHA256；拷贝后清理临时 target；新增反例单测。只需重新执行 A/B，不重复已通过的其他批次。待本地运行。


### 最终性能审查（用户报告 10b601c）

隔离构建后的验证器 4/4 PASS；12 对配对测量，CPU 2。Baseline ec241be，Candidate 10b601c，证据目录 target/validation/data-projection-ab.eg051bhc。脚本成功完成，依据其门禁确认不再复用相同二进制；原始新 environment.json/report.json/编译日志尚未单独复核。

| Profile | Candidate frames/s 中位数 | Candidate P50 ns | 吞吐配对退化% | P50 配对退化% | P95 配对退化% | P99 配对退化% |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| raw | 686718.5 | 1286.2 | +0.17 | +1.47 | -0.08 | -21.75 |
| quote-book-trade | 193316.0 | 4803.5 | -1.25 | +0.58 | -12.99 | -7.51 |
| bars-5-periods | 473011.5 | 1845.2 | -0.33 | -1.83 | -2.27 | -13.40 |
| all-projections | 151430.2 | 6055.2 | -0.99 | +0.28 | -1.44 | -0.56 |

吞吐配对中位数绝对变化 <=1.25%，P50 <=1.83%，没有观察到一致的实质性退化；尾部波动很大（raw P99 单对 -81.38% 至 +337.43%），不声称统计等效或已优化尾延迟。阶段性能接受，不因微基准噪声改生产热路径。

### 最终工程审查：Replay 生命周期

当前源码的 stop 保留订阅意图但 ActiveMarket::disconnected 清空准入坐标；旧 start 仅设 started=true，保留订阅的同一 client 再启动会静默丢弃标准投影。修复为仅在 stopped→started 时按当前虚拟序号重新 adopt 既有意图；保留 source watermark、重定基与退休窗口，不桥接停止期间增量；reset 仍彻底清除状态。新增 replay_restart_readopts_retained_subscriptions_without_bridging_gap，覆盖无重新订阅的恢复、重复 start、已退休窗口、稀疏恢复和 reset 后无旧订阅。待本地回归；未改 native 热路径，不要求重做既有 A/B。README 新增当前 Data 能力与验收入口，历史文档仍作为历史实验而非全部能力已通过的声明。



### 最后一轮工程审查与验收门禁

`9338ad1` 本地双 ABI 回归：每套 357 library + 12 calendar + 5 Core trade-matching + 26 integration = 400 passed，0 failed，9 ignored；新增 Replay restart 通过，两套共 800 passed。Production Replay all-projections PASS（raw=6 quotes=4 trades=4 depth=5 delta_batches=4 bars=1 volume=4）。用户提供完整输出，非原生双 ABI recovery 的重新执行。

审查 `src/ctp_api/native.rs`：SDK 版本/可信库约束、独立 generation validity、slot lease、API/SPI/flow lifetime、Release 转移、超时与取消边界保持原设计。Release 不确认时保留资源并禁止重用 slot；OpenCTP quiet interval 是兼容性启发式而非 ABI 安全证明，保留此前受控及真实 SDK 证据。无共享 native/trader 逻辑改动。审查 Calendar 查询：未知覆盖与闭市区分、相邻日期夜盘归属、exact close 左边界及日/周窗口覆盖保持原设计；年度文件滚动发布需重启节点，不能把覆盖到期解释为交易所停市。

锁定上游 `4fe0e3c3b60f05b31f8682f24609d5914ddd4267` 的 `crates/common/src/clients/data.rs` / `crates/data/src/client.rs` / `crates/data/src/engine/mod.rs`：request 默认明确 Err，订阅部分默认 log + Ok，Core 将成功订阅记入集合；stop/disconnect 保留 Core 订阅所有权，connect 不自动重放。修正两处边界：Live/Replay 明确拒绝不支持的八类订阅（instrument(s) updates、mark/index/funding、status/close、option greeks）；Live 完整 worker 销毁时若仍有订阅意图，不能以空状态重新连接并向 Core 声称成功，需 DataEngine reset（成功 reset 清除 host ownership）或重建 node。自动 Native session recovery 始终保持原 worker 和状态，不受此门禁影响。选择限制完整生命周期复用，而非引入跨 worker 持久状态及重复 Bar 的风险。新增针对性测试，待双 ABI 回归。已停止扩展常规测试与性能优化；最终开发冻结以该补丁回归为条件。

现行能力清单以本节和 README 的 Market data status 为准，前文时间序列为历史证据：
- D01 配置、合约、日历：受控验收通过；实际年度滚动覆盖由部署维护。
- D02 MD 生命周期：受控双 ABI recovery、实际 SDK 双 relay 与资源采样通过；独立上游尚未验证；完整 worker 重用限制如上。
- D03 原始 CtpTick、D04 Quote/Book、D05 Snapshot-derived TradeTick：受控投影、字段、重定基、Core 真实消费验证通过；非逐笔成交，不证明源完整性。
- D06 Bar：合成独立 oracle、固定 RB 1m 和既有 WH6 样本、Live 合成日历通过；不扩大为全市场/品种真实行情一致性。
- D07 端到端、D08 Replay：生产 Replay、受控 Native 至 Actor、生命周期与多消费者通过；最终边界补丁待回归。
- D09 JSON codec/file/replay：已通过；Parquet/Redis 等目标存储后端不属本次 Adapter 数据职责，未测试并不声明支持。
- 性能：有效 A/B 未见系统性实质退化，20日有界状态、受控 Native delivery timing 已验证；真实独立市场 latency/capacity SLA 未验证。
- 不承诺缓存价格新鲜度、异步 subscription ACK 成功、交易许可或逐笔成交。上游旧 LAST/BID/ASK 缓存可继续触发消费者；既有 ctp_trade_matching tests 刻画限制而非证明交易安全。需在后续 Execution/Strategy 的使用契约独立处理，禁止将 Snapshot-derived TradeTick 当真实逐笔成交或把连接健康当交易许可。
- 真实独立前置、真实多品种/多周期独立行情对账、真实部署延迟、目标存储后端均保留原 Deferred，不以已有 EXIT_0 代替。Trader/Execution 不在本次放行范围。


### 最终开发阶段验收：DEVELOPMENT_ACCEPTED（2026-12-08）

已验收生产代码基线：`ef1becd668af04be6ea98c7200ecc9ae427e11bb`。用户报告最终批量入口 `run-md-recovery-validation.sh` 的证据目录 `target/validation/md-recovery.mWbFkv`，全部 11 项 EXIT_0：

| Case | Exit |
| --- | ---: |
| verifier | 0 |
| ctp-unit | 0 |
| ctp-build | 0 |
| ctp-md-login-timeout-fixture | 0 |
| ctp-md-projection-recovery-fixture | 0 |
| ctp-md-live-recovery-fixture | 0 |
| openctp-unit | 0 |
| openctp-build | 0 |
| openctp-md-login-timeout-fixture | 0 |
| openctp-md-projection-recovery-fixture | 0 |
| openctp-md-live-recovery-fixture | 0 |

证据级别：用户本地执行结果报告，尚未独立核验本轮完整日志、environment.txt 或 SHA256SUMS；不从退出状态推导新的精确测试数量、延迟或资源统计。最后接口边界补丁已完成双 ABI 回归门禁，结合此前已取得的正确性、Replay、Core 集成、持久化、性能与压力证据，关闭本次 D01–D09 定义范围内的开发验收。前文各阶段的待执行描述保留为历史记录，由本节最终结论覆盖；被忽略或 deferred 的测试不计为通过。

状态为 DEVELOPMENT_ACCEPTED，非 PRODUCTION_CERTIFIED。冻结本轮行情领域语义及生产实现，进入维护；仅有实际缺陷、市场规则变化或明确业务需要时重新开启相关工作。真实独立上游前置、实际多产品/多周期独立对账、真实部署延迟及容量仍为生产环境验收开放项；特定存储后端（含 Parquet/Redis）不在本次 Adapter 职责验收内。保持上游 Core 不变。不得由 MD 健康或旧 Cache 价格推导交易许可；Snapshot-derived TradeTick 的逐笔局限和 Core 价格消费者风险进入后续 Execution/Strategy 使用契约。

本节归档提交只改文档，不变更已验收代码。后续 Trader/Execution 属独立领域审查与验收阶段，不因 Data 阶段关闭而取得交易放行。


## 2026-12-15 B2/B3 Data 常规回归（508ad6e）

Owner 本机双 SDK 各 294 PASS / 0 FAIL / 4 ignored / 212 filtered，耗时
0.53s / 0.52s；各新增竞价/静默复市及原有投影回归均通过。
D06 的竞价、复市合成覆盖取得新证据，不改变日线最终性、市场覆盖、
原生真实接收验证或 D10 性能未完成状态。四项忽略测试未执行。
[本轮设计及验收边界](../design/ctp-bar-aggregation.md)。


## 2026-12-15 B5 最小优化候选验证（0163115）

双 SDK data:: 各295 PASS / 0 FAIL / 4 ignored；release layout PASS。
同一107288条GM输入的1361根Bar输出CSV SHA256及六周期诊断与508ad6e完全一致。
固定CPU相对558a952的6组A/B，全投影吞吐/P50/P99改善2.44%/2.01%/5.58%，
Bar P99残余退化8.14%，Raw吞吐残余退化3.48%；4组Soak总耗时配对中位+0.25%，
固定状态容量检查通过。保留候选，停止本轮优化扩张；D10只在测量负载内
取得工程收敛证据，残余性能项及原生性能仍开放，非零回归或生产认证。
B4日线最终性及B6原生覆盖仍待证据。详见
[Bar聚合设计与验收](../design/ctp-bar-aggregation.md)。


## 2026-12-16 B4/B6 证据采集补充

原生日终采证尚未取得。MD-only 采集补充 capture-request.json / summary.json，记录实际配置端点归属及采集阶段、窗口与计数；不将程序 PASS 或订阅响应视为真实交易时段连续性。未修改生产，新增端点配对单元测试及 capture 构建待本机验证。见 [Bar 设计](../design/ctp-bar-aggregation.md) 与 [采集工具](../../tools/ctp-capture/README.md)。

### 2026-12-16 B4/B6 离线证据交叉核对

基于 cb1bc64e 的 MD-only sidecar 契约，离线日终分析器增加
`capture_metadata`：同时核对请求/终结摘要与实际 events，按订阅终结后
**记录顺序**统计所有请求合约、所有 TradingDay 的帧数（不按分析子集过滤），
独立检查端点组、失败/缺失记录、订阅回复、MD 错误、观察窗口；保留原始
目标日统计及交易所标识变化。RECORDED_STREAM_CONSISTENT 不是最终性、
连续性或完整原生生命周期通过，未排空 tail 仍是限制。新增和原有 Python
测试共 11/11 PASS，py_compile PASS（云端，仅合成输入，无联网、无 Rust/SDK）。
未取得原厂日终真实证据，B4/B6 仍开放；生产 Bar 与交易逻辑不变。

## 2026-12-16 原生 CTP / Goldminer 双源 Snapshot 对账（研究）

现有 GM→合成 CTP 形状→生产 Replay→WH6 比较只能检验历史数据的投影，
不能证明同一原生接收流和供应商历史记录一致。新增离线
[双源对账入口](../../tools/goldminer/README.md#原生-ctp-与-gm-原始-snapshot-双源对账)，
基于原生 JSONL 与 GM 原始 CSV/归档，而非转换后的行，限同一实际 SHFE RB
定义、一个连续阶段、单一 MD connection。原生交易日及 ActionDay 不做补造，
只在双方观测范围交集比较时间组、字段序列/重数和独立累计量额组；
缺少共同时间、有歧义的重复状态、时间/计数回退及单侧覆盖均单独报告。
连接及原生 receipt 信息留证，但不做源连续性、真实延迟或市场身份认证。
不使用任意时间容差或自动匹配替代精确证据，不修改采集数据、Adapter、
Nautilus Core 或日历，不自动补齐/修复；历史 Provider 仍冻结。

云端基于 58ef63a 的候选 Python 离线回归 39/39 PASS（含13项新合成测试，
覆盖相同时间多帧及顺序/重数差、异时间同累计状态、重复状态歧义、单侧和
覆盖边缘、无交集、回退、连接/标的/交易日冲突、非法范围与亚微秒截断、
归档及禁止覆盖）；py_compile PASS。无 CTP/GM 在线请求，无 Rust 或 SDK
构建。真实同市场同合约重叠输入及比较结果仍待 Owner 本机验证，不视为
B4/B6、原生覆盖或历史补齐验收通过。

### 2026-12-16 双源 RB 实际重叠观测与半秒标签验证（Owner）

SimNow simulation MD capture run-1797397310034017870-71628，
原生 SHA256 ccc98d528a4e9f758cd22b5cab75cffcc988df473065ed98b5ec273ee809fd75；
GM 当日收盘后19:51下载，SHA256
3a180450c5ebe79004f7edb1e758dbb350bd694bec3d3b60c4435159fd69c97c。
业务日20261216，RB2701，[13:30,15:00)原生7899条，GM原标签
[13:30:00.500,15:00:00]共7899条。未移位的观测交集时间组：
1972 equal / 4169 different / 1757 native_only / 1757 gm_only；
唯一共同累计量额且状态一致的621组均+500ms，868组重复计数状态歧义。
Owner 独立读取双方未裁剪的相应窗口：7899/7899顺序状态相同、11共同字段
86889/86889一致，全部 GM−CTP=500000us，移位坐标后7899/7899时间组相等。
证据为 Owner 回传终端、input SHA 和研究报告汇总，未独立取得双方原文件。
无需重复下载本样本。明确纠正“当日Tick不可下载”的普适推断；
仅证明当日收盘后该请求成功，不证明盘中历史或刷新时点。

将显式偏移假设验证纳入离线比较工具（默认原比较不变），仅为单 RB
连续阶段研究，不改变原时间、不把15:00标签误丢弃、不从序列相等证明源完整性。
没有将半秒偏移自动推广到竞价/夜盘/其他交易所或生产 Replay；B4日终统计、
B6原生覆盖、历史补齐及自动修复仍未验收。后续需要多业务日/阶段/合约的
独立实证以及 Bar 消费边界复核。
云端本轮 Goldminer Python 全量离线回归 46/46 PASS（7项新增，
含半开窗口端点、错误偏移、字段变化、未配对边缘、重复状态与顺序、
空观测及空CLI路径），py_compile PASS。未运行真实 SDK、Rust 或新入口
对 Owner 原始样本的再次验证。

### 2026-12-16 六所双源研究入口与阶段验证准备

解除独立比较工具的 RB-only 限制；使用已维护的六所日历及真实原生
Instrument 身份（包括三位合约交割年后缀校验），按业务日解析单一阶段，
默认连续交易，显式支持竞价 ordering/matching。夜盘跨午夜不修改
ActionDay，记录目标业务日 ActionDay 分布及窗口外观测；不将不符合
RB 半秒网格的 GM 时间当作非法输入。无自动偏移、行情修复或回放推广。
云端离线 Goldminer 50/50（新增六所非半秒标签、CZCE 交割身份、
显式竞价、跨午夜与 ActionDay 异常诊断四项），原日历与归属回归 8/8、JoinQuant 边界研究回归 8/8；Python AST 语法检查通过。
这些是合成和本地日历测试，不是在线六所验证。
待采集：四个夜盘市场的开盘前后及 INE 跨午夜，六所日盘共同窗口；
按合约和阶段分别比较，不假定任何市场的 GM−CTP 偏移。
原生 MD 与 GM 真实商业服务只能由 Owner 本机验证。

Owner 确认 2026-12-16 原始 capture run-1797397310034017870-71628
是九个合约共同采集（59551 snapshots after subscriptions）：IF2701 11048、
MA701 9786、jd2709 506、m2701 7149、ps2701 6297、rb2701 7902、
rb2709 4260、sc2701 5816、y2709 6787。计数是整个 capture，不能等同
于 13:30–15:00 对账窗口内数量。夜盘试采 run-1797422630841105711-86991
订阅后断开、0 snapshots，不作为行情证据。既有 RB2701 对账不重复下载，
使用 compare_batch.py 针对其余八个实际合约开展独立 GM 下载、0/500ms
显式假设比较；单合约失败继续收集其他证据。云端新增四项批次合成测试，
Goldminer 离线 54/54 PASS；真实批次待 Owner 执行。


Owner 在 SDK uv 环境运行 compare_batch.py 时出现 ImportError:
cannot import name ROOT from gm (unknown location)。项目 Python 工具模块
改用独立命名 goldminer_tool.py，保留 gm.py CLI，SDK 仍走 gm.api。
新增预加载模拟 SDK 命名空间的独立进程回归，覆盖五个 CLI help 入口，
不清除或替换 SDK 模块。离线 Goldminer 55/55 PASS；Owner 真实 SDK
批次尚待复跑，本次未验证 RPC 或行情结果。

Owner batch native-batch-20261216-201823 completed all eight downloads and comparisons,
exit 1 (differences, not errors). RB2709 4257/4257 rows match at +500ms, all
11 fields exact; with prior RB2701 7899/7899 this is 12156 observed aligned rows.
SC2701 5813/5813 labels align at +500ms, 2748 equal and 3065 different,
only bid_price (1206), ask_price (1259), last (1180) differ.
Raw [13:30,15:00) counts CTP/GM: DCE.m2701 7145/8081,
jd2709 503/510, y2709 6784/6872, CZCE.MA701 9782/9947,
CFFEX.IF2701 8137/8515, GFEX.ps2701 6294/6295. Neither 0 nor +500ms
proves equality. CFFEX unique equal counter states 1622, with GM minus CTP
900ms (1496) or 400ms (126); DCE and GFEX have variable offsets.
CZCE no shared volume+turnover group in observed overlap. Do not interpret
ordinal differences after insertions as payload corruption, or count differences
as native loss. SC price representation/precision and CZCE turnover semantics
remain hypotheses. Source labels must not be corrected automatically.
New offline study_batch.py verifies original input SHA and diagnoses exact
state multiplicity, unique state offset, ordered subsequence existence and
explicit field-exclusion projections; separate fixed-time unique-pair numeric
deltas. These are diagnostics, not repair authority. 59/59 offline tests pass;
the real batch study is pending Owner execution; no repeat downloads required.

Owner study-20261216-202351, original batch SHA256
14e0c7dec627819f414854f49cca6972273b9a1b8ff95a6b28b92977aec91851:
exact native subsequences of GM for RB2709 (4257), DCE.m2701 (7145),
jd2709 (503), y2709 (6784), CFFEX.IF2701 (8137), GFEX.ps2701 (6294).
GM download counts 4258/8083/512/6873/8516/6296 respectively, including
label margins; not packet-loss counts. SC2701 5813 fixed +500ms unique
time groups; every one of 3645 price-field discrepancies (1206 bid,
1259 ask, 1180 last) is GM minus native -1e-13; 8 other fields exact.
MA701 excluding turnover: 9781/9782 native multiset rows common,
9706 unique projected pairs, all GM/native turnover ratio exactly 10.
New opt-in, offline diagnostic hypotheses use original instrument SHA:
exact integer PriceTick coordinates with residual <= min(1e-12, tick/1e6)
and native turnover times VolumeMultiple. Gap diagnostic counts GM
multiplicity excess inside ordered unique anchors only where the native
gap is a subsequence, separates edge rows and unresolved intervals.
No source timestamps, values or repair authority changed. Offline tests
64/64 PASS. Actual instrument hypotheses and anchor gaps pending Owner.

### 2026-12-16 日盘双源状态研究收敛与历史准备设计

Owner audit-20261216-202903/audit-summary.json：SC PriceTick=0.1，
刻度转换后 5813/5813，3645 个 native residual 均 1e-13，GM residual=0。
MA VolumeMultiple=10，成交额变换后 9781/9782，共同锚点之间无未解析；
唯一未配对原生状态位于首个共同锚点之前。六所八合约当前窗口共同锚点均
无未解析区间、无相邻逆序。内部 GM 额外 1575（全原生窗口未见状态 1531，
已见状态重数 44），按合约 m936、jd8、y89、MA165、IF377；
RB2709/SC/GFEX 为0。额外观测不证明网络丢包或真实市场覆盖。
加既有 RB2701 7899/7899，原生 56614 条、匹配状态重数 56613（含两种
显式字段假设），不是数据完整率。无新在线请求或生产实现。
当前日盘基础状态研究收敛，正式历史补齐设计见
[CTP 历史行情补齐与消费设计](../design/ctp-historical-market-data.md)。
候选清单、时间归属及真实 Nautilus 消费仍待实施和验收；所有自动修复、
历史 Provider 和 B4/B6 门禁保持关闭/待验。

### H2 候选记录生成实现（2026-12-16）

独立 tools/goldminer/plan_completion.py 生成仅诊断的逐源决策清单及
版本/哈希 manifest，强制配对、模糊配对、所有可行嵌入均不能配对的
GM 额外候选、可能插入位置歧义、边界和冲突分别统计。源标签/receipt
不被修改或伪造。H2 真实数据待 Owner 本机用现有历史下载批次执行
（无新联网请求）。算法独立穷举小序列 3969 对；完整可行嵌入665对；
全量 Python 离线 78/78 PASS（新增14项）。无 Rust/SDK 真实运行，
无生产代码变更。候选清单绝不表示自动修复授权、B4/B6 或 Historical
Provider 验收。设计见 [H2 实施记录](../design/ctp-historical-market-data.md#h2-实施记录2026-12-16)。

### H2 Owner 真实验收与 H3 时间审计准备（2026-12-16）

Owner plan-20261216-204251：8/8 CANDIDATE_ONLY，退出0；1571 个确定
额外 GM 行均有唯一相对插入位置（m932/jd8/y89/MA165/IF377），m 另有
4 个身份模糊的额外重数；确定额外键全原生窗口未见1531、已见40。
48703 个确定配对（不计独立 RB2701）；无内部 unresolved，边界未验证。
H2 真实候选清单验收通过，不等于缺包或原生覆盖。H3 新增独立只读
audit_candidate_times.py：时间前后半段偏移分布、条件候选标签上下界及
训练段偏移相容性；不分配原生时间/receipt、不生产历史流。
87/87 Goldminer Python 离线测试 PASS（新增9项），实际 H3 待验证；
B4/B6、生产补齐与 Historical Provider 仍关闭。

### H3 Owner 日盘时间审计（2026-12-16）

Owner time-audit-20261216-205951，8/8 DIAGNOSTIC_ONLY、48703
确定状态对，只有 rb2709/sc2701 两半均为 +500ms。DCE 三品种两半
分布变化；IF +400/+900ms；GFEX 68~644ms；MA 第二半新增 -1000ms
22 对。1571 候选闭区间均非单点，1560 与多个第一半偏移相容、
11（MA）与一个相容，0 合格原生事件时间。不能实施统一偏移补齐。
新增条件分钟归属诊断，区分普通半开分钟及精确 :59.500 例外，
完整阶段边界、内部非单调特殊点均纳入，其他市场非生产规则。
90/90 Goldminer 离线测试 PASS（新增3项）。真实分钟诊断及夜盘/
跨午夜待验；分钟唯一并不认证 OHLCV、原生覆盖或真实 Tick。

### H3 日盘分钟诊断与 H4 直接历史 Bar 准备（2026-12-16）

Owner minute-audit-20261216-211225：8/8 DIAGNOSTIC_ONLY，1571 确定
额外候选普通半开时间单一可能分钟1536/跨分钟35，精确 :59.500 例外
假设1532/39。无时间资格、OHLCV 或生产补齐授权。H3 夜盘/跨午夜
仍未验。H4 首个 RB 单交易日独立 GM 60s/1d 下载与 WH6 比较工具；
保留原始 bob/eob，固定期望分钟、不填缺失、冲突/重复分列、日线
标签不明就隔离，GM 1m 合成对照 GM 1d 仅内部诊断。96/96 Python
离线测试 PASS（新增6项）。真实 SDK 与 WH6 对照待验，未接入
Nautilus、未修改 Adapter。

### 2026-12-17 B4/B6 原生盘后与 H3 夜盘采集复核

用原厂 6.7.13 仿真环境既有 MD-only 记录做离线复核，采集和分析均使用原始标签及接收时间。未重新连接前置。

- **日盘 `run-1797397310034017870-71628`**。原始 `events.jsonl` SHA256 为 `ccc98d528a4e9f758cd22b5cab75cffcc988df473065ed98b5ec273ee809fd75`。20261216 九个合约合计 59,551 帧，采集元数据为 `RECORDED_STREAM_CONSISTENT`，窗口内无断线。以北京时间 15:00 的接收时间为界，九个合约均有界后帧。DCE 的 m2701、y2709 已出现有效收盘价和结算价，随后仍更新量额和持仓量。RB2701 末帧与同日 GM 日线 OHLC、成交量、持仓量相同，CTP 成交额高 4 元。对应字段、源时间与接收时间见 [B4 原生盘后复核](../design/ctp-bar-aggregation.md#b4-原生盘后复核2026-12-17)。原生尾部未排空、同日交易所独立终值待对账，B4 最终性与 B6 覆盖均待验。
- **夜盘 `run-1797426003159202431-88640`**。原始 `events.jsonl` SHA256 为 `58c087895a72f54e1be5623b9ae0578b250ed21737e5fcee1f188e531dd03649`。六个合约 61,889 帧，原始 TradingDay 为 20261217，ActionDay 为 20261216。按当前 Rust 日历查询所给阶段，连续 61,877、竞价撮合 6、到达或越过 23:00 计划收盘 6。采集因断连终结为 `FAIL`。SC2701 最后源标签为 23:33:37，未覆盖跨午夜。详见 [H3 原生夜盘边界复核](../design/ctp-historical-market-data.md#h3-原生夜盘边界复核2026-12-17)。
- **H4 日线和分钟对照**。既有 GM `bar-history-20261216-211556` 返回 RB2701 2026-12-16 日线及 344/345 根计划分钟 Bar，缺 12 月 15 日夜盘 21:55–21:56。本地 WH6 导出无有效对照行。已观测分钟合成 OHLCV 与 GM 日线相同，完整覆盖仍待验。

本机 `python3 -B tools/ctp-capture/test-inspect-daily-statistics.py -v` 11/11 通过。复用现有 `ctp-calendar sessions` 按品种核查夜盘阶段。

### 2026-12-17 上期所官方日统计与 GM 夜盘实证

- **B4 日统计对照**。独立下载上期所 20261216 第 231 期日交易快讯，RB2701、RB2709 首条同时给出有效收盘价和结算价的帧与官方八项数值分别 8/8 相同，末帧复核一致。原文件和规范化数值对照保存在本机 `validation/shfe-daily` 的 `kx20261216.dat`、`kx20261216-rb-reference.csv` 和 `kx20261216-rb-compare.json`。原始 MD `ExchangeID` 为空，严格身份检查结果为 `IDENTITY_UNVERIFIED`，日线最终性和原生流覆盖仍待验。见 [B4 上期所同日独立终值对照](../design/ctp-bar-aggregation.md#b4-上期所同日独立终值对照2026-12-17)。
- **H3 夜盘双源对照**。六合约 GM 下载均成功。原生采集复用 `run-1797426003159202431-88640`，未新连 CTP。夜盘 0 毫秒和 +500 毫秒比较六合约均有差异，批次退出 1。离线状态和边界复核完成，退出 0。本机 `validation/goldminer/native-night-20261216-2100` 存有原始下载及报告，`summary.json` SHA256 `9c720d196955cd28c6b235ed8be7a9e44e173930bfbf4f52ea0175d2abf0fe55`，`study/study.json` SHA256 `bbe5351d05755a11686a9d2b91ae26431a078ae6a8620ad09eafed654b8a3416`。见 [H3 六合约夜盘双源对照](../design/ctp-historical-market-data.md#h3-六合约夜盘双源对照2026-12-17)。
- **测试**。日统计检查器 11/11，Goldminer 双源比较、状态研究、候选配对与时间审计专项 63/63。额外执行 Goldminer 全量为 94/96，`test_absent_minutes_and_daily_not_pass` 与 `test_duplicate_retained_and_unresolved_daily_label` 在本轮改动前的 `3409e3b` 即失败。两项期望 `missing_gm`，现行实现输出 `coverage_unproven`，保留实际结果待独立处理。

### 2026-12-17 H4 历史 Bar 覆盖回归

按 `105ca9d` 的审计契约校正两个历史断言。成功查询无记录和收到无法归属的日线标签均保留 `coverage_unproven`。前者确认无无效行，后者仍须保留精确的标签诊断及分钟重复行记录；查询失败仍单列。新增反例的对应正向用例确认目标交易日的 `bob=eob=00:00` 日线标签可以参与独立参考对照，日线最终性仍为 `NOT_ESTABLISHED`。审计实现仅更新注释。

Goldminer 全量离线测试 97/97 通过。用既有 `bar-history-20261216-211556` 原始下载、合约定义和 WH6 导出复跑，RB2701 仍为 `DIAGNOSTIC_ONLY`，观察到 344/345 根分钟 Bar，覆盖分类和分时汇总与先前审计一致。

### 2026-12-17 RB 夜盘负半秒复核

同一份 20261217 业务日原生采集与已下载 GM 数据，按原生源标签 [21:00:01, 23:00:00) 离线比较。RB2701 10858 组相等、2 组仅 GM；RB2709 10114 组相等、50 组字段不同、1 组仅 GM，其中 50 组差异限零成交量时开、高、低的哨兵与零。两个严格匹配均为 `HYPOTHESIS_NOT_MATCHED`，退出 1。既有双源比较、状态研究、候选配对及时间审计专项 63/63 通过。未新连数据源。详见 [H3 RB 夜盘负半秒假设复核](../design/ctp-historical-market-data.md#h3-rb-夜盘负半秒假设复核2026-12-17)。

本机批次 `validation/goldminer/native-night-20261216-2100` 两个 RB 目录的 `offset--500ms-common/alignment-report.json` 分别为 SHA256 `a5bdd8d94f4d1b7c4273efc1b8f67bcb286575696b12b69b22cead5814552db2` 和 `d3f459af64e8a0e68a73c1dd8c9d0154f90f6acf04c10129f5d8da3c6235571b`，逐时间组原始字段保留在相邻的 `alignment-groups.jsonl`。

### 2026-12-17 原生 MD 回调至 DataActor 逐帧验收

在现有受控 CTP SDK fixture 中，于 `OnRtnDepthMarketData` 调用前记录 SDK 字段、连接代次及回调顺序。Nautilus `LiveNode` 通过标准订阅交付 `CtpTick`，由 DataActor 记录观测值。验收逐帧核对原始标识、交易日、自然日、毫秒时间、累计量额和五档双边盘口，并检查 `ts_init` 位于回调前记录与 Actor 观测之间。样本覆盖空交易所字段、原生字段尾部空格、有限哨兵保留、非有限浮点按原契约输出空值、过时源时间与重复快照。标准 Quote、Book、TradeTick、Bar 继续按各自原有断言检验。

基线 `05ce152`。用锁定 CTP 6.7.13、OpenCTP 6.7.11 运行 `tests/regression/run-md-recovery-validation.sh`，共 11/11 项 `EXIT_0`，验证器 18/18，各 SDK 库单元测试 496 通过、0 失败、15 忽略。两代投影恢复每 ABI 均为 8 次回调、8 条 Actor 原始行情（3＋5）。三代实时恢复每 ABI 均为 11 次回调、11 条 Actor 原始行情（4＋6＋1）。证据在本机 `validation/md-recovery.ZoR0oN`，19 个文件的 `SHA256SUMS` 全部校验通过。

本轮证据始于隔离 SDK fixture 的回调边界，覆盖所测合约及脚本输入。真实前置到 SDK 之前的覆盖、真实部署延迟和实盘多品种验收仍待独立证据。未连接柜台，生产适配器、Nautilus Core 和依赖锁定未改动。

## CtpBar 离线实施与验收

工作树基准为 `bb82f4af415a1f7c4fd36cb00400732f86754ee3`。NautilusTrader 锁定 `663695d39621a249858e2e05c64b1e2035d5b803`，ctp2rs 锁定 `f5d1e3244bb1e8831742e0efbe7a707780e39261`。两者 revision 均保持原值。任务书由用户提供，保留原文件。本次实现和验收均在本机离线进行。

- CB0 复核两套锁定头文件，读取原始采集快照并按市场、合约、交易日和计划阶段统计。
- CB1 实现 `CtpBar`、canonical `DataType` 和 JSON 注册/回读，公开入口位于 `market_data`。
- CB2–CB3 扩展当前窗口和订阅生命周期。标准与扩展共享 series。实际接纳的最后观察决定 OI，合法零保留；末值无效保留合格标准 Bar。收线失败不触发重复发送。
- CB4 实现只读批准历史、原生请求/终止、可选 Arrow/Catalog、策略预热的 Core 测试和 BacktestEngine 撮合探针。
- CB5 增量扩展 GM/WH6 及真实 replay 审计。生产履约范围仍以已批准的来源覆盖为准。

### 实际源证据

锁定 SDK 6.7.13 / 6.7.11 均声明 `CThostFtdcDepthMarketDataField.OpenInterest` 为 `TThostFtdcLargeVolumeType`（`double`）。MD callback 用原有 finite 转换。较新的采集器以字符串保存 SDK 原值，可以区分有限哨兵、非有限值与缺字段。旧采集格式未包含 `OpenInterest` 时只能记字段缺失。采集中的空 `ExchangeID` 使用同一库存中唯一的原生合约定义校对，证据来源单列。

本次 `native-open-interest` 审计 21 份带 MD 的本地文件、123,198 帧、79 个路径/合约/交易日/阶段分组。原始分组、来源 SHA256、时间范围及有效性在 `/tmp/ctpbar-evidence/source-audit/native.json`。已识别来源分布如下。

| 来源 | SHFE | DCE | CZCE | INE | CFFEX | GFEX |
|---|---:|---:|---:|---:|---:|---:|
| SimNow simulation 6.7.13 合法正整数 | 33190 | 31645 | 21732 | 17535 | 11239 | 6298 |
| 旧 SimNow 6.7.13 缺字段 | 96 | 108 | 45 | 57 | 94 | 38 |
| TTS API 测试环境 6.7.11 缺字段 | 16 | — | — | — | — | — |
| 未标注 SDK 的独立采集合法正整数 | 343 | 258 | 108 | 169 | 174 | 53 |

原始记录中正整数 122,744 帧，缺字段 454 帧。竞价撮合 6 帧、连续 121,601 帧、阶段截止 13 帧、盘后 12 帧、其他非交易阶段 1,112 帧的 OI 为正整数。缺字段记录中 95 帧落在计划连续时段、359 帧落在其他非交易阶段。该样本没有观察到真实零、DBL_MAX、负数、小数、非有限值或超范围。来源记录不能证明其他行情连接、合约或阶段都有效。

RB2701 交易日 2026-12-16，GM `position` 与 WH6 `open_interest` 的盘内实际重叠 225 根分钟及 1 根日线全部相等，OHLCV 在这些行也全部相等。全日计划的其他 120 分钟缺 WH6 对照或未获源覆盖。批准完整性和日终最终性仍须独立证据。逐行标签、原始值及 SHA256 在 `/tmp/ctpbar-evidence/vendor-comparable`。

### Rust 消费及复跑

可运行的策略消费路径在 `src/data/history_tests.rs`。测试内显式注册 `client_id`，先订阅，再请求本地历史，在终止前有界缓存实时事件。测试验证了手工指标入口和自动指标入口的序列一致性。添加 `native-indicator-probe` 时，同一测试使用 Nautilus EMA。仅 CtpBar topic 的策略应依靠独立覆盖证据判断稀疏窗口和扩展缺口。

在仓库根目录设置以下环境。各 SDK 独立执行。

```bash
export CARGO_NET_OFFLINE=true CARGO_BUILD_JOBS=2
export RUSTFLAGS='-D warnings'
export LIBCLANG_PATH=/usr/lib/llvm-18/lib
export NAUTILUS_LOG='stdout=Warn;is_colored=false'
unset CTP_API_INCLUDE_DIR

cargo test --locked --offline --no-default-features
cargo test --locked --offline --no-default-features --features ctp
cargo test --locked --offline --no-default-features --features openctp
cargo test --locked --offline --no-default-features --features arrow --lib
cargo test --locked --offline --no-default-features --features ctp,arrow --lib
cargo test --locked --offline --no-default-features --features openctp,arrow --lib
cargo test --locked --offline --no-default-features --features ctp,native-indicator-probe --lib ctp_bar_core
```

```bash
export CARGO_TARGET_DIR="$PWD/target"
cargo build --locked --offline --manifest-path tools/market-replay/Cargo.toml
target/debug/nautilus-ctp-market-replay ctp-bar-custom-only
target/debug/nautilus-ctp-market-replay ctp-bar-paired

proof="$(mktemp -d /tmp/ctpbar-rerun.XXXXXX)"
samples=test_data/local/evidence
metadata="$samples/captures/simnow/run-1797305980276858727-5/events.jsonl"
capture="$samples/captures/simnow/run-1797397310034017870-71628/events.jsonl"
target/debug/nautilus-ctp-market-replay recorded "$capture" "$metadata" rb2701 \
    "$proof/native.csv" --daily --open-interest
target/debug/nautilus-ctp-market-replay recorded "$capture" "$metadata" rb2701 \
    "$proof/custom-demand.csv" --daily --open-interest-only
cmp "$proof/native.csv" "$proof/custom-demand.csv"
python3 tools/goldminer/history_bars.py native-open-interest \
    --root "$samples/captures" --out "$proof/source-audit"
python3 tools/goldminer/history_bars.py audit --symbol SHFE.rb2701 --trading-day 2026-12-16 \
    --instrument "$metadata" \
    --download "$samples/validation/goldminer/bar-history-20261216-211556/download" \
    --wh6 "$samples/validation/wh6-native-boundary-20261216.qo6ze4ta/csv/rb2701" \
    --native-replay "$proof/native.csv" --out "$proof/vendor-comparable"
python3 -m unittest discover -s tools/goldminer -p test_history_bars.py

RUSTFLAGS='-D warnings' bash tests/regression/run-ctp-bar-benchmark.sh "$proof/benchmark"
```

完整项目脚本要求已提交的干净工作树。满足该门禁后，以同一离线环境执行 `bash test.sh --full` 和 `bash test.sh --full --release`。固定 RB 50 行 oracle 使用 `tests/regression/accept-native-rb2701.py`，需提供已完成的合约查询和任务脚本列出的三个旧时段原始采集，或通过 `--ordinary-capture`、`--opening-capture`、`--closing-capture` 传入这些文件的本机路径。

```bash
python3 tests/regression/accept-native-rb2701.py --release \
    --instrument-capture "$metadata" --output "$proof/fixed-rb50"
for family in ctp openctp; do
    python3 -u tests/regression/run-native-command-fixture.py --family "$family"
done
```

### 原生回放及模拟撮合

2026-12-16 RB2701 已录制下午时段回放读入 7,902 帧，进入 1m 窗口规则的观察 7,899 次，OI 无缺口。发布 90 根标准分钟 Bar 和 90 根同源 CtpBar，成交量计量一次，共 24,332 手。标准-only 与双订阅的 118 行标准输出逐字段一致。扩展-only 与双订阅的 CSV 字节一致，均有 118 个标准及扩展配对，覆盖 1m、5m、15m、30m、1h。每个扩展回调按 BarType 核对 Core 已缓存的标准投影，回调总数与适配器诊断对账。90 根分钟与独立 WH6 的 OHLCV 逐项对照 90/90，末 OI 和 GM、WH6 各 90/90 一致。其余 255 个计划分钟和 1 根日线缺原生重叠。原生下午记录无完整日线覆盖，日线关闭量为 0，覆盖门禁归入 24,332 手不可发布量。扩展-only 及双订阅复验日志和逐根对照在 `/tmp/ctpbar-evidence/final-debug-modes.jnHcvm`。

固定旧 RB oracle 命令实际退出 2，首先缺少 `test_data/local/evidence/validation/simnow-058-rb2701-20261203/events.jsonl`。本次新时段参考对照独立保存于 `/tmp/ctpbar-evidence/native-1216-ohlcv.csv` 与 `/tmp/ctpbar-evidence/vendor-native-final`。这批回放的虚拟发布延迟 P50 916.19 ms、P99 2000 ms，按回放收线时钟与窗口结束时间计算。

同一原生采集的 2026-12-16 DCE 盘后记录显示，`m2701` 在 15:00:00 首次出现有效收盘价时 OI 714,850，15:31:11 为 701,172。`y2709` 在 15:02:54.500 首次出现有效收盘和结算价时 OI 84,266，15:31:11 为 84,251。实测支持保留日线最终性门禁。

独立 BacktestEngine 测例中，只有 CustomData 时策略收到一次 CtpBar，模拟成交 0 笔。配对流收到一次标准 Bar 和一次 CtpBar，顺序为 Bar → CtpBar，模拟成交 1 笔。两种运行均以虚拟时间截止，后一窗口在截止后不可见。JSON 通过两个独立回放进程的写入和注册回读测例。

```bash
target/debug/nautilus-ctp-market-replay ctp-bar-json-write "$proof/ctp-bar.json"
target/debug/nautilus-ctp-market-replay ctp-bar-json-read "$proof/ctp-bar.json"
target/debug/nautilus-ctp-market-replay ctp-bar-driver
python3 tests/regression/compare-rb2701-minute-bars.py "$proof/native.csv" \
    "$samples/validation/wh6-native-boundary-20261216.qo6ze4ta/csv/rb2701/rb2701_min1.csv" \
    "$proof/native-ohlcv.csv" --from-end '2026-12-16T13:31:00+08:00' \
    --through-end '2026-12-16T15:00:00+08:00'
```

### CB0–CB5 阶段

| 阶段 | 判定 | 交付 |
|---|---|---|
| CB0 | DEFERRED | 两套 SDK 与本机六所记录完成审计，完整日线和未采阶段缺证据。 |
| CB1 | PASS | SDK-free 公共模型、精确 OI、身份和独立 JSON。 |
| CB2 | PASS | 原生事实进入同一窗口，按最后一个被接纳的观察投影。 |
| CB3 | BLOCKED | 共享订阅、Live/Replay 和真实 Core Cache 已验，原生 EMA 证据受离线依赖限制。 |
| CB4 | DEFERRED | 本地历史请求、预热状态和失败路径、Arrow/Catalog 以及模拟撮合已实测，内置 EMA 与真实完整生产历史仍需证据。 |
| CB5 | DEFERRED | 新原生样本、GM/WH6 对照及 Release 四组已测，固定旧 oracle 与完整原生/长跑性能矩阵仍未闭合。 |

### CB00–CB16 判定

以下判定适用于指定离线输入及锁定 Core。带生产覆盖或外部证据条件的项目按各自证据判定。

| 项 | 判定 | 实测或剩余证据 |
|---|---|---|
| CB00 | DEFERRED | 两套 SDK 声明已核对。六所原始源审计、新旧序列化边界与两个 RB 回放窗口证据已取得。完整产品/阶段覆盖和直接日线 OI 仍缺记录。 |
| CB01 | PASS | SDK-free 模型、必填整数精度 OI、精确投影、canonical identity、独立写入和注册回读均已验证。 |
| CB02 | PASS | 正整数、合法零、范围边界、负数、小数、NaN、无穷及 DBL_MAX 均有确定用例。 |
| CB03 | PASS | NoTrade 更新 LAST；中间缺失后恢复，末值缺失留下标准 Bar，扩展缺口单列。 |
| CB04 | PASS | 空窗不发布，跨窗口和 pending FIFO 末值各自归属。原生 RB2709 低成交夜盘追加覆盖。 |
| CB05 | PASS | 双 SDK 离线回归覆盖半秒、竞价、阶段收盘、夜盘、覆盖/断开、FIFO 和溢出。固定旧 RB oracle 仍受外部记录限制，见 CB13。 |
| CB06 | PASS | 共享 series/native intent、单订阅与重复命令、附着/退订及 Core 多 actor 引用路径。标准与自定义的最后一个需求才释放。 |
| CB07 | PASS | 三种非空组合、顺序、同源投影、单次计量、扩展缺口和关闭 receiver 的行为均有用例。 |
| CB08 | PASS | 相同输入及 cutoff 下 worker/replay 产物和诊断一致，既有 stop/restart 测例通过。 |
| CB09 | BLOCKED | 真实 Core 缓存、回调及自动/手工指标调用入口已验证。内置 EMA 探针遇离线 registry 缺少 `arraydeque 0.5.1`。 |
| CB10 | PASS | 独立 JSON 进程、原生 Arrow、Parquet Catalog 实际回读，两个 BarType 分区严格往返。缺列、可空旧 schema、空值和非法 OI 测例。 |
| CB11 | PASS | 实际模拟交易所 Custom-only 0 笔、配对 1 笔。ReplayDriver 在相同策略探针中有两种事件与缓存，模拟交易所拒绝并报告 `No market`。 |
| CB12 | PASS | 现有合成 1m/日/父窗逐字段回归，直接父窗稀疏反例及按最终标准子窗的派生 LAST/缺口验证。生产日线最终性须另行验证。 |
| CB13 | DEFERRED | 实际新原生 RB 90 根和 GM/WH6 匹配；固定旧 50 行 oracle 缺原始采集输入，独立原生日线缺全日覆盖。 |
| CB14 | DEFERRED | Release A/B/C/D、标准路径长跑和扩展长跑见性能实测。完整多合约原生负载和历史查询与行情并发仍待测。 |
| CB15 | PASS | 锁定 DataActor → DataEngine → 本地批准文件 → 1m/1d 两类回调与终止；最近 N、范围、合法空窗、缺 OI、未覆盖、未来过滤和清理已分层验证。生产来源批准是独立步骤。 |
| CB16 | BLOCKED | 数量/覆盖终止、实时缓冲有界、顺序去重/接缝与失败未 Ready 已验证。独立内置 EMA 等价性依赖 CB09。 |

2026-12-18 更新：升级至 Nautilus `930aa1a2` 后，原生 EMA 的历史预热、实时接缝及指标输入专项在 CTP 和 OpenCTP 各通过 1 项，闭合上表 CB09、CB16 的内置指标阻塞。生产来源覆盖仍按对应项目验收。见 [升级验收记录](trader-checkpoint.md#nautilus-0710-升级2026-12-18)。

### 命令结果和门禁

Rust 验证锁定依赖并离线运行，直接执行的 Cargo 命令采用 `--locked --offline`，原有 fixture 子进程通过 `CARGO_NET_OFFLINE=true` 继承离线设置。Rust 编译使用 `RUSTFLAGS='-D warnings'`。新增可选依赖首次解析走 `cargo check --offline --no-default-features --features arrow`。Cargo 原有包版本均保留。NautilusTrader 与 ctp2rs revision 未改变。

`bash test.sh --full` / `bash test.sh --full --release` 均执行并退出 2，脚本报告 `Tracked source must be clean`。当前改动留在工作树。独立 Rust 回归、fixture、真实回放、存储、撮合及 Release 对照继续执行。项目布局与 Goldminer Python 测试独立执行。日志目录为 `/tmp/ctpbar-evidence`。

内置指标专用命令退出 101，Cargo 在离线环境报告 `failed to download arraydeque v0.5.1`。固定 50 行 oracle 退出 2，缺原始录制。

RB2709 补充试验中，整份 2026-12-16 夜盘记录带断线，整份 replay 退出 1。截取首次主连接断开前的原样连续前缀重新运行，退出 0。输入 10,166 帧，1m 接纳观察 10,164 次，发布标准 Bar / CtpBar 各 21 根，合计 48 手，OI 缺口 0。该次 Debug 全进程测得 10.10 s、最大 RSS 50,596 KiB。完整输入 SHA256 为 `58c087895a72f54e1be5623b9ae0578b250ed21737e5fcee1f188e531dd03649`，连续前缀 SHA256 为 `bb59973dbb59739cc1d1cc2f666b1f54001c5b906e92cb73de073a95925dd892`。

### 性能方法和首次结果

Release CTP 6.7.13，锁定 Rust 1.100.1，测试 allocator 为 mimalloc，固定 CPU。A 从 `bb82f4a` 的独立归档编译，仅接入可比测量代码及实际已传递依赖的 DataEngine。B 为新标准-only，C 为新扩展-only，D 为新双订阅。每个固定输入包含 3,600 帧和 60 个窗口，末 OI 无效的窗口为 6 个。C 和 D 各产生 60 个标准、54 个自定义事件。定时和 allocator 编译分别执行。计时组每 profile 每层 12 个样本，A/候选执行顺序交替。分层以直接同步 DataEngine 应用与聚合 sink 为边界，涵盖 Core 内存 Cache 的真实写入。

首次 A/B 测量中，聚合路径吞吐中位数从 809,674 降至 715,238 帧/秒；应用 Core 后从 796,261 降至 697,605 帧/秒。单帧中位数变化约 +3%，吞吐样本跨度较宽。A 到 B 的摄入分配保持每 3,600 帧一次，首次窗口存储申请从 672 到 736 B。B 的收线分配与 A 一致。首次 C/D 聚合收线各产生 540 次、37,152 B 分配，应用 Core 后各产生 1,525 次、102,936 B 分配。定位到 canonical `DataType` 的 owned metadata 被逐输出克隆后，改用锁定 Nautilus 提供的共享 `Params` 并在订阅入口缓存 canonical 对象。

既有 Release 标准路径 soak A/B 各运行 12 合约 × 20 个业务日，864,240 帧，通过。两组每 series 最大 pending 均为 2，总保留容量均为 240。第 20 日末 RSS 分别为 21,868 / 29,924 KiB，进程 HWM 分别为 22,172 / 30,332 KiB，两组生命周期 soak 均退出 0。进程 RSS 包含可执行文件及运行时，当前记录不能归因到某个字段。

最终标准路径 Release 复跑退出 0，耗时 7.79 s，第 20 日末 RSS 为 30,728 KiB，HWM 为 31,140 KiB。240 轮订阅生命周期及既有投影计时/分配探针均退出 0。扩展路径增加 12 合约 × 20 个合成业务日 × 5 周期的双订阅长跑，含 864,240 帧、14,880 个扩展及 4,080 个窗口末 OI 缺口。实际 Core Cache 对每条标准和自定义 series 检查最多保留 32 条，同时关闭的各周期逐条核对 LAST 和标准投影。Debug 和 Release 均退出 0，耗时分别为 128.82 s 和 9.06 s。每组最大 pending 为 2，保留容量 240。Release 末 RSS 37,924 KiB，HWM 38,360 KiB。日志为 `release-final-soak_data_projection_state.log`、`release-final-soak_data_subscription_lifecycle.log`、`debug-extension-soak.log` 和 `final-extension-soak.log`。

本地批准历史索引以 30,000 条已载入的窗口，按数量限制分别测量 2,000 次请求。单次查询在只读 provider 边界计时，范围查找、可见性检查及返回数据构造均计入。具体复跑命令如下。

```bash
cargo test --locked --offline --release --no-default-features --features ctp --lib \
    benchmark_approved_history_queries -- --ignored --nocapture --test-threads=1
cargo test --locked --offline --release --no-default-features --features ctp --lib \
    soak_data_projection_state -- --ignored --nocapture --test-threads=1
cargo test --locked --offline --release --no-default-features --features ctp --lib \
    soak_ctp_bar_projection_state -- --ignored --nocapture --test-threads=1
cargo test --locked --offline --release --no-default-features --features ctp --lib \
    soak_data_subscription_lifecycle -- --ignored --nocapture --test-threads=1
```

共享参数优化后复测如下。吞吐为每组 12 个样本的中位数。延迟为每个样本计算 P50/P99 后取中位数，单位 ns。

| 层 | 组 | 帧/秒 | 帧处理 P50/P99 | 收线与发布 P50/P99 | 收线分配次数/字节 |
|---|---|---:|---:|---:|---:|
| 聚合 | A | 775,877 | 1049 / 2692 | 100 / 464 | 0 / 0 |
| 聚合 | B | 807,153 | 1074 / 1557 | 156 / 453 | 0 / 0 |
| 聚合 | C | 809,902 | 1081 / 1205 | 382 / 754 | 216 / 19,980 |
| 聚合 | D | 787,846 | 1072 / 1217 | 385 / 785 | 216 / 19,980 |
| Core | A | 838,240 | 1052 / 1361 | 372 / 1254 | 2 / 5556 |
| Core | B | 810,172 | 1082 / 1604 | 400 / 1348 | 2 / 5556 |
| Core | C | 788,809 | 1068 / 2136 | 1037 / 3432 | 547 / 51,102 |
| Core | D | 799,083 | 1072 / 1367 | 1032 / 2797 | 547 / 51,102 |

B 对 A 的复测吞吐变化为聚合 +4.0%、Core −3.3%，帧处理 P50 分别增加 2.4% 和 2.9%。初测与复测的吞吐差异方向和幅度存在波动，复测单组最低样本从 43,873 至 770,816 帧/秒不等。现有样本支持量化热路径和收线成本，生产环境吞吐结论仍待更长的隔离负载。C/D 聚合收线分配由 540 降至 216 次，每合格扩展平均 4 次，分别对应 Nautilus 拥有的身份字符串与一次 payload Arc。实际 Core 含 Cache 的收线分配降至 547 次。标准-only 的收线分配保持与 A 相同，摄入阶段仍为每 3,600 帧一次分配。

四组的最大 pending 为 2。Core 模式标准缓存均为 32 条，C/D 的自定义缓存各 32 条，A/B 自定义缓存为 0。复测进程 RSS 中位数，A Core 32,052 KiB、B Core 40,696 KiB、C/D Core 41,160 / 41,176 KiB。样本日志和机器环境位于 `/tmp/ctpbar-evidence/benchmark-final` 与 `/tmp/ctpbar-evidence/benchmark-shared-params`，两次的分配、计时和 A/B long-soak 日志分开保存。

单线程 provider 独立查询首轮 P50/P99（ns），limit 1 的标准/扩展为 166/227 和 232/292，limit 32 为 323/374 和 1,655/3,035，limit 500 为 5,290/5,894 和 23,063/41,076。指标覆盖从内存批准索引取得 records 的成本。读取文件、Core 调度、并发行情影响和 native 端到端对照仍有独立验收缺口。

固定 CPU 的第二轮 provider 复测 P50/P99（ns），limit 1 的标准/扩展为 1,263/2,661 和 1,213/2,966，limit 32 为 1,298/1,644 和 5,750/10,885，limit 500 为 15,239/27,616 和 30,084/54,409。两轮均退出 0，测试总墙钟时间从 0.08 s 到 57.27 s，表明小样本易受进程调度影响。原始日志为 `history-benchmark.log` 和 `benchmark-shared-params/history.log`。

第三轮直接执行 Release 测试构件并采样进程峰值，退出 0。30,000 窗测试进程峰值 RSS 59,632 KiB，统计涵盖输入构造、索引装载和查询。limit 500 的标准/扩展 P50/P99 为 6,104/8,448 和 26,404/36,630 ns。进程 RSS 包含整个测试构件及运行时。命令测量记录在 `history-provider-resource.time` 与 `history-provider-resource.log`。

### 原生录制 Release A/B/C/D

固定 CPU 7，使用同一份 RB2701 下午原生记录，7,902 帧，使用回放工具默认分配器。A 以 `bb82f4a` 原始归档构建，仅在工具入口加 `engine.run` 墙钟测量。B、C、D 共用一个候选构件。C 仅发出 CtpBar 订阅命令，通过标准 Bar topic 旁听 Core 标准发布。C、D 的回调均核对 Core Cache。每组交错执行 4 次，分别保存构件摘要、命令退出码、CSV、墙钟结果和全进程峰值 RSS。

| 组 | `engine.run` 中位数 ms | 最小–最大 ms | 帧/秒 | 峰值 RSS 中位数 KiB |
|---|---:|---:|---:|---:|
| A | 48.856 | 44.942–54.054 | 161,741 | 31,024 |
| B | 47.944 | 43.939–52.958 | 164,817 | 31,446 |
| C | 48.932 | 47.807–53.284 | 161,489 | 31,922 |
| D | 51.723 | 45.180–55.772 | 152,775 | 32,038 |

构建、16 次运行及产物对账均退出 0。四组 118 根标准 Bar 逐字段一致，C/D 各 118 根 CtpBar，扩展包含 90 根分钟 Bar。B 对 A 的墙钟中位数下降 1.9%，C 增加 0.2%，D 增加 5.9%。样本区间重叠，单合约四次回放没有给出可复验的生产延迟阈值。计时包括 Core 回放调度、Cache、策略回调及其校验开销。全进程峰值包含原始文件读取与 CSV 导出。此项不测逐帧分配或延迟百分位，合成分层测量见上表。

本机证据为 `/tmp/ctpbar-evidence/native-profiles`、`native-profiles-summary.log` 和 `native-profiles.exit`。可用新目录复跑同一采集及两份源码构件。

```bash
CTP_BAR_RECORDED_OUT="$proof/release-recorded" \
    bash /tmp/ctpbar-evidence/run-native-profiles.sh
```

### 最终源码测试记录

下表记录最终源码的库测试和独立探针结果。Cargo 命令均采用上述离线环境及 `--locked --offline`。

| 执行 | 退出码 | 结果及日志 |
|---|---:|---|
| `cargo test --no-default-features` | 0 | 无 SDK 库 26、Calendar 12、撮合 fixture 5、integration 22，均通过，`current-full-none.log`。 |
| `cargo test --no-default-features --features ctp` | 0 | 最终复跑 556 通过、19 ignored，`post-soak-ctp.log`。 |
| `cargo test --no-default-features --features openctp` | 0 | 最终复跑 556 通过、19 ignored，`post-soak-openctp.log`。 |
| `cargo test --no-default-features --features ctp --lib` | 0 | 512 通过，17 ignored，`current-ctp.log`。 |
| `cargo test --no-default-features --features openctp --lib` | 0 | 512 通过，17 ignored，`current-openctp.log`。 |
| `cargo test --no-default-features --features arrow --lib` | 0 | 27 通过，1 ignored，`current-arrow.log`。 |
| `cargo test --no-default-features --features ctp,arrow --lib` | 0 | 最终复跑 513 通过、18 ignored，`post-soak-ctp,arrow.log`。 |
| `cargo test --no-default-features --features openctp,arrow --lib` | 0 | 最终复跑 513 通过、18 ignored，`post-soak-openctp,arrow.log`。 |
| `cargo run --manifest-path tests/core-consumers/Cargo.toml --bin market-consumers -- /tmp/ctpbar-evidence/market-consumers.json` | 0 | 锁定 Core consumer 探针通过，`core-consumers.log`。 |
| `cargo build --manifest-path tools/market-replay/Cargo.toml` 和上述三种撮合、JSON 两进程、RB2701 原生回放 | 0 | 优化后的原生 CSV 与首轮文件字节一致，`current-replay-build.log`、`current-ctp-bar-*.log`、`current-json-*.log`、`current-native-1216.log`。 |
| 双 SDK MD login timeout、projection recovery、LiveNode recovery 本地 SDK fixture | 0 | 六项通过，`fixture-status.tsv` 和对应 `*-fixture.native.log`。 |
| 双 SDK Provider lifecycle、discovery 本地 SDK fixture | 0 | 每套二项均通过最终隔离跑；首轮 CTP discovery 受不同 feature 共用 example 执行路径影响退出 1，使用 Cargo 实际构件路径复跑通过，`provider-isolated-status.tsv`。 |
| 双 SDK `cargo test --example node_data_tester instrument_capture::tests::` | 0 | 两套分别 3/3，`retained-instrument-capture-{ctp,openctp}.log`。 |
| `python3 -u tests/regression/run-native-command-fixture.py --family ctp` | 1 → 0 | 首轮 `startup-hosted-stop` 报 SDK Release 超时，固定 CPU 0–3 后重跑整组通过。六组单独的启动、中止、超时、回报和生命周期回归各退出 0。详见 `retained-trader-status.tsv`、`ctp-retained-commands.log`、`ctp-retained-commands-retry.log`。 |
| `python3 -u tests/regression/run-native-command-fixture.py --family openctp` | 1，续跑 0 | 首轮执行到 `cancel-retry` 时，子进程启动对账超时并退出 101。该场景固定 CPU 4–6 隔离复跑退出 0；从该场景按原有断言跑到组末也退出 0。六组独立启动、中止、超时、回报和生命周期回归各退出 0。详见 `retained-trader-status.tsv`、`openctp-retained-*.log` 和本机续跑入口 `/tmp/ctpbar-evidence/resume-openctp-native.py`。 |
| 双 SDK `python3 -u tests/regression/run-native-command-fixture.py --family FAMILY --persistence` | 0 | 隔离 Redis 上的两进程恢复，两套均通过，`retained-core-persistence-{ctp,openctp}.log`。 |
| `cargo test --release --no-default-features --test calendar_performance -- --ignored --nocapture --test-threads=1` | 0 | 1 通过，`retained-calendar-release.log`。 |
| 原有合成 Replay、all-projections、multi-load 12 和原有 storage 两进程 | 0 | `replay-{synthetic,all-projections,multi-load}.log`、`storage-{read,write}.log`。 |
| `python3 -m unittest discover -s tools/goldminer -p test_history_bars.py` | 0 | 7 通过，`current-goldminer.log`。 |
| `python3 -m unittest discover -s tools/goldminer` | 0 | 基准和候选各执行 97 项，均有 96 通过、1 跳过，`goldminer-full-base.log`、`goldminer-full-candidate.log`。 |
| 项目布局、allocator verifier 及原有 Data Python 对照工具 | 0 | `current-layout.log`、`allocator-verifier.log`、`fixture-status.tsv`。 |

复测构建保留 `Cargo.lock` 原有 355 个包的版本、来源和校验摘要，并新增 113 个可选依赖相关包条目。回放工具的 341 个原有包保持原版本、来源和校验摘要。工作树以 `bb82f4a` 交付，`main` 与 `origin/main` 跟踪引用领先 0、落后 0。主要实测日志完整性清单为 `/tmp/ctpbar-evidence/DELIVERY.sha256`。

### CtpBar 双合约行情与历史请求并发（2026-12-18）

基线 `4aca136`，Nautilus `930aa1a2`。使用本地 SDK、公开 `CtpDataClientFactory` 和实际 `LiveNode`。夹具先发送 rb2701、hc2701 各一条零成交竞价基准帧，再由 DataActor 发出五个历史请求。保留五个未完成请求时，通过受控屏障让 SDK 完成两个合约共四次实时回调，再恢复 Core 调度。

双 SDK 各通过 1 个专项。每套完成四个成功请求（两个标准、两个扩展，各两根）及一个越界失败。按各自请求 ID 核对类型、窗口、价格和 OI，关闭时 pending 清空。两个合约各收到三个有序 SDK 快照，各自产出唯一一根实时标准 Bar 和同源 CtpBar，成交量分别为 2、4 手，OI 分别为 1002、2002，Cache 保留对应各自末根。历史覆盖结束于夹具竞价开始，实时 Bar 收在受控连续阶段末尾。

| SDK | 原生 receipt 到 Actor（6 样本，ms） | 请求提交到终止（5 样本，ms） | 夹具同步（ms） |
| --- | ---: | ---: | ---: |
| ctp | 1.86–104.90 | 1201.45–1202.74 | 1195.83 |
| openctp | 0.69–100.27 | 1203.91–1205.10 | 1198.16 |

以上为双合约短场景的 Debug 观测，包含夹具等待和 Core 排队。CB14 的并发正确性已有证据，完整原生负载、长跑和生产环境性能仍待测。本批改动集中在验证入口。

运行 `python3 -u tests/regression/run-native-command-fixture.py --family <ctp|openctp> --md-history-overlap`，入口使用 `cargo test --locked --offline`。日志及校验摘要位于 `test_data/local/evidence/validation/ctp-history-overlap.977qimt9`。全量回归继续暂停。
