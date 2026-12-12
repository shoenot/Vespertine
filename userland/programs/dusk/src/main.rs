#![no_std]
#![no_main]

extern crate alloc;

mod error;
mod lexer;
mod parser;
mod render;
mod runtime;
mod sys;
mod terminal;

use error::ShellError;
use vespertine_abi::app::termios::*;
use vliner::{
    LineState,
    Redraw,
};
use vstd::auth::AuthClient;
use vstd::prelude::*;
use vstd::term::*;
use vstd::{
    HandleReader,
    Process,
};

use crate::runtime::ShellRuntime;
use crate::sys::ShellResult;
use crate::sys::foreground::Foreground;
use crate::terminal::{
    TerminalReader,
    TerminalWriter,
    terminal_println,
};

fn cd_user_home(runtime: &mut ShellRuntime) -> Result<(), Error> {
    let user = Process::info_from_handle(env::self_handle())?.user;
    let account = AuthClient::connect()?.lookup_id(user)?;
    let home = account.home();
    runtime.context.change_dir(Path::new(&home).to_path_buf())
}

#[vapp::main]
fn main(_pkg: &ProcessInitPackage) {
    if let Err(error) = run() {
        terminal_println!("dusk: {error}");
        vsys::sys_terminate(1);
    }
}

fn run() -> Result<(), ShellError> {
    let fg = Foreground::start().map_err(|_| ShellError::CouldNotStartForeground)?;
    let mut runtime = ShellRuntime::new(fg);
    if let Err(e) = cd_user_home(&mut runtime) {
        terminal_println!("dusk: cannot enter home directory: {e}")
    }

    let mut editor = LineState::new(None);
    let input = TerminalReader::new(HandleReader::new(vstd::env::source()), 32 * 1024);
    let output = TerminalWriter;

    loop {
        disable_signals().map_err(|_| ShellError::TerminalError)?;
        let prompt = runtime.prompt();
        let Some(line) = read_prompt(&mut editor, &input, &output, &prompt).map_err(|e| {
            terminal_println!("dusk: {e}");
            ShellError::TerminalError
        })?
        else {
            break;
        };
        enable_signals().map_err(|_| ShellError::TerminalError)?;

        let res = runtime.eval(line);

        match res {
            Ok(res) => match res {
                ShellResult::None | ShellResult::Launched(_) => {},
                error @ ShellResult::CommandError(..) => terminal_println!("{error}"),
                other => terminal_println!("EVAL: {}", other),
            },
            Err(e) => terminal_println!("{}", e),
        }
    }

    Ok(())
}

fn read_prompt(editor: &mut LineState, input: &TerminalReader, output: &TerminalWriter, prompt: &str) -> Result<Option<String>, Error> {
    let saved = get_terminfo()?;
    let mut mode = saved;
    mode.c_lflag &= !(ICANON | ECHO | ECHONL);
    mode.c_oflag &= !OPOST;
    mode.c_cc[VMIN] = 1;
    mode.c_cc[VTIME] = 0;
    set_terminfo(mode)?;

    let result = read_prompt_in_edit_mode(editor, input, output, prompt);

    // restore the mode even if reading or drawing failed
    let restored = match set_terminfo(saved) {
        Ok(()) => get_terminfo(),
        Err(error) => Err(error),
    };

    let command = result?;
    restored?;
    Ok(command)
}

fn read_prompt_in_edit_mode(
    editor: &mut LineState,
    input: &TerminalReader,
    output: &TerminalWriter,
    prompt: &str,
) -> Result<Option<String>, Error> {
    // the reply confirms terminal processed the earlier mode change
    let (rows, cols) = get_termsize()?;
    let mut redraw = Redraw::default();

    output.write_all(b"\x1b[N")?;
    redraw.paint(output, prompt, &[], 0, rows, cols)?;

    let command = editor.read_line(input, |text, cursor| redraw.paint(output, prompt, text, cursor, rows, cols))?;

    if command.is_some() {
        output.write_all(b"\r\n")?;
    }

    Ok(command)
}
