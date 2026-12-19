-- A node's pending payload is an expiring observation, not canonical history.
CREATE TABLE pending_payload (
 singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
 items jsonb NOT NULL CHECK(jsonb_typeof(items)='array'),
 observed_at timestamptz NOT NULL DEFAULT now()
);
CREATE VIEW explorer_pending AS
SELECT x AS item,x->>'hash' AS hash,observed_at FROM pending_payload
CROSS JOIN LATERAL jsonb_array_elements(items) AS j(x)
WHERE observed_at>now()-interval '30 seconds' AND NOT EXISTS(
 SELECT FROM canonical_transactions WHERE tx_hash=decode(substr(x->>'hash',3),'hex'));
CREATE TABLE uncle_headers (
 inclusion_hash bytea REFERENCES blocks, uncle_index int CHECK(uncle_index>=0),
 hash evm_hash NOT NULL, height bigint NOT NULL, item jsonb NOT NULL,
 PRIMARY KEY(inclusion_hash,uncle_index)
);
CREATE VIEW explorer_uncles AS SELECT u.* FROM uncle_headers u JOIN blocks b ON b.hash=u.inclusion_hash AND b.canonical;
CREATE TABLE nft_documents(
 contract evm_address REFERENCES token_registry, token_id uint256, block_hash bytea REFERENCES blocks,
 uri text NOT NULL, metadata jsonb, PRIMARY KEY(contract,token_id,block_hash)
);
CREATE VIEW current_nft_documents AS
 SELECT DISTINCT ON (contract,token_id) d.*,b.height FROM nft_documents d JOIN blocks b ON b.hash=d.block_hash
 WHERE canonical ORDER BY contract,token_id,height DESC;
CREATE VIEW explorer_instances AS
WITH ids AS (
 SELECT contract,token_id,owner,true AS is_unique FROM token_instances
 UNION ALL
 SELECT DISTINCT contract,token_id,NULL::bytea,false FROM token_transfers t JOIN blocks b ON b.hash=t.block_hash
 WHERE canonical AND standard='ERC-1155'
)
SELECT ids.*,jsonb_build_object('id',token_id::text,'owner',cl_address(owner),'token',t.item,
 'metadata',d.metadata,'token_uri',d.uri,'is_unique',is_unique,'image_url',
 CASE WHEN d.metadata->>'image' ~ '^https?://' THEN d.metadata->>'image' END) item
FROM ids JOIN explorer_tokens t USING(contract) LEFT JOIN current_nft_documents d USING(contract,token_id);
