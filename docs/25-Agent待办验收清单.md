# 25 · Agent 待办验收清单

对照早期 Composer 待办七项。代码主体在提交 `bdf1484` 与后续 deploy/CORS 提交中已落地；本节用于**勾选关闭 UI 待办**与补充**仍需人工**的步骤。

## 1. Prometheus / Grafana 监控

| 项 | 状态 | 验收 |
| --- | --- | --- |
| API `/metrics` | 已实现 | `curl -sSf http://127.0.0.1:8080/metrics \| head` |
| Compose 叠加 | 已实现 | `COMPOSE_FILE=compose.yaml:deploy/services.yaml:deploy/monitoring.yaml docker compose up -d` |
| Grafana 看板 | 已实现 | 浏览器打开 `http://127.0.0.1:3001`（见 `deploy/monitoring.yaml`） |

## 2. 前端 / Stats 生产与测试地址

| 项 | 状态 | 验收 |
| --- | --- | --- |
| 根 `.env` 的 `APP_*` / `API_*` / `STATS_*` | 已实现 | 见 `deploy/urls.test.env`、`deploy/urls.production.env.example` |
| 方案 B 拓扑 | 已实现 | `3000`→frontend，`8080`→api，`8081`→stats；`STATS_INTERNAL_URL=http://stats:8080` |

## 3. Stats 图表目录

| 项 | 状态 | 验收 |
| --- | --- | --- |
| `/api/v1/lines` 分组 | 已实现 | `curl -s http://127.0.0.1:8081/api/v1/lines` |
| 页面 API | 已实现 | counters、main/transactions/contracts pages |

## 4. Sourcify、Vyper、Stylus、代理验证

| 项 | 状态 | 自动化 |
| --- | --- | --- |
| 配置暴露全部 `verification_options` | 已实现 | `sync.py` → `explorer.py` 断言 |
| Solidity 编译验证 | 已实现 | `local_evm.py`（需 `SOLC_PATH`、Anvil） |
| `record-match`（Sourcify/Stylus/代理路径） | 已实现 | `local_evm.py` 对 verifier `record-match` 冒烟 |
| API v2 `flattened-code` → Verifier | 已实现 | `local_evm.py`（需 `VERIFIER_URL` 注入 API） |
| Vyper 编译 | 已实现（镜像内 vyper） | Docker Verifier 内手动或 CI 带 `VYPER_PATH` |
| Sourcify 拉取匹配 | 已实现 | **人工**：链上地址已在 [sourcify.dev](https://sourcify.dev) 全匹配时，POST `verification/via/sourcify` |
| Stylus GitHub | 已实现 | **人工**：`0xeff0…` 前缀运行时 + 公开仓库 commit |
| 代理验证 | 已实现 | **人工**：实现合约已验证 + EIP-1967 代理已索引 |

未做：向 Sourcify 仓库推送、Arbitrum cargo-stylus 官方沙箱（见 `docs/待实现功能.md`）。

## 5. GraphQL Relay 连接

| 项 | 状态 | 验收 |
| --- | --- | --- |
| 常用连接与查询 | 已实现 | `sync.py` / `explorer.py` 内 GraphQL 样例 |
| 全 schema 对齐 | 部分 | 非前端常用字段可能缺失 |

## 6. REST 高级筛选

| 项 | 状态 | 验收 |
| --- | --- | --- |
| `advanced-filters` 组合 | 已实现 | `explorer.py` 覆盖 include/or/native 等 |
| 交易类型/状态筛选 | 已实现 | `explorer.py` pending、internal 等 |

## 7. 编译部署与浏览器联调

| 项 | 状态 | 验收 |
| --- | --- | --- |
| Docker 全栈 | 文档 | `docs/11-目录与服务部署.md` |
| 浏览器八页 | 可选 | `frontend.cjs` + Playwright（需本机 Chrome） |
| CORS | 已实现 | `CORS_ALLOW_ORIGINS`，默认 `*` |

## 推荐本地命令

```sh
cd backend
cargo build --locked -p chainloom
export DATABASE_URL=postgres://…/chainloom_test   # 空库，已 migrate
python3 tests/sync.py                             # 含验证配置断言

# 可选：真实节点 + 验证链路（需 anvil、SOLC_PATH）
python3 tests/local_evm.py
```

待办 UI 中「实现 Sourcify…」可视为 **第 4 项已在代码与冒烟层完成**；Sourcify/Stylus/代理的**公链样例**仍建议按上表人工点一次前端验证页。