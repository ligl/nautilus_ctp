# SIMNOW-SDK-001 原生 API 创建与配置校验

2026-11-26，Linux x86_64。使用本机 6.7.13 候选包和固定 ctp2rs revision `2bad971d48d30ee5923f75e82f39dd58b8fe0af9`。两组库的 SHA-256 与环境准备记录一致。绑定使用本机 UTF-8 头文件离线构建。[环境准备](environment-preparation.md) · [构建和运行命令](../../../validation-probes/tts-probe/README.md#simnow-6713-探针)

| 验证项 | 实际结果 |
|---|---|
| 本机 SDK | Linux SDK 运行库经校验后创建 MD 和 Trader API、注册 SPI 并释放。离线 smoke 使用 `production_mode=false`，跳过 `Init`，退出码 0。 |
| 配置检查 | 当前本机配置缺少行情前置，在线命令在连接前退出。另用合成输入确认缺少 SDK 模式、仅填一项客户端认证参数和混用 TTS SDK 配置均被拒绝。格式错误只报偏移，输出中无凭据行。 |
| 回归 | TTS 与 SimNow 的独立构建各通过 2 个现有单元测试，TTS LiveNode 编译检查通过。TTS 7×24 复跑成功，收到 11 条回调，覆盖登录、四类查询及 `rb2701` 行情。 |

最新本机 SDK smoke 目录为 `target/test-environment-state/simnow/run-1795685677358242908-3`。SimNow 前置连通、客户端认证、登录和只读查询待填两端地址及该前置所需的 SDK 模式后执行。子环境名称可作为记录补充。该结果仅覆盖本机创建和释放，完整 ABI 与柜台接受的 SDK 版本仍待核对。

后续已在 SimNow 第二套 API 测试环境完成线上只读采集。[SIMNOW-READ-ONLY-001](simnow-read-only.md)
