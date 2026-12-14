//! KubeJS 2101.7.2-build.381 SyncStagesPayload and Add/RemoveStagePayload bodies.
use mod_api::{PayloadBytes, PayloadReader, PayloadWriter};

// ByteBufCodecs.STRING_UTF8 checks both Java String.length() and utf8MaxBytes.
const MAX_UNITS: usize = 32_767;
const MAX_BYTES: usize = 3 * MAX_UNITS;

fn check_key(key: &str) -> Result<(), String> {
    if key.len() > MAX_BYTES || key.encode_utf16().count() > MAX_UNITS {
        return Err("stage key exceeds 32767 UTF-16 units".into());
    }
    Ok(())
}

fn read_key(input: &mut PayloadReader<'_>) -> Result<String, String> {
    let key = input.str_within(MAX_BYTES).map_err(|e| format!("{e:?}"))?;
    check_key(key)?;
    Ok(key.to_owned())
}

pub(crate) fn encode_full(keys: &[String]) -> Result<PayloadBytes, String> {
    // Negotiated play_to_client checks framing at send time. The play_raw
    // discard limit does not apply to this registered collection codec.
    let count = i32::try_from(keys.len()).map_err(|_| "stage count exceeds Java VarInt")?;
    let mut out = PayloadWriter::new(i32::MAX as usize);
    out.var_int(count);
    for key in keys {
        check_key(key)?;
        out.str_within(key, MAX_BYTES);
    }
    out.finish().map(PayloadBytes).map_err(|e| format!("{e:?}"))
}

pub(crate) fn decode_full(bytes: &PayloadBytes) -> Result<Vec<String>, String> {
    let mut input = PayloadReader::new(&bytes.0);
    // Even an empty string needs a length byte. Grow only as keys arrive,
    // preserving the wire list until the client replaces its set.
    let count = input.length(bytes.0.len().saturating_sub(1)).map_err(|e| format!("{e:?}"))?;
    let mut keys = Vec::new();
    for _ in 0..count {
        keys.push(read_key(&mut input)?);
    }
    input.finish().map_err(|e| format!("{e:?}"))?;
    Ok(keys)
}

pub(crate) fn encode_change(id: u128, key: &str) -> Result<PayloadBytes, String> {
    check_key(key)?;
    // FriendlyByteBuf.writeUUID writes the most significant long first.
    let mut out = PayloadWriter::new(16 + 3 + MAX_BYTES);
    out.i64((id >> 64) as i64);
    out.i64(id as i64);
    out.str_within(key, MAX_BYTES);
    out.finish().map(PayloadBytes).map_err(|e| format!("{e:?}"))
}

pub(crate) fn decode_change(bytes: &PayloadBytes) -> Result<(u128, String), String> {
    let mut input = PayloadReader::new(&bytes.0);
    let high = input.i64().map_err(|e| format!("{e:?}"))? as u64;
    let low = input.i64().map_err(|e| format!("{e:?}"))? as u64;
    let key = read_key(&mut input)?;
    input.finish().map_err(|e| format!("{e:?}"))?;
    Ok(((u128::from(high) << 64) | u128::from(low), key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_wire_order_and_list_semantics() {
        let id = 0x8011223344556677_8899aabbccddeeff;
        let change = encode_change(id, "가").unwrap();
        assert_eq!(change.0, [
            0x80, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77,
            0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 3, 0xea, 0xb0, 0x80,
        ]);
        assert_eq!(decode_change(&change).unwrap(), (id, "가".into()));
        assert_eq!(encode_full(&[]).unwrap().0, [0]);
        let mut keys = vec![String::new(); 1025];
        keys[0] = "x".repeat(128);
        let full = encode_full(&keys).unwrap();
        assert_eq!(&full.0[..4], &[0x81, 8, 0x80, 1]);
        assert_eq!(decode_full(&full).unwrap(), keys);
    }

    #[test]
    fn java_string_bound_counts_surrogate_pairs() {
        let keys = vec!["가".repeat(MAX_UNITS); 11];
        let full = encode_full(&keys).unwrap();
        assert!(full.0.len() > 1 << 20);
        assert_eq!(decode_full(&full).unwrap(), keys);
        let over = "😀".repeat(16_384);
        assert!(encode_change(0, &over).is_err());
        let mut body = vec![1, 0x80, 0x80, 4];
        body.extend_from_slice(over.as_bytes());
        assert!(decode_full(&PayloadBytes(body)).is_err());
    }

    #[test]
    fn malformed_bodies_never_return_partial_updates() {
        for body in [vec![], vec![0, 0], vec![1, 2, 65], vec![1, 1, 0xff], vec![0x80; 6]] {
            assert!(decode_full(&PayloadBytes(body)).is_err());
        }
        assert!(decode_change(&PayloadBytes(vec![0; 16])).is_err());
        assert!(decode_change(&PayloadBytes(vec![0; 18])).is_err());
    }
}
