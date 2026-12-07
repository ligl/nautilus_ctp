# Data 模块独立验收计划

状态：2026-12-07，用户明确要求暂停 Trader/Execution 功能验证。P4/P5 不推进。本计划覆盖 DataClient、原生 MD、Calendar、Replay、Nautilus 数据消费及数据性能；已存在的只读合约定义记录作为输入，不启动 Trader 前置，不验证资金/报单/撤单/持仓/对账。不修改 Nautilus Core。

基线：b9b24e8 用户报告 Rust 测试通过，固定 RB2701 1m Default/Hybrid 50/50、Zero 40/50。详见 [§52](ctp-bar-publication-refactoring.md#52-bounded-implementation-review-disposition)。同一 oracle 的重复运行不是独立市场证据。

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
bash validation-probes/run-data-validation.sh \
  target/test-environment-state/simnow/run-1795876578845917616-25/events.jsonl
```

脚本只运行 data:: 过滤的 Rust 单测、Calendar、market-consumers、market-replay 合成、研究脚本单测、release 热路径与 Calendar 基准，以及可选已有合约记录的固定原生回放。独立包均使用已锁定依赖，原生固定回放沿用既有脚本（其内部 Cargo 调用未带 --locked；锁文件变动将使 source-integrity 检查失败）。不运行 D1 全量账户/执行测试，不调用在线交易接口。原始输入文件相对仓库根目录，证据目录含 HEAD、环境、逐命令日志、退出状态及 SHA256SUMS；保留 deferred，不将未运行标记通过。

新增 release 微基准覆盖 raw、quote+depth+deltas+trade、五个 Bar 周期、全部投影四种订阅负载。预生成一小时 3600 帧整秒合成行情，固定价、逐帧正量、五档盘口变化，首个空撮合基线，验证输出计数与各周期数量守恒，执行一次 warm-up 和三次测量，输出 frames/s、单帧服务时间 p50/p95/p99/max。测量包含共享 ActiveMarket 投影、deadline 检查/收线和轻量计数 sink，以及 per-frame Instant 计时开销；不包含 SDK、回调复制、队列、Egress、DataEngine、实际网络延迟或进程内存，不作为实盘 SLA 或峰值性能证明。不设无依据的绝对性能阈值。下一阶段根据本地测量完善多合约负载、稀疏/活跃/突发分布和真实 MD->Core 路径测量。

## 关闭条件

各验收项须具备明确领域契约、独立期望值、可复核输入/输出、可追溯代码版本、异常反例及实际执行证据。未得到证据的能力维持待验，不因现有局部测试通过而扩大生产支持范围。性能基线必须区分 source clock、receipt clock、monotonic service time、queue wait、publication latency，不能将虚拟时间或跨时钟偏差当作测量结果。Trader/Execution 后续工作待用户另行决定。
