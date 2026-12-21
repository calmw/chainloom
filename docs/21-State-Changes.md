# 21 · State Changes（状态变化）

从 **`0008_product_api.sql`**（原 0029）起，交易详情页的 state changes **默认按需计算**，不再为每笔交易持久化完整投影。可选 **`INDEX_STATE_DIFFS=true`** 时，Worker 用 prestateTracer 为**新块**写入精确原生币差异（见 [运行配置](20-运行配置.md)）。`0007` 中块级 state_changes 表已弃用，仅作考古参考。

相关：[余额补全与多实例](22-余额补全与多实例缓存.md) · [统一缓存](23-统一缓存与共享导出.md) · [性能与游标](16-大数据量数据库与接口性能方案.md)

## 数据路径

1. `canonical_transactions` 校验交易仍在主链。Moka 缓存键含块哈希、交易位置、精确标记、父块版本与分页；同键并发共享一次计算。
2. 未命中时按块内后缀读取净变化，排除失败价值转移与回滚内部调用；ERC-721/1155 与原生币规则见 `backend/crates/api/src/sql/state_changes.sql`。无追踪且无精确值时余额可为 null。
3. 查询只读 PostgreSQL，不在线 RPC。`0009` 起 state_versions 递增；展示可能滞后一个 TTL。

算法要点：用**同哈希块末快照**减去本笔之后的净变化得到交易后余额，再减本笔变化得到交易前余额（与官方 helper 正推等价，少读上一块）。

## 配置

| 变量 | 说明 |
| --- | --- |
| `INDEX_STATE_DIFFS` | Indexer 与 Worker 同时开启；仅新非空块追加 prestate，失败回退推算 |
| `STATE_CHANGES_*` | 缓存开关、MiB 预算、TTL；见 `20-运行配置.md` |
| `STATE_CHANGES_MINER_TIPS` | 是否计入矿工优先费；本地结算特殊的链可设 `false` |

部署：备份 → 迁移到当前版本 → `deploy/grants.sql` → 重建 API（及按需 Indexer/Worker）。

## 回归与压测

```sh
cd backend
TEST_API=http://127.0.0.1:8080 TEST_RPC=<归档节点> python3 tests/state_changes.py
python3 tests/state_bench.py   # 可选延迟采样
```

`state_changes.py` 针对固定样本（4 合约、22 笔交易）核对回执、分页、失败交易、大整数与 NFT 元数据。可在本机自建链上复现同类场景，不必沿用旧链 ID。

**浏览器**：交易详情 `?tab=state`；失败原因优先根调用 `revertReason`。

## 性能参考（小样本）

副本与 Docker 上 22 笔热点交易的 P50/P95 见历史记录；四并发尾延迟受连接池与负载影响，**不能外推生产容量**。关闭全量精确追踪后，主要收益是未访问交易不再触发 prestate 与投影写入。

缓存开/关对照见 [23 · 统一缓存](23-统一缓存与共享导出.md) 与 `cache_bench.py`。