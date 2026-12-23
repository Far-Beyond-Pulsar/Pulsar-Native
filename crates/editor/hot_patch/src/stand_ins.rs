//! The object file that stands in for the running program.
//!
//! A patch uses functions and data of the engine that are in the program
//! already, and has to use those: a second copy of the engine would have its
//! own state. No system links a library against a running program, so an object
//! file defines each symbol as the address it has in that process.
//!
//! Adapted from `dioxus-cli` 0.7.12, `src/build/patch.rs`
//! (<https://github.com/DioxusLabs/dioxus>, MIT OR Apache-2.0), with these
//! changes: x64 jumps on Windows keep RAX (`__chkstk` takes the frame size in
//! it), the C runtime's own symbols stay each library's own, and what
//! cannot stand in is an error and not left out.

use object::write::{Object, StandardSection, Symbol as NewSymbol, SymbolSection};
use object::{Architecture, BinaryFormat, Endianness, SymbolFlags, SymbolKind, SymbolScope};

use crate::objects::Objects;
use crate::symbols::{Kind, Symbols};
use crate::PatchError;

/// Prefix of the symbol holding the address of another, on Windows: how code
/// there reaches the data of another crate.
const ADDRESS_OF: &str = "__imp_";

/// Every library on Windows has its own. `_fltused` is in all code that uses
/// floats, and only says so to the C runtime.
const PER_LIBRARY: [&str; 3] = ["_tls_index", "_tls_used", "_fltused"];

/// Define what `objects` uses of `program`, which was loaded `slide` bytes after
/// the addresses its file says. What neither has is left to the linker, which
/// knows the shared libraries.
pub(crate) fn stand_ins(
    objects: &Objects,
    program: &Symbols,
    slide: u64,
) -> Result<Vec<u8>, PatchError> {
    let (format, architecture) = if cfg!(windows) {
        (BinaryFormat::Coff, host_architecture()?)
    } else {
        (BinaryFormat::Elf, host_architecture()?)
    };
    let mut made = Object::new(format, architecture, Endianness::Little);
    let text = made.section_id(StandardSection::Text);
    let data = made.section_id(StandardSection::Data);
    for name in &objects.undefined {
        if PER_LIBRARY.contains(&name.as_str()) {
            continue;
        }
        let wants_address = name.starts_with(ADDRESS_OF);
        let Some(symbol) = program.get(name.trim_start_matches(ADDRESS_OF)) else {
            continue;
        };
        let address = symbol.address + slide;
        let (kind, section, value, size) = match symbol.kind {
            Kind::ThreadLocal => return Err(PatchError::ThreadLocal(name.clone())),
            _ if wants_address => {
                let at = made.append_section_data(data, &address.to_le_bytes(), 8);
                (SymbolKind::Data, SymbolSection::Section(data), at, 8)
            }
            Kind::Function => {
                let code = jump(architecture, address);
                let at = made.append_section_data(text, &code, 16);
                let size = code.len() as u64;
                (SymbolKind::Text, SymbolSection::Section(text), at, size)
            }
            // An object file for Windows holds 32 bits of an address.
            Kind::Data if format == BinaryFormat::Coff => {
                return Err(PatchError::Missing(vec![name.clone()]));
            }
            Kind::Data => (SymbolKind::Data, SymbolSection::Absolute, address, 0),
        };
        made.add_symbol(NewSymbol {
            name: name.clone().into_bytes(),
            value,
            size,
            kind,
            scope: SymbolScope::Linkage,
            weak: false,
            section,
            flags: SymbolFlags::None,
        });
    }
    made.write()
        .map_err(|error| PatchError::Link(format!("the program's stand-ins: {error}")))
}

fn host_architecture() -> Result<Architecture, PatchError> {
    if cfg!(target_arch = "x86_64") {
        Ok(Architecture::X86_64)
    } else if cfg!(target_arch = "aarch64") {
        Ok(Architecture::Aarch64)
    } else {
        Err(PatchError::Unsupported)
    }
}

/// Code that goes on at `address`, however far away it is, and changes no
/// register a call passes anything in.
fn jump(architecture: Architecture, address: u64) -> Vec<u8> {
    let mut code = match architecture {
        // ldr x16, [pc, #8]; br x16
        Architecture::Aarch64 => vec![0x50, 0x00, 0x00, 0x58, 0x00, 0x02, 0x1F, 0xD6],
        // jmp [rip]
        _ => vec![0xFF, 0x25, 0x00, 0x00, 0x00, 0x00],
    };
    code.extend_from_slice(&address.to_le_bytes());
    code
}
