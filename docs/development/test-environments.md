# 测试环境选择与证据分工

2026-11-11 建立环境分工，2026-11-26 更新运行状态。TTS 7×24 和 SimNow 7×24 测试环境均已完成双前置登录、只读查询和首条行情采集。后续关键交易和恢复场景留待 SimNow 原厂复验。[环境准备](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/environment-preparation.md) · [TTS 只读采集](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/tts-read-only.md) · [SimNow 只读采集](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/simnow-read-only.md)

<a id="simnow-environments"></a>

## SimNow 环境命名、能力与开放时段（2026-12-16）

本节为仓库在线验证的统一命名、时段及环境选择依据。项目以用途命名，不以供方序号命名：

| 规范名称 | 项目标识 | 旧称（仅供历史证据解释） |
|---|---|---|
| SimNow 仿真环境 | `simnow-simulation` | SimNow 第一套 |
| SimNow 7×24 测试环境 | `simnow-7x24` | SimNow 第二套、7×24 API 测试 |
| OpenCTP TTS 7×24 测试环境 | `tts-7x24` | TTS 7×24 |

SimNow 的两个环境共享原厂 SDK 基线 `simnow.example.toml`；环境标识表达连接对象及业务能力，不是 SDK feature、生产模式或授权。7×24 保留供方命名，不代表连续开放。历史报告、原始记录、证据状态码及显式授权 token 维持原值，不追溯重写。新文档、CLI 参数占位符、操作指引使用规范名称。

后续排程先读本节、再核对实际私有 profile，不能仅依据前置连接超时推测柜台开放时间。时间统一为 Asia/Shanghai (UTC+8)。

| 子环境 | Trader 前置 | MD 前置 | 公布的常规服务时间 | 用途 |
|---|---|---|---|---|
| 仿真环境第1组 | tcp://182.254.243.31:30001 | tcp://182.254.243.31:30011 | 与实际生产环境一致 | 当期行情、真实业务日切换及结算研究 |
| 仿真环境第2组 | tcp://182.254.243.31:30002 | tcp://182.254.243.31:30012 | 同上 | 同套备用组 |
| 仿真环境第3组 | tcp://182.254.243.31:30003 | tcp://182.254.243.31:30013 | 同上 | 同套备用组 |
| 7×24 测试环境 | tcp://182.254.243.31:40001 | tcp://182.254.243.31:40011 | 交易日16:00至次日09:00；非交易日16:00至次日12:00 | 盘后接口调试；不提供完整结算服务 |

