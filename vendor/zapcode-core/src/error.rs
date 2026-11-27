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
/// has one), anything else as JavaScript would print it.
fn thrown_text(v: &crate::value::Value) -> String {
    use crate::value::Value;
    if let Value::Object(o) = v {
        if let Some(Value::String(m)) = o.get("message") {
            return match o.get("name") {
                Some(Value::String(n)) if !n.is_empty() => format!("{n}: {m}"),
                _ => m.to_string(),
            };
        }
    }
    v.to_js_string()
}

pub type Result<T> = std::result::Result<T, ZapcodeError>;
