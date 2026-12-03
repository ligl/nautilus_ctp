# CTP-SIMNOW-POSITION-FUNDS-043 有仓账户的可用资金与权益

用 SimNow 6.7.13 同日实收快照对照公开 `AccountState`、风控和 Portfolio。持仓为 `rb2701.SHFE` 多 1 手、开仓价 3079、合约乘数 10。挂平今单时，柜台权益为 21,999,970.747 元，浮亏 10 元，可用资金约 21,995,041.233 元。当前保证金 4,926.40 元加冻结手续费 3.114 元，解释该快照的权益与可用资金之差。撤单后可用资金增加约 3.114 元。[采集哈希与消费者结果](simnow-position-funds.json)

| 资金投影 | 风控可用资金 | Portfolio 权益 |
|---|---:|---:|
| 直接将柜台 `Balance` 映射为 Core 的现金总额 | 21,995,041.23 | 21,999,960.75 |
| 现金总额取 `Balance - PositionProfit`，策略可用资金保留柜台 `Available` | 21,995,041.23 | 21,999,970.75 |

两组都按同一分位精度输入，使用重现柜台浮亏 10 元的标记价 3078。第二组权益与柜台值按分一致。账户模型的 locked 取满足 Core 余额恒等式的残差，柜台保证金及冻结字段保留原值。受控风控对照中高于可用资金的委托被拒，较低的委托到达执行客户端。风控订单和保证金模型参数属于探针输入。结论适用于该实际快照的权益及可用资金映射，其他账户模式、标记价来源、完整保证金计算和权威逐笔费用仍独立验收。既有 16 个资金与费用对照及 8 个补费对照复跑完成。

## 复现

```bash
CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 cargo build --locked --offline \
  --manifest-path validation-probes/semantic-probe/Cargo.toml --bin funds-fees
target/debug/funds-fees docs/validation/fixtures/simnow-position-funds.json \
  target/validation/funds-043.json
```
