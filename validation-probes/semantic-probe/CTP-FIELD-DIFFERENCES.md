# CTP-FIELD-DIFF-008：相对官方持仓侧映射的最小信息损失反例

状态：先行判据已执行，六对反例符合预期；见[差异裁定](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/ctp-position-offset-differences.md)。对应Δ01/Δ02、R01/R02。参照锁定OKX的按合约/多空构造venue_position_id、Bybit的side/reduce_only选择持仓侧、IB的专属订单tags。不会重跑这些官方adapter或验证通用Core功能。

输入是6.7.13字段名/字符枚举形状的人工反例，不是柜台回报。持仓行只采用已登记历史指南S-HIST中的汇总口径：Position为当前总量，TodayPosition为当前今仓，当前昨仓为二者之差；YdPosition作为原始昨收盘字段保留。该口径不批准用于任何当前交易所。冻结分配只来自另外显式给定的完整、已接受、未成交平今/平昨订单；不根据LongFrozen/ShortFrozen名称猜分配规则。

每个反例有A/B两个可替代业务状态：

1. 总仓与均价相同、今昨不同：普通side聚合报告相同，平今可用量/允许结果不同。
2. 持仓查询行完全相同、冻结总量相同、活动订单的平今/平昨不同：仅查询汇总行无法恢复今昨冻结分配，必须合并订单意图；Core投影也相同。
3. 套保属性不同：按side-only身份投影相同；候选身份纳入HedgeFlag后可区分。目标属性的报单不能任意消耗另一属性仓位。
4. 投资单元不同：side-only投影相同；候选身份纳入InvestUnitID后可区分。
5. 只有日切导致今昨变化、总仓不变：需要改变今昨账本；候选持仓身份不因TradingDay/PositionDate变化而变更。这里只是人工库存迁移，不验证结算规则。
6. CTP查询订单的CombOffsetFlag为平今/平昨，而其他通用订单属性相同：构造出的普通OrderStatusReport相同，不能从该报告单独恢复原开平意图。须保留原始订单/意图；不能把tags用于原始提交的先例误当作外部查询报告天然携带tags。

探针只检查这些投影是否存在信息损失，并验证候选维度键能区分静态属性；不声称已实现完整适配器、实时策略消费、自定义数据发布、细分持仓恢复或真实市场冻结映射。报告比较固定业务字段，剔除随机report_id及接收时间；时间、UUID和新造ID不能充当业务维度。

预期独立写在fixture。成功的含义是确认具体差异及候选边界，既不把信息损失等同Core整体不可实现，也不把额外JSON账本算成完整支持。与001/004/005相比，本轮新增的是CTP字段到官方式投影的反例和归因，不是新增LiveNode组合。

## 复现

```bash
CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 cargo build --locked --offline --manifest-path validation-probes/semantic-probe/Cargo.toml --bin ctp-field-differences
mkdir -p target/validation
target/debug/ctp-field-differences docs/validation/fixtures/ctp-field-differences.json target/validation/ctp-field-differences.json
```

只构建新增的差异二进制，不改共享探针或依赖。不运行既有节点/门禁实验。输出expectations_matched表示信息损失反例符合预期，不表示CTP兼容通过。原始订单状态3按本人工示例归为Accepted，TIF固定Day且双方一致；未声明通用CTP状态/TIF转换已实现。自定义策略消费路径另列为待验证，不计本轮已通过。
