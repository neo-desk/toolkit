//! An instance's run log: every run, every value a node gave and every
//! task with what it was given and what came of it, in SQLite. It is what
//! a run resumes from after the runtime stops, and the record of what a
//! flow did.

use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::value::V;

/// What a node gave at one firing, by output port.
pub type Outputs = BTreeMap<String, V>;

pub fn outputs_json(o: &Outputs) -> Value {
    Value::Object(o.iter().map(|(k, v)| (k.clone(), v.to_json())).collect())
}

pub fn outputs_from(v: &Value) -> Outputs {
    v.as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), V::from_json(v))).collect()).unwrap_or_default()
}

#[derive(Clone, Debug, PartialEq)]
pub struct RunRow {
    pub id: i64,
    pub trigger: String,
    pub input: V,
    pub state: String,
    pub reason: Option<String>,
    pub started: f64,
    pub ended: Option<f64>,
}

impl RunRow {
    pub fn to_json(&self) -> Value {
        json!({ "run": self.id, "trigger": self.trigger, "state": self.state, "reason": self.reason, "started": self.started, "ended": self.ended })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TaskRow {
    pub attempt: i64,
    /// started, done, failed, dropped or cancelled.
    pub state: String,
    pub result: Option<Outputs>,
    pub pid: Option<i64>,
    pub argv: Option<Value>,
}

pub struct Log {
    db: Connection,
}

pub fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

fn err(e: rusqlite::Error) -> String {
    format!("the run log: {e}")
}

impl Log {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("could not make {}: {e}", dir.display()))?;
        }
        Self::with(Connection::open(path).map_err(err)?)
    }

    pub fn memory() -> Result<Self, String> {
        Self::with(Connection::open_in_memory().map_err(err)?)
    }

    fn with(db: Connection) -> Result<Self, String> {
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS runs (id INTEGER PRIMARY KEY, trigger TEXT NOT NULL, input TEXT NOT NULL, state TEXT NOT NULL, reason TEXT, started REAL NOT NULL, ended REAL);
             CREATE TABLE IF NOT EXISTS firings (run INTEGER NOT NULL, node TEXT NOT NULL, n INTEGER NOT NULL, outputs TEXT NOT NULL, at REAL NOT NULL, PRIMARY KEY (run, node, n));
             CREATE TABLE IF NOT EXISTS tasks (run INTEGER NOT NULL, node TEXT NOT NULL, n INTEGER NOT NULL, attempt INTEGER NOT NULL, state TEXT NOT NULL, inputs TEXT NOT NULL, result TEXT, pid INTEGER, argv TEXT, started REAL NOT NULL, ended REAL, PRIMARY KEY (run, node, n));
             CREATE TABLE IF NOT EXISTS state (node TEXT NOT NULL, port TEXT NOT NULL, value TEXT NOT NULL, PRIMARY KEY (node, port));",
        )
        .map_err(err)?;
        Ok(Self { db })
    }

    pub fn start_run(&self, trigger: &str, input: &V) -> Result<i64, String> {
        self.db.execute("INSERT INTO runs (trigger, input, state, started) VALUES (?1, ?2, 'running', ?3)", params![trigger, input.to_json().to_string(), now()]).map_err(err)?;
        Ok(self.db.last_insert_rowid())
    }

    pub fn end_run(&self, run: i64, state: &str, reason: Option<&str>) -> Result<(), String> {
        self.db.execute("UPDATE runs SET state = ?2, reason = ?3, ended = ?4 WHERE id = ?1", params![run, state, reason, now()]).map_err(err).map(drop)
    }

    fn row(r: &rusqlite::Row) -> rusqlite::Result<RunRow> {
        let input: String = r.get(2)?;
        Ok(RunRow {
            id: r.get(0)?,
            trigger: r.get(1)?,
            input: V::from_json(&serde_json::from_str(&input).unwrap_or(Value::Null)),
            state: r.get(3)?,
            reason: r.get(4)?,
            started: r.get(5)?,
            ended: r.get(6)?,
        })
    }

    /// Runs left running, as by a runtime that stopped: oldest first.
    pub fn running(&self) -> Result<Vec<RunRow>, String> {
        let mut q = self.db.prepare("SELECT id, trigger, input, state, reason, started, ended FROM runs WHERE state = 'running' ORDER BY id").map_err(err)?;
        q.query_map([], Self::row).map_err(err)?.collect::<Result<_, _>>().map_err(err)
    }

    /// The latest runs, newest first.
    pub fn runs(&self, limit: usize) -> Result<Vec<RunRow>, String> {
        let mut q = self.db.prepare("SELECT id, trigger, input, state, reason, started, ended FROM runs ORDER BY id DESC LIMIT ?1").map_err(err)?;
        q.query_map([limit as i64], Self::row).map_err(err)?.collect::<Result<_, _>>().map_err(err)
    }

    pub fn run(&self, id: i64) -> Result<Option<RunRow>, String> {
        self.db.query_row("SELECT id, trigger, input, state, reason, started, ended FROM runs WHERE id = ?1", [id], Self::row).optional().map_err(err)
    }

    pub fn firing(&self, run: i64, node: &str, n: u32) -> Result<Option<Outputs>, String> {
        let got: Option<String> = self.db.query_row("SELECT outputs FROM firings WHERE run = ?1 AND node = ?2 AND n = ?3", params![run, node, n], |r| r.get(0)).optional().map_err(err)?;
        Ok(got.map(|s| outputs_from(&serde_json::from_str(&s).unwrap_or(Value::Null))))
    }

    pub fn save_firing(&self, run: i64, node: &str, n: u32, outputs: &Outputs) -> Result<(), String> {
        self.db
            .execute("INSERT OR REPLACE INTO firings (run, node, n, outputs, at) VALUES (?1, ?2, ?3, ?4, ?5)", params![run, node, n, outputs_json(outputs).to_string(), now()])
            .map_err(err)
            .map(drop)
    }

    pub fn task(&self, run: i64, node: &str, n: u32) -> Result<Option<TaskRow>, String> {
        self.db
            .query_row("SELECT attempt, state, result, pid, argv FROM tasks WHERE run = ?1 AND node = ?2 AND n = ?3", params![run, node, n], |r| {
                let result: Option<String> = r.get(2)?;
                let argv: Option<String> = r.get(4)?;
                Ok(TaskRow {
                    attempt: r.get(0)?,
                    state: r.get(1)?,
                    result: result.map(|s| outputs_from(&serde_json::from_str(&s).unwrap_or(Value::Null))),
                    pid: r.get(3)?,
                    argv: argv.and_then(|s| serde_json::from_str(&s).ok()),
                })
            })
            .optional()
            .map_err(err)
    }

    /// Written before the task does anything, so a runtime that stops while
    /// it runs knows that it was under way.
    pub fn task_started(&self, run: i64, node: &str, n: u32, attempt: i64, inputs: &Value) -> Result<(), String> {
        self.db
            .execute(
                "INSERT OR REPLACE INTO tasks (run, node, n, attempt, state, inputs, result, pid, argv, started, ended) VALUES (?1, ?2, ?3, ?4, 'started', ?5, NULL, NULL, NULL, ?6, NULL)",
                params![run, node, n, attempt, inputs.to_string(), now()],
            )
            .map_err(err)
            .map(drop)
    }

    /// The process a program task started, to stop it if a runtime that
    /// stopped left it running.
    pub fn task_process(&self, run: i64, node: &str, n: u32, pid: u32, argv: &Value) -> Result<(), String> {
        self.db.execute("UPDATE tasks SET pid = ?4, argv = ?5 WHERE run = ?1 AND node = ?2 AND n = ?3", params![run, node, n, pid, argv.to_string()]).map_err(err).map(drop)
    }

    pub fn task_ended(&self, run: i64, node: &str, n: u32, state: &str, result: Option<&Outputs>) -> Result<(), String> {
        self.db
            .execute("UPDATE tasks SET state = ?4, result = ?5, ended = ?6 WHERE run = ?1 AND node = ?2 AND n = ?3", params![run, node, n, state, result.map(|r| outputs_json(r).to_string()), now()])
            .map_err(err)
            .map(drop)
    }

    pub fn save_state(&self, node: &str, port: &str, v: &V) -> Result<(), String> {
        self.db.execute("INSERT OR REPLACE INTO state (node, port, value) VALUES (?1, ?2, ?3)", params![node, port, v.to_json().to_string()]).map_err(err).map(drop)
    }

    pub fn load_state(&self) -> Result<Vec<(String, String, V)>, String> {
        let mut q = self.db.prepare("SELECT node, port, value FROM state").map_err(err)?;
        q.query_map([], |r| {
            let v: String = r.get(2)?;
            Ok((r.get(0)?, r.get(1)?, V::from_json(&serde_json::from_str(&v).unwrap_or(Value::Null))))
        })
        .map_err(err)?
        .collect::<Result<_, _>>()
        .map_err(err)
    }

    /// Everything about one run, for `neo flow log`.
    pub fn detail(&self, run: i64) -> Result<Value, String> {
        let Some(r) = self.run(run)? else { return Err(format!("there is no run {run}")) };
        let mut q = self.db.prepare("SELECT node, n, outputs, at FROM firings WHERE run = ?1 ORDER BY at, node, n").map_err(err)?;
        let firings: Vec<Value> = q
            .query_map([run], |row| {
                let o: String = row.get(2)?;
                Ok(json!({ "node": row.get::<_, String>(0)?, "n": row.get::<_, i64>(1)?, "outputs": serde_json::from_str::<Value>(&o).unwrap_or(Value::Null), "at": row.get::<_, f64>(3)? }))
            })
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err)?;
        let mut q = self.db.prepare("SELECT node, n, attempt, state, inputs, result, started, ended FROM tasks WHERE run = ?1 ORDER BY started").map_err(err)?;
        let tasks: Vec<Value> = q
            .query_map([run], |row| {
                let inputs: String = row.get(4)?;
                let result: Option<String> = row.get(5)?;
                Ok(json!({
                    "node": row.get::<_, String>(0)?, "n": row.get::<_, i64>(1)?, "attempt": row.get::<_, i64>(2)?, "state": row.get::<_, String>(3)?,
                    "inputs": serde_json::from_str::<Value>(&inputs).unwrap_or(Value::Null),
                    "result": result.and_then(|s| serde_json::from_str::<Value>(&s).ok()),
                    "started": row.get::<_, f64>(6)?, "ended": row.get::<_, Option<f64>>(7)?,
                }))
            })
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err)?;
        let mut out = r.to_json();
        out["input"] = r.input.to_json();
        out["firings"] = json!(firings);
        out["tasks"] = json!(tasks);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_firings_and_tasks_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x/runs.sqlite");
        {
            let log = Log::open(&path).unwrap();
            let run = log.start_run("go", &V::trusted(json!({ "a": 1 }))).unwrap();
            log.save_firing(run, "m", 0, &Outputs::from([("out".to_owned(), V::untrusted(json!(2), "app"))])).unwrap();
            log.task_started(run, "p", 0, 1, &json!({ "x": 1 })).unwrap();
            log.task_process(run, "p", 0, 42, &json!(["sleep", "1"])).unwrap();
            log.save_state("count", "value", &V::trusted(json!(3))).unwrap();
        }
        // Opened again, as after a restart.
        let log = Log::open(&path).unwrap();
        let running = log.running().unwrap();
        assert_eq!(running.len(), 1);
        let run = running[0].id;
        assert_eq!(running[0].input.data, json!({ "a": 1 }));
        assert_eq!(log.firing(run, "m", 0).unwrap().unwrap()["out"], V::untrusted(json!(2), "app"));
        assert_eq!(log.firing(run, "m", 1).unwrap(), None);
        let t = log.task(run, "p", 0).unwrap().unwrap();
        assert_eq!((t.state.as_str(), t.pid, t.argv), ("started", Some(42), Some(json!(["sleep", "1"]))));
        log.task_ended(run, "p", 0, "done", Some(&Outputs::from([("exit".to_owned(), V::untrusted(json!(0), "p"))]))).unwrap();
        assert_eq!(log.task(run, "p", 0).unwrap().unwrap().result.unwrap()["exit"].data, json!(0));
        log.end_run(run, "done", None).unwrap();
        assert!(log.running().unwrap().is_empty());
        assert_eq!(log.load_state().unwrap()[0].2.data, json!(3));
        let d = log.detail(run).unwrap();
        assert_eq!((d["state"].clone(), d["firings"][0]["node"].clone(), d["tasks"][0]["state"].clone()), (json!("done"), json!("m"), json!("done")));
    }
}
