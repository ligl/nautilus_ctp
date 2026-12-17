# CTP Calendar Generator

Linux 独立部署，使用 uv sync --locked --python 3.13 管理依赖，直接运行 main.py，不构建或发布 Python 包。Rust ctp-calendar 是独立的消费端验证工具。

## Goldminer 年度事实采集

```sh
mkdir -p config
install -m 600 config/goldminer.example.toml config/goldminer.local.toml
# 首次初始化后编辑 serv_addr 和 token；不要覆盖已有凭证。
uv run --locked python main.py --year 2026 --save-archive /tmp/gm-2026.tar.gz
uv run --locked python main.py --year 2020 --save-archive /tmp/gm-2020.tar.gz
```

默认读取当前工作目录的 config/goldminer.local.toml（0600，serv_addr 和 token），也可用 --config 指定其他路径。不读取 HOME 或 adapter 仓库配置。归档记录上海时区采集日期、目标年度及 undated 时段来源，通过 get_trading_dates_by_year、get_symbol_infos、get_trading_session 获取六所年度日期、合约存续区间、标准交易时段及缺失重查记录。仅识别字母和连字符加三或四位月份数字的期货代码。个别月份缺失时单查一次，不虚构缺失行。归档不代表交易所全部日期、全部品种及历史时段均已获得证明；历史年份的码表和交易日返回也不等于交易所当时已营业。

## 已验证的数据边界（GM 3.0.193，2026-12-16，免费授权）

- get_trading_dates_by_year、get_symbol_infos、get_trading_session 可用；公开 get_trading_session 没有日期参数。直接协议层的日期探测也未证明日期敏感性。
- get_varietyinfos、get_trading_times：单品种（含大写 RB）及全品种查询均超时，原因未确认，不能视为已证明权限不足。
- fut_get_contract_info("RB")：GmError 2001，接口无权限。
- history：SHFE.rb2701（2026-12-14）、SHFE.rb2610（2026-09-15）日盘各返回 225 根分钟 Bar；SHFE.rb2005（2020-02-04）返回 GmError 2002，明确限制期货 Bar 为除当天外最近 180 个自然日，当次起始日期不早于 2026-06-19。
- 年度交易日与标准时段不能证明历史日期的夜盘开闭、临时调整及品种上市首日安排。历史成交 Bar 可证明观测到的交易，缺失 Bar 不能单独证明休市。

因此当前免费授权不能证明任意年度的完整实际交易日历。生产数据源仅允许 Goldminer SDK；不使用交易所公告作为生产输入，不将标准时段或节假日推断伪装成已验证事实。

## 计划日历生成

```sh
uv run --locked --offline python main.py --year 2026 --from-archive /tmp/gm-2026.tar.gz --output /tmp/candidate
uv run --locked python main.py --year 2026 --output /tmp/calendar-2026
```

常规夜盘日期由相邻交易日推导。夜盘品种最早的合约覆盖区间若始于年内，首个交易日使用日盘模板，区间内从下一个交易日起使用夜盘模板。日盘分配以首段合约覆盖的终点为上限，年度最后一个交易日上市也可生成。已有品种后续的合约覆盖缺口保留为未知，恢复覆盖时沿用常规模板。临时休市、品种时段调整及其它特殊安排仍须独立核验并修正输出文件。已挂牌或历史品种缺失时段仍失败；尚未挂牌品种列入 generation-report.json 的 pending。旧归档须提供 --archive-as-of。输出目录必须不存在。

## 离线验收

在生成器目录使用已保存的年度归档执行以下命令。候选输出目录须尚未创建，`PATH` 中须有 Rust `ctp-calendar`。

```sh
uv run --locked --offline python -m unittest discover -s tests -v
uv run --locked --offline python main.py --year 2026 --from-archive /tmp/gm-2026.tar.gz --output /tmp/acceptance-2026
sh verify.sh /tmp/acceptance-2026 2026
```

检查六所各一份年度日历和一份 `schedule.toml`，并查看 `generation-report.json` 中的待上市品种。复验时使用同一归档和待验收提交生成新目录，比对 12 份 TOML 及生成报告。`verify.sh` 缺件时报告具体路径并退出 1，完整候选交给 Rust 消费端加载。正式发布前还须核验品种存续区间和交易所特殊安排。
