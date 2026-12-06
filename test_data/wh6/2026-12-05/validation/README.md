# 2026-12-05 WH6 样本验证

- [comparison.csv](comparison.csv) 逐窗口保存合约、业务日、北京时间起止、计算值、缓存值以及差异字段。
- [summary.csv](summary.csv) 按交易所、合约、比较方式和结果汇总。
- [compare.py](compare.py) 读本地 WH6 CSV 和 Rust 快照回放结果。跨交易所比较使用 2026 年本地日历的业务日期及常规夜盘归属，按产品安排时段。没有完整分钟源的窗口保留缺失标记。原始周线按业务周末日收盘时刻配对。
- [ctp-replay.uypa4of1](ctp-replay.uypa4of1) 是 adapter 的 `export_rb2701_wh6_replay` 输出，涵盖两个夜盘交易日的三个采集片段。逐项对照了其中的 50 根一分钟线。

在仓库根目录重跑同源核对。

```bash
archive=test_data/wh6/2026-12-05
python3 "$archive/validation/compare.py" "$archive" \
  config/calendar/SHFE/2026.toml "$archive/validation/ctp-replay.uypa4of1"
```

现有 CTP 采集尚不足以对日周线执行整期回放。WH6 多交易所 CSV 用于验证时段、分组和原始 K 线之间的差异，Rust 的受控回归覆盖 `1D`、`2D`、`1W`、`2W`。
