SELECT id, topic, event, payload
FROM chain_events
WHERE published_at IS NULL
ORDER BY id
LIMIT 64
