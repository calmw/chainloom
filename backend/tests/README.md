# 同步回归测试

推送前用仓库根目录的 `./deploy/pre-push.sh`（无参数，自动拉起测试库）。按场景复查用 `./deploy/check.sh --help`。

使用空的 PostgreSQL 17 测试库，设置 DATABASE_URL，进入 backend/ 运行：

```sh
cargo build --locked -p chainloom
target/debug/chainloom migrate
python3 tests/sync.py
```

分页游标、当前余额投影与地址统计可用 `tests/review_fixes.sql` 在已迁移库上复查（`sync.py` 结束时会自动执行）。另可用 `tests/freshness.sql` 检查数据新鲜度。脚本拒绝已有 chain_state 的数据库。对应迁移为 `0005_review_fixes.sql` 及 `0007`/`0009` 中余额与 outbox 调整。模拟节点只监听本机随机端口，API 监听 127.0.0.1:39191。可提供 READ_DATABASE_URL、INDEX_DATABASE_URL、WORKER_DATABASE_URL 分别进行最小权限测试，未提供时使用测试库连接。预期出现 1 号块暂时不可用和第二个写入进程拒绝启动的日志。

验证整块回执、JSON-RPC 批次和单笔降级，缺块重试、删除缺口记录后的自动修复、重启首抓、停机时 API 独立、三块分叉切换和交易重新打包。模拟样本仅验证索引路径，不代表真实节点吞吐。

## 浏览器接口与实时推送

sync.py 同时运行 explorer.py，验证 v2 查询、账户隔离、API 密钥撤销、市场记录、ERC-4337 事件白名单、提款、NFT、叔块、GraphQL、导出，以及合约验证配置（含 sourcify/vyper/stylus/proxy 选项与 languages）。脚本直接写入测试表，DATABASE_URL 需要为一次性测试库所有者。

使用另一个已迁移的空库，安装 Anvil、Node 22 或更新版本以及原生 solc，导出 SOLC_PATH 后运行以下命令。

```sh
TEST_CHANNELS=true python3 tests/local_evm.py
```

测试会在独立端口拉起临时节点，创建并验证合约、调用 verifier `record-match`（等同 Sourcify/Stylus/代理入库路径）、经 API v2 提交 `flattened-code`，并检查频道加入、心跳、实际出块和离开。进程退出时数据库保留，可用于下一步。

在 8080 启动连接该数据库的 API。在根目录按 README 启动 Next.js 开发服务器。安装本机 Chrome 后进入 frontend/，运行 node ../backend/tests/frontend.cjs。该脚本使用前端锁定的 Playwright，检查八个页面、REST 响应及频道应答。
