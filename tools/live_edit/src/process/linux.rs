//! A running program on Linux, through `ptrace`: it has to be a child of this
//! one, or of the same user where the system allows that.

use std::collections::BTreeMap;
use std::io::{IoSlice, IoSliceMut};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context as _, Result, bail};
use nix::sys::ptrace;
use nix::sys::signal::Signal;
use nix::sys::uio::{RemoteIoVec, process_vm_readv, process_vm_writev};
use nix::sys::wait::{WaitPidFlag, WaitStatus, waitpid};
use nix::unistd::Pid;
use object::{
    Object as _, ObjectSection as _, ObjectSymbol as _, ObjectSymbolTable as _, RelocationFlags,
    RelocationTarget, SymbolKind, elf,
};

use super::{BETWEEN_TRIES, Pause, TRIES};
use crate::disk;
use crate::image::{Image, Thing, What};
use crate::link::{JUMP, Patch};

/// System calls a thread waits in for something to do: poll, select, nanosleep,
/// futex, clock_nanosleep, epoll_wait, pselect, ppoll, epoll_pwait.
const WAITING: [u64; 9] = [7, 23, 35, 202, 230, 232, 270, 271, 281];
/// The system's own numbers for "this call was interrupted, make it again".
const INTERRUPTED: std::ops::RangeInclusive<i64> = -516..=-512;

const PAGE: u64 = 4096;
/// Room to find for a patch, and what is left free around it.
const ROOM: u64 = 64 << 20;
const GAP: u64 = 1 << 20;
/// A reference of 32 bits has to reach all of an image.
const REACH: u64 = 1 << 30;

#[derive(Debug)]
pub struct Process {
    id: i32,
    /// Files that are no program or library.
    other: Vec<PathBuf>,
}

/// A piece of the program's memory.
struct Mapping {
    start: u64,
    end: u64,
    offset: u64,
    path: Option<PathBuf>,
}

impl Process {
    pub fn open(id: u32) -> Result<Self> {
        let process = Self {
            id: id.try_into()?,
            other: Vec::new(),
        };
        if !process.is_running() {
            bail!("no program {id} is running");
        }
        Ok(process)
    }

    pub fn is_running(&self) -> bool {
        // One that ended and nobody asked about is still listed, without memory.
        self.mappings().is_ok_and(|mappings| !mappings.is_empty())
    }

    fn mappings(&self) -> Result<Vec<Mapping>> {
        let text = disk::read_text(Path::new(&format!("/proc/{}/maps", self.id)))?;
        text.lines().map(mapping).collect()
    }

    /// Add the libraries the program has loaded to `images`.
    pub fn images(&mut self, images: &mut Vec<Image>) -> Result<()> {
        let mut files: BTreeMap<PathBuf, (u64, u64)> = BTreeMap::new();
        for mapping in self.mappings()? {
            let Some(path) = mapping.path else { continue };
            let known = images.iter().any(|image| image.path == path) || self.other.contains(&path);
            if known || !path.is_absolute() || path.starts_with("/dev") {
                continue;
            }
            let start = mapping.start - mapping.offset.min(mapping.start);
            let extent = files.entry(path).or_insert((start, mapping.end));
            extent.0 = extent.0.min(start);
            extent.1 = extent.1.max(mapping.end);
        }
        let read = std::thread::scope(|scope| {
            let this = &*self;
            let read: Vec<_> = files
                .iter()
                .map(|(path, (start, end))| scope.spawn(|| this.image(path, *start, *end)))
                .collect();
            read.into_iter()
                .map(|image| image.join().expect("a reader of a library panicked"))
                .collect::<Result<Vec<_>>>()
        })?;
        for (path, image) in files.into_keys().zip(read) {
            match image {
                Some(image) => images.push(image),
                None => self.other.push(path),
            }
        }
        Ok(())
    }

    fn image(&self, path: &Path, start: u64, end: u64) -> Result<Option<Image>> {
        // SAFETY: the file is only read. One written over meanwhile would be read
        // as what it became, and that is refused as no library, or as one without
        // the functions looked for.
        let Ok(bytes) = (unsafe { disk::map(path) }) else {
            return Ok(None);
        };
        let Ok(file) = object::File::parse(&*bytes) else {
            return Ok(None);
        };
        let mut image = Image::new(path, start, end);
        for symbol in file.symbols().chain(file.dynamic_symbols()) {
            let what = match symbol.kind() {
                SymbolKind::Text => What::Function,
                SymbolKind::Tls => What::ThreadLocal,
                SymbolKind::Section | SymbolKind::File => continue,
                _ => What::Data,
            };
            let Ok(name) = symbol.name() else { continue };
            if symbol.is_undefined() || name.is_empty() {
                continue;
            }
            let address = match what {
                What::ThreadLocal => symbol.address(),
                _ => start + symbol.address(),
            };
            let size = symbol.size();
            image.add(
                unversioned(name),
                Thing {
                    address,
                    size,
                    what,
                },
            );
        }
        self.read_loaded(&file, &mut image)?;
        Ok(Some(image))
    }

