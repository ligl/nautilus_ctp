# ENV-PREP-001：无账号依赖的环境准备

日期：2026-11-11（Asia/Shanghai）。执行范围：本机 SDK 清点、静态检查及 GetApiVersion 原生加载。结果：两个环境的库版本子项 PASS；登录、业务及整体环境就绪均未通过验证。

后续计划更正（同日）：用户补充TTS账号也已具备，并指定TTS主要在线测试、SimNow最后原厂验证。以下保留探测时的历史条件，库哈希与实际执行结果不变；当前执行计划以[环境选择](../../development/test-environments.md)为准。

## 已完成

- 探测时用户最初说明只有SimNow账号，后已补充TTS账号也具备；整个探测过程不读取账号值。SimNow子环境尚未确定。
- 当前主机 Linux x86_64、glibc 2.39、clang 18.1.3、GCC 13.3.0、rustc/cargo 1.99.1；readelf/nm 等工具可用。
- 成功通过 HTTP 取得 OpenCTP 当前 Trading.html/TTS-CTPAPI.html，下载其直接链接的6.7.11包；确认当前域名前置和下载目录。HTTPS尝试失败，不把此来源描述成经过HTTPS或签名认证的包。
- 在本地 Downloads 发现预先存在的 `v6.7.13_20260225_trader.zip`，检查嵌套MD/Trader包的Linux内容。该文件的原始下载来源尚未独立确认，不能称为已与官方发布哈希核验。
- 两组库均为 ELF64 x86_64；检查创建及版本导出函数，原始头文件与 UTF-8 构建副本分别记录。
- 编译独立纯 Rust [版本工具](../../../validation-probes/ctp-sdk-version.rs)，分别加载两个环境的MD/Trader库；没有创建 API 或连接前置。无 Cargo 依赖变化，没有运行当前 Nautilus smoke。

## 实际输出

SimNow候选6.7.13包（退出码0）：

```text
MD: v6.7.13_20260225 14:16:30.12079
Trader: v6.7.13_20260225 14:16:30.12079
Version probe passed; API construction, ABI layouts, connectivity and authentication remain unverified.
```

TTS6.7.11包（退出码0）：

```text
MD: openctp-tts v6.7.11
Trader: openctp-tts v6.7.11
Version probe passed; API construction, ABI layouts, connectivity and authentication remain unverified.
```

版本匹配单元测试通过1项，覆盖供方前缀及6.7.11/6.7.110等相近版本不误匹配。测试命令：

```bash
rustc --edition=2024 --test validation-probes/ctp-sdk-version.rs -o target/ctp-sdk-version-tests
target/ctp-sdk-version-tests
```

另做混版负例：MD指向TTS6.7.11、Trader指向本地6.7.13、预期版本6.7.13，工具在加载MD并读取版本后以退出码1拒绝，未继续加载Trader。该结果证明当前工具会拒绝已观察到的版本不匹配，不证明相同版本字符串的任意库都ABI兼容。

完整文件哈希、来源URL、ELF信息及命令见[机器可读记录](environment-preparation.json)，配置基线见[配置说明](../../../config/test-environments/README.md)。

## 新取得的供方信息及结论边界

当前[供方环境页](http://openctp.cn/Trading.html)给出的TTS7x24前置为 `trading.openctp.cn:30001/30011`，与之前仓库旧说明中的IP/端口不同；该配置尚未做TCP或CTP连接验证。页面说明循环回放最近交易日行情，并在夜间结算短暂停止交易，不能将7x24理解为无中断服务。

当前[TTS接口页](http://openctp.cn/TTS-CTPAPI.html)列出的CTPAPI下载版本到6.7.11，说明ReqAuthenticate不验证终端信息直接成功；该行为不能用于原厂认证验收。地址、服务条件和SDK供应情况仍按执行时重新核对。

SimNow官网本轮直接请求返回HTTP202、209字节脚本探测页，尚无当前完整服务时间/前置目录。SimNow盘中/盘后测试环境不能共享为同一个结算证据，也不能从“7x24”字样推断始终开放；当前最新时段尚未官方核实。

## 剩余条件

1. 明确 SimNow 的具体子环境、当期前置地址、production/evaluation模式，以及前置接受的 SDK 版本；本地能加载6.7.13不保证该前置允许。
2. 核实本地6.7.13包的分发来源；在相同版本下比较声明、结构布局和完整虚表，编译 ctp2rs 真实绑定。
3. 通过本机环境变量提供连接所需信息后进行登录/查询/行情等后续验证，模拟报单另按用例执行；当前没有读取凭据或产生订单。
4. 当前先推进TTS6.7.11直连和主要测试；TTS账号已具备，凭据尚未注入。SimNow留作最后验证，LocalCTP可选，G0基础构建可独立推进。

ENV-PREP-001 的 PASS 仅属于版本加载子项，不把 R01–R12、G0/G1 或完整 CTP 兼容性改为通过。
