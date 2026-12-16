# CTP Calendar Generator

在 Linux 上独立部署本目录，使用 uv sync --locked --python 3.13。也可 uv build 后安装 wheel，内含 SDK 接入模块和年度策略，安装时解析 gm、pandas、six。Python 入口 ctp-calendar-generator 与 Rust ctp-calendar 分开。

```sh
uv run --locked ctp-calendar-generator --year 2026 --config /path/to/goldminer.local.toml --output /tmp/candidate
```

默认读取 ~/.config/ctp-calendar/goldminer.toml（0600，serv_addr 和 token）。单进程调用 GM SDK，按挂牌至最后交易日与年度交集筛选六所月份代码，按返回时段归类。输出目录必须不存在。可选 --save-archive /tmp/gm.tar.gz 留存导出。--from-archive /tmp/gm.tar.gz 替代在线连接，旧包无法补出曾被过滤的合约。--policy 可指定年度策略文件。--rules 仅用于对照已有时段。

年度策略只记录无夜盘日期、已核实的日盘上市和同交易时段例外。2026 SO 依据 [挂牌公告转载](https://www.citicsf.com/e-futures/content/000204/826710?mobile=1)。DCE 三个例外若有直接数据则核对。仅识别字母和连字符加三或四位月份数字的期货代码。个别月份缺失时单查一次，整个品种无时段则停止。GM 漏报全部月份无法自行识别。新增品种须核实上市日和历史时段，未设例外默认按全年排期。不要直接覆盖历史目录。

消费端在 PATH 放入 Rust ctp-calendar 后执行 sh verify.sh /tmp/candidate 2026。只有验证通过且审核市场事实后才能合入，合并后再检查完整目录。无自动发布。测试命令 uv run --locked python -m unittest discover -s tests。
