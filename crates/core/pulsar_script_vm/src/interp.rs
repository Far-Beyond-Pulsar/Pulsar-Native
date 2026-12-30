//! The interpreter.
//!
//! Registers live in one growable stack shared by all frames; calls do not
//! recurse on the Rust stack, so script recursion depth is bounded only by
//! [`Vm::max_depth`]. Every instruction costs one step of the caller's
//! [`Budget`], so a runaway loop ends in an error, not a hang.

use std::sync::Arc;

pub(crate) mod scalar;
mod steps;

use steps::{latent_suspend_requested, wait_seconds, CallSite};

use crate::debugger::{
    DebugSnapshot, Debugger, FrameSnapshot, OutputValueSnapshot, RegisterSnapshot, StopReason,
};
use crate::error::{ScriptError, ScriptErrorKind};

use crate::link::{FuncId, Instance, Program};
use crate::module::{Instr, Reg};
use crate::native::Host;
use crate::value::Value;

/// Instructions a call may execute.
#[derive(Clone, Copy, Debug)]
pub struct Budget {
    pub remaining: u64,
}

impl Budget {
    pub fn new(steps: u64) -> Self {
        Self { remaining: steps }
    }
}

#[derive(Clone, Debug)]
struct Frame {
    func: u32,
    pc: usize,
    base: usize,
    /// Where the caller wants the result.
    ret_dst: Option<Reg>,
}

/// How a started or resumed call ended.
#[derive(Debug)]
pub enum Completion {
    Returned(Value),
    /// The call executed `Wait`: resume `continuation` after `seconds` of
    /// game time.
    Waiting {
        seconds: f64,
        continuation: Continuation,
    },
    /// Execution stopped at a breakpoint or stepping boundary. Pass the
    /// continuation to [`Vm::resume`] after issuing a command on the VM's
    /// debugger.
    Paused {
        snapshot: DebugSnapshot,
        continuation: Continuation,
    },
}

/// One suspended function of a [`Continuation`], by name, so it can be written
/// down and found again in the same program ([`Continuation::from_parts`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameState {
    pub function: String,
    pub pc: usize,
}

/// A suspended call: its frames and registers, for [`Vm::resume`]. Tied to
/// the module it was running (it survives relinking, not reloading).
#[derive(Clone, Debug)]
pub struct Continuation {
    module: Arc<crate::module::Module>,
    /// Frames with bases relative to `regs`.
    frames: Vec<Frame>,
    regs: Vec<Value>,
}

impl Continuation {
    pub fn module(&self) -> &Arc<crate::module::Module> {
        &self.module
    }

    /// Names of the suspended functions, outermost first.
    pub fn functions(&self) -> Vec<&str> {
        self.frames
            .iter()
            .map(|f| self.module.functions[f.func as usize].name.as_str())
            .collect()
    }

    /// The registers of all suspended functions.
    pub fn registers(&self) -> &[Value] {
        &self.regs
    }

    /// The suspended functions, outermost first, as [`from_parts`](Self::from_parts)
    /// takes them.
    pub fn frame_states(&self) -> Vec<FrameState> {
        self.frames
            .iter()
            .map(|f| FrameState {
                function: self.module.functions[f.func as usize].name.clone(),
                pc: f.pc,
            })
            .collect()
    }

    /// The type of each of [`registers`](Self::registers).
    pub fn register_types(&self) -> Vec<&crate::types::Type> {
        self.frames
            .iter()
            .flat_map(|f| &self.module.functions[f.func as usize].registers)
            .collect()
    }

