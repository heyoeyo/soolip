pub mod appsearch;
pub mod calculator;
pub mod clipboard;
mod disp_mode_data;
mod disp_mode_trait;
pub mod spellcheck;

pub use disp_mode_data::{ActiveMode, DisplayModeData, UiKind};
pub use disp_mode_trait::{EnterAction, Mode, SelectionChangeRequest};

pub use appsearch::appsearch::AppSearchMode;
pub use calculator::calculator::CalculatorMode;
pub use clipboard::clipboard::ClipboardMode;
pub use spellcheck::spellcheck::SpellcheckMode;
