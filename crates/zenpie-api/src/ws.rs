pub const WS_ENVELOPE_RAW: u8 = 0;
pub const WS_ENVELOPE_GZIP: u8 = 1;
pub const WS_MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;

const FRAME_CLIENT_REQUEST: u8 = 1;
const FRAME_SERVER_RESPONSE: u8 = 2;
const FRAME_SERVER_EVENT: u8 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsClientFrame {
    Request {
        id: u64,
        method: String,
        path: String,
        body: Vec<u8>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsServerFrame {
    Response { id: u64, status: u16, body: Vec<u8> },
    Event { json: Vec<u8> },
}

pub fn encode_ws_client_frame(frame: &WsClientFrame) -> Vec<u8> {
    match frame {
        WsClientFrame::Request {
            id,
            method,
            path,
            body,
        } => {
            let method_bytes = method.as_bytes();
            let path_bytes = path.as_bytes();
            let method_len = u8::try_from(method_bytes.len()).unwrap_or(u8::MAX);
            let path_len = u32::try_from(path_bytes.len()).unwrap_or(u32::MAX);
            let mut out = Vec::with_capacity(
                1 + 8 + 1 + usize::from(method_len) + 4 + path_len as usize + body.len(),
            );
            out.push(FRAME_CLIENT_REQUEST);
            out.extend_from_slice(&id.to_be_bytes());
            out.push(method_len);
            out.extend_from_slice(&method_bytes[..usize::from(method_len)]);
            out.extend_from_slice(&path_len.to_be_bytes());
            out.extend_from_slice(&path_bytes[..path_len as usize]);
            out.extend_from_slice(body);
            out
        }
    }
}

pub fn decode_ws_client_frame(bytes: &[u8]) -> Result<WsClientFrame, String> {
    let (&kind, mut rest) = bytes
        .split_first()
        .ok_or_else(|| "empty client frame".to_string())?;
    if kind != FRAME_CLIENT_REQUEST {
        return Err(format!("unknown client frame kind: {kind}"));
    }
    let id = take_u64(&mut rest, "request id")?;
    let method_len = usize::from(take_u8(&mut rest, "method len")?);
    let method = take_utf8(&mut rest, method_len, "method")?;
    let path_len = usize::try_from(take_u32(&mut rest, "path len")?)
        .map_err(|_| "path len overflow".to_string())?;
    let path = take_utf8(&mut rest, path_len, "path")?;
    Ok(WsClientFrame::Request {
        id,
        method,
        path,
        body: rest.to_vec(),
    })
}

pub fn encode_ws_server_frame(frame: &WsServerFrame) -> Vec<u8> {
    match frame {
        WsServerFrame::Response { id, status, body } => {
            let mut out = Vec::with_capacity(1 + 8 + 2 + body.len());
            out.push(FRAME_SERVER_RESPONSE);
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&status.to_be_bytes());
            out.extend_from_slice(body);
            out
        }
        WsServerFrame::Event { json } => {
            let mut out = Vec::with_capacity(1 + json.len());
            out.push(FRAME_SERVER_EVENT);
            out.extend_from_slice(json);
            out
        }
    }
}

pub fn decode_ws_server_frame(bytes: &[u8]) -> Result<WsServerFrame, String> {
    let (&kind, mut rest) = bytes
        .split_first()
        .ok_or_else(|| "empty server frame".to_string())?;
    match kind {
        FRAME_SERVER_RESPONSE => {
            let id = take_u64(&mut rest, "response id")?;
            let status = take_u16(&mut rest, "response status")?;
            Ok(WsServerFrame::Response {
                id,
                status,
                body: rest.to_vec(),
            })
        }
        FRAME_SERVER_EVENT => Ok(WsServerFrame::Event {
            json: rest.to_vec(),
        }),
        _ => Err(format!("unknown server frame kind: {kind}")),
    }
}

fn take_u8(rest: &mut &[u8], label: &str) -> Result<u8, String> {
    let (&v, tail) = rest
        .split_first()
        .ok_or_else(|| format!("truncated {label}"))?;
    *rest = tail;
    Ok(v)
}

fn take_u16(rest: &mut &[u8], label: &str) -> Result<u16, String> {
    let slice = take_slice(rest, 2, label)?;
    let arr: [u8; 2] = slice
        .try_into()
        .map_err(|_| format!("invalid {label} length"))?;
    Ok(u16::from_be_bytes(arr))
}

fn take_u32(rest: &mut &[u8], label: &str) -> Result<u32, String> {
    let slice = take_slice(rest, 4, label)?;
    let arr: [u8; 4] = slice
        .try_into()
        .map_err(|_| format!("invalid {label} length"))?;
    Ok(u32::from_be_bytes(arr))
}

fn take_u64(rest: &mut &[u8], label: &str) -> Result<u64, String> {
    let slice = take_slice(rest, 8, label)?;
    let arr: [u8; 8] = slice
        .try_into()
        .map_err(|_| format!("invalid {label} length"))?;
    Ok(u64::from_be_bytes(arr))
}

fn take_slice<'a>(rest: &mut &'a [u8], len: usize, label: &str) -> Result<&'a [u8], String> {
    let head = rest
        .get(..len)
        .ok_or_else(|| format!("truncated {label}"))?;
    *rest = rest.get(len..).unwrap_or(&[]);
    Ok(head)
}

fn take_utf8(rest: &mut &[u8], len: usize, label: &str) -> Result<String, String> {
    let raw = take_slice(rest, len, label)?;
    std::str::from_utf8(raw)
        .map(str::to_string)
        .map_err(|e| format!("invalid utf8 in {label}: {e}"))
}
