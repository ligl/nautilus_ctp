# Architecture

本目录规定跨领域约束和系统架构。领域原则先于实现选择；细节以总规范指定的专题为准。

| 文档 | 权威范围 |
| --- | --- |
| [领域模型与重构原则](ctp-domain-refactoring.md) | 账户、柜台、交易所、合约、事实所有权及工程约束 |
| [总实现规范](ctp-refactoring-implementation.md) | 当前模块边界、运行时契约、Data/Calendar/Provider 概览与 Trader §13 最终目标 |

[2026-12-12 Nautilus-centric 实现复审](nautilus-centric-review-20261212.md)：静态发现、源码证据和后续重构追踪；不是新增领域规范。

[Nautilus 原生架构与 Adapter 契约研读](nautilus-adapter-contract-study.md)：锁定上游的真实调用链、设计与标准测试依据；后续开发必读。

[CTP 6.7.13 协议与领域研读](ctp-protocol-and-domain-study.md)：唯一 CTP 研究基线，原始 SDK 契约、外部事实、未证行为及 Adapter 对照；专题进行中，不是新实现或验收声明。

[ExchangeRules 交易所领域规则研究](exchange-rules-study.md)：六所开平、持仓、冻结、手续费与恢复的证据矩阵和待证边界；研究稿，不是实现契约。

[CTP Adapter 重写范围复审与路线评估](ctp-refactoring-scope-review-20261212.md)：四轮 Nautilus 研读后的保留/替换边界及建议实施顺序，尚非编码设计或运行验收。

Trader §13 尚不是已支持的交易功能；阶段退出与运行证据见 [S/R checkpoint](../testing/trader-checkpoint.md)。详细领域入口见 [design](../design/README.md)。

[返回文档总索引](../README.md)
