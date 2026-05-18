//! SQLite relational storage for orders, execution fills, signals, and account metrics.

use core_types::Symbol;
use rusqlite::{params, Connection, Result};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Error, Debug)]
pub enum DbError {
    #[error("Database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

pub struct SqliteStore {
    conn: Connection,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DbOrder {
    pub order_id: String,
    pub client_oid: String,
    pub symbol: String,
    pub qty: i64,
    pub price: f64,
    pub status: String,
}

impl SqliteStore {
    /// Open or create SQLite persistent database at specified path.
    pub fn open(db_path: &str) -> Result<Self, DbError> {
        let conn = Connection::open(db_path)?;
        let store = Self { conn };
        store.create_tables()?;
        Ok(store)
    }

    /// Open an in-memory SQLite store (ideal for unit testing).
    pub fn open_in_memory() -> Result<Self, DbError> {
        let conn = Connection::open_in_memory()?;
        let store = Self { conn };
        store.create_tables()?;
        Ok(store)
    }

    fn create_tables(&self) -> Result<(), DbError> {
        // 1. Orders table
        self.conn.execute(
            "CREATE TABLE IF NOT EXISTS orders (
                order_id TEXT PRIMARY KEY,
                client_oid TEXT UNIQUE,
                symbol TEXT NOT NULL,
                qty INTEGER NOT NULL,
                price REAL NOT NULL,
                status TEXT NOT NULL
            )",
            [],
        )?;

        // 2. Fills table
        self.conn.execute(
            "CREATE TABLE IF NOT EXISTS fills (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                order_id TEXT NOT NULL,
                symbol TEXT NOT NULL,
                qty INTEGER NOT NULL,
                price REAL NOT NULL,
                ts_ns INTEGER NOT NULL
            )",
            [],
        )?;

        // 3. Signals table
        self.conn.execute(
            "CREATE TABLE IF NOT EXISTS signals (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                symbol TEXT NOT NULL,
                side TEXT NOT NULL,
                confidence REAL NOT NULL,
                ts_ns INTEGER NOT NULL
            )",
            [],
        )?;

        Ok(())
    }

    /// Insert or update an order state.
    pub fn upsert_order(&self, order: &DbOrder) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO orders (order_id, client_oid, symbol, qty, price, status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(order_id) DO UPDATE SET status=excluded.status",
            params![
                order.order_id,
                order.client_oid,
                order.symbol,
                order.qty,
                order.price,
                order.status
            ],
        )?;
        Ok(())
    }

    /// Log a trade execution fill.
    pub fn insert_fill(
        &self,
        order_id: &str,
        symbol: &Symbol,
        qty: i64,
        price: f64,
        ts_ns: i64,
    ) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO fills (order_id, symbol, qty, price, ts_ns)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![order_id, symbol.as_str(), qty, price, ts_ns],
        )?;
        Ok(())
    }

    /// Log generated entry signals.
    pub fn insert_signal(
        &self,
        symbol: &Symbol,
        side: &str,
        confidence: f64,
        ts_ns: i64,
    ) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO signals (symbol, side, confidence, ts_ns)
             VALUES (?1, ?2, ?3, ?4)",
            params![symbol.as_str(), side, confidence, ts_ns],
        )?;
        Ok(())
    }

    /// Query historical orders.
    pub fn get_orders(&self) -> Result<Vec<DbOrder>, DbError> {
        let mut stmt = self.conn.prepare("SELECT order_id, client_oid, symbol, qty, price, status FROM orders")?;
        let order_iter = stmt.query_map([], |row| {
            Ok(DbOrder {
                order_id: row.get(0)?,
                client_oid: row.get(1)?,
                symbol: row.get(2)?,
                qty: row.get(3)?,
                price: row.get(4)?,
                status: row.get(5)?,
            })
        })?;

        let mut orders = Vec::new();
        for order in order_iter {
            orders.push(order?);
        }
        Ok(orders)
    }
}
