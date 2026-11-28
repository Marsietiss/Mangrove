//! The controls menu delegates edits to the input subsystem, which owns the layouts.

use std::path::PathBuf;
use std::sync::OnceLock;

pub struct BindingRow {
    pub action: &'static str,
    pub keys: Vec<(u8, String)>,
}

#[derive(Clone, Copy)]
pub struct MouseSettings {
    pub sensitivity: f32,
    pub y_scale: f32,
    pub invert_y: bool,
    pub capture: bool,
}

pub trait ControlsMenu: Sync {
    fn bindings(&self, vehicle: bool) -> Option<Vec<BindingRow>>;
    fn rebind(&self, vehicle: bool, action: usize, old: Option<u8>, new: u8) -> Result<(), String>;
    fn reset_bindings(&self) -> Result<(), String>;
    fn mouse(&self) -> Option<MouseSettings>;
    fn set_mouse(&self, settings: MouseSettings) -> Result<(), String>;
    fn save(&self) -> Result<PathBuf, String>;
}

pub(super) static BACKEND: OnceLock<&'static dyn ControlsMenu> = OnceLock::new();

pub fn register_controls(backend: &'static dyn ControlsMenu) {
    let _ = BACKEND.set(backend);
}
