#!/usr/bin/env bash
# Copyright 2026 Debi Kurnia
# SPDX-License-Identifier: GPL-3.0-only
# Additional terms under GPL section 7 apply: see NOTICE.md.
#
# Runs cargo the way the maintainer's fanless Mac needs: on the efficiency cores only (taskpolicy -b), slower but
# cool. XSPACE_FAST=1 runs it at full speed. On Linux and Windows it runs cargo as it is.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ $(uname -s) == Darwin && ${XSPACE_FAST:-} != 1 ]]; then
    exec taskpolicy -b cargo "$@"
fi
exec cargo "$@"
