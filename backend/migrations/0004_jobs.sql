CREATE TABLE jobs(
 id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,kind text NOT NULL,block_hash bytea NOT NULL REFERENCES blocks,
 object_key bytea NOT NULL,handler_version integer NOT NULL DEFAULT 1,epoch bigint NOT NULL,
 state text NOT NULL DEFAULT 'queued' CHECK(state IN ('queued','leased','done','cancelled','dead')),
 attempts integer NOT NULL DEFAULT 0,retry_at timestamptz NOT NULL DEFAULT now(),lease_token uuid,
 lease_until timestamptz,last_error text, UNIQUE(kind,block_hash,object_key,handler_version),
 CHECK ((state='leased')=(lease_token IS NOT NULL) AND (lease_until IS NULL)=(lease_token IS NULL))
);
CREATE INDEX jobs_due ON jobs(kind,retry_at,id) WHERE state='queued';
CREATE INDEX jobs_expiry ON jobs(lease_until) WHERE state='leased';
CREATE INDEX jobs_block ON jobs(block_hash);
