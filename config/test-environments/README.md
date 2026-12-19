# 测试环境准备配置

这些 TOML 文件登记 SDK 与连接参数。ctp2rs 0.2.0 移除了 OpenCTP 6.7.11 feature；TTS 6.7.11 的 profile、库和在线证据仅属于旧 ctp2rs 0.1.11 基线。当前 OpenCTP feature 改用 ctp2rs 上游的 6.7.2 SDK。仓库现存 6.7.2 `.so` 是 ctp2rs 内置的 Linux SDK，不是经供应方核实的 TTS 发行包；版本加载通过不证明 TTS ABI 或前置兼容。独立版本探测工具直接接收库路径，不读取 credentials。

- [TTS 7x24](tts-7x24.example.toml)保留历史连接端点与私有凭据环境变量名；当前 6.7.2 profile 只用于版本/离线构建校验，在线连接门禁未通过。旧 6.7.11 的双前置登录和只读查询证据仅适用于旧 binding。[历史只读采集结果](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/tts-read-only.md)
- [SimNow](simnow.example.toml)用于原厂 SDK 和柜台复验。6.7.13 已在7×24 测试环境通过双前置登录、查询和首条行情采集。[SimNow 只读结果](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/simnow-read-only.md)

## 文件分工

| Git 跟踪文件 | 职责 |
|---|---|
| simnow.example.toml | 两种 SimNow 环境共用的原厂 SDK 基线 |
| simnow-simulation.example.toml | 仿真环境连接模板（无凭据） |
| simnow-7x24.example.toml | 7×24 测试环境连接模板（无凭据） |
| tts-7x24.example.toml | OpenCTP TTS 7×24 SDK/连接配置 |
| migrate-local-configs.py | 既有私有配置一次性迁移 |

本机 `simnow-simulation.local.toml`、`simnow-7x24.local.toml`、`tts-7x24.local.env` 始终由 Git 忽略。新安装可从对应模板创建私有 TOML，先设权限0600再填凭据；仿真模板须显式填写实际前置要求的 production_mode。已有本机配置不要用模板覆盖。

路径均相对于仓库根目录。SDK 与转码副本放在已忽略的 `test_data/local/sdk/`，采集状态在 `test_data/local/evidence/captures/`，仅可重建探测二进制放在 `target/`。旧本机自定义 profile 需同步更新。详见 [证据存储契约](../../docs/testing/evidence-storage.md)。原始头文件不修改，UTF-8构建副本单独保存，校验值见[准备记录](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/environment-preparation.json)。

复现已执行的库版本探测（只适用于已核对来源、哈希及导出签名的 Linux x86_64 库）：

```bash
mkdir -p target
rustc --edition=2024 tools/ctp-sdk-version.rs -o target/ctp-sdk-version
timeout 15s target/ctp-sdk-version "$PWD/test_data/local/sdk/simnow/6.7.13/lib/thostmduserapi_se.so" "$PWD/test_data/local/sdk/simnow/6.7.13/lib/thosttraderapi_se.so" 6.7.13
timeout 15s target/ctp-sdk-version "$PWD/test_data/local/sdk/tts/6.7.2/lib/thostmduserapi_se.so" "$PWD/test_data/local/sdk/tts/6.7.2/lib/thosttraderapi_se.so" 6.7.2
timeout 15s target/ctp-sdk-version "$PWD/test_data/local/sdk/tts/6.7.11/lib/thostmduserapi_se.so" "$PWD/test_data/local/sdk/tts/6.7.11/lib/thosttraderapi_se.so" 6.7.11
```

工具会执行库的原生加载和 GetApiVersion，因此并非纯静态扫描；它不会创建 API 实例、调用 Init、登录或下单。通过仅证明该库能加载并报告预期版本，不证明 ctp2rs 编译、完整 ABI、前置接受该版本或业务兼容。

后续实际连接配置由本机环境变量注入账号、密码及认证参数，不将真实值写入此处。具体子环境未确定前，不从历史博客复制 IP，也不根据“SimNow 7x24”名称推断结算和行情日期；服务可用性必须另测。

本机 TTS 7×24 凭据可放在同目录的 `tts-7x24.local.env`。该文件由 Git 忽略，权限设为 `0600`，通过子 shell 加载到探针环境。[运行命令](../../tools/ctp-capture/README.md#只读测试)

本机 SimNow 参数位于同目录的 `simnow-7x24.local.toml`。文件由 Git 忽略，权限设为 `0600`。该文件为7×24 测试环境前置，SDK 模式为 `production_mode=true`。仿真环境已有独立私有配置 `simnow-simulation.local.toml`，同样 Git 忽略、权限 0600；真实收盘、跨日及结算采证必须使用仿真环境。两套端点、服务时间及适用证据见[统一环境说明](../../docs/development/test-environments.md#simnow-environments)。[SimNow 探针运行说明](../../tools/ctp-capture/README.md#simnow-6713-探针)


### 私有配置名称迁移（一次性）

在仓库根目录执行：

```bash
python3 -B config/test-environments/migrate-local-configs.py
```

Python 3.11+，仅标准库及 Git。把原 simnow.first.local.toml 迁移为 simnow-simulation.local.toml，原 simnow.local.toml 迁移为 simnow-7x24.local.toml。两个 profile 均预检后才开始改名：确认路径未跟踪且受 Git 忽略、普通文件、匹配已登记的同组 MD/Trader 端点、显式布尔 production_mode。拒绝旧新文件同时存在、缺文件、未知端点或格式错误，不打印凭据，不覆盖目标。保留文件内容并设0600；支持重复运行和中途部分完成后的继续运行（若同一文件两名称均存在须人工消歧）。TTS 私有配置不变。无需联网、编译或重输凭据。旧名称不作为默认路径，也不自动回退。

离线验收：临时 Git 仓库和虚拟配置已验证成功及重复执行、错误端点、冲突、符号链接、缺失、TOML 格式错误、已跟踪文件七种场景；真实 owner-local 文件仍由操作者本机运行验证。
