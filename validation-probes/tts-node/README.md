# Nautilus 节点与 TTS 原生生命周期验证

该独立 crate 固定 Nautilus revision `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`，通过公开工厂构造真实 DataClient / ExecutionClient，由 LiveNode 负责连接、启动对账、断开与停止。不改动上游或根工程依赖；与[只读采集工具](../tts-probe/README.md)共享原生 API 创建、SPI 所有权和回调复制代码。

当前原生模式只连接前置，不读取凭据。登录、账户映射和查询覆盖未完成，因此必须在启动对账阶段返回 `RECOVERY_REQUIRED`。程序退出 0 表示“拒绝不完整启动且清理资源”的断言通过，不能解释为 TTS 业务初始化或可交易状态通过。

在仓库根目录构建：

```bash
export CTP_API_INCLUDE_DIR="$PWD/target/test-environments/tts/6.7.11/build-include"
export LIBCLANG_PATH=/usr/lib/llvm-18/lib
export CARGO_TARGET_DIR="$PWD/target"
CARGO_BUILD_JOBS=2 cargo build --locked --manifest-path validation-probes/tts-node/Cargo.toml
```

本地固定输入的生命周期验证，不创建原生 API、不使用账号或网络：

```bash
mkdir -p target/validation
timeout 40s target/debug/nautilus-ctp-tts-node --lifecycle target/validation/node-lifecycle.json
```

它依次创建和销毁两个独立节点，断言正常启停及客户端连接/断开计数；另一个独立节点注入 Trader 初始化失败，断言错误退出与 MD 清理。正常分支明确关闭启动对账，只证明节点基础生命周期，没有账户、合约或策略，不是 CTP READY，也不是完整 G1-01 验收。

真实 TTS 连接与启动保护验证：

```bash
timeout 40s target/debug/nautilus-ctp-tts-node --tts-fronts config/test-environments/tts-7x24.example.toml
```

该模式使用真实 TTS SDK，先连接 MD，再连接 Trader；SDK 线程只捕获回调，单一 Core 线程通过有界队列处理。启动对账保持开启，无法提供登录后的查询覆盖时返回错误，不伪造空持仓或资金快照。验证两个原生 API 均在节点断开路径中各释放一次，最终节点为 STOPPED。

每次原生运行的 `target/test-environment-state/tts-7x24/node-*/node-result.json` 记录实际 SDK 回调和节点生命周期。硬超时或断言失败不算通过。工具没有订单传输实现；普通命令明确拒绝，批量修改沿用逐项拒绝路径。

## 只读回报回放

使用 [SDK 只读探针](../tts-probe/README.md)采集带指定合约的 `events.jsonl` 和 `summary.json`。回放使用含 `ProductID`、`ProductClass`、`OpenDate`、`ExpireDate` 的当前采集格式。在仓库根目录执行。

```bash
umask 077
mkdir -p target/validation
timeout 45s target/debug/nautilus-ctp-tts-node --read-only-replay \
  target/test-environment-state/simnow/run-1795686252673160384-227 rb2701 \
  target/validation/simnow-live-readonly.json
```

节点从只读采集记录加载已经校验的合约和账户，完成启动对账后由普通策略经 DataEngine 订阅 Quote，读取缓存账户与 Portfolio。回放限于一个 SHFE 期货合约、一个无冻结或保证金占用的 CNY 账户，以及持仓、委托、成交查询均成功结束且为空的样本。探针自动运行查询缺结束、查询错误、非空成交和断线四个反例。

SDK 采集与节点回放分别执行。证据覆盖已有柜台回报进入 Core 的消费路径。节点内的原生登录、持续行情、自动重连和非空业务对账待验。[回放验证结果](../../docs/validation/results/live-read-only-replay.md)

使用按条数录制的 TTS 记录时，同一回放命令会按记录顺序交付全部 Quote。策略实际收到的序列写入 `observed.quotes`，原始行情日期和累计成交量保存在 `quote_contexts`。

## TTS 非空执行历史回放

