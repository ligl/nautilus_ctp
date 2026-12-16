# Native SDK 原始回报采集

此独立工具由历史 TTS 探针迁移，默认完整测试不构建、不启动它。在线连接必须经明确授权并仅使用已核对的测试环境。现存旧实验模式及共用代码暂保留以避免未经验证的代码切割，不属于当前验收或推荐使用入口；历史命令见 [归档 README](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/validation-probes/tts-probe/README.md)。注意：2026-12-12 已修正采集器及示例配置中与 Cargo.toml 不一致的旧 revision 标签，当前 pin 为 f5d1e32；历史记录不得回写或升级为当前构建证据。当前采集器尚待本地重新编译及离线 SDK smoke，运行前须核实实际 ABI、配置、库哈希与记录身份。

该工具使用固定版本 ctp2rs 和 TTS 6.7.11 原生库直接连接前置。它为后续 CTP → Nautilus 映射提供真实输入，没有接入 Nautilus Engine，因此结果不能作为 CTP 业务兼容性结论。

原生 API 创建及回调逻辑已抽到 `src/lib.rs`，此前供[历史节点工具](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/validation-probes/tts-node/README.md)使用；本CLI的执行范围不变。旧连接记录保留抽取前源码指纹，新节点记录登记共享库指纹。

所有命令在仓库根目录执行。先按[环境记录](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/environment-preparation.md)准备 SDK；配置中的库 SHA-256 必须匹配。工具独立锁定依赖与 SDK features，避免与 SimNow 6.7.13 混用。

```bash
export CTP_API_INCLUDE_DIR="$PWD/test_data/local/sdk/tts/6.7.11/build-include"
export LIBCLANG_PATH=/usr/lib/llvm-18/lib
export CARGO_TARGET_DIR="$PWD/target/tts-probe"
CARGO_BUILD_JOBS=2 cargo build --locked --manifest-path tools/ctp-capture/Cargo.toml
cargo test --locked --manifest-path tools/ctp-capture/Cargo.toml
```
不读取账号的连接测试：

```bash
timeout 45s target/tts-probe/debug/nautilus-ctp-tts-probe config/test-environments/tts-7x24.example.toml --connect-only
```

## 只读测试

已配置本机凭据文件时，在子 shell 中载入它。探针使用 `CTP_TTS_USER_ID` 和 `CTP_TTS_PASSWORD` 环境变量。

```bash
(
  umask 077
  source config/test-environments/tts-7x24.local.env || exit 1
  timeout 210s target/tts-probe/debug/nautilus-ctp-tts-probe config/test-environments/tts-7x24.example.toml --read-only
)
```

也可交互注入凭据，输入值不写入 shell 历史。

```bash
read -r -s -p 'TTS user: ' CTP_TTS_USER_ID
export CTP_TTS_USER_ID
read -r -s -p 'TTS password: ' CTP_TTS_PASSWORD
export CTP_TTS_PASSWORD
timeout 210s target/tts-probe/debug/nautilus-ctp-tts-probe config/test-environments/tts-7x24.example.toml --read-only
unset CTP_TTS_USER_ID CTP_TTS_PASSWORD
```

依次执行 Trader/MD 登录、资金、持仓、订单、成交查询。可选环境变量 `CTP_TTS_INSTRUMENT` 指定一个当期可查询的合约，额外执行合约查询和首个行情快照采集。未指定时不订阅行情。查询完成只表示收到对应请求的结束标志，不表示跨查询原子快照、账户非空或恢复已经正确。只读模式不报单、撤单或结算确认；此包仍保留与旧实验共享的其他模式，禁止默认调用。

指定合约时，设置 `CTP_TTS_QUOTE_COUNT=20` 可连续采集20条原始快照。单条等待窗口为25秒，多条为60秒。达到条数或超时即结束，超时保留已收到的快照和实际条数，结果为 `FAIL`。未设置条数时仍采集首条快照。

设置 `CTP_CAPTURE_POSITION_DETAIL=1` 可在只读模式额外查询持仓明细。回调记录包含开仓日期、明细数量、已平数量、套保属性、投资单元、成交和特殊持仓类型。默认保持原查询序列。[今昨重建验证](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/close-reconstruction.md)

在指定 `CTP_TTS_INSTRUMENT` 的只读采集中，设置 `CTP_CAPTURE_FEE_RATE=1` 会在合约查询后请求该合约的手续费率。回调记录开仓、平仓和平今按成交额及按手费率，以及交易所、投资者范围、投资单元和业务类型。[实收成交恢复与费用验证](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-execution-replay.md)

两套模拟 SDK 的只读采集均支持 `CTP_CAPTURE_MARGIN_RATE=1` 和 `CTP_CAPTURE_TRADING_PARAMS=1`，分别采集指定合约的投机保证金率及人民币柜台交易参数。保证金率查询需要指定合约。[实际保证金核对](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-native-unknown-submit.md)

每次运行在 `test_data/local/evidence/captures/tts-7x24/run-*/` 创建独立 MD/Trader 流目录、`events.jsonl` 和 `summary.json`。回调数据在返回前复制，保留空数据、错误码、request_id、is_last 以及原始开平/持仓方向字段；队列溢出使运行失败。记录中的资金/价格使用字符串，尚未进行 Nautilus 数值及无效值转换。账户以 A 代称，密码和原始错误文本不写入工具事件；原生 SDK 的流文件仍应按本地账户数据保管。硬超时或进程异常退出可能没有 summary，不能当作通过。

此工具不接入 Nautilus，采集数据供离线回放、原生语义研究和对账验证使用。

## SimNow 6.7.13 探针

