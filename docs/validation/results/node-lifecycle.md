# NODE-LIFECYCLE-001：真实节点生命周期与 TTS 启动保护

日期：2026-11-11。结果：下列基础子项断言 PASS；完整 G1-01 及 CTP 业务满足性仍未通过验收。

新增[独立节点工具](../../../validation-probes/tts-node/README.md)，Nautilus revision `4fe0e3c3b60f05b31f8682f24609d5914ddd4267`，ctp2rs revision `2bad971d48d30ee5923f75e82f39dd58b8fe0af9`。使用公开工厂构造客户端并实际调用 LiveNode build/start/stop/dispose，未写入 Core Cache、修改上游或引入 Python。根工程 manifest/lockfile 不变，新工具有自己的锁文件。

## 执行及结果

工具通过 `cargo check --offline`、`cargo build --locked --offline`。原采集工具的原生代码抽取为共享库后，两项保真/输入校验测试通过，CLI重新构建并验证缺少凭据时仍在API创建前拒绝只读登录。格式检查通过。

按[运行说明](../../../validation-probes/tts-node/README.md)设置头文件、libclang及target目录后，执行：

```bash
timeout 40s target/debug/nautilus-ctp-tts-node --lifecycle target/validation/node-lifecycle.json
timeout 40s target/debug/nautilus-ctp-tts-node --tts-fronts config/test-environments/tts-7x24.example.toml
```

两条命令均退出0；这里0表示预先规定的断言通过，原生模式的节点启动本身必须返回错误。

| 子项 | 输入来源 | 预期与实际 |
|---|---|---|
| 正常启停 A | 固定生命周期行为，无SDK/账号/网络 | 工厂各创建一次，客户端各连接/断开一次，节点进入RUNNING后停止为STOPPED；PASS |
| 新对象启停 B | 完全新建节点及客户端，非复用旧对象 | 同上；PASS，不计为持久恢复证明 |
| Trader初始化失败 | 明确故障注入 | MD已连接、Trader未连接；注入点确实执行一次，start返回错误且未进入RUNNING，两个断开路径各执行一次，最终STOPPED；PASS |
| TTS前置连接后业务初始化不足 | 真实6.7.11 SDK与供方前置 | MD/Trader均收到真实front_connected，启动调用mass status时客户端返回RECOVERY_REQUIRED；Core传播错误并中止启动，两个SDK各在断开路径释放一次，最终STOPPED；PASS |

原生启动实际错误：

```text
Failed to get mass status from CTP-PROBE-TRADER: RECOVERY_REQUIRED: Trader login, account and query coverage not established
```

没有认证、登录、查询、订阅、结算确认或订单传输调用。账户 A 为本地别名，没有读取凭据。真实回调由共享库在SDK线程内复制进有界队列，Nautilus客户端在当前Core线程消费；未将Rc/RefCell送到SDK线程。

客户端显式声明retain_unresolved_submissions=true、requires_authoritative_fills=true、bulk position coverage=false；这里只验证节点可构造及错误传播，没有验证这些开关对未知报单、推断成交或持仓对账的完整效果。

脱敏事件与各子项状态保存在[机器记录](node-lifecycle.json)，原生日志、流文件及完整本地输出留在忽略的target目录。

## 结论限制及下一步

正常固定输入分支关闭了启动对账，没有有效账户、合约或策略。RUNNING只属于该配置下的基础生命周期，不能等同于CTP业务READY。原生分支保持对账开启，由适配器主动报告前置条件不足；本结果证明Core能传播该错误并清理，不表示Core自动理解CTP查询覆盖。

G1-01完整的有效账户/合约初始化、业务READY、关闭期间回调竞态和异步run事件循环未验证；更未验证G1-02–06、资金语义或未知费用。当前仍无可交易CTP适配器。

下一步将只读登录、查询完成及账户初始化接入该节点路径，先明确R02/R06/R09的真实输入与独立预期，再验证双向持仓、账户消费和恢复；TTS主测、SimNow最终复验的安排不变。
