# 掘金历史 Snapshot 研究工具

独立研究工具，不是生产 Historical Provider。Python 3.11+；仅在线采集需要
GM SDK、pandas、six 和正常认证的掘金终端，离线转换、对账只使用标准库。
不改变 Adapter、Nautilus Core 或交易日历，不发送交易请求。

本页维护现行操作、输入约束和研究产物的解释规则。真实样本结论以[行情验收](../../docs/testing/data-acceptance.md)、[RB2701 实证](../../docs/testing/goldminer-rb2701-20261215.md)和[固定历史证据](../../docs/testing/history.md)为准；H2/H3/H4 均为离线研究工具，不是生产历史源。实际合格历史的持久化和消费见 [ctp-md-store](../ctp-md-store/README.md)。

## 一次完成采集/转换/生产回放/WH6 对账

从仓库根目录运行。掘金终端须已保存正常自动登录；如需要 WH6 对账，请在 WH6 加载目标合约历史周期。
目标部署：Ubuntu 宿主机 Linux Python 3.13、gm 3.0.193，KVM Windows
虚拟机运行并登录 Goldminer 终端。远程 RPC 尚待本机联调，现有历史采集证据
不代表新部署已通过。账号此前实测授权最近五个交易日；2026-12-16 19:51 实际成功下载当天已收盘日盘 Tick，
不能把早期“不含当日”的权限提示当作所有时段的普适结论。盘中历史可用性及刷新时点未验证，
不是永久免费承诺；最早自然日限制可能截断前一夜盘。不得绕过授权。

首次初始化本地配置后，日常只需一条命令：

```bash
python3 tools/goldminer/gm.py init-config  # 仅首次或配置变更
uv run --script tools/goldminer/gm.py run
```

脚本内置 uv inline metadata（Python 3.13、gm 3.0.193、pandas、six），
无需在每次命令重复声明依赖。默认 SHFE.rb2701，取上海自然日之前最近
三个交易日，从首场竞价开始到最后日盘收盘后 30 分钟。夜盘日期来自
本地交易日历；不使用星期推算。可用 `--days 1` 或 `--days 2`。
年度日历缺失或覆盖不足明确失败；不是自动延长权限或验证完整性的声明。
默认输出至 `test_data/local/evidence/validation/goldminer/run-<timestamp>`，
Git 忽略且不随默认 cargo clean 清除，CLI 以 umask 077 保存证据。

显式历史区间仍可复现：

```bash
uv run --script tools/goldminer/gm.py run \
  --symbol SHFE.rb2701 \
  --start '2026-12-08 00:00:00' --end '2026-12-14 15:01:00' \
  --from-day 2026-12-08 --through-day 2026-12-14 \
  --out test_data/local/evidence/validation/goldminer/research-dec08-14
```

日期是既有实验示例，新的在线采集需改为账号实际授权范围。已下载原始数据
则在显式日期 run 命令增加 `--ticks /path/to/gm-tick-evidence.tar.gz`，用
`python3 tools/goldminer/gm.py run` 代替 uv；不会调用掘金。离线输入必须明确指定四个日期/时间边界。也可用 `--wh6 /path/to/exported/csv-directory`
替代 WH6 安装目录。WH6 导出需 min1/min5/min15/min30/hour/day 六种原始周期；
同一目录内重叠记录必须一致。日内按 WH6 起点标签；RB 日线按交易日历定位，
只有最后连续阶段收盘坐标的日线可作收盘参考（不意味着结算最终性）。
阶段内或非最终阶段结束坐标标 forming_label，不作为已结束日线；无日历归属
标 unresolved_label。全部日线原始记录及归属留存 wh6-daily-labels.json。
请求范围内只有形成中日线时标 reference_forming；范围外形成中行仅留证。
同键可比较 OHLCV 冲突留存 wh6-conflicts.json，受影响窗标 reference_conflict。
存在冲突、未定位标签或请求内仅形成中参考时退出 2，不宣称完整一致性；
不取最新行、不使用回放值自动消歧，不改原始时间标签。此规则只针对已研究的 RB。
输出新目录，禁止覆盖旧证据。

```bash
python3 tools/goldminer/gm.py --help
python3 tools/goldminer/gm.py download --help
python3 tools/goldminer/gm.py convert --help
python3 tools/goldminer/gm.py replay --help
python3 tools/goldminer/gm.py compare --help
python3 -B -m unittest discover -s tools/goldminer
```

