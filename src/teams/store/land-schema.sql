-- Additive, immutable audit beside the existing verdict rows. No backfill
-- promotes old Land history to a qualified receipt.
CREATE TABLE IF NOT EXISTS land_receipts (
 seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE,
 team TEXT NOT NULL, node INTEGER NOT NULL, generation INTEGER NOT NULL,
 data TEXT NOT NULL CHECK(length(CAST(data AS BLOB))<=65536 AND json_valid(data)),
 witness TEXT NOT NULL CHECK(length(CAST(witness AS BLOB))<=16384 AND json_valid(witness)),
 UNIQUE(id,team,node,generation),
 FOREIGN KEY(team,node) REFERENCES node_identity(team,id)
);
CREATE INDEX IF NOT EXISTS land_receipts_stage ON land_receipts(team,node,generation,seq);
CREATE TABLE IF NOT EXISTS land_verdict_receipts (
 team TEXT NOT NULL, node INTEGER NOT NULL, generation INTEGER NOT NULL,
 receipt TEXT NOT NULL, checked_local_at_ms INTEGER NOT NULL CHECK(checked_local_at_ms>=0),
 PRIMARY KEY(team,node,generation),
 FOREIGN KEY(receipt,team,node,generation) REFERENCES land_receipts(id,team,node,generation)
);
-- REPLACE's implicit DELETE need not run DELETE triggers. Refuse every
-- conflicting insert before it can replace an audit, including rowid aliases.
CREATE TRIGGER IF NOT EXISTS land_receipts_no_replace BEFORE INSERT ON land_receipts
WHEN EXISTS(SELECT 1 FROM land_receipts WHERE id=NEW.id OR seq=NEW.seq)
BEGIN SELECT RAISE(ABORT,'Land receipts are immutable.'); END;
CREATE TRIGGER IF NOT EXISTS land_verdict_receipts_no_replace BEFORE INSERT ON land_verdict_receipts
WHEN EXISTS(SELECT 1 FROM land_verdict_receipts
 WHERE (team=NEW.team AND node=NEW.node AND generation=NEW.generation) OR rowid=NEW.rowid)
BEGIN SELECT RAISE(ABORT,'Land verdict receipt bindings are immutable.'); END;
CREATE TRIGGER IF NOT EXISTS land_receipts_no_update BEFORE UPDATE ON land_receipts
BEGIN SELECT RAISE(ABORT,'Land receipts are immutable.'); END;
CREATE TRIGGER IF NOT EXISTS land_receipts_no_delete BEFORE DELETE ON land_receipts
BEGIN SELECT RAISE(ABORT,'Land receipts are immutable.'); END;
CREATE TRIGGER IF NOT EXISTS land_verdict_receipts_no_update BEFORE UPDATE ON land_verdict_receipts
BEGIN SELECT RAISE(ABORT,'Land verdict receipt bindings are immutable.'); END;
CREATE TRIGGER IF NOT EXISTS land_verdict_receipts_no_delete BEFORE DELETE ON land_verdict_receipts
BEGIN SELECT RAISE(ABORT,'Land verdict receipt bindings are immutable.'); END;
