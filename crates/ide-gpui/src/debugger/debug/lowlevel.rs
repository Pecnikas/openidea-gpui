//! Memory, disassembly and data breakpoints.

use super::*;

impl Debugger {
    /// Watches the variable at `path` of the tree: the adapter says how it can be watched (`dataBreakpointInfo` in the
    /// container it was listed in), and the watchpoint joins the Breakpoints dialog's list.
    pub fn add_watchpoint(&mut self, path: Vec<usize>, access: &'static str, cx: &mut Context<Self>) {
        let Some(id) = self.active else { return };
        let frame = self.frame_id();
        let s = self.session_mut(id);
        if path.len() < 2 {
            return;
        }
        let Some(container) = node_at(&mut s.scopes, &path[..path.len() - 1]).map(|n| n.reference) else { return };
        let names: Vec<String> =
            (2..=path.len()).filter_map(|n| node_at(&mut s.scopes, &path[..n]).map(|v| v.name.clone())).collect();
        let Some(name) = node_at(&mut s.scopes, &path).map(|n| n.adapter_name().to_owned()) else { return };
        let adapter = s.adapter.clone();
        let label = watch_label(&names);
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            ops::debug::debug_data_breakpoint_info(&host, id, container, name, frame).await
        });
        let breakpoints = self.breakpoints.clone();
        cx.spawn(async move |this, cx| {
            let info = task.await;
            this.update(cx, |this, cx| {
                let problem = match info {
                    Ok(info) => match info.data_id {
                        Some(data) if info.access_types.is_empty() || info.access_types.iter().any(|a| a == access) => {
                            breakpoints.update(cx, |b, cx| b.add_watchpoint(data, label, access, Some(&adapter), cx));
                            return;
                        }
                        Some(_) => format!("{label} cannot be watched for reads"),
                        None if info.description.is_empty() => format!("{label} cannot be watched"),
                        None => format!("{label} cannot be watched: {}", info.description),
                    },
                    Err(e) => e.message,
                };
                this.fail(problem, cx);
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn refresh_low_level(&mut self, cx: &mut Context<Self>) {
        if !self.is_stopped() {
            return;
        }
        match self.shown_tab {
            DebugTab::Memory if self.memory.address.is_some() => self.read_memory(cx),
            DebugTab::Disassembly => self.refresh_disassembly(cx),
            _ => {}
        }
    }

    /// A row of Variables was clicked: the Memory tab follows it while no address was typed.
    pub fn select_var(&mut self, path: Vec<usize>, cx: &mut Context<Self>) {
        self.selected_var = Some(path.clone());
        self.selected_watch = None;
        if self.memory.follow && self.caps().read_memory {
            self.show_memory_of(path, cx);
        }
    }

    pub fn selected_var(&self) -> Option<&[usize]> {
        self.selected_var.as_deref()
    }

    /// The Memory tab reads the variable at `path` of Variables: where a pointer points, where a slice's or a
    /// vector's items start, or else where the value itself is stored.
    pub fn show_memory_of(&mut self, path: Vec<usize>, cx: &mut Context<Self>) {
        use crate::debugger::memview::{is_sequence, pointee, reference};
        let Some(id) = self.active else { return };
        self.memory_lookup += 1;
        let lookup = self.memory_lookup;
        let s = self.session_mut(id);
        let names: Vec<String> =
            (2..=path.len()).filter_map(|n| node_at(&mut s.scopes, &path[..n]).map(|v| v.name.clone())).collect();
        let Some(node) = node_at(&mut s.scopes, &path) else { return };
        let label = watch_label(&names);
        if let Some(at) = pointee(&node.value, node.type_name.as_deref()) {
            return self.set_memory(reference(at), label, cx);
        }
        let own = node.memory.clone();
        if is_sequence(&node.value, node.type_name.as_deref()) && node.reference > 0 {
            if let Some(first) = node.children.as_ref().and_then(|c| c.first()).and_then(|c| c.memory.clone()) {
                return self.set_memory(first, label, cx);
            }
            let reference = node.reference;
            let task = self.backend.call_trusted(cx, move |host, _| async move {
                ops::debug::debug_variables(&host, id, reference).await
            });
            cx.spawn(async move |this, cx| {
                let first = task.await.ok().and_then(|v| v.into_iter().next()).and_then(|v| v.memory_reference);
                this.update(cx, |this, cx| match first.or(own) {
                    _ if this.memory_lookup != lookup => {}
                    Some(at) => this.set_memory(at, label, cx),
                    None => this.memory_problem(format!("{label} has no address"), cx),
                })
                .ok();
            })
            .detach();
            return;
        }
        match own {
            Some(at) => self.set_memory(at, label, cx),
            None => self.memory_problem(format!("{label} has no address"), cx),
        }
    }

    /// The Memory tab's field: an address (`0x7ffd…`), or an expression whose value is a pointer or has an address.
    pub fn show_memory_at(&mut self, text: String, cx: &mut Context<Self>) {
        use crate::debugger::memview::{address_value, pointee, reference};
        let text = text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        self.memory.follow = false;
        self.memory_lookup += 1;
        let lookup = self.memory_lookup;
        if let Some(at) = address_value(&text) {
            return self.set_memory(reference(at), text, cx);
        }
        let Some(id) = self.active else { return };
        let frame = self.frame_id();
        let expr = text.clone();
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            ops::debug::debug_evaluate_in(&host, id, frame, expr, Some("watch".into())).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                _ if this.memory_lookup != lookup => {}
                Ok(v) => match pointee(&v.value, v.type_name.as_deref()).map(reference).or(v.memory_reference) {
                    Some(at) => this.set_memory(at, text, cx),
                    None => this.memory_problem(format!("{text} has no address"), cx),
                },
                Err(e) => this.memory_problem(e.message, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Show in Memory View: the variable's memory, followed from then on.
    pub(super) fn show_in_memory_view(&mut self, path: Vec<usize>, cx: &mut Context<Self>) {
        self.memory.follow = true;
        self.selected_var = Some(path.clone());
        self.show_memory_of(path, cx);
        self.show_tab(DebugTab::Memory, cx);
    }

    fn set_memory(&mut self, address: String, label: String, cx: &mut Context<Self>) {
        self.memory.address = Some(address);
        self.memory.label = label;
        self.memory.offset = 0;
        self.memory.block = None;
        self.memory.error = None;
        self.read_memory(cx);
    }

    fn memory_problem(&mut self, problem: String, cx: &mut Context<Self>) {
        self.memory.error = Some(problem);
        cx.notify();
    }

    /// Previous (`-1`) or Next (`1`) page of the Memory tab.
    pub fn memory_page(&mut self, pages: i64, cx: &mut Context<Self>) {
        if self.memory.address.is_some() {
            self.memory.offset += pages * i64::from(crate::debugger::memview::PAGE);
            self.read_memory(cx);
        }
    }

    pub(super) fn read_memory(&mut self, cx: &mut Context<Self>) {
        let (Some(id), Some(address)) = (self.active, self.memory.address.clone()) else { return };
        let offset = self.memory.offset;
        let at = address.clone();
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            ops::debug::debug_read_memory(&host, id, at, offset, crate::debugger::memview::PAGE).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.active != Some(id)
                    || this.memory.address.as_ref() != Some(&address)
                    || this.memory.offset != offset
                {
                    return;
                }
                match result {
                    Ok(block) => (this.memory.block, this.memory.error) = (Some(block), None),
                    Err(e) => (this.memory.block, this.memory.error) = (None, Some(e.message)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The instructions around the selected frame's pc. While the pc stays among the rows shown, only its marker moves.
    pub fn refresh_disassembly(&mut self, cx: &mut Context<Self>) {
        use crate::debugger::memview::{BEFORE, INSTRUCTIONS};
        let Some(id) = self.active else { return };
        if self.disassembly.session != Some(id) {
            self.disassembly = crate::debugger::memview::DisassemblyView { session: Some(id), ..Default::default() };
        }
        let pc = self
            .current()
            .filter(|s| !s.running)
            .and_then(|s| s.frame())
            .and_then(|f| f.instruction_pointer_reference.clone());
        let Some(pc) = pc else {
            self.disassembly = crate::debugger::memview::DisassemblyView {
                session: Some(id),
                error: Some("The selected frame has no instruction pointer".into()),
                ..Default::default()
            };
            return cx.notify();
        };
        self.disassembly.pc = Some(pc.clone());
        let near_end = |row: usize, len: usize| row + (BEFORE as usize) >= len;
        if self.disassembly.pc_row().is_some_and(|row| !near_end(row, self.disassembly.rows.len())) {
            return cx.notify();
        }
        let at = pc.clone();
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            ops::debug::debug_disassemble(&host, id, at, BEFORE, INSTRUCTIONS).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.active != Some(id) || this.disassembly.pc.as_ref() != Some(&pc) {
                    return;
                }
                match result {
                    Ok(rows) => (this.disassembly.rows, this.disassembly.error) = (rows, None),
                    Err(e) => (this.disassembly.rows, this.disassembly.error) = (Vec::new(), Some(e.message)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Step Over / Into Instruction.
    pub fn step_instruction(&mut self, kind: StepKind, cx: &mut Context<Self>) {
        if let Some((id, thread)) = self.stopped() {
            self.go_on(
                move |host, _| async move { ops::debug::debug_step_instruction(&host, id, thread, kind).await },
                cx,
            );
        }
    }
}