    /// A call suspended as `frames` and `registers` say, in `program`, for a
    /// loaded game. `None` for a register means the value it starts with. The
    /// same rules as [`rebase`](Self::rebase) apply: the functions must be
    /// there, with the same number of registers, each outer frame parked on the
    /// call of the next one and the innermost just after a wait.
    pub fn from_parts(
        program: &Program,
        frames: &[FrameState],
        registers: Vec<Option<Value>>,
    ) -> Result<Continuation, String> {
        let module = program.module();
        if frames.is_empty() {
            return Err("a suspended call has no functions".into());
        }
        let mut built = Vec::with_capacity(frames.len());
        let mut values = Vec::with_capacity(registers.len());
        let mut given = registers.into_iter();
        let mut ret_dst = None;
        for (depth, state) in frames.iter().enumerate() {
            let (index, function) = module
                .function(&state.function)
                .ok_or_else(|| format!("function `{}` no longer exists", state.function))?;
            let base = values.len();
            for default in &program.registers[index as usize] {
                let value = given
                    .next()
                    .ok_or_else(|| format!("function `{}` changed its registers", function.name))?;
                values.push(value.unwrap_or_else(|| default.clone()));
            }
            built.push(Frame {
                func: index,
                pc: state.pc,
                base,
                ret_dst,
            });
            match frames.get(depth + 1) {
                Some(next) => match function.code.get(state.pc) {
                    Some(Instr::Call { func, dst, .. })
                        if module.functions.get(*func as usize).map(|f| &f.name)
                            == Some(&next.function) =>
                    {
                        ret_dst = *dst;
                    }
                    _ => {
                        return Err(format!(
                            "function `{}` no longer calls the waiting function at {}",
                            function.name, state.pc
                        ))
                    }
                },
                None => {
                    let waited = state.pc.checked_sub(1).and_then(|pc| function.code.get(pc));
                    if !matches!(waited, Some(Instr::Wait { .. } | Instr::CallNative { .. })) {
                        return Err(format!(
                            "function `{}` no longer waits at {}",
                            function.name,
                            state.pc.saturating_sub(1)
                        ));
                    }
                }
            }
        }
        if given.next().is_some() {
            return Err("the waiting functions changed their registers".into());
        }
        Ok(Continuation {
            module: Arc::clone(module),
            frames: built,
            regs: values,
        })
    }

    /// Snapshot the suspended registers without resuming execution.
    pub fn register_values(&self) -> Vec<Vec<Value>> {
        self.frames
            .iter()
            .map(|frame| {
                let count = self.module.functions[frame.func as usize].registers.len();
                self.regs[frame.base..frame.base + count].to_vec()
            })
            .collect()
    }

    /// Move this suspended call onto `module`, a new version of the module
    /// it was running (a class reload), if its code layout is
    /// compatible. For every suspended frame, the new module must have a
    /// function with the same name and the same parameter, return and
    /// register types and the same number of instructions; the innermost
    /// frame must still resume right after a `Wait`, and every outer
    /// frame must still be at a `Call` of the next frame's function. Then
    /// the call continues in the new code at the same pcs with its
    /// registers as they are. Otherwise the reason is returned and the
    /// call cannot continue.
    pub fn rebase(&self, module: &Arc<crate::module::Module>) -> Result<Continuation, String> {
        let mut frames = Vec::with_capacity(self.frames.len());
        let mut new_indices = Vec::with_capacity(self.frames.len());
        for frame in &self.frames {
            let old = &self.module.functions[frame.func as usize];
            let (index, new) = module
                .function(&old.name)
                .ok_or_else(|| format!("function `{}` no longer exists", old.name))?;
            if new.params != old.params || new.ret != old.ret || new.registers != old.registers {
                return Err(format!(
                    "function `{}` changed its parameters or registers",
                    old.name
                ));
            }
            if new.code.len() != old.code.len() {
                return Err(format!(
                    "function `{}` changed its instruction count ({} -> {})",
                    old.name,
                    old.code.len(),
                    new.code.len()
                ));
            }
            new_indices.push(index);
            frames.push(Frame {
                func: index,
                ..frame.clone()
            });
        }
        for (depth, frame) in frames.iter().enumerate() {
            let code = &module.functions[frame.func as usize].code;
            let name = &module.functions[frame.func as usize].name;
            match new_indices.get(depth + 1) {
                // Outer frame: parked on the call of the next frame.
                Some(&callee) => {
                    if !matches!(code.get(frame.pc), Some(Instr::Call { func, .. }) if *func == callee)
                    {
                        return Err(format!(
                            "function `{name}` no longer calls the waiting function at {}",
                            frame.pc
                        ));
                    }
                }
                // Innermost: resumes right after its `Wait`.
                None => {
                    let waited = frame.pc.checked_sub(1).and_then(|pc| code.get(pc));
                    if !matches!(waited, Some(Instr::Wait { .. } | Instr::CallNative { .. })) {
                        return Err(format!(
                            "function `{name}` no longer waits at {}",
                            frame.pc.saturating_sub(1)
                        ));
                    }
                }
            }
        }
        Ok(Continuation {
            module: Arc::clone(module),
            frames,
            regs: self.regs.clone(),
        })
    }
}

/// Default [`Vm::max_depth`].
pub const DEFAULT_MAX_DEPTH: usize = 256;

