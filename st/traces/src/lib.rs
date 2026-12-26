#[inline(always)]
pub fn inner() -> String {
    std::backtrace::Backtrace::force_capture().to_string()
}

#[inline(always)]
pub fn middle() -> String {
    inner()
}

pub fn outer() -> String {
    middle()
}

pub const DEBUG: &str = env!("SEEN_DEBUG");
pub const OPT: &str = env!("SEEN_OPT");
