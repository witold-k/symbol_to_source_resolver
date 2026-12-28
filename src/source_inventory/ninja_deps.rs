// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Read-only decoder of Ninja's version 4 dependency log. The on-disk
//! format contains indexed paths and the last dependency list per output.
//! Reject malformed/unsupported data; never truncate or rewrite the log.
use std::collections::BTreeMap;

fn word(bytes: &[u8]) -> Option<u32> {
    Some(u32::from_ne_bytes(bytes.get(..4)?.try_into().ok()?))
}

pub(super) fn records(bytes: &[u8]) -> Option<Vec<Vec<String>>> {
    if !bytes.starts_with(b"# ninjadeps\n") || word(bytes.get(12..)?)? != 4 {
        return None;
    }
    let mut rest = bytes.get(16..)?;
    let mut names = Vec::<String>::new();
    let mut outputs = BTreeMap::<usize, Vec<usize>>::new();
    while !rest.is_empty() {
        let header = word(rest)?;
        let size = (header & 0x7fff_ffff) as usize;
        if size == 0 || size >= (1 << 19) || !size.is_multiple_of(4) {
            return None;
        }
        let record = rest.get(4..4 + size)?;
        rest = rest.get(4 + size..)?;
        if header & 0x8000_0000 == 0 {
            let end = size.checked_sub(4)?;
            let checksum = word(record.get(end..)?)?;
            if !checksum != u32::try_from(names.len()).ok()? {
                return None;
            }
            let name = std::str::from_utf8(record.get(..end)?).ok()?.trim_end_matches('\0');
            if name.is_empty() || name.contains('\0') {
                return None;
            }
            names.push(name.to_owned());
        } else {
            let output = word(record)? as usize;
            if output >= names.len() {
                return None;
            }
            let mut ids = Vec::new();
            for bytes in record.get(12..)?.as_chunks::<4>().0 {
                let id = word(bytes)? as usize;
                if id >= names.len() {
                    return None;
                }
                ids.push(id);
            }
            outputs.insert(output, ids);
        }
    }
    Some(outputs.into_values().map(|ids| {
        ids.into_iter().map(|id| names[id].clone()).collect()
    }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn latest_record_and_corrupt_input() {
        let mut bytes = b"# ninjadeps\n".to_vec();
        bytes.extend(4_u32.to_ne_bytes());
        for (id, name) in ["a.o", "a.c", "old.h", "new.h"].iter().enumerate() {
            let mut record = name.as_bytes().to_vec();
            while !record.len().is_multiple_of(4) {
                record.push(0);
            }
            record.extend((!(id as u32)).to_ne_bytes());
            bytes.extend((record.len() as u32).to_ne_bytes());
            bytes.extend(record);
        }
        for header in [2_u32, 3] {
            bytes.extend((0x8000_0000_u32 | 20).to_ne_bytes());
            for value in [0_u32, 0, 0, 1, header] {
                bytes.extend(value.to_ne_bytes());
            }
        }
        assert_eq!(records(&bytes).unwrap(), vec![vec!["a.c", "new.h"]]);
        bytes.pop();
        assert!(records(&bytes).is_none());
    }
}
