//! Compact execution of verified scalar-only modules. Register and variable
//! types come from the verifier; the slots therefore need only their payload.
//! Modules using handles, collections, latent calls or natives keep the full
//! value interpreter. Debugger stops also use that interpreter.

use crate::error::{ScriptError, ScriptErrorKind};
use crate::link::{FuncId, Instance, Program};
use crate::module::{BinOp, Instr, Module, Reg};
use crate::types::Type;
use crate::value::Value;

use super::{Budget, Completion, Frame, Vm};

pub(crate) struct ScalarProgram {
    functions: Vec<ScalarFunction>,
}

struct ScalarFunction {
    code: Vec<Op>,
    registers: usize,
}

enum Op {
    Const(Reg, u64),
    Move(Reg, Reg),
    Add(Reg, Reg, Reg),
    Sub(Reg, Reg, Reg),
    Mul(Reg, Reg, Reg),
    Lt(Reg, Reg, Reg),
    IntBinary(BinOp, Reg, Reg, Reg),
    FloatBinary(BinOp, Reg, Reg, Reg),
    BoolBinary(BinOp, Reg, Reg, Reg),
    Jump(u32),
    Branch(Reg, u32, u32),
    Call(u32, Vec<Reg>, Option<Reg>),
    Load(Reg, u32),
    Store(u32, Reg),
    Return(Option<Reg>),
    // Adjacent operations keep their original PCs, and are charged separately
    // when there is insufficient fuel to execute the entire sequence.
    LtBranch(Reg, Reg, Reg, u32, u32),
    AddJump(Reg, Reg, Reg, u32),
    LoadAddStore(Reg, u32, Reg),
}

fn scalar_type(ty: &Type) -> bool {
    matches!(ty, Type::Unit | Type::Bool | Type::Int | Type::Float)
}

fn encode(value: &Value) -> Option<u64> {
    Some(match value {
        Value::Unit => 0,
        Value::Bool(value) => u64::from(*value),
        Value::Int(value) => *value as u64,
        Value::Float(value) => value.to_bits(),
        _ => return None,
    })
}

fn decode(value: u64, ty: &Type) -> Value {
    match ty {
        Type::Unit => Value::Unit,
        Type::Bool => Value::Bool(value != 0),
        Type::Int => Value::Int(value as i64),
        Type::Float => Value::Float(f64::from_bits(value)),
        _ => unreachable!("verified scalar type"),
    }
}

impl ScalarProgram {
    pub(crate) fn link(module: &Module, constants: &[Value]) -> Option<Self> {
        if !module.variables.iter().all(|v| scalar_type(&v.ty)) {
            return None;
        }
        let mut functions = Vec::with_capacity(module.functions.len());
        for function in &module.functions {
            if !scalar_type(&function.ret) || !function.registers.iter().all(scalar_type) {
                return None;
            }
            let mut code = Vec::with_capacity(function.code.len());
            for instruction in &function.code {
                let op = match instruction {
                    Instr::Const { dst, index } => {
                        Op::Const(*dst, encode(&constants[*index as usize])?)
                    }
                    Instr::Move { dst, src } => Op::Move(*dst, *src),
                    Instr::Binary { op, dst, a, b } => match function.registers[usize::from(*a)] {
                        Type::Int => match op {
                            BinOp::Add => Op::Add(*dst, *a, *b),
                            BinOp::Sub => Op::Sub(*dst, *a, *b),
                            BinOp::Mul => Op::Mul(*dst, *a, *b),
                            BinOp::Lt => Op::Lt(*dst, *a, *b),
                            _ => Op::IntBinary(*op, *dst, *a, *b),
                        },
                        Type::Float => Op::FloatBinary(*op, *dst, *a, *b),
                        Type::Bool | Type::Unit => Op::BoolBinary(*op, *dst, *a, *b),
                        _ => return None,
                    },
                    Instr::Jump { target } => Op::Jump(*target),
                    Instr::Branch {
                        cond,
                        then,
                        otherwise,
                    } => Op::Branch(*cond, *then, *otherwise),
                    Instr::Call { func, args, dst } => Op::Call(*func, args.clone(), *dst),
                    Instr::LoadVar { dst, var } => Op::Load(*dst, *var),
                    Instr::StoreVar { var, src } => Op::Store(*var, *src),
                    Instr::Return { value } => Op::Return(*value),
                    _ => return None,
                };
                code.push(op);
            }
            // Keep every original instruction address executable, including
            // jumps into the middle of one of these sequences.
            for pc in 0..code.len() {
                let fused = match &code[pc..] {
                    [Op::Lt(dst, a, b), Op::Branch(cond, yes, no), ..] if dst == cond => {
                        Some(Op::LtBranch(*dst, *a, *b, *yes, *no))
                    }
                    [Op::Load(dst, var), Op::Add(out, a, b), Op::Store(target, src), ..]
                        if dst == out && dst == a && dst == src && var == target =>
                    {
                        Some(Op::LoadAddStore(*dst, *var, *b))
                    }
                    [Op::Add(dst, a, b), Op::Jump(target), ..] => {
                        Some(Op::AddJump(*dst, *a, *b, *target))
                    }
                    _ => None,
                };
                if let Some(fused) = fused {
                    code[pc] = fused;
                }
            }
            functions.push(ScalarFunction {
                code,
                registers: function.registers.len(),
            });
        }
        Some(Self { functions })
    }
}

