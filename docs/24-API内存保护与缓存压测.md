# API 内存保护与缓存压测

[统一缓存与共享导出](23-统一缓存与共享导出.md) 描述三个缓存的键、过期和失效规则。本页的预算均按单个 API 实例计算，多副本必须分别预留内存。CSV 共享文件仍由 PostgreSQL 保存。

## 配置

在根目录 .env 设置，重建 API 容器后生效。前端共享 API 网络时同时重建 frontend。MB、KB 按 1024 进制计算。

|变量|默认值|作用|
|---|---:|---|
|API_MEMORY_LIMIT|2g|Compose 容器内存硬限制，触顶可能发生 OOM|
|API_MEMORY_BUDGET_MB|0|0 自动读取 cgroup，正值与可用硬限制取较小值，仅影响水位判断|
|API_HEAVY_QUERY_CONCURRENCY|32|单实例同时处理的重查询数，范围 1–4096|
|CACHE_TOTAL_MAX_MB|256|三个 Moka 缓存的总权重预算，0 全部绕过|
|CACHE_MAX_ENTRY_KB|512|单条估算权重上限，同时受模块容量约束，0 跳过所有新写入|
|CACHE_MEMORY_HIGH_WATERMARK|80|占用达到此百分比暂停新写入，范围 2–100|
|CACHE_MEMORY_LOW_WATERMARK|65|占用降到此百分比恢复，限制在 1 至高水位减 1|
|CACHE_MEMORY_SAMPLE_MS|500|内存采样间隔，范围 100–60000 毫秒|

默认模块预算合计 161 MiB。超过总额时按已启用的模块预算等比例缩小并向下取整，模块间不动态借用。Moka 异步维护期间可能短时超出目标权重，容量淘汰也可能拒收新条目。观察维护后的权重与 size 移除计数。大响应仍需要计算和返回，权重估算无法覆盖在途请求、序列化、连接池和分配器保留的内存。

Linux 优先读取 cgroup v2 或 v1 用量。无法取得有效数据且显式配置了预算时，回退到进程 RSS。无有效采样时保留上次状态，初始允许写入。高水位期间仍然读缓存、合并相同键的并发加载，未命中时返回加载结果并跳过写入。不会主动清空缓存。若内存长期不降，检查并发和非缓存占用，必要时下调总预算或并发。

[请求保护代码](../backend/crates/api/src/guard.rs) 通过 Tokio 信号量限制交易列表、状态变化、日志、CSV、GraphQL 等请求。名额用尽立即返回 HTTP 429 和 Retry-After 1 秒。客户端应退避并加入随机延迟。名额在处理函数返回或取消时释放，不覆盖后续响应体传输。健康检查与指标不占此名额。

## 监控与告警

Prometheus 抓取 API 的 /metrics，在 rule_files 加载 [api-memory.rules.yml](../deploy/prometheus/api-memory.rules.yml)。按部署环境修改规则中的阈值和 for 时间，通过 promtool check rules 校验后重载。告警通知需自行配置 Alertmanager。

- 对照 chainloom_memory_sample_bytes、chainloom_memory_budget_bytes、chainloom_memory_usage_ratio、chainloom_memory_high_ratio 和 chainloom_memory_low_ratio。采样不可用持续 2 分钟或暂停写入持续 1 分钟触发告警。
- chainloom_cache_skipped_total 按 pressure 和 oversize 区分。按实例汇总 chainloom_cache_capacity_bytes，与 chainloom_cache_budget_bytes 对照。单条上限看 chainloom_cache_entry_limit_bytes。5 分钟窗口每秒容量淘汰超过 1 次且命中率低于 30% 持续 5 分钟触发告警。
- 对照 chainloom_heavy_active 和 chainloom_heavy_limit。chainloom_heavy_rejected_total 的 5 分钟平均速率高于每秒 1 次持续 2 分钟时告警。先检查慢查询、数据库连接池和可用内存，再决定是否提高并发。

## 复现

需要 Docker Linux cgroup v2、当前后端镜像、运行中的本地数据库及文档 18 的交易样本。仓库根目录执行以下命令。

```sh
PRESSURE_CLIENTS=64 PRESSURE_REPEATS=15 sh backend/tests/cache_pressure.sh
TEST_API=http://127.0.0.1:8080 python3 -B backend/tests/state_changes.py
```

脚本仅在回环端口 39489 启动临时 API，使用现有数据库，临时实例关闭独立的 IP 频率限制以单测并发保护。三轮分别验证容量和并发、1 KiB 单条上限、64 MiB 软预算下的水位切换。最后一轮只在临时容器的共享内存写入 50 MiB，释放后再次检查命中。脚本退出时停止临时容器。

## 本地验收记录

本地 Docker API 已启用默认配置。直连 8080 和前端 3000 的 node-api/proxy 各通过 22 笔交易回归，覆盖回执、原生币变化、代币余额、NFT 元数据和分页。独立 PostgreSQL 17 约束测试通过，promtool 校验通过 4 条规则。

在本地运行镜像的隔离实例中，将容器限制降至 256 MiB、总权重预算降至 1 MiB、重查询并发降至 4，State Changes TTL 延长到 300 秒，排除短期过期干扰。

|场景|实测|
|---|---|
|440 个不同交易与页大小组合|全部成功。容量移除 302 次，维护后权重 832,140 / 833,650 字节|
|64 客户端再发 6,600 次请求，无退避|817 次成功，5,783 次返回 429，均有 Retry-After 且与拒绝计数一致，无其他错误|
|内存|进程 RSS 采样峰值 20.20 MiB，结束 20.18 MiB，容器没有 OOM 或重启|
|1 KiB 条目限制|两次查询响应一致，跳过写入，条目数保持 0|
|75% 暂停、55% 恢复|占用约 84.2% 时暂停，回落至约 6.3% 后再次写入并命中|

这是主动压低并发阈值的过载保护实验，拒绝比例不能用于推断默认配置的吞吐量。RSS 包含共享映射，和 cgroup 计费口径有差异。短时采样可能漏掉瞬时峰值，未覆盖大库长时间运行或所有响应体尺寸。
