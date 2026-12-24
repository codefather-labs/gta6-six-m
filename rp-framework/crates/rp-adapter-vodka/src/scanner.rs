/// IDA-style AOB pattern (e.g. `"48 8B 05 ? ? ? ? 48 85 C0 74 ?"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BytePattern {
    pub name: &'static str,
    pub bytes: Vec<Option<u8>>,
}

impl BytePattern {
    pub fn parse(name: &'static str, pattern: &str) -> Result<Self, String> {
        let mut bytes = Vec::new();
        for tok in pattern.split_whitespace() {
            if tok == "?" || tok == "??" {
                bytes.push(None);
            } else {
                let b = u8::from_str_radix(tok, 16)
                    .map_err(|e| format!("invalid hex byte '{tok}' in pattern '{name}': {e}"))?;
                bytes.push(Some(b));
            }
        }
        if bytes.is_empty() {
            return Err(format!("empty pattern '{name}'"));
        }
        Ok(Self { name, bytes })
    }

    /// Scans a byte slice for the first offset matching this pattern.
    pub fn find_first(&self, haystack: &[u8]) -> Option<usize> {
        let needle_len = self.bytes.len();
        if needle_len == 0 || haystack.len() < needle_len {
            return None;
        }
        'outer: for start in 0..=(haystack.len() - needle_len) {
            for (i, expected) in self.bytes.iter().enumerate() {
                if let Some(b) = expected {
                    if haystack[start + i] != *b {
                        continue 'outer;
                    }
                }
            }
            return Some(start);
        }
        None
    }

    /// Scans a byte slice for all offsets matching this pattern.
    pub fn find_all(&self, haystack: &[u8]) -> Vec<usize> {
        let needle_len = self.bytes.len();
        let mut matches = Vec::new();
        if needle_len == 0 || haystack.len() < needle_len {
            return matches;
        }
        'outer: for start in 0..=(haystack.len() - needle_len) {
            for (i, expected) in self.bytes.iter().enumerate() {
                if let Some(b) = expected {
                    if haystack[start + i] != *b {
                        continue 'outer;
                    }
                }
            }
            matches.push(start);
        }
        matches
    }
}

/// Safe bounds-checked reader for structured memory snapshots / synthetic buffers.
pub fn read_f32_le(buf: &[u8], offset: usize) -> Option<f32> {
    let slice = buf.get(offset..offset + 4)?;
    Some(f32::from_le_bytes(slice.try_into().ok()?))
}

/// Resolves an x86-64 RIP-relative displacement (`disp32` at `disp_offset`, instruction length `instr_len`).
pub fn resolve_rip_relative(base_rva: usize, buf: &[u8], disp_offset: usize, instr_len: usize) -> Option<usize> {
    let slice = buf.get(disp_offset..disp_offset + 4)?;
    let disp = i32::from_le_bytes(slice.try_into().ok()?) as isize;
    let next_rip = (base_rva + instr_len) as isize;
    let target = next_rip.checked_add(disp)?;
    usize::try_from(target).ok()
}
