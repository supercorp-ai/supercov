//! Whether what a program reads and writes is what Supercov gave the user's
//! command, or something of the command's own.
//!
//! A program whose output a script reads is judged by that script, which then
//! runs once for each mutant. One that writes where the command does is judged
//! by itself. So Supercov knows its own pipes by the names the system has for
//! them, and a program says the names of those it was started with.

#[cfg(unix)]
pub(crate) use std::os::fd::AsRawFd as Stream;
#[cfg(windows)]
pub(crate) use std::os::windows::io::AsRawHandle as Stream;

/// Only the output pipes of one command. The system can give their names
/// to unrelated pipes as soon as the command ends.
#[derive(Default)]
pub(crate) struct Pipes {
    #[cfg(unix)]
    outputs: Vec<String>,
}

/// What the system calls the ends of a pipe.
#[cfg(target_os = "linux")]
pub(crate) fn names(stream: &impl Stream) -> Vec<String> {
    let link = std::fs::read_link(format!("/proc/self/fd/{}", stream.as_raw_fd()));
    let link = link.map(|link| link.to_string_lossy().into_owned());
    link.into_iter().collect()
}

#[cfg(target_os = "macos")]
pub(crate) fn names(stream: &impl Stream) -> Vec<String> {
    // What `proc_pidfdinfo` tells of a pipe: of its file and what `stat`
    // does first, and then the numbers of this end and of the other.
    const OF_A_PIPE: libc::c_int = 6;
    const ENDS: usize = 20;
    let mut told = [0_u64; 23];
    let size = size_of_val(&told) as libc::c_int;
    // SAFETY: the buffer is as long as is said, and nothing keeps it.
    let written = unsafe {
        libc::proc_pidfdinfo(
            std::process::id().cast_signed(),
            stream.as_raw_fd(),
            OF_A_PIPE,
            told.as_mut_ptr().cast(),
            size,
        )
    };
    let known = if written == size { 2 } else { 0 };
    let ends = told[ENDS..].iter().take(known);
    ends.map(u64::to_string).collect()
}

impl Pipes {
    /// Takes note of a pipe the user's command was given.
    #[cfg(unix)]
    pub(crate) fn given(&mut self, pipe: &impl Stream) {
        self.outputs.extend(names(pipe));
    }

    /// Windows says which process made a pipe.
    #[cfg(windows)]
    pub(crate) fn given(&mut self, _pipe: &impl Stream) {}

    /// Whether a program had this stream from Supercov: its number, and the name
    /// the program knew it by.
    #[cfg(unix)]
    pub(crate) fn is_ours(&self, told: &str) -> bool {
        self.outputs.iter().any(|name| name == &told[1..])
            || is_read_from(&names(&std::io::stdin()), told)
    }

    #[cfg(windows)]
    pub(crate) fn is_ours(&self, told: &str) -> bool {
        use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType};
        if told[1..] == format!("|{}", std::process::id()) {
            return true;
        }
        // The command reads what Supercov does. A program that asked who made a
        // pipe another one reads from would wait for that one, so it does not.
        // SAFETY: only asks about a handle of this process.
        told == "0|" && unsafe { GetFileType(std::io::stdin().as_raw_handle()) } == FILE_TYPE_PIPE
    }
}

/// Whether a program reads what has these names: the command reads what
/// Supercov does, and a socket has no name.
#[cfg(unix)]
fn is_read_from(own: &[String], told: &str) -> bool {
    let named = own.iter().any(|name| told.strip_prefix('0') == Some(name));
    named || told == "0|" && own.is_empty()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn both_ends_of_a_pipe_have_one_name_and_another_has_its_own() {
        let (reader, writer) = std::io::pipe().unwrap();
        let (other, _writer) = std::io::pipe().unwrap();
        let named = names(&writer).swap_remove(0);
        assert!(names(&reader).contains(&named));
        assert!(!names(&other).contains(&named));
        let told = format!("1{named}");
        let mut pipes = Pipes::default();
        assert!(!pipes.is_ours(&told));
        pipes.given(&reader);
        assert!(pipes.is_ours(&told));
        assert!(!pipes.is_ours("1|"));
        let input = names(&std::io::stdin());
        let from = input.first().map_or("|", String::as_str);
        assert!(pipes.is_ours(&format!("0{from}")));
        let own = [named];
        assert!(is_read_from(&own, &told.replacen('1', "0", 1)) && !is_read_from(&own, &told));
        assert!(is_read_from(&[], "0|") && !is_read_from(&own, "0|") && !is_read_from(&[], "0"));
    }
}
