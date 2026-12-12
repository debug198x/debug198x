#[path = "../../shape.rs"]
mod shape;
use debug198x::{DebugInfo, Header, LineSpan, Section, Symbol, SymbolKind};
use std::fs;

fn main() -> std::io::Result<()> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("seeds");
    for target in ["read", "lookup", "write"] {
        fs::create_dir_all(root.join(target))?;
    }
    for (name, base) in [("absolute", Some(0xc000)), ("relative", None)] {
        let info = DebugInfo {
            header: Header {
                cpu: "z80".into(),
                sources: vec!["main.asm".into()],
                ..Header::default()
            },
            sections: vec![Section {
                id: 0,
                name: "code".into(),
                base,
                space: None,
            }],
            symbols: vec![
                Symbol {
                    name: "start".into(),
                    kind: SymbolKind::Entry {
                        section: 0,
                        offset: 1,
                        space: None,
                    },
                },
                Symbol {
                    name: "size".into(),
                    kind: SymbolKind::Const { value: 3 },
                },
            ],
            lines: vec![LineSpan {
                file: "main.asm".into(),
                line: 1,
                section: 0,
                offset: 1,
                length: 3,
            }],
        };
        let text = info.to_ndjson();
        assert_eq!(DebugInfo::read(&text).unwrap(), info);
        let control = [0; shape::CONTROL];
        let encoded = shape::Encoder::encode(&control, 32, &info);
        assert_eq!(shape::decode(&encoded).info, info);
        fs::write(root.join("read").join(name), &text)?;
        fs::write(
            root.join("lookup").join(name),
            [&control[..], text.as_bytes()].concat(),
        )?;
        fs::write(root.join("write").join(name), encoded)?;
    }
    Ok(())
}