来源：[CTP SimNow 接入说明镜像](https://ctp.madongdong.com/6.7.11_API/CTP_SIMNOW.html) 列出以上地址和服务时段；[ctp-python 开发指南](https://cloudquant.github.io/ctp-python/development-guide/) 对主组地址交叉核对。此次官方站 https://www.simnow.com.cn/ 及 openctp 监控页无法直接访问，因此保留公开说明及既有实测的来源边界，而不是称为本轮重新取得官方服务承诺。较早资料的非交易日截止时刻曾写15:00，不覆盖现行研究基线的12:00。7×24是环境名称，不是全天可连接保证；节假日、维护与实际可达性仍可能变化。

仿真环境具体品种的连续交易、竞价、夜盘及实际业务日参见 config/calendar 下年度日历和 schedule.toml；这些是市场时段，不是 MD/Trader 前置精确开关时间。公开说明未明确仿真环境午间登录可用性、盘前开启分钟、盘后断开分钟，不将其推定为固定保证。日终观察在日盘收盘前已连接仿真环境后保持订阅至盘后，实际断开与未收到盘后帧如实记录。

本机两份既有独立私有配置按以下名称迁移（不更改内容及端点）。Git 跟踪的公开连接模板与共享 SDK 基线分离；既有私有文件使用 [一次性迁移脚本](../../config/test-environments/migrate-local-configs.py)，不从模板重建，详见[配置说明](../../config/test-environments/README.md)：

- config/test-environments/simnow-simulation.local.toml：仿真环境，当前第1组30011/30001；用于 B4 当期日终 MD-only、真实日切及 M3 仿真环境研究。
- config/test-environments/simnow-7x24.local.toml：7×24 测试环境40011/40001；用于其开放窗口内的 API 验证。不可作为 B4 真实收盘采证的替代。
- 两份配置均 Git 忽略，凭据留本机；不自动换组、不修改私有配置、不因连接失败自动切至另一套。

既有本机证据：[Trader checkpoint](../testing/trader-checkpoint.md) 中 run-1797243086932432174-510158 在12-14约18:11仿真环境连接超时，run-1797254778966629438-520300 随后仿真环境只读 preflight 完成（Trader day 20261215）。2026-12-16 12:30 Owner 回报 run-1797393651584309146-67863 使用当时的 simnow.local.toml（今称 simnow-7x24.local.toml）的 MD-only 在 front_connected 前超时；按既有 profile 对应7×24 测试环境，处于公开交易日服务窗口之外。此次未重新读取本机私有配置或测 TCP，不断言实际超时的网络根因；先修正采证命令为仿真环境，而不是改 SDK、加超时或重复探测已知关闭时段。

今后每次在线研究先明确所需环境能力、实际 profile、北京时间及业务日/夜盘锚点；已知窗口之外不安排该套在线测试。在窗口内才将连接失败作为待诊断的传输问题，记录实际回调和错误，不把计划窗口视为连接成功证据。默认离线及独立授权约束不变。

## 生产交付与测试环境的边界（2026-12-06 修订）

正式期货公司 CTP 柜台是本项目唯一最终生产交付目标。SimNow 是原厂仿真验证，不是正式生产验收；TTS/LocalCTP 是测试兼容环境，不决定生产 SDK 或公共接口。当前锁定 ctp2rs 0.2.0：默认原厂 CTP 6.7.13，OpenCTP feature 使用 6.7.2 绑定（上游已移除 6.7.11 feature）。本机 6.7.2 文件来自 ctp2rs 内置 Linux SDK，而非经核验的 TTS 发行包；旧 TTS 6.7.11 的连接证据不能用于新绑定，新的 TTS ABI 和前置兼容性仍未验收。无 SDK 路径仅用于独立模块验证。正式接入需另行核实期货公司认可的 SDK、前置、认证与终端信息采集要求；实盘交易须另行授权并通过业务安全门禁。当前正式柜台尚无验收证据。

### 正式接入与交易准入（2026-12-14，静态复审）

固定 Adapter 基线 ea997f3，Core 663695d。正式柜台接入不引入第三个 SDK family，也不复制一套 Trader。环境、SDK ABI、SDK production mode、行情时钟语义、Nautilus Environment 与交易授权分别表达，不能相互推导。

| 边界 | 当前实际实现 | 生产验收要求 |
| --- | --- | --- |
| 原生连接 | SDK path、单 Trader front、可选认证、登录身份、每 handle 有效性与释放门禁 | 期货公司认可库/前置/认证及终端采集要求，真实服务时间与身份；原厂模拟不替代正式环境 |
| 账户初始化 | 原生 CNY account binding、reported AccountState；可选当代费率观测 | Core 实际消费账户报告；资金账户/投资者作用域明确。发布报告不等同 Core 已应用，费率查询不等同实际收费 |
| 标准对账 | 收集完整 MassStatus，安装 ExecutionRoutes 后将报告交给 Core；Core 随后应用报告、初始化 Portfolio、启动策略 | 保持标准 reconciliation；无 lookback，关闭全局 synthetic missing orders（参见系统集成复审 §2.1）。routes active 只证明回报交付路径，不证明 Core 已完成对账 |
| 原生命令准入 | 公共构造只读，隔离 fixture 才开放 native sends；worker 还核对代次、session validity、route health、物理约束和经济事实 | 独立明确授权、真实结算确认状态和费用/物理事实、Core 启动完成契约、命令与停机边界、双 SDK/原厂及 Release 验收全部满足后才考虑开放。当前不满足 |

源码：[SDK constructor](https://github.com/ligl/nautilus_ctp/blob/ea997f39e823e84482dd0391d0833fadbe75ea84/src/ctp_api/trader.rs#L413-L470)、[connect / MassStatus](https://github.com/ligl/nautilus_ctp/blob/ea997f39e823e84482dd0391d0833fadbe75ea84/src/execution.rs#L647-L835)、[Core startup](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/mod.rs#L535-L565)、[Core report apply](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/mod.rs#L935-L1068)。

**最小实现原则：** 不建立四状态的额外枚举/状态账本，不向 SocketState 添加虚拟连接，不把账户 Cache 存在或策略 on_start 当作每次重连均已对账的证明。连接失效沿既有 generation/NativeSessionValidity 关闭准入；活动 route 失联后由宿主显式重连与标准对账。Owner 裁定：交易用途 ExecutionClient 默认自动结算确认（按经纪合同及正式接入授权），只读诊断和 InstrumentProvider 不确认；当前运行时代码仍未启用此动作，须完成下节证据及验收后纳入 bootstrap。不得将 SimNow 实验的授权开关或仅有回包即成功的逻辑迁入正式路径。交易时段和可连接时段分别由市场日历与实际柜台约束决定；不新增定时登录器、自动报撤单或无限重试。正式部署须独立隔离账户/Cache 持久化命名空间、SDK 包与证据，凭据仅存本机，不提交密码/AuthCode/真实资金账户/原始回报。

**当前实施：** [0cd8cbd](https://github.com/ligl/nautilus_ctp/commit/0cd8cbd7c318e05d54a469745c2287ae5f4d53cb) 将现有 native_send_enabled 可变字段限制于 cfg(test)，非测试构建由私有方法恒返回 false；[5a76b18](https://github.com/ligl/nautilus_ctp/commit/5a76b182004d14d3de2fab5a3a79434f53925de1) 澄清 production_mode 文档。保留既有 fixture 权限、现有查询/回报路径及公开配置结构。不新增可配置发送开关。此次静态候选未编译，待集中双 SDK/无 SDK 及隔离命令回归，不是生产验收。M3 实际计费/跨日/结算、M4 历史覆盖、上游 clean shutdown、M5 性能及当前全量回归仍未闭合；不连接任何柜台。

### CTP 6.7.13 认证、终端采集与结算确认（2026-12-14 复审）

本次固定 Adapter 3f2336a、ctp2rs f5d1e3244bb1e8831742e0efbe7a707780e39261，原厂 6.7.13_20260225_api_traderapi_se_linux64。下述原生接口证据来自锁定 binding 附带头文件，不等于已独立核验期货公司正式 SDK 包。当前主目标为宿主直连柜台；不预设中继服务器、操作员代理登录、多账户转发或国密/验证码登录需求。

| 外部事实 | SDK 6.7.13 依据 | 当前裁定 |
| --- | --- | --- |
| 客户端认证 | ReqAuthenticate；BrokerID/UserID/UserProductInfo/AuthCode/AppID，回报含 AppType；错误 63/64/145 | 已实现可选认证与 Broker/User/AppID 匹配、request ID、终结及错误检查；正式环境需要期货公司确认实际认证方式及授权，不能用测试环境的可选配置绕过正式要求 |
| 用户登录 | ReqUserLogin；含 TradingDay、UserProductInfo、MacAddress、ClientIPAddress 等 | 已实现普通密码登录与回报身份/交易日验证；登录身份不代替 investor/funds binding，不承诺验证码/OTP/国密或其他登录模式 |
| 终端信息 | RegisterUserSystemInfo 注释限定中继多连接模式，认证后登录前；SubmitUserSystemInfo 限操作员登录后多次上报；UserSystemInfo 含二进制 ClientSystemInfo/长度及终端字段 | 不能仅凭 API 存在就为直连增加两次调用。直连实际采集库、加载方式、采集失败语义及经纪商准入测试待核验；不伪造终端信息，不自建采集库/中继层，不记录原始设备标识 |
| 查询结算正文 | ReqQrySettlementInfo / OnRspQrySettlementInfo；请求含 BrokerID/InvestorID/TradingDay/AccountID/CurrencyID；响应有 SequenceNo、Content、SettlementID | 只读，现有独立 capture 支持；内容与费用证明另依 M3，不能以完成响应、空正文或分片号证明已确认 |
| 查询确认记录 | ReqQrySettlementInfoConfirm / OnRspQrySettlementInfoConfirm；请求含 BrokerID/InvestorID/AccountID/CurrencyID；响应含 ConfirmDate/ConfirmTime/SettlementID 及身份字段，无 TradingDay | 只读，当前 Adapter 未实现；独立 capture 新增显式状态查询候选（d5e1729），尚未编译及实测。不能将 ConfirmDate 直接等同登录 TradingDay、前交易日或自然日；空行、缺身份、多个记录、未知 SettlementID 不得推导已确认 |
| 确认结算 | ReqSettlementInfoConfirm / OnRspSettlementInfoConfirm；使用同一 SettlementInfoConfirmField；error.xml 42 SETTLEMENT_INFO_NOT_CONFIRMED | 修改柜台状态，独立于查询及登录。Owner 裁定默认自动确认，具体实现仍待状态语义实证；现有隔离 SimNow 实验的授权开关不构成生产授权。同步返回 0 只证明接收调用，不是业务确认完成 |

SDK 证据：[TraderApi.h 648–710](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcTraderApi.h#L648-L710)、[查询接口 786–800](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcTraderApi.h#L786-L800)、[SettlementInfoConfirmField](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcUserApiStruct.h#L2025-L2042)、[QrySettlementInfoConfirmField](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcUserApiStruct.h#L5743-L5754)、[UserSystemInfoField](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcUserApiStruct.h#L9717-L9743)、[error.xml](https://github.com/pseudocodes/ctp2rs/blob/f5d1e3244bb1e8831742e0efbe7a707780e39261/ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64/error.xml#L47-L69)。Adapter 源码见 [login](https://github.com/ligl/nautilus_ctp/blob/3f2336a2bb6f98ce7e498ab4759b9f637447006f/src/ctp_api/trader.rs#L514-L580)，隔离 capture 见 [README](../../tools/ctp-capture/README.md#仅-simnow-模拟账户的结算确认授权)、[M3 实证](../testing/ctp-6713-commission-verification.md)。

监管依据（2026-12-14 核对）：[证监会 2018 年第27号公告发布说明](https://www.csrc.gov.cn/csrc/c100028/c1001191/content.shtml)、[2022 修订客户终端信息管理规定](https://www.cfachina.org/governmentrules/departmentregulations/201509/t20150901_1179.html)、[期货业协会外部信息系统接入管理规则](https://www.cfachina.org/governmentrules/selfdisciplinerules/businessspecificationclass/202603/t20260330_87368.html) 第7/9–14条。正式接入须由经纪商核验适用的系统、终端、客户授权和测试要求；不能把合成测试或仿真登录当作该审查。[现行期货公司监督管理办法](https://www.csrc.gov.cn/csrc/c106256/c1654011/content.shtml) 要求按经纪合同确认交易结算报告；[2026 修订第235号令](https://www.csrc.gov.cn/csrc/c101953/c7658242/content.shtml) **2027-01-01 生效**，[新办法第54/56条](https://www.cfachina.org/governmentrules/departmentregulations/202610/t20261016_91268.html) 仍要求依规定和合同确认结算，并规定外部系统评估与测试。本次为工程研究，不判定某一客户合同或具体部署已经合规。

已知实证：SimNow 7×24 测试环境 sc2701 曾收到 error 42；随后在明确隔离模拟授权下走请求19成功确认并完成部分 M3 交易实验。历史仿真环境有非空结算正文，7×24 测试环境特定日曾完整空正文。由此可证明在所测环境未确认可能拒绝 insert，不能证明所有柜台、所有命令（尤其 cancel）、每日确认日期、空确认行的含义、或哪张账单须确认。既有 capture 的确认字段 account_alias=A 不能证明原生身份或跨 run 一致；不迁移现有实验确认逻辑到 Adapter。

**最小设计：** 连接与 reported account、标准 reconciliation 仍走 Nautilus 原契约；读结算状态是原生业务事实，不另建 Settlement OMS，不使用 AccountState/OrderStatus 枚举冒充结算确认。确认动作作为交易用途 Execution bootstrap 的默认步骤（使用已获经纪合同及接入授权的账户）；每个新 native generation 先查真实状态，按柜台语义决定是否发送确认，不放在 strategy on_start 或报撤单重试路径。明确只读模式不执行确认。未知确认状态不应推断已确认，也不应直接禁止全部只读报告或将真实撤单拒绝推导为已撤单。Error 42 通过实际原生命令错误路径保留，禁止自动确认后重发原命令。生产发送仍关闭。

**后续实证最小集合（当前不执行）：**

| 验证 | 输入与判据 |
| --- | --- |
| A1 正式 SDK/认证 | 经纪商提供认可的版本、库哈希、AppID/认证方式、直连采集库及测试要求；确认真实 SDK 是否自动采集/加载，不接受猜测 |
| A2 正式直连只读 | 明确授权及独立账号作用域；认证/login/账户原生回报匹配；如需终端采集验证，使用经纪商认可的结果或审查结论，仅保存脱敏结果 |
| S1 确认状态查询 | 单独增加只读诊断 ReqQrySettlementInfoConfirm；明确 Broker/Investor/Account/CNY，独立 request ID、完整响应、空终止与错误分开；比对原生确认日期/时间/SettlementID、实际 login day 与应确认账单，不能用本机日期推断 |
| S2 状态变化 | 使用已授权 SimNow（非生产），操作者通过认可渠道确认前后分别只读查询，保留同账户同环境证据与真实跨日记录；不为观察 error 42 而故意发新单 |
| S3 接入门禁 | 在 S1/S2 语义和正式授权规则明确后，决定是否把只读状态诊断接入原生查询 owner；使用双 SDK fixture 验证错误、空终止、身份冲突、会话失效及未授权不发送。若必须确认的业务状态未知，则生产准入保持关闭，不绕过 Core |

当前没有经纪商批准的正式 profile、实际采集库/部署规则、确认状态查询证据或跨日确认语义。故本轮不添加新的公开配置、不激活运行时自动确认、不添加终端采集实现及 SDK dependency；不连接柜台、不发送任何命令。自动确认设计依下节修订，优先获取有针对性的外部补证。

### Owner 决策：默认自动结算确认的实现契约（2026-12-14）

此处取代此前“默认不自动确认”的设计裁定。自动的是确认柜台结算结果（settlement confirmation），不是 adapter 执行结算、修改 Core 资金、计算手续费或建立新结算账本。明确只读采集、InstrumentProvider 的独立 discovery session 不产生确认副作用；执行用途账户在其经纪合同与接入授权范围内默认自动确认。当前 public execution 的 native order gate 仍关闭，不能把默认确认的目标契约写成已运行功能。

依据：[CTP 客户端开发指南 §4.2.3](https://github.com/ctp-api/CTP-Quantitative-Trading/blob/main/CTP%20Client%20Development%20Guide.md#423-结算单确认) 说明交易前确认上一交易日的结算；[接口存档 ReqSettlementInfoConfirm](https://documentation.help/CTP-API-cn/REQSETTLEMENTINFOCONFIRM.html) 描述一次确认、示例仅填 BrokerID/InvestorID；[旧技术开发指南](https://www.scribd.com/document/807458437/%E7%BB%BC%E5%90%88%E4%BA%A4%E6%98%93%E5%B9%B3%E5%8F%B0API%E6%8A%80%E6%9C%AF%E5%BC%80%E5%8F%91%E6%8C%87%E5%8D%97) 有先查询、空记录表示未确认的描述，仅作为待验证候选，不把旧版本文档当成 6.7.13 实证。实际 ABI 字段以本节上文固定 header 为准。

最小流程：新原生会话认证/login → 绑定 investor/funds/CNY → ReqQrySettlementInfoConfirm（独立请求号、paced query）→ 仅当柜台作用域及当前待确认结算语义有据可证时，已确认则跳过，明确未确认则发送一次 ReqSettlementInfoConfirm → 校验对应回包并按需要重新查询确认状态 → 重新采集当前资金快照及标准 mass reconciliation → Core 初始化与独立交易准入。不得用本机日期、UTC 日期、calendar 减一天、ConfirmDate == TradingDay、缓存的上一代确认结果或假造 SettlementID 判定当前结算是否已确认。请求中的 ConfirmDate/ConfirmTime/SettlementID 等非必要字段不得自行填造；账户和币种是否允许空 selector、空 echo 的含义、当前结算选择规则均以实际 6.7.13 柜台验证为准。若经纪商要求展示/读取具体账单，则依其认可流程取得并校验作用域与版本后确认，不用任意正文格式解析器做权限判定。

| 场景 | 处理 |
| --- | --- |
| 已确认（含同一交易日重连） | 当前会话只读状态可证已确认，零确认请求 |
| 明确未确认 | 对正确作用域提交一次，完整且匹配成功响应，必要时只读复查 |
| 成功空终止 | 仅在已验证该柜台、作用域及当前结算查询语义的条件下判为未确认；否则未知 |
| 外账户、错误币种、歧义行、缺失响应 | 拒绝认定成功，不确认未知作用域 |
| 同步返回 0 但缺终结/超时/断开 | 结果未知，退役 generation；重连后重新查询，不盲目重发确认 |
| 原生业务拒绝 | 保留错误，不开放交易准入，不自动重试原订单 |
| 实际跨交易日 | 新会话重新查状态，不使用前次本地 latch |
| 只读诊断/Provider | 零确认请求，不以未确认阻断只读业务 |

实现保留现有 TraderRequests/QueryGuard/原生 owner 与私有事实消费机制；不新增 SettlementActor、定时任务或结算状态持久化。确认是柜台业务动作，不等于交易授权、已对账、费率正确或保证金余额正确；确认后的资金须由原生 reported account 重新读取。生产 gate 不变。

实证准备：[d5e1729](https://github.com/ligl/nautilus_ctp/commit/d5e17299fcee9f80c7522ca70555699e21960e7c) 新增 SimNow 6.7.13 独立只读 probe 开关 CTP_CAPTURE_SETTLEMENT_STATUS=1，限 --read-only + CTP_CAPTURE_QUERY_ONLY=1；仅在 probe 的 login user = investor = funds account 假设下明确 Broker/Investor/Account/CNY，记录原生确认日期/时间/SettlementID、脱敏 identity relation、完整/null/error 响应；不把 login alias 当作跨 run 身份证明，不自动确认或下单。新增回调测试覆盖 scope match、foreign account 与空终止；未编译/执行。下一次本机仅比较确认前、经明确授权的模拟确认后、同交易日重登与真实切日查询，核实空响应、日期、编号、币种、重复确认行为；不为触发 Error 42 额外发送订单。现阶段不能声称自动确认路径已实现或生产就绪。

下文为历史环境选择及证据分工，保留既有测试记录的适用范围；旧 feature/命令只对应当时基线。“最终原厂验证环境”仅指模拟环境中的原厂复验，不是生产交付终点。

## 选择结论

本项目以“证明 Nautilus 满足 CTP 语义”为目标，按用户选择采用以下分工：

1. **OpenCTP TTS 7x24：主要在线测试环境**。先直接接入TTS，驱动真实Nautilus组件，持续测试行情、查询、订单/成交/持仓/资金与恢复；开发和回归不依赖SimNow开放窗口。结果标记为TTS兼容柜台证据。
2. **SimNow：最后的原厂验证环境**。TTS上的主要业务通过后，使用匹配环境的上期技术SDK复验原生调用、认证/登录、查询及关键交易/恢复场景，补足TTS不能证明的原厂差异。
3. **LocalCTP：跨日语义的本地回放环境**。已用隔离的 6.7.2 ABI 进行可控结算、今仓转昨和平昨回归。公共 TTS 与 SimNow 实测保留各自的证据。[LocalCTP 跨日实测](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/validation/results/localctp-rollover.md)
4. **本仓库 fixtures + 真实 Nautilus Engine：必备的确定性语义实验**。负责重复/乱序/未知提交等故障注入；这些输入是已标记的业务算例或故障假设，不冒充远端实际回报。

SimNow未就绪或不在服务窗口时，不阻塞TTS开发与回归；最终原厂兼容结论仍待SimNow等原厂环境证据。没有必要一开始同时部署所有环境，也不以任何单一模拟环境证明全部市场和生产场景。

当前执行顺序为 **直接接入TTS → 主要业务及恢复测试 → SimNow最终复验**。固定回报/故障注入用于补足在线环境难以稳定复现的场景。当前只读实验使用TTS 7×24模拟账号。

## 名称澄清

OpenCTP 是提供多种 CTPAPI 兼容接入和模拟服务的平台；TTS（Tick Trading System）是其提供模拟服务的柜台。这里“OpenCTP 模拟环境”和“TTS”是同一条候选路径，不能当作两份独立的 CTP 验证证据。

LocalCTP 是另一个项目的嵌入式本地模拟交易实现，不是一个本地运行的上期技术 CTP 服务端。它可接受行情输入并产生兼容回调，但不能由此推断原厂 CTP 的认证、网络或业务细节已被验证。

## 对比与适用边界

| 环境 | SDK/通信路径 | 本项目适合验证什么 | 不能据此裁定什么 |
|---|---|---|---|
| SimNow 最终原厂验证 | 匹配环境的上期技术 MD/Trader SDK + 远端仿真柜台 | 原厂 SDK/FFI、认证及初始化、查询、真实收到的回报、订单/持仓/账户对接、跨会话恢复 | 不能从模拟撮合推导实盘排队与成交效果；产品、费率、异常及各市场规则覆盖必须实测，不能默认全部等同生产 |
| SimNow 其他测试时段/环境 | 仍需核对所属环境、服务时段、SDK、账户同步及结算能力 | 若条件允许，作为额外 SDK 调试窗口 | 不能因历史资料称“7x24”就假定始终开放或具备完整结算；不能把不同环境的数据拼成一次跨日验证 |
| OpenCTP TTS 7x24 | TTS 对应版本的 CTPAPI 兼容 MD/Trader 动态库 + TTS 前置 | 在线命令/回报链路、订阅和查询、快速重复联调 | 不能证明上期技术动态库、穿透认证、实际交易时段、真实交易日和原厂限流/错误码行为 |
| OpenCTP TTS 仿真 | TTS 兼容 Trader 库；行情来源单独配置 | 实际时段下的 TTS 联调，可作为补充 | 来源说明不提供该环境的实盘 MD 服务；不能误配为完整单供应商 MD+Trader 环境，也不能混用行情与交易日口径 |
| LocalCTP | 本地 Trader 替换库 + 手工/历史行情输入；无内置 MD API | 已知状态回放、订单/查询/持久化链路探测、可控输入对照 | 不能验证网络、真实认证、FENS、真实查询限流、官方交易日历及期权保证金公式；也不自动保证重放完全确定 |
| fixtures + Core | 不依赖柜台，真实 Nautilus 客户端/Engine 路径 | 逐项验证 CTP 需求的模型承载、身份/冻结/去重及故障收敛 | 不能证明 SDK ABI、真实柜台行为和前置支持 |

以上分工是本项目的工程裁定，供方的“兼容”描述只作为待验证主张。上期技术环境的业务保真程度也须逐场景核对，不称为实盘等价或各交易所完整测试环境。

## 本轮查阅的原始来源

| 来源 | 本次确认的内容及边界 |
|---|---|
| [上期所投教 SimNow 介绍](https://edu.shfe.com.cn/home/simulate/simnow.html) | 确认 SimNow 为上期技术提供的模拟平台；具体规则与交易时间指向其产品页面，不据此填写当前 IP、时段或 SDK 版本 |
| [OpenCTP 项目说明](https://github.com/openctp/openctp/blob/c6a06f68af49b6916c78e3a62a5c0cbe1e701361/readme.md) | 锁定 commit `c6a06f68af49b6916c78e3a62a5c0cbe1e701361`；描述三类模拟环境及 TTS-CTPAPI 关系 |
| [TTS 接入说明](https://github.com/openctp/openctp/blob/c6a06f68af49b6916c78e3a62a5c0cbe1e701361/TTS-CTPAPI/readme.md) | 需对应版本兼容库；7x24 循环回放行情，仿真环境不提供实盘行情推送；供方描述 QUICK/RESUME/RESTART，尚未实测 |
| [LocalCTP 说明](https://github.com/dearleeyoung/LocalCTP/blob/273988397c4c1cbf6b0b9537175df4df1e96f0b8/ReadMe.md) | 锁定 commit `273988397c4c1cbf6b0b9537175df4df1e96f0b8`；仅 Trader、离线撮合、可输入行情；认证不校验，部分 API 改作行情输入；交易日不能识别长假；期权保证金简化；本地 SQLite 持久化并非逐回报落盘保证 |
| [LocalCTP 头文件目录](https://github.com/dearleeyoung/LocalCTP/tree/273988397c4c1cbf6b0b9537175df4df1e96f0b8/LocalCTP/ctp_file)及[构建脚本](https://github.com/dearleeyoung/LocalCTP/blob/273988397c4c1cbf6b0b9537175df4df1e96f0b8/buildLinux.sh) | 本次目录列出版本至6.7.8，没有6.7.13；README 默认库为6.5.1。源码重生成使用 Python 脚本，不能承诺无需额外工具链即可取得6.7.13兼容版本 |

LocalCTP 的“支持多版本”不意味着仓库默认二进制兼容当前6.7.13。目录没有列出6.7.13也不证明永远不支持，只说明本轮没有取得对应 ABI 的验证依据。

SimNow 官方下载/产品入口仍未取得完整内容，HTTP202脚本探测页不算SDK目录。后续直接获取 [TTS供方当前环境页](http://openctp.cn/Trading.html)及[下载页](http://openctp.cn/TTS-CTPAPI.html)已成功：当前7x24前置为域名地址，SDK列表到6.7.11，与旧仓库IP信息有差异。以[准备记录](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/environment-preparation.md)的页面哈希和日期限定这些观察，不将其当作实际连接成功。

## 与 ctp2rs 的版本策略

当前构建自 2026-12-19 锁定 ctp2rs 0.2.0 (`c116be6813aded017e155e36daf77d3dda84b33a`)。该版保留 6.7.13、加入可选 6.7.16，并移除 6.7.11；OpenCTP feature 改用 6.7.2。`test_data/local/sdk/tts/6.7.2` 内的上游库不是供应方核实的 TTS SDK，因此当前仅有版本探测和离线构建证据，不得连接 TTS 前置或将旧 6.7.11 在线结果移作新 binding 验收。

当前独立配置是 SimNow 原厂 6.7.13 和 OpenCTP binding 6.7.2，见[配置基线](../../config/test-environments/README.md)。后者来自 ctp2rs 0.2.0 随附的标准 Linux SDK，非已验证 TTS 分发包。两组均不代表完整 ABI 或前置接受版本已通过。

每个环境单独登记 **binding commit + feature + 头文件包 + MD库 + Trader库 + 平台 ABI**。运行库必须与所编译接口布局/签名匹配，不能把 LocalCTP/TTS 旧库直接塞进6.7.13构建产物。

当前原厂构建采用6.7.13；OpenCTP 构建使用 6.7.2 feature。两者独立构建与独立进程，只复用适配器上层语义与用例；历史 TTS 6.7.11 实测结果仅适用于旧 binding 及其对应库，不能外推到 6.7.2。LocalCTP不改变主线版本选择，也不得在同一构建中同时启用多个SDK版本feature。

LocalCTP 的 Python 生成器只在本地模拟器构建时使用。Rust 探针和 Nautilus 节点均无需 Python runtime。

MD 与 Trader 库各自记录供应方，不能仅凭文件同名判断来源。尤其不得用 TTS Trader + 未标来源的其他 MD 库所得结果，声称全链路已在上期技术 SDK 下通过。

## 环境与验收项分配

| 验证任务 | 优先环境 | 必须保留的补验 |
|---|---|---|
| G0 独立编译、G1 节点/事件链路 | 本仓库 mock + Core | 不依赖模拟账号，不计为 SDK 联调 |
| S01/S02 双向及今昨仓投影 | fixtures + Core；LocalCTP 可辅助 | SimNow 实收查询行及真实交易日快照；必要时经纪商测试环境 |
| 平今/平昨、冻结、手续费/保证金 | TTS直连为主，fixtures及规则补充 | 最后核对SimNow及各市场/经纪商的权威口径；TTS通过不能单独关闭原厂GAP-FEE/MARGIN |
| 日常下单/撤单/查询在线链路 | TTS 7x24主要测试 | 最终在原厂SDK下重复关键流程，核对不同供方回报差异 |
| 重复/乱序/丢失/未知发送结果 | fixtures，受控 transport 故障注入 | SimNow/经纪商环境中实际断连与重启；本地 Release/重建不等于网络断线 |
| 登录认证、SDK关闭和原生线程 | 匹配 SimNow 的上期技术 SDK | TTS 的兼容接口及 LocalCTP 直接成功不能替代；必要时经纪商认证测试 |
| 夜盘、日切、结算与恢复 | 先测TTS自身结算/恢复，fixtures补时段边界 | 最后在具备相应服务的SimNow验证原厂行为；7x24历史循环行情不算实际跨日结算 |
| Bar 边界与回测/实时一致性 | 固定行情 fixture + Core；LocalCTP 可辅助 | SimNow 实收时间字段；聚合正确性仍须独立预期，不以模拟器结果为唯一真值 |
| 市价保护、组合、期权等扩展 | 先 fixtures/模型实验，再选实际提供业务的前置 | 逐项核实服务端已支持，未提供业务记为环境覆盖缺口，不归咎于 Nautilus |

SimNow 未覆盖或不能稳定复现的必需项，最终要用有明确版本和能力的经纪商 CTP 仿真/测试环境或其他权威证据补齐。是否需要真实交易验证按剩余问题决定，不能把上线真实账户当作环境选择阶段的默认动作。

## 启用前的具体门槛

环境角色可以先定，某个环境的运行基线必须完成下表才可标记“就绪”：

| 项目 | SimNow | TTS | LocalCTP |
|---|---|---|---|
| 地址/子环境/服务时段/交易日/结算 | 官方或账户提供方当期信息，OPEN | 供方当期信息，OPEN | 固定输入时间、运行模式、结算配置与日历限制，OPEN |
| 账号及认证 | 独立测试账号，AppID/AuthCode/模式依前置确认，OPEN | 独立模拟账号，按该前置要求配置，OPEN | 独立测试身份；不能将本地认证成功计为真实认证通过 |
| SDK/ABI/库校验值 | 上期技术包与环境匹配，OPEN | TTS 对应版本包及库校验，OPEN | 对应版本二进制或已验证构建，当前6.7.13尚无依据 |
| 数据与状态隔离 | account/client 的 flow 目录、订单引用及持久状态隔离 | 独立目录与状态；与 SimNow 不共用恢复记录 | 每用例独立工作目录和数据库副本；回测清库不用于持久恢复证明 |
| 首轮探测 | 版本、登录、合约/账户查询、订阅及已授权模拟下单/撤单 | 同左，并标记 MD/Trader 各自来源 | 版本、初始化、固定行情输入、已知订单、查询及重复回放 |

首轮为 Linux x86_64，统一 Asia/Shanghai 记录用户可见时间，原始时间字段照录。采集 library hash、GetApiVersion、启动配置（脱敏）、回调和最终快照。没有 credentials 或前置不可用时只记录环境未就绪，不将其标为 Nautilus 不兼容。

以下执行顺序记录的是 2026-11 的研究计划，已被 ctp2rs 0.2.0 版本变更取代，不是当前 TTS 测试指引。

## 执行顺序（历史计划）

1. 当时计划先完成TTS6.7.11的ctp2rs构建、连接及凭据注入；此 binding 已由上游移除。
2. 最小TTS客户端完成登录、合约/账户/持仓查询、订阅行情，接入真实Nautilus公共路径；同时完成G0基础构建验证。
3. 主要订单、成交、冻结、双向持仓与恢复测试在TTS进行，难以稳定复现的异常用同一适配器的固定回报/故障注入补齐。
4. 需要加速可控行情测试且 ABI 可满足时再启用 LocalCTP；确定性和恢复能力本身也要测试。
5. TTS主要场景通过后，在SimNow复验原厂SDK、认证、回报和关键业务差异；再决定经纪商仿真补验范围，给出限定环境/版本的最终结论。

当前已验证TTS 7×24的ctp2rs构建、双前置连通、登录、只读查询及首条回放行情。后续需要非空业务样本和Nautilus Engine消费验证。[连接](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/tts-connect.md) · [只读采集](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/tts-read-only.md)
