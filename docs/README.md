# nautilus_ctp 文档导航

从本页进入工程的现行契约、源码设计、开发规范与验证证据。项目状态与功能边界见 [项目 README](../README.md)。

| 目录 | 职责 |
| --- | --- |
| [architecture](architecture/README.md) | 领域模型、整体架构、模块边界、Trader 最终目标规范 |
| [design](design/README.md) | 各领域详细契约、对应源码及验证入口 |
| [development](development/README.md) | 开发规则、SDK、依赖与运行环境 |
| [validation](validation/README.md) | 验收命令、计划、结果、研究与历史证据 |

## 阅读顺序

1. 先读 [领域原则](architecture/ctp-domain-refactoring.md) 与 [总实现规范](architecture/ctp-refactoring-implementation.md)，明确事实所有者、Core 边界、当前支持范围。
2. 从 [设计索引](design/README.md) 进入任务涉及的领域，读取对应源码，确认设计和实现是否一致。
3. 遵循 [开发规范](development/ctp-adapter-development.md)，使用实际锁定依赖及公开 Nautilus 接口。
4. 从 [验收入口](validation/README.md) 选择测试；将运行结果与设计目标、历史证据明确区分。

## 文档维护契约

- 同一领域仅维护一个现行详细契约；总架构只规定跨领域约束及尚未独立成篇的目标。索引只导航，不复制规则。
- 历史研究、验收计划和当前实现不能相互替代。若验证推翻设计，应修订现行契约，并保留可追溯的历史依据。
- 每次验证记录实际提交、环境、输入、判据、结果与未执行项。EXIT_0 不等于生产验收，DEFERRED 不计通过。
- 移动文档同步维护链接；保留历史固定提交链接及稳定的可执行 fixture、结果 JSON 和测试数据路径。
- 不从旧报告推导生产能力，不修改 Nautilus Core 绕过证据门禁。

当前进度见 [S/R 阶段记录](validation/plans/ctp-trader-r1-checkpoint.md)。