    /// What the system loader filled in: the number of the image's thread locals,
    /// and where the things of other images are that it uses.
    fn read_loaded(&self, file: &object::File<'_>, image: &mut Image) -> Result<()> {
        // The program itself is always the first.
        if file.section_by_name(".interp").is_some() {
            image.thread_locals = 1;
        }
        let names = file.dynamic_symbol_table();
        for (at, relocation) in file.dynamic_relocations().into_iter().flatten() {
            let RelocationFlags::Elf { r_type } = relocation.flags() else {
                continue;
            };
            let symbol = match (&names, relocation.target()) {
                (Some(names), RelocationTarget::Symbol(index)) => names.symbol_by_index(index).ok(),
                _ => None,
            };
            match r_type {
                elf::R_X86_64_DTPMOD64 => {
                    let own = symbol.is_none_or(|symbol| !symbol.is_undefined());
                    if own && image.thread_locals == 0 {
                        image.thread_locals = self.read(image.start + at)?;
                    }
                }
                elf::R_X86_64_GLOB_DAT | elf::R_X86_64_JUMP_SLOT => {
                    let Some(Ok(name)) = symbol.map(|symbol| symbol.name()) else {
                        continue;
                    };
                    let address = self.read(image.start + at).unwrap_or(0);
                    if address != 0 && image.get(unversioned(name)).is_none() {
                        let thing = Thing {
                            address,
                            size: 0,
                            what: What::Data,
                        };
                        image.add(unversioned(name), thing);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn read(&self, address: u64) -> Result<u64> {
        let mut bytes = [0; 8];
        let from = [remote(address, bytes.len())];
        let into = &mut [IoSliceMut::new(&mut bytes)];
        if process_vm_readv(Pid::from_raw(self.id), into, &from)? != 8 {
            bail!("the program's memory could not be read");
        }
        Ok(u64::from_le_bytes(bytes))
    }

    fn write(&self, address: u64, bytes: &[u8]) -> Result<()> {
        let to = [remote(address, bytes.len())];
        let written = process_vm_writev(Pid::from_raw(self.id), &[IoSlice::new(bytes)], &to)?;
        if written != bytes.len() {
            bail!("the program's memory could not be written");
        }
        Ok(())
    }

    /// An address near `image` for a patch.
    pub fn room(&mut self, image: &Image) -> Result<u64> {
        let mappings = self.mappings()?;
        let round = |address: u64| address.next_multiple_of(GAP);
        let candidates = mappings
            .windows(2)
            .filter(|pair| pair[1].start - pair[0].end > ROOM + 2 * GAP)
            .flat_map(|pair| [round(pair[0].end), round(pair[1].start - ROOM - GAP)]);
        candidates
            .filter(|room| room.abs_diff(image.start) < REACH && room.abs_diff(image.end) < REACH)
            .min_by_key(|room| room.abs_diff(image.end))
            .with_context(|| format!("there is no free memory near {}", image.name()))
    }

    /// Bring `patches` in while the program stands still.
    pub fn apply(&mut self, patches: &[Patch], images: &[Image]) -> Result<Pause> {
        let find = |name: &str| images.iter().find_map(|image| image.get(name));
        let register = find("__register_frame").context("the program cannot unwind")?;
        let libc = images
            .iter()
            .find(|image| image.name().starts_with("libc.so"))
            .context("the program has no libc")?;
        let system_call = system_call(libc)?;
        for _ in 0..TRIES {
            let started = Instant::now();
            let mut held = Held(Vec::new());
            held.stop(self.id)?;
            let Some(idle) = held.ready(patches)? else {
                drop(held);
                std::thread::sleep(BETWEEN_TRIES);
                continue;
            };
            for patch in patches {
                self.bring(patch, idle, register.address, system_call)?;
            }
            let threads = held.0.len();
            drop(held);
            let took = started.elapsed();
            return Ok(Pause { took, threads });
        }
        bail!("the program never stood where it can be changed; save again to try once more")
    }

    fn bring(&self, patch: &Patch, idle: Pid, register: u64, system_call: u64) -> Result<()> {
        // mmap: readable, writable and executable; private, of no file, and at
        // this address or not at all.
        let size = (patch.bytes.len() as u64).next_multiple_of(PAGE);
        let arguments = [patch.address, size, 7, 0x10_0022, u64::MAX, 0];
        let got = run(idle, Run::SystemCall(system_call, 9), arguments)?;
        if got != patch.address {
            bail!("the program got no memory for the patch");
        }
        self.write(patch.address, &patch.bytes)?;
        run(
            idle,
            Run::Function(register),
            [patch.unwind.0, 0, 0, 0, 0, 0],
        )?;
        for (from, to) in &patch.redirects {
            let distance = *to as i64 - *from as i64 - JUMP as i64;
            let mut jump = [0xe9; JUMP];
            jump[1..].copy_from_slice(&i32::try_from(distance)?.to_le_bytes());
            // Code is not writable, but for a debugger, which writes eight bytes.
            let mut bytes = self.read(*from)?.to_le_bytes();
            bytes[..JUMP].copy_from_slice(&jump);
            let word = i64::from_le_bytes(bytes);
            ptrace::write(idle, *from as ptrace::AddressType, word)?;
        }
        Ok(())
    }
}

fn remote(address: u64, len: usize) -> RemoteIoVec {
    let base = address as usize;
    RemoteIoVec { base, len }
}

/// A name without the version of its library.
fn unversioned(name: &str) -> &str {
    name.split('@').next().unwrap_or(name)
}

/// A line of `/proc/<id>/maps`.
fn mapping(line: &str) -> Result<Mapping> {
    let mut words = line.split_whitespace();
    let mut next = || words.next().with_context(|| format!("a mapping: {line}"));
    let (range, _access, offset) = (next()?, next()?, next()?);
    let (start, end) = range.split_once('-').context("a mapping's range")?;
    Ok(Mapping {
        start: u64::from_str_radix(start, 16)?,
        end: u64::from_str_radix(end, 16)?,
        offset: u64::from_str_radix(offset, 16)?,
        path: line.find('/').map(|at| PathBuf::from(&line[at..])),
    })
}

/// Where the program has the instruction for a system call.
fn system_call(libc: &Image) -> Result<u64> {
    let bytes = disk::read(&libc.path)?;
    let file = object::File::parse(&*bytes)?;
    let code = file.section_by_name(".text").context("libc has no code")?;
    let at = code
        .data()?
        .windows(2)
        .position(|word| word == [0x0f, 0x05]);
    let at = at.context("libc makes no system call")?;
    Ok(libc.start + code.address() + at as u64)
}

/// Threads that stand still, until this is dropped.
struct Held(Vec<Pid>);

impl Held {
    /// Stop every thread of the program, also those that start meanwhile.
    fn stop(&mut self, id: i32) -> Result<()> {
        loop {
            let before = self.0.len();
            for entry in disk::list(Path::new(&format!("/proc/{id}/task")))? {
                let thread = Pid::from_raw(entry.name.parse()?);
                if !self.0.contains(&thread) && ptrace::attach(thread).is_ok() {
                    waitpid(thread, Some(WaitPidFlag::__WALL))?;
                    self.0.push(thread);
                }
            }
            if self.0.len() == before {
                break;
            }
        }
        if self.0.is_empty() {
            bail!("the system does not let this program change the editor (ptrace)");
        }
        Ok(())
    }

    /// A thread that waits for something to do, which can be made to run something
    /// else: one in the middle of its work could hold what that needs. `None` when
    /// there is none, or a thread is where a jump will be.
    fn ready(&self, patches: &[Patch]) -> Result<Option<Pid>> {
        let mut idle = None;
        for thread in &self.0 {
            let registers = ptrace::getregs(*thread)?;
            let entering = patches
                .iter()
                .flat_map(|patch| &patch.redirects)
                .any(|(at, _)| (at + 1..at + JUMP as u64).contains(&registers.rip));
            if entering {
                return Ok(None);
            }
            if WAITING.contains(&registers.orig_rax)
                && INTERRUPTED.contains(&(registers.rax as i64))
            {
                idle = Some(*thread);
            }
        }
        Ok(idle)
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        for thread in &self.0 {
            // One that ended does not mind.
            let _ = ptrace::detach(*thread, None);
        }
    }
}

enum Run {
    Function(u64),
    /// The instruction, and the call's number.
    SystemCall(u64, u64),
}

/// Have a stopped thread run something, and put it back where it was.
fn run(thread: Pid, what: Run, arguments: [u64; 6]) -> Result<u64> {
    let before = ptrace::getregs(thread)?;
    let mut registers = before;
    // Below what the interrupted code has on its stack.
    registers.rsp = (registers.rsp - 512) & !15;
    registers.orig_rax = u64::MAX;
    [registers.rdi, registers.rsi, registers.rdx] = [arguments[0], arguments[1], arguments[2]];
    [registers.r8, registers.r9] = [arguments[4], arguments[5]];
    match what {
        Run::SystemCall(instruction, number) => {
            registers.r10 = arguments[3];
            registers.rax = number;
            registers.rip = instruction;
            ptrace::setregs(thread, registers)?;
            ptrace::step(thread, None)?;
            waitpid(thread, Some(WaitPidFlag::__WALL))?;
        }
        Run::Function(address) => {
            registers.rcx = arguments[3];
            registers.rax = 0;
            registers.rip = address;
            // It returns to nowhere, which stops the thread.
            registers.rsp -= 8;
            ptrace::write(thread, registers.rsp as ptrace::AddressType, 0)?;
            ptrace::setregs(thread, registers)?;
            ptrace::cont(thread, None)?;
            loop {
                match waitpid(thread, Some(WaitPidFlag::__WALL))? {
                    WaitStatus::Stopped(_, Signal::SIGSEGV) => break,
                    WaitStatus::Stopped(_, signal) => ptrace::cont(thread, signal)?,
                    ended => bail!("the program ended while it was patched: {ended:?}"),
                }
            }
        }
    }
    let after = ptrace::getregs(thread)?;
    ptrace::setregs(thread, before)?;
    if matches!(what, Run::Function(_)) && after.rip != 0 {
        bail!("the program could not take the patch's unwind table");
    }
    Ok(after.rax)
}
