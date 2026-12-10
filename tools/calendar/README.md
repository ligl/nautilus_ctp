# 上期所日历维护

维护工具运行于 Adapter 之外，需要 Linux、Python 3.11 以上和本仓库构建的 `ctp-calendar`。

```bash
cargo build --locked --bin ctp-calendar
python3 tools/calendar/shfe.py collect 2026 --output-dir /tmp/shfe-calendar-review
```

`collect` 从上期所年度休市页面生成待复核的 `YYYY.toml`。普通交易日和夜盘按上期所周内交易安排展开，再应用公告列明的休市和停夜盘。公告年份不符、条款格式无法识别或页面内容冲突时，命令返回错误并保留已发布文件。已有公告的本地 HTML 可用 `collect --html PATH` 重跑。 [上期所休市安排](https://www.shfe.com.cn/services/calenderandholidays/holiday/) · [上期所交易时间](https://www.shfe.com.cn/services/calenderandholidays/tradinghours/)

若网络或解析失败，从核验过的交易所公告手工编辑待复核的 `YYYY.toml` 或 `schedule.toml`。两条路径使用同一组校验与发布命令。夜盘归属写入所属交易日的年度文件，品种时段变化通过 `schedule.toml` 的历史归属区间表达。 [Adapter 文件格式](../../docs/design/trading-calendar-format.md)

```bash
python3 tools/calendar/shfe.py publish /tmp/shfe-calendar-review/2026.toml \
  --root config/calendar --source 'https://www.shfe.com.cn/services/calenderandholidays/holiday/'
```

先看校验结果和差异，再用同一命令加 `--apply`。工具在临时目录加载完整日历，检查跨年归属等约束，通过后原子替换单个文件。年初补齐自然日覆盖时，先核对并发布涉及新品种归属有效期的 `schedule.toml`，随后发布下一年度文件。已运行的节点通过重启加载更新。

```bash
python3 tools/calendar/shfe.py status RB --root config/calendar --warn-days 14
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tools/calendar -v
```

`status` 从北京时间今日起检查指定品种的连续自然日覆盖，打印最后确认日期和剩余天数。低于阈值返回 1，无法验证当前日期或命令失败返回 2。批处理可调用同一个入口监控 `RB`、`HC` 和 `BU`。
