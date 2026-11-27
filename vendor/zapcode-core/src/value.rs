use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::Arc;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Value {
    Undefined,
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(Arc<str>),
    Array(Vec<Value>),
    Object(IndexMap<Arc<str>, Value>),
    /// Internal, transient marker produced by the `Spread` instruction and
    /// consumed by `CreateArray`/`CreateObject`. Never surfaces to user code.
    /// Serializable because it can be live on the operand stack across a
    /// suspension (e.g. `[...a, await f()]`).
    Spread(Box<Value>),
    Function(Closure),
    /// Internal: a bound method on a built-in object (e.g., console.log, Math.floor).
    /// Not visible to user code — used to dispatch builtin calls.
    ///
    /// Serializable because it can be live on the operand stack across a
    /// suspension: `Math.max(await f(), 2)` evaluates the method value first,
    /// then suspends while evaluating an argument. Skipping it made every such
    /// run impossible to snapshot.
    BuiltinMethod {
        object_name: Arc<str>,
        method_name: Arc<str>,
    },
    /// A generator object — calling function* creates one of these.
    /// Generators are stateful and cannot be serialized mid-yield.
    ///
    /// Keep skipped variants last: `serde` derives serialization tags over
    /// every variant but deserialization tags over the live ones only, so a
    /// skipped variant in front of a live one shifts the tag and makes the
    /// value serialize cleanly and then fail to load.
    #[serde(skip)]
    Generator(GeneratorObject),
}

/// Identifies a function in the compiled program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FunctionId(pub usize);

/// A closure captures the enclosing scope's variables.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Closure {
    pub func_id: FunctionId,
    pub captured: Vec<(String, Value)>,
    /// Own properties assigned to the function object (e.g. `F.prototype`,
    /// `f.meta = …`). Value-typed like arrays/objects; written back on mutation.
    #[serde(default)]
    pub properties: IndexMap<Arc<str>, Value>,
}

/// The state of a generator object.
#[derive(Debug, Clone)]
pub struct GeneratorObject {
    /// Unique ID for this generator instance (used as key in VM generator registry).
    pub id: u64,
    /// The function this generator was created from.
    pub func_id: FunctionId,
    /// Captured closure variables.
    pub captured: Vec<(String, Value)>,
    /// Suspended execution state. None = not yet started.
    pub suspended: Option<SuspendedFrame>,
    /// Whether the generator has completed.
    pub done: bool,
}

/// Saved execution state of a suspended generator.
#[derive(Debug, Clone)]
pub struct SuspendedFrame {
    pub ip: usize,
    pub locals: Vec<Value>,
    pub stack: Vec<Value>,
}

impl Value {
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Undefined => "undefined",
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Int(_) | Value::Float(_) => "number",
            Value::String(_) => "string",
            Value::Array(_) => "object",
            Value::Object(_) => "object",
            Value::Function(_) | Value::BuiltinMethod { .. } => "function",
            Value::Generator(_) => "object",
            Value::Spread(_) => "object",
        }
    }

    pub fn is_truthy(&self) -> bool {
        match self {
            Value::Undefined | Value::Null => false,
            Value::Bool(b) => *b,
            Value::Int(n) => *n != 0,
            Value::Float(n) => *n != 0.0 && !n.is_nan(),
            Value::String(s) => !s.is_empty(),
            Value::Array(_)
            | Value::Object(_)
            | Value::Function(_)
            | Value::BuiltinMethod { .. }
            | Value::Generator(_)
            | Value::Spread(_) => true,
        }
    }

    pub fn to_number(&self) -> f64 {
        match self {
            Value::Undefined => f64::NAN,
            Value::Null => 0.0,
            Value::Bool(true) => 1.0,
            Value::Bool(false) => 0.0,
            Value::Int(n) => *n as f64,
            Value::Float(n) => *n,
            Value::String(s) => s.parse::<f64>().unwrap_or(f64::NAN),
            _ => f64::NAN,
        }
    }

    pub fn to_js_string(&self) -> String {
        match self {
            Value::Undefined => "undefined".to_string(),
            Value::Null => "null".to_string(),
            Value::Bool(b) => b.to_string(),
            Value::Int(n) => n.to_string(),
            Value::Float(n) => {
                if n.is_infinite() {
                    if *n > 0.0 {
                        "Infinity".to_string()
                    } else {
                        "-Infinity".to_string()
                    }
                } else if n.is_nan() {
                    "NaN".to_string()
                } else {
                    // Remove trailing ".0" for whole numbers
                    n.to_string()
                }
            }
            Value::String(s) => s.to_string(),
            Value::Array(arr) => {
                let items: Vec<String> = arr.iter().map(|v| v.to_js_string()).collect();
                items.join(",")
            }
            Value::Object(_) => "[object Object]".to_string(),
            Value::Function(_) | Value::BuiltinMethod { .. } => "function".to_string(),
            Value::Generator(_) => "[object Generator]".to_string(),
            Value::Spread(_) => "[object Spread]".to_string(),
        }
    }

    /// True if this value nests deeper than `max` levels.
    ///
    /// Iterative on purpose: this is the guard that keeps every *recursive*
    /// traversal of a `Value` (clone, drop, `Display`, `JSON.stringify`,
    /// postcard, host encoders) bounded, so it must not itself recurse.
    pub fn exceeds_depth(&self, max: usize) -> bool {
        self.depth_checked_size(max).is_none()
    }

    /// Measure this value's retained bytes while checking its nesting depth,
    /// returning `None` if it nests deeper than `max`.
    ///
    /// One walk rather than two: admitting a value to the VM needs both
    /// answers, and this runs on every composite push.
    pub fn depth_checked_size(&self, max: usize) -> Option<usize> {
        use std::collections::HashSet;

        let mut seen_strings: Option<HashSet<usize>> = None;
        let mut total: usize = 0;
        let mut stack: Vec<(&Value, usize)> = vec![(self, 0)];

        while let Some((v, depth)) = stack.pop() {
            if depth > max {
                return None;
            }
            total = total.saturating_add(std::mem::size_of::<Value>());
            let child = depth + 1;
            match v {
                Value::String(s) => {
                    if first_sight(&mut seen_strings, s) {
                        total = total.saturating_add(s.len());
                    }
                }
                Value::Array(items) => {
                    total = total.saturating_add(items.capacity() * std::mem::size_of::<Value>());
                    stack.extend(items.iter().map(|c| (c, child)));
                }
                Value::Object(map) => {
                    total = total.saturating_add(
                        map.len()
                            * (std::mem::size_of::<Value>() + std::mem::size_of::<Arc<str>>()),
                    );
                    for (k, val) in map {
                        if first_sight(&mut seen_strings, k) {
                            total = total.saturating_add(k.len());
                        }
                        stack.push((val, child));
                    }
                }
                Value::Spread(inner) => stack.push((inner.as_ref(), child)),
                Value::Function(closure) => {
                    for (name, val) in &closure.captured {
                        total = total.saturating_add(name.len());
                        stack.push((val, child));
                    }
                    for (k, val) in &closure.properties {
                        total = total.saturating_add(k.len());
                        stack.push((val, child));
                    }
                }
                Value::Generator(gen_obj) => {
                    for (name, val) in &gen_obj.captured {
                        total = total.saturating_add(name.len());
                        stack.push((val, child));
                    }
                    if let Some(frame) = &gen_obj.suspended {
                        stack.extend(frame.locals.iter().map(|c| (c, child)));
                        stack.extend(frame.stack.iter().map(|c| (c, child)));
                    }
                }
                _ => {}
            }
        }

        Some(total)
    }

    /// Strict equality (===)
    pub fn strict_eq(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::Float(a), Value::Float(b)) => a == b,
            (Value::Int(a), Value::Float(b)) => (*a as f64) == *b,
            (Value::Float(a), Value::Int(b)) => *a == (*b as f64),
            (Value::String(a), Value::String(b)) => a == b,
            // Reference equality for arrays/objects
            _ => false,
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_js_string())
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        self.strict_eq(other)
    }
}

