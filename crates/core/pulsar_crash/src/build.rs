//! Which build a loaded module is: the id its linker gave it, which its debug
//! symbols have too. Two builds of the same version have different ones.
//!
//! It is read from the module's headers in memory, so there is no file to find.
//! In the form that symbol tools show: the hexadecimal build id on Linux
//! (`readelf -n`), the UUID on macOS (`dwarfdump --uuid`), and on Windows the
//! GUID and age of the `.pdb` file (`llvm-pdbutil`), as symbol servers name it.

/// Copies what is at an offset from a module's start; `None` when it cannot.
pub(crate) type Read<'a> = &'a dyn Fn(usize, &mut [u8]) -> Option<()>;

/// No header is walked for longer, whatever it says.
const MOST_ENTRIES: usize = 512;
const LONGEST_ID: usize = 64;

fn bytes<const N: usize>(read: Read<'_>, at: usize) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    read(at, &mut bytes)?;
    Some(bytes)
}

fn u16_at(read: Read<'_>, at: usize) -> Option<usize> {
    bytes(read, at).map(|b| usize::from(u16::from_le_bytes(b)))
}

fn u32_at(read: Read<'_>, at: usize) -> Option<usize> {
    usize::try_from(u32::from_le_bytes(bytes(read, at)?)).ok()
}

