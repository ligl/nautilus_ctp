# CTP 业务依据与适用范围

核查日期：2026-11-11（Asia/Shanghai）。这里只记录资料审查，没有 SDK 或 Nautilus 运行结果。

## 来源登记

| ID | 来源、版本与定位 | 取得情况及限制 |
|---|---|---|
| S-HIST | [上期技术《CTP 客户端开发指南》](https://www.eastmoneyfutures.com/software/9809db08-c8cb-4cc4-b631-8a16f0c2dfb9/0f757a06-10a5-48c2-817e-362b42202b51/f3ec4355-a448-45d7-bd51-3124d046092a/CTPcdg_ch.pdf)，封面更新日期 2015-10-16、版本3.1；§2.2.3、§4.4、§4.6、§4.7.2 | 作者为上海期货信息技术有限公司，托管于东方财富期货；取得45页原始 PDF。属于历史原作者资料，不是当前 SDK 的官方发布包 |
| S-SHFE-RULE | [上海期货交易所交易管理办法](https://www.shfe.com.cn/regulation/exchangerules/otherrules/202609/t20260914_833388.html)，2026-09-14 发布并实施；第32、35、52条 | 交易所官网原文；证明该版本指令类别及属性，不能单凭规则证明某经纪商前置已支持 |
| S-SHFE-ORDERS | 官网[交易指令业务指引](https://www.shfe.com.cn/services/trading/tas/)链接的[交易指令问答 DOCX](https://www.shfe.com.cn/services/trading/tas/202606/W020261030554763129076.docx)；“市价指令相关问题”及“套利交易指令的开平标识” | 已下载 DOCX、解析 word/document.xml；文件名含20261030但未据此推断法律生效日。资料内容与实际产品上线/前置版本须分别核对 |
| H-* | ctp2rs 锁定 commit 中的6.7.13头文件副本 | 已登记于[需求映射](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/ctp-requirements-map.md)；仍未与官方 SDK 原包校验 |
| N-BALANCE | [Nautilus AccountBalance](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/types/balance.rs) | 本机锁定源码只读复核；同币种及 total=locked+free 约束，不等于 CTP 字段同义 |
| N-FILLREPORT | [Nautilus FillReport](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/reports/fill.rs) | commission 为必填 Money；没有运行恢复测试 |
| N-ORDERFILLED | [Nautilus OrderFilled](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/model/src/events/order/filled.rs) | commission 可为 None；仅证明事件结构可表达，不证明全链路保真 |

下载的原始资料仅保存在本机 `/tmp/nautilus-ctp-research/`，不随仓库提交；可通过上述 URL 重新获取并比对。对应 SHA-256 为：

```text
CTPcdg_ch.pdf       3372664ce55e8ef77ae60733d64d43249fcd4eb4264bf08471db0f4e8a24154a
shfe-orders.docx    24e1d7e41d0b74952f2d77a9da2c071c9d37c70e8890d2e7a36737fe2035da12
```

本轮重新尝试 SimNow 下载入口：浏览器工具超时，直接 HTTP 请求仅返回209字节、没有下载链接的页面；不能将请求成功视为取得 SDK。上期技术旧下载入口出现 TLS EOF。官方包版本、校验值及 ABI 一致性仍为 OPEN。

## 可用于提出验收要求的事实

| ID | 来源事实的摘要 | 本项目的推论或验收要求（不是原文保证） |
|---|---|---|
| E01 | S-HIST §4.4 将 YdPosition 描述为昨收盘存量，Position 为现持仓，并以汇总差值计算当前昨仓 | 加入“昨仓已被平掉一部分”的反例；旧快照字段不充当当前可平量；现代各市场聚合规则另核实 |
| E02 | S-HIST §2.2.3 说明查询可分多次回调，并由请求号及结束标志关联 | request_id、空数据、错误和终止独立建模；结束不自动等于成功或原子快照 |
| E03 | S-HIST §4.7.2 描述会话引用、柜台本地引用、交易所引用三阶段身份 | 发送前后的关联都要保存；缺 OrderSysID 时不能丢单；跨日/多账户唯一范围另验 |
| E04 | S-HIST §4.6 区分订单变化与成交通知，建议以成交通知判断实际成交 | 状态已成交但无 Trade 时不得凭状态捏造成交；真实顺序及重放单独验证 |
| E05 | S-SHFE-RULE 第32条列出市价、套利及 FOK/FAK 等指令属性 | “不支持市价”只能是适配器/前置能力限制，不能作为交易所通用事实 |
| E06 | S-SHFE-ORDERS 的市价问答要求保护价格，并区分剩余量撤销和转限价 | 必须保留保护价与剩余量处理策略，不能直接把普通 Nautilus MarketOrder 等同于目标市价单 |
| E07 | S-SHFE-ORDERS 的套利开平问答允许两腿分别选择开平 | 单个 ctp.offset tag 只适用于首轮单腿实验；组合业务需要新的契约及回报/恢复验证 |

以上资料没有消除所有未知项。尤其不能将2015年的市场列表、接口签名、平仓顺序、查询限速或组合编码规则当作2026年实施基线。规则有定义、产品已上线、SDK可表达、经纪商允许、Nautilus可承载是五个独立检查项。

## 相互冲突或不足的资料如何处理

历史指南对组合开平填法的说明不能覆盖当前交易所两腿独立开平需求；保留冲突，不依历史说明把后续腿字段全部忽略。最新规则规定的指令类别也不能反推 ctp2rs 已正确生成所有对应接口和字段。

对每个市场/产品应建立独立规则 profile，含版本、生效区间、合法指令组合、持仓行分组、冻结及日切规则。当前只批准“历史指南示例语义”和“交易所指令文档语义”作为文档算例的来源，尚无用于真实报单的完整市场 profile。

具体字段投影与尚待解决的 Core 缺口见[语义映射规格](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/ctp-semantic-contracts.md)。算例是独立设计的非真实回报，不能标成官方样例或实际行情。
