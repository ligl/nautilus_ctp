# 合约定义：CTP InstrumentProvider

[CtpInstrumentProvider](../../src/provider.rs) 实现 Nautilus 的 `InstrumentProvider`，为六所受支持的普通期货加载 `FuturesContract`。不提供期权、组合合约或非空过滤器。构造只校验单一 Trader 地址和正超时；第一次加载才进入独立的临时只读 Trader 查询会话。Provider 不拥有行情订阅、执行账户或长期连接，不订阅执行会话的私有/公共主题。

## 精确加载与全量发现

| 请求 | 成功条件 | 对上次结果的影响 |
|---|---|---|
| `load` / `load_ids` | 请求 ID 合法且不重复，逐项取得完整匹配的定义；空列表不发查询 | 整批通过后写入 `InstrumentStore`，不据此标为全量初始化 |
| `load_all` | 查询正常结束，受支持合约集合非空，身份唯一，定义均可转换 | 整批通过后替换为已初始化的完整快照 |

查询超时、取消、失败或结果冲突不导致部分提交。Native 资源由独立槽位管理；旧会话释放未经确认时不能将该槽位当作空闲。临时连接不是 Nautilus 执行客户端的登录或报单授权。

## 身份、单位与对外发布

- 同一合约在 Live、Replay、Backtest 中使用 `<NormalizedContract>-<ExchangeMIC>.CTP`。Nautilus venue 为 `CTP`；真实交易所取经验证的 MIC 和原生 ExchangeID，`RawSymbol` 保留原文，不能用 venue 猜交易所。转换与定义校验见[合约解析](../../src/common/parse.rs)。
- 原生限价和市价单数量上下限作为信息存于 `FuturesContract.info.ctp_order_quantity_limits`；缺失不填零。不将某类委托的约束提升成对所有开平和订单类型通用的 `min_quantity`/`max_quantity`；已有宿主定义不得无声覆盖。
- Provider 持有加载结果，不写宿主 Cache。[DataClient](../../src/data.rs) 在冷路径优先使用有效的已有定义，只对缺项查询；异步返回后重查宿主事实，同一市场定义不重复发布，冲突拒绝。经标准行情事件交给 Core，不在行情热路径查询。

[官方 CTP 离线验证入口](../testing/README.md)。[原 I1–I4 研究和旧环境实测](https://github.com/ligl/nautilus_ctp/blob/bc473eeaeefeaa74f0244020a194b413362616c0/docs/design/ctp-instrument-provider-design.md)仅对应记录中的 revision、SDK 和账户。