fn u64_at(read: Read<'_>, at: usize) -> Option<usize> {
    usize::try_from(u64::from_le_bytes(bytes(read, at)?)).ok()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A 64-bit ELF module: the `NT_GNU_BUILD_ID` note.
#[cfg_attr(not(any(test, target_os = "linux")), expect(dead_code))]
pub(crate) fn elf(read: Read<'_>) -> Option<String> {
    const LOAD: usize = 1;
    const NOTE: usize = 4;
    if bytes(read, 0)? != *b"\x7fELF\x02" {
        return None;
    }
    let (table, size) = (u64_at(read, 32)?, u16_at(read, 54)?);
    let count = u16_at(read, 56)?.min(MOST_ENTRIES);
    let headers = || (0..count).map(|number| table.wrapping_add(number * size));
    // Addresses count from the first page that is loaded.
    let mut first = usize::MAX;
    for header in headers() {
        if u32_at(read, header)? == LOAD {
            first = first.min(u64_at(read, header + 16)? & !0xfff);
        }
    }
    for header in headers() {
        if u32_at(read, header)? != NOTE {
            continue;
        }
        let mut note = u64_at(read, header + 16)?.checked_sub(first)?;
        let end = note.checked_add(u64_at(read, header + 32)?)?;
        let align = u64_at(read, header + 48)?.clamp(4, 8);
        for _ in 0..MOST_ENTRIES {
            if note.checked_add(12)? > end {
                break;
            }
            let (name, length) = (u32_at(read, note)?, u32_at(read, note + 4)?);
            let value = (note + 12 + name).checked_next_multiple_of(align)?;
            if u32_at(read, note + 8)? == 3
                && name == 4
                && bytes(read, note + 12)? == *b"GNU\0"
                && length <= LONGEST_ID
            {
                let mut id = vec![0; length];
                read(value, &mut id)?;
                return Some(hex(&id));
            }
            note = value.checked_add(length)?.checked_next_multiple_of(align)?;
        }
    }
    None
}

/// A 64-bit Mach-O module: `LC_UUID`.
#[cfg_attr(not(any(test, target_os = "macos")), expect(dead_code))]
pub(crate) fn mach(read: Read<'_>) -> Option<String> {
    const UUID: usize = 0x1b;
    if u32_at(read, 0)? != 0xfeed_facf {
        return None;
    }
    let mut command = 32;
    for _ in 0..u32_at(read, 16)?.min(MOST_ENTRIES) {
        if u32_at(read, command)? == UUID {
            let id = hex(&bytes::<16>(read, command + 8)?).to_uppercase();
            let parts = [&id[..8], &id[8..12], &id[12..16], &id[16..20], &id[20..]];
            return Some(parts.join("-"));
        }
        command += u32_at(read, command + 4)?.max(8);
    }
    None
}

/// A 64-bit Windows module: the GUID and age of its `.pdb` file.
#[cfg_attr(not(any(test, windows)), expect(dead_code))]
pub(crate) fn pe(read: Read<'_>) -> Option<String> {
    const DEBUG_DIRECTORY: usize = 6;
    const CODE_VIEW: usize = 2;
    let header = u32_at(read, 0x3c)?;
    let optional = header + 24;
    if bytes(read, 0)? != *b"MZ"
        || bytes(read, header)? != *b"PE\0\0"
        || u16_at(read, optional)? != 0x20b
    {
        return None;
    }
    let directory = optional + 112 + DEBUG_DIRECTORY * 8;
    let (entries, size) = (u32_at(read, directory)?, u32_at(read, directory + 4)?);
    for number in 0..(size / 28).min(MOST_ENTRIES) {
        let entry = entries + number * 28;
        if u32_at(read, entry + 12)? != CODE_VIEW {
            continue;
        }
        let record = u32_at(read, entry + 20)?;
        if bytes(read, record)? != *b"RSDS" {
            continue;
        }
        let mut guid: [u8; 16] = bytes(read, record + 4)?;
        // Its first three parts are numbers, which are written the other way round.
        guid[..4].reverse();
        guid[4..6].reverse();
        guid[6..8].reverse();
        let age = u32_at(read, record + 20)?;
        return Some(format!("{}{age:X}", hex(&guid).to_uppercase()));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_from(module: &[u8]) -> impl Fn(usize, &mut [u8]) -> Option<()> {
        move |at, into| {
            let end = at.checked_add(into.len())?;
            into.copy_from_slice(module.get(at..end)?);
            Some(())
        }
    }

    fn put(module: &mut [u8], at: usize, bytes: &[u8]) {
        module[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn id() -> [u8; 16] {
        std::array::from_fn(|number| number as u8 + 1)
    }

    #[test]
    fn an_elf_module_loaded_at_an_address_of_its_own() {
        let mut module = vec![0; 0x300];
        put(&mut module, 0, b"\x7fELF\x02");
        put(&mut module, 32, &64_u64.to_le_bytes());
        put(&mut module, 54, &56_u16.to_le_bytes());
        put(&mut module, 56, &2_u16.to_le_bytes());
        let mut header = |number: usize, kind: u32, address: u64, size: u64| {
            let at = 64 + number * 56;
            put(&mut module, at, &kind.to_le_bytes());
            put(&mut module, at + 16, &address.to_le_bytes());
            put(&mut module, at + 32, &size.to_le_bytes());
            put(&mut module, at + 48, &4_u64.to_le_bytes());
        };
        header(0, 1, 0x40_0000, 0x300);
        header(1, 4, 0x40_0200, 0x40);
        // Another note stands before it.
        for (at, kind, value) in [(0x200, 1_u32, &[9_u8; 4][..]), (0x214, 3, &id()[..])] {
            put(&mut module, at, &4_u32.to_le_bytes());
            put(&mut module, at + 4, &(value.len() as u32).to_le_bytes());
            put(&mut module, at + 8, &kind.to_le_bytes());
            put(&mut module, at + 12, b"GNU\0");
            put(&mut module, at + 16, value);
        }
        let read = read_from(&module);
        let found = elf(&read).unwrap();
        assert_eq!(found, "0102030405060708090a0b0c0d0e0f10");
        assert_eq!((mach(&read), pe(&read)), (None, None));
    }

    #[test]
    fn a_mac_module() {
        let mut module = vec![0; 0x100];
        put(&mut module, 0, &0xfeed_facf_u32.to_le_bytes());
        put(&mut module, 16, &2_u32.to_le_bytes());
        put(&mut module, 32, &0x19_u32.to_le_bytes());
        put(&mut module, 36, &72_u32.to_le_bytes());
        put(&mut module, 104, &0x1b_u32.to_le_bytes());
        put(&mut module, 108, &24_u32.to_le_bytes());
        put(&mut module, 112, &id());
        let found = mach(&read_from(&module)).unwrap();
        assert_eq!(found, "01020304-0506-0708-090A-0B0C0D0E0F10");
    }

    #[test]
    fn a_windows_module() {
        let mut module = vec![0; 0x300];
        put(&mut module, 0, b"MZ");
        put(&mut module, 0x3c, &0x80_u32.to_le_bytes());
        put(&mut module, 0x80, b"PE\0\0");
        put(&mut module, 0x98, &0x20b_u16.to_le_bytes());
        let directory = 0x98 + 112 + 48;
        put(&mut module, directory, &0x200_u32.to_le_bytes());
        put(&mut module, directory + 4, &56_u32.to_le_bytes());
        // The first entry is of another kind.
        put(&mut module, 0x20c, &13_u32.to_le_bytes());
        put(&mut module, 0x21c + 12, &2_u32.to_le_bytes());
        put(&mut module, 0x21c + 20, &0x280_u32.to_le_bytes());
        put(&mut module, 0x280, b"RSDS");
        put(&mut module, 0x284, &id());
        put(&mut module, 0x294, &1_u32.to_le_bytes());
        let found = pe(&read_from(&module)).unwrap();
        assert_eq!(found, "0403020106050807090A0B0C0D0E0F101");
    }

    #[test]
    fn headers_that_make_no_sense_are_no_build() {
        for start in [&b"\x7fELF\x02"[..], b"MZ", &0xfeed_facf_u32.to_le_bytes()] {
            for fill in [0, 0x7f, 0xff] {
                let mut module = vec![fill; 0x400];
                put(&mut module, 0, start);
                let read = read_from(&module);
                assert_eq!((elf(&read), mach(&read), pe(&read)), (None, None, None));
            }
        }
    }
}
