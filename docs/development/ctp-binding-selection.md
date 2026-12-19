# CTP Rust binding 选型审查

## 当前依赖基线（2026-12-19）

当前工程锁定 ctp2rs `0.2.0` / `c116be6813aded017e155e36daf77d3dda84b33a`。该版保留原厂 CTP `ctp_v6_7_13`，新增可选 `ctp_v6_7_16`，并移除 `ctp_v6_7_11`；OpenCTP 构建因此改用上游支持的 `openctp` + `ctp_v6_7_2`。此前基于 `0.1.11` 和 TTS `6.7.11` 的连接、查询及回放记录仍是其原版本的历史证据，不能推定新绑定与运行库 ABI 兼容。本机 6.7.2 库取自 ctp2rs 上游内置 Linux SDK，版本探测和离线构建通过，但不是供应方核实的 TTS 包，也没有前置连接证据。

日期：2026-11-11。结论：优先采用 `ctp2rs` 进行兼容性验证。后续已在独立工具中编译固定版本并连接TTS的MD/Trader前置，见[TTS-CONNECT-001](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/tts-connect.md)；根工程依赖不变。以下比较保留源码审查依据，连接通过不代表完整业务或内存安全验收通过。

## 审查基线

| 对象 | 本次核查版本 | 原始资料 |
|---|---|---|
| ctp2rs 开发版本 | commit `2bad971d48d30ee5923f75e82f39dd58b8fe0af9`，manifest `0.1.11-alpha1` | [manifest](https://github.com/pseudocodes/ctp2rs/blob/2bad971d48d30ee5923f75e82f39dd58b8fe0af9/ctp-dyn/Cargo.toml)、[build.rs](https://github.com/pseudocodes/ctp2rs/blob/2bad971d48d30ee5923f75e82f39dd58b8fe0af9/ctp-dyn/build.rs) |
| ctp2rs 已发布样本 | docs.rs `0.1.9`；本轮未取得 crate 压缩包及 checksum，不声称这是最新版本 | [发布源码目录](https://docs.rs/crate/ctp2rs/0.1.9/source/)、[构建脚本](https://docs.rs/crate/ctp2rs/0.1.9/source/build.rs) |
| rn7s2/ctp-rs | commit `1748959c1f215cc127953dd60164c6acf606bc2f`，manifest `0.4.0+ctp.6.7.13.darwin.6.7.7` | [manifest](https://github.com/rn7s2/ctp-rs/blob/1748959c1f215cc127953dd60164c6acf606bc2f/Cargo.toml)、[构建脚本](https://github.com/rn7s2/ctp-rs/blob/1748959c1f215cc127953dd60164c6acf606bc2f/build.rs)、[Rust 接口](https://github.com/rn7s2/ctp-rs/blob/1748959c1f215cc127953dd60164c6acf606bc2f/src/lib.rs) |
| WiSaGaN/ctp-rs | 历史候选，仅仓库说明审查 | [仓库](https://github.com/WiSaGaN/ctp-rs)显示已于 2020-09-04 归档；不作为当前首选 |

通过 GitHub 连接器读取源码并将关键 manifest/build/生成器重新按不可变 commit 获取，内容与初次分支读取一致。未复制上游实现至本仓库，未执行其构建脚本。本次终端直接下载 crate 受网络权限限制，使用连接器和 docs.rs 完成可访问资料的审查。

## 与本项目需求的对比

| 维度 | ctp2rs（上述 commit） | rn7s2/ctp-rs（上述 commit） | 对本项目的影响 |
|---|---|---|---|
| 封装方式 | libloading 加载指定库；bindgen 与生成器构建原生结构/虚表 API/SPI | cxx/cxx-build 与 C++ wrapper；Rust 结构及 channel 事件 | 首轮需要观察真实字段与回调，原生层较薄有利于定位语义在哪一层改变 |
| SDK 基线 | feature 选版本，也支持 CTP_API_INCLUDE_DIR；默认 v1alpha1 + ctp_v6_7_13 | build.rs 下载指定 SDK bundle；Linux/Windows 6.7.13，macOS bundle 6.7.7 | ctp2rs 更便于控制头文件/库对；两者都必须验证实际 ABI，不能混库 |
| 字段表达 | SDK 结构直接生成，保留原始字符数组等类型 | 许多字符数组转 String，字符标志转 u8，部分内容转 Vec<u8> | ctp-rs 更方便使用；若做字节级回放/精确身份校验，转换层需额外验证 |
| 空回报 | 默认生成 SPI 使用 Option<&Field> | Field 携带 is_null，消息为拥有所有权的 Box<Field> | 两者都有空值表达路径；必须验证 null 与空字段、不含记录的查询结束不会混淆 |
| 回调交付 | SPI trait 回调，默认参数借用；本项目自行复制入队 | 内置 std::sync::mpsc 消息，回调发送结果用 .ok() 忽略 | ctp2rs 可自定队列与错误处理；ctp-rs 需关注收端关闭及积压，不能靠内置 channel 宣称可靠 |
| 生命周期 | builder 持有 Library；有 release/Drop；生成 API 标有 unsafe Send/Sync | API/SPI 通过桥接层创建；也有 unsafe Send/Sync | 两者均须验证关闭、在途回调、重复释放及并发调用；trait 标记不证明 SDK 线程安全 |
| 构建条件 | libclang、头文件和 Rust 生成依赖；运行库另行配置 | C++20 桥接编译，首次构建用系统工具下载和解压 SDK | 都有额外构建条件。动态加载不等于编译时无需 SDK 头文件，也不等于无需 libclang |
| 版本隔离 | 多版本 feature 同开只告警并按分支选用；存在 fallback | 审查到固定 bundle 路径和自定义平台处理 | ctp2rs 需要本仓库主动禁止多 SDK feature 合并；ctp-rs 的指定 SDK 替换能力须另验证 |
| 支持结论 | TTS6.7.11构建/双前置连接通过；登录及业务未验 | 未运行 | 不根据 README 的 safe/全平台等描述判定支持或可靠性 |

对比依据还包括 ctp2rs 的 [生成器](https://github.com/pseudocodes/ctp2rs/blob/2bad971d48d30ee5923f75e82f39dd58b8fe0af9/ctp-dyn/codegen/generator.rs)、[参数配置](https://github.com/pseudocodes/ctp2rs/blob/2bad971d48d30ee5923f75e82f39dd58b8fe0af9/ctp-dyn/codegen/parser.rs)、[builder/Drop](https://github.com/pseudocodes/ctp2rs/blob/2bad971d48d30ee5923f75e82f39dd58b8fe0af9/ctp-dyn/src/v1alpha1/builder.rs)、[编码辅助](https://github.com/pseudocodes/ctp2rs/blob/2bad971d48d30ee5923f75e82f39dd58b8fe0af9/ctp-dyn/src/ffi.rs)。观察的是源码行为，不是动态试验结果。

`rn7s2/ctp-rs` 是值得保留的替代方案，若后续更重视开箱即用的拥有型消息，可对同一需求矩阵做小规模验证。目前没有证据表明它在本项目的语义保真、版本控制及恢复需求上整体优于 ctp2rs。历史 WiSaGaN 方案不优先；自建 FFI 也暂不优先，因为会增加绑定生成、ABI 和所有权维护工作，且不能解决 Nautilus 模型自身的语义缺口。

## 版本选择及 ABI 限制

本次读取的已发布样本 0.1.9 与开发 manifest 不同：前者默认 SDK feature 是 ctp_v6_7_2；后者默认是 ctp_v6_7_13，且开发版另有 v1alpha2。不能从 master README 推导 0.1.9 的行为，也不能把 0.1.9 的配置直接用于开发分支。

后续源码分析先锁定上述 git commit、v1alpha1、ctp_v6_7_13 和 Linux x86_64 头文件；这是研究基线，实际前置 SDK 仍须确认。引入依赖时优先显式关闭默认 features，只启用一个 API 层和一个 SDK 版本。是否选已发布版或该 commit，要结合缺陷修复、真实 SDK 版本及构建试验裁定，不在文档阶段擅自升级项目依赖。

加载任意路径的动态库不代表跨版本 ABI 安全。特别是 create 参数、虚表顺序、结构长度、生产/评测模式必须匹配。该 commit 的 union 模式 builder 默认 production_mode=true；模拟环境必须显式指定并核对实际模式，不能继承默认值后猜测连接失败原因。API version 字符串只是校验之一，不能代替包校验值和布局验证。

## 选用 ctp2rs 后必须补做的检查

1. 对齐官方 SDK 包、镜像头文件及运行库：记录原始字节 SHA-256、编译目标、GetApiVersion、结构 size/alignment/offset 与虚表签名。当前仅确认仓库副本，尚未校验官方原包。
2. 构建和生成覆盖：统计需要的 API/SPI/结构是否全部生成；核对 libclang、Cargo feature 合并和默认 fallback，不静默选择其他版本。
3. 回调复制：Option<&Field> 只在回调内有效；入队前复制字段及 request_id/is_last/错误信息、接收时刻与会话代次，禁止跨线程保存借用/裸指针。
4. 线程边界：SDK 回调只做捕获和入队；Nautilus client 的 Rc/RefCell 与 Engine 状态留在所属执行线程，不能因为 binding 声明 Send/Sync 就跨线程调用 Core。
5. 关闭及异常：测试在途回调、显式 release 后 Drop、SPI 对象归属及库卸载。生成的 extern C 回调没有自动包住用户 panic，需要本项目定义不跨 FFI 展开的处理。
6. 队列及保真：请求返回值、OnRsp/OnErrRtn/OnRtn 各通道分别记录；交易事件不得静默丢失，队列满或消费者失败时进入明确恢复状态。
7. 编码及输入：ffi 的复制辅助存在截断行为；身份和指令字段由适配器先校验长度/编码，不能依赖截断得到“合法”报单。

以上均为待验收要求，不表示已证实存在可触发的运行缺陷。用例来源与模型缺口见 [CTP 需求依据与映射](https://github.com/ligl/nautilus_ctp/blob/980b0d1bb0b763574bde515dd5306ec04fd01831/docs/ctp-requirements-map.md)。

测试环境的库版本必须单独核对，见[环境选择](test-environments.md)。尤其本次 LocalCTP 源码目录最高列到6.7.8、默认库6.5.1，不能当作当前6.7.13研究构建的可直接替换库；TTS 同样必须取得对应 ABI 包，而不能因文件同名直接加载。
