//! Cross-module hooks used by ops submodules. Kept as a thin re-export layer
//! so ops depends on `window` through one named seam instead of scattering
//! `crate::window::…` calls through business logic.

pub use crate::window::set_float_widget_visible;