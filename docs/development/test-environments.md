# 测试环境选择与证据分工

2026-11-11 建立环境分工，2026-11-26 更新运行状态。TTS 7×24 和 SimNow 第二套 API 测试环境均已完成双前置登录、只读查询和首条行情采集。后续关键交易和恢复场景留待 SimNow 原厂复验。[环境准备](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/environment-preparation.md) · [TTS 只读采集](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/tts-read-only.md) · [SimNow 只读采集](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/simnow-read-only.md)

## 生产交付与测试环境的边界（2026-12-06 修订）

正式期货公司 CTP 柜台是本项目唯一最终生产交付目标。SimNow 是原厂仿真验证，不是正式生产验收；TTS/LocalCTP 是测试兼容环境，不决定生产 SDK 或公共接口。目标构建契约以 [实施规范 §9.4](https://github.com/ligl/nautilus_ctp/blob/46c9e5c4a147585b48922dec8b357eb091de4722/docs/ctp-refactoring-implementation.md#94-sdk-构建诊断与独立验收) 为准：默认原厂 6.7.13 候选 SDK，OpenCTP 6.7.11 显式测试兼容构建，无 SDK 路径仅用于独立模块验证。ABI 相容时，原厂模拟/测评/正式柜台使用同一原厂构建产物，通过运行时配置决定连接，正式接入需独立核实期货公司认可的 SDK、前置、认证与适用终端信息采集要求；实盘交易须另行授权并通过业务安全门禁。当前正式柜台尚无验收证据；P1.1 实现候选已切换根 feature，待本地编译验证。

### 正式接入与交易准入（2026-12-14，静态复审）

固定 Adapter 基线 ea997f3，Core 663695d。正式柜台接入不引入第三个 SDK family，也不复制一套 Trader。环境、SDK ABI、SDK production mode、行情时钟语义、Nautilus Environment 与交易授权分别表达，不能相互推导。

| 边界 | 当前实际实现 | 生产验收要求 |
| --- | --- | --- |
| 原生连接 | SDK path、单 Trader front、可选认证、登录身份、每 handle 有效性与释放门禁 | 期货公司认可库/前置/认证及终端采集要求，真实服务时间与身份；原厂模拟不替代正式环境 |
| 账户初始化 | 原生 CNY account binding、reported AccountState；可选当代费率观测 | Core 实际消费账户报告；资金账户/投资者作用域明确。发布报告不等同 Core 已应用，费率查询不等同实际收费 |
| 标准对账 | 收集完整 MassStatus，安装 ExecutionRoutes 后将报告交给 Core；Core 随后应用报告、初始化 Portfolio、启动策略 | 保持标准 reconciliation；无 lookback，关闭全局 synthetic missing orders（参见系统集成复审 §2.1）。routes active 只证明回报交付路径，不证明 Core 已完成对账 |
| 原生命令准入 | 公共构造只读，隔离 fixture 才开放 native sends；worker 还核对代次、session validity、route health、物理约束和经济事实 | 独立明确授权、真实结算确认状态和费用/物理事实、Core 启动完成契约、命令与停机边界、双 SDK/原厂及 Release 验收全部满足后才考虑开放。当前不满足 |

源码：[SDK constructor](https://github.com/ligl/nautilus_ctp/blob/ea997f39e823e84482dd0391d0833fadbe75ea84/src/ctp_api/trader.rs#L413-L470)、[connect / MassStatus](https://github.com/ligl/nautilus_ctp/blob/ea997f39e823e84482dd0391d0833fadbe75ea84/src/execution.rs#L647-L835)、[Core startup](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/mod.rs#L535-L565)、[Core report apply](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/mod.rs#L935-L1068)。

**最小实现原则：** 不建立四状态的额外枚举/状态账本，不向 SocketState 添加虚拟连接，不把账户 Cache 存在或策略 on_start 当作每次重连均已对账的证明。连接失效沿既有 generation/NativeSessionValidity 关闭准入；活动 route 失联后由宿主显式重连与标准对账。当前公开 Execution 不执行结算确认，不擅自替用户确认结算；生产相关的 settlement status/confirmation 需要先研究正式柜台授权流程、真实状态来源与实际 SDK 契约，不能将 SimNow 实验的显式确认工具迁入自动 bootstrap。交易时段和可连接时段分别由市场日历与实际柜台约束决定；不新增定时登录器、自动报撤单或无限重试。正式部署须独立隔离账户/Cache 持久化命名空间、SDK 包与证据，凭据仅存本机，不提交密码/AuthCode/真实资金账户/原始回报。

**当前实施：** [0cd8cbd](https://github.com/ligl/nautilus_ctp/commit/0cd8cbd7c318e05d54a469745c2287ae5f4d53cb) 将现有 native_send_enabled 可变字段限制于 cfg(test)，非测试构建由私有方法恒返回 false；[5a76b18](https://github.com/ligl/nautilus_ctp/commit/5a76b182004d14d3de2fab5a3a79434f53925de1) 澄清 production_mode 文档。保留既有 fixture 权限、现有查询/回报路径及公开配置结构。不新增可配置发送开关。此次静态候选未编译，待集中双 SDK/无 SDK 及隔离命令回归，不是生产验收。M3 实际计费/跨日/结算、M4 历史覆盖、上游 clean shutdown、M5 性能及当前全量回归仍未闭合；不连接任何柜台。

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

当前 ctp2rs 研究 commit 支持显式 SDK feature，研究样本是6.7.13；这不代表所有测试环境必须或已经支持6.7.13。

当前两个独立配置是SimNow候选6.7.13与TTS6.7.11，见[配置基线](../../config/test-environments/README.md)。前者来自预先存在的本地SDK包，来源待独立核实；后者来自供方下载链接。两组均已加载并读取版本，不代表完整ABI或前置接受版本已通过。

每个环境单独登记 **binding commit + feature + 头文件包 + MD库 + Trader库 + 平台 ABI**。运行库必须与所编译接口布局/签名匹配，不能把 LocalCTP/TTS 旧库直接塞进6.7.13构建产物。

当前主要测试构建采用TTS6.7.11，对应ctp2rs的ctp_v6_7_11；最终SimNow候选构建采用6.7.13，仍需核对前置接受度。两者独立构建与独立进程，只复用适配器上层语义与用例；结果保留版本边界，不能将TTS6.7.11通过外推为原厂6.7.13通过。LocalCTP不改变主线版本选择，也不得在同一构建中同时启用多个SDK版本feature。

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

## 执行顺序

1. 先完成TTS6.7.11的ctp2rs构建、连接及凭据注入；SimNow开放窗口和配置未决不阻塞主线，不先部署LocalCTP。
2. 最小TTS客户端完成登录、合约/账户/持仓查询、订阅行情，接入真实Nautilus公共路径；同时完成G0基础构建验证。
3. 主要订单、成交、冻结、双向持仓与恢复测试在TTS进行，难以稳定复现的异常用同一适配器的固定回报/故障注入补齐。
4. 需要加速可控行情测试且 ABI 可满足时再启用 LocalCTP；确定性和恢复能力本身也要测试。
5. TTS主要场景通过后，在SimNow复验原厂SDK、认证、回报和关键业务差异；再决定经纪商仿真补验范围，给出限定环境/版本的最终结论。

当前已验证TTS 7×24的ctp2rs构建、双前置连通、登录、只读查询及首条回放行情。后续需要非空业务样本和Nautilus Engine消费验证。[连接](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/tts-connect.md) · [只读采集](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/tts-read-only.md)
