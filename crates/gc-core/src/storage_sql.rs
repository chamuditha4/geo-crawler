//! SQL cache storages. Python: `sqlite-cache-storage` / `pg-cache-storage`.
//! Key = `sha256(json.dumps([func_name, key_data]))`, data = `json.dumps(data)` — table-compatible with Python.

use gc_utils::{py_json_dumps, Error, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};

fn make_key(func_name: &str, key: &Value) -> String {
    let v = Value::Array(vec![Value::String(func_name.to_string()), key.clone()]);
    Sha256::digest(py_json_dumps(&v).as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn check_table(name: &str) -> Result<String> {
    if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        Ok(name.to_string())
    } else {
        Err(Error::Value(format!("invalid table name: {name:?}")))
    }
}

#[cfg(feature = "sqlite")]
pub use sqlite::SqliteCacheStorage;

#[cfg(feature = "sqlite")]
mod sqlite {
    use super::*;
    use crate::cache::CacheStorage;
    use async_trait::async_trait;
    use std::time::Duration;

    /// Python: `SqliteCacheStorage(db_path='cache.db', table_name='botasaurus_cache')`.
    #[derive(Debug, Clone)]
    pub struct SqliteCacheStorage {
        db_path: String,
        table: String,
    }

    fn db(e: rusqlite::Error) -> Error {
        Error::Runtime(format!("sqlite: {e}"))
    }

    impl SqliteCacheStorage {
        pub fn new(db_path: impl Into<String>, table_name: &str) -> Result<Self> {
            let s = Self {
                db_path: db_path.into(),
                table: check_table(table_name)?,
            };
            let c = s.conn()?;
            c.execute_batch(&format!(
                "CREATE TABLE IF NOT EXISTS {} (key CHAR(64) PRIMARY KEY, data TEXT, created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP)",
                s.table
            ))
            .map_err(db)?;
            Ok(s)
        }
        pub fn default_table(db_path: impl Into<String>) -> Result<Self> {
            Self::new(db_path, "botasaurus_cache")
        }
        fn conn(&self) -> Result<rusqlite::Connection> {
            rusqlite::Connection::open(&self.db_path).map_err(db)
        }
    }

    #[async_trait]
    impl CacheStorage for SqliteCacheStorage {
        async fn get(
            &self,
            func_name: &str,
            key: &Value,
            expires_in: Option<Duration>,
        ) -> Result<Option<Value>> {
            let (this, key) = (self.clone(), make_key(func_name, key));
            tokio::task::spawn_blocking(move || -> Result<Option<Value>> {
                let c = this.conn()?;
                let row: Option<String> = if let Some(ttl) = expires_in {
                    let r = c
                        .query_row(
                            &format!(
                                "SELECT data FROM {} WHERE key = ?1 AND created_at > datetime('now', ?2)",
                                this.table
                            ),
                            rusqlite::params![key, format!("-{} seconds", ttl.as_secs())],
                            |r| r.get(0),
                        )
                        .ok();
                    if r.is_none() {
                        c.execute(&format!("DELETE FROM {} WHERE key = ?1", this.table), [&key]).map_err(db)?;
                        return Ok(None);
                    }
                    r
                } else {
                    c.query_row(&format!("SELECT data FROM {} WHERE key = ?1", this.table), [&key], |r| r.get(0)).ok()
                };
                row.map(|s| serde_json::from_str(&s).map_err(Error::from)).transpose()
            })
            .await
            .map_err(|e| Error::Runtime(e.to_string()))?
        }

        async fn put(&self, func_name: &str, key: &Value, data: &Value) -> Result<()> {
            let (this, key, body) = (self.clone(), make_key(func_name, key), py_json_dumps(data));
            tokio::task::spawn_blocking(move || {
                this.conn()?
                    .execute(
                        &format!(
                            "INSERT INTO {} (key, data, created_at) VALUES (?1, ?2, CURRENT_TIMESTAMP) \
                             ON CONFLICT (key) DO UPDATE SET data = excluded.data, created_at = CURRENT_TIMESTAMP",
                            this.table
                        ),
                        rusqlite::params![key, body],
                    )
                    .map_err(db)?;
                Ok(())
            })
            .await
            .map_err(|e| Error::Runtime(e.to_string()))?
        }

        async fn delete(&self, func_name: &str, key: &Value) -> Result<()> {
            let (this, key) = (self.clone(), make_key(func_name, key));
            tokio::task::spawn_blocking(move || {
                this.conn()?
                    .execute(
                        &format!("DELETE FROM {} WHERE key = ?1", this.table),
                        [&key],
                    )
                    .map_err(db)?;
                Ok(())
            })
            .await
            .map_err(|e| Error::Runtime(e.to_string()))?
        }
    }
}

#[cfg(feature = "postgres")]
pub use postgres::PostgresCacheStorage;

#[cfg(feature = "postgres")]
mod postgres {
    use super::*;
    use crate::cache::CacheStorage;
    use async_trait::async_trait;
    use std::time::Duration;
    use tokio_postgres::{Client, NoTls};

    /// Python: `PostgresCacheStorage(host, port, username, password, db_name, table_name)`.
    /// Connections are plaintext (`NoTls`); use a local/VPC database or a TLS-terminating proxy.
    #[derive(Debug, Clone)]
    pub struct PostgresCacheStorage {
        host: String,
        port: u16,
        user: String,
        password: String,
        db_name: String,
        table: String,
    }

    fn db(e: tokio_postgres::Error) -> Error {
        Error::Runtime(format!("postgres: {e}"))
    }

    impl PostgresCacheStorage {
        /// Creates the database and table if they do not exist (like Python).
        pub async fn new(
            host: &str,
            port: u16,
            username: &str,
            password: &str,
            db_name: &str,
            table_name: &str,
        ) -> Result<Self> {
            let s = Self {
                host: host.into(),
                port,
                user: username.into(),
                password: password.into(),
                db_name: check_table(db_name)?,
                table: check_table(table_name)?,
            };
            let admin = s.connect("postgres").await?;
            let exists = admin
                .query_opt(
                    "SELECT 1 FROM pg_database WHERE datname = $1",
                    &[&s.db_name],
                )
                .await
                .map_err(db)?;
            if exists.is_none() {
                admin
                    .batch_execute(&format!("CREATE DATABASE \"{}\"", s.db_name))
                    .await
                    .map_err(db)?;
            }
            let c = s.connect(&s.db_name).await?;
            c.batch_execute(&format!(
                "CREATE TABLE IF NOT EXISTS {} (key CHAR(64) PRIMARY KEY, data TEXT, created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP)",
                s.table
            ))
            .await
            .map_err(db)?;
            Ok(s)
        }

        async fn connect(&self, dbname: &str) -> Result<Client> {
            let mut cfg = tokio_postgres::Config::new();
            cfg.host(&self.host)
                .port(self.port)
                .user(&self.user)
                .password(&self.password)
                .dbname(dbname);
            let (client, conn) = cfg.connect(NoTls).await.map_err(db)?;
            tokio::spawn(async move {
                let _ = conn.await;
            });
            Ok(client)
        }

        /// Python: `clear()` — delete every entry.
        pub async fn clear(&self) -> Result<()> {
            self.connect(&self.db_name)
                .await?
                .batch_execute(&format!("DELETE FROM {}", self.table))
                .await
                .map_err(db)
        }
    }

    #[async_trait]
    impl CacheStorage for PostgresCacheStorage {
        async fn get(
            &self,
            func_name: &str,
            key: &Value,
            expires_in: Option<Duration>,
        ) -> Result<Option<Value>> {
            let key = make_key(func_name, key);
            let c = self.connect(&self.db_name).await?;
            let row = match expires_in {
                Some(ttl) => {
                    let r = c
                        .query_opt(
                            &format!(
                                "SELECT data FROM {} WHERE key = $1 AND created_at > NOW() - make_interval(secs => $2)",
                                self.table
                            ),
                            &[&key, &ttl.as_secs_f64()],
                        )
                        .await
                        .map_err(db)?;
                    if r.is_none() {
                        c.execute(
                            &format!("DELETE FROM {} WHERE key = $1", self.table),
                            &[&key],
                        )
                        .await
                        .map_err(db)?;
                        return Ok(None);
                    }
                    r
                }
                None => c
                    .query_opt(
                        &format!("SELECT data FROM {} WHERE key = $1", self.table),
                        &[&key],
                    )
                    .await
                    .map_err(db)?,
            };
            row.map(|r| serde_json::from_str::<Value>(r.get::<_, &str>(0)).map_err(Error::from))
                .transpose()
        }

        async fn put(&self, func_name: &str, key: &Value, data: &Value) -> Result<()> {
            let (key, body) = (make_key(func_name, key), py_json_dumps(data));
            self.connect(&self.db_name)
                .await?
                .execute(
                    &format!(
                        "INSERT INTO {} (key, data, created_at) VALUES ($1, $2, CURRENT_TIMESTAMP) \
                         ON CONFLICT (key) DO UPDATE SET data = EXCLUDED.data, created_at = CURRENT_TIMESTAMP",
                        self.table
                    ),
                    &[&key, &body],
                )
                .await
                .map_err(db)?;
            Ok(())
        }

        async fn delete(&self, func_name: &str, key: &Value) -> Result<()> {
            let key = make_key(func_name, key);
            self.connect(&self.db_name)
                .await?
                .execute(
                    &format!("DELETE FROM {} WHERE key = $1", self.table),
                    &[&key],
                )
                .await
                .map_err(db)?;
            Ok(())
        }
    }
}
