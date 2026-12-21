//! mintty (MSYS2, Git Bash, Cygwin) does not deliver key presses to Windows
//! console programs: with its pseudo console the keys stay in mintty's own
//! input buffer, and without it the program gets a pipe instead of a console.
//! There we re-run ourselves under `winpty`, which reads mintty's input itself.

/// Set on the relaunched child so it never tries again; users can also set it to opt out.
const NO_WINPTY: &str = "VRB_NO_WINPTY";

#[cfg(windows)]
fn stdin_is_pty_pipe() -> bool {
    use std::io::IsTerminal;
    use windows_sys::Win32::System::Console::{GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE};
    // std reports MSYS/Cygwin pty pipes as terminals; a real console also has a console mode.
    if !std::io::stdin().is_terminal() {
        return false;
    }
    let mut mode = 0u32;
    // SAFETY: GetStdHandle has no preconditions and GetConsoleMode only writes `mode`.
    unsafe { GetConsoleMode(GetStdHandle(STD_INPUT_HANDLE), &mut mode) == 0 }
}

#[cfg(windows)]
fn needs_winpty() -> bool {
    let in_mintty = std::env::var("TERM_PROGRAM").is_ok_and(|v| v.eq_ignore_ascii_case("mintty"));
    (in_mintty || stdin_is_pty_pipe()) && std::env::var_os(NO_WINPTY).is_none()
}

#[cfg(not(windows))]
fn needs_winpty() -> bool {
    false
}

/// Returns `Some(exit_code)` when the program already ran under winpty, or
/// an error when it cannot get keyboard input at all. `None` means carry on.
pub fn relaunch_if_needed() -> anyhow::Result<Option<i32>> {
    if !needs_winpty() {
        return Ok(None);
    }
    let Some(winpty) = crate::actions::find_on_path("winpty") else {
        anyhow::bail!(
            "mintty does not pass key presses to Windows console programs.\n\
             Install winpty (pacman -S winpty) and run again, or use Windows Terminal.\n\
             Set {NO_WINPTY}=1 to start anyway."
        );
    };
    let status = std::process::Command::new(winpty)
        .arg(std::env::current_exe()?)
        .args(std::env::args_os().skip(1))
        .env(NO_WINPTY, "1")
        .status()?;
    Ok(Some(status.code().unwrap_or(1)))
}
