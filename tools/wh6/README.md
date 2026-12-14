# WH6 缓存导出

`wh6.py` 使用 Python 3.11 以上的标准库，将文华 WH6 安装目录里已落盘的期货 K 线导成 CSV。Windows 可直接读安装目录，Ubuntu 可传入 KVM 共享目录的本地挂载路径。工具使用 WH6 当前期货码表查找合约，并保留原始缓存的时间标签和量价字段。[zoomsdg/wh6 格式参考](https://github.com/zoomsdg/wh6/tree/7212452b6f8f4e5057d331e4fc79bf5368e915b0)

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


## KVM Windows 10：自动 SMB 挂载（Linux）

Windows 内先把 WH6 安装目录共享为 wh6（账户仅需读取权限），并确认
宿主机可以访问 Windows 的 SMB 服务。Windows 用 ipconfig 查看实际 IPv4，
建议使用稳定的 DHCP 地址或 DNS 名；whoami 查看账户/计算机名。
Ubuntu 首次安装 cifs-utils，并执行：

```bash
sudo apt install cifs-utils
python3 tools/wh6/wh6.py init-smb
python3 tools/wh6/wh6.py mount
python3 tools/wh6/wh6.py list rb2701
```

init-smb 交互保存 config/wh6.local.toml（host/share）和
config/wh6.local.credentials（mount.cifs 原生凭据格式），两者 0600、Git 忽略；
密码无回显，使用 Windows 账户密码而非 Windows Hello PIN。
公开模板见 config/wh6.example.toml，不包含凭据。

省略 --root / WH6_ROOT 后，list/catalog/export 默认检查配置并按需挂载到
/mnt/wh6；使用 SMB 3.0、ro/nosuid/nodev/noexec，匹配已有只读共享时复用。
首次挂载可能需要 sudo 系统认证；非交互执行使用 sudo -n，不保存 sudo 密码，
不修改 sudoers、fstab 或系统安全设置，不自动卸载其他共享。不匹配的挂载或
非空本地目录明确拒绝，避免覆盖。显式 --root 或 WH6_ROOT 跳过自动 SMB，
decode 完全离线。未配置时保留 /mnt/wh6 本地发现。虚拟机未开机、
共享未启用或缓存未加载时明确失败，不自动启动虚拟机或 WH6。

```bash
python3 tools/wh6/wh6.py export rb2701 min1 day --market SHME \
  --since 2026-12-09 --until 2026-12-14 --raw \
  -o test_data/local/wh6/gm-comparison
```

gm.py run 在完成回放后复用同一个 WH6 解析及挂载入口，挂载失败保留回放，
不会把未对账标记为 PASS。--replay-only 和显式 --wh6 CSV 目录不挂载。
