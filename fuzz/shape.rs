//! How the `write` target builds its arguments from the fuzz input, and how
//! `seedgen` encodes a `DebugInfo` into that input.
//!
//! The writer's argument is a whole `DebugInfo`, so the target decodes one
//! from the bytes: control bytes for the lookups, a byte limit for a writer
//! that fails, then the header and the three tables. Every read past the end
//! of the input gives zero, so any input decodes, and a table stops growing
//! when the input runs out.
//!
//! A `space` is decoded one of four ways: absent, `Paged`, a `Space::Unknown`
//! built directly from a JSON value, or a JSON value deserialized as a
//! `space` field, which is how the reader makes one. Only the last stays
//! inside the contract: `Space::Unknown` is "never written deliberately", and
//! a value built directly can hold a shape the reader takes for `Paged`, or
//! `null`, which it takes for no space at all. [`in_contract`] says whether a
//! `DebugInfo` holds only spaces the reader could have made, and only then
//! does the target expect to read back an equal value.
#![allow(dead_code)]

use debug198x::{DebugInfo, Header, LineSpan, Section, Space, Symbol, SymbolKind};
use serde_json::{Map, Value};

/// How many control bytes lead the input (the `lookup` target's layout).
pub const CONTROL: usize = 16;

/// Values a `u64` tag of 1 picks from: zero, the top of the address space,
/// the sign bit, and three ordinary machine addresses.
const EDGES: [u64; 8] = [
    0,
    1,
    u64::MAX,
    u64::MAX - 1,
    1 << 63,
    0xC000,
    0xFFFF,
    0x1_0000,
];

/// How deep a decoded JSON value nests.
const DEPTH: usize = 4;

/// What the `write` target decodes from its input.
pub struct Built {
    pub control: [u8; CONTROL],
    pub fail_after: usize,
    pub info: DebugInfo,
}

/// A cursor over the input that reads zero past its end.
struct Bytes<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bytes<'_> {
    fn done(&self) -> bool {
        self.at >= self.data.len()
    }

    fn byte(&mut self) -> u8 {
        let b = self.data.get(self.at).copied().unwrap_or(0);
        self.at = self.at.saturating_add(1);
        b
    }

    fn array<const N: usize>(&mut self) -> [u8; N] {
        std::array::from_fn(|_| self.byte())
    }

    fn u16(&mut self) -> u16 {
        u16::from_le_bytes(self.array())
    }

    /// Tag 0: one byte. 1: `u32::MAX` less one byte. 2: two bytes. 3: four.
    fn u32(&mut self) -> u32 {
        match self.byte() & 3 {
            0 => u32::from(self.byte()),
            1 => u32::MAX - u32::from(self.byte()),
            2 => u32::from(self.u16()),
            _ => u32::from_le_bytes(self.array()),
        }
    }

    /// Tag 0: one byte. 1: one of [`EDGES`]. 2: two bytes. 3: eight.
    fn u64(&mut self) -> u64 {
        match self.byte() & 3 {
            0 => u64::from(self.byte()),
            1 => EDGES[usize::from(self.byte() & 7)],
            2 => u64::from(self.u16()),
            _ => u64::from_le_bytes(self.array()),
        }
    }

    /// A length byte, then that many bytes, lossily as UTF-8.
    fn string(&mut self) -> String {
        let len = usize::from(self.byte());
        let start = self.at.min(self.data.len());
        let end = start.saturating_add(len).min(self.data.len());
        self.at = self.at.saturating_add(len);
        String::from_utf8_lossy(&self.data[start..end]).into_owned()
    }

    fn value(&mut self, depth: usize) -> Value {
        match self.byte() & 7 {
            0 => Value::Null,
            1 => Value::Bool(self.byte() & 1 == 1),
            2 => Value::from(self.u64()),
            3 => Value::from(i64::from_le_bytes(self.array())),
            // Not finite becomes `null`, as serde_json has it.
            4 => Value::from(f64::from_le_bytes(self.array())),
            5 => Value::String(self.string()),
            6 if depth < DEPTH => {
                let n = self.byte() & 3;
                Value::Array((0..n).map(|_| self.value(depth + 1)).collect())
            }
            7 if depth < DEPTH => {
                let n = self.byte() & 3;
                let mut map = Map::new();
                for _ in 0..n {
                    let key = self.string();
                    map.insert(key, self.value(depth + 1));
                }
                Value::Object(map)
            }
            _ => Value::Null,
        }
    }

    /// Tag 0: none. 1: `Paged`. 2: `Unknown`, built directly. 3: a JSON
    /// value deserialized as a `space` field.
    fn space(&mut self) -> Option<Space> {
        match self.byte() & 3 {
            0 => None,
            1 => Some(Space::Paged {
                slot: self.byte(),
                page: self.u16(),
            }),
            2 => Some(Space::Unknown(self.value(0))),
            _ => as_read(self.value(0)),
        }
    }

    /// A two-byte count, cut short when the input runs out.
    fn table<T>(&mut self, mut item: impl FnMut(&mut Self) -> T) -> Vec<T> {
        let n = self.u16();
        let mut out = Vec::new();
        for _ in 0..n {
            if self.done() {
                break;
            }
            out.push(item(self));
        }
        out
    }
}