/// Execution state reused across calls (register stack and scratch).
pub struct Vm {
    regs: Vec<Value>,
    frames: Vec<Frame>,
    args: Vec<Value>,
    scalar_regs: Vec<u64>,
    scalar_vars: Vec<u64>,
    /// Call depth limit ([`ScriptErrorKind::StackOverflow`] past it).
    pub max_depth: usize,
    /// Integer `Add`, `Sub`, `Mul`, `Div`, `Rem` and `Neg` that overflow,
    /// and `FloatToInt` of a value outside `int` (or NaN), raise
    /// [`ScriptErrorKind::Overflow`] instead of wrapping or saturating.
    /// Off by default, like a Rust release build; the engine turns
    /// it on in the editor and Play-in-Editor and off in shipping builds.
    pub checked_arithmetic: bool,
    /// Optional language-neutral debugger attached to this VM. It stops in
    /// interpreted code only: with a debugger attached, a function of a
    /// program with generated code ([`Program::link_compiled`]) runs in the
    /// interpreter if it kept its instruction stream, and runs its
    /// generated code, with no stops, if it has none.
    pub debugger: Option<Debugger>,
}

impl Default for Vm {
    fn default() -> Self {
        Self {
            regs: Vec::new(),
            frames: Vec::new(),
            args: Vec::new(),
            scalar_regs: Vec::new(),
            scalar_vars: Vec::new(),
            max_depth: DEFAULT_MAX_DEPTH,
            checked_arithmetic: false,
            debugger: None,
        }
    }
}

impl Vm {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn attach_debugger(&mut self, debugger: Debugger) {
        self.debugger = Some(debugger);
    }

    pub fn detach_debugger(&mut self) -> Option<Debugger> {
        self.debugger.take()
    }

    /// Run `func` of `program` with `args` on `instance` to completion. A
    /// function that waits or pauses fails with [`ScriptErrorKind::Suspended`];
    /// use [`start`](Self::start) where waiting or debugger stops are allowed.
    pub fn call(
        &mut self,
        program: &Program,
        instance: &mut Instance,
        func: FuncId,
        args: &[Value],
        host: &mut Host<'_>,
        budget: &mut Budget,
    ) -> Result<Value, ScriptError> {
        match self.start(program, instance, func, args, host, budget)? {
            Completion::Returned(value) => Ok(value),
            Completion::Waiting { .. } | Completion::Paused { .. } => {
                Err(ScriptError::new(ScriptErrorKind::Suspended))
            }
        }
    }

    /// Run `func` of `program` with `args` on `instance` until it returns
    /// or waits.
    pub fn start(
        &mut self,
        program: &Program,
        instance: &mut Instance,
        func: FuncId,
        args: &[Value],
        host: &mut Host<'_>,
        budget: &mut Budget,
    ) -> Result<Completion, ScriptError> {
        let module = Arc::clone(program.module());
        let function = module.functions.get(func.0 as usize).ok_or_else(|| {
            ScriptError::new(ScriptErrorKind::BadEntryCall(format!(
                "no function {}",
                func.0
            )))
        })?;
        if args.len() != function.params.len()
            || !args.iter().zip(&function.params).all(|(v, t)| v.fits(t))
        {
            return Err(ScriptError::new(ScriptErrorKind::BadEntryCall(format!(
                "`{}` takes ({}), got {:?}",
                function.name,
                function
                    .params
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", "),
                args
            ))));
        }
        if !Arc::ptr_eq(&instance.module, &module) {
            return Err(ScriptError::new(ScriptErrorKind::BadEntryCall(
                "instance does not belong to this program".into(),
            )));
        }

        if let Some(code) = &program.scalar {
            if self.debugger.as_ref().is_none_or(Debugger::is_idle) {
                return self.start_scalar(program, code, instance, func, args, budget);
            }
        }

