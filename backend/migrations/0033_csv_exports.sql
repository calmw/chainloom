-- Public explorer exports only. The random ID is a bearer capability.
CREATE TABLE csv_exports (
 id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
 body text NOT NULL,
 size_bytes integer GENERATED ALWAYS AS (octet_length(body)) STORED,
 expires_at timestamptz NOT NULL DEFAULT (now()+interval '1 hour'),
 CHECK(octet_length(body)<=33554432)
);
CREATE INDEX csv_exports_expiry ON csv_exports(expires_at);

CREATE FUNCTION csv_store(payload text) RETURNS text
 LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE result text;
BEGIN
 -- Serialize storage reservations only, not CSV generation or downloads.
 PERFORM pg_advisory_xact_lock(220022,33);
 DELETE FROM csv_exports WHERE expires_at<=now();
 IF (SELECT count(*)>=4096 OR coalesce(sum(size_bytes),0)+octet_length(payload)>536870912 FROM csv_exports)
 THEN RETURN NULL; END IF;
 INSERT INTO csv_exports(body) VALUES(payload) RETURNING id::text INTO result;
 RETURN result;
END $$;

CREATE FUNCTION csv_read(key uuid,include_body boolean)
 RETURNS TABLE(payload text,expiry text) LANGUAGE sql STABLE SECURITY DEFINER
 SET search_path=pg_catalog,public,pg_temp AS $$
 SELECT CASE WHEN include_body THEN body END,
        to_char(expires_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"')
 FROM csv_exports WHERE id=key AND expires_at>statement_timestamp()
$$;

CREATE FUNCTION csv_usage() RETURNS TABLE(files bigint,bytes bigint)
 LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
 IF pg_try_advisory_xact_lock(220022,33) THEN
  DELETE FROM csv_exports WHERE expires_at<=now();
 END IF;
 RETURN QUERY SELECT count(*),coalesce(sum(size_bytes),0) FROM csv_exports WHERE expires_at>now();
END $$;
REVOKE ALL ON FUNCTION csv_store(text),csv_read(uuid,boolean),csv_usage() FROM PUBLIC;