/// `value` as the reader makes it of a `space` field: `null` is no space.
pub fn as_read(value: Value) -> Option<Space> {
    serde_json::from_value::<Option<Space>>(value)
        .ok()
        .flatten()
}

/// Decode the `write` target's input.
pub fn decode(data: &[u8]) -> Built {
    let mut b = Bytes { data, at: 0 };
    let control = b.array();
    let fail_after = usize::from(b.u16()) * 8;
    let header = Header {
        format: b.string(),
        format_version: b.string(),
        tool: b.string(),
        tool_version: b.string(),
        cpu: b.string(),
        dialect: b.string(),
        sources: {
            let n = b.byte() & 7;
            (0..n).map(|_| b.string()).collect()
        },
    };
    let sections = b.table(|b| Section {
        id: b.u32(),
        name: b.string(),
        base: if b.byte() & 1 == 1 {
            Some(b.u64())
        } else {
            None
        },
        space: b.space(),
    });
    let symbols = b.table(|b| Symbol {
        name: b.string(),
        kind: match b.byte() % 3 {
            0 => SymbolKind::Label {
                section: b.u32(),
                offset: b.u64(),
                space: b.space(),
            },
            1 => SymbolKind::Entry {
                section: b.u32(),
                offset: b.u64(),
                space: b.space(),
            },
            _ => SymbolKind::Const { value: b.u64() },
        },
    });
    let lines = b.table(|b| LineSpan {
        file: b.string(),
        line: b.u32(),
        section: b.u32(),
        offset: b.u64(),
        length: b.u64(),
    });
    Built {
        control,
        fail_after,
        info: DebugInfo {
            header,
            sections,
            symbols,
            lines,
        },
    }
}

/// Whether every `space` in `info` is one the reader could have made: an
/// `Unknown` value that, read as a `space` field, comes back as itself.
pub fn in_contract(info: &DebugInfo) -> bool {
    let fine = |space: &Option<Space>| match space {
        Some(Space::Unknown(value)) => {
            as_read(value.clone()).as_ref() == Some(&Space::Unknown(value.clone()))
        }
        _ => true,
    };
    info.sections.iter().all(|s| fine(&s.space))
        && info.symbols.iter().all(|s| match &s.kind {
            SymbolKind::Label { space, .. } | SymbolKind::Entry { space, .. } => fine(space),
            SymbolKind::Const { .. } => true,
        })
}

/// Encodes a `DebugInfo` so that [`decode`] gives it back. Strings must be
/// under 256 bytes, tables under 65,536 records, and JSON values no deeper
/// than [`DEPTH`] with at most three items per level.
pub struct Encoder(pub Vec<u8>);

impl Encoder {
    fn u16(&mut self, v: u16) {
        self.0.extend(v.to_le_bytes());
    }

