//! Null LDAP server
//!
//! Answers success to every request without looking at it, and returns one
//! entry (the DN alone) for every search.  It is much faster than a
//! directory server, so that a benchmark against it measures lb itself:
//! how many requests lb can send, and how much CPU it spends on each.
//!
//! Usage: lb-null-server [ADDRESS:PORT]   (default 0.0.0.0:3890)

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// DN of the entry every search returns
const ENTRY_DN: &[u8] = b"dc=example,dc=com";

// Tags of the LDAP messages (RFC 4511)
const BIND_REQUEST: u8 = 0x60;
const BIND_RESPONSE: u8 = 0x61;
const UNBIND_REQUEST: u8 = 0x42;
const SEARCH_REQUEST: u8 = 0x63;
const SEARCH_RESULT_ENTRY: u8 = 0x64;
const SEARCH_RESULT_DONE: u8 = 0x65;
const MODIFY_REQUEST: u8 = 0x66;
const MODIFY_RESPONSE: u8 = 0x67;
const ADD_REQUEST: u8 = 0x68;
const ADD_RESPONSE: u8 = 0x69;
const DEL_REQUEST: u8 = 0x4a;
const DEL_RESPONSE: u8 = 0x6b;
const MODDN_REQUEST: u8 = 0x6c;
const MODDN_RESPONSE: u8 = 0x6d;
const COMPARE_REQUEST: u8 = 0x6e;
const COMPARE_RESPONSE: u8 = 0x6f;
const ABANDON_REQUEST: u8 = 0x50;
const EXTENDED_REQUEST: u8 = 0x77;
const EXTENDED_RESPONSE: u8 = 0x78;

/// A message larger than this is not a request lb sends
const MAX_MESSAGE: usize = 16 * 1024 * 1024;

enum Parsed {
    /// The buffer does not hold a whole message yet
    Incomplete,
    /// Not an LDAP message, or the client is done: close the connection
    Close,
    /// A message of `len` bytes was handled
    Done { len: usize },
}

/// Length of a BER element: (length of the contents, size of the length field)
fn ber_length(b: &[u8]) -> Option<Result<(usize, usize), ()>> {
    let first = *b.first()? as usize;
    if first < 0x80 {
        return Some(Ok((first, 1)));
    }
    let n = first & 0x7f;
    if n == 0 || n > 4 {
        return Some(Err(()));
    }
    let bytes = b.get(1..1 + n)?;
    let len = bytes.iter().fold(0usize, |l, &x| (l << 8) | x as usize);
    Some(Ok((len, 1 + n)))
}

/// LDAPMessage { messageID, <tag> LDAPResult { success, "", "" } }
fn push_result(out: &mut Vec<u8>, id: &[u8], tag: u8) {
    out.extend_from_slice(&[0x30, (id.len() + 9) as u8]);
    out.extend_from_slice(id);
    out.extend_from_slice(&[tag, 7, 0x0a, 1, 0, 4, 0, 4, 0]);
}

/// LDAPMessage { messageID, SearchResultEntry { ENTRY_DN, no attributes } }
fn push_entry(out: &mut Vec<u8>, id: &[u8]) {
    let entry_len = 2 + ENTRY_DN.len() + 2;
    out.extend_from_slice(&[0x30, (id.len() + 2 + entry_len) as u8]);
    out.extend_from_slice(id);
    out.extend_from_slice(&[SEARCH_RESULT_ENTRY, entry_len as u8, 0x04, ENTRY_DN.len() as u8]);
    out.extend_from_slice(ENTRY_DN);
    out.extend_from_slice(&[0x30, 0]);
}

