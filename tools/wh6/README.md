# WH6 缓存导出

`wh6.py` 使用 Python 3.10 以上的标准库，将文华 WH6 安装目录里已落盘的期货 K 线导成 CSV。Windows 可直接读安装目录，Ubuntu 可传入 KVM 共享目录的本地挂载路径。工具使用 WH6 当前期货码表查找合约，并保留原始缓存的时间标签和量价字段。[zoomsdg/wh6 格式参考](https://github.com/zoomsdg/wh6/tree/7212452b6f8f4e5057d331e4fc79bf5368e915b0)

先在 WH6 打开所需合约和周期，让客户端加载历史行情。安装根目录下应有 `Data` 和 `WHData/CodeTable`。以下命令从仓库根目录运行。

```bash
root='/mnt/wh6/wh6通用版'
python3 tools/wh6/wh6.py --root "$root" list rb2701
python3 tools/wh6/wh6.py --root "$root" export rb2701 min1 min5 min15 min30 hour day week \
  --market SHME --since 2026-03-01 --until 2026-12-05 --raw -o /tmp/wh6-rb2701
python3 tools/wh6/wh6.py --root "$root" catalog -o /tmp/wh6-catalog.csv
```

- `--root` 也可通过 `WH6_ROOT` 设置。Windows 命令可使用 `python`，并传入例如 `--root "D:\wh6通用版"`。
- `--all` 导出合约已有的全部周期。支持 `sec10 min1 min3 min5 min15 min30 hour hour3 day week month`。
- 内码槽位可能复用。按合约导出时，用 `--since` 指定经核对的有效起点，或用 `--full` 显式允许导出完整槽位。日期按北京时间解析，两端都包含，`--tail` 在日期过滤后生效。多处缓存命中时可用 `--market` 指定实际的 WH6 目录名。
- CSV 使用 UTF-8 BOM，字段为 `datetime,open,high,low,close,volume,open_interest,settle_or_vwap`。`--raw` 追加未解读的 `tail_ratio`。缓存末尾可能包含仍在形成的 K 线，导出照实保留。
- 输出使用新文件，遇到同名文件会报错。按合约导出和生成清单时，输出目录应位于 WH6 安装目录之外。

只有原始 DAT 文件时，可以直接指定周期解码。这个入口无需 WH6 安装目录或码表。

```bash
python3 tools/wh6/wh6.py decode path/to/rb2701_min1.dat min1 \
  --since 2026-03-01 --until 2026-12-05 --raw -o /tmp/rb2701_min1.csv
python3 -B -m unittest discover -s tools/wh6
```