/// Measures how many bytes of heap the given values retain between them.
///
/// Deduplicates strings by `Arc` identity: assigning one string to a thousand
/// array slots shares a single buffer, and charging for it a thousand times
/// would fail a run that is nowhere near the memory limit. Arrays and objects
/// are value-typed (deep-copied on assignment), so they are never shared and
/// need no such bookkeeping.
///
/// The result is an estimate — it counts the payload of every live container
/// and string, not allocator overhead.
///
/// `should_continue` is polled every 65,536 nodes so a walk over a very large
/// live set still honours the wall-clock limit; returning `false` aborts the
/// walk with `None`.
pub fn retained_size<'a, I>(roots: I, should_continue: &dyn Fn() -> bool) -> Option<usize>
where
    I: IntoIterator<Item = &'a Value>,
{
    use std::collections::HashSet;

    let mut seen_strings: Option<HashSet<usize>> = None;
    let mut total: usize = 0;
    let mut stack: Vec<&Value> = roots.into_iter().collect();
    let mut nodes: usize = 0;

    while let Some(v) = stack.pop() {
        nodes += 1;
        if nodes.is_multiple_of(65_536) && !should_continue() {
            return None;
        }
        total = total.saturating_add(std::mem::size_of::<Value>());
        match v {
            Value::String(s) => {
                if first_sight(&mut seen_strings, s) {
                    total = total.saturating_add(s.len());
                }
            }
            Value::Array(items) => {
                total = total.saturating_add(items.capacity() * std::mem::size_of::<Value>());
                stack.extend(items.iter());
            }
            Value::Object(map) => {
                total = total.saturating_add(
                    map.len() * (std::mem::size_of::<Value>() + std::mem::size_of::<Arc<str>>()),
                );
                for (k, val) in map {
                    if first_sight(&mut seen_strings, k) {
                        total = total.saturating_add(k.len());
                    }
                    stack.push(val);
                }
            }
            Value::Spread(inner) => stack.push(inner.as_ref()),
            Value::Function(closure) => {
                for (name, val) in &closure.captured {
                    total = total.saturating_add(name.len());
                    stack.push(val);
                }
                for (k, val) in &closure.properties {
                    total = total.saturating_add(k.len());
                    stack.push(val);
                }
            }
            Value::Generator(gen_obj) => {
                for (name, val) in &gen_obj.captured {
                    total = total.saturating_add(name.len());
                    stack.push(val);
                }
                if let Some(frame) = &gen_obj.suspended {
                    stack.extend(frame.locals.iter());
                    stack.extend(frame.stack.iter());
                }
            }
            _ => {}
        }
    }

    Some(total)
}

/// True the first time this exact `Arc<str>` buffer is seen. The set is only
/// allocated once a value actually contains a string, so the common case of
/// measuring a small numeric value allocates nothing.
fn first_sight(seen: &mut Option<std::collections::HashSet<usize>>, s: &Arc<str>) -> bool {
    seen.get_or_insert_with(Default::default)
        .insert(Arc::as_ptr(s) as *const u8 as usize)
}
