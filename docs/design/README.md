# 领域设计与源码

| 领域 | 契约 | 实现 |
|---|---|---|
| SDK 接入 | [绑定、ABI 与运行库](../development/ctp-binding-selection.md) | [原生会话](../../src/ctp_api)、[Trader 所有者](../../src/ctp_api/trader.rs) |
| 交易日历 | [文件格式](trading-calendar-format.md)、[加载与查询](trading-calendar-module.md) | [calendar](../../src/calendar) |
| 合约定义 | [Provider 的加载和身份契约](ctp-instrument-provider-design.md) | [provider.rs](../../src/provider.rs)、[定义转换](../../src/common/parse.rs) |
| 行情 | [适配器实现契约](../architecture/ctp-refactoring-implementation.md)、[Data 验收](../testing/data-acceptance.md) | [DataClient](../../src/data.rs)、[订阅](../../src/data/subscriptions.rs)、[会话](../../src/data/live_session.rs)、[投影](../../src/data/projection.rs)、[回放](../../src/data/replay.rs) |
| Bar / CtpBar | [聚合](ctp-bar-aggregation.md)、[收线与发布](ctp-bar-publication-refactoring.md) | [bars](../../src/data/bars.rs)、[CtpBar](../../src/market_data/bar.rs) |
| 录制、对账与历史 | [ctp-md-store 契约](ctp-md-store.md)、[第三方历史数据适用边界](ctp-historical-market-data.md)、[工具手册](../../tools/ctp-md-store/README.md) | [存储库](../../src/md_store)、[CLI](../../tools/ctp-md-store) |
| 无 SDK 历史研究 | [历史读取与计划窗口](ctp-md-store.md#无-sdk-历史读取与计划窗口) | [history_source.rs](../../src/history_source.rs)、[Store](../../src/md_store/mod.rs) |
| 账户与执行 | [实现契约](../architecture/ctp-refactoring-implementation.md)、[交易所规则](ctp-exchange-rules-design.md) | [ExecutionClient](../../src/execution.rs)、[报告任务](../../src/execution/report_tasks.rs)、[报告](../../src/execution/reports.rs)、[路由](../../src/execution/routing.rs)、[Worker](../../src/execution/worker.rs) |

[上线边界](../testing/production-readiness.md)单列尚未证明的能力。设计、可重复的离线测试与目标柜台验收分别维护。[返回文档导航](../README.md)。
