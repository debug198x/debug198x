//! What the targets check, and how the `lookup` target splits its input.
//!
//! The checks are the ones the crate's documentation states:
//!
//! - `ReadError::Json`: "Line `line` (1-based)" names a line of the input.
//! - `read`: "The last `header` record wins."
//! - `write`: "the header first, then sections, symbols, and line spans, one
//!   JSON object per line", and `to_ndjson` is "a convenience over `write`",
//!   so the two produce the same text.
//! - `write`: "Propagates any write error from `w`."
//! - Round trip: whatever `read` accepts, it accepts again once written, and
//!   gives back an equal `DebugInfo`. The crate's own round-trip test
//!   promises this for every field, and `Space::Unknown` promises that "a
//!   newer producer's file still loads and still round-trips".
//! - `symbol_at`: "an address-kind symbol whose resolved location equals
//!   `addr`", and "The first matching record wins".
//! - `addr_of`: "the absolute address for an address kind, or the constant's
//!   value. `None` if the name is unknown or its section base is".
//! - `line_at`: "the span whose `[base+offset, base+offset+length)` range
//!   contains it — or `None`".
//! - `BaseMap`: "Absent entries fall back to the section's own `base`."
//!
//! The documentation does not say what happens when two sections share an id,
//! when two symbols share a name, or when `base + offset` passes `u64::MAX`.
//! Where any of those is in play, a lookup is only checked for being one of
//! the answers the records allow; elsewhere it is checked exactly.
#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::io::{self, Write};

use debug198x::{BaseMap, DebugInfo, Header, LineSpan, ReadError, SectionId, Symbol, SymbolKind};
use serde_json::Value;

/// How many control bytes lead a `lookup` input: four base-map entries, then
/// an address.
pub const CONTROL: usize = 16;

/// Addresses every lookup is tried at, and the bases a control byte below
/// `0x80` picks for a base-map entry: zero, the top of the address space, the
/// sign bit, and three ordinary machine addresses.
pub const EDGES: [u64; 8] = [
    0,
    1,
    u64::MAX,
    u64::MAX - 1,
    1 << 63,
    0xC000,
    0xFFFF,
    0x1_0000,
];

/// How many sections, symbols and spans each table contributes addresses and
/// names from, so a large table stays quick: every lookup scans the table.
pub const PER_TABLE: usize = 6;

/// Split a `lookup` input into its control bytes, zero-padded, and the text.
pub fn split(data: &[u8]) -> ([u8; CONTROL], &[u8]) {
    let mut control = [0; CONTROL];
    let n = data.len().min(CONTROL);
    control[..n].copy_from_slice(&data[..n]);
    (control, &data[n..])
}

/// Read `text`, format the result, and check it. An accepted file is written
/// back and read again.
pub fn read(text: &str) -> Option<DebugInfo> {
    match probe!(DebugInfo::read(text)) {
        Err(error) => {
            crate::common::display(&error);
            let ReadError::Json { line, .. } = &error;
            let lines = text.lines().count();
            assert!(
                (1..=lines).contains(line),
                "the error names line {line}, but the input has {lines} lines: {error}"
            );
            None
        }
        Ok(info) => {
            last_header_wins(text, &info);
            round_trip(&info, true);
            Some(info)
        }
    }
}

/// The `t` of a record line, if it has a string one.
fn tag(value: &Value) -> Option<&str> {
    value.get("t").and_then(Value::as_str)
}

/// "The last `header` record wins."
fn last_header_wins(text: &str, info: &DebugInfo) {
    let last = text
        .lines()
        .filter_map(|raw| serde_json::from_str::<Value>(raw).ok())
        .rfind(|value| tag(value) == Some("header"));
    if let Some(value) = last {
        let header: Header =
            serde_json::from_value(value).expect("read accepted this header, so it parses");
        assert_eq!(info.header, header, "the last header record did not win");
    }
}

