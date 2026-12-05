# CTP 业务语义 → Nautilus Core 实验

本工具直接检查公开 Rust 路径能否承载 CTP 所需的状态，不使用 SDK、网络或账号。当前实验针对 R02/R04/R06：双向持仓、有限成交历史及重复对账。输入为明确标记的人工业务算例，不能充当 TTS/SimNow 实收回报。

行情差异另有[多session与业务交易日实验](SESSION-BARS.md)：对照原生配置，验证两种时段策略及标准Bar/context的真实策略消费。

当前差异主线使用[CTP字段最小反例](CTP-FIELD-DIFFERENCES.md)：仅比较CTP字段与官方式公开模型投影，不扩展通用节点测试。

同crate新增[恢复期间独立策略新单门禁实验](SUBMIT-GATE.md)，检查另一策略的真实SubmitOrder在READY前拒绝、核对成功后接受，并执行关闭门禁对照。

同crate新增[接受后活动订单恢复实验](ACCEPTED-RECOVERY.md)，验证Core公开持久化装载后在新LiveNode继续成交/撤余，包含10项异常保护。

同crate新增[今昨冻结及部分成交撤余实验](CLOSE-BUCKETS.md)，用独立golden阶段表比对适配器账本、真实Core状态及策略消费者。

同crate新增[开平意图实验](ORDER-INTENT.md)，检查实际命令中的tags、位置关联、参数及独立进程订单事件重建；完整G1-04冻结和恢复未验。

同crate新增[跨进程历史重建实验](FEE-HISTORY.md)，用独立子进程验证保存事实、公开启动对账、策略归属及费用消费者。

同crate新增[已有成交费用修正实验](FEE-CORRECTION.md)，检查订单附带成交、运行期完整报告与实际费用消费者。

同crate另有[R09资金／手续费实验](FUNDS-FEES.md)，运行真实策略、风控及Portfolio，独立使用funds-fees二进制，不改变本页持仓实验输入和判据。

同 crate 的 `v3-evidence` 是原生 CTP 只读记录的离线 Rust 验证入口，复用 Nautilus Money/AccountBalance，检查 V3b 身份与查询结构、V3d 资金和费率候选。输入必须是新 tts-probe 单 primary Trader 的 --read-only run；见 [实施规范 §10.1.13](../../docs/ctp-refactoring-implementation.md#10113-v3d-rust-账户资金保证金与手续费证据未运行)。不需要 SDK、账号或网络（构建依赖须已缓存），不证明服务器原子快照或资金公式正确。

```bash
cargo test --locked --manifest-path validation-probes/semantic-probe/Cargo.toml --bin v3-evidence
sha256sum "$run_dir/events.jsonl" "$run_dir/summary.json"
cargo run --locked --manifest-path validation-probes/semantic-probe/Cargo.toml --bin v3-evidence -- "$run_dir" target/validation/v3-evidence.json
```

以上 Rust 入口目前未编译运行。退出零只表示结构及计算输入满足当前判据，不是实际柜台或生产映射通过；查看 JSON 的候选与缺口。原有 LiveNode 的 funds-fees 仍负责实际 Core 消费验证。

在仓库根目录执行：

```bash
CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 cargo build --locked --manifest-path validation-probes/semantic-probe/Cargo.toml
timeout 180s target/debug/nautilus-ctp-semantic-probe docs/validation/fixtures/position-recovery.json target/validation/position-recovery.json > target/validation/position-recovery.log 2>&1
```

固定 Nautilus revision `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`；不修改上游、根工程 manifest/lockfile 或直接写 Cache。行情客户端通过公开 DataEngine 入口提供人工合约，执行客户端通过公开 Portfolio 入口提供人工账户。真实 LiveNode 启动对账读取报告并建立 Core 状态，后续重复报告通过公开 ExecutionManager 对账。

输入及独立预期见[fixture](../../docs/validation/fixtures/position-recovery.json)。在人工指定的互不重叠今昨行 profile 下，从 PosiDirection 和 Position 聚合出多仓3、空仓2；预期写在单独字段中。均价、多空身份及零手续费是假设输入，尤其不能将已知零费率算例解释为真实CTP未知手续费已有解。

共52个独立节点组合：48个组合覆盖完整/有限历史、多空报告顺序、稳定持仓身份有无、均价有无、公开generate_missing_orders开关；有限历史另外比较空Cache与保有正确历史的Cache。另4个对照将平仓报告映射为reduce_only，比较两种顺序及空/已有Cache。保有历史由第一次真实节点启动导入完整报告建立，不直接写入Cache，不计为进程重启持久恢复证明。

稳定身份按账户×合约×方向人工建立 L/S，是适配器候选设计，CTP本身不提供该PositionId。完整历史包含两侧今昨开仓，有限历史仅保留一笔已知平多1；初始保有历史为多4空2，目标为多3空2。工具记录实际Core订单、持仓、归档和成交事件，独立检查多空数量、均价、每个人工成交ID出现一次、重复报告后状态不变，并核对平仓是否减少已有多仓及Portfolio已实现盈亏。额外合成成交逐笔输出，不冒充原始成交。行情104/106仅为Portfolio估值前置输入。

退出0表示实验完成，结果中的STARTUP_BLOCKED、SEMANTIC_MISMATCH仍是未恢复或失败。EXPOSURE_ONLY_RECOVERY表示数量/均价/幂等满足，但平仓历史或参考盈亏未恢复，不能作为完整恢复通过。已知零手续费、乘数1、开仓100平仓105的完整参考轨迹盈亏为5；冷恢复没有此前开仓轨迹或权威CloseProfit输入，不声称Core能凭空推断它。

最小复现可在命令末尾追加完整case label，例如 `partial-LS-id1-avg1-gen1-empty-reduce-close`。输入不匹配该显式人工profile时拒绝执行。当前结果见[POS-RECOVERY-001](../../docs/validation/results/position-recovery.md)；所有结果都不证明今昨/冻结、套保、投资单元、多策略或真实CTP账户已获完整支持。
