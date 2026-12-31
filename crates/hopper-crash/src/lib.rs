//! Hopper's crash rules: which mod a crash or stuck start points at, how
//! sure that is, and what to try. Pure reading of logs, reports and jars;
//! what the app keeps (History, added dates, config suggestions, caches)
//! comes in through [`crashdetect::Env`] and [`modfacts::ModFacts`], so this
//! crate never depends on hopper-core. hopper-core re-exports these modules
//! under their old paths.

pub mod crashcard;
pub mod crashdetect;
pub mod crashengine;
pub mod crashgroup;
pub mod crashloop;
pub mod crashpacks;
pub mod crashscan;
pub mod crashsigs;
pub mod crashtrace;
pub mod crashverdict;
pub mod logs;
pub mod modfacts;
pub mod modindex;
pub mod modjar;
pub mod pattern;
pub mod runlog;
pub mod stuckfile;
pub mod time;
