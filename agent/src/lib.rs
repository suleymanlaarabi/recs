//! Forge builds RECS games with an AI agent. The compiler builds the context
//! of the model, and code decides when work is done. See `docs/agent.md`.
pub mod app;
pub mod assets;
pub mod auth;
pub mod bench;
pub mod cards;
pub mod context;
pub mod draft;
pub mod export;
pub mod files;
pub mod game;
pub mod gate;
pub mod items;
pub mod model;
pub mod patch;
pub mod plan;
pub mod player;
pub mod rules;
pub mod sandbox;
pub mod session;
pub mod tools;
pub mod trace;
pub mod trash;
pub mod tuning;
pub mod worker;
pub mod world;
