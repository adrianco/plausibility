//! Basic simulation (ADR 17): one filter, each hazard on its own, run
//! through the production hot and cold path, with traces of their internal
//! state for the page in `docs/basic/`.

pub mod cases;
pub mod model;
pub mod trace;
