use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};

fn strip_prefix(raw: &str) -> &str {
    let raw = raw.trim();
    raw.split_once('#').map_or(raw, |(_, rest)| rest.trim())
}
fn decode(input: &[u8]) -> Option<Vec<u8>> {
    STANDARD
        .decode(input)
        .or_else(|_| STANDARD_NO_PAD.decode(input))
        .ok()
}
const CAIS_MARKER: u8 = 0x08;
const CAIS_MODEL_PREFIX: &str = "claude-";
const CAQS_MIN_ENVELOPE_VERSION: u64 = 4;

fn decode_strict_standard_b64(input: &str) -> Option<Vec<u8>> {
    if input.is_empty() || input.len() % 4 != 0 || input.chars().any(char::is_whitespace) {
        return None;
    }
    let decoded = STANDARD.decode(input.as_bytes()).ok()?;
    if STANDARD.encode(&decoded) != input {
        return None;
    }
    Some(decoded)
}

fn read_varint(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut val = 0u64;
    let mut shift = 0u32;
    for _ in 0..10 {
        let b = *buf.get(*pos)?;
        *pos += 1;
        val |= u64::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Some(val);
        }
        shift += 7;
    }
    None
}

enum PbField<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    Fixed,
}

fn walk_protobuf(buf: &[u8]) -> Option<Vec<(u32, PbField<'_>)>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < buf.len() {
        let tag = read_varint(buf, &mut pos)?;
        let field_num = (tag >> 3) as u32;
        let wire = (tag & 0x07) as u8;
        if field_num < 1 {
            return None;
        }
        match wire {
            0 => {
                let v = read_varint(buf, &mut pos)?;
                out.push((field_num, PbField::Varint(v)));
            }
            1 => {
                if pos.checked_add(8)? > buf.len() {
                    return None;
                }
                pos += 8;
                out.push((field_num, PbField::Fixed));
            }
            2 => {
                let len = usize::try_from(read_varint(buf, &mut pos)?).ok()?;
                let end = pos.checked_add(len)?;
                if end > buf.len() {
                    return None;
                }
                out.push((field_num, PbField::Bytes(&buf[pos..end])));
                pos = end;
            }
            5 => {
                if pos.checked_add(4)? > buf.len() {
                    return None;
                }
                pos += 4;
                out.push((field_num, PbField::Fixed));
            }
            _ => return None,
        }
    }
    Some(out)
}

fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b[8] == b'-'
        && b[13] == b'-'
        && b[18] == b'-'
        && b[23] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, &c)| matches!(i, 8 | 13 | 18 | 23) || c.is_ascii_hexdigit())
}

fn is_valid_claude_cais_signature(signature: &str) -> bool {
    let Some(decoded) = decode_strict_standard_b64(signature) else {
        return false;
    };
    if decoded.first() != Some(&CAIS_MARKER) {
        return false;
    }
    let Some(envelope) = walk_protobuf(&decoded) else {
        return false;
    };
    let mut envelope_version = 0u64;
    let mut container_bytes: Option<&[u8]> = None;
    for (num, val) in envelope {
        match (num, val) {
            (1, PbField::Varint(v)) => envelope_version = v,
            (2, PbField::Bytes(b)) => container_bytes = Some(b),
            _ => {}
        }
    }
    let Some(container_raw) = container_bytes else {
        return false;
    };
    let Some(container) = walk_protobuf(container_raw) else {
        return false;
    };
    let mut channel_bytes: Option<&[u8]> = None;
    let mut container_sig_len = 0usize;
    for (num, val) in container {
        match (num, val) {
            (1, PbField::Bytes(b)) => channel_bytes = Some(b),
            (5, PbField::Bytes(b)) => container_sig_len = b.len(),
            _ => {}
        }
    }
    let Some(channel_raw) = channel_bytes else {
        return false;
    };
    let Some(channel) = walk_protobuf(channel_raw) else {
        return false;
    };
    let mut have_channel_id = false;
    let mut have_signature = false;
    let mut have_model_text = false;
    let mut block_kind: Option<&str> = None;
    let mut uuid_valid = true;
    for (num, val) in channel {
        match (num, val) {
            (1, PbField::Varint(_)) => have_channel_id = true,
            (5, PbField::Bytes(b)) if !b.is_empty() => have_signature = true,
            (6, PbField::Bytes(b)) => {
                if let Ok(s) = std::str::from_utf8(b)
                    && s.starts_with(CAIS_MODEL_PREFIX)
                {
                    have_model_text = true;
                }
            }
            (8, PbField::Bytes(b)) => {
                block_kind = std::str::from_utf8(b).ok();
            }
            (11, PbField::Bytes(b)) => {
                uuid_valid = std::str::from_utf8(b).is_ok_and(is_uuid);
            }
            _ => {}
        }
    }
    if !uuid_valid {
        return false;
    }
    let is_caqs = envelope_version >= CAQS_MIN_ENVELOPE_VERSION;
    if !have_signature && is_caqs && container_sig_len > 0 {
        have_signature = true;
    }
    if !have_channel_id || !have_signature {
        return false;
    }
    if is_caqs {
        matches!(block_kind, Some("thinking" | "narration"))
    } else {
        have_model_text
    }
}