#[inline(always)]
fn int_arithmetic<const CHECKED: bool>(op: BinOp, a: u64, b: u64) -> Result<u64, ScriptErrorKind> {
    let (a, b) = (a as i64, b as i64);
    let value = match op {
        BinOp::Add if CHECKED => a.checked_add(b),
        BinOp::Sub if CHECKED => a.checked_sub(b),
        BinOp::Mul if CHECKED => a.checked_mul(b),
        BinOp::Add => Some(a.wrapping_add(b)),
        BinOp::Sub => Some(a.wrapping_sub(b)),
        BinOp::Mul => Some(a.wrapping_mul(b)),
        BinOp::Div | BinOp::Rem if b == 0 => return Err(ScriptErrorKind::DivideByZero),
        BinOp::Div if CHECKED => a.checked_div(b),
        BinOp::Rem if CHECKED => a.checked_rem(b),
        BinOp::Div => Some(a.wrapping_div(b)),
        BinOp::Rem => Some(a.wrapping_rem(b)),
        BinOp::Eq => Some(i64::from(a == b)),
        BinOp::Ne => Some(i64::from(a != b)),
        BinOp::Lt => Some(i64::from(a < b)),
        BinOp::Le => Some(i64::from(a <= b)),
        BinOp::Gt => Some(i64::from(a > b)),
        BinOp::Ge => Some(i64::from(a >= b)),
        _ => unreachable!("verified integer operation"),
    };
    value
        .map(|v| v as u64)
        .ok_or_else(|| ScriptErrorKind::Overflow {
            op: format!("{op:?}"),
        })
}

#[inline(always)]
fn float_binary(op: BinOp, a: u64, b: u64) -> u64 {
    let (a, b) = (f64::from_bits(a), f64::from_bits(b));
    match op {
        BinOp::Add => (a + b).to_bits(),
        BinOp::Sub => (a - b).to_bits(),
        BinOp::Mul => (a * b).to_bits(),
        BinOp::Div => (a / b).to_bits(),
        BinOp::Rem => (a % b).to_bits(),
        BinOp::Eq => u64::from(a == b),
        BinOp::Ne => u64::from(a != b),
        BinOp::Lt => u64::from(a < b),
        BinOp::Le => u64::from(a <= b),
        BinOp::Gt => u64::from(a > b),
        BinOp::Ge => u64::from(a >= b),
        _ => unreachable!("verified float operation"),
    }
}

impl Vm {
    pub(super) fn start_scalar(
        &mut self,
        program: &Program,
        code: &ScalarProgram,
        instance: &mut Instance,
        func: FuncId,
        args: &[Value],
        budget: &mut Budget,
    ) -> Result<Completion, ScriptError> {
        // The entry and instance identity were checked by Vm::start.
        self.scalar_regs.clear();
        self.scalar_vars.clear();
        self.scalar_regs
            .resize(code.functions[func.0 as usize].registers, 0);
        for (slot, arg) in self.scalar_regs.iter_mut().zip(args) {
            *slot = encode(arg).expect("verified argument");
        }
        self.scalar_vars.extend(
            instance
                .vars
                .iter()
                .map(|v| encode(v).expect("verified variable")),
        );
        let frame_base = self.frames.len();
        self.frames.push(Frame {
            func: func.0,
            pc: 0,
            base: 0,
            ret_dst: None,
        });
        let result = if self.checked_arithmetic {
            self.run_scalar::<true>(program, code, budget, frame_base)
        } else {
            self.run_scalar::<false>(program, code, budget, frame_base)
        };
        // Commit even after a trap, matching the full interpreter's stores.
        for ((value, bits), variable) in instance
            .vars
            .iter_mut()
            .zip(&self.scalar_vars)
            .zip(&program.module().variables)
        {
            *value = decode(*bits, &variable.ty);
        }
        self.frames.truncate(frame_base);
        self.scalar_regs.clear();
        result.map(Completion::Returned)
    }

