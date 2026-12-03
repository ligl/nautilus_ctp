# CTP-ACCOUNT-FLATTEN-036 全账户清仓任一子单中断恢复

使用 LocalCTP 6.7.2 和锁定的 Nautilus Core。每组独立起一个柜台，账户包含两个 SHFE 合约、五个今昨多空仓位桶、共 7 手。先撤销已有的两笔活动委托，再对第 1 至第 5 笔分别做两种强杀试验。柜台在强杀时持续运行。新 adapter 进程用新 Trader 会话查询后继续同一请求。[结构化结果及日志哈希](account-flatten-all-children.json)

| 中断子单 | 新 Core 核对并恢复的前序成交单数 | 中断单已全成交时新发笔数 | 中断单仍挂着时新发笔数 |
|---:|---:|---:|---:|
| 1 | 0 | 4 | 5 |
| 2 | 1 | 3 | 4 |
| 3 | 2 | 2 | 3 |
| 4 | 3 | 1 | 2 |
| 5 | 4 | 0 | 1 |

10 组均完成。每组原生采集中的已发 OrderRef 均只出现一次。已全成交的中断单按原成交号恢复。挂着的中断单用原身份撤余，终态查询确认撤销及解冻后，按最新库存和新 OrderRef 补发。最终柜台持仓、冻结、活动委托及 Core 仓位均为零。

恢复时，adapter 用每笔子单落盘时记录的交易日、FrontID、SessionID 和 OrderRef 查回原委托。已确认成交的前序子单还要核对落盘的委托系统号、成交号和累计成交量。adapter 将前序成交与原中断单的终态按原顺序送入新 Core，并比较 Core 仓位与柜台库存，再允许续作。反例在第三笔中断后改坏第一笔的落盘成交号。恢复返回 `RECONCILIATION_REQUIRED`，原生采集确认新报单为零。

实测覆盖一次进程中断、同一交易日、两合约五笔限价减仓子单。真实部分成交、撤单途中再成交、同一请求连续多次中断、其他阶段的崩溃与跨交易日恢复仍待验收。

## 复现

按 [LocalCTP 6.7.2 构建方式](../../../validation-probes/tts-probe/README.md#localctp-672-回放跨日) 构建探针和 Nautilus 节点。在仓库根目录执行 `python3 validation-probes/tts-node/verify_account_recovery.py`。脚本在 `target/validation/account-resume-036.*` 保留 SDK 采集、进程日志、恢复前后的作业账本及 `summary.json`。