/// Write `info`, check the text's shape, and read it back. `equal` asks for
/// the same value back, not only for the text to be accepted.
pub fn round_trip(info: &DebugInfo, equal: bool) {
    let text = probe!(info.to_ndjson());
    let mut written = Vec::new();
    info.write(&mut written)
        .expect("writing to a Vec cannot fail");
    assert!(
        written == text.as_bytes(),
        "write and to_ndjson produce different text"
    );
    let records = 1 + info.sections.len() + info.symbols.len() + info.lines.len();
    assert!(
        text.ends_with('\n') && text.lines().count() == records,
        "to_ndjson wrote {} lines for {records} records",
        text.lines().count()
    );
    let first = text
        .lines()
        .next()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok());
    assert!(
        first.as_ref().and_then(tag) == Some("header"),
        "the first record written is not the header: {first:?}"
    );
    let back = DebugInfo::read(&text).unwrap_or_else(|error| {
        let line = match &error {
            ReadError::Json { line, .. } => *line,
        };
        panic!(
            "read refuses what to_ndjson wrote: {error}\nthat line: {:?}",
            text.lines().nth(line.saturating_sub(1))
        )
    });
    if equal && back != *info {
        panic!(
            "read(to_ndjson(info)) differs from info: {}",
            first_difference(info, &back)
        );
    }
}

/// Describe the first record that differs between `a` and `b`.
fn first_difference(a: &DebugInfo, b: &DebugInfo) -> String {
    fn table<T: std::fmt::Debug + PartialEq>(what: &str, a: &[T], b: &[T]) -> Option<String> {
        if a.len() != b.len() {
            return Some(format!("{what}: {} records became {}", a.len(), b.len()));
        }
        let i = a.iter().zip(b).position(|(x, y)| x != y)?;
        Some(format!("{what}[{i}]: {:?} became {:?}", a[i], b[i]))
    }
    if a.header != b.header {
        return format!("header: {:?} became {:?}", a.header, b.header);
    }
    table("sections", &a.sections, &b.sections)
        .or_else(|| table("symbols", &a.symbols, &b.symbols))
        .or_else(|| table("lines", &a.lines, &b.lines))
        .unwrap_or_else(|| "no record differs".to_owned())
}

/// A writer that accepts `limit` bytes, then fails.
struct Failing {
    limit: usize,
    written: usize,
}

impl Write for Failing {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let room = self.limit - self.written;
        if room == 0 && !buf.is_empty() {
            return Err(io::Error::other("full"));
        }
        let n = buf.len().min(room);
        self.written += n;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// `write` "Propagates any write error from `w`": into a writer that fails
/// after `limit` bytes, it fails exactly when the text is longer than that.
pub fn failing_writer(info: &DebugInfo, limit: usize) {
    let length = info.to_ndjson().len();
    let result = probe!(info.write(Failing { limit, written: 0 }));
    if let Err(error) = &result {
        crate::common::display(error);
    }
    assert_eq!(
        result.is_err(),
        length > limit,
        "write into a writer that fails after {limit} bytes, with {length} bytes to write: {result:?}"
    );
}

/// Where a symbol is, if it is an address kind.
fn location(symbol: &Symbol) -> Option<(SectionId, u64)> {
    match symbol.kind {
        SymbolKind::Label {
            section, offset, ..
        }
        | SymbolKind::Entry {
            section, offset, ..
        } => Some((section, offset)),
        SymbolKind::Const { .. } => None,
    }
}

/// The bases the section records give each section id, for the oracle.
struct Places {
    /// Every base the sections with this id carry, `None` for one without.
    bases: HashMap<SectionId, HashSet<Option<u64>>>,
    /// How many sections carry this id.
    count: HashMap<SectionId, usize>,
    /// The first section's base for each id.
    first: HashMap<SectionId, Option<u64>>,
}

impl Places {
    fn new(info: &DebugInfo) -> Self {
        let mut places = Places {
            bases: HashMap::new(),
            count: HashMap::new(),
            first: HashMap::new(),
        };
        for section in &info.sections {
            places
                .bases
                .entry(section.id)
                .or_default()
                .insert(section.base);
            *places.count.entry(section.id).or_default() += 1;
            places.first.entry(section.id).or_insert(section.base);
        }
        places
    }

    /// The one answer the documentation allows for `(section, offset)`:
    /// `Some(None)` for no base, `Some(Some(addr))` for an address, and
    /// `None` when the answer is undocumented (the section id is shared, or
    /// the sum passes `u64::MAX`).
    fn exact(
        &self,
        section: SectionId,
        offset: u64,
        bases: Option<&BaseMap>,
    ) -> Option<Option<u64>> {
        let base = match bases.and_then(|map| map.get(&section)) {
            Some(&base) => Some(base),
            None if self.count.get(&section).copied().unwrap_or(0) > 1 => return None,
            None => self.first.get(&section).copied().flatten(),
        };
        match base {
            None => Some(None),
            Some(base) => base.checked_add(offset).map(Some),
        }
    }

