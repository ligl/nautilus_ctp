# CTP Adapter 上线清单

**当前公开执行客户端只读。** 生产 SDK 模式、账户登录与标准对账成功均不会打开报撤单入口。以下是普通投机期货的生产门槛；测试命令、运行计数及日志分别见[测试入口](README.md)和[当前验证记录](trader-checkpoint.md)。

| 门槛 | 当前有何证据 | 还须证明什么 |
| --- | --- | --- |
| SDK、正式直连与账户绑定 | 锁定头文件、供方包静态证据及隔离 SDK。标准 LiveNode 已用夹具验证认证、账户、预热和停机。 | 由经纪商核准 SDK/ABI、直连终端采集、账户与环境；在独立授权下完成目标柜台只读登录，核对投资者及资金账户 / CNY，确认 Core 实际应用账户报告。 |
| 生产报撤 | **阻塞**，非测试构建禁止原生发送。隔离夹具证明命令交付、拒绝与不确定结果处理，不授予交易权限。 | 明确首发账户、合约和操作；验证未决提交、停发、恢复和人工处置。先闭合适用经济事实，再单独批准生产发送。 |
| 标准对账及历史覆盖 | 双 ABI 夹具验证启动范围、迟到全成/部分成交、运行期双向与显式零仓。**没有原生仓位身份的启动双向持仓阻塞**，不同于运行期双向查询。 | 真实目标账户的原始委托/成交身份、原始费用、缺行语义及可验证历史窗口。不填造仓位 ID 或合成成交来消除差异。 |
| 可平量与冻结 | 夹具包括多个工作单、部分成交、撤单和迟到成交；原厂 SimNow 六所单手冻结/释放已有记录。 | 实际今昨仓/混仓分配、已有工作单和部分成交后的可用量；迟到成交后恢复依赖同会话、同原生委托及已交付累计量。 |
| 费率、保证金、资金与结算 | 有原厂日内费率与账户观察，仍无可覆盖目标范围的完整最终结算见证。历史原始费用缺失不能按零处理，普通平仓不凭仓位猜计费分档。 | 按目标柜台/账户、合约、交易日和费档核对逐笔与最终结算；先取得确认状态和账单作用域证据。只读连接不确认结算。 |
| 断线、重启与真实日切 | 双 SDK 有隔离的持久化恢复和会话失效测试。活动 Trader 路由失效后要求宿主重建会话并标准对账；只读重连不是执行恢复。 | 在目标环境演练停发、保存及恢复 Core 状态、核对未决命令、跨日、对账和重新就绪。Trader 多前置自动切换待实现，当前只接受一个 Trader 前置。 |
| 行情、日历与历史 | 可验证隔离 MD 恢复、Provider、标准与扩展 Bar 的同库查询，以及历史/实时接缝。随仓日历覆盖 2026、2027 年，品种时段覆盖依已知合约存续期确定。 | 对首发合约验证前置连续性、独立参考、历史窗口及交易日历；跨年使用经校验的年度日历。 |
| 容量及下游集成 | 旧 Release 有多合约负载和持续运行样本；最新 Debug 专项不能更新性能基线。Capitus 为独立消费者，已完成 CtpBar 离线 Catalog 接入验证及双 SDK 编译；见[专项记录](trader-checkpoint.md#最近离线专项回归2026-12-24)。 | 目标会话队列/见证保留、峰值与退出行为须以相同测量契约对比；下游须先统一所有 Nautilus crate 的版本和来源，再验证最小只读 LiveNode，不由 Adapter 单方宣布兼容。 |

## Execution 生产就绪复审（2026-12-26，Nautilus a9acb694）

从标准消费者复核剩余软件缺口。已有 Core `RetainUnresolved`、标准订单/成交/持仓报告和 reported Account 路径可以复用；以下按首发普通投机期货实施顺序排列，仍需独立柜台证据和交易授权。先限定账户、合约、委托类型、允许的开平偏移以及恢复范围，再确认该范围的准入。

| 优先级 | 现行路径与具体限制 | 下一阶段验收 |
| --- | --- | --- |
| P0（离线实现已收敛） | [启动报告](../../src/execution/reports/mass.rs) 的 `ensure_position_report_coverage` 保留缺行及无原生仓位身份的预计双向敞口限制；显式的单向/Flat 数量差异交给 Core。关闭合成纠正的 LiveNode 能先应用真实成交，再拒绝未解决的仓位差异。 | 在真实目标账户验证原始成交、费用及覆盖，以及宿主必须使用的 `generate_missing_orders=false` 和 `filter_position_reports=false` 配置。锁定 Core 的 `generate_missing_orders` 默认开启，factory 接口无法强制此全局配置；宿主必须显式关闭。 |
| P0 | [命令准备](../../src/execution/commands.rs) 的 `prepare_member` 和 `validate_recovered_commands` 仍固定 SHFE；[启动入口](../../src/execution.rs) 在隔离发送模式改用全账户 scope，native seed 强制检查所有历史活动单及逻辑持仓。 | 把标准报告 scope 与本次命令的物理/逻辑可用量、OrderRef 种子、工作单及费率证据独立验证。已验证范围内的命令不得因无关市场未证条件失败；真实账户无归属或不完整的事实继续限制受影响命令。保留首发市场约束直到取得该市场证据。 |
| P0 | [私有成交通道](../../src/execution/orders/witness.rs) 隔离本地 typed fill 允许 `commission=None` 并阻止后续开仓；[标准报告路线](../../src/execution/routing/delivery.rs) 必须构造已知手续费，失败由 worker 结束活动会话。锁定指南 TC-E89 要求无法构造费用时不消费成交去重键或终态，并由后续事实恢复。现有 typed 例外和整会话失效尚非同一已验标准行为。 | 明确真实费用无法表达时 Core 的风险与经济状态契约；用真实 Core 消费者验证无未知费用替代为零、无重复成交、晚到原始费可安全恢复。保留已观察的物理成交事实；未证明可修正已入账经济记录前不得把历史费率估算、填零或伪造撤销作补救。 |
| P0 | [TraderWorker](../../src/execution/worker.rs) 活动 report route 失效后释放会话；[报告任务](../../src/execution/report_tasks.rs) 可使用本代次本地选择器查询待确认单，但 `supports_order_status_query=false` 保留 Core 的未决处理，跨代次未确认身份仍无法关联。 | 同日已确认订单、未决提交、迟到回报、跨日缺失查询分别进行真实恢复。按原生身份与 Core 索引对账；只能证明部分查询能力时保留能力边界，不猜测重发或关闭。首发宿主演练停发、重启、标准对账及人工处置。 |
| P0 | [账户报告](../../src/execution/account.rs) 已消费 CNY Available 和实际冻结；Adapter 原生层尚无结算确认请求流程，费率预取也没有最终逐笔实收。 | 以正式柜台或 SimNow 仿真的实际结算状态、账户作用域、账单完整性、费用和保证金为输入，按[确认授权契约](../development/test-environments.md#生产与结算确认)实施最小 native admission。显式只读路径不确认结算。 |
| P1 | [订单见证](../../src/execution/orders.rs) 单代次本地订单含退休见证上限 4096，[命令尝试](../../src/execution/commands.rs) 本地/报告各 8192，[报告见证](../../src/execution/routing/witnesses.rs) 成交上限 16384、报告订单 4096。 | 使用首发峰值及整个交易会话测量保留量、队列压力与停发/恢复，保留迟到回报正确性。必要时研究有原生覆盖证据的安全回收，不能按订单终态或时间直接删除。 |

第一项已完成离线实施和标准 Core 验证。第二项须把已验市场/命令规则移入实际命令适用范围，而不是直接改动 `native_send_enabled`。第三至五项涉及真实外部经济事实与生产运行契约，未决部分需要后续证据或明确的 Core 表达限制。双向启动 gross 无 native position ID 的限制仍保留；首发限定范围须由账户实际状态证明满足。

## 宿主运行边界

CTP 专用 LiveNode 使用 `reconciliation: true`、`generate_missing_orders: false`、`filter_position_reports: false`、`reconciliation_lookback_mins: None`、`submission_recovery_policy: RetainUnresolved` 和有限的启动对账超时；若启用运行期 open check，不指定 lookback。多 Adapter 共用宿主时须评估全局合成订单策略。若启用周期持仓检查，启动延迟至少覆盖 `position_check_lookback_mins * 60` 秒；窗口超出当前会话时保留未完成状态及告警。详见[宿主配置与依据](system-integration-review-20261214.md#21-宿主-livenode-的权威成交配置静态复审补充)。

## 怎样解读回归门禁

- [根驱动](../../tests/regression/run-project-validation.sh)明确将生产执行和缺少原生仓位身份的启动双向恢复列为两项 `BLOCKED`。现有采集、真实行情、历史研究、标准对账遗留范围、原始身份/费用缺口、非空发送、迟到回报安全回收、真实日切和长会话性能是九个独立的延期标记。代码路径或隔离用例成功不能将其改判。
- [执行子驱动](../../tests/regression/run-execution-account-validation.sh)按每个 ABI 报九个已退役旧入口，共 18 次 `DEFERRED_STANDARD_RECONCILIATION`。标准流程对其中部分行为已有证据；不能将旧场景计为通过，也无需恢复旧业务账本。[逐项映射及边界](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/production-readiness.md#L32-L46)。
- 最近库专项与历史全量回归分开记录；最新双 SDK 历史并发已由 qcore 专项补验通过，真实市场经济事实和生产发送门禁仍待验。
- 先通过当前提交的离线回归，再按照[环境与授权约定](../development/test-environments.md)进行目标柜台验证、宿主联调和单独放行。真实或模拟前置连接、结算确认、实际报撤均不属于离线回归。
