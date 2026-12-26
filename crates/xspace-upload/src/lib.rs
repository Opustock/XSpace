// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! The upload tool: which agencies XSpace sends to and what they take
//! (`agency`), the files chosen for an upload (`scan`, `header`), what each
//! agency would get (`preview`), video metadata (`metadata`), the transfers
//! (`ftps` over `tls`, `sftp` with `known_hosts`, both over `net`), trying
//! an account (`check`), scheduling and recording uploads (`schedule`,
//! `record`), and asking GitHub for the latest release of XSpace (`release`).
//! Nothing here prints; the shell and the command line show the results.

pub mod agency;
pub mod check;
pub mod ftps;
pub mod header;
pub mod known_hosts;
pub mod metadata;
pub mod net;
pub mod preview;
pub mod record;
pub mod release;
pub mod scan;
pub mod schedule;
pub mod sftp;
pub mod tls;

#[cfg(any(test, feature = "test-servers"))]
#[cfg_attr(not(test), allow(dead_code))]
#[doc(hidden)]
pub mod testing;
