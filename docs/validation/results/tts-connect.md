# TTS-CONNECT-001：ctp2rs 真实双前置连接

日期：2026-11-11；Linux x86_64，Rust/Cargo 1.99.1、libclang 18。结果：**TTS 6.7.11 绑定构建与连接子项 PASS；登录、查询和 Nautilus 业务满足性 NOT_RUN**。

## 输入与执行

使用[独立工具](../../../validation-probes/tts-probe/README.md)，ctp2rs revision `2bad971d48d30ee5923f75e82f39dd58b8fe0af9`；显式关闭默认 features，只启用 `v1alpha1`、`openctp`、`ctp_v6_7_11`。解析图同时包含该 SDK feature 引入的 `union`、`dynlib`，没有第二个 SDK 版本。独立 Cargo.lock 固定依赖，根工程 manifest/lockfile 不变。

原始 TTS 包及库沿用[环境准备指纹](environment-preparation.json)，构建使用其 UTF-8 头文件副本。配置见[TTS TOML](../../../config/test-environments/tts-7x24.example.toml)，显式 `production_mode=false`。前置 MD `tcp://trading.openctp.cn:30011`、Trader `tcp://trading.openctp.cn:30001`。

按运行说明设置构建环境变量后，执行 `cargo check`、`cargo test --locked --offline`、`cargo build --locked --offline`，均退出 0。两个测试通过，覆盖字段截断/NUL 拒绝以及空终止回报与队列溢出的区分；不计为 CTP 业务用例通过。

实际连接命令（退出 0）：

```bash
timeout 45s target/tts-probe/debug/nautilus-ctp-tts-probe config/test-environments/tts-7x24.example.toml --connect-only
```

输出：

```text
Both TTS fronts connected; no account authenticated yet
Evidence directory: target/test-environment-state/tts-7x24/run-1794387985926125342-376795
```

记录到 MD 和 Trader 各一个 `front_connected` 原生回调，`summary.json` 为 PASS、事件数 2；`nautilus_engine_involved=false`、`ctp_business_compatibility=UNVERIFIED`、`orders_submitted=0`。API 通过 RAII 释放后进程正常退出。

另在移除凭据环境变量的子进程执行 `--read-only`：退出 1，提示设置 `CTP_TTS_USER_ID`，在创建 API 前结束。当前未提供凭据，没有执行登录、查询、订阅、结算确认、报单或撤单。

运行产物在忽略的 `target/validation/tts-*` 与上述 run 目录；脱敏回调、工具/锁文件/库/日志哈希及结果保存在[机器记录](tts-connect.json)。配置指纹对应补入本次状态后的文件；这些状态文字更新没有改变实际执行的连接、绑定与SDK参数。

## 对目标的意义与剩余工作

这一结果确认 ctp2rs 在本机能够生成 TTS 6.7.11 绑定、创建 API、调用 Init、连接两个真实前置并收到回调。尚未完成全部 ABI/虚表核验、持续运行、异常退出或并发关闭验证；连接不证明账号可用，也不证明可交易。

下一步在本机注入凭据运行只读采集，再将资金/持仓/订单/成交回报送入真实 Nautilus 公共客户端及 Engine。优先断言 R02/R06/R09：双向今昨持仓、查询完成语义、未知手续费及账户资金投影；不能用工具自身的 JSON 输出代替这些断言。TTS 是主要在线测试，SimNow 留作最终原厂差异验证。G0/G1 整体及 R01–R12 状态不变。

## 2026-11-26 TTS 7×24 复验

北京时间17:15，用同一TTS 6.7.11配置重新运行 `--connect-only`，退出码为0，行情和交易前置各收到一次原生 `front_connected`。随后运行LiveNode的 `--tts-fronts`，两个前置再次连通。启动对账在缺少登录和查询覆盖时返回 `RECOVERY_REQUIRED`，两端API各释放一次，节点最终为 `Stopped`。

`--read-only` 在加载凭据时因当前进程缺少 `CTP_TTS_USER_ID` 退出，`CTP_TTS_PASSWORD` 也未注入。登录、资金/持仓/订单/成交查询和行情订阅本轮仍为 NOT_RUN。7×24前置循环重放交易日行情，因此后续采集须记录回报业务日期和本机接收时间。[openctp 环境说明](https://github.com/openctp/openctp/wiki/CTP%E6%8E%A5%E5%8F%A3%E5%BC%80%E5%8F%91%E2%80%9C%E8%91%B5%E8%8A%B1%E5%AE%9D%E5%85%B8%E2%80%9D)

本地证据目录位于 `target/test-environment-state/tts-7x24/`。

| 产物 | SHA-256 |
|---|---|
| `run-1795684544116080436-3/summary.json` | `0226ebb72b8e63cec559524dced6896d1ab0eb0b3fc64cb03390a93aa0c1f83b` |
| `run-1795684544116080436-3/events.jsonl` | `8516a3b03c5c9552dfd9f008d87b9a42d721fdd1adc60eb6911ff9bdad10b539` |
| `node-1795684555110402844-4/node-result.json` | `297d11fabc9169721b55315fc4513c867bedbb5bfb1459ecdc61b7da32e14f7c` |

同日17:17–17:18，使用独立账号运行通过登录、只读查询与首条回放行情采集。[TTS-READ-ONLY-001](tts-read-only.md)
