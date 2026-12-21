# Chainloom

单链 EVM 区块浏览器：**Rust** 索引与 API（Axum · Alloy · SQLx），**Blockscout Next.js** 前端。索引策略为 Realtime 先追链头、Catchup 倒序补历史；链重组后查询自动切到新主链。

与 [Blockscout v12.2.0](https://github.com/blockscout/blockscout/releases/tag/v12.2.0) **部分兼容**，未覆盖能力见 [待办与验收总览](docs/26-待办与验收总览.md)。

| 项 | 说明 |
| --- | --- |
| 数据库 | 迁移 **0013**（13 步，见 `backend/migrations/README.md`），升级后执行 `deploy/grants.sql` |
| 官方快照 | [文档导航 · 阅读基线](docs/文档导航.md#阅读基线官方对照仓库与版本) |
| 本机服务 | [UI :3000](http://localhost:3000) · API [:8080](http://localhost:8080) · Stats [:8081](http://localhost:8081) |

**目录**　[快速开始](#快速开始) · [架构](#架构) · [可选采集](#可选采集) · [开发](#开发) · [文档索引](#文档索引) · [仓库结构](#仓库结构)

## 快速开始

需要 Docker Compose、OpenSSL，以及容器内可访问的 EVM HTTP RPC。

```sh
./deploy/init-env.sh
```

[.env.example](.env.example) 已写入**本仓库本地开发**默认值（链 ID `100000`、RPC `:8575`、索引开关等）。`./deploy/init-env.sh` 在无 `.env` 时从模板复制；已有 `.env` 时**只补齐新键**。亦可 `cp .env.example .env`。

若你的节点或链与模板不同，请改 `RPC_URL` / `READ_RPC_URL` / `WORKER_RPC_URL`、`CHAIN_ID`、`GENESIS_HASH`、`START_HEIGHT` 等（说明见 [运行配置](docs/20-运行配置.md)）。

> 首次 migrate 会锁定链身份与 `START_HEIGHT`。换链请新库或新 Compose 项目名。模板中的数据库密码仅供本地；**勿将同一组密钥用于公网环境**。

```sh
export COMPOSE_FILE=compose.yaml:deploy/services.yaml:deploy/frontend.yaml
docker compose config --quiet
docker compose pull postgres roles
docker compose build migrate verifier
docker compose up -d --no-build --pull never
curl -fsS http://127.0.0.1:8080/health/ready
```

确认后端正常后再**构建前端镜像并重建容器**（修改 `frontend/` 源码、`frontend/Dockerfile`，或变更会打进镜像的 `NEXT_PUBLIC_*` 构建参数后需要 `build`；仅 `docker compose up` 不会替换旧前端镜像）：

```sh
./deploy/build-frontend.sh          # 推荐：本机 next build，再打镜像（避免 Docker OOM）
# 或：docker compose build frontend # 可设 FRONTEND_BUILD_HEAP_MB=6144；或 PREBUILT_NEXT=1 且 frontend/.next 已构建
docker compose up -d --no-build --force-recreate frontend
curl -fsS http://127.0.0.1:3000/node-api/proxy/api/v2/config/backend-version -H 'x-endpoint: http://localhost:8080'
curl -fsS http://127.0.0.1:8080/api/v2/main-page/blocks
```

打开 [http://localhost:3000](http://localhost:3000)。Compose 前端的 API、Stats 和 WebSocket 都走宿主机 `localhost:8080` / `localhost:8081`（见 [运行配置](docs/20-运行配置.md)）。本机开发可用 `CHAIN_ID=… ./deploy/frontend-dev.sh`。

- `migrate`、`roles` 一次性任务退出码须为 `0`；失败时执行 `docker compose logs migrate`（常见：`POSTGRES_PASSWORD` 与已有 `data/postgres` 卷不一致）。
- 仅后端：`COMPOSE_FILE=compose.yaml:deploy/services.yaml`，不要 build `frontend`。
- 停止：`docker compose down`（默认保留数据卷）。
- 数据库账号：[11 · 本机数据库账号](docs/11-目录与服务部署.md#local-db-accounts)。
- 监控（可选）：`COMPOSE_FILE` 追加 `deploy/monitoring.yaml`，见 [11 · 部署](docs/11-目录与服务部署.md)。

## 架构

```mermaid
flowchart TB
  subgraph 浏览器
    UI[Next.js :3000]
  end
  subgraph 后端
    API[API :8080]
    Stats[Stats :8081]
    Verifier[Verifier :8082]
    I[Indexer]
    W[Worker]
  end
  PG[(PostgreSQL 17)]
  RPC[(EVM RPC)]

  UI -->|REST v2 · Phoenix| API
  UI --> Stats
  API --> PG
  Stats --> PG
  Verifier --> PG
  RPC --> I
  RPC --> W
  I -->|逐块事务| PG
  W -->|任务租约 · 来源块| PG
```

| 进程 | 职责 |
| --- | --- |
| api | REST v2、WebSocket 频道、本地账户、受限 `eth_call`；内网 `/metrics` |
| indexer | 追头、补洞、重组（每链一个活动写入实例） |
| worker | 合约代码、余额、代币元数据、trace、NFT URI、叔块等补全 |
| stats | 按 UTC 日的 counters / lines / pages |
| verifier | 内网编译验证与 `record-match`（Sourcify、Stylus、代理等） |

写入与补全均记录**来源块**，倒序回填不会用更旧观测覆盖当前视图。同步与模块划分见 [08 · 双路同步](docs/08-双路同步与链重组.md)、[04 · 后端架构](docs/04-后端架构与模块实现.md)。

**已具备（摘要）**

- 区块 / 交易 / 地址 / 代币、搜索、高级筛选、热门合约、稳定翻页与 CSV
- GraphQL Relay 常用连接、交易 state changes、区块奖励
- 合约验证（Solidity / Vyper / Sourcify / Stylus / 代理）、本地账户、Stats 图表
- 接口边界与页面开关：[15 · 前端联调](docs/15-前端联调与接口兼容.md)、[18 · 浏览器可见性](docs/18-浏览器可见性与官方对照.md)

## 可选采集

默认已索引：区块、交易、回执、日志、转账、ERC-721 归属、提款。下表能力**默认关闭**，启用前请确认 RPC 能力与存储（[13 · 采集边界](docs/13-倒序保护与服务边界.md)）。

| 开关 | 能力 |
| --- | --- |
| `INDEX_NATIVE_BALANCES` · `INDEX_TOKEN_BALANCES` | 地址原生币与代币余额采样 |
| `INDEX_TRACES` | callTracer 内部调用与原始调用树 |
| `INDEX_STATE_DIFFS` | prestate 精确原生币差异（[21 · State Changes](docs/21-State-Changes.md)） |
| `INDEX_ERC20_METADATA` · `INDEX_NFT_URI` | 代币元数据；NFT URI（可配 `IPFS_GATEWAY`） |
| `INDEX_PENDING` · `INDEX_UNCLES` | pending 快照；叔块头 |
| `MARKET_*` | 行情入库（[24 · 行情源](docs/24-行情源配置.md)，需完整迁移 + grants） |
| `READ_RPC_URL` | API 专用只读节点（已验证合约 view / pure） |

按高度补历史（闭区间，建议分段）：

```sh
docker compose run --rm --no-deps indexer replay --from 0 --to 100
```

持有人与余额依赖已采集快照；缺任务或未覆盖的链上变更会导致不完整。

## 开发

```sh
./deploy/pre-push.sh          # 推送前：无参数，对齐 CI（含 cargo test 与 sync.py）
./deploy/check.sh --help      # 按场景测试：unit / integration / frontend 等
./deploy/check.sh unit        # 只跑 workspace 单元测试
```

```sh
cd backend
cargo build --locked -p chainloom
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

- 仅 PostgreSQL：`docker compose -f compose.yaml up -d --wait postgres`
- 裸跑二进制：自行导出库与 RPC 环境变量，见 [11 · 分权部署](docs/11-目录与服务部署.md)
- 前端：Node.js ≥ 24.21、pnpm 12.4.2；本机 API 监听 8080 后执行：

```sh
(cd frontend && pnpm install --frozen-lockfile)
CHAIN_ID=31337 ./deploy/frontend-dev.sh
```

集成测试与回归说明：[backend/tests/README.md](backend/tests/README.md)（请使用独立空库）。

## 文档索引

| 主题 | 链接 |
| --- | --- |
| 总览 | [文档导航](docs/文档导航.md) |
| 部署 | [11 · 目录与服务部署](docs/11-目录与服务部署.md) |
| 配置 | [20 · 运行配置](docs/20-运行配置.md) |
| 接口 | [15 · 前端联调](docs/15-前端联调与接口兼容.md) · [17 · 接口核对](docs/17-官方接口核对与补全范围.md) |
| 性能 | [16 · 大数据量](docs/16-大数据量数据库与接口性能方案.md) · [21 · State Changes](docs/21-State-Changes.md) · [23 · 缓存与 CSV](docs/23-统一缓存与共享导出.md) |
| 计划 | [03 · 里程碑](docs/03-开发与验收计划.md) · [26 · 待办与验收](docs/26-待办与验收总览.md) |

## 仓库结构

```
chainloom/
├── backend/    # Rust workspace、SQL 迁移、集成测试
├── frontend/   # Blockscout Next.js @16ca2b2（`src/` 与官方一致；见 docs/文档导航）
├── deploy/     # Compose 片段、脚本、grants.sql
└── docs/       # 设计、部署、对照与验收
```