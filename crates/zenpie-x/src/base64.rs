const STD_ALPHA: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const URL_ALPHA: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn encode_with(input: &[u8], alphabet: &[u8; 64], pad: bool, out: &mut String) {
    let cap = if pad {
        input.len().div_ceil(3) * 4
    } else {
        (input.len() * 4).div_ceil(3)
    };
    out.reserve(cap);
    let mut i = 0;
    while i + 3 <= input.len() {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8) | input[i + 2] as u32;
        out.push(alphabet[((n >> 18) & 63) as usize] as char);
        out.push(alphabet[((n >> 12) & 63) as usize] as char);
        out.push(alphabet[((n >> 6) & 63) as usize] as char);
        out.push(alphabet[(n & 63) as usize] as char);
        i += 3;
    }
    let rem = input.len() - i;
    if rem == 1 {
        let n = (input[i] as u32) << 16;
        out.push(alphabet[((n >> 18) & 63) as usize] as char);
        out.push(alphabet[((n >> 12) & 63) as usize] as char);
        if pad {
            out.push('=');
            out.push('=');
        }
    } else if rem == 2 {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
        out.push(alphabet[((n >> 18) & 63) as usize] as char);
        out.push(alphabet[((n >> 12) & 63) as usize] as char);
        out.push(alphabet[((n >> 6) & 63) as usize] as char);
        if pad {
            out.push('=');
        }
    }
}

fn decode_val(b: u8, url_safe: bool) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' if !url_safe => Some(62),
        b'/' if !url_safe => Some(63),
        b'-' if url_safe => Some(62),
        b'_' if url_safe => Some(63),
        _ => None,
    }
}

fn decode_with(input: &str, url_safe: bool, allow_pad: bool) -> Result<Vec<u8>, String> {
    let bytes = input.as_bytes();
    let mut trimmed = bytes;
    let mut pad_count = 0usize;
    if allow_pad {
        while let Some(b'=') = trimmed.last() {
            pad_count += 1;
            trimmed = &trimmed[..trimmed.len() - 1];
            if pad_count > 2 {
                return Err("invalid base64 padding".into());
            }
        }
    }
    if trimmed.len() % 4 == 1 {
        return Err("invalid base64 length".into());
    }
    if allow_pad && pad_count > 0 && !(trimmed.len() + pad_count).is_multiple_of(4) {
        return Err("invalid base64 padding length".into());
    }
    let mut out = Vec::with_capacity(trimmed.len() * 3 / 4);
    let mut buf = [0u8; 4];
    let mut idx = 0usize;
    for &b in trimmed {
        let v = decode_val(b, url_safe).ok_or_else(|| format!("invalid base64 byte: 0x{b:02x}"))?;
        buf[idx] = v;
        idx += 1;
        if idx == 4 {
            out.push((buf[0] << 2) | (buf[1] >> 4));
            out.push((buf[1] << 4) | (buf[2] >> 2));
            out.push((buf[2] << 6) | buf[3]);
            idx = 0;
        }
    }
    match idx {
        2 => {
            out.push((buf[0] << 2) | (buf[1] >> 4));
        }
        3 => {
            out.push((buf[0] << 2) | (buf[1] >> 4));
            out.push((buf[1] << 4) | (buf[2] >> 2));
        }
        _ => {}
    }
    Ok(out)
}

pub fn encode_standard(input: &[u8]) -> String {
    let mut out = String::new();
    encode_with(input, STD_ALPHA, true, &mut out);
    out
}

pub fn encode_standard_into(input: &[u8], out: &mut String) {
    encode_with(input, STD_ALPHA, true, out);
}

pub fn decode_standard(input: &str) -> Result<Vec<u8>, String> {
    decode_with(input, false, true)
}

pub fn encode_url_no_pad(input: &[u8]) -> String {
    let mut out = String::new();
    encode_with(input, URL_ALPHA, false, &mut out);
    out
}

pub fn decode_url_no_pad(input: &str) -> Result<Vec<u8>, String> {
    decode_with(input, true, false)
}
