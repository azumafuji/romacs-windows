//! The VM's host layout hook (ledger/divergences VM2-WTPS1) over the engine
//! that paints: `window-text-pixel-size`, `pos-visible-in-window-p` and
//! `posn-at-point` measure a displayed window with the fonts, advances
//! and row heights the painter uses, inside the call, presenting nothing.
use std::{cell::RefCell, rc::Rc};

pub struct Host {
    pub engine: Rc<RefCell<romacs_layout::LayoutEngine>>,
}

impl Host {
    fn borrow_engine(&self) -> Result<std::cell::RefMut<'_, romacs_layout::LayoutEngine>, String> {
        // Lisp runs only between paints, never inside one.
        self.engine.try_borrow_mut().map_err(|_| "the layout engine is painting".to_owned())
    }
}

impl romacs_vm::LayoutHost for Host {
    fn measure(&mut self, input: &romacs_layout_input::MeasureInput, columns: &dyn romacs_layout_input::Columns) -> Result<romacs_layout_input::Measured, String> {
        self.borrow_engine()?.measure(input, columns)
    }
    fn measure_band(&mut self, input: &romacs_layout_input::MeasureInput, columns: &dyn romacs_layout_input::Columns) -> Result<Vec<f32>, String> {
        self.borrow_engine()?.measure_band(input, columns)
    }
    fn lay_out(&mut self, frame: &romacs_layout_input::FrameSnapshot, columns: &dyn romacs_layout_input::Columns) -> Result<Vec<romacs_vm::WindowEnd>, String> {
        self.borrow_engine()?.lay_out(frame, columns)
    }
    fn query(&mut self, view: &dyn romacs_layout_input::TextView, ctx: &romacs_layout_input::WindowCtx<'_>, columns: &dyn romacs_layout_input::Columns, query: romacs_layout_input::Query) -> Result<romacs_layout_input::Reply, String> {
        self.borrow_engine()?.query(view, ctx, columns, query)
    }
}

/// The frame's character cell, line height and column width, in the
/// default face, from the engine that paints.
///
/// # Errors
/// Fails if the VM cannot supply the default face or the layout engine
/// cannot resolve its metrics.
///
/// # Panics
/// Panics if the engine is already borrowed, for example during a paint.
pub fn frame_cell(vm: &romacs_vm::Vm, engine: &RefCell<romacs_layout::LayoutEngine>) -> Result<(u32, u32), String> {
    let face = vm.display_default_face()?;
    engine.borrow_mut().frame_metrics(&face)
}

#[cfg(test)]
mod tests;
