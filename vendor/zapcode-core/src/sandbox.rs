use serde::{Deserialize, Serialize};

/// Maximum nesting depth of a runtime [`Value`](crate::Value).
///
/// A native stack overflow is an uncatchable signal that aborts the whole
/// process, so no traversal of a `Value` may recurse without bound.
/// Construction is capped at this depth (building `a = [a]` in a loop fails
/// here), and (subnet patch) since arrays and objects are references and a
/// mutation can deepen a value or close a cycle after the fact, every walk of
/// one is iterative or stops at this depth, dropping is iterative, and what
/// is handed to the host is checked to nest no deeper than this.
///
/// Calibrated against the smallest stack this engine ships on: a BEAM dirty-CPU
/// scheduler thread aborts around depth 800, so 64 leaves an order of magnitude
/// of headroom. It also matches `JSON_MAX_DEPTH`, the limit `JSON.parse` has
/// always enforced.
pub const MAX_VALUE_DEPTH: usize = 64;

/// Maximum nesting depth of source syntax (`(`, `[`, `{`, `${`, `<` in type
/// arguments, prefix operators, conditional expressions, labels, and
/// right-leaning `=>` / `**` / `=` chains).
///
/// Parsing, lowering and compiling are all recursive descent. The upstream
/// `oxc_parser` has no recursion guard of its own, so this is enforced by a
/// lexical pre-scan *before* the parser ever sees the source, and again by
/// depth counters in lowering and compilation. A BEAM dirty-CPU scheduler
/// thread aborts inside `oxc` at roughly 384 nested parentheses.
pub const MAX_SYNTAX_DEPTH: usize = 64;

/// Maximum number of *natively recursive* guest calls in flight.
///
/// Synchronous array callbacks (`map`, `filter`, `reduce`, `sort`, `flatMap`,
/// …) run their callback in a nested native `execute` loop, so a callback that
/// calls another array method recurses on the native stack. `max_stack_depth`
/// counts VM frames and is far too coarse for this: 512 nested native loops
/// overflow a 1 MB thread stack long before the frame guard fires.
///
/// Ordinary (non-callback) guest calls do not recurse natively and remain
/// bounded by `max_stack_depth` alone, so this budget only constrains how
/// deeply array callbacks may nest inside one another — 12 is far more than
/// idiomatic code uses (subnet patch 0009: 16 no longer fit a 4 MB stack in an
/// unoptimised build once execute grew), and costs about 100 KB of native stack in a release
/// build (roughly 8 KB per level; an unoptimised build costs ~20x that).
pub const MAX_NATIVE_CALL_DEPTH: usize = 12;

/// Maximum length of a single guest string, in bytes.
///
/// A per-string cap that predates the memory limit and still serves as a cheap
/// first line of defence: it fails a runaway concatenation before any
/// accounting is consulted.
pub const MAX_STRING_BYTES: usize = 10_000_000;

/// Maximum accepted source length in bytes.
///
/// A bound on parser work and on the size of the compiled program; the depth
/// guards above bound its shape.
pub const MAX_SOURCE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceLimits {
    /// Hard ceiling on live guest memory, in bytes. Enforced by periodically
    /// measuring the retained size of everything the VM can still reach.
    pub memory_limit_bytes: usize,
    pub time_limit_ms: u64,
    pub max_stack_depth: usize,
    pub max_allocations: usize,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            memory_limit_bytes: 32 * 1024 * 1024, // 32MB
            time_limit_ms: 5000,                  // 5s
            max_stack_depth: 512,
            max_allocations: 100_000,
        }
    }
}

/// Tracks resource usage during execution.
#[derive(Debug, Default)]
pub struct ResourceTracker {
    pub allocations: usize,
    pub current_stack_depth: usize,
    pub peak_stack_depth: usize,
    /// Bytes constructed since the last live-memory audit. Charging is cheap
    /// and approximate; it only decides *when* to run the exact measurement.
    bytes_since_audit: usize,
    /// Live bytes measured by the most recent audit.
    pub last_measured_bytes: usize,
    start_time: Option<std::time::Instant>,
}

impl ResourceTracker {
    pub fn start(&mut self) {
        self.start_time = Some(std::time::Instant::now());
    }

    pub fn check_time(&self, limits: &ResourceLimits) -> crate::error::Result<()> {
        if let Some(start) = self.start_time {
            if start.elapsed().as_millis() as u64 > limits.time_limit_ms {
                return Err(crate::ZapcodeError::TimeLimitExceeded);
            }
        }
        Ok(())
    }

    pub fn check_stack(&self, limits: &ResourceLimits) -> crate::error::Result<()> {
        if self.current_stack_depth > limits.max_stack_depth {
            return Err(crate::ZapcodeError::StackOverflow(self.current_stack_depth));
        }
        Ok(())
    }

    pub fn track_allocation(&mut self, limits: &ResourceLimits) -> crate::error::Result<()> {
        self.track_allocations(limits, 1)
    }

    pub fn track_allocations(
        &mut self,
        limits: &ResourceLimits,
        count: usize,
    ) -> crate::error::Result<()> {
        let allocations = self
            .allocations
            .checked_add(count)
            .ok_or(crate::ZapcodeError::AllocationLimitExceeded)?;
        if allocations > limits.max_allocations {
            return Err(crate::ZapcodeError::AllocationLimitExceeded);
        }
        self.allocations = allocations;
        Ok(())
    }

    /// Refuse an allocation of `bytes` that cannot possibly fit under the limit,
    /// *before* it is made. Guards the count-driven builtins (`repeat`, `fill`,
    /// `padStart`, …) where one instruction can ask for gigabytes.
    pub fn check_alloc_request(
        &self,
        bytes: usize,
        limits: &ResourceLimits,
    ) -> crate::error::Result<()> {
        if bytes > limits.memory_limit_bytes {
            return Err(crate::ZapcodeError::MemoryLimitExceeded(format!(
                "allocation of {} bytes exceeds the {} byte memory limit",
                bytes, limits.memory_limit_bytes
            )));
        }
        Ok(())
    }

    /// Record that `bytes` of value data were just constructed. Returns `true`
    /// when enough has accumulated that the caller should run a live-memory
    /// audit (the accurate, sharing-aware measurement).
    pub fn charge_bytes(&mut self, bytes: usize, limits: &ResourceLimits) -> bool {
        self.bytes_since_audit = self.bytes_since_audit.saturating_add(bytes);
        // Audit once per quarter-limit of construction. Between audits the VM
        // can therefore overshoot by at most a quarter of the limit plus one
        // single allocation, which `check_alloc_request` bounds by the limit.
        self.bytes_since_audit > limits.memory_limit_bytes / 4
    }

    /// Record the result of a live-memory audit and fail if it exceeds the cap.
    pub fn record_audit(
        &mut self,
        live_bytes: usize,
        limits: &ResourceLimits,
    ) -> crate::error::Result<()> {
        self.bytes_since_audit = 0;
        self.last_measured_bytes = live_bytes;
        if live_bytes > limits.memory_limit_bytes {
            return Err(crate::ZapcodeError::MemoryLimitExceeded(format!(
                "{} bytes live exceeds the {} byte limit",
                live_bytes, limits.memory_limit_bytes
            )));
        }
        Ok(())
    }

    pub fn push_frame(&mut self) {
        self.current_stack_depth += 1;
        if self.current_stack_depth > self.peak_stack_depth {
            self.peak_stack_depth = self.current_stack_depth;
        }
    }

    pub fn pop_frame(&mut self) {
        self.current_stack_depth = self.current_stack_depth.saturating_sub(1);
    }
}
