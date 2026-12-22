# 历史研究与已退役验证

本页是固定快照索引，不是当前操作手册。旧版命令、ABI、通过数和实盘权限均不继承到新版本。当前从[测试入口](README.md)、[验证记录](trader-checkpoint.md)和[上线清单](production-readiness.md)开始。

| 需要复核 | 固定出处 |
| --- | --- |
| E/C/S/R1–R5 重构；标准报告替代旧经济恢复路径 | [实施记录（至 bc473ee）](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1-L395)；[2026-12-10 原型与实验结果](https://github.com/ligl/nautilus_ctp/tree/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation)。 |
| 原厂 6.7.13 订单身份、历史费用、今昨仓与冻结、结算 | [原生实证复核](ctp-6713-native-evidence-review.md)、[费用专题](ctp-6713-commission-verification.md)、[六所采集结果与未决项](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1186-L1203)。 |
| 旧 SDK 对账、恢复与性能 | [e2e706f 完整 Release](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1376-L1382)、[宿主与恢复审查](system-integration-review-20261214.md)、[当时的数据投影性能](s-performance-review-20261210.md)。 |
| Calendar、CtpBar、两 ABI 迁移和独立存储的历次验证 | [阶段记录](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/trader-checkpoint.md#L1206-L1579)；[旧数据验收矩阵、测试环境与统计口径](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/data-acceptance.md)。 |
| 原始行情、金工外部源对照、日界线与稀疏窗口 | [GM、WH6 及 SHFE 原始日统计对照](goldminer-rb2701-20261215.md)、[原生与 GM 夜盘记录](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/data-acceptance.md#L504-L532)。 |
| 已退役的 151 个跟踪文件、验证入口和依赖锁 | [逐文件清单](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/testing/history.md#L18-L170)；[退役前原树](https://github.com/ligl/nautilus_ctp/tree/980b0d1bb0b763574bde515dd5306ec04fd01831)。 |

Git 保留文档、源码及已提交输入，**不包含**被忽略的本机 SDK、私有原生日志、账单和账户文件。旧报告中的路径、SHA、来源日期及不完整性按原记录解释，不能从结果汇总重建丢失输入；见[证据存储](evidence-storage.md)。
