CREATE TABLE chain_state (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    chain_id numeric(20,0) NOT NULL CHECK (chain_id >= 0),
    genesis_hash bytea NOT NULL CHECK (octet_length(genesis_hash)=32),
    start_height bigint NOT NULL CHECK (start_height >= 0),
    epoch bigint NOT NULL DEFAULT 0,
    coverage_revision bigint NOT NULL DEFAULT 0
);

CREATE TABLE blocks (
    hash bytea PRIMARY KEY CHECK (octet_length(hash)=32),
    height bigint NOT NULL CHECK (height >= 0),
    parent_hash bytea NOT NULL CHECK (octet_length(parent_hash)=32),
    canonical boolean NOT NULL
);
CREATE UNIQUE INDEX canonical_height ON blocks(height) WHERE canonical;

CREATE TABLE coverage (
    lo bigint PRIMARY KEY CHECK (lo >= 0),
    hi bigint NOT NULL CHECK (hi >= lo),
    parent_hash bytea NOT NULL CHECK (octet_length(parent_hash)=32),
    tip_hash bytea NOT NULL REFERENCES blocks(hash),
    EXCLUDE USING gist (int8range(lo, hi, '[]') WITH &&)
);

CREATE TABLE missing_ranges (
    lo bigint PRIMARY KEY CHECK (lo >= 0),
    hi bigint NOT NULL CHECK (hi >= lo),
    priority smallint NOT NULL CHECK (priority BETWEEN 0 AND 3),
    epoch bigint NOT NULL,
    lease_token uuid,
    lease_until timestamptz,
    attempts integer NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    retry_at timestamptz NOT NULL DEFAULT now(),
    CHECK ((lease_token IS NULL) = (lease_until IS NULL)),
    EXCLUDE USING gist (int8range(lo, hi, '[]') WITH &&)
);
