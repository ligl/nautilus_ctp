# SHFE 6.7.13 手续费离线证据验证（2026-12-12）

参照 [J16](../architecture/ctp-protocol-and-domain-study.md#j16-费用外部实证复算与研究方向收敛2026-12-12)。只读工具不连接柜台、不确认结算、不发送订单、不修改原始文件、不扩大生产支持范围。

## 1. 首轮：自动盘点现有数据

```bash
python3 tests/regression/verify-ctp-6713-commission.py --self-test
python3 tests/regression/verify-ctp-6713-commission.py \
  --root test_data/local/evidence/captures > /tmp/ctp-6713-commission-inventory.json
```

只输出候选 run、Trader 登录日、合约、数量及 events 哈希；不输出原生交易号、结算正文或账户标识。原始数据保留 owner-local。历史 run 的 SDK 版本是 summary 声明，不等同 runtime ABI 认证；盘点不是验收。缺失或不合格 run 不列入候选；读取到但不合格的记录按原因计数。

## 2. 显式选择同账户证据进行逐笔复算

从盘点结果选择真实同账户同柜台的 Trade query、Instrument + CommissionRate query，以及明确请求目标交易日的 SettlementInfo query。rate run 必须包含对应 Instrument 与唯一费率行；优先同日费率，不将跨日匹配作为有效时间证明。结算正文必须是该 settlement run 当时通过 CTP_SETTLEMENT_BODY_PATH 保存的原始字节文件；不要上传或提交它。工具按原始回调顺序逐片验证长度及 SHA256。仅支持已观察的 bilingual Transaction Record pipe-table 家族，严格匹配表头；成交号表头使用实际名称（默认 TradeID），不猜测未知格式。

```bash
python3 tests/regression/verify-ctp-6713-commission.py \
  --trade-run <trade-run-directory> \
  --rate-run <rate-run-directory> \
  --settlement-run <settlement-run-directory> \
  --body <private-original-statement> \
  --day 20261201 --instrument hc2701 \
  --trade-id-column TradeID --same-account
```

占位符需替换，且 --same-account 仅在操作者确认三份采集同账户同环境后使用。旧采集 account_alias=A 不具备跨 run 身份证明力。若原生交易日、成交号、自然成交日、方向、开平、价格、数量、投机属性或费率范围不匹配，拒绝复算；若历史结算格式与严格 parser 不同，报告 BLOCKED，先本机确认表头与格式，不放宽身份匹配。若现存采集缺失，不自动重跑交易。输出只有业务范围、统计、计算候选与证据哈希。

## 3. 解释

CANDIDATE_MATCH 表示选定样本中逐笔按额 half-up 至分再加按手费用命中；不表示生产放行。还比较 half-even、截断、逐手与整笔合计舍入，并提供逐委托与全样本累计取分总额；当同一委托含多个成交时，只有总额候选产生不同结果才能判别粒度（相同则无判别力）。multi_fill_orders 为包含两笔或以上成交的唯一委托数量。费率查询时间、账户绑定和结算作用域仍需结合原始证据审查；查询时间同日不等于全日有效。不同 SDK、其他市场、普通 Close、组合及不明确投资单元不在此验证范围。

本次未获取 owner-local 正文或执行新的柜台实验。工具自测仅是合成数据，需在本机执行；真实复算、locked Core 消费及生产柜台验收仍待完成。禁止把本工具当作生产结算 parser 或用结果解除未知费用 gate。

根目录缺失为 BLOCKED，存在但无候选也返回 2。默认正文可由 `CTP_CAPTURE_SETTLEMENT_BODY=1` 显式保存在对应 run 的 `settlement.body`。

## 2026-12-12：公开结算算例与 Core 消费回归

外部样本固定至 [futures-position-simulator-go@c1a9562](https://github.com/dream-until-dawn/futures-position-simulator-go/tree/c1a95625df7251e1ffb08073dc5464fc2a1075cf/testdata/refdata)。费率使用 20260915 声明快照；七张结算单共 108 条，取 86 条具备本合约费率、单一投资者范围且费用档位无歧义的记录（SHFE 39、其他市场 47；金额计费 63，按手/零费 23，多手金额计费 16）。排除 9 条缺少本合约费率及另外 13 条通用 Close 档位歧义记录；不借用同品种费率，不使用结算金额反选档位。乘数由成交额/(价格×手数) 推得且为整数，不能独立证明交易所合约定义；跨日费率有效性、实际账户一致性和 SDK 版本均未证明。CSV 仅保留计算所需公开数值与源行定位，不含账户或资金摘要。其他市场算例只检验算术，不扩展适配器支持。

研究候选仅在 Rust 测试内：金额计费逐成交 half-up 到分，固定费率须已为整分；混合费率、亚分固定费率、未知费率仍拒绝，不预先裁定。保留现有未舍入 RateTerms 估算和合成高精度消费测试。独立 settlement-cents LiveNode fixture 以 3.11/3.14 元作为 oracle，检验成交时点 reported balance 未重复扣减、Order 费用、Position 净盈亏及最终柜台报告；不宣称真实费率查询已验证，也不启用生产费用。

本机验证：

```bash
cargo test --locked --no-default-features --features ctp --lib settlement_candidate
python3 tests/regression/run-native-command-fixture.py --family ctp --settlement-cents
```

上述新增 Rust 和 SDK fixture 尚未运行；定点算术离线对照已完成。当前无原始本机采集，不重新发起真实交易。

Native fixture 默认从 Cargo.toml 的 ctp2rs pin 自动定位对应 SDK 头文件；可通过非空 `--headers` 或对应 `HEADERS_CTP` / `HEADERS_OPENCTP` 显式覆盖。路径为空时自动定位，缺失/不唯一时在编译前报告原因。
