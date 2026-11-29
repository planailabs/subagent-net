use thiserror::Error;

#[derive(Debug, Error)]
pub enum ZapcodeError {
    #[error("parse error: {0}")]
    ParseError(String),

    #[error("unsupported syntax at {span}: {description}")]
    UnsupportedSyntax { span: String, description: String },

    #[error("compile error: {0}")]
    CompileError(String),

    #[error("runtime error: {0}")]
    RuntimeError(String),

    #[error("type error: {0}")]
    TypeError(String),

    #[error("reference error: {0} is not defined")]
    ReferenceError(String),

    /// (subnet patch) What JavaScript throws as a `SyntaxError` at run time
    /// (`JSON.parse` of bad JSON).
    #[error("syntax error: {0}")]
    SyntaxError(String),

    /// (subnet patch) What JavaScript throws as a `RangeError`.
    #[error("range error: {0}")]
    RangeError(String),

    #[error("unknown external function: {0}")]
    UnknownExternalFunction(String),

    #[error("memory limit exceeded: {0}")]
    MemoryLimitExceeded(String),

    #[error("execution time limit exceeded")]
    TimeLimitExceeded,

    #[error("stack overflow (depth {0})")]
    StackOverflow(usize),

    #[error("allocation limit exceeded")]
    AllocationLimitExceeded,

    #[error("nesting limit exceeded: {0} levels deep")]
    NestingLimitExceeded(usize),

    #[error("source too large: {0} bytes")]
    SourceTooLarge(usize),

    #[error("snapshot error: {0}")]
    SnapshotError(String),

    #[error("sandbox violation: {0}")]
    SandboxViolation(String),

    /// (subnet patch) A value the guest threw: `catch` gets it as it was
    /// thrown (an object stays an object), not as its text.
    #[error("runtime error: {}", thrown_text(.0))]
    Thrown(crate::value::Value),

    /// (subnet patch) A generator's `return(v)` going through its body from
    /// the `yield` it waited at: `finally` blocks run, `catch` blocks don't,
    /// and the generator is done with `v`. Never leaves the VM.
    #[error("runtime error: a generator's return escaped")]
    GeneratorReturn(crate::value::Value),

    /// (0027) What ended a run (a limit, or the failed wait of a timer)
    /// while an interval was still pending: a `setInterval` never cleared
    /// keeps a run going, as it keeps node's process alive.
    #[error("{0} (the run was kept going by an interval still pending: a setInterval never cleared with clearInterval)")]
    IntervalPending(Box<ZapcodeError>),

    /// (0030) `process.exit(code)`'s end of the run (the host's prelude calls
    /// `__exit(code)`): nothing catches it, no `finally` runs.
    #[error("the process exited with code {0}")]
    Exit(i64),

    /// (0030) How a run reporting its failures (`ZapcodeRun::with_report`)
    /// failed: `error`, as node prints it (`report`: an uncaught error's
    /// inspection, a rejection nothing handled as node words it), and what
    /// the script logged before (the console global's lines).
    #[error("{report}")]
    Uncaught { error: Box<ZapcodeError>, report: String, console: String },
}

/// A thrown value as text: an object's `message` (after its `name`, if it
/// has one; both own or inherited, as an error's are), anything else as
/// JavaScript would print it.
fn thrown_text(v: &crate::value::Value) -> String {
    use crate::value::Value;
    if let Value::Object(o) = v {
        if let Some(Value::String(m)) = o.lookup_data("message") {
            return match o.lookup_data("name") {
                Some(Value::String(n)) if !n.is_empty() => format!("{n}: {m}"),
                _ => m.to_string(),
            };
        }
    }
    v.to_js_string()
}

impl ZapcodeError {
    /// (subnet patch) A limit a script must not get past: not catchable.
    pub fn is_limit(&self) -> bool {
        matches!(
            self,
            ZapcodeError::MemoryLimitExceeded(_)
                | ZapcodeError::TimeLimitExceeded
                | ZapcodeError::StackOverflow(_)
                | ZapcodeError::AllocationLimitExceeded
                | ZapcodeError::IntervalPending(_)
        )
    }

    /// (0030) What nothing in the script catches: a limit, or the end
    /// `process.exit()` makes.
    pub fn is_uncatchable(&self) -> bool {
        self.is_limit() || matches!(self, ZapcodeError::Exit(_))
    }

    /// (0030) The error itself, out of its report.
    pub fn inner(&self) -> &ZapcodeError {
        match self {
            ZapcodeError::Uncaught { error, .. } => error.inner(),
            e => e,
        }
    }

    /// (subnet patch) The VM's own error again, from what `js_error` made
    /// of it (a `finally` block ran in between).
    pub(crate) fn from_js_error(name: &str, message: String) -> ZapcodeError {
        match name {
            "TypeError" => ZapcodeError::TypeError(message),
            "ReferenceError" => match message.strip_suffix(" is not defined") {
                Some(n) => ZapcodeError::ReferenceError(n.to_string()),
                None => ZapcodeError::RuntimeError(format!("ReferenceError: {message}")),
            },
            "SyntaxError" => ZapcodeError::SyntaxError(message),
            "RangeError" => ZapcodeError::RangeError(message),
            _ => ZapcodeError::RuntimeError(message),
        }
    }

    /// (subnet patch) What `catch` gets for this error, as JavaScript
    /// would throw it: the built-in error's name, and its message.
    pub(crate) fn js_error(&self) -> (&'static str, String) {
        match self {
            ZapcodeError::TypeError(m) => ("TypeError", m.clone()),
            ZapcodeError::ReferenceError(n) => ("ReferenceError", format!("{n} is not defined")),
            ZapcodeError::SyntaxError(m) => ("SyntaxError", m.clone()),
            ZapcodeError::RangeError(m) => ("RangeError", m.clone()),
            ZapcodeError::NestingLimitExceeded(n) => ("RangeError", format!("nesting limit exceeded: {n} levels deep")),
            ZapcodeError::UnknownExternalFunction(n) => ("TypeError", format!("{n} is not a function")),
            ZapcodeError::RuntimeError(m) | ZapcodeError::CompileError(m) | ZapcodeError::ParseError(m) | ZapcodeError::SnapshotError(m) | ZapcodeError::SandboxViolation(m) => ("Error", m.clone()),
            other => ("Error", other.to_string()),
        }
    }
}

pub type Result<T> = std::result::Result<T, ZapcodeError>;
