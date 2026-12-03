# 接受后活动平仓单恢复：规格与复现

实验ACCEPTED-RECOVERY-006对应G1-04恢复部分。下述判据先于实现记录；现已完成限定条件下的运行，见[结果](../../docs/validation/results/accepted-recovery.md)，不计为完整G1-04通过。基线沿用CLOSE-BUCKETS-005：单账户/合约/策略，Long今日3、昨日2，平今2已接受但尚未成交，今日冻结2、可用1，Core订单Accepted，持仓5。

## 必须通过的步骤

1. 第一进程真实策略提交，取得Accepted后保存实际Core订单事件、SubmitOrder位置/参数关联、账户/合约/策略身份、完整历史及适配器活动冻结与发送阶段。停止并退出，不复用内存对象。
2. 第二进程从磁盘恢复活动订单、标签及位置关联，公开路径进入新LiveNode；在查询/覆盖/冻结尚未核对前保持RECOVERY_REQUIRED，新报单发送0。不能只在离线OrderAny对象重建后宣称节点恢复完成。
3. 权威查询确认原订单仍Accepted、成交0、仓位5后，与本地冻结核对；原ClientOrderId/venue身份、Probe-001、平今标签保持，不重新提交旧订单。策略按自身ID读取到原活动订单和持仓。
4. 原成交CLOSE-T1=1@105到来，今日2、冻结1、可用1，Core原订单PartiallyFilled、原仓位4；策略通过真实撤单链路撤余1，确认后今日冻结0、可用2、昨日2。恢复进程旧订单submit计数始终0，cancel计数1，净盈亏5。
5. 缺失/损坏/冲突冻结记录、未知发送阶段、查询失败/不完整均阻止可交易就绪；不能把超时或查询没找到直接当拒单并释放冻结。

这些步骤仍是人工确定性恢复实验，强杀/落盘原子性、多订单并发、迟到成交与撤单竞态、真实柜台身份和冻结查询含义另验。

## 公开路径选择前的限制

锁定版本提供[KernelEventStore](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/system/src/event_store.rs)与LiveNodeBuilder::with_event_store，但replay模式的[LiveNode启动](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/node/mod.rs)会跳过客户端连接和对账。这种只读重放本身不能证明“恢复后继续交易”。restore_parent_cache还会把Cache交给后端恢复；不能在测试后端直接手写Cache状态来绕过本项目的禁用直接Cache写入约束。

实现前须选出公开且可继续live运行的恢复路径，明确谁负责加载订单、身份索引与活动冻结，保存源码依据并用真实节点验证。候选包括Core负责装载的公开持久化后端路径，或能保留上述所有状态的公开报告/事件组合；本轮已验证下述Core负责装载的后端路径；其他组合仍未验。若报告恢复丢失tags或位置关联，应记录失败并调查其他公开组合，不手工伪造成功状态。

## 本轮实际执行路径

使用LiveNodeBuilder::with_cache_database_factory和exec_engine.load_cache。文件后端只实现公开CacheDatabaseAdapter：记录Core实际提供的订单初始化/后续事件、账户、合约、持仓及订单位置/客户端索引；读回CacheMap与索引，由Core的load_cache/cache_all装载。后端不持有Cache，也不调用其写入方法。为适配公开trait新增的直接依赖仅选锁文件中已有的ahash、bytes、ustr，记录本轮探针manifest/lock的新指纹。

源进程在真实Accepted回调保存独立活动冻结及原SubmitOrder，停止并退出；恢复进程使用源文件副本，避免覆盖源证据。权威完整查询报告确认Accepted0成交，策略on_start须实际看到原订单、标签、位置/客户端关联及冻结后才能注入后续人工成交。源进程模拟发送1，恢复进程submit0、cancel1。

对照包括：取消持久订单标签、丢失位置或客户端索引、缺失/损坏/冲突冻结、未知发送阶段、查询错误/不完整，以及完整查询中找不到原订单。遇后端结构错误记录启动失败；遇业务前提不足保持RECOVERY_REQUIRED。完整性保护不计作恢复支持。先完整保留实际失败结果，再调查其他公开路径，不能降低原身份/标签/冻结判据。

## 复现

```bash
CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 cargo build --locked --offline --manifest-path validation-probes/semantic-probe/Cargo.toml --bins
mkdir -p target/validation
probe_recovery_root=$(mktemp -d "$PWD/target/validation/accepted-recovery.XXXXXX")
timeout 180s target/debug/accepted-recovery docs/validation/fixtures/accepted-recovery.json "$probe_recovery_root/run" "$probe_recovery_root/result.json"
```

父进程启动13个独立子进程：源进程、两次正常恢复、10项异常对照。9次运行真实LiveNode，4次在读取冻结或核对冻结/阶段时阻断。每阶段的JSON及日志保留于新目录，源缓存/冻结字节在全过程结束后复核不变。两次恢复分别从同一Accepted快照恢复，不是连续重启或同一缓存重复对账测试。

本轮完整查询、完整成交历史、已知零费用、单策略独占合约及今昨库存均为人工前提。不完整查询由候选客户端显式报错，不表示已验证CTP分页/结束标记检测；query_order_missing则实际返回缺少原活动单的报告，策略门禁禁止继续。恢复策略只在核对完成后注入人工成交，尚未验证独立策略在恢复期间主动报新单时的全局拒绝门禁。文件后端仅为实验所需的公开trait实现，不是生产级数据库；文件写入与模拟发送没有跨文件原子提交保证。

后续 `--ctp-query` 模式把独立的 CTP 字段形状查询重建接到同一恢复流程。运行命令与结果见[CTP-CLOSE-QUERY-RESTART-015](../../docs/validation/results/close-query-restart.md)。
