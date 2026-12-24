# nautilus_ctp 文档导航

从本页进入工程的现行契约、源码设计、开发规范与验证证据。项目状态与功能边界见 [项目 README](../README.md)。

| 目录 | 职责 |
| --- | --- |
| [architecture](architecture/README.md) | 跨层责任、所有权、现行运行契约；研究专题仅作证据 |
| [design](design/README.md) | 各领域详细契约、对应源码及验证入口 |
| [development](development/README.md) | 开发规则、SDK、依赖与运行环境 |
| [testing](testing/README.md) | 测试入口、当前验收边界和可追溯证据 |

工具使用单独维护：[ctp-md-store](../tools/ctp-md-store/README.md)、[日历生成](../tools/ctp-calendar-generator/README.md)、[Goldminer](../tools/goldminer/README.md)、[WH6](../tools/wh6/README.md)、[原生采集](../tools/ctp-capture/README.md)、[回放](../tools/market-replay/README.md)。持仓量 Bar 及历史接入见 [历史存储设计](design/ctp-md-store.md)，验收见 [Data 验收](testing/data-acceptance.md)。

## 阅读顺序

1. 先读 [最高开发原则](development/ctp-adapter-development.md)、[领域原则](architecture/ctp-domain-refactoring.md) 与 [总实现规范](architecture/ctp-refactoring-implementation.md)。先确定 Nautilus 消费者及其契约，再研究 CTP 外部事实和约束；当前实现与 checkpoint 不得反过来定义目标。
2. 从 [设计索引](design/README.md) 进入任务涉及的领域，读取对应源码，确认设计和实现是否一致。
3. 遵循 [开发规范](development/ctp-adapter-development.md)，使用实际锁定依赖及公开 Nautilus 接口。
4. 从 [验收入口](testing/README.md) 选择测试；将运行结果与设计目标、历史证据明确区分。

## 文档维护契约

- 同一领域仅维护一个现行详细契约；总架构只规定跨领域约束及尚未独立成篇的目标。索引只导航，不复制规则。根 README 说明功能边界和接入入口；各工具 README 负责操作而非重新定义领域语义。
- 已接受的设计、当前源码实现和实际验证是三种独立状态。研究结论不直接变成生产能力；源码、Cargo.toml/Cargo.lock 和工具配置类型是接口、依赖及机器约束的依据。文档与实现冲突时指出差异并修订，不再另写一套契约。
- 历史研究、验收计划和当前实现不能相互替代。若验证推翻设计，直接修订现行契约；逐轮实施过程、旧任务提示和过去版本的修订记录在 Git 历史中查阅，不在现行契约中累积。
- 每次验证记录实际提交、环境、输入、判据、结果与未执行项。EXIT_0 不等于生产验收，DEFERRED 不计通过。
- 移动或退役文档时同步维护文档链接和标题锚点。保留必要的原始实证来源、固定 Git 提交链接及本机证据索引；Git 历史不替代未提交的原始 capture 或结算证据。
- 不从旧报告推导生产能力，不修改 Nautilus Core 绕过证据门禁。

当前验收见 [检查点](testing/trader-checkpoint.md) 和 [上线清单](testing/production-readiness.md)；旧研究和证据入口见 [历史索引](testing/history.md)。
