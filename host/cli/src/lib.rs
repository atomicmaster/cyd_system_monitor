// SPDX-License-Identifier: GPL-3.0-only

//! The parts of the CLI that `cyd-hostd` shares: the agent hook adapters and
//! their config checks (`cyd-host hooks`), reused by the daemon's periodic
//! hook check.

pub mod hooks;
