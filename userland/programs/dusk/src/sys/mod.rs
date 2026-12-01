pub mod foreground;
mod pipeline;
mod result;

pub use pipeline::{
    launch_base,
    launch_command,
};
pub use result::ShellResult;
