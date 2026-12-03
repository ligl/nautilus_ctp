# 跨进程权威历史重建探针

FEE-HISTORY-003对应R09、GAP-FEE及G1恢复子项。固定上游版本及纯Rust公开路径沿用[FUNDS-FEES](FUNDS-FEES.md)。这是适配器保存事实后重建空Core节点的候选，不是Nautilus原生数据库恢复，也不是运行中原位修正。

执行前验收规格：

1. 独立进程运行真实策略，经RiskEngine提交一笔买1@100并收到费用未知的T1；将实际策略成交及提交命令保存到JSON。进程退出后才能开始恢复。
2. 原始成交保持null不改；另存人工权威费用2.5，绑定账户、合约、柜台订单、TradeID及成交时间。该来源只是算例假设，不是CTP Trade费用字段或真实结算单。
3. 新进程从磁盘读取事实，以相同订单及成交身份生成公开MassStatus；原TradeID、订单ID、仓位ID、成交时间、数量及价格保持，Position佣金2.5、Portfolio已实现-2.5。恢复期间客户端不得收到下单命令。
4. 不配置外部订单认领作为对照；单策略独占合约且所有权已知时，用公开external_order_instrument_ids认领，再检查订单与持仓strategy_id。不能把同合约多策略也当成这个条件成立。
5. 再启动一个独立进程从相同磁盘事实重建，对比经济状态和身份，排除同进程内存保留；不能据此宣称同一缓存重复对账幂等或所有崩溃点安全。
6. 未知费用、费用绑定错误、历史覆盖不完整、所有权歧义必须由候选适配器门禁阻止进入Core恢复。成功拒绝只是保护成立，不是恢复支持通过。

限定输入为一个账户、一个合约、一个订单、一个开仓成交，期初为空；不存在平仓、今昨拆分、跨日及多策略。完整性和独占所有权是显式人工前提，不由Core输出反推。最终分别裁定数量/费用和策略归属，不以数字正确掩盖归属丢失。

## 复现

```bash
CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 cargo build --locked --offline --manifest-path validation-probes/semantic-probe/Cargo.toml --bin fee-history
mkdir -p target/validation
probe_history_root=$(mktemp -d "$PWD/target/validation/fee-history.XXXXXX")
timeout 120s target/debug/fee-history docs/validation/fixtures/fee-history.json "$probe_history_root/run" "$probe_history_root/result.json"
```

工作目录必须不存在，避免复用旧数据；父进程按顺序启动8个独立子进程，保存每个阶段的JSON和日志。其中4次实际运行LiveNode，4次仅执行适配器保护门禁。Rust二进制通过模块复用funds-fees探针；依赖版本、锁文件不变。

source退出后，父进程保存ledger.json中的实际成交与命令，单独保存fee-authority.json；恢复进程只读取这些磁盘输入。文件正常写入并sync_all，恢复前后检查字节未变；未测试写入中断、电源故障、目录fsync或损坏恢复。原始事件ID/接收时间和元数据保留在源账本，Core生成新的对账事件，不声称逐事件字节相同。

认领通过StrategyConfig及策略external_order_instrument_ids方法暴露给LiveNode；只写配置而不让自定义策略返回它，会使节点看不到认领。恢复策略在on_start按自身strategy_id查询公开CacheApi，记录实际可见持仓、佣金和已实现盈亏。

已执行结果见[FEE-HISTORY-003](../../docs/validation/results/fee-history.md)。该子项没有补齐运行期费用修正，也没有证明真实CTP费用来源、有限历史恢复或多策略恢复。
