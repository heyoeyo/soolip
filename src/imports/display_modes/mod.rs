pub mod app_search;
pub mod calculator;
pub mod clipboard;
mod disp_mode_data;
mod disp_mode_trait;
pub mod spellcheck;

pub use disp_mode_data::{ActiveMode, DisplayModeData, UiKind};
pub use disp_mode_trait::{EnterAction, Mode, SelectionChangeRequest};
