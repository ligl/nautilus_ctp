# CTP-FEE-FIRST-PUBLICATION-037 首次成交费用与迟到补费

在锁定 Nautilus `4fe0e3c3b60f05b31f8682f24609d5914ddd4267` 的真实 Rust LiveNode 中，用同一笔买入 1 手、价格 100、成交号 T1 做最小对照。本实验假定稍后取得可归属于 T1 的 CNY 2.50 费用，费用是人工输入。两个场景均经公开执行事件队列及正常策略回调。[结构化结果与采集哈希](fee-first-publication.json)

| 公开接口输入 | Core 与策略的可见状态 | Portfolio 已实现净损益 |
|---|---|---:|
| 立即发 `OrderFilled(None)`，随后按原 T1、原数量价格发送 `OrderFilled(Some(2.50))` | Core 日志确认补发被去重。策略只收到一次 T1，逐笔费用仍为未知，持仓无佣金记录 | CNY 0.00 |
| 先发柜台全成 `OrderStatusReport`，待费用已知时才首次发 `OrderFilled(Some(2.50))` | 客户端启用 `requires_authoritative_fills()`。收到全成报告与首次成交之间，Core 订单仍为 `ACCEPTED`、成交量 0、无仓位。随后策略收到一次 T1，成交和持仓都记录 CNY 2.50 | CNY −2.50 |

两个场景最后均只有一笔成交、一个 1 手仓位。账户权益均为 CNY 997.50，说明账户金额一致不足以证明逐笔费用与净损益一致。旧的 `OrderWithFills`、运行期 `MassStatus` 补报对照也已重跑，六组补费均未生效，两组启动时费用已知的对照仍通过。

接口裁定为**有条件支持首次发布时已匹配费用**。等待费用会同时推迟 Core 和策略看到真实成交及持仓。若需要即时成交和迟到补费同时成立，同一成交事件重报以及此前测试的报告路径均未满足。CTP 能否及时取得及唯一匹配权威逐笔费用仍待柜台证据裁定。

同轮复核 TTS 跨日样本。北京时间 2026-11-29 14:34 的 Trader 登录交易日与原开仓交易日均为 20261129，查询仍为今仓 1、昨仓 0。原厂有仓跨日后的可平昨量和原成交身份仍待真实样本。

## 复现

```bash
CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 cargo build --locked --offline \
  --manifest-path validation-probes/semantic-probe/Cargo.toml --bin funds-fees
target/debug/funds-fees docs/validation/fixtures/fee-first-publication.json \
  target/validation/fee-first-publication-037.json
```
