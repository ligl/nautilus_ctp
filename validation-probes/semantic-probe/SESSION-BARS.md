# CTP-SESSION-BAR-009：多时段与业务交易日的差异验证

状态：先行判据已执行，见[条件验证结果](../../docs/validation/results/session-bars.md)。对应Δ06、R07/R08及BAR-P0-01/02/04/05。只验证CTP相对普通时钟聚合的额外时段/交易日语义，不扩展通用聚合器回归。

## 独立输入与预期

人工Asia/Shanghai时段表，明确给出每个session的自然时间起止及所属TradingDay，不声称代表任何当前交易所/品种。半开区间[start,end)，边界事件属于下一个开放区间；休市不生成空柱。分钟/小时分别验证每session重新锚定、休市前收短柱，以及按有效交易时长跨session累计；日线跨同一TradingDay的全部session，最后session结束才完成。黄金OHLCV与收线时间写在fixture，不由候选实现生成。

1. 对齐的两个分钟时段：关闭无更新柱时原生分钟聚合应与预期一致；开启时在休市间隙产生额外柱，不符合本profile。
2. 09:00–10:15、10:30–11:30的小时聚合：预期09–10、10–10:15短柱、10:30–11:30，检查原生固定小时边界是否混入两个session。
3. 夜盘跨午夜、接次日多个日盘session：同一TradingDay合成一根日线；原生当地午夜边界应拆开，15小时固定偏移在该普通工作日样例可作为正向对照。
4. 周五夜盘/周六凌晨与周一日盘属于同一人工TradingDay：日线保持一根；原生午夜和15小时偏移均不应被假定能合并跨周末的数据。

数据是CTP DepthMarketData字段形状的人工快照。ActionDay/UpdateTime/UpdateMillisec在本profile中共同给出真实自然时间；TradingDay独立保留并与session表核对。Volume为同一交易日累计量，显式已知期初累计0，跨自然午夜/周末不重置；价格为采样LastPrice。因此输出仅为采样快照OHLCV，不冒充完整逐笔极值或实际市场回报。

## 执行与验收

原生路径实际调用锁定TimeBarAggregator和VirtualClock，用定时器关柱，不注入虚假行情触发flush。记录每项配置的完整结果；原生能匹配的子项保留正向结论。

候选独立聚合器按显式session/交易日生成标准External Bar及关联CtpSessionBarContext。六个独立LiveNode的数据客户端从同一输入执行候选聚合，通过DataEvent/DataEngine把context与Bar传给实际策略；策略通过subscribe_data/on_data、subscribe_bars/on_bar读取，不访问适配器私有账本。检查OHLCV、真实收线时间、TradingDay、短柱标记、全部元数据先于对应Bar到达，且Core缓存保留标准Bar。

补充累计有效交易时间用例：09:00–10:15、10:30–11:30按60分钟交易时长聚合，预期10:00、11:15收满柱，11:30收最后15分钟短柱；第二根跨休市间隙，但休市时间不计入时长，使用显式TRADING_TIME策略。

再补两个连续业务交易日：同一自然日15:00前后与21:00的TradingDay不同，累计量在21:00随业务日切换从12回到1；午夜业务日不变时保持累计。两根日线独立校验，避免仅测试单一交易日。

另验证业务交易日标签冲突、休市输入及同一TradingDay内累计量下降的明确拒绝；未声明通用去重/重连/迟到修正已解决。

本轮使用确定性事件时间驱动，比较离线输出、真实LiveNode消费者与独立预期。未运行BacktestEngine或真实墙钟跨夜；不把同实现的两次输出相等当成完整回测/实时等价证明。日历/聚合只覆盖此显式profile，真实市场日历及CTP时间字段差异另验。

## 复现

```bash
CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 cargo build --locked --offline --manifest-path validation-probes/semantic-probe/Cargo.toml --bin session-bars
mkdir -p target/validation
probe_session_root=$(mktemp -d "$PWD/target/validation/session-bars.XXXXXX")
timeout 120s target/debug/session-bars docs/validation/fixtures/session-bars.json "$probe_session_root/run" "$probe_session_root/result.json"
```

最终输入为六个场景、10组原生配置、3个输入异常。历史工作目录run-001为初始四场景、run-002为五场景，最终run-003包含跨两个业务日的第六场景，均保留原输出。新增直接依赖nautilus-data（同一锁定revision）及jiff 0.2.42（关闭默认features），版本均已在锁文件中；最终锁变更仅为探针包的两个直接依赖边，没有增加或升级其他包。

原生聚合采用LeftOpen及close timestamp，虚拟驱动明确先处理同一时刻的到期定时器，再输入快照，以对照本实验[start,end)归属。不声称其他调度顺序或历史预热路径也有相同边界行为。候选按各自然时间截止点推进确定性时钟，即使休市/日收盘后没有行情，也按deadline生成输出；不靠下一条伪造行情收线。

标准Bar没有TradingDay/partial/policy字段，关联context通过独立CustomData消息传给策略。实验每条Bar流只采用一种policy。多套policy并行、真实墙钟定时器、动态日历及数据迟到尚未验证。context持久化和恢复见[CTP-PERSISTENCE-010](../../docs/validation/results/session-bar-persistence.md)。
