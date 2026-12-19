\set ON_ERROR_STOP on
BEGIN READ ONLY;
SET LOCAL statement_timeout='30s';
EXPLAIN (ANALYZE,BUFFERS)
\set query `cat crates/api/src/sql/stats.sql`
:query;
EXPLAIN (ANALYZE,BUFFERS) SELECT height FROM blocks WHERE canonical ORDER BY height DESC LIMIT 51 OFFSET 90000;
EXPLAIN (ANALYZE,BUFFERS) SELECT height FROM blocks WHERE canonical AND height<10000 ORDER BY height DESC LIMIT 51;
PREPARE feed(bigint,integer,boolean,bigint,bigint) AS
\set query `cat crates/api/src/sql/feed.sql`
:query;
EXPLAIN (ANALYZE,BUFFERS) EXECUTE feed(10000,0,false,51,0);
ROLLBACK;
