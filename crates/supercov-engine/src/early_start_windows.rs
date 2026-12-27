//! No command starts early on Windows, where a process inherits no pipe by
//! its number.

use crate::process_supervision::CommandSpec;

pub(crate) enum EarlyStart {}

pub(crate) struct Beside;

impl Beside {
    pub(crate) fn of(_: &CommandSpec, _: &'static str) -> Self {
        Self
    }

    pub(crate) fn started(self) -> Option<EarlyStart> {
        None
    }
}
