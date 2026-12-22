# 本机环境配置

| Git 跟踪模板 | 用途 |
|---|---|
| [ctp-production.example.toml](ctp-production.example.toml) | 正式柜台只读 LiveNode 示例；填写期货公司给出的 SDK、地址、身份及认证要求 |
| [simnow.example.toml](simnow.example.toml) | 两套 SimNow 共享的原厂 6.7.13 SDK 基线 |
| [simnow-simulation.example.toml](simnow-simulation.example.toml) | 仿真环境；实际交易日、收盘及结算研究 |
| [simnow-7x24.example.toml](simnow-7x24.example.toml) | API 测试环境，名称不代表全天可用 |
| [tts-7x24.example.toml](tts-7x24.example.toml) | OpenCTP TTS 的历史端点及工具设置；**不是可直接连接的当前 SDK 配置** |

TTS 模板当前登记的是 ctp2rs 内置**原厂** 6.7.2 Linux 库的哈希和探测字符串。它与 TTS 供方下载包、ctp2rs 的 TTS 样例是三种来源；不能把模板的版本探测当成供方库动态加载或连接通过。真实库的分层证据和互斥 feature 见[SDK 说明](../../docs/development/ctp-binding-selection.md)；[环境选择及时段](../../docs/development/test-environments.md#simnow-environments)另行核对。模板、凭据或已通过的夹具均不授权连接和交易。

## 私有文件与证据

- 在仓库根目录工作；本机 `*.local.toml`、`tts-7x24.local.env` 由 Git 忽略，权限 `0600`。首次创建用排他写入，不覆盖现有凭据或更换地址。
- SDK 与原始头文件保留在 `test_data/local/sdk/`。复验前核对具体发行包、哈希、平台和家族。独立工具 [ctp-sdk-version.rs](../../tools/ctp-sdk-version.rs) 会加载传入的两份库并调用 `GetApiVersion`；不是静态读取，且通过不证明完整 ABI 或前置兼容。
- 私有采集保存在 `test_data/local/evidence/captures/`，不提交原始回报。见[证据存储规则](../../docs/testing/evidence-storage.md)和[采集工具](../../tools/ctp-capture/README.md)。原厂 `production_mode` 由目标环境提供；OpenCTP 6.7.2 工厂无此参数。

### 私有配置名称迁移（一次性）

旧 `simnow.first.local.toml` 对应 `simnow-simulation.local.toml`，旧 `simnow.local.toml` 对应 `simnow-7x24.local.toml`。保留内容与端点，在仓库根运行：

```bash
python3 -B config/test-environments/migrate-local-configs.py
```

[迁移脚本](migrate-local-configs.py)核对忽略状态、普通文件、同组前置与显式布尔模式；发现冲突或未知配置则停止，不覆盖目标、不打印凭据。TTS 私有配置不变。