    /// The bases `(section)` may resolve through.
    fn candidates(&self, section: SectionId, bases: Option<&BaseMap>) -> Vec<Option<u64>> {
        match bases.and_then(|map| map.get(&section)) {
            Some(&base) => vec![Some(base)],
            None => match self.bases.get(&section) {
                Some(set) => set.iter().copied().collect(),
                None => vec![None],
            },
        }
    }

    /// Whether `got` is an answer the records allow for `(section, offset)`:
    /// the sum through one of the section's bases, wrapped or `None` if it
    /// passes `u64::MAX`, or `None` through a section with no base.
    fn admits(
        &self,
        section: SectionId,
        offset: u64,
        bases: Option<&BaseMap>,
        got: Option<u64>,
    ) -> bool {
        self.candidates(section, bases)
            .iter()
            .any(|&base| match (base, got) {
                (None, None) => true,
                (None, Some(_)) => false,
                (Some(base), None) => base.checked_add(offset).is_none(),
                (Some(base), Some(addr)) => base.wrapping_add(offset) == addr,
            })
    }

    /// Whether some base the records allow puts `span` over `addr`.
    fn span_admits(&self, span: &LineSpan, bases: Option<&BaseMap>, addr: u64) -> bool {
        self.candidates(span.section, bases)
            .iter()
            .flatten()
            .any(|&base| covers(base.wrapping_add(span.offset), span.length, addr))
    }
}

/// Whether `[start, start + length)`, unwrapped, contains `addr`.
fn covers(start: u64, length: u64, addr: u64) -> bool {
    addr >= start && u128::from(addr) < u128::from(start) + u128::from(length)
}

/// The index of `item` in `table`, by identity.
fn index_of<T>(table: &[T], item: &T) -> usize {
    table
        .iter()
        .position(|x| std::ptr::eq(x, item))
        .expect("a lookup returns a record of the table it searched")
}

/// The base map the control bytes describe: four entries, each an id byte and
/// a base byte. An id byte below `0x80` names one of the file's own sections;
/// `0xFF` is `u32::MAX`; any other is its low seven bits, which may name no
/// section at all. A base byte below `0x80` picks from [`EDGES`]; any other is
/// just below `u64::MAX`, so most offsets overflow when added.
pub fn base_map(info: &DebugInfo, control: &[u8; CONTROL]) -> BaseMap {
    let mut map = BaseMap::new();
    for pair in control[..8].as_chunks::<2>().0 {
        let (id, base) = (pair[0], pair[1]);
        let id = if id == 0xFF {
            u32::MAX
        } else if id & 0x80 == 0 && !info.sections.is_empty() {
            info.sections[usize::from(id) % info.sections.len()].id
        } else {
            u32::from(id & 0x7F)
        };
        let base = if base & 0x80 == 0 {
            EDGES[usize::from(base & 7)]
        } else {
            u64::MAX - u64::from(base & 0x7F)
        };
        map.insert(id, base);
    }
    map
}

/// Addresses worth looking up: the edges, the control bytes' own address, and
/// around the first few sections, symbols and spans the file places.
fn addresses(
    info: &DebugInfo,
    places: &Places,
    bases: Option<&BaseMap>,
    control: &[u8; CONTROL],
) -> Vec<u64> {
    let mut addrs = EDGES.to_vec();
    let raw: [u8; 8] = control[8..16].try_into().expect("eight bytes");
    addrs.push(u64::from_le_bytes(raw));
    if let Some(map) = bases {
        addrs.extend(map.values().copied());
    }
    for section in info.sections.iter().take(PER_TABLE) {
        if let Some(base) = section.base {
            addrs.extend([base, base.wrapping_sub(1)]);
        }
    }
    let place = |section, offset| {
        places
            .candidates(section, bases)
            .into_iter()
            .flatten()
            .next()
            .map(|base: u64| base.wrapping_add(offset))
    };
    for symbol in info.symbols.iter().take(PER_TABLE) {
        if let Some(addr) = location(symbol).and_then(|(section, offset)| place(section, offset)) {
            addrs.extend([addr, addr.wrapping_add(1)]);
        }
    }
    for span in info.lines.iter().take(PER_TABLE) {
        if let Some(start) = place(span.section, span.offset) {
            let end = start.wrapping_add(span.length);
            addrs.extend([start, end.wrapping_sub(1), end]);
        }
    }
    addrs.sort_unstable();
    addrs.dedup();
    addrs
}

/// Names worth looking up: the first few symbols', the last one's, an empty
/// name, and the control bytes read as text.
fn names(info: &DebugInfo, control: &[u8; CONTROL]) -> Vec<String> {
    let mut names: Vec<String> = info
        .symbols
        .iter()
        .take(PER_TABLE)
        .chain(info.symbols.last())
        .map(|symbol| symbol.name.clone())
        .collect();
    names.push(String::new());
    names.push(String::from_utf8_lossy(control).into_owned());
    names.sort_unstable();
    names.dedup();
    names
}

/// Run all three lookups, with no base map and with the one the control bytes
/// describe, and check each answer against the records.
pub fn lookups(info: &DebugInfo, control: &[u8; CONTROL]) {
    let map = probe!(base_map(info, control));
    let places = Places::new(info);
    let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, symbol) in info.symbols.iter().enumerate() {
        by_name.entry(symbol.name.as_str()).or_default().push(i);
    }
    for bases in [None, Some(&map)] {
        for addr in addresses(info, &places, bases, control) {
            symbol_at(info, &places, bases, addr);
            line_at(info, &places, bases, addr);
        }
        for name in names(info, control) {
            addr_of(info, &places, &by_name, bases, &name);
        }
    }
}

