# CTP Calendar Generator

Linux 独立部署，使用 uv sync --locked --python 3.13 管理依赖，直接运行 main.py，不构建或发布 Python 包。Rust ctp-calendar 是独立的消费端验证工具。

## Goldminer 年度事实采集（不依赖 policy）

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

## 旧 policy 研究回放（非生产）

```sh
uv run --locked python main.py --year 2026 \
    --from-archive /tmp/gm-2026.tar.gz \
    --policy policies/2026.toml --output /tmp/candidate
```

--output 必须显式指定 --policy。现有年度 policy 含人工审查的夜盘日期、上市日及同交易时段例外，仅供旧研究回放和结构对照，不是 Goldminer 生产事实。--rules 仅对照已有时段。旧归档必须显式 --archive-as-of YYYY-MM-DD；输出目录必须不存在。已挂牌或历史品种无时段仍失败；全部合约尚未挂牌的品种暂缓并在报告中列出。

generation-report.json 始终标记 complete=false，并列出未证明的日期级时段和研究 policy；不得发布为完整年度日历。消费端 PATH 中有 Rust ctp-calendar 后可执行 sh verify.sh /tmp/candidate 2026，验证 TOML 结构与消费端兼容性，而非市场事实。无自动发布，不修改 Adapter 已维护的日历。

测试：uv run --locked --offline python -m unittest discover -s tests。
