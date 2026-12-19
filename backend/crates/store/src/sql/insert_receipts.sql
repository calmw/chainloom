INSERT INTO receipts
VALUES($1,$2,$3,$4,$5::text::numeric,$6::text::numeric,$7::text::numeric,$8,$9,$10)
ON CONFLICT DO NOTHING;
