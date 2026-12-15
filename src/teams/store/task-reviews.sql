-- Only explicit reviewed intake creates a binding. The attempt and the
-- report digest stay in task_results. The full report stays in Tasks.
CREATE TABLE IF NOT EXISTS task_review_bindings (
 team TEXT NOT NULL, node INTEGER NOT NULL, binding TEXT NOT NULL,
 PRIMARY KEY(team,node),
 FOREIGN KEY(team,node) REFERENCES node_identity(team,id)
);
CREATE UNIQUE INDEX IF NOT EXISTS unique_task_review_link
 ON task_review_bindings(json_extract(binding,'$.link'));
CREATE TABLE IF NOT EXISTS task_reviews (
 team TEXT NOT NULL, node INTEGER NOT NULL, generation INTEGER NOT NULL,
 digest TEXT NOT NULL, commit_id TEXT NOT NULL, report_id TEXT NOT NULL,
 attempt TEXT NOT NULL, card INTEGER UNIQUE REFERENCES cards(seq),
 opened_ms INTEGER NOT NULL, verdict TEXT UNIQUE, passed INTEGER,
 actor TEXT, findings TEXT, decided_ms INTEGER,
 PRIMARY KEY(team,node,generation),
 FOREIGN KEY(team,node) REFERENCES task_review_bindings(team,node),
 FOREIGN KEY(team,node,generation) REFERENCES task_results(team,node,generation),
 CHECK((verdict IS NULL AND passed IS NULL AND actor IS NULL AND decided_ms IS NULL)
    OR (verdict IS NOT NULL AND passed IS NOT NULL AND passed IN (0,1)
        AND actor IS NOT NULL AND decided_ms IS NOT NULL))
);
CREATE INDEX IF NOT EXISTS finished_review_stages
 ON stage_tasks(team,target,generation,node) WHERE state='finished';