/// `symbol_at` answers with an address-kind symbol at `addr`, and no earlier
/// symbol is documented to be there.
fn symbol_at(info: &DebugInfo, places: &Places, bases: Option<&BaseMap>, addr: u64) {
    let got = probe!(info.symbol_at(addr, bases));
    let end = match got {
        Some(symbol) => {
            let Some((section, offset)) = location(symbol) else {
                panic!("symbol_at({addr:#X}) returned a constant: {symbol:?}");
            };
            assert!(
                places.admits(section, offset, bases, Some(addr)),
                "symbol_at({addr:#X}, {bases:?}) returned {symbol:?}, which is not there"
            );
            index_of(&info.symbols, symbol)
        }
        None => info.symbols.len(),
    };
    for (i, symbol) in info.symbols[..end].iter().enumerate() {
        let Some((section, offset)) = location(symbol) else {
            continue;
        };
        assert!(
            places.exact(section, offset, bases) != Some(Some(addr)),
            "symbol_at({addr:#X}, {bases:?}) returned {got:?}, but symbol {i}, {symbol:?}, is an earlier one at that address"
        );
    }
}

/// `line_at` answers with a span over `addr`, or `None` when no span is
/// documented to be over it.
fn line_at(info: &DebugInfo, places: &Places, bases: Option<&BaseMap>, addr: u64) {
    match probe!(info.line_at(addr, bases)) {
        Some(span) => {
            index_of(&info.lines, span);
            assert!(
                places.span_admits(span, bases, addr),
                "line_at({addr:#X}, {bases:?}) returned {span:?}, which does not cover it"
            );
        }
        None => {
            for (i, span) in info.lines.iter().enumerate() {
                if let Some(Some(start)) = places.exact(span.section, span.offset, bases) {
                    assert!(
                        !covers(start, span.length, addr),
                        "line_at({addr:#X}, {bases:?}) found nothing, but span {i}, {span:?}, covers it"
                    );
                }
            }
        }
    }
}

/// `addr_of` agrees with the symbol table: `None` for an unknown name, and
/// otherwise the value of a symbol of that name, exactly when the name is
/// unique and its section's base documented.
fn addr_of(
    info: &DebugInfo,
    places: &Places,
    by_name: &HashMap<&str, Vec<usize>>,
    bases: Option<&BaseMap>,
    name: &str,
) {
    let got = probe!(info.addr_of(name, bases));
    let Some(named) = by_name.get(name) else {
        assert_eq!(
            got, None,
            "addr_of({name:?}) found a value for an unknown name"
        );
        return;
    };
    let allowed = named.iter().any(|&i| match info.symbols[i].kind {
        SymbolKind::Const { value } => got == Some(value),
        SymbolKind::Label {
            section, offset, ..
        }
        | SymbolKind::Entry {
            section, offset, ..
        } => places.admits(section, offset, bases, got),
    });
    assert!(
        allowed,
        "addr_of({name:?}, {bases:?}) is {got:?}, which no symbol of that name resolves to"
    );
    if let [only] = named.as_slice() {
        let symbol = &info.symbols[*only];
        let want = match symbol.kind {
            SymbolKind::Const { value } => Some(Some(value)),
            SymbolKind::Label {
                section, offset, ..
            }
            | SymbolKind::Entry {
                section, offset, ..
            } => places.exact(section, offset, bases),
        };
        if let Some(want) = want {
            assert_eq!(got, want, "addr_of({name:?}, {bases:?}) for {symbol:?}");
        }
    }
}
