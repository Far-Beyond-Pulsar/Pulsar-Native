//! A running program on Windows, through the functions debuggers use.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::io::{Cursor, Error};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use object::Object as _;
use pdb::FallibleIterator as _;
use windows_sys::Win32::Foundation::{
    CloseHandle, HANDLE, INVALID_HANDLE_VALUE, NTSTATUS, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT, CONTEXT_CONTROL_AMD64, FlushInstructionCache, GetThreadContext, WriteProcessMemory,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, TH32CS_SNAPMODULE,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_FREE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READWRITE,
    VirtualAllocEx, VirtualProtectEx, VirtualQueryEx,
};
use windows_sys::Win32::System::Threading::{
    CreateRemoteThread, GetExitCodeThread, OpenProcess, PROCESS_ALL_ACCESS, ResumeThread,
    SuspendThread, THREAD_GET_CONTEXT, THREAD_SUSPEND_RESUME, WaitForSingleObject,
};

use super::{BETWEEN_TRIES, Pause, TRIES};
use crate::coff::Linked;
use crate::disk;
use crate::image::Image;
use crate::link::{JUMP, Patch};

/// Where memory can begin.
const STEP: u64 = 64 << 10;
/// Room to find for a patch, and what is left free around it.
const ROOM: u64 = 64 << 20;
const GAP: u64 = 1 << 20;
/// A reference of 32 bits has to reach all of an image.
const REACH: u64 = 1 << 31;
/// How long stopping the threads may take. When memory is short it can take
/// seconds, with a part of the program standing still.
const STOPPING: Duration = Duration::from_millis(60);
const REGISTERING: u32 = 10_000;

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    /// The thread of a program that started after another, or its first. The
    /// documented way lists every thread of the computer: a tenth of a second
    /// where there are thousands.
    fn NtGetNextThread(
        process: HANDLE,
        after: HANDLE,
        access: u32,
        attributes: u32,
        flags: u32,
        thread: *mut HANDLE,
    ) -> NTSTATUS;
}

/// Something the system keeps for this program until it is closed.
#[derive(Debug)]
struct Handle(HANDLE);

impl Handle {
    fn new(handle: HANDLE) -> Result<Self> {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(Error::last_os_error().into());
        }
        Ok(Self(handle))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: it is open, and nobody else has it.
        unsafe { CloseHandle(self.0) };
    }
}

/// An error when a function of the system says that it failed.
fn done(result: i32) -> Result<()> {
    if result == 0 {
        return Err(Error::last_os_error().into());
    }
    Ok(())
}

#[derive(Debug)]
pub struct Process {
    id: u32,
    handle: Handle,
    /// Files that say nothing: they have no names.
    other: Vec<PathBuf>,
}

impl Process {
    pub fn open(id: u32) -> Result<Self> {
        // SAFETY: it takes no memory of this program.
        let handle = unsafe { OpenProcess(PROCESS_ALL_ACCESS, 0, id) };
        let handle = Handle::new(handle).with_context(|| format!("program {id}"))?;
        let other = Vec::new();
        Ok(Self { id, handle, other })
    }

    pub fn is_running(&self) -> bool {
        // SAFETY: the handle is open.
        unsafe { WaitForSingleObject(self.handle.0, 0) == WAIT_TIMEOUT }
    }

