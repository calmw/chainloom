# Chainloom

用 Rust、Axum、Alloy 和 SQLx 实现的单链 EVM 区块浏览器。索引器优先追到链头，同时从新到旧补齐历史。前端沿用仓库内的 Blockscout Next.js 工程。

**官方对照基线**（接口与页面行为）：[blockscout/blockscout **v12.2.0**](https://github.com/blockscout/blockscout/releases/tag/v12.2.0) @ `3326adf`、[blockscout/frontend](https://github.com/blockscout/frontend) @ `16ca2b2`、[blockscout/blockscout-rs](https://github.com/blockscout/blockscout-rs)（stats **v2.20.1**）@ `a869150`、[blockscout/swaggers](https://github.com/blockscout/swaggers)（OpenAPI **12.2.0/default**）@ `9881ea3`。本地快照路径与说明见 [文档导航 · 阅读基线](docs/文档导航.md#阅读基线官方对照仓库与版本)。

**当前可用**　首页、区块、交易、地址、代币、搜索、高级筛选和热门合约所需的 REST v2 查询，按链上位置翻页的转账与日志，Phoenix 实时推送，Stats 前端图表，本地账户登录，以及合约验证（Solidity 编译、Vyper、Sourcify 匹配、Stylus 运行时与代理实现继承，经独立 Verifier 进程）。接口为部分兼容，部署前请查阅[接口范围和已知限制](docs/15-前端联调与接口兼容.md)。升级已有数据库时执行迁移到 0037，并重新运行 deploy/grants.sql。API 在 `/metrics` 提供内网 Prometheus 指标；可叠加 `deploy/monitoring.yaml` 接 Prometheus / Grafana。

[State Changes 配置与回归](docs/21-State%20Changes%20性能实测.md) · [数据库性能与复测](docs/16-大数据量数据库与接口性能方案.md) · [Swagger 核对与补全范围](docs/17-官方接口核对与补全范围.md)

[快速部署](#local-start) · [运行配置](docs/20-运行配置.md) · [部署说明](docs/11-目录与服务部署.md) · [索引与重组](docs/08-双路同步与链重组.md) · [资产与调用解码](docs/14-代币索引与调用解码.md) · [文档导航](docs/文档导航.md)

<a id="local-start"></a>

## 本地启动

需要 Docker Compose、OpenSSL 和一个可访问的 EVM HTTP RPC。以下命令在仓库根目录执行。第一次启动时生成独立密码，已有 .env 时对照 [.env.example](.env.example) 补齐配置即可。

```sh
./deploy/init-env.sh
```

在 .env 中设置以下项。其余开关见[运行配置](docs/20-运行配置.md)。

| 配置 | 填写方式 |
| --- | --- |
| RPC_URL | 容器可访问的地址，Docker Desktop 连接宿主机可用 http://host.docker.internal:8545 |
| NETWORK_RPC_URL | 浏览器 JSON-RPC，默认 http://localhost:8080/api/eth-rpc |
| CHAIN_ID | 十进制链 ID，例如 Anvil 默认为 31337 |
| GENESIS_HASH | 高度 0 区块的完整 0x 哈希 |
| START_HEIGHT | 回填起点。0 会扫描全部历史，试用公链建议从近期高度开始 |

数据库首次初始化后绑定链身份和回填下限。重置开发链时请使用独立数据库或新 Compose 项目名，避免混入另一条链的数据。

```sh
export COMPOSE_FILE=compose.yaml:deploy/services.yaml:deploy/frontend.yaml
docker compose config --quiet
docker compose pull postgres roles
docker compose build migrate verifier frontend
docker compose up -d --no-build --pull never
docker compose ps -a
curl -fsS http://localhost:8080/index-status
curl -fsS http://localhost:8080/metrics
curl -fsS http://localhost:8080/api/v2/main-page/blocks
```

打开 [Chainloom 首页](http://localhost:3000)。migrate 与 roles 顺序退出且状态为 0 属于正常现象。停止时用 docker compose down 保留数据卷。只需后端时从 COMPOSE_FILE 去掉最后一项并从构建命令去掉 frontend。默认端口仅绑定本机。本机数据库地址、库名和各服务账号见[本机数据库账号](docs/11-目录与服务部署.md#local-db-accounts)。

## 服务与数据流

```mermaid
flowchart LR
  UI[Next.js · 3000] -->|REST v2 / Phoenix| API[API · 8080]
  API --> PG[(PostgreSQL 17)]
  RPC[EVM 节点] --> I[Indexer]
  I -->|逐块事务| PG
  PG -->|任务租约| W[Worker]
  RPC --> W
  W -->|按来源块保存快照| PG
  Stats[Stats · 8081] --> PG
  Verifier[Verifier · 8082] --> PG
  Verifier --> Solc[Solidity 编译器]
```

| 进程 | 主要职责 |
| --- | --- |
| api | 浏览器查询、实时频道、账户接口和受限合约读取 |
| indexer | 实时追头、并发补洞、分叉回退、事件与提款入库。每条链一个活动实例 |
| worker | 补全合约代码、余额、代币信息、内部调用、NFT URI 和叔块 |
| stats | 按 UTC 日统计区块、交易和 Gas，并提供前端 counters、lines 和 pages 接口 |
| verifier | 受信内网：Solidity / Vyper 编译匹配，或 `record-match` 精确运行时代码（Sourcify、Stylus、代理等路径） |

所有后端服务共用一个 Cargo Workspace，通过独立进程和数据库角色部署。索引、补全和查询均保留来源块，倒序回填不会把较旧观测当作最新值。重组时查询切换到新主链。

### 扫链代码在哪

Indexer 进程只负责调度。扫链、校验和入库拆在相邻 crate，不都写在 `backend/crates/indexer`。

| 步骤 | 代码 |
| --- | --- |
| 启动入口 | [backend/crates/chainloom/src/main.rs](backend/crates/chainloom/src/main.rs) 的 `run --mode indexer` |
| 追头、补洞、重组调度 | [backend/crates/indexer/src/service.rs](backend/crates/indexer/src/service.rs) |
| 向节点取块和回执 | [backend/crates/rpc/src/blocks.rs](backend/crates/rpc/src/blocks.rs) 的 `fetch` |
| 单块校验并写入 | [backend/crates/store/src/import.rs](backend/crates/store/src/import.rs) 的 `publish`，SQL 在 [backend/crates/store/src/sql](backend/crates/store/src/sql) |
| 余额、代码、trace、NFT | [backend/crates/enrich/src/lib.rs](backend/crates/enrich/src/lib.rs)，由 Worker 进程执行 |
| 主链切换和当前余额 | [backend/migrations](backend/migrations) 里的触发器和 `rewind_chain` |

### 选择采集范围

默认解析区块、交易、回执、日志、转账、ERC-721 归属及提款。额外 RPC 采集默认关闭。启用前先确认历史状态、追踪方法和节点容量。

| 开关 | 能力 |
| --- | --- |
| INDEX_NATIVE_BALANCES / INDEX_TOKEN_BALANCES | 采样涉及地址的原生币和代币余额 |
| MARKET_NATIVE_COIN_SOURCE / MARKET_URL / IPFS_GATEWAY | 可选行情主源、custom 报价与 IPFS 网关，默认关闭。填写方法见[行情源配置](docs/24-行情源配置.md)，需迁移至 0037 并更新角色授权 |
| INDEX_ERC20_METADATA / INDEX_NFT_URI | ERC-20 元数据、ERC-721 / 1155 URI 和内嵌 JSON |
| INDEX_TRACES | callTracer 内部调用及原始调用树 |
| INDEX_PENDING / INDEX_UNCLES | 节点待打包快照及叔块头 |
| READ_RPC_URL | 可选。为 API 指定可信只读节点，启用已验证合约的 view / pure 调用 |

启用后可用以下命令补历史数据。区间两端都包含在内，建议分段运行。

```sh
docker compose run --rm --no-deps indexer replay --from 0 --to 100
```

持有人和余额基于已采集的主链快照。部分历史、缺失任务或未触发事件的余额变更都会影响完整性。

## 开发与测试

后端使用 Rust 2024 edition。只启动数据库时在新终端运行 docker compose -f compose.yaml up -d --wait postgres。原生 Rust 进程需自行导出数据库和节点变量，参考[分权部署说明](docs/11-目录与服务部署.md)。

```sh
cd backend
cargo build --locked -p chainloom
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

Next.js 开发模式要求 Node.js ≥ 24.21 和 pnpm 12.4.2。先启动本机 8080 端口的 API，再在根目录执行以下命令，替换对应链 ID。

```sh
(cd frontend && pnpm install --frozen-lockfile)
CHAIN_ID=31337 ./deploy/frontend-dev.sh
```

[测试说明](backend/tests/README.md)涵盖 PostgreSQL 17、模拟重组、验证配置断言、真实 Anvil 部署与 `record-match` / v2 验证、WebSocket 出块和 Playwright 页面回归。请使用独立空库，测试会写入并修改样本数据。

## 仓库结构和许可

- [backend/](backend/) 包含 Rust 模块、迁移和集成测试。
- [frontend/](frontend/) 保留上游 Next.js 工程、版权声明及[前端许可](frontend/LICENSE)。
- [deploy/](deploy/) 包含 Compose 覆盖文件、启动脚本和分权 SQL。
- [docs/](docs/) 包含上游对照、设计决策、部署及验收文档。
