-- psql bootstrap for local Compose. Production roles are provisioned externally.
\set ON_ERROR_STOP on
\getenv api API_PASSWORD
\getenv indexer INDEXER_PASSWORD
\getenv worker WORKER_PASSWORD
\getenv stats STATS_PASSWORD
\getenv verifier VERIFIER_PASSWORD
SELECT format('CREATE ROLE %I LOGIN PASSWORD %L', role_name, passwd)
FROM (VALUES ('chainloom_api', :'api'), ('chainloom_indexer', :'indexer'),
 ('chainloom_worker', :'worker'), ('chainloom_stats', :'stats'), ('chainloom_verifier', :'verifier')) r(role_name,passwd)
WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname=role_name)
\gexec
-- 每次 Compose 启动时与 .env 对齐密码（仅改 .env 不重跑 roles 时，API 会出现 password authentication failed）
SELECT format('ALTER ROLE %I PASSWORD %L', role_name, passwd)
FROM (VALUES ('chainloom_api', :'api'), ('chainloom_indexer', :'indexer'),
 ('chainloom_worker', :'worker'), ('chainloom_stats', :'stats'), ('chainloom_verifier', :'verifier')) r(role_name,passwd)
WHERE EXISTS (SELECT FROM pg_roles WHERE rolname=role_name)
\gexec
\ir grants.sql