    fn u32(&mut self, v: u32) {
        self.0.push(3);
        self.0.extend(v.to_le_bytes());
    }

    fn u64(&mut self, v: u64) {
        self.0.push(3);
        self.0.extend(v.to_le_bytes());
    }

    fn string(&mut self, s: &str) {
        let len = u8::try_from(s.len()).expect("a seed string is under 256 bytes");
        self.0.push(len);
        self.0.extend(s.as_bytes());
    }

    fn value(&mut self, v: &Value, depth: usize) {
        match v {
            Value::Null => self.0.push(0),
            Value::Bool(b) => self.0.extend([1, u8::from(*b)]),
            Value::Number(n) => {
                if let Some(u) = n.as_u64() {
                    self.0.push(2);
                    self.u64(u);
                } else if let Some(i) = n.as_i64() {
                    self.0.push(3);
                    self.0.extend(i.to_le_bytes());
                } else {
                    self.0.push(4);
                    self.0.extend(n.as_f64().expect("a number").to_le_bytes());
                }
            }
            Value::String(s) => {
                self.0.push(5);
                self.string(s);
            }
            Value::Array(items) => {
                assert!(depth < DEPTH && items.len() <= 3, "seed value too big");
                self.0.extend([6, items.len() as u8]);
                for item in items {
                    self.value(item, depth + 1);
                }
            }
            Value::Object(map) => {
                assert!(depth < DEPTH && map.len() <= 3, "seed value too big");
                self.0.extend([7, map.len() as u8]);
                for (key, item) in map {
                    self.string(key);
                    self.value(item, depth + 1);
                }
            }
        }
    }

    fn space(&mut self, space: &Option<Space>) {
        match space {
            None => self.0.push(0),
            Some(Space::Paged { slot, page }) => {
                self.0.extend([1, *slot]);
                self.u16(*page);
            }
            Some(Space::Unknown(value)) => {
                // As the reader would make it, so the seed stays in contract.
                self.0.push(3);
                self.value(value, 0);
            }
        }
    }

    fn count(&mut self, n: usize) {
        self.u16(u16::try_from(n).expect("a seed table is under 65,536 records"));
    }

    /// Encode `info` with the given control bytes and failing-writer limit
    /// (a multiple of eight, under 524,288).
    pub fn encode(control: &[u8; CONTROL], fail_after: usize, info: &DebugInfo) -> Vec<u8> {
        let mut e = Encoder(control.to_vec());
        e.u16(u16::try_from(fail_after / 8).expect("limit in range"));
        let h = &info.header;
        for s in [
            &h.format,
            &h.format_version,
            &h.tool,
            &h.tool_version,
            &h.cpu,
            &h.dialect,
        ] {
            e.string(s);
        }
        assert!(h.sources.len() < 8, "at most seven sources");
        e.0.push(h.sources.len() as u8);
        for s in &h.sources {
            e.string(s);
        }
        e.count(info.sections.len());
        for s in &info.sections {
            e.u32(s.id);
            e.string(&s.name);
            match s.base {
                Some(base) => {
                    e.0.push(1);
                    e.u64(base);
                }
                None => e.0.push(0),
            }
            e.space(&s.space);
        }
        e.count(info.symbols.len());
        for s in &info.symbols {
            e.string(&s.name);
            match &s.kind {
                SymbolKind::Label {
                    section,
                    offset,
                    space,
                } => {
                    e.0.push(0);
                    e.u32(*section);
                    e.u64(*offset);
                    e.space(space);
                }
                SymbolKind::Entry {
                    section,
                    offset,
                    space,
                } => {
                    e.0.push(1);
                    e.u32(*section);
                    e.u64(*offset);
                    e.space(space);
                }
                SymbolKind::Const { value } => {
                    e.0.push(2);
                    e.u64(*value);
                }
            }
        }
        e.count(info.lines.len());
        for l in &info.lines {
            e.string(&l.file);
            e.u32(l.line);
            e.u32(l.section);
            e.u64(l.offset);
            e.u64(l.length);
        }
        e.0
    }
}
