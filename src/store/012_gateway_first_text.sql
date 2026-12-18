ALTER TABLE gateway_request ADD COLUMN first_text_ms INTEGER CHECK(first_text_ms>=0);
PRAGMA user_version = 12;
