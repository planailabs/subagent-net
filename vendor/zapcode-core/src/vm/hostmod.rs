//! (0032) A host's modules: JavaScript a host registers by name (node's own
//! `lib/path.js`, say) that a program compiles only when it first loads one
//! (`__loadModule(name)`, a function of the module's wrapper), so a host's
//! prelude doesn't carry what a run doesn't import. Each is a file of its
//! own: an error's `stack` gives its frames as `file:line:column`, counted
//! from the module's own first line (`at Object.join (node:path:1354:7)`).

use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};

use super::Vm;
use crate::error::{Result, ZapcodeError};
use crate::compiler::Capture;
use crate::value::{Closure, FunctionId, Value};

/// A module a host registered.
pub struct HostModule {
    /// What its frames call it (`node:path`).
    pub file: String,
    /// Its wrapper's parameters (`exports, require, module`).
    pub params: String,
    pub source: Arc<str>,
}

fn registry() -> &'static RwLock<HashMap<String, Arc<HostModule>>> {
    static R: OnceLock<RwLock<HashMap<String, Arc<HostModule>>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

/// Registers (or replaces) the host's module `name`: its `source` is the
/// body of a function of `params` (`"module, exports, require"`), its
/// frames' file `file` (`""`: the host's own code, its frames not shown).
/// A process's runs share them.
pub fn register_host_module(name: &str, file: &str, params: &str, source: &str) {
    let m = Arc::new(HostModule { file: file.to_string(), params: params.to_string(), source: Arc::from(source) });
    if let Ok(mut r) = registry().write() {
        if r.get(name).is_some_and(|o| o.file == m.file && o.params == m.params && o.source == m.source) {
            return;
        }
        r.insert(name.to_string(), m);
    }
}

fn module(name: &str) -> Option<Arc<HostModule>> {
    registry().read().ok().and_then(|r| r.get(name).cloned())
}

impl Vm {
    /// `__loadModule(name)`: the host's module `name` as a function of its
    /// wrapper (`undefined` if the host has none such), its code added to
    /// the program the first time (compiled once per process).
    pub(crate) fn load_host_module(&mut self, name: &str) -> Result<Value> {
        let made = self.program.host_modules.iter().find(|(n, _)| n == name).map(|(_, i)| *i);
        let index = match made {
            Some(i) => i,
            None => {
                let Some(m) = module(name) else { return Ok(Value::Undefined) };
                let c = crate::compiler::compile_host_module(&m.params, &m.source, &self.program.top_slots)?;
                let program = Arc::make_mut(&mut self.program);
                let functions = program.functions.len();
                let offset = program.source.len() as u32 + 1;
                let mut source = String::with_capacity(offset as usize + c.text.len());
                source.push_str(&program.source);
                source.push('\n');
                source.push_str(&c.text);
                program.source = Arc::from(source.as_str());
                program.functions.extend(c.functions.iter().cloned().map(|f| crate::compiler::relocate(f, functions, offset)));
                // A module of no file (`""`, a host's own code): its frames the host's, not shown.
                program.files.push((offset + c.body, offset + c.text.len() as u32, m.file.clone()));
                let index = functions + c.wrapper;
                program.host_modules.push((name.to_string(), index));
                super::publish_text(&self.program);
                index
            }
        };
        let Some(f) = self.program.functions.get(index) else {
            return Err(ZapcodeError::RuntimeError(format!("no function of the module {name}")));
        };
        // What it uses of the top level's: its cells, as a function made
        // there would capture them.
        let captures = f.captures.clone();
        let mut cells = Vec::with_capacity(captures.len());
        for c in captures {
            let Capture::Local(slot) = c else { return Err(ZapcodeError::RuntimeError(format!("the module {name} captures what no top level has"))) };
            let Some(top) = self.frames.first_mut() else { return Err(ZapcodeError::RuntimeError("no top level to load a module in".to_string())) };
            let (cell, new) = top.cell(slot);
            if new {
                self.tracker.track_allocation(&self.limits)?;
            }
            cells.push(cell);
        }
        self.tracker.track_allocation(&self.limits)?;
        Ok(Value::function(Closure::new(FunctionId(index), cells)))
    }
}
