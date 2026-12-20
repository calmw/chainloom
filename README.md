# Chainloom

单链 EVM 区块浏览器：Rust（Axum · Alloy · SQLx）索引与 API，仓库内 Blockscout Next.js 前端。**Realtime 先追链头，Catchup 倒序补历史**；重组后查询切到新主链。相对官方 Blockscout 为**部分兼容**，缺口见 [待办与验收总览](docs/26-待办与验收总览.md)。

| | |
| --- | --- |
| **数据库迁移** | **0037**（升级后执行 `deploy/grants.sql`） |
| **官方对照** | [v12.2.0](https://github.com/blockscout/blockscout/releases/tag/v12.2.0) 等快照说明 → [文档导航 · 阅读基线](docs/文档导航.md#阅读基线官方对照仓库与版本) |
| **本地入口** | UI [localhost:3000](http://localhost:3000) · API [8080](http://localhost:8080) · Stats [8081](http://localhost:8081) |

[快速开始](#快速开始) · [架构](#架构) · [可选采集](#可选采集) · [开发](#开发) · [文档](#文档)

---

## 快速开始

**依赖**：Docker Compose、OpenSSL、可访问的 EVM HTTP RPC。

```sh
./deploy/init-env.sh    # 新建 .env；已有文件时对照 .env.example 仅补齐新键
```

在 `.env` 中至少配置（其余见 [运行配置](docs/20-运行配置.md)）：

| 变量 | 说明 |
| --- | --- |
| `RPC_URL` | 容器内可达的节点，例如 `http://host.docker.internal:8545` |
| `NETWORK_RPC_URL` | 浏览器 JSON-RPC，默认 `http://localhost:8080/api/eth-rpc` |
| `CHAIN_ID` | 十进制链 ID（Anvil 默认 `31337`） |
| `GENESIS_HASH` | 高度 0 区块完整 `0x` 哈希 |
| `START_HEIGHT` | 回填起点；`0` 扫全历史，试用公链建议近期高度 |

首次初始化会绑定链身份与回填下限。换链请用新库或新 Compose 项目名，避免混链数据。

```sh
export COMPOSE_FILE=compose.yaml:deploy/services.yaml:deploy/frontend.yaml
docker compose config --quiet
docker compose pull postgres roles
docker compose build migrate verifier frontend
docker compose up -d --no-build --pull never
curl -fsS http://127.0.0.1:8080/health/ready
curl -fsS http://127.0.0.1:8080/index-status
curl -fsS http://127.0.0.1:8080/api/v2/main-page/blocks
```

打开 [首页](http://localhost:3000)。`migrate` / `roles` 一次性任务退出码 `0` 为正常。`docker compose down` 保留数据卷。仅后端时从 `COMPOSE_FILE` 与 `build` 中去掉 `frontend`。端口默认只绑本机；库账号见 [11 · 部署 · 本机数据库账号](docs/11-目录与服务部署.md#local-db-accounts)。可选监控：在 `COMPOSE_FILE` 追加 `deploy/monitoring.yaml`（见 [11](docs/11-目录与服务部署.md)）。

---

## 架构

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

| 进程 | 职责 |
| --- | --- |
| **api** | REST v2、Phoenix 频道、账户、受限 `eth_call`；`/metrics`（内网） |
| **indexer** | 追头、补洞、重组；每链一个活动写入实例 |
| **worker** | 代码/余额/代币元数据、内部调用、NFT URI、叔块等补全任务 |
| **stats** | UTC 日统计与前端 counters / lines / pages |
| **verifier** | 内网：Solidity/Vyper 编译匹配、`record-match`（Sourcify、Stylus、代理等） |

索引与补全均带**来源块**；倒序回填不会把更旧观测当作当前值。实现细节：[08 · 双路同步](docs/08-双路同步与链重组.md)、[04 · 后端架构](docs/04-后端架构与模块实现.md)。

<details>
<summary>扫链代码位置（Indexer 只做调度）</summary>

| 步骤 | 位置 |
| --- | --- |
| 启动 | `backend/crates/chainloom/src/main.rs` → `run --mode indexer` |
| 追头 / 补洞 / 重组 | `backend/crates/indexer/src/service.rs` |
| 取块与回执 | `backend/crates/rpc/src/blocks.rs` → `fetch` |
| 入库 | `backend/crates/store/src/import.rs` → `publish`；SQL 在 `store/src/sql` |
| 补全任务 | `backend/crates/enrich/src/lib.rs`（Worker） |
| 主链回退 | 迁移内触发器与 `rewind_chain` |

</details>

### 已覆盖能力（摘要）

首页、区块/交易/地址/代币、搜索、高级筛选、热门合约、按链上位置翻页的转账与日志、CSV 导出、GraphQL Relay 常用连接、交易 state changes、区块奖励、合约验证（多语言 + Sourcify/代理路径）、本地账户、Stats 图表目录。接口边界与 env 开关：[15 · 前端联调](docs/15-前端联调与接口兼容.md)、[18 · 浏览器可见性](docs/18-浏览器可见性与官方对照.md)。

---

## 可选采集

默认索引区块、交易、回执、日志、转账、ERC-721 归属与提款。下列能力默认关闭，启用前确认节点能力与磁盘（[13 · 采集边界](docs/13-倒序保护与服务边界.md)）。

| 开关 | 能力 |
| --- | --- |
| `INDEX_NATIVE_BALANCES` / `INDEX_TOKEN_BALANCES` | 采样地址原生币与代币余额 |
| `INDEX_TRACES` | callTracer 内部调用与原始调用树 |
| `INDEX_STATE_DIFFS` | Worker prestate；精确原生币 state changes（见 [21](docs/21-State-Changes.md)） |
| `INDEX_ERC20_METADATA` / `INDEX_NFT_URI` | ERC-20 元数据；NFT URI / 内嵌 JSON（可配 `IPFS_GATEWAY`） |
| `INDEX_PENDING` / `INDEX_UNCLES` | 节点 pending 快照；叔块头 |
| `MARKET_*` | 行情写入库（[24 · 行情源](docs/24-行情源配置.md)，需 0037 + grants） |
| `READ_RPC_URL` | API 只读节点，用于已验证合约 view/pure |

补历史（含区间，建议分段）：

```sh
docker compose run --rm --no-deps indexer replay --from 0 --to 100
```

持有人与余额依赖已采集快照；缺任务或未索引的变更会导致不完整。

---

## 开发

```sh
cd backend
cargo build --locked -p chainloom
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

仅数据库：`docker compose -f compose.yaml up -d --wait postgres`。裸跑进程需自行导出库与 RPC 变量，见 [11 · 分权部署](docs/11-目录与服务部署.md)。

前端开发：Node.js ≥ 24.21、pnpm 12.4.2；先起本机 API（8080），再：

```sh
(cd frontend && pnpm install --frozen-lockfile)
CHAIN_ID=31337 ./deploy/frontend-dev.sh
```

集成与回归：[backend/tests/README.md](backend/tests/README.md)（独立空库；含重组、验证、Anvil、WebSocket、Playwright）。

---

## 文档

| 主题 | 文档 |
| --- | --- |
| 总导航 | [docs/文档导航.md](docs/文档导航.md) |
| 部署与账号 | [11 · 目录与服务部署](docs/11-目录与服务部署.md) |
| 环境变量 | [20 · 运行配置](docs/20-运行配置.md) |
| 接口 / 限制 | [15 · 前端联调](docs/15-前端联调与接口兼容.md) · [17 · 接口核对](docs/17-官方接口核对与补全范围.md) |
| 性能 / State Changes / 缓存 | [16](docs/16-大数据量数据库与接口性能方案.md) · [21](docs/21-State-Changes.md) · [23](docs/23-统一缓存与共享导出.md) |
| 里程碑与验收 | [03 · 计划](docs/03-开发与验收计划.md) · [26 · 待办与验收](docs/26-待办与验收总览.md) |

---

## 仓库结构

| 路径 | 内容 |
| --- | --- |
| `backend/` | Rust workspace、迁移、`tests/` |
| `frontend/` | Blockscout Next.js（[LICENSE](frontend/LICENSE)） |
| `deploy/` | Compose 覆盖、脚本、`grants.sql` |
| `docs/` | 设计、部署、对照与验收 |