- download：实际合约，显式北京时间起止；2h 分页、达到 33000 行递归拆分，
  保存所有原始分页及 SHA256。允许非递减时间戳，保留页内同时间戳的全部行
  及源顺序，不补造毫秒。仅在请求共享端点两页的整组记录按内容、顺序、重数
  完全一致时消除重复组；不一致则保留原页并失败，不猜测拼接。manifest
  记录 repeated_timestamp_rows；合并成功并不认证数据完整性。RB专用 convert
  仍要求严格递增及已研究的时间网格。含 pandas 的离线下载 mock 测试可用
  uv run --with pandas python -B -m unittest discover -s tools/goldminer 执行。
- convert：当前仅 SHFE RB，复用现有研究日历读取器；保留盘后记录，
  校验相邻累计量/额与 last_volume/last_amount；原接收时间未知，用源时间
  作为模拟时钟，不伪造 ACK 或柜台字段。只接受单 CSV 或含唯一 gm_ticks.csv 的 tar。
- replay：真实完整 CTP Trader Instrument 查询 JSONL，使用
  [market-replay](../market-replay/README.md) 的 recorded --daily，
  输出 1/5/15/30/60 分钟和 1D（period_minutes=1440）Bar。
- compare：按独立日历及显式请求范围生成固定窗口，不按实际发布 Bar 数量
  缩小样本；请求之外标 outside_request，双方缺失不当作通过。
  退出 0 表示对照范围全部匹配；1 表示差异；2 表示不完整或执行错误。
  输出逐根差异、各周期计数和输入哈希。
- run：依次执行上述链路，保存 download/convert/replay/compare 和（如需）wh6。
  不连接 CTP 柜台，不修改生产配置。

## 已有研究证据及限制