pub fn is_valid_claude_signature(raw: &str) -> bool {
    let signature = strip_prefix(raw);
    if signature.len() > 32 * 1024 * 1024 {
        return false;
    }
    match signature.as_bytes().first() {
        Some(b'E') => decode(signature.as_bytes()).is_some_and(|d| d.first() == Some(&0x12)),
        Some(b'R') => decode(signature.as_bytes())
            .filter(|d| d.first() == Some(&b'E'))
            .and_then(|d| decode(&d))
            .is_some_and(|d| d.first() == Some(&0x12)),
        Some(b'C') => is_valid_claude_cais_signature(signature),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            out.push(b);
            if v == 0 {
                break;
            }
        }
    }

    fn pb_varint(field: u32, v: u64, out: &mut Vec<u8>) {
        encode_varint((u64::from(field) << 3) | 0, out);
        encode_varint(v, out);
    }

    fn pb_bytes(field: u32, data: &[u8], out: &mut Vec<u8>) {
        encode_varint((u64::from(field) << 3) | 2, out);
        encode_varint(data.len() as u64, out);
        out.extend_from_slice(data);
    }

    #[test]
    fn checks_all_signature_layers_including_cais_caqs() {
        assert!(is_valid_claude_signature("Eg=="));
        assert!(is_valid_claude_signature("cache#RWc9PQ=="));
        assert!(!is_valid_claude_signature("not-a-signature"));

        let mut ch = Vec::new();
        pb_varint(1, 42, &mut ch);
        pb_bytes(8, b"thinking", &mut ch);
        pb_bytes(11, b"12345678-1234-1234-1234-1234567890ab", &mut ch);
        let mut container = Vec::new();
        pb_bytes(1, &ch, &mut container);
        pb_bytes(5, b"containersig", &mut container);
        let mut env = Vec::new();
        pb_varint(1, 4, &mut env);
        pb_bytes(2, &container, &mut env);
        let caqs = STANDARD.encode(&env);
        assert!(caqs.starts_with('C'));
        assert!(is_valid_claude_signature(&caqs));

        // Bad UUID rejected
        let mut bad_ch = Vec::new();
        pb_varint(1, 42, &mut bad_ch);
        pb_bytes(8, b"thinking", &mut bad_ch);
        pb_bytes(11, b"not-a-uuid", &mut bad_ch);
        let mut bad_cont = Vec::new();
        pb_bytes(1, &bad_ch, &mut bad_cont);
        pb_bytes(5, b"sig", &mut bad_cont);
        let mut bad_env = Vec::new();
        pb_varint(1, 4, &mut bad_env);
        pb_bytes(2, &bad_cont, &mut bad_env);
        assert!(!is_valid_claude_signature(&STANDARD.encode(&bad_env)));
    }
}
