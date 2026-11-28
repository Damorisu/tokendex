//! Minimal schema-less protobuf wire-format reader (enough to pull a few fields).

pub enum Val<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    Fixed,
}

fn varint(b: &[u8], i: &mut usize) -> Option<u64> {
    let mut r = 0u64;
    for shift in (0..70).step_by(7) {
        let c = *b.get(*i)?;
        *i += 1;
        if shift == 63 && c > 1 {
            return None;
        }
        r |= ((c & 0x7f) as u64) << shift;
        if c < 0x80 {
            return Some(r);
        }
    }
    None
}

/// Decode one message level. Returns `None` if the bytes are not valid protobuf.
pub fn fields(b: &[u8]) -> Option<Vec<(u64, Val<'_>)>> {
    let mut i = 0;
    let mut out = Vec::new();
    while i < b.len() {
        let key = varint(b, &mut i)?;
        let (field, wire) = (key >> 3, key & 7);
        if field == 0 || field > (1 << 29) - 1 {
            return None;
        }
        let v = match wire {
            0 => Val::Varint(varint(b, &mut i)?),
            1 => {
                i = i.checked_add(8).filter(|&n| n <= b.len())?;
                Val::Fixed
            }
            5 => {
                i = i.checked_add(4).filter(|&n| n <= b.len())?;
                Val::Fixed
            }
            2 => {
                let len = usize::try_from(varint(b, &mut i)?).ok()?;
                let end = i.checked_add(len).filter(|&n| n <= b.len())?;
                let s = &b[i..end];
                i = end;
                Val::Bytes(s)
            }
            _ => return None,
        };
        out.push((field, v));
    }
    Some(out)
}

pub fn bytes<'a>(fs: &[(u64, Val<'a>)], field: u64) -> Option<&'a [u8]> {
    fs.iter().find_map(|(f, v)| match v {
        Val::Bytes(b) if *f == field => Some(*b),
        _ => None,
    })
}

pub fn varint_field(fs: &[(u64, Val<'_>)], field: u64) -> Option<u64> {
    fs.iter().find_map(|(f, v)| match v {
        Val::Varint(n) if *f == field => Some(*n),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_u64_max_and_rejects_overflowing_varints() {
        let mut data = vec![8];
        data.extend([0xff; 9]);
        data.push(1);
        assert_eq!(varint_field(&fields(&data).unwrap(), 1), Some(u64::MAX));
        *data.last_mut().unwrap() = 2;
        assert!(fields(&data).is_none());
        *data.last_mut().unwrap() = 0x80;
        data.push(0);
        assert!(fields(&data).is_none());
    }

    #[test]
    fn rejects_invalid_fields_and_truncated_values() {
        for data in [&[0, 0][..], &[0x80, 0x80, 0x80, 0x80, 0x10, 0], &[10, 2, 1], &[9, 1], &[13, 1], &[8, 0x80]] {
            assert!(fields(data).is_none(), "accepted {data:?}");
        }
        assert!(fields(&[10, 0]).is_some());
    }
}
