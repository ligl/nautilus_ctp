# CTP Calendar Generator

在 Linux 上独立部署本目录，使用 uv sync --locked --python 3.13 管理依赖。直接运行 main.py，不构建或发布 Python 包。Rust ctp-calendar 是独立的消费端验证工具。

```sh
mkdir -p config
install -m 600 config/goldminer.example.toml config/goldminer.local.toml
# Edit config/goldminer.local.toml with your own serv_addr and token.
uv run --locked python main.py --year 2026 --output /tmp/candidate
```

默认读取当前工作目录的 config/goldminer.local.toml（0600，serv_addr 和 token）。首次初始化时才复制模板，不要覆盖已有凭证。--config 可显式指定其他路径；不读取 HOME 或 adapter 仓库配置。归档回放不需要连接配置。配置模板随源码目录部署。单进程调用 GM SDK，使用 get_symbol_infos 基础码表，按挂牌至最后交易日与年度交集筛选六所真实月份代码，合并品种存续区间并按返回时段归类。输出目录必须不存在。可选 --save-archive /tmp/gm.tar.gz 留存导出。--from-archive /tmp/gm.tar.gz 替代在线连接，旧包无法补出曾被过滤的合约。--policy 可指定年度策略文件。--rules 仅用于对照已有时段。

年度策略只记录无夜盘日期、已核实的日盘上市和同交易时段例外。2026 SO 依据 [挂牌公告转载](https://www.citicsf.com/e-futures/content/000204/826710?mobile=1)。DCE 三个例外若有直接数据则核对。仅识别字母和连字符加三或四位月份数字的期货代码。个别月份缺失时单查一次，整个品种无时段则停止。GM 漏报全部月份无法自行识别。新增品种须核实上市日和历史时段。合约存续区间仅证明码表覆盖，不证明历史时段有效性；缺口保留，上市首日例外仍由 policy 指定。不要直接覆盖历史目录。

消费端在 PATH 放入 Rust ctp-calendar 后执行 sh verify.sh /tmp/candidate 2026。只有验证通过且审核市场事实后才能合入，合并后再检查完整目录。无自动发布。测试命令 uv run --locked python -m unittest discover -s tests。

`session_fallback` 仅用于已由基础码表发现、但全部月份缺少时段的品种，依据已审核公告指定同交易时段参考品种。保留自身存续区间；SDK 后续返回时段时必须一致，否则停止生成。不同于 `same_hours_as`，它不能引入码表中不存在的品种。
