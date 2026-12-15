-- Proof of the exact result the team saw, separate from its bounded display copy.
-- No row for historical reports. Absence never means ready.
CREATE TABLE IF NOT EXISTS task_results (
 team TEXT NOT NULL, node INTEGER NOT NULL, generation INTEGER NOT NULL,
 attempt TEXT NOT NULL, digest TEXT NOT NULL, outcome TEXT NOT NULL
   CHECK(outcome IN ('ready','blocked','unresolved','review_required')),
 commit_id TEXT NOT NULL,
 PRIMARY KEY(team,node,generation),
 FOREIGN KEY(team,node,generation) REFERENCES reports(team,node,generation)
);

-- Only typed, non-authorizing questions have a deadline. An ordinary reply
-- or end closes the timer atomically. No history scan on an idle pass.
CREATE TABLE IF NOT EXISTS routine_questions (
 item INTEGER PRIMARY KEY REFERENCES inbox(seq),
 team TEXT NOT NULL, node INTEGER NOT NULL, generation INTEGER NOT NULL,
 member TEXT NOT NULL, session TEXT NOT NULL, attempt TEXT NOT NULL,
 revision TEXT NOT NULL, recommended TEXT NOT NULL, due_ms INTEGER NOT NULL,
 state TEXT NOT NULL DEFAULT 'waiting', settled_ms INTEGER
);
CREATE INDEX IF NOT EXISTS routine_due ON routine_questions(team,due_ms,item) WHERE state='waiting';
CREATE INDEX IF NOT EXISTS routine_member ON routine_questions(team,member) WHERE state='waiting';
CREATE TRIGGER IF NOT EXISTS routine_closed_v1 AFTER UPDATE OF state ON inbox
 WHEN NEW.state <> 'open' BEGIN
 UPDATE routine_questions SET state='closed' WHERE item=NEW.seq AND state='waiting';
END;
CREATE TRIGGER IF NOT EXISTS routine_team_changed_v1 AFTER UPDATE OF settings,status ON teams
 WHEN NEW.settings <> OLD.settings OR NEW.status <> OLD.status BEGIN
 UPDATE routine_questions SET state='manual' WHERE team=NEW.id AND state='waiting';
END;
CREATE TRIGGER IF NOT EXISTS routine_member_changed_v1 AFTER UPDATE OF state,machine,session_id ON members
 WHEN NEW.state <> OLD.state OR NEW.machine IS NOT OLD.machine OR NEW.session_id IS NOT OLD.session_id BEGIN
 UPDATE routine_questions SET state='manual' WHERE team=NEW.team AND member=NEW.id AND state='waiting';
END;
