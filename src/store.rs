use crate::{
    editing::{Change, revision},
    wire::{Call, Message, Usage},
    workspace::{FileMeta, Workspace},
};
use anyhow::{Context, Result, ensure};
use fs2::FileExt;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

pub fn id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

#[derive(Clone, Debug, Serialize)]
pub struct Session {
    pub id: String,
    pub title: String,
    pub workspace: String,
    pub model: String,
    pub updated: i64,
    pub draft: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub preview: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextCheckpoint {
    pub first_live_turn: Option<String>,
    pub trimmed_through: usize,
    pub digest: String,
}

pub struct Store {
    db: Connection,
    directory: PathBuf,
}

pub enum Claim {
    Execute,
    Return(Value),
}

struct CheckpointEntry {
    state: String,
    changes: Vec<Change>,
    before_metas: Vec<Option<FileMeta>>,
    after_metas: Vec<Option<FileMeta>>,
}

#[derive(Serialize, Deserialize)]
struct Snapshot {
    path: String,
    before: Option<String>,
    after: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before_mode: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    after_mode: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before_readonly: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    after_readonly: Option<bool>,
}

impl Snapshot {
    fn before_meta(&self) -> Option<FileMeta> {
        (self.before_mode.is_some() || self.before_readonly.is_some()).then_some(FileMeta {
            mode: self.before_mode,
            readonly: self.before_readonly,
        })
    }