    fn run_scalar<const CHECKED: bool>(
        &mut self,
        program: &Program,
        code: &ScalarProgram,
        budget: &mut Budget,
        frame_base: usize,
    ) -> Result<Value, ScriptError> {
        let (mut func, mut pc, mut base) = (self.frames[frame_base].func, 0usize, 0usize);
        let mut remaining = budget.remaining;
        let result = 'run: loop {
            let function = &code.functions[func as usize];
            macro_rules! fail {
                ($kind:expr) => {{
                    self.frames.last_mut().expect("active").pc = pc;
                    break 'run Err(self.fail(program, frame_base, $kind));
                }};
            }
            if remaining == 0 {
                fail!(ScriptErrorKind::BudgetExceeded);
            }
            remaining -= 1;
            let regs = &mut self.scalar_regs;
            let r = |reg: Reg| base + usize::from(reg);
            macro_rules! arithmetic {
                ($op:expr, $a:expr, $b:expr) => {{
                    match int_arithmetic::<CHECKED>($op, $a, $b) {
                        Ok(value) => value,
                        Err(kind) => fail!(kind),
                    }
                }};
            }
            let mut next = pc + 1;
            match &function.code[pc] {
                Op::Const(dst, value) => regs[r(*dst)] = *value,
                Op::Move(dst, src) => regs[r(*dst)] = regs[r(*src)],
                Op::Add(dst, a, b) => {
                    regs[r(*dst)] = arithmetic!(BinOp::Add, regs[r(*a)], regs[r(*b)])
                }
                Op::Sub(dst, a, b) => {
                    regs[r(*dst)] = arithmetic!(BinOp::Sub, regs[r(*a)], regs[r(*b)])
                }
                Op::Mul(dst, a, b) => {
                    regs[r(*dst)] = arithmetic!(BinOp::Mul, regs[r(*a)], regs[r(*b)])
                }
                Op::Lt(dst, a, b) => {
                    regs[r(*dst)] = u64::from((regs[r(*a)] as i64) < regs[r(*b)] as i64)
                }
                Op::IntBinary(op, dst, a, b) => {
                    regs[r(*dst)] = arithmetic!(*op, regs[r(*a)], regs[r(*b)])
                }
                Op::FloatBinary(op, dst, a, b) => {
                    regs[r(*dst)] = float_binary(*op, regs[r(*a)], regs[r(*b)])
                }
                Op::BoolBinary(op, dst, a, b) => {
                    let (a, b) = (regs[r(*a)], regs[r(*b)]);
                    regs[r(*dst)] = match op {
                        BinOp::Eq => u64::from(a == b),
                        BinOp::Ne => u64::from(a != b),
                        BinOp::And => a & b,
                        BinOp::Or => a | b,
                        _ => unreachable!("verified boolean operation"),
                    };
                }
                Op::Jump(target) => next = *target as usize,
                Op::Branch(cond, yes, no) => {
                    next = if regs[r(*cond)] != 0 { *yes } else { *no } as usize
                }
                Op::Load(dst, var) => regs[r(*dst)] = self.scalar_vars[*var as usize],
                Op::Store(var, src) => self.scalar_vars[*var as usize] = regs[r(*src)],
                Op::LtBranch(dst, a, b, yes, no) => {
                    let taken = (regs[r(*a)] as i64) < regs[r(*b)] as i64;
                    regs[r(*dst)] = u64::from(taken);
                    if remaining > 0 {
                        remaining -= 1;
                        next = if taken { *yes } else { *no } as usize;
                    }
                }
                Op::AddJump(dst, a, b, target) => {
                    regs[r(*dst)] = arithmetic!(BinOp::Add, regs[r(*a)], regs[r(*b)]);
                    if remaining > 0 {
                        remaining -= 1;
                        next = *target as usize;
                    }
                }
                Op::LoadAddStore(dst, var, rhs) => {
                    regs[r(*dst)] = self.scalar_vars[*var as usize];
                    if remaining >= 2 {
                        remaining -= 1;
                        pc += 1;
                        let value = arithmetic!(BinOp::Add, regs[r(*dst)], regs[r(*rhs)]);
                        remaining -= 1;
                        regs[r(*dst)] = value;
                        self.scalar_vars[*var as usize] = value;
                        next = pc + 2;
                    }
                }
                Op::Call(callee, args, dst) => {
                    if self.frames.len() - frame_base >= self.max_depth {
                        fail!(ScriptErrorKind::StackOverflow);
                    }
                    self.frames.last_mut().expect("active").pc = pc;
                    let new_base = regs.len();
                    regs.resize(new_base + code.functions[*callee as usize].registers, 0);
                    for (index, arg) in args.iter().enumerate() {
                        regs[new_base + index] = regs[r(*arg)];
                    }
                    self.frames.push(Frame {
                        func: *callee,
                        pc: 0,
                        base: new_base,
                        ret_dst: *dst,
                    });
                    (func, pc, base) = (*callee, 0, new_base);
                    continue;
                }
                Op::Return(value) => {
                    let value = value.map_or(0, |value| regs[r(value)]);
                    let frame = self.frames.pop().expect("active");
                    regs.truncate(frame.base);
                    if self.frames.len() == frame_base {
                        break 'run Ok(decode(
                            value,
                            &program.module().functions[func as usize].ret,
                        ));
                    }
                    let caller = self.frames.last().expect("caller");
                    (func, pc, base) = (caller.func, caller.pc + 1, caller.base);
                    if let Some(dst) = frame.ret_dst {
                        regs[base + usize::from(dst)] = value;
                    }
                    continue;
                }
            }
            pc = next;
        };
        budget.remaining = remaining;
        result
    }
}
