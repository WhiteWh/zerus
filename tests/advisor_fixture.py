"""Seed versioned Advisor settings in an isolated native model fixture."""
from contextlib import closing
import hashlib
import json
import sqlite3
import time
import uuid


def setting(state, record, name):
    database = state / 'advisor-sessions.sqlite3'
    database.touch(mode=0o600, exist_ok=True)
    binding = None if name is None else dict(
        id=str(uuid.uuid4()), machine=str(uuid.uuid4()), at=1,
        authorized_by={'kind': 'person'}, advisor=dict(
            name=name, session_id=str(uuid.uuid4()), run='fixture-run',
            conversation='fixture-conversation', agent='codex', account='native-codex'))
    with closing(sqlite3.connect(database)) as db, db:
        db.execute('CREATE TABLE IF NOT EXISTS advisor_sessions (session_id TEXT PRIMARY KEY, binding TEXT)')
        db.execute('CREATE TABLE IF NOT EXISTS advisor_settings_events (seq INTEGER PRIMARY KEY, requester TEXT)')
        db.execute('INSERT OR REPLACE INTO advisor_sessions VALUES (?,?)',
                   (record['session_id'], json.dumps(binding) if binding else None))
        db.execute('INSERT INTO advisor_settings_events (requester) VALUES (?)', (record['session_id'],))
    return binding


def mark_composer(state, record, request, configuration):
    """Supply the window's original mark before the fixture sends real input."""
    state.chmod(0o700)
    folder = state / 'desktop'
    folder.mkdir(mode=0o700, exist_ok=True)
    database = folder / 'state.sqlite3'
    database.touch(mode=0o600)
    with closing(sqlite3.connect(database)) as db, db:
        db.execute('PRAGMA user_version=43')
        db.execute('CREATE TABLE service (id INTEGER PRIMARY KEY, configuration TEXT)')
        db.execute('INSERT INTO service VALUES (1,?)', (configuration,))
        db.execute('CREATE TABLE desktop_person_marks (request_id TEXT PRIMARY KEY, session TEXT, run_id TEXT,'
                   'conversation_id TEXT, origin TEXT, input_sha256 TEXT, at INTEGER)')
        db.execute('INSERT INTO desktop_person_marks VALUES (?,?,?,?,?,?,?)', (request['request_id'],
                   record['name'], record['run_id'], record['conversation_id'], 'desktop',
                   hashlib.sha256(json.dumps(request).encode()).hexdigest(), int(time.time() * 1000)))
