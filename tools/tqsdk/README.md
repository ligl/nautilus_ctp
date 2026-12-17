# 天勤历史 Tick 对照试验

用免费天勤账号验证 `TqBacktest` 的 `get_tick_serial()` 是否能取得指定时段的快照，再与本地已归档的 GM 原始 Tick 比较。脚本使用 TqSim 承载回测，只请求行情。依赖通过 uv 单独加载，离线对照使用 Python 3.11 以上的标准库。

## 配置和采集

在仓库根目录初始化本机配置一次，填入快期/天勤免费账号。凭据文件由 Git 忽略。也可加 `--prompt` 在本机终端交互输入，或使用 `TQ_PROBE_USER`、`TQ_PROBE_PASSWORD` 环境变量。请在填入凭据前设置文件权限。

```bash
test -e config/tqsdk.local.toml || install -m 600 config/tqsdk.example.toml config/tqsdk.local.toml
```

首轮区间为北京时间 2026-12-16 13:30（含）至 15:00（不含）。一次回放一个合约，每次指定一个新输出目录。

```bash
out=test_data/local/evidence/validation/tqsdk/day-20261216
for symbol in SHFE.rb2701 CZCE.MA701; do
    uv run --script tools/tqsdk/probe.py "$symbol" \
        --start '2026-12-16 13:30:00' --end '2026-12-16 15:00:00' \
        --out "$out/$symbol" || break
done
```

`ticks.csv` 保留 SDK Tick 序列的所有列、时间原值和行顺序。SDK 3.8.7 的 Tick DataFrame 用 float64 表示纳秒时间戳，精度受该接口表示限制。同时间戳的不同 ID 都保留。用序列 ID 避免重复写入滑动窗口中的行，并报告可观察的 ID 缺口。回测请求比输出窗口多一秒，供 SDK 越过比较边界，输出仍按半开区间过滤。`manifest.json` 记录请求范围、SDK 版本、时间列类型、行数、结束状态与 SHA256。超时、空结果、ID 缺口和 SDK 错误返回非零，保留已有证据。正常回测结束仅说明该次 SDK 回放走完。

## 使用既有 GM 样本对照

```bash
gm=test_data/local/evidence/validation/goldminer
python3 -B tools/tqsdk/compare.py "$out/SHFE.rb2701" \
    --gm "$gm/native-ab-20261216/download/gm_ticks.csv" \
    --out "$out/SHFE.rb2701/comparison.json"
python3 -B tools/tqsdk/compare.py "$out/CZCE.MA701" \
    --gm "$gm/native-batch-20261216-201823/CZCE.MA701/download/gm_ticks.csv" \
    --out "$out/CZCE.MA701/comparison.json"
```

报告列出两路的首末时戳、距离窗口边界的间隔、实际分钟覆盖、时间粒度、序列回退与可见字段。在两侧共有累计量首尾之间列出各自独有的累计量。在原始时间及累计量均相同的组内逐字段比较最新价、持仓量和双方都实际提供的盘口档位，并保留字段值的出现次数。两路时间转换到同一 Unix 时间轴比较，不平移标签。同一字段在一侧缺失时，覆盖计数保留差异。报告状态为 `DIAGNOSTIC_ONLY`，可以用来筛选后续人工检查的差异。

## 离线验证与当前状态

```bash
python3 -B -m unittest discover -s tools/tqsdk -v
uv run --no-project --with 'tqsdk==3.8.7' python -B -m unittest discover -s tools/tqsdk -v
```

本机使用 TqSdk 3.8.7 运行离线测试 4/4 通过。2026-12-17 使用本地配置账号完成两个合约的在线回测观察，均自然结束、序列 ID 无观测缺口。下表以 2026-12-16 北京时间 13:30–15:00 半开窗口为准。

| 合约 | TqSdk / GM 行数 | 同原始时间及共同状态匹配 | 同秒及共同状态匹配 |
| --- | ---: | ---: | ---: |
| SHFE.rb2701 | 7,901 / 7,898 | 7,898 | 7,898 |
| CZCE.MA701 | 9,951 / 9,947 | 4,980 | 9,947 |

共同状态由累计成交量、最新价、持仓量及买卖一档价量构成，按记录重数匹配。同秒统计仅用于诊断，保留两侧时间原值。两合约均覆盖 90 个分钟桶，共有累计量首尾之间未发现单侧独有累计量。MA701 的 GM 时间只到整秒，天勤同秒内还有微秒级细分标签。天勤 RB2701 全部记录有正价正量的双边五档；MA701 仅双边一档可用。RB2701 天勤额外三行都在 14:59:59 这一秒，MA701 额外四行分布在窗口首秒和末秒。

证据位于本机 `test_data/local/evidence/validation/tqsdk/day-20261216`。各合约目录包含 CSV、采集清单与逐字段比较报告，`same-second-state-study.json` 记录同秒诊断，SHA256 为 `f698068287ed6de365f5da8ec48e8bc192d4adf6a1a41008c62e5483d964dbe1`。当前账号的套餐等级未从 SDK 单独核验。两路数据的上游采集链路、细分时间标签的生成方式及 CTP 原生快照完整性仍待核验。

本试验只使用回测 Tick 订阅接口。天勤的指定区间历史数据下载服务属于专业版或试用权限。详见 [天勤版本对照](https://www.shinnytech.com/products/tqsdk)、[回测订阅](https://tqsdk-python.readthedocs.io/en/latest/reference/tqsdk.backtest.html)和[历史下载权限](https://tqsdk-python.readthedocs.io/en/latest/reference/tqsdk.api.html#tqsdk.TqApi.get_tick_data_series)。
