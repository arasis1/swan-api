//! JsonIO.writeJsonHash / getJsonHashString. This is a recipe identifier only.
use mod_api::serde_json::Value;

// DataOutputStream.writeBytes discards the high byte of each Java char.
fn text(bytes: &mut Vec<u8>, value: &str) {
    bytes.extend(value.encode_utf16().map(|c| c as u8));
}

fn write(bytes: &mut Vec<u8>, value: &Value, keys: &mut std::vec::IntoIter<String>,
         depth: usize) -> Result<(), String> {
    if depth > 128 { return Err("recipe hash nesting limit exceeded".into()); }
    match value {
        Value::Null => bytes.push(b'-'),
        Value::Bool(b) => bytes.extend([b'=', u8::from(*b)]),
        Value::Number(n) => {
            bytes.push(b'=');
            bytes.extend(n.as_f64().ok_or("invalid JSON number")?.to_be_bytes());
        }
        Value::String(s) => {
            bytes.push(b'=');
            text(bytes, s);
        }
        Value::Array(values) => {
            bytes.push(b'[');
            for v in values { write(bytes, v, keys, depth + 1)?; }
        }
        Value::Object(map) => {
            bytes.push(b'{');
            let mut seen = std::collections::HashSet::new();
            for _ in 0..map.len() {
                let key = keys.next().ok_or("missing JSON hash key")?;
                let child = map.get(&key).ok_or("unknown JSON hash key")?;
                text(bytes, &key);
                if !seen.insert(key) { return Err("duplicate JSON hash key".into()); }
                write(bytes, child, keys, depth + 1)?;
            }
        }
    }
    Ok(())
}

// Read keys from the cursor's ordered encoding, before serde_json sorts
// object maps. Parse quoted tokens atomically so escaped quotes in values
// and ':' inside identifiers never look like member separators.
fn member_order(json: &str, mut property: impl FnMut(&str) -> Result<(), String>) -> Result<Vec<String>, String> {
    use mod_api::serde_json;
    let mut keys = Vec::new();
    let mut rest = json;
    while let Some(i) = rest.find('"') {
        let mut tokens = serde_json::Deserializer::from_str(&rest[i..]).into_iter::<String>();
        let token = tokens.next().ok_or("missing JSON token")?.map_err(|e| e.to_string())?;
        rest = &rest[i + tokens.byte_offset()..];
        if let Some(value) = rest.trim_start().strip_prefix(':') {
            keys.push(token);
            property(value.trim_start())?;
        }
    }
    Ok(keys)
}

// JsonUtils.objectOf narrows integral Double properties to int/long, including
// negative zero. arrayOf doesn't narrow direct numeric elements. Keep the
// parser's ordered text for publication instead of serializing a sorted map.
pub(super) fn custom_body(json: &mut String) -> Result<(Value, Vec<String>), String> {
    use mod_api::serde_json;
    let mut normalized = String::new();
    let mut start = 0;
    let keys = member_order(json, |rest| {
        if !matches!(rest.as_bytes().first(), Some(b'-' | b'0'..=b'9')) { return Ok(()); }
        let end = rest.find([',', '}']).ok_or("unterminated JSON number")?;
        let raw = rest[..end].trim_end();
        let n = raw.parse::<f64>().map_err(|e| e.to_string())?;
        if n == (n as i64) as f64 {
            let pos = json.len() - rest.len();
            normalized.push_str(&json[start..pos]);
            normalized.push_str(&(n as i64).to_string());
            start = pos + raw.len();
        }
        Ok(())
    })?;
    if start != 0 {
        normalized.push_str(&json[start..]);
        *json = normalized;
    }
    let body = serde_json::from_str(json).map_err(|e| e.to_string())?;
    Ok((body, keys))
}

#[cfg(test)]
pub(super) fn ordered(json: &str, source: &str, line: i32) -> Result<String, String> {
    let (body, keys) = custom_body(&mut json.to_owned())?;
    unique(&body, keys, source, line)
}

