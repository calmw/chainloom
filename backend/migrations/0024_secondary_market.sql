-- A missing secondary asset must not fall back to the primary asset's prices.
CREATE TABLE secondary_market_history (LIKE native_market_history INCLUDING ALL);