    /// The files the program is made of, and where they are.
    fn files(&self) -> Result<BTreeMap<PathBuf, (u64, u64)>> {
        let mut files = BTreeMap::new();
        // SAFETY: the entry is as big as it says, and outlives the calls.
        unsafe {
            let list = Handle::new(CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, self.id));
            // The program loads one right now: the next look finds it.
            let Ok(list) = list else { return Ok(files) };
            let mut entry: MODULEENTRY32W = std::mem::zeroed();
            entry.dwSize = size_of::<MODULEENTRY32W>() as u32;
            let mut more = Module32FirstW(list.0, &mut entry);
            while more != 0 {
                let end = entry.szExePath.iter().position(|letter| *letter == 0);
                let path = &entry.szExePath[..end.unwrap_or(entry.szExePath.len())];
                let start = entry.modBaseAddr as u64;
                let extent = (start, start + u64::from(entry.modBaseSize));
                files.insert(String::from_utf16_lossy(path).into(), extent);
                more = Module32NextW(list.0, &mut entry);
            }
        }
        Ok(files)
    }

    /// Add the libraries the program has loaded to `images`.
    pub fn images(&mut self, images: &mut Vec<Image>) -> Result<()> {
        let mut files = self.files()?;
        files.retain(|path, _| {
            !images.iter().any(|image| image.path == *path) && !self.other.contains(path)
        });
        let read: Vec<_> = std::thread::scope(|scope| {
            let read: Vec<_> = files
                .iter()
                .map(|(path, (start, end))| scope.spawn(|| image(path, *start, *end)))
                .collect();
            read.into_iter()
                .map(|image| image.join().expect("a reader of a library panicked"))
                .collect()
        });
        for (path, image) in files.into_keys().zip(read) {
            match image {
                Ok(image) => images.push(image),
                Err(error) => {
                    tracing::debug!(path = %path.display(), "not read: {error:#}");
                    self.other.push(path);
                }
            }
        }
        Ok(())
    }

    fn write(&self, address: u64, bytes: &[u8]) -> Result<()> {
        let (to, from) = (address as *const c_void, bytes.as_ptr().cast());
        // SAFETY: `from` has as many bytes; the other address is the program's.
        done(unsafe { WriteProcessMemory(self.handle.0, to, from, bytes.len(), null_mut()) })
            .context("writing into the program's memory")
    }

    /// An address near `image` for a patch: above it, since the program counts
    /// where its things are from its beginning.
    pub fn room(&mut self, image: &Image) -> Result<u64> {
        let mut at = image.end;
        while at < image.start + REACH - ROOM - 2 * GAP {
            // SAFETY: the answer is as big as it says.
            let region = unsafe {
                let mut region: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
                let size = size_of::<MEMORY_BASIC_INFORMATION>();
                if VirtualQueryEx(self.handle.0, at as *const c_void, &mut region, size) == 0 {
                    break;
                }
                region
            };
            let end = region.BaseAddress as u64 + region.RegionSize as u64;
            let room = (at + GAP).next_multiple_of(STEP);
            if region.State == MEM_FREE && room + ROOM + GAP <= end {
                return Ok(room);
            }
            at = end;
        }
        bail!("there is no free memory near {}", image.name())
    }

    /// Bring `patches` in. The program stands still only while the jumps to them
    /// are written.
    pub fn apply(&mut self, patches: &[Patch], _: &[Image]) -> Result<Pause> {
        for patch in patches {
            self.bring(patch)?;
        }
        for _ in 0..TRIES {
            // One after the other first: a thread that takes long to stop then keeps
            // no other waiting.
            let mut last: Option<Thread> = None;
            while let Some(mut thread) = self.thread_after(last.as_ref()) {
                thread.stop();
                thread.go_on();
                last = Some(thread);
            }
            let started = Instant::now();
            if let Some(held) = self.stop(started, patches) {
                for (from, to) in patches.iter().flat_map(|patch| &patch.redirects) {
                    self.redirect(*from, *to)?;
                }
                let threads = held.iter().filter(|thread| thread.stands).count();
                drop(held);
                let took = started.elapsed();
                return Ok(Pause { took, threads });
            }
            std::thread::sleep(BETWEEN_TRIES);
        }
        bail!("the program never stood where it can be changed; save again to try once more")
    }

    /// Put a patch into the program's memory, where nothing uses it yet.
    fn bring(&self, patch: &Patch) -> Result<()> {
        let code = registration(patch)?;
        let start = patch.bytes.len().next_multiple_of(16);
        let size = start + code.len();
        // SAFETY: the memory is the program's, and nothing is there yet.
        let got = unsafe {
            VirtualAllocEx(
                self.handle.0,
                patch.address as *const c_void,
                size,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_EXECUTE_READWRITE,
            )
        };
        if got as u64 != patch.address {
            bail!("the program got no memory for the patch");
        }
        self.write(patch.address, &patch.bytes)?;
        let start = patch.address + start as u64;
        self.write(start, &code)?;
        // SAFETY: what was written there is a function of this kind.
        unsafe {
            FlushInstructionCache(self.handle.0, got, size);
            let function = std::mem::transmute::<
                *const c_void,
                unsafe extern "system" fn(*mut c_void) -> u32,
            >(start as *const c_void);
            let thread = CreateRemoteThread(
                self.handle.0,
                null(),
                0,
                Some(function),
                null(),
                0,
                null_mut(),
            );
            let thread = Handle::new(thread).context("a thread for the unwind table")?;
            let ended = WaitForSingleObject(thread.0, REGISTERING) == WAIT_OBJECT_0;
            let mut answer = 0;
            GetExitCodeThread(thread.0, &mut answer);
            if !ended || answer != 1 {
                bail!("the program could not take the patch's unwind table");
            }
        }
        Ok(())
    }

    fn redirect(&self, from: u64, to: u64) -> Result<()> {
        let distance = to as i64 - from as i64 - JUMP as i64;
        let mut jump = [0xe9; JUMP];
        jump[1..].copy_from_slice(&i32::try_from(distance)?.to_le_bytes());
        let at = from as *const c_void;
        let mut before = 0;
        // SAFETY: the addresses are the program's, which stands still.
        unsafe {
            done(VirtualProtectEx(
                self.handle.0,
                at,
                JUMP,
                PAGE_EXECUTE_READWRITE,
                &mut before,
            ))?;
            let written = self.write(from, &jump);
            VirtualProtectEx(self.handle.0, at, JUMP, before, &mut before);
            FlushInstructionCache(self.handle.0, at, JUMP);
            written
        }
    }

    /// The thread that started after `last`, or the first.
    fn thread_after(&self, last: Option<&Thread>) -> Option<Thread> {
        let last = last.map_or(null_mut(), |thread| thread.handle.0);
        let access = THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT;
        let mut next = null_mut();
        // SAFETY: both handles are open, and `next` outlives the call.
        let status = unsafe { NtGetNextThread(self.handle.0, last, access, 0, 0, &mut next) };
        let handle = (status >= 0).then(|| Handle::new(next).ok())??;
        let stands = false;
        Some(Thread { handle, stands })
    }

    /// Stop every thread. `None`, with all of them going on, when that takes too
    /// long or one is where a jump will be.
    fn stop(&self, started: Instant, patches: &[Patch]) -> Option<Vec<Thread>> {
        let mut held: Vec<Thread> = Vec::new();
        // One that starts meanwhile comes last, and who could start more stands.
        while let Some(mut thread) = self.thread_after(held.last()) {
            // One that ended meanwhile needs no stop.
            let entering = thread.stop()
                && thread.at().is_none_or(|at| {
                    let mut redirects = patches.iter().flat_map(|patch| &patch.redirects);
                    redirects.any(|(from, _)| (from + 1..from + JUMP as u64).contains(&at))
                });
            held.push(thread);
            if entering || started.elapsed() > STOPPING {
                return None;
            }
        }
        Some(held)
    }
}

