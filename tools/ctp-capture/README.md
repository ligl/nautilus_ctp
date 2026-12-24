# 原生 SDK 采集工具

`tools/ctp-capture` 是独立 Rust 工具，不是生产 Adapter，不接入 Nautilus Engine；根仓 `bash test.sh --full` 不会启动它。采集记录只证明该 SDK、前置、业务日、账户作用域和输入下的观察。不得用模拟环境的成交、费率或结算结果替代目标柜台验收。

实现按所有权分层：[profile](src/profile.rs) 读取并核验 SDK 配置，[session](src/session.rs) 持有原生 API/SPI 与生命周期，[callbacks](src/callbacks.rs) 从原生回调生成独立证据并交给有界通道，[collector](src/collector.rs) 独占接收及记录，[runner](src/runner.rs) 编排现有采集模式及实验。协议事实、回调异常、脱敏及原生释放规则不因目录调整改变。

## 离线构建

从仓库根目录执行。工具有[自己的 Cargo.toml](Cargo.toml)和锁文件；`tts` 与 `simnow` 是该工具的 feature，不是根工程的 feature 名。

```bash
cargo test --locked --offline --manifest-path tools/ctp-capture/Cargo.toml
cargo test --locked --offline --manifest-path tools/ctp-capture/Cargo.toml --no-default-features --features simnow
```

默认 `tts` 使用 6.7.2 绑定，`simnow` 使用原厂 6.7.13。编译和隔离测试不验证运行库登录能力。运行实际库前须核对来源、哈希、ABI 和本机 profile；连接、账户查询、结算确认或写操作各自需要授权。

## 只读测试

TTS 模板的库哈希和版本探测对应原厂 6.7.2 文件，不是从 TTS 下载包加载的记录。供方包静态核查与实际连接状态见[SDK 边界](../../docs/development/ctp-binding-selection.md)。不要用该模板连接 TTS。旧 6.7.11 只读及跨日流程见[固定版本记录](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/tools/ctp-capture/README.md)；旧登录/复验不适用于新绑定。

## SimNow 6.7.13 探针

`nautilus-ctp-simnow-probe` 读取原厂 SDK 基线和对应的本机私有配置，见[配置分工](../../config/test-environments/README.md)。`--sdk-smoke` 会加载真实库、在本机回环走 Init/Release，不连接真实前置；它不等同于普通离线单元测试，也不验证协议握手。获准在线采集前须核实[对应环境及服务窗口](../../docs/development/test-environments.md#simnow-environments)。`--connect-only` 和 `--read-only` 均会连接前置，后者还涉及登录和查询；不要用 7×24 API 测试环境代替实际市场日终或业务日跨日采证。

### 仅 SimNow 模拟账户的结算确认授权

只读诊断与 Provider 查询不应确认结算。结算确认是柜台业务动作；不因工具、profile 或历史命令存在而获准。报撤单、确认及涉及资金或持仓变化的历史实验不列为默认运行命令。

## 离线日终证据提取

对已有采集分析源标签、接收时刻、收盘和结算的变化，不连接柜台。例如先执行解析器回归：

```bash
python3 tools/ctp-capture/test-inspect-daily-statistics.py
python3 tools/ctp-capture/inspect-daily-statistics.py --help
```

按真实业务日、带时区的收盘时刻和合约指定筛选条件。结果写入独立文件，勿覆盖原始 events.jsonl。原始私有数据留在本机忽略目录，不提交账号或日志。[工具证据及历史专题](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/tools/ctp-capture/README.md#离线日终证据提取) · [证据存储规则](../../docs/testing/evidence-storage.md)。
