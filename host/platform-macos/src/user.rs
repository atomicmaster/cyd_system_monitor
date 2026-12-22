// SPDX-License-Identifier: GPL-3.0-only

//! Who a process or a file belongs to.

extern "C" {
    fn geteuid() -> u32;
}

/// A user, by uid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserId(u32);

impl UserId {
    /// The user this process runs as (its effective uid).
    pub fn current() -> UserId {
        // SAFETY: no arguments, cannot fail.
        UserId(unsafe { geteuid() })
    }

    pub(crate) fn from_uid(uid: u32) -> UserId {
        UserId(uid)
    }

    /// The numeric uid, on systems that have one.
    pub fn uid(&self) -> Option<u32> {
        Some(self.0)
    }

    /// Some other user, for tests of what a stranger is refused.
    pub fn stranger() -> UserId {
        UserId(Self::current().0.wrapping_add(1))
    }
}