`--tts-execution-replay <一手实验目录> <同交易日费率采集目录> <输出.json>` 使用 TTS 的开仓、平今挂撤与平今清仓实收样本，在 LiveNode 启动时恢复订单、成交与净仓。它检查查询结束标志、原回报与复查的一致性、各笔费率推算与账户费用增量，再核对冷启动缓存和净损益。该命令离线运行。[证据与复现命令](../../docs/validation/results/tts-execution-replay.md)

`--tts-working-close-replay <换会话实验目录> <同交易日费率采集目录> <输出.json>` 使用换会话时的实收查询恢复活动平今单、未成交余量与多头持仓。[证据与复现命令](../../docs/validation/results/tts-working-close-recovery.md)

`--tts-query-race-replay <换会话实验目录> <同交易日费率采集目录> <输出.json>` 用同一批实收字段重排撤单和成交通知，验证 LiveNode 拒绝冲突快照，并可用完整查询分别恢复撤后与成交后的状态。[证据与复现命令](../../docs/validation/results/tts-query-race.md)

`--tts-native-query-retry-replay <原生竞态目录> <同日费率采集目录> <同日早期基线目录> <输出.json>` 用原接收顺序验证撤单交错的实收混合批次，以及完整重查冷启动。[证据与复现命令](../../docs/validation/results/tts-native-query-retry.md)

`--tts-fill-query-retry-replay <原生成交竞态目录> <同日费率采集目录> <前一笔实验目录> <当日初始基线目录> <输出.json>` 验证成交交错、重复观察、累计手续费取分差异和严格启动拒绝。[证据与复现命令](../../docs/validation/results/tts-native-fill-retry.md)

`--tts-fill-journal-replay` 接受相同的四个输入目录和输出路径。在独立子进程中验证成交持久化提交前后强杀、重投和冲突，然后重启两个 Core 节点对账。[证据与复现命令](../../docs/validation/results/tts-fill-journal.md)

`--tts-online-fill-replay <换会话实验目录> <同日费率采集目录> <输出.json>` 从活动订单启动 LiveNode，提交实收成交后在运行时交付，验证查询副本去重、终态回报顺序和交付前后强杀恢复。[证据与复现命令](../../docs/validation/results/tts-online-fill.md)

`--tts-dual-fill-replay` 接受相同输入，启用 Core 文件持久化，并在订单和持仓写入之间强杀。它分别核对原缓存恢复、合成补单对照和从实收历史重建。[证据与复现命令](../../docs/validation/results/tts-dual-store.md)

`--tts-strategy-bridge` 和 `--simnow-strategy-bridge` 使用各自的原生模拟 SDK 子进程，从 Nautilus 策略发送一手开仓、平今挂撤和平仓。仅支持签入的模拟前置和 `rb2701.SHFE`。同页的 `--tts-finite-recovery` 离线复验有限历史和未知提交。[证据与复现命令](../../docs/validation/results/initial-acceptance.md)

`--tts-native-crash-recovery <probe> <profile> <capture-dir> <output.json>` 使用已授权的 TTS 模拟配置，强杀它启动的旧 Nautilus 控制进程，并用新 Trader 会话的查询恢复原平今单。原生探针负责最终撤单与清仓。[边界及复现](../../docs/validation/results/tts-native-unknown-submit.md)

`--tts-native-cold-takeover <probe> <profile> <capture-dir> <output.json>` 强杀本次启动的 Nautilus 与原生 TTS SDK 进程组，然后从新登录的 Trader 会话取回原单。恢复后的 Nautilus 策略执行撤单和一手平今。[实测与复现](../../docs/validation/results/tts-native-cold-takeover.md)

`--tts-native-cold-fill <probe> <profile> <capture-dir> <output.json>` 在可成交平今单提交后强杀两个旧进程，通过新 Trader 会话的真实成交恢复原订单，并再用独立 Core 进程复查持久状态。恢复时关闭策略报单。[实测与复现](../../docs/validation/results/tts-native-cold-fill.md)

`--tts-partial-close-replay <capture-dir> <market-dir> <control|native> <output.json>` 以两个独立 Core 进程验证部分成交、冻结及撤余。`control` 使用实收全成回报构造的变体，`native` 需要活动余量和终态查询证据。[实测与复现](../../docs/validation/results/tts-partial-close.md)

