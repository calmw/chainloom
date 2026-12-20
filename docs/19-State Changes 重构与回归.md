# State Changes 重构与回归

> 本文记录旧版预计算的回归。0029 起请使用[按需计算与 Moka 缓存](21-State%20Changes%20性能实测.md)。
2026-12-20 使用 [上次实测的合约与交易](18-本地链实测与回归用例.md)，链 ID 100000。迁移与补算均在 PostgreSQL 17 独立副本完成，未更新业务库或正在运行的前端。

## 计算与读取

参考官方 Blockscout 的 `apps/explorer/lib/explorer/chain/transaction/state_change.ex` 对交易顺序、手续费及不同代币标准的处理。Chainloom 在写入阶段按块计算，避免每次打开详情都重放前序交易。

- [迁移 25](../backend/migrations/0025_state_changes.sql) 按块哈希、交易位置、账户、合约及资产 ID 聚合。块内按位置计算后续净变化之和。交易后余额等于同哈希块末快照减去后续净变化，交易前余额再减本笔变化。ERC-721 使用账户持有数量，ERC-1155 按 ID 拆分。使用 PostgreSQL numeric 与 Rust U256，过滤零地址铸销对手方和零净额。
- Indexer 导入时生成投影。Worker 完成内部调用追踪后重算，忽略回滚调用及其子树。可选 prestateTracer 按交易哈希与顺序校验原生币差异。同块写入串行化，迟到的普通追踪不会覆盖精确值。查询通过 canonical_transactions 隔离旧分支。
- [状态查询](../backend/crates/api/src/sql/state_changes.sql) 先分页，再批量关联快照与代币。一次 SQL，无在线 RPC。未完成投影返回 503，缺少可信快照时余额为空。高级筛选分别截取两路候选键，合并分页后生成 JSON，并排除失败的价值转移。
- 失败交易优先读取根调用 revertReason，支持 Error(string) 和 Panic(uint256)，未解码错误保留原始数据。新增 NFT 名称及符号补取任务。

## 启用与限制

先备份，评估建索引、历史任务及 WAL 空间。低峰执行迁移并重跑 deploy/grants.sql，再启动对应版本的服务。迁移为历史非空块及 NFT 合约排队。大库应先在副本评估扫描和写锁耗时。检查 jobs 中 state_changes 和 nft_metadata 的状态，并检查 state_change_blocks 按 exact_coin 分组的数量。

本次精确模式要求 Indexer 和 Worker 同时设置 INDEX_STATE_DIFFS=true，默认关闭。Worker 使用支持 debug_traceBlockByHash 的归档节点，本机 Docker 可设置 WORKER_RPC_URL=http://host.docker.internal:8575。Indexer 同时开启 INDEX_TRACES、INDEX_NATIVE_BALANCES、INDEX_TOKEN_BALANCES、INDEX_ERC20_METADATA、INDEX_NFT_URI。先设置再启动回填，事后开启需要重新排队已完成的降级任务。迁移不自动补齐所有历史余额。

节点不支持追踪或超时时使用回执、内部调用和标准手续费模型。特殊链的系统奖励、非标准费用及缺失的内部调用会影响结果。代币算法依赖完整 Transfer 事件和块末余额，不保证覆盖无事件变更的变基代币。

## 回归

在 backend 目录执行 `TEST_API=http://127.0.0.1:39453 TEST_RPC=http://127.0.0.1:8575 python3 tests/state_changes.py`。需要保留上次测试链、归档数据和对应 API。脚本只读，持有人断言假设测试代币未继续转移。

- 87 个含交易块完成精确回填。22 笔交易的状态、Gas、块高、日志数量和逐交易原生币差异全部匹配。分页与整页读取一致。
- 同块 8 笔 CLPT 从 60 → 61 逐次到 67 → 68。带金额回滚没有虚假转账。发行 2^200 和转账 2^160 保持精度。返还、自转和零额转账没有重复净额。
- NFT 名称 Chainloom Local Collectible，符号 CLNFT，双方数量分别为 3 → 2、0 → 1。失败原因返回 intentional test revert。三种代币的 6 个持有人余额与 balanceOf 一致。
- Rust 测试含空库约束共 16 项通过，Clippy 严格检查通过。分权同步、重组、验证器、统计及独立 Anvil 测试通过。双 API 频道初次超时，随后两次通过，补充第二实例就绪检查和超时诊断，初次原因未确定。

## 本机延迟

直连现有 Docker API 8080 和本机 debug API 39453，后者读取数据库副本。测第 5 笔交易及默认高级筛选，预热后每组 60 次，共 480 次，均成功。单位毫秒。

|接口|并发|原 P50|新 P50|原 P95|新 P95|
|---|---:|---:|---:|---:|---:|
|状态变化|1|12.08|2.34|18.31|5.04|
|状态变化|4|16.10|2.48|28.79|5.92|
|高级筛选|1|23.46|9.12|26.74|11.22|
|高级筛选|4|27.79|10.80|36.02|13.81|

先行每组 20 次测试中，状态变化 4 并发 P95 曾从 37.24 升至 47.92 毫秒。样本、进程环境和数据库负载存在差异，仍需在同规格大库验证尾延迟、写入吞吐及存储增长。

## 本机 Docker 部署复核

2026-12-20 在副本验证之后，另行备份本机业务库和环境配置，暂停 Indexer、Worker，执行 0025 迁移和 roles 授权。两个一次性容器均以 0 退出。重建 API、Indexer、Worker 和共享 API 网络的前端容器，保留原来的 PostgreSQL、Stats 和 Verifier。

Indexer 与 Worker 均启用 INDEX_STATE_DIFFS 并使用 host.docker.internal 的 8575 端口。核对时主链 95 个非空区块全部为 exact_coin=true。使用下列命令通过本机前端代理验证，22 笔交易均通过。

```sh
TEST_API=http://127.0.0.1:3000/node-api/proxy TEST_RPC=http://127.0.0.1:8575 python3 backend/tests/state_changes.py
```

Chrome 复测交易详情应使用 `?tab=state`。第 9 和 16 笔分别显示 60 → 61 和 67 → 68 CLPT，第 20 笔仅扣除 0.00042092 ETH，第 22 笔显示完整大额 CLWIDE。第 8 笔显示 CLNFT 持有数变化。第 6 笔点击 Show revert reason 后显示 intentional test revert。NFT 详情显示名称及符号。
