//! Compile a server listener once per reload. Object IDs are scoped to one
//! dispatch. Only the consumer owns game references and interprets handles.
pub use super::Error;
use super::{Globals, listeners::Function};
use crate::bindings::{BindingRegistry, StaticMethod, StaticValue};

mod parser;
mod runtime;
mod builtins;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Value>),
    Text { key: String, red: bool },
    Handle(u32),
}

/// The event argument is Handle(0). Other handles are allocated by the host.
pub const EVENT: u32 = 0;

/// Names are case sensitive. A method used in a truthiness guard also
/// requires an explicit property entry. Validate receiver kinds in Host.
pub struct Schema<'a> {
    pub properties: &'a [&'a str],
    pub methods: &'a [(&'a str, usize)],
}

pub trait Host {
    fn get(&mut self, object: u32, name: &str) -> Result<Value, String>;
    fn call(&mut self, object: u32, name: &str, args: &[Value]) -> Result<Value, String>;
    fn log(&mut self, message: &str);

    /// Borrow the current dispatch's game only for the duration of a static call.
    fn game(&self) -> Option<&dyn mod_api::Host> { None }

    fn static_id(&self, _id: u32) -> Result<mod_api::Identifier, String> {
        Err("expected a resource ID handle".into())
    }

    /// Resolve an event-local item handle. None denotes an empty stack.
    fn static_stack(&self, _id: u32) -> Result<Option<mod_api::ItemStack>, String> {
        Err("expected an item stack handle".into())
    }

    /// Allocate an event-local handle for a stack, resource ID or string set.
    fn static_object(&mut self, _value: StaticValue) -> Result<u32, String> {
        Err("unsupported native result object".into())
    }
}

impl Globals {
    /// Project only final receiver bindings. Script declarations take precedence.
    pub fn with_static_bindings(&self, bindings: &BindingRegistry) -> Self {
        let mut scope = self.clone();
        for (name, class) in bindings.receivers() {
            if !scope.0.contains_key(name) {
                std::sync::Arc::make_mut(&mut scope.0)
                    .insert(name.to_owned(), super::arrays::Element::Native(class.clone(), None));
            }
        }
        scope
    }
}

#[derive(Debug)]
pub struct Program {
    // Slot 0 is Value::Handle(EVENT). Other slots start Undefined on each run.
    slots: usize,
    body: Vec<Stmt>,
}

pub fn compile(callback: &Function, globals: &Globals, schema: &Schema<'_>) -> Result<Program, Error> {
    parser::compile(callback, globals, schema)
}

impl Program {
    pub fn run(&self, host: &mut dyn Host) -> Result<(), Error> {
        runtime::run(self, host)
    }
}

type Slot = usize;

#[derive(Debug)]
struct Stmt {
    line: usize,
    kind: Statement,
}

#[derive(Debug)]
enum Statement {
    Set(Slot, Expr),
    Eval(Expr),
    Block(Vec<Stmt>),
    If(Expr, Vec<Stmt>, Vec<Stmt>),
    // Match once, then fall through until Break. None is the default label.
    Switch(Expr, Vec<(Option<Expr>, Vec<Stmt>)>),
    Break,
    // A caught host error binds its message as Value::String.
    Try(Vec<Stmt>, Slot, Vec<Stmt>),
}

#[derive(Debug)]
struct Expr {
    line: usize,
    kind: Expression,
}

#[derive(Debug)]
enum Expression {
    Literal(Value),
    Local(Slot),
    Get(Box<Expr>, String),
    Call(Box<Expr>, String, Vec<Expr>),
    Static(StaticMethod, Vec<Expr>),
    And(Box<Expr>, Box<Expr>),
    Greater(Box<Expr>, Box<Expr>),
    Conditional(Box<Expr>, Box<Expr>, Box<Expr>),
    Builtin(Builtin, Vec<Expr>),
    // ForEach uses a statement body. Filter evaluates the predicate per item.
    ForEach(Box<Expr>, Slot, Vec<Stmt>),
    Filter(Box<Expr>, Slot, Box<Expr>),
}

#[derive(Clone, Copy, Debug)]
enum Builtin {
    // Receiver first for instance members. Template pieces alternate literal
    // strings and interpolated values. Translate takes a single string key.
    Includes, Length, Template, Translate, Red, Log,
}

// Sibling modules expose pub(super) functions. Runtime supplies the closure
// over its locals, attaches line numbers to host/apply errors, and propagates
// callback errors unchanged. iterate receives (array, filter, line, visit).
type Visit<'a> = dyn FnMut(Value) -> Result<Value, Error> + 'a;
const _: fn(&Value) -> bool = builtins::truthy;
const _: fn(Builtin, &[Value], &mut dyn Host) -> Result<Value, String> = builtins::apply;
const _: fn(Value, bool, usize, &mut Visit<'_>) -> Result<Value, Error> = builtins::iterate;
const _: fn(&Program, &mut dyn Host) -> Result<(), Error> = runtime::run;