本机旧 SimNow 私有配置先运行 `python3 -B config/test-environments/migrate-local-configs.py`，见[配置说明](../../config/test-environments/README.md)。在线运行前先读[环境命名与开放时段](../../docs/development/test-environments.md#simnow-environments)。`simnow-7x24.local.toml` 是7×24 测试环境 API 测试（非全天开放），`simnow-simulation.local.toml` 是仿真环境。下面的通用7×24 测试环境示例仅用于其服务窗口内的接口验证；真实收盘、日切、结算研究须选择仿真环境，不能用7×24 测试环境回放行情替代。

SimNow 与 TTS 共用回报采集器，分别构建对应 SDK 的二进制文件。在仓库根目录执行。

```bash
CTP_API_INCLUDE_DIR="$PWD/test_data/local/sdk/simnow/6.7.13/build-include" \
LIBCLANG_PATH=/usr/lib/llvm-18/lib CARGO_TARGET_DIR="$PWD/target/simnow-probe" \
CARGO_BUILD_JOBS=2 cargo build --locked --offline --manifest-path tools/ctp-capture/Cargo.toml \
  --no-default-features --features simnow --bin nautilus-ctp-simnow-probe

timeout 20s target/simnow-probe/debug/nautilus-ctp-simnow-probe \
  config/test-environments/simnow.example.toml --sdk-smoke
```

SDK smoke 校验两组库的哈希，创建、注册回调，在本机回环 TCP 前置执行 Init 并观察两端连接后释放 MD 和 Trader API。不连接柜台、不登录、不报单；不验证 CTP 协议握手。在线运行需要在 `config/test-environments/simnow-7x24.local.toml` 填写同一环境的两个前置及明确的 `production_mode`。只读模式还需账户字段。填入 AppID 和 AuthCode 时先认证再登录，二者留空时直接尝试登录。

```bash
timeout 210s target/simnow-probe/debug/nautilus-ctp-simnow-probe \
  config/test-environments/simnow.example.toml config/test-environments/simnow-7x24.local.toml --read-only
```

用 `--connect-only` 可以单独验证前置连通。可选 `CTP_SIMNOW_INSTRUMENT` 增加合约查询和首条行情采集。运行目录在 `test_data/local/evidence/captures/simnow/`。[本地验证结果](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/simnow-sdk-smoke.md)

指定合约后可用 `CTP_CAPTURE_FEE_RATE=1` 采集费率。可同时设置 `CTP_CAPTURE_FEE_EXCHANGE=SHFE` 在请求中带交易所，响应仍保留 SDK 的原始字段。[费率范围与复查](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/simnow-read-only.md)

### P3.8 同连接静默采样

`--market-data-only` 模式的 `CTP_SIMNOW_INSTRUMENT` 可为逗号分隔的不同实际合约ID；其他模式保持单合约语义。一次订阅、逐合约确认及终止回报后开始固定时长观察，所有回调写入同一个 events.jsonl。采集计数不包括确认前已写入日志的快照。零快照并不等于零成交，需同合约 WH6 及累计量额端点交叉确认。选择真实存在的远月合约，rb2709仅示例候选，先确认可订阅；活跃对照 rb2701。

```bash
CTP_SIMNOW_INSTRUMENT=rb2701,rb2709 CTP_CAPTURE_QUOTE_SECONDS=1800 \\
  cargo run --locked --manifest-path tools/ctp-capture/Cargo.toml \\
  --no-default-features --features simnow --bin nautilus-ctp-simnow-probe -- \\
  "$SIMNOW_SDK_PROFILE" "$SIMNOW_LOCAL_CONFIG" --market-data-only
```

## 6.7.13 原生实证（新增只读诊断，待本地编译）

本轮仅以 SimNow 原厂 6.7.13 为研究范围。使用现有 `--read-only` 模式，不启用任何历史 order experiment。原始记录继续留在本机私有目录。组合采集的 summary 记录实际 MD/Trader GetApiVersion 和已验证库 SHA-256，以及当前 binding pin；版本与库哈希并不证明全部 ABI 或柜台行为。MD-only 历史输出无 summary，不自动升级证据等级。

可选 `CTP_CAPTURE_NATIVE_DIAGNOSTICS=1` 记录登录后 GetFrontInfo 的 QryFreq/FTDPkgFreq（不记录地址），私有流处理前的序号，以及 Order/Trade 的原生 ID 字节、序号和订单时钟字段。序号不是已应用水位，两个流控数字的单位及共享范围仍须实证。OrderMemo/原始 OrderRef 的采集仍由原有显式开关控制，只读时仅观察已经存在的原生事实。不会因本开关发送报单、撤单或结算确认。详见 [实证复审](../../docs/testing/ctp-6713-native-evidence-review.md)。

## 持久化原始证据

默认 profile 使用 `test_data/local/evidence/captures/<environment>/run-*`，SDK 位于 `test_data/local/sdk/`，Cargo 产物仍在 `target/`。显式设置 `CTP_CAPTURE_SETTLEMENT_BODY=1` 且在 `--read-only` 模式指定 `CTP_CAPTURE_SETTLEMENT_DAY`，将在本次私有 run 下以 0600 创建 `settlement.body`。原有 `CTP_SETTLEMENT_BODY_PATH` 为显式替代路径，不与新开关同时使用，不得指向 Cargo 构建目录。未显式保存正文时仍只采集分片元数据。见 [证据存储契约](../../docs/testing/evidence-storage.md)。

### 手续费研究：仅查询，不订阅行情

`CTP_CAPTURE_QUERY_ONLY=1` 仅允许与 `--read-only` 同用。仍连接并登录 MD/Trader，执行原有资金、持仓、订单、成交及指定的合约和费率查询，但不订阅行情、不等待 tick。适用于柜台允许查询而行情静默的时段；不保证柜台非交易时段可登录。summary 记录 query_only=true，行情计数为零不表示行情验收。不开启报撤单及结算确认。

### 恢复本机 SimNow 6.7.13 SDK

`python3 tools/ctp-capture/restore-simnow-sdk.py` 优先读取历史 `~/Downloads/v6.7.13_20260225_trader.zip`（也可 `--archive` 指定），校验原包、原始成员及 UTF-8 构建头的历史 SHA256。默认原包不存在时，从锁定的 ctp2rs Git checkout 读取提交中的 Linux 6.7.13 库及 UTF-8 头；两库必须匹配历史 SHA256。后者只恢复构建头，不声称恢复原始头文件；原包如存在但哈希不匹配则拒绝，不自动降级。工具不联网、不执行 SDK、不覆盖不同的本机文件。恢复后仍需 build 与 SDK smoke。历史基线见 [ENV-PREP-001](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/environment-preparation.json)。

### 原厂 SDK 生命周期 smoke（当前 pin）

本机 4b96a33 原包恢复成功、12 个文件与历史哈希匹配、采集器编译成功，但 `--sdk-smoke` SIGSEGV，尚无原生调用栈。生产 Adapter 已使用显式 Release 及进程级 SDK 映射保留；SimNow 独立采集器原先走 ctp2rs 默认 Drop（先 RegisterSpi(NULL)、Release，再卸载库）。本次将 SimNow 采集器对齐到相同生命周期原则，保留调用者 SPI 至 Release 返回，且新增 hash / Create / RegisterSpi / GetApiVersion / Release / wrapper-drop 边界日志。TTS 与 localctp 的释放策略不改。此为有源码依据的生命周期修正，不是已定位 SIGSEGV 根因。依赖 libloading 沿用既有锁定 0.9.1，无需升级 binding 或改变 SDK 哈希。须重新编译执行 smoke；若仍 SIGSEGV，用 gdb 在相同离线命令下采集 `thread apply all bt`，不附账户凭据或上传 core dump。通过后再考虑只读连接。

### 2026-12-12：修正原厂 SDK smoke 的生命周期前提

Owner 在 1dac490 的 GDB 栈确认 MD Create、RegisterSpi 和两库 GetApiVersion 成功，随后 MD Release 在原厂 CThread::Join -> pthread_join(threadid=0) 触发 SIGSEGV。旧 smoke 从未 Init，故不是合法的线程生命周期验收；不归因于 dlclose 或 SPI 重复释放。新 smoke 仅绑定 127.0.0.1 的临时端口，执行 Init 并观察两条真实 TCP 连接（不提供协议响应），随后显式 Release。外部使用 timeout 约束进程运行；任何崩溃或超时均不算 PASS。SimNow 采集器另标记 Init 是否返回，失败的 pre-Init generation 保留 API、SPI 和库映射至进程退出并标记失败，而非调用已证实不安全的 Release。其他 SDK 家族和生产 Adapter 保持不变。新路径待本机编译/实测；TCP accept 不证明登录或业务兼容性，也未证明所有原厂 Release 场景。

### 本机 loopback 验收结果

bbd7834：Owner 报告两库版本一致、两个 loopback TCP accept、MD/Trader Release 及 SPI 析构成功，最终 PASS（run-1797080426381160367-209799）。SDK smoke 已通过，不等同线上柜台验收。手续费只读采集示例（已配置本机 SimNow profile，柜台服务时段执行）：

```bash
(
  umask 077
  unset CTP_CAPTURE_SETTLEMENT_DAY CTP_CAPTURE_SETTLEMENT_BODY CTP_SETTLEMENT_BODY_PATH
  CTP_SIMNOW_INSTRUMENT=rb2701 CTP_CAPTURE_FEE_RATE=1 \\
  CTP_CAPTURE_FEE_EXCHANGE=SHFE CTP_CAPTURE_QUERY_ONLY=1 \\
  timeout 210s target/simnow-probe/debug/nautilus-ctp-simnow-probe \\
    config/test-environments/simnow.example.toml config/test-environments/simnow-7x24.local.toml --read-only
)
```

原始证据留本机，不上传 local.toml、events.jsonl 或结算正文；使用 verify-ctp-6713-commission.py 默认 inventory 输出脱敏候选清单。

### SimNow 7×24 日内手续费研究（仅模拟，显式启用）

`--commission-test` 使用已存在的 one_lot 命令和查询代码，只允许 182.254.243.31:40001 / :40011、rb2701、独立 SDK profile 的 orders_enabled=true 及 CTP_CAPTURE_COMMISSION_TEST=1。要求无活动订单及冻结，rb2701 投机多头今仓为零；允许已有 SHFE 持仓（包括 rb2701 昨仓），每次开平仓验证其余持仓数量不变。按当前行情执行1手/2手开平，不自动结算确认；失败时不得直接重跑，应先只读查询持仓与委托、必要时手动清理模拟账户。采集包含私有账户/成交事实，只留本机。日内账户 Commission 不是逐笔结算手续费。若报单需要结算确认则按原厂拒绝结果记录，不自动更改账户确认状态。运行示例见 [费用研究](../../docs/testing/ctp-6713-commission-verification.md)。

2026-12-12 补充：4fbbde0 本机尝试被原全账户 flat gate 拒绝（orders_submitted=0）；已改为 commission-test 专用数量基线，试验关闭仅使用 CloseToday，不处理既有昨仓。任何不明变化均停止，不自动处理其他仓位。脱敏摘要独立核验各阶段持仓数量基线。

### SimNow 6.7.13 结算确认状态只读证据

在既有已授权的 SimNow 6.7.13 只读 profile 上，设置 `CTP_CAPTURE_SETTLEMENT_STATUS=1`、`CTP_CAPTURE_QUERY_ONLY=1`，使用原有 `--read-only` 入口。只新增 ReqQrySettlementInfoConfirm 请求27，不发送 ReqSettlementInfoConfirm，不报撤单。此 probe 限其原有 login user 同时等于 investor 和 funds account 的账户范围，明确请求 CNY；不同身份的账户不适用。输出 settlement_confirmation_status_query、settlement_confirmation_status 及 summary.settlement_status_query。回包记录 request/last/error、ConfirmDate、ConfirmTime、SettlementID、CurrencyID 和脱敏身份匹配关系；null 数据与完整终结单独保留。identity mismatch、空响应、缺字段或无证据不等于已确认/未确认；当前不自动解释状态。比较确认前、经操作者授权确认后的只读观察、同日重登、真实跨日；不为此报单。原始 logs 留本机，仅共享经审阅的脱敏摘要。候选尚未编译验证。默认自动确认的目标契约见 [正式环境设计](../../docs/development/test-environments.md)。

### 仅 SimNow 模拟账户的结算确认授权

原厂 ErrorID 42 = SETTLEMENT_INFO_NOT_CONFIRMED。默认手续费实验不确认结算。如果操作者确实同意确认该模拟账户的结算结果，可在 --commission-test 额外设置 `CTP_CAPTURE_COMMISSION_CONFIRM_SETTLEMENT=1`；该开关不适用于只读模式或其他环境，沿用固定7×24 测试环境前置及显式报单许可门禁。请求19须成功才进行实验，记录授权和确认回报；这不等于已验证结算正文。失败后先检查既有 run 的提交记录及持仓，不自动重跑。


### 动态计费额度：两轮只读查询对照

`CTP_CAPTURE_QUOTA_EVIDENCE=1` 仅支持 SimNow 6.7.13 已配置登录的 `--read-only`，同时要求 `CTP_CAPTURE_QUERY_ONLY=1` 和 `CTP_CAPTURE_NATIVE_DIAGNOSTICS=1`。沿用上文构建命令。以下是已有当日成交账户的只读实验，不报单、不撤单、不确认结算。默认 QUICK；第二次设置既有 `CTP_PRIVATE_REPLAY=1` 获取独立 RESTART 会话。仅在可登录且明确允许该仿真账户读查询时执行，避免并发登录；空账户或没有目标交易所成交只构成负面覆盖证据。

```bash
(
  umask 077
  export CTP_CAPTURE_QUOTA_EVIDENCE=1 CTP_CAPTURE_QUERY_ONLY=1 CTP_CAPTURE_NATIVE_DIAGNOSTICS=1
  unset CTP_PRIVATE_REPLAY CTP_CAPTURE_COMMISSION_TEST CTP_CAPTURE_COMMISSION_CONFIRM_SETTLEMENT
  timeout 210s target/simnow-probe/debug/nautilus-ctp-simnow-probe \
    config/test-environments/simnow.example.toml config/test-environments/simnow-7x24.local.toml --read-only
  CTP_PRIVATE_REPLAY=1 timeout 210s target/simnow-probe/debug/nautilus-ctp-simnow-probe \
    config/test-environments/simnow.example.toml config/test-environments/simnow-7x24.local.toml --read-only
)
```

```bash
python3 tests/regression/extract-ctp-6713-evidence.py --self-test
mkdir -p test_data/local/evidence/validation
python3 tests/regression/inventory-ctp-6713-evidence.py \
  > test_data/local/evidence/validation/ctp-6713-inventory.json
python3 tests/regression/extract-ctp-6713-evidence.py --quota-only \
  > test_data/local/evidence/validation/ctp-6713-quota-evidence.json
```

仅共享最后的 aggregate JSON（先检查）；不共享原始回调、账户身份或结算正文。两轮一致与回放集合匹配不是远端完整性证明，不启用生产额度。若无 DCE/CZCE/CFFEX 有效 scope，不能验证普通平仓计费额度。GFEX 单独验证规则。详见 [设计 §22](../../docs/design/ctp-exchange-rules-design.md)。


两轮额度诊断同时采集持仓的 OpenVolume、CloseVolume、CombPosition、TasPosition。分析脚本输出 position_counter_* 聚合计数，区分字段缺失、非法、特殊仓、数量矛盾、条件唯一/区间、与成交累计匹配/冲突；旧 capture 缺字段不补零。该诊断依赖普通期货 FIFO/计费模型等前提，不能代替柜台覆盖证明。具体推导见 [设计 §23](../../docs/design/ctp-exchange-rules-design.md)。


### 手续费率来源：精确合约 / 品种查询对照

在已授权的 SimNow 6.7.13 只读环境，沿用前述 Debug build 与 SDK smoke。显式指定实际存在的合约、原生品种代码及交易所；示例 rb2701/rb/SHFE，需确认运行时合约定义。不要启用其他交易实验或结算确认。新增开关 CTP_CAPTURE_FEE_PRODUCT 只在 query-only 且明确设置 fee-rate/ExchangeID/合约时接受。

```bash
(
  umask 077
  unset CTP_PRIVATE_REPLAY CTP_CAPTURE_QUOTA_EVIDENCE
  unset CTP_CAPTURE_COMMISSION_TEST CTP_CAPTURE_COMMISSION_CONFIRM_SETTLEMENT
  unset CTP_CAPTURE_SETTLEMENT_BODY CTP_CAPTURE_SETTLEMENT_DAY CTP_SETTLEMENT_BODY_PATH
  CTP_CAPTURE_QUERY_ONLY=1 CTP_CAPTURE_FEE_RATE=1 \
  CTP_SIMNOW_INSTRUMENT=rb2701 CTP_CAPTURE_FEE_EXCHANGE=SHFE \
  CTP_CAPTURE_FEE_PRODUCT=rb \
  timeout 210s target/simnow-probe/debug/nautilus-ctp-simnow-probe \
    config/test-environments/simnow.example.toml config/test-environments/simnow-7x24.local.toml --read-only
)
```

在本机 events.jsonl 中核对 instrument 查询(14)的 ProductID/ExchangeID、commission_rate_filter 与 commission_rate 请求16/116/216的全部回报：原生 InstrumentID、ExchangeID、InvestorRange、BizType、InvestUnitID、identity_evidence、六费率、error_id、is_last。先检查实际品种归属及请求完成；空响应与多行均保留，不能自动以品种默认补零或推断有效时点。只共享必要脱敏的费率响应，不共享全量账户/成交原始文件。当前生产代码仍不接受品种批量返回；验证依据见 [设计 §26](../../docs/design/ctp-exchange-rules-design.md)。


可选 `CTP_CAPTURE_FEE_EMPTY=1`（必须同时启用上述品种对照）在重复精确查询之后发送一次 InstrumentID/ExchangeID 均为空的只读请求（316）。不启用自动重试，不把空 selector 当作全市场费率查询。若原生查询错误，仍按原有保守策略停止，已写入的请求/即时返回码/回调保留。使用以下离线脚本仅导出脱敏费率观察；支持已完整写出 summary 的 FAIL capture，不能将部分观察解释为成功获取完整费率。

```bash
python3 tests/regression/verify-ctp-6713-commission.py --self-test
python3 tests/regression/verify-ctp-6713-commission.py --rate-scope-run "$RUN_DIR"
```

### M3 原生经济约束：先检查已有本机证据

无需新连接即可按六所复核现有原生 capture 的物理冻结、原生数量字段与既有计费状态诊断：

```bash
python3 tests/regression/extract-ctp-6713-evidence.py --self-test &&
python3 tests/regression/inventory-ctp-6713-evidence.py --self-test &&
mkdir -p test_data/local/evidence/validation &&
python3 tests/regression/inventory-ctp-6713-evidence.py \
  > test_data/local/evidence/validation/ctp-6713-inventory.json &&
python3 tests/regression/extract-ctp-6713-evidence.py --m3-only \
  > test_data/local/evidence/validation/ctp-6713-m3-evidence.json
```

只共享最后的 aggregate JSON（先检查），不共享原始日志或结算正文。native_constraints_by_run 分离原生 position/order 与历史费用证据，按市场统计匹配/冲突/覆盖缺失、混仓、多活动平仓、部分成交、同向冻结、原始四个数量字段及 SDK provenance。完整响应、时间和本地 quiet 切面只构成观察，不能证明远端快照原子性、实际计费额度或 Offset 限制。缺少目标样本即缺证；仅当实际需要并获授权时，再按上文已有只读模式补证。不新增报撤单或结算确认。

### M3 四所纯今仓费用判别（仅 SimNow 7×24）

新增 `--m3-commission-test`，固定7×24 测试环境 40001/40011、独立 orders_enabled=true profile、CTP_CAPTURE_M3_TEST=1、CTP_CAPTURE_NATIVE_DIAGNOSTICS=1，目标仅 sc2701 / m2701 / MA701 / IF2701。显式授权且独占模拟账户才运行。先精确合约/费率查询（当前 Close 与 CloseToday 必须有差档），确认目标全空、无全账户活动单/冻结/特殊仓，保留其他仓位数量；单手限价 Open 后只有实际确认一手纯今投机多头和同一新成交才发一手 CloseToday（INE）或 Close（DCE/CZCE/CFFEX）。采用实际最优对手报价，不人为制造成交或指定偏移价格。不自动确认结算。工作单仅取消本次命令的已证原生归属；任何失败停止，不自动重试或发送未证清理单。完整查询、同一交易日、本地 ingress 稳定切面、身份与成交归属检查、基线恢复和前后费率一致后才输出观察 marker。已有非目标仓不要求平仓，但必须可核对；失败可能留下模拟仓/委托，先人工只读检查，不能直接重跑。

按前文 build，运行 `cargo test --locked --offline --manifest-path tools/ctp-capture/Cargo.toml --no-default-features --features simnow --lib m3_commission` 和 `python3 tests/regression/verify-m3-simnow-trial.py --self-test`。明确接受上述模拟报撤单后，在仓库根目录 `bash tests/regression/run-m3-simnow.sh --execute`，串行四所且首个失败即停止，输出目录 m3-trades.*。仅分享各 JSON 摘要（不要上传原始 logs/flow/配置）。该出口是日内差分与候选估算观察，不是逐笔结算证明。0.005/手仅保留为历史诊断候选、不加入生产算法。只读重复/非零冻结/部分成交、今昨混仓、GFEX 差档、RESTART 有成交覆盖和最终结算仍须独立验证；不保证每个限价命令成交或出现工作单。工具候选尚待 Owner 本机编译运行。

#### M3 结算确认前置（2026-12-13）

首次 sc2701 实验收到原厂 ErrorID 42（SETTLEMENT_INFO_NOT_CONFIRMED）；SDK insert 已尝试一次，不能仅凭错误推断实际成交状态。新增批量只读 preflight，先检查四目标均无持仓、全账户无活动委托/冻结/特殊仓及完整同日查询，不满足即停止。若操作者同意确认**该 SimNow 模拟账户**的结算结果，重新构建后显式运行 `bash tests/regression/run-m3-simnow.sh --execute --confirm-settlement`；普通 --execute 保持不确认。脚本忽略外部遗留确认变量，只在上述参数存在且 preflight 通过后设置原有 CTP_CAPTURE_COMMISSION_CONFIRM_SETTLEMENT=1。每次新会话须收到请求19的成功终结才进入原试验；不代表已核对结算单，也不用于真实交易环境。任何失败仍停止，禁止盲目重试。本次工具修订待本机测试。

#### M3 post-command 查询截面竞态（2026-12-13）

INE sc2701 首次实际日内差档通过（Open 20 CNY，CloseToday 0）；DCE 1次 insert 后 query epoch 变化停止。新增仅 post-command 的最多3次完整只读 cut（新 request IDs），旧 dirty cut 丢弃，非本次订单与历史成交必须保持不变；不重发任何报撤单。初始 baseline 仍 fail-closed。旧失败 run 可直接用现有 verifier 输出新增脱敏 cut diagnostics（失败出口仍非0）。本机 rebuild/self-test 后可执行 `bash tests/regression/run-m3-simnow.sh --preflight-only` 检查残仓；若确认账户无活动单/冻结且四目标平仓，使用 `--execute --confirm-settlement --remaining` 跳过已验 INE，集中执行 DCE/CZCE/CFFEX。preflight 不证明失败前实际成交，若不通过先人工核查及仅清理确认归属的模拟实验残仓，禁止直接重跑。未验证远端原子性或真实结算。

#### DCE interrupted-open continuation

若当前仅有上一轮中断实验的 m2701 一手纯今多仓，使用 `--execute --confirm-settlement --remaining --resume-dce RUN SHA256`（RUN 为本机旧 capture 目录，SHA256 为其 events.jsonl 已观察哈希）。仅在同一隔离 SimNow 账户、同一交易日使用。原始 pre-command cut、原生 intent 与唯一新增 trade、费率、非目标仓与其他委托/成交必须和本次稳定查询一致；旧 dirty cut 不作依据。只有核验成立才提交一手 Close；不重新 Open。输出包含原 capture hash。失败仍停止并人工核对，禁止直接重试。常规入口全空限制不变。

#### M3 CFFEX 费用残差与 GFEX 差档筛选

DCE/CZCE/INE 已有纯今费率匹配实证，CFFEX 两腿残差约1.005 CNY；本阶段不重复报单。新增 SimNow-only `CTP_CAPTURE_ORDER_FEE_RATE=1`（仅 IF2701、--read-only query-only、普通费率查询同时开启），原生 ReqQryInstrumentOrderCommRate 请求26，响应四个报撤单费字段独立于成交费率。使用 `bash tests/regression/run-m3-rate-investigation.sh` 集中只读采集 IF2701、ps2701、lc2701 精确/产品/重复费率、native数量字段、IF报撤单费；任何一项失败记录退出码并继续其他只读项。无结算确认、报撤单。仅分享脱敏 JSON 和 results.txt。返回值不直接决定实际生效规则、offset-specific 最小开仓量或结算费用；新增工具待本机编译测试。

#### GFEX discriminator / CFFEX fee diagnostics

原生 ps2701 当前差档（Open/Close 0.0001、CloseToday 0）与合约数量字段已查询。仅固定SimNow 7×24 测试环境 隔离账户、操作者明确授权时运行 `bash tests/regression/run-m3-simnow.sh --execute --confirm-settlement --gfex-only`。复用一手开/普通平，预检包括 ps2701；不推导生产 offset-specific 最小开仓量，不在失败后自动加量/重报。原有批量选择保持不变。IF2701 旧 capture 可直接使用 verify-m3-simnow-trial.py 再导出 accepted-cut 的账户 Commission/FrozenCommission 和目标仓位对应字段，缺失仓位行不等于累计费用0；不需要新报单。当前报撤单费率0/0/1/1仅为额外1元候选，剩余0.005不作常数。待本机测试。

#### M3 mixed holdings and replay (SimNow simulation fronts)

`bash tests/regression/run-m3-replay.sh` uses the existing SimNow 7x24 profile and actual day trades for sequential QUICK/RESTART read-only evidence. Share only replay.json. No settlement confirmation or order.
Mixed trial deliberately retains one simulated lot between genuine Trader days. Use a separately configured private local TOML for the SimNow simulation fronts (Trader tcp://182.254.243.31:30001, MD tcp://182.254.243.31:30011), never a production account; no automatic credential/profile migration. Operator must explicitly agree to carry and settlement confirmation. Example: `bash tests/regression/run-m3-mixed.sh --seed --confirm-settlement m2701 config/test-environments/simnow-simulation.local.toml`. Keep output capture path and events_sha256. After a later actual Trader day, `bash tests/regression/run-m3-mixed.sh --resume --confirm-settlement m2701 config/test-environments/simnow-simulation.local.toml SEED_RUN SHA256` verifies original native trade and surviving old detail before opening one new lot and closing both individually. Supported m2701, MA701, IF2701, ps2701; run separately; no automatic batch seed or cleanup. Other holdings preserved in each session. Only share sanitized observation.json, not raw native IDs, log or credentials. Same-day resume, nonflat seed, fees not discriminating, rejected order or identity mismatch stops. Do not rerun failed seed or resume. Newly implemented candidate requires local compilation/tests; no production rule or settlement claim.

RESTART 只读采集可能在当前 query/login 等待阶段收到 typed Trader 报撤单错误回报。仅 SimNow read-only query-only RESTART 观察该类回报并保留原始证据，其余错误仍终止。不要把观察标记当作历史身份或 replay-complete。若已有完成的 QUICK，可用 `bash tests/regression/run-m3-replay.sh --quick-run EXISTING_QUICK_CAPTURE` 仅重新采集 RESTART，并导出两者的状态、脱敏错误统计；失败仍非零退出。混仓脚本示例 SIMULATION_LOCAL 必须替换为实际私有仿真环境 TOML，缺失时明确报错，不自动复制或创建凭据。待本机验证。

#### M3 nonzero close reservation and settlement availability

Only with explicit authorization for the isolated SimNow 7x24 account: `bash tests/regression/run-m3-freeze.sh --execute --confirm-settlement rb2709 sc2701 m2701 MA701 IF2701 ps2701`. Each selected case requires its target flat and all account orders terminal/no freeze. Open one lot, submit one passive close at the native upper limit above the observed ask, record the actual working position/order fields, cancel the proven own order, verify release, close one lot; if the passive order filled and the target is provably flat, no further close. A working observation is not guaranteed, mismatches are evidence, and failed or ambiguous cases stop; do not rerun until checked. Share JSON summaries only. No production gate change. `bash tests/regression/run-m3-settlement.sh 20261211` is read-only and stores the statement body privately. Share availability.json only; an empty body or byte match does not verify settled fees. Mixed trial reports separate account and position Commission deltas where both rows are observed. Candidates require local validation.

#### M3 combined path experiment

Prefer the independent path trial when explicitly authorized to carry TWO simulated long lots on one selected contract in the SimNow simulation environment. Run `bash tests/regression/run-m3-path.sh --seed --confirm-settlement m2701 config/test-environments/simnow-simulation.local.toml`; preserve Capture path and events_sha256. On a genuinely later Trader day run `--resume --confirm-settlement m2701 config/test-environments/simnow-simulation.local.toml SEED_RUN SHA256` with the same script. It opens one, closes twice, opens one, then leaves two simulated lots. Within THAT SAME Trader day use `--finish --confirm-settlement m2701 config/test-environments/simnow-simulation.local.toml RESUME_RUN SHA256`. Two read-only QUICK/RESTART sessions precede the final independent QUICK session; the latter verifies source snapshot and current native facts before closing the two remaining lots. No automatic retry, no automatic cleanup on ambiguous failure. Share only observation.json and QUICK/RESTART.json. Four eligible targets m2701/MA701/IF2701/ps2701. This is an evidence candidate; not an effective fee schedule, server coverage, or production admission. Existing one-lot mixed modes remain unchanged.

#### M3 六所只读普查、单步委托及结算核对

先读[六所排程和证据矩阵](../../docs/design/ctp-exchange-rules-design.md)。以下命令中的 SIMULATION_PROFILE 必须指向仿真环境私有 TOML，所有 --run、run-m3-*.sh 都是在线入口，仅在取得对应授权后执行。脚本不代表授权，未授权时只跑离线 Python 和 Rust 测试。

```bash
python3 tests/regression/run-m3-fee-survey.py --self-test
python3 tests/regression/run-m3-fee-survey.py --historical
python3 tests/regression/verify-m3-path.py --self-test
python3 tests/regression/verify-ctp-6713-commission.py --self-test
python3 tests/regression/test-m3-declaration-fees.py
```

1. 在线只读用 run-m3-fee-survey.py --run SIMULATION_PROFILE --kind directory 获取每所期货目录，再单独 --kind depth 采集成交量。同日同所仅有一个行情来源时用于排序，行情缺失不推零。使用 --run SIMULATION_PROFILE --kind rates --from-directory DIR DEPTH 查询实际可选月份，按品种最多两个月。--only 可选指定月份，--exchange 可重复。建议先查 rates 再独立查 orders 隔离错误；二者都可用时 --kind both --from-directory DIR DEPTH 合并，同所每会话至多 8 合约，逐请求等终结。未传目录时仍可分别用 50/12 个静态候选，不代表当前挂牌。
2. 离线 --review DIR DEPTH RATES ORDERS 重读各 survey.json 指向的原始 capture 并校验成功项哈希。实际日分组，按差档、成交量和到期排序，优先不同品种备份。screen_candidates 仅作预选，跳过冲突费率与 m2701。空响应保留，不替代显式零。产品级申报费不晋级客户适用。失败批保留路径与日志，不提升为成功。两次未证 Trader 登录中止。报告中的账户别名无法证明跨会话同一身份。
3. 在线只读用 run-m3-path.sh --screen SYMBOL SIMULATION_PROFILE 预筛原普通平路径，已有 m2701 用 --observe SYMBOL SIMULATION_PROFILE SEED_RUN EVENTS_SHA256。新样本用 --sample-observe SYMBOL SIMULATION_PROFILE 取账户、委托、成交、持仓、明细、合约、费率和保证金基线。对新样本跨日，在新日首笔操作前离线执行 verify-m3-path.py OBS_RUN --sample-carry SYMBOL --source OPEN_RUN --source-sha256 HASH，逐 TradeID 核开仓日、方向、投保和数量。旧留样继续 --carry-observation，不可重新 seed。
4. **模拟写操作**仅限明确授权的独占账户。新入口 run-m3-path.sh --sample --one-insert-cancel-remainder SYMBOL SIMULATION_PROFILE PLAN_JSON 每次最多一单，按新鲜对手价限价，可撤本次已确认归属的工作余量一次，无自动确认结算、重发或清仓。计划 JSON 由操作者核准并只留本机。day 为八位 Trader 日字符串，symbol 必须与命令和白名单一致，side 为持仓方向 long 或 short，offset 是字符串 0（开）、1（普通平）、3（沪能平今）、4（沪能平昨），quantity 为 1 或 2，before 为该方向 [今,昨]。min_available_cny 是按已核预算指定的正数，price_floor 和 price_ceiling 是委托限价上下界。baseline 为刚完成的当日只读原始目录，events_sha256 为其 events.jsonl 哈希。任何跨会话都须独立确认同一账户。资金阈值不能取代保证金核算。每腿重取计划。开仓要求当日无本目标委托或成交，禁止用于 m2701。
5. 离线 verify-m3-path.py RUN --sample SYMBOL 输出实际数量变化及按各笔价格枚举的费用残差，普通平不预设费用分配。无成交、部分成交、撤单后仍有余量时逐项核实。稳定查询不能保证全局原子性。任何退出异常、状态不明或数量不符都先停止写操作，留存目录、核实柜台。不得直接重跑。
6. 在线只读 run-m3-settlement.sh --day-snapshot SIMULATION_PROFILE 独立取全日账户、持仓、委托、成交与明细，离线用 verify-ctp-6713-commission.py --day-snapshot-run RUN 复核。run-m3-settlement.sh --status SIMULATION_PROFILE 查询确认状态，run-m3-settlement.sh YYYYMMDD SIMULATION_PROFILE 查询指定日结算和私有正文。三个入口均不确认结算。离线 verify-ctp-6713-commission.py --match-exchange EX --trade-run TRADE_RUN --settlement-run SETTLEMENT_RUN --day YYYYMMDD --instrument SYMBOL --same-account 仅在操作者已独立核实同账户时使用。TRADE_RUN 要求实际成交当日最后一笔之后的单组完整成交查询，结算来自更新的登录日。仅支持当前可识别的 GB18030 成交表。按唯一 TradeID 逐行比较交易条款，要求原生 OrderSysID 非空。STATEMENT_ROWS_MATCHED 不证明跨会话原始身份、独立报撤费或最终账户总额。缺表、跨日语义不明、无法关联的行不得按零处理。

## TTS 7x24 跨日工程验证（2026-12-14）

独立入口 `tests/regression/run-tts-rollover.sh` 复用既有双品种 native carry state machine（`multi_rollover.rs`），不把 SimNow 专用 M3 普通 Close 费用实验或 6.7.13 诊断字段强行移植到 OpenCTP。候选验证范围为 TTS 自身真实 Trader day、SHFE dated inventory、多空方向、活动单及冻结、原成交身份、QUICK/RESTART 查询和实际平今/平昨扣减；不是普通 Close 动态计费额度、原厂结算或 Nautilus 实际恢复通过。历史 054 观察为先验对照，不继承为当前 pin 的验收。

先在独立 TTS 6.7.11 头文件与 target 下重新编译，不复用 SimNow build：

```bash
CTP_API_INCLUDE_DIR="$PWD/test_data/local/sdk/tts/6.7.11/build-include" \
CARGO_TARGET_DIR="$PWD/target/tts-probe" \
cargo build --locked --manifest-path tools/ctp-capture/Cargo.toml \
  --no-default-features --features tts --bin nautilus-ctp-tts-probe

python3 tests/regression/verify-tts-rollover.py self-test
bash -n tests/regression/run-tts-rollover.sh
bash tests/regression/run-tts-rollover.sh --preflight
```

使用本机既有 `config/test-environments/tts-7x24.local.env`；只读 preflight 不订阅循环行情，不确认结算，不报撤单。验证器要求当前 pin、TTS SDK 版本及两库已登记 SHA256、完整 query terminal、实际 Trader day、独立账户无有效持仓/冻结/活动单/当日订单成交及非零持仓明细。输出仅聚合事实；原始事件/账户/订单身份、私有 flow files 留本机。没有预设 TTS 的日切时间，不以循环 MD 时间戳替代 Trader day。

后续须操作者独立明确授权，且使用同一独占 TTS 模拟账户；不得与其他客户端并发操作。seed 命令保留 rb2701 多仓一手及 hc2701 空仓一手，另两笔被动挂单（不是只有两笔报单）。phase driver 使用全局本机互斥、独立目录、只读前置、明确 opt-in、seed/result 证据和 phase-attempt marker；native session 登录后还需匹配预检 Trader day。不是远端账户锁、原子快照或自动恢复机制。失败不得自动重试或擅自平仓。实际 TTS SDK 版本串、原生 scope 或字段不同即保留不完整证据并审查，不为了测试通过放松生产契约。

`--observe DIRECTORY` 为已验证 seed 的独立 QUICK/RESTART 只读入口，可以显示 WAITING_FOR_NEW_TRADER_DAY；真正进入后续命令阶段要求两次均 CARRY_READY、真实 day 增加、原明细成交身份匹配、旧订单/成交查询为空、冻结清零。已有 native resume 验证器记录请求/回报 offset 及实际扣减 bucket；CLOSE_BUCKET_MISMATCH 不记为 PASS。最终必须零仓、零冻结、无活动单，并有六笔本交易日成交及相应订单。原始 replay 覆盖、同一账户身份的跨会话证明、远端快照原子性仍未证明。只读 replay 匹配也不保证完整私有流。

当前新增入口与交易日门禁未实际编译/运行；第一步仅 preflight，成功后再安排 seed。未开放任何生产发送。公开 ExecutionClient + 实际 Core 的在线非空跨日恢复仍是独立后续验收，不把本原生工具的 PASS 写成 Core PASS；特别是未知历史手续费和 gross position 表达限制仍保持。


### B4：日终行情证据（仅 MD）

Data 的日线最终性研究，不使用 Trader 登录、查询、报撤单或结算确认。
quote_snapshot 原有 ClosePrice、OHLC、Volume、Turnover，本轮额外保留
SettlementPrice、OpenInterest 及三个 Pre 字段的原始 SDK 文本值。旧记录缺失这些
字段不能解释成零值。原厂浮点 sentinel 按原样保留，不能当作有效价格。

先按上文 SimNow 6.7.13 构建命令重新编译（现有本机 SDK 与 profile），
只在操作者明确授权 MD-only 登录且仿真环境真实日盘收盘前运行。必须使用既有 `simnow-simulation.local.toml`（30011/30001），不是7×24 测试环境 `simnow-7x24.local.toml`。举例在北京时间
14:55 左右开始观察 3600 秒，覆盖 15:00 收盘和随后的可能更新。实际接收时段
以记录为准；固定时长不构成最终性证据。禁止使用 TTS 7x24 代替真实收盘语义。

```bash
(
  umask 077
  CTP_SIMNOW_INSTRUMENT=rb2701 CTP_CAPTURE_QUOTE_SECONDS=3600 \
    timeout 3800s target/simnow-probe/debug/nautilus-ctp-simnow-probe \
    config/test-environments/simnow.example.toml \
    config/test-environments/simnow-simulation.local.toml --market-data-only
)
```

如柜台断开或无盘后帧，保留真实证据及失败状态，不补造终值。将同一业务日
原始日内收盘、盘后最后快照、WH6 日线、交易所结算后日统计分别对照；
不能因为一次数值相同就把 ClosePrice/SettlementPrice 非 sentinel 解释为
普适的最终性标志，也不自动推断额外量来自特定业务类型。
现有录制可能只有 ClosePrice，仍可先离线读取；新增字段尚待采集器编译和
真实验证。不得将包含私有账户信息的完整原始记录提交 Git。

#### 仿真环境只读复核补充（2026-12-15）

- run-m3-fee-survey.py --run SIMULATION_PROFILE --kind margins --from-directory DIR --only SYMBOL ... 单独查询明确的已挂牌备选，按交易所分组，每批至多 8 个，选择合约、交易所和投机。与目录、depth、rates、orders 一起 --review 时，native_rate_cells_by_day 按 Trader 日统计实际观察格数。margin_at_upper_limit_only 仅在同日同所唯一行情和唯一绝对客户保证金率均有效时按方向列示单手估值。不将相对费率、空响应或合约无效价格换算成保证金。
- run-m3-settlement.sh --account-cny YYYYMMDD SIMULATION_PROFILE 是只读对照，要求先确认该登录用户对应目标 CNY AccountID。指定 InvestorID、AccountID、CurrencyID 和结算日，与默认空 AccountID、空 CurrencyID 选择器分开。终结和返回身份独立判断。--status 的 reported_confirm_date 只表示原生返回，不能据此认定完整账户范围。
- check-ctp-settlement.py 的严格序列检查保持不变。verify-ctp-6713-commission.py --settlement-availability-run RUN --day YYYYMMDD 遇到多片段全零序号会额外核对原始接收顺序、各片段 SHA256 和完整长度，返回 BLOCKED 及非零退出码。不得把 CAPTURE_ORDER_ONLY_ALL_ZERO_SEQUENCE 用作逐笔结算证明。


### 离线日终证据提取

给定 MD-only run 目录（或 events.jsonl）、业务日、各标的适用的
收盘绝对时间（同一批必须相同）及合约，提取原始统计字段及盘后变化：

```bash
python3 tools/ctp-capture/test-inspect-daily-statistics.py
python3 tools/ctp-capture/inspect-daily-statistics.py "$RUN" \
    --trading-day 20261215 --close 2026-12-15T15:00:00+08:00 \
    --instrument rb2701 rb2709 > "$RUN/daily-statistics.json"
```

RUN 为采集器打印的 Evidence directory，务必选实际日盘收盘 run。
工具不连接柜台，不输出账户身份，不修改原始事件；
缺失字段为 null，SDK sentinel 保留原值，盘后是 receipt cutoff
分类而非交易所事件时间分类。报告最后观察值不是最终统计确认。
若记录不全或断开，仍可提取可见事实；需同时核对源日志及交易所最终日统计。


日终独立对账可选 `--reference daily-reference.csv`。输入为人工或独立工具
归一化的 UTF-8 CSV，列名：

```text
ExchangeID,InstrumentID,TradingDay,source,OpenPrice,HighestPrice,LowestPrice,ClosePrice,Volume
```

每个指定合约恰好一行，同一业务日，交易所代码为六所 CTP 原生代码；
source 填实际来源链接或证据标识，Volume 使用已确认的单边手数，
缺失 OHLC 留空而非补结算价。工具按 Decimal 精确比较最后收盘前、
首次/最后收盘后观察及盘后统计变化点，不由相同数值推断最终性。
缺失或不一致的原生 ExchangeID 不从合约名称猜测；若柜台字段为空，
需独立合约身份事实后再设计证据绑定。输入仅是调用者提供的比较基准，
不会自动证明来源、结算完成或官方发布。工具不抓取网站，不改生产逻辑。

结算行情触发候选的离线复核：report.instruments.*.settlement_candidates
记录收盘 receipt cutoff 后首次正数有效 SettlementPrice、首次同时有正数
有效 ClosePrice/SettlementPrice 的原始坐标，以及收盘前是否已见有效结算价。
--reference CSV 可额外带 SettlementPrice；OHLCV 对账状态仍独立，结算价
单列比较，并报告候选之后统计签名改变/与参考不符的记录行号。
适用于当前研究的正价期货；0、缺失、DBL_MAX 不能成为候选。候选使用
receipt 而非交易所源时间，须人工核对业务日及最终交易阶段。即使候选匹配且
后面未观测到变化，也不自动认证最终性；报告仍为 NOT_ESTABLISHED。
不改变原始数据、不增加生产发布条件。


### MD-only 证据元数据（B4/B6）

每个新 MD-only run 在 native Create 前写 capture-request.json，记录实际配置的 MD 与 Trader 前置（后者未连接）、匹配端点组得到的环境名称、SDK pin/hash、请求合约、观察时长及启动时刻，不记录账户凭据。正常或可返回的失败结束写 summary.json：最后阶段、SDK 自报版本（若已取得）、实际订阅响应中见到的合约、观察开始/结束与完成时刻、全部订阅确认后的逐合约 Snapshot 计数。硬超时/崩溃可能仅有 request 或部分原始记录；缺 summary 不算通过。PASS 仅是采集程序在所请求窗口完成，允许零帧，既不证明行情完整也不证明日终最终性。截止后的 callback tail 未排空，明确保留限制。原有 events.jsonl 格式、订阅/观察时长及原生生命周期不变。原始 flow 不分享；只提供 request、summary、events（按隐私约束脱敏）供离线研究。真实收盘只能使用 simnow-simulation.local.toml；旧 capture 没有元数据仍可用于限定的原始观察，不得倒推环境或连续覆盖。

离线检查器自动读取 `events.jsonl` 同目录的两个 sidecar，输出
`capture_metadata`（含各 sidecar 的 SHA256）。状态分别为
LEGACY_NO_METADATA、INCOMPLETE_METADATA、CAPTURE_FAILED、
INCONSISTENT_METADATA、RECORDED_STREAM_CONSISTENT；最后一种仅说明已实施的
交叉核对相符，不是原生行情验收 PASS。检查实际配置端点配对、请求/终结摘要、
订阅终结及合约集合、全部确认后按原始记录顺序的逐合约/全日计数、MD 错误、
接收时间与观察窗口。分析子集或目标业务日过滤不影响采集总计数；
订阅终结后已排队的帧可以早于观察循环开始。未认证 SDK/远端身份、
原始事件完整性、完整登录生命周期或源时间连续性。

`daily_close_limitations` 单列非仿真端点、收盘 receipt cutoff 不在观察窗口内部、
零观察帧、目标业务日缺收盘前/后帧、接收时钟倒退与未排空尾部。旧/失败/冲突记录
仍提取可见统计，不改写原始数据；没有 events.jsonl 时本工具无法分析。
报告及参考对账均保持 NOT_ESTABLISHED，不因 sidecar 一致而提高最终性判定。
交易所身份变化（包含缺失与恢复）即使 OHLCV 相同也保留在变化点中。
