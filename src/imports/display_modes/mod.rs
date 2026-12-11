pub mod appsearch;
pub mod calculator;
pub mod clipboard;
mod disp_mode_data;
mod disp_mode_trait;
pub mod spellcheck;

pub use disp_mode_data::{ActiveMode, DisplayModeData, UiKind};
pub use disp_mode_trait::{EnterAction, Mode, SelectionChangeRequest};

pub use appsearch::appsearch_mode::AppSearchMode;
pub use calculator::calculator_mode::CalculatorMode;
pub use clipboard::clipboard_mode::ClipboardMode;
pub use spellcheck::spellcheck_mode::SpellcheckMode;
