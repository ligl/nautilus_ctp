# 官方 CTP 单 SDK 收敛：场景迁移与证据边界

> 本页保留 [c59d69b](https://github.com/ligl/nautilus_ctp/tree/c59d69b52de05c0cd1cb99318813b9aa49e15e28) 阶段的实施计划、实际结果及复现命令。后续工程取消了可选 SDK 构建及 `ctp` feature；下方历史命令与无 SDK 构建记录只对应原提交，不是当前验收入口。当前使用 [SDK 与精度](../development/ctp-binding-selection.md) 及 [测试入口](README.md)。

## 决策及比较基线

生产与原生 ABI 唯一目标为锁定官方 CTP 6.7.13；没有 SDK 的公共模块、独立 md-store、默认精度与 high-precision 保留。Nautilus 仍为消费者与领域契约权威，不修改上游 Core。移除第二套绑定及为其服务的生命周期补丁、配置和工具，不引入兼容层，也不把在线替代柜台的行为写成官方 CTP 语义。

比较源码固定在 [614b3c19](https://github.com/ligl/nautilus_ctp/tree/614b3c19ae28e87b32ab8fd5610d5f038002d9ab)，含最新 unresolved submission recovery 修改；该提交并不等于已运行完整验收。迁移前最近完整离线记录为 [33799d6 / qcore，2026-12-27](https://github.com/ligl/nautilus_ctp/blob/614b3c19ae28e87b32ab8fd5610d5f038002d9ab/docs/testing/trader-checkpoint.md)：默认精度 Debug，14/14 外层命令 EXIT_0，9 DEFERRED、2 BLOCKED；两 ABI 各 583 个 Rust 测试通过、21 忽略，各 72 个原生全命令夹具实例；Execution/Account 31 个命令 PASS，旧协议 18 DEFERRED，MD Recovery 11/11，Provider/历史并发均有该提交的证据。这是当时的测试数量，不是业务场景数量，更不能作为本轮结果。新版本实际结果单独追加到[当前检查点](trader-checkpoint.md)。

| 分层 | 迁移前 | 单 SDK 收敛后 |
| --- | --- | --- |
| 构建与 ABI | CTP / OpenCTP 两个互斥 feature，分别对应官方 6.7.13、兼容 6.7.2；Linux 原生工厂分别为 MD 四/三参数、Trader 二/一参数 | ctp 单一原厂 SDK；保留真实版本门禁、来源核验及原厂工厂生产模式参数；仍有无 SDK / 独立存储和两个精度选择 |
| 生命周期 | 两套 ABI、第三方回调静默期启发式 | 原厂 SDK 调用与真实 Release 完成事实；会话代次、回调、SPI/流目录的安全所有权与释放门禁保持 |
| 采集及测试 | SimNow 两环境、TTS、LocalCTP；两套 native fixture、重复库/工具构建及恢复矩阵 | SimNow 两环境、原厂 native fixture、独立 raw SDK 采集、Market Replay、Redis；保留通用网络故障场景和确定性测试，不把在线实验加入默认离线回归 |
| 实际证据 | ABI、SDK 本地加载、在线柜台观察、原生业务事实及 Core 回放各有独立记录 | 历史记录不删除或重算。新证据分别列官方 ABI fixture、真实官方运行库、SimNow 在线或正式柜台；这四层不能相互替代 |

## 场景级核对

下表描述迁移前证据及单 SDK 版本的覆盖入口和预期判据。**此表是源码覆盖和验收计划，不宣称本次新版本测试或在线柜台通过。** native 指用官方 ABI 头文件编译本地 C++ SDK fixture、由真实 Adapter/LiveNode 消费；不是官方供方库端到端或真实柜台。已有有效场景、断言、数据和历史报告按其实际语义保留，冗余 ABI 重复实例不重复计为不同业务场景。测试实际结果见检查点。

| 场景 | 原有证据及适用范围 | 官方 CTP 覆盖／迁移 | 仍需官方实际柜台或独立实证 |
| --- | --- | --- | --- |
| 登录、认证、启动和关闭 | 两 ABI native、原厂 SimNow 只读查询、旧 TTS 连接与释放；兼容 ABI 特有静默期启发式不是原厂行为 | 原厂工厂签名、版本拒绝、会话代次、释放正常/超时/失败不复用；只读 LiveNode fixture、MD 登录超时、Provider session | 期货公司核准包及真实终端认证、真实库加载和释放 |
| 订单生命周期 | native 命令 C++ callback→Adapter→Core，原厂模拟另有独立样本 | run-native-command-fixture.py 默认全命令；保留公开生产只读及隔离命令权限 | 实际提交、拒绝、未知提交、查询、目标账户与券商权限 |
| 部分成交及撤余 | 既有 native r1-partial；LocalCTP thin-partial-control 曾全部成交 4 手，并非严格部分成交证明 | 保留 native 部分成交、撤余、晚到成交、真实 Core 去重及 canceled-fill recovery；不将盘口深度等同限制撮合量 | 实际部分成交后撤余，核实回报、成本与剩余额 |
| 重复、迟到、乱序、竞争 | 原生交易/委托重复、即时返回与私有回报冲突、receipt/private fill；旧 TTS QUICK/RESTART 特定样本对照 | --command-races、--receipt-fill、--runtime-canceled-fill、--periodic-canceled-fill、--working-recovery；保持真实成交、状态、费用与身份不变量 | 不假定回报完整，实际同会话与跨会话身份及真实迟到终态 |
| 冻结、释放、可平量及平仓档位 | 原厂 SimNow 六所单手冻结/释放；native 多工作单、撤单、部分成交；LocalCTP 清仓编排不等于 Adapter 业务 | 保留按桶分配；新增 --dated-inventory 两独立日期快照、16 个 SHFE 多/空今昨覆盖组合、错误/超额/普通平仓拒绝、独立冻结→成交→释放及双合约混仓；不恢复 LocalCTP 清仓编排 | 原厂实际混仓、并发冻结、部分成交后释放及时序；不由夹具推导交易所扣减顺序 |
| 手续费、保证金、账户报告 | 原厂六所费率、冻结、账户/结算样本；双 ABI 账户报告及异常费率范围、估算/原始费用恢复 | 保留 reported Account、--settlement-cents、--rate-admission、--startup-scope；未知费 fail-closed，正式生产只读。LocalCTP 资金/清仓实验的基础事实由 native 和官方 capture 覆盖 | 特定账户同合约/日/费档逐笔真实费用、申报费、混合平仓及最终账单；累计 Commission 非逐笔 Fill 费用 |
| 结算确认 | 原厂仿真 m2701 seed 单独授权确认并两次开仓，仍缺最终账单；旧 TTS 非官方结算 | 保留原厂采集及现有结算状态检查、run-m3-path.sh / verify-m3-path.py 明确授权路径；公开 Adapter 只读，离线不确认 | 实际仿真及目标账户按清单验证业务日、确认状态、investor/资金账户/CNY、完整账单 |
| 单合约、多合约跨日 | TTS 6.7.11 两合约今转昨但投资单元差异拒绝及 RESTART exit139；LocalCTP 可控日期并非实际日切；原厂仿真留样无完整新日 | --dated-inventory 合成前后完整日期快照，--persistence / --rollover-identity 跨进程 Redis 常规及 raw-ID 复用；active 缺失不推断终态 | SimNow 仿真真实 Trader day 增加时只读观察、独立验证跨日及结算；API 7×24 及固定时间戳回放不可替代 |
| QUICK / RESTART、未决提交 | TTS 6.7.11 同日两组样本 QUICK 0、RESTART 2，原生身份已审计；官方离线恢复；比较基线最新未决提交保护 | 六个两进程 --persistence 场景（含 --unconfirmed-restart empty/ambiguous），保留标准 Core 恢复、缓存/身份、费用和未决，不伪造终态或重发 | 实际官方 QUICK/RESTART 本日查询和私有流、断线未决恢复；仅连接或数量相等不证明回报覆盖 |
| Redis 恢复 | 迁移前两 ABI 实际独立 Core/LiveNode 进程、loopback Redis | --persistence 保留隔离 Redis 及跨进程恢复；没有 Redis 则 DEFERRED，不以内存假实现替代 | 生产配置、宿主重建与标准对账、实际长期存储 |
| MD/Trader 断线重连 | 旧 TTS 启动、运行时、全部下线、登录超时及长 soak 独立历史；原厂证据分层 | run-md-recovery-validation.sh 只跑原厂 ABI，三项 native（login-timeout、projection-recovery、live-recovery）；Trader lifecycle 保留；通用 ctp-front-faults.py 保留原厂 fixture 与显式 SimNow | 实际官方库、目标网络时序、恢复新鲜度/完整性、长时故障 |
| 查询、登录、订阅超时 | Provider、MD lifecycle、Trader 报告超时；原厂实际大目录 25 秒超时并补查 | 原厂 native Provider discovery/lifecycle、批次超时/取消、512 有效、10,000 期权拒绝、未知交易所与回滚；MD 登录/订阅及 --report-continuity、--runtime-timeout-recovery、启动/运行中 abort | 实际限流、大查询、前置恢复及超时后的新请求 |
| 行情恢复及历史并发 | 旧双 ABI 云端 UnixDatagram EPERM 失败、qcore 后续补验通过；两合约/五个历史请求、四实时回调 | --md-history-overlap 保留完整及缺失覆盖、每合约同源标准/扩展 Bar；Provider、MD Recovery、Replay、Catalog、Core 标准指标等；新提交重新执行 | 实际行情连续性、独立参考、尾延迟和完整阶段；若云仍 EPERM 列未验及本地补验 |
| Market Replay、历史和 md-store | 旧双 ABI 重复回放、Provider；无 SDK 常规/高精度独立持久化 | run-data-validation.sh、run-data-closeout.sh、data_end_to_end（原 market-replay 的端到端断言现归入集成测试）、ctp-md-store 独立测试及 Recorder/reconcile/aggregate 契约；不改变原始 CtpBar 数据 | 各目标品种实际完整历史、原生覆盖、发布边界；回放非真正逐笔还原 |
| Hot path 性能 | 旧 Release、M5 比对、alloc 测试属对应版本与输入证据 | 原厂单 ABI 消除兼容判断，不新增热路径分配、动态分发及请求；保留 hotpath-alloc、Release、投影/日历/Soak、M5，按相同契约重新比较 | 实际 SDK RTT、目标峰值、宿主尾延迟及长期运行 |
| 网络故障及 raw 采集测试 | 旧故障工具名含退役环境但由官方与本地夹具共享；旧采集库 TTS11/SimNow23/LocalCTP6 通过 | ctp-front-faults.py 保留原厂网络代理、离线 C++ fixture、显式 SimNow 两环境；共用 raw collector 测试（含原 TTS ingress/race）保留，LocalCTP 专用模拟及清仓编排退役；基础事实由原厂 native（含新增日期库存）承担 | 外部网络故障与实际库时序必须独立授权实测；解析器成功非柜台事务 |

## 保留的历史证据与禁止外推

- 旧 OpenCTP 6.7.2 供方包：HTTP 下载 ZIP 与两个 Linux 库的 SHA、版本字符串、导出符号、预处理后头文件 token 和宏相等均有[原记录](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1564-L1577)，其模拟库 ABI 构建通过不等于实际供方库动态加载、释放或登录。旧运行模板的哈希来自 ctp2rs 内置原厂 6.7.2，不是 TTS 供方库认证。[旧模板](https://github.com/ligl/nautilus_ctp/blob/614b3c19ae28e87b32ab8fd5610d5f038002d9ab/config/test-environments/tts-7x24.example.toml)保留于历史。
- 旧 TTS 6.7.11 真实日切：[固定原记录](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1094-L1174)包括预检、seed（rb2701 多、hc2701 空，各一手）和同日 QUICK / RESTART。20261214→20261215 两合约今转昨，但明细投资单元与 seed 不同、CARRY_DETAIL 拒绝；后续 RESTART SIGSEGV exit139，无完成采集，未定位根因。不能删除、改写为通过或继承给官方 SDK。
- 旧 LocalCTP 源码、采集、故障注入及可控输入保留在[收敛前提交](https://github.com/ligl/nautilus_ctp/tree/614b3c19ae28e87b32ab8fd5610d5f038002d9ab)。它不是实际交易所结算或限流证明；专用账户清仓、兼容 ABI 接入不再是工程功能，基础验收判据不可删除。有价值确定性缺口由官方 ABI fixture 补足，不实现独立 CTP 账本。
- 原厂 SimNow 真实证据按实际交易日及账户解释：[仿真 m2701 seed 与同日 observe](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1154-L1180)最后可证为今多两手、无挂单冻结、WAITING_FOR_NEW_TRADER_DAY，未证明新日。两种 SimNow 分别适用于仿真业务和接口测试，不可替代实际结算。见[服务时间与环境](../development/test-environments.md#simnow-environments)。
- 私有证据目录、旧 SDK 包、配置和账户日志保留本机原有内容及来源，不由退役源码或模板删除动作修改。历史 Git 链接不包含本机原始 capture。

## 当前验收入口

统一从 [测试入口](README.md) 进入。常规 bash test.sh --full、阶段性能 bash test.sh --full --release 均仅包含官方 SDK 与保留离线路径；HEADERS_CTP 是可显式提供的官方头文件目录。默认精度、高精度、无 SDK、独立 md-store、独立采集、store CLI 与回放集成测试、严格 Clippy/格式及锁文件一致性按实际运行结果报告。通用故障注入脚本可单独选择 SimNow 环境参数；真实运行库加载及官方、SimNow 在线验证须明确授权和实际输入，不能因本次离线验收扩大生产权限。

## Capitus 下游影响（本任务不修改）

检查 Capitus develop [4db4239a](https://github.com/ligl/capitus/tree/4db4239a77a0e531b8e460452929476133726c6b)，根清单与锁固定 Adapter [12cb1bcc](https://github.com/ligl/nautilus_ctp/commit/12cb1bccae698ce4fdce132c0007ed3a226313d1)，不会被新提交自动改变；后续升级才执行下游迁移。

- Capitus 删除映射的 openctp-replay、node/openctp、openctp-tick、openctp-live；保留 ctp-bars/md-store/no-SDK、ctp、ctp-replay、ctp-node、ctp-tick、ctp-live、high-precision。
- 影响根 Cargo.toml/Cargo.lock/README、Data Cargo.toml/README/src/lib.rs、Node Cargo.toml/README/src/{lib.rs,main.rs,backtest/experiment/input.rs}/tests/{ctp_warmup.rs,ctp_live_fixture.py}、Prism Cargo.toml/README/src/{live.rs,live/session.rs,native/live_page.rs,native/setup.rs,native/tests.rs,tick.rs}/tests/{ctp_tick_replay.rs,tick_backtest.rs}、docs/validation/README.md 的现行命令。历史记录不改写。
- Node 的 ctp_live_fixture.py 已有不一致的旧 Adapter pin 341d00a，且依赖旧故障注入脚本名和 resolve_headers(family)；升级须从真实锁定 revision 取得固定脚本并迁移导入、函数签名，保留成功、部分覆盖和超时用例。官方 CtpFrontConfig.production_mode 是下游公共接口，保留。
- Struxis Debugger 通过本地 Capitus 间接锁定旧 Adapter，无直接第三方 SDK feature；需在 Capitus 升级后核对锁和实际依赖图的版本一致性。未动下游，也未宣称新 Adapter 已获 Capitus 集成验收。

## 2026-12-27 实际验收与复现

实际结果与明确未验项见 [单 SDK 收敛验证](trader-checkpoint.md#ctp-single-sdk-validation)。基于 `614b3c19` 的收敛实施为本地验证提交 `0e2145b`，实施检查后仅加入格式化新增测试、能力说明和严格静态诊断所需的机械清理；核心执行、原生 ABI、行情语义及依赖 pin 不变。完整 offline 驱动唯一非零项为云端 UnixDatagram 权限限制；不可把它、历史 TTS 的跨日结果或延期项计作原厂通过。

运行的主要验收入口（在根目录，锁定依赖已经 fetch；全部为离线本地验证）：

```bash
bash test.sh --full
cargo test --locked --offline --release --no-default-features --features ctp
cargo test --locked --offline -p nautilus-ctp -p ctp-md-store --no-default-features --features nautilus-ctp/md-store
cargo test --locked --offline -p nautilus-ctp -p ctp-md-store --no-default-features --features nautilus-ctp/ctp,nautilus-ctp/md-store,ctp-md-store/ctp
cargo test --locked --offline -p nautilus-ctp -p ctp-md-store --no-default-features --features nautilus-ctp/ctp,nautilus-ctp/md-store,nautilus-ctp/high-precision,ctp-md-store/ctp,ctp-md-store/high-precision
cargo test --locked --offline -p ctp-md-store --no-default-features --features high-precision
cargo test --locked --offline --features high-precision --test data_end_to_end ctpbar_paired -- --exact --nocapture
cargo test --locked --offline --manifest-path tools/ctp-capture/Cargo.toml
cargo clippy --locked --offline --manifest-path tools/ctp-capture/Cargo.toml --all-targets -- -D warnings
cargo clippy --locked --offline --workspace --all-targets --all-features -- -D warnings
cargo test --locked --offline --release --no-default-features --test calendar_performance -- --ignored --nocapture --test-threads=1
python3 tests/regression/run-m5-baseline.py --repeats 3 --cpu CPU
python3 tests/regression/run-hotpath-alloc.py --repeats 3 --cpu CPU
```

以上性能驱动的 CPU 参数替换为实际可用的同一个核；旧基线用旧驱动的 `--family ctp`，同机、同 allocator、同 workload、同 pin。补充交替 AB/BA 五轮直接运行已编译的 Release 测试程序，避免 Cargo 编译干扰；原证据定义 32 个时延测量组、46 个分配 key。Release 三项 soak 分别直接执行已编译的同一 CTP libtest 的 `data::tests::{soak_data_projection_state,soak_ctp_bar_projection_state,soak_data_subscription_lifecycle}`（`--exact --ignored --nocapture --test-threads=1`），不与性能计时重叠。

工程复杂度：原厂 ABI 工厂分支由两组变为一组；删除仅兼容 SDK 所需的回调静默启发式等待与分支，保留 release 资源所有权和原厂生产模式。独立 Capture 的 Rust 文件由 23 个减少到 17 个，9,577 行减少到 7,287 行（约 -23.9%，含相关格式整理）；3 套 SDK feature、3 个可执行入口收敛为固定官方 SDK 的一个入口。默认驱动删除重复 ABI 执行，不删独立有效的场景；新增日期库存及迁入 collector race 用例。完整修改/删除清单可从基线和交付提交的 Git diff 获得。

补验所需真实环境仍只有实际需要的官方前置、实际交易日、账户及原始经济事实；当前未访问任何外部柜台、未使用真实账户报撤单或确认结算。
