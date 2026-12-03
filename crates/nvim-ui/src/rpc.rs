//! A small msgpack-RPC client for talking to Neovim.
//!
//! Neovim speaks msgpack-RPC over the embedded process's stdin/stdout. Messages are
//! msgpack arrays:
//!
//! - request:      `[0, msgid, method, params]`
//! - response:     `[1, msgid, error, result]`
//! - notification: `[2, method, params]`
//!
//! The client is deliberately runtime-agnostic: a dedicated reader thread decodes
//! messages with blocking IO, responses resolve `futures` oneshot channels, and
//! notifications are delivered on an `async_channel`. That keeps it usable from
//! GPUI's executor without pulling in tokio.

use std::collections::HashMap;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use futures::channel::oneshot;
use rmpv::Value;

use crate::redraw::{RedrawEvent, decode_redraw};

/// Errors produced by the RPC layer.
#[derive(Debug, thiserror::Error)]
pub enum RpcError {
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    #[error("failed to encode message: {0}")]
    Encode(#[from] rmpv::encode::Error),
    /// Neovim answered the request with an error object, usually `[type, message]`.
    #[error("neovim returned an error: {0}")]
    Remote(Value),
    /// The connection closed before a response arrived.
    #[error("connection to neovim closed")]
    Closed,
    #[error("unexpected response shape: {0}")]
    UnexpectedResponse(String),
}

/// A notification sent from Neovim to us, such as `redraw`.
#[derive(Debug, Clone)]
pub struct Notification {
    pub method: String,
    /// The params, except for `redraw`, whose are decoded into `redraw`.
    pub params: Vec<Value>,
    /// A `redraw`'s events, decoded on the reader thread so the UI thread
    /// doesn't have to (a full redraw is tens of thousands of cells).
    pub redraw: Vec<RedrawEvent>,
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>>>;
type SharedWriter = Arc<Mutex<Box<dyn Write + Send>>>;

/// A cloneable handle for sending requests and notifications to Neovim.
#[derive(Clone)]
pub struct Client {
    writer: SharedWriter,
    next_id: Arc<AtomicU64>,
    pending: Pending,
}

impl Client {
    /// Start a client over an arbitrary transport.
    ///
    /// Returns the client and the receiving end of the notification stream. The
    /// stream ends when the transport reaches EOF (for an embedded Neovim, when the
    /// process exits).
    pub fn new(
        reader: impl Read + Send + 'static,
        writer: impl Write + Send + 'static,
    ) -> (Self, async_channel::Receiver<Notification>) {
        let writer: SharedWriter = Arc::new(Mutex::new(Box::new(BufWriter::new(writer))));
        let pending: Pending = Arc::default();
        let (notify_tx, notify_rx) = async_channel::unbounded();

        let client = Client {
            writer: writer.clone(),
            next_id: Arc::new(AtomicU64::new(1)),
            pending: pending.clone(),
        };

        thread::Builder::new()
            .name("nvim-rpc-reader".into())
            .spawn(move || read_loop(BufReader::new(reader), writer, pending, notify_tx))
            .expect("failed to spawn nvim rpc reader thread");

        (client, notify_rx)
    }

    /// Send a request and wait for its response.
    ///
    /// The message is written synchronously; only waiting for the answer is async.
    pub async fn request(&self, method: &str, params: Vec<Value>) -> Result<Value, RpcError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);

        let msg = Value::Array(vec![
            Value::from(0),
            Value::from(id),
            Value::from(method),
            Value::Array(params),
        ]);
        if let Err(err) = write_message(&self.writer, &msg) {
            self.pending.lock().unwrap().remove(&id);
            return Err(err);
        }

        rx.await.unwrap_or(Err(RpcError::Closed))
    }

    /// Send a notification. Neovim will not reply, and errors surface as an
    /// `nvim_error_event` notification instead.
    pub fn notify(&self, method: &str, params: Vec<Value>) -> Result<(), RpcError> {
        let msg = Value::Array(vec![
            Value::from(2),
            Value::from(method),
            Value::Array(params),
        ]);
        write_message(&self.writer, &msg)
    }
}

fn write_message(writer: &SharedWriter, msg: &Value) -> Result<(), RpcError> {
    let mut writer = writer.lock().unwrap();
    rmpv::encode::write_value(&mut *writer, msg)?;
    writer.flush()?;
    Ok(())
}

fn read_loop(
    mut reader: impl Read,
    writer: SharedWriter,
    pending: Pending,
    notify_tx: async_channel::Sender<Notification>,
) {
    loop {
        let msg = match rmpv::decode::read_value(&mut reader) {
            Ok(msg) => msg,
            Err(err) => {
                if !is_eof(&err) {
                    log::error!("nvim rpc: failed to decode message: {err}");
                }
                break;
            }
        };
        if let Err(err) = dispatch(msg, &writer, &pending, &notify_tx) {
            log::warn!("nvim rpc: {err}");
        }
    }

    // Fail every in-flight request; dropping the senders resolves them as Closed.
    pending.lock().unwrap().clear();
    notify_tx.close();
}

fn is_eof(err: &rmpv::decode::Error) -> bool {
    use rmpv::decode::Error;
    match err {
        Error::InvalidMarkerRead(e) | Error::InvalidDataRead(e) => {
            e.kind() == io::ErrorKind::UnexpectedEof
        }
        _ => false,
    }
}

fn dispatch(
    msg: Value,
    writer: &SharedWriter,
    pending: &Pending,
    notify_tx: &async_channel::Sender<Notification>,
) -> Result<(), RpcError> {
    let Value::Array(mut parts) = msg else {
        return Err(RpcError::UnexpectedResponse(format!("not an array: {msg}")));
    };
    let kind = parts.first().and_then(Value::as_u64);
    match (kind, parts.len()) {
        // Response.
        (Some(1), 4) => {
            let result = parts.pop().unwrap();
            let error = parts.pop().unwrap();
            let id = parts[1]
                .as_u64()
                .ok_or_else(|| RpcError::UnexpectedResponse("response id".into()))?;
            let outcome = if error.is_nil() {
                Ok(result)
            } else {
                Err(RpcError::Remote(error))
            };
            match pending.lock().unwrap().remove(&id) {
                Some(tx) => {
                    let _ = tx.send(outcome);
                }
                None => log::warn!("nvim rpc: response for unknown request id {id}"),
            }
        }
        // Notification.
        (Some(2), 3) => {
            let mut params = match parts.pop().unwrap() {
                Value::Array(params) => params,
                other => vec![other],
            };
            let method = parts[1].as_str().unwrap_or_default().to_owned();
            let redraw = if method == "redraw" {
                decode_redraw(&std::mem::take(&mut params))
            } else {
                Vec::new()
            };
            // An unbounded channel only fails once the receiver is gone; nothing to do then.
            let _ = notify_tx.try_send(Notification {
                method,
                params,
                redraw,
            });
        }
        // Request from Neovim (e.g. `rpcrequest()` from a plugin). We don't serve any
        // methods yet, but must always answer or the caller blocks forever.
        (Some(0), 4) => {
            let id = parts[1].clone();
            let method = parts[2].as_str().unwrap_or_default().to_owned();
            log::debug!("nvim rpc: unhandled request {method}");
            let reply = Value::Array(vec![
                Value::from(1),
                id,
                Value::from(format!("neovim-gpui does not handle request \"{method}\"")),
                Value::Nil,
            ]);
            write_message(writer, &reply)?;
        }
        _ => {
            return Err(RpcError::UnexpectedResponse(format!(
                "unknown message: {}",
                Value::Array(parts)
            )));
        }
    }
    Ok(())
}
