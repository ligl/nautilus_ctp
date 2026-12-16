# 测试环境准备配置

这些 TOML 文件登记 SDK 与连接参数。TTS配置已由[只读采集工具](../../tools/ctp-capture/README.md)读取；尚无Nautilus适配器配置加载器。独立版本探测工具直接接收库路径，不读取这些文件或任何 credentials 环境变量。

- [TTS 7x24](tts-7x24.example.toml)是主要在线测试环境。6.7.11库加载、ctp2rs编译、双前置登录、只读查询以及一条回放行情采集已通过。[只读采集结果](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/tts-read-only.md)
- [SimNow](simnow.example.toml)用于原厂 SDK 和柜台复验。6.7.13 已在7×24 测试环境 API 测试环境通过双前置登录、查询和首条行情采集。[SimNow 只读结果](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/simnow-read-only.md)

路径均相对于仓库根目录。SDK 与转码副本放在已忽略的 `test_data/local/sdk/`，采集状态在 `test_data/local/evidence/captures/`，仅可重建探测二进制放在 `target/`。旧本机自定义 profile 需同步更新。详见 [证据存储契约](../../docs/testing/evidence-storage.md)。原始头文件不修改，UTF-8构建副本单独保存，校验值见[准备记录](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/environment-preparation.json)。

复现已执行的库版本探测（只适用于已核对来源、哈希及导出签名的 Linux x86_64 库）：

```bash
mkdir -p target
rustc --edition=2024 tools/ctp-sdk-version.rs -o target/ctp-sdk-version
timeout 15s target/ctp-sdk-version "$PWD/test_data/local/sdk/simnow/6.7.13/lib/thostmduserapi_se.so" "$PWD/test_data/local/sdk/simnow/6.7.13/lib/thosttraderapi_se.so" 6.7.13
timeout 15s target/ctp-sdk-version "$PWD/test_data/local/sdk/tts/6.7.11/lib/thostmduserapi_se.so" "$PWD/test_data/local/sdk/tts/6.7.11/lib/thosttraderapi_se.so" 6.7.11
```

工具会执行库的原生加载和 GetApiVersion，因此并非纯静态扫描；它不会创建 API 实例、调用 Init、登录或下单。通过仅证明这两个特定库在本机能加载并报告预期版本，不证明 ctp2rs 编译、完整 ABI、前置接受该版本或业务兼容。

后续实际连接配置由本机环境变量注入账号、密码及认证参数，不将真实值写入此处。具体子环境未确定前，不从历史博客复制 IP，也不根据“SimNow 7x24”名称推断结算和行情日期；服务可用性必须另测。

本机 TTS 7×24 凭据可放在同目录的 `tts-7x24.local.env`。该文件由 Git 忽略，权限设为 `0600`，通过子 shell 加载到探针环境。[运行命令](../../tools/ctp-capture/README.md#只读测试)

本机 SimNow 参数位于同目录的 `simnow-7x24.local.toml`。文件由 Git 忽略，权限设为 `0600`。该文件为7×24 测试环境 API 测试前置，SDK 模式为 `production_mode=true`。仿真环境已有独立私有配置 `simnow-simulation.local.toml`，同样 Git 忽略、权限 0600；真实收盘、跨日及结算采证必须使用仿真环境。两套端点、服务时间及适用证据见[统一环境说明](../../docs/development/test-environments.md#simnow-environments)。[SimNow 探针运行说明](../../tools/ctp-capture/README.md#simnow-6713-探针)


### 私有配置名称迁移（一次性）

规范名称为 `simnow-simulation.local.toml`（原 `simnow.first.local.toml`，30011/30001）及 `simnow-7x24.local.toml`（原 `simnow.local.toml`，40011/40001）。在仓库根目录运行：

```bash
(
    cd config/test-environments &&
    for pair in 'simnow.first.local.toml simnow-simulation.local.toml' 'simnow.local.toml simnow-7x24.local.toml'; do
        read -r old new <<< "$pair"
        if [ -f "$old" ] && [ ! -e "$new" ]; then
            mv -n -- "$old" "$new"
            chmod 600 "$new"
        elif [ -e "$old" ] && [ -e "$new" ]; then
            printf 'Both files exist; resolve manually: %s %s\n' "$old" "$new" >&2
        fi
    done
)
```

不覆盖现有新配置、不读取或复制凭据、不修改前置、权限及账户语义。旧路径不再作为脚本默认值，也不自动回退；如使用自定义私有 profile，可继续通过显式路径传入支持该参数的入口。两个新文件仍由既有 `*.local.toml` 规则忽略。共享 SDK 示例、构建 feature 与历史 capture 路径保持不变。