`--localctp-rollover-replay <capture-dir> <output.json>` 使用本地 Trader SDK 的跨日实收证据，分别运行开仓持久化及次日冷恢复。[跨日实测与复现](../../docs/validation/results/localctp-rollover.md)

`--localctp-flatten-observe <capture-dir> <generic|split|generic-no-quote> <output.json>` 在真实 Nautilus 节点中观测通用清仓或显式分桶命令。执行客户端记录命令后拒绝柜台发送。[命令矩阵与复现](../../docs/validation/results/shfe-flatten.md)

`--localctp-flatten-all` 运行绑定单一 LocalCTP 账户的清仓命令。支持成功、拒单、回执丢失和空仓有挂单试验。[联测与复现](../../docs/validation/results/account-flatten.md)

`--localctp-flatten-socket` 用本地 Unix socket 分离清仓节点和 LocalCTP 柜台。以 `start` 创建作业，在指定子单的柜台确认被故障注入挡住后强杀节点，再用 `resume` 以新 Trader 会话恢复前序成交、核对中断子单并续作。执行 `python3 validation-probes/tts-node/verify_account_recovery.py` 可运行五笔子单的强杀矩阵。[中断恢复验收](../../docs/validation/results/account-flatten-all-children.md)

### 最小身份映射离线恢复（027/028 的对照）

新入口仅针对既有成功的同日、单手 SHFE working-close 试验（原 Core Submitted、原生 Accepted、后续已撤单清仓）。不启动 SDK，不使用凭据，不提交/撤销任何委托。源目录需保留 intent.json、controller-ready.json、core-cache.json、fresh-query.json、preflight-account.json、core-recovery.json；旧摘要 JSON 不足以替代这些事实。市场输入使用原实验的完整 rb2701 行情采集目录（包含合约及行情）；不使用任意行情或合成替代。当前锁定 Core 与旧实验不同，若历史缓存无法加载则报告 NOT VERIFIED，不能当作最小映射失败。

```bash
CARGO_TARGET_DIR="$PWD/target" cargo build --locked --manifest-path validation-probes/tts-node/Cargo.toml
python3 validation-probes/test-minimal-order-identity.py \
  --binary target/debug/nautilus-ctp-tts-node \
  --source "$CRASH_DIR" --market "$MARKET_DIR" \
  --output "target/validation/minimal-identity-$(date +%s)"
```

prepare 从旧 intent 仅投影账户作用域、ClientOrderId、TradingDay/FrontID/SessionID/OrderRef；复制实际 Core 缓存与原生查询/账户快照。恢复进程不读完整 intent、controller-ready 或预期结果。它从实际 OrderAny::from_events 重建方向、开平、数量、价格、合约，核对原生身份后走既有真实 LiveNode reconciliation；正例与旧恢复报告交叉核验。原始目录只读，测试结果及 Core 后端副本写入新私有目录。12 个负例要求特定错误且在加载 Core 前阻断。证据只说明此固定样本信息充分性，不证明 production 持久性、同属性多活动订单、跨日覆盖、并发或费用正确性。RequestID 在旧 027/028 证据中未采集，不能将其伪造为真实输入。

027 用户实测 13/13 PASS：target/validation/minimal-identity.vX4uny/comparison。历史原行情目录未能确认，使用 run-1795860087024755607-3 作为共同替代行情输入，先在当前 Core 重跑完整 intent 对照，再比较最小映射。下一步 028 同样执行；029 已成交样本可传 --expect-status FILLED，复用同一最小恢复入口的终态分支，新增五项成交/冻结负例（共 18 项），正例核验实际 closing 对象与开/平成交计数、未知费用及零新报单。此旧探针通过标准对账绑定后另经 Core process 应用实际 OrderFilled，不声称终态全部由标准 FillReport 路径完成；不证明生产恢复或第二次重启幂等。只读历史文件、全新输出目录；不启动 SDK。新增 Python 检查尚未本地运行。
