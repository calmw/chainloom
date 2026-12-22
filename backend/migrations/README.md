# 数据库迁移

SQLx 按文件名前缀顺序执行本目录下的 **14** 个合并迁移（原为 37 个单文件，已按主题折叠）。

| 文件 | 原版本区间 | 内容摘要 |
| --- | --- | --- |
| `0001_core.sql` | 0001–0006 | 链状态、交易、任务、资产、扩展类型 |
| `0002_indexer_explorer.sql` | 0007–0010 | 索引辅助、canonical、activity、explorer 视图 |
| `0003_domain.sql` | 0011–0014 | 补充表、账户、协议、rollup |
| `0004_services.sql` | 0015–0018 | 外部数据、日批、API Key、兼容层 |
| `0005_review_fixes.sql` | 0019 | 审查项：余额投影、地址统计、任务索引 |
| `0006_accounts_comments.sql` | 0020–0021 | 账户关联、表/列 COMMENT |
| `0007_balances_state.sql` | 0022–0025 | 余额物化、代码发现、次行情、state changes |
| `0008_product_api.sql` | 0026–0030 | 产品缺口、构造参数、state finish、search_path |
| `0009_standard.sql` | 0031–0034 | 版本号、余额请求、CSV、标准接口缺口 |
| `0010_rewards_market.sql` | 0035–0037 | 区块奖励、行情多源 |
| `0011_stats_daily.sql` | — | Stats 折线图日级预聚合 `stats_daily` + 回填 |
| `0012_block_fees.sql` | — | 区块手续费汇总；最近 24 小时费用读 `chain_fees_24h()` |
| `0013_account_search_path.sql` | — | 恢复 `cl_address` / `cl_public_tags` 的 search_path，账户关注列表可解析地址 |
| `0014_practical_gaps.sql` | — | OTP 向 API 返回验证码，供 SMTP 发信 |

## 升级说明（重要）

- **全新库**：`chainloom migrate` 依次跑完 **14** 步后，再跑 `deploy/roles.sql`（Compose 的 `roles` 服务）。
- **已有库**：执行 `0011` 时会跑一次 `rebuild_stats_daily()`（与旧 `line.sql` 等价的全表扫描，仅迁移时一次）。大批量历史回填后可再执行 `SELECT rebuild_stats_daily();`。
- **曾用旧版 37 步迁移的库**：`_sqlx_migrations` 中记录与当前文件 **校验和不兼容**，请勿在中途库上直接替换。可选：
  1. 开发环境：备份后删 `data/postgres` 卷，重新 `migrate` + `roles`；或
  2. 保留数据：用 `pg_dump`/`pg_restore` 迁到新库，手工清空 `_sqlx_migrations` 后按新序插入 11 条记录（仅建议 DBA 操作）。
- 迁移内对 `chainloom_api` 等的 `GRANT` 均带「角色存在才执行」；完整权限以 **`deploy/grants.sql`** 为准（在 `roles` 中执行）。