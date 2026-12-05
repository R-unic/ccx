//! One live `claude` process (`Session`) and the pure reducer that turns its events into transcript rows.

pub mod session;
pub mod transcript;

pub use session::{EventQueue, PermissionMode, Session, SessionConfig, SessionEvent};
pub use transcript::{Item, Notice, PendingPermission, RemoteControl, Splice, ToolItem, ToolStatus, Transcript};
