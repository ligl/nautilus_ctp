# Design

领域详细设计与实际源码入口。当前支持范围以总规范和对应专题的最新明确裁定为准，不以旧研究中的候选方案为准。

| 领域 | 现行契约入口 | 实现入口 |
| --- | --- | --- |
| SDK / Native API | [总规范 §5、§13.3](../architecture/ctp-refactoring-implementation.md) | [src/ctp_api](../../src/ctp_api) |
| Calendar | [文件格式](trading-calendar-format.md)、[查询模块](trading-calendar-module.md) | [src/calendar](../../src/calendar) |
| Provider | [Provider 设计](ctp-instrument-provider-design.md)，阅读后续 I3/I4 裁定覆盖早期候选 | [src/provider.rs](../../src/provider.rs) |
| Data | [总规范 §3](../architecture/ctp-refactoring-implementation.md)、[Data 验收计划](../testing/data-acceptance.md) | [src/data.rs](../../src/data.rs)、[src/data](../../src/data) |
| Bar | [发布契约 §52](ctp-bar-publication-refactoring.md#52-bounded-implementation-review-disposition)、§53 遗留路径迁移 | [src/data/bars.rs](../../src/data/bars.rs) |
| 行情数据仓库 | [ctp-md-store 设计与实施方案](ctp-md-store.md) | 待实施，复用 [历史读取器](../../src/market_data/history.rs) 与 [Goldminer 工具](../../tools/goldminer/README.md) |
| Execution | [总规范 §13](../architecture/ctp-refactoring-implementation.md) | [src/execution.rs](../../src/execution.rs)、[src/execution](../../src/execution) |

[Bar 聚合早期规则与证据](ctp-bar-aggregation.md) 保留研究依据；与现行 §52/§53 冲突的早期规则不生效。Trader 目标设计暂保留于总规范 §13，避免另建重复的执行规范。正式交易仍关闭，见 [阶段门禁](../testing/trader-checkpoint.md)。

[CTP Execution Core 重建设计](ctp-execution-core-rebuild.md)：已同意范围路线后的具体职责、切片契约及验收候选，尚非冻结编码规范或运行验收；有效裁定在冻结后合入总规范 §13。

[ExchangeRules 详细设计草案](ctp-exchange-rules-design.md)：依据交易所领域研究及现有 close/rates/inventory 消费者提出最小接口、调用时序和分阶段验证；待审查，未改变现行契约或支持范围。

[返回文档总索引](../README.md)
