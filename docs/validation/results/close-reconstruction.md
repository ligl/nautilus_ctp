# CTP-CLOSE-RECONSTRUCTION-014 非空查询重建今昨可平量

2026-11-26。对应 Δ01/Δ02/Δ05，目标是检查原始查询回报能否为 [策略公开可平量接口](close-availability.md) 重建业务状态。范围为一个 SHFE 单腿期货合约、一个账户及投资单元、单一套保属性和多头仓位。候选使用有独立一致性依据的查询切面。人工输入按 CTP 字段形状编写。[算例与预期](../fixtures/close-reconstruction.json)

上期技术开发指南 §4.4 说明上期所按今昨拆分持仓，并把 `YdPosition` 定义为昨收盘数量。候选用分行的当前 `Position` 计算库存。对 `PositionDate`、多头平仓冻结字段 `ShortFrozen` 和持仓明细的解释同时参考 CTP Mini 手册第118–119、127–128页。Mini 手册对应不同接口版本，字段对应以本机 6.7.11/6.7.13 头文件核对，市场行为仍需实收非空回报验证。[CTP 开发指南 §4.4](https://www.eastmoneyfutures.com/software/9809db08-c8cb-4cc4-b631-8a16f0c2dfb9/0f757a06-10a5-48c2-817e-362b42202b51/a7a19350-141d-48c0-b586-253cb3ec5b18/CTPcdg_ch_2016-10-27.pdf) · [上期技术 CTP Mini 手册](https://www.simnow.com.cn/DocumentDown/api_3/5_2_4/SFIT%2BCTP%2BMini%2BAPI-V1.7.0.pdf)

## 验证结果

候选先按账户、合约、交易日、投资单元和套保属性核对三类查询。持仓汇总用 `PositionDate` 分今昨，普通开仓明细在此算例按 `OpenDate` 和剩余 `Volume` 独立核对。活动平仓委托按开平标志和未成交余量计算冻结，同分桶的柜台冻结字段一致后才计算可平量。已撤单即使保留未成交数量也不进入冻结。每股回报分别检查请求号、错误与末尾标志；跨查询一致性需独立证据。

| 场景 | 重建结果 |
|---|---|
| 昨收盘4手、当前昨仓2手，活动平今单剩2手 | 今仓3、昨仓2，今冻结2、昨冻结0，可平今1、可平昨2。 |
| 相同总仓和冻结总量，活动委托改为平昨 | 今仓3、昨仓2，今冻结0、昨冻结2，可平今3、可平昨0。 |
| 两个正例的 Core 投影 | 均构造了实际公开 `PositionStatusReport`，投影数量均为多头5。原开平意图和分桶冻结保留在候选账本。 |
| 十项异常 | 查询未完、查询报错、查询窗口不明、明细与当前昨仓冲突、冻结错桶、普通平仓无法分桶、投资单元不一致、余量不一致、缺活动委托交易所 ID、重复持仓分桶，均拒绝发布可平量。 |

12个算例均符合独立预期。当前结果验证了一个候选映射及拒绝条件。历史持仓明细的跨夜日期、查询窗口一致性、空头和其他账户范围、活动单写入后的真实恢复仍待验证。本轮没有启动 LiveNode，策略消费证据来自013，柜台准备状态不能从人工输入推断。

## TTS 实收查询

新增可选 `ReqQryInvestorPositionDetail` 采集，并保留委托的 `InvestUnitID`。TTS 6.7.11 北京时间18:11运行退出0，持仓汇总、持仓明细、委托和成交分别以请求11、15、12、13成功空终止。持仓明细可调用，当前账号仍无可用于核对映射的非空数据。没有变更模拟账户状态。

原始采集位于 `target/test-environment-state/tts-7x24/run-1795687908056442576-243`，`events.jsonl` SHA-256 为 `a786f1fe9e4b7a40fc98708385bb12d45360cc9f003aa468f7e223f4775d2b6f`。[采集说明](../../../validation-probes/tts-probe/README.md#只读测试)

## 复现

```bash
CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 cargo build --locked --offline --manifest-path validation-probes/semantic-probe/Cargo.toml --bin ctp-close-reconstruction
mkdir -p target/validation
target/debug/ctp-close-reconstruction docs/validation/fixtures/close-reconstruction.json target/validation/ctp-close-reconstruction-014.json
```

[机器记录](close-reconstruction.json)
