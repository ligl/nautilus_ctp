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

## 输入边界

- 对应 tools/goldminer/calendar_probe.py 的年度、代码、时段 JSON。日期必须完整，夜盘按前交易日锚定。without_night 是审核过的无前夜盘交易日，2026 来自六所已有年度文件，依据见各所 sources.md。后续年度须单独审核，不能复制例外。空年拒绝。
- 年度 policy.groups 维护经审核的品种分组（2026 继承已有配置），从 GM 同组一致的连续与报单时段生成模板，按 2026 规则补齐报单后至开盘的一分钟撮合。跨午夜标记次日。--rules config/calendar 可选，仅比较解析后的时段，不参与生成。没有日期的 GM 快照无法证明历史生效日。当前只支持同年时段稳定的品种，冲突停止。local_only 仅允许明确列出的缺失品种。GM 独有品种打印待审，不自动加入。按品种核验，无法保证每份合约齐全。到期日特殊时段需合约上下文。
- 2026 样本 SHA256 8de6e6468dd1035860f59fb340350cb97b2a953a910c21b8067aaac5e32fa07e。78 个共同品种匹配，DCE 三个带连字符品种沿用本地，13 个仅 GM 返回。2027 六所空。尚未实现独立在线采集。新年度须审核分组和有效期，不能直接套用旧年。

测试在本目录运行 python3 -m unittest discover -s tests。
