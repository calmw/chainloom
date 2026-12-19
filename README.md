# Chainloom

单仓库，Rust 后端在 [backend](backend/)，Next.js 前端在 [frontend](frontend/)。见[文档导航](docs/文档导航.md)和[部署说明](docs/11-目录与服务部署.md)。当前提供标准 EVM 核心索引、独立字节码补全和运维接口，尚未实现原版前端完整的 REST v2 与频道协议。

## 本地开发

在仓库根目录运行，要求 Rust 2024 edition、Docker Compose 和 PostgreSQL 17。以下同一开发账号仅用于本机演示，正式部署使用独立角色。

```sh
export POSTGRES_PASSWORD="$(openssl rand -hex 24)"  # 仅首次创建数据卷时生成，后续复用
docker compose up -d --wait postgres
export DATABASE_URL="postgres://chainloom:${POSTGRES_PASSWORD}@127.0.0.1:${CHAINLOOM_PG_PORT:-55432}/chainloom"
export READ_DATABASE_URL="$DATABASE_URL"
cd backend
cargo build --locked -p chainloom
target/debug/chainloom migrate
target/debug/chainloom run --mode api
```

在其他终端进入 backend/，导出相应环境变量。参见 [.env.example](.env.example)，Rust 进程不自动加载文件。RPC_URL 指向可信 EVM HTTP 节点，CHAIN_ID 为十进制，GENESIS_HASH 为带 0x 的创世块哈希。**START_HEIGHT 默认 0，会尝试回填整条历史链**。试用时请明确设为近期高度。首次初始化后该值与链身份一并固定在数据库中。

| 命令 | 行为 |
| --- | --- |
| target/debug/chainloom run --mode api | 默认监听 127.0.0.1:8080，仅需 READ_DATABASE_URL。/health/live 为存活，/health/ready 检查 blocks 可读，/index-status 显示索引状态。无数据库时仅存活可用 |
| target/debug/chainloom run --mode indexer | DATABASE_URL 与节点参数。每链一个写入会话，重启首抓 latest，倒序分批补洞 |
| target/debug/chainloom run --mode worker | DATABASE_URL 与节点参数。按 EIP-1898 块哈希获取新建合约运行时代码，可多实例 |
| target/debug/chainloom run --mode stats --bind 127.0.0.1:8081 | READ_DATABASE_URL，按 UTC 日查询主链统计 |
| target/debug/chainloom run --mode verifier --bind 127.0.0.1:8082 | DATABASE_URL、SOLC_PATH、VERIFIER_TOKEN，Solidity 运行时代码精确匹配 |
| target/debug/chainloom run --mode all | 同一进程运行 API 和 Indexer，Worker 仍需独立启动 |

停止本地服务使用 Ctrl+C 或 SIGTERM。仓库根目录执行 docker compose down 保留数据库卷。独立部署见 [Compose 配置](deploy/services.yaml) 和 [分权脚本](deploy/grants.sql)。

## 测试

在 backend/ 执行。数据库测试必须使用一次性空库，端到端脚本会保留模拟数据，需要 python3、psql 和空闲的本机 39191 端口。

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo test --locked -p chainloom-store -- --ignored
cargo build --locked -p chainloom
python3 tests/sync.py
```

已知范围：单 RPC 端点、轮询追头、最多向下 128 个高度寻找可信共同块。找不到共同块或数据库与链不匹配时停止，需人工核查。当前按交易执行 SQL，生产吞吐尚未压测。可选采集原生余额及 ERC-20 元数据。已接入三类代币转账、可选余额和调用追踪、ABI 解码及常见签名查询，详见[代币索引与调用解码](docs/14-代币索引与调用解码.md)。提款及构造参数验证尚未覆盖。见[倒序保护与服务边界](docs/13-倒序保护与服务边界.md)。
