# D02：CTP 能力与规则目录

状态：调查目录 v0；所有兼容性结论均为尚未验证。范围未最终冻结。

现已补充 [CTP 需求依据与映射](ctp-requirements-map.md)，从版本化头文件副本提取结构性事实，关联 R01–R12；市场规则和真实行为仍待补证。binding 优先选择 ctp2rs，依据及替代方案见 [选型审查](ctp-binding-selection.md)。

本目录列的是需要调查的业务，不宣称所有 CTP SDK、交易所、经纪商或合约都提供这些能力。SDK 无该接口、市场不允许和 Nautilus 无法映射是不同结论，必须分别记录依据。

## 范围和处理约定

- REQUIRED-EXPERIMENT：当前关键实验必需。
- INVESTIGATE：仍在完整支持调查范围，需资料及实验决定最终必需性，不能当作已排除。
- 每个实际市场子项都需记录 SDK/规则来源、适用产品、有效日期、Nautilus 表达路径和用例；目录中的拒绝策略是验证要求，不代表已实现。

| ID | 业务 | 当前范围 | 必须裁定的问题 | 能力/阶段 |
|---|---|---|---|---|
| C01 | 认证、MD/Trader 登录、结算初始化、退出 | INVESTIGATE | 前置要求、可交易门槛及独立连接状态 | V09/V13；G2/G3 |
| C02 | 合约查询、身份、精度、乘数、到期、动态参数 | REQUIRED-EXPERIMENT（模拟合约） | 标识唯一性，缺失/不支持产品是否明确拒绝 | V03；G1/G2 |
| C03 | 行情订阅/退订、快照及可用深度 | REQUIRED-EXPERIMENT（Quote） | 实际层级及丢失语义；不将快照声明成逐笔或全深度 | V02/V04；G1/G3 |
| C04 | 时间、交易日、量差、K 线及历史/实时衔接 | REQUIRED-EXPERIMENT（外部 Bar） | 内置适用范围；历史来源另定，不假定 SDK 提供历史 K 线 | V05；G1/G2 |
| C05 | 期货限价提交、拒绝、部分成交、撤单 | REQUIRED-EXPERIMENT | 一 Nautilus 订单对应一 CTP 订单及完整生命周期 | V07；G1–G3 |
| C06 | Open/Close/CloseToday/CloseYesterday | REQUIRED-EXPERIMENT | 显式意图、交易所映射、今昨拆分在提交前编排 | V06；G1/G2 |
| C07 | 多空、今昨、冻结及日切 | REQUIRED-EXPERIMENT | 多维账本、稳定身份、保证不重复暴露持仓 | V06/V08；G1/G2 |
| C08 | 订单/成交/持仓查询及恢复 | REQUIRED-EXPERIMENT | 有限历史、增量回报交错、未知订单、外部手工订单 | V08/V09；G1–G3 |
| C09 | 资金、手续费、保证金、盈亏和结算 | REQUIRED-EXPERIMENT（固定账户快照） | 权威字段与 Core 风控/Portfolio 的消费差异 | V10；G1/G2/G3 |
| C10 | 市价及其他报价方式、TIF/IOC/FOK 等组合 | INVESTIGATE | 按市场核对支持组合；不支持必须拒绝，不能静默降为限价/GTC | V07/V12；G2/G3 |
| C11 | 改单、cancel-replace、批量/算法/条件命令 | INVESTIGATE | 原生/本地合成边界、新旧订单身份及断线语义 | V07/V12；G2/G3 |
| C12 | 投机/套保等交易属性和持仓分类 | INVESTIGATE | 指令及查询粒度是否要求扩充账本键；不丢失分类 | V06/V12；G2/G3 |
| C13 | 期权合约及买卖开平、到期 | INVESTIGATE | instrument 模型、权利金/保证金、持仓及到期路径 | V03/V10/V12；G2/G3 |
| C14 | 行权/放弃、相关特殊指令与回报 | INVESTIGATE | 以 SDK 清点为准，公共命令/事件是否表达或需外部编排 | V12；G2/G3 |
| C15 | 组合/套利、分腿回报及组合持仓 | INVESTIGATE | 单指令和各腿关系、费用/保证金及恢复一致性 | V12；G2/G3 |
| C16 | 同账户多策略及外部手工交易 | INVESTIGATE | 策略归属、虚拟持仓与账户权威仓位的区别 | V11；G2/G3 |
| C17 | 多账户/多前置/多 venue 路由 | INVESTIGATE | 同进程是否可隔离；若需一账户一节点只能判有条件支持 | V11；G2/G3 |
| C18 | SDK 其他业务、特殊回报与错误码 | INVESTIGATE | O01 确定后逐接口清点，不以本表替代 SDK 完整目录 | V12/V13；G2/G3 |
| C19 | FFI、线程、限流、背压、持续运行 | INVESTIGATE | 安全所有权及数据完整性，无法保真时停止开放交易 | V13；G3/G4 |

## 每个市场子项的规则记录

后续按 `Cxx / exchange / product / SDK version` 建立子项，字段如下：

| 字段 | 必填内容 |
|---|---|
| 能力存在性 | SDK 接口/结构、交易所规则及前置实际可用性，三者分别核对 |
| 命令合法组合 | side、offset、hedge、price type、TIF、volume condition 的合法组合；非法组合的可观测拒绝 |
| 日期与来源 | 官方文档链接、版本、有效日期、获取时间；旧规则保留版本边界 |
| 模型映射 | 原生、公开配置、适配器、外部编排或无解；丢失字段及影响 |
| 验证与结论 | 用例 ID、必要证据层级、运行记录、范围限制 |

当前未查阅具体版本 SDK 与最新市场规则，故本文件不指定“某交易所必须用某 Offset”的实施规则。先完成 O01/O03/O07，再冻结相关映射。
