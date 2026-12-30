//! The connection to the engine and one picture of all that is known, for any screen: nothing in here knows about egui or a look.

// For what comes next. Without this cargo calls them unused; a line goes when its library is used, or turns out not to be needed.
use anyhow as _;
use dirs as _;
use loaf_core as _;
use loaf_pipe as _;
use tracing as _;