    fn after_meta(&self) -> Option<FileMeta> {
        (self.after_mode.is_some() || self.after_readonly.is_some()).then_some(FileMeta {
            mode: self.after_mode,
            readonly: self.after_readonly,
        })
    }
}

impl Store {
    pub fn open(directory: &Path) -> Result<Self> {
        fs::create_dir_all(directory)?;
        let db = Connection::open(directory.join("sessions.db"))?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;",
        )?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        ensure!(
            version <= 4,
            "session database requires a newer Zyra version"
        );
        db.execute_batch(
            "BEGIN IMMEDIATE;
             CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY, title TEXT NOT NULL, workspace TEXT NOT NULL,
                model TEXT NOT NULL, created INTEGER NOT NULL, updated INTEGER NOT NULL,
                draft TEXT NOT NULL DEFAULT '', input_tokens INTEGER NOT NULL DEFAULT 0,
                output_tokens INTEGER NOT NULL DEFAULT 0,
                pinned INTEGER NOT NULL DEFAULT 0,
                archived INTEGER NOT NULL DEFAULT 0,
                tasks TEXT NOT NULL DEFAULT '[]',
                goal TEXT NOT NULL DEFAULT ''
             );
             CREATE INDEX IF NOT EXISTS sessions_activity ON sessions (workspace,updated);
             CREATE TABLE IF NOT EXISTS messages (
                seq INTEGER PRIMARY KEY, session TEXT NOT NULL REFERENCES sessions(id),
                turn TEXT NOT NULL, message TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS messages_session ON messages (session,seq);
             CREATE TABLE IF NOT EXISTS ledger (
                session TEXT NOT NULL, turn TEXT NOT NULL, call TEXT NOT NULL,
                fingerprint TEXT NOT NULL, effect INTEGER NOT NULL, result TEXT,
                started INTEGER NOT NULL, completed INTEGER,
                PRIMARY KEY (session,turn,call)
             );
             CREATE INDEX IF NOT EXISTS ledger_effect ON ledger (session,turn,fingerprint);
             CREATE TABLE IF NOT EXISTS outputs (
                id TEXT PRIMARY KEY, session TEXT NOT NULL, stdout TEXT NOT NULL, stderr TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS blobs (id TEXT PRIMARY KEY, bytes BLOB NOT NULL);
             CREATE TABLE IF NOT EXISTS journals (
                id TEXT PRIMARY KEY, session TEXT NOT NULL, workspace TEXT NOT NULL,
                state TEXT NOT NULL, changes TEXT NOT NULL, created INTEGER NOT NULL,
                origin TEXT
             );
             CREATE INDEX IF NOT EXISTS journals_workspace ON journals (workspace,state,created);
             CREATE TABLE IF NOT EXISTS summaries (
                session TEXT PRIMARY KEY, summary TEXT NOT NULL, updated INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS session_memory (
                session TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
                digest TEXT NOT NULL
             );
             COMMIT;"
        )?;
        if version < 2 {
            let existing: Vec<String> = db
                .prepare("PRAGMA table_info(sessions)")?
                .query_map([], |r| r.get::<_, String>(1))?
                .collect::<rusqlite::Result<_>>()?;
            db.execute_batch("BEGIN IMMEDIATE;")?;
            if !existing.iter().any(|c| c == "pinned") {
                db.execute_batch(
                    "ALTER TABLE sessions ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;",
                )?;
            }
            if !existing.iter().any(|c| c == "archived") {
                db.execute_batch(
                    "ALTER TABLE sessions ADD COLUMN archived INTEGER NOT NULL DEFAULT 0;",
                )?;
            }
            if !existing.iter().any(|c| c == "tasks") {
                db.execute_batch(
                    "ALTER TABLE sessions ADD COLUMN tasks TEXT NOT NULL DEFAULT '[]';",
                )?;
            }
            db.execute_batch("PRAGMA user_version=2; COMMIT;")?;
        }
        if version < 3 {
            db.execute_batch(
                "BEGIN IMMEDIATE;
                 CREATE TABLE IF NOT EXISTS pastes (
                    uid TEXT PRIMARY KEY,
                    session TEXT NOT NULL,
                    seq INTEGER NOT NULL,
                    fingerprint TEXT NOT NULL,
                    content TEXT NOT NULL,
                    line_count INTEGER NOT NULL,
                    char_count INTEGER NOT NULL,
                    byte_size INTEGER NOT NULL,
                    estimated_tokens INTEGER NOT NULL,
                    language TEXT,
                    created_at INTEGER NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS pastes_session ON pastes (session, seq);
                 PRAGMA user_version=3;
                 COMMIT;",
            )?;
        }
        if version < 4 {
            let existing: Vec<String> = db
                .prepare("PRAGMA table_info(sessions)")?
                .query_map([], |r| r.get::<_, String>(1))?
                .collect::<rusqlite::Result<_>>()?;
            db.execute_batch("BEGIN IMMEDIATE;")?;
            if !existing.iter().any(|c| c == "goal") {
                db.execute_batch("ALTER TABLE sessions ADD COLUMN goal TEXT NOT NULL DEFAULT '';")?;
            }
            db.execute_batch("PRAGMA user_version=4; COMMIT;")?;
        }
        Ok(Self {
            db,
            directory: directory.into(),
        })
    }

    fn lock(&self, key: &str) -> Result<File> {
        let name = revision(key.as_bytes());
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.directory.join(format!("{name}.lock")))?;
        FileExt::try_lock_exclusive(&file).context("resource is locked by another Zyra process")?;
        Ok(file)
    }

    pub fn session_lock(&self, session: &str) -> Result<File> {
        self.lock(&format!("session:{session}"))
    }

    fn workspace_lock(&self, workspace: &Workspace) -> Result<File> {
        self.lock(&format!("workspace:{}", workspace.root().display()))
    }

    pub fn create(&self, workspace: &Path, model: &str, title: &str) -> Result<String> {
        self.create_with_memory(workspace, model, title, "")
    }

    pub fn create_with_memory(
        &self,
        workspace: &Path,
        model: &str,
        title: &str,
        digest: &str,
    ) -> Result<String> {
        let session = id();
        let tx = self.db.unchecked_transaction()?;
        tx.execute("INSERT INTO sessions (id,title,workspace,model,created,updated) VALUES (?1,?2,?3,?4,?5,?5)",
            params![session,title,workspace.to_string_lossy(),model,now()])?;
        if !digest.is_empty() {
            tx.execute(
                "INSERT INTO session_memory VALUES (?1,?2)",
                params![session, digest],
            )?;
        }
        tx.commit()?;
        Ok(session)
    }

    pub fn session_memory(&self, session: &str) -> Result<String> {
        Ok(self
            .db
            .query_row(
                "SELECT digest FROM session_memory WHERE session=?1",
                [session],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or_default())
    }

    pub fn recent_workspace_turns(&self, workspace: &Path) -> Result<Vec<(String, Message)>> {
        let mut sessions = self.db.prepare(
            "SELECT s.id FROM sessions s JOIN messages m ON m.session=s.id
             WHERE s.workspace=?1 AND s.archived=0 GROUP BY s.id ORDER BY max(m.seq) DESC LIMIT 3",
        )?;
        let ids = sessions
            .query_map([workspace.to_string_lossy()], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut messages = self.db.prepare(
            "SELECT turn, json_extract(message,'$.role'), substr(json_extract(message,'$.content'),1,1200)
             FROM messages WHERE session=?1 AND (json_extract(message,'$.role')='user' OR
             (json_extract(message,'$.role')='assistant' AND coalesce(json_array_length(message,'$.calls'),0)=0))
             ORDER BY seq DESC LIMIT 32"
        )?;
        let mut history = Vec::new();
        for session in ids.into_iter().rev() {
            let recent = messages
                .query_map([session], |row| {
                    let role: String = row.get(1)?;
                    let content: String = row.get(2)?;
                    Ok((row.get(0)?, Message::new(&role, content)))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            history.extend(recent.into_iter().rev());
        }
        Ok(history)
    }

    pub fn sessions(&self, workspace: Option<&Path>, query: &str) -> Result<Vec<Session>> {
        self.sessions_filtered(workspace, query, false)
    }

    pub fn sessions_filtered(
        &self,
        workspace: Option<&Path>,
        query: &str,
        include_archived: bool,
    ) -> Result<Vec<Session>> {
        let mut stmt = self.db.prepare(
            "SELECT id,title,workspace,model,updated,draft,input_tokens,output_tokens,pinned,archived,
                    COALESCE((SELECT message FROM messages WHERE session=s.id ORDER BY seq ASC LIMIT 1), '')
             FROM sessions s
             WHERE (?1 IS NULL OR workspace=?1)
             AND (?3=1 OR archived=0 OR id=?2)
             AND (?2='' OR instr(lower(title || ' ' || workspace || ' ' || model || ' ' || id),lower(?2))>0
                   OR EXISTS (SELECT 1 FROM messages WHERE session=s.id AND instr(lower(message),lower(?2))>0))
             ORDER BY pinned DESC, updated DESC, rowid DESC LIMIT 100"
        )?;
        Ok(stmt
            .query_map(
                params![
                    workspace.map(|p| p.to_string_lossy()),
                    query,
                    i64::from(include_archived)
                ],
                |r| {
                    let first: String = r.get(10)?;
                    let preview = serde_json::from_str::<Message>(&first)
                        .ok()
                        .map(|m| crate::workspace::preview(m.content.trim(), 80).to_owned())
                        .unwrap_or_default();
                    Ok(Session {
                        id: r.get(0)?,
                        title: r.get(1)?,
                        workspace: r.get(2)?,
                        model: r.get(3)?,
                        updated: r.get(4)?,
                        draft: r.get(5)?,
                        input_tokens: r.get(6)?,
                        output_tokens: r.get(7)?,
                        pinned: r.get::<_, i64>(8)? != 0,
                        archived: r.get::<_, i64>(9)? != 0,
                        preview,
                    })
                },
            )?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn session(&self, session: &str) -> Result<Session> {
        self.sessions_filtered(None, session, true)?
            .into_iter()
            .find(|s| s.id == session)
            .context("session not found")
    }

    pub fn pin(&self, session: &str, pinned: bool) -> Result<()> {
        let count = self.db.execute(
            "UPDATE sessions SET pinned=?2 WHERE id=?1",
            params![session, i64::from(pinned)],
        )?;
        ensure!(count == 1, "session not found");
        Ok(())
    }

    pub fn archive(&self, session: &str, archived: bool) -> Result<()> {
        let count = self.db.execute(
            "UPDATE sessions SET archived=?2,updated=?3 WHERE id=?1",
            params![session, i64::from(archived), now()],
        )?;
        ensure!(count == 1, "session not found");
        Ok(())
    }

    pub fn delete_session(&mut self, session: &str) -> Result<()> {
        let _ = self.session(session)?;
        let _lock = self.session_lock(session)?;
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM messages WHERE session=?1", [session])?;
        tx.execute("DELETE FROM ledger WHERE session=?1", [session])?;
        tx.execute("DELETE FROM outputs WHERE session=?1", [session])?;
        tx.execute("DELETE FROM summaries WHERE session=?1", [session])?;
        tx.execute("DELETE FROM pastes WHERE session=?1", [session])?;
        let deleted = tx.execute("DELETE FROM sessions WHERE id=?1", [session])?;
        ensure!(deleted == 1, "session not found");
        tx.commit()?;
        Ok(())
    }

    pub fn fork(&mut self, session: &str, title: Option<&str>) -> Result<String> {
        let source = self.session(session)?;
        let history = self.history(session)?;
        let tasks = self.tasks(session)?;
        let goal = self.goal(session)?;
        let summary: Option<String> = self
            .db
            .query_row(
                "SELECT summary FROM summaries WHERE session=?1",
                [session],
                |r| r.get(0),
            )
            .optional()?;
        let new_id = id();
        let new_title = title
            .filter(|t| !t.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{} (fork)", source.title));
        let ts = now();
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO sessions (id,title,workspace,model,created,updated,tasks,goal) VALUES (?1,?2,?3,?4,?5,?5,?6,?7)",
            params![
                new_id,
                new_title,
                source.workspace,
                source.model,
                ts,
                serde_json::to_string(&tasks)?,
                goal
            ],
        )?;
        for (turn, message) in history {
            tx.execute(
                "INSERT INTO messages (session,turn,message) VALUES (?1,?2,?3)",
                params![new_id, turn, serde_json::to_string(&message)?],
            )?;
        }
        if let Some(summary) = summary {
            tx.execute(
                "INSERT INTO summaries VALUES (?1,?2,?3)",
                params![new_id, summary, ts],
            )?;
        }
        tx.execute(
            "INSERT INTO session_memory SELECT ?2,digest FROM session_memory WHERE session=?1",
            params![session, new_id],
        )?;
        tx.execute(
            "INSERT INTO pastes (uid,session,seq,fingerprint,content,line_count,char_count,byte_size,estimated_tokens,language,created_at)
             SELECT lower(hex(randomblob(16))),?2,seq,fingerprint,content,line_count,char_count,byte_size,estimated_tokens,language,created_at
             FROM pastes WHERE session=?1",
            params![session, new_id],
        )?;
        tx.commit()?;
        Ok(new_id)
    }

    pub fn save_paste(&self, session: &str, paste: &crate::paste::PersistedPaste) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO pastes (uid,session,seq,fingerprint,content,line_count,char_count,byte_size,estimated_tokens,language,created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                paste.uid,
                session,
                paste.seq as i64,
                paste.fingerprint,
                paste.content,
                paste.line_count as i64,
                paste.char_count as i64,
                paste.byte_size as i64,
                paste.estimated_tokens as i64,
                paste.language,
                paste.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_pastes(&self, session: &str) -> Result<Vec<crate::paste::PersistedPaste>> {
        let mut stmt = self.db.prepare(
            "SELECT uid,seq,fingerprint,content,line_count,char_count,byte_size,estimated_tokens,language,created_at
             FROM pastes WHERE session=?1 ORDER BY seq ASC, rowid ASC",
        )?;
        let rows = stmt.query_map([session], |r| {
            Ok(crate::paste::PersistedPaste {
                uid: r.get(0)?,
                seq: r.get::<_, i64>(1)? as u64,
                fingerprint: r.get(2)?,
                content: r.get(3)?,
                line_count: r.get::<_, i64>(4)? as usize,
                char_count: r.get::<_, i64>(5)? as usize,
                byte_size: r.get::<_, i64>(6)? as usize,
                estimated_tokens: r.get::<_, i64>(7)? as usize,
                language: r.get(8)?,
                created_at: r.get(9)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn update_paste(&self, session: &str, id_or_uid: &str, content: &str) -> Result<bool> {
        let seq = id_or_uid.parse::<i64>().unwrap_or(-1);
        let fp = crate::paste::content_fingerprint(content);
        let lines = crate::paste::count_lines(content) as i64;
        let chars = content.chars().count() as i64;
        let bytes = content.len() as i64;
        let tokens = crate::paste::estimate_tokens(content.len()) as i64;
        let lang = crate::paste::detect_language(content);
        let updated = self.db.execute(
            "UPDATE pastes SET content=?3,fingerprint=?4,line_count=?5,char_count=?6,byte_size=?7,estimated_tokens=?8,language=?9
             WHERE session=?1 AND (uid=?2 OR seq=?10)",
            params![session, id_or_uid, content, fp, lines, chars, bytes, tokens, lang, seq],
        )?;
        Ok(updated > 0)
    }

    pub fn clear_pastes(&self, session: &str) -> Result<()> {
        self.db
            .execute("DELETE FROM pastes WHERE session=?1", [session])?;
        Ok(())
    }

    pub fn tasks(&self, session: &str) -> Result<Vec<Value>> {
        let encoded: String = self
            .db
            .query_row("SELECT tasks FROM sessions WHERE id=?1", [session], |r| {
                r.get(0)
            })
            .context("session not found")?;
        Ok(serde_json::from_str(&encoded).unwrap_or_default())
    }

    pub fn set_tasks(&self, session: &str, tasks: &[Value]) -> Result<()> {
        let count = self.db.execute(
            "UPDATE sessions SET tasks=?2,updated=?3 WHERE id=?1",
            params![session, serde_json::to_string(tasks)?, now()],
        )?;
        ensure!(count == 1, "session not found");
        Ok(())
    }

    pub fn goal(&self, session: &str) -> Result<String> {
        self.db
            .query_row("SELECT goal FROM sessions WHERE id=?1", [session], |r| {
                r.get(0)
            })
            .context("session not found")
    }

    pub fn set_goal(&self, session: &str, goal: &str) -> Result<()> {
        let count = self.db.execute(
            "UPDATE sessions SET goal=?2,updated=?3 WHERE id=?1",
            params![session, goal.trim(), now()],
        )?;
        ensure!(count == 1, "session not found");
        Ok(())
    }

    pub fn set_plan(&self, session: &str, goal: &str, tasks: &[Value]) -> Result<()> {
        let count = self.db.execute(
            "UPDATE sessions SET goal=?2,tasks=?3,updated=?4 WHERE id=?1",
            params![session, goal.trim(), serde_json::to_string(tasks)?, now()],
        )?;
        ensure!(count == 1, "session not found");
        Ok(())
    }

    pub fn rename(&self, session: &str, name: &str) -> Result<()> {
        self.db.execute(
            "UPDATE sessions SET title=?2,updated=?3 WHERE id=?1",
            params![session, name, now()],
        )?;
        Ok(())
    }

    pub fn draft(&self, session: &str, draft: &str) -> Result<()> {
        self.db.execute(
            "UPDATE sessions SET draft=?2 WHERE id=?1",
            params![session, draft],
        )?;
        Ok(())
    }

    pub fn select_model(&self, session: &str, model: &str) -> Result<()> {
        self.db.execute(
            "UPDATE sessions SET model=?2 WHERE id=?1",
            params![session, model],
        )?;
        Ok(())
    }

    pub fn save_compaction(&self, session: &str, checkpoint: &ContextCheckpoint) -> Result<()> {
        self.db.execute("INSERT INTO summaries VALUES (?1,?2,?3) ON CONFLICT(session) DO UPDATE SET summary=excluded.summary,updated=excluded.updated",
            params![session,serde_json::to_string(checkpoint)?,now()])?;
        Ok(())
    }

    pub fn compaction(&self, session: &str) -> Result<Option<ContextCheckpoint>> {
        let stored: Option<String> = self
            .db
            .query_row(
                "SELECT summary FROM summaries WHERE session=?1",
                [session],
                |row| row.get(0),
            )
            .optional()?;
        // Older releases stored a plain text preview without a reusable boundary.
        Ok(stored.and_then(|value| serde_json::from_str(&value).ok()))
    }

    pub fn record(
        &mut self,
        session: &str,
        turn: &str,
        message: &Message,
        usage: Usage,
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO messages (session,turn,message) VALUES (?1,?2,?3)",
            params![session, turn, serde_json::to_string(message)?],
        )?;
        tx.execute(
            "UPDATE sessions SET updated=?2,input_tokens=input_tokens+?3,output_tokens=output_tokens+?4,
             draft=CASE WHEN ?5='user' THEN '' ELSE draft END WHERE id=?1",
            params![session,now(),usage.input as i64,usage.output as i64,message.role]
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn history(&self, session: &str) -> Result<Vec<(String, Message)>> {
        let mut stmt = self
            .db
            .prepare("SELECT turn,message FROM messages WHERE session=?1 ORDER BY seq")?;
        let rows = stmt.query_map([session], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.map(|row| {
            let (turn, encoded) = row?;
            Ok((turn, serde_json::from_str(&encoded)?))
        })
        .collect()
    }

    fn recorded_result(
        &self,
        session: &str,
        turn: &str,
        call: &str,
    ) -> Result<Option<Option<String>>> {
        Ok(self
            .db
            .query_row(
                "SELECT result FROM ledger WHERE session=?1 AND turn=?2 AND call=?3",
                params![session, turn, call],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn recover_messages(&mut self, session: &str) -> Result<Vec<(String, Message)>> {
        let mut history = self.history(session)?;
        let Some(index) = history
            .iter()
            .rposition(|(_, message)| message.role != "tool")
        else {
            return Ok(history);
        };
        let (turn, assistant) = history[index].clone();
        for call in assistant.calls {
            if history[index + 1..]
                .iter()
                .any(|(_, m)| m.call_id.as_deref() == Some(&call.id))
            {
                continue;
            }
            let result = match self.recorded_result(session, &turn, &call.id)? {
                Some(Some(result)) => serde_json::from_str(&result)?,
                Some(None) => {
                    json!({"error":"operation outcome is unknown; examine the workspace or checkpoints before continuing"})
                }
                None => json!({"error":"interrupted before dispatch"}),
            };
            let tool = Message::tool(&call.id, &result);
            self.record(session, &turn, &tool, Usage::default())?;
            history.push((turn.clone(), tool));
        }
        Ok(history)
    }

    pub fn claim(&self, session: &str, turn: &str, call: &Call, effect: bool) -> Result<Claim> {
        let fingerprint = revision(format!("{}:{}", call.name, call.args()?).as_bytes());
        let prior = self
            .db
            .query_row(
                "SELECT fingerprint,result FROM ledger WHERE session=?1 AND turn=?2
             AND (call=?3 OR (?5=1 AND effect=1 AND fingerprint=?4))
             ORDER BY (call=?3) DESC, started DESC LIMIT 1",
                params![session, turn, call.id, fingerprint, effect],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
            )
            .optional()?;
        if let Some((identity, result)) = prior {
            if identity != fingerprint {
                return Ok(Claim::Return(
                    json!({"error":"tool call ID reused with different arguments"}),
                ));
            }
            return Ok(Claim::Return(match result {
                Some(result) => serde_json::from_str(&result)?,
                None => {
                    json!({"error":"previous execution is unresolved; inspect the workspace before reissuing this action"})
                }
            }));
        }
        self.db.execute("INSERT INTO ledger (session,turn,call,fingerprint,effect,started) VALUES (?1,?2,?3,?4,?5,?6)",
            params![session,turn,call.id,fingerprint,effect,now()])?;
        Ok(Claim::Execute)
    }

    pub fn finish(&self, session: &str, turn: &str, call: &str, result: &Value) -> Result<()> {
        self.db.execute(
            "UPDATE ledger SET result=?4,completed=?5 WHERE session=?1 AND turn=?2 AND call=?3",
            params![session, turn, call, result.to_string(), now()],
        )?;
        Ok(())
    }

    pub fn save_output(&self, session: &str, stdout: &str, stderr: &str) -> Result<String> {
        let id = id();
        self.db.execute(
            "INSERT INTO outputs VALUES (?1,?2,?3,?4)",
            params![id, session, stdout, stderr],
        )?;
        Ok(id)
    }

    pub fn output(&self, session: &str, id: &str) -> Result<(String, String)> {
        if id.is_empty() || id == "last" || id == "raw" {
            Ok(self.db.query_row("SELECT stdout,stderr FROM outputs WHERE session=?1 ORDER BY rowid DESC LIMIT 1",
                [session], |r| Ok((r.get(0)?,r.get(1)?))).context("no captured output")?)
        } else {
            Ok(self
                .db
                .query_row(
                    "SELECT stdout,stderr FROM outputs WHERE session=?1 AND id=?2",
                    [session, id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .context("output not found")?)
        }
    }

    pub fn edit(
        &mut self,
        session: &str,
        workspace: &Workspace,
        changes: &[Change],
    ) -> Result<String> {
        let _lock = self.workspace_lock(workspace)?;
        let pending: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM journals WHERE workspace=?1 AND state IN ('pending','conflict'))",
            [workspace.root().to_string_lossy()], |r| r.get(0)
        )?;
        ensure!(
            !pending,
            "workspace has an unresolved checkpoint; use /checkpoints and /rewind"
        );
        self.commit_changes(session, workspace, changes, None)
    }

    fn commit_changes(
        &mut self,
        session: &str,
        workspace: &Workspace,
        changes: &[Change],
        origin: Option<(&str, &str)>,
    ) -> Result<String> {
        ensure!(
            !changes.is_empty() && changes.len() <= 32,
            "expected 1–32 files"
        );
        let mut seen = std::collections::HashSet::new();
        let mut metas = Vec::with_capacity(changes.len());
        for change in changes {
            ensure!(
                seen.insert(change.path.to_lowercase()),
                "duplicate path in changeset"
            );
            ensure!(change.before != change.after, "change has no effect");
            ensure!(
                workspace.state(&change.path)? == change.before,
                "file changed before commit"
            );
            metas.push(workspace.file_meta(&change.path)?);
        }
        let id = id();
        let tx = self.db.transaction()?;
        let mut manifest = Vec::new();
        for (change, meta) in changes.iter().zip(metas.iter()) {
            let put = |data: &Option<Vec<u8>>| -> Result<Option<String>> {
                data.as_ref()
                    .map(|data| {
                        let hash = revision(data);
                        tx.execute(
                            "INSERT OR IGNORE INTO blobs VALUES (?1,?2)",
                            params![hash, data],
                        )?;
                        Ok(hash)
                    })
                    .transpose()
            };
            let (before_mode, before_readonly) =
                meta.map(|m| (m.mode, m.readonly)).unwrap_or((None, None));
            let (after_mode, after_readonly) = if change.after.is_some() {
                (before_mode, before_readonly)
            } else {
                (None, None)
            };
            manifest.push(Snapshot {
                path: change.path.clone(),
                before: put(&change.before)?,
                after: put(&change.after)?,
                before_mode,
                after_mode,
                before_readonly,
                after_readonly,
            });
        }
        tx.execute("INSERT INTO journals (id,session,workspace,state,changes,created,origin) VALUES (?1,?2,?3,'pending',?4,?5,?6)",
            params![id,session,workspace.root().to_string_lossy(),serde_json::to_string(&manifest)?,now(),origin.map(|(id,_)|id)])?;
        tx.commit()?;
        for (index, change) in changes.iter().enumerate() {
            if let Err(error) = workspace.replace(
                &change.path,
                change.before.as_deref(),
                change.after.as_deref(),
            ) {
                let conflict =
                    Self::rollback(workspace, &changes[..=index], &metas[..=index]).is_err();
                self.mark(&id, if conflict { "conflict" } else { "rolled_back" })?;
                return Err(error).with_context(|| format!("checkpoint {id}"));
            }
        }
        let tx = self.db.transaction()?;
        tx.execute(
            "UPDATE journals SET state=?2 WHERE id=?1",
            params![
                id,
                if origin.is_some() {
                    "restore"
                } else {
                    "applied"
                }
            ],
        )?;
        if let Some((original, state)) = origin {
            tx.execute(
                "UPDATE journals SET state=?2 WHERE id=?1",
                params![original, state],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    fn mark(&self, id: &str, state: &str) -> Result<()> {
        self.db.execute(
            "UPDATE journals SET state=?2 WHERE id=?1",
            params![id, state],
        )?;
        Ok(())
    }

    fn rollback(
        workspace: &Workspace,
        changes: &[Change],
        metas: &[Option<FileMeta>],
    ) -> Result<()> {
        for change in changes.iter().rev() {
            let current = workspace.state(&change.path)?;
            if current == change.before {
                continue;
            }
            ensure!(
                current == change.after,
                "external modification conflicts with {}",
                change.path
            );
        }
        for (change, meta) in changes.iter().zip(metas.iter()).rev() {
            if workspace.state(&change.path)? != change.before {
                let was_missing = change.after.is_none();
                workspace.replace(
                    &change.path,
                    change.after.as_deref(),
                    change.before.as_deref(),
                )?;
                if was_missing
                    && change.before.is_some()
                    && let Some(meta) = meta
                {
                    workspace.apply_meta(&change.path, *meta)?;
                }
            }
        }
        Ok(())
    }

    pub fn checkpoints(&self, workspace: &Workspace) -> Result<Vec<Value>> {
        let mut stmt = self.db.prepare(
            "SELECT id,state,changes FROM journals WHERE workspace=?1 ORDER BY rowid DESC LIMIT 30",
        )?;
        let rows = stmt.query_map([workspace.root().to_string_lossy()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        rows.map(|row| {
            let (id,state,manifest) = row?;
            let manifest: Vec<Snapshot> = serde_json::from_str(&manifest)?;
            Ok(json!({"id":id,"state":state,"paths":manifest.into_iter().map(|s|s.path).collect::<Vec<_>>()}))
        }).collect()
    }

    pub fn checkpoint_changes(
        &self,
        workspace: &Workspace,
        id: &str,
    ) -> Result<(String, Vec<Change>)> {
        let entry = self.checkpoint_entries(workspace, id)?;
        Ok((entry.state, entry.changes))
    }

    fn checkpoint_entries(&self, workspace: &Workspace, id: &str) -> Result<CheckpointEntry> {
        let (state, manifest): (String, String) = self
            .db
            .query_row(
                "SELECT state,changes FROM journals WHERE workspace=?1 AND id=?2",
                params![workspace.root().to_string_lossy(), id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .context("checkpoint not found")?;
        let blob = |id: Option<String>| -> Result<Option<Vec<u8>>> {
            id.map(|id| {
                self.db
                    .query_row("SELECT bytes FROM blobs WHERE id=?1", [id], |r| r.get(0))
            })
            .transpose()
            .map_err(Into::into)
        };
        let mut changes = Vec::new();
        let mut before_metas = Vec::new();
        let mut after_metas = Vec::new();
        for s in serde_json::from_str::<Vec<Snapshot>>(&manifest)? {
            before_metas.push(s.before_meta());
            after_metas.push(s.after_meta());
            changes.push(Change {
                path: s.path,
                before: blob(s.before)?,
                after: blob(s.after)?,
            });
        }
        Ok(CheckpointEntry {
            state,
            changes,
            before_metas,
            after_metas,
        })
    }

    pub fn restore(
        &mut self,
        session: &str,
        workspace: &Workspace,
        checkpoint: &str,
        redo: bool,
    ) -> Result<String> {
        let _lock = self.workspace_lock(workspace)?;
        let CheckpointEntry {
            state,
            mut changes,
            before_metas,
            after_metas,
        } = self.checkpoint_entries(workspace, checkpoint)?;
        if matches!(state.as_str(), "pending" | "conflict") && !redo {
            Self::rollback(workspace, &changes, &before_metas)?;
            self.mark(checkpoint, "rolled_back")?;
            return Ok(checkpoint.into());
        }
        if redo {
            ensure!(state == "undone", "checkpoint has not been undone");
        } else {
            ensure!(state == "applied", "checkpoint is not applied");
            for change in &mut changes {
                std::mem::swap(&mut change.before, &mut change.after);
            }
        }
        let target_metas = if redo { after_metas } else { before_metas };
        let restored = self.commit_changes(
            session,
            workspace,
            &changes,
            Some((checkpoint, if redo { "applied" } else { "undone" })),
        )?;
        for (change, meta) in changes.iter().zip(target_metas.iter()) {
            if change.before.is_none()
                && change.after.is_some()
                && let Some(meta) = meta
            {
                workspace.apply_meta(&change.path, *meta)?;
            }
        }
        Ok(restored)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_memory_is_scoped_and_follows_session_forks() {
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let mut store = Store::open(data.path()).unwrap();
        let older = store.create(project.path(), "mock", "Earlier").unwrap();
        let unrelated = store.create(other.path(), "mock", "Other project").unwrap();
        for (id, text) in [(&older, "Project detail"), (&unrelated, "Unrelated detail")] {
            store
                .record(id, id, &Message::new("user", text), Usage::default())
                .unwrap();
        }
        let recent = store.recent_workspace_turns(project.path()).unwrap();
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].1.content, "Project detail");
        let current = store
            .create_with_memory(project.path(), "mock", "Current", "Remember project detail")
            .unwrap();
        assert!(store.history(&current).unwrap().is_empty());
        let fork = store.fork(&current, None).unwrap();
        drop(store);
        let reopened = Store::open(data.path()).unwrap();
        assert_eq!(
            reopened.session_memory(&fork).unwrap(),
            "Remember project detail"
        );
        assert_eq!(
            reopened.session_memory(&current).unwrap(),
            "Remember project detail"
        );
        assert_eq!(reopened.session_memory(&unrelated).unwrap(), "");
    }

    #[test]
    fn compaction_survives_reopening_and_forking_a_session() {
        let data = tempfile::tempdir().unwrap();
        let mut store = Store::open(data.path()).unwrap();
        let session = store.create(data.path(), "mock", "compact").unwrap();
        store
            .record(
                &session,
                "old",
                &Message::new("user", "Original task"),
                Usage::default(),
            )
            .unwrap();
        store
            .record(
                &session,
                "live",
                &Message::new("user", "Current task"),
                Usage::default(),
            )
            .unwrap();
        store
            .db
            .execute(
                "INSERT INTO summaries VALUES (?1, 'legacy digest', 0)",
                [&session],
            )
            .unwrap();
        assert_eq!(store.compaction(&session).unwrap(), None);
        let checkpoint = ContextCheckpoint {
            first_live_turn: Some("live".into()),
            trimmed_through: 0,
            digest: "Earlier task completed.".into(),
        };
        store.save_compaction(&session, &checkpoint).unwrap();
        drop(store);
        let mut reopened = Store::open(data.path()).unwrap();
        assert_eq!(
            reopened.compaction(&session).unwrap().as_ref(),
            Some(&checkpoint)
        );
        let fork = reopened.fork(&session, None).unwrap();
        assert_eq!(
            reopened.compaction(&fork).unwrap().as_ref(),
            Some(&checkpoint)
        );
        assert_eq!(reopened.history(&fork).unwrap().len(), 2);
    }

    #[test]
    fn restores_session_and_refuses_ledger_replay() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let session = store.create(dir.path(), "mock", "test").unwrap();
        let call = Call {
            id: "one".into(),
            name: "edit".into(),
            arguments: r#"{"b":2,"a":1}"#.into(),
        };
        let mut assistant = Message::new("assistant", "");
        assistant.calls.push(call.clone());
        store
            .record(&session, "turn", &assistant, Usage::default())
            .unwrap();
        assert!(matches!(
            store.claim(&session, "turn", &call, true).unwrap(),
            Claim::Execute
        ));
        store
            .finish(&session, "turn", "one", &json!({"ok":true}))
            .unwrap();
        drop(store);
        let mut store = Store::open(dir.path()).unwrap();
        assert_eq!(
            store.recover_messages(&session).unwrap()[1].1.content,
            r#"{"ok":true}"#
        );
        let duplicate = Call {
            id: "two".into(),
            arguments: r#"{"a":1,"b":2}"#.into(),
            ..call
        };
        assert!(matches!(
            store.claim(&session, "turn", &duplicate, true).unwrap(),
            Claim::Return(_)
        ));
    }

    #[test]
    fn checkpoints_preserve_external_changes_and_support_redo() {
        let dir = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let ws = Workspace::open(dir.path(), vec![]).unwrap();
        let mut store = Store::open(data.path()).unwrap();
        let session = store.create(ws.root(), "mock", "test").unwrap();
        fs::write(dir.path().join("a"), "before").unwrap();
        let change = Change {
            path: "a".into(),
            before: Some(b"before".to_vec()),
            after: Some(b"after".to_vec()),
        };
        let cp = store.edit(&session, &ws, &[change]).unwrap();
        fs::write(dir.path().join("a"), "external").unwrap();
        assert!(store.restore(&session, &ws, &cp, false).is_err());
        fs::write(dir.path().join("a"), "after").unwrap();
        store.restore(&session, &ws, &cp, false).unwrap();
        assert_eq!(ws.read("a").unwrap(), b"before");
        store.restore(&session, &ws, &cp, true).unwrap();
        assert_eq!(ws.read("a").unwrap(), b"after");
    }

    #[test]
    fn rollback_restores_sibling_when_a_later_write_fails() {
        let directory = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let ws = Workspace::open(directory.path(), vec![]).unwrap();
        let mut store = Store::open(data.path()).unwrap();
        let session = store.create(ws.root(), "mock", "rollback").unwrap();
        fs::write(directory.path().join("a"), "one").unwrap();
        fs::write(directory.path().join("b"), "two").unwrap();
        let second = directory.path().join("b");
        let original = fs::metadata(&second).unwrap().permissions();
        let mut read_only = original.clone();
        read_only.set_readonly(true);
        fs::set_permissions(&second, read_only).unwrap();
        let result = store.edit(
            &session,
            &ws,
            &[
                Change {
                    path: "a".into(),
                    before: Some(b"one".to_vec()),
                    after: Some(b"new1".to_vec()),
                },
                Change {
                    path: "b".into(),
                    before: Some(b"two".to_vec()),
                    after: Some(b"new2".to_vec()),
                },
            ],
        );
        fs::set_permissions(&second, original).unwrap();
        assert!(result.is_err());
        assert_eq!(ws.read("a").unwrap(), b"one");
        assert_eq!(ws.read("b").unwrap(), b"two");
        assert_eq!(store.checkpoints(&ws).unwrap()[0]["state"], "rolled_back");
    }

    #[test]
    fn recovers_pending_journal_on_explicit_restore_after_reopen() {
        let directory = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let ws = Workspace::open(directory.path(), vec![]).unwrap();
        let mut store = Store::open(data.path()).unwrap();
        let session = store.create(ws.root(), "mock", "recovery").unwrap();
        let change = Change {
            path: "file".into(),
            before: None,
            after: Some(b"new".to_vec()),
        };
        let checkpoint = store
            .edit(&session, &ws, std::slice::from_ref(&change))
            .unwrap();
        store.mark(&checkpoint, "pending").unwrap();
        drop(store);
        let mut reopened = Store::open(data.path()).unwrap();
        assert!(reopened.edit(&session, &ws, &[change]).is_err());
        reopened.restore(&session, &ws, &checkpoint, false).unwrap();
        assert!(ws.state("file").unwrap().is_none());
    }

    #[test]
    fn rollback_refuses_to_clobber_external_edits_on_pending_journal() {
        let directory = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let ws = Workspace::open(directory.path(), vec![]).unwrap();
        let mut store = Store::open(data.path()).unwrap();
        let session = store.create(ws.root(), "mock", "conflict").unwrap();
        fs::write(directory.path().join("a"), "old_a").unwrap();
        fs::write(directory.path().join("b"), "old_b").unwrap();
        let changes = [
            Change {
                path: "a".into(),
                before: Some(b"old_a".to_vec()),
                after: Some(b"new_a".to_vec()),
            },
            Change {
                path: "b".into(),
                before: Some(b"old_b".to_vec()),
                after: Some(b"new_b".to_vec()),
            },
        ];
        let checkpoint = store.edit(&session, &ws, &changes).unwrap();
        store.mark(&checkpoint, "pending").unwrap();
        fs::write(directory.path().join("b"), "external_b").unwrap();
        assert!(store.restore(&session, &ws, &checkpoint, false).is_err());
        assert_eq!(ws.read("a").unwrap(), b"new_a");
        assert_eq!(ws.read("b").unwrap(), b"external_b");
        assert_eq!(store.checkpoints(&ws).unwrap()[0]["state"], "pending");
    }

    #[test]
    fn pending_create_rollback_preserves_externally_created_file() {
        let directory = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let ws = Workspace::open(directory.path(), vec![]).unwrap();
        let mut store = Store::open(data.path()).unwrap();
        let session = store.create(ws.root(), "mock", "create-conflict").unwrap();
        let change = Change {
            path: "created".into(),
            before: None,
            after: Some(b"zyra".to_vec()),
        };
        let checkpoint = store.edit(&session, &ws, &[change]).unwrap();
        store.mark(&checkpoint, "pending").unwrap();
        fs::write(directory.path().join("created"), "user").unwrap();
        assert!(store.restore(&session, &ws, &checkpoint, false).is_err());
        assert_eq!(ws.read("created").unwrap(), b"user");
    }

    #[cfg(unix)]
    #[test]
    fn undo_delete_restores_unix_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let ws = Workspace::open(directory.path(), vec![]).unwrap();
        let mut store = Store::open(data.path()).unwrap();
        let session = store.create(ws.root(), "mock", "perms").unwrap();
        let script = directory.path().join("run.sh");
        fs::write(&script, "#!/bin/sh\necho ok\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let checkpoint = store
            .edit(
                &session,
                &ws,
                &[Change {
                    path: "run.sh".into(),
                    before: Some(b"#!/bin/sh\necho ok\n".to_vec()),
                    after: None,
                }],
            )
            .unwrap();
        store.restore(&session, &ws, &checkpoint, false).unwrap();
        let mode = fs::metadata(&script).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
    }

    #[test]
    fn migrates_v1_database_and_supports_pin_archive_fork_tasks_delete() {
        let data = tempfile::tempdir().unwrap();
        let db = Connection::open(data.path().join("sessions.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE sessions (
                id TEXT PRIMARY KEY, title TEXT NOT NULL, workspace TEXT NOT NULL,
                model TEXT NOT NULL, created INTEGER NOT NULL, updated INTEGER NOT NULL,
                draft TEXT NOT NULL DEFAULT '', input_tokens INTEGER NOT NULL DEFAULT 0,
                output_tokens INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE messages (
                seq INTEGER PRIMARY KEY, session TEXT NOT NULL REFERENCES sessions(id),
                turn TEXT NOT NULL, message TEXT NOT NULL
            );
            INSERT INTO sessions VALUES ('s1','first','/ws','mock',1,1,'',0,0);
            PRAGMA user_version=1;",
        )
        .unwrap();
        drop(db);

        let mut store = Store::open(data.path()).unwrap();
        let s2 = store.create(Path::new("/ws"), "mock", "second").unwrap();
        store
            .record(
                &s2,
                "t1",
                &Message::new("user", "hello world"),
                Usage::default(),
            )
            .unwrap();
        store.pin("s1", true).unwrap();
        let list = store.sessions(Some(Path::new("/ws")), "").unwrap();
        assert_eq!(list[0].id, "s1");
        assert!(list[0].pinned);
        assert_eq!(list[1].preview, "hello world");

        store.archive("s1", true).unwrap();
        let active = store.sessions(Some(Path::new("/ws")), "").unwrap();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, s2);
        let all = store
            .sessions_filtered(Some(Path::new("/ws")), "", true)
            .unwrap();
        assert_eq!(all.len(), 2);

        store
            .set_tasks(&s2, &[json!({"title":"ship","done":false})])
            .unwrap();
        let forked = store.fork(&s2, Some("branch")).unwrap();
        assert_eq!(store.tasks(&forked).unwrap()[0]["title"], "ship");
        store.set_goal(&s2, "Ship v0.3").unwrap();
        let forked_goal = store.fork(&s2, Some("Goal fork")).unwrap();
        assert_eq!(store.goal(&s2).unwrap(), "Ship v0.3");
        assert_eq!(store.goal(&forked_goal).unwrap(), "Ship v0.3");
        assert_eq!(store.history(&forked).unwrap().len(), 1);

        store.delete_session(&forked).unwrap();
        assert!(store.session(&forked).is_err());
    }

    #[test]
    fn crash_injection_recovers_mixed_three_file_transaction() {
        let directory = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let ws = Workspace::open(directory.path(), vec![]).unwrap();
        let mut store = Store::open(data.path()).unwrap();
        let session = store.create(ws.root(), "mock", "crash3").unwrap();
        fs::write(directory.path().join("mod.rs"), "v1").unwrap();
        fs::write(directory.path().join("gone.rs"), "old").unwrap();
        let changes = [
            Change {
                path: "new.rs".into(),
                before: None,
                after: Some(b"created".to_vec()),
            },
            Change {
                path: "mod.rs".into(),
                before: Some(b"v1".to_vec()),
                after: Some(b"v2".to_vec()),
            },
            Change {
                path: "gone.rs".into(),
                before: Some(b"old".to_vec()),
                after: None,
            },
        ];
        // Commit and simulate crash leaving journal pending after partial disk writes.
        let checkpoint = store.edit(&session, &ws, &changes).unwrap();
        store.mark(&checkpoint, "pending").unwrap();
        // Simulate file 3 never having been deleted before crash.
        fs::write(directory.path().join("gone.rs"), "old").unwrap();
        drop(store);

        let mut reopened = Store::open(data.path()).unwrap();
        assert!(reopened.edit(&session, &ws, &changes).is_err());
        reopened.restore(&session, &ws, &checkpoint, false).unwrap();
        assert!(ws.state("new.rs").unwrap().is_none());
        assert_eq!(ws.read("mod.rs").unwrap(), b"v1");
        assert_eq!(ws.read("gone.rs").unwrap(), b"old");
        assert_eq!(
            reopened.checkpoints(&ws).unwrap()[0]["state"],
            "rolled_back"
        );
    }

    #[test]
    fn persists_pastes_across_reopen_fork_and_delete() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(data.path()).unwrap();
        let session = store
            .create(Path::new("/ws"), "mock", "paste-test")
            .unwrap();
        let paste = crate::paste::PersistedPaste {
            uid: "paste-uid-1".into(),
            seq: 1,
            fingerprint: crate::paste::content_fingerprint("line1\nline2\n"),
            content: "line1\nline2\n".into(),
            line_count: 2,
            char_count: 12,
            byte_size: 12,
            estimated_tokens: 4,
            language: Some("rust".into()),
            created_at: 100,
        };
        store.save_paste(&session, &paste).unwrap();
        drop(store);

        let mut reopened = Store::open(data.path()).unwrap();
        let loaded = reopened.list_pastes(&session).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].content, "line1\nline2\n");
        assert!(
            reopened
                .update_paste(&session, "1", "updated\ncontent\n")
                .unwrap()
        );
        assert_eq!(
            reopened.list_pastes(&session).unwrap()[0].content,
            "updated\ncontent\n"
        );

        let forked = reopened.fork(&session, Some("fork")).unwrap();
        assert_eq!(reopened.list_pastes(&forked).unwrap().len(), 1);
        reopened.delete_session(&forked).unwrap();
        assert!(reopened.list_pastes(&forked).unwrap().is_empty());
    }
}
