# CTP Calendar 候选数据生成器

Python 3.11+，仅标准库。可单独复制本目录运行或 uv build 后安装 wheel。部署时另带年度 policy 和可信的 GM 探测压缩包。生成端无需 Rust、仓库、GM 账号或联网。以仓库根目录为例：

```sh
python3 tools/calendar/generate.py /tmp/gm-calendar-probe.tar.gz \
  --policy tools/calendar/policies/2026.toml \
  --year 2026 --output /tmp/ctp-candidate-2026
```

安装后入口 ctp-calendar-generate 接受相同参数。输出须为新目录，仅包含一个年度，不能整目录替换多年历史。消费端将同版本 Rust ctp-calendar 放入 PATH，执行：

```sh
sh tools/calendar/verify.sh /tmp/ctp-candidate-2026 2026
```

只有退出 0 才可交付该候选。合并历史后对最终目录重新执行相同检查。无自动发布。Rust 检查结构和可加载性，外部事实仍须审定。

## 在线导出（可选）

单独部署整个 tools/calendar 目录，Linux 上从该目录运行以下命令。离线 wheel 不含在线脚本。配置含 serv_addr 和 token，权限 0600。输出文件必须不存在。

```sh
uv run --script fetch.py --config /path/to/goldminer.local.toml --policy policies/2026.toml --output /tmp/gm-export.tar.gz
```

生成时将上方输入包替换为导出文件。仅请求年度 products 及 same_hours_as 涉及的月份代码。按实际连续和竞价时段自动分组。若个别月份缺失则报告，只要同品种还有一致的样本仍可生成。整个品种缺失、同品种冲突或同名模板包含不同时段则拒绝。按 listed_date 到 delisted_date 闭区间与目标年度求交，不按合约名猜日期。缺少或倒置日期时报错。新包 *-symbols.json 保留入选合约和日期。批量缺失的每个代码按原大小写单查一次，*-retry.json 保存结果类型，缺失仍按品种检查。年份重叠不能证明历史时段有效期。年度品种范围、无夜盘日期和 DCE 三项例外沿用已审核的 2026 配置，不自动添加新品种。若 GM 返回例外品种的直接证据须重新审核。在线导出只验证已选品种，不能据 unassigned 为空判断市场完整。

原始探测包 SHA256 8de6e6468dd1035860f59fb340350cb97b2a953a910c21b8067aaac5e32fa07e。2026 六所 78 个直接品种、3 个例外。2027 空年拒绝。--rules 可选，仅对照已有时段。年度 policy 不可直接外推到下一年。离线测试 python3 -m unittest discover -s tests。

### 2026 SO 上市边界

Owner 在 6413f9d 在线生成并通过 Rust check。gm-calendar.tar.gz SHA256 24069b122de2082e5c9dd96ca732f211fad57eb190f57836010f09f2edb808fb。1553 个入选合约，1552 个时段，INE.ec2702 单查空。78 个直接品种中只有 SO 在年度前段没有存续且返回时段的合约，缺口为上市前 206 个交易日。此前配置可加载但把全年模板应用到了上市前。

[郑商所公告转载](https://www.citicsf.com/e-futures/content/000204/826710?mobile=1)确认 SO 11 月 12 日日盘上市，当晚启动夜盘。day_session_launch 只用于已核实首日从日盘开始的夜盘品种，不自动从最早样本推断。11-12 仅日盘，11-13 交易日包含 11-12 夜盘。上市前无 assignment，按未知覆盖处理。旧包回归仅 CZCE/schedule.toml 的 SO 分配变化，13 项离线测试通过。新版候选仍须 Rust 验收，既有正式配置未改。
