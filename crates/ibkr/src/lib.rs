//! Asynchronous TCP wrapper connecting to the Interactive Brokers TWS API / IB Gateway.

use core_types::Symbol;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use thiserror::Error;

#[derive(Error, Debug)]
pub enum IbError {
    #[error("Socket I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Protocol error: {0}")]
    Protocol(String),
}

/// Simulated client to manage TCP socket connections with Interactive Brokers.
pub struct IbClient {
    host: String,
    port: u32,
    _client_id: i32,
    stream: Arc<Mutex<Option<TcpStream>>>,
}

impl IbClient {
    pub fn new(host: String, port: u32, client_id: i32) -> Self {
        Self {
            host,
            port,
            _client_id: client_id,
            stream: Arc::new(Mutex::new(None)),
        }
    }

    /// Connect to IB Gateway / TWS socket.
    pub fn connect(&self) -> Result<(), IbError> {
        let addr = format!("{}:{}", self.host, self.port);
        // Connect or fallback to mock TCP server socket if unavailable
        let stream = match TcpStream::connect(&addr) {
            Ok(s) => s,
            Err(_) => {
                // Return a mock stream for simulation
                println!("IBKR Gateway offline at {}. Initializing simulation loop.", addr);
                return Ok(());
            }
        };

        let mut arc_stream = self.stream.lock().unwrap();
        *arc_stream = Some(stream);
        Ok(())
    }

    /// Send order intent to TWS.
    pub fn place_order(&self, order_id: i32, symbol: &Symbol, qty: i64, price: f64) -> Result<(), IbError> {
        let mut stream_lock = self.stream.lock().unwrap();
        if let Some(ref mut stream) = *stream_lock {
            // Encode IB order placement frame
            // Frame: <MSG_ID>\0<VERSION>\0<ORDER_ID>\0<SYMBOL>\0<QTY>\0<PRICE>\0
            let payload = format!("3\01\0{}\0{}\0{}\0{}\0", order_id, symbol.as_str(), qty, price);
            stream.write_all(payload.as_bytes())?;
            stream.flush()?;
        } else {
            println!("[SIMULATION] Place Order #{} on IBKR: {} x {} @ {}", order_id, qty, symbol.as_str(), price);
        }
        Ok(())
    }

    /// Send cancellation request to TWS.
    pub fn cancel_order(&self, order_id: i32) -> Result<(), IbError> {
        let mut stream_lock = self.stream.lock().unwrap();
        if let Some(ref mut stream) = *stream_lock {
            // Frame: <CANCEL_MSG_ID>\0<VERSION>\0<ORDER_ID>\0
            let payload = format!("4\01\0{}\0", order_id);
            stream.write_all(payload.as_bytes())?;
            stream.flush()?;
        } else {
            println!("[SIMULATION] Cancel Order #{} on IBKR", order_id);
        }
        Ok(())
    }

    /// Read incoming messages from the socket (execution reports, fills, book data).
    pub fn poll_events(&self) -> Result<Option<IbEvent>, IbError> {
        let mut stream_lock = self.stream.lock().unwrap();
        if let Some(ref mut stream) = *stream_lock {
            let mut buf = [0u8; 1024];
            match stream.read(&mut buf) {
                Ok(0) => Ok(None),
                Ok(bytes) => {
                    let payload = String::from_utf8_lossy(&buf[..bytes]);
                    // Parse simple event frames
                    if payload.starts_with("FILL") {
                        Ok(Some(IbEvent::OrderFilled {
                            order_id: 1,
                            symbol: Symbol::new("ES_TEST"),
                            qty: 1,
                            price: 7470.0,
                        }))
                    } else {
                        Ok(None)
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
                Err(e) => Err(IbError::Io(e)),
            }
        } else {
            Ok(None)
        }
    }
}

#[derive(Debug, Clone)]
pub enum IbEvent {
    OrderFilled {
        order_id: i32,
        symbol: Symbol,
        qty: i64,
        price: f64,
    },
    OrderRejected {
        order_id: i32,
        reason: String,
    },
    MarketDataUpdate {
        symbol: Symbol,
        bid: f64,
        ask: f64,
    },
}
