-- An owner card has one immutable question. Only its settlement changes.
-- Do not infer opt-in, IDs, recommendations or timers for any existing card.
CREATE TABLE IF NOT EXISTS implementation_choices (
 seq INTEGER PRIMARY KEY REFERENCES cards(seq),
 team TEXT NOT NULL, node INTEGER NOT NULL, generation INTEGER NOT NULL,
 task_uuid TEXT NOT NULL, attempt TEXT NOT NULL, revision TEXT NOT NULL,
 holder TEXT NOT NULL, session TEXT NOT NULL, lead_session TEXT NOT NULL,
 question TEXT NOT NULL, opened_ms INTEGER NOT NULL, due_ms INTEGER,
 state TEXT NOT NULL CHECK(state IN ('waiting','manual','answered','superseded')),
 chosen_id TEXT, source TEXT CHECK(source IN ('person','team_policy')), settled_ms INTEGER,
 CHECK(state <> 'waiting' OR due_ms IS NOT NULL),
 CHECK((state='answered') = (chosen_id IS NOT NULL)),
 CHECK((state='answered') = (source IS NOT NULL)),
 CHECK((state='answered') = (settled_ms IS NOT NULL))
);
CREATE UNIQUE INDEX IF NOT EXISTS choice_open ON implementation_choices(team,node)
 WHERE state IN ('waiting','manual');
CREATE INDEX IF NOT EXISTS choice_due ON implementation_choices(team,due_ms,seq) WHERE state='waiting';
CREATE INDEX IF NOT EXISTS choice_team ON implementation_choices(team,seq);
CREATE INDEX IF NOT EXISTS choice_pending ON implementation_choices(team,seq) WHERE state IN ('waiting','manual');
CREATE INDEX IF NOT EXISTS choice_node ON implementation_choices(team,node,seq);
CREATE INDEX IF NOT EXISTS choice_holder ON implementation_choices(team,node,generation,holder,session,seq);
CREATE VIEW IF NOT EXISTS pending_choices AS
 SELECT * FROM implementation_choices WHERE state IN ('waiting','manual');

CREATE TRIGGER IF NOT EXISTS choice_immutable_v1 BEFORE UPDATE OF
 seq,team,node,generation,task_uuid,attempt,revision,holder,session,lead_session,question,opened_ms,due_ms
 ON implementation_choices BEGIN SELECT RAISE(ABORT,'Immutable question'); END;
CREATE TRIGGER IF NOT EXISTS choice_settled_v1 BEFORE UPDATE ON implementation_choices
 WHEN OLD.state IN ('answered','superseded') OR NEW.state='waiting'
 BEGIN SELECT RAISE(ABORT,'Choice is no longer pending'); END;
CREATE TRIGGER IF NOT EXISTS choice_team_v1 AFTER UPDATE OF settings,status ON teams
 WHEN NEW.settings <> OLD.settings OR NEW.status <> OLD.status BEGIN
 UPDATE implementation_choices SET state='manual' WHERE team=NEW.id AND state='waiting';
END;
CREATE TRIGGER IF NOT EXISTS choice_member_v1 AFTER UPDATE OF state,machine,session_id ON members
 WHEN NEW.state <> OLD.state OR NEW.machine IS NOT OLD.machine OR NEW.session_id IS NOT OLD.session_id BEGIN
 UPDATE implementation_choices SET state='superseded'
 WHERE team=NEW.team AND state IN ('waiting','manual')
 AND (holder=NEW.id OR NEW.id=(SELECT lead FROM teams WHERE id=NEW.team));
END;
CREATE TRIGGER IF NOT EXISTS choice_node_v1 AFTER UPDATE OF generation,task_stage,task_cancelled,task_revision,hold ON nodes
 WHEN NEW.generation<>OLD.generation OR NEW.task_stage<>'in_progress' OR NEW.task_cancelled OR NEW.hold
 OR NEW.task_revision<>OLD.task_revision BEGIN
 UPDATE implementation_choices SET state='superseded'
 WHERE team=NEW.team AND node=NEW.id AND state IN ('waiting','manual')
 AND (generation<>NEW.generation OR revision<>NEW.task_revision OR NEW.task_stage<>'in_progress' OR NEW.task_cancelled OR NEW.hold);
END;
CREATE TRIGGER IF NOT EXISTS choice_effect_v1 AFTER UPDATE OF state ON effects
 WHEN OLD.state='submitted' AND NEW.state<>'submitted' BEGIN
 UPDATE implementation_choices SET state='superseded'
 WHERE team=NEW.team AND node=NEW.node AND state IN ('waiting','manual') AND attempt=NEW.request_id;
END;
CREATE TRIGGER IF NOT EXISTS choice_decision_v1 AFTER INSERT ON decisions BEGIN
 UPDATE implementation_choices SET state='superseded'
 WHERE team=NEW.team AND node=NEW.node AND state IN ('waiting','manual');
END;
CREATE TRIGGER IF NOT EXISTS choice_stale_v1 AFTER UPDATE OF state ON implementation_choices
 WHEN NEW.state='superseded' BEGIN
 UPDATE cards SET state='closed',decision='stale' WHERE seq=NEW.seq AND state='open';
END;
CREATE TRIGGER IF NOT EXISTS choice_card_v1 AFTER UPDATE OF state ON cards
 WHEN NEW.kind='implementation_choice' AND NEW.state<>'open' BEGIN
 UPDATE implementation_choices SET state='superseded' WHERE seq=NEW.seq AND state IN ('waiting','manual');
END;
