//! The shared HTTP client is used from several runtimes: the provider
//! worker's own (driven only while it answers a command), and whichever
//! runtime runs a chat turn, a report or a model catalog. A connection kept
//! alive by one runtime must never be handed to a request on another.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// A keep-alive HTTP/1.1 server on a loopback port. Returns its address and
/// a count of the connections it accepted.
fn keep_alive_server() -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let accepted = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&accepted);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            count.fetch_add(1, Ordering::SeqCst);
            std::thread::spawn(move || {
                let mut request = Vec::new();
                let mut chunk = [0u8; 1024];
                loop {
                    match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => return,
                        Ok(read) => request.extend_from_slice(&chunk[..read]),
                    }
                    while let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                        request.drain(..end + 4);
                        let answer =
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: keep-alive\r\n\r\nok";
                        if stream.write_all(answer).is_err() {
                            return;
                        }
                    }
                }
            });
        }
    });
    (address, accepted)
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

async fn fetch(url: &str) -> Result<String, String> {
    let request = wfdiag_native_ai_provider::shared_http_client()
        .get(url)
        .send();
    let response = tokio::time::timeout(Duration::from_secs(5), request)
        .await
        .map_err(|_| "the request never completed".to_string())?
        .map_err(|error| error.to_string())?;
    response.text().await.map_err(|error| error.to_string())
}

#[test]
fn a_request_on_one_runtime_never_waits_for_a_connection_another_runtime_owns() {
    let (url, accepted) = keep_alive_server();
    // The provider worker: its runtime runs only inside `block_on`, and then
    // sits idle, alive, until the next command.
    let worker = runtime();
    assert_eq!(worker.block_on(fetch(&url)).as_deref(), Ok("ok"));
    assert_eq!(accepted.load(Ordering::SeqCst), 1);

    // A chat turn moments later, to the same local server, on its own runtime.
    let turn = runtime();
    assert_eq!(
        turn.block_on(fetch(&url)).as_deref(),
        Ok("ok"),
        "the second runtime must not be handed the idle runtime's connection"
    );
    assert_eq!(
        accepted.load(Ordering::SeqCst),
        2,
        "it opened its own connection"
    );
    drop(worker);
}
