# TTS 真实连接与只读回报采集

该工具使用固定版本 ctp2rs 和 TTS 6.7.11 原生库直接连接前置。它为后续 CTP → Nautilus 映射提供真实输入，没有接入 Nautilus Engine，因此结果不能作为 CTP 业务兼容性结论。

原生 API 创建及回调逻辑已抽到 `src/lib.rs`，此前供[历史节点工具](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/validation-probes/tts-node/README.md)使用；本CLI的执行范围不变。旧连接记录保留抽取前源码指纹，新节点记录登记共享库指纹。

所有命令在仓库根目录执行。先按[环境记录](../../docs/validation/results/environment-preparation.md)准备 SDK；配置中的库 SHA-256 必须匹配。工具独立锁定依赖与 SDK features，避免与 SimNow 6.7.13 混用。

```bash
export CTP_API_INCLUDE_DIR="$PWD/target/test-environments/tts/6.7.11/build-include"
export LIBCLANG_PATH=/usr/lib/llvm-18/lib
export CARGO_TARGET_DIR="$PWD/target/tts-probe"
CARGO_BUILD_JOBS=2 cargo build --locked --manifest-path validation-probes/tts-probe/Cargo.toml
cargo test --locked --manifest-path validation-probes/tts-probe/Cargo.toml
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

依次执行 Trader/MD 登录、资金、持仓、订单、成交查询。可选环境变量 `CTP_TTS_INSTRUMENT` 指定一个当期可查询的合约，额外执行合约查询和首个行情快照采集。未指定时不订阅行情。查询完成只表示收到对应请求的结束标志，不表示跨查询原子快照、账户非空或恢复已经正确。工具没有报单、撤单或结算确认入口。

指定合约时，设置 `CTP_TTS_QUOTE_COUNT=20` 可连续采集20条原始快照。单条等待窗口为25秒，多条为60秒。达到条数或超时即结束，超时保留已收到的快照和实际条数，结果为 `FAIL`。未设置条数时仍采集首条快照。

设置 `CTP_CAPTURE_POSITION_DETAIL=1` 可在只读模式额外查询持仓明细。回调记录包含开仓日期、明细数量、已平数量、套保属性、投资单元、成交和特殊持仓类型。默认保持原查询序列。[今昨重建验证](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/close-reconstruction.md)

在指定 `CTP_TTS_INSTRUMENT` 的只读采集中，设置 `CTP_CAPTURE_FEE_RATE=1` 会在合约查询后请求该合约的手续费率。回调记录开仓、平仓和平今按成交额及按手费率，以及交易所、投资者范围、投资单元和业务类型。[实收成交恢复与费用验证](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-execution-replay.md)

两套模拟 SDK 的只读采集均支持 `CTP_CAPTURE_MARGIN_RATE=1` 和 `CTP_CAPTURE_TRADING_PARAMS=1`，分别采集指定合约的投机保证金率及人民币柜台交易参数。保证金率查询需要指定合约。[实际保证金核对](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-native-unknown-submit.md)

每次运行在 `target/test-environment-state/tts-7x24/run-*/` 创建独立 MD/Trader 流目录、`events.jsonl` 和 `summary.json`。回调数据在返回前复制，保留空数据、错误码、request_id、is_last 以及原始开平/持仓方向字段；队列溢出使运行失败。记录中的资金/价格使用字符串，尚未进行 Nautilus 数值及无效值转换。账户以 A 代称，密码和原始错误文本不写入工具事件；原生 SDK 的流文件仍应按本地账户数据保管。硬超时或进程异常退出可能没有 summary，不能当作通过。

下一步将这些回报的字段及结束语义接入真实 Nautilus 客户端和 Engine，以 R01–R12 的断言判断满足性。固定回调样本仅用于补充异常分支。

## TTS 一手模拟实验

`--one-lot-test` 仅用于已授权的 OpenCTP TTS 7×24 仿真前置。它要求测试账号在开始时空仓且无活动委托，测试合约为 `rb2701`。开多一手后采集持仓、明细、委托、成交和资金，挂平今单获取冻结样本，撤单并再次采集，最后卖平今清仓。默认示例的 `orders_enabled=false` 继续用于只读模式。执行模拟实验时使用本地测试副本。

```bash
(
  umask 077
  mkdir -p target/validation
  tts_test_dir=$(mktemp -d target/validation/tts-one-lot.XXXXXX)
  sed 's/^orders_enabled = false$/orders_enabled = true/' \
    config/test-environments/tts-7x24.example.toml > "$tts_test_dir/profile.toml"
  source config/test-environments/tts-7x24.local.env || exit 1
  CTP_TTS_INSTRUMENT=rb2701 timeout 165s \
    target/tts-probe/debug/nautilus-ctp-tts-probe "$tts_test_dir/profile.toml" --one-lot-test
)
```

运行结果与清仓后的独立核对见[CTP-TTS-FREEZE-016](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-close-freeze.md)。

将同一命令的模式改为 `--working-close-recovery` 可复验活动平今单换会话。第二个 Trader API 使用独立流目录，并在原单活动时登录。释放原 API 后，新会话查询原单和库存，再用原有委托标识撤销并清仓。仍使用一手测试配置。[换会话证据](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-working-close-recovery.md)

`--working-close-query-retry` 在新会话完成持仓查询后、发出持仓明细查询前撤销原平今单。同一批次结束后核对执行变化和冻结冲突，再从头发出五类查询，最终清仓。仍使用一手测试配置。[原生竞态与重查](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-native-query-retry.md)

`--working-close-fill-retry` 在挂单撤销后换会话，在恢复持仓查询与持仓明细查询之间发送用于清仓的一手平今。观察实际成交后废弃混合批次，再重查确认清仓。[原生成交重查](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-native-fill-retry.md)

`--partial-close-test` 仅使用已授权 TTS 模拟配置，限制 `rb2701`、2–12 手。探针等待部分成交状态，若出现则换 Trader 会话查询，最终核对清仓。可用 `CTP_PARTIAL_LOTS` 设置手数，默认 4。[实测与复现](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-partial-close.md)

`--yesterday-offset-control` 在已授权的 TTS 或 SimNow 模拟配置中，用一手新建今仓测试 `CTP_CONTROL_CLOSE_OFFSET=4` 或 `1` 的柜台反应。TTS 的 `--rollover-open` 和 `--rollover-resume` 另用私有 `CTP_CARRY_DIR` 进行一手跨日试验。[实测与复现](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/tts-simnow-yesterday-offset.md)

## SimNow 6.7.13 探针

SimNow 与 TTS 共用回报采集器，分别构建对应 SDK 的二进制文件。在仓库根目录执行。

```bash
CTP_API_INCLUDE_DIR="$PWD/target/test-environments/simnow/6.7.13/build-include" \
LIBCLANG_PATH=/usr/lib/llvm-18/lib CARGO_TARGET_DIR="$PWD/target/simnow-probe" \
CARGO_BUILD_JOBS=2 cargo build --locked --offline --manifest-path validation-probes/tts-probe/Cargo.toml \
  --no-default-features --features simnow --bin nautilus-ctp-simnow-probe

