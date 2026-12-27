# 历史研究与已退役验证

本页是固定快照索引，不是当前操作手册。旧版命令、ABI、通过数和实盘权限均不继承到新版本。当前从[测试入口](README.md)、[验证记录](trader-checkpoint.md)和[上线清单](production-readiness.md)开始。

| 需要复核 | 固定出处 |
| --- | --- |
| E/C/S/R1–R5 重构；标准报告替代旧经济恢复路径 | [实施记录（至 bc473ee）](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1-L395)；[2026-12-10 原型与实验结果](https://github.com/ligl/nautilus_ctp/tree/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation)。 |
| 原厂 6.7.13 订单身份、历史费用、今昨仓与冻结、结算 | [原生实证复核](ctp-6713-native-evidence-review.md)、[费用专题](ctp-6713-commission-verification.md)、[六所采集结果与未决项](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1186-L1203)。 |
| 旧 SDK 对账、恢复与性能 | [e2e706f 完整 Release](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1376-L1382)、[宿主与恢复审查](system-integration-review-20261214.md)、[当时的数据投影性能](s-performance-review-20261210.md)。 |
| 2026-12-24 SDK 无关历史规划与 Recorder 版本 | [最新专项记录](trader-checkpoint.md#最近离线专项回归2026-12-24)、[Recorder 等行情验收](data-acceptance.md)；[历史窗口规划提交](https://github.com/ligl/nautilus_ctp/commit/9aacd66bdba394198ebbb099cf4c7b99e7fdecbf)、[Recorder 提交](https://github.com/ligl/nautilus_ctp/commit/b36768c48ac2b4efbd4afcd1c243a696c3634cd5)。 |
| 2026-12-27 单 SDK 收敛前状态与退役能力 | [旧构建与 ABI 指南](https://github.com/ligl/nautilus_ctp/blob/614b3c19ae28e87b32ab8fd5610d5f038002d9ab/docs/development/ctp-binding-selection.md)、[验证记录](https://github.com/ligl/nautilus_ctp/blob/614b3c19ae28e87b32ab8fd5610d5f038002d9ab/docs/testing/trader-checkpoint.md)、[旧测试入口及源码](https://github.com/ligl/nautilus_ctp/tree/614b3c19ae28e87b32ab8fd5610d5f038002d9ab/tests/regression)、[TTS 配置](https://github.com/ligl/nautilus_ctp/blob/614b3c19ae28e87b32ab8fd5610d5f038002d9ab/config/test-environments/tts-7x24.example.toml)、[旧采集工具](https://github.com/ligl/nautilus_ctp/tree/614b3c19ae28e87b32ab8fd5610d5f038002d9ab/tools/ctp-capture)。现行[迁移场景与证据边界](ctp-single-sdk-migration.md)。 |
| Calendar、CtpBar、两 ABI 迁移和独立存储的历次验证 | [阶段记录](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1206-L1579)；[旧数据验收矩阵、测试环境与统计口径](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/data-acceptance.md)。 |
| 原始行情、金工外部源对照、日界线与稀疏窗口 | [GM、WH6 及 SHFE 原始日统计对照](goldminer-rb2701-20261215.md)、[原生与 GM 夜盘记录](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/data-acceptance.md#L504-L532)。 |
| 已退役的 151 个跟踪文件、验证入口和依赖锁 | [逐文件清单](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/history.md#L18-L170)；[退役前原树](https://github.com/ligl/nautilus_ctp/tree/980b0d1bb0b763574bde515dd5306ec04fd01831)。 |

Git 保留文档、源码及已提交输入，**不包含**被忽略的本机 SDK、私有原生日志、账单和账户文件。旧报告中的路径、SHA、来源日期及不完整性按原记录解释，不能从结果汇总重建丢失输入；见[证据存储](evidence-storage.md)。

## Goldminer 早期留样（2026-12-08 至 12-14）

以下保留当时的完整观察说明，后续实验见[专项证据](goldminer-rb2701-20261215.md)和[行情验收](data-acceptance.md)。它不是新的工具操作规范；当日权限曾有后续观察，不能把早期记录外推。原文出处：[固定工具文档](https://github.com/ligl/nautilus_ctp/blob/b36768c48ac2b4efbd4afcd1c243a696c3634cd5/tools/goldminer/README.md#已有研究证据及限制)。

2026-12-08 至 12-14 rb2701：165902 条 Snapshot，时间戳为整秒/半秒，
无重复或倒序；四个完整交易日加 12-08 日盘，首日缺少夜盘。
12-10、12-11 存在盘后累计量增加 1405、10 手，保持原始时间，不分摊给最后
一分钟。日盘二次集合竞价存在正量，现有聚合器是否拒绝首窗由生产回放验证。
这些是已有样本的观测，不代表已通过 WH6、六所或生产验收。
历史数据不具备原始接收时间和订阅连续性，回放不证明真实发布时延；
当日回补、无人值守登录、长期免费权限仍未解决。原始行情及 Token
只保存在本机 Git 忽略目录，不提交到 Git；日志分享前检查脱敏。