/// Handle the message at the start of `buf`, appending the response to `out`
fn handle(buf: &[u8], out: &mut Vec<u8>) -> Parsed {
    if buf.len() < 2 {
        return Parsed::Incomplete;
    }
    if buf[0] != 0x30 {
        return Parsed::Close;
    }
    let (body_len, len_size) = match ber_length(&buf[1..]) {
        None => return Parsed::Incomplete,
        Some(Err(())) => return Parsed::Close,
        Some(Ok(l)) => l,
    };
    if body_len > MAX_MESSAGE {
        return Parsed::Close;
    }
    let len = 1 + len_size + body_len;
    if buf.len() < len {
        return Parsed::Incomplete;
    }
    let body = &buf[1 + len_size..len];

    // messageID: INTEGER of 1 to 4 bytes, echoed as it is
    if body.len() < 3 || body[0] != 0x02 || body[1] == 0 || body[1] > 4 {
        return Parsed::Close;
    }
    let id_len = 2 + body[1] as usize;
    let Some(&tag) = body.get(id_len) else {
        return Parsed::Close;
    };
    let id = &body[..id_len];

    match tag {
        BIND_REQUEST => push_result(out, id, BIND_RESPONSE),
        SEARCH_REQUEST => {
            push_entry(out, id);
            push_result(out, id, SEARCH_RESULT_DONE);
        }
        MODIFY_REQUEST => push_result(out, id, MODIFY_RESPONSE),
        ADD_REQUEST => push_result(out, id, ADD_RESPONSE),
        DEL_REQUEST => push_result(out, id, DEL_RESPONSE),
        MODDN_REQUEST => push_result(out, id, MODDN_RESPONSE),
        COMPARE_REQUEST => push_result(out, id, COMPARE_RESPONSE),
        EXTENDED_REQUEST => push_result(out, id, EXTENDED_RESPONSE),
        ABANDON_REQUEST => {}
        UNBIND_REQUEST => return Parsed::Close,
        _ => return Parsed::Close,
    }
    Parsed::Done { len }
}

async fn serve(mut stream: TcpStream) {
    let mut buf = Vec::with_capacity(8192);
    let mut out = Vec::with_capacity(8192);
    loop {
        match stream.read_buf(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        // Answer every request that has arrived with one write
        let mut pos = 0;
        let mut close = false;
        loop {
            match handle(&buf[pos..], &mut out) {
                Parsed::Done { len } => pos += len,
                Parsed::Incomplete => break,
                Parsed::Close => {
                    close = true;
                    break;
                }
            }
        }
        buf.drain(..pos);
        if !out.is_empty() {
            if stream.write_all(&out).await.is_err() {
                return;
            }
            out.clear();
        }
        if close {
            return;
        }
    }
}

#[tokio::main]
async fn main() {
    let addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "0.0.0.0:3890".to_string());
    if addr == "-h" || addr == "--help" {
        println!("Usage: lb-null-server [ADDRESS:PORT]   (default 0.0.0.0:3890)");
        return;
    }
    let listener = match TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("lb-null-server: cannot listen on {}: {}", addr, e);
            std::process::exit(1);
        }
    };
    eprintln!("lb-null-server: listening on {}", addr);
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let _ = stream.set_nodelay(true);
                tokio::spawn(serve(stream));
            }
            Err(e) => {
                // Out of file descriptors, most likely: let connections close
                eprintln!("lb-null-server: accept: {}", e);
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_returns_entry_and_done() {
        // messageID 2, searchRequest with empty contents
        let req = [0x30, 0x05, 0x02, 0x01, 0x02, 0x63, 0x00];
        let mut out = Vec::new();
        assert!(matches!(handle(&req, &mut out), Parsed::Done { len: 7 }));
        assert_eq!(out[0], 0x30);
        let first = 2 + out[1] as usize;
        assert_eq!(out[5], SEARCH_RESULT_ENTRY);
        assert_eq!(out[first + 5], SEARCH_RESULT_DONE);
        assert_eq!(out.len(), first + 2 + out[first + 1] as usize);
    }

    #[test]
    fn incomplete_and_garbage() {
        let mut out = Vec::new();
        assert!(matches!(handle(&[0x30, 0x05, 0x02], &mut out), Parsed::Incomplete));
        assert!(matches!(handle(&[0x30, 0x82, 0x01], &mut out), Parsed::Incomplete));
        assert!(matches!(handle(b"GET / HTTP/1.1", &mut out), Parsed::Close));
        assert!(matches!(handle(&[0x30, 0x02, 0x02, 0x01], &mut out), Parsed::Close));
        assert!(out.is_empty());
    }
}
