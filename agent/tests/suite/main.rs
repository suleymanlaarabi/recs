//! The tests of Forge, in one program: each program links the whole app again.
//! Only the tests of the window have their own, `app`.
#[path = "../common/mod.rs"]
mod common;

mod account;
mod cards;
mod draft;
mod edit;
mod kit;
mod player;
mod rules;
mod sandbox;
mod session;
mod trace;
mod world;
