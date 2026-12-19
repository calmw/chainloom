# 同步回归测试

使用空的 PostgreSQL 17 测试库，设置 DATABASE_URL，进入 backend/ 运行：

```sh
cargo build --locked -p chainloom
target/debug/chainloom migrate
python3 tests/sync.py
```

脚本拒绝已有 chain_state 的数据库。模拟节点只监听本机随机端口，API 监听 127.0.0.1:39191。可提供 READ_DATABASE_URL、INDEX_DATABASE_URL、WORKER_DATABASE_URL 分别进行最小权限测试，未提供时使用测试库连接。预期出现 1 号块暂时不可用和第二个写入进程拒绝启动的日志。

验证整块回执、JSON-RPC 批次和单笔降级，缺块重试、删除缺口记录后的自动修复、重启首抓、停机时 API 独立、三块分叉切换和交易重新打包。模拟样本仅验证索引路径，不代表真实节点吞吐。
