// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! The upload tool: which agencies XSpace sends to and what they take
//! (`agency`), the files chosen for an upload (`scan`, `header`), and what
//! each agency would get (`preview`). Nothing here prints; the shell and the
//! command line show the results.

pub mod agency;
pub mod header;
pub mod preview;
pub mod scan;
