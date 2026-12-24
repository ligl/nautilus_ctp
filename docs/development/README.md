# 工程开发

| 入口 | 内容 |
|---|---|
| [开发原则](ctp-adapter-development.md) | Nautilus 消费者契约、工程约束与维护规则 |
| [依赖与 SDK](ctp-binding-selection.md) | 当前锁定 revision、原厂与 TTS ABI、运行库证据 |
| [测试环境](test-environments.md) | 原厂仿真、API 测试、TTS 和隔离夹具各自能验证什么 |
| [测试入口](../testing/README.md) | 离线回归、外部证据和未执行事项 |
| [工具使用指南](../README.md) | 各独立工具的命令、配置与证据存放 |

[旧依赖升级研究（固定版本）](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/development/dependency-upgrade-20261208.md)仅用于解释当时选择，现行依赖与 SDK 以锁文件及本目录的 SDK 指南为准；旧研究和开发原则中的历史提交或阶段描述不能覆盖它们。例如开发原则中的 2026-12-11 身份迁移记录及旧锁定版指南是其当时的背景，现行身份格式和实现入口见[根 README](../../README.md#架构)，锁定依赖以当前清单为准。当前构建以 [Cargo.toml](../../Cargo.toml) 和 [Cargo.lock](../../Cargo.lock) 为准。[返回文档导航](../README.md)。
