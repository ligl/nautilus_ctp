# Offline regression support

正式离线回归、Python 测试/数据比较、C++ 原生 SDK fixture 和性能对比。相关文件保持同目录，保留原有 Python 模块加载和 fixture 编译关系。默认统一入口为仓库根目录 `bash test.sh --full`；分项执行及证据边界见 [测试规范](../../docs/testing/README.md)。不要将含真实前置、真实报撤单的手动实验加入默认回归。
