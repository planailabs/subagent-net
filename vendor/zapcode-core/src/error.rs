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
        )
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