timeout 20s target/simnow-probe/debug/nautilus-ctp-simnow-probe \
  config/test-environments/simnow.example.toml --sdk-smoke
```

SDK smoke 校验两组库的哈希，创建、注册回调并释放 MD 和 Trader API，跳过 `Init`。在线运行需要在 `config/test-environments/simnow.local.toml` 填写同一环境的两个前置及明确的 `production_mode`。只读模式还需账户字段。填入 AppID 和 AuthCode 时先认证再登录，二者留空时直接尝试登录。

```bash
timeout 210s target/simnow-probe/debug/nautilus-ctp-simnow-probe \
  config/test-environments/simnow.example.toml config/test-environments/simnow.local.toml --read-only
```

用 `--connect-only` 可以单独验证前置连通。可选 `CTP_SIMNOW_INSTRUMENT` 增加合约查询和首条行情采集。运行目录在 `target/test-environment-state/simnow/`。[本地验证结果](../../docs/validation/results/simnow-sdk-smoke.md)

指定合约后可用 `CTP_CAPTURE_FEE_RATE=1` 采集费率。可同时设置 `CTP_CAPTURE_FEE_EXCHANGE=SHFE` 在请求中带交易所，响应仍保留 SDK 的原始字段。[费率范围与复查](../../docs/validation/results/simnow-read-only.md)

## LocalCTP 6.7.2 回放跨日

下载并解包 [锁定的 LocalCTP 源码](https://github.com/dearleeyoung/LocalCTP/tree/273988397c4c1cbf6b0b9537175df4df1e96f0b8) 到 `target/test-environments/localctp`。以下命令在项目根目录执行，生成与 6.7.2 头文件一致的 LocalCTP 动态库和 Rust 探针。需 g++、make、Python 3、libclang 及可用的中文 locale。

```bash
vendor="$PWD/target/test-environments/localctp/LocalCTP-273988397c4c1cbf6b0b9537175df4df1e96f0b8"
cp "$vendor"/LocalCTP/ctp_file/6.7.2/ThostFtdc*.h "$vendor/LocalCTP/ctp_file/current/"
(cd "$vendor/GenScript" && python3 ParseCTPHeaders.py)
make -C "$vendor/LocalCTP" -j 2 DEBUG=-O1
CTP_API_INCLUDE_DIR="$vendor/LocalCTP/ctp_file/6.7.2" \
LIBCLANG_PATH=/usr/lib/llvm-18/lib CARGO_TARGET_DIR="$PWD/target/localctp-probe" \
  cargo build --locked --offline --manifest-path validation-probes/tts-probe/Cargo.toml \
    --no-default-features --features localctp