        let stack_base = self.regs.len();
        let frame_base = self.frames.len();
        self.push_frame(program, func.0, args.iter().cloned(), None);
        let result = self.run(program, instance, host, budget, frame_base);
        self.regs.truncate(stack_base);
        self.frames.truncate(frame_base);
        result
    }

    /// Continue a suspended call until it returns or waits again.
    pub fn resume(
        &mut self,
        program: &Program,
        instance: &mut Instance,
        continuation: Continuation,
        host: &mut Host<'_>,
        budget: &mut Budget,
    ) -> Result<Completion, ScriptError> {
        if !Arc::ptr_eq(&continuation.module, program.module())
            || !Arc::ptr_eq(&instance.module, program.module())
        {
            return Err(ScriptError::new(ScriptErrorKind::BadEntryCall(
                "continuation does not belong to this program".into(),
            )));
        }
        let stack_base = self.regs.len();
        let frame_base = self.frames.len();
        self.regs.extend(continuation.regs);
        self.frames
            .extend(continuation.frames.into_iter().map(|mut f| {
                f.base += stack_base;
                f
            }));
        let result = self.run(program, instance, host, budget, frame_base);
        self.regs.truncate(stack_base);
        self.frames.truncate(frame_base);
        result
    }

    fn push_frame(
        &mut self,
        program: &Program,
        func: u32,
        args: impl Iterator<Item = Value>,
        ret_dst: Option<Reg>,
    ) {
        let base = self.regs.len();
        self.regs
            .extend(program.registers[func as usize].iter().cloned());
        for (slot, arg) in self.regs[base..].iter_mut().zip(args) {
            *slot = arg;
        }
        self.frames.push(Frame {
            func,
            pc: 0,
            base,
            ret_dst,
        });
    }

    /// [`push_frame`](Self::push_frame) for a call from the running frame:
    /// the arguments are copied register to register, with no intermediate
    /// allocation.
    fn push_frame_from(
        &mut self,
        program: &Program,
        func: u32,
        caller_base: usize,
        args: &[Reg],
        ret_dst: Option<Reg>,
    ) {
        let base = self.regs.len();
        self.regs
            .extend(program.registers[func as usize].iter().cloned());
        for (slot, arg) in args.iter().enumerate() {
            self.regs[base + slot] = self.regs[caller_base + usize::from(*arg)].clone();
        }
        self.frames.push(Frame {
            func,
            pc: 0,
            base,
            ret_dst,
        });
    }

    /// Park the call that started at `frame_base` as a continuation. The
    /// innermost frame's `pc` is already past the `Wait`. Seconds that are
    /// NaN or negative must already be clamped to zero.
    fn suspend(&mut self, program: &Program, frame_base: usize, seconds: f64) -> Completion {
        let stack_base = self.frames[frame_base].base;
        let frames = self
            .frames
            .drain(frame_base..)
            .map(|mut f| {
                f.base -= stack_base;
                f
            })
            .collect();
        let regs = self.regs.split_off(stack_base);
        let continuation = Continuation {
            module: Arc::clone(program.module()),
            frames,
            regs,
        };
        Completion::Waiting {
            seconds,
            continuation,
        }
    }

    /// Pop the returning frame. `Some` when it was the call's outermost
    /// frame (the call is done); otherwise hand `value` to the caller and
    /// move it past its `Call`.
    fn finish_frame(&mut self, value: Value, frame_base: usize) -> Option<Completion> {
        let frame = self.frames.pop().expect("active");
        self.regs.truncate(frame.base);
        if self.frames.len() == frame_base {
            return Some(Completion::Returned(value));
        }
        let caller = self.frames.last_mut().expect("caller");
        caller.pc += 1;
        if let Some(dst) = frame.ret_dst {
            self.regs[caller.base + usize::from(dst)] = value;
        }
        None
    }

    fn fail(&self, program: &Program, frame_base: usize, kind: ScriptErrorKind) -> ScriptError {
        let module = program.module();
        let frames = self.frames[frame_base..].iter().rev();
        let trace = frames
            .clone()
            .map(|f| (module.functions[f.func as usize].name.clone(), f.pc))
            .collect();
        let locations = frames
            .map(|f| module.functions[f.func as usize].location(f.pc).cloned())
            .collect();
        ScriptError {
            kind,
            trace,
            locations,
        }
    }

    fn run(
        &mut self,
        program: &Program,
        instance: &mut Instance,
        host: &mut Host<'_>,
        budget: &mut Budget,
        frame_base: usize,
    ) -> Result<Completion, ScriptError> {
        let module = Arc::clone(program.module());
        loop {
            if let Some(code) = self.generated_code(program, &module) {
                let exit = self.step_generated(&**code, program, &mut instance.vars, host, budget);
                if let Some(done) = self.after_generated_exit(program, frame_base, exit)? {
                    return Ok(done);
                }
                continue;
            }
            self.charge(program, frame_base, budget)?;
            let &Frame { func, pc, base, .. } = self.frames.last().expect("a frame is active");
            if let Some(paused) = self.debugger_pause(program, instance, frame_base, func, pc) {
                return Ok(paused);
            }
            let r = |reg: Reg| base + usize::from(reg);
            let mut next = pc + 1;

            match &module.functions[func as usize].code[pc] {
                Instr::Const { dst, index } => {
                    self.regs[r(*dst)] = program.constants[*index as usize].clone();
                }
                Instr::Move { dst, src } => {
                    self.regs[r(*dst)] = self.regs[r(*src)].clone();
                }
                Instr::Unary { op, dst, src } => self
                    .unary_instr(*op, r(*dst), r(*src))
                    .map_err(|kind| self.fail(program, frame_base, kind))?,
                Instr::Binary { op, dst, a, b } => self
                    .binary_instr(*op, r(*dst), (r(*a), r(*b)))
                    .map_err(|kind| self.fail(program, frame_base, kind))?,
                Instr::Jump { target } => next = *target as usize,
                Instr::Branch {
                    cond,
                    then,
                    otherwise,
                } => {
                    let taken = matches!(self.regs[r(*cond)], Value::Bool(true));
                    next = if taken { *then } else { *otherwise } as usize;
                }
                Instr::Call {
                    func: callee,
                    args,
                    dst,
                } => {
                    let site = CallSite {
                        callee: *callee,
                        caller_base: base,
                        args,
                        dst: *dst,
                    };
                    self.enter_call(program, frame_base, site)?;
                    continue;
                }
                Instr::CallNative { import, args, dst } => {
                    let native = &program.natives[*import as usize];
                    self.call_native_instr(native, host, base, args, *dst)
                        .map_err(|kind| self.fail(program, frame_base, kind))?;
                    if latent_suspend_requested(host) {
                        return Ok(self.park(program, frame_base, next, 0.0));
                    }
                }
                Instr::LoadVar { dst, var } => {
                    self.regs[r(*dst)] = instance.vars[*var as usize].clone();
                }
                Instr::StoreVar { var, src } => {
                    instance.vars[*var as usize] = self.regs[r(*src)].clone();
                }
                Instr::SelfEntity { dst } => {
                    self.regs[r(*dst)] = Value::Entity(host.entity);
                }
                Instr::Now { dst } => {
                    self.regs[r(*dst)] = Value::Float(host.time);
                }
                Instr::Wait { seconds } => {
                    let seconds = wait_seconds(&self.regs[r(*seconds)]);
                    return Ok(self.park(program, frame_base, next, seconds));
                }
                Instr::Collection { op, dst, args } => {
                    self.collection_instr(*op, base, *dst, args)
                        .map_err(|kind| self.fail(program, frame_base, kind))?;
                }
                Instr::Return { value } => {
                    let value = value.map_or(Value::Unit, |v| self.regs[r(v)].clone());
                    match self.finish_frame(value, frame_base) {
                        Some(done) => return Ok(done),
                        None => continue,
                    }
                }
            }
            self.frames.last_mut().expect("active").pc = next;
        }
    }

    fn snapshot(
        &self,
        program: &Program,
        instance: &Instance,
        frame_base: usize,
        reason: StopReason,
    ) -> DebugSnapshot {
        let module = program.module();
        let call_stack = self.frames[frame_base..]
            .iter()
            .map(|frame| {
                let function = &module.functions[frame.func as usize];
                FrameSnapshot {
                    function: function.name.clone(),
                    pc: frame.pc,
                    location: function.location(frame.pc).cloned(),
                    registers: function
                        .registers
                        .iter()
                        .enumerate()
                        .map(|(index, ty)| RegisterSnapshot {
                            index,
                            ty: ty.to_string(),
                            value: self.regs[frame.base + index].clone(),
                        })
                        .collect(),
                    output_values: function
                        .debug
                        .as_ref()
                        .into_iter()
                        .flat_map(|debug| debug.register_sources.iter())
                        .filter_map(|source| {
                            let register = usize::from(source.register);
                            Some(OutputValueSnapshot {
                                node: source.node.clone(),
                                pin: source.pin.clone(),
                                register,
                                value: self.regs.get(frame.base + register)?.clone(),
                            })
                        })
                        .collect(),
                }
            })
            .collect();
        let instance_variables = module
            .variables
            .iter()
            .zip(&instance.vars)
            .map(|(variable, value)| (variable.name.clone(), value.clone()))
            .collect();
        DebugSnapshot {
            reason,
            call_stack,
            instance_variables,
        }
    }
}