以下是历史样本观察，不是当前运行指令或权限承诺。原实验文本保留在[固定版本](https://github.com/ligl/nautilus_ctp/blob/b36768c48ac2b4efbd4afcd1c243a696c3634cd5/tools/goldminer/README.md#已有研究证据及限制)，后续验证见[专题证据](../../docs/testing/goldminer-rb2701-20261215.md)。

样本观察见[2026-12-08 至 12-14 留样](../../docs/testing/history.md#goldminer-早期留样2026-12-08-至-12-14)。历史快照不具有原始接收时间，不能验证真实发布时延；账号历史授权只代表当次实测，原始行情和 Token 均保存在本机 Git 忽略目录。日志分享前检查脱敏。

## 本地合约元数据发现

`run` / `replay` 可省略 `--instrument-capture`（或传 `auto`）。依次在 `test_data/local/evidence`、`target/validation`、`evidence` 中搜索 JSONL，验证实际合约身份、请求终结及无错误响应；同一核心定义的候选选择本地最新文件并输出路径，发现冲突则要求明确指定。也可用 `INSTRUMENT_CAPTURE` 环境变量或显式路径。没有有效证据时明确失败，不连接柜台、不伪造合约定义。Rust 回放仍负责最终解析及领域校验。WH6 路径和 Tick 文件在昂贵的回放前检查。

## WH6 可延后对账

`run` 不再强制指定 WH6。显式 `--wh6` / `--wh6-root` 优先；未指定时读取非空 `WH6_ROOT`，否则复用 WH6 工具的项目 SMB 配置按需挂载，再检查项目 FUSE 挂载目录及其直接子目录，只有同时存在 `Data` 和 `WHData/CodeTable` 才接受；多个候选要求明确选择。不会自动使用仓库内旧 WH6 CSV。可显式 `--replay-only` 禁止发现和导出。没有 WH6 时继续转换及生产回放，保存 `run.json` 和 `replay/bars.csv`，以退出码 2 标记 DEFERRED（不是一致性通过）。后续使用 `compare --bars <run>/replay/bars.csv --wh6 <CSV目录> --start ... --end ... --from-day ... --through-day ... --out <run>/compare`，无需重复下载或回放。显式无效路径仍报错；WH6 导出失败也保留已完成回放证据。

## KVM Windows 终端及本机 Token

Windows 虚拟机内启动 Goldminer 并完成正常登录。用 `ipconfig` 查看实际
IPv4 地址（建议稳定 DHCP 地址），用 PowerShell 的
`Get-NetTCPConnection -State Listen -LocalPort 7001` 检查 RPC 监听地址。
若终端仅监听回环地址，需要在虚拟机内核实厂商支持的远程访问配置；不得
仅凭端口探测声称 SDK 已连通。仅允许 Ubuntu 宿主机访问所需 RPC，避免
向外网开放端口，不关闭防火墙。工具不启动虚拟机、终端或修改网络规则。

在线 download / run 按以下优先级读取终端地址：

1. `--serv-addr 192.168.122.100:7001`（示例，替换实际地址）。
2. 环境变量 `GM_SERV_ADDR`。
3. Git 忽略的 `config/goldminer.local.toml` 中的 `serv_addr`。

地址必须明确配置，不隐式回退本机。SDK 在认证前调用
`gm.api.set_serv_addr`，TCP 探测只检查监听可达，真实 history 请求验证
认证和权限。无法连接时明确失败，不自动启动或反复登录终端。
远程监听、SDK 返回的服务地址及历史查询权限仍须实际联调确认。

Token 与 serv_addr 统一存放在仓库根目录的 config/goldminer.local.toml（0600、Git 忽略），与年度日历生成器共用同一配置读取及校验。
init-config 无回显输入 Token。环境变量 GM_TOKEN 可覆盖。旧版用户需重新
init-config，确认可用后删除 config/goldminer.local.token；不再读取旧 Token 文件。
不要将 Token 写入命令参数、Git 跟踪文件或研究清单。
离线 --ticks、convert、replay、compare、audit 不读取掘金配置、不连接终端；
WH6 对账仍可能按独立配置访问 SMB。

## 生产回放诊断审计

新 run 自动在回放成功后、WH6 对账前生成 `audit/summary.json` 与 `audit/missing_windows.csv`。既有 run 可离线执行 `python3 tools/goldminer/gm.py audit <run-directory>`，不下载、不连接掘金终端、不编译 Rust、不重复回放。审计记录各交易日首末累计量、首场/二次竞价与盘后正差、六周期诊断、CSV 发布量与诊断一致性、固定请求窗口缺失及源数据与回放诊断量的差额。保留原始证据哈希。不将缺少的窗口自动认作零成交或不完整，不自动解释诊断差额，不宣称 WH6 或生产一致性通过。输出不覆盖旧审计；可用 `--out` 指定新目录。

<a id="2026-12-15-回放研究"></a>

## 回放基线与历史研究

[RB2701 证据与复市衔接研究](../../docs/testing/goldminer-rb2701-20261215.md)：三个完整业务日的六周期成交量独立复算与失效原因、窄范围修正候选及待验收边界。不得把 DEFERRED 的 WH6 对账计为通过。

### 同输入修正前后回放

`replay --baseline <old-run>/replay` 先核对旧 provenance 中 Snapshot 和 Instrument 两个 SHA256，与本次输入不一致即拒绝；运行后逐键比较 OHLCV（不比较模拟发布时钟 ts_init），输出 `baseline-comparison.json`（逐键新增/缺失/变化和各周期量、根数）。退出 1 表示原有效 Bar 缺失或 OHLCV 变化，0 仅表示原有效 Bar 无退化，不表示新增 Bar 已被 WH6 验证。必须使用独立 `--out`，不覆盖旧证据。

WH6 自动 SMB 初始配置：参见 [WH6 工具](../wh6/README.md)，执行一次 `python3 tools/wh6/wh6.py init-smb` 保存项目内 WH6 配置，使用 rclone/FUSE 用户态只读挂载（工具不调用 sudo）。GM 在已有回放和审计保存后才尝试 WH6 挂载；挂载失败不丢失数据，也不误报通过。


<a id="calendar-数据源探测2026-12-16"></a>

### Calendar 数据源探测

正式日历生成和发布前验收独立由 [CTP Calendar Generator](../ctp-calendar-generator/README.md) 维护；以下只是研究探针。

从仓库根目录运行 `uv run --script tools/goldminer/calendar_probe.py --years 2025 2026 2027 --extra SHFE.au2306`。沿用 GM 本地配置，按六所逐年检查自然日覆盖和年内相邻交易日期，抓取当前期货代码及按批请求的实际月份合约时段。extra 单独检查到期合约能否查询，不代表历史时段生效日。输出目录内 summary.json 记录各项结果，原始日历、时段及筛选前代码列表分别保存。任一查询或结构检查失败返回 1。失败时仅保存 SDK 异常类型，不能直接判定权限不足。零退出仅表示所测结构一致，不能证明品种完整、节前夜盘、竞价阶段或历史有效期。探测脚本仅用于研究，未生成或发布日历。

正式 Python 生产端可独立部署，只交付候选 TOML 目录。消费端发布前必须对同一候选目录运行已有 Rust `ctp-calendar --root <目录> check`（TradingCalendar::load），缺少校验程序或校验失败不得发布。可追加 `check --coverage SHFE RB 2026-01-05 2026-12-30` 检查指定范围。加载成功不能证明外部事实完整。

## 原生 CTP 与 GM 原始 Snapshot 双源对账

独立离线入口 `compare_snapshots.py`。先验证真实重叠样本的源时间、
累计量额、OHLC/Last、OI 及 L1 价格/数量语义，避免用转换后同形的 CTP
记录反证 GM 自身。研究入口接受 SHFE、INE、DCE、CZCE、CFFEX、GFEX
实际期货合约，按其交易所、品种和业务日选择已维护的单一日历阶段。
默认 continuous；可显式指定 --phase auction_ordering 或 auction_matching。
区间左闭右开，不跨阶段、不含阶段结束端点或盘后统计。夜盘依据日历的
night 锚点，跨午夜仍使用同一业务日；不重写 CTP ActionDay。
郑商所三位合约的完整交割年依赖已完成的原生 Instrument 查询，不猜年代。
所有市场（含 RB）都保留实际亚秒标签，不以半秒网格作为输入前提；
非零亚微秒精度暂拒绝，不截断。竞价空观测、字段异常或日期冲突不算通过。
六所研究入口不意味着六所已经实证通过，也不扩展 RB 专用生产回放转换。
需要原生 MD events.jsonl、同一实际合约的原始 gm_ticks.csv（或含该文件的
历史归档）、成功结束的 Trader Instrument 查询作为身份绑定（--instrument-capture auto 默认仅从本地证据发现，支持行情中
空 ExchangeID，不把空标识直接猜作 SHFE）。选择一条原生 connection；
不使用 GM convert 产生的 synthetic snapshot，不将不同仿真/真实行情源
默认视为同一个市场。不联网、不读取 Token、不运行或修改 Adapter。

示例（替换三份输入路径及实际重叠时间；例中业务日为 12-14）：

```bash
python3 tools/goldminer/compare_snapshots.py \
    --native /path/to/native/events.jsonl \
    --gm /path/to/gm_ticks.csv \
    --instrument-capture /path/to/instrument/events.jsonl \
    --symbol SHFE.rb2701 --trading-day 2026-12-14 \
    --start '2026-12-14 09:01:00' --end '2026-12-14 09:10:00' \
    --out test_data/local/evidence/validation/goldminer/native-compare-20261214
```

- `timestamp-groups.jsonl`：原生 ActionDay/UpdateTime/UpdateMillisec 与 GM
  created_at 的精确源时间组，比较原始共同字段序列和重数；同时间戳不删除、
  不补毫秒、不自动纠偏，不采用任意数值容差。Native ordinal 为 JSONL 行号，
  GM ordinal 为 CSV 数据记录序号（不含表头）。原生 receipt 仅保留作证据，
  不参与源时间对齐。
- `counter-groups.jsonl`：以累计量/累计额为独立诊断坐标，报告双方唯一
  状态的字段差、源时间差，以及多记录时的 ambiguous_counter_group。
  不宣称相同累计值必然是同一交易或同一网络帧；不自动选择多个候选。
- `report.json`：输入及日历/所见 sidecar 的 SHA256、实际比较范围、
  单侧观测、时间/量额/receipt 回退、连接事件及目标交易日 ActionDay 分布。只比较双方观测源时刻
  范围的交集，边缘未覆盖单列；即使两侧相等，完整性仍为 NOT_ESTABLISHED。
  sidecar 哈希不是其内容真实性或源端连续性的认证。输出目录必须不存在，
  不修改原数据。退出 0 表示观测时间组一致且未发现所检查的回退；
  1 表示差异或观察到回退；2 表示无观测交集或输入错误。

原生记录为不可改写事实。单侧 Snapshot 只是差异，不能自动归因丢包或
供应商损坏；历史 GM 记录不得伪造原生 receipt、SDK 字段、订阅或连接证据。
后续若真实重叠样本证明可用，再设计带来源和证据的独立历史补齐副本，
保持原始采集不可变；不得用 1m/1D Bar 反造不存在的原生快照。
在此之前不提供自动 repair、不开放 Historical Provider，不改变 Live
Bar/TradeTick 补发或重新打开已发布窗口的契约。

离线回归：`python3 -B -m unittest discover -s tools/goldminer`。

### 2026-12-16 固定半秒标签假设（显式研究选项）

Owner 当日19:51收盘后下载 SHFE.rb2701 13:30–15:00 的 7899 条 Tick
（GM 3.0.193），与同日 SimNow simulation 原生 MD 连续阶段 7899 条记录
按原始顺序逐条比较，11个共同字段全部一致（86889/86889），源标签差
GM−CTP=+500ms 7899/7899，移动比较坐标后 7899 组全等。
原生观察范围为 [13:30:00,14:59:59.500]；GM 为
[13:30:00.500,15:00:00]。原始时间戳组差异不能解释为丢包。
这是单个合约的日盘连续阶段（非竞价、夜盘、收盘后统计及其他交易所），
不能直接推广为所有 GM 数据的生产映射。两源一致也不证明交易所原始完整性。

可在原对账命令附加 `--gm-label-offset-ms 500`：
原 `report.json` 与时间戳/计数对账保持原始语义，另生成
`alignment-report.json`、`alignment-groups.jsonl`。以同一原生半开窗口，
GM 查询标签窗口整体加给定偏移（包含本例15:00标签，不裁剪两侧不匹配边缘）。
只改变独立比较坐标，不修改 GM 源时间、原记录或模拟 receipt。
退出码此时针对显式假设：0=HYPOTHESIS_MATCHED（非空、全部记录顺序、
字段、时差、重数严格匹配且无所检查回退），1=不匹配，2=无观测或输入错误。
默认无偏移参数，原出口状态不变。暂无生产时间映射、修复授权或自动补齐。

### 多合约对账批次

`compare_batch.py` 是显式联网研究入口：使用同一个已完成的原生 MD
capture，逐合约下载历史 Tick，并复用 `compare_snapshots.py` 离线比较。
每个合约保留下载日志、manifest 和独立比较报告；下载超时或身份缺失
不会阻止其余合约。下载区间向外取整以覆盖全部显式标签假设；
验证 manifest 的身份、范围与合并文件 SHA256。不指定 `--offset-ms`
时只做原始时间组研究；可重复指定假设（例如 `--offset-ms 0 --offset-ms 500`），
每个假设均单独比较完整请求窗口，未匹配的假设不会改变原始标签。
批次 summary 中 MATCHED 只表示一个所检验假设匹配（无假设时仅观测交集
一致），不认证源完整性。退出 0 表示各合约都有匹配结果，1 表示至少一个
存在差异且无缺失/错误，2 表示错误或无观测。所有状态均不授权自动修复。

以用户已完成的 2026-12-16 日盘九合约原生采集为例，RB2701 已单独研究，
其余八个合约可在 Goldminer 历史服务可用时执行：

```bash
uv run --locked --offline --project tools/ctp-calendar-generator \
    python tools/goldminer/compare_batch.py \
    --native test_data/local/evidence/captures/simnow/run-1797397310034017870-71628/events.jsonl \
    --symbols SHFE.rb2709 INE.sc2701 DCE.m2701 DCE.jd2709 DCE.y2709 CZCE.MA701 CFFEX.IF2701 GFEX.ps2701 \
    --trading-day 2026-12-16 \
    --start '2026-12-16 13:30:00' --end '2026-12-16 15:00:00' \
    --offset-ms 0 --offset-ms 500 \
    --out "test_data/local/evidence/validation/goldminer/native-batch-$(date +%Y%m%d-%H%M%S)"
```

上例只研究实际重叠的日盘连续区间。若合约身份查找失败或 GM 返回
权限/标识异常，保存原始下载结果或日志，不猜测 GM 合约别名。


### Python 模块名约束

本项目离线研究实现位于 `goldminer_tool.py`；内部 Python 导入使用
`import goldminer_tool`，不得使用 `import gm` 引用项目工具。
`gm` 是掘金 SDK 的模块名，部分 SDK 环境可能在解释器启动阶段已加载
该命名空间。`gm.py` 仍保留原命令行入口及旧离线直接加载兼容层，
无需修改已有下载/回放命令。在线调用仍使用 SDK 的 `gm.api`。

### 已下载批次的离线差异研究

`study_batch.py --batch <native-batch-directory> --out <new-directory>`
复用已下载的 native/GM 数据，校验原始 SHA256，不调用 SDK。
相同字段状态的多重集交集、全序列子序列存在性及仅在双方唯一出现的
状态对用于区分数量、顺序与时间标签差异；另报告排除成交额或三个
价格字段的显式诊断投影，以及已有固定偏移假设下唯一时间组的
逐字段差值与成交额比例。GM 标签窗口含已下载的边界余量。
这些诊断均不证明快照身份、源端完整性或字段可修正性；不自动
归一化字段、移位、补齐或修改任何原始文件。输出 `study.json`。

`study_batch.py` 还报告唯一完整状态锚点之间的 GM 多重集额外状态：
只有区间内 CTP 是 GM 的有序子序列时才计入，边界余量和未解析区间
单列。显式研究选项 `--price-grid SYMBOL=CAPTURE` 以原批次的合约
查询文件 SHA 校验 PriceTick，检查价格距离最近合法刻度的残差不超过
min(1e-12, PriceTick/1e6)；`--turnover-multiple SYMBOL=CAPTURE`
检验原生成交额乘以该合约 VolumeMultiple 的假设。原始状态报告
始终保留，变换仅用于比较键。精简结果写入 `audit-summary.json`，
完整报告仍为 `study.json`，两者均不授权修复。

### H2 离线历史行情候选清单

`plan_completion.py --batch <existing-batch> --out <new-directory>` 只读
已有完成的原生/GM 证据，必须为每个合约明确提供原批次 instrument capture：
`--instrument SYMBOL=CAPTURE`（精确状态）、`--price-grid SYMBOL=CAPTURE`
或 `--turnover-multiple SYMBOL=CAPTURE`（仅显式比较键假设）。
可用 `--expected-batch-sha256` 固定已审查的批次 summary。仅接受连续阶段，
验证原批次 scope、native/GM/合约/日历/sidecar SHA，以及 GM 下载 manifest
和原页 SHA，拒绝时间/累计量额/receipt 回退、非法领域价格或缺少观察。

对双方唯一且顺序一致的状态锚点之间的每个区间，求所有完整有序嵌入的
最早/最晚可行位置；不枚举嵌入。每条原生或 GM 记录在
`<symbol>/decisions.jsonl` 恰好有一个决定：

- matched：唯一锚点或所有完整局部嵌入均强制的状态配对；不是网络包身份。
- ambiguous：状态有可行对应位置但无法确定配对，给出带同值/顺序约束的范围。
- extra_candidate：该 GM 行在局部所有完整嵌入中均不可能配对，
  并另外判定它位于哪两个原生记录之间是否唯一；真实 native time 仍 UNKNOWN。
- edge_unverified：首尾无双方锚点的边界记录。
- unresolved：无足够锚点、锚点逆序或局部原生序列不是 GM 有序子序列。

同状态重数更多但无法确定究竟哪条额外，不选择某次出现；summary 单列
ambiguous_extra_multiplicity。每个候选夹在共同锚点中，记录锚点累计计数
差（比较键单位）及原始行引用、原始标签、原生真实 receipt（GM 不填）。
`<symbol>/manifest.json` 包含输入和工具文件哈希、策略、范围、输出 SHA
与按来源的全记录统计；根 `summary.json` 为精简结果。输出是候选清单，
不是可回放流或修复后的行情，不推导 native timestamp、receipt、逐笔或 Bar。
退出 0=候选清单生成且无未解析区间（边界仍未确认），1=存在未解析状态，
2=输入/校验错误；单个合约错误不阻止其余合约。任何状态都无修复授权。

### H3 离线候选时间审计

在 H2 真实生成成功后：

```bash
python3 -B tools/goldminer/audit_candidate_times.py \
    --plan "$PLAN" --expected-plan-sha256 "$PLAN_SHA256" --out "$OUT"
```

要求固定 H2 summary SHA、决策清单 SHA 和原始输入 SHA；不调用 SDK。
只接受 CANDIDATE_ONLY 的连续阶段。按原始请求窗口中点划为两半，
报告各半所有确定状态对之间精确 source label 差（微秒）。
检查第一半常数偏移是否被第二半拒绝；一致也不是时间语义证明。
对确定额外行给出假定同一单调原生标签序列下的前后邻居条件闭区间，
及第一半观察偏移集合中落入区间的值数量。绝不将其视为真实时间；
模糊额外重数保持无行级归属。输出每合约 report.json、
candidate-time-bounds.jsonl 及总 summary.json；不输出新行情。
退出0仅表示诊断成功，2表示输入/校验失败；每合约独立报告。

H3 时间审计同时报告 `conditional_minute_membership`：在同一单调
原生标签序列假设下，候选的全部可能原生标签是否落入单个半开分钟，
及采用精确 :59.500 特殊坐标例外时的条件结果。使用完整连续阶段
结束，检查区间内部特殊坐标（例外可以非单调）；不是将最后
500ms 全部平移。第二种仅对应当前原生 SHFE 特定品种研究规则，
其他品种是诊断假设；全部结果均非生产 Bar 归属或 OHLCV 认证。

### H4 首个独立历史 Bar 研究入口

`history_bars.py download` / `audit` 支持 SHFE RB 或 DCE Y 实际月份合约和一个
已收盘业务日，需要对应交易所及合约的完整原生 instrument capture。前者使用 SDK history
60s/1d，显式无复权、不填充，分别保留 JSONL、查询范围、SHA 和失败
类型；后者仅离线读原始证据及独立 WH6 min1/day CSV。按固定计划
窗口、SDK 带时区 bob/eob 与 WH6 起点明确比较 OHLCV；缺失、重复或
冲突不通过；日线只对当前明确收盘标签条件比较，其他标签留证。
完整分钟时另外对照 1m 合成 vs GM 1d。OBSERVED_MATCH 不是最终性、
覆盖、可见性或生产授权；DIAGNOSTIC_ONLY 不代表匹配。产物不
合成 CTP Tick、不输出 Nautilus 数据集，退出0为工具执行成功。

#### DCE 豆油（Y）取证

使用具体合约（例如 `DCE.y2709`），不要使用主连或指数合约。必须提供
成功完成的真实 Trader Instrument 查询，且合约有效期覆盖目标业务日。
价格网格取该定义的 PriceTick；2026-04-10 豆油最小变动价位发生过变化（[大商所通知转载](https://www.sdicfutures.com.cn/annc/business/20318.html)），
不得用当前定义为变更前的数据补造历史网格。工具只能核对输入定义与合约
身份、存续日期，不能证明定义所有属性的历史生效时点。

在仓库根目录、已配置 GM 和 WH6 的授权环境执行。下列示例只读外部历史
数据，不连接 CTP 柜台。每次为一个已收盘业务日，`INSTRUMENT` 必须是
上述原始查询文件，`RUN` 为新输出目录；`--market` 指定已核对的 WH6
实际 Data 子目录（用 `wh6.py catalog` 发现，不猜目录或内码）。

```bash
symbol=DCE.y2709
day=2026-12-16
# INSTRUMENT=/path/to/verified/trader/events.jsonl
# WH6_MARKET=<actual WH6 DCE directory>
# RUN=/path/to/new/evidence-directory
mkdir -p "$RUN"
uv run --locked --offline --project tools/ctp-calendar-generator python -u \
  tools/goldminer/history_bars.py download --symbol "$symbol" \
  --trading-day "$day" --instrument "$INSTRUMENT" --out "$RUN/download"
# 该业务日按仓库 DCE 日历的夜盘锚点是 2026-12-15。
python3 tools/wh6/wh6.py export y2709 min1 day --market "$WH6_MARKET" \
  --since 2026-12-15 --until "$day" -o "$RUN/wh6"
python3 tools/goldminer/history_bars.py audit --symbol "$symbol" \
  --trading-day "$day" --instrument "$INSTRUMENT" \
  --download "$RUN/download" --wh6 "$RUN/wh6" --out "$RUN/audit"
```

日历哈希取 DCE 自身 schedule.toml 和年度文件；有夜盘的常规业务日
计划 345 根 1m，休市不补 Bar，节后无夜盘的常规日盘计划 225 根。
WH6 同合约重复行即使 OHLCV 相同也标为 duplicate，不覆盖、不去重；
OHLCV 和 OI 分别比较，OI 缺失、非法、冲突均不得填零。
`OBSERVED_MATCH` 仅代表符合候选时间标签条件的 GM/WH6 OHLCV 对照一致，
不保证 OI、真实接收时点、结算或生产覆盖。Y 现阶段拒绝
`--native-replay`（既有原生 recorded 路径及其 CSV 未准入 DCE Y，也缺少
CSV 内合约身份）；后续原生证据另行设计验收，当前生产 CTP Bar 白名单不变。