/// A thread of the program. When this one is dropped, it goes on.
struct Thread {
    handle: Handle,
    stands: bool,
}

impl Thread {
    /// Have it stand still, and say whether it does.
    fn stop(&mut self) -> bool {
        // SAFETY: the handle is open.
        self.stands = unsafe { SuspendThread(self.handle.0) != u32::MAX };
        if self.stands {
            // Only asking where it is waits until it stands.
            self.at();
        }
        self.stands
    }

    fn go_on(&mut self) {
        if std::mem::take(&mut self.stands) {
            // SAFETY: the handle is open, and it was stopped by this.
            unsafe { ResumeThread(self.handle.0) };
        }
    }

    /// The instruction it is at.
    fn at(&self) -> Option<u64> {
        #[repr(align(16))]
        struct Aligned(CONTEXT);
        // SAFETY: the context is aligned as the processor wants it.
        unsafe {
            let mut context: Aligned = std::mem::zeroed();
            context.0.ContextFlags = CONTEXT_CONTROL_AMD64;
            (GetThreadContext(self.handle.0, &mut context.0) != 0).then_some(context.0.Rip)
        }
    }
}

impl Drop for Thread {
    fn drop(&mut self) {
        self.go_on();
    }
}

/// A function for a thread of the program: it tells the system about the patch's
/// unwind table, and returns whether that went well.
fn registration(patch: &Patch) -> Result<Vec<u8>> {
    let library: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
    // SAFETY: both names end with a zero. The library is at the same place in every
    // program.
    let register = unsafe {
        let library = GetModuleHandleW(library.as_ptr());
        GetProcAddress(library, c"RtlAddFunctionTable".as_ptr().cast())
    };
    let register = register.context("the system has no RtlAddFunctionTable")?;
    let (table, entries) = patch.unwind;
    if entries == 0 {
        // mov eax, 1; ret
        return Ok(vec![0xb8, 1, 0, 0, 0, 0xc3]);
    }
    let mut code = Vec::new();
    // sub rsp, 40
    code.extend([0x48, 0x83, 0xec, 0x28]);
    // mov rcx, table; mov edx, entries; mov r8, start; mov rax, register
    code.extend([0x48, 0xb9]);
    code.extend(table.to_le_bytes());
    code.push(0xba);
    code.extend(entries.to_le_bytes());
    code.extend([0x49, 0xb8]);
    code.extend(patch.home.to_le_bytes());
    code.extend([0x48, 0xb8]);
    code.extend((register as usize as u64).to_le_bytes());
    // call rax; movzx eax, al; add rsp, 40; ret
    code.extend([0xff, 0xd0, 0x0f, 0xb6, 0xc0, 0x48, 0x83, 0xc4, 0x28, 0xc3]);
    Ok(code)
}