```

使用全新的运行目录。探针仅使用本地模拟账户，不需要 TTS 或 SimNow 凭据。[实际过程及复现](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/localctp-rollover.md)

`--flatten-case <0..15|frozen|pending-open>` 用独立 LocalCTP 回放数据库验证 SHFE 今昨、多空分桶清仓。[矩阵与复现](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/shfe-flatten.md)

### P3.8 同连接静默采样

`--market-data-only` 模式的 `CTP_SIMNOW_INSTRUMENT` 可为逗号分隔的不同实际合约ID；其他模式保持单合约语义。一次订阅、逐合约确认及终止回报后开始固定时长观察，所有回调写入同一个 events.jsonl。采集计数不包括确认前已写入日志的快照。零快照并不等于零成交，需同合约 WH6 及累计量额端点交叉确认。选择真实存在的远月合约，rb2709仅示例候选，先确认可订阅；活跃对照 rb2701。

```bash
CTP_SIMNOW_INSTRUMENT=rb2701,rb2709 CTP_CAPTURE_QUOTE_SECONDS=1800 \\
  cargo run --locked --manifest-path validation-probes/tts-probe/Cargo.toml \\
  --no-default-features --features simnow --bin nautilus-ctp-simnow-probe -- \\
  "$SIMNOW_SDK_PROFILE" "$SIMNOW_LOCAL_CONFIG" --market-data-only