// RecipeConstructor inserts type first. The 1.21.1 Ingredient codec writes
// item/tag objects, whereas the published vanilla slots are strings.
pub(super) fn crafting(mut body: Value, json: &str, source: &str, line: i32) -> Result<String, String> {
    if body["result"].get("components").is_some() || body["type"].as_str().is_some_and(|s| s.starts_with("kubejs:")) {
        return Err("missing original crafting component or action JSON order".into());
    }
    let mut keys = member_order(json, |_| Ok(()))?;
    fn slot(input: &mut Value) -> Result<String, String> {
        let id = input.as_str().ok_or("missing original ingredient codec order")?;
        let (field, value) = id.strip_prefix('#').map_or(("item", id), |tag| ("tag", tag));
        *input = mod_api::serde_json::json!({(field): value});
        Ok(field.into())
    }
    if body["type"] == "minecraft:stonecutting" {
        let input = &mut body["ingredient"];
        if let Some(items) = input.as_array_mut() {
            for item in items { keys.push(slot(item)?); }
        } else {
            keys.push(slot(input)?);
        }
    } else if let Some(inputs) = body.get_mut("ingredients").and_then(Value::as_array_mut) {
        for input in inputs { keys.push(slot(input)?); }
    } else {
        let entries = body["key"].as_object_mut().ok_or("missing crafting key")?;
        let names = keys.split_off(keys.len() - entries.len());
        for name in names {
            keys.push(name.clone());
            keys.push(slot(entries.get_mut(&name).ok_or("unknown crafting key")?)?);
        }
    }
    unique(&body, keys, source, line)
}

pub(super) fn unique(body: &Value, keys: Vec<String>, source: &str, line: i32) -> Result<String, String> {
    if !body.is_object() || body.get("_kubejs_changed_marker").is_some() {
        return Err("expected serialized recipe before source marker".into());
    }
    let mut bytes = Vec::new();
    let mut keys = keys.into_iter();
    write(&mut bytes, body, &mut keys, 0)?;
    if keys.next().is_some() { return Err("extra JSON hash key".into()); }
    // serializeChanges adds SourceLine.toJson last, before addToExport gets the path.
    bytes.extend(b"_kubejs_changed_marker{source=");
    text(&mut bytes, source);
    bytes.extend(b"line=");
    bytes.extend(f64::from(line).to_be_bytes());
    let mut n = u128::from_be_bytes(md5(bytes));
    let mut digits = Vec::new();
    loop {
        digits.push(char::from_digit((n % 36) as u32, 36).unwrap());
        n /= 36;
        if n == 0 { break; }
    }
    Ok(digits.into_iter().rev().collect())
}

// RFC 1321. The mod_api surface supplies no digest dependency.
fn md5(mut bytes: Vec<u8>) -> [u8; 16] {
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee,
        0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
        0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be,
        0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
        0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa,
        0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
        0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
        0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c,
        0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
        0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05,
        0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
        0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039,
        0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1,
        0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
    ];
    const ROT: [[u32; 4]; 4] = [[7,12,17,22], [5,9,14,20], [4,11,16,23], [6,10,15,21]];
    let bits = (bytes.len() as u64) * 8;
    bytes.push(0x80);
    while bytes.len() % 64 != 56 { bytes.push(0); }
    bytes.extend(bits.to_le_bytes());
    let mut state = [0x67452301u32, 0xefcdab89, 0x98badcfe, 0x10325476];
    for block in bytes.chunks_exact(64) {
        let mut words = [0u32; 16];
        for (word, data) in words.iter_mut().zip(block.chunks_exact(4)) {
            *word = u32::from_le_bytes(data.try_into().unwrap());
        }
        let [mut a, mut b, mut c, mut d] = state;
        for i in 0..64 {
            let (f, j) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5*i + 1) % 16),
                2 => (b ^ c ^ d, (3*i + 5) % 16),
                _ => (c ^ (b | !d), (7*i) % 16),
            };
            let sum = a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(words[j]);
            (a, b, c, d) = (d, b.wrapping_add(sum.rotate_left(ROT[i/16][i%4])), b, c);
        }
        for (s, v) in state.iter_mut().zip([a,b,c,d]) { *s = s.wrapping_add(v); }
    }
    let mut digest = [0; 16];
    for (chunk, word) in digest.chunks_exact_mut(4).zip(state) {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
    digest
}
