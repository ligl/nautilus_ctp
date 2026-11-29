# CTP-TTS-LIVE-FILL-023 运行中收成交与强杀恢复

用 [018 的 TTS 实收委托和成交](tts-working-close-recovery.md)回放一手开仓、平今挂撤与平今成交。测试选择合约费率推算和分阶段费用增量在该样本相符的两笔成交。本轮使用实际 LiveNode 事件循环与公开执行入口，SDK 记录来自先前模拟交易。本轮零发送报单。

每个子进程以已提交的买开成交和已接受的收尾平今单启动，Core 初始为多头1手。运行时先将原平今成交同步到适配器账本，再将 `OrderFilled` 送入 Core。下文的“重启”均使用全新 Core 进程与同一已提交账本。

| 场景 | 核对结果 |
|---|---|
| 正常送达原始成交，再送同一成交的查询报告 | LiveNode 分派两次输入，Core 平今成交事件只有1条，净仓0，已实现损益 −16.21 元 |
| 全成交委托报告先到，随后才送原始成交 | 用实收回调顺序复现。委托报告到达时 Core 仍为 `ACCEPTED`、已成交0、持仓1。收到真实成交后才转为 `FILLED` 并平仓 |
| 账本已提交，在向 Core 发送前强杀 | 中断点 Core 仍为 `ACCEPTED`，账本已存两笔。重启恢复两笔真实成交和净仓0 |
| 账本已提交，Core 已应用成交后强杀 | 中断点 Core 已为 `FILLED`、净仓0。重启结果与发送前强杀一致 |

四组重启的完整 Core 记录一致，旧成交量、费用及损益没有重复累加，账本文件保持原字节。两次独立运行产生相同证据。强杀在指定进程到达检查点后发送 SIGKILL。

本次验证的技术边界是账本先提交、Core 在线消费及受控中断后冷启动重建。Core 运行态位于内存，双持久存储的事务一致性、跨主机及生产流量待验。017和018的费用相符样本支撑这里的对账，021的累计取整反例仍阻断严格启动。

## 交易日只读复查

北京时间 2026-11-28 17:09，TTS 登录的 Trader 交易日仍为 `20261128`，与当日00:02的观察相同。查询为零持仓和零活动委托，保留9笔终态委托、6笔成交。回放行情的交易日已经变为 `20261127`。窗口内未观察到 Trader 交易日切换，实际昨仓和平昨仍待验。采集目录 `run-1795856971591411919-3` 的 `events.jsonl` SHA-256 为 `85ccdaff709caf37b8e96b7ac4b6193b6bf7adda9c388553c61e174c9ca02984`。

## 复现

使用 [018 的原始采集与费率文件](tts-working-close-recovery.md)。[机器记录](tts-online-fill.json)

```bash
umask 077
target/debug/nautilus-ctp-tts-node --tts-online-fill-replay \
  target/test-environment-state/tts-7x24/run-1795793186397847896-5 \
  target/test-environment-state/tts-7x24/run-1795793247443943275-3 \
  target/validation/tts-online-fill-023.json
```