```

## OrderMemo 原生回显实验（E3 研究）

仅使用既有模拟账户及固定仿真前置。新模式 `--order-memo-test` 复用一手开仓、挂平今、换独立 Trader handle、撤单及清仓链路，不接入 Nautilus。开仓标记 OM-Open、挂单标记 OM-Close1234（12 bytes）、清仓空标记。必须显式设置 CTP_CAPTURE_ORDER_MEMO=1；日志会包含原生委托备注字节，可能包含其他订单的备注，按私有账户证据保管，勿提交原始日志。默认其他模式不采集备注。

TTS（先按本文原有 SDK 构建步骤重新编译）：

```bash
(
  umask 077
  mkdir -p target/validation
  p=$(mktemp -d target/validation/order-memo-tts.XXXXXX)
  sed 's/^orders_enabled = false$/orders_enabled = true/' \
    config/test-environments/tts-7x24.example.toml > "$p/profile.toml"
  source config/test-environments/tts-7x24.local.env || exit 1
  CTP_CAPTURE_ORDER_MEMO=1 CTP_TTS_INSTRUMENT=rb2701 timeout 210s \
    target/tts-probe/debug/nautilus-ctp-tts-probe "$p/profile.toml" --order-memo-test
)
```

SimNow：按本文 6.7.13 构建命令重编译；将 sdk profile 私有副本 orders_enabled 设为 true，使用既有一手测试指定的 40001/40011 模拟前置和本地凭据；设置 CTP_CAPTURE_ORDER_MEMO=1 CTP_SIMNOW_INSTRUMENT=rb2701，调用二进制 <sdk-profile> <local-profile> --order-memo-test。只在指定模拟环境运行。

用运行输出的 Evidence directory：

```bash
python3 validation-probes/verify-order-memo.py "$RUN_DIR"
```

验证脚本要求原生实验 PASS、恰好三次提交、原始回报与委托查询以及新会话、撤单后查询的本地身份和 OrderSysID 一致，且两种非空备注逐字节匹配。失败不等价于字段不可用；先区分原生链路、行情、清仓与回显失败。新进程、日切、拒单及空值完整验证后续独立开展。若实验异常，先人工核验并处理模拟账户残余委托和持仓，不直接重跑。

## OrderRef / RequestID 身份通道实验

`--order-identity-test` 复用同一受控一手模拟开仓、活动平今、独立 Trader 会话、撤单清仓流程。必须显式设置 CTP_CAPTURE_ORDER_IDENTITY=1（不用 CTP_CAPTURE_ORDER_MEMO）。测试两笔委托的 OrderRef 分别在既有 high water 上增加 17、31；结构体 RequestID=100050/100070，API nRequestID=50/70，清仓仍保持正常编号。采集原生 OrderRef 字节和结构体 RequestID；查询回调 nRequestID 单独记录，成交只采集其存在的 OrderRef，不假定成交含 RequestID。对比器输出每条实际回显并标记 INPUT/API/ZERO/OTHER；不把 RequestID 差异当成模拟交易失败或作为删除持久化的依据。

按上节重新编译相应 ABI 探针、使用相同受控模拟配置与合约，将 CTP_CAPTURE_ORDER_MEMO=1 替换为 CTP_CAPTURE_ORDER_IDENTITY=1，模式改为 --order-identity-test。完成后：

```bash
python3 validation-probes/inspect-order-identity.py "$RUN_DIR"
```

仅同日实验；不证明新进程、跨日、负数或整数上限、请求编号是否可复用、跨账户唯一性。若报单/清仓异常，先人工处理模拟账户残留，不重跑。

### RequestID 重复值与正整数边界

同一 `--order-identity-test` 模式可显式设置 `CTP_IDENTITY_REQUEST_CASE=duplicate-max`，仅将开仓请求 50 与挂平今请求 70 的结构体 RequestID 同时设为 i32::MAX (2147483647)，两笔 OrderRef 仍各自递增，函数 nRequestID 仍为 50/70，清仓保持标准 RequestID=100。先复验本机模拟账户空仓无活动委托，重新编译探针，然后按前述命令增加该环境变量。若异常，先核验模拟账户残余委托与持仓，不能直接重跑。该样本同时测试正整数上限与重复值；若失败，需独立分离两项变量，不推导失败原因。负数与零留待独立实验。检查脚本现将 RequestID 原样匹配纳入退出码；跨进程可复用 compare-order-identity-recovery.py 与新一次只读查询。不要将有限样本视为正式 CTP 柜台契约。

### RequestID 零值与负整数边界

`CTP_IDENTITY_REQUEST_CASE=zero-min` 使用开仓 RequestID=0、挂平今 RequestID=i32::MIN (-2147483648)，清仓仍为 100。API nRequestID 不变；同一原始会话内两个测试值递减。若联合实验失败，可用 `zero-only` 或 `min-only` 单独定位（先人工检查模拟账户是否有残留）。即使通过也仅证明所测值，不能保证所有 32 位模式或正式柜台均接受。不要在生产账户运行。

分析脚本增加 `--expect-case`，可直接防止误读旧证据目录：

```bash
python3 validation-probes/inspect-order-identity.py "$RUN_DIR" --expect-case zero-min
```

可用值 default、duplicate-max、zero-min、zero-only、min-only；未指定时保持原行为。相同交易日内，完成一次新的只读查询后，可分别对多个原始实验目录使用 compare-order-identity-recovery.py 核对冷恢复，不必为每个样本重新登录。
