-- Solidity creation input is creation bytecode followed by constructor arguments.
-- The bytecode ends with CBOR metadata: text "solc", 3 version bytes, then a 2-byte length.
CREATE FUNCTION contract_creation_input(a bytea) RETURNS bytea
LANGUAGE sql STABLE PARALLEL SAFE AS $$
 SELECT input FROM (
  SELECT t.input, b.height, 0 AS ord
  FROM receipts r
  JOIN blocks b ON b.hash=r.block_hash AND b.canonical
  JOIN tx_inclusions i ON i.block_hash=r.block_hash AND i.tx_index=r.tx_index
  JOIN transactions t ON t.tx_hash=i.tx_hash
  WHERE r.contract_address=a AND t.input IS NOT NULL
  UNION ALL
  SELECT it.input, b.height, 1
  FROM internal_transactions it
  JOIN blocks b ON b.hash=it.block_hash AND b.canonical
  WHERE it.to_address=a AND upper(it.kind) IN ('CREATE','CREATE2')
    AND it.error IS NULL AND it.input IS NOT NULL
 ) s
 ORDER BY height, ord
 LIMIT 1
$$;

CREATE FUNCTION solidity_constructor_args(input bytea) RETURNS bytea
LANGUAGE plpgsql IMMUTABLE PARALLEL SAFE AS $$
DECLARE
 marker bytea := decode('64736f6c6343','hex');
 pos int;
 meta_end int;
 cbor_len int;
 cbor_start int;
BEGIN
 IF input IS NULL OR octet_length(input) < 12 THEN
  RETURN NULL;
 END IF;
 pos := octet_length(input) - octet_length(marker) + 1;
 WHILE pos > 0 LOOP
  EXIT WHEN substring(input FROM pos FOR octet_length(marker)) = marker;
  pos := pos - 1;
 END LOOP;
 IF pos <= 0 OR get_byte(input, pos + 5) <> 67 OR octet_length(input) < pos + 11 THEN
  RETURN NULL;
 END IF;
 meta_end := pos + 11;
 cbor_len := get_byte(input, pos + 9) * 256 + get_byte(input, pos + 10);
 cbor_start := meta_end - 2 - cbor_len;
 IF cbor_len < octet_length(marker) OR cbor_start < 0
    OR position(marker IN substring(input FROM cbor_start + 1 FOR cbor_len)) = 0 THEN
  RETURN NULL;
 END IF;
 IF meta_end = octet_length(input) THEN
  RETURN NULL;
 END IF;
 RETURN substring(input FROM meta_end + 1);
END $$;

REVOKE ALL ON FUNCTION contract_creation_input(bytea), solidity_constructor_args(bytea) FROM PUBLIC;
