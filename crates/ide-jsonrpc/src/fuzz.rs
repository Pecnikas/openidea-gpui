//! What the fuzz targets in `fuzz/` run, one function for each; the test replays their saved inputs.

use crate::framing::{read_line_message, read_message_or_noise};
use std::task::{Context, Poll, Waker};
use tokio::io::BufReader;

/// Reading from memory never waits.
fn now<T>(future: impl Future<Output = T>) -> T {
    match std::pin::pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(value) => value,
        Poll::Pending => unreachable!("memory is always ready"),
    }
}

fn messages(data: &[u8], buffer: usize) -> Vec<Option<Vec<u8>>> {
    let mut reader = BufReader::with_capacity(buffer, data);
    let mut found = Vec::new();
    loop {
        match now(read_message_or_noise(&mut reader, &mut |_| {})) {
            Ok(Some(message)) => found.push(Some(message)),
            Ok(None) => return found,
            Err(_) => {
                found.push(None);
                return found;
            }
        }
    }
}

/// The first byte is how much arrives at a time: the messages are the same however the stream is cut.
pub fn jsonrpc(data: &[u8]) {
    let Some((buffer, data)) = data.split_first() else { return };
    assert_eq!(messages(data, usize::from(*buffer) + 1), messages(data, data.len() + 1));
    let mut lines = data;
    while let Ok(Some(_)) = now(read_line_message(&mut lines)) {}
}

#[cfg(test)]
#[path = "../../../fuzz/replay.rs"]
mod replay;

#[test]
fn saved_inputs_are_read() {
    replay::replay(&[("jsonrpc", jsonrpc)]);
}
