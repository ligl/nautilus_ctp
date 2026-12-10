# Development

面向工程实现、构建与维护的规范。源码与 Cargo.lock 决定实际构建版本；历史选型、升级记录不能替代当前 pin。

| 文档 | 职责 |
| --- | --- |
| [开发原则](ctp-adapter-development.md) | Rust、公开 API、所有权、测试与维护 |
| [SDK binding 选型](ctp-binding-selection.md) | 历史选型证据，不是当前版本表 |
| [测试环境](test-environments.md) | 环境配置及使用边界 |
| [2026-12-08 依赖升级记录](dependency-upgrade-20261208.md) | 历史升级候选、锁定与验证依据；当前回归见 S/R 记录 |

构建与回归：[validation](../validation/README.md)。

[返回文档总索引](../README.md)
