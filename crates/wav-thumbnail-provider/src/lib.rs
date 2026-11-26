// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only Windows WAV embedded-artwork thumbnail provider.
//! No process launch, network, sidecar search, audio decode or registry writes.
#![allow(non_snake_case)]
mod wave;
#[cfg(windows)]
mod server;
