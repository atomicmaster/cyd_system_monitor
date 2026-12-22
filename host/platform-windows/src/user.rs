// SPDX-License-Identifier: GPL-3.0-only

//! Who a process or a file belongs to.

/// A user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserId(String);

impl UserId {
    /// The user this process runs as.
    pub fn current() -> UserId {
        UserId("current".into())
    }

    /// The numeric uid, on systems that have one.
    pub fn uid(&self) -> Option<u32> {
        None
    }

    /// Some other user, for tests of what a stranger is refused.
    pub fn stranger() -> UserId {
        UserId("stranger".into())
    }
}
