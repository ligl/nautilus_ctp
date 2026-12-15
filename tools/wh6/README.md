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

init-smb 仅首次安装或配置变更时执行，以普通 Ubuntu 用户运行。它交互输入
Windows 账户及密码（非 PIN、无回显），再通过一次 Ubuntu sudo 认证安装固定
只读挂载命令。Windows 密码支持单个空格，按原始字节写入，不附加换行，
由 mount.cifs 的 PASSWD_FILE 读取，不通过命令参数传递。

- 项目 config/wh6.local.toml 保存 host/share/username/domain（0600，Git 忽略）。
- /etc/nautilus-ctp-wh6/password 保存原始密码（root:root，0600）。
- /usr/local/sbin/nautilus-ctp-wh6-mount 为 root 持有、无参数的固定挂载命令。
- /etc/sudoers.d/nautilus-ctp-wh6 只授权初始化用户无密码执行该固定命令；
  安装前使用 visudo 校验，不授权通用 mount、shell 或 NOPASSWD: ALL。
- 不修改 fstab、不自动启动虚拟机、不自动卸载共享。旧版 config/wh6.local.credentials
  不再读取；验证新挂载后可自行删除。旧配置需重新 init-smb。
- 如果 /mnt/wh6 已挂载，初始化前需手工执行 sudo umount /mnt/wh6。
  改地址、用户名、密码或宿主账户时也重新初始化。

省略 --root / WH6_ROOT 后，list/catalog/export 按需挂载到 /mnt/wh6，
只调用 sudo -n 的固定命令，不再询问 Ubuntu 或 Windows 密码。
使用 SMB 3.0、ro/nosuid/nodev/noexec，匹配已有安全挂载时复用。
不匹配的挂载或非空本地目录明确拒绝，避免覆盖。显式 --root 或 WH6_ROOT
跳过自动 SMB，decode 完全离线。未配置时保留 /mnt/wh6 本地发现。
虚拟机未开机、共享未启用或缓存未加载时明确失败，不重复提示密码。
如果不再使用该授权，先卸载共享，再由管理员删除上述 sudoers 文件、固定
命令及 /etc/nautilus-ctp-wh6 目录，最后删除项目本地配置。

```bash
python3 tools/wh6/wh6.py export rb2701 min1 day --market SHME \
  --since 2026-12-09 --until 2026-12-14 --raw \
  -o test_data/local/wh6/gm-comparison
```

gm.py run 在完成回放后复用同一个 WH6 解析及挂载入口，挂载失败保留回放，
不会把未对账标记为 PASS。--replay-only 和显式 --wh6 CSV 目录不挂载。
