//! What object files say differently from system to system: ELF (Linux) and COFF
//! (Windows), for x86-64.

use std::ops::Range;

use anyhow::{Result, bail};
use object::{
    ObjectSection as _, Relocation, RelocationFlags, Section, SectionFlags, SectionKind, elf, pe,
};

/// The kind of a relocation, a number of the format's own.
pub fn kind(relocation: &Relocation) -> u32 {
    match relocation.flags() {
        RelocationFlags::Elf { r_type } => r_type,
        RelocationFlags::Coff { typ } => typ.into(),
        _ => u32::MAX,
    }
}

fn is_elf(relocation: &Relocation) -> bool {
    matches!(relocation.flags(), RelocationFlags::Elf { .. })
}

/// The bytes at `offset` a relocation fills in.
pub fn field(relocation: &Relocation, offset: u64) -> Result<Range<usize>> {
    let size = match relocation.flags() {
        RelocationFlags::Elf { r_type } => match r_type {
            elf::R_X86_64_64 | elf::R_X86_64_PC64 | elf::R_X86_64_DTPOFF64 => 8,
            _ => 4,
        },
        RelocationFlags::Coff { typ } => match typ {
            pe::IMAGE_REL_AMD64_ADDR64 => 8,
            pe::IMAGE_REL_AMD64_SECTION => 2,
            _ => 4,
        },
        _ => bail!("only Linux and Windows object files are known"),
    };
    let offset = usize::try_from(offset)?;
    Ok(offset..offset + size)
}

/// What is added to the target. ELF says it beside the relocation, COFF in the
/// field.
pub fn addend(relocation: &Relocation, field: &[u8]) -> i64 {
    if is_elf(relocation) {
        return relocation.addend();
    }
    match *field {
        [a, b] => i16::from_le_bytes([a, b]).into(),
        [a, b, c, d] => i32::from_le_bytes([a, b, c, d]).into(),
        [a, b, c, d, e, f, g, h] => i64::from_le_bytes([a, b, c, d, e, f, g, h]),
        _ => 0,
    }
}

/// How many bytes behind the field the processor counts from, which ELF puts in
/// the addend.
pub fn behind(relocation: &Relocation) -> i64 {
    match relocation.flags() {
        RelocationFlags::Elf {
            r_type:
                elf::R_X86_64_PC32
                | elf::R_X86_64_PLT32
                | elf::R_X86_64_GOTPCREL
                | elf::R_X86_64_GOTPCRELX
                | elf::R_X86_64_REX_GOTPCRELX,
        } => 4,
        _ => 0,
    }
}

/// Whether a relocation in the section `from` refers to the very place its symbol
/// is at, as a call or a pointer to a function does. A jump inside a function, or
/// a table of such jumps, has a distance to add.
pub fn is_to_beginning(relocation: &Relocation, from: &Section<'_, '_>) -> bool {
    let RelocationFlags::Elf { r_type } = relocation.flags() else {
        return false;
    };
    match r_type {
        elf::R_X86_64_64 => relocation.addend() == 0,
        _ => from.kind() == SectionKind::Text && relocation.addend() + behind(relocation) == 0,
    }
}

/// Whether the field at `at` is where a call or a jump goes, not an address that is
/// kept or handed on.
pub fn is_branch(code: &[u8], at: usize) -> bool {
    match code[..at] {
        [.., 0xe8 | 0xe9] => true,
        [.., 0x0f, condition] => condition & 0xf0 == 0x80,
        _ => false,
    }
}

/// Whether a section has the first values of thread locals.
pub fn is_thread_local(section: &Section<'_, '_>) -> bool {
    match section.kind() {
        SectionKind::Tls | SectionKind::UninitializedTls => true,
        // Windows knows them by the name alone.
        SectionKind::Data => section.name().is_ok_and(|name| name.starts_with(".tls")),
        _ => false,
    }
}

/// Whether a section holds data the program works with, not what is said about its
/// code.
pub fn is_data(section: &Section<'_, '_>) -> bool {
    const ABOUT_CODE: [&str; 4] = [".eh_frame", ".gcc_except_table", ".pdata", ".xdata"];
    matches!(
        section.kind(),
        SectionKind::Data | SectionKind::ReadOnlyData | SectionKind::ReadOnlyDataWithRel
    ) && section
        .name()
        .is_ok_and(|name| !ABOUT_CODE.iter().any(|about| name.starts_with(about)))
}

/// Whether a section holds constants the linker may put together, so that its
/// place says nothing.
pub fn is_merged(section: &Section<'_, '_>) -> bool {
    matches!(section.flags(), SectionFlags::Elf { sh_flags }
        if sh_flags & u64::from(elf::SHF_MERGE) != 0)
}

/// The constant from `offset` of such a section; `None` for any other section.
pub fn merged<'a>(section: &Section<'a, '_>, offset: u64) -> Result<Option<&'a [u8]>> {
    if !is_merged(section) {
        return Ok(None);
    }
    let bytes = section.data()?;
    let start = usize::try_from(offset)?.min(bytes.len());
    let rest = &bytes[start..];
    let name = section.name()?;
    let size = if name.contains(".str") {
        rest.iter().position(|byte| *byte == 0)
    } else {
        // `.rodata.cst16` holds constants of 16 bytes. This can be a later part of
        // one.
        let size: Option<usize> = name.rsplit("cst").next().and_then(|size| size.parse().ok());
        size.map(|size| size - start % size)
    };
    Ok(Some(&rest[..size.unwrap_or(rest.len()).min(rest.len())]))
}
