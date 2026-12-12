# 本机证据与 SDK 存储契约（2026-12-12）

历史采集位于 target/test-environment-state，历史报告位于 target/validation；owner 已执行 cargo clean，原始采集目录缺失。既有报告保留为历史观察，不伪造恢复。

| 路径 | 职责 |
|---|---|
| target/ | Cargo 可重建产物及临时 fixture |
| test_data/local/sdk/ | 本机 SDK 头、转码头与共享库，Git 忽略 |
| test_data/local/evidence/captures/ | 原生采集与每次运行私有流文件，Git 忽略 |
| test_data/local/evidence/validation/ | 回归/研究报告、日志、哈希与不可重复实证，Git 忽略 |
| test_data/（local/ 除外） | 经确认允许提交的测试数据 |
| test_data/local/ | 本机测试环境及证据的统一根目录，整体 Git 忽略 |
| docs/ | 脱敏研究结论及验收记录 |

路径默认相对仓库根目录。保留显式覆盖，但不得将需保留的数据放回 target 或其他可清理目录；自定义 CARGO_TARGET_DIR 也不得覆盖持久目录。Git 忽略不是加密或备份。

本机初始化（仓库根目录）：

```bash
umask 077
mkdir -p test_data/local/evidence/captures test_data/local/evidence/validation test_data/local/sdk
chmod 700 test_data/local test_data/local/evidence test_data/local/evidence/captures test_data/local/evidence/validation test_data/local/sdk
# 若旧目录或备份仍存在，停用采集工具并核对后再复制，不覆盖旧记录。
# cp -an target/test-environment-state/. test_data/local/evidence/captures/
# cp -an target/validation/. test_data/local/evidence/validation/
# cp -an target/test-environments/. test_data/local/sdk/
# 上一版独立根目录如已产生数据，核对后复制到统一目录，不覆盖、不自动删除源文件。
# cp -an evidence/. test_data/local/evidence/
# cp -an local/sdk/. test_data/local/sdk/
```

SDK 如已丢失，从可信原包恢复到新 profile 路径并验证原哈希，不猜测版本或换 ABI。自定义 profile 手工更新 state.root 与 sdk 路径。结算正文仅在显式授权的只读请求中保存：CTP_CAPTURE_SETTLEMENT_BODY=1 与 CTP_CAPTURE_SETTLEMENT_DAY 同用，落入本次 run/settlement.body（0600）；保留 CTP_SETTLEMENT_BODY_PATH 显式路径，二者互斥。未设置保存开关不保存全文。

历史报告路径、SHA 及证据等级不回写。原始数据需独立私有备份；git clean -x/-X 仍可能删除 Git 忽略数据。只规避默认 cargo clean，不保证任意清理命令或磁盘故障下的耐久性。开发工具变更不修改生产 adapter；本机编译与路径回归待执行。

2026-12-12：用户确认统一使用 test_data/local/。为防止上一版根目录中的私有文件在迁移前意外进入 Git，暂时保留 /evidence/ 与 /local/sdk/ 的旧忽略规则；它们不再是默认输出位置。确认本机迁移与备份完成后才可移除旧忽略规则。
