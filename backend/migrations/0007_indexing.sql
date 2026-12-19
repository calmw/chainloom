-- Only the session owning the chain writer advisory lock may mutate ranges.
CREATE FUNCTION publish_height(n bigint, parent bytea, tip bytea) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE gap missing_ranges%ROWTYPE; left_seg coverage%ROWTYPE; right_seg coverage%ROWTYPE;
BEGIN
 DELETE FROM missing_ranges WHERE int8range(lo,hi,'[]') @> n RETURNING * INTO gap;
 IF NOT FOUND THEN RAISE EXCEPTION 'height % not reserved',n; END IF;
 IF gap.lo<n THEN
  INSERT INTO missing_ranges SELECT gap.lo,n-1,gap.priority,gap.epoch,gap.lease_token,gap.lease_until,
    gap.attempts,gap.created_at,gap.retry_at,gap.paused,gap.last_error;
 END IF;
 IF gap.hi>n THEN
  INSERT INTO missing_ranges SELECT n+1,gap.hi,gap.priority,gap.epoch,gap.lease_token,gap.lease_until,
    gap.attempts,gap.created_at,gap.retry_at,gap.paused,gap.last_error;
 END IF;
 DELETE FROM coverage WHERE hi=n-1 RETURNING * INTO left_seg;
 DELETE FROM coverage WHERE lo=n+1 RETURNING * INTO right_seg;
 IF left_seg.tip_hash<>parent OR right_seg.parent_hash<>tip THEN
  RAISE EXCEPTION 'conflicting neighbor at height %',n;
 END IF;
 INSERT INTO coverage VALUES(coalesce(left_seg.lo,n),coalesce(right_seg.hi,n),
  coalesce(left_seg.parent_hash,parent),coalesce(right_seg.tip_hash,tip));
 UPDATE chain_state SET
  coverage_revision=coverage_revision+CASE WHEN live_height>n THEN 1 ELSE 0 END,
  live_hash=CASE WHEN live_height IS NULL OR n>live_height THEN tip ELSE live_hash END,
  live_height=greatest(n,live_height),
  complete_through=(SELECT hi FROM coverage WHERE lo=start_height),updated_at=now();
END $$;
CREATE INDEX coverage_high ON coverage(hi);

CREATE FUNCTION rewind_chain(ancestor bigint) RETURNS void LANGUAGE plpgsql AS $$
DECLARE anchor bytea;
BEGIN
 SELECT hash INTO STRICT anchor FROM blocks WHERE height=ancestor AND canonical;
 UPDATE jobs SET state='cancelled',lease_token=NULL,lease_until=NULL
 WHERE block_hash IN (SELECT hash FROM blocks WHERE canonical AND height>ancestor);
 DELETE FROM canonical_transactions WHERE block_hash IN
  (SELECT hash FROM blocks WHERE canonical AND height>ancestor);
 UPDATE blocks SET canonical=false WHERE canonical AND height>ancestor;
 DELETE FROM coverage WHERE lo>ancestor;
 UPDATE coverage SET hi=ancestor,tip_hash=anchor WHERE hi>ancestor;
 DELETE FROM missing_ranges WHERE lo>ancestor;
 UPDATE chain_state SET live_height=ancestor,live_hash=anchor,observed_height=ancestor,
  observed_hash=anchor,complete_through=(SELECT hi FROM coverage WHERE lo=start_height),
  epoch=epoch+1,coverage_revision=coverage_revision+1,updated_at=now();
 UPDATE missing_ranges SET epoch=epoch+1,lease_token=NULL,lease_until=NULL;
 UPDATE jobs SET epoch=epoch+1,state='queued',lease_token=NULL,lease_until=NULL WHERE state IN ('leased','queued');
END $$;