/// Read a program or library: what it says others can use, and every name in the
/// debug file beside it.
fn image(path: &Path, start: u64, end: u64) -> Result<Image> {
    // SAFETY: the system lets nobody write a file that runs.
    let linked = Linked::new(unsafe { disk::map(path) }?)?;
    let mut image = Image::new(path, start, end);
    // Anything that tells the images apart.
    image.thread_locals = start;
    let file = object::File::parse(&*linked.bytes)?;
    let first = file.relative_address_base();
    for export in file.exports()? {
        let name = String::from_utf8_lossy(export.name());
        let thing = linked.thing(start, export.address() - first, true);
        image.add(&name, thing);
    }
    drop(file);
    if let Some(names) = debug_file(path) {
        // SAFETY: a linker replaces the file, and does not write into it.
        let bytes = unsafe { disk::map(&names) }?;
        let mut file = pdb::PDB::open(Cursor::new(&*bytes))?;
        let (symbols, addresses) = (file.global_symbols()?, file.address_map()?);
        let mut symbols = symbols.iter();
        while let Some(symbol) = symbols.next()? {
            let Ok(pdb::SymbolData::Public(symbol)) = symbol.parse() else {
                continue;
            };
            if let Some(distance) = symbol.offset.to_rva(&addresses) {
                let thing = linked.thing(start, distance.0.into(), symbol.function);
                image.add(&symbol.name.to_string(), thing);
            }
        }
    }
    image.linked = Some(linked);
    Ok(image)
}

/// Rust names it as it names the crate, and does not copy every one out of `deps`.
fn debug_file(path: &Path) -> Option<PathBuf> {
    let beside = path.with_extension("pdb");
    let name = beside.file_name()?.to_string_lossy().replace('-', "_");
    let folder = path.parent()?;
    let places = [folder.join(&name), folder.join("deps").join(&name), beside];
    places.into_iter().find(|place| disk::is_file(place))
